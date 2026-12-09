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
  <div class="lh-page">
    <header class="lh-header">
      <button class="lh-back" title="返回" @click="onBack"><el-icon :size="20"><ArrowLeft /></el-icon></button>
      <span class="lh-title">互传聊天记录</span>
      <span class="lh-count">{{ filtered.length }} 条</span>
      <button class="lh-clear" title="清空当前会话" @click="onClear">清空会话</button>
    </header>

    <div class="lh-search">
      <el-input v-model="keyword" clearable placeholder="搜索消息内容、文件名、设备…" />
    </div>

    <div class="lh-tabs">
      <button v-for="c in categories" :key="c.key" class="lh-tab"
        :class="{ 'is-active': category === c.key }" @click="category = c.key">
        {{ c.label }}
      </button>
    </div>

    <div class="lh-list">
      <div v-if="!filtered.length" class="lh-empty">没有匹配的记录</div>
      <div v-for="g in groups" :key="g.key" class="lh-group">
        <div class="lh-group-title">{{ g.name }} <span>{{ g.messages.length }} 条</span></div>
        <div v-for="m in g.messages" :key="m.id" class="lh-row" @click="onOpen(m)">
          <span class="lh-dir" :class="m.direction === 'out' ? 'is-out' : 'is-in'">{{ m.direction === 'out' ? '发' : '收' }}</span>
          <div class="lh-main">
            <div class="lh-content">
              <template v-if="m.kind === 'text'">{{ m.text }}</template>
              <template v-else>{{ m.file?.name }}</template>
            </div>
            <div class="lh-meta">{{ categoryLabel(m) }} · {{ formatTime(m.timestamp) }}</div>
          </div>
          <button class="lh-del" title="删除" @click.stop="store.deleteMessage(m.id)"><el-icon><Delete /></el-icon></button>
        </div>
      </div>
    </div>

    <el-dialog v-model="previewVisible" :title="previewName" width="min(720px, 92vw)" align-center>
      <div style="text-align:center"><img :src="previewUrl" :alt="previewName" style="max-width:100%;max-height:70vh;object-fit:contain" /></div>
    </el-dialog>
  </div>
</template>

<script setup lang="ts">
/**
 * 本地互传聊天记录独立页面：模糊搜索 + 图片视频/文件/链接/音频分类。
 * 数据直接来自 lanTransfer store 的本地缓存会话，桌面与移动端共用同一页面。
 * 作者：JC
 */
import { computed, ref } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { convertFileSrc } from '@tauri-apps/api/core'
import { ArrowLeft, Delete } from '@element-plus/icons-vue'
import { invoke } from '@/api'
import { useDockStore } from '@/stores/dock'
import { useLanTransferStore, type LanMessage } from '@/stores/lanTransfer'

const store = useLanTransferStore()
const dockStore = useDockStore()
const keyword = ref('')
const category = ref('all')
const previewVisible = ref(false)
const previewUrl = ref('')
const previewName = ref('')

const categories = [
  { key: 'all', label: '全部' },
  { key: 'media', label: '图片视频' },
  { key: 'file', label: '文件' },
  { key: 'link', label: '链接' },
  { key: 'audio', label: '音频' },
] as const

