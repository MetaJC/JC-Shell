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
  <div class="m-page m-profile">
    <!-- ===== 账号卡片 ===== -->
    <div class="m-card m-profile__account">
      <button class="m-profile__avatar" :class="{ 'is-logging-in': auth.isLoggingIn }" @click="onAvatarClick">
        <img v-if="avatarUrl" :src="avatarUrl" alt="avatar" />
        <span v-else-if="auth.isLoggingIn" class="m-profile__spin" />
        <el-icon v-else :size="26"><UserFilled /></el-icon>
      </button>
      <div class="m-profile__ident">
        <div class="m-profile__name">{{ displayName }}</div>
        <div class="m-profile__meta">{{ metaText }}</div>
      </div>
      <span v-if="isLoggedIn && points !== null" class="m-profile__points">{{ t('profile.points') }} {{ points }}</span>
      <button v-if="capQrScanLogin" class="m-profile__qr" :title="t('profile.scanLogin')" @click.stop="showQrScan = true">
        <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
          <path d="M4 9V4h5"/>
          <path d="M20 9V4h-5"/>
          <path d="M4 15v5h5"/>
          <path d="M20 15v5h-5"/>
          <path d="M8 12h8"/>
        </svg>
      </button>
    </div>

    <!-- ===== 分组长列表（分组只做视觉切分，不参与交互） ===== -->
    <div v-for="group in groups" :key="group.title" class="m-group">
      <div class="m-group__title">{{ group.title }}</div>
      <div
        v-for="cell in group.cells"
        :key="cell.key"
        class="m-cell"
        role="button"
        tabindex="0"
        @click="cell.onClick"
        @keydown.enter.prevent="cell.onClick"
      >
        <el-icon :size="18" class="m-cell__icon"><component :is="cell.icon" /></el-icon>
        <span class="m-cell__label">{{ cell.label }}</span>
        <el-switch
          v-if="cell.switch"
          class="m-cell__switch"
          :model-value="cell.switch.checked"
          :loading="cell.switch.loading"
          @click.stop
          @change="onSwitchChange(cell, $event)"
        />
        <template v-else>
          <span v-if="cell.value" class="m-cell__value" :class="{ 'm-cell__value--warn': cell.valueWarn }">{{ cell.value }}</span>
          <el-icon :size="14" class="m-cell__arrow"><ArrowRight /></el-icon>
        </template>
      </div>
    </div>

    <!-- 登录态错误提示（验证码超时 / 网络失败等，由 auth store 统一给出文案）。
         紧跟登录按钮上方，让用户点完登录立刻看到失败原因。 -->
    <div v-if="auth.errorMsg" class="m-profile__error">
      <span>{{ auth.errorMsg }}</span>
      <button class="m-profile__error-close" @click="auth.clearError()">&times;</button>
    </div>

    <!-- 账号操作：放在页面最下面（手机 App 惯例：信息列在上方，账号动作沉底）。
         未登录→登录；登录中→取消；已登录→退出登录 -->
    <div class="m-profile__actions">
      <el-button v-if="auth.isLoggingIn" class="m-btn-block" @click="auth.cancelLogin()">
        {{ t('user.menu.cancelLogin') }}
      </el-button>
      <el-button v-else-if="!isLoggedIn && !capPhoneLogin" type="primary" class="m-btn-block" @click="auth.startLogin()">
        {{ t('user.menu.login') }}
      </el-button>
      <el-button v-else-if="!isLoggedIn && capPhoneLogin" type="primary" class="m-btn-block" @click="showPhoneLogin = true">
        {{ t('user.menu.login') }}
      </el-button>
      <el-button v-else class="m-btn-block" @click="onLogout">{{ t('user.menu.logout') }}</el-button>
    </div>

    <MobilePhoneLogin v-model:visible="showPhoneLogin" />
    <MobileQrLogin v-model:visible="showQrScan" @need-login="showPhoneLogin = true" />
  </div>
</template>

