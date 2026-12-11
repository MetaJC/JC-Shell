// 把独立服务程序放进安装包资源目录，供 Tauri resources 打包进安装包。
// 在 tauri build 之前由 npm script 调用。作者：JC
//
// macOS：服务必须以 .app（agent 应用，LSUIElement）的形态分发。
//   裸二进制没有 bundle identifier，无法进入「系统设置 → 通知」，
//   横幅也就弹不出来（之前退化用 osascript，通知归属「脚本编辑器」，系统静默）。
//   这个 .app 没有窗口、没有 Dock 图标，开机仍由 LaunchAgent 拉起，用户无感知。
// Windows / Linux：完全保持原有行为，直接复制裸二进制。
import { copyFileSync, mkdirSync, existsSync, statSync, writeFileSync, chmodSync, readFileSync, rmSync } from 'node:fs'
import { spawnSync } from 'node:child_process'
import { resolve, dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const repoRoot = resolve(here, '..')                 // jc-shell-community
const workspaceRoot = resolve(repoRoot, '..')        // jc-shell (cargo workspace)
const isRelease = process.argv.includes('--release')
const profile = isRelease ? 'release' : 'debug'
const isPlaceholder = process.argv.includes('--placeholder')
const isMac = process.platform === 'darwin'
const exeName = process.platform === 'win32' ? 'jc-lan-service.exe' : 'jc-lan-service'
const src = resolve(workspaceRoot, 'target', profile, exeName)
const destDir = resolve(repoRoot, 'src-tauri', 'binaries')

/** macOS 服务 .app 名：系统通知里显示的就是这个名字 */
const MAC_APP_NAME = 'JC Shell 后台接收'
const MAC_BUNDLE_ID = 'cc.openjc.jcshell.lan'
const macAppDir = join(destDir, `${MAC_APP_NAME}.app`)
const macContentsDir = join(macAppDir, 'Contents')
const macBinDir = join(macContentsDir, 'MacOS')
const macBin = join(macBinDir, 'jc-lan-service')

function appVersion() {
  try {
    const conf = JSON.parse(readFileSync(resolve(repoRoot, 'src-tauri', 'tauri.conf.json'), 'utf8'))
    return conf.version || '0.0.0'
  } catch {
    return '0.0.0'
  }
}

function writeMacInfoPlist() {
  const version = appVersion()
  const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
  <key>CFBundleDisplayName</key><string>${MAC_APP_NAME}</string>
  <key>CFBundleExecutable</key><string>jc-lan-service</string>
  <key>CFBundleIdentifier</key><string>${MAC_BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>${MAC_APP_NAME}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
`
  writeFileSync(join(macContentsDir, 'Info.plist'), plist)
}

/** 预先签嵌套 .app（adhoc），避免外层 .app 签名时因嵌套未签名而失败 */
function signMacApp() {
  const result = spawnSync('codesign', ['--force', '--sign', '-', macAppDir], { encoding: 'utf8' })
  if (result.status === 0) {
    console.log(`[copy-lan-service] 已签名 ${MAC_APP_NAME}.app`)
  } else {
    console.warn(`[copy-lan-service] 嵌套签名失败（可继续构建）: ${result.stderr || result.status}`)
  }
}

if (isMac) {
  rmSync(join(destDir, 'jc-lan-service'), { force: true })   // 清理旧版裸二进制，避免两份
  mkdirSync(macBinDir, { recursive: true })
  writeMacInfoPlist()

  // --placeholder：服务尚未编译，但 tauri 的 resources 检查要求路径存在
  if (isPlaceholder) {
    if (!existsSync(macBin)) writeFileSync(macBin, '')
    console.log(`[copy-lan-service] placeholder ready -> ${MAC_APP_NAME}.app`)
    process.exit(0)
  }

  if (!existsSync(src)) {
    console.error(`[copy-lan-service] 找不到服务程序: ${src}`)
    console.error('请先运行: cargo build -p jc-lan-service' + (isRelease ? ' --release' : ''))
    process.exit(1)
  }
  copyFileSync(src, macBin)
  chmodSync(macBin, 0o755)
  signMacApp()
  console.log(`[copy-lan-service] ${src} -> ${macBin} (${Math.round(statSync(macBin).size / 1024)} KB)`)
  process.exit(0)
}

// ===== Windows / Linux：保持原有行为 =====
const dest = resolve(destDir, exeName)

mkdirSync(destDir, { recursive: true })

// --placeholder：首次构建时 services exe 尚未编译，而 tauri.conf 的 resources 要求文件存在。
// 放一个空占位让 tauri-build 的资源检查通过，随后 cargo build 会生成真文件并被 --release 复制覆盖。
if (isPlaceholder) {
  if (!existsSync(dest)) writeFileSync(dest, '')
  console.log('[copy-lan-service] placeholder ready')
  process.exit(0)
}

if (!existsSync(src)) {
  console.error(`[copy-lan-service] 找不到服务程序: ${src}`)
  console.error('请先运行: cargo build -p jc-lan-service' + (isRelease ? ' --release' : ''))
  process.exit(1)
}
copyFileSync(src, dest)
if (process.platform !== 'win32') chmodSync(dest, 0o755)
console.log(`[copy-lan-service] ${src} -> ${dest} (${Math.round(statSync(dest).size / 1024)} KB)`)
