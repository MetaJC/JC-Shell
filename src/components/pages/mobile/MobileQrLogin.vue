<template>
  <Teleport to="body">
    <div v-if="visible" class="m-qrscan" :class="{ 'm-qrscan--blocked': isBlocked, 'm-qrscan--opaque': isOpaque }">
      <!-- 顶部标题栏 -->
      <div class="m-qrscan__top">
        <button class="m-qrscan__back" @click="closePage">‹</button>
        <span class="m-qrscan__title">{{ t('qrScan.title') }}</span>
        <span class="m-qrscan__top-space"></span>
      </div>

      <!--
        取景区：windowed 模式下相机画面被插件塞进 WebView 底下，只有「取景洞」保持透明
        才能看到画面。所以这里用四块实心黑面板把洞口包起来 —— 页面自己的内容（菜单列表、
        卡片）绝不会从洞口透出来，相机没起来时也只是纯黑 + 提示，不会出现
        「扫描框贴在菜单列表上」的错乱观感。
      -->
      <div class="m-qrscan__stage">
        <div class="m-qrscan__pane m-qrscan__pane--top"></div>
        <div class="m-qrscan__mid">
          <div class="m-qrscan__pane m-qrscan__pane--side"></div>
          <div class="m-qrscan__hole">
            <div v-if="!isBlocked" class="m-qrscan__frame">
              <span class="m-qrscan__corner tl"></span>
              <span class="m-qrscan__corner tr"></span>
              <span class="m-qrscan__corner bl"></span>
              <span class="m-qrscan__corner br"></span>
              <div v-if="phase === 'scanning' || phase === 'detected'" class="m-qrscan__laser"></div>
              <div v-if="phase === 'success'" class="m-qrscan__ok">✓</div>
            </div>
          </div>
          <div class="m-qrscan__pane m-qrscan__pane--side"></div>
        </div>
        <div class="m-qrscan__pane m-qrscan__pane--bottom">
          <p class="m-qrscan__tip">{{ tipText }}</p>
        </div>
      </div>

      <!-- 底部操作：任何状态下都有「关闭」，不会再出现只能重新扫描的死路 -->
      <div class="m-qrscan__bottom">
        <button v-if="phase === 'permissionDenied'" class="m-qrscan__btn" @click="openAppSettings">
          {{ t('qrScan.openSettings') }}
        </button>
        <button v-else-if="phase === 'error' || phase === 'loginRequired'" class="m-qrscan__btn" @click="onRetry">
          {{ phase === 'loginRequired' ? t('user.menu.login') : t('qrScan.retry') }}
        </button>
        <button class="m-qrscan__btn m-qrscan__btn--ghost" @click="closePage">
          {{ t('common.cancel') }}
        </button>
      </div>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
/**
 * 移动端扫码登录电脑
 * 作者：JC
 * - 相机：tauri-plugin-barcode-scanner（仅移动端依赖，windowed 模式让相机显示在 WebView 底层）
 * - 插件的 scan() 不会自动弹权限框：必须先 checkPermissions()/requestPermissions()，
 *   否则原生层直接抛 "No permission to use camera. Did you request it yet?"。
 * - 申请权限/失败态移除透明背景并保留「关闭」出口，安卓返回键也按浮层关闭本页。
 * - 若手机端未登录，暂存票据并拉起手机号登录，登录成功后自动确认（见 MobilePhoneLogin）。
 * - 所有样式只在 mobile.css 中以 html.jc-platform-mobile 前缀定义，桌面端零命中。
 */
import { ref, computed, watch, onBeforeUnmount } from 'vue'
import { invoke } from '@/api'
import { useAuthStore } from '@/stores/auth'
import { useQrLoginStore } from '@/stores/qrLogin'
import { useI18nStore } from '@/stores/i18n'
import { isAndroidWebview } from '@/utils/platform'
import { registerOverlayBack } from '@/utils/mobileBack'

const props = defineProps<{ visible: boolean }>()
const emit = defineEmits<{
  (e: 'update:visible', v: boolean): void
  (e: 'need-login'): void
}>()

type ScannerPlugin = typeof import('@tauri-apps/plugin-barcode-scanner')
type Phase = 'permission' | 'scanning' | 'detected' | 'success' | 'error' | 'permissionDenied' | 'loginRequired'

