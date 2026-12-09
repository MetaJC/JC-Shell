// 把独立服务 exe 复制到 src-tauri/binaries/，供 Tauri resources 打包进安装包。
// 在 tauri build 之前由 npm script 调用。作者：JC
import { copyFileSync, mkdirSync, existsSync, statSync, writeFileSync, chmodSync } from 'node:fs'
import { resolve, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const repoRoot = resolve(here, '..')                 // jc-shell-community
const workspaceRoot = resolve(repoRoot, '..')        // jc-shell (cargo workspace)
const isRelease = process.argv.includes('--release')
const profile = isRelease ? 'release' : 'debug'
const src = resolve(workspaceRoot, 'target', profile, process.platform === 'win32' ? 'jc-lan-service.exe' : 'jc-lan-service')
const destDir = resolve(repoRoot, 'src-tauri', 'binaries')
const dest = resolve(destDir, process.platform === 'win32' ? 'jc-lan-service.exe' : 'jc-lan-service')

mkdirSync(destDir, { recursive: true })

// --placeholder：首次构建时 services exe 尚未编译，而 tauri.conf 的 resources 要求文件存在。
// 放一个空占位让 tauri-build 的资源检查通过，随后 cargo build 会生成真文件并被 --release 复制覆盖。
if (process.argv.includes('--placeholder')) {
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
