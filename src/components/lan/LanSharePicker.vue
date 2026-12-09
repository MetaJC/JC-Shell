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
  <el-dialog v-model="visible" width="min(440px, 92vw)" align-center class="jc-send-picker"
    title="发送到设备" :close-on-click-modal="false" :show-close="!sending"
    :close-on-press-escape="!sending" @update:model-value="onVisibleChange">
    <div class="jc-send-picker-hint">
      <span>选择接收设备</span>
      <span class="jc-send-picker-file" :title="paths[0]">{{ pickedDeviceName }}</span>
    </div>
    <div class="jc-send-picker-list">
      <button v-for="device in store.selectableDevices" :key="device.id" class="jc-send-picker-item"
        :disabled="sending" @click="sendPickedTo(device)">
        <span class="jc-send-picker-icon" aria-hidden="true">
          <el-icon :size="22">
            <template v-if="device.platform === 'Android' || device.platform === 'iOS'"><Picture /></template>
            <template v-else><DocumentCopy /></template>
          </el-icon>
        </span>
        <span class="jc-send-picker-meta">
          <span class="jc-send-picker-name">{{ store.getDeviceAlias(device) || device.name }}</span>
          <span class="jc-send-picker-ip">{{ device.platform }} · {{ device.ip }}</span>
          <span v-if="!device.knownOnly && device.appRunning === false" class="jc-send-picker-ip">应用未运行</span>
        </span>
        <span v-if="device.appRunning === false" class="jc-send-picker-offline">应用未运行</span>
        <span v-else-if="isOffline(device)" class="jc-send-picker-offline">离线暂存</span>
      </button>
      <div v-if="!store.selectableDevices.length" class="jc-send-picker-empty">
        未发现设备。请确认对方已安装 JC Shell 并与本机处于同一网络。
      </div>
      <div v-else class="jc-send-picker-tip">离线设备也可选择：文件会暂存，对方上线后自动发送。</div>
    </div>
    <template #footer>
      <el-button :disabled="sending" @click="visible = false">取消</el-button>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { ElMessage } from 'element-plus'
import { DocumentCopy, Picture } from '@element-plus/icons-vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { invoke, isTauriEnv } from '@/api'
import { useDockStore } from '@/stores/dock'
import { useLanTransferStore, type LanDevice } from '@/stores/lanTransfer'

const isMainWindow = (() => {
  if (!isTauriEnv()) return true
  try { return getCurrentWindow().label === 'main' } catch { return false }
})()
const store = useLanTransferStore()
const dock = useDockStore()
const visible = ref(false)
const paths = ref<string[]>([])
const sending = ref(false)
const source = ref<'share' | 'pending'>('share')
let unlistenPending: UnlistenFn | null = null
let consumingPending = false

const pickedDeviceName = computed(() => {
  const first = paths.value[0] || ''
  const base = first.split(/[\\/]/).pop() || first
  return paths.value.length > 1 ? `${base} 等 ${paths.value.length} 个文件` : base
})

function isOffline(device: LanDevice): boolean {
  const androidCanPull = device.platform.trim().toLowerCase() === 'android' && device.filePull === true
  return device.knownOnly === true || (device.reachable === false && !androidCanPull)
}