<script setup lang="ts">
/**
 * 移动端「我的」页（底部导航第 5 项）
 * 作者：JC
 *
 * 移动端没有桌面顶部的「文件/编辑/视图/终端/工具/帮助」菜单栏（手机宽度挤不下），
 * 所有账号与设置类入口统一收敛到这一页，等价于手机 App 的「我的」。
 *
 * 设计要点：
 *  1. 只做入口聚合与账号操作，具体设置项仍复用桌面端设置面板（openSettings(tab)），
 *     不重复实现一份移动端设置 UI，避免两边配置项长期不同步。
 *  2. 依赖桌面独立窗口的入口（个人中心 / 邀请得积分）用 CAP.multiWindow() 门控 ——
 *     Tauri Android 上所有窗口同处一个 Activity 视图栈，独立窗口会永久盖住主窗口。
 */
import { computed, defineComponent, h, onActivated, onMounted, onUnmounted, ref, markRaw, watch, type Component } from 'vue'
import { invoke } from '@/api'
import { ElMessage, ElMessageBox } from 'element-plus'
import {
  ArrowRight, Bell, Brush, InfoFilled, Lock, Monitor, Refresh, Setting, User, UserFilled,
} from '@element-plus/icons-vue'
import { useAuthStore } from '@/stores/auth'
import { useAppStore, type ThemeMode } from '@/stores/app'
import { useI18nStore, type Locale } from '@/stores/i18n'
import { useUpdateStore } from '@/stores/update'
import { useSettingsStore } from '@/stores/settings'
import { openSettings } from '@/composables/useSettingsOpener'
import { lockAppIfPossible } from '@/composables/useLockApp'
import {
  openNotificationSettings, refreshNotificationPermission, requestNotificationAccess,
} from '@/composables/useNotificationPermission'
import { CAP } from '@/utils/platform'
import MobilePhoneLogin from '@/components/pages/mobile/MobilePhoneLogin.vue'
import MobileQrLogin from '@/components/pages/mobile/MobileQrLogin.vue'

interface ProfileCell {
  key: string
  label: string
  icon: Component
  /** 右侧补充说明（如当前主题 / 语言），无则不显示 */
  value?: string
  /** 右侧说明用警示色（如未加入电池优化白名单） */
  valueWarn?: boolean
  /** 右侧开关（后台离线接收）：存在时替代「说明文字 + 箭头」 */
  switch?: {
    checked: boolean
    loading?: boolean
    onChange: (next: boolean) => void
  }
  onClick: () => void
}
interface ProfileGroup {
  title: string
  cells: ProfileCell[]
}

/** 语言图标：Element Plus 没有「地球」图标，沿用头像菜单里那枚内联 SVG，保持两端视觉一致 */
const IconGlobe = defineComponent({
  render: () => h('svg', {
    viewBox: '0 0 24 24', width: 18, height: 18, fill: 'none',
    stroke: 'currentColor', 'stroke-width': 1.6, 'stroke-linecap': 'round', 'stroke-linejoin': 'round',
  }, [
    h('circle', { cx: 12, cy: 12, r: 9 }),
    h('path', { d: 'M3 12h18' }),
    h('path', { d: 'M12 3a15 15 0 0 1 0 18' }),
    h('path', { d: 'M12 3a15 15 0 0 0 0 18' }),
  ]),
})

const auth = useAuthStore()
const app = useAppStore()
const i18n = useI18nStore()
const updateStore = useUpdateStore()
const t = i18n.t

// 移动端用 APP 内手机号登录向导代替桌面端 OAuth 跳转；桌面端此开关恒为 false
const capPhoneLogin = computed(() => CAP.appPhoneLogin())
const capQrScanLogin = computed(() => CAP.appQrScanLogin())
const showPhoneLogin = ref(false)
const showQrScan = ref(false)

// ===== 账号信息 =====
const isLoggedIn = computed(() => auth.state.status === 'authenticated')
const avatarUrl = computed(() => {
  if (auth.state.status === 'authenticated' && auth.state.user.avatar) return auth.state.user.avatar as string
  return ''
})
/** 昵称优先，其次手机号后四位，最后用户名 */
const displayName = computed(() => {
  if (auth.state.status !== 'authenticated') return t('user.notLoggedIn')
  const u = auth.state.user
  if (u.nickname && String(u.nickname).trim()) return String(u.nickname).trim()
  const digits = String(u.phone ?? '').replace(/\D/g, '')
  if (digits.length >= 4) return digits.slice(-4)
  return u.username || t('user.notLoggedIn')
})
const metaText = computed(() => {
  if (auth.state.status !== 'authenticated') return t('profile.loginHint')
  return auth.state.user.username || ''
})

