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
 * PC 扫码登录状态：创建票据 → 渲染二维码 → 轮询状态 → 手机确认后由 Rust 保存 token
 * 作者：JC
 */
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import QRCode from 'qrcode'
import { invoke } from '@/api'

export interface QrTicket {
  ticket: string
  qrContent: string
  expiresIn: number
  pollInterval: number
  status: string
}

export interface QrStatus {
  status: 'PENDING' | 'SCANNED' | 'CONFIRMED' | 'CONSUMED' | 'CANCELLED' | 'EXPIRED'
  nickname?: string | null
  avatar?: string | null
  accessToken?: string | null
  refreshToken?: string | null
  expiresIn?: number
  tokenType?: string | null
  scope?: string | null
}

export const useQrLoginStore = defineStore('qrLogin', () => {
  const visible = ref(false)
  const loading = ref(false)
  const ticket = ref('')
  const qrDataUrl = ref('')
  const phase = ref<'waiting' | 'scanned' | 'confirmed' | 'expired' | 'cancelled' | 'error'>('waiting')
  const nickname = ref('')
  const secondsLeft = ref(0)
  const errorMsg = ref('')
  /** 手机扫码后尚未登录：暂存票据，手机登录成功后自动确认 */
  const pendingTicket = ref('')
  const isActive = computed(() => phase.value === 'waiting' || phase.value === 'scanned')

  let pollTimer: ReturnType<typeof setInterval> | null = null
  let tickTimer: ReturnType<typeof setInterval> | null = null
  let expiresAt = 0
  let closeTimer: ReturnType<typeof setTimeout> | null = null

  function stopTimers() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null }
    if (tickTimer) { clearInterval(tickTimer); tickTimer = null }
  }

  async function createTicket() {
    stopTimers()
    loading.value = true
    errorMsg.value = ''
    try {
      const t = await invoke<QrTicket>('qr_login_create', { platform: 'desktop' })
      ticket.value = t.ticket
      qrDataUrl.value = await QRCode.toDataURL(t.qrContent, {
        width: 240,
        margin: 1,
        errorCorrectionLevel: 'M',
        color: { dark: '#111827', light: '#ffffff' }
      })
      phase.value = 'waiting'
      secondsLeft.value = t.expiresIn
      expiresAt = Date.now() + t.expiresIn * 1000
      pollTimer = setInterval(() => { void poll() }, Math.max(1000, t.pollInterval))
      tickTimer = setInterval(() => {
        secondsLeft.value = Math.max(0, Math.ceil((expiresAt - Date.now()) / 1000))
        if (secondsLeft.value === 0) {
          phase.value = 'expired'
          stopTimers()
        }
      }, 1000)
    } catch (e: any) {
      phase.value = 'error'
      errorMsg.value = e?.message || String(e)
    } finally {
      loading.value = false
    }
  }

  async function poll() {
    if (!ticket.value || !isActive.value) return
    try {
      const s = await invoke<QrStatus>('qr_login_status', { ticket: ticket.value })
      if (s.status === 'CONFIRMED' || s.status === 'CONSUMED') {
        nickname.value = s.nickname || ''
        phase.value = 'confirmed'
        stopTimers()
        // 登录态由 Rust emit auth_state_changed 同步到 auth store；稍停展示成功态再关闭
        closeTimer = setTimeout(() => close(false), 1500)
      } else if (s.status === 'EXPIRED') {
        phase.value = 'expired'
        stopTimers()
      } else if (s.status === 'CANCELLED') {
        phase.value = 'cancelled'
        stopTimers()
      } else if (s.status === 'SCANNED') {
        phase.value = 'scanned'
      }
    } catch (e: any) {
      // 轮询中的瞬时网络错误不打断流程，仅在界面提示，下一轮继续
      errorMsg.value = e?.message || String(e)
    }
  }

  function open() {
    if (visible.value) return
    visible.value = true
    void createTicket()
  }

  /** 关闭页面；未确认时通知后端取消票据 */
  function close(cancel = true) {
    stopTimers()
    if (closeTimer) { clearTimeout(closeTimer); closeTimer = null }
    visible.value = false
    if (cancel && ticket.value && isActive.value) {
      void invoke('qr_login_cancel', { ticket: ticket.value }).catch(() => {})
    }
    ticket.value = ''
    qrDataUrl.value = ''
    nickname.value = ''
    errorMsg.value = ''
    phase.value = 'waiting'
  }

  return {
    visible, loading, ticket, qrDataUrl, phase, nickname, secondsLeft, errorMsg, pendingTicket, isActive,
    open, close, refresh: createTicket
  }
})
