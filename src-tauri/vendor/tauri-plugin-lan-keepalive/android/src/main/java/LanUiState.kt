// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.content.Context
import android.os.Process
import java.io.File

/**
 * 跨进程界面前台状态（文件实现，避免跨进程 SharedPreferences / 静态变量缓存不一致）。
 * UI 进程在 onResume 写入并在前台每 5 秒刷新；UI 进程被杀死时 PID 消失且时间戳过期，
 * 原生接收器（独立 :lankeepalive 进程）据此可靠判定「界面已不在前台」，恢复横幅推送。
 */
object LanUiState {
    private const val PREFS = "jc_lan_keepalive"
    private const val KEY_SHARED_DIR = "shared_dir"
    private const val FILE_NAME = "ui_foreground_state"

    fun sharedDir(context: Context): String {
        val saved = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_SHARED_DIR, "").orEmpty()
        if (saved.isNotBlank()) return saved
        return File(context.applicationInfo.dataDir, "JC Shell/lan-shared").absolutePath
    }

    fun write(context: Context, foreground: Boolean) {
        runCatching {
            val dir = File(sharedDir(context))
            dir.mkdirs()
            val now = System.currentTimeMillis()
            val fg = if (foreground) 1 else 0
            val text = "$fg ${Process.myPid()} $now"
            val target = File(dir, FILE_NAME)
            val tmp = File(dir, "$FILE_NAME.${Process.myPid()}.tmp")
            tmp.writeText(text)
            if (!tmp.renameTo(target)) {
                target.writeText(text)
                tmp.delete()
            }
        }
    }

    fun isForeground(context: Context): Boolean {
        return runCatching {
            val text = File(sharedDir(context), FILE_NAME).readText().trim()
            val parts = text.split(' ')
            if (parts.size < 3 || parts[0] != "1") return false
            val ts = parts[2].toLongOrNull() ?: return false
            val age = System.currentTimeMillis() - ts
            // 不查 /proc/<pid>：Android hidepid=2,gid=3009 下应用进程无 readproc 组权限，
            // 读兄弟进程 /proc 目录会被拒绝而误判不在前台。时间戳新鲜度即可可靠判定。
            age in -15_000L..8_000L
        }.getOrDefault(false)
    }
}
