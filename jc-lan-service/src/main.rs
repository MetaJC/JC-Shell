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

// 用户会话里的 --notifier 由 HKCU Run / 安装 hook 启动；console 子系统会弹黑窗口。
// 整个程序无 UI，切到 windows 子系统后前台完全无窗口，服务模式同样不受影响。
#![cfg_attr(windows, windows_subsystem = "windows")]

//! JC Shell 文件接收服务（V2 离线收发）
//!
//! 纯 Rust 无 UI 进程，作为 Windows 服务以 SYSTEM 运行于 Session 0，
//! 复用 GUI 的局域网内核（UDP 47777 发现 + TCP 47778 收发 + SQLite 持久化），
//! 保证用户未登录 JC Shell、甚至未登录 Windows 时也能接收文件并落盘。
//! 作者：JC

use std::sync::Arc;

use jc_shell_lib::services::lan_transfer::{LanEventSink, LanService};

/// 服务专用事件出口。
/// - emit：事件写入日志（服务无前端；前端重新打开时从 SQLite 恢复）
/// - db_pool：共享 DB（SYSTEM 与用户 GUI 都能读写）
/// - notify：写通知请求到共享 DB，由用户会话通知器轮询弹 toast
struct ServiceEventSink;

impl LanEventSink for ServiceEventSink {
    fn emit(&self, event: &str, _payload: serde_json::Value) {
        tracing::debug!("[lan-service] event={event}");
    }

    /// 常驻服务本身不是 GUI：心跳上报 appRunning=false，
    /// 对端据此把本机灰显（设备仍在线可收文件）。
    fn app_running(&self) -> bool { false }

    fn queues_text_notifications(&self) -> bool { true }

    fn db_pool(&self) -> Option<sqlx::SqlitePool> {
        jc_shell_lib::commands::lan_transfer_cmd::shared_lan_pool().cloned()
    }

    fn notify(&self, title: String, body: String, deep_link: String) {
        tracing::debug!("[lan-service] 收到通知请求");
        let Some(pool) = self.db_pool() else { return };
        let session_key = deep_link
            .split('?')
            .nth(1)
            .unwrap_or_default()
            .split('&')
            .find_map(|pair| pair.strip_prefix("open="))
            .unwrap_or_default()
            .to_string();
        tokio::spawn(async move {
            use jc_shell_lib::repositories::lan_repo::LanRepository;
            let repo = LanRepository::new(&pool);
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if let Err(e) = repo.enqueue_notification(&title, &body, &deep_link, &session_key, ts).await {
                tracing::warn!("[lan-service] 写入通知队列失败: {e}");
            }
        });
    }
}

/// 启动互传内核（初始化共享 DB + 启动服务）
async fn run_lan_core() -> Result<LanService, Box<dyn std::error::Error>> {
    jc_shell_lib::commands::lan_transfer_cmd::init_shared_lan_pool().await?;
    let service = LanService::get_or_init_with_sink(Arc::new(ServiceEventSink));
    let info = service.start().await?;
    tracing::info!(
        "[lan-service] 互传服务已启动: {} ({}:{})",
        info.name, info.ip, info.port
    );
    Ok(service)
}

#[cfg(windows)]
fn ensure_single_notifier() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    // 句柄存入全局 OnceLock 保持整个进程生命周期内有效，不手动关闭。
    static HANDLE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let name: Vec<u16> = "Local\\JCShellLanNotifier".encode_utf16().chain(std::iter::once(0)).collect();
    let raw = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if raw.is_null() { return true; }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(raw) };
        return false;
    }
    let _ = HANDLE.set(raw as usize);
    true
}

/// 仅当主窗口确实位于前台（用户正在操作 JC Shell 窗口）时才抑制横幅；
/// 托盘、最小化、隐藏后台进程都不算前台，且这里只按前台窗口所属进程判断，绝不因互斥锁存在而丢弃通知。
#[cfg(windows)]
fn gui_window_is_foreground() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
    };

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || IsIconic(hwnd) != 0 { return false; }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() { return false; }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() { return false; }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 || len == 0 { return false; }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        path.ends_with("\\jc-shell.exe")
    }
}

