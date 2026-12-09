// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// Licensed under the Apache License, Version 2.0

/**
 * 输入框右键 / 长按菜单：剪切、复制、粘贴、全选。
 * 作者：JC
 *
 * Tauri WebView 默认禁用了系统上下文菜单，输入框里右键没有任何反应；
 * 移动端长按的系统浮动工具条在部分兼容层（鸿蒙卓易通）上也不可靠。
 * 这里统一拦截输入类控件的 contextmenu 事件，弹出自绘菜单：
 *  - 剪切/复制优先 execCommand（保留系统撤销栈），失败回退 Tauri 剪贴板插件；
 *  - 粘贴经 Tauri 插件读剪贴板（绕开 WebView 权限弹窗），setRangeText 插入并派发
 *    input 事件，保证 Vue v-model 同步。
 */
import { invoke } from '@/api'
import { copyText, readClipboardImageFiles, readClipboardText } from '@/utils/clipboard'

type EditableEl = HTMLInputElement | HTMLTextAreaElement | HTMLElement

const TEXT_INPUT_TYPES = new Set(['text', 'password', 'search', 'url', 'tel', 'email', 'number'])

let menuEl: HTMLDivElement | null = null
let targetEl: EditableEl | null = null
let installed = false
/** 菜单弹出时间：刚弹出的短时间内忽略外部点击，避免长按产生的合成事件立刻关掉菜单 */
let openedAt = 0
const OPEN_GRACE_MS = 600

function editableFrom(target: EventTarget | null): EditableEl | null {
  const el = target as HTMLElement | null
  if (!el || typeof el.closest !== 'function') return null
  const found = el.closest('input, textarea, [contenteditable="true"], [contenteditable=""]') as HTMLElement | null
  if (!found) return null
  if (found instanceof HTMLInputElement && !TEXT_INPUT_TYPES.has(found.type)) return null
  if ((found instanceof HTMLInputElement || found instanceof HTMLTextAreaElement) && (found.disabled || found.readOnly)) {
    // 只读输入框仍允许复制/全选
    return found
  }
  return found
}

function isTextField(el: EditableEl): el is HTMLInputElement | HTMLTextAreaElement {
  return el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement
}

function selectionText(el: EditableEl): string {
  if (isTextField(el)) {
    const start = el.selectionStart ?? 0
    const end = el.selectionEnd ?? 0
    return el.value.slice(start, end)
  }
  return window.getSelection()?.toString() || ''
}

function insertText(el: EditableEl, text: string) {
  if (!text) return
  el.focus()
  if (isTextField(el)) {
    const start = el.selectionStart ?? el.value.length
    const end = el.selectionEnd ?? start
    el.setRangeText(text, start, end, 'end')
    el.dispatchEvent(new Event('input', { bubbles: true }))
    return
  }
  // contenteditable：execCommand 保留撤销栈
  document.execCommand('insertText', false, text)
}

function removeSelection(el: EditableEl) {
  if (isTextField(el)) {
    const start = el.selectionStart ?? 0
    const end = el.selectionEnd ?? 0
    el.setRangeText('', start, end, 'end')
    el.dispatchEvent(new Event('input', { bubbles: true }))
  } else {
    document.execCommand('delete')
  }
}

async function doAction(action: 'cut' | 'copy' | 'paste' | 'selectAll') {
  const el = targetEl
  hide()
  if (!el) return
  el.focus()
  if (action === 'selectAll') {
    if (isTextField(el)) el.select()
    else document.execCommand('selectAll')
    return
  }
  if (action === 'paste') {
    // 剪贴板里有截图/图片时，转交给互传页加入待发送列表；否则按纯文本插入。
    const files = await readClipboardImageFiles()
    if (files.length && !window.dispatchEvent(new CustomEvent('jc-clipboard-files', {
      detail: files, cancelable: true,
    }))) return
    // 桌面复制的文件对象：Tauri 侧读 CF_HDROP，再把路径交给互传页。
    try {
      const paths = await invoke<string[]>('lan_read_clipboard_paths')
      if (paths.length && !window.dispatchEvent(new CustomEvent('jc-clipboard-paths', {
        detail: paths, cancelable: true,
      }))) return
    } catch { /* 纯浏览器环境或读取失败时继续按文本粘贴 */ }
    insertText(el, await readClipboardText())
    return
  }
  const text = selectionText(el)
  if (!text) return
  // execCommand 走系统剪贴板并保留撤销栈；WebView 拒绝时回退 Tauri 插件
  const ok = document.execCommand(action === 'cut' ? 'cut' : 'copy')
  if (!ok) {
    await copyText(text)
    if (action === 'cut') removeSelection(el)
  }
}

function hide() {
  if (menuEl) menuEl.style.display = 'none'
  targetEl = null
}

/** 虚拟键盘弹起/收起会触发 resize：保留菜单并重新夹到可视区内，而不是直接隐藏。
 *  输入框失焦（如切换应用）才关闭；本页内 IME 收起不主动丢焦点、不收起菜单。 */
function onViewportResize() {
  if (!menuEl || menuEl.style.display === 'none' || !targetEl) return
  if (!document.body.contains(targetEl)) { hide(); return }
  try { targetEl.focus({ preventScroll: true }) } catch { /* 不支持参数时退回普通 focus */ }
  const left = menuEl.offsetLeft
  const top = menuEl.offsetTop
  menuEl.style.left = `${Math.max(4, Math.min(left, window.innerWidth - menuEl.offsetWidth - 4))}px`
  menuEl.style.top = `${Math.max(4, Math.min(top, window.innerHeight - menuEl.offsetHeight - 4))}px`
}

