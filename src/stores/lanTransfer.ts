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
 * 局域网互传 Store（社区版功能）
 * 作者：JC
 *
 * 微信式交互：
 *  - 按设备会话归档消息（文本 + 文件），消息记录本地缓存（localStorage）
 *  - offer 到立即提示，文件后台续传，进度事件驱动
 *  - 所有网络动作在 Rust 侧直连完成（no_proxy，不经过互联网/后端）
 */
import { defineStore } from 'pinia'
import { ElMessage } from 'element-plus'
import { computed, ref, watch } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { invoke } from '@/api'
import { isAndroidWebview, isMobileWebview } from '@/utils/platform'
import { syncUnreadAttention } from '@/utils/taskbarAttention'
import { sendDesktopNotification } from '@/utils/desktopNotify'
import { useDockStore } from '@/stores/dock'
import { useUnreadStore } from '@/stores/unread'
import { useSettingsStore } from '@/stores/settings'
import { noteOutgoingSend } from '@/composables/useNotificationPermission'

export interface LanDevice {
  id: string
  /** 跨重装、换 IP 保持稳定的系统安装标识 */
  installationId?: string
  name: string
  platform: string
  ip: string
  port: number
  lastSeen: number
  /** null=尚未校验；false=心跳在但 HTTP 不可达（离线灰显） */
  reachable?: boolean | null
  filePull?: boolean
  /** v4 心跳：对端主程序是否运行；false=仅常驻服务在线（灰显但可选） */
  appRunning?: boolean
  /** true=仅来自 SQLite 历史记录，当前无心跳，发送将走离线暂存 */
  knownOnly?: boolean
  /** true=由共享 DB 同步进来（服务模式下 GUI 收不到心跳事件） */
  fromDb?: boolean
}

export interface LanSelfInfo {
  id: string
  name: string
  platform: string
  ip: string
  port: number
}

export type LanTransferStatus = 'pending' | 'receiving' | 'paused' | 'cancelled' | 'done' | 'failed'

export interface LanTransfer {
  id: string
  direction: 'in' | 'out'
  peerName: string
  peerId?: string
  name: string
  size: number
  received: number
  status: LanTransferStatus
  path: string
  mime: string
  /** 按设备会话归档的目录键（v3） */
  sessionKey?: string
  /** 是否支持断点续传（v3） */
  resumable?: boolean
  /** 瞬时速率（EMA 平滑，字节/秒），仅传输中有效 */
  speed?: number
  /** 本次传输平均速率（字节/秒），完成后展示 */
  avgSpeed?: number
  /** 前端乐观占位标记（不入库、不持久化） */
  _optimistic?: boolean
}

export interface LanStatus {
  running: boolean
  selfInfo: LanSelfInfo | null
  devices: LanDevice[]
  transfers: LanTransfer[]
}

export interface LanTextMessage {
  id: string
  peerName: string
  peerId: string
  text: string
  timestamp: number
  sessionKey?: string
  pending?: boolean
}

/** 会话消息（文件 + 文本统一模型，本地缓存） */
export interface LanMessage {
  id: string
  /** 会话对方设备 ID；接收文本时未知 id，用 peerName 作 key（前缀 name:） */
  sessionKey: string
  direction: 'in' | 'out'
  kind: 'text' | 'file'
  text?: string
  file?: LanTransfer
  timestamp: number
}

type PersistedRow = {
  id: string
  sessionKey: string
  direction: 'in' | 'out'
  kind: 'text' | 'file'
  peerId: string
  peerName: string
  text: string
  fileJson: string
  timestamp: number
  read: boolean
}

type KnownDeviceRow = {
  id: string
  installationId?: string
  name: string
  platform: string
  ip: string
  port: number
  lastSeen: number
  appRunning: boolean
  filePull: boolean
}

const FIRST_HINT_KEY = 'jc_lan_transfer_hint_shown'
const MESSAGES_KEY = 'jc_lan_messages_v1'
const DELETED_MESSAGE_IDS_KEY = 'jc_lan_deleted_message_ids_v1'
const CLEARED_SESSION_BEFORE_KEY = 'jc_lan_cleared_session_before_v1'
const DEVICE_ALIASES_KEY = 'jc_lan_device_aliases_v1'
const LAST_DEVICE_KEY = 'jc_lan_last_device_v1'

function loadLastDeviceKey(): string {
  try {
    return localStorage.getItem(LAST_DEVICE_KEY) || ''
  } catch {
    return ''
  }
}

export function isDeviceOnline(device: LanDevice): boolean {
  return device.knownOnly !== true && device.appRunning !== false && device.reachable !== false
}

function deviceScore(device: LanDevice): number {
  return (isDeviceOnline(device) ? 4 : 0)
    + (device.appRunning === true ? 2 : 0)
    + (device.reachable === true ? 1 : 0)
}

/** 共享 DB 的心跳写入是否仍在有效期内，移动设备容忍更长的后台心跳间隔 */
function deviceTtl(platform: string): number {
  const normalized = platform.trim().toLowerCase()
  return normalized === 'android' || normalized === 'ios' || normalized === 'harmonyos' ? 40_000 : 15_000
}

function knownDeviceFresh(d: KnownDeviceRow): boolean {
  return Date.now() - d.lastSeen < deviceTtl(d.platform)
}

/** 会话统一使用跨重装安装 ID；旧数据回退到设备 ID。 */
function deviceSessionKey(d: Pick<LanDevice, 'id' | 'installationId'>): string {
  return d.installationId || d.id
}

/** 设备可能同时被旧版设备 ID、新版安装 ID 或名称引用，消息合并时必须全部覆盖。 */
function deviceKeys(d: Pick<LanDevice, 'id' | 'installationId' | 'name'>): string[] {
  return Array.from(new Set(
    [d.id, d.installationId, `name:${d.name}`].filter((key): key is string => Boolean(key)),
  ))
}

/** 先按安装标识去重，再合并同平台、同 IP 的重复设备，保留在线且最新的记录。 */
function dedupeDevices(list: LanDevice[]): LanDevice[] {
  const map = new Map<string, LanDevice>()
  const identified = (list || []).filter((d) => d.installationId)
  const identifiedNames = new Set(identified.map((d) => deviceNameKey(d)))
  const identifiedIps = new Map<string, string[]>()
  for (const d of identified) {
    const key = deviceIpKey(d)
    const names = identifiedIps.get(key) || []
    names.push(d.name.trim().toLowerCase())
    identifiedIps.set(key, names)
  }
  const prefer = (candidate: LanDevice, current: LanDevice) =>
    deviceScore(candidate) > deviceScore(current)
    || (deviceScore(candidate) === deviceScore(current) && candidate.lastSeen > current.lastSeen)
  for (const d of list || []) {
    const key = d.installationId
      ? `installation|${d.platform.trim().toLowerCase()}|${d.installationId}`
      : `legacy|${d.platform.trim().toLowerCase()}|${d.name.trim().toLowerCase()}|${d.ip.trim().toLowerCase()}`
    const prev = map.get(key)
    if (!prev || prefer(d, prev)) map.set(key, d)
  }
  const candidates = Array.from(map.values())
    .filter((d) => {
      if (d.installationId) return true
      if (identifiedNames.has(deviceNameKey(d))) return false
      const names = identifiedIps.get(deviceIpKey(d)) || []
      const name = d.name.trim().toLowerCase()
      return !names.some((known) => !!name && !!known && (name.includes(known) || known.includes(name)))
    })
  const byIp = new Map<string, LanDevice>()
  for (const d of candidates) {
    const ip = d.ip.trim().toLowerCase()
    const key = ip ? deviceIpKey(d) : `unknown|${d.id}`
    const prev = byIp.get(key)
    if (!prev || prefer(d, prev)) byIp.set(key, d)
  }
  return Array.from(byIp.values()).sort((a, b) =>
    Number(isDeviceOnline(b)) - Number(isDeviceOnline(a))
    || a.name.localeCompare(b.name, 'zh-CN')
      || a.platform.localeCompare(b.platform)
      || (a.installationId || a.ip).localeCompare(b.installationId || b.ip))
}

function deviceNameKey(d: Pick<LanDevice, 'platform' | 'name'>): string {
  return `${d.platform.trim().toLowerCase()}|${d.name.trim().toLowerCase()}`
}