/** AI 助手积分余额（未登录 / 拉取失败不显示） */
const points = ref<number | null>(null)
async function refreshPoints(): Promise<void> {
  if (!isLoggedIn.value) { points.value = null; return }
  try {
    const vo = await invoke<{ balance?: number }>('ai_asset_balance')
    points.value = typeof vo?.balance === 'number' ? vo.balance : null
  } catch {
    points.value = null
  }
}

function onAvatarClick(): void {
  if (isLoggedIn.value || auth.isLoggingIn) return
  if (capPhoneLogin.value) showPhoneLogin.value = true
  else auth.startLogin()
}
function onLogout(): void {
  void ElMessageBox.confirm(t('user.logoutConfirm'), t('user.logoutConfirmTitle'), {
    confirmButtonText: t('common.ok'),
    cancelButtonText: t('common.cancel'),
    type: 'warning' as const,
  }).then(() => auth.logout()).catch(() => { /* 取消 */ })
}

// ===== 设置与系统入口 =====
const themeLabel = computed(() => {
  const m = app.themeMode
  return m === 'light' ? t('theme.light')
    : m === 'dark' ? t('theme.dark')
      : m === 'system' ? t('theme.system')
        : t('theme.eyeCare')
})
const langLabel = computed(() => (i18n.locale === 'en' ? t('user.submenu.en') : t('user.submenu.zhCN')))

/** 主题循环切换（与头像菜单一致：切主题顺便换强调色，避免同色系看不出变化） */
const THEME_CYCLE: ThemeMode[] = ['light', 'dark', 'system', 'eye-care']
function cycleTheme(): void {
  const idx = THEME_CYCLE.indexOf(app.themeMode)
  app.setTheme(THEME_CYCLE[(idx + 1) % THEME_CYCLE.length])
  app.randomizeAccent()
}
function toggleLang(): void {
  const next: Locale = i18n.locale === 'en' ? 'zh-CN' : 'en'
  i18n.setLocale(next)
}
function checkUpdate(): void {
  updateStore.openDialog()
  void updateStore.checkUpdate('manual')
}
function openProfile(): void {
  void invoke('open_profile')
}

// ===== 通知设置 =====
/** 系统通知是否可用；null = 还没探测到（此时不显示「未开启」，避免误报） */
const notifGranted = ref<boolean | null>(null)
const notifLabel = computed(() => (notifGranted.value === null
  ? ''
  : notifGranted.value ? t('profile.notify.on') : t('profile.notify.off')))

async function refreshNotif(): Promise<void> {
  notifGranted.value = await refreshNotificationPermission()
}

/**
 * 未开启 → 先弹系统授权框（Android 13+ 的权限页），仍被拒就跳系统通知设置；
 * 已开启 → 直接进系统通知设置，方便用户改通道或关掉。
 */
async function onNotifyCell(): Promise<void> {
  if (notifGranted.value === true) {
    await openNotificationSettings()
    return
  }
  const ok = await requestNotificationAccess()
  notifGranted.value = ok ? true : await refreshNotificationPermission()
  if (ok) ElMessage.success(t('profile.notify.enabled'))
}

// ===== 后台离线接收（开关 + 权限/白名单引导） =====
const settingsStore = useSettingsStore()
/** 用户设置：「切到后台后保持互传连接」 */
const keepaliveOn = computed(() => settingsStore.settings.keepaliveInBackground)
const keepaliveBusy = ref(false)

interface BackgroundStatus {
  notificationsGranted: boolean
  batteryOptimizationIgnored: boolean
  serviceActive?: boolean
}
/** 系统侧真实状态（通知授权 + 电池优化白名单），用于状态提示与开关引导 */
const bgStatus = ref<BackgroundStatus | null>(null)
/** 刚发起过白名单授权，回到应用时若仍未加入则提醒一次 */
let whitelistReturnPending = false