function isLink(text: string): boolean { return /https?:\/\//i.test(text || '') }

function categoryOf(m: LanMessage): string {
  if (m.kind === 'text') return isLink(m.text || '') ? 'link' : 'text'
  const t = m.file
  if (!t) return 'file'
  const mime = t.mime || ''
  if (mime.startsWith('image/') || mime.startsWith('video/')) return 'media'
  if (mime.startsWith('audio/') || /\.(mp3|wav|m4a|flac|aac)$/i.test(t.name)) return 'audio'
  return 'file'
}
function categoryLabel(m: LanMessage): string {
  const labels: Record<string, string> = { media: '图片视频', file: '文件', link: '链接', audio: '音频', text: '文字' }
  return labels[categoryOf(m)] || '其他'
}

const allMessages = computed<LanMessage[]>(() => {
  const out: LanMessage[] = []
  for (const msgs of Object.values(store.sessions)) out.push(...msgs)
  return out.sort((a, b) => b.timestamp - a.timestamp)
})

const filtered = computed(() => {
  const kw = keyword.value.trim().toLowerCase()
  return allMessages.value.filter((m) => {
    if (category.value !== 'all' && categoryOf(m) !== category.value) return false
    if (!kw) return true
    const haystack = [
      m.text || '', m.file?.name || '', m.file?.path || '',
      m.sessionKey, store.devices.find((d) => d.id === m.sessionKey)?.name || '',
    ].join(' ').toLowerCase()
    return haystack.includes(kw)
  })
})

const groups = computed(() => {
  const map = new Map<string, LanMessage[]>()
  for (const m of filtered.value) {
    const arr = map.get(m.sessionKey) || []
    arr.push(m)
    map.set(m.sessionKey, arr)
  }
  return [...map.entries()].map(([key, messages]) => ({
    key,
    name: store.devices.find((d) => d.id === key)?.name || key.replace(/^name:/, '') || '未知设备',
    messages,
  }))
})

function formatTime(ts: number): string {
  if (!ts) return ''
  const d = new Date(ts)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

async function onOpen(m: LanMessage) {
  if (m.kind === 'text') return
  const t = m.file
  if (!t) return
  try {
    const path = t.path || await invoke<string>('lan_local_path', { id: t.id })
    const cat = categoryOf(m)
    if (cat === 'media' && (t.mime || '').startsWith('image/')) {
      previewUrl.value = store.isMobile
        ? await invoke<string>('lan_image_data', { path, maxPx: 2400 })
        : convertFileSrc(path)
      previewName.value = t.name
      previewVisible.value = true
    } else {
      await invoke('lan_open_with', { path, mime: t.mime || 'application/octet-stream' })
    }
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}

function onBack() { dockStore.setActivePage('lanTransfer') }
function onClear() {
  ElMessageBox.confirm('确定清空当前会话的全部记录吗？', '清空记录', {
    confirmButtonText: '清空', cancelButtonText: '取消', type: 'warning',
  }).then(() => { store.clearActiveSession(); ElMessage.success('已清空') }).catch(() => {})
}
</script>

<style scoped>
.lh-page { display: flex; flex-direction: column; height: 100%; min-height: 0; box-sizing: border-box; color: var(--jc-text); }
.lh-header { display: flex; align-items: center; gap: 12px; height: 52px; padding: 0 16px; border-bottom: 1px solid var(--jc-border); background: var(--jc-bg-panel); flex-shrink: 0; }
.lh-back { width: 32px; height: 32px; border: 0; border-radius: 5px; background: transparent; color: var(--jc-text); cursor: pointer; display: inline-flex; align-items: center; justify-content: center; }
.lh-back:hover { background: var(--jc-bg-soft); }
.lh-title { font-size: 15px; font-weight: 600; }
.lh-count { font-size: 11px; color: var(--jc-text-muted); }
.lh-clear { margin-left: auto; border: 0; background: transparent; color: #e5484d; cursor: pointer; font-size: 12px; }
.lh-search { padding: 12px 16px 8px; flex-shrink: 0; }
.lh-tabs { display: flex; gap: 6px; padding: 0 16px 10px; overflow-x: auto; flex-shrink: 0; }
.lh-tab { border: 1px solid var(--jc-border); border-radius: 16px; padding: 6px 14px; background: var(--jc-bg-panel); color: var(--jc-text-muted); font-size: 12px; cursor: pointer; white-space: nowrap; }
.lh-tab.is-active { background: var(--jc-accent); color: #fff; border-color: var(--jc-accent); }
.lh-list { flex: 1; min-height: 0; overflow-y: auto; padding: 0 16px 16px; }
.lh-empty { padding: 40px 0; text-align: center; color: var(--jc-text-muted); font-size: 13px; }
.lh-group { margin-bottom: 16px; }
.lh-group-title { padding: 6px 0; border-bottom: 1px solid var(--jc-border); font-size: 13px; font-weight: 600; }
.lh-group-title span { font-weight: 400; color: var(--jc-text-muted); font-size: 11px; margin-left: 6px; }
.lh-row { display: flex; align-items: center; gap: 10px; padding: 10px 2px; border-bottom: 1px solid var(--jc-border); cursor: pointer; }
.lh-row:hover { background: var(--jc-bg-soft); }
.lh-dir { flex-shrink: 0; font-size: 10px; padding: 2px 6px; border-radius: 3px; }
.lh-dir.is-out { background: #409eff22; color: #409eff; }
.lh-dir.is-in { background: #67c23a22; color: #67c23a; }
.lh-main { flex: 1; min-width: 0; }
.lh-content { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.lh-meta { font-size: 11px; color: var(--jc-text-muted); margin-top: 3px; }
.lh-del { border: 0; background: transparent; color: var(--jc-text-muted); cursor: pointer; }
.lh-del:hover { color: #e5484d; }
</style>
