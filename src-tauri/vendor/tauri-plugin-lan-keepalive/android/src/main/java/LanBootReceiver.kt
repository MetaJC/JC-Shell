// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class LanBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED &&
            intent.action != "android.intent.action.QUICKBOOT_POWERON"
        ) return
        // 开机不再无条件拉起前台服务：否则用户还没打开 App，通知栏就常驻一条通知，
        // 且容易触发 FGS 契约超时导致冷启动闪退。用户打开过一次 App 后，
        // 正常的前后台切换仍会按「后台保活」开关自动启停服务。
        // 保留该 receiver 仅为了后续按用户偏好恢复开机自启，当前刻意不启动服务。
    }
}