const i18n = useI18nStore()
const t = i18n.t
const auth = useAuthStore()
const qrLogin = useQrLoginStore()

const phase = ref<Phase>('permission')
const errorMsg = ref('')
/** 没有相机画面可透出的状态：整块底板不透明，避免页面看起来卡死 */
const isBlocked = computed(() => phase.value === 'permission' || phase.value === 'permissionDenied' || phase.value === 'error')
/**
 * 相机已收工、但浮层还在（已识别 / 登录成功）：取景洞后没有相机画面了，
 * 必须把洞填成实色，否则会把下层页面（设置菜单）透出来。
 */
const isOpaque = computed(() => phase.value === 'detected' || phase.value === 'success')
const tipText = computed(() => {
  switch (phase.value) {
    case 'permission': return t('qrScan.permissionRequesting')
    case 'permissionDenied': return errorMsg.value || t('qrScan.permissionDenied')
    case 'detected': return t('qrScan.detected')
    case 'success': return t('qrScan.success')
    case 'error': return errorMsg.value || t('qrScan.error')
    case 'loginRequired': return t('qrScan.loginRequired')
    default: return t('qrScan.tip')
  }
})

let scanner: ScannerPlugin | null = null
let cancelScan: (() => Promise<void>) | null = null
let successTimer: ReturnType<typeof setTimeout> | null = null
let watchdog: ReturnType<typeof setTimeout> | null = null
let unregisterBack: (() => void) | null = null
/** 代次：权限弹窗/退出/重复点击后，旧流程的迟到回调不能再改新状态 */
let scanSeq = 0

function setTransparent(on: boolean) {
  const cls = 'jc-qrscan-active'
  if (on) document.documentElement.classList.add(cls)
  else document.documentElement.classList.remove(cls)
}

function clearWatchdog() {
  if (watchdog) { clearTimeout(watchdog); watchdog = null }
}

/**
 * 系统权限弹窗会让 Activity pause/resume。权限同意后立刻 scan()，
 * CameraX 可能在 Activity 尚未恢复时绑定失败；插件 2.5.3 会吞掉该异常，
 * 导致 scan() 的 Promise 永远不 settle（用户看到「卡住」）。
 */
function waitActivityResumed(): Promise<void> {
  if (!document.hidden && document.hasFocus()) return Promise.resolve()
  return new Promise((resolve) => {
    let done = false
    const finish = () => {
      if (done) return
      done = true
      document.removeEventListener('visibilitychange', onVis)
      window.removeEventListener('focus', finish)
      clearTimeout(timer)
      resolve()
    }
    const onVis = () => { if (!document.hidden) finish() }
    const timer = setTimeout(finish, 1500)
    document.addEventListener('visibilitychange', onVis)
    window.addEventListener('focus', finish)
  })
}

/** 动态 import：桌面端不注册该插件，避免 PC 路径加载移动模块 */
async function loadScanner(): Promise<ScannerPlugin> {
  if (!scanner) scanner = await import('@tauri-apps/plugin-barcode-scanner')
  return scanner
}

/**
 * 相机授权。
 *
 * 鸿蒙（Android 兼容层）上的实际坑：
 *  - 插件 scan() 只读权限状态，**不会**自己弹系统框，没权限就直接抛
 *    "No permission to use camera. Did you request it yet?"；
 *  - 用户拒过一次后 Android 就不再弹框（永久拒绝），此时任何 requestPermissions
 *    都会「立刻返回未授权」，表现正是「点了扫码，既没弹框也起不来相机」。
 * 所以流程改成：
 *   1. 先用本应用的 lan_camera_state 读真实状态（granted / canAskAgain / hasCamera）；
 *   2. 没相机硬件 → 直接给明确文案，不再空转；
 *   3. 还能弹框 → 用 lan_request_permission 弹系统框，之后最多复核 6 次；
 *   4. 仍然拿不到 → 进入「去设置」态（用户去系统里手动开，回到前台会自动重试）。
 */
