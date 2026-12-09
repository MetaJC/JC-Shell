<!--
  Copyright 2024-2026 OpenJC (https://www.openjc.cc)
  Licensed under the Apache License, Version 2.0
-->
<template>
  <span class="os-logo" :title="platform || '未知设备'">
    <!-- Windows：四格窗 -->
    <svg v-if="os === 'windows'" viewBox="0 0 24 24" fill="#0078d4">
      <path d="M3 5.5 10.5 4.4v7.1H3zM11.5 4.3 21 3v8.5h-9.5zM3 12.5h7.5v7.1L3 18.5zM11.5 12.5H21V21l-9.5-1.3z" />
    </svg>
    <!-- Android：机器人头 -->
    <svg v-else-if="os === 'android'" viewBox="0 0 24 24" fill="#3ddc84">
      <path d="M17.6 9.48l1.84-3.18c.16-.31.04-.69-.26-.85-.29-.15-.65-.06-.83.22l-1.88 3.24a11.46 11.46 0 0 0-8.94 0L5.65 5.67c-.19-.29-.58-.38-.87-.2-.28.18-.37.54-.22.83L6.4 9.48A10.78 10.78 0 0 0 1 18h22a10.78 10.78 0 0 0-5.4-8.52zM7 15.25a1.25 1.25 0 1 1 0-2.5 1.25 1.25 0 0 1 0 2.5zm10 0a1.25 1.25 0 1 1 0-2.5 1.25 1.25 0 0 1 0 2.5z" />
    </svg>
    <!-- iOS / macOS：苹果 -->
    <svg v-else-if="os === 'ios' || os === 'macos'" viewBox="0 0 24 24" fill="currentColor">
      <path d="M18.71 19.5c-.83 1.24-1.71 2.45-3.05 2.47-1.34.03-1.77-.79-3.29-.79-1.53 0-2 .77-3.27.82-1.31.05-2.3-1.32-3.14-2.53C4.25 17 2.94 12.45 4.7 9.39c.87-1.52 2.43-2.48 4.12-2.51 1.28-.02 2.5.87 3.29.87.78 0 2.26-1.07 3.81-.91.65.03 2.47.26 3.64 1.98-.09.06-2.17 1.28-2.15 3.81.03 3.02 2.65 4.03 2.68 4.04-.03.07-.42 1.44-1.38 2.83M13 3.5c.73-.83 1.94-1.46 2.94-1.5.13 1.17-.34 2.35-1.04 3.19-.69.85-1.83 1.51-2.95 1.42-.15-1.15.41-2.35 1.05-3.11z" />
    </svg>
    <!-- HarmonyOS：开口圆环 + 底横（官方标志的简化形） -->
    <svg v-else-if="os === 'harmonyos'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">
      <path d="M19.5 8.5A8 8 0 1 0 19.5 15.5" />
      <path d="M14 19.5h7" stroke-width="2.2" />
    </svg>
    <!-- Linux：企鹅（简化形） -->
    <svg v-else-if="os === 'linux'" viewBox="0 0 24 24">
      <path d="M12 2c-2.6 0-4 2-4 4.6 0 1.7.3 3-.4 4.6C6.6 13.4 5 15.4 5 18c0 .8.5 1.4 1.3 1.4.6 0 1-.3 1.5-.7.9.8 2.4 1.3 4.2 1.3s3.3-.5 4.2-1.3c.5.4.9.7 1.5.7.8 0 1.3-.6 1.3-1.4 0-2.6-1.6-4.6-2.6-6.8-.7-1.6-.4-2.9-.4-4.6C16 4 14.6 2 12 2z" fill="#333" />
      <ellipse cx="12" cy="14.5" rx="3.6" ry="4.6" fill="#fff" />
      <circle cx="10.3" cy="6.6" r="1.1" fill="#fff" />
      <circle cx="13.7" cy="6.6" r="1.1" fill="#fff" />
      <circle cx="10.5" cy="6.8" r=".5" fill="#333" />
      <circle cx="13.5" cy="6.8" r=".5" fill="#333" />
      <path d="M10.8 8.6 12 9.8l1.2-1.2c-.4-.5-.8-.8-1.2-.8s-.8.3-1.2.8z" fill="#f5a623" />
    </svg>
    <!-- 未知：显示器 -->
    <svg v-else viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
      <rect x="3" y="4" width="18" height="12" rx="2" />
      <path d="M9 20h6M12 16v4" />
    </svg>
  </span>
</template>

<script setup lang="ts">
/** 设备操作系统 LOGO 头像：按互传心跳上报的 platform 字段渲染 */
import { computed } from 'vue'

const props = defineProps<{ platform?: string }>()

const os = computed(() => {
  const p = (props.platform || '').trim().toLowerCase()
  if (p.includes('win')) return 'windows'
  if (p.includes('harmony') || p.includes('鸿蒙') || p.includes('hmos')) return 'harmonyos'
  if (p.includes('android')) return 'android'
  if (p.includes('ios') || p.includes('iphone') || p.includes('ipad')) return 'ios'
  if (p.includes('mac')) return 'macos'
  if (p.includes('linux')) return 'linux'
  return 'unknown'
})
</script>

<style scoped>
.os-logo { display: inline-flex; align-items: center; justify-content: center; width: 100%; height: 100%; }
.os-logo svg { width: 62%; height: 62%; }
</style>