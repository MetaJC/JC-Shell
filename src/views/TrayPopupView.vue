<!--
  Copyright 2024-2026 OpenJC (https://www.openjc.cc)
  Licensed under the Apache License, Version 2.0
-->
<template>
  <div
    v-if="items.length > 0"
    class="tp-root"
    @mouseenter="onHover"
    @mouseleave="onLeave"
  >
    <div class="tp-card">
      <ul class="tp-list">
        <li
          v-for="item in items"
          :key="item.key"
          class="tp-row"
          :title="item.name"
          @click.stop="openSession(item)"
        >
          <span class="tp-avatar">
            <span class="tp-avatar-inner">
              <OsLogo :platform="item.platform" />
            </span>
            <span class="tp-badge">{{ item.count > 99 ? '99+' : item.count }}</span>
          </span>
          <span class="tp-name">{{ item.name }}</span>
        </li>
      </ul>
    </div>
  </div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import OsLogo from '@/components/lan/OsLogo.vue'

interface TrayUnreadItem {
  key: string
  name: string
  platform: string
  count: number
}

const items = ref<TrayUnreadItem[]>([])
let unlistenItems: UnlistenFn | null = null

function onHover(): void {
  void invoke('tray_popup_hover').catch(() => { /* ignore */ })
}

function onLeave(): void {
  void invoke('tray_popup_leave').catch(() => { /* ignore */ })
}

function openSession(item: TrayUnreadItem): void {
  void invoke('tray_popup_open_session', { key: item.key }).catch(() => { /* ignore */ })
}

onMounted(async () => {
  document.documentElement.classList.add('tray-popup-win')
  document.documentElement.style.background = 'transparent'
  document.body.style.background = 'transparent'
  try {
    unlistenItems = await listen<TrayUnreadItem[]>('tray-popup-items', (e) => {
      items.value = e.payload || []
    })
  } catch { /* ignore */ }
  try {
    items.value = await invoke<TrayUnreadItem[]>('tray_popup_get_items')
  } catch { /* ignore */ }
})

onBeforeUnmount(() => {
  document.documentElement.classList.remove('tray-popup-win')
  unlistenItems?.()
})
</script>

<style>
/* 非 scoped：透明窗口必须让 html/body/#app 全透明，避免圆角外露出白底/黑底方块 */
html.tray-popup-win,
html.tray-popup-win body,
html.tray-popup-win #app {
  background: transparent !important;
  background-color: transparent !important;
  margin: 0 !important;
  padding: 0 !important;
  overflow: hidden !important;
  width: 100% !important;
  height: 100% !important;
}
</style>

<style scoped>
.tp-root {
  box-sizing: border-box;
  width: 100vw;
  height: 100vh;
  padding: 10px;
  background: transparent !important;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  user-select: none;
  -webkit-user-select: none;
}

.tp-card {
  background: #2b2b2b;
  border-radius: 10px;
  border: 1px solid rgba(255, 255, 255, 0.09);
  box-shadow: 0 8px 28px rgba(0, 0, 0, 0.45);
  overflow: hidden;
  max-height: calc(100vh - 20px);
  display: flex;
  flex-direction: column;
}

.tp-list {
  list-style: none;
  margin: 0;
  padding: 4px 6px;
  overflow-y: auto;
}

.tp-row {
  display: flex;
  align-items: center;
  gap: 12px;
  height: 48px;
  padding: 0 10px;
  border-radius: 7px;
  cursor: pointer;
  transition: background-color 0.12s ease;
}

.tp-row:hover {
  background: rgba(255, 255, 255, 0.1);
}

.tp-avatar {
  position: relative;
  flex-shrink: 0;
  width: 34px;
  height: 34px;
}

.tp-avatar-inner {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 34px;
  height: 34px;
  border-radius: 8px;
  background: #e9eaee;
  color: #333;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.25);
}

.tp-avatar-inner :deep(.os-logo) {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
}

.tp-avatar-inner :deep(.os-logo svg) {
  width: 24px;
  height: 24px;
}

.tp-badge {
  position: absolute;
  top: -6px;
  right: -9px;
  min-width: 17px;
  height: 17px;
  padding: 0 4px;
  box-sizing: border-box;
  border-radius: 9px;
  background: #fa5151;
  color: #fff;
  font-size: 11px;
  font-weight: 600;
  line-height: 17px;
  text-align: center;
  box-shadow: 0 0 0 1.5px #2b2b2b;
  pointer-events: none;
}

.tp-name {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  color: #eaeaea;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
