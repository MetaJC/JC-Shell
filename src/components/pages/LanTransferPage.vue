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
  <div class="wx" ref="rootEl" :style="pullStyle"
    @touchstart.passive="onPullStart" @touchmove="onPullMove" @touchend="onPullEnd" @touchcancel="onPullEnd">
    <!-- 整窗下滑刷新指示条 -->
    <div v-if="store.isMobile && (pullDist > 0 || pullRefreshing)" class="wx-pull">
      {{ pullRefreshing ? '刷新中…' : pullDist > 60 ? '释放刷新设备列表' : '下滑刷新设备列表' }}
    </div>
    <!-- 首次使用提示 -->
    <el-dialog v-model="store.firstHintVisible" title="本地文件传输" width="420px" align-center>
      <div class="wx-hint">
        <div class="wx-hint-icon">
          <svg viewBox="0 0 64 64" width="52" height="52" fill="none" stroke="currentColor" stroke-width="2.4">
            <rect x="4" y="10" width="34" height="24" rx="3" /><path d="M12 40h18M21 34v6" stroke-linecap="round" />
            <rect x="40" y="24" width="18" height="30" rx="3" /><path d="M46 50h6" stroke-linecap="round" />
            <path d="M30 22h8m-3-4 4 4-4 4" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        </div>
        <p>本地文件传输，请确保发送端设备和接收端设备处于<strong>同一局域网环境</strong>中。</p>
        <p class="wx-hint-sub">双方打开「互传」页面后设备会自动出现；手机端切到后台会保留常驻通知，可继续传输文件。</p>
      </div>
      <template #footer><el-button type="primary" @click="store.closeFirstHint()">我知道了</el-button></template>
    </el-dialog>

    <el-dialog v-model="deviceAliasVisible" title="编辑设备备注" width="min(360px, 92vw)" align-center
      :close-on-click-modal="false" @keyup.enter="saveDeviceAlias">
      <el-input v-model="deviceAliasDraft" maxlength="24" show-word-limit clearable placeholder="例如：办公室电脑" />
      <div class="wx-dev-alias-tip">备注仅保存在本机，不会修改对方设备名称。</div>
      <template #footer>
        <el-button @click="deviceAliasVisible = false">取消</el-button>
        <el-button type="primary" @click="saveDeviceAlias">保存</el-button>
      </template>
    </el-dialog>

    <!-- 移动端顶栏：返回 + 设备下拉（默认首个在线设备）+ 二级菜单 -->
    <header v-if="store.isMobile" class="wx-mtop" data-swipe-ignore>
      <button class="wx-mtop-btn" title="返回" @click="onBack"><el-icon :size="20"><ArrowLeft /></el-icon></button>
      <el-dropdown trigger="click" class="wx-mtop-dev" popper-class="wx-dev-popper" @command="onDeviceCommand">
        <button class="wx-mtop-title">
          <span class="wx-mtop-copy">
            <span class="wx-mtop-name">{{ activeDeviceTitle }}</span>
            <span v-if="store.activeDevice" class="wx-mtop-meta">
              <span class="wx-mtop-ip">{{ store.activeDevice.ip }}</span>
              <span class="wx-mtop-os">{{ store.activeDevice.platform }}</span>
            </span>
          </span>
          <span v-if="otherUnread" class="wx-mtop-dot" title="有其他设备的未读消息"></span>
          <el-icon :size="14"><ArrowDown /></el-icon>
        </button>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item v-for="d in dropdownDevices" :key="d.id" :command="d.id"
              :class="{ 'is-selected': d.id === store.activeDeviceId, 'is-app-offline': d.appRunning === false, 'is-pinned-row': store.isDevicePinned(d) }">
              <div class="wx-dev-line">
                <div class="wx-dev-info">
                  <span class="wx-dev-name-row">
                    <span class="wx-dev-name">{{ deviceDisplayName(d) }}</span>
                    <span class="wx-dev-status" :class="{ 'is-online': deviceStatus(d) === 'online' }">{{ deviceStatus(d) === 'online' ? '在线' : '离线' }}</span>
                    <span v-if="deviceUnread(d)" class="wx-dev-badge">{{ deviceUnread(d) > 99 ? '99+' : deviceUnread(d) }}</span>
                  </span>
                  <span v-if="store.getDeviceAlias(d) && store.getDeviceAlias(d) !== d.name" class="wx-dev-hostname">{{ d.name }}</span>
                  <span class="wx-dev-ip">{{ d.ip }} · {{ d.platform }}</span>
                </div>
                <el-dropdown trigger="click" @command="onDeviceAction(d, $event)" popper-class="wx-dev-menu">
                  <button type="button" class="wx-dev-more" title="设备操作" aria-label="设备操作"
                    @pointerdown.stop @click.stop.prevent>
                    <el-icon :size="16"><MoreFilled /></el-icon>
                  </button>
                  <template #dropdown>
                    <el-dropdown-menu>
                      <el-dropdown-item command="pin" :class="{ 'is-pinned': store.isDevicePinned(d) }">
                      <svg class="pin-icon" viewBox="0 0 24 24" width="16" height="16" fill="currentColor" aria-hidden="true">
                        <path d="M16 12V4h1V2H7v2h1v8l-2 2v2h5.2v6h1.6v-6H18v-2z" />
                      </svg><span>{{ store.isDevicePinned(d) ? '取消置顶' : '置顶' }}</span>
                    </el-dropdown-item>
                      <el-dropdown-item command="alias">
                        <el-icon><EditPen /></el-icon><span>备注</span>
                      </el-dropdown-item>
                      <el-dropdown-item command="delete" class="is-danger">
                        <el-icon><Delete /></el-icon><span>删除</span>
                      </el-dropdown-item>
                    </el-dropdown-menu>
                  </template>
                </el-dropdown>
              </div>
            </el-dropdown-item>
            <el-dropdown-item v-if="!dropdownDevices.length" disabled>无其他已知设备</el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>
      <el-dropdown trigger="click" @command="onMenuCommand">
        <button class="wx-mtop-btn" title="更多"><el-icon :size="20"><MoreFilled /></el-icon></button>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item command="refresh">刷新设备列表</el-dropdown-item>
            <el-dropdown-item command="diag">网络诊断</el-dropdown-item>
            <el-dropdown-item command="sendLog">发送测速日志</el-dropdown-item>
            <el-dropdown-item command="clear">清空当前会话</el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>
    </header>

    <!-- 通知未开启：发过消息后提示一次，避免用户以为对方不回 -->
    <div v-if="showNotifTip" class="wx-notif-tip" data-swipe-ignore>
      <svg class="wx-notif-tip__icon" viewBox="0 0 24 24" width="15" height="15" fill="none"
        stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M18 8a6 6 0 1 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
        <path d="M13.7 21a2 2 0 0 1-3.4 0" />
      </svg>
      <span class="wx-notif-tip__text">您尚未开启消息通知，可能无法及时收到消息</span>
      <button type="button" class="wx-notif-tip__btn" @click="onEnableNotification">开启通知</button>
      <button type="button" class="wx-notif-tip__close" aria-label="关闭提示" @click="notifTipClosed = true">&times;</button>
    </div>

    <!-- 顶部：本机信息（仅桌面端；移动端已有 wx-mtop 顶栏，这行是多余的） -->
    <header v-else-if="!store.isMobile" class="wx-topbar">
      <div class="wx-topbar-left">
        <span class="wx-brand">本地互传</span>
        <span class="wx-brand-sub">局域网直连 · 不经服务器</span>
      </div>
      <div v-if="store.selfInfo" class="wx-self">
        <span class="wx-self-dot"></span>
        <span class="wx-self-name">{{ store.selfInfo.name }}</span>
        <span class="wx-self-meta">{{ store.selfInfo.platform }} · {{ store.selfInfo.ip }}</span>
      </div>
      <el-dropdown trigger="click" :class="{ 'wx-topbar-more--solo': !store.selfInfo }" @command="onMenuCommand">
        <button class="wx-topbar-more" title="更多"><el-icon :size="18"><MoreFilled /></el-icon></button>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item command="diag">网络诊断</el-dropdown-item>
            <el-dropdown-item command="perfLog">查看测速日志</el-dropdown-item>
            <el-dropdown-item command="refresh">刷新设备</el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>
    </header>

    <el-alert v-if="store.errorMsg" :title="store.errorMsg" type="error" show-icon :closable="true"
      @close="store.errorMsg = ''" class="wx-alert" />

    <div class="wx-body">
      <!-- 左侧：设备列表（移动端改用顶栏下拉选择） -->
      <aside v-if="!store.isMobile" class="wx-sidebar">
        <div class="wx-sidebar-title">设备 <span class="wx-count">{{ store.onlineDeviceCount }}</span></div>
        <div v-if="store.selectableDevices.length === 0" class="wx-sidebar-empty">未发现设备<br /><span>请确保对方也打开互传</span></div>
        <div
          v-for="d in store.selectableDevices"
          :key="d.id"
          class="wx-contact"
          :class="{ 'is-active': d.id === store.activeDeviceId, 'is-offline': isDeviceOffline(d) || d.appRunning === false, 'is-app-offline': d.appRunning === false }"
          @click="store.selectDevice(d.id)"
        >
          <div class="wx-avatar">
            <OsLogo :platform="d.platform" />
          </div>
          <div class="wx-contact-info">
            <div class="wx-contact-name">{{ d.name }}</div>
            <div v-if="d.knownOnly" class="wx-contact-meta">离线 · 文件将暂存</div>
            <div v-else-if="d.appRunning === false" class="wx-contact-meta">离线 · 应用未运行</div>
            <div v-else-if="d.reachable === false" class="wx-contact-meta">离线 · 直连不可达</div>
            <div v-else class="wx-contact-meta">在线 · {{ d.ip }} · {{ d.platform }}</div>
          </div>
          <span v-if="deviceUnread(d)" class="wx-dev-badge">{{ deviceUnread(d) > 99 ? '99+' : deviceUnread(d) }}</span>
          <span class="wx-online-dot" :class="{ 'is-offline': isDeviceOffline(d) || d.appRunning === false, 'is-background': d.appRunning === false }"></span>
        </div>
      </aside>

      <!-- 右侧：会话 -->
      <section class="wx-chat" ref="chatEl">
        <template v-if="store.activeDevice">
          <!-- 消息记录（高度随分隔条调节） -->
          <div class="wx-messages" ref="messagesEl" :style="messagesStyle">
            <div v-if="store.activeMessages.length === 0" class="wx-msg-empty">暂无消息，拖拽文件到下方输入框即可发送</div>
            <div v-for="m in store.activeMessages" :key="m.id" class="wx-msg"
              :class="[m.direction === 'out' ? 'is-out' : 'is-in', { 'is-selected': selectedIds.has(m.id), 'is-selection-mode': selectionMode }]"
              @click="selectionMode && toggleSelect(m.id)">
              <button v-if="selectionMode" type="button" class="wx-select-box"
                :class="{ 'is-checked': selectedIds.has(m.id) }"
                :title="selectedIds.has(m.id) ? '取消选择' : '选择'"
                :aria-pressed="selectedIds.has(m.id)"
                @click.stop="toggleSelect(m.id)">
                <el-icon v-if="selectedIds.has(m.id)"><Select /></el-icon>
              </button>
              <div class="wx-msg-avatar">
                <OsLogo :platform="messagePlatform(m)" />
              </div>
              <div class="wx-msg-content">
                <div v-if="m.kind === 'text'" class="wx-bubble wx-text"
                  @contextmenu.prevent="openTextCtx($event, m)"
                  @pointerdown="onTextPressStart($event, m)" @pointerup="onPressEnd"
                  @pointercancel="onPressEnd" @pointermove="onPressMove($event)">{{ m.text }}</div>
                <!-- 图片：只显示缩略图（无气泡、无文件名），单击预览，右键/长按呼出菜单 -->
                <div v-else-if="m.file && isImageFile(m.file)" class="wx-file--image"
                  @contextmenu.prevent="openCtx($event, m.file!, m.id)"
                  @pointerdown="onPressStart($event, m.file!, m.id)"
                  @pointerup="onPressEnd" @pointercancel="onPressEnd" @pointermove="onPressMove($event)">
                  <template v-if="m.file.status === 'done' && thumbUrls[m.file.id]">
                    <img class="wx-msg-thumb" :src="thumbUrls[m.file.id]" :alt="m.file.name"
                      @error="onThumbError(m.file!)" @click="onPreview(m.file!)" />
                  </template>
                  <div v-else class="wx-msg-thumb-fallback" @click="m.file.status === 'done' && onPreview(m.file!)">
                    {{ m.file.status === 'receiving' ? `${percent(m.file)}%` : (failedThumbs.has(m.file.id) ? '图片' : '加载中') }}
                  </div>
                  <el-progress v-if="m.file.status === 'receiving'" :percentage="percent(m.file)" :stroke-width="4" :show-text="false" class="wx-thumb-progress" />
                </div>
                <!-- 视频：封面预览 + 播放按钮（微信式） -->
                <div v-else-if="m.file && isVideoFile(m.file)" class="wx-bubble wx-file wx-video"
                  @click="m.file.status === 'done' && onPreview(m.file!)"
                  @contextmenu.prevent="openCtx($event, m.file!, m.id)"
                  @pointerdown="onPressStart($event, m.file!, m.id)"
                  @pointerup="onPressEnd" @pointercancel="onPressEnd" @pointermove="onPressMove($event)">
                  <div class="wx-video-cover">
                    <img v-if="videoThumbUrls[m.file.id]" :src="videoThumbUrls[m.file.id]" :alt="m.file.name" />
                    <div v-else class="wx-video-placeholder">▶</div>
                    <span class="wx-video-play">▶</span>
                    <span v-if="m.file.status === 'done'" class="wx-video-duration">{{ formatSize(m.file.size) }}</span>
                    <el-progress v-if="m.file.status === 'receiving' && store.isMobile"
                      :percentage="percent(m.file)" :stroke-width="4" :show-text="false" class="wx-video-progress" />
                  </div>
                  <div class="wx-file-info">
                    <div class="wx-file-name">{{ m.file.name }}</div>
                    <div class="wx-file-meta-row">
                      <div class="wx-file-meta">{{ formatSize(m.file.size) }} · {{ m.file.direction === 'in' && m.file.status === 'done' ? '已接收' : statusText(m.file.status) }}</div>
                      <div class="wx-file-actions">
                        <span v-if="m.file.status === 'receiving' && speedText(m.file)" class="wx-file-speed">{{ speedText(m.file) }}</span>
                        <span v-if="m.file.status === 'done' && avgText(m.file)" class="wx-file-speed">{{ avgText(m.file) }}</span>
                        <button v-if="m.file.status === 'done'" class="wx-icon-btn" title="打开所在目录" @click.stop="onRevealFile(m.file!)"><el-icon><FolderOpened /></el-icon></button>
                        <button v-if="m.file.status === 'done'" class="wx-icon-btn" title="下载/另存为" @click.stop="onSaveAs(m.file!)"><el-icon><Download /></el-icon></button>
                      </div>
                    </div>
                    <el-progress v-if="m.file.status === 'receiving'" :percentage="percent(m.file)" :stroke-width="4" :show-text="false" />
                  </div>
                </div>
                <!-- 其他文件：类型图标 + 文件名，右键/长按呼出菜单 -->
                <div v-else-if="m.file" class="wx-bubble wx-file"
                  @click="m.file.status === 'done' && onPreview(m.file!)"
                  @contextmenu.prevent="openCtx($event, m.file!, m.id)"
                  @pointerdown="onPressStart($event, m.file!, m.id)"
                  @pointerup="onPressEnd" @pointercancel="onPressEnd" @pointermove="onPressMove($event)">
                  <svg class="wx-file-icon" :class="{ 'is-doc': isDocFile(m.file) }" viewBox="0 0 34 38"
                    :width="isDocFile(m.file) ? 48 : 34" :height="isDocFile(m.file) ? 54 : 38"
                    :style="{ color: fileIcon(m.file.name).color }">
                    <path d="M3 1.5h15l9 9V32.5H3z" fill="currentColor" />
                    <path d="M18 1.5v9h9" fill="#ffffff" opacity=".42" />
                    <text x="15" y="24" text-anchor="middle" font-size="10" font-weight="800" fill="#fff">{{ fileIcon(m.file.name).label }}</text>
                  </svg>
                  <div class="wx-file-info">
                    <div class="wx-file-name">{{ m.file.name }}</div>
                    <div class="wx-file-meta-row">
                      <div class="wx-file-meta">{{ formatSize(m.file.size) }} · {{ m.file.direction === 'in' && m.file.status === 'done' ? '已保存到 JC Shell 文件夹' : statusText(m.file.status) }}</div>
                      <div class="wx-file-actions">
                        <span v-if="m.file.status === 'receiving' && speedText(m.file)" class="wx-file-speed">{{ speedText(m.file) }}</span>
                        <span v-if="m.file.status === 'done' && avgText(m.file)" class="wx-file-speed">{{ avgText(m.file) }}</span>
                        <button v-if="m.file.status === 'done'" class="wx-icon-btn" title="打开所在目录" @click.stop="onRevealFile(m.file!)"><el-icon><FolderOpened /></el-icon></button>
                        <button v-if="m.file.status === 'done'" class="wx-icon-btn" title="下载（另存为）" @click.stop="onSaveAs(m.file!)"><el-icon><Download /></el-icon></button>
                      </div>
                    </div>
                    <el-progress v-if="m.file.status === 'receiving'" :percentage="percent(m.file)" :stroke-width="4" :show-text="false" />
                  </div>
                </div>
                <div class="wx-msg-time">{{ formatTime(m.timestamp) }}</div>
              </div>
              <button class="wx-msg-del" title="删除" @click="store.deleteMessage(m.id)">×</button>
            </div>
          </div>

          <!-- 可拖拽分隔条：调节消息区 / 输入区比例 -->
          <div v-if="!store.isMobile" class="wx-resizer" @mousedown="onResizeStart" title="拖拽调节窗口比例"><span></span></div>

          <!-- 输入区：无边框、占满右下分区 -->
          <div class="wx-composer">
            <!-- 待发送文件预览：图片显示缩略图，其余按类型显示文件图标 -->
            <div v-if="pending.length" class="wx-pending">
              <div v-for="(p, i) in pending" :key="i" class="wx-pending-item">
                <img v-if="p.thumb" class="wx-pending-thumb" :src="p.thumb" :alt="p.name" />
                <span v-else class="wx-pending-badge" :class="`is-${fileBadge(p.name).cls}`">{{ fileBadge(p.name).text }}</span>
                <div class="wx-pending-meta">
                  <span class="wx-pending-name">{{ p.name }}</span>
                  <span class="wx-pending-size">{{ p.size ? formatSize(p.size) : '' }}</span>
                </div>
                <button class="wx-pending-x" @click="removePending(i)">×</button>
              </div>
            </div>

            <!-- 文本输入区：占满剩余高度 -->
            <div class="wx-input-area">
              <el-input v-model="draft" type="textarea" resize="none"
                :placeholder="pending.length ? '' : '输入消息，或将文件拖拽/粘贴到此处…'"
                @paste="onPaste" @keydown.enter.exact.prevent="onSend" />
            </div>
          </div>

          <!-- 底部工具栏：固定在聊天区底部，不随分隔条拖动而移动 -->
          <div class="wx-toolbar">
            <!-- 移动端依次为相册、拍照、发送文件；桌面端依次为发送文件、图库 -->
            <el-tooltip :content="store.isMobile ? '从相册选图' : '发送文件'" placement="top" :disabled="store.isMobile">
              <button class="wx-tool-btn" :title="store.isMobile ? '从相册选图' : '发送文件'" @click="store.isMobile ? onPickImages() : onPickFile()">
                <el-icon><component :is="store.isMobile ? Picture : FolderOpened" /></el-icon>
              </button>
            </el-tooltip>
            <el-tooltip v-if="!store.isMobile" content="从图库选图" placement="top">
              <button class="wx-tool-btn" title="发送图片" @click="onPickImages"><el-icon><Picture /></el-icon></button>
            </el-tooltip>
            <el-tooltip v-else content="拍照发送" placement="top" :disabled="true">
              <button class="wx-tool-btn" title="拍照" @click="onTakePhoto"><el-icon><Camera /></el-icon></button>
            </el-tooltip>
            <el-tooltip v-if="store.isMobile" content="发送文件" placement="top" :disabled="true">
              <button class="wx-tool-btn" title="发送文件" @click="fileInput?.click()"><el-icon><FolderOpened /></el-icon></button>
            </el-tooltip>
            <span class="wx-toolbar-spacer"></span>
            <el-tooltip content="查看消息记录" placement="top" :disabled="store.isMobile">
              <button class="wx-tool-btn" title="消息记录" @click="onOpenHistory"><el-icon><List /></el-icon></button>
            </el-tooltip>
            <button class="wx-send-btn" :disabled="(!draft.trim() && pending.length === 0) || sending" :loading="store.loading || sending" title="发送" @click="onSend">
              <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor"><path d="M2.5 21.5 22 12 2.5 2.5l3 7.8L16 12l-10.5 1.7z" /></svg>
              <span>发送</span>
            </button>
          </div>
        </template>
        <div v-else class="wx-chat-empty">请选择左侧设备开始互传</div>
      </section>
    </div>

    <!-- 文件 / 图库 / 相机 选择器（移动端浏览器 input 即可拉起系统图库与相机） -->
    <input ref="fileInput" type="file" multiple style="display:none" @change="onFilesPicked" />
    <input ref="imageInput" type="file" accept="image/*,video/*" multiple style="display:none" @change="onImagesPicked" />
    <input ref="cameraInput" type="file" accept="image/*" capture="environment" style="display:none" @change="onImagesPicked" />
    <!-- 图片沉浸式预览：全屏仅图片本身，点击任意处关闭，右键/长按呼出菜单 -->
    <teleport to="body">
      <div v-if="previewVisible" class="wx-lightbox" @click="closePreview"
        @contextmenu.prevent="previewTransfer && openCtx($event, previewTransfer, '')"
        @pointerdown="previewTransfer && onPressStart($event, previewTransfer, '')"
        @pointerup="onPressEnd" @pointercancel="onPressEnd" @pointermove="onPressMove($event)"
        @touchstart="onLightboxTouchStart" @touchmove="onLightboxTouchMove" @touchend="onLightboxTouchEnd">
        <img ref="lightboxImgEl" :src="previewUrl" :alt="previewName"
          :style="{ transform: `translate3d(${previewX}px, ${previewY}px, 0) scale(${previewScale})` }"
          @click.stop="closePreview" @error="onPreviewError" />
        <button v-if="imagePreviewList.length > 1" class="wx-lightbox-nav wx-lightbox-prev" title="上一张"
          :disabled="previewIndex === 0" @click.stop="navImage(-1)">
          <el-icon><ArrowLeft /></el-icon>
        </button>
        <button v-if="imagePreviewList.length > 1" class="wx-lightbox-nav wx-lightbox-next" title="下一张"
          :disabled="previewIndex === imagePreviewList.length - 1" @click.stop="navImage(1)">
          <el-icon><ArrowRight /></el-icon>
        </button>
        <div v-if="imagePreviewList.length > 1" class="wx-lightbox-count">{{ previewIndex + 1 }} / {{ imagePreviewList.length }}</div>
        <button v-if="previewTransfer" class="wx-lightbox-save" title="保存到相册" @click.stop="onSaveToGallery(previewTransfer!)">
          <el-icon :size="24"><Download /></el-icon>
        </button>
      </div>
    </teleport>
    <!-- 应用内视频播放 -->
    <teleport to="body">
      <div v-if="videoVisible" class="wx-video-lightbox" :class="{ 'is-landscape': isLandscape }" data-jc-overlay>
        <div class="wx-video-head">
          <button class="wx-video-back" title="返回" @click="closeVideo">‹</button>
          <span class="wx-video-title">{{ videoName }}</span>
          <button class="wx-video-toggle" :title="isLandscape ? '退出横屏' : '横屏观看'" @click="toggleLandscape">
            <el-icon><FullScreen /></el-icon>
          </button>
          <button class="wx-video-close" title="关闭" @click="closeVideo">×</button>
        </div>
        <div class="wx-video-stage">
          <video ref="videoEl" class="wx-video-player" :src="videoUrl" controls autoplay playsinline webkit-playsinline
            preload="metadata" @error="onVideoError" />
        </div>
        <div class="wx-video-actions">
          <button @click="onSaveVideoToGallery"><el-icon><Download /></el-icon> 保存到相册</button>
          <button @click="videoTransfer && onSaveAs(videoTransfer)"><el-icon><FolderOpened /></el-icon> 另存为</button>
        </div>
      </div>
    </teleport>
    <!-- 应用内文档预览 -->
    <teleport to="body">
      <div v-if="docVisible" class="wx-doc-lightbox" data-jc-overlay>
        <div class="wx-doc-head">
          <button class="wx-video-back" title="返回" @click="closeDoc">‹</button>
          <span class="wx-video-title">{{ docName }}</span>
          <button class="wx-video-close" title="关闭" @click="closeDoc">×</button>
        </div>
        <div v-if="docBusy" class="wx-doc-loading">正在渲染文档…</div>
        <div class="wx-doc-body" :class="{ 'is-rich': docKind === 'rich' }"
          @touchstart="onDocTouchStart" @touchmove="onDocTouchMove" @touchend="onDocTouchEnd">
          <div ref="docZoomEl" class="wx-doc-zoom"
            :style="{ transform: `translate3d(${docX}px, ${docY}px, 0) scale(${docScale})` }">
            <div v-if="docKind === 'pdf'" ref="docPdfPages" class="wx-doc-pages"></div>
            <div v-else-if="docKind === 'html'" class="wx-doc-html" v-html="docHtml"></div>
            <div v-else-if="docKind === 'rich'" ref="docRichEl" class="wx-doc-rich"></div>
            <pre v-else class="wx-doc-text">{{ docText }}</pre>
          </div>
        </div>
      </div>
    </teleport>
    <!-- 使用其他软件打开：底部上滑应用列表 -->
    <teleport to="body">
      <div v-if="openWithVisible" class="wx-appmask" @click="openWithVisible = false"></div>
      <div v-if="openWithVisible" class="wx-appsheet" data-jc-overlay>
        <div class="wx-appsheet-head">
          <span>使用其他软件打开</span>
          <button @click="openWithVisible = false">×</button>
        </div>
        <div class="wx-appsheet-list">
          <button v-for="app in openWithApps" :key="app.packageName" class="wx-app-item"
            @click="onOpenWithApp(app)">
            <img v-if="app.icon" :src="app.icon" :alt="app.label" />
            <span v-else class="wx-app-fallback">▦</span>
            <span class="wx-app-label">{{ app.label }}</span>
          </button>
          <div v-if="!openWithApps.length" class="wx-app-empty">未找到可用应用</div>
        </div>
      </div>
    </teleport>
    <!-- 文件二级菜单：PC 右键 / 手机长按（图标在上、文字在下，平铺） -->
    <teleport to="body">
      <div v-if="ctx.visible" class="wx-ctx-menu" :style="{ left: ctx.x + 'px', top: ctx.y + 'px' }" @click.stop>
        <button v-if="ctx.transfer && store.isMobile" @click="ctxAction('share')"><el-icon><Promotion /></el-icon><span>转发</span></button>
        <button v-if="ctx.transfer && !store.isMobile" @click="ctxAction('open')"><el-icon><FolderOpened /></el-icon><span>打开</span></button>
        <button v-if="ctx.transfer && ctx.transfer.direction === 'in'" @click="ctxAction('reveal')"><el-icon><FolderOpened /></el-icon><span>打开目录</span></button>
        <button v-if="ctx.transfer" @click="ctxAction('save')"><el-icon><Download /></el-icon><span>另存为</span></button>
        <button v-if="ctx.transfer && isImageFile(ctx.transfer)" @click="ctxAction('gallery')"><el-icon><Picture /></el-icon><span>存相册</span></button>
        <button v-if="ctx.text" @click="ctxAction('copy')"><el-icon><DocumentCopy /></el-icon><span>复制</span></button>
        <button v-if="ctx.transfer" @click="ctxAction('copyFile')"><el-icon><CopyDocument /></el-icon><span>复制</span></button>
        <button v-if="ctx.transfer" @click="ctxAction('copy')"><el-icon><DocumentCopy /></el-icon><span>复制路径</span></button>
        <button aria-label="多选" @click="ctxAction('multi')"><el-icon><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5" /><rect x="3" y="14" width="7" height="7" rx="1.5" /><path d="m5.5 6.5 1.2 1.2 2-2.4M5.5 17.5l1.2 1.2 2-2.4M14 6.5h7M14 17.5h7" /></svg></el-icon><span>多选</span></button>
        <button v-if="ctx.messageId" class="is-danger" @click="ctxAction('delete')"><el-icon><Delete /></el-icon><span>删除</span></button>
      </div>
    </teleport>
    <!-- 多选操作条 -->
    <teleport to="body">
      <div v-if="selectionMode" class="wx-selection-bar" @click.stop>
        <span>已选 {{ selectedIds.size }} 条</span>
        <button @click="saveSelected">保存文件</button>
        <button class="is-danger" @click="deleteSelected">删除</button>
        <button @click="exitSelection">取消</button>
      </div>
    </teleport>
  </div>
