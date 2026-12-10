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

/**
 * 桌面端系统通知。
 *
 * 历史问题：桌面端原来用的是 WKWebView 里的 Web Notification API —— 那在 Tauri 里是空壳，
 * 既不弹系统授权框，也不会把应用注册进「系统设置 → 通知」，所以横幅永远不出现、
 * 通知列表里也找不到 JC Shell。
 *
 * 现在统一走 Rust 侧命令（`system_notify_*`）：
 *  - macOS：UserNotifications 框架（UNUserNotificationCenter），
 *    首次申请授权就会弹系统框，授权后 JC Shell 出现在通知设置列表，横幅可正常弹出；
 *  - Windows：tauri-plugin-notification 的 WinRT Toast。
 *
 * 移动端不走这里（移动端有自己的原生通道），调用方需自行判断。
 */
import { invoke } from '@/api'
import { isMobileWebview } from '@/utils/platform'

let grantedCache: boolean | null = null

/** 是否已申请过授权（同一进程只弹一次系统框） */
export async function ensureDesktopNotifyPermission(): Promise<boolean> {
  if (isMobileWebview()) return false
  if (grantedCache === true) return true
  try {
    await invoke('system_notify_request_permission')
    grantedCache = true
    return true
  } catch (e) {
    console.warn('[notify] 申请系统通知授权失败:', e)
    grantedCache = false
    return false
  }
}

/** 弹一条系统通知（未授权时系统会静默丢弃） */
export async function sendDesktopNotification(title: string, body: string): Promise<void> {
  if (isMobileWebview()) return
  try {
    if (grantedCache !== true) await ensureDesktopNotifyPermission()
    await invoke('system_notify_show', { title, body })
  } catch (e) {
    console.warn('[notify] 发送系统通知失败:', e)
  }
}
