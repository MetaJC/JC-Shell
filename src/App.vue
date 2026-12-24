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
        <!-- LOGO 双通路：CSS ::after 画 base64 背景（兜底），img 直接吃 data URI 字符串常量 -->
        <div class="jc-splash__logo-wrap">
          <img class="jc-splash__logo" :src="JC_SPLASH_LOGO" alt="JC Shell" />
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
    <FileEditorOverlay v-if="!isTrayPopupWindow" />
    <!-- 登录状态失效提示（仅曾登录且现已失效时弹出; 首次打开不弹） -->
    <LoginExpiredDialog v-if="!isTrayPopupWindow" />
    <!-- 局域网互传：接收端即时提示（微信式，全局渲染） -->
    <LanIncomingPrompt v-if="!isTrayPopupWindow" />
    <!-- 系统分享与右键发送：先选设备，成功后再进入对应会话 -->
    <LanSharePicker v-if="!isTrayPopupWindow" />
  </div>
</template>

<script setup lang="ts">
/**
 * 应用根节点（路由出口）
 * 作者：JC
 */
import { defineAsyncComponent, onMounted, onBeforeUnmount, ref } from 'vue'
import { ElMessage } from 'element-plus'
import { invoke, isTauriEnv } from '@/api'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { useConsentStore } from '@/stores/consent'
import { useLanTransferStore } from '@/stores/lanTransfer'
import { useDockStore } from '@/stores/dock'
import LanSharePicker from '@/components/lan/LanSharePicker.vue'
import { isAndroidWebview } from '@/utils/platform'
import { installInputContextMenu } from '@/utils/inputContextMenu'
import { ensureDesktopNotifyPermission } from '@/utils/desktopNotify'
import { JC_SPLASH_LOGO } from '@/assets/logoDataUri'
import {
  markNotificationAsked, notificationAskedBefore, refreshNotificationPermission,
  requestNotificationPermissionOnly,
} from '@/composables/useNotificationPermission'

const dock = useDockStore()
const isMainWindow = (() => {
  if (!isTauriEnv()) return true
  try { return getCurrentWindow().label === 'main' } catch { return false }
})()
const isTrayPopupWindow = (() => {
  if (!isTauriEnv()) return false
  try { return getCurrentWindow().label === 'tray-popup' } catch { return false }
})()
let unlistenReveal: UnlistenFn | null = null
let unlistenPending: UnlistenFn | null = null
let unlistenDeepLink: UnlistenFn | null = null
let deepLinkTimer: number | null = null
let drainingDeepLinks = false
let drainRequested = false
/**
 * 移动端通知：首次安装启动就直接弹系统授权框，不再先弹自家说明弹窗。
 * 只主动申请一次（系统权限框被永久拒绝后再调也是立刻返回，没意义），
 * 之后想开会从「我的 → 通知」或互传页顶部提示条去开启。
 */
async function setupMobileNotifications() {
  if (!lan.isMobile) return
  const granted = await refreshNotificationPermission()
  if (granted === true) return
  if (notificationAskedBefore()) return
  markNotificationAsked()
  await requestNotificationPermissionOnly()
  await refreshNotificationPermission()
}

/**
 * 后台离线接收权限（电池优化白名单 + 常驻原生接收服务）：
 * 与通知授权框错开依次弹，避免 MIUI 把后一个系统弹窗顶掉；自动弹框每安装只触发一次，
 * 之后可随时在「我的 → 通知 → 后台离线接收 / 自启动权限」里重新进入。
 */
async function setupMobileBackgroundKeepalive() {
  if (!lan.isMobile) return
  const KEY = 'jc_bg_perm_asked_v1'
  if (localStorage.getItem(KEY) === '1') return
  localStorage.setItem(KEY, '1')
  await invoke('lan_request_background').catch(() => {})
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
  // 托盘悬停弹窗是轻量透明窗口，不跑主界面互传初始化与全局订阅
  if (isTrayPopupWindow) return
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
  // PC 端：走 Tauri 原生通知插件（macOS=通知中心 / Windows=Toast）。
  // 首次调用会弹系统授权框，授权后 JC Shell 才会出现在「系统设置 → 通知」里，
  // 也才允许在后台收消息时弹横幅；WebView 里的 Web Notification API 是空壳，不再使用。
  if (!lan.isMobile) {
    window.setTimeout(() => void ensureDesktopNotifyPermission(), 1500)
  }
  // 移动端：等开屏动画播完再弹系统通知授权框（权限框直接压动画上会很难看），
  // 不再先弹自家说明弹窗，第一次就是 Android 原生的「允许通知」框。
  if (lan.isMobile) {
    window.setTimeout(() => {
      void setupMobileNotifications().finally(() => {
        window.setTimeout(() => void setupMobileBackgroundKeepalive(), 1200)
      })
    }, 1800)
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
    void setupMobileNotifications()
  }
}
onBeforeUnmount(() => {
  splashPhaseTimers.forEach((t) => window.clearTimeout(t))
  if (deepLinkTimer !== null) window.clearInterval(deepLinkTimer)
  unlistenReveal?.(); unlistenPending?.(); unlistenDeepLink?.()
  if (!isTrayPopupWindow) lan.dispose()
  releaseWakeLock()

  document.removeEventListener('visibilitychange', onVisibility)
})
</script>
