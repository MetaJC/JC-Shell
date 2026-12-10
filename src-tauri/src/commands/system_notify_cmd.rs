// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! 桌面端系统通知命令。
//!
//! macOS：走 UserNotifications 框架（见 `services::macos_notify`），
//!   首次 `system_notify_request_permission` 会弹系统授权框，
//!   授权后 JC Shell 出现在「系统设置 → 通知」列表里，横幅才真正能弹。
//! Windows / Linux：沿用 tauri-plugin-notification（Windows 的 WinRT Toast 正常）。

use tauri::AppHandle;

/// 申请系统通知授权（macOS 会弹系统框；其它平台无需授权，直接成功）。
#[tauri::command]
pub async fn system_notify_request_permission(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        app.run_on_main_thread(crate::services::macos_notify::request_permission)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Ok(())
    }
}

/// 发一条系统通知。
#[tauri::command]
pub async fn system_notify_show(app: AppHandle, title: String, body: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        app.run_on_main_thread(move || crate::services::macos_notify::show(&title, &body))
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        use tauri_plugin_notification::NotificationExt;
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|e| e.to_string())
    }
}
