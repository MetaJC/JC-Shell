// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.app.NotificationCompat

/**
 * 局域网互传前台服务：
 *  - 常驻通知让系统把它当作「用户主动发起的持续任务」，显著降低被杀概率；
 *  - WifiManager.WifiLock 阻止 WiFi 进入休眠（UDP 广播/HTTP 收发需要）；
 *  - PowerManager.WakeLock(partial) 保持 CPU 运行，保证大文件后台续传不被 Doze 冻结；
 *  - Rust 主进程存活时由 Rust 监听 47778；进程被回收后由 LanNativeReceiver
 *    独立监听 47779，继续收消息/文件、落共享 DB 并弹系统通知。
 */
class LanKeepaliveService : Service() {
    companion object {
        // 通知渠道 ID 自旧版 jc_lan_keepalive 迁移而来：渠道重要性一旦创建就被系统保留，
        // 改代码无法覆盖存量用户，故换新 ID 重建为 MIN 级别（静默折叠，不响铃/不弹横幅）。
        private const val CHANNEL_ID = "jc_lan_keepalive_bg"
        private const val LEGACY_CHANNEL_ID = "jc_lan_keepalive"
        private const val NOTIFICATION_ID = 0x4C41 // 'LA'
        const val ACTION_START = "app.tauri.lankeepalive.START"
        const val ACTION_STOP = "app.tauri.lankeepalive.STOP"
        const val EXTRA_TITLE = "title"
        const val EXTRA_BODY = "body"
        const val EXTRA_SHARED_DIR = "sharedDir"
        const val EXTRA_HTTP_PORT = "httpPort"
        const val EXTRA_APP_RUNNING = "appRunning"
        private const val PREFS = "jc_lan_keepalive"
        private const val KEY_SHARED_DIR = "shared_dir"
        private const val KEY_HTTP_PORT = "http_port"
        private const val DEFAULT_NATIVE_PORT = 47779

        @Volatile
        var running: Boolean = false
            private set

        @Volatile
        var appRunning: Boolean = false
            private set

        fun setAppRunning(value: Boolean) {
            appRunning = value
            receiver?.updateAppRunning(value)
        }

        private var receiver: LanNativeReceiver? = null
    }