function deviceIpKey(d: Pick<LanDevice, 'platform' | 'ip'>): string {
  return `${d.platform.trim().toLowerCase()}|${d.ip.trim().toLowerCase()}`
}

/** GUI 与服务各自发心跳，广播回环会把自己的记录写进共享库，必须按名称/IP 过滤掉 */
function isSelfDevice(d: { id: string; installationId?: string; name: string; ip: string }, selfId: string, selfName?: string, selfIp?: string): boolean {
  if (d.id === selfId || (!!d.installationId && d.installationId === selfId)) return true
  return !!(selfName && selfIp && d.name === selfName && d.ip === selfIp)
}

function loadMessages(): Record<string, LanMessage[]> {
  try {
    const raw = localStorage.getItem(MESSAGES_KEY)
    return raw ? JSON.parse(raw) : {}
  } catch {
    return {}
  }
}

function saveMessagesJson(json: string) {
  try {
    localStorage.setItem(MESSAGES_KEY, json)
  } catch { /* ignore */ }
}

function loadDeletedMessageIds(): Set<string> {
  try {
    const raw = localStorage.getItem(DELETED_MESSAGE_IDS_KEY)
    return new Set(raw ? JSON.parse(raw) as string[] : [])
  } catch {
    return new Set()
  }
}

function loadClearedSessionBefore(): Record<string, number> {
  try {
    const raw = localStorage.getItem(CLEARED_SESSION_BEFORE_KEY)
    return raw ? JSON.parse(raw) as Record<string, number> : {}
  } catch {
    return {}
  }
}

function loadDeviceAliases(): Record<string, string> {
  try {
    const raw = localStorage.getItem(DEVICE_ALIASES_KEY)
    return raw ? JSON.parse(raw) as Record<string, string> : {}
  } catch {
    return {}
  }
}