/// 判断 GUI 主程序进程（jc-shell.exe）是否正在运行（含托盘/后台运行）。
/// 本通知器自身可执行文件名为 jc-lan-service.exe，不会被误判为主程序。
#[cfg(windows)]
fn gui_main_process_running() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || (snap as isize) == -1 {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("jc-shell.exe") {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

/// 用户会话通知器角色：轮询共享 DB 的 lan_notify 队列，弹系统 toast。
/// Windows 由 HKCU Run / 安装 hook 启动；macOS 由 LaunchAgent 与接收内核同进程运行。
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
async fn run_notifier() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    if !ensure_single_notifier() {
        tracing::info!("[notifier] 已有通知器实例在运行，本实例退出");
        return Ok(());
    }
    jc_shell_lib::commands::lan_transfer_cmd::init_shared_lan_pool().await?;
    let pool = jc_shell_lib::commands::lan_transfer_cmd::shared_lan_pool()
        .ok_or("共享 DB 未初始化")?
        .clone();
    tracing::info!("[notifier] 用户会话通知器已启动");
    let mut fail_counts = std::collections::HashMap::<i64, u8>::new();
    loop {
        use jc_shell_lib::repositories::lan_repo::LanRepository;
        let repo = LanRepository::new(&pool);
        let notify_when_running = jc_shell_lib::services::lan_notify_pref::get_in_running();
        #[cfg(not(windows))]
        let _ = notify_when_running;
        match repo.list_pending_notifications().await {
            Ok(items) => {
                #[cfg(windows)]
                let gui_foreground = gui_window_is_foreground();
                #[cfg(not(windows))]
                let gui_foreground = false;
                #[cfg(windows)]
                let gui_running = gui_main_process_running();
                for (id, title, body, deep_link, _session) in items {
                    match repo.claim_notification(id).await {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(error) => {
                            tracing::warn!("[notifier] 领取通知 {id} 失败: {error}");
                            continue;
                        }
                    }
                    if gui_foreground {
                        tracing::debug!("[notifier] 主窗口正在前台，由界面内消息承接 {id}");
                        continue;
                    }
                    // 「在软件运行时开启通知」关闭时，仅在主程序进程未运行（关机未开/已退出）时弹系统通知；
                    // 主程序处于托盘/后台运行时不再弹窗打扰。开启后则只要不在前台即通知。
                    #[cfg(windows)]
                    if !notify_when_running && gui_running {
                        tracing::debug!("[notifier] 在软件运行时通知已关闭且主程序正在运行，跳过系统通知 {id}");
                        continue;
                    }
                    match show_toast(&title, &body, &deep_link) {
                        Ok(()) => {
                            fail_counts.remove(&id);
                            tracing::info!("[notifier] 已提交系统通知 {id}");
                        }
                        Err(e) => {
                            let tries = fail_counts.entry(id).or_insert(0);
                            *tries = tries.saturating_add(1);
                            if *tries >= 5 {
                                tracing::warn!("[notifier] 通知 {id} 连续 {tries} 次失败，放弃重试避免死循环");
                                continue;
                            }
                            if let Err(error) = repo.release_notification(id).await {
                                tracing::warn!("[notifier] 退回通知 {id} 失败: {error}");
                            }
                            tracing::warn!("[notifier] 弹通知失败: {e}");
                        }
                    }
                }
            }
            Err(e) => tracing::warn!("[notifier] 读取通知队列失败: {e}"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

#[cfg(any(windows, test))]
fn build_toast_xml(title: &str, body: &str, deep_link: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;");
    let launch = if deep_link.trim().is_empty() { String::new() } else { format!(" launch='{}'", esc(deep_link)) };
    let query_value = |key: &str| -> Option<&str> {
        deep_link.split('?').nth(1)?.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name == key).then_some(value)
        })
    };
    let download_action = query_value("transfer").map(|transfer_id| {
        let open = query_value("open").unwrap_or_default();
        let download_link = format!("jc-shell://transfer?download={transfer_id}&open={open}");
        format!(
            "<action content='下载文件' activationType='protocol' arguments='{}'/>",
            esc(&download_link)
        )
    }).unwrap_or_default();
    let actions = if deep_link.trim().is_empty() { String::new() } else {
        format!(
            "<actions><action content='打开互传' activationType='protocol' arguments='{}'/>{}</actions>",
            esc(deep_link),
            download_action
        )
    };
    format!(
        "<toast{launch} duration='Long'><visual><binding template='ToastGeneric'>\
         <text>{}</text><text>{}</text></binding></visual>{actions}\
         <audio src='ms-winsoundevent:Notification.Default'/></toast>",
        esc(title), esc(body), launch = launch, actions = actions
    )
}

/// 用 PowerShell 调用 WinRT ToastNotification API 弹通知（零 Rust 依赖）。
#[cfg(windows)]
fn show_toast(title: &str, body: &str, deep_link: &str) -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Command;
    let xml = build_toast_xml(title, body, deep_link);
    // 直接构造 WinRT XmlDocument 并 LoadXml：不能走 .NET XmlDocument，
    // 也不能用 GetTemplateContent(ToastText02)（模板法无法携带 action）。
    // AUMID 必须与 Tauri identifier 一致；自定义名称没有开始菜单快捷方式，Toast 会创建失败。
    // XML 属性用单引号，放进 PowerShell 单引号字符串时把单引号翻倍。
    let ps_xml = xml.replace('\'', "''");
    // 开发构建与主程序同目录；正式安装版主程序在 binaries 的上一级。
    let exe = std::env::current_exe()?;
    let sibling_exe = exe.with_file_name("jc-shell.exe");
    let shell_exe = if sibling_exe.is_file() {
        sibling_exe
    } else {
        exe.parent()
            .and_then(|dir| dir.parent())
            .map(|dir| dir.join("jc-shell.exe"))
            .unwrap_or(sibling_exe)
    };
    if !shell_exe.is_file() {
        return Err(format!("找不到 JC Shell 主程序: {}", shell_exe.display()).into());
    }
    let shell_path = shell_exe.to_string_lossy().replace('\'', "''");
    let icon_uri = format!("file:///{}", shell_exe.to_string_lossy().replace('\\', "/").replace(' ', "%20"))
        .replace('\'', "''");
    // 每次弹出前恢复正式协议，避免开发构建把 HKCU 指向 debug EXE。
    let ps = format!(
        "$ErrorActionPreference='Stop'; \
         $protocol='HKCU:\\Software\\Classes\\jc-shell'; \
         New-Item -Force -Path $protocol | Out-Null; \
         New-ItemProperty -Path $protocol -Name 'URL Protocol' -Value '' -PropertyType String -Force | Out-Null; \
         New-Item -Force -Path \"$protocol\\DefaultIcon\" | Out-Null; \
         New-ItemProperty -Path \"$protocol\\DefaultIcon\" -Name '(default)' -Value ('{shell},0') -PropertyType String -Force | Out-Null; \
         New-Item -Force -Path \"$protocol\\shell\\open\\command\" | Out-Null; \
         New-ItemProperty -Path \"$protocol\\shell\\open\\command\" -Name '(default)' -Value ('\"{shell}\" \"%1\"') -PropertyType String -Force | Out-Null; \
         $aumid='HKCU:\\Software\\Classes\\AppUserModelId\\cc.openjc.jcshell'; \
         New-Item -Force -Path $aumid | Out-Null; \
         New-ItemProperty -Path $aumid -Name DisplayName -Value 'JC Shell' -PropertyType String -Force | Out-Null; \
         New-ItemProperty -Path $aumid -Name IconUri -Value '{icon}' -PropertyType String -Force | Out-Null; \
         [void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]; \
         [void][Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom,ContentType=WindowsRuntime]; \
         $x=New-Object Windows.Data.Xml.Dom.XmlDocument; \
         $x.LoadXml('{xml}'); \
         $n=[Windows.UI.Notifications.ToastNotification]::new($x); \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('cc.openjc.jcshell').Show($n);",
        xml = ps_xml,
        icon = icon_uri,
        shell = shell_path,
    );
    // 写临时 ps1（UTF-8 BOM 兼容 PowerShell 5.1 中文）
    let path = std::env::temp_dir().join(format!("jc-toast-{}.ps1", std::process::id()));
    let mut content = Vec::new();
    content.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    content.extend_from_slice(ps.as_bytes());
    std::fs::write(&path, content)?;
    let mut command = Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let status = command.status()?;
    let _ = std::fs::remove_file(&path);
    if status.success() { Ok(()) } else { Err("PowerShell toast 执行失败".into()) }
}

#[cfg(target_os = "macos")]
fn show_toast(title: &str, body: &str, _deep_link: &str) -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Command;

    // 消息作为独立参数，保留引号、换行和其他用户输入。
    let script = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
    let status = Command::new("/usr/bin/osascript")
        .args(["-e", script, "--", title, body])
        .status()?;
    if status.success() { Ok(()) } else { Err("osascript 通知执行失败".into()) }
}

