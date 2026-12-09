# Android 打包调试提速指南

> 适用：JC Shell（Tauri 2 + Android 原生插件）。本机 16 核 / 32G，瓶颈不在硬件，而在构建配置。

## 一、为什么之前打包慢

排查结论（按耗时占比从大到小）：

1. **Release profile 是最激进的一套编译参数**（workspace 根 `Cargo.toml`）：
   `lto = true`、`codegen-units = 1`、`opt-level = "z"`、`strip = "symbols"`。
   LTO 整仓链接 + 单 codegen 单元是 Rust 编译/链接里最慢的组合，正式包需要，日常调试不需要。
2. **每次都编 4 个 ABI**：`universal` 包会依次编译 `aarch64 / armv7 / i686 / x86_64`，
   而真机只有 `arm64-v8a`，另外 3 套架构的依赖树全部白编。
3. **默认走 release 出包**：`tauri android build` 不带 `--debug` 就是 release，再叠加上面两点。
4. **前端每次都全量构建**：`beforeBuildCommand = npm run build`，里面先跑 `vue-tsc --noEmit` 类型检查再 `vite build`。
5. Gradle 并行默认关闭、守护进程堆偏小。

> 证据：`target/` 下 4 个 Android 目标的 release 目录都在 2026/12/2 22:35→22:44 依次产出，
> 仅 Rust 段就约 9 分钟；`target/` 累计 44.7 GB。

## 二、三档打包方式（按调试频率选用）

### 1. 最快：热迭代 —— `tauri android dev`（改代码直接装机看）

```bash
npm run tauri:android:dev
```

- 走 Vite dev server，前端改动热更新；Rust / Kotlin 改动只做增量重编，不重新打整包。
- 手机与电脑同一局域网、开启 USB 调试即可；适合反复调 UI、调原生命令。
- 这是日常改代码首选，**不要**每次都出 APK。

### 2. 出调试包：debug 单架构 APK（需要装机验证时用）

```bash
npm run tauri:android:debug
```

等价于：

```bash
tauri android build --debug -t aarch64 --apk --config src-tauri/tauri.android.debug.json
```

特点：
- debug profile：无 LTO、`opt-level=0`、增量编译开启；
- 只编 `aarch64` 一个架构；
- 跳过 `vue-tsc` 类型检查（`tauri.android.debug.json` 把 `beforeBuildCommand` 改成 `vite build`）；
- 产物在 `src-tauri/gen/android/app/build/outputs/apk/arm64/debug/`。

> 注意：debug 包保留 `.so` 调试符号，体积偏大（历史约 350MB），装机传输会慢一些；这是调试包的正常现象。

### 3. 接近正式包行为的快速测试包：放松 release 参数 + 单架构

```bash
npm run tauri:android:test
```

由 `scripts/android-fast-env.mjs` 包装，只在本次进程内用环境变量覆盖 release profile：

| 配置项 | 正式包（Cargo.toml） | 快速测试包（环境变量覆盖） |
| --- | --- | --- |
| LTO | `true` | `off` |
| codegen-units | `1` | `16`（恢复并行） |
| opt-level | `z`（体积优先） | `2`（常规优化） |
| debug 信息 | strip | `0` |

- 仍然是 release 模式、走 `.env.production` 环境，行为更接近线上；
- 只编 `aarch64`；
- **不改 Cargo.toml**，正式上架配置不受影响。

需要其它架构时手动追加参数，例如：

```bash
node scripts/android-fast-env.mjs --apk -t aarch64,armv7
```

### 4. 正式上架包（保持原样，不要用于日常调试）

```bash
npm run android:build:prod
```

全架构 release + 签名，参数最激进、最慢，只在发版前跑。

## 三、已做的配置优化