async function ensureCameraPermission(plugin: ScannerPlugin): Promise<boolean> {
  try {
    let state = await readCameraState()
    if (state?.granted) return true
    if (state && state.hasCamera === false) {
      phase.value = 'error'
      errorMsg.value = t('qrScan.noCamera')
      return false
    }
    phase.value = 'permission'
    // 只有「还能弹框」才请求：永久拒绝时再请求也不会出现系统框（这是关键判断）。
    if (!state || state.canAskAgain !== false) {
      await invoke('lan_request_permission', { kind: 'camera' }).catch(() => { /* 拒绝时下面复核会失败 */ })
    }
    // 少数 ROM 的授权结果比回调晚一点点，最多复核 6 次（约 2.1s）
    for (let i = 0; i < 6; i += 1) {
      state = await readCameraState()
      if (state?.granted) return true
      if (i === 0) {
        // 本应用的权限链路没生效时，再用插件自己的请求兜底一次（同样只在能弹框时）
        const pluginState = await plugin.checkPermissions().catch(() => 'granted' as const)
        if (pluginState === 'prompt') {
          await plugin.requestPermissions().catch(() => {})
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 350))
    }
    phase.value = 'permissionDenied'
    errorMsg.value = state?.canAskAgain === false
      ? t('qrScan.permissionBlocked')
      : t('qrScan.permissionNotGranted')
  } catch (e: any) {
    errorMsg.value = e?.message || ''
    phase.value = 'permissionDenied'
    errorMsg.value = errorMsg.value || t('qrScan.permissionDenied')
  }
  return false
}

interface CameraState {
  granted: boolean
  asked: boolean
  canAskAgain: boolean
  hasCamera: boolean
}

async function readCameraState(): Promise<CameraState | null> {
  try {
    return await invoke<CameraState>('lan_camera_state', {}, { timeoutMs: 8000 })
  } catch {
    return null
  }
}

/** 从二维码内容中提取 ticket：支持完整 URL、jc-qr: 前缀或裸票据 */
function extractTicket(content: string): string {
  try {
    const url = new URL(content)
    const t = url.searchParams.get('ticket')
    if (t) return t
  } catch { /* 非 URL，继续尝试其它形式 */ }
  if (content.startsWith('jc-qr:')) return content.slice('jc-qr:'.length)
  return content.trim()
}

async function scanWithWebView(seq: number) {
  const plugin = await loadScanner()
  if (seq !== scanSeq) return null
  cancelScan = plugin.cancel
  if (!(await ensureCameraPermission(plugin))) return null
  if (seq !== scanSeq) return null

  phase.value = 'scanning'
  // 权限弹窗关闭后等 Activity 恢复再开相机：CameraX 在 pause 中绑定会失败，
  // 且插件 2.5.3 会吞掉该异常，scan() 的 Promise 会永远挂起。
  await waitActivityResumed()
  // 再多等一小会儿：部分 ROM 的 resume 回调比 Surface 可用更早
  await new Promise((resolve) => setTimeout(resolve, 250))
  if (seq !== scanSeq) return null
  setTransparent(true)

  // 看门狗：scan() 在「相机绑不上 / hasCamera() 为 false」时既不会 resolve 也不会
  // reject（插件内部把异常吞了），页面会永远停在扫描态——用户感知就是「卡住」。
  // 12 秒还没结果就取消并给出可重试的错误态（等太久用户只会以为死机）。
  watchdog = setTimeout(() => {
    if (seq !== scanSeq) return null
    void cancelScan?.().catch(() => {})
    cancelScan = null
    clearWatchdog()
    setTransparent(false)
    phase.value = 'error'
    errorMsg.value = t('qrScan.timeout')
  }, 12000)

  return plugin.scan({ windowed: true, formats: [plugin.Format.QRCode] })
}