async function refreshBackgroundStatus(): Promise<void> {
  try {
    bgStatus.value = await invoke<BackgroundStatus>('lan_background_status')
  } catch {
    bgStatus.value = null
  }
}

const keepaliveValue = computed(() => {
  if (!keepaliveOn.value) return t('profile.notify.keepaliveOff')
  const st = bgStatus.value
  if (!st) return ''
  if (!st.notificationsGranted) return t('profile.notify.keepaliveNeedNotif')
  if (!st.batteryOptimizationIgnored) return t('profile.notify.keepaliveNeedWhitelist')
  return t('profile.notify.keepaliveOn')
})
const keepaliveValueWarn = computed(() => {
  if (!keepaliveOn.value || !bgStatus.value) return false
  return !bgStatus.value.notificationsGranted || !bgStatus.value.batteryOptimizationIgnored
})

function onSwitchChange(cell: ProfileCell, val: boolean | string | number): void {
  cell.switch?.onChange(Boolean(val))
}

/**
 * 开启前的系统前提：通知权限 → 电池优化白名单。
 *  - 缺通知权限：先弹系统权限框，被拒则跳系统通知设置页；
 *  - 未加入白名单：调起系统「忽略电池优化」授权弹窗，不支持时由原生回退到对应设置页。
 * 返回 false 表示通知权限没拿到，不应把开关置为开启。
 */
async function ensureKeepalivePrerequisites(): Promise<boolean> {
  await refreshNotif()
  if (notifGranted.value !== true) {
    const ok = await requestNotificationAccess()
    notifGranted.value = ok ? true : await refreshNotificationPermission()
    if (!ok) {
      ElMessage.warning(t('profile.notify.keepaliveNeedNotifHint'))
      return false
    }
  }
  await refreshBackgroundStatus()
  if (bgStatus.value && !bgStatus.value.batteryOptimizationIgnored) {
    try {
      const r = await invoke<{ shown?: boolean }>('lan_request_battery_exemption')
      if (r?.shown) {
        whitelistReturnPending = true
        ElMessage.info(t('profile.notify.keepaliveWhitelistHint'))
      }
    } catch (e: any) {
      ElMessage.warning(String(e?.message || e))
      return false
    }
  }
  return true
}

async function applyKeepaliveSetting(next: boolean): Promise<void> {
  settingsStore.settings.keepaliveInBackground = next
  try {
    await invoke('lan_keepalive_config', { bgEnabled: next })
  } catch (e: any) {
    ElMessage.warning(String(e?.message || e))
  }
  void refreshBackgroundStatus()
}

async function onKeepaliveToggle(next: boolean): Promise<void> {
  if (keepaliveBusy.value || next === keepaliveOn.value) return
  keepaliveBusy.value = true
  try {
    if (next) {
      const ok = await ensureKeepalivePrerequisites()
      if (!ok) return
      await applyKeepaliveSetting(true)
      ElMessage.success(t('profile.notify.keepaliveEnabled'))
    } else {
      await applyKeepaliveSetting(false)
      ElMessage.success(t('profile.notify.keepaliveDisabled'))
    }
  } finally {
    keepaliveBusy.value = false
    void refreshBackgroundStatus()
  }
}

/** 点击整行：已开启但缺权限/白名单 → 重新引导授权；否则等同切换开关 */
async function onKeepaliveRowClick(): Promise<void> {
  if (keepaliveBusy.value) return
  if (keepaliveOn.value) {
    const st = bgStatus.value
    if (!st) { await refreshBackgroundStatus(); return }
    if (!st.notificationsGranted || !st.batteryOptimizationIgnored) {
      keepaliveBusy.value = true
      try {
        const ok = await ensureKeepalivePrerequisites()
        if (ok) ElMessage.success(t('profile.notify.keepaliveEnabled'))
      } finally {
        keepaliveBusy.value = false
        void refreshBackgroundStatus()
      }
      return
    }
  }
  await onKeepaliveToggle(!keepaliveOn.value)
}

