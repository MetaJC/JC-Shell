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
 * 局域网互传前台服务（运行于独立进程 :lankeepalive）：
 *  - 与主进程（WebView / Rust HTTP）隔离，主进程被系统回收或崩溃不会带走离线接收器；
 *  - 常驻通知 + WifiLock + MulticastLock + 带超时的 Partial WakeLock，保证后台网络与心跳；
 *  - 原生接收器持续监听固定端口 47779，写共享 SQLite 并在界面非前台时弹横幅通知；
 *  - 前台服务常驻期间绝不因切回前台而反复停止，只有用户明确关闭后台保活才停止。
 */
class LanKeepaliveService : Service() {
    companion object {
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
        const val DEFAULT_NATIVE_PORT = 47779

        @Volatile
        var running: Boolean = false
            private set

        @Volatile
        var appRunning: Boolean = false
            private set

        private var receiver: LanNativeReceiver? = null

        fun setAppRunning(value: Boolean) {
            appRunning = value
            receiver?.updateAppRunning(value)
        }
    }

    private var wifiLock: WifiManager.WifiLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var startedAt = 0L
    private val handler = Handler(Looper.getMainLooper())

    private val renewTask = object : Runnable {
        override fun run() {
            acquireLocks()
            handler.postDelayed(this, 5 * 60 * 1000L)
        }
    }

    // 跨进程同步界面前台标记；原生接收器也自行读取该标记用于心跳 app_running。
    private val stateSyncTask = object : Runnable {
        override fun run() {
            val fg = LanUiState.isForeground(applicationContext)
            appRunning = fg
            receiver?.updateAppRunning(fg)
            handler.postDelayed(this, 3000)
        }
    }

    private val stopTask = object : Runnable {
        override fun run() {
            if (receiver?.recentlyActive() == true) {
                handler.postDelayed(this, 3000)
                return
            }
            releaseLocks()
            try { stopForeground(STOP_FOREGROUND_REMOVE) } catch (_: Exception) { }
            receiver?.stop()
            receiver = null
            running = false
            stopSelf()
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createChannel()
        LanNotifications.ensureChannel(this)
        startedAt = SystemClock.elapsedRealtime()
        // 先在 onCreate 履行 startForeground 契约：系统 START_STICKY 拉起时即便后续 onStartCommand 稍慢，
        // 也不会触发 ForegroundServiceDidNotStartInTimeException 杀掉 :lankeepalive 进程。
        startForegroundCompat("本地互传运行中", "正在后台保持局域网连接，可继续传输文件")
        acquireLocks()
        handler.postDelayed(renewTask, 5 * 60 * 1000L)
        handler.post(stateSyncTask)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                startForegroundCompat("本地互传运行中", "正在停止后台服务")
                handler.removeCallbacks(stopTask)
                val elapsed = if (startedAt == 0L) 10_000L else SystemClock.elapsedRealtime() - startedAt
                handler.postDelayed(stopTask, (10_000L - elapsed).coerceAtLeast(0))
                return START_NOT_STICKY
            }
            else -> {
                handler.removeCallbacks(stopTask)
                val title = intent?.getStringExtra(EXTRA_TITLE) ?: "本地互传运行中"
                val body = intent?.getStringExtra(EXTRA_BODY) ?: "正在后台保持局域网连接，可传输文件"
                if (!startForegroundCompat(title, body)) {
                    return START_NOT_STICKY
                }
                acquireLocks()
                val prefs = getSharedPreferences(PREFS, MODE_PRIVATE)
                val sharedDir = intent?.getStringExtra(EXTRA_SHARED_DIR)
                    ?.takeIf { it.isNotBlank() }
                    ?: prefs.getString(KEY_SHARED_DIR, "").orEmpty()
                        .ifBlank { LanUiState.sharedDir(this) }
                val httpPort = intent?.getIntExtra(EXTRA_HTTP_PORT, 0)
                    ?.takeIf { it > 0 }
                    ?: prefs.getInt(KEY_HTTP_PORT, DEFAULT_NATIVE_PORT)
                prefs.edit()
                    .putString(KEY_SHARED_DIR, sharedDir)
                    .putInt(KEY_HTTP_PORT, httpPort)
                    .apply()

                val fg = LanUiState.isForeground(this)
                appRunning = fg
                if (receiver == null) {
                    receiver = LanNativeReceiver(this, sharedDir, httpPort).also { native ->
                        native.updateAppRunning(fg)
                        native.start()
                    }
                } else {
                    receiver?.updateAppRunning(fg)
                }
                running = true
                return START_STICKY
            }
        }
    }

    private fun startForegroundCompat(title: String, body: String): Boolean {
        return try {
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
            true
        } catch (e: Exception) {
            Log.w("LanKeepalive", "startForeground 失败: ${e.message}")
            false
        }
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java) ?: return
            nm.deleteNotificationChannel(LEGACY_CHANNEL_ID)
            if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "局域网互传",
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
        handler.removeCallbacks(stateSyncTask)
        receiver?.stop()
        receiver = null
        releaseLocks()
        running = false
        super.onDestroy()
    }
}