async function startScan() {
  const seq = ++scanSeq
  phase.value = 'permission'
  errorMsg.value = ''
  setTransparent(false)
  clearWatchdog()
  try {
    const scanned = isAndroidWebview()
      ? await invoke<{ content: string }>('lan_scan_qr')
      : await scanWithWebView(seq)
    if (!scanned) return
    clearWatchdog()
    if (seq !== scanSeq) return
    const ticket = extractTicket(scanned.content)
    if (!ticket) {
      phase.value = 'error'
      errorMsg.value = '未识别到有效的登录二维码'
      setTransparent(false)
      return
    }
    phase.value = 'detected'
    await invoke('qr_scan', { ticket })
    await auth.load()
    if (!auth.isAuthenticated) {
      qrLogin.pendingTicket = ticket
      closePage()
      emit('need-login')
      return
    }
    await invoke('qr_confirm', { ticket })
    phase.value = 'success'
    hapticSuccess()
    successTimer = setTimeout(() => closePage(), 1300)
  } catch (e: any) {
    clearWatchdog()
    if (seq !== scanSeq) return
    const msg = String(e?.message ?? e)
    // 用户主动取消扫码属于正常操作，直接关闭页面
    if (e === 'cancel' || /cancel/i.test(msg)) { closePage(); return }
    if (/permission/i.test(msg)) {
      // 插件那句英文原文（No permission to use camera…）不要露给用户，
      // 统一换成中文，并把能自救的入口（去设置）摆出来。
      const state = await readCameraState()
      phase.value = 'permissionDenied'
      errorMsg.value = state?.canAskAgain === false
        ? t('qrScan.permissionBlocked')
        : t('qrScan.permissionNotGranted')
    } else {
      phase.value = 'error'
      errorMsg.value = msg || t('qrScan.error')
    }
    // 相机可能仍在预览：销毁原生扫码并恢复 WebView 背景
    void cancelScan?.().catch(() => {})
    cancelScan = null
    setTransparent(false)
    void restoreWebViewBg()
  }
}

/**
 * 登录成功瞬间的触感反馈（短震一下）。
 * Android WebView 的 navigator.vibrate 依赖 android.permission.VIBRATE，
 * 缺权限时调用会静默失败（不报错也不震），所以权限已写进 AndroidManifest。
 */
function hapticSuccess() {
  try {
    if (typeof navigator !== 'undefined' && typeof navigator.vibrate === 'function') {
      navigator.vibrate(40)
    }
  } catch { /* 不支持 / 无权限 / 用户关闭触感：静默忽略 */ }
}

/** 原生扫码会把 WebView 背景设成透明；结束后必须还原，否则任何一帧不绘制就是整屏黑 */
async function restoreWebViewBg() {
  try { await invoke('lan_restore_webview_bg') } catch { /* 非移动端/命令不可用时忽略 */ }
}

async function openAppSettings() {
  try {
    // 优先用本应用自己的实现：插件那个 Activity 在鸿蒙上不一定能起来
    await invoke('lan_open_app_settings')
  } catch {
    try {
      const plugin = await loadScanner()
      await plugin.openAppSettings()
    } catch (e: any) {
      phase.value = 'error'
      errorMsg.value = e?.message || t('qrScan.error')
    }
  }
}

function onRetry() {
  if (phase.value === 'loginRequired') {
    closePage()
    emit('need-login')
    return
  }
  void startScan()
}

function closePage() {
  scanSeq += 1
  clearWatchdog()
  if (successTimer) { clearTimeout(successTimer); successTimer = null }
  void cancelScan?.().catch(() => {})
  cancelScan = null
  setTransparent(false)
  void restoreWebViewBg()
  unregisterBack?.()
  unregisterBack = null
  phase.value = 'scanning'
  errorMsg.value = ''
  emit('update:visible', false)
}

/** 从系统设置 / 权限弹窗回到前台：权限可能刚被开好，自动接着扫，不用用户再点一次 */
async function resumeIfPermissionFixed() {
  if (!props.visible) return
  if (phase.value !== 'permissionDenied') return
  const state = await readCameraState()
  if (state?.granted) void startScan()
}

watch(() => props.visible, (v) => {
  if (v) {
    phase.value = 'permission'
    errorMsg.value = ''
    setTransparent(false)
    unregisterBack?.()
    // 安卓返回键优先关闭扫码页，而不是退回子页或触发「再次返回退出」
    unregisterBack = registerOverlayBack(() => {
      if (!props.visible) return false
      closePage()
      return true
    })
    document.addEventListener('visibilitychange', onDocVisible)
    void startScan()
  } else {
    scanSeq += 1
    clearWatchdog()
    setTransparent(false)
    document.removeEventListener('visibilitychange', onDocVisible)
    unregisterBack?.()
    unregisterBack = null
  }
})

function onDocVisible() {
  if (document.visibilityState === 'visible') void resumeIfPermissionFixed()
}

onBeforeUnmount(() => {
  scanSeq += 1
  clearWatchdog()
  setTransparent(false)
  document.removeEventListener('visibilitychange', onDocVisible)
  if (successTimer) clearTimeout(successTimer)
  void cancelScan?.().catch(() => {})
  unregisterBack?.()
  unregisterBack = null
})
</script>