</template>

<script setup lang="ts">
/**
 * 本地互传页面（微信式左右布局，社区版功能）
 * 作者：JC
 */
import { computed, nextTick, onActivated, onBeforeUnmount, onDeactivated, onMounted, reactive, ref, watch } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { convertFileSrc } from '@tauri-apps/api/core'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import pdfWorkerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { ArrowDown, ArrowLeft, ArrowRight, Camera, CopyDocument, Delete, DocumentCopy, Download, EditPen, FolderOpened, FullScreen, List, MoreFilled, Picture, Promotion, Select } from '@element-plus/icons-vue'
import OsLogo from '@/components/lan/OsLogo.vue'
import { invoke } from '@/api'
import { copyText } from '@/utils/clipboard'
import { registerOverlayBack } from '@/utils/mobileBack'
import { useDockStore, MOBILE_DEFAULT_DOCK_PAGE } from '@/stores/dock'
import { useUnreadStore } from '@/stores/unread'
import { useLanTransferStore, isDeviceOnline, type LanDevice, type LanMessage, type LanTransfer } from '@/stores/lanTransfer'
import {
  granted as notifGranted,
  refreshNotificationPermission,
  requestNotificationAccess,
  sendObserved as notifSendObserved,
} from '@/composables/useNotificationPermission'

const store = useLanTransferStore()
const dockStore = useDockStore()
const unread = useUnreadStore()
const draft = ref('')

/**
 * 通知未开启提醒：
 * 本轮发过任意消息 + 系统通知不可用 → 顶部提示条。用户可手动关掉，关掉后本次运行不再打扰。
 */
const notifTipClosed = ref(false)
const showNotifTip = computed(() => (
  store.isMobile
  && notifSendObserved.value
  && notifGranted.value === false
  && !notifTipClosed.value
))

async function onEnableNotification(): Promise<void> {
  const ok = await requestNotificationAccess()
  if (ok) {
    notifTipClosed.value = true
    ElMessage.success('已开启消息通知')
  }
}

onMounted(() => { if (store.isMobile) void refreshNotificationPermission() })

/** 设备未读的会话 key：设备 id、安装 id 与「name:设备名」三种归档都统计 */
function deviceKeys(d: LanDevice): string[] {
  return Array.from(new Set(
    [d.id, d.installationId, `name:${d.name}`].filter((key): key is string => Boolean(key)),
  ))
}
/** 设备列表 / 设备下拉里显示的未读数：旧 ID 与名称桶只用于兼容消息，不重复计数。 */
function deviceUnread(d: LanDevice): number { return unread.lanOf(d.installationId || d.id) }

/** 除当前会话外，其他设备会话的未读数；移动端顶栏据此提示有未读，引导展开下拉切换。 */
const otherUnread = computed(() => {
  const active = store.activeDevice
  const activeCount = active ? deviceUnread(active) : 0
  return Math.max(0, unread.lanTotal - activeCount)
})

/**
 * 互传页是否处于「用户可见的前台」：
 * keep-alive 激活 + 窗口未隐藏 +（移动端直接视为可见；桌面端要求窗口有焦点）。
 * 满足时当前活跃设备的未读清零（微信式）。
 */
const pageActivated = ref(false)
const pageForeground = ref(false)
function computeForeground(): boolean {
  return document.visibilityState === 'visible' && (store.isMobile || document.hasFocus())
}
function clearForegroundUnread() {
  if (store.isMobile) store.markActiveSessionRead()
  else store.markAllSessionsRead()
}
function syncPageForeground() {
  pageForeground.value = pageActivated.value && computeForeground()
  if (!pageForeground.value) return
  clearForegroundUnread()
}
function onWindowFocus() {
  requestAnimationFrame(syncPageForeground)
}
function onVisibilityChange() {
  syncPageForeground()
}

interface Pending { name: string; size: number; path?: string; file?: File; thumb?: string }
const pending = ref<Pending[]>([])
const objectUrls = new Set<string>()

const IMAGE_EXTS = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp']
function fileToDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result))
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
  })
}
function makePending(name: string, size: number, path?: string, file?: File): Pending {
  const p: Pending = { name, size, path, file }
  const ext = name.split('.').pop()?.toLowerCase() || ''
  if (IMAGE_EXTS.includes(ext)) {
    try {
      if (path) {
        p.thumb = convertFileSrc(path)
      } else if (file) {
        // 粘贴截图在 WebView2 里 object URL 偶发不可用，改用 FileReader data URL 保证缩略图可见
        void fileToDataUrl(file).then((url) => { p.thumb = url }).catch(() => { /* 回退类型图标 */ })
      }
    } catch { /* 缩略图生成失败则回退到类型图标 */ }
  }
  return p
}

/**
 * 粘贴文件：WebView2 会把剪贴板中的文件对象放进 clipboardData.files；
 * 部分平台只给路径文本，则按路径加入待发送列表。
 */
