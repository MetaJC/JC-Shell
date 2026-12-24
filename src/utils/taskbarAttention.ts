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
 * 桌面端「来消息」闪烁提醒：任务栏大图标闪烁（Windows / Dock 弹跳 macOS）
 * 与右下角托盘图标闪烁（正常图标 ↔ 全透明图标交替）统一由未读数驱动，
 * 与互传设备列表的未读角标同步出现、同步消失。
 * 作者：JC
 */
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { UserAttentionType } from '@tauri-apps/api/window'

import { isMobileWebview } from '@/utils/platform'

let attentionActive = false
let syncSeq = 0

function setTaskbarFlashing(active: boolean): void {
  try {
    const win = getCurrentWebviewWindow()
    if (win.label !== 'main') return
    void win
      .requestUserAttention(active ? UserAttentionType.Critical : null)
      .catch(() => { /* ignore */ })
  } catch {
    /* ignore */
  }
}

/** 主窗口是否正在前台运行（可见、未最小化且原生窗口处于焦点；WebView2 的 document.hasFocus 在后台也可能为 true，不可作为依据）。 */
async function isMainForeground(): Promise<boolean> {
  try {
    const win = getCurrentWebviewWindow()
    if (win.label !== 'main') return false
    if (document.visibilityState === 'hidden') return false
    const [visible, focused, minimized] = await Promise.all([
      win.isVisible(),
      win.isFocused(),
      win.isMinimized(),
    ])
    return visible && !minimized && focused
  } catch {
    return false
  }
}

/** 托盘闪烁开启：正常图标/全透明图标交替，保留原位置占位 */
export function startTrayFlash(): void {
  if (isMobileWebview()) return
  void invoke('lan_set_tray_unread', { active: true }).catch(() => { /* ignore */ })
}

/** 托盘闪烁关闭并恢复原图标 */
export function stopTrayFlash(): void {
  if (isMobileWebview()) return
  void invoke('lan_set_tray_unread', { active: false }).catch(() => { /* ignore */ })
}

/**
 * 闪烁规则（修正后口径）：
 * - 任务栏大图标与托盘图标的闪烁仅在软件后台运行时、有未读消息时出现；
 * - 软件在前台运行时，即便出现未读角标也不闪烁；
 * - 软件被呼出到前台（含点击托盘图标）时，立即同时停止闪烁。
 */
export async function syncUnreadAttention(hasUnread: boolean, force = false): Promise<void> {
  if (isMobileWebview()) return
  const mySeq = ++syncSeq
  const foreground = await isMainForeground()
  if (mySeq !== syncSeq) return // 期间又有更新的状态同步，丢弃过期结果
  const active = hasUnread && !foreground
  if (active !== attentionActive || force) setTaskbarFlashing(active)
  attentionActive = active
  if (active) startTrayFlash()
  else stopTrayFlash()
}

