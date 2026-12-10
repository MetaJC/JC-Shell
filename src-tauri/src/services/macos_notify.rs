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

//! macOS 原生系统通知（UNUserNotificationCenter）。
//!
//! 为什么不用 `notify-rust`：它在 macOS 上走的是 NSUserNotificationCenter，
//! Apple 早已废弃，既不申请授权、也不会把 App 注册进「系统设置 → 通知」，
//! 结果就是通知列表里看不到应用、横幅也弹不出来（Windows 上 Tauri 的通知是正常的）。
//!
//! 这里直接调 UserNotifications 框架：
//! - `request_permission` 首次调用会弹系统授权框，App 从此出现在通知设置列表；
//! - `show` 发送一条立即投递的本地通知。
//!
//! 两者都必须在主线程、且进程有有效 bundle identifier（即真正的 .app 里）调用，
//! 因此由 `commands::system_notify` 通过 `run_on_main_thread` 调度。

use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNUserNotificationCenter,
};

/// 非 bundle 进程（例如 cargo run 的裸二进制）调用 UN 框架会抛异常，先做一次守卫。
fn bundle_ready() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// 申请通知授权。首次会弹「"JC Shell" 想给您发送通知」系统框，
/// 用户点允许后 App 才会出现在「系统设置 → 通知」里。
pub fn request_permission() {
    if !bundle_ready() {
        tracing::warn!("[notify] 当前进程没有 bundle identifier，跳过原生通知授权");
        return;
    }
    unsafe {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let handler = block2::RcBlock::new(|granted: objc2::runtime::Bool, error: *mut NSError| {
            if granted.as_bool() {
                tracing::info!("[notify] 系统通知授权：已允许");
            } else if error.is_null() {
                tracing::warn!("[notify] 系统通知授权：用户拒绝");
            } else {
                tracing::warn!("[notify] 系统通知授权失败（已拒绝或有错误）");
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
            &handler,
        );
    }
}

/// 立即投递一条本地通知。未授权时系统会静默丢弃，不会报错。
pub fn show(title: &str, body: &str) {
    if !bundle_ready() {
        tracing::warn!("[notify] 当前进程没有 bundle identifier，跳过原生通知");
        return;
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    unsafe {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let sound = objc2_user_notifications::UNNotificationSound::defaultSound();
        content.setSound(Some(&sound));
        let identifier = NSString::from_str(&format!("jc-lan-{millis}"));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &identifier,
            &content,
            None,
        );
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, None);
    }
}