#[cfg(target_os = "linux")]
fn show_toast(title: &str, body: &str, _deep_link: &str) -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Command;

    let status = Command::new("notify-send")
        .arg("--")
        .arg(title)
        .arg(body)
        .status()?;
    if status.success() { Ok(()) } else { Err("notify-send 通知执行失败".into()) }
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(target_os = "macos", test))]
const MACOS_APP_BUNDLE_ID: &str = "cc.openjc.jcshell";

#[cfg(any(target_os = "macos", test))]
fn build_macos_launch_agent_plist(executable: &str, revision: &str, stdout: &str, stderr: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>cc.openjc.jcshell.lan</string>\n\
         <key>AssociatedBundleIdentifiers</key><array><string>{}</string></array>\n\
         <key>ProgramArguments</key><array><string>{}</string></array>\n\
         <key>EnvironmentVariables</key><dict><key>JC_LAN_HELPER_REVISION</key><string>{}</string></dict>\n\
         <key>RunAtLoad</key><true/>\n\
         <key>KeepAlive</key><true/>\n\
         <key>ProcessType</key><string>Background</string>\n\
         <key>StandardOutPath</key><string>{}</string>\n\
         <key>StandardErrorPath</key><string>{}</string>\n\
         </dict></plist>\n",
        MACOS_APP_BUNDLE_ID,
        xml_escape(executable),
        xml_escape(revision),
        xml_escape(stdout),
        xml_escape(stderr),
    )
}