function onPaste(e: ClipboardEvent) {
  const files = Array.from(e.clipboardData?.files || [])
  if (files.length) {
    e.preventDefault()
    for (const f of files) pending.value.push(makePending(f.name, f.size, undefined, f))
    ElMessage.success(`已添加 ${files.length} 个粘贴的文件`)
    return
  }
  const text = (e.clipboardData?.getData('text/uri-list') || e.clipboardData?.getData('text/plain') || '').trim()
  if (!text || /[\r\n]/.test(text)) return
  const path = text.replace(/^file:\/\//i, '').replace(/^"/, '').replace(/"$/, '')
  if (!/^([A-Za-z]:[\\/]|\/)/.test(path)) return
  e.preventDefault()
  pending.value.push(makePending(baseName(path), 0, path))
  ElMessage.success('已添加粘贴的文件')
}

/** 自绘「粘贴」菜单读到剪贴板图片时，转成本页待发送文件 */
function onClipboardFiles(event: Event) {
  const files = (event as CustomEvent<File[]>).detail
  if (!files?.length) return
  event.preventDefault()
  for (const f of files) pending.value.push(makePending(f.name, f.size, undefined, f))
  ElMessage.success(`已添加 ${files.length} 个粘贴的文件`)
}

/** 自绘「粘贴」菜单读到剪贴板文件路径（桌面 CF_HDROP）时，转成本页待发送文件 */
function onClipboardPaths(event: Event) {
  const paths = (event as CustomEvent<string[]>).detail
  if (!paths?.length) return
  event.preventDefault()
  for (const path of paths) pending.value.push(makePending(baseName(path), 0, path))
  ElMessage.success(`已添加 ${paths.length} 个粘贴的文件`)
}

function removePending(i: number) {
  const p = pending.value[i]
  if (p?.thumb && p.thumb.startsWith('blob:')) {
    URL.revokeObjectURL(p.thumb)
    objectUrls.delete(p.thumb)
  }
  pending.value.splice(i, 1)
}

/** 按扩展名返回徽标文字与配色类，PDF 单独高亮 */
function fileBadge(name: string): { text: string; cls: string } {
  const ext = name.split('.').pop()?.toLowerCase() || ''
  if (ext === 'pdf') return { text: 'PDF', cls: 'pdf' }
  if (['doc', 'docx'].includes(ext)) return { text: 'DOC', cls: 'doc' }
  if (['xls', 'xlsx', 'csv'].includes(ext)) return { text: 'XLS', cls: 'xls' }
  if (['ppt', 'pptx'].includes(ext)) return { text: 'PPT', cls: 'ppt' }
  if (['zip', 'rar', '7z', 'tar', 'gz'].includes(ext)) return { text: 'ZIP', cls: 'zip' }
  if (['txt', 'md', 'log', 'json'].includes(ext)) return { text: 'TXT', cls: 'txt' }
  return { text: ext.slice(0, 4).toUpperCase() || 'FILE', cls: 'file' }
}
const fileInput = ref<HTMLInputElement | null>(null)
const imageInput = ref<HTMLInputElement | null>(null)
const cameraInput = ref<HTMLInputElement | null>(null)
const messagesEl = ref<HTMLElement | null>(null)
const chatEl = ref<HTMLElement | null>(null)
const rootEl = ref<HTMLElement | null>(null)
const previewUrl = ref('')
const previewVisible = ref(false)
const previewName = ref('')
const previewTransfer = ref<LanTransfer | null>(null)
let previewUsingData = false
/** 多图预览：当前图片在 imagePreviewList 中的下标 */
const previewIndex = ref(0)
/** 图片预览双指缩放倍率与平移（以手势中心为缩放锚点） */
const previewScale = ref(1)
const previewX = ref(0)
const previewY = ref(0)
const lightboxImgEl = ref<HTMLImageElement | null>(null)
/** 文档预览双指缩放倍率与平移 */
const docScale = ref(1)
const docX = ref(0)
const docY = ref(0)
const docZoomEl = ref<HTMLElement | null>(null)
/** docx 保持原页宽时的最小缩放（按容器宽度等比适配） */
const docBaseScale = ref(1)
/** 当前会话中已完成、可在预览弹窗里前后切换的图片消息，按时间顺序排列 */
const imagePreviewList = computed<LanTransfer[]>(() =>
  store.activeMessages
    .filter((m) => m.file && isImageFile(m.file) && m.file.status === 'done')
    .map((m) => m.file!),
)
/** 视频应用内预览 */
const videoVisible = ref(false)
const videoUrl = ref('')
const videoName = ref('')
const videoTransfer = ref<LanTransfer | null>(null)
const videoThumbUrls = reactive<Record<string, string>>({})
/** 记录已尝试的路径：接收完成时临时 .part 会被替换成持久路径，需要重新取封面 */
const videoThumbPaths = reactive<Record<string, string>>({})
const failedVideoThumbs = reactive(new Set<string>())
const loadingVideoThumbs = new Map<string, string>()
/** 封面抽取失败次数：失败不再永久拉黑，最多重试 3 次，避免一次瞬时失败就永远是黑底 */
const videoThumbAttempts = new Map<string, number>()
/** 文档应用内预览 */
const docVisible = ref(false)
const docName = ref('')
const docHtml = ref('')
const docText = ref('')
const docKind = ref<'html' | 'text' | 'pdf' | 'rich'>('text')
const docUrl = ref('')
const docBusy = ref(false)
const docRichEl = ref<HTMLElement | null>(null)
const docPdfPages = ref<HTMLElement | null>(null)
const docTransfer = ref<LanTransfer | null>(null)
let pptxPreviewer: ReturnType<typeof import('pptx-preview').init> | null = null
/** 使用其他软件打开列表 */
const openWithVisible = ref(false)
const openWithApps = ref<Array<{ packageName: string; label: string; icon: string }>>([])
const openWithTransfer = ref<LanTransfer | null>(null)
/** 文件二级菜单状态（PC 右键 / 手机长按） */
const ctx = reactive({ visible: false, x: 0, y: 0, transfer: null as LanTransfer | null, messageId: '', text: '' })
/** 多选模式 */
const selectionMode = ref(false)
const selectedIds = reactive(new Set<string>())
type SaveTarget = { kind: 'local'; path: string } | { kind: 'android'; uri: string }
const diagnosing = ref(false)

// 分隔条：消息区高度（px），输入区占剩余
const messagesHeight = ref(320)
/** 桌面端消息区高度由分隔条决定；移动端交给 flex 撑满（mobile.css 覆盖） */
const messagesStyle = computed(() => store.isMobile ? {} : { flex: `0 0 ${messagesHeight.value}px` })
let resizeCleanup: (() => void) | null = null
let messagesHeightInitialized = false

/** 消息区高度上限：聊天容器高度扣掉分隔条/composer最小高度，保证输入区与固定底栏都有空间 */
function maxMessagesHeight(): number {
  const chatH = chatEl.value?.clientHeight || window.innerHeight - 100
  const pendingH = chatEl.value?.querySelector('.wx-pending')?.clientHeight || 0
  // 工具栏绝对定位固定 48px，composer 的 padding-bottom 已预留这 48px；
  // 内容区再保留 60px + 待发送预览高度。
  const minComposerH = 60 + 48 + pendingH
  return Math.max(120, chatH - 6 - minComposerH)
}

/** 窗口尺寸变化后重新约束；首次按可用高度的 92% 给消息区，避免输入区占比过大 */
function onWindowResize() {
  const max = maxMessagesHeight()
  if (!messagesHeightInitialized && !store.isMobile) {
    messagesHeight.value = Math.round(max * 0.92)
    messagesHeightInitialized = true
  } else {
    messagesHeight.value = Math.min(messagesHeight.value, max)
  }
}

function onResizeStart(e: MouseEvent) {
  e.preventDefault()
  const startY = e.clientY
  const startH = messagesHeight.value
  const maxH = maxMessagesHeight()
  const onMove = (ev: MouseEvent) => {
    const h = startH + (ev.clientY - startY)
    messagesHeight.value = Math.max(120, Math.min(maxH, h))
  }
  const onUp = () => {
    window.removeEventListener('mousemove', onMove)
    window.removeEventListener('mouseup', onUp)
    resizeCleanup = null
  }
  window.addEventListener('mousemove', onMove)
  window.addEventListener('mouseup', onUp)
  resizeCleanup = onUp
}

// Tauri 原生文件拖放监听（WebView 里 dataTransfer.files 不可用，必须用该 API 拿路径）
let unlistenDrop: UnlistenFn | null = null
let unlistenLanDone: UnlistenFn | null = null
let unlistenSendDone: UnlistenFn | null = null
let unlistenFocus: UnlistenFn | null = null

/** 传输完成后主动重建缩略图：仅靠 computed 的 deep watch 在部分场景不会重算 */
function refreshThumbFor(t: LanTransfer) {
  if (!isImageFile(t)) return
  const latest = store.transfers.find((item) => item.id === t.id) || t
  delete thumbUrls[t.id]
  failedThumbs.delete(t.id)
  if (latest.path) thumbPaths[t.id] = latest.path
  if (loadingThumbs.get(t.id) !== latest.path) loadingThumbs.delete(t.id)
  void nextTick(() => { void ensureThumb(latest) })
}

onMounted(async () => {
  store.checkFirstHint()
  // 接收完成 / 发送完成都立刻刷新图片缩略图，避免必须重启才显示
  try {
    unlistenLanDone = await listen<LanTransfer>('lan-done', (e) => refreshThumbFor(e.payload))
    unlistenSendDone = await listen<LanTransfer>('lan-send-done', (e) => refreshThumbFor(e.payload))
  } catch { /* ignore */ }
  window.addEventListener('resize', onWindowResize)
  window.addEventListener('focus', onWindowFocus)
  document.addEventListener('visibilitychange', onVisibilityChange)
  requestAnimationFrame(onWindowResize)
  if (!store.isMobile) {
    try {
      unlistenFocus = await getCurrentWebviewWindow().onFocusChanged(({ payload: focused }) => {
        if (focused) onWindowFocus()
        else pageForeground.value = false
      })
    } catch { /* ignore */ }
  }
  syncPageForeground()
  if (!store.isMobile) {
    try {
      unlistenDrop = await getCurrentWebviewWindow().onDragDropEvent((event) => {
        const p = event.payload
        if (p.type === 'drop' && p.paths?.length) {
          for (const path of p.paths) {
            pending.value.push(makePending(baseName(path), 0, path))
          }
          ElMessage.success(`已添加 ${p.paths.length} 个待发送文件`)
        } else if (p.type === 'over') {
          // 悬停高亮由浏览器 dragover 负责
        }
      })
    } catch (e) {
      console.warn('[lan] onDragDropEvent 注册失败，回退浏览器拖拽:', e)
      // 回退：浏览器原生 drop（部分平台可用）
      const el = document.querySelector('.wx')
      el?.addEventListener('dragover', (ev) => ev.preventDefault())
      el?.addEventListener('drop', (ev: any) => {
        const files = Array.from(ev.dataTransfer?.files || []) as File[]
        for (const f of files) pending.value.push(makePending(f.name, f.size, undefined, f))
      })
    }
  }
})

onBeforeUnmount(() => {
  unlistenDrop?.()
  unlistenLanDone?.()
  unlistenSendDone?.()
  unlistenFocus?.()
  resizeCleanup?.()
  window.removeEventListener('resize', onWindowResize)
  window.removeEventListener('focus', onWindowFocus)
  document.removeEventListener('visibilitychange', onVisibilityChange)
  objectUrls.forEach((url) => URL.revokeObjectURL(url))
  objectUrls.clear()
})

function baseName(path: string): string {
  const parts = path.replace(/\\/g, '/').split('/')
  return parts[parts.length - 1] || path
}

// ---- 移动端交互 ----
/** 左上返回：回到移动端默认页（与系统返回键语义一致） */
function onBack() {
  dockStore.clearMobileSubPages()
  dockStore.setActivePage(MOBILE_DEFAULT_DOCK_PAGE)
}
/** 顶部下拉：与系统分享选择器共用同一设备列表；置顶设备排最前 */
const dropdownDevices = computed(() =>
  [...store.selectableDevices].sort((a, b) =>
    Number(store.isDevicePinned(b)) - Number(store.isDevicePinned(a))))
function isDeviceOffline(device: LanDevice) {
  return !isDeviceOnline(device)
}
function deviceDisplayName(device: LanDevice): string {
  return store.getDeviceAlias(device) || device.name
}
/** 消息头像用：出站取本机平台，入站按会话键匹配设备平台 */
function messagePlatform(m: LanMessage): string {
  if (m.direction === 'out') return store.selfInfo?.platform || ''
  const key = m.sessionKey
  const d = store.devices.find((x) =>
    x.installationId === key || x.id === key || `name:${x.name}` === key)
  return d?.platform || ''
}
const activeDeviceTitle = computed(() => store.activeDevice ? deviceDisplayName(store.activeDevice) : '未发现设备')
const deviceAliasVisible = ref(false)
const deviceAliasDraft = ref('')
let aliasDevice: LanDevice | null = null
function openDeviceAlias(device: LanDevice) {
  aliasDevice = device
  deviceAliasDraft.value = store.getDeviceAlias(device)
  deviceAliasVisible.value = true
}
function saveDeviceAlias() {
  if (!aliasDevice) return
  store.setDeviceAlias(aliasDevice, deviceAliasDraft.value)
  deviceAliasVisible.value = false
  ElMessage.success(deviceAliasDraft.value.trim() ? '设备备注已保存' : '设备备注已清除')
}
function deviceStatus(device: LanDevice): 'online' | 'offline' {
  return isDeviceOffline(device) ? 'offline' : 'online'
}
function onDeviceCommand(id: string) {
  store.selectDevice(String(id))
}
function onTogglePin(device: LanDevice) {
  store.toggleDevicePinned(device)
  ElMessage.success(store.isDevicePinned(device) ? '已置顶该设备' : '已取消置顶')
}
/** 设备三点二级菜单：置顶 / 备注 / 删除 */
function onDeviceAction(device: LanDevice, cmd: string) {
  if (cmd === 'pin') onTogglePin(device)
  else if (cmd === 'alias') openDeviceAlias(device)
  else if (cmd === 'delete') onDeleteDevice(device)
}
function onDeleteDevice(device: LanDevice) {
  ElMessageBox.confirm(
    `确定删除设备「${deviceDisplayName(device)}」吗？将同时删除与该设备的聊天记录和文件记录。`,
    '删除设备',
    { confirmButtonText: '删除', cancelButtonText: '取消', type: 'warning' },
  ).then(async () => {
    try {
      await store.forgetDevice(device)
      ElMessage.success('已删除设备')
    } catch (e: any) { ElMessage.error(String(e?.message || e)) }
  }).catch(() => { /* 用户取消 */ })
}
function onMenuCommand(cmd: string) {
  if (cmd === 'refresh') void store.refresh()
  else if (cmd === 'diag') void onDiagnose()
  else if (cmd === 'perfLog') void onOpenPerfLog()
  else if (cmd === 'sendLog') void onSendPerfLog()
  else if (cmd === 'clear') onClearSession()
}

/** 手机端：把本机测速日志发送给当前电脑设备 */
async function onSendPerfLog() {
  if (!store.activeDevice) {
    ElMessage.warning('暂无在线设备可发送')
    return
  }
  try {
    await store.sendPerfLog()
  } catch { /* 错误由 store.errorMsg 统一展示 */ }
}

/** PC 端：打开本机测速日志文件 */
async function onOpenPerfLog() {
  try {
    await store.openPerfLog()
  } catch { /* 错误由 store.errorMsg 统一展示 */ }
}

onActivated(() => {
  pageActivated.value = true
  syncPageForeground()
  // 冷启动时 bootstrap 可能仍在后台订阅事件/恢复历史；先等内核就绪再拉状态，
  // 避免 lan_status 抢在 lan_start 前构造单例导致首点互传卡住。
  if (store.isMobile) void (async () => { await store.ready; await store.refresh() })()
})
onDeactivated(() => {
  pageActivated.value = false
  pageForeground.value = false
})

// 整窗下滑刷新设备列表：手势绑定在根容器，下滑的是整个 APP 窗口而非消息区。
// 仅当起始触点不在滚动中的消息区内时接管，避免与消息区滚动冲突。
const pullDist = ref(0)
const pullRefreshing = ref(false)
/** 触发刷新阈值（下拉位移 > 该值） */
const PULL_THRESHOLD = 56
let pullStartY = 0
let pulling = false

/** 下拉时整窗下移的位移样式 */
const pullStyle = computed(() => (pullDist.value > 0 && store.isMobile)
  ? { transform: `translateY(${pullDist.value}px)`, transition: 'none' }
  : { transform: 'translateY(0)', transition: 'transform .2s ease' })

/** 短震动反馈（Android WebView 支持 navigator.vibrate，PC/不支持时静默忽略） */
function buzz(ms = 30) {
  try { navigator.vibrate?.(ms) } catch { /* 忽略 */ }
}

function onPullStart(e: TouchEvent) {
  if (!store.isMobile || e.touches.length !== 1 || pullRefreshing.value) return
  // 若触点在消息区且消息区已滚动，交给消息区自己处理
  const target = e.target as HTMLElement | null
  if (target?.closest('.wx-messages') && (messagesEl.value?.scrollTop ?? 0) > 0) return
  // 忽略交互控件（按钮/下拉/输入框）上的手势
  if (target?.closest('button, input, textarea, .el-dropdown, [data-swipe-ignore]')) return
  pullStartY = e.touches[0].clientY
  pulling = true
}
function onPullMove(e: TouchEvent) {
  if (!pulling) return
  const dy = e.touches[0].clientY - pullStartY
  if (dy <= 0) {
    pullDist.value = 0
    return
  }
  // 阻尼：下拉越远位移增长越慢，上限 80px
  pullDist.value = Math.min(80, dy * 0.45)
  if (e.cancelable) e.preventDefault()
}
function onPullEnd() {
  if (!pulling) return
  pulling = false
  if (pullDist.value > PULL_THRESHOLD) {
    buzz(35)
    pullRefreshing.value = true
    void store.refresh().finally(() => {
      setTimeout(() => { pullRefreshing.value = false }, 400)
    })
  }
  pullDist.value = 0
}

/** 滚动到最新消息（消息列表底部） */
function scrollToLatest(smooth = false) {
  void nextTick(() => {
    const el = messagesEl.value
    if (!el) return
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? 'smooth' : 'auto' })
  })
}
// 新消息到达、切换到其他设备会话时，自动定位到最新消息
watch(() => store.activeMessages.length, () => scrollToLatest())
watch(() => store.activeDeviceId, () => scrollToLatest())
onActivated(() => scrollToLatest())

// 页面处于前台可见时：当前设备有新消息 / 切换设备，都立即清零该设备未读
watch(() => [store.activeDeviceId, store.activeMessages.length], () => syncPageForeground())

/** 移动端消息区占满剩余高度（无分隔条） */
watch(() => store.isMobile, (m) => {
  if (m) messagesHeight.value = Math.max(120, window.innerHeight - 170)
}, { immediate: true })

// ---- 发送 ----
/** 发送中锁：同一消息未发出前重复点击只允许一次，避免卡顿/延迟下重复发送 */
const sending = ref(false)
async function onSend() {
  if (sending.value) return
  const device = store.activeDevice
  if (!device) return
  const text = draft.value.trim()
  if (!text && pending.value.length === 0) return
  sending.value = true
  try {
    if (text) {
      try {
        await store.sendText(device, text)
        draft.value = ''
      } catch {
        // 错误已由 store.errorMsg → 页面顶部 el-alert 统一展示，避免重复弹窗
        return
      }
    }
    if (pending.value.length) await sendPending(device)
    scrollToBottom()
  } finally {
    sending.value = false
  }
}

async function onSendText() {
  const device = store.activeDevice
  if (!device || !draft.value.trim()) return
  try {
    await store.sendText(device, draft.value.trim())
    draft.value = ''
  } catch {
    // 错误由 store.errorMsg → el-alert 统一展示
  }
}

async function sendPending(device: LanDevice) {
  for (const p of [...pending.value]) {
    // 发起发送的瞬间就移除待发预览，不等传输完成；失败会在气泡上体现为失败状态
    pending.value = pending.value.filter((item) => item !== p)
    if (p.thumb && p.thumb.startsWith('blob:')) { objectUrls.delete(p.thumb); URL.revokeObjectURL(p.thumb) }
    try {
      if (p.path) {
        // 桌面：磁盘路径直连（不经 base64，吃满带宽）
        await store.sendFile(device, p.path, p.size || 0)
      } else if (p.file) {
        await store.sendFileBytes(device, p.file)
      }
    } catch {
      // 错误由 store.errorMsg → el-alert 统一展示
    }
  }
}

