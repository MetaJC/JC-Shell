#[cfg(any(target_os = "linux", test))]
use std::path::Path;

/// 在注册 Tauri 单实例插件之前切换到随包发布的独立收件进程。
/// AppImage 必须从外层文件启动，挂载完成后才能解析本次运行的资源路径。
#[cfg(target_os = "linux")]
pub fn exec_linux_lan_host(package: &tauri::PackageInfo) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let resources = tauri::utils::platform::resource_dir(package, &tauri::Env::default())
        .map_err(|error| error.to_string())?;
    let helper = resources.join("binaries").join("jc-lan-service");
    if !helper.is_file() {
        return Err(format!("未找到 Linux 独立接收器 {}", helper.display()));
    }
    // exec 成功后当前进程映像已被替换，systemd 继续管理同一 PID。
    let error = std::process::Command::new(&helper).exec();
    Err(format!("启动 {} 失败: {error}", helper.display()))
}

#[cfg(target_os = "linux")]
pub fn ensure_linux_lan_host() -> Result<(), String> {
    use std::process::Command;

    // In AppImage mode current_exe points inside the temporary mount. Keep the
    // outer image path so the user service can launch after the UI process exits.
    let executable = match std::env::var_os("APPIMAGE") {
        Some(path) => std::path::PathBuf::from(path),
        None => std::env::current_exe().map_err(|error| error.to_string())?,
    };
    if !executable.is_file() {
        return Err(format!("JC Shell executable not found: {}", executable.display()));
    }
    let config = dirs::config_dir().ok_or("Linux user configuration directory unavailable")?;
    let unit_dir = config.join("systemd").join("user");
    std::fs::create_dir_all(&unit_dir).map_err(|error| error.to_string())?;
    let unit = unit_dir.join("jc-shell-lan.service");
    let contents = format!(
        "[Unit]\nDescription=JC Shell LAN receiver\nAfter=network-online.target\n\n[Service]\nType=simple\nExecStart={} --lan-host\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
        systemd_argument(&executable)
    );
    std::fs::write(unit, contents).map_err(|error| error.to_string())?;

    let reload = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()
        .map_err(|error| error.to_string())?;
    if !reload.success() { return Err("systemd user daemon-reload failed".into()); }

    let enable = Command::new("systemctl")
        .args(["--user", "enable", "--now", "jc-shell-lan.service"])
        .status()
        .map_err(|error| error.to_string())?;
    if !enable.success() { return Err("systemd user service activation failed".into()); }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_lan_host() -> Result<(), String> { Ok(()) }

#[cfg(any(target_os = "linux", test))]
fn systemd_argument(path: &Path) -> String {
    let escaped = path.to_string_lossy()
        .replace('%', "%%")
        .replace('$', "$$")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(target_os = "macos")]
pub fn ensure_macos_lan_host() -> Result<(), String> {
    use std::path::Path;
    use std::process::Command;

    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let contents = executable
        .parent()
        .and_then(Path::parent)
        .ok_or("无法定位 macOS App 目录")?;
    let binaries = contents.join("Resources").join("binaries");
    // 新布局：服务是 agent .app（有 bundle id，才能用系统通知中心弹横幅）
    let bundled = binaries
        .join("JC Shell 后台接收.app")
        .join("Contents")
        .join("MacOS")
        .join("jc-lan-service");
    // 旧布局：裸二进制（老安装包遗留），仅作回退
    let bare = binaries.join("jc-lan-service");
    let helper = if bundled.exists() { bundled } else { bare };
    if !helper.exists() {
        return Err(format!("后台接收程序不存在: {}", helper.display()));
    }
    let output = Command::new(&helper)
        .arg("--install")
        .output()
        .map_err(|error| format!("启动 {} 失败: {error}", helper.display()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("安装 LaunchAgent 失败 ({}): {}", output.status,
            String::from_utf8_lossy(&output.stderr).trim()))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_macos_lan_host() -> Result<(), String> { Ok(()) }

/// Windows 用户会话通知器自愈：
/// - 确保登录自启项存在且指向当前安装目录的通知器（防止优化软件清理或旧版本漏写）；
/// - 立即拉起一个实例（通知器内部有命名互斥锁去重，重复启动会自动退出）。
#[cfg(target_os = "windows")]
pub fn ensure_windows_lan_notifier() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let helper = exe.parent()
        .map(|dir| dir.join("binaries").join("jc-lan-service.exe"))
        .ok_or_else(|| "无法定位通知器目录".to_string())?;
    if !helper.is_file() { return Ok(()); }

    let helper_str = helper.to_string_lossy().to_string();
    let run_value = format!("\"{}\" --notifier", helper_str);
    let _ = Command::new("reg.exe")
        .args([
            "add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v", "JCShellLanNotifier", "/t", "REG_SZ", "/d", &run_value, "/f",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    Command::new(&helper)
        .arg("--notifier")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("启动用户通知器失败: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn ensure_windows_lan_notifier() -> Result<(), String> { Ok(()) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_escapes_appimage_paths() {
        assert_eq!(
            systemd_argument(Path::new("/data/JC Shell $HOME %i \"test\"\n.AppImage")),
            "\"/data/JC Shell $$HOME %%i \\\"test\\\"\\n.AppImage\""
        );
    }
}
