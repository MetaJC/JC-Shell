// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.content.ContextCompat

class LanBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED &&
            action != "android.intent.action.QUICKBOOT_POWERON" &&
            action != Intent.ACTION_MY_PACKAGE_REPLACED
        ) return

        val prefs = context.getSharedPreferences("jc_lan_keepalive", Context.MODE_PRIVATE)
        if (!prefs.getBoolean("keepalive_bg_enabled", true)) return

        val sharedDir = prefs.getString("shared_dir", "").orEmpty()
            .ifBlank { LanUiState.sharedDir(context) }
        val serviceIntent = Intent(context, LanKeepaliveService::class.java).apply {
            setAction(LanKeepaliveService.ACTION_START)
            putExtra(LanKeepaliveService.EXTRA_SHARED_DIR, sharedDir)
            putExtra(LanKeepaliveService.EXTRA_HTTP_PORT, LanKeepaliveService.DEFAULT_NATIVE_PORT)
            putExtra(LanKeepaliveService.EXTRA_APP_RUNNING, false)
        }
        // 开机/覆盖安装自启可能被国产 ROM 后台启动策略拦截，失败时静默忽略（下次打开 App 会自愈拉起）。
        runCatching { ContextCompat.startForegroundService(context, serviceIntent) }
    }
}