- `gradle.properties`：开启 `org.gradle.parallel=true`、`org.gradle.caching=true`、守护进程常驻，JVM 堆 `2048m → 3072m`。
- 新增脚本：
  - `scripts/android-fast-env.mjs`：快速 release 环境包装器；
  - `src-tauri/tauri.android.debug.json`：debug 构建的前端钩子覆盖（跳过类型检查）；
  - `src-tauri/tauri.android.release.json`：Android release 专属配置（剔除主机专用资源）。
- `package.json` 新增命令：
  - `tauri:android:debug`：debug 单架构 APK；
  - `tauri:android:test`：放松参数的 release 单架构 APK。

## 三·五、包体积精简与鸿蒙（卓易通）兼容

目标：在能装到安卓与鸿蒙卓易通兼容层上的前提下，包尽可能小、不打包无用内容。

### 只保留 arm64-v8a 原生库

- 现代安卓、鸿蒙及卓易通兼容层运行设备均为 arm64；不再随包携带 `armeabi-v7a / x86 / x86_64` 的 `.so`。
- `app/build.gradle.kts` 的 `defaultConfig.ndk.abiFilters` 固定 `arm64-v8a`；打包命令统一 `-t aarch64`。
- 历史 universal 包同时编 4 套架构，是体积和耗时的最大头；现在 release 只出 arm64 单架构。
- 确需兼容极少数 32 位老安卓机时，把 `armv7` 加回 `abiFilters`，并用 `arm` flavor 单独出包（鸿蒙侧不需要）。

### 剔除主机专用资源（原来白塞了约 4MB）

- 基础 `tauri.conf.json` 的 `bundle.resources` 带了 `binaries/jc-lan-service*`（Windows 后台服务 exe，约 4MB）和 `icons/icon.ico`，这些只在桌面端有用，安卓运行时根本不读。
- `tauri.android.release.json` 用 JSON Merge Patch 把 `bundle.resources` 覆盖为空数组，Android 包内不再携带这些主机文件。
- 已清掉 `gen/android/app/src/main/assets/` 里残留的 `binaries/`、`icons/`。

### Release 体积与裁剪

- R8/ProGuard 开启（`isMinifyEnabled=true`），并打开 `isShrinkResources=true` 压缩未引用的 Android 资源。
- Release 不保留 `.so` 调试符号；调试符号只在 debug 包里留。
- Rust release profile 保留 `opt-level="z"`、`strip="symbols"`、`panic="abort"`（体积优先）；前端 `vite build` 关闭 sourcemap、esbuild 压缩。
- ProGuard 已给本地 Tauri 插件 `app.tauri.lankeepalive.**` 加保留规则，避免命令处理器被裁剪。

### 鸿蒙卓易通安装兼容

- 产物是标准 arm64 Android APK；签名走 `android-sign-prod.mjs`，一次性签出 **v1 + v2 + v3**：卓易通这类兼容层解析层需要 v1/JAR 签名，v2/v3 供现代安卓。
- 发版命令仍是：

```powershell
npm run android:build:prod
```

签名脚本会自动优先取 `arm64/release` 下的 APK，找不到再回退 universal。产物在：

```
src-tauri/gen/android/app/build/outputs/apk/arm64/release/aligned.apk
```

## 四、可选清理（磁盘 / 缓存）

`target/` 已 44.7 GB，可清掉不用的架构和旧产物（**不影响源码**，下次构建会重编）：

```powershell
# 只清某个 Android 架构的缓存
cargo clean --target armv7-linux-androideabi
cargo clean --target i686-linux-android
cargo clean --target x86_64-linux-android

# 实在紧张时整体清理（首次构建会明显变慢，之后恢复增量）
cargo clean
```

## 五、直接用 Gradle 任务（绕过 npm 脚本时）

在 `src-tauri/gen/android` 目录下：

```powershell
# 只编 arm64 debug（最快，对应真机架构）
.\gradlew.bat :app:assembleArm64Debug

# 只编 arm64 release（单架构，仍受 Cargo.toml 正式 profile 约束）
.\gradlew.bat :app:assembleArm64Release
```

