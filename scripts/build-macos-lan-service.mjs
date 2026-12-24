// 构建和主应用目标架构一致的 macOS 后台接收器。Universal 包需合并两份 Mach-O。
import { execFileSync } from 'node:child_process'
import { chmodSync, copyFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const destination = resolve(root, 'src-tauri/binaries/jc-lan-service')
const target = process.argv[2]
const supported = ['x86_64-apple-darwin', 'aarch64-apple-darwin']
const targets = target === 'universal-apple-darwin' ? supported : [target]
if (!targets.every(t => supported.includes(t))) throw new Error('不支持的 macOS 架构 ' + target)

const targetDir = resolve(root, process.env.CARGO_TARGET_DIR || '../target')
const inputs = targets.map(t => resolve(targetDir, t, 'release', 'jc-lan-service'))
const dryRun = process.argv.includes('--dry-run')
if (!dryRun && process.platform !== 'darwin') throw new Error('请在 macOS 上打包接收器')

function run(program, args) {
  if (dryRun) console.log([program, ...args].join(' '))
  else execFileSync(program, args, { cwd: root, stdio: 'inherit' })
}

run(process.execPath, ['scripts/copy-lan-service.mjs', '--placeholder'])
for (const arch of targets) {
  run('cargo', ['build', '-p', 'jc-lan-service', '--release', '--target', arch])
}
if (targets.length > 1) {
  run('lipo', ['-create', ...inputs, '-output', destination])
} else if (!dryRun) {
  copyFileSync(inputs[0], destination)
}
run('lipo', [destination, '-verify_arch', ...targets.map(t => t.split('-')[0] === 'aarch64' ? 'arm64' : 'x86_64')])
if (!dryRun) chmodSync(destination, 0o755)
