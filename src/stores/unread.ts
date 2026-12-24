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
 * 轻量未读角标计数（PC 侧 Dock / 移动端底部导航共用）。
 * 计数本地持久化，并与 Android 系统桌面角标同步。
 * 作者：JC
 *
 * 互传的角标按「设备」分别计数（微信式）：
 *  - Dock / 底部导航的互传按钮显示所有设备的未读总和；
 *  - 设备列表里每个设备显示自己的未读数；
 *  - 某个设备的会话处于前台可见时，只清零该设备的未读数（总和同步减少）。
 */
import { defineStore } from 'pinia'
import { computed, reactive, watch } from 'vue'
import { invoke } from '@/api'
import { isAndroidWebview } from '@/utils/platform'

const LAN_UNREAD_KEY = 'jc_lan_unread_v1'

function loadLanUnread(): Record<string, number> {
  try {
    const raw = localStorage.getItem(LAN_UNREAD_KEY)
    return raw ? JSON.parse(raw) : {}
  } catch {
    return {}
  }
}

export const useUnreadStore = defineStore('unread', () => {
  /** 通用计数（按 key，保留给非互传场景） */
  const counts = reactive<Record<string, number>>({})
  /** 互传未读：key = 设备 id，或未识别设备时的 `name:设备名` */
  const lanByDevice = reactive<Record<string, number>>(loadLanUnread())

  function syncNativeBadge() {
    if (!isAndroidWebview()) return
    const total = Object.values(lanByDevice).reduce((sum, value) => sum + (value || 0), 0)
    void invoke('lan_set_badge', { count: Math.min(total, 999) }).catch(() => { /* ignore */ })
  }

  watch(lanByDevice, () => {
    try { localStorage.setItem(LAN_UNREAD_KEY, JSON.stringify(lanByDevice)) } catch { /* ignore */ }
    syncNativeBadge()
  }, { deep: true })

  function increment(key: string, delta = 1) {
    counts[key] = (counts[key] || 0) + delta
  }

  function clear(key: string) {
    counts[key] = 0
  }

  function of(key: string): number {
    return counts[key] || 0
  }

  // ---- 互传分设备未读 ----
  /** 单个设备消息 +1（key 与 lanTransfer store 的 sessionKey 保持一致） */
  function incrementLan(key: string, delta = 1) {
    if (!key) return
    lanByDevice[key] = (lanByDevice[key] || 0) + delta
  }

  /** 清零指定设备的未读（支持同时传设备 id 与 name:设备名 两个 key） */
  function clearLan(keys: string | string[]) {
    for (const k of Array.isArray(keys) ? keys : [keys]) {
      if (k) lanByDevice[k] = 0
    }
  }

  /** 用数据库恢复结果替换内存计数，避免重启后重复累加 */
  function replaceLan(values: Record<string, number>) {
    const next: Record<string, number> = {}
    for (const [key, value] of Object.entries(values)) {
      if (value > 0) next[key] = value
    }
    // 内容一致就不动：replaceLan 每 2s 被 DB 补拉调用一次，
    // 无脑 clear+重建会触发 deep watch 里整表写 localStorage，还会连带重渲染角标。
    const curKeys = Object.keys(lanByDevice)
    const nextKeys = Object.keys(next)
    if (curKeys.length === nextKeys.length && nextKeys.every(k => lanByDevice[k] === next[k])) return
    for (const key of curKeys) delete lanByDevice[key]
    for (const [key, value] of Object.entries(next)) lanByDevice[key] = value
  }

  /** 读取指定设备的未读数（多个 key 求和） */
  function lanOf(keys: string | string[]): number {
    let total = 0
    for (const k of Array.isArray(keys) ? keys : [keys]) {
      if (k) total += lanByDevice[k] || 0
    }
    return total
  }

  /** 所有设备互传未读总和（Dock / 底部导航角标用） */
  const lanTotal = computed(() => Object.values(lanByDevice).reduce((a, b) => a + (b || 0), 0))

  return { counts, increment, clear, of, lanByDevice, incrementLan, clearLan, replaceLan, lanOf, lanTotal }
})