/** 工具栏首要附件按钮：桌面选文件，手机端直接打开系统相册 */
async function onPickFile() {
  const device = store.activeDevice
  if (!device) return
  if (store.isMobile) {
    await onPickImages()
    return
  }
  try {
    const path = await invoke<string | null>('lan_pick_file')
    if (!path) return
    await ElMessageBox.confirm(`确认发送文件「${baseName(path)}」给 ${device.name}？`, '发送文件', {
      confirmButtonText: '确认发送', cancelButtonText: '取消', type: 'info',
    })
    await store.sendFile(device, path)
    ElMessage.success('文件发送完成')
  } catch (err: any) {
    if (err === 'cancel' || err?.message === 'cancel') return
    // 错误由 store.errorMsg → el-alert 统一展示
  }
}

async function onFilesPicked(e: Event) {
  const input = e.target as HTMLInputElement
  const files = Array.from(input.files || [])
  input.value = ''
  if (!files.length) return
  const device = store.activeDevice
  if (!device) return
  await ElMessageBox.confirm(`确认发送 ${files.length} 个文件给 ${device.name}？`, '发送文件', {
    confirmButtonText: '确认发送', cancelButtonText: '取消', type: 'info',
  }).catch(() => { throw new Error('cancel') })
  for (const f of files) {
    try { await store.sendFileBytes(device, f) } catch { /* 错误由 store.errorMsg → el-alert 统一展示 */ }
  }
  ElMessage.success('已开始发送文件')
}

interface GalleryImage { name: string; data: string; path?: string }

/** 直接触发系统授权框，不再叠加应用自己的确认弹窗 */
async function ensurePermission(kind: 'gallery' | 'camera' | 'notifications'): Promise<boolean> {
  if (!store.isMobile) return true
  try { await invoke('lan_request_permission', { kind }) } catch { /* 拒绝后由后续操作失败提示 */ }
  return true
}

function base64ToFile(data: string, name: string): File {
  const binary = atob(data)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i)
  const type = /\.png$/i.test(name) ? 'image/png' : /\.webp$/i.test(name) ? 'image/webp' : 'image/jpeg'
  return new File([bytes], name, { type })
}

/**
 * 始终先尝试原生系统相册（照片选择器）；移动端可用时绝不会落到 input[type=file]，
 * 避免系统再弹「打开文件 / 图库」选择框。桌面端命令返回空数组，回退到文件输入。
 */
let pickingImages = false
async function onPickImages() {
  // 系统相册的 ActivityResult 回调是全局单槽，重复点击会让第一个 Promise 永久挂起。
  if (pickingImages) return
  pickingImages = true
  try {
    // 触屏设备一律不走 input[type=file]：否则会被系统兜底成「选择文件」管理器，
    // 而不是系统相册。桌面端才允许回退到文件输入。
    const touchDevice = typeof navigator !== 'undefined' && navigator.maxTouchPoints > 0
    const nativeOnly = store.isMobile || touchDevice
    let images: GalleryImage[] = []
    try {
      // 超时兜底：原生回调丢失时不能让 UI 永久停在「正在选择」。
      // includeVideo：相册里同时显示图片与视频，选中视频直接走同一条发送链路。
      images = await invoke<GalleryImage[]>('lan_pick_gallery_images', { includeVideo: true }, { timeoutMs: 120000 }) || []
    } catch (e: any) {
      const msg = String(e?.message || e)
      // 用户在系统相册里取消，不应再退回文件选择器
      if (msg.includes('cancel')) return
      if (nativeOnly) {
        ElMessage.error(`打开系统相册失败：${msg}`)
        return
      }
      images = []
    }
    if (!images.length) {
      if (nativeOnly) {
        ElMessage.error('系统相册未返回图片或视频')
        return
      }
      imageInput.value?.click()
      return
    }
    const device = store.activeDevice
    if (!device) return
    ElMessage.info(`正在读取 ${images.length} 个文件…`)
    // 逐张 await 会让「已开始发送」迟迟不出现：首图若在等对方握手/探测，后面的图
    // 全被串行阻塞，用户看到的就是「点了没反应、像卡住」。这里限制并发 3 张，
    // 走路径直连（原生已把图片落到 cacheDir，不经过 base64 IPC）。
    const queue = [...images]
    const failures: string[] = []
    const sendOne = async (img: GalleryImage) => {
      try {
        if (img.path) await store.sendFile(device, img.path)
        else await store.sendFileBytes(device, base64ToFile(img.data, img.name))
      } catch (e: any) {
        failures.push(String(e?.message || e))
      }
    }
    const workers = Array.from({ length: Math.min(3, queue.length) }, async () => {
      for (;;) {
        const img = queue.shift()
        if (!img) return
        await sendOne(img)
      }
    })
    await Promise.all(workers)
    if (failures.length) ElMessage.error(`${failures.length} 个文件发送失败：${failures[0]}`)
    else ElMessage.success(`已开始发送 ${images.length} 个文件`)
  } finally {
    pickingImages = false
  }
}

/** 拍照：申请相机权限后走原生 ACTION_IMAGE_CAPTURE */
let takingPhoto = false
async function onTakePhoto() {
  if (!store.isMobile) {
    cameraInput.value?.click()
    return
  }
  // 原生相机是 ActivityResult 单槽，重复点击会让前一个 Promise 永久挂起
  if (takingPhoto) return
  takingPhoto = true
  try {
    const ok = await ensurePermission('camera')
    if (!ok) return
    const device = store.activeDevice
    if (!device) {
      ElMessage.warning('请先选择接收设备')
      return
    }
    // WebView 的 <input capture> 在 Android 上会被忽略、只弹相册，必须走原生相机
    const shot = await invoke<{ name: string; path: string }>(
      'lan_capture_photo', {}, { timeoutMs: 180000 },
    )
    if (!shot?.path) {
      ElMessage.error('拍照未返回图片')
      return
    }
    await store.sendFile(device, shot.path)
    ElMessage.success('已开始发送照片')
  } catch (e: any) {
    const msg = String(e?.message || e)
    if (!msg.includes('cancel')) ElMessage.error(`拍照失败：${msg}`)
  } finally {
    takingPhoto = false
  }
}
async function onImagesPicked(e: Event) {
  const input = e.target as HTMLInputElement
  const files = Array.from(input.files || [])
  input.value = ''
  if (!files.length) return
  const device = store.activeDevice
  if (!device) return
  for (const f of files) {
    // 这条是桌面端回退路径（File 对象没有本地路径，只能整块读进内存），
    // 视频动辄几百 MB，超限直接引导走「发送文件」而不是把界面拖死
    if (f.size > 200 * 1024 * 1024) {
      ElMessage.error(`${f.name} 超过 200MB，请用「发送文件」选择`)
      continue
    }
    try { await store.sendFileBytes(device, f) } catch { /* 错误由 store.errorMsg 统一展示 */ }
  }
  ElMessage.success(`已开始发送 ${files.length} 个文件`)
}

// ---- 消息记录：进入独立页面 ----
function onOpenHistory() {
  dockStore.setActivePage('lanHistory')
}

/** 一键诊断：本机 HTTP 自检 + 逐设备 TCP 探测，定位 /offer 连接失败原因 */
async function onDiagnose() {
  if (diagnosing.value) return
  diagnosing.value = true
  try {
    const diag = await invoke<any>('lan_diag')
    const esc = (v: unknown) => String(v ?? '').replace(/[&<>]/g, (c) => c === '&' ? '&amp;' : c === '<' ? '&lt;' : '&gt;')
    const lines: string[] = [
      `本机：${esc(diag.self?.name)}（${esc(diag.self?.platform)}）`,
      `本机地址：${esc(diag.self?.ip)}:${esc(diag.self?.port)}`,
      `本机 HTTP 自检（回环）：${esc(diag.localHttpHealth)}`,
      `本机 HTTP 自检（局域网IP）：${esc(diag.localLanHealth)}`,
      `本机网卡：${esc((diag.localIfaces || []).join('、'))}`,
      '',
    ]
    if (!store.selectableDevices.length) {
      lines.push('未发现在线设备：请确认双方在同一局域网、互传服务已启动')
    } else {
      for (const d of store.selectableDevices) {
        const result = await invoke<string>('lan_probe', { host: d.ip, port: d.port })
        lines.push(`${esc(d.name)}（${esc(d.ip)}:${d.port}）：${esc(result)}`)
        if (d.filePull && d.platform === 'Android' && !result.startsWith('REACHABLE ')) {
          lines.push('Android 可通过主动连接本机接收文件。')
        }
      }
    }
    lines.push('', esc(diag.hint))
    await ElMessageBox.alert(lines.join('<br/>'), '网络诊断', {
      dangerouslyUseHTMLString: true,
      confirmButtonText: '关闭',
    })
  } catch (e: any) {
    ElMessage.error(`诊断失败：${String(e?.message || e)}`)
  } finally {
    diagnosing.value = false
  }
}

function onClearSession() {
  ElMessageBox.confirm('确定清空当前会话的全部记录吗？', '清空记录', {
    confirmButtonText: '清空', cancelButtonText: '取消', type: 'warning',
  }).then(() => { store.clearActiveSession(); ElMessage.success('已清空') }).catch(() => {})
}

function scrollToBottom() {
  setTimeout(() => { const el = messagesEl.value; if (el) el.scrollTop = el.scrollHeight }, 50)
}

// ---- 工具 ----
/** 缩略图缓存：key=传输 id，value=可直接作为 img.src 的 URL */
const thumbUrls = reactive<Record<string, string>>({})
/** 缩略图加载失败的传输 id */
const failedThumbs = reactive(new Set<string>())
/** 已切换到原生图片 data URL，避免 asset 协议失败后重复重试 */
const thumbFallbacks = reactive(new Set<string>())
const loadingThumbs = new Map<string, string>()
/** 是否图片文件（按 mime 或扩展名判断） */
function isImageFile(t: LanTransfer | null): boolean {
  if (!t) return false
  if (t.mime?.startsWith('image/')) return true
  return /\.(png|jpe?g|gif|webp|bmp|svg)$/i.test(t.name)
}
/** 是否视频文件 */
function isVideoFile(t: LanTransfer | null): boolean {
  if (!t) return false
  if (t.mime?.startsWith('video/')) return true
  return /\.(mp4|mov|avi|mkv|webm|m4v|3gp)$/i.test(t.name)
}
/** 是否 PDF（按扩展名或 application/pdf MIME 判定，兼容文件名缺扩展名的情况） */
function isPdfFile(t: LanTransfer | null): boolean {
  if (!t) return false
  return /\.pdf$/i.test(t.name) || t.mime === 'application/pdf'
}
/** 是否可在应用内渲染的常见文档 */
function isDocFile(t: LanTransfer | null): boolean {
  if (!t) return false
  return /\.(pdf|docx?|xlsx?|csv|pptx?|txt|md|log|json|xml|yaml|yml)$/i.test(t.name)
    || t.mime === 'application/pdf'
}
/** 记录每个传输已尝试的路径：发送中的临时文件路径会被 outbox 持久路径替换，需重试缩略图 */
const thumbPaths = reactive<Record<string, string>>({})

/** 为图片消息准备缩略图：移动端走原生 data URL，桌面端用 asset 协议 */
async function ensureThumb(t: LanTransfer): Promise<void> {
  if (!t?.path || t.status !== 'done' || failedThumbs.has(t.id)) return
  if (thumbUrls[t.id] || loadingThumbs.has(t.id)) return
  const path = t.path
  loadingThumbs.set(t.id, path)
  try {
    const url = store.isMobile
      ? await invoke<string>('lan_image_data', { path, maxPx: 480 }, { timeoutMs: 10000 })
      : convertFileSrc(path)
    const latest = store.transfers.find((x) => x.id === t.id)
    if (latest?.path && latest.path !== path) return
    thumbUrls[t.id] = url
  } catch {
    const latest = store.transfers.find((x) => x.id === t.id)
    if (latest?.path && latest.path !== path) return
    if (thumbPaths[t.id] === path) failedThumbs.add(t.id)
  } finally {
    if (loadingThumbs.get(t.id) === path) loadingThumbs.delete(t.id)
  }
}
function onThumbError(t: LanTransfer) {
  delete thumbUrls[t.id]
  if (!t.path || t.status !== 'done') return
  if (thumbFallbacks.has(t.id)) {
    failedThumbs.add(t.id)
    return
  }
  const path = t.path
  thumbFallbacks.add(t.id)
  void invoke<string>('lan_image_data', { path, maxPx: 480 }, { timeoutMs: 10000 })
    .then((url) => {
      const latest = store.transfers.find((x) => x.id === t.id)
      if (latest?.path && latest.path !== path) return
      thumbUrls[t.id] = url
    })
    .catch(() => {
      const latest = store.transfers.find((x) => x.id === t.id)
      if (!latest?.path || latest.path === path) failedThumbs.add(t.id)
    })
}
/** 消息列表变化后补齐所有已完成图片的缩略图 */
watch(() => store.activeMessages, (msgs) => {
  for (const m of msgs) {
    const f = m.file
    if (!f || !isImageFile(f)) continue
    // 路径变化（临时文件 → outbox 持久副本）时清空缓存/失败标记并重试
    if (f.path && thumbPaths[f.id] !== f.path) {
      thumbPaths[f.id] = f.path
      delete thumbUrls[f.id]
      failedThumbs.delete(f.id)
      thumbFallbacks.delete(f.id)
      loadingThumbs.delete(f.id)
    }
    void ensureThumb(f)
  }
}, { deep: true, immediate: true })

/** 消息列表变化后补齐已完成的视频封面 */
watch(() => store.activeMessages, (msgs) => {
  for (const m of msgs) {
    const f = m.file
    if (!f || !isVideoFile(f)) continue
    // 路径从临时 .part 换成最终文件后重新取封面，避免一直用旧路径失败结果
    if (f.path && videoThumbPaths[f.id] !== f.path) {
      videoThumbPaths[f.id] = f.path
      delete videoThumbUrls[f.id]
      failedVideoThumbs.delete(f.id)
      loadingVideoThumbs.delete(f.id)
    }
    void ensureVideoThumb(f)
  }
}, { deep: true, immediate: true })

