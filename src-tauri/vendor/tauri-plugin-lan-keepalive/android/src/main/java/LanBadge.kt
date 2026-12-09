package app.tauri.lankeepalive

import android.content.Context
import android.content.Intent

object LanBadge {
    private const val PREFS = "jc_lan_badge"
    private const val COUNT = "count"
    const val CHANNEL_ID = "jc_lan_messages"

    fun current(context: Context): Int =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getInt(COUNT, 0)

    fun increment(context: Context) {
        setCount(context, current(context) + 1)
    }

    fun setCount(context: Context, count: Int) {
        val value = count.coerceIn(0, 999)
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putInt(COUNT, value).apply()
        val launch = context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return
        val component = launch.component ?: return
        val packageName = context.packageName
        val className = component.className
        val broadcasts = listOf(
            Intent("android.intent.action.BADGE_COUNT_UPDATE")
                .setPackage("com.sec.android.app.launcher")
                .putExtra("badge_count", value)
                .putExtra("package_name", packageName)
                .putExtra("class_name", className),
            Intent("android.intent.action.CHANGE_BADGE")
                .setPackage("com.huawei.android.launcher")
                .putExtra("badge_number", value)
                .putExtra("badge_count", value)
                .putExtra("package_name", packageName)
                .putExtra("className", className),
            Intent("android.intent.action.APPLICATION_MESSAGE_UPDATE")
                .setPackage("com.miui.home")
                .putExtra("android.intent.extra.update_application_message_text", value.toString()),
            Intent("com.oppo.unlauncher.action.MORE_APP")
                .setPackage("com.oppo.launcher")
                .putExtra("badge_count", value)
                .putExtra("package_name", packageName)
                .putExtra("class_name", className),
            Intent("com.vivo.home.action.UPDATE_BADGE")
                .setPackage("com.vivo.home")
                .putExtra("notify_id", 1)
                .putExtra("badge_value", value),
            Intent("com.sonyericsson.home.action.UPDATE_BADGE")
                .setPackage("com.sonymobile.home")
                .putExtra("badge_count", value)
                .putExtra("package_name", packageName)
                .putExtra("activity_name", className),
        )
        broadcasts.forEach { broadcast ->
            runCatching { context.sendBroadcast(broadcast) }
        }
    }
}