#[cfg(any(target_os = "macos", test))]
fn macos_ready_port(launchctl_status: &str, ready: &str) -> Option<u16> {
    // 避免旧进程遗留的状态文件或同机 GUI 的监听端口被误认为本次启动成功。
    let pid = launchctl_status.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "pid").then_some(value.trim())
    })?;
    let (ready_pid, port) = ready.trim().split_once(' ')?;
    if pid != ready_pid || pid.parse::<u32>().ok()? == 0 {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port > 0)
}

#[cfg(target_os = "macos")]
fn macos_service_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(dirs::config_dir().ok_or("无法获取用户配置目录")?.join("JC Shell"))
}

#[cfg(target_os = "macos")]
fn wait_for_launch_agent(target: &str, dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(ready) = std::fs::read_to_string(dir.join("lan-service.ready")) {
            let status = std::process::Command::new("/bin/launchctl")
                .args(["print", target]).output()?;
            if let Some(port) = macos_ready_port(&String::from_utf8_lossy(&status.stdout), &ready) {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("LaunchAgent 已注册，接收器尚未就绪，请查看 {}/lan-service.error.log", dir.display()).into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "macos")]
fn launch_agent_plist() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let home = dirs::home_dir().ok_or("无法获取用户主目录")?;
    Ok(home.join("Library").join("LaunchAgents").join("cc.openjc.jcshell.lan.plist"))
}

