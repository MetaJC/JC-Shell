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
  <el-dialog
    :model-value="visible"
    title="登录状态已失效"
    :show-close="false"
    :close-on-click-modal="false"
    :close-on-press-escape="false"
    width="360px"
    align-center
    append-to-body
  >
    <div class="jc-expired-tip">
      您的登录状态已失效，请重新登录以继续使用账号相关功能。
    </div>
    <template #footer>
      <div class="jc-expired-footer">
        <el-checkbox v-model="noMoreTip">不再提示</el-checkbox>
        <div class="jc-expired-actions">
          <el-button :disabled="auth.isLoggingIn" @click="onClose">关闭</el-button>
          <el-button type="primary" :loading="auth.isLoggingIn" @click="onRelogin">
            重新登录
          </el-button>
        </div>
      </div>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
/**
 * 登录失效提示弹窗（社区版功能, Pro 通过 @/ 自动继承）
 * 仅在启动校验结果为"曾登录但失效"(auth.loginExpired=true) 时出现;
 * 首次打开/从未登录(anonymous) 不会出现。
 * 作者：JC
 */
import { computed } from 'vue'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const visible = computed(() => auth.loginExpired)
/** 勾选后立即持久化并关闭弹窗；重装软件后标记被卸载器清除，自动恢复提示 */
const noMoreTip = computed({
  get: () => auth.suppressExpired,
  set: (v: boolean) => { void auth.setSuppressExpired(v) },
})

function onClose() {
  // 仅隐藏弹窗, 保留本地凭证(下次启动校验若仍失效会再次提示)
  auth.dismissExpired()
}

function onRelogin() {
  // 触发浏览器 OAuth 授权; 成功后 auth_state_changed 会把 loginExpired 复位并关闭弹窗
  void auth.startLogin()
}
</script>

<style scoped>
.jc-expired-tip {
  font-size: 14px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
}
.jc-expired-footer { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
.jc-expired-actions { display: flex; gap: 8px; }
</style>
