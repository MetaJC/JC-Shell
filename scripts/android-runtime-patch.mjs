// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
//
// 给 Tauri 生成的 Android MainActivity 打上运行时稳定性补丁（可重复执行）。
// gen/ 目录被 git 忽略且会被 `tauri android init` 重新生成，所以补丁必须在每次构建前重放：
//   1) 系统返回键不再 finish() 销毁 Activity（进程还被 LanKeepaliveService 保活，
//      销毁后从桌面图标重进会得到黑屏）；改为 moveTaskToBack(true)。
//   2) onResume 时强制 WebView 回到前台并重新布局，避免扫码 windowed 模式或
//      原生视频播放器返回后 WebView 停在不绘制状态（黑屏）。
// 作者：JC
import { readFileSync, writeFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'

const file = join(
  process.cwd(),
  'src-tauri', 'gen', 'android', 'app', 'src', 'main', 'java', 'cc', 'openjc', 'jcshell', 'MainActivity.kt'
)
if (!existsSync(file)) {
  console.warn('[android-patch] MainActivity.kt 尚未生成（先执行 tauri android init），跳过')
  process.exit(0)
}

let text = readFileSync(file, 'utf8').replace(/\r\n/g, '\n')
const before = text

// 1. 返回键：不销毁 Activity，退到后台
text = text.replace('      super.onBackPressed()\n      return', '      moveTaskToBack(true)\n      return')
text = text.replace('      if (!consumed) finish()', '      if (!consumed) moveTaskToBack(true)')

// 2. onResume 恢复 WebView 绘制（幂等标记）
const marker = 'JC_ANDROID_WEBVIEW_RESUME'
if (!text.includes(marker)) {
  text = text.replace(
    '    LanNotifications.appForeground = true\n  }',
    `    LanNotifications.appForeground = true\n    // ${marker}: 从后台/原生播放器/系统权限弹窗回来后恢复 WebView 绘制，避免黑屏\n    appWebView?.let { wv ->\n      wv.bringToFront()\n      wv.requestLayout()\n      wv.invalidate()\n    }\n  }`
  )
}

if (text === before) {
  console.log('[android-patch] MainActivity.kt 已是最新，无需修改')
} else {
  writeFileSync(file, text, 'utf8')
  console.log('[android-patch] 已给 MainActivity.kt 打上返回键/WebView 恢复补丁')
}