    private var wifiLock: WifiManager.WifiLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var wakeLock: PowerManager.WakeLock? = null
    /** 服务本次启动时间：前后台快速切换时给 FGS 一个最短存活窗口，避免契约超时杀进程 */
    private var startedAt = 0L
    private val handler = Handler(Looper.getMainLooper())
    // 带超时的 WakeLock 每 5 分钟续期一次，避免长时间后台传输时锁过期被 Doze 冻结
    private val renewTask = object : Runnable {
        override fun run() {
            acquireLocks()
            handler.postDelayed(this, 5 * 60 * 1000L)
        }
    }
    // 延迟停止：原生接收器最近仍在收文件时不能立刻停（PC 可能正往 47779 推分片），
    // 每 3 秒复查一次，直到 HTTP 静默后才真正停止
    private val stopTask = object : Runnable {
        override fun run() {
            if (receiver?.recentlyActive() == true) {
                handler.postDelayed(this, 3000)
                return
            }
            try { stopForeground(STOP_FOREGROUND_REMOVE) } catch (_: Exception) { }
            receiver?.stop()
            receiver = null
            stopSelf()
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createChannel()
        LanNotifications.ensureChannel(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                // STOP 也经 startForegroundService 投递：必须先履行 startForeground 契约再停，
                // 否则 Android 12+ 抛 ForegroundServiceDidNotStartInTimeException 杀掉整个应用
                //（表现为应用间歇性退回桌面）。
                try {
                    startForeground(NOTIFICATION_ID, buildNotification("本地互传运行中", "正在停止后台服务"))
                } catch (_: Exception) { }
                handler.removeCallbacks(stopTask)
                // 若 START/STOP 在极短时间内成对到达，立即停会触发部分 ROM 的
                // FGS 契约超时（表现为自动退回桌面）。至少保留 10 秒存活窗口。
                val minAliveMs = 10_000L
                val elapsed = if (startedAt == 0L) minAliveMs else SystemClock.elapsedRealtime() - startedAt
                handler.postDelayed(stopTask, (minAliveMs - elapsed).coerceAtLeast(0))
                return START_NOT_STICKY
            }
            else -> {
                handler.removeCallbacks(stopTask)
                startedAt = SystemClock.elapsedRealtime()
                val title = intent?.getStringExtra(EXTRA_TITLE) ?: "本地互传运行中"
                val body = intent?.getStringExtra(EXTRA_BODY) ?: "正在后台保持局域网连接，可传输文件"
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                        startForeground(
                            NOTIFICATION_ID, buildNotification(title, body),
                            android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
                        )
                    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        startForeground(
                            NOTIFICATION_ID, buildNotification(title, body),
                            android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                        )
                    } else {
                        startForeground(NOTIFICATION_ID, buildNotification(title, body))
                    }
                } catch (e: Exception) {
                    // startForeground 失败（个别 ROM 限制）必须立刻 stopSelf：
                    // 继续存活会触发系统 5 秒契约超时 → 整个应用进程被杀。
                    Log.w("LanKeepalive", "startForeground 失败，立即停止服务: ${e.message}")
                    stopSelf()
                    return START_NOT_STICKY
                }
                acquireLocks()
                handler.removeCallbacks(renewTask)
                handler.postDelayed(renewTask, 5 * 60 * 1000L)

                val prefs = getSharedPreferences(PREFS, MODE_PRIVATE)
                val sharedDir = intent?.getStringExtra(EXTRA_SHARED_DIR)
                    ?: prefs.getString(KEY_SHARED_DIR, "").orEmpty()
                val httpPort = intent?.getIntExtra(EXTRA_HTTP_PORT, 0)
                    ?.takeIf { it > 0 }
                    ?: prefs.getInt(KEY_HTTP_PORT, DEFAULT_NATIVE_PORT)
                if (sharedDir.isNotBlank() && httpPort > 0) {
                    prefs.edit().putString(KEY_SHARED_DIR, sharedDir).putInt(KEY_HTTP_PORT, httpPort).apply()
                    if (receiver == null) {
                        receiver = LanNativeReceiver(this, sharedDir, httpPort).also { native ->
                            native.updateAppRunning(appRunning)
                            native.start()
                        }
                    } else {
                        receiver?.updateAppRunning(appRunning)
                    }
                }
                if (intent?.hasExtra(EXTRA_APP_RUNNING) == true) {
                    setAppRunning(intent.getBooleanExtra(EXTRA_APP_RUNNING, false))
                }
                running = true
            }
        }
        // 被系统杀死后自动重启。重启时 intent 通常为 null，原生接收器从 SharedPreferences 恢复。
        return START_STICKY
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java) ?: return
            // 清理旧版 LOW 级别渠道（已无代码引用，避免在通知设置里留下死渠道）
            nm.deleteNotificationChannel(LEGACY_CHANNEL_ID)
            if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "局域网互传",
                    // MIN：不响铃、不弹横幅、不在状态栏常驻图标，折叠进静默/低优先级分组
                    NotificationManager.IMPORTANCE_MIN
                ).apply { description = "保持局域网互传后台运行" }
                nm.createNotificationChannel(channel)
            }
        }
    }

    private fun buildNotification(title: String, body: String): Notification {
        val launchIntent = packageManager.getLaunchIntentForPackage(packageName)
        val piFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M)
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        else PendingIntent.FLAG_UPDATE_CURRENT
        val pending = launchIntent?.let {
            PendingIntent.getActivity(this, 0, it, piFlags)
        }
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_sys_upload)
            .setContentTitle(title)
            .setContentText(body)
            // 允许用户在通知栏手动划掉；服务仍在运行，但不再强制常驻打扰。
            .setOngoing(false)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setCategory(Notification.CATEGORY_SERVICE)
            .apply { if (pending != null) setContentIntent(pending) }
            .build()
    }

    private fun acquireLocks() {
        try {
            val wifiManager = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            if (wifiLock == null) {
                wifiLock = wifiManager?.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "jc-lan-transfer")?.apply {
                    setReferenceCounted(false)
                }
            }
            wifiLock?.takeIf { !it.isHeld }?.acquire()
            // 部分机型 WiFi 驱动默认过滤广播/组播包，不持 MulticastLock 会收不到对端心跳
            if (multicastLock == null) {
                multicastLock = wifiManager?.createMulticastLock("jc-lan-discovery")?.apply {
                    setReferenceCounted(false)
                }
            }
            multicastLock?.takeIf { !it.isHeld }?.acquire()
        } catch (_: Exception) { }

        try {
            val powerManager = getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (wakeLock == null) {
                wakeLock = powerManager?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "jc-lan-transfer:keepalive")?.apply {
                    setReferenceCounted(false)
                }
            }
            // 带超时持有 + renewTask 周期续期：既不无限锁 CPU，也不会在 10 分钟后静默过期
            wakeLock?.acquire(10 * 60 * 1000L)
        } catch (_: Exception) { }
    }

    private fun releaseLocks() {
        try { wifiLock?.takeIf { it.isHeld }?.release() } catch (_: Exception) { }
        try { multicastLock?.takeIf { it.isHeld }?.release() } catch (_: Exception) { }
        try { wakeLock?.takeIf { it.isHeld }?.release() } catch (_: Exception) { }
        wifiLock = null
        multicastLock = null
        wakeLock = null
    }

    override fun onDestroy() {
        handler.removeCallbacks(renewTask)
        handler.removeCallbacks(stopTask)
        receiver?.stop()
        receiver = null
        releaseLocks()
        running = false
        super.onDestroy()
    }
}
