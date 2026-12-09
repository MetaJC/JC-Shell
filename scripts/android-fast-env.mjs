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

// 本地调试用的「快速 release」安卓打包包装器。
// ------------------------------------------------------------------
// 背景：workspace 根 Cargo.toml 的 [profile.release] 是面向正式包的激进配置
// （lto=true、codegen-units=1、opt-level="z"、strip=symbols），编译/链接最慢；
// 而日常调试只需要一个能装机验证行为的包，不需要把优化和 LTO 都跑满。
//
// 本脚本只在本次子进程里用 CARGO_PROFILE_RELEASE_* 环境变量覆盖 release profile
// （关 LTO、放开 codegen 并行、降到常规优化级别），不改 Cargo.toml；
// 正式上架包仍然走 `android:build:prod`，配置不变。
//
// 用法：
//   node scripts/android-fast-env.mjs --apk -t aarch64
//   node scripts/android-fast-env.mjs --apk --split-per-abi
// ------------------------------------------------------------------
import { spawn } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import { join, delimiter } from 'node:path'

const args = process.argv.slice(2)

// 1) 加载 .env.production（不覆盖已有环境变量，规则与 with-env.mjs 一致）
const envFile = join(process.cwd(), '.env.production')
if (existsSync(envFile)) {
  const text = readFileSync(envFile, 'utf8')
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim()
    if (!line || line.startsWith('#')) continue
    const m = line.match(/^([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$/)
    if (!m) continue
    const [, key, valueRaw] = m
    const value = valueRaw.replace(/^['"]|['"]$/g, '').trim()
    if (process.env[key] === undefined) process.env[key] = value
  }
}

// 2) 放松 release 编译配置，仅对本次子进程生效
const enhancedEnv = {
  ...process.env,
  // 关闭 LTO（最耗时的整仓链接优化阶段）；需要时可改为 "thin"
  CARGO_PROFILE_RELEASE_LTO: 'off',
  // 放宽 codegen 单元数，恢复并行代码生成（正式包是 1）
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '16',
  // 常规优化级别 2，替代正式包的体积优先 z
  CARGO_PROFILE_RELEASE_OPT_LEVEL: '2',
  // 调试信息剥离，避免冗余 DWARF 拖慢链接
  CARGO_PROFILE_RELEASE_DEBUG: '0',
}

// 3) 把本地 node_modules/.bin 加到 PATH，兼容 Windows 下 .cmd 解析
const localBin = join(process.cwd(), 'node_modules', '.bin')
enhancedEnv.PATH = `${localBin}${delimiter}${enhancedEnv.PATH || ''}`

let actualCmd = 'tauri'
let actualArgs = ['android', 'build', ...args]
const isWin = process.platform === 'win32'
if (isWin) {
  const candidate = join(localBin, 'tauri.cmd')
  if (existsSync(candidate)) {
    actualCmd = process.env.ComSpec || 'cmd.exe'
    actualArgs = ['/c', candidate, ...actualArgs]
  }
}

const child = spawn(actualCmd, actualArgs, {
  stdio: 'inherit',
  env: enhancedEnv,
})
child.on('exit', (code) => process.exit(code ?? 0))
child.on('error', (err) => {
  console.error('[android-fast-env] 启动失败:', err.message)
  process.exit(1)
})