产物：`app/build/outputs/apk/<flavor>/<buildType>/app-<flavor>-<buildType>.apk`。

## 六、出包阻塞：Windows 符号链接特权（本机已命中，必须先解）

### 现象

`npm run tauri:android:debug` / 直接 `gradlew` 都会在 Rust 编完之后中断：

```
Info symlinking lib "...\target\aarch64-linux-android\debug\libjc_shell_lib.so" in jniLibs dir "...\jniLibs\arm64-v8a"
failed to build Android app: Failed to create a symbolic link ... (file clobbering enabled):
IO error: 系统找不到指定的文件。 (os error 2)
```

前端、Rust 其实都已编译成功，卡在最后一步：cargo-mobile2（Tauri CLI 内置）把产物 `.so` **以符号链接**挂进 `jniLibs/arm64-v8a/`。

### 根因

当前非提权会话的令牌里**没有「创建符号链接」特权**（`SeCreateSymbolicLinkPrivilege`）：

- 新开 PowerShell 执行 `whoami /priv`，列表里**找不到** `SeCreateSymbolicLinkPrivilege`；
- 空目录里 `New-Item -ItemType SymbolicLink` 复现：报「参数错误 / os error 2」，但链接其实被落地、内容可解析——这正是缺特权的典型表现；
- D 盘是 NTFS，排除文件系统不支持符号链接。

> 这不是工程代码问题，也不是打包慢的问题；是 Windows 对当前用户/会话没放开符号链接权限，CLI 拿到错误就中止，出不了 APK。

### 解决办法（任选其一，做完验证一次即可）

**办法 A：先重启 / 注销重登（最快，先试这个）**

开发者模式注册表 `AllowDevelopmentWithoutDevLicense` 已是 `1`，但特权是在登录时写进令牌的；若开关是后开的，需要注销或重启一次才生效。重启后新开终端：

```powershell
whoami /priv | Select-String SymbolicLink
```

能看到 `SeCreateSymbolicLinkPrivilege`（Enabled 或 Disabled 都算生效）即修复，再跑打包脚本。

**办法 B：用管理员终端打包（临时验证用）**

管理员令牌默认自带创建符号链接特权。右键开始菜单 →「终端(管理员) / Windows PowerShell(管理员)」，`cd` 到 `jc-shell-community` 后执行：

```powershell
npm run tauri:android:debug
```

若管理员终端能出包，即可确认根因就是特权；日常仍建议用办法 C 持久放开。

**办法 C：给当前用户持久授予符号链接特权（一劳永逸，普通终端也能打包）**

1. `Win+R` 输入 `secpol.msc` 回车（本地安全策略）；
2. 依次展开：**本地策略 → 用户权限分配 → 创建符号链接**；
3. 双击该项，加入当前用户（或 `Users` 组）；
4. **注销并重新登录**（或重启）使特权进入令牌。

验证：

```powershell
whoami /priv | Select-String SymbolicLink
```

### 验证出包

特权生效后，最快链路：

```powershell
npm run tauri:android:debug
```

产物：`src-tauri/gen/android/app/build/outputs/apk/arm64/debug/`。

> 若历史遗留的坏链接导致再次报 clobber 错误，先删除 `src-tauri/gen/android/app/src/main/jniLibs/arm64-v8a/libjc_shell_lib.so` 再打包（CLI 会重新挂接）。

## 七、常见问题

- **改了 Kotlin / Rust 没生效？** 确认跑的是 `dev` 或 `debug/test` 包，而不是旧的 universal release 包；增量缓存正常时改动会重新编译对应 `.so`。
- **debug 包装不上？** 先卸载旧包（签名/版本不一致时 Android 会拒绝覆盖安装），再装新包。
- **想在测试包里保留 LTO？** 把 `android-fast-env.mjs` 里 `CARGO_PROFILE_RELEASE_LTO` 改成 `"thin"`（薄 LTO，比 `true` 快、比 `off` 略稳）。
