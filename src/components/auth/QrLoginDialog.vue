<template>
  <!-- 扫码登录页：Teleport 覆盖整个窗口，样式参考常见桌面端扫码登录页 -->
  <Teleport to="body">
    <div v-if="store.visible" class="qr-login-overlay">
      <button class="qr-close" title="关闭" @click="store.close()">×</button>

      <div class="qr-card">
        <div class="qr-brand">
          <svg viewBox="0 0 40 40" width="38" height="38" aria-hidden="true">
            <rect x="2" y="2" width="36" height="36" rx="10" fill="url(#qrg)"/>
            <defs><linearGradient id="qrg" x1="0" y1="0" x2="1" y2="1">
              <stop offset="0" stop-color="#7c5cff"/><stop offset="1" stop-color="#22c1c3"/>
            </linearGradient></defs>
            <path d="M12 12h7v7h-7zM21 12h7v7h-7zM12 21h7v7h-7z" fill="#fff" opacity=".95"/>
            <path d="M22 22h5v5h-5z" fill="#fff" opacity=".6"/>
          </svg>
          <span class="qr-brand-text">JC<br/>SHELL</span>
        </div>

        <h2 class="qr-title">{{ t('qrLogin.title') }}</h2>

        <div class="qr-image-wrap" :class="{ 'is-dim': !store.isActive && store.phase !== 'confirmed' }">
          <img v-if="store.qrDataUrl" :src="store.qrDataUrl" :alt="t('qrLogin.title')" class="qr-image" />
          <div v-else class="qr-loading">{{ t('common.loading') }}</div>
          <div v-if="store.phase === 'expired' || store.phase === 'cancelled' || store.phase === 'error'" class="qr-refresh-mask">
            <span>{{ store.phase === 'error' ? t('qrLogin.error') : t('qrLogin.expired') }}</span>
            <button class="qr-refresh-btn" @click="store.refresh()">{{ t('qrLogin.refresh') }}</button>
          </div>
          <div v-else-if="store.phase === 'confirmed'" class="qr-success-mask">
            <span class="qr-success-icon">✓</span>
            <span>{{ t('qrLogin.confirmed') }}</span>
          </div>
        </div>

        <div class="qr-status">
          <template v-if="store.phase === 'waiting'">
            <span class="qr-spinner"></span>
            <span>{{ t('qrLogin.tip') }} · {{ store.secondsLeft }}s</span>
          </template>
          <template v-else-if="store.phase === 'scanned'">
            <span class="qr-dot scanned"></span>
            <span>{{ t('qrLogin.scanned') }}</span>
          </template>
          <template v-else-if="store.phase === 'confirmed'">
            <span class="qr-dot ok"></span>
            <span>{{ store.nickname ? `${store.nickname} · ` : '' }}{{ t('qrLogin.confirmed') }}</span>
          </template>
          <template v-else>
            <span class="qr-dot"></span>
            <span>{{ store.phase === 'error' ? store.errorMsg : t('qrLogin.expired') }}</span>
          </template>
        </div>

        <div class="qr-divider"><span>{{ t('qrLogin.other') }}</span></div>
        <div class="qr-other">
          <button class="qr-other-btn" @click="onPhoneLogin">
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
              <rect x="6" y="2" width="12" height="20" rx="2"/><line x1="11" y1="18" x2="13" y2="18"/>
            </svg>
            <span>{{ t('qrLogin.phone') }}</span>
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
/**
 * PC 扫码登录页面
 * 作者：JC
 * 二维码由后端下发 ticket 经前端 qrcode 渲染；手机 APP 扫码确认后自动登录（token 由 Rust 持久化）。
 */
import { useQrLoginStore } from '@/stores/qrLogin'
import { useAuthStore } from '@/stores/auth'
import { useI18nStore } from '@/stores/i18n'

const store = useQrLoginStore()
const auth = useAuthStore()
const i18n = useI18nStore()
const t = (key: string) => i18n.t(key)

/** 切换到手机号网页授权登录（沿用现有 OAuth 流程，关闭本页） */
function onPhoneLogin() {
  store.close()
  void auth.startLogin()
}
</script>