/** 按扩展名返回文件图标文字与配色 */
function fileIcon(name: string): { label: string; color: string } {
  const ext = name.split('.').pop()?.toLowerCase() || ''
  if (ext === 'pdf') return { label: 'PDF', color: '#e5484d' }
  if (['doc', 'docx'].includes(ext)) return { label: 'DOC', color: '#2b6cd4' }
  if (['xls', 'xlsx', 'csv'].includes(ext)) return { label: 'XLS', color: '#1a9d62' }
  if (['ppt', 'pptx'].includes(ext)) return { label: 'PPT', color: '#e08a1e' }
  if (['zip', 'rar', '7z', 'tar', 'gz'].includes(ext)) return { label: 'ZIP', color: '#8b5cf6' }
  if (['txt', 'md', 'log', 'json'].includes(ext)) return { label: 'TXT', color: '#64748b' }
  if (['mp4', 'mov', 'avi', 'mkv'].includes(ext)) return { label: 'VID', color: '#0ea5b7' }
  if (['mp3', 'wav', 'm4a', 'flac'].includes(ext)) return { label: 'MP3', color: '#d946a8' }
  return { label: ext.slice(0, 4).toUpperCase() || 'FILE', color: '#909399' }
}
function percent(t: LanTransfer): number { return t.size ? Math.min(100, Math.round((t.received / t.size) * 100)) : 0 }
function speedText(t: LanTransfer): string { return t.speed && t.speed > 0 ? `${formatSize(t.speed)}/s` : '' }
function avgText(t: LanTransfer): string { return t.avgSpeed && t.avgSpeed > 0 ? `${formatSize(t.avgSpeed)}/s` : '' }
function formatSize(n: number): string {
  if (!n) return ''
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}
function statusText(s: string): string {
  if (s === 'pending') return '等待对方上线'
  if (s === 'done') return '已完成'
  if (s === 'failed') return '失败'
  if (s === 'paused') return '已暂停'
  if (s === 'cancelled') return '已取消'
  return '传输中'
}
function formatTime(ts: number): string {
  if (!ts) return ''
  const d = new Date(ts)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

// ---- 文件二级菜单：PC 右键 / 手机长按 ----
let pressTimer: number | null = null
let pressMoved = false
let pressX = 0
let pressY = 0
let suppressClick = false

function openCtx(e: { clientX: number; clientY: number }, t: LanTransfer | null, messageId: string, text = '') {
  ctx.transfer = t
  ctx.messageId = messageId
  ctx.text = text
  ctx.x = Math.max(8, Math.min(e.clientX, window.innerWidth - 340))
  ctx.y = Math.max(8, Math.min(e.clientY, window.innerHeight - 250))
  ctx.visible = true
  // 长按结束后浏览器仍会补发 click，抑制一次以免误开预览
  suppressClick = true
  window.setTimeout(() => { suppressClick = false }, 800)
}
function openTextCtx(e: MouseEvent, m: LanMessage) {
  openCtx(e, null, m.id, m.text || '')
}
function closeCtx() { ctx.visible = false; ctx.transfer = null; ctx.messageId = ''; ctx.text = '' }
function startPress(e: PointerEvent, fn: () => void) {
  if (e.pointerType !== 'touch') return
  if ((e.target as HTMLElement | null)?.closest('button')) return
  onPressEnd()
  pressMoved = false
  pressX = e.clientX
  pressY = e.clientY
  pressTimer = window.setTimeout(() => {
    pressTimer = null
    if (!pressMoved) fn()
  }, 520)
}
function onPressStart(e: PointerEvent, t: LanTransfer, messageId: string) {
  startPress(e, () => openCtx({ clientX: pressX, clientY: pressY }, t, messageId))
}
function onTextPressStart(e: PointerEvent, m: LanMessage) {
  startPress(e, () => openCtx({ clientX: pressX, clientY: pressY }, null, m.id, m.text || ''))
}
function onPressEnd() {
  if (pressTimer !== null) { window.clearTimeout(pressTimer); pressTimer = null }
}
function onPressMove(e: PointerEvent) {
  // 轻微抖动容忍 10px，明显滑动视为滚动列表，取消长按
  if (Math.abs(e.clientX - pressX) > 10 || Math.abs(e.clientY - pressY) > 10) {
    pressMoved = true
    onPressEnd()
  }
}
function onDocClick() { if (ctx.visible && !suppressClick) closeCtx() }
onMounted(() => {
  document.addEventListener('click', onDocClick)
  window.addEventListener('jc-clipboard-files', onClipboardFiles)
  window.addEventListener('jc-clipboard-paths', onClipboardPaths)
  // 窗口可见性 / 焦点变化时重新判断是否处于前台（前台则清零当前设备未读）
  document.addEventListener('visibilitychange', syncPageForeground)
  window.addEventListener('focus', syncPageForeground)
  window.addEventListener('blur', syncPageForeground)
  syncPageForeground()
})
onBeforeUnmount(() => {
  document.removeEventListener('click', onDocClick)
  window.removeEventListener('jc-clipboard-files', onClipboardFiles)
  window.removeEventListener('jc-clipboard-paths', onClipboardPaths)
  document.removeEventListener('visibilitychange', syncPageForeground)
  window.removeEventListener('focus', syncPageForeground)
  window.removeEventListener('blur', syncPageForeground)
  onPressEnd()
})

type CtxAction = 'open' | 'share' | 'reveal' | 'save' | 'gallery' | 'copy' | 'copyFile' | 'multi' | 'delete'

async function ctxAction(action: CtxAction) {
  const t = ctx.transfer
  const messageId = ctx.messageId
  const text = ctx.text
  closeCtx()
  // 菜单动作已消费长按产生的抑制标记，后续预览不应被拦截
  suppressClick = false
  if (action === 'open' && t) return onPreview(t)
  if (action === 'share' && t) {
    try {
      await invoke('lan_share_file', { path: await resolveSourcePath(t), mime: t.mime || '' })
    } catch (e: any) { ElMessage.error(String(e?.message || e)) }
    return
  }
  if (action === 'reveal' && t) return onRevealFile(t)
  if (action === 'save' && t) return onSaveAs(t)
  if (action === 'gallery' && t) return onSaveToGallery(t)
  if (action === 'copy') {
    // 文本复制内容；文件复制本地完整路径
    const value = text || t?.path || t?.name || ''
    if (!value) return
    await copyText(value)
    ElMessage.success(text ? '已复制' : '已复制文件路径')
    return
  }
  if (action === 'copyFile' && t) {
    try {
      const source = await resolveSourcePath(t)
      await invoke('lan_copy_file_to_clipboard', { path: source })
      ElMessage.success(store.isMobile ? '已复制文件' : '已复制文件，可在资源管理器中粘贴')
    } catch (e: any) {
      const msg = String(e?.message || e)
      // 鸿蒙卓易通等兼容层没有文件剪贴板能力时，至少把文件落到用户可访问的公共目录。
      if (store.isMobile && /不支持复制文件|Clipboard|clipboard/i.test(msg)) {
        try {
          const source = await resolveSourcePath(t)
          await invoke('lan_save_to_downloads', { source, name: t.name, mime: t.mime || 'application/octet-stream' })
          ElMessage.success('当前平台不支持复制文件，已保存到 下载/JC Shell')
        } catch (fallbackError: any) {
          ElMessage.error(String(fallbackError?.message || msg))
        }
      } else {
        ElMessage.error(msg)
      }
    }
    return
  }
  if (action === 'multi') { enterSelection(messageId); return }
  if (action === 'delete' && messageId) {
    store.deleteMessage(messageId)
    closePreview()
    ElMessage.success('已删除此消息')
  }
}

// ---- 多选 ----
function enterSelection(messageId = '') {
  selectionMode.value = true
  selectedIds.clear()
  if (messageId) selectedIds.add(messageId)
}
function exitSelection() { selectionMode.value = false; selectedIds.clear() }
function toggleSelect(id: string) {
  if (selectedIds.has(id)) selectedIds.delete(id)
  else selectedIds.add(id)
}
function deleteSelected() {
  const ids = [...selectedIds]
  if (!ids.length) return
  ElMessageBox.confirm(`确定删除选中的 ${ids.length} 条消息吗？`, '删除消息', {
    confirmButtonText: '删除', cancelButtonText: '取消', type: 'warning',
  }).then(() => {
    for (const id of ids) store.deleteMessage(id)
    exitSelection()
    ElMessage.success('已删除')
  }).catch(() => {})
}
async function saveSelected() {
  const ids = new Set(selectedIds)
  const files = store.activeMessages.filter((m) => ids.has(m.id) && m.file).map((m) => m.file!)
  if (!files.length) { ElMessage.warning('选中内容中没有文件'); return }
  let saved = 0
  for (const t of files) {
    try {
      if (isImageFile(t)) {
        await saveOneToGallery(t)
        saved += 1
      } else if (await onSaveAs(t)) saved += 1
    } catch { /* 单条失败不影响其余文件 */ }
  }
  exitSelection()
  if (saved > 0) ElMessage.success(`已保存 ${saved} 个文件`)
  else ElMessage.warning('未保存任何文件')
}

/** 手机端视频：在 JC Shell 自己的原生全屏 Activity 中播放，不弹系统选择打开方式 */
async function playVideoInApp(t: LanTransfer) {
  const path = await resolveSourcePath(t)
  await invoke('lan_play_video_in_app', { path, name: t.name })
}

/** 打开文件所在目录并选中（桌面定位文件，手机打开系统文件管理器） */
async function onRevealFile(t: LanTransfer) {
  try {
    let path = t.path || ''
    if (!path) {
      try { path = await invoke<string>('lan_local_path', { id: t.id }) } catch { /* 忽略 */ }
    }
    if (!path) throw new Error('文件路径已失效')
    await invoke('lan_reveal_path', { path })
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}

async function onPreview(t: LanTransfer) {
  if (selectionMode.value) return
  if (suppressClick) { suppressClick = false; return }
  if (!t) return
  try {
    // 历史消息来自 localStorage，App 重启后 Rust 内存态 transfers 已清空，
    // 不能用 id 去查 local_path；优先直接用消息里缓存的本地路径。
    let path = t.path || ''
    if (!path) {
      try { path = await invoke<string>('lan_local_path', { id: t.id }) } catch { /* 忽略 */ }
    }
    if (!path) throw new Error('文件路径已失效（历史记录指向的文件不可用）')
    // 安装包：直接调起系统安装器，不再让用户去文件管理器里找
    if (store.isMobile && (/\.apk$/i.test(t.name || path) || /android\.package-archive/i.test(t.mime || ''))) {
      await invoke('lan_open_with', { path, mime: 'application/vnd.android.package-archive' })
      return
    }
    if (isImageFile(t)) {
      previewIndex.value = Math.max(0, imagePreviewList.value.findIndex((x) => x.id === t.id))
      await loadPreviewImage(t)
      previewVisible.value = true
    } else if (isVideoFile(t)) {
      if (store.isMobile) {
        // WebView 解不了 H.265/AV1 等编码；手机端改用本 App 内的原生播放器。
        await playVideoInApp(t)
        return
      }
      await onPreviewVideo(t)
    } else if (isDocFile(t)) {
      await onPreviewDoc(t)
    } else if (store.isMobile) {
      // 其他类型：先询问，避免「点一下就跳到别的 App」的突兀感
      await promptOpenWith(t, '该文件无法在 JC Shell 内预览，是否使用其他软件打开？')
    } else {
      await onOpenWith(t)
    }
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}
async function onPreviewError() {
  const t = previewTransfer.value
  if (!t?.path || previewUsingData) {
    ElMessage.error('图片加载失败，文件可能已损坏')
    return
  }
  previewUsingData = true
  try {
    previewUrl.value = await invoke<string>('lan_image_data', { path: t.path, maxPx: 2400 }, { timeoutMs: 15000 })
  } catch (e: any) {
    ElMessage.error(String(e?.message || e))
    closePreview()
  }
}
function closePreview() {
  if (suppressClick) return
  previewVisible.value = false
  previewTransfer.value = null
  previewIndex.value = 0
  resetPreviewTransform()
}

/** 加载某张图片到预览弹窗（移动端由原生解码生成 data URL，避免 asset:// 加载失败） */
async function loadPreviewImage(t: LanTransfer): Promise<void> {
  let p = t.path || ''
  if (!p) {
    try { p = await invoke<string>('lan_local_path', { id: t.id }) } catch { /* 忽略 */ }
  }
  if (!p) throw new Error('文件路径已失效（历史记录指向的文件不可用）')
  previewUsingData = store.isMobile
  previewUrl.value = previewUsingData
    ? await invoke<string>('lan_image_data', { path: p, maxPx: 2400 }, { timeoutMs: 15000 })
    : convertFileSrc(p)
  previewName.value = t.name
  previewTransfer.value = t
}

/** 多图预览前后切换：dir = 1 下一张，-1 上一张 */
async function navImage(dir: 1 | -1) {
  const list = imagePreviewList.value
  if (list.length <= 1) return
  const next = previewIndex.value + dir
  if (next < 0 || next >= list.length) return
  const t = list[next]
  if (!t) return
  previewIndex.value = next
  resetPreviewTransform()
  try { await loadPreviewImage(t) }
  catch (e: any) { ElMessage.error(String(e?.message || e)) }
}

// ---- 预览弹窗：桌面左右方向键 / 手机端上下滑动切换 ----
function onPreviewKeydown(e: KeyboardEvent) {
  if (!previewVisible.value) return
  if (e.key === 'ArrowLeft') { e.preventDefault(); void navImage(-1) }
  else if (e.key === 'ArrowRight') { e.preventDefault(); void navImage(1) }
}
let lightboxTouchY = 0
type PinchAnchor = { dist: number; scale: number; x: number; y: number; cx: number; cy: number }
type PanAnchor = { sx: number; sy: number; x: number; y: number }
type TransformState = { s: number; x: number; y: number }

function touchDist(e: TouchEvent): number {
  const a = e.touches[0]; const b = e.touches[1]
  return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
}
function touchCenter(e: TouchEvent): { x: number; y: number } {
  const a = e.touches[0]; const b = e.touches[1]
  return { x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2 }
}
/** 以手势中心为锚点：缩放后中心点下的内容保持不动 */
function anchoredTranslate(a: PinchAnchor, nextScale: number, cx: number, cy: number) {
  const factor = nextScale / a.scale
  return {
    x: cx - factor * (cx - a.x),
    y: cy - factor * (cy - a.y),
  }
}

// ---- 图片预览缩放/平移：触摸期间直接写 DOM，松手后提交状态 ----
let previewPinch: PinchAnchor | null = null
let previewPan: PanAnchor | null = null
let previewRaf = 0
let previewQueued: TransformState | null = null
function queuePreviewTransform(s: number, x: number, y: number) {
  previewQueued = { s, x, y }
  if (previewRaf) return
  previewRaf = requestAnimationFrame(() => {
    previewRaf = 0
    const q = previewQueued
    if (!q) return
    const el = lightboxImgEl.value
    if (el) el.style.transform = `translate3d(${q.x}px, ${q.y}px, 0) scale(${q.s})`
  })
}
function commitPreviewTransform() {
  const q = previewQueued
  if (!q) return
  previewScale.value = q.s
  previewX.value = q.x
  previewY.value = q.y
  previewQueued = null
}
function resetPreviewTransform() {
  if (previewRaf) cancelAnimationFrame(previewRaf)
  previewRaf = 0
  previewQueued = null
  previewPinch = null
  previewPan = null
  previewScale.value = 1
  previewX.value = 0
  previewY.value = 0
  const el = lightboxImgEl.value
  if (el) el.style.transform = 'translate3d(0px, 0px, 0) scale(1)'
}
function onLightboxTouchStart(e: TouchEvent) {
  if (e.touches.length === 2) {
    const c = touchCenter(e)
    previewPinch = { dist: touchDist(e), scale: previewScale.value, x: previewX.value, y: previewY.value, cx: c.x, cy: c.y }
    previewPan = null
    return
  }
  if (e.touches.length === 1 && previewScale.value > 1.01) {
    const t = e.touches[0]
    previewPan = { sx: t.clientX, sy: t.clientY, x: previewX.value, y: previewY.value }
    return
  }
  lightboxTouchY = e.touches[0].clientY
}
function onLightboxTouchMove(e: TouchEvent) {
  if (e.touches.length === 2 && previewPinch) {
    e.preventDefault()
    const c = touchCenter(e)
    const s = Math.min(4, Math.max(1, previewPinch.scale * touchDist(e) / previewPinch.dist))
    const { x, y } = anchoredTranslate(previewPinch, s, c.x, c.y)
    queuePreviewTransform(s, x, y)
    return
  }
  if (e.touches.length === 1 && previewPan && previewScale.value > 1.01) {
    e.preventDefault()
    const t = e.touches[0]
    queuePreviewTransform(previewScale.value, previewPan.x + t.clientX - previewPan.sx, previewPan.y + t.clientY - previewPan.sy)
  }
}
function onLightboxTouchEnd(e: TouchEvent) {
  if (previewPinch) {
    previewPinch = null
    commitPreviewTransform()
    if (previewScale.value <= 1.01) resetPreviewTransform()
    return
  }
  if (previewPan) {
    previewPan = null
    commitPreviewTransform()
    lightboxTouchY = 0
    return
  }
  if (previewScale.value > 1) return // 放大后不再响应上下滑动切图
  const dy = e.changedTouches[0].clientY - lightboxTouchY
  if (Math.abs(dy) < 40) return
  void navImage(dy < 0 ? 1 : -1) // 上滑看下一张，下滑看上一张
}

// ---- 文档预览：与图片一致的手势中心缩放 ----
let docPinch: PinchAnchor | null = null
let docPan: PanAnchor | null = null
let docRaf = 0
let docQueued: TransformState | null = null
function queueDocTransform(s: number, x: number, y: number) {
  docQueued = { s, x, y }
  if (docRaf) return
  docRaf = requestAnimationFrame(() => {
    docRaf = 0
    const q = docQueued
    if (!q) return
    const el = docZoomEl.value
    if (el) el.style.transform = `translate3d(${q.x}px, ${q.y}px, 0) scale(${q.s})`
  })
}
function commitDocTransform() {
  const q = docQueued
  if (!q) return
  docScale.value = q.s
  docX.value = q.x
  docY.value = q.y
  docQueued = null
}
function resetDocPan() {
  if (docRaf) cancelAnimationFrame(docRaf)
  docRaf = 0
  docQueued = null
  docPinch = null
  docPan = null
  docX.value = 0
  docY.value = 0
  const el = docZoomEl.value
  if (el) el.style.transform = `translate3d(0px, 0px, 0) scale(${docScale.value})`
}
function onDocTouchStart(e: TouchEvent) {
  if (e.touches.length === 2) {
    const c = touchCenter(e)
    docPinch = { dist: touchDist(e), scale: docScale.value, x: docX.value, y: docY.value, cx: c.x, cy: c.y }
    docPan = null
    return
  }
  if (e.touches.length === 1 && docScale.value > docBaseScale.value + 0.01) {
    const t = e.touches[0]
    docPan = { sx: t.clientX, sy: t.clientY, x: docX.value, y: docY.value }
  }
}
function onDocTouchMove(e: TouchEvent) {
  if (e.touches.length === 2 && docPinch) {
    e.preventDefault()
    const c = touchCenter(e)
    const s = Math.min(3, Math.max(docBaseScale.value, docPinch.scale * touchDist(e) / docPinch.dist))
    const { x, y } = anchoredTranslate(docPinch, s, c.x, c.y)
    queueDocTransform(s, x, y)
    return
  }
  if (e.touches.length === 1 && docPan && docScale.value > docBaseScale.value + 0.01) {
    e.preventDefault()
    const t = e.touches[0]
    queueDocTransform(docScale.value, docPan.x + t.clientX - docPan.sx, docPan.y + t.clientY - docPan.sy)
  }
}
function onDocTouchEnd() {
  if (docPinch) {
    docPinch = null
    commitDocTransform()
    if (docScale.value <= docBaseScale.value + 0.01) {
      docScale.value = docBaseScale.value
      resetDocPan()
    }
    return
  }
  if (docPan) {
    docPan = null
    commitDocTransform()
  }
}

// ---- 返回键浮层注册：图片放大 / 视频 / 文档 / 应用列表 ----
// 页面被 <keep-alive> 缓存：切走时只触发 onDeactivated，必须同步注销，
// 否则回调残留在全局栈里，会在别的页面吃掉系统返回键。
let unregisterOverlayBack: (() => void) | null = null
function registerBackOverlay() {
  unregisterOverlayBack?.()
  unregisterOverlayBack = registerOverlayBack(() => {
    if (openWithVisible.value) { openWithVisible.value = false; return true }
    if (videoVisible.value) { closeVideo(); return true }
    if (docVisible.value) { closeDoc(); return true }
    if (previewVisible.value) { previewVisible.value = false; previewTransfer.value = null; return true }
    return false
  })
}
function unregisterBackOverlay() {
  unregisterOverlayBack?.(); unregisterOverlayBack = null
}
onActivated(() => {
  registerBackOverlay()
  window.addEventListener('keydown', onPreviewKeydown)
})
onDeactivated(() => {
  unregisterBackOverlay()
  window.removeEventListener('keydown', onPreviewKeydown)
})
onBeforeUnmount(() => {
  unregisterBackOverlay()
  window.removeEventListener('keydown', onPreviewKeydown)
})

// ---- 视频应用内预览 ----
const videoEl = ref<HTMLVideoElement | null>(null)
/** 横屏观看：CSS 旋转 90° 铺满；支持方向锁定的环境同时锁系统方向 */
const isLandscape = ref(false)
function toggleLandscape() {
  isLandscape.value = !isLandscape.value
  try {
    const so = screen.orientation as any
    if (isLandscape.value) so?.lock?.('landscape')?.catch?.(() => {})
    else so?.unlock?.()
  } catch { /* WebView 不支持方向锁定时忽略，CSS 旋转仍生效 */ }
}
function closeVideo() {
  videoVisible.value = false
  videoTransfer.value = null
  try { videoEl.value?.pause() } catch { /* ignore */ }
  videoUrl.value = ''
  isLandscape.value = false
  try { (screen.orientation as any)?.unlock?.() } catch { /* ignore */ }
}
/** 为视频消息准备封面（移动端原生取非黑帧，桌面端 seek 到 1s/10% 后 canvas 截图） */
async function ensureVideoThumb(t: LanTransfer): Promise<void> {
  if (!t.path || t.status !== 'done' || videoThumbUrls[t.id]) return
  if ((videoThumbAttempts.get(t.id) ?? 0) >= 3) return
  if (loadingVideoThumbs.get(t.id) === t.path) return
  loadingVideoThumbs.set(t.id, t.path)
  try {
    let url: string
    if (store.isMobile) {
      url = await invoke<string>('lan_video_data', { path: t.path, thumbnail: true, maxPx: 360 })
    } else {
      const sourcePath = await resolveSourcePath(t)
      try {
        // 桌面端统一走原生解码：WebView 不支持 H.265/AV1 时 canvas 抽帧只会得到黑图，
        // Windows 用 WPF MediaPlayer（系统 Media Foundation），其它平台用 ffmpeg。
        url = await invoke<string>('lan_video_thumbnail', { path: sourcePath, maxPx: 360 })
      } catch {
        const external = await invoke<boolean>('lan_video_external_required', { path: sourcePath }).catch(() => true)
        if (external) throw new Error('WebView 无法解码该视频，封面交由系统媒体能力处理')
        // 仅当 WebView 确实能解码时才回落到 canvas 抽帧
        const mediaUrl = await invoke<string>('lan_local_media_url', { path: sourcePath })
        url = await new Promise<string>((resolve, reject) => {
        const v = document.createElement('video')
        v.preload = 'auto'
        v.muted = true
        v.playsInline = true
        v.crossOrigin = 'anonymous'
        v.src = mediaUrl
        // 脱离文档的 video 在部分 WebView 里不解码，挂到隐藏容器里抽帧
        v.style.cssText = 'position:fixed;left:-9999px;top:0;width:2px;height:2px;opacity:0;pointer-events:none;'
        document.body.appendChild(v)
        const detach = () => { if (v.parentNode) v.parentNode.removeChild(v) }
        let desired = 0
        let captured = false
        let retried = false
        const timer = setTimeout(() => {
          if (captured) return
          captured = true
          detach()
          reject(new Error('封面生成超时'))
        }, 6000)

        function meanBrightness(canvas: HTMLCanvasElement): number {
          const ctx = canvas.getContext('2d')
          if (!ctx) return 255
          const w = canvas.width
          const h = canvas.height
          const data = ctx.getImageData(0, 0, w, h).data
          let sum = 0
          let n = 0
          for (let i = 0; i < data.length; i += 24) {
            sum += (data[i] + data[i + 1] + data[i + 2]) / 3
            n += 1
          }
          return n ? sum / n : 255
        }

        function drawFrame() {
          if (captured) return
          captured = true
          clearTimeout(timer)
          try {
            const canvas = document.createElement('canvas')
            const scale = 240 / Math.max(v.videoWidth || 1, v.videoHeight || 1)
            canvas.width = Math.max(1, Math.round((v.videoWidth || 240) * scale))
            canvas.height = Math.max(1, Math.round((v.videoHeight || 135) * scale))
            const ctx = canvas.getContext('2d')
            ctx?.drawImage(v, 0, 0, canvas.width, canvas.height)
            // 首帧可能是黑场：换到 25%~50% 处再抽一次
            if (!retried && v.duration > 1 && meanBrightness(canvas) < 12) {
              retried = true
              captured = false
              const alt = Math.min(v.duration * 0.5, Math.max(1, v.duration * 0.25))
              try { v.currentTime = alt; return } catch { /* 落到下方 resolve */ }
            }
            const data = canvas.toDataURL('image/jpeg', 0.72)
            detach()
            resolve(data)
          } catch (e) { detach(); reject(e) }
        }

        v.onloadedmetadata = () => {
          const duration = Number.isFinite(v.duration) ? v.duration : 0
          desired = duration > 0 ? Math.min(1, duration / 10) : 0
          if (desired > 0.05 && desired < duration) {
            try { v.currentTime = desired } catch { drawFrame() }
          } else drawFrame()
        }
        v.onseeked = () => { requestAnimationFrame(() => window.setTimeout(drawFrame, 60)) }
        v.onloadeddata = () => { if (desired <= 0.05) drawFrame() }
        v.onerror = () => {
          if (captured) return
          captured = true
          clearTimeout(timer)
          detach()
          reject(new Error('封面生成失败'))
        }
      })
      }
    }
    const latest = store.transfers.find((x) => x.id === t.id)
    if (latest?.path && latest.path !== t.path) return
    videoThumbUrls[t.id] = url
  } catch {
    const latest = store.transfers.find((x) => x.id === t.id)
    if (latest?.path && latest.path !== t.path) return
    // 记一次失败但允许后续重试（最多 3 次），避免瞬时失败永久变黑底
    const tried = videoThumbAttempts.get(t.id) ?? 0
    videoThumbAttempts.set(t.id, tried + 1)
    if (tried + 1 >= 3 && videoThumbPaths[t.id] === t.path) failedVideoThumbs.add(t.id)
  } finally {
    if (loadingVideoThumbs.get(t.id) === t.path) loadingVideoThumbs.delete(t.id)
  }
}
async function onPreviewVideo(t: LanTransfer) {
  if (selectionMode.value) return
  try {
    const path = await resolveSourcePath(t)
    const mime = t.mime || 'video/mp4'
    if (store.isMobile) {
      // 鸿蒙 / Android 兼容层上 WebView 内置 <video> 播放后 Surface 不被回收，
      // 回到消息页整屏黑（只能杀进程）。移动端一律走应用内原生播放器（系统解码），
      // 退出时由 MainActivity 的绘制恢复兜底；原生播放器不可用再退系统播放器。
      try {
        await invoke('lan_play_video_in_app', { path, name: t.name })
      } catch {
        await invoke('lan_play_video', { path, name: t.name, mime })
      }
      return
    }
    if (!store.isMobile) {
      // H.265/AV1 超出 WebView 解码能力：直接交给系统播放器，不再让内置播放器报错弹窗。
      const external = await invoke<boolean>('lan_video_external_required', { path }).catch(() => false)
      if (external) {
        await invoke('lan_open_with', { path, mime })
        ElMessage.info('该视频编码需系统解码，已用系统播放器打开')
        return
      }
    }
    // 走带 Range + CORS 头的本地回环媒体服务，支持边下边播与拖动进度。
    videoUrl.value = await invoke<string>('lan_local_media_url', { path })
    videoName.value = t.name
    videoTransfer.value = t
    videoVisible.value = true
    await nextTick()
    videoEl.value?.play().catch(() => { /* 自动播放被拦截时用户可点播放 */ })
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}
/** 视频解码/加载失败：静默转交原生播放器，不再弹「无法播放」确认框 */
async function onVideoError() {
  const t = videoTransfer.value
  if (!t) return
  closeVideo()
  if (store.isMobile) {
    void playVideoInApp(t).catch(() => ElMessage.warning('原生播放器不可用，请用“另存为”保存后播放'))
    return
  }
  // 桌面端任何解码失败都直接打开系统播放器；系统播放器支持 H.265/AV1 等编码。
  try {
    const path = await resolveSourcePath(t)
    await invoke('lan_open_with', { path, mime: t.mime || 'video/mp4' })
    ElMessage.info('已用系统播放器打开')
  } catch {
    ElMessage.warning('自动打开失败，请用“另存为”保存后播放')
  }
}
async function onSaveVideoToGallery() {
  const t = videoTransfer.value
  if (!t) return
  try {
    const source = await resolveSourcePath(t)
    await invoke('lan_save_media_store', {
      source, name: t.name, mime: t.mime || 'video/mp4',
    })
    ElMessage.success('已保存到系统相册')
  } catch (e: any) {
    // 鸿蒙卓易通等兼容层下 MediaStore 可能不可用；退回到公共下载目录，保证文件可找到。
    try {
      const source = await resolveSourcePath(t)
      await invoke('lan_save_to_downloads', {
        source, name: t.name, mime: t.mime || 'video/mp4',
      })
      ElMessage.success('已保存到 下载/JC Shell（系统相册写入失败）')
    } catch (fallbackError: any) {
      ElMessage.error(String(fallbackError?.message || e?.message || e))
    }
  }
}

// ---- 文档应用内预览 ----
/** 移动端 PDF 懒加载观察器（滚到哪页渲染哪页，避免一次渲染上百页卡死 WebView） */
let pdfPageObserver: IntersectionObserver | null = null
function closeDoc() {
  docVisible.value = false
  docTransfer.value = null
  docHtml.value = ''
  docText.value = ''
  docUrl.value = ''
  docBusy.value = false
  docScale.value = 1
  docBaseScale.value = 1
  docX.value = 0
  docY.value = 0
  pdfPageObserver?.disconnect()
  pdfPageObserver = null
  pptxPreviewer?.destroy()
  pptxPreviewer = null
  if (docRichEl.value) docRichEl.value.innerHTML = ''
  if (docPdfPages.value) docPdfPages.value.innerHTML = ''
}
function escapeHtml(value: string): string {
  return value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;').replace(/'/g, '&#39;')
}
function base64ToArrayBuffer(base64: string): ArrayBuffer {
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i)
  return bytes.buffer
}
async function readDocBuffer(path: string): Promise<ArrayBuffer> {
  const base64 = await invoke<string>('lan_read_binary', { path, maxBytes: 32 * 1024 * 1024 })
  return base64ToArrayBuffer(base64)
}
function promptOpenWith(t: LanTransfer, message = '应用内无法渲染此文件，是否使用其他软件打开？') {
  return ElMessageBox.confirm(message, '无法预览', {
    confirmButtonText: '使用其他软件打开', cancelButtonText: '取消', type: 'warning',
  }).then(() => onOpenWith(t)).catch(() => {})
}
async function renderPdf(buffer: ArrayBuffer): Promise<void> {
  const pdfjs = await import('pdfjs-dist')
  pdfjs.GlobalWorkerOptions.workerSrc = pdfWorkerUrl
  const pdf = await pdfjs.getDocument({ data: new Uint8Array(buffer) }).promise
  const container = docPdfPages.value
  if (!container) return
  container.innerHTML = ''
  // 超大 PDF 只渲染前 200 页，避免一次性生成上千个 canvas 卡死 WebView
  for (let pageNo = 1; pageNo <= Math.min(pdf.numPages, 200); pageNo += 1) {
    if (!docVisible.value) break
    const page = await pdf.getPage(pageNo)
    const viewport = page.getViewport({ scale: 1.25 })
    const canvas = document.createElement('canvas')
    const ctx = canvas.getContext('2d')
    if (!ctx) continue
    canvas.className = 'wx-doc-pdf-page'
    canvas.width = Math.floor(viewport.width)
    canvas.height = Math.floor(viewport.height)
    await page.render({ canvasContext: ctx, viewport }).promise
    container.appendChild(canvas)
  }
}

/**
 * 移动端 PDF：走系统 PdfRenderer 逐页渲染。
 * Android WebView 里 pdfjs 的 module worker 在 asset:// 下加载不稳定，且大文件读成 base64 易失败；
 * 这里先取页尺寸按比例占位，再用 IntersectionObserver 滚到哪页渲染哪页。
 */
async function renderPdfNative(path: string): Promise<void> {
  const container = docPdfPages.value
  if (!container) return
  container.innerHTML = ''
  pdfPageObserver?.disconnect()
  pdfPageObserver = null
  const info = await invoke<{ pages: { width: number; height: number }[] }>('lan_pdf_info', { path })
  const pages = info?.pages || []
  if (!pages.length) throw new Error('PDF 没有可显示的页面')
  const maxWidth = Math.min(1600, Math.max(720, Math.round((container.clientWidth || 360) * 2)))
  // 老 WebView 不支持 aspect-ratio，按当前容器宽度算出像素高度兜底
  const boxWidth = Math.max(240, container.clientWidth || 360)
  const targets: HTMLImageElement[] = []
  pages.forEach((p, index) => {
    const box = document.createElement('div')
    box.className = 'wx-doc-pdf-box'
    const ratio = (p.height || 842) / (p.width || 595)
    box.style.aspectRatio = `${p.width || 595} / ${p.height || 842}`
    box.style.height = `${Math.round(boxWidth * ratio)}px`
    const img = document.createElement('img')
    img.className = 'wx-doc-pdf-page'
    img.alt = `第 ${index + 1} 页`
    box.appendChild(img)
    container.appendChild(box)
    targets.push(img)
  })
  const load = async (img: HTMLImageElement) => {
    if (img.dataset.loaded === '1' || img.dataset.loading === '1') return
    img.dataset.loading = '1'
    const index = Number(img.dataset.index || '0')
    try {
      const data = await invoke<string>('lan_pdf_page', { path, index, maxWidth })
      if (!docVisible.value) return
      img.src = data
      img.dataset.loaded = '1'
    } catch {
      img.dataset.failed = '1'
    } finally {
      img.dataset.loading = '0'
    }
  }
  targets.forEach((img, index) => {
    img.dataset.index = String(index)
    // 首屏两页立即渲染，其余交给观察器
    if (index < 2) void load(img)
  })
  if (typeof IntersectionObserver === 'undefined') {
    targets.forEach((img) => void load(img))
    return
  }
  pdfPageObserver = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (entry.isIntersecting) void load(entry.target as HTMLImageElement)
    }
  }, { root: container.closest('.wx-doc-body') as Element | null, rootMargin: '400px 0px' })
  targets.slice(2).forEach((img) => pdfPageObserver?.observe(img))
}
async function renderDocx(buffer: ArrayBuffer): Promise<void> {
  const docx = await import('docx-preview')
  const container = docRichEl.value
  if (!container) return
  container.innerHTML = ''
  // 必须保留 Word 原页宽和表格布局：ignoreWidth/ignoreHeight 会让内容重新回流，
  // 同一段文字在手机上从 3 行变成 5~6 行。改为整页等比缩放适配容器。
  await docx.renderAsync(buffer, container, container, {
    className: 'jc-docx',
    inWrapper: true,
    breakPages: true,
    useBase64URL: true,
    ignoreWidth: false,
    ignoreHeight: false,
  })
  await nextTick()
  const page = container.querySelector('section.jc-docx') as HTMLElement | null
  const body = container.closest('.wx-doc-body') as HTMLElement | null
  const pageWidth = page?.getBoundingClientRect().width || 0
  const available = Math.max(120, body?.clientWidth || container.clientWidth)
  docX.value = 0
  docY.value = 0
  if (pageWidth > 0 && available > 0) {
    const scale = Math.min(2, available / pageWidth)
    docBaseScale.value = scale
    docScale.value = scale
  }
  const zoom = docZoomEl.value
  if (zoom) zoom.style.transform = `translate3d(0px, 0px, 0) scale(${docScale.value})`
}
async function renderXlsx(buffer: ArrayBuffer): Promise<void> {
  const XLSX = await import('xlsx')
  const DOMPurify = (await import('dompurify')).default
  const workbook = XLSX.read(buffer, { type: 'array' })
  const html = workbook.SheetNames.map((name, index) => {
    const table = XLSX.utils.sheet_to_html(workbook.Sheets[name], {
      id: `wx-sheet-${index}`, editable: false,
    })
    return `<section class="wx-xls-sheet"><h3>${escapeHtml(name)}</h3>${table}</section>`
  }).join('')
  docHtml.value = DOMPurify.sanitize(html)
}
async function renderPptx(buffer: ArrayBuffer): Promise<void> {
  const { init } = await import('pptx-preview')
  const container = docRichEl.value
  if (!container) return
  container.innerHTML = ''
  pptxPreviewer?.destroy()
  const width = Math.max(320, container.clientWidth || 960)
  pptxPreviewer = init(container, {
    width, height: Math.round(width * 9 / 16), mode: 'list',
  })
  await pptxPreviewer.preview(buffer)
}
async function onPreviewDoc(t: LanTransfer) {
  const ext = t.name.split('.').pop()?.toLowerCase() || ''
  const isPdf = isPdfFile(t)
  const isText = ['txt', 'md', 'log', 'json', 'xml', 'yaml', 'yml'].includes(ext)
  const isOffice = ['docx', 'xlsx', 'pptx'].includes(ext)
  const isLegacyOffice = ['doc', 'xls', 'ppt'].includes(ext)
  if (isLegacyOffice) {
    await promptOpenWith(t, '旧版 Office 二进制格式无法在应用内完整渲染，是否使用其他软件打开？')
    return
  }
  if (!isPdf && !isText && !isOffice) {
    await promptOpenWith(t)
    return
  }
  docName.value = t.name
  docTransfer.value = t
  docKind.value = isPdf ? 'pdf' : isOffice ? 'rich' : ext === 'md' ? 'html' : 'text'
  docHtml.value = ''
  docText.value = ''
  docVisible.value = true
  docBusy.value = true
  docScale.value = 1
  docBaseScale.value = 1
  docX.value = 0
  docY.value = 0
  try {
    const path = await resolveSourcePath(t)
    if (isPdf) {
      // 移动端走原生 PdfRenderer，桌面端才用 pdfjs（WebView 里 worker 不可靠）
      if (store.isMobile) await renderPdfNative(path)
      else await renderPdf(await readDocBuffer(path))
    }
    else if (ext === 'docx') await renderDocx(await readDocBuffer(path))
    else if (ext === 'xlsx') await renderXlsx(await readDocBuffer(path))
    else if (ext === 'pptx') await renderPptx(await readDocBuffer(path))
    else {
      const text = await invoke<string>('lan_read_text', { path, maxBytes: 2 * 1024 * 1024 })
      if (ext === 'md') {
        const { marked } = await import('marked')
        const DOMPurify = (await import('dompurify')).default
        docHtml.value = DOMPurify.sanitize(await marked.parse(text, { gfm: true, breaks: false }))
      } else docText.value = text
    }
  } catch (e: any) {
    const msg = String(e?.message || e)
    if (/读取文件失败|文件不存在|路径已失效/.test(msg)) {
      ElMessage.error(msg)
      closeDoc()
    } else await promptOpenWith(t)
  } finally {
    docBusy.value = false
  }
}