#[cfg(target_os = "macos")]
fn install_launch_agent() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let exe = std::env::current_exe()?;
    let uid_output = Command::new("/usr/bin/id").arg("-u").output()?;
    if !uid_output.status.success() {
        return Err("获取当前用户 UID 失败".into());
    }
    let uid = String::from_utf8_lossy(&uid_output.stdout).trim().to_string();
    let plist = launch_agent_plist()?;
    if let Some(parent) = plist.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log_dir = macos_service_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    let stdout = log_dir.join("lan-service.log");
    let stderr = log_dir.join("lan-service.error.log");
    let label = "cc.openjc.jcshell.lan";
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{label}");
    // 同路径覆盖安装也须更新内存中的旧进程。普通重开 GUI 时保留正在传输的连接。
    let metadata = std::fs::metadata(&exe)?;
    let updated = metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    let revision = format!("{}-{}", metadata.len(), updated.as_nanos());
    let contents = build_macos_launch_agent_plist(
        &exe.to_string_lossy(),
        &revision,
        &stdout.to_string_lossy(),
        &stderr.to_string_lossy(),
    );
    let unchanged = std::fs::read_to_string(&plist).ok().as_ref() == Some(&contents);
    let loaded = Command::new("/bin/launchctl")
        .args(["print", &target]).output()?.status.success();
    if loaded && unchanged {
        return wait_for_launch_agent(&target, &log_dir);
    }
    if loaded {
        let result = Command::new("/bin/launchctl").args(["bootout", &target]).output()?;
        if !result.status.success() {
            return Err(format!("launchctl bootout 失败: {}", String::from_utf8_lossy(&result.stderr)).into());
        }
    }
    if !unchanged {
        let staging = plist.with_extension("plist.tmp");
        std::fs::write(&staging, contents)?;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o644))?;
        std::fs::rename(staging, &plist)?;
    }
    let _ = std::fs::remove_file(log_dir.join("lan-service.ready"));
    let result = Command::new("/bin/launchctl")
        .arg("bootstrap")
        .arg(&domain)
        .arg(&plist)
        .output()?;
    if !result.status.success() {
        return Err(format!("launchctl bootstrap 失败: {}", String::from_utf8_lossy(&result.stderr)).into());
    }
    wait_for_launch_agent(&target, &log_dir)
}

#[cfg(target_os = "macos")]
fn uninstall_launch_agent() -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Command;

    let uid_output = Command::new("/usr/bin/id").arg("-u").output()?;
    if !uid_output.status.success() {
        return Err("获取当前用户 UID 失败".into());
    }
    let uid = String::from_utf8_lossy(&uid_output.stdout).trim().to_string();
    let label = "cc.openjc.jcshell.lan";
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &format!("gui/{uid}/{label}")])
        .status();
    let plist = launch_agent_plist()?;
    if plist.exists() {
        std::fs::remove_file(plist)?;
    }
    let _ = std::fs::remove_file(macos_service_dir()?.join("lan-service.ready"));
    Ok(())
}

