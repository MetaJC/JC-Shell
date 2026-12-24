// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.app.ActivityManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import android.os.Process
import android.provider.Settings
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

object LanNotifications {
    private const val CHANNEL_ID = LanBadge.CHANNEL_ID

    @Volatile
    var appForeground: Boolean = false

    fun ensureChannel(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL_ID) != null) return
        val sound = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION)
            ?: Settings.System.DEFAULT_NOTIFICATION_URI
        val channel = NotificationChannel(CHANNEL_ID, "本地互传消息", NotificationManager.IMPORTANCE_HIGH)
        channel.description = "局域网消息与文件接收提醒"
        channel.enableVibration(true)
        channel.vibrationPattern = longArrayOf(0, 180, 80, 180)
        channel.setShowBadge(true)
        channel.setSound(
            sound,
            AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_NOTIFICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build()
        )
        manager.createNotificationChannel(channel)
    }

    fun isAppForeground(context: Context): Boolean {
        // 优先读 UI 进程跨进程共享的活跃标记：在独立 :lankeepalive 进程里，ActivityManager
        // 查到的是服务自身进程（前台服务优先级），无法代表界面是否在前台，且 MIUI 偶发进程 adj 滞后。
        if (LanUiState.isForeground(context)) return true
        if (appForeground) return false
        val manager = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            ?: return false
        val state = manager.runningAppProcesses?.firstOrNull { it.pid == Process.myPid() }
            ?: return false
        return state.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
    }

    fun post(context: Context, title: String, body: String, deepLink: String, requestCode: Int) {
        if (isAppForeground(context)) return
        ensureChannel(context)
        val launch = if (deepLink.isNotBlank()) {
            Intent(Intent.ACTION_VIEW, Uri.parse(deepLink)).apply {
                `package` = context.packageName
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            }
        } else {
            context.packageManager.getLaunchIntentForPackage(context.packageName)
                ?: throw IllegalStateException("无法解析启动 Intent")
        }
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        } else PendingIntent.FLAG_UPDATE_CURRENT
        val pending = PendingIntent.getActivity(context, requestCode, launch, flags)
        val badge = LanBadge.current(context) + 1
        LanBadge.setCount(context, badge)
        val smallIcon = context.resources.getIdentifier(
            "ic_lan_notification", "drawable", context.packageName
        ).takeIf { it != 0 } ?: context.applicationInfo.icon
        val builder = NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(smallIcon)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setNumber(badge)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setAutoCancel(true)
            .setContentIntent(pending)
            .setOnlyAlertOnce(false)
            .setWhen(System.currentTimeMillis())
            .setShowWhen(true)
            .setDefaults(NotificationCompat.DEFAULT_SOUND or NotificationCompat.DEFAULT_VIBRATE)
            .setVibrate(longArrayOf(0, 180, 80, 180))
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            builder.setSound(RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION))
                .setLights(0xFF4CAF50.toInt(), 500, 1200)
        }
        NotificationManagerCompat.from(context).notify(
            (System.currentTimeMillis() % Int.MAX_VALUE).toInt(),
            builder.build()
        )
    }

    fun permissionGranted(context: Context): Boolean {
        val manager = context.getSystemService(NotificationManager::class.java)
            ?: return false
        return NotificationManagerCompat.from(context).areNotificationsEnabled() &&
            (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                ContextCompat.checkSelfPermission(context, android.Manifest.permission.POST_NOTIFICATIONS)
                    == PackageManager.PERMISSION_GRANTED)
    }

    fun status(context: Context): Map<String, Any> {
        val manager = context.getSystemService(NotificationManager::class.java)
        val channel = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            manager?.getNotificationChannel(CHANNEL_ID)
        } else null
        val importance = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            channel?.importance ?: NotificationManager.IMPORTANCE_HIGH
        } else NotificationManager.IMPORTANCE_HIGH
        val interruption = manager?.currentInterruptionFilter
        val dndActive = interruption != null &&
            interruption != NotificationManager.INTERRUPTION_FILTER_UNKNOWN &&
            interruption != NotificationManager.INTERRUPTION_FILTER_ALL
        return mapOf(
            "permissionGranted" to permissionGranted(context),
            "channelImportance" to importance,
            "dndActive" to dndActive
        )
    }
}