<style scoped>
.qr-login-overlay {
  position: fixed; inset: 0; z-index: 1300;
  display: flex; align-items: center; justify-content: center;
  background: rgba(6, 10, 20, .72); backdrop-filter: blur(4px);
}
.qr-close {
  position: absolute; top: 20px; right: 24px;
  width: 32px; height: 32px; border: none; border-radius: 50%;
  background: rgba(255,255,255,.12); color: #fff; font-size: 22px; line-height: 1; cursor: pointer;
}
.qr-close:hover { background: rgba(255,255,255,.25); }
.qr-card {
  width: 380px; max-height: 94vh; overflow-y: auto;
  padding: 26px 30px 22px; border-radius: 16px;
  background: var(--jc-bg-panel, #1f2430); border: 1px solid var(--jc-border, #333);
  box-shadow: 0 18px 60px rgba(0,0,0,.5);
  display: flex; flex-direction: column; align-items: center;
}
.qr-brand { display: flex; align-items: center; gap: 10px; margin-bottom: 16px; }
.qr-brand-text { font-size: 21px; font-weight: 800; line-height: .95; letter-spacing: .5px; color: var(--jc-text, #f5f5f5); }
.qr-title { margin: 0 0 16px; font-size: 17px; font-weight: 600; color: var(--jc-text, #f5f5f5); }
.qr-image-wrap {
  position: relative; width: 240px; height: 240px; padding: 8px;
  background: #fff; border-radius: 8px; display: flex; align-items: center; justify-content: center;
}
.qr-image { width: 100%; height: 100%; image-rendering: pixelated; }
.qr-loading { color: #555; font-size: 13px; }
.is-dim .qr-image { opacity: .25; }
.qr-refresh-mask, .qr-success-mask {
  position: absolute; inset: 0; background: rgba(255,255,255,.93);
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 12px;
  color: #1f2937; font-size: 14px; border-radius: 8px; text-align: center; padding: 12px;
}
.qr-refresh-btn {
  padding: 7px 18px; border: none; border-radius: 16px; cursor: pointer;
  background: #4f46e5; color: #fff; font-size: 13px;
}
.qr-refresh-btn:hover { background: #4338ca; }
.qr-success-icon {
  width: 44px; height: 44px; border-radius: 50%; background: #16a34a; color: #fff;
  display: flex; align-items: center; justify-content: center; font-size: 26px;
}
.qr-status {
  display: flex; align-items: center; gap: 7px; min-height: 22px;
  margin: 14px 0 4px; font-size: 12px; color: var(--jc-text-soft, #9ca3af);
}
.qr-spinner {
  width: 13px; height: 13px; border: 2px solid rgba(128,128,128,.35); border-top-color: #6366f1;
  border-radius: 50%; animation: qr-spin .8s linear infinite;
}
@keyframes qr-spin { to { transform: rotate(360deg); } }
.qr-dot { width: 7px; height: 7px; border-radius: 50%; background: #9ca3af; }
.qr-dot.scanned { background: #f59e0b; box-shadow: 0 0 0 3px rgba(245,158,11,.2); }
.qr-dot.ok { background: #22c55e; box-shadow: 0 0 0 3px rgba(34,197,94,.2); }
.qr-divider {
  position: relative; width: 100%; margin: 18px 0 14px; text-align: center;
  border-top: 1px solid var(--jc-border, #333);
}
.qr-divider span {
  position: relative; top: -9px; padding: 0 10px; font-size: 11px;
  background: var(--jc-bg-panel, #1f2430); color: var(--jc-text-muted, #6b7280);
}
.qr-other { display: flex; gap: 10px; }
.qr-other-btn {
  display: flex; flex-direction: column; align-items: center; gap: 5px;
  width: 68px; padding: 9px 0; border-radius: 10px; cursor: pointer;
  border: 1px solid transparent; background: var(--jc-bg-hover, rgba(255,255,255,.06));
  color: var(--jc-text-soft, #9ca3af); font-size: 11px;
}
.qr-other-btn:hover { border-color: var(--jc-accent, #6366f1); color: var(--jc-text, #fff); }
</style>