#[cfg(not(windows))]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "jc_lan_service=info,warn".into()))
        .with_ansi(false)
        .init();
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--notifier") => {
            run_notifier().await?;
        }
        Some("--install") => {
            #[cfg(target_os = "macos")]
            install_launch_agent()?;
        }
        Some("--uninstall") => {
            #[cfg(target_os = "macos")]
            uninstall_launch_agent()?;
        }
        _ => {
            let service = run_lan_core().await?;
            #[cfg(target_os = "macos")]
            if std::env::var_os("JC_LAN_HELPER_REVISION").is_some() {
                let ready = format!("{} {}\n", std::process::id(), service.info().port);
                if let Err(error) = std::fs::write(macos_service_dir()?.join("lan-service.ready"), ready) {
                    eprintln!("[jc-lan-service] 无法记录监听端口: {error}");
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                let notifier = tokio::spawn(async move {
                    loop {
                        if let Err(error) = run_notifier().await {
                            tracing::warn!("[jc-lan-service] 通知器退出，5 秒后重试: {error}");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                });
                tokio::signal::ctrl_c().await?;
                notifier.abort();
                service.stop();
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                tokio::signal::ctrl_c().await?;
                service.stop();
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::error::Error as _;
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_service::{
        define_windows_service,
        service::{
            ServiceAccess, ServiceControl,
            ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
            ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
        service_manager::{ServiceManager, ServiceManagerAccess},
    };

    pub static SERVICE_STOPPED: AtomicBool = AtomicBool::new(false);
    const SERVICE_NAME: &str = "JCShellFileReceiver";

    define_windows_service!(ffi_service_main, service_main);

    pub fn main_entry() {
        let args: Vec<OsString> = std::env::args_os().collect();
        if args.len() > 1 {
            match args[1].to_string_lossy().as_ref() {
                "--install" => {
                    install_service().expect("安装服务失败（请以管理员身份运行）");
                    return;
                }
                "--uninstall" => {
                    uninstall_service().expect("卸载服务失败（请以管理员身份运行）");
                    return;
                }
                "--notifier" => {
                    let _ = tracing_subscriber::fmt()
                        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
                        .try_init();
                    let rt = tokio::runtime::Runtime::new().expect("创建 tokio runtime 失败");
                    if let Err(e) = rt.block_on(run_notifier()) {
                        eprintln!("[jc-lan-service] 通知器退出: {e}");
                    }
                    return;
                }
                _ => {}
            }
        }
        if let Err(e) = service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
            eprintln!("[jc-lan-service] 未作为服务运行，直接前台模式: {e}");
            // 非服务上下文（调试）：直接跑内核
            let _ = tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
                .try_init();
            let rt = tokio::runtime::Runtime::new().expect("创建 tokio runtime 失败");
            match rt.block_on(run_lan_core()) {
                Ok(_service) => {
                    eprintln!("[jc-lan-service] 前台模式运行中，按 Ctrl+C 退出");
                    let _ = rt.block_on(tokio::signal::ctrl_c());
                }
                Err(err) => {
                    eprintln!("[jc-lan-service] 运行失败: {err:?}");
                    let mut src: Option<&(dyn std::error::Error + 'static)> = err.source();
                    while let Some(s) = src {
                        eprintln!("  caused by: {s}");
                        src = s.source();
                    }
                }
            }
        }
    }

    fn service_main(_arguments: Vec<OsString>) {
        let handler = |control: ServiceControl| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                SERVICE_STOPPED.store(true, Ordering::SeqCst);
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let status_handle = service_control_handler::register(SERVICE_NAME, handler)
            .expect("注册服务控制处理器失败");
        status_handle
            .set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::StartPending,
                controls_accepted: ServiceControlAccept::empty(),
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 1,
                wait_hint: std::time::Duration::from_secs(30),
                process_id: None,
            })
            .expect("设置服务启动状态失败");
        let rt = tokio::runtime::Runtime::new().expect("创建 tokio runtime 失败");
        let service = match rt.block_on(run_lan_core()) {
            Ok(service) => service,
            Err(error) => {
                tracing::error!("[lan-service] 启动失败: {error}");
                let _ = status_handle.set_service_status(ServiceStatus {
                    service_type: ServiceType::OWN_PROCESS,
                    current_state: ServiceState::Stopped,
                    controls_accepted: ServiceControlAccept::empty(),
                    exit_code: ServiceExitCode::ServiceSpecific(1),
                    checkpoint: 0,
                    wait_hint: std::time::Duration::default(),
                    process_id: None,
                });
                return;
            }
        };
        status_handle
            .set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Running,
                controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: std::time::Duration::default(),
                process_id: None,
            })
            .expect("设置服务状态失败");

        // 等待停止信号
        while !SERVICE_STOPPED.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        service.stop();

        status_handle
            .set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Stopped,
                controls_accepted: ServiceControlAccept::empty(),
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: std::time::Duration::default(),
                process_id: None,
            })
            .expect("设置服务停止状态失败");
    }

    fn install_service() -> Result<(), Box<dyn std::error::Error>> {
        let manager = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )?;
        let exe = std::env::current_exe()?;
        let service_info = ServiceInfo {
            name: SERVICE_NAME.into(),
            display_name: "文件接收服务".into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe,
            launch_arguments: vec![],
            dependencies: vec![],
            account_name: None,   // LocalSystem
            account_password: None,
        };
        let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS;
        let service = match manager.open_service(SERVICE_NAME, access) {
            Ok(service) => {
                service.change_config(&service_info)?;
                service
            }
            Err(_) => manager.create_service(&service_info, access)?,
        };
        // 失败自动重启由安装器用 `sc failure JCShellFileReceiver reset= 86400 actions= restart/60000/restart/60000/restart/60000` 设置。
        let no_args: [&str; 0] = [];
        if let Err(error) = service.start(&no_args) {
            let running = service
                .query_status()
                .map(|status| status.current_state == ServiceState::Running)
                .unwrap_or(false);
            if !running {
                return Err(error.into());
            }
        }
        println!("服务「文件接收服务」已安装并启动");
        Ok(())
    }

    fn uninstall_service() -> Result<(), Box<dyn std::error::Error>> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        let service = manager.open_service(
            SERVICE_NAME,
            ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::CHANGE_CONFIG,
        )?;
        let _ = service.stop();
        service.delete()?;
        println!("服务「文件接收服务」已卸载");
        Ok(())
    }
}

