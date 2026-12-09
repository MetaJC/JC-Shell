<!--
  Copyright 2024-2026 OpenJC (https://www.openjc.cc)
  
  Licensed under the Apache License, Version 2.0 (the "License");
  you may not use this file except in compliance with the License.
  You may obtain a copy of the License at
  
      http://www.apache.org/licenses/LICENSE-2.0
  
  Unless required by applicable law or agreed to in writing, software
  distributed under the License is distributed on an "AS IS" BASIS,
  WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
  See the License for the specific language governing permissions and
  limitations under the License.
-->

<template>
  <!-- 必须保持 h-full：#app 高度链 html/body → #app → 本节点 → 各窗口 h-full，缺一即整体塌陷 -->
  <div class="h-full w-full">
    <!-- 移动端冷启动启动动画：品牌入场 + 阶段文案，内核就绪后淡出进入主界面 -->
    <div v-if="splashMounted" class="jc-splash" :class="{ 'is-leaving': splashLeaving }">
      <!-- 光晕/双环/Logo 共用同一个锚点，保证 Logo 恒在圆环几何中心 -->
      <div class="jc-splash__stage">
        <div class="jc-splash__glow" aria-hidden="true"></div>
        <div class="jc-splash__ring jc-splash__ring--a" aria-hidden="true"></div>
        <div class="jc-splash__ring jc-splash__ring--b" aria-hidden="true"></div>
        <div class="jc-splash__logo-wrap">
          <img class="jc-splash__logo" src="@/assets/logo.png" alt="JC Shell" />
        </div>
      </div>
      <div class="jc-splash__brand">
        <div class="jc-splash__title">JC Shell</div>
        <div class="jc-splash__tagline">终端 · 文件 · 互传</div>
      </div>
      <div class="jc-splash__status">
        <span class="jc-splash__dots" aria-hidden="true"><i /><i /><i /></span>
        <span class="jc-splash__hint">{{ splashPhase }}</span>
      </div>
    </div>
    <router-view />
    <!-- 全局文件编辑器窗口（文件系统右键"打开"/双击文件触发） -->
    <FileEditorOverlay />
    <!-- 登录状态失效提示（仅曾登录且现已失效时弹出; 首次打开不弹） -->
    <LoginExpiredDialog />
    <!-- 局域网互传：接收端即时提示（微信式，全局渲染） -->
    <LanIncomingPrompt />
    <!-- 系统分享与右键发送：先选设备，成功后再进入对应会话 -->
    <LanSharePicker />
  </div>
</template>

<script setup lang="ts">
/**
 * 应用根节点（路由出口）
 * 作者：JC
 */
import { defineAsyncComponent, onMounted, onBeforeUnmount, ref } from 'vue'
import { ElMessage, ElNotification } from 'element-plus'
import { invoke, isTauriEnv } from '@/api'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { useConsentStore } from '@/stores/consent'
import { useLanTransferStore } from '@/stores/lanTransfer'
import { useDockStore } from '@/stores/dock'
import LanSharePicker from '@/components/lan/LanSharePicker.vue'
import { isAndroidWebview } from '@/utils/platform'
import { installInputContextMenu } from '@/utils/inputContextMenu'

const dock = useDockStore()
const isMainWindow = (() => {
  if (!isTauriEnv()) return true
  try { return getCurrentWindow().label === 'main' } catch { return false }
})()
let unlistenReveal: UnlistenFn | null = null
let unlistenPending: UnlistenFn | null = null
let unlistenDeepLink: UnlistenFn | null = null
let deepLinkTimer: number | null = null
let drainingDeepLinks = false
let drainRequested = false
let notificationWarning: ReturnType<typeof ElNotification> | null = null
let notificationWarningShown = false
let openDndSettings = false

function closeNotificationWarning() {
  notificationWarning?.close()
  notificationWarning = null
}

async function checkMobileNotificationStatus() {
  if (!lan.isMobile) return
  const status = await invoke<{
    permissionGranted: boolean
    channelImportance: number
    dndActive: boolean
  } | null>('lan_notification_status').catch(() => null)
  if (!status) return
  openDndSettings = status.dndActive
  const permissionBlocked = !status.permissionGranted
  const title = permissionBlocked ? '通知权限未开启' : '系统通知被限制'
  const message = permissionBlocked
    ? '系统通知权限未开启，无法弹出消息横幅、响铃或角标。点此检查并允许通知。'
    : status.dndActive
      ? '手机当前处于静音或勿扰模式，可以收到消息，但不会弹出横幅或响铃。点此检查通知设置。'
      : status.channelImportance < 4
        ? '“本地互传消息”通知通道已被关闭或降级。点此重新开启横幅、声音和振动。'
        : ''
  if (!message) {
    closeNotificationWarning()
    return
  }
  // 权限提醒每次软件启动只打扰一次，且自动消失，不再常驻占屏。
  if (notificationWarningShown) return
  notificationWarningShown = true
  closeNotificationWarning()
  notificationWarning = ElNotification({
    title,
    message,
    type: 'warning',
    duration: 8000,
    position: 'top-right',
    customClass: 'jc-mobile-notification-warning',
    onClick: () => {
      closeNotificationWarning()
      void invoke('lan_open_notification_settings', { dnd: openDndSettings }).catch(() => null)
    },
  })
}

async function drainPendingDeepLinks() {
  if (!isMainWindow) return
  if (drainingDeepLinks) {
    drainRequested = true
    return
  }
  drainingDeepLinks = true
  try {
    do {
      drainRequested = false
      const pending = await invoke<string[]>('lan_take_pending_deep_links').catch(() => [])
      for (const url of pending) await handleShareDeepLink(url)
    } while (drainRequested)
  } finally {
    drainingDeepLinks = false
    if (drainRequested) void drainPendingDeepLinks()
  }
}

async function revealTransfer(sessionKey: string) {
  dock.setActivePage('lanTransfer')
  await lan.revealSession(sessionKey)
}

async function downloadReceivedFile(transferId: string) {
  await lan.ready
  try {
    const path = await invoke<string>('lan_download_received', { id: transferId })
    ElMessage.success(`已下载到 ${path}`)
  } catch (e: any) {
    const message = String(e?.message || e)
    if (!message.includes('取消')) ElMessage.error(`下载失败：${message}`)
  }
}

/** 手机相册/文件管理器「分享到 JC Shell」：deep-link 携带本地文件路径，先弹全局设备选择框 */
async function handleShareDeepLink(url: string) {
  try {
    if (!/^jc-shell:\/\/transfer(?:\?|$)/i.test(url)) return
    const queryIndex = url.indexOf('?')
    const params = new URLSearchParams(queryIndex >= 0 ? url.slice(queryIndex + 1) : '')
    // 手机分享失败：Android 9-12 未授予 READ_EXTERNAL_STORAGE 时原生侧通知前端
    if (params.get('shareerror') === 'permission') {
      ElMessage.warning('读取分享文件失败，请到「设置 → 应用 → JC Shell → 权限」允许存储权限后重试')
      return
    }
    const open = params.get('open')
    const download = params.get('download')
    // Windows 文件 Toast：先按 transferId 从共享 DB 下载，再打开对应会话。
    if (download) {
      await downloadReceivedFile(download)
      if (open) await revealTransfer(open)
      return
    }
    // 通知点击：等消息与设备恢复完成后再选中会话，避免被启动流程重置。
    if (open) {
      await revealTransfer(open)
      return
    }
    const share = params.get('share')
    if (!share) return
    const paths = share.split('\u0001').filter(Boolean)
    if (!paths.length) return
    // 全局选择框先接收分享文件；发送成功后再由选择框切到目标会话。
    await lan.consumeSharePaths(paths)
  } catch { /* ignore */ }
}

/** 文件编辑器按需异步加载（CodeMirror 体积较大，不阻塞首屏） */
const FileEditorOverlay = defineAsyncComponent(() => import('@/components/editor/FileEditorOverlay.vue'))
/** 登录失效提示弹窗（社区版功能） */
const LoginExpiredDialog = defineAsyncComponent(() => import('@/components/auth/LoginExpiredDialog.vue'))
/** 局域网互传接收提示（社区版功能） */
const LanIncomingPrompt = defineAsyncComponent(() => import('@/components/lan/LanIncomingPrompt.vue'))

const consent = useConsentStore()
const lan = useLanTransferStore()
/** 移动端主窗口冷启动动画：首屏盖住初始化，内核就绪后淡出进入主界面 */
const splashMounted = ref(lan.isMobile && isMainWindow && !isAndroidWebview())
const splashLeaving = ref(false)
const splashPhase = ref('正在启动…')
const LAN_BOOT_MIN_SPLASH_MS = 1600
/** 内核异常时的兜底：动画最多停留 8 秒，绝不把用户锁在启动页 */
const LAN_BOOT_SPLASH_CAP_MS = 8000
let splashPhaseTimers: number[] = []
function finishSplash() {
  if (!splashMounted.value || splashLeaving.value) return
  splashLeaving.value = true
  splashPhase.value = '准备就绪'
  window.setTimeout(() => { splashMounted.value = false }, 480)
}
// 启动即拉取法律协议配置（供登录/注册表单判断、登录时上送协议版本）
let wakeLock: any = null
async function acquireWakeLock() {
  try {
    const nav = navigator as any
    if (!nav.wakeLock) return
    wakeLock = await nav.wakeLock.request('screen')
  } catch { /* ignore */ }
}
function releaseWakeLock() {
  try { wakeLock?.release?.(); wakeLock = null } catch { /* ignore */ }
}

onMounted(async () => {
  const lanBootStartedAt = performance.now()
  // 互传内核越早开始初始化，冷启动首点互传的等待越短。
  // 不再等 3 个 Tauri listen 注册完才启动，那段 IPC 往返在冷启动时也要耗时。
  void lan.bootstrap().finally(() => {
    console.info(`[boot] 互传内核初始化耗时 ${Math.round(performance.now() - lanBootStartedAt)}ms`)
  })
  // 启动动画至少展示完整入场，等互传内核就绪后淡出放用户进主界面；
  // 阶段文案让等待有反馈，超时兜底保证内核异常时也能进入应用。
  if (splashMounted.value) {
    splashPhaseTimers = [
      window.setTimeout(() => { if (!splashLeaving.value) splashPhase.value = '初始化互传服务…' }, 450),
      window.setTimeout(() => { if (!splashLeaving.value) splashPhase.value = '恢复会话与设备…' }, 1600),
      window.setTimeout(finishSplash, LAN_BOOT_SPLASH_CAP_MS),
    ]
    // 等「内核就绪 + 历史恢复完成」再放用户进主界面：
    // 恢复消息/设备的工作全部发生在动画期间，冷启动首点互传不再撞上恢复负载。
    void Promise.all([
      lan.hydrated,
      new Promise<void>((resolve) => window.setTimeout(resolve, LAN_BOOT_MIN_SPLASH_MS)),
    ]).then(finishSplash)
  }
  installInputContextMenu()
  void consent.fetchConfig()
  // 先注册监听再消费深链队列，避免冷启动通知在监听建立前被漏掉。
  unlistenPending = await listen('lan:pending-send', () => dock.setActivePage('lanTransfer')).catch(() => null)
  unlistenReveal = await listen<{ sessionKey?: string }>('lan:reveal-transfer', (e) => {
    if (e.payload?.sessionKey) void revealTransfer(e.payload.sessionKey)
  }).catch(() => null)
  unlistenDeepLink = await listen<string>('lan:deep-link', () => {
    // Rust 先入队再发事件，统一从队列消费，避免热启动重复处理。
    void drainPendingDeepLinks()
  }).catch(() => null)
  void drainPendingDeepLinks()
  if (lan.isMobile) deepLinkTimer = window.setInterval(() => void drainPendingDeepLinks(), 1000)
  // 系统通知权限：PC 切到后台也要收到互传消息 Toast，移动端同理，
  // 因此不再限定平台，一律在启动时申请（用户拒绝后不再反复弹权限框）。
  if (typeof Notification !== 'undefined' && Notification.permission === 'default') {
    void Notification.requestPermission()
  }
  // 移动端：首次进入时先说明用途再弹系统授权框（通知/后台保活所需）
  if (lan.isMobile) {
    void checkMobileNotificationStatus()
    void acquireWakeLock()
    document.addEventListener('visibilitychange', onVisibility)
  }
})

function onVisibility() {
  if (document.visibilityState === 'visible' && lan.isMobile) {
    // 兜底：系统权限弹窗/原生视频播放器/返回桌面期间，扫码页可能没走完卸载，
    // 透明的 html/body/#app 会让 WebView 露出黑色窗口背景。回前台时若扫码页已不存在，
    // 立即清除透明类，避免用户看到黑屏且必须杀进程。
    if (!document.querySelector('.m-qrscan')) {
      document.documentElement.classList.remove('jc-qrscan-active')
      // 扫码用 windowed 模式把 WebView 背景设成了透明且不会自己还原：
      // 透明背景 + 任意一帧不绘制 = 整屏黑。回前台时顺手还原成应用底色。
      void invoke('lan_restore_webview_bg').catch(() => { /* 非移动端忽略 */ })
    }
    void acquireWakeLock()
    void checkMobileNotificationStatus()
  }
}
onBeforeUnmount(() => {
  splashPhaseTimers.forEach((t) => window.clearTimeout(t))
  if (deepLinkTimer !== null) window.clearInterval(deepLinkTimer)
  unlistenReveal?.(); unlistenPending?.(); unlistenDeepLink?.()
  lan.dispose()
  releaseWakeLock()
  closeNotificationWarning()
  document.removeEventListener('visibilitychange', onVisibility)
})
</script>
