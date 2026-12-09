// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

// 本机非提权会话缺少「创建符号链接」特权时的最小生产包兜底打包链路。
// ------------------------------------------------------------------
// 背景：Tauri CLI（cargo-mobile2）编完 Rust 后，会把产物 .so 以符号链接挂进
// jniLibs；在未授予 SeCreateSymbolicLinkPrivilege 的 Windows 终端里，这一步
// 会返回 os error 2 并中止，但此时 .so 与前端 dist 都已经编译完成。
//
// 本脚本绕开 CLI 的符号链接步骤：
//   1. 先跑一次 tauri:android:build:apk（完成前端构建 + cargo 编译 .so），
//      即使它在符号链接步报错也继续；
//   2. 把 target 下的真实 .so 复制（不是链接）进 jniLibs/arm64-v8a；
//   3. 直接调 Gradle 打 arm64 release 包，并用 -x 跳过会再次触发 CLI 的
//      rustBuild 任务；
//   4. 复用 android-sign-prod.mjs 做 zipalign + v1/v2/v3 签名。
//
// 注意：这是绕过本机特权缺失的兜底方案。给当前用户授予符号链接特权
// （管理员终端 / secpol / 重启生效）后，直接用 `npm run android:build:prod`
// 走官方链路即可，不需要本脚本。
// ------------------------------------------------------------------
import { spawnSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  copyFileSync,
  rmSync,
  statSync,
} from 'node:fs'
import { resolve, dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const repoRoot = resolve(here, '..')
const workspaceRoot = resolve(repoRoot, '..')
const genAndroid = resolve(repoRoot, 'src-tauri', 'gen', 'android')

const TARGET_TRIPLE = 'aarch64-linux-android'
const ABI_DIR = 'arm64-v8a'
const LIB_NAME = 'libjc_shell_lib.so'

const targetSo = resolve(workspaceRoot, 'target', TARGET_TRIPLE, 'release', LIB_NAME)
const jniDir = resolve(genAndroid, 'app', 'src', 'main', 'jniLibs', ABI_DIR)
const destSo = join(jniDir, LIB_NAME)

const isWin = process.platform === 'win32'

function run(label, cmd, args, opts = {}) {
  console.log(`\n[android-build-slim] ${label}`)
  const r = spawnSync(cmd, args, {
    stdio: 'inherit',
    cwd: opts.cwd || repoRoot,
    shell: isWin,
    env: process.env,
  })
  return r.status ?? 1
}

// 1) 走 CLI 完成前端 + Rust 编译（容忍其在符号链接步中止）
const cliStatus = run(
  '步骤 1/4：CLI 构建前端与 Rust（符号链接报错可忽略）',
  'npm',
  ['run', 'tauri:android:build:apk']
)

if (!existsSync(targetSo)) {
  console.error('[android-build-slim] 未找到产物 .so，说明 Rust 编译本身失败（不是符号链接问题）：')
  console.error('  ' + targetSo)
  process.exit(cliStatus || 1)
}

// 2) 复制真实 .so 进 jniLibs（先清掉可能残留的坏符号链接）
console.log('\n[android-build-slim] 步骤 2/4：复制 .so 到 jniLibs（实体文件，非链接）')
mkdirSync(jniDir, { recursive: true })
if (existsSync(destSo)) rmSync(destSo, { force: true })
copyFileSync(targetSo, destSo)
const kb = Math.round(statSync(destSo).size / 1024)
console.log(`  ${targetSo}\n  -> ${destSo} (${kb} KB)`)

// 3) Gradle 打包；-x rustBuildArm64Release 跳过会再次调 CLI 的 Rust 任务
const gradleCmd = isWin ? 'gradlew.bat' : './gradlew'
const gradleStatus = run(
  '步骤 3/4：Gradle 打 arm64 release 包',
  join(genAndroid, gradleCmd),
  [':app:assembleArm64Release', '-x', 'rustBuildArm64Release', '--no-daemon'],
  { cwd: genAndroid }
)
if (gradleStatus !== 0) {
  console.error('[android-build-slim] Gradle 打包失败')
  process.exit(gradleStatus)
}

// 4) 签名对齐（v1+v2+v3，兼容卓易通）
const signStatus = run('步骤 4/4：签名对齐（v1+v2+v3）', 'node', [
  join('scripts', 'android-sign-prod.mjs'),
])
if (signStatus !== 0) {
  console.error('[android-build-slim] 签名失败')
  process.exit(signStatus)
}

console.log('\n[android-build-slim] 完成：')
console.log(
  '  ' +
    resolve(
      genAndroid,
      'app', 'build', 'outputs', 'apk', 'arm64', 'release', 'aligned.apk'
    )
)