// ---- 使用其他软件打开 ----
async function onOpenWith(t: LanTransfer) {
  try {
    const path = await resolveSourcePath(t)
    const mime = t.mime || 'application/octet-stream'
    if (!store.isMobile) {
      await invoke('lan_open_with', { path, mime })
      return
    }
    const apps = await invoke<Array<{ packageName: string; label: string; icon: string }>>(
      'lan_query_open_with', { path, mime }
    )
    if (!apps?.length) throw new Error('没有找到可以打开该文件的应用')
    openWithApps.value = apps
    openWithTransfer.value = t
    openWithVisible.value = true
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}
async function onOpenWithApp(app: { packageName: string; label: string; icon: string }) {
  const t = openWithTransfer.value
  if (!t) return
  try {
    const path = await resolveSourcePath(t)
    await invoke('lan_open_with_package', { path, mime: t.mime || 'application/octet-stream', packageName: app.packageName })
    openWithVisible.value = false
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}

/** 优先用消息缓存的本地路径；内存态传输记录已清空时再按 id 兜底查询 */
async function resolveSourcePath(t: LanTransfer): Promise<string> {
  if (t.path) return t.path
  return await invoke<string>('lan_local_path', { id: t.id })
}

/** 保存到系统相册（Android 走 MediaStore，真正在相册 App 里可见） */
async function saveOneToGallery(t: LanTransfer): Promise<void> {
  const source = await resolveSourcePath(t)
  await invoke('lan_save_media_store', { source, name: t.name, mime: t.mime || 'image/jpeg' })
}
async function onSaveToGallery(t: LanTransfer) {
  try {
    await saveOneToGallery(t)
    ElMessage.success('已保存到系统相册')
  } catch (e: any) { ElMessage.error(String(e?.message || e)) }
}

/** 另存为：桌面选择本地路径，Android 选择系统文件选择器中的任意可写入位置。 */
async function onSaveAs(t: LanTransfer): Promise<boolean> {
  try {
    const target = await invoke<SaveTarget | null>('lan_pick_save_path', { defaultName: t.name, mime: t.mime || '' })
    if (!target) return false
    const source = await resolveSourcePath(t)
    if (target.kind === 'android') {
      await invoke('lan_save_to_uri', { path: source, uri: target.uri })
    } else {
      await invoke('lan_copy_file', { source, target: target.path })
    }
    ElMessage.success('已另存到所选位置')
    return true
  } catch (e: any) {
    ElMessage.error(String(e?.message || e))
    return false
  }
}
</script>

<!-- 顶部提示条（窄屏/手机端）：透明背景、只留文字、点击穿透，避免挡住顶栏的下拉按钮 -->
<style>
/* 顶部提示：青绿色文字 + 同色淡底，和背景保持足够对比度 */
html body .wx-alert {
  background: rgba(13, 148, 136, .12) !important;
  border-color: rgba(13, 148, 136, .32) !important;
}
html body .wx-alert .el-alert__title,
html body .wx-alert .el-alert__content,
html body .wx-alert .el-alert__icon { color: #0e8f82 !important; }
/* 设备下拉被 teleport 到 body：必须写成全局样式，scoped 规则命中不到菜单项。
   左右内边距一致，三点按钮右边缘距 = 左侧文字左边缘距。 */
.wx-dev-popper { min-width: 280px; }
.wx-dev-popper .el-dropdown__list,
.wx-dev-popper .el-dropdown-menu,
.wx-dev-popper .el-dropdown-menu__item { width: 100%; box-sizing: border-box; }
.wx-dev-popper .el-dropdown-menu__item { padding: 6px 12px !important; }
.wx-dev-popper .wx-dev-line { display: flex; align-items: center; justify-content: space-between; gap: 8px; width: 100%; box-sizing: border-box; }
.wx-dev-popper .wx-dev-info { flex: 1 1 0%; min-width: 0; }
.wx-dev-popper .wx-dev-line > .el-dropdown { flex: 0 0 auto; display: inline-flex; margin-left: auto; }
/* 未读数字角标与在线状态文字/圆点都要和左右元素留一点呼吸空间 */
.wx-dev-popper .wx-dev-name-row { gap: 8px; }
.wx-dev-popper .wx-dev-status { margin: 0 3px; }
.wx-dev-popper .wx-dev-badge { margin: 0 3px; }
/* 置顶设备：左上角蓝色直角三角，两条直角边贴住条目左边和上边 */
.wx-dev-popper .el-dropdown-menu__item { position: relative; overflow: hidden; }
.wx-dev-popper .el-dropdown-menu__item.is-pinned-row { padding-left: 20px !important; }
.wx-dev-popper .el-dropdown-menu__item.is-pinned-row::before {
  content: ''; position: absolute; left: 0; top: 0; width: 0; height: 0;
  border-top: 15px solid #409eff; border-right: 15px solid transparent;
}
@media (max-width: 860px) {
  html body .el-message {
    top: 4px !important;
    background: transparent !important;
    border: 0 !important;
    box-shadow: none !important;
    padding: 0 !important;
    pointer-events: none !important;
  }
  html body .el-message .el-message__icon { display: none !important; }
  html body .el-message .el-message__content {
    background: transparent !important;
    color: #35d99a !important;
    font-size: 13px;
    padding: 0 6px;
    text-shadow: 0 1px 3px rgba(0, 0, 0, .95), 0 0 8px rgba(0, 0, 0, .7);
  }
  html body .el-message .el-message__closeBtn { display: none !important; }
}
</style>

<style scoped>
.wx { display: flex; flex-direction: column; height: 100%; box-sizing: border-box; overflow: hidden; color: var(--jc-text); }
.wx-topbar { display: flex; align-items: center; gap: 16px; height: 52px; padding: 0 18px; border-bottom: 1px solid var(--jc-border); background: var(--jc-bg-panel); flex-shrink: 0; }
.wx-mtop { display: flex; align-items: center; gap: 4px; height: 60px; padding: 0 6px; border-bottom: 1px solid var(--jc-border); background: var(--jc-bg-panel); flex-shrink: 0; }
.wx-mtop-btn { border: 0; background: transparent; color: var(--jc-text); width: 40px; height: 40px; display: inline-flex; align-items: center; justify-content: center; cursor: pointer; flex-shrink: 0; }
.wx-mtop-dev { flex: 1; min-width: 0; display: flex; justify-content: center; }
.wx-mtop-title { border: 0; background: transparent; color: var(--jc-text); display: inline-flex; align-items: center; gap: 6px; max-width: 100%; padding: 4px 8px; cursor: pointer; }
.wx-mtop-dot { width: 8px; height: 8px; border-radius: 50%; background: #f04b4b; flex-shrink: 0; }
.wx-mtop-copy { display: flex; flex-direction: column; align-items: center; gap: 3px; min-width: 0; }
.wx-mtop-name { max-width: min(52vw, 260px); font-size: 15px; line-height: 20px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-mtop-meta { display: flex; flex-direction: column; align-items: center; font-size: 11px; line-height: 14px; color: var(--jc-text-muted); }
.wx-mtop-ip, .wx-mtop-os { max-width: min(52vw, 260px); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-pull { text-align: center; font-size: 12px; color: var(--jc-text-muted); padding: 8px 0 2px; flex-shrink: 0; }
/* 未开启通知的顶部提示：琥珀色，和错误提示区分开，单行不换行 */
.wx-notif-tip {
  display: flex; align-items: center; gap: 6px;
  margin: 8px 10px 0; padding: 7px 8px 7px 10px;
  border: 1px solid rgba(230, 162, 60, .38);
  border-radius: 8px;
  background: rgba(230, 162, 60, .12);
  color: #e6a23c;
  font-size: 12px;
  line-height: 17px;
  flex-shrink: 0;
}
.wx-notif-tip__icon { flex-shrink: 0; }
.wx-notif-tip__text { flex: 1; min-width: 0; color: var(--jc-text); }
.wx-notif-tip__btn {
  flex-shrink: 0;
  border: 1px solid rgba(230, 162, 60, .55);
  background: rgba(230, 162, 60, .18);
  color: #e6a23c;
  font-size: 12px;
  line-height: 1;
  padding: 5px 9px;
  border-radius: 999px;
  cursor: pointer;
  white-space: nowrap;
}
.wx-notif-tip__btn:active { opacity: .72; }
.wx-notif-tip__close {
  flex-shrink: 0;
  width: 20px; height: 20px;
  border: 0; background: transparent;
  color: var(--jc-text-muted);
  font-size: 16px; line-height: 1;
  display: inline-flex; align-items: center; justify-content: center;
  cursor: pointer;
}
.wx-topbar-left { display: flex; align-items: baseline; gap: 10px; }
.wx-brand { font-size: 16px; font-weight: 600; }
.wx-brand-sub { font-size: 11px; color: var(--jc-text-muted); }
.wx-self { margin-left: auto; display: flex; align-items: center; gap: 8px; }
.wx-self-dot { width: 8px; height: 8px; border-radius: 50%; background: #67c23a; }
.wx-self-name { font-size: 13px; font-weight: 500; }
.wx-self-meta { font-size: 11px; color: var(--jc-text-muted); }
.wx-topbar-more { border: 0; background: transparent; color: var(--jc-text); width: 32px; height: 32px; display: inline-flex; align-items: center; justify-content: center; border-radius: 6px; cursor: pointer; flex-shrink: 0; }
.wx-topbar-more:hover { background: var(--jc-bg-hover); }
.wx-topbar-more--solo { margin-left: auto; }
.wx-alert { margin: 8px 12px 0; }
.wx-body { display: flex; flex: 1; min-height: 0; }
.wx-sidebar { width: 240px; flex-shrink: 0; border-right: 1px solid var(--jc-border); background: var(--jc-bg-soft); display: flex; flex-direction: column; overflow-y: auto; }
.wx-sidebar-title { padding: 14px 16px 8px; font-size: 12px; color: var(--jc-text-muted); font-weight: 600; }
.wx-count { display: inline-block; padding: 0 6px; border-radius: 9px; background: var(--jc-accent); color: #fff; font-size: 10px; }
.wx-sidebar-empty { padding: 24px 16px; text-align: center; font-size: 13px; color: var(--jc-text-muted); line-height: 1.8; }
.wx-sidebar-empty span { font-size: 11px; }
.wx-contact { display: flex; align-items: center; gap: 10px; padding: 10px 14px; cursor: pointer; }
.wx-contact:hover { background: var(--jc-bg-panel); }
.wx-contact.is-active { background: var(--jc-accent); color: #fff; }
.wx-contact.is-active .wx-contact-meta { color: #ffffffcc; }
.wx-avatar { width: 38px; height: 38px; border-radius: 6px; background: var(--jc-bg-panel); color: var(--jc-accent); display: flex; align-items: center; justify-content: center; flex-shrink: 0; }
.wx-contact.is-active .wx-avatar { background: #ffffff22; color: #fff; }
.wx-contact-info { flex: 1; min-width: 0; }
.wx-contact-name { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-contact-meta { font-size: 11px; color: var(--jc-text-muted); margin-top: 2px; }
.wx-online-dot { width: 7px; height: 7px; border-radius: 50%; background: #67c23a; }
.wx-online-dot.is-offline { background: #909399; }
.wx-online-dot.is-background { background: #e6a23c; }
/* 设备未读角标（设备列表 / 移动端设备下拉） */
.wx-dev-badge {
  min-width: 16px; height: 16px; padding: 0 5px; box-sizing: border-box;
  border-radius: 8px; background: #f56c6c; color: #fff;
  font-size: 10px; font-weight: 600; line-height: 16px; text-align: center;
  flex-shrink: 0;
}
.wx-contact.is-offline { opacity: .55; }
.wx-contact.is-offline .wx-contact-meta { color: #e6a23c; }
/* 仅常驻服务在线（App 未打开）：灰显但仍可点击发送，服务会代收 */
.wx-contact.is-app-offline { opacity: .62; }
.wx-contact.is-app-offline .wx-contact-meta { color: var(--jc-text-muted); }
.wx-mtop-dev .el-dropdown-menu__item.is-app-offline { opacity: .6; }
.wx-chat { flex: 1; display: flex; flex-direction: column; min-width: 0; min-height: 0; position: relative; }
.wx-chat-header { display: flex; align-items: center; justify-content: space-between; height: 44px; padding: 0 16px; border-bottom: 1px solid var(--jc-border); flex-shrink: 0; }
.wx-chat-title { font-size: 14px; font-weight: 600; }
.wx-header-btn, .wx-icon-btn, .wx-msg-del, .wx-pending-x, .wx-tool-btn { border: 0; background: transparent; color: var(--jc-text-muted); cursor: pointer; display: inline-flex; align-items: center; justify-content: center; }
.wx-header-btn { width: 28px; height: 28px; border-radius: 5px; }
.wx-header-btn:hover { background: var(--jc-bg-soft); color: #f56c6c; }
.wx-messages { overflow-y: auto; padding: 16px; display: flex; flex-direction: column; gap: 14px; min-height: 120px; }
.wx-msg-empty { margin: auto; color: var(--jc-text-muted); font-size: 13px; }
.wx-msg { display: flex; gap: 10px; position: relative; max-width: 76%; }
.wx-msg.is-out { align-self: flex-end; flex-direction: row-reverse; }
.wx-msg.is-in { align-self: flex-start; }
.wx-msg.is-selection-mode { flex-direction: row; align-self: stretch; width: 100%; max-width: 100%; box-sizing: border-box; }
.wx-msg.is-selection-mode .wx-msg-content { max-width: calc(100% - 78px); }
.wx-msg.is-selection-mode.is-out .wx-msg-content { margin-left: auto; }
.wx-msg-avatar { width: 34px; height: 34px; border-radius: 5px; background: var(--jc-bg-panel, #fff); border: 1px solid var(--jc-border); color: var(--jc-text); display: flex; align-items: center; justify-content: center; font-size: 12px; flex-shrink: 0; }
.wx-msg-content { min-width: 0; }
.wx-bubble { padding: 9px 12px; border-radius: 6px; background: var(--jc-bg-panel); border: 1px solid var(--jc-border); }
.wx-msg.is-out .wx-bubble { background: #95ec69; color: #1a1a1a; border-color: transparent; }
.wx-text { font-size: 13px; line-height: 1.6; white-space: pre-wrap; word-break: break-word; }
.wx-file { display: flex; align-items: center; gap: 10px; width: 260px; max-width: 100%; min-width: 0; flex-shrink: 0; }
.wx-file-icon { flex-shrink: 0; display: block; }
.wx-file-icon.is-doc { filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .18)); }
.wx-file--image { display: flex; flex-direction: column; gap: 4px; }
.wx-msg-thumb { width: 160px; height: auto; max-height: 180px; object-fit: cover; border-radius: 8px; cursor: zoom-in; display: block; background: var(--jc-bg-soft); }
.wx-msg-thumb-fallback { width: 160px; height: 120px; border-radius: 8px; background: var(--jc-bg-soft); color: var(--jc-text-muted); display: flex; align-items: center; justify-content: center; font-size: 12px; cursor: zoom-in; }
.wx-thumb-progress { width: 160px; }
.wx-file-info { flex: 1; min-width: 0; }
.wx-file-name { font-size: 13px; line-height: 1.45; white-space: normal; overflow-wrap: anywhere; word-break: break-word; }
.wx-file-meta-row { display: flex; align-items: center; justify-content: space-between; flex-wrap: nowrap; gap: 6px; margin: 2px 0; min-width: 0; width: 100%; }
.wx-file-meta { font-size: 11px; color: var(--jc-text-muted); flex: 1 1 auto; min-width: 0; text-align: left; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.wx-file-actions { display: flex; gap: 2px; flex: 0 0 auto; align-items: center; }
.wx-file-speed { font-size: 11px; color: var(--jc-text-muted); white-space: nowrap; margin-right: 4px; }
.wx-icon-btn { width: 26px; height: 26px; border-radius: 4px; }
.wx-icon-btn:hover { background: var(--jc-bg-soft); color: var(--jc-accent); }
.wx-msg-time { font-size: 10px; color: var(--jc-text-muted); margin-top: 3px; }
.wx-msg.is-out .wx-msg-time { text-align: right; }
.wx-msg.is-out .wx-msg-content { display: flex; flex-direction: column; align-items: flex-end; }
.wx-msg-del { position: absolute; top: -6px; right: -8px; width: 18px; height: 18px; border-radius: 50%; background: var(--jc-bg-soft); font-size: 14px; opacity: 0; transition: opacity .15s; }
.wx-msg:hover .wx-msg-del { opacity: 1; }
.wx-msg-del:hover { color: #f56c6c; }
.wx-resizer { height: 6px; flex-shrink: 0; cursor: row-resize; display: flex; align-items: center; justify-content: center; background: var(--jc-bg-soft); }
.wx-resizer span { width: 36px; height: 3px; border-radius: 2px; background: var(--jc-text-muted); opacity: .4; }
.wx-resizer:hover span { opacity: 1; background: var(--jc-accent); }
.wx-composer { flex: 1 1 auto; padding: 0; padding-bottom: 48px; min-height: 60px; display: flex; flex-direction: column; background: var(--jc-bg-panel); position: relative; box-sizing: border-box; }
.wx-pending { display: flex; flex-wrap: wrap; gap: 8px; margin: 10px 14px 4px; max-height: 120px; overflow-y: auto; flex-shrink: 0; }
.wx-pending-item { display: flex; align-items: center; gap: 9px; padding: 7px 9px; border-radius: 7px; background: var(--jc-bg-soft); min-width: 190px; max-width: 280px; }
.wx-pending-thumb { width: 42px; height: 42px; border-radius: 5px; object-fit: cover; flex-shrink: 0; background: var(--jc-bg-panel); }
.wx-pending-badge { width: 42px; height: 42px; border-radius: 6px; display: flex; align-items: center; justify-content: center; flex-shrink: 0; color: #fff; font-size: 12px; font-weight: 700; letter-spacing: .5px; }
.wx-pending-badge.is-pdf { background: #f04b4b; }
.wx-pending-badge.is-doc { background: #4285f4; }
.wx-pending-badge.is-xls { background: #1eaa5c; }
.wx-pending-badge.is-ppt { background: #e07b28; }
.wx-pending-badge.is-zip { background: #8a67c9; }
.wx-pending-badge.is-txt { background: #78909c; }
.wx-pending-badge.is-file { background: #5b7fa8; }
.wx-pending-meta { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 3px; }
.wx-pending-name { font-size: 12px; line-height: 1.4; white-space: normal; overflow-wrap: anywhere; word-break: break-word; }
.wx-pending-size { font-size: 10px; color: var(--jc-text-muted); }
.wx-pending-x { flex-shrink: 0; font-size: 14px; }
.wx-pending-x:hover { color: #f56c6c; }
.wx-input-area { position: relative; flex: 1 1 auto; min-height: 0; display: flex; padding-bottom: 8px; box-sizing: border-box; }
.wx-input-area :deep(.el-textarea) { flex: 1; display: flex; height: 100%; }
.wx-input-area :deep(.el-textarea__inner) {
  flex: 1; width: 100%; height: 100%;
  padding: 20px 14px 6px; box-sizing: border-box;
  border: none !important; box-shadow: none !important; outline: none !important;
  background: var(--jc-bg-panel) !important; resize: none;
  font-size: 13px; line-height: 1.6; color: var(--jc-text);
  font-family: inherit;
}
.wx-input-area :deep(.el-textarea__inner)::placeholder { color: var(--jc-text-muted); }
.wx-toolbar { position: absolute; left: 0; right: 0; bottom: 0; height: 48px; display: flex; align-items: center; gap: 2px; padding: 6px 14px; box-sizing: border-box; background: var(--jc-bg-panel); z-index: 2; }
.wx-tool-btn { width: 30px; height: 30px; border-radius: 4px; font-size: 16px; }
/* 仅在真正支持悬停的桌面指针设备上给 hover 反馈；触摸端不产生任何「选中」残留 */
@media (hover: hover) and (pointer: fine) {
  .wx-tool-btn:hover { background: var(--jc-bg-soft); color: var(--jc-accent); }
}
.wx-toolbar-spacer { flex: 1; }
.wx-send-btn { display: flex; align-items: center; gap: 6px; height: 32px; padding: 0 14px; margin-left: 6px; border: 0; border-radius: 6px; background: var(--jc-accent); color: #fff; cursor: pointer; font-size: 13px; }
.wx-send-btn:disabled { opacity: .4; cursor: not-allowed; }
.wx-chat-empty { margin: auto; color: var(--jc-text-muted); font-size: 14px; }
.wx-hint { text-align: center; padding: 8px 0; }
.wx-hint-icon { color: var(--jc-accent); display: flex; justify-content: center; margin-bottom: 12px; }
.wx-hint p { font-size: 14px; line-height: 1.6; }
.wx-hint-sub { font-size: 12px !important; color: var(--jc-text-muted); }
.wx-history-group { margin-bottom: 18px; }
.wx-history-device { font-weight: 600; font-size: 13px; padding: 6px 0; border-bottom: 1px solid var(--jc-border); }
.wx-history-device span { font-weight: 400; color: var(--jc-text-muted); font-size: 11px; margin-left: 6px; }
.wx-history-row { display: flex; align-items: center; gap: 8px; padding: 6px 0; font-size: 12px; }
.wx-history-dir { font-size: 10px; padding: 1px 5px; border-radius: 3px; }
.wx-history-dir.is-out { background: #409eff22; color: #409eff; }
.wx-history-dir.is-in { background: #67c23a22; color: #67c23a; }
.wx-history-content { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-history-time { color: var(--jc-text-muted); font-size: 10px; }
.wx-dev-line { position: relative; display: flex; align-items: center; justify-content: space-between; gap: 8px; width: 100%; box-sizing: border-box; }
.wx-dev-info { display: flex; flex-direction: column; line-height: 1.35; min-width: 0; flex: 1 1 0%; }
.wx-dev-name-row { display: inline-flex; align-items: center; gap: 6px; min-width: 0; }
.wx-dev-name-row .wx-dev-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-dev-status { font-size: 11px; color: var(--jc-text-muted); flex-shrink: 0; }
.wx-dev-status.is-online { color: #67c23a; }
.wx-dev-line > .el-dropdown { flex: 0 0 auto; display: inline-flex; margin-left: auto; }
/* 置顶设备：轻微背景区分，不做太重 */
.wx-dev-popper .el-dropdown-menu__item.is-pinned-row { background: rgba(64, 158, 255, .08); }
/* 弹窗 teleport 到 body，必须用 popper-class 命中；强制条目撑满菜单宽度，三点按钮落到最右 */
.wx-dev-popper { min-width: 280px; }
.wx-dev-popper .el-dropdown__list,
.wx-dev-popper .el-dropdown-menu,
.wx-dev-popper .el-dropdown-menu__item { width: 100%; box-sizing: border-box; }
/* 三点按钮贴住下拉容器右边缘：条目右侧内边距清零，只保留按钮自身尺寸 */
.wx-dev-popper .el-dropdown-menu__item { padding-left: 14px; padding-right: 0; }
.wx-dev-popper .wx-dev-line { flex: 1 1 0%; }
.wx-dev-more { width: 30px; height: 30px; flex-shrink: 0; display: inline-flex; align-items: center; justify-content: center; padding: 0; border: 0; border-radius: 5px; background: transparent; color: var(--jc-text-muted); cursor: pointer; }
.wx-dev-more:hover { background: var(--jc-hover, rgba(128,128,128,.1)); color: var(--jc-accent); }
.wx-dev-menu .el-dropdown-menu__item { display: flex; align-items: center; gap: 8px; }
.wx-dev-menu .el-dropdown-menu__item.is-danger { color: #e5484d; }
.wx-dev-menu .el-dropdown-menu__item.is-pinned { color: var(--jc-accent); }
.wx-dev-menu .el-dropdown-menu__item.is-pinned .pin-icon { color: var(--jc-accent); }
.wx-dev-alias-tip { margin-top: 10px; font-size: 12px; color: var(--jc-text-muted); }
.wx-dev-hostname { font-size: 11px; color: var(--jc-text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wx-dev-name { font-size: 13px; }
.wx-dev-ip { font-size: 11px; color: var(--jc-text-muted); }
.wx-dev-ip.is-online { color: #67c23a; }
.wx-dev-ip.is-background { color: #e6a23c; }
.wx-drawer-header { display: flex; align-items: center; justify-content: space-between; width: 100%; gap: 12px; }
.wx-mtop-dev .el-dropdown-menu__item.is-selected { color: var(--jc-accent); font-weight: 600; background: var(--jc-bg-soft); }
.wx-mtop-dev .el-dropdown-menu__item.is-selected::after { content: '✓'; float: right; margin-left: 12px; }
/* 图片沉浸式预览：全屏纯色背景，仅图片本身，无任何文字/按钮/边框 */
.wx-lightbox { position: fixed; inset: 0; z-index: 9000; background: #000; display: flex; align-items: center; justify-content: center; }
.wx-lightbox img { max-width: 100vw; max-height: 100vh; object-fit: contain; display: block; transform-origin: 0 0; will-change: transform; backface-visibility: hidden; touch-action: none; }
/* 文件二级菜单：PC 右键 / 手机长按，图标在上文字在下平铺 */
.wx-ctx-menu { position: fixed; z-index: 9100; width: 320px; padding: 8px; border-radius: 10px; background: var(--jc-bg-panel); border: 1px solid var(--jc-border); box-shadow: 0 8px 28px #0005; display: grid; grid-template-columns: repeat(4, 1fr); gap: 4px; }
.wx-ctx-menu button { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 5px; min-height: 66px; padding: 8px 2px; border: 0; border-radius: 7px; background: transparent; color: var(--jc-text); font-size: 12px; cursor: pointer; }
.wx-ctx-menu button .el-icon { font-size: 22px; }
.wx-ctx-menu button:hover { background: var(--jc-bg-soft); color: var(--jc-accent); }
.wx-ctx-menu button.is-danger { color: #e5484d; }
/* 图片全屏预览的保存按钮 */
.wx-lightbox-save { position: absolute; bottom: 28px; left: 50%; transform: translateX(-50%); width: 52px; height: 52px; border: 0; border-radius: 50%; background: #ffffff26; color: #fff; display: flex; align-items: center; justify-content: center; cursor: pointer; backdrop-filter: blur(6px); }
.wx-lightbox-save:hover { background: #ffffff40; }
.wx-lightbox-nav { position: absolute; top: 50%; transform: translateY(-50%); z-index: 2; width: 44px; height: 44px; border: 0; border-radius: 50%; background: #ffffff26; color: #fff; display: flex; align-items: center; justify-content: center; cursor: pointer; backdrop-filter: blur(6px); }
.wx-lightbox-nav:hover:not(:disabled) { background: #ffffff40; }
.wx-lightbox-nav:disabled { opacity: .25; cursor: default; }
.wx-lightbox-prev { left: 16px; }
.wx-lightbox-next { right: 16px; }
.wx-lightbox-count { position: absolute; top: 18px; left: 50%; transform: translateX(-50%); z-index: 2; padding: 6px 14px; border-radius: 16px; background: #00000066; color: #fff; font-size: 13px; }
/* 多选勾选框与底部操作条 */
.wx-select-box { flex: 0 0 24px; width: 24px; height: 24px; margin-top: 5px; border: 2px solid var(--jc-text-muted); border-radius: 50%; background: var(--jc-bg-panel); color: #fff; display: flex; align-items: center; justify-content: center; cursor: pointer; padding: 0; }
.wx-select-box.is-checked { background: var(--jc-accent); border-color: var(--jc-accent); }
.wx-msg.is-selected .wx-bubble, .wx-msg.is-selected .wx-msg-thumb, .wx-msg.is-selected .wx-msg-thumb-fallback { outline: 2px solid var(--jc-accent); outline-offset: 2px; }
.wx-selection-bar { position: fixed; left: 50%; bottom: 24px; transform: translateX(-50%); z-index: 9100; display: flex; align-items: center; gap: 10px; max-width: 94vw; padding: 10px 14px; border-radius: 24px; background: var(--jc-bg-panel); border: 1px solid var(--jc-border); box-shadow: 0 8px 28px #0005; font-size: 13px; white-space: nowrap; }
.wx-selection-bar button { border: 0; border-radius: 5px; padding: 7px 11px; background: var(--jc-bg-soft); color: var(--jc-text); cursor: pointer; font-size: 13px; }
.wx-selection-bar button:hover { color: var(--jc-accent); }
.wx-selection-bar button.is-danger { color: #e5484d; }
/* 视频消息：微信式封面 + 播放按钮 */
.wx-video { display: flex; flex-direction: column; align-items: stretch; gap: 6px; width: 300px; max-width: 100%; flex-shrink: 0; }
.wx-video .wx-file-info { width: 100%; }
.wx-video-cover { position: relative; width: 100%; aspect-ratio: 16 / 9; height: auto; min-height: 148px; flex-shrink: 0; border-radius: 6px; overflow: hidden; background: linear-gradient(135deg, #263a44 0%, #16242c 55%, #0c1519 100%); cursor: pointer; }
.wx-video-cover img { width: 100%; height: 100%; object-fit: cover; display: block; }
.wx-video-placeholder { width: 100%; height: 100%; display: flex; align-items: center; justify-content: center; color: #ffffffcc; font-size: 32px; letter-spacing: 4px; }
.wx-video-play { position: absolute; left: 50%; top: 50%; transform: translate(-50%, -50%); width: 42px; height: 42px; border-radius: 50%; background: #0009; color: #fff; display: flex; align-items: center; justify-content: center; font-size: 18px; pointer-events: none; }
.wx-video-duration { position: absolute; right: 8px; bottom: 6px; padding: 1px 6px; border-radius: 4px; background: #000a; color: #fff; font-size: 11px; }
/* 视频播放 / 文档预览浮层 */
.wx-video-lightbox, .wx-doc-lightbox { position: fixed; inset: 0; z-index: 9200; display: flex; flex-direction: column; }
.wx-video-lightbox { background: #000; color: #fff; }
.wx-doc-lightbox { background: var(--jc-bg); color: var(--jc-text); }
.wx-video-head, .wx-doc-head { flex: none; height: 52px; display: flex; align-items: center; gap: 10px; padding: 0 12px; border-bottom: 1px solid var(--jc-border); background: var(--jc-bg-soft); }
.wx-video-back, .wx-video-close { flex: none; width: 34px; height: 34px; padding: 0; border: 0; border-radius: 8px; background: transparent; color: var(--jc-text); font-size: 24px; line-height: 1; cursor: pointer; }
.wx-video-back:hover, .wx-video-close:hover { background: var(--jc-bg-hover); }
.wx-video-toggle { flex: none; width: 34px; height: 34px; padding: 0; border: 0; border-radius: 8px; background: transparent; color: var(--jc-text); display: inline-flex; align-items: center; justify-content: center; cursor: pointer; }
.wx-video-toggle:hover { background: var(--jc-bg-hover); }
.wx-video-title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 14px; font-weight: 600; }
/* 播放舞台：垂直水平居中，避免横屏视频被顶到顶部留大片黑边 */
.wx-video-stage { flex: 1 1 auto; min-height: 0; display: flex; align-items: center; justify-content: center; background: #000; overflow: hidden; }
.wx-video-player { max-width: 100%; max-height: 100%; object-fit: contain; background: #000; }
/* 横屏模式：CSS 旋转 90° 铺满整屏（不支持系统方向锁定的 WebView 也能看横屏） */
.wx-video-lightbox.is-landscape .wx-video-player { transform: rotate(90deg); width: 100vh; height: 100vw; max-width: 100vh; max-height: 100vw; }
.wx-video-actions { flex: none; display: flex; justify-content: center; gap: 12px; padding: 12px; border-top: 1px solid var(--jc-border); }
.wx-video-actions button { display: inline-flex; align-items: center; gap: 6px; min-height: 36px; padding: 0 16px; border: 1px solid var(--jc-border); border-radius: 8px; background: var(--jc-bg-soft); color: var(--jc-text); cursor: pointer; font-size: 13px; }
/* 视频预览整屏纯黑：顶栏/操作条用半透明黑，不露出浅色边框与底色 */
.wx-video-lightbox .wx-video-head { background: rgba(0, 0, 0, .55); border-bottom-color: transparent; }
.wx-video-lightbox .wx-video-actions { background: rgba(0, 0, 0, .55); border-top-color: transparent; }
.wx-video-lightbox .wx-video-actions button { background: #ffffff26; border-color: transparent; color: #fff; }
.wx-doc-body { position: relative; flex: 1 1 auto; min-height: 0; overflow: auto; padding: 16px; }
.wx-doc-body.is-rich { padding: 0; }
.wx-doc-zoom { transform-origin: 0 0; will-change: transform; backface-visibility: hidden; }
.wx-doc-loading { position: absolute; left: 50%; top: 50%; transform: translate(-50%, -50%); z-index: 2; padding: 10px 18px; border-radius: 20px; background: var(--jc-bg-soft); color: var(--jc-text-muted); font-size: 13px; box-shadow: 0 4px 16px #0004; }
.wx-doc-pages { display: flex; flex-direction: column; align-items: center; gap: 12px; }
.wx-doc-pdf-box { width: 100%; max-width: 820px; background: #fff; box-shadow: 0 2px 12px #0003; display: flex; align-items: center; justify-content: center; }
.wx-doc-pdf-box img.wx-doc-pdf-page { width: 100%; height: auto; display: block; }
.wx-doc-pdf-page { max-width: 100%; height: auto; background: #fff; box-shadow: 0 2px 12px #0003; }
.wx-doc-html, .wx-doc-text { width: 100%; min-height: 100%; background: var(--jc-bg-panel); border: 1px solid var(--jc-border); border-radius: 8px; padding: 16px; box-sizing: border-box; }
/* docx：保留 docx-preview 生成的原始页宽、页边距与表格布局，只做整页等比缩放 */
.wx-doc-rich { width: max-content; min-width: 100%; min-height: 100%; background: transparent; border: 0; padding: 0; box-sizing: border-box; }
.wx-doc-html { line-height: 1.75; font-size: 14px; overflow-wrap: anywhere; }
.wx-doc-html h1, .wx-doc-html h2, .wx-doc-html h3 { margin: 14px 0 8px; }
.wx-doc-html pre, .wx-doc-html code { background: var(--jc-bg-soft); border-radius: 4px; }
.wx-doc-html pre { padding: 12px; overflow-x: auto; }
.wx-doc-text { white-space: pre-wrap; word-break: break-word; font-size: 13px; line-height: 1.7; }
.wx-doc-rich :deep(.jc-docx) { background: #fff; color: #222; }
.wx-doc-rich :deep(.jc-docx-wrapper) { background: transparent; padding: 0; display: block; }
.wx-doc-rich :deep(.jc-docx-wrapper > section.jc-docx) {
  margin: 0 0 14px !important; box-shadow: 0 2px 12px #0003; border-radius: 8px; overflow: hidden;
}
.wx-doc-rich :deep(.jc-docx-wrapper > section.jc-docx > article) { margin-bottom: 0; }
.wx-doc-rich :deep(.wx-xls-sheet) { margin-bottom: 24px; }
.wx-doc-rich :deep(.wx-xls-sheet h3) { color: var(--jc-text); font-size: 15px; }
.wx-doc-rich :deep(.wx-xls-sheet table) { border-collapse: collapse; width: 100%; background: #fff; color: #222; font-size: 13px; }
.wx-doc-rich :deep(.wx-xls-sheet td), .wx-doc-rich :deep(.wx-xls-sheet th) { border: 1px solid #d0d7de; padding: 5px 8px; overflow-wrap: break-word; word-break: break-word; }
.wx-doc-html table { border-collapse: collapse; width: 100%; min-width: 0; table-layout: fixed; }
.wx-doc-html td, .wx-doc-html th { border: 1px solid var(--jc-border); padding: 5px 8px; overflow-wrap: anywhere; word-break: break-word; }
/* 使用其他软件打开 */
.wx-appmask { position: fixed; inset: 0; z-index: 9300; background: #0008; }
.wx-appsheet { position: fixed; left: 0; right: 0; bottom: 0; z-index: 9301; max-height: 70vh; overflow-y: auto; padding: 12px 12px calc(16px + env(safe-area-inset-bottom, 0px)); border-radius: 16px 16px 0 0; background: var(--jc-bg-panel); color: var(--jc-text); box-shadow: 0 -8px 28px #0005; }
.wx-appsheet-head { display: flex; align-items: center; justify-content: space-between; padding: 2px 4px 10px; font-size: 14px; font-weight: 600; }
.wx-appsheet-head button { width: 30px; height: 30px; border: 0; border-radius: 6px; background: transparent; color: var(--jc-text-muted); font-size: 20px; cursor: pointer; }
.wx-appsheet-list { display: grid; grid-template-columns: repeat(auto-fill, minmax(72px, 1fr)); gap: 8px; }
.wx-app-item { display: flex; flex-direction: column; align-items: center; gap: 6px; min-height: 76px; padding: 8px 4px; border: 0; border-radius: 10px; background: transparent; color: var(--jc-text); cursor: pointer; }
.wx-app-item:hover { background: var(--jc-bg-soft); }
.wx-app-item img { width: 40px; height: 40px; object-fit: contain; }
.wx-app-fallback { width: 40px; height: 40px; display: flex; align-items: center; justify-content: center; border-radius: 10px; background: var(--jc-bg-soft); font-size: 22px; }
.wx-app-label { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; }
.wx-app-empty { grid-column: 1 / -1; padding: 24px 0; text-align: center; color: var(--jc-text-muted); font-size: 13px; }
</style>