function ensureMenu(): HTMLDivElement {
  if (menuEl) return menuEl
  const style = document.createElement('style')
  style.textContent = `
.jc-input-ctx { position: fixed; z-index: 10000; display: none; min-width: 128px; padding: 5px;
  background: var(--jc-bg-panel, #fff); border: 1px solid var(--jc-border, #ddd); border-radius: 8px;
  box-shadow: 0 6px 24px rgba(0,0,0,.22); }
.jc-input-ctx button { display: flex; width: 100%; align-items: center; gap: 8px; padding: 8px 12px;
  border: 0; border-radius: 5px; background: transparent; color: var(--jc-text, #222);
  font-size: 13px; text-align: left; cursor: pointer; }
.jc-input-ctx button:hover { background: var(--jc-bg-soft, rgba(128,128,128,.12)); }
.jc-input-ctx button:disabled { opacity: .4; cursor: default; }
`
  document.head.appendChild(style)
  menuEl = document.createElement('div')
  menuEl.className = 'jc-input-ctx'
  const items: Array<['cut' | 'copy' | 'paste' | 'selectAll', string]> = [
    ['cut', '剪切'], ['copy', '复制'], ['paste', '粘贴'], ['selectAll', '全选'],
  ]
  for (const [action, label] of items) {
    const btn = document.createElement('button')
    btn.type = 'button'
    btn.textContent = label
    btn.dataset.action = action
    // pointerdown 即执行：避免 click 前焦点转移导致选区丢失
    btn.addEventListener('pointerdown', (e) => {
      e.preventDefault()
      e.stopPropagation()
      void doAction(action)
    })
    menuEl.appendChild(btn)
  }
  document.body.appendChild(menuEl)
  return menuEl
}

function showMenuAt(el: EditableEl, x: number, y: number) {
  targetEl = el
  openedAt = Date.now()
  // 先把焦点还给输入框，避免弹菜单时 WebView 失焦收起虚拟键盘
  try { el.focus({ preventScroll: true }) } catch { el.focus() }
  const menu = ensureMenu()
  const hasSelection = !!selectionText(el)
  const readOnly = isTextField(el) && el.readOnly
  for (const btn of Array.from(menu.querySelectorAll('button'))) {
    const action = (btn as HTMLButtonElement).dataset.action
    ;(btn as HTMLButtonElement).disabled =
      (action === 'cut' && (!hasSelection || readOnly))
      || (action === 'copy' && !hasSelection)
      || (action === 'paste' && readOnly)
  }
  menu.style.display = 'block'
  const rect = menu.getBoundingClientRect()
  menu.style.left = `${Math.max(4, Math.min(x, window.innerWidth - rect.width - 4))}px`
  menu.style.top = `${Math.max(4, Math.min(y, window.innerHeight - rect.height - 4))}px`
}

function onContextMenu(e: MouseEvent) {
  const el = editableFrom(e.target)
  if (!el) { hide(); return }
  e.preventDefault()
  e.stopPropagation()
  showMenuAt(el, e.clientX, e.clientY)
}

let touchTimer: number | null = null
let touchX = 0
let touchY = 0
let touchMoved = false

function clearTouchTimer() {
  if (touchTimer !== null) {
    window.clearTimeout(touchTimer)
    touchTimer = null
  }
}

/** 鸿蒙卓易通等兼容层不一定发出 contextmenu；触摸长按直接弹同一套菜单。 */
function onTouchStart(e: PointerEvent) {
  if (e.pointerType !== 'touch') return
  const el = editableFrom(e.target)
  if (!el) return
  // 阻止 WebView 原生长按接管（原生选择条会收起键盘），保留输入框焦点。
  e.preventDefault()
  try { el.focus({ preventScroll: true }) } catch { el.focus() }
  clearTouchTimer()
  touchMoved = false
  touchX = e.clientX
  touchY = e.clientY
  touchTimer = window.setTimeout(() => {
    touchTimer = null
    if (!touchMoved) showMenuAt(el, touchX, touchY)
  }, 500)
}
function onTouchMove(e: PointerEvent) {
  if (touchTimer === null) return
  if (Math.abs(e.clientX - touchX) > 10 || Math.abs(e.clientY - touchY) > 10) {
    touchMoved = true
    clearTouchTimer()
  }
}

/** 安装全局输入框上下文菜单（App 挂载时调用一次） */
export function installInputContextMenu() {
  if (installed) return
  installed = true
  document.addEventListener('contextmenu', onContextMenu, true)
  document.addEventListener('pointerdown', (e) => {
    if (menuEl && menuEl.style.display !== 'none') {
      const node = e.target as Node
      if (!menuEl.contains(node)) {
        const insideTarget = !!targetEl && (targetEl === node || targetEl.contains(node))
        const fresh = Date.now() - openedAt < OPEN_GRACE_MS
        if (!insideTarget && !fresh) hide()
      }
    }
    onTouchStart(e)
  }, true)
  document.addEventListener('pointermove', onTouchMove, true)
  document.addEventListener('pointerup', clearTouchTimer, true)
  document.addEventListener('pointercancel', clearTouchTimer, true)
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape') hide() }, true)
  window.addEventListener('blur', hide)
  window.addEventListener('resize', onViewportResize)
  // 聊天列表滚动才关菜单；输入框 / 菜单内部因键盘弹起产生的布局滚动不关闭
  document.addEventListener('scroll', (e) => {
    const node = e.target as Node | null
    if (node && menuEl && menuEl.contains(node)) return
    const el = node as HTMLElement | null
    if (el && typeof el.closest === 'function' && el.closest('textarea,input,[contenteditable="true"],.jc-input-ctx')) return
    hide()
  }, true)
}