/** 从系统设置页/授权弹窗返回时刷新真实状态 */
async function onVisibilityChange(): Promise<void> {
  if (document.visibilityState !== 'visible') return
  await refreshBackgroundStatus()
  void refreshNotif()
  if (whitelistReturnPending) {
    whitelistReturnPending = false
    if (keepaliveOn.value && bgStatus.value && !bgStatus.value.batteryOptimizationIgnored) {
      ElMessage.warning(t('profile.notify.keepaliveWhitelistMissing'))
    }
  }
}

async function onAutostartCell(): Promise<void> {
  try {
    await invoke('lan_open_autostart_settings')
  } catch (e: any) {
    ElMessage.warning(String(e?.message || e))
  }
}

onMounted(() => {
  void refreshNotif()
  void refreshBackgroundStatus()
  document.addEventListener('visibilitychange', onVisibilityChangeHandler)
})
onActivated(() => {
  void refreshNotif()
  void refreshBackgroundStatus()
})
onUnmounted(() => {
  document.removeEventListener('visibilitychange', onVisibilityChangeHandler)
})

/** 具名监听器，卸载时才能正确移除 */
function onVisibilityChangeHandler(): void {
  void onVisibilityChange()
}

const groups = computed<ProfileGroup[]>(() => {
  const appGroup: ProfileGroup = {
    title: t('profile.group.app'),
    cells: [
      { key: 'settings', label: t('user.menu.settings'), icon: markRaw(Setting), onClick: () => void openSettings('general') },
      { key: 'theme', label: t('user.menu.theme'), icon: markRaw(Brush), value: themeLabel.value, onClick: cycleTheme },
      { key: 'lang', label: t('user.menu.lang'), icon: markRaw(IconGlobe), value: langLabel.value, onClick: toggleLang },
    ],
  }
  const accountGroup: ProfileGroup = {
    title: t('profile.group.account'),
    cells: [
      { key: 'account-settings', label: t('settings.menu.account'), icon: markRaw(User), onClick: () => void openSettings('account') },
      { key: 'hosts', label: t('settings.menu.host'), icon: markRaw(Monitor), onClick: () => void openSettings('host') },
    ],
  }
  // 通知：放在「应用」和「系统」之间（按用户要求的分组顺序）
  const notifyGroup: ProfileGroup = {
    title: t('profile.group.notify'),
    cells: [
      {
        key: 'notify',
        label: t('profile.notify.allow'),
        icon: markRaw(Bell),
        value: notifLabel.value,
        onClick: () => void onNotifyCell(),
      },
      {
        key: 'keepalive',
        label: t('profile.notify.keepalive'),
        icon: markRaw(Monitor),
        value: keepaliveValue.value,
        valueWarn: keepaliveValueWarn.value,
        switch: {
          checked: keepaliveOn.value,
          loading: keepaliveBusy.value,
          onChange: (next: boolean) => { void onKeepaliveToggle(next) },
        },
        onClick: () => { void onKeepaliveRowClick() },
      },
      {
        key: 'autostart',
        label: t('profile.notify.autostart'),
        icon: markRaw(Setting),
        onClick: () => void onAutostartCell(),
      },
    ],
  }
  const systemGroup: ProfileGroup = {
    title: t('profile.group.system'),
    cells: [
      { key: 'update', label: t('profile.checkUpdate'), icon: markRaw(Refresh), onClick: checkUpdate },
      { key: 'lock', label: t('profile.lock'), icon: markRaw(Lock), onClick: () => void lockAppIfPossible() },
      { key: 'about', label: t('settings.menu.about'), icon: markRaw(InfoFilled), onClick: () => void openSettings('about') },
    ],
  }
  // 个人中心 / 邀请得积分依赖桌面独立窗口：移动端不展示（见文件头说明）
  if (CAP.multiWindow()) {
    accountGroup.cells.push({
      key: 'profile-window', label: t('user.menu.profile'), icon: markRaw(UserFilled), onClick: openProfile,
    })
  }
  return [accountGroup, appGroup, notifyGroup, systemGroup]
})

// 登录态变化就刷新积分（immediate 覆盖首次进入本页的情况）
watch(isLoggedIn, () => { void refreshPoints() }, { immediate: true })
</script>