#[cfg(windows)]
fn main() {
    win::main_entry();
}

#[cfg(test)]
mod tests {
    use super::{build_macos_launch_agent_plist, build_toast_xml, macos_ready_port};

    #[test]
    fn macos_launch_agent_is_associated_with_app_bundle() {
        let plist = build_macos_launch_agent_plist(
            "/Applications/JC Shell.app/Contents/Resources/binaries/jc-lan-service",
            "123456-10001",
            "/Users/test/Library/Logs/lan-service.log",
            "/Users/test/Library/Logs/lan-service.error.log",
        );

        assert!(plist.contains(
            "<key>AssociatedBundleIdentifiers</key><array><string>cc.openjc.jcshell</string></array>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(plist.contains("<key>KeepAlive</key><true/>"));
    }

    #[test]
    fn macos_launch_agent_only_reloads_changed_helper() {
        let build = |revision| build_macos_launch_agent_plist("/service", revision, "/out", "/err");
        assert_eq!(build("123-1"), build("123-1"));
        assert_ne!(build("123-1"), build("123-2"));
    }

    #[test]
    fn macos_ready_port_requires_current_launch_agent_pid() {
        let running = "gui/501/cc.openjc.jcshell.lan = {\n\tstate = running\n\tpid = 527\n}";
        assert_eq!(macos_ready_port(running, "527 47778\n"), Some(47778));
        assert_eq!(macos_ready_port(running, "526 47778"), None);
        assert_eq!(macos_ready_port(running, "527 0"), None);
        assert_eq!(macos_ready_port(running, "527 65536"), None);
        assert_eq!(macos_ready_port("state = waiting", "527 47778"), None);
        assert_eq!(macos_ready_port(running, ""), None);
    }

    #[test]
    fn macos_launch_agent_escapes_paths_for_xml() {
        let plist = build_macos_launch_agent_plist(
            "/Applications/JC & Shell.app/Contents/service",
            "123456-10001",
            "/Users/test/Library/Logs/lan.log",
            "/Users/test/Library/Logs/lan.error.log",
        );

        assert!(plist.contains("JC &amp; Shell.app"));
        assert!(!plist.contains("JC & Shell.app"));
    }

    #[test]
    fn text_toast_has_no_download_action() {
        let xml = build_toast_xml("设备发来消息", "你好", "jc-shell://transfer?open=peer-1");
        assert!(xml.contains("content='打开互传'"));
        assert!(xml.contains("arguments='jc-shell://transfer?open=peer-1'"));
        assert!(!xml.contains("下载文件"));
    }

    #[test]
    fn file_toast_escapes_download_uri_separator() {
        let xml = build_toast_xml(
            "MIX 2 发来文件",
            "照片.jpg 已保存",
            "jc-shell://transfer?open=install%2B1&transfer=file-1",
        );
        assert!(xml.contains(
            "arguments='jc-shell://transfer?download=file-1&amp;open=install%2B1'"
        ));
        assert!(!xml.contains("&open=install%2B1'"));
        assert!(xml.contains("arguments='jc-shell://transfer?open=install%2B1&amp;transfer=file-1'"));
    }

    #[test]
    fn toast_text_escapes_xml_characters() {
        let xml = build_toast_xml("A & <B>", "文件 \"a'b.jpg\"", "");
        assert!(xml.contains("<text>A &amp; &lt;B&gt;</text>"));
        assert!(xml.contains("<text>文件 &quot;a&apos;b.jpg&quot;</text>"));
        assert!(!xml.contains("<actions>"));
    }
}
