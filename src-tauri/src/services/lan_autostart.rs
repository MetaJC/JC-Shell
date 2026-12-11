#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(target_os = "linux")]
pub fn ensure_linux_lan_host() -> Result<(), String> {
    use std::process::Command;

    if std::env::var_os("APPIMAGE").is_some() { return Ok(()); }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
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

#[cfg(target_os = "linux")]
fn systemd_argument(path: &Path) -> String {
    let escaped = path.to_string_lossy().replace('%', "%%").replace('\\', "\\\\").replace('"', "\\\"");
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
    let status = Command::new(helper)
        .arg("--install")
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("安装 LaunchAgent 失败: {status}"))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_macos_lan_host() -> Result<(), String> { Ok(()) }
