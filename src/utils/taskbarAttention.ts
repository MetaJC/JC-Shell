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
 * 桌面端「来消息」提示：只让任务栏按钮闪烁（Windows）/ Dock 图标弹跳（macOS），
 * 不做任何红点、角标或覆盖图标。窗口获得焦点后停止闪烁。
 * 作者：JC
 */
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { UserAttentionType } from '@tauri-apps/api/window'

import { isMobileWebview } from '@/utils/platform'

/** 收到消息且窗口不在前台：开始闪烁 */
export function startTaskbarAlert(): void {
  if (isMobileWebview()) return
  try {
    void getCurrentWebviewWindow()
      .requestUserAttention(UserAttentionType.Critical)
      .catch(() => { /* ignore */ })
  } catch {
    /* ignore */
  }
}

/** 主窗口重新获得焦点：停止闪烁 */
export function stopTaskbarAlertOnFocus(): void {
  if (isMobileWebview()) return
  try {
    void getCurrentWebviewWindow()
      .requestUserAttention(null)
      .catch(() => { /* ignore */ })
    void stopTrayFlash()
  } catch {
    /* ignore */
  }
}

/** 托盘最小化时收到消息：正常图标/全透明图标交替，保留原位置占位 */
export function startTrayFlash(): void {
  if (isMobileWebview()) return
  void invoke('lan_set_tray_unread', { active: true }).catch(() => { /* ignore */ })
}

/** 用户回到窗口：停止托盘闪烁 */
export function stopTrayFlash(): void {
  if (isMobileWebview()) return
  void invoke('lan_set_tray_unread', { active: false }).catch(() => { /* ignore */ })
}
