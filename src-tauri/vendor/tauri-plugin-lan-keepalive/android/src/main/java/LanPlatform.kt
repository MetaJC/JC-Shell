// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.os.Build

/**
 * 设备平台名（互传心跳上报用）。
 *
 * 鸿蒙设备通过卓易通等 Android 兼容层运行时，常规 API 一律报告 Android；
 * 这里尽力从系统属性里识别 HarmonyOS 特征（不同兼容层转发的属性不尽相同，
 * 识别不到时保持 Android，不影响任何功能，仅影响对端头像显示）。
 */
object LanPlatform {
    val name: String by lazy { detect() }

    private fun detect(): String {
        val candidates = mutableListOf(
            Build.DISPLAY.orEmpty(),
            Build.VERSION.INCREMENTAL.orEmpty(),
        )
        val propKeys = listOf(
            "ro.build.display.id", "ro.build.version.incremental", "ro.build.description",
            "hw_sc.build.platform.version", "ro.huawei.build.display.id", "ro.build.os.fullname",
        )
        for (key in propKeys) {
            val value = runCatching {
                val cls = Class.forName("android.os.SystemProperties")
                val get = cls.getMethod("get", String::class.java)
                get.invoke(null, key) as? String
            }.getOrNull()
            if (!value.isNullOrBlank()) candidates.add(value)
        }
        if (candidates.any { it.contains("harmony", ignoreCase = true) || it.contains("openharmony", ignoreCase = true) }) {
            return "HarmonyOS"
        }
        return "Android"
    }
}