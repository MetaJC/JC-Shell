/**
 * 系统通知权限的统一入口（移动端）。
 *
 * 之前「我的」页没有通知开关、互传页也不知道用户关没关通知，
 * 唯一的提醒是启动时那条 ElNotification，用户既关不掉也改不了。
 *
 * 这里做成模块级单例：启动流程、我的页、互传页读到的是同一份状态，
 * 任何一处拿到授权后其它地方立刻同步。
 */
import { ref } from 'vue'
import { invoke } from '@/api'

/** 系统通知是否可用；null 表示还没探测过（不要当成「已关闭」用） */
export const granted = ref<boolean | null>(null)
/** 本轮运行里是否已经发过消息（互传页用它决定要不要顶部提醒） */
export const sendObserved = ref(false)
/** 「本次安装已经主动申请过一次」的落地标记：卸载即清空，重装第一天再问一次 */
const ASKED_KEY = 'jc.notif.asked'
let inflight: Promise<boolean | null> | null = null

export function notificationAskedBefore(): boolean {
  try {
    return localStorage.getItem(ASKED_KEY) === '1'
  } catch {
    return false
  }
}

export function markNotificationAsked(): void {
  try {
    // r12 那个「不再提示」的旧键已经没用了，顺手清掉，别让它影响新逻辑
    localStorage.setItem(ASKED_KEY, '1')
    localStorage.removeItem('jc.notif.skipPrompt')
  } catch {
    /* 隐私模式下写不进去，忽略即可 */
  }
}

/** 查询当前通知状态；并发调用共用一次请求 */
export async function refreshNotificationPermission(): Promise<boolean | null> {
  if (inflight) return inflight
  inflight = (async () => {
    try {
      const status = await invoke<{ permissionGranted?: boolean } | null>('lan_notification_status')
      granted.value = status ? status.permissionGranted === true : null
    } catch {
      granted.value = null
    } finally {
      inflight = null
    }
    return granted.value
  })()
  return inflight
}

/**
 * 只弹系统权限框，不追加跳设置页。
 * 首次启动用这个：系统框还没答过就直接问，答完是拒就是拒，不要连着把用户拽进设置。
 */
export async function requestNotificationPermissionOnly(): Promise<void> {
  await invoke('lan_request_permission', { kind: 'notifications' }).catch(() => null)
}

/**
 * 尝试拿到通知授权：
 *  1. 先弹系统权限框（Android 13+ 的 POST_NOTIFICATIONS）；
 *  2. 还是没给（被拒 / 已被永久拒绝 / 系统通知总开关关了）→ 跳系统通知设置页。
 * 返回是否最终可用。
 */
export async function requestNotificationAccess(): Promise<boolean> {
  await invoke('lan_request_permission', { kind: 'notifications' }).catch(() => null)
  if ((await refreshNotificationPermission()) === true) return true
  await invoke('lan_open_notification_settings', { dnd: false }).catch(() => null)
  return false
}

/** 跳出系统通知设置页（用户已开启时，用于关闭或调通道） */
export async function openNotificationSettings(): Promise<void> {
  await invoke('lan_open_notification_settings', { dnd: false }).catch(() => null)
}

/** 每发出任何一条消息调一次：互传页据此弹顶部提醒 */
export function noteOutgoingSend(): void {
  sendObserved.value = true
  void refreshNotificationPermission()
}

export function useNotificationPermission() {
  return {
    granted,
    sendObserved,
    refreshNotificationPermission,
    requestNotificationAccess,
    openNotificationSettings,
    noteOutgoingSend,
  }
}