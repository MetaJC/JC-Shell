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
  <!-- 图片内嵌预览 -->
  <el-dialog v-model="previewVisible" :title="store.incomingPrompt?.name || ''" width="min(720px, 92vw)" align-center>
    <div style="text-align: center">
      <img :src="previewUrl" :alt="store.incomingPrompt?.name" style="max-width: 100%; max-height: 70vh; object-fit: contain" />
    </div>
  </el-dialog>

  <!-- 微信式接收提示：offer 到立即弹出，大文件后台续传，环形进度实时刷新 -->
  <Transition name="lan-prompt">
    <div v-if="store.incomingPrompt" class="lan-incoming">
      <div class="lan-incoming__icon">
        <svg viewBox="0 0 44 44" width="40" height="40">
          <circle cx="22" cy="22" r="18" fill="none" stroke="var(--jc-border)" stroke-width="3" />
          <circle
            cx="22" cy="22" r="18" fill="none"
            :stroke="store.incomingPrompt.status === 'done' ? '#67c23a' : 'var(--jc-accent)'"
            stroke-width="3"
            stroke-linecap="round"
            :stroke-dasharray="circumference"
            :stroke-dashoffset="circumference * (1 - ratio)"
            transform="rotate(-90 22 22)"
          />
        </svg>
        <span class="lan-incoming__pct">{{ ratioPercent }}%</span>
      </div>
      <div class="lan-incoming__body">
        <div class="lan-incoming__title">{{ store.incomingPrompt.peerName }} 发来文件</div>
        <div class="lan-incoming__name">{{ store.incomingPrompt.name }}</div>
        <div class="lan-incoming__meta">
          {{ formatSize(store.incomingPrompt.size) }} · {{ statusText }}
        </div>
      </div>
      <div class="lan-incoming__actions">
        <template v-if="store.incomingPrompt.status === 'done'">
          <el-button type="primary" size="small" @click="onPreview">查看</el-button>
          <el-button size="small" @click="onSaveGalleryOrAs">保存</el-button>
        </template>
        <template v-else>
          <el-button size="small" @click="onClose">后台传输</el-button>
        </template>
        <button class="lan-incoming__close" title="关闭" @click="onClose">×</button>
      </div>
    </div>
  </Transition>
</template>

<script setup lang="ts">
/**
 * 接收端即时提示（微信式）：收到对端 offer 时立即弹出，
 * 大文件后台续传、环形进度实时刷新；完成后可直接查看/保存。
 * 作者：JC
 */
import { computed, ref } from 'vue'
import { ElMessage } from 'element-plus'
import { convertFileSrc } from '@tauri-apps/api/core'
import { invoke } from '@/api'
import { useLanTransferStore, type LanTransfer } from '@/stores/lanTransfer'

const store = useLanTransferStore()
const circumference = 2 * Math.PI * 18
const previewUrl = ref('')
const previewVisible = ref(false)
type SaveTarget = { kind: 'local'; path: string } | { kind: 'android'; uri: string }

const ratio = computed(() => {
  const t = store.incomingPrompt
  if (!t || !t.size) return 0
  return Math.min(1, t.received / t.size)
})
const ratioPercent = computed(() => Math.round(ratio.value * 100))
const statusText = computed(() => {
  const t = store.incomingPrompt
  if (!t) return ''
  if (t.status === 'done') return '已接收'
  return '接收中'
})

function formatSize(n: number): string {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}

function onClose() {
  // 仅关闭提示卡片，不中断后台传输
  store.dismissPrompt()
}

async function onPreview() {
  const t = store.incomingPrompt as LanTransfer | null
  if (!t) return
  try {
    if (t.mime.startsWith('image/')) {
      const path = await invoke<string>('lan_local_path', { id: t.id })
      previewUrl.value = convertFileSrc(path)
      previewVisible.value = true
    } else {
      await invoke('lan_open_file', { id: t.id })
    }
  } catch (e: any) {
    ElMessage.error(String(e?.message || e))
  }
}

async function onSaveGalleryOrAs() {
  const t = store.incomingPrompt as LanTransfer | null
  if (!t) return
  try {
    if (t.mime.startsWith('image/')) {
      await invoke('lan_save_to_gallery', { id: t.id })
      ElMessage.success('已保存到图片目录')
    } else {
      const target = await invoke<SaveTarget | null>('lan_pick_save_path', { defaultName: t.name })
      if (!target) return
      const source = t.path || await invoke<string>('lan_local_path', { id: t.id })
      if (target.kind === 'android') {
        await invoke('lan_save_to_uri', { path: source, uri: target.uri })
      } else {
        await invoke('lan_copy_file', { source, target: target.path })
      }
      ElMessage.success('已另存到所选位置')
    }
    store.dismissPrompt()
  } catch (e: any) {
    ElMessage.error(String(e?.message || e))
  }
}
</script>

<style scoped>
.lan-incoming {
  position: fixed;
  right: 20px;
  bottom: 20px;
  z-index: 9000;
  display: flex;
  align-items: center;
  gap: 14px;
  width: 380px;
  max-width: calc(100vw - 32px);
  padding: 14px 16px;
  box-sizing: border-box;
  border: 1px solid var(--jc-border);
  border-radius: 12px;
  background: var(--jc-bg-panel);
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.28);
}
.lan-incoming__icon { position: relative; width: 40px; height: 40px; flex-shrink: 0; }
.lan-incoming__pct { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; font-size: 10px; font-weight: 600; }
.lan-incoming__body { flex: 1; min-width: 0; }
.lan-incoming__title { font-size: 12px; color: var(--jc-text-muted); }
.lan-incoming__name { font-size: 14px; font-weight: 600; line-height: 1.4; white-space: normal; overflow-wrap: anywhere; word-break: break-word; margin: 2px 0; }
.lan-incoming__meta { font-size: 11px; color: var(--jc-text-muted); }
.lan-incoming__actions { display: flex; flex-direction: column; gap: 4px; align-items: flex-end; position: relative; }
.lan-incoming__close { position: absolute; top: -10px; right: -8px; width: 18px; height: 18px; border: 0; border-radius: 50%; background: var(--jc-bg-soft); color: var(--jc-text-muted); cursor: pointer; line-height: 16px; font-size: 14px; }
.lan-prompt-enter-active, .lan-prompt-leave-active { transition: opacity .2s ease, transform .2s ease; }
.lan-prompt-enter-from, .lan-prompt-leave-to { opacity: 0; transform: translateY(16px); }
</style>