export const useLanTransferStore = defineStore('lanTransfer', () => {
  const dock = useDockStore()
  const running = ref(false)
  const selfInfo = ref<LanSelfInfo | null>(null)
  const devices = ref<LanDevice[]>([])
  const selectableDevices = computed(() => {
    const self = selfInfo.value
    return dedupeDevices(devices.value.filter((device) =>
      !isSelfDevice(device, self?.id || '', self?.name, self?.ip)))
  })
  const transfers = ref<LanTransfer[]>([])
  const settingsStore = useSettingsStore()
  const incomingPrompt = ref<LanTransfer | null>(null)
  const loading = ref(false)
  const errorMsg = ref('')
  const firstHintVisible = ref(false)
  /** 当前选中的会话设备 ID */
  const activeDeviceId = ref<string>('')
  /** 按会话归档的消息（本地缓存） */
  const sessions = ref<Record<string, LanMessage[]>>(loadMessages())
  /** id → 所属会话索引：恢复/轮询时 O(1) 定位消息，避免冷启动 O(N²) 全量扫描冻结 UI */
  const messageSessionIndex = new Map<string, string>()
  for (const [key, list] of Object.entries(sessions.value)) {
    for (const m of list) messageSessionIndex.set(m.id, key)
  }
  const deviceAliases = ref<Record<string, string>>(loadDeviceAliases())
  /** 上次退出时选中的设备（稳定键）：只在文件互传页参与排序，不写进共享 DB */
  const lastDeviceKey = ref<string>(loadLastDeviceKey())
  /** 排序锚点：进入页面时冻结一次，点选设备不会让列表在用户眼皮底下重排 */
  const orderAnchorKey = ref<string>(lastDeviceKey.value)

  /**
   * 文件互传页专用排序：在线优先，组内「上次选中」排最前。
   * 上次选中在线 → 全列表第一；离线 → 离线组第一。其余设备保持原有相对顺序。
   */
  const orderedDevices = computed(() => {
    const last = orderAnchorKey.value
    return [...selectableDevices.value].sort((a, b) =>
      Number(isDeviceOnline(b)) - Number(isDeviceOnline(a))
      || Number(deviceStableKey(b) === last) - Number(deviceStableKey(a) === last))
  })

  /** 速率采样：id → 起始时间/上次已收/上次时间/EMA 瞬时速率/平均速率 */
  type SpeedSample = { startAt: number; lastReceived: number; lastAt: number; inst: number; avg: number }
  const speedSamples = new Map<string, SpeedSample>()

  let unlisteners: UnlistenFn[] = []
  let started = false
  let resolveReady: (() => void) | null = null
  const ready = new Promise<void>((resolve) => { resolveReady = resolve })
  /** 内核就绪 + 历史恢复全部完成；启动动画等它结束，避免恢复风暴落在用户可点击之后 */
  let resolveHydrated: (() => void) | null = null
  const hydrated = new Promise<void>((resolve) => { resolveHydrated = resolve })
  /** 桌面端定时同步共享 DB：SYSTEM 服务占用 47777 后 GUI 收不到心跳/事件 */
  let persistedTimer: number | null = null
  const persistedMessageIds = new Set<string>()
  let persistTimer: ReturnType<typeof setTimeout> | null = null
  /** 首次从 DB 同步只入库不提醒，避免启动时把历史未读全部弹成系统通知 */
  let persistenceSyncPrimed = false
  /** 上次真正写盘的时间（写盘节流用，见 persist()） */
  let lastPersistAt = 0
  const countedUnreadMessageIds = new Set<string>()
  const pendingForegroundReadIds = new Set<string>()
  /** 已按孤儿会话补标已读的消息 id，避免每 2s 轮询重复发 SQL */
  const orphanMarkedReadIds = new Set<string>()
  /** 已自动落到公共下载目录的入站文件，避免重复保存 */
  const autoDownloadSavedIds = new Set<string>()
  const messageSessionAliases = new Map<string, Set<string>>()
  const deletedMessageIds = loadDeletedMessageIds()
  const clearedSessionBefore = loadClearedSessionBefore()

  function persistMessageTombstones() {
    try {
      localStorage.setItem(DELETED_MESSAGE_IDS_KEY, JSON.stringify(Array.from(deletedMessageIds)))
      localStorage.setItem(CLEARED_SESSION_BEFORE_KEY, JSON.stringify(clearedSessionBefore))
    } catch { /* ignore */ }
  }

  function isMessageHidden(row: { id: string; sessionKey: string; timestamp: number }): boolean {
    return deletedMessageIds.has(row.id)
      || row.timestamp <= (clearedSessionBefore[row.sessionKey] || 0)
  }

  function isImageLike(t: LanTransfer): boolean {
    if (t.mime?.startsWith('image/')) return true
    return /\.(png|jpe?g|gif|webp|bmp|svg)$/i.test(t.name || '')
  }

  const onlineDeviceCount = computed(() => selectableDevices.value.length)

  /** 会话 key 可能来自旧设备 ID、安装 ID 或 name: 别名，必须以真实设备列表为准解析。 */
  function findDeviceByKey(key: string): LanDevice | undefined {
    if (!key) return undefined
    const legacyName = key.startsWith('name:') ? key.slice(5) : ''
    return selectableDevices.value.find((d) => deviceKeys(d).includes(key)
      || (!!legacyName && d.name === legacyName))
  }

  const activeDevice = computed(() =>
    findDeviceByKey(activeDeviceId.value) || orderedDevices.value[0] || null)
  const activeMessages = computed(() => {
    const dev = activeDevice.value
    if (!dev) return []
    // 兼容旧版设备 ID、新版安装 ID 和仅按名称归档的历史消息。
    const merged = new Map<string, LanMessage>()
    for (const key of deviceKeys(dev)) {
      for (const message of sessions.value[key] || []) merged.set(message.id, message)
    }
    return Array.from(merged.values()).sort((a, b) => a.timestamp - b.timestamp)
  })

  /** 统一会话 key：能匹配设备时优先使用安装 ID，否则保留对端 ID 或名称。 */
  function resolveSessionKey(peerName: string, peerId?: string): string {
    const matched = (peerId ? selectableDevices.value.find((d) =>
      d.id === peerId || d.installationId === peerId) : undefined)
      || selectableDevices.value.find((d) => d.name === peerName)
    if (matched) return deviceSessionKey(matched)
    if (peerId) return peerId
    return `name:${peerName}`
  }

  /** 实时事件未读统一落到设备规范 key（安装 ID 优先），避免同一设备拆出旧 ID / 名称多个桶。 */
  function canonicalSessionKey(rawKey: string | undefined, peerName: string, peerId?: string): string {
    if (rawKey) {
      const dev = findDeviceByKey(rawKey)
      if (dev) return deviceSessionKey(dev)
    }
    return resolveSessionKey(peerName, peerId || undefined) || rawKey || (peerName ? `name:${peerName}` : '')
  }

  function normalizePersistedRow(row: PersistedRow): PersistedRow {
    if (!row.peerId && !row.peerName) return row
    const sessionKey = resolveSessionKey(row.peerName, row.peerId)
    if (sessionKey !== row.sessionKey) {
      const aliases = messageSessionAliases.get(sessionKey) || new Set<string>()
      aliases.add(row.sessionKey)
      messageSessionAliases.set(sessionKey, aliases)
    }
    return { ...row, sessionKey }
  }

  function isSelfPersistedMessage(row: PersistedRow): boolean {
    return !!selfInfo.value && !!row.peerId && row.peerId === selfInfo.value.id
  }

  /** 当前会话是否真的处于用户可见的前台（互传页激活 + 窗口前台）。 */
  function isSessionForeground(sessionKey: string): boolean {
    if (!sessionKey || document.visibilityState === 'hidden' || dock.activePage !== 'lanTransfer') return false
    const device = activeDevice.value
    if (!device || !deviceKeys(device).includes(sessionKey)) return false
    return isMobileWebview() || document.hasFocus()
  }

  function markSessionRead(sessionKey: string) {
    if (!sessionKey) return
    const matched = devices.value.find((d) => deviceKeys(d).includes(sessionKey))
    const canonicalKey = matched ? deviceSessionKey(matched) : sessionKey
    const keys = new Set(matched ? deviceKeys(matched) : [sessionKey])
    for (const alias of messageSessionAliases.get(canonicalKey) || []) keys.add(alias)
    for (const key of keys) {
      for (const message of sessions.value[key] || []) {
        if (message.direction === 'in') pendingForegroundReadIds.add(message.id)
      }
    }
    useUnreadStore().clearLan(Array.from(keys))
    for (const key of keys) {
      void invoke('lan_mark_read', { sessionKey: key }).catch(() => { /* ignore */ })
    }
  }

  function markActiveSessionRead() {
    const device = activeDevice.value
    if (!device) return
    const unread = useUnreadStore()
    if (!unread.lanOf(deviceKeys(device))) return
    const sessionKey = deviceSessionKey(device)
    if (isSessionForeground(sessionKey)) markSessionRead(sessionKey)
  }

  /** 桌面端进入互传页或窗口重新聚焦时，清空全部设备及历史兼容会话的角标。 */
  function markAllSessionsRead() {
    const unread = useUnreadStore()
    // 没有任何未读就直接返回：这个函数被 2s 补拉轮询调用，过去每轮都会对每个会话键
    // 发一条 lan_mark_read 写库（本机约 5~10 条 SQL/2s），属于纯无效负载。
    if (!Object.values(unread.lanByDevice).some(v => (v || 0) > 0)) return
    const keys = new Set<string>(Object.keys(unread.lanByDevice))
    for (const device of selectableDevices.value) {
      for (const key of deviceKeys(device)) keys.add(key)
    }
    for (const [canonicalKey, aliases] of messageSessionAliases) {
      keys.add(canonicalKey)
      for (const alias of aliases) keys.add(alias)
    }
    for (const [key, messages] of Object.entries(sessions.value)) {
      keys.add(key)
      for (const message of messages) {
        if (message.direction !== 'in') continue
        countedUnreadMessageIds.add(message.id)
        pendingForegroundReadIds.add(message.id)
      }
    }
    unread.replaceLan({})
    for (const key of keys) {
      void invoke('lan_mark_read', { sessionKey: key }).catch(() => { /* ignore */ })
    }
  }

  function restoreUnreadFromRows(rows: PersistedRow[]) {
    messageSessionAliases.clear()
    const restoredUnread: Record<string, number> = {}
    const countedIds = new Set<string>()
    for (const raw of rows) {
      const row = normalizePersistedRow(raw)
      if (row.direction !== 'in') continue
      if (row.read) {
        pendingForegroundReadIds.delete(row.id)
        continue
      }
      if (pendingForegroundReadIds.has(row.id) || countedIds.has(row.id)) continue
      if (isSelfPersistedMessage(row) || isMessageHidden(raw) || isMessageHidden(row)) continue
      countedIds.add(row.id)

      // 未读只归到设备列表里真实存在的设备桶（规范 key = installationId || id）下；
      // 匹配不到任何可选设备的孤儿 session_key（旧安装 ID、测试 key、已遗忘设备等），
      // 在聊天列表与设备下拉里都没有对应未读入口，留在库里会变成永远清不掉的红点。
      const target = findDeviceByKey(row.sessionKey)
        || findDeviceByKey(resolveSessionKey(row.peerName, row.peerId || undefined))
      if (!target) {
        pendingForegroundReadIds.add(row.id)
        if (!orphanMarkedReadIds.has(row.id) && raw.sessionKey) {
          orphanMarkedReadIds.add(row.id)
          void invoke('lan_mark_read', { sessionKey: raw.sessionKey }).catch(() => { /* ignore */ })
        }
        continue
      }
      const canonicalKey = deviceSessionKey(target)
      if (raw.sessionKey && raw.sessionKey !== canonicalKey) {
        const aliases = messageSessionAliases.get(canonicalKey) || new Set<string>()
        aliases.add(raw.sessionKey)
        messageSessionAliases.set(canonicalKey, aliases)
      }
      restoredUnread[canonicalKey] = (restoredUnread[canonicalKey] || 0) + 1
    }
    useUnreadStore().replaceLan(restoredUnread)
  }

  /** 桌面端互传页处于用户可见前台时，所有设备会话都视为已读。 */
  /** 实时事件与数据库补拉共用：同一条消息只累计一次未读。只把「当前正在查看的会话」立即标已读，
   *  桌面端选中离线设备 2 时收到 MIX2 等其他设备的消息，必须保留设备未读角标并联动闪烁。 */
  function accountIncomingUnread(id: string, sessionKey: string) {
    if (!id || !sessionKey || countedUnreadMessageIds.has(id)) return
    countedUnreadMessageIds.add(id)
    if (isSessionForeground(sessionKey)) {
      pendingForegroundReadIds.add(id)
      markSessionRead(sessionKey)
      return
    }
    useUnreadStore().incrementLan(sessionKey)
  }

  function getDeviceAlias(device: LanDevice): string {
    const keys = [device.installationId, device.id, deviceSessionKey(device), deviceIpKey(device), deviceNameKey(device)]
    for (const key of keys) {
      if (key && deviceAliases.value[key]) return deviceAliases.value[key]
    }
    return ''
  }

  function setDeviceAlias(device: LanDevice, alias: string) {
    const keys = Array.from(new Set([
      device.installationId || device.id,
      device.ip ? deviceIpKey(device) : '',
    ].filter(Boolean)))
    const value = alias.trim()
    for (const key of keys) {
      if (value) deviceAliases.value[key] = value
      else delete deviceAliases.value[key]
    }
    try { localStorage.setItem(DEVICE_ALIASES_KEY, JSON.stringify(deviceAliases.value)) } catch { /* ignore */ }
  }

  /** 设备稳定键：跨重装不变的安装标识优先，用于记住「上次选中」 */
  function deviceStableKey(d: Pick<LanDevice, 'id' | 'installationId'>): string {
    return d.installationId || d.id
  }

  /** 记录本次选择：下次进入文件互传页据此排序并恢复默认设备（当次不重排列表） */
  function rememberDevice(d: Pick<LanDevice, 'id' | 'installationId'>) {
    const key = deviceStableKey(d)
    lastDeviceKey.value = key
    try { localStorage.setItem(LAST_DEVICE_KEY, key) } catch { /* ignore */ }
  }

  /** 删除设备：从列表、共享 DB（设备记录 + 该会话消息）与本机偏好中彻底移除 */
  async function forgetDevice(device: LanDevice) {
    const keys = deviceKeys(device)
    await invoke('lan_forget_device', {
      id: device.id,
      installationId: device.installationId || '',
      sessionKeys: keys,
    })
    devices.value = devices.value.filter((d) => d.id !== device.id)
    for (const key of keys) {
      for (const m of sessions.value[key] || []) messageSessionIndex.delete(m.id)
      delete sessions.value[key]
    }
    if (lastDeviceKey.value === deviceStableKey(device)) {
      lastDeviceKey.value = ''
      orderAnchorKey.value = ''
      try { localStorage.removeItem(LAST_DEVICE_KEY) } catch { /* ignore */ }
    }
    useUnreadStore().clearLan(keys)
    if (activeDeviceId.value === device.id) {
      activeDeviceId.value = ''
      ensureActiveDevice()
    }
    persist()
  }

  /** 设备列表变化时保留用户选择；目标不存在时回退到排序后的第一台。 */
  function ensureActiveDevice() {
    if (!selectableDevices.value.length) {
      activeDeviceId.value = ''
      return
    }
    if (findDeviceByKey(activeDeviceId.value)) return
    activeDeviceId.value = orderedDevices.value[0]?.id || ''
  }

  /**
   * 进入文件互传页：把排序锚点刷新成最新的「上次选中」。
   * 只刷新锚点和无效选中项，不改用户当前选中的设备。
   */
  function enterTransferPage() {
    orderAnchorKey.value = lastDeviceKey.value
    ensureActiveDevice()
  }

  /**
   * 进入程序时选默认设备 = 排序后的第一台：
   * 上次选中在线 → 它本人；否则第一台在线设备；全部离线 → 上次选中 / 第一台。
   */
  function chooseDefaultDevice() {
    orderAnchorKey.value = lastDeviceKey.value
    activeDeviceId.value = orderedDevices.value[0]?.id || ''
  }

  /**
   * 实时心跳列表与 SQLite 已知设备合并。
   * 系统服务占用 47777 后，GUI 自己的内核拿不到广播，status/devices 事件
   * 会返回空列表；此时必须保留 DB 恢复出来的设备，否则页面显示"未发现设备"。
   */
  function mergeKnownDevices(live: LanDevice[]) {
    const self = selfInfo.value
    const isSelf = (d: LanDevice) => isSelfDevice(d, self?.id || '', self?.name, self?.ip)
    // GUI 与服务各自发心跳，广播回环会把自己写进设备表；按名称+IP 去重并排除自身
    const list = dedupeDevices(live || []).filter((d) => !isSelf(d))
    const merged = new Map<string, LanDevice>()
    for (const d of devices.value) {
      if (isSelf(d)) continue
      const fresh = Date.now() - d.lastSeen < deviceTtl(d.platform)
      if (d.knownOnly || d.fromDb || fresh) {
        merged.set(d.id, {
          ...d,
          knownOnly: !fresh,
          reachable: fresh ? d.reachable : false,
          appRunning: fresh ? d.appRunning : false,
        })
      }
    }
    for (const d of list) merged.set(d.id, d)
    devices.value = dedupeDevices(Array.from(merged.values()))
    ensureActiveDevice()
  }

  function selectDevice(id: string) {
    const matched = findDeviceByKey(id)
    if (!matched) {
      if (id) ElMessage.warning('该历史设备已不存在，已切换到当前设备')
      ensureActiveDevice()
      return
    }
    const selectedId = matched.id
    activeDeviceId.value = selectedId
    // 记住本次选择：下次进入按「在线优先 + 上次选中」排序并恢复默认设备
    rememberDevice(matched)
    if (isSessionForeground(selectedId)) markSessionRead(selectedId)
  }

  async function revealSession(sessionKey: string) {
    await ready
    await syncPersistedMessages()
    await syncUiDevices()
    selectDevice(sessionKey)
    ensureActiveDevice()
  }

  /**
   * 全量写盘：把整个会话表 JSON.stringify 后写入 localStorage。
   *
   * 成本极高（会话表可达数百 KB），曾经被 patchMessage 逐条调用：
   * DB 补拉一次轮询里有 294 条文件消息 → 一轮就是 294 次全量序列化 + 294 次
   * localStorage.setItem，主线程被同步 IPC 拖住数百毫秒，每 2s 复现一次，
   * 表现为「终端敲键盘一阵一阵卡」。因此这里做两级合并：
   *  1) 最短写盘间隔 PERSIST_MIN_INTERVAL_MS，期间的请求合并到一次；
   *  2) 内容没变就不写（localStorage.setItem 只是本地缓存，不是权威数据源）。
   */
  const PERSIST_MIN_INTERVAL_MS = 800
  let lastPersistedJson = ''

  function flushPersist() {
    lastPersistAt = Date.now()
    const json = JSON.stringify(sessions.value)
    if (json === lastPersistedJson) return
    lastPersistedJson = json
    saveMessagesJson(json)
  }

  function persist() {
    const wait = PERSIST_MIN_INTERVAL_MS - (Date.now() - lastPersistAt)
    if (wait > 0) { persistSoon(wait); return }
    flushPersist()
  }

  /** 进度事件高频：合并短时间内（默认 200ms）的写入，避免每片都全量序列化会话到 localStorage。 */
  function persistSoon(delay = 200) {
    if (persistTimer) clearTimeout(persistTimer)
    persistTimer = setTimeout(() => {
      persistTimer = null
      flushPersist()
    }, delay)
  }

  /** 后台来信系统横幅：仅主窗口且不在前台时通过原生通知弹出（授权由 desktopNotify 内部兜底）。 */
  function notifyIncoming(title: string, body: string): void {
    try {
      if (isMobileWebview()) return
      const win = getCurrentWebviewWindow()
      if (win.label !== 'main') return
      if (document.hidden || !document.hasFocus()) void sendDesktopNotification(title, body)
    } catch { /* ignore */ }
  }

  /** 任务栏与托盘闪烁仅由「未读数 > 0 且软件在后台」驱动（前台只保留未读角标）。 */
  function syncUnreadFlash(): void {
    try {
      if (isMobileWebview()) return
      void syncUnreadAttention(useUnreadStore().lanTotal > 0)
    } catch { /* ignore */ }
  }

  /** 同步给托盘悬停卡片的会话列表：仅包含有未读消息的设备会话。 */
  function trayUnreadItemsPayload() {
    const unreadStore = useUnreadStore()
    const out: { key: string; name: string; platform: string; count: number }[] = []
    for (const d of orderedDevices.value) {
      if (!d || (!d.id && !d.installationId)) continue
      const count = unreadStore.lanOf(deviceKeys(d))
      if (count > 0) {
        out.push({
          key: deviceSessionKey(d),
          name: getDeviceAlias(d) || d.name || '设备',
          platform: d.platform || '',
          count,
        })
      }
    }
    return out
  }

  function pushTrayUnreadItems(): void {
    if (isMobileWebview()) return
    try {
      void invoke('lan_set_tray_unread_items', { items: trayUnreadItemsPayload() }).catch(() => { /* ignore */ })
    } catch { /* ignore */ }
  }

  /** V2：从 SQLite 恢复历史（离线收到、常驻服务写入的消息与已知设备） */
  async function loadPersistedState() {
    try {
      const rows = await invoke<PersistedRow[]>('lan_load_messages')
      let known: KnownDeviceRow[] = []
      try {
        known = await invoke<KnownDeviceRow[]>('lan_load_known_devices')
      } catch (e) {
        console.warn('[lan] 恢复已知设备失败:', e)
      }
      // 先恢复设备，再用消息中的发送设备信息纠正旧版错误的 sessionKey。
      const self = selfInfo.value
      const merged = new Map<string, LanDevice>()
      for (const d of known) {
        if (isSelfDevice(d, self?.id || '', self?.name, self?.ip)) continue
        const fresh = knownDeviceFresh(d)
        merged.set(d.id, {
          id: d.id, installationId: d.installationId, name: d.name, platform: d.platform, ip: d.ip, port: d.port,
          lastSeen: d.lastSeen,
          // 新鲜的 DB 心跳等同在线：直接直连发送，不走离线暂存
          reachable: fresh, filePull: d.filePull, appRunning: fresh && d.appRunning,
          knownOnly: !fresh, fromDb: true,
        })
      }
      // GUI 自己心跳在线设备覆盖（状态更实时）
      for (const d of devices.value) merged.set(d.id, d)
      devices.value = dedupeDevices(Array.from(merged.values()))
      ensureActiveDevice()
      for (const raw of rows) {
        const r = normalizePersistedRow(raw)
        persistedMessageIds.add(r.id)
        countedUnreadMessageIds.add(r.id)
        if (isSelfPersistedMessage(r) || isMessageHidden(raw) || isMessageHidden(r)) continue
        let file: LanTransfer | undefined
        if (r.kind === 'file' && r.fileJson) {
          try { file = JSON.parse(r.fileJson) as LanTransfer } catch { /* ignore */ }
        }
        if (file) file.sessionKey = r.sessionKey
        addMessage({
          id: r.id,
          sessionKey: r.sessionKey,
          direction: r.direction,
          kind: r.kind,
          text: r.text || undefined,
          file,
          timestamp: r.timestamp,
        })
      }
      persistenceSyncPrimed = true
      restoreUnreadFromRows(rows)
      // 仅清当前正在查看会话的未读，其他设备（含离线设备被选中时的其它来信）保留角标与闪烁
      markActiveSessionRead()
    } catch (e) {
      console.warn('[lan] 恢复历史失败:', e)
    }
  }

  /**
   * 桌面端服务模式：SYSTEM 服务占住 47777/47778，GUI 自己的内核拿不到端口，
   * 既收不到 lan-devices / lan-text 事件，也弹不出通知。这里定时从共享 DB
   * 补拉新消息并累加角标；GUI 运行期间不弹系统 toast，离线由 --notifier 统一负责。
   */
  async function syncPersistedMessages() {
    try {
      const rows = await invoke<PersistedRow[]>('lan_load_messages')
      for (const raw of rows) {
        const r = normalizePersistedRow(raw)
        if (isSelfPersistedMessage(r) || isMessageHidden(raw) || isMessageHidden(r)) {
          persistedMessageIds.add(r.id)
          continue
        }
        let file: LanTransfer | undefined
        if (r.kind === 'file' && r.fileJson) {
          try { file = JSON.parse(r.fileJson) as LanTransfer } catch { /* ignore */ }
        }
        if (file) file.sessionKey = r.sessionKey
        if (r.direction === 'in' && r.read) pendingForegroundReadIds.delete(r.id)
        if (persistedMessageIds.has(r.id)) {
          const currentKey = messageSessionIndex.get(r.id)
          if (currentKey && currentKey !== r.sessionKey) {
            addMessage({
              id: r.id, sessionKey: r.sessionKey, direction: r.direction, kind: r.kind,
              text: r.text || undefined, file, timestamp: r.timestamp,
            })
          } else if (file) {
            // DB 行不带前端实时速率字段；同步时保留当前会话里的瞬时/平均速率，避免被轮询抹掉。
            const cur = transfers.value.find((x) => x.id === r.id)
            // 轮询回写的 DB 进度可能滞后：已收字节只增不减，传输中状态不被旧行覆盖，避免进度条倒退。
            const liveReceived = cur && cur.received > file.received ? cur.received : file.received
            const liveStatus = cur && cur.status === 'receiving' ? cur.status : (file.status || cur?.status)
            // 关键：值没变就整条跳过。历史消息里文件行占绝大多数（本机 294/505），
            // 每 2s 轮询对每条都做一次 transfers.find + patchMessage 是纯浪费，
            // patchMessage 过去还会逐条全量序列化整个会话表写 localStorage。
            if (cur
              && cur.received === liveReceived
              && cur.status === liveStatus
              && cur.name === file.name
              && cur.size === file.size) {
              continue
            }
            const merged: LanTransfer = {
              ...file,
              received: liveReceived,
              status: liveStatus,
              speed: cur?.speed,
              avgSpeed: cur?.avgSpeed,
            }
            patchTransfer(r.id, merged)
            // 合并写盘：一轮轮询里可能有几十条都变了，不能逐条全量序列化（见 persist 注释）
            patchMessage(r.id, { file: merged }, true)
          }
          continue
        }
        persistedMessageIds.add(r.id)
        addMessage({
          id: r.id,
          sessionKey: r.sessionKey,
          direction: r.direction,
          kind: r.kind,
          text: r.text || undefined,
          file,
          timestamp: r.timestamp,
        })
        if (r.direction === 'in' && r.read) {
          pendingForegroundReadIds.delete(r.id)
        } else if (r.direction === 'in' && pendingForegroundReadIds.has(r.id)) {
          markSessionRead(r.sessionKey)
          pendingForegroundReadIds.delete(r.id)
        } else if (r.direction === 'in' && !r.read) {
          accountIncomingUnread(r.id, r.sessionKey)
          // 常驻服务收到消息时会写共享 DB，GUI 这里只能通过轮询发现新消息，
          // 所以窗口不在前台时要补一条系统通知（否则只有 Dock 跳动，没有横幅）。
          if (persistenceSyncPrimed) {
            notifyIncoming(
              `${r.peerName || '对方'} 发来${r.kind === 'file' ? '文件' : '消息'}`,
              r.kind === 'file' ? (file?.name || '文件') : (r.text || ''),
            )
          }
        }
      }
      restoreUnreadFromRows(rows)
      markActiveSessionRead()
    } catch { /* ignore */ }
  }

  /**
   * 桌面端权威设备列表：直接让 Rust 从共享 DB 读取、去重、过滤自身后返回。
   * 不再依赖可能被空心跳事件覆盖的前端合并结果。
   */
  async function syncUiDevices() {
    try {
      const list = await invoke<LanDevice[]>('lan_get_ui_devices')
      const now = Date.now()
      const live = devices.value.filter((d) => !d.fromDb && now - d.lastSeen < deviceTtl(d.platform))
      const matched = new Set<string>()
      const merged = (list || []).map((db) => {
        const realtime = live.find((d) => d.id === db.id
          || (!!d.installationId && d.installationId === db.installationId))
        if (!realtime) return db
        matched.add(realtime.installationId || realtime.id)
        return {
          ...db,
          lastSeen: Math.max(db.lastSeen, realtime.lastSeen),
          reachable: realtime.reachable ?? db.reachable,
          appRunning: realtime.appRunning ?? db.appRunning,
          knownOnly: false,
          fromDb: false,
        }
      })
      for (const d of live) {
        if (!matched.has(d.installationId || d.id)) merged.push(d)
      }
      devices.value = dedupeDevices(merged)
      ensureActiveDevice()
    } catch { /* ignore */ }
  }

  function addMessage(msg: LanMessage) {
    const key = msg.sessionKey
    // 跨会话迁移同 id 消息：索引 O(1) 定位，不再全量扫描所有会话
    const oldKey = messageSessionIndex.get(msg.id)
    if (oldKey && oldKey !== key) {
      sessions.value[oldKey] = (sessions.value[oldKey] || []).filter((m) => m.id !== msg.id)
    }
    if (!sessions.value[key]) sessions.value[key] = []
    // 去重（同一 id 事件可能多次到达）
    const idx = oldKey === key ? sessions.value[key].findIndex((m) => m.id === msg.id) : -1
    if (idx >= 0) sessions.value[key][idx] = msg
    else sessions.value[key].unshift(msg)
    messageSessionIndex.set(msg.id, key)
    // 冷启动恢复会连续 add 数百条：合并写盘，避免每条全量序列化 localStorage 冻结 UI
    persistSoon()
  }

  function patchMessage(id: string, patch: Partial<LanMessage>, debounce = false) {
    const key = messageSessionIndex.get(id)
    const m = key ? (sessions.value[key] || []).find((x) => x.id === id) : undefined
    if (m) {
      Object.assign(m, patch)
      if (debounce) persistSoon()
      else persist()
    }
  }

  function upsertTransfer(t: LanTransfer) {
    const idx = transfers.value.findIndex((x) => x.id === t.id)
    if (idx >= 0) transfers.value[idx] = t
    else transfers.value.unshift(t)
  }

  function patchTransfer(id: string, patch: Partial<LanTransfer>) {
    const t = transfers.value.find((x) => x.id === id)
    if (t) Object.assign(t, patch)
    return t
  }

  /**
   * 估算瞬时速率（EMA 平滑）并累计平均速率。
   * 传输中：瞬时值在无新数据时保留上次非零值，不会闪烁清零；终态：结算平均速率并清采样。
   */
  function finalizeSpeed(id: string, received: number, status: LanTransferStatus): { inst: number; avg: number } {
    const sample = speedSamples.get(id)
    if (status !== 'receiving') {
      const avg = sample?.avg || 0
      speedSamples.delete(id)
      return { inst: 0, avg }
    }
    const now = Date.now()
    if (!sample) {
      speedSamples.set(id, { startAt: now, lastReceived: received, lastAt: now, inst: 0, avg: 0 })
      return { inst: 0, avg: 0 }
    }
    const dt = (now - sample.lastAt) / 1000
    if (dt > 0.15 && received >= sample.lastReceived) {
      const inst = (received - sample.lastReceived) / dt
      sample.inst = sample.inst * 0.6 + Math.max(0, inst) * 0.4
    }
    const elapsed = (now - sample.startAt) / 1000
    sample.avg = elapsed > 0 ? received / elapsed : 0
    sample.lastReceived = received
    sample.lastAt = now
    return { inst: sample.inst, avg: sample.avg }
  }

  async function bootstrap() {
    if (started) return
    started = true
    try {
      // 先启动 Rust 服务并立即放行 ready：ready 只代表互传内核可用。
      // 事件订阅与历史恢复继续在后台做，避免冷启动首点互传时 onActivated 的
      // lan_status 与 lan_start 争抢单例，造成页面空转 5-6 秒。
      try {
        await invoke<LanSelfInfo>('lan_start')
      } catch (e: any) {
        errorMsg.value = String(e?.message || e)
        console.error('[lan] lan_start 失败，继续从共享 DB 恢复消息:', e)
      }
      resolveReady?.()
      resolveReady = null
      await subscribeEvents()
      await refresh()
      // V2：从 SQLite 恢复离线收到的历史消息 + 已知设备（含离线设备）
      await loadPersistedState()
      resolveHydrated?.()
      resolveHydrated = null
      // 每次进入程序按「在线优先 + 上次选中」重新挑默认设备
      chooseDefaultDevice()
      // 移动端：同步后台保活开关；服务启停由原生前后台事件驱动
      syncKeepaliveConfig()
      watch(() => settingsStore.settings.keepaliveInBackground, () => syncKeepaliveConfig())
      // 桌面主窗口：未读角标只按未读数显示；任务栏大图标与托盘闪烁仅在后台运行时出现，
      // 前台即便有未读角标也不闪，软件被呼出到前台（含点击托盘）立即停止闪烁。
      if (!isMobileWebview()) {
        try {
          const win = getCurrentWebviewWindow()
          if (win.label === 'main') {
            const unreadStore = useUnreadStore()
            watch(() => unreadStore.lanTotal, () => { syncUnreadFlash(); pushTrayUnreadItems() }, { immediate: true })
            watch(
              () => orderedDevices.value.map(d => `${d.id}|${d.installationId}|${d.name}|${getDeviceAlias(d)}|${unreadStore.lanOf(deviceKeys(d))}`).join(','),
              () => pushTrayUnreadItems(),
            )
            // 窗口回到前台：停止闪烁并结算当前已查看会话；退回后台：若仍有未读再开启闪烁
            window.addEventListener('focus', () => { markActiveSessionRead(); syncUnreadFlash() })
            window.addEventListener('blur', () => syncUnreadFlash())
            document.addEventListener('visibilitychange', () => syncUnreadFlash())
            void listen('tray-flash-stopped', () => { void syncUnreadAttention(false, true) }).catch(() => { /* ignore */ })
            void win.onFocusChanged(() => { syncUnreadFlash() }).catch(() => { /* ignore */ })
            watch(activeDeviceId, () => markActiveSessionRead())
          }
        } catch { /* ignore */ }
      }
      // 桌面服务模式与移动端后台恢复都依赖共享 DB 补拉，漏事件时仍能更新状态和消息。
      if (persistedTimer !== null) window.clearInterval(persistedTimer)
      persistedTimer = window.setInterval(async () => {
        await syncPersistedMessages()
        await syncUiDevices()
      }, 2000)
    } catch (e: any) {
      errorMsg.value = String(e?.message || e)
      console.error('[lan] lan_start 失败:', e)
    } finally {
      resolveReady?.()
      resolveReady = null
      resolveHydrated?.()
      resolveHydrated = null
    }
  }

  function applyStatus(status: LanStatus) {
    running.value = status.running
    selfInfo.value = status.selfInfo
    mergeKnownDevices(status.devices || [])
    transfers.value = status.transfers || []
  }

  function addTransferMessage(transfer: LanTransfer) {
    addMessage({
      id: transfer.id,
      sessionKey: resolveSessionKey(transfer.peerName, transfer.peerId),
      direction: transfer.direction,
      kind: 'file',
      file: { ...transfer },
      timestamp: Date.now(),
    })
  }

  /** 发送发起瞬间在前端占位一条出站气泡；invoke / 事件返回真实记录后对账替换 */
  function addOptimisticOutgoing(
    device: LanDevice, name: string, size: number, path: string, mime: string,
  ): LanTransfer {
    const tempId = `local-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
    const opt: LanTransfer = {
      id: tempId,
      direction: 'out',
      peerName: device.name,
      peerId: device.id,
      name,
      size,
      received: 0,
      status: 'receiving',
      path,
      mime,
      sessionKey: resolveSessionKey(device.name, device.id),
      _optimistic: true,
    }
    upsertTransfer(opt)
    addTransferMessage(opt)
    return opt
  }

  /** 用真实记录替换乐观占位：传输记录原地覆盖，消息 id 切换到真实 id，避免重复气泡 */
  function reconcileOutgoing(opt: LanTransfer, real: LanTransfer) {
    transfers.value = transfers.value.filter((x) => x.id !== opt.id)
    upsertTransfer(real)
    for (const key of Object.keys(sessions.value)) {
      const list = sessions.value[key]
      const idx = list.findIndex((m) => m.id === opt.id)
      if (idx < 0) continue
      const existsReal = list.some((m) => m.id === real.id)
      if (existsReal) list.splice(idx, 1)
      else list[idx] = { ...list[idx], id: real.id, file: { ...real } }
      messageSessionIndex.delete(opt.id)
      messageSessionIndex.set(real.id, key)
      persist()
    }
  }

  /** 兼容旧版发送事件里的临时路径；当前移动端字节发送已直接使用持久 outbox 路径 */
  function sendEventTransfer(t: LanTransfer): LanTransfer {
    const prev = transfers.value.find((x) => x.id === t.id)
    if (prev?.path?.includes('lan-outbox')) return { ...t, path: prev.path }
    return t
  }

  async function subscribeEvents() {
    const unread = useUnreadStore()
    const safe = async <T,>(evt: string, cb: (payload: T) => void) => {
      try {
        unlisteners.push(await listen<T>(evt, (e) => cb(e.payload)))
      } catch (e) {
        console.warn(`[lan] 订阅 ${evt} 失败:`, e)
      }
    }
    // 13 个事件一次性并行注册：串行 await 会让冷启动多出十几次 IPC 往返，
    // 正是"首点互传要等 5-6 秒"的主要来源。注册顺序与业务无关，可安全并发。
    await Promise.all([
      safe<LanDevice[]>('lan-devices', (list) => {
        mergeKnownDevices(list || [])
      }),
      safe<LanTransfer>('lan-offer', (t) => {
        upsertTransfer(t)
        // 直接归档进会话（微信式：文件出现在聊天记录里，可在气泡上查看/另存为），
        // 不再弹右下角接收浮窗，避免打断用户。
        addTransferMessage(t)
        // 后台静默收：offer 到只记会话，不通知；收完（lan-received）才通知。
      }),
      safe<LanTransfer>('lan-progress', (t) => {
        const { inst, avg } = finalizeSpeed(t.id, t.received, t.status)
        patchTransfer(t.id, { received: t.received, status: t.status, speed: inst, avgSpeed: avg })
        patchMessage(t.id, { file: { ...t, speed: inst, avgSpeed: avg } }, true)
        if (incomingPrompt.value?.id === t.id) {
          incomingPrompt.value = { ...incomingPrompt.value, received: t.received }
        }
      }),
      safe<LanTransfer>('lan-done', (t) => {
        const { avg } = finalizeSpeed(t.id, t.received, t.status)
        upsertTransfer({ ...t, speed: 0, avgSpeed: avg })
        patchMessage(t.id, { file: { ...t, speed: 0, avgSpeed: avg } })
        if (incomingPrompt.value?.id === t.id) incomingPrompt.value = { ...t }
      }),
      // 后台静默收完成：文件已完整落盘，此时才发系统通知（带下载/打开互传动作）
      safe<LanTransfer>('lan-received', (t) => {
        const { avg } = finalizeSpeed(t.id, t.received, t.status)
        upsertTransfer({ ...t, speed: 0, avgSpeed: avg })
        patchMessage(t.id, { file: { ...t, speed: 0, avgSpeed: avg } })
        autoSaveToDownloads(t)
        if (t.direction === 'in') {
          accountIncomingUnread(t.id, canonicalSessionKey(t.sessionKey, t.peerName, t.peerId))
          notifyIncoming(`${t.peerName || '对方'} 发来文件`, t.name)
        }
        syncUnreadFlash()
      }),
      safe<LanTransfer>('lan-paused', (t) => patchTransfer(t.id, { status: t.status })),
      safe<LanTransfer>('lan-resumed', (t) => patchTransfer(t.id, { status: t.status })),
      safe<LanTransfer>('lan-cancelled', (t) => patchTransfer(t.id, { status: t.status })),
      safe<LanTransfer>('lan-send-start', (t) => {
        const prev = transfers.value.find((x) => x._optimistic && x.peerId === t.peerId && x.name === t.name)
        if (prev) reconcileOutgoing(prev, t)
        else {
          upsertTransfer({ ...t, speed: 0, avgSpeed: 0 })
          addTransferMessage({ ...t, speed: 0, avgSpeed: 0 })
        }
      }),
      safe<LanTransfer>('lan-send-progress', (t) => {
        const { inst, avg } = finalizeSpeed(t.id, t.received, t.status)
        patchTransfer(t.id, { received: t.received, status: t.status, speed: inst, avgSpeed: avg })
        patchMessage(t.id, { file: { ...sendEventTransfer(t), speed: inst, avgSpeed: avg } }, true)
      }),
      safe<LanTransfer>('lan-send-done', (t) => {
        const { avg } = finalizeSpeed(t.id, t.received, t.status)
        const final = { ...sendEventTransfer(t), speed: 0, avgSpeed: avg }
        upsertTransfer(final)
        patchMessage(t.id, { file: final })
      }),
      safe<LanTextMessage>('lan-text', (m) => {
        const sessionKey = canonicalSessionKey(m.sessionKey, m.peerName, m.peerId)
        const timestamp = m.timestamp || Date.now()
        if (isMessageHidden({ id: m.id, sessionKey, timestamp })) return
        if (!persistedMessageIds.has(m.id)) {
          addMessage({
            id: m.id,
            sessionKey,
            direction: 'in',
            kind: 'text',
            text: m.text,
            timestamp,
          })
        }
        accountIncomingUnread(m.id, sessionKey)
        notifyIncoming(`${m.peerName || '对方'} 发来消息`, m.text)
        syncUnreadFlash()
      }),
    ])
  }

  /**
   * 把「后台保持互传连接」开关同步给 Rust。保活服务的实际启停由原生侧按
   * Activity 前后台（onResume/onPause）+ 在途传输统一裁决——WebView JS 切后台
   * 即被冻结，不能由前端驱动，否则后台接收会随服务被停而中断。
   */
  function syncKeepaliveConfig() {
    if (!isMobileWebview()) return
    invoke('lan_keepalive_config', { bgEnabled: settingsStore.settings.keepaliveInBackground })
      .catch((e) => console.warn('[lan] 同步保活设置失败:', e))
  }

  function dispose() {
    unlisteners.forEach((u) => { try { u() } catch { /* ignore */ } })
    unlisteners = []
    if (persistedTimer !== null) {
      window.clearInterval(persistedTimer)
      persistedTimer = null
    }
    // 合并写尚有未落盘的消息：退出前立即写一次
    if (persistTimer !== null) {
      clearTimeout(persistTimer)
      persistTimer = null
      persist()
    }
    started = false
  }

  async function refresh() {
    try {
      applyStatus(await invoke<LanStatus>('lan_status'))
    } catch (e: any) {
      errorMsg.value = String(e?.message || e)
    }
  }

  /** 发送文本（本地立即入会话，Rust 直连对端） */
  async function sendText(device: LanDevice, text: string) {
    // 发出任意一条消息都要让互传页知道：没开通知的话要提醒用户（见页面顶部提示条）
    noteOutgoingSend()
    loading.value = true
    errorMsg.value = ''
    try {
      const m = await invoke<LanTextMessage>('lan_send_text', { deviceId: device.id, text })
      addMessage({
        id: m.id,
        sessionKey: m.sessionKey || deviceSessionKey(device),
        direction: 'out',
        kind: 'text',
        text,
        timestamp: m.timestamp || Date.now(),
      })
      if (m.pending) ElMessage.info('对方暂时无法接收，消息已暂存，上线后自动发送')
    } catch (e: any) {
      errorMsg.value = String(e?.message || e)
      throw e
    } finally {
      loading.value = false
    }
  }

  /** 把本机测速诊断日志作为文本消息发送给当前设备（手机端 → 电脑端） */
  async function sendPerfLog() {
    const device = activeDevice.value
    if (!device) return
    loading.value = true
    errorMsg.value = ''
    try {
      const m = await invoke<LanTextMessage>('lan_send_perf_log', { deviceId: device.id })
      addMessage({
        id: m.id,
        sessionKey: m.sessionKey || deviceSessionKey(device),
        direction: 'out',
        kind: 'text',
        text: m.text,
        timestamp: m.timestamp || Date.now(),
      })
      if (m.pending) ElMessage.info('对方暂时无法接收，日志已暂存，上线后自动发送')
      else ElMessage.success('测速日志已发送给 ' + device.name)
    } catch (e: any) {
      errorMsg.value = String(e?.message || e)
      throw e
    } finally {
      loading.value = false
    }
  }

  /** 打开本机测速诊断日志文件（PC 端查看） */
  async function openPerfLog() {
    try {
      await invoke('lan_open_perf_log')
    } catch (e: any) {
      errorMsg.value = String(e?.message || e)
      throw e
    }
  }

  /** 移动端入站非图片文件：完成后自动复制到公共 Download/JC Shell（后台静默，失败不打扰） */
  function autoSaveToDownloads(t: LanTransfer) {
    if (!isMobileWebview() || t.direction !== 'in' || !t.id || autoDownloadSavedIds.has(t.id)) return
    if (isImageLike(t) || !t.path) return
    autoDownloadSavedIds.add(t.id)
    invoke('lan_save_to_downloads', { source: t.path, name: t.name, mime: t.mime || 'application/octet-stream' })
      .catch(() => { autoDownloadSavedIds.delete(t.id) })
  }

  /** 离线设备：只有历史记录、心跳不可达或服务在线但 HTTP 探测失败 */
  function isDeviceOffline(device: LanDevice): boolean {
    const androidCanPull = device.platform.trim().toLowerCase() === 'android'
      && device.filePull === true
    return device.knownOnly === true || (device.reachable === false && !androidCanPull)
  }

  async function sendFile(device: LanDevice, path: string, size = 0) {
    noteOutgoingSend()
    loading.value = true
    errorMsg.value = ''
    const name = path.split(/[\\/]/).pop() || 'file'
    const opt = addOptimisticOutgoing(device, name, size, path, 'application/octet-stream')
    try {
      const offline = isDeviceOffline(device)
      const t = offline
        ? await invoke<LanTransfer>('lan_queue_offline_file', {
            deviceId: device.id,
            deviceName: device.name,
            source: path,
            name,
            mime: 'application/octet-stream',
          })
        : await invoke<LanTransfer>('lan_send_file', { deviceId: device.id, path })
      reconcileOutgoing(opt, t)
      if (offline) ElMessage.success('对方离线，文件已暂存，上线后自动发送')
      else if (t.status === 'pending') ElMessage.info('手机正从电脑接收文件')
      return t
    } catch (e: any) {
      patchTransfer(opt.id, { status: 'failed' })
      const failed = transfers.value.find((x) => x.id === opt.id)
      if (failed) patchMessage(opt.id, { file: { ...failed } })
      errorMsg.value = String(e?.message || e)
      throw e
    } finally {
      loading.value = false
    }
  }

  /** 移动端：选中的 File 读成 base64 后交给 Rust 直连发送 */
  async function sendFileBytes(device: LanDevice, file: File) {
    noteOutgoingSend()
    loading.value = true
    errorMsg.value = ''
    // 相机/文件选择器拿到的是原始 File，大图直接 base64 会让 WebView IPC 卡顿；先降采样。
    const prepared = await prepareMobileImage(file)
    const opt = addOptimisticOutgoing(device, prepared.name, prepared.size, '', prepared.type || 'application/octet-stream')
    try {
      const dataBase64 = await fileToBase64(prepared)
      const offline = isDeviceOffline(device)
      const t = offline
        ? await invoke<LanTransfer>('lan_queue_offline_bytes', {
            deviceId: device.id,
            deviceName: device.name,
            name: file.name,
            mime: file.type || 'application/octet-stream',
            dataBase64,
          })
        : await invoke<LanTransfer>('lan_send_bytes', {
            deviceId: device.id,
            fileName: file.name,
            dataBase64,
          })
      reconcileOutgoing(opt, t)
      // 发送事件与命令返回应指向同一持久 outbox 文件；返回后再同步消息，避免旧临时路径覆盖。
      if (offline || t.status === 'pending') addTransferMessage(t)
      else patchMessage(t.id, { file: { ...t } })
      if (offline) ElMessage.success('对方离线，文件已暂存，上线后自动发送')
      else if (t.status === 'pending') ElMessage.info('手机正从电脑接收文件')
      return t
    } catch (e: any) {
      patchTransfer(opt.id, { status: 'failed' })
      const failed = transfers.value.find((x) => x.id === opt.id)
      if (failed) patchMessage(opt.id, { file: { ...failed } })
      errorMsg.value = String(e?.message || e)
      throw e
    } finally {
      loading.value = false
    }
  }

  function dismissPrompt() {
    incomingPrompt.value = null
  }

  /** 删除某条会话消息（同时删除对应传输记录） */
  function deleteMessage(id: string) {
    deletedMessageIds.add(id)
    persistMessageTombstones()
    for (const key of Object.keys(sessions.value)) {
      sessions.value[key] = sessions.value[key].filter((m) => m.id !== id)
    }
    messageSessionIndex.delete(id)
    transfers.value = transfers.value.filter((t) => t.id !== id)
    persist()
  }

  /** 清空当前会话的全部消息 */
  function clearActiveSession() {
    const device = activeDevice.value
    if (!device) return
    const now = Date.now()
    for (const message of activeMessages.value) deletedMessageIds.add(message.id)
    for (const key of deviceKeys(device)) {
      clearedSessionBefore[key] = now
      for (const m of sessions.value[key] || []) messageSessionIndex.delete(m.id)
      sessions.value[key] = []
    }
    useUnreadStore().clearLan(deviceKeys(device))
    persistMessageTombstones()
    persist()
  }

  function checkFirstHint(): boolean {
    if (typeof localStorage === 'undefined') return false
    const shown = localStorage.getItem(FIRST_HINT_KEY)
    if (shown === '1') return false
    localStorage.setItem(FIRST_HINT_KEY, '1')
    firstHintVisible.value = true
    return true
  }

  function closeFirstHint() {
    firstHintVisible.value = false
  }

  /** 取消传输（发送中随时终止） */
  async function cancelTransfer(id: string) {
    await invoke('lan_cancel', { id })
    patchTransfer(id, { status: 'cancelled' })
  }

  /** 暂停传输 */
  async function pauseTransfer(id: string) {
    await invoke('lan_pause', { id })
    patchTransfer(id, { status: 'paused' })
  }

  /** 恢复暂停的传输 */
  async function resumeTransfer(id: string) {
    await invoke('lan_resume', { id })
    patchTransfer(id, { status: 'receiving' })
  }

  /** 断点续传：从中断处重发 */
  async function retryTransfer(id: string) {
    const t = await invoke<LanTransfer>('lan_retry', { id })
    upsertTransfer(t)
    return t
  }

  /** 手机系统分享入口传入的待选设备文件路径（由全局设备选择框处理） */
  const pendingSharePaths = ref<string[]>([])

  /**
   * 手机相册/文件管理器「分享到 JC Shell」：路径由原生复制到应用私有目录后经 deep-link 传入。
   * 不默认发给第一个设备，先弹全局设备选择框（含离线设备，发送成功后再进入目标会话）。
   */
  async function consumeSharePaths(paths: string[]) {
    await ready
    await refresh()
    await loadPersistedState()
    await syncUiDevices()
    pendingSharePaths.value = paths
  }

  function retainPendingShare(paths: string[]) {
    pendingSharePaths.value = [...paths]
  }

  function clearPendingShare() { pendingSharePaths.value = [] }

  return {
    running, selfInfo, devices, selectableDevices, orderedDevices, transfers, incomingPrompt, loading, errorMsg, firstHintVisible,
    activeDeviceId, sessions, deviceAliases, onlineDeviceCount, activeDevice, activeMessages, isMobile: isMobileWebview(),
    getDeviceAlias, setDeviceAlias, forgetDevice,
    pendingSharePaths, ready, hydrated,
    bootstrap, dispose, refresh, selectDevice, enterTransferPage, revealSession, markActiveSessionRead, markAllSessionsRead, sendText, sendFile, sendFileBytes, sendPerfLog, openPerfLog, dismissPrompt,
    deleteMessage, clearActiveSession, checkFirstHint, closeFirstHint,
    cancelTransfer, pauseTransfer, resumeTransfer, retryTransfer, consumeSharePaths,
    retainPendingShare, clearPendingShare,
  }
})

/**
 * 移动端相机/文件选择器返回的图片先降采样再走 base64 IPC。
 * 原生相册走的是路径直连（sendFile），不会经过这里；解码失败时回退原文件，绝不阻断发送。
 */
function prepareMobileImage(file: File): Promise<File> {
  if (!isMobileWebview() || !file.type.startsWith('image/') || file.size <= 1024 * 1024) {
    return Promise.resolve(file)
  }
  return new Promise<File>((resolve) => {
    const url = URL.createObjectURL(file)
    const img = new Image()
    let done = false
    // 大图解码 / canvas.toBlob 在个别 ROM 上不回调，超时后直接发原文件，绝不阻断发送。
    const timer = setTimeout(() => finish(file), 8000)
    const finish = (result: File) => {
      if (done) return
      done = true
      clearTimeout(timer)
      URL.revokeObjectURL(url)
      resolve(result)
    }
    img.onload = () => {
      try {
        const maxEdge = 1600
        const width = img.naturalWidth || img.width
        const height = img.naturalHeight || img.height
        const scale = Math.min(1, maxEdge / Math.max(width, height))
        const canvas = document.createElement('canvas')
        canvas.width = Math.max(1, Math.round(width * scale))
        canvas.height = Math.max(1, Math.round(height * scale))
        const ctx = canvas.getContext('2d')
        if (!ctx) { finish(file); return }
        ctx.drawImage(img, 0, 0, canvas.width, canvas.height)
        const mime = file.type === 'image/png' ? 'image/png' : 'image/jpeg'
        canvas.toBlob((blob) => {
          if (!blob) { finish(file); return }
          const base = file.name.replace(/\.[^.]+$/, '') || 'image'
          const name = base + (mime === 'image/png' ? '.png' : '.jpg')
          finish(new File([blob], name, { type: mime }))
        }, mime, mime === 'image/jpeg' ? 0.82 : undefined)
      } catch {
        finish(file)
      }
    }
    img.onerror = () => finish(file)
    img.src = url
  })
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      const result = String(reader.result || '')
      resolve(result.includes(',') ? result.slice(result.indexOf(',') + 1) : result)
    }
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
  })
}