function samePath(a: string, b: string): boolean {
  const norm = (p: string) => p.trim().replace(/\//g, '\\').toLowerCase()
  return norm(a) === norm(b)
}

function openPicker(nextPaths: string[], nextSource: 'share' | 'pending') {
  const unique: string[] = []
  for (const p of nextPaths) {
    if (p && !unique.some((existing) => samePath(existing, p))) unique.push(p)
  }
  if (!unique.length) return
  paths.value = unique
  source.value = nextSource
  visible.value = true
}

function onVisibleChange(next: boolean) {
  if (next || sending.value) return
  paths.value = []
  if (source.value === 'share') store.clearPendingShare()
}

watch(() => store.pendingSharePaths, (next) => {
  if (isMainWindow && next.length) openPicker(next, 'share')
}, { deep: true, immediate: true })

async function consumePendingSend() {
  if (!isMainWindow || consumingPending) return
  consumingPending = true
  try {
    const incoming = await invoke<string[]>('lan_take_pending_send').catch(() => [])
    if (!incoming.length) return
    // 弹出选择器后，资源管理器可能继续启动后续进程；此时要合并而不是丢弃，
    // 否则仍然会出现“只发最后一个/只发第一个”的假象。
    if (visible.value && source.value === 'pending') {
      openPicker([...paths.value, ...incoming], 'pending')
    } else {
      openPicker(incoming, 'pending')
    }
  } finally {
    consumingPending = false
  }
}

function sendPickedTo(device: LanDevice) {
  const selectedPaths = [...paths.value]
  if (sending.value || !selectedPaths.length) return
  sending.value = true
  // 选中设备、开始发送的那一刻就关闭弹窗；文件在后台并发发送，进度由气泡事件更新。
  paths.value = []
  visible.value = false
  if (source.value === 'share') store.clearPendingShare()
  dock.setActivePage('lanTransfer')
  store.selectDevice(device.installationId || device.id)
  void (async () => {
    let sent = 0
    let queued = 0
    let failed = 0
    // 并发发送，避免第一个文件传完后第二个才开始；进度事件按 transfer id 独立更新。
    const results = await Promise.allSettled(selectedPaths.map((path) => store.sendFile(device, path)))
    results.forEach((result) => {
      if (result.status !== 'fulfilled') {
        failed += 1
        return
      }
      const transfer = result.value
      if (transfer.status === 'pending') queued += 1
      else if (transfer.status === 'done') sent += 1
      else failed += 1
    })
    if (queued) ElMessage.info(`${queued} 个文件已暂存，${device.name} 上线后自动发送`)
    else if (sent) ElMessage.success(`已发送到 ${device.name}`)
    if (failed) ElMessage.error(`${failed} 个文件发送失败，可在会话中重试`)
    sending.value = false
  })()
}

onMounted(() => {
  if (!isMainWindow) return
  void consumePendingSend()
  void listen('lan:pending-send', () => void consumePendingSend()).then((unlisten) => {
    unlistenPending = unlisten
  }).catch(() => null)
})

onBeforeUnmount(() => {
  unlistenPending?.()
})
</script>

<style scoped>
.jc-send-picker-hint { display: flex; align-items: center; justify-content: space-between; gap: 12px; font-size: 13px; color: var(--jc-text-muted); margin-bottom: 12px; }
.jc-send-picker-file { max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--jc-text); font-weight: 500; }
.jc-send-picker-list { display: flex; flex-direction: column; gap: 10px; max-height: 320px; overflow-y: auto; padding: 2px; }
.jc-send-picker-item { display: flex; align-items: center; gap: 0; width: 100%; min-height: 60px; padding: 14px 16px; border: 1px solid var(--jc-border); border-radius: 10px; background: var(--jc-bg-panel); color: var(--jc-text); cursor: pointer; text-align: left; transition: border-color .15s, background .15s; }
/* 不依赖 flex gap（部分老 WebView 不生效）：相邻项之间显式留出间距 */
.jc-send-picker-item + .jc-send-picker-item { margin-top: 10px; }
.jc-send-picker-item:hover:not(:disabled) { border-color: var(--jc-accent, #409eff); background: var(--jc-hover, rgba(128,128,128,.08)); }
.jc-send-picker-item:disabled { opacity: .45; cursor: not-allowed; }
.jc-send-picker-icon { flex-shrink: 0; display: inline-flex; align-items: center; justify-content: center; width: 24px; height: 24px; margin-right: 12px; color: var(--jc-text-muted); }
.jc-send-picker-meta { display: flex; flex-direction: column; gap: 4px; min-width: 0; line-height: 1.35; }
.jc-send-picker-name { font-size: 14px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.jc-send-picker-ip { font-size: 12px; color: var(--jc-text-muted); }
.jc-send-picker-offline { margin-left: auto; font-size: 12px; color: #e6a23c; }
.jc-send-picker-empty { padding: 24px 12px; text-align: center; font-size: 13px; color: var(--jc-text-muted); line-height: 1.7; }
.jc-send-picker-tip { padding: 4px 12px 10px; font-size: 12px; color: var(--jc-text-muted); line-height: 1.5; }
</style>
