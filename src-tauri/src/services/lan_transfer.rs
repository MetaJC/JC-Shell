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

//! 局域网互传服务（社区版功能，Pro 通过源码依赖自动继承）
//!
//! 组成：
//!   1) UDP 广播心跳：同一局域网内的 JC Shell 互相发现（端口 LAN_DISCOVERY_PORT）。
//!   2) 本机 HTTP 文件服务：发送端直连对端推流，Android 入站不可用时可主动向发送端取文件。
//!   3) 传输记录 + 事件：offer 先到先提示（微信式），进度用事件推送，文件后台续传。
//!
//! 设计约束（见 docs/community/跨平台打包.md 的 CSP 说明）：
//!   前端 JS 不能直连 http://192.168.*（CSP 只放行 localhost/https），
//!   因此所有网络动作都封装在 Rust 命令里，前端只 invoke + listen 事件。
//!
//! 作者：JC

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use rand::Rng;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;

use crate::common::{AppError, AppResult};

#[cfg(target_os = "android")]
pub(super) static ANDROID_APP_RUNNING: AtomicBool = AtomicBool::new(true);
/// Activity 是否在前台（onResume/onPause 经 JNI 上报）。保活启停判定的输入之一；
/// 与 ANDROID_APP_RUNNING（进程级，供心跳上报）语义不同，不可混用。
#[cfg(target_os = "android")]
static ANDROID_APP_FOREGROUND: AtomicBool = AtomicBool::new(true);
/// 用户设置「切到后台后保持互传连接」（前端 lan_keepalive_config 下发）。
#[cfg(mobile)]
static KEEPALIVE_BG_ENABLED: AtomicBool = AtomicBool::new(true);
#[cfg(target_os = "android")]
static MOBILE_INSTALLATION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// 心跳上报的平台名覆盖（鸿蒙兼容层识别为 HarmonyOS 时由原生侧注入）。
/// 只影响展示，不参与 stable_device_id 计算，避免设备身份漂移。
#[cfg(target_os = "android")]
static MOBILE_PLATFORM_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[path = "lan_transfer_pull.rs"]
mod pull;

/// UDP 发现端口（所有端点统一；发送用独立随机端口，监听用此端口）
const LAN_DISCOVERY_PORT: u16 = 47777;
/// HTTP 文件服务固定端口。移动端 App 会被系统反复回收重启，若用随机端口，
/// 重启后端口变化而 PC 端心跳缓存的仍是旧端口 → Connection refused (os 10061)。
/// 不同设备 IP 不同，固定端口不会冲突；仅当本机该端口被占用（同机多实例/模拟器）
/// 才退化为系统随机端口。改端口需两端同步升级。
const LAN_HTTP_PORT: u16 = 47778;
/// Android 原生离线接收器端口：主进程未运行时由前台服务独立监听。
const ANDROID_NATIVE_HTTP_PORT: u16 = 47779;
/// 心跳间隔 / 设备超时：移动端后台节流更严重，用更短的心跳 + 更长的超时容忍。
/// 桌面端 2s/15s；移动端 1.5s/40s（后台被节流时仍能维持发现，不会一切后台就掉线）。
const fn heartbeat_interval() -> Duration {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        Duration::from_millis(1500)
    } else {
        Duration::from_secs(2)
    }
}
fn peer_device_ttl_millis(platform: &str) -> u64 {
    if platform.eq_ignore_ascii_case("android")
        || platform.eq_ignore_ascii_case("ios")
        || platform.eq_ignore_ascii_case("harmonyos")
    {
        40_000
    } else {
        15_000
    }
}
/// 分片大小：配合 keep-alive，单连接连续发送；2MB 可显著降低高 RTT WiFi 下的往返开销。
/// v2/v3 接收端都按 offset/append 处理字节流，改变块大小不影响协议兼容性。
const CHUNK_SIZE: usize = 2 * 1024 * 1024;
const MAX_HTTP_BODY_SIZE: usize = CHUNK_SIZE;
const MAX_HTTP_CONNECTIONS: usize = 16;
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// 传输记录保留上限
const MAX_TRANSFERS: usize = 100;

fn supports_mobile_pull(platform: &str, advertised: bool) -> bool {
    advertised && (platform.eq_ignore_ascii_case("android") || platform.eq_ignore_ascii_case("harmonyos"))
}

fn supports_heartbeat_version(version: u8) -> bool {
    matches!(version, 1 | 2 | 3 | 4 | 5)
}

fn is_safe_transfer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn chunk_fits_transfer(size: u64, received: u64, offset: u64, len: usize, resumable: bool) -> bool {
    if resumable && offset > received {
        return false;
    }
    let start = if resumable { offset } else { received };
    let Some(end) = start.checked_add(len as u64) else {
        return false;
    };
    end <= size && (!resumable || offset == received || end == received)
}

fn resumable_offer_offset(version: u8, requested: u64, size: u64, part_len: Option<u64>) -> u64 {
    if version < 3 || requested == 0 {
        return 0;
    }
    part_len
        .filter(|len| *len >= requested && *len <= size)
        .unwrap_or(0)
}

fn received_file_is_complete(expected: u64, received: u64, actual: u64) -> bool {
    received == expected && actual == expected
}

/// 传输测速埋点（仅用于日志定位瓶颈，不参与协议与持久化）。
/// `disk`：发送端为读盘耗时，接收端为写盘耗时；`net`：网络往返耗时。
#[derive(Default, Clone, Copy)]
struct PerfSample {
    start: Option<Instant>,
    bytes: u64,
    disk: Duration,
    net: Duration,
    chunks: u32,
}

/// 把一行测速汇总追加到数据目录下的诊断日志文件（release 无控制台时读取此文件）。
fn append_perf_log(line: &str) {
    use std::io::Write;
    let path = crate::common::paths::perf_log_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let _ = writeln!(file, "{ts} {line}");
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 { return format!("{bytes} B") }
    if bytes < 1024 * 1024 { return format!("{:.1} KB", bytes as f64 / 1024.0) }
    if bytes < 1024 * 1024 * 1024 { return format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0) }
    format!("{:.2} GB", bytes as f64 / 1024.0 / 1024.0 / 1024.0)
}

/// 极简 URL 编码（deep-link 参数）。避免引入额外依赖：只编码非安全字符。
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn random_id() -> String {
    let mut rng = rand::thread_rng();
    format!("{:016x}{:016x}", rng.gen::<u64>(), rng.gen::<u64>())
}

#[cfg(mobile)]
pub fn set_mobile_installation_id(id: String) {
    if !id.trim().is_empty() {
        let _ = MOBILE_INSTALLATION_ID.set(id);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_app_tauri_lankeepalive_LanKeepalivePlugin_setRustAppRunning(
    _env: *mut jni::sys::JNIEnv,
    _plugin: jni::sys::jobject,
    running: jni::sys::jint,
) {
    ANDROID_APP_RUNNING.store(running != 0, Ordering::SeqCst);
}

/// Activity 前后台切换（onResume=1 / onPause=0）：立即重估保活服务启停。
/// 由原生侧驱动而非 WebView JS——后者切后台即被冻结，事件不可靠。
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_app_tauri_lankeepalive_LanKeepalivePlugin_setRustAppForeground(
    _env: *mut jni::sys::JNIEnv,
    _plugin: jni::sys::jobject,
    foreground: jni::sys::jint,
) {
    ANDROID_APP_FOREGROUND.store(foreground != 0, Ordering::SeqCst);
    ANDROID_APP_RUNNING.store(foreground != 0, Ordering::SeqCst);
    if let Some(service) = LAN_SERVICE.get() {
        service.evaluate_keepalive();
    }
}

/// 供命令层生成临时文件名
pub fn random_id_public() -> String {
    random_id()
}

/// 心跳/本机信息上报的平台名：Android 上可能被原生侧覆盖为 HarmonyOS（仅展示用）。
fn advertised_platform() -> String {
    #[cfg(target_os = "android")]
    {
        if let Some(p) = MOBILE_PLATFORM_OVERRIDE.get() {
            return p.clone();
        }
    }
    platform_name().to_string()
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_app_tauri_lankeepalive_LanKeepalivePlugin_setRustPlatform(
    env: *mut jni::sys::JNIEnv,
    _plugin: jni::sys::jobject,
    value: jni::sys::jstring,
) {
    let Ok(mut env) = (unsafe { jni::JNIEnv::from_raw(env) }) else { return };
    let value = unsafe { jni::objects::JString::from_raw(value) };
    let name = env.get_string(&value).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.trim().is_empty() {
        let _ = MOBILE_PLATFORM_OVERRIDE.set(name);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_app_tauri_lankeepalive_LanKeepalivePlugin_setRustInstallationId(
    env: *mut jni::sys::JNIEnv,
    _plugin: jni::sys::jobject,
    value: jni::sys::jstring,
) {
    let Ok(mut env) = (unsafe { jni::JNIEnv::from_raw(env) }) else { return };
    let value = unsafe { jni::objects::JString::from_raw(value) };
    let id = env.get_string(&value).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if !id.trim().is_empty() {
        let _ = MOBILE_INSTALLATION_ID.set(id);
    }
}

fn hardware_installation_id() -> Option<String> {
    #[cfg(mobile)]
    {
        return MOBILE_INSTALLATION_ID.get().cloned();
    }
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;
        return RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey("SOFTWARE\\Microsoft\\Cryptography")
            .and_then(|key| key.get_value::<String, _>("MachineGuid"))
            .ok()
            .filter(|value| !value.trim().is_empty());
    }
    #[cfg(target_os = "linux")]
    {
        return ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .filter(|value| !value.trim().is_empty());
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        return text.lines().find_map(|line| {
            let value = line.split("IOPlatformUUID").nth(1)?.split('=').nth(1)?;
            Some(value.trim().trim_matches('"').to_string())
        });
    }
    #[cfg(not(any(mobile, windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// 设备 ID 基于系统安装标识，重装和换 IP 都不会生成新设备。
fn stable_device_id() -> String {
    // 已安装版本优先沿用旧 ID 文件，避免升级到硬件 ID 算法后历史会话分裂。
    #[cfg(windows)]
    {
        let path = crate::common::paths::app_data_dir().join("lan-device-id");
        if let Ok(s) = std::fs::read_to_string(&path) {
            let id = s.trim().to_string();
            if !id.is_empty() {
                return id;
            }
        }
    }
    if let Some(raw) = hardware_installation_id() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("{}:{raw}", platform_name()).as_bytes());
        return digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    }
    let path = crate::common::paths::app_data_dir().join("lan-device-id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let t = s.trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    let id = random_id();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, &id);
    id
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

/// 一次性读取全部系统属性并缓存。
/// 旧实现每个属性单独启动一次 getprop 子进程（冷启动 CPU 饱和时单次可达秒级），
/// 且发生在命令通道线程上，会把整个 IPC 队列卡住数秒——正是冷启动首点互传卡顿的根因。
#[cfg(target_os = "android")]
fn android_props() -> &'static std::collections::HashMap<String, String> {
    static PROPS: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();
    PROPS.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        if let Ok(out) = std::process::Command::new("getprop").output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                // 形如 [ro.product.model]: [Pixel 8]
                let mut parts = line.splitn(2, "]: [");
                let (Some(k), Some(v)) = (parts.next(), parts.next()) else { continue };
                let key = k.trim_start_matches('[').trim();
                let val = v.trim_end_matches(']').trim();
                if !key.is_empty() && !val.is_empty() && val != "unknown" {
                    map.insert(key.to_string(), val.to_string());
                }
            }
        }
        map
    })
}

/// 读取 Android 系统属性（设备型号 / 用户自定义设备名）
#[cfg(target_os = "android")]
fn android_prop(key: &str) -> Option<String> {
    android_props().get(key).cloned()
}

fn device_name() -> String {
    // 结果缓存：设备名运行期不变，避免任何重复的系统调用/子进程开销
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // 桌面：用计算机名
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_default();
        if !host.trim().is_empty() {
            return host;
        }
        // Android：优先用真实设备名（蓝牙名/型号），而不是固定 "JC Shell"
        #[cfg(target_os = "android")]
        {
            // ro.product.model 通常是型号（如 SM-S918N、Pixel 8）；bluetooth_name 是用户设置的设备名
            if let Some(name) = android_prop("bluetooth_name")
                .or_else(|| android_prop("ro.product.model"))
                .or_else(|| android_prop("ro.product.brand"))
            {
                return name;
            }
        }
        format!("JC Shell ({})", platform_name())
    })
    .clone()
}

/// 取本机出口 IP（UDP connect 不真正发包，仅让内核选出出口网卡）
fn detect_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

/// 枚举本机可用 IPv4 网卡地址（排除回环与 169.254 链路本地地址）。
/// 多网卡（有线 + WiFi + 虚拟机网卡）环境下，全局广播只会从默认路由网卡发出，
/// 其他网段的设备永远收不到心跳；必须逐网卡绑定发送（见 heartbeat 发送循环）。
pub(crate) fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            if iface.is_loopback() {
                continue;
            }
            if let IpAddr::V4(v4) = iface.ip() {
                if !v4.is_link_local() && !out.contains(&v4) {
                    out.push(v4);
                }
            }
        }
    }
    out
}

/// 诊断用：返回本机所有 IPv4 网卡地址的字符串列表
pub(crate) fn local_ipv4_addrs_for_diag() -> Vec<String> {
    local_ipv4_addrs().into_iter().map(|ip| ip.to_string()).collect()
}

/// 由地址与掩码长度计算子网定向广播地址（如 192.168.0.3/24 → 192.168.0.255）
fn directed_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    let prefix_len = prefix_len.min(32) as u32;
    let mask: u32 = if prefix_len == 0 { 0 } else { u32::MAX << (32 - prefix_len) };
    Ipv4Addr::from(u32::from(ip) | !mask)
}

/// 判断两 IP 是否处于本机任一网卡的同一子网（按本机掩码计算）
fn same_subnet(a: &str, b: &str) -> bool {
    let (pa, pb) = (a.parse::<Ipv4Addr>(), b.parse::<Ipv4Addr>());
    let (Ok(a), Ok(b)) = (pa, pb) else {
        return false;
    };
    if a == b {
        return true;
    }
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                let m = u32::from(v4.netmask);
                let local = u32::from(v4.ip);
                if m != 0 && (u32::from(a) & m) == (local & m) && (u32::from(b) & m) == (local & m) {
                    return true;
                }
            }
        }
    }
    false
}

/// 安全化文件名：去掉路径分隔符与 Windows 保留字符
/// 会话目录键安全化：只允许字母数字、下划线、连字符；其余替换为下划线。
/// 防止对端自报的设备 ID 含 `..` / 路径分隔符导致越界写目录。
fn safe_session_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    let mut out: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() {
        out.push_str("unknown");
    }
    out
}

pub(crate) fn safe_file_name(name: &str) -> String {
    let base = name
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    trimmed.chars().take(180).collect()
}

/// Atomically install a completed file without replacing an existing path.
fn commit_incoming_file(temp: &std::path::Path, dir: &std::path::Path, desired: &str) -> std::io::Result<std::path::PathBuf> {
    let (stem, ext) = match desired.rfind('.') {
        Some(i) if i > 0 => (&desired[..i], &desired[i..]),
        _ => (desired, ""),
    };
    for n in 0..10_000u32 {
        let name = if n == 0 {
            desired.to_string()
        } else {
            format!("{stem}({n}){ext}")
        };
        let candidate = dir.join(name);
        match std::fs::hard_link(temp, &candidate) {
            Ok(()) => {
                let _ = std::fs::remove_file(temp);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                let mut output = match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(file) => file,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                };
                let copy_result = (|| {
                    let mut input = std::fs::File::open(temp)?;
                    std::io::copy(&mut input, &mut output)?;
                    output.sync_all()
                })();
                drop(output);
                if let Err(e) = copy_result {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(e);
                }
                let _ = std::fs::remove_file(temp);
                return Ok(candidate);
            }
        }
    }
    let candidate = dir.join(format!("{stem}({}){ext}", now_millis()));
    std::fs::hard_link(temp, &candidate)?;
    let _ = std::fs::remove_file(temp);
    Ok(candidate)
}

/// 发现的局域网络设备
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanDevice {
    pub id: String,
    #[serde(default, rename = "installationId")]
    pub installation_id: String,
    pub name: String,
    pub platform: String,
    pub ip: String,
    pub port: u16,
    #[serde(rename = "lastSeen")]
    pub last_seen: u64,
    /// /ping 可达性校验结果（None=尚未校验；false=心跳在但 HTTP 不可达，前端灰显）
    #[serde(default)]
    pub reachable: Option<bool>,
    /// 连续 /ping 失败次数（移动端后台瞬时冻结容忍：连续 3 次失败才判离线）
    #[serde(skip)]
    pub health_fails: u32,
    #[serde(default, rename = "filePull")]
    file_pull: bool,
    /// v4 心跳上报：对端 JC Shell 主程序是否正在运行。
    /// 常驻服务仍在线但主程序关闭时为 false（设备灰显但可选）。
    #[serde(default = "default_app_running", rename = "appRunning")]
    pub app_running: bool,
    /// 最近一次收到 appRunning=true 的时间（仅内存，避免服务/GUI 双心跳交替导致列表闪烁）
    #[serde(skip)]
    app_running_at: u64,
}

impl LanDevice {
    fn from_record(record: crate::repositories::lan_repo::LanDeviceRow) -> Self {
        let fresh = now_millis().saturating_sub(record.last_seen as u64)
            < peer_device_ttl_millis(&record.platform);
        Self {
            id: record.id,
            installation_id: record.installation_id,
            name: record.name,
            file_pull: record.file_pull,
            platform: record.platform,
            ip: record.ip,
            port: record.port,
            last_seen: record.last_seen as u64,
            reachable: if fresh { None } else { Some(false) },
            health_fails: 0,
            app_running: fresh && record.app_running,
            app_running_at: 0,
        }
    }
}

fn default_app_running() -> bool { true }

/// GUI 与服务双心跳并存时，App 在线状态保持的宽限期。
/// 关掉主程序后最多等待该时长才灰显，避免两种心跳交替造成闪烁。
const APP_RUNNING_GRACE_MS: u64 = 10_000;

/// 本机信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanSelfInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub ip: String,
    pub port: u16,
}

/// 传输状态
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LanTransferStatus {
    /// 传输中（接收端已收到 offer，正在收分片）
    Receiving,
    /// 用户暂停（双方都不再推进，可续传）
    Paused,
    /// 用户终止（取消，接收端保留/删除 .part 由调用方决定）
    Cancelled,
    /// 已暂存，等待目标设备重新上线
    Pending,
    /// 已完成
    Done,
    /// 失败 / 中断
    Failed,
}

/// 一条传输记录（收发共用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanTransfer {
    pub id: String,
    /// "in" = 接收，"out" = 发送
    pub direction: String,
    /// 对端设备名
    #[serde(rename = "peerName")]
    pub peer_name: String,
    #[serde(default, rename = "peerId")]
    pub peer_id: String,
    /// 文件名
    pub name: String,
    /// 总大小
    pub size: u64,
    /// 已收/已发字节
    pub received: u64,
    pub status: LanTransferStatus,
    /// 本地文件路径（接收完成后为最终文件）
    pub path: String,
    /// MIME 类型（前端据此决定能否预览）
    pub mime: String,
    /// 会话目录键：按设备会话分目录归档（对端设备 ID 的纯安全串）。
    /// 老记录无此字段，反序列化为空串；落盘按旧路径兼容。
    #[serde(default, rename = "sessionKey")]
    pub session_key: String,
    /// 是否支持断点续传（v3 起为 true；老接收端为 false）
    #[serde(default)]
    pub resumable: bool,
}

/// 服务整体状态（lan_status 命令返回）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanStatus {
    pub running: bool,
    #[serde(rename = "selfInfo")]
    pub self_info: Option<LanSelfInfo>,
    pub devices: Vec<LanDevice>,
    pub transfers: Vec<LanTransfer>,
}

/// UDP 心跳包
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Heartbeat {
    id: String,
    #[serde(default)]
    installation_id: String,
    name: String,
    platform: String,
    port: u16,
    ver: u8,
    /// 发送方自报 IP（v2 新增；旧版本无此字段，反序列化为 None 走源地址兜底）
    #[serde(default)]
    ip: Option<String>,
    #[serde(default)]
    file_pull: bool,
    #[serde(default)]
    reply: bool,
    /// v4 新增：发送方 JC Shell 主程序是否在运行（常驻服务仍在跑时可为 false）
    #[serde(default = "default_app_running")]
    app_running: bool,
}

/// 发送端推流前先发的元数据
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OfferPayload {
    id: String,
    from: String,
    #[serde(default)]
    from_id: String,
    name: String,
    size: u64,
    mime: String,
    /// 协议版本：2=老版（offset 被忽略、offer 无条件清空 .part）；3=支持续传/暂停/取消。
    #[serde(default = "offer_version_default")]
    ver: u8,
    /// 会话目录键（对端给本端归档用的安全串）
    #[serde(default)]
    session_key: String,
    /// 断点续传起点：老版忽略。接收端若已有同 id 的 .part 且长度 >= 此值，
    /// 保留分片从该偏移继续写；否则从 0 开始。
    #[serde(default)]
    resume_from: u64,
}

fn offer_version_default() -> u8 {
    2
}

/// Offer 应答：v3 接收端告诉发送端实际续传起点（老版无此字段，发送端按 0 处理）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OfferAck {
    ok: bool,
    #[serde(default)]
    resume_from: Option<u64>,
    /// 双方都支持时，使用带 Content-Length 的有序连续上传。
    #[serde(default)]
    stream: bool,
}

fn resolve_offer_offset(acknowledged: Option<u64>, size: u64) -> u64 {
    acknowledged.filter(|offset| *offset <= size).unwrap_or(0)
}

/// 文本消息载荷（微信式：除了文件，也支持发文本）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TextPayload {
    id: String,
    from: String,
    #[serde(default)]
    from_id: String,
    text: String,
}

/// 收到的文本消息（通过事件推给前端，前端按设备会话存本地缓存）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanTextMessage {
    pub id: String,
    #[serde(rename = "peerName")]
    pub peer_name: String,
    pub text: String,
    /// 发送方设备ID（接收端暂未知精确 id，用名字标识；前端按名字归档会话）
    #[serde(rename = "peerId")]
    pub peer_id: String,
    pub timestamp: u64,
    #[serde(default, rename = "sessionKey")]
    pub session_key: String,
    #[serde(default)]
    pub pending: bool,
}

/// 找出与目标 IP 同网段的本地网卡地址（按各网卡掩码判断）。
/// 多网卡（有线 + WiFi + VPN/虚拟机网卡）时，操作系统可能选错出口网卡导致
/// 对端收到 RST（Windows 10061），必须显式绑定同网段的本地源地址。
pub(crate) fn local_ip_in_subnet_of(target: &str) -> Option<Ipv4Addr> {
    let target_ip: Ipv4Addr = target.parse().ok()?;
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                if v4.ip.is_link_local() {
                    continue;
                }
                let m = u32::from(v4.netmask);
                if m != 0
                    && (u32::from(target_ip) & m) == (u32::from(v4.ip) & m)
                    && target_ip != v4.ip
                {
                    return Some(v4.ip);
                }
            }
        }
    }
    None
}

/// 构造强制直连的 HTTP client：局域网互传绝不能走系统代理
/// （reqwest 默认读取 HTTP_PROXY / 系统代理，曾导致 192.168.x.x 连接失败）。
/// 传入目标 IP 时会尝试绑定同网段的本地源地址，避免多网卡选错出口。
fn direct_client_for(target_ip: &str) -> reqwest::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(5));
    if let Some(src) = local_ip_in_subnet_of(target_ip) {
        builder = builder.local_address(std::net::IpAddr::V4(src));
    }
    builder.build()
}

/// 不绑定源地址的直连 client（本机回环自检等场景）
fn direct_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(5))
        .build()
}

/// 展开 reqwest 完整错误链（reqwest 的 to_string() 只是一句 "error sending request"，
/// 真正的 refused/timeout/unreachable 藏在 source() 里），便于定位局域网连接失败原因。
pub(crate) fn describe_http_error(e: &reqwest::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut src: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(e);
    while let Some(s) = src {
        parts.push(s.to_string());
        src = s.source();
    }
    parts.join(" <- ")
}

/// 单条传输的运行期控制（不持久化）：取消立刻终止，暂停挂起等待恢复。
#[derive(Debug, Default, Clone, Copy)]
struct TransferControl {
    cancelled: bool,
    paused: bool,
}

/// 互传内核的事件出口（解耦 AppHandle，使独立服务 exe 也能复用内核）。
/// GUI 实现：emit 到前端；服务实现：通过 IPC 发给通知器/主程序。
pub trait LanEventSink: Send + Sync + 'static {
    /// 推送事件（与前端 listen 的事件名一致）
    fn emit(&self, event: &str, payload: serde_json::Value);
    /// 获取互传 DB 连接池（服务与 GUI 都指向同一个共享 DB）
    fn db_pool(&self) -> Option<sqlx::SqlitePool>;
    /// 请求弹系统通知（GUI 走前端/插件，服务走 IPC 通知器）
    fn notify(&self, title: String, body: String, deep_link: String);
    /// 文本通知是否由共享通知队列持久化。
    fn queues_text_notifications(&self) -> bool { false }
    /// 当前内核是否由 GUI 主程序驱动。
    /// 独立常驻服务返回 false，心跳 v4 用它上报 appRunning，
    /// 对端据此把"服务在线但 App 未打开"的设备灰显（仍可选中发送）。
    fn app_running(&self) -> bool { true }
    /// 移动端前台保活（仅移动端实现；桌面/服务默认空）
    fn start_keepalive(&self, _title: String, _body: String, _shared_dir: String, _http_port: u16) {}
    fn stop_keepalive(&self) {}
}

/// Tauri GUI 实现（桌面与移动端 GUI 共用；impl 内部按 cfg 区分保活方式）
pub struct TauriEventSink(pub AppHandle);

impl LanEventSink for TauriEventSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
    fn db_pool(&self) -> Option<sqlx::SqlitePool> {
        // V2：互传数据写共享 DB（SYSTEM 服务与用户 GUI 都能读写）
        crate::commands::lan_transfer_cmd::shared_lan_pool().cloned()
    }
    #[cfg(mobile)]
    fn notify(&self, title: String, body: String, deep_link: String) {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        if let Err(e) = self.0.lan_keepalive().show_notification(title, body, deep_link) {
            tracing::warn!("[lan] 后台接收通知失败: {e}");
        }
    }
    #[cfg(not(mobile))]
    fn notify(&self, title: String, body: String, deep_link: String) {
        // Windows 统一写入共享通知队列，由用户会话常驻通知器弹系统 Toast。
        if !cfg!(windows) { return; }
        let Some(pool) = self.db_pool() else { return };
        let session_key = deep_link
            .split("open=")
            .nth(1)
            .map(|s| s.split('&').next().unwrap_or_default().to_string())
            .unwrap_or_default();
        tokio::spawn(async move {
            use crate::repositories::lan_repo::LanRepository;
            let repo = LanRepository::new(&pool);
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if let Err(e) = repo.enqueue_notification(&title, &body, &deep_link, &session_key, ts).await {
                tracing::warn!("[lan-host] 写入通知队列失败: {e}");
            }
        });
    }
    #[cfg(not(mobile))]
    fn queues_text_notifications(&self) -> bool { cfg!(windows) }
    #[cfg(target_os = "android")]
    fn app_running(&self) -> bool { ANDROID_APP_RUNNING.load(Ordering::SeqCst) }
    #[cfg(not(target_os = "android"))]
    fn app_running(&self) -> bool { !crate::is_lan_host_mode() }
    #[cfg(mobile)]
    fn start_keepalive(&self, title: String, body: String, shared_dir: String, http_port: u16) {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let app = self.0.clone();
        std::thread::Builder::new().name("jc-lan-keepalive".into()).spawn(move || {
            use tauri_plugin_lan_keepalive::LanKeepAliveExt;
            if let Err(e) = app.lan_keepalive().start(title, body, shared_dir, http_port) {
                tracing::warn!("[lan] 后台保活启动失败: {e}");
            }
        }).ok();
    }

    #[cfg(mobile)]
    fn stop_keepalive(&self) {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let app = self.0.clone();
        std::thread::Builder::new().name("jc-lan-keepalive-stop".into()).spawn(move || {
            use tauri_plugin_lan_keepalive::LanKeepAliveExt;
            if let Err(e) = app.lan_keepalive().stop() {
                tracing::warn!("[lan] 停止后台保活失败: {e}");
            }
        }).ok();
    }
}

struct LanInner {
    sink: Arc<dyn LanEventSink>,
    info: LanSelfInfo,
    devices: Mutex<HashMap<String, LanDevice>>,
    transfers: Mutex<Vec<LanTransfer>>,
    /// 传输控制表：发送/接收双方共用，按 transfer id 索引。
    controls: Mutex<HashMap<String, TransferControl>>,
    running: AtomicBool,
    stop_tx: Mutex<Option<watch::Sender<bool>>>,
    http_port: Mutex<u16>,
    pending_pulls: Mutex<HashMap<String, pull::PendingFile>>,
    start_lock: tokio::sync::Mutex<()>,
    transfer_write_locks: Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    #[cfg(test)]
    test_inbox: Option<std::path::PathBuf>,
    #[cfg(test)]
    test_legacy: AtomicBool,
    #[cfg(test)]
    test_ack_delay: Duration,
    /// 进度事件高频，SQLite 写库按 transfer id 节流（毫秒时间戳）。
    progress_persist_at: Mutex<HashMap<String, u64>>,
    /// 传输测速埋点表（按 transfer id 索引，仅日志用）。
    perf: Mutex<HashMap<String, PerfSample>>,
    /// 保活服务当前期望状态（去重：期望值不变时不重复 start/stop，避免服务反复启停）
    keepalive_wanted: AtomicBool,
    /// Android 原生接收器（前台服务内，47779）当前是否应保持运行。
    /// 心跳优先对外广播 47779，避免主进程 HTTP 端口与原生离线端口来回漂移导致离线收不到。
    #[cfg(target_os = "android")]
    native_keepalive_running: AtomicBool,
}

/// 局域网互传服务（全局单例，懒初始化）
pub struct LanService(Arc<LanInner>);

impl Clone for LanService {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

static LAN_SERVICE: std::sync::OnceLock<LanService> = std::sync::OnceLock::new();

impl LanInner {
    fn advertised_http_port(&self) -> u16 {
        #[cfg(target_os = "android")]
        if self.native_keepalive_running.load(Ordering::SeqCst) {
            return ANDROID_NATIVE_HTTP_PORT;
        }
        *self.http_port.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl LanService {
    /// 获取单例（GUI 用，桌面与移动端均可；服务 exe 用 get_or_init_with_sink）
    pub fn get_or_init(app: &AppHandle) -> Self {
        #[cfg(target_os = "android")]
        {
            ANDROID_APP_RUNNING.store(true, Ordering::SeqCst);
            ANDROID_APP_FOREGROUND.store(true, Ordering::SeqCst);
            return Self::get_or_init_with_sink(Arc::new(TauriEventSink(app.clone())));
        }
        #[cfg(not(target_os = "android"))]
        Self::get_or_init_with_sink(Arc::new(TauriEventSink(app.clone())))
    }

    /// 获取单例（可注入事件出口，服务 exe 复用内核的关键）
    pub fn get_or_init_with_sink(sink: Arc<dyn LanEventSink>) -> Self {
        LAN_SERVICE
            .get_or_init(|| {
                let name = device_name();
                let info = LanSelfInfo {
                    id: stable_device_id(),
                    name,
                    platform: advertised_platform(),
                    ip: detect_ip(),
                    port: 0,
                };
                Self::new_with_info(sink, info)
            })
            .clone()
    }

    fn new_with_info(sink: Arc<dyn LanEventSink>, info: LanSelfInfo) -> Self {
        LanService(Arc::new(LanInner {
            sink,
            info,
            devices: Mutex::new(HashMap::new()),
            transfers: Mutex::new(Vec::new()),
            controls: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
            stop_tx: Mutex::new(None),
            http_port: Mutex::new(0),
            pending_pulls: Mutex::new(HashMap::new()),
            start_lock: tokio::sync::Mutex::new(()),
            transfer_write_locks: Mutex::new(HashMap::new()),
            #[cfg(test)]
            test_inbox: None,
            #[cfg(test)]
            test_legacy: AtomicBool::new(false),
            #[cfg(test)]
            test_ack_delay: Duration::ZERO,
            progress_persist_at: Mutex::new(HashMap::new()),
            perf: Mutex::new(HashMap::new()),
            keepalive_wanted: AtomicBool::new(false),
            #[cfg(target_os = "android")]
            native_keepalive_running: AtomicBool::new(false),
        }))
    }

    /// 测试用：构造一个不启动后台监听、接收目录固定为 inbox 的实例。
    /// 互传的单元测试需要可控的落盘目录与「不真起 UDP/HTTP」的语义，走这个入口。
    #[cfg(test)]
    pub(super) fn new_for_test(name: &str, inbox: std::path::PathBuf) -> Self {
        struct NullSink;
        impl LanEventSink for NullSink {
            fn emit(&self, _event: &str, _payload: serde_json::Value) {}
            fn db_pool(&self) -> Option<sqlx::SqlitePool> {
                None
            }
            fn notify(&self, _title: String, _body: String, _deep_link: String) {}
        }
        let info = LanSelfInfo {
            id: name.to_string(),
            name: name.to_string(),
            platform: "Windows".into(),
            ip: "127.0.0.1".into(),
            port: 0,
        };
        LanService(Arc::new(LanInner {
            sink: Arc::new(NullSink),
            info,
            devices: Mutex::new(HashMap::new()),
            transfers: Mutex::new(Vec::new()),
            controls: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
            stop_tx: Mutex::new(None),
            http_port: Mutex::new(0),
            pending_pulls: Mutex::new(HashMap::new()),
            start_lock: tokio::sync::Mutex::new(()),
            transfer_write_locks: Mutex::new(HashMap::new()),
            test_inbox: Some(inbox),
            test_legacy: AtomicBool::new(false),
            test_ack_delay: Duration::ZERO,
            progress_persist_at: Mutex::new(HashMap::new()),
            perf: Mutex::new(HashMap::new()),
            keepalive_wanted: AtomicBool::new(false),
            #[cfg(target_os = "android")]
            native_keepalive_running: AtomicBool::new(false),
        }))
    }

    /// 已初始化则返回，否则报错（供命令使用，避免误创建无 AppHandle 的实例）
    pub fn get() -> AppResult<Self> {        LAN_SERVICE
            .get()
            .cloned()
            .ok_or_else(|| AppError::Internal("局域网互传服务尚未启动".into()))
    }

    pub fn info(&self) -> LanSelfInfo {
        let mut info = self.0.info.clone();
        info.port = *self.0.http_port.lock().unwrap_or_else(|e| e.into_inner());
        info
    }

    /// 记录一次传输的开始时刻（幂等，续传不覆盖已有起点）。
    fn perf_start(&self, id: &str) {
        let mut map = self.0.perf.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(id.to_string()).or_default();
        if entry.start.is_none() {
            entry.start = Some(Instant::now());
        }
    }

    /// 累加一个分片的测速数据。
    fn perf_record(&self, id: &str, bytes: u64, disk: Duration, net: Duration) {
        let mut map = self.0.perf.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(id.to_string()).or_default();
        if entry.start.is_none() {
            entry.start = Some(Instant::now());
        }
        entry.bytes += bytes;
        entry.disk += disk;
        entry.net += net;
        entry.chunks += 1;
    }

    /// 丢弃某条传输的测速埋点（取消/失败时调用，避免长期运行堆积）。
    fn perf_discard(&self, id: &str) {
        self.0.perf.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    /// 收尾并输出一条汇总测速日志，随后清除埋点。
    fn perf_finish(&self, id: &str, label: &str, name: &str, size: u64) {
        let Some(s) = self.0.perf.lock().unwrap_or_else(|e| e.into_inner()).remove(id) else {
            return;
        };
        let elapsed = s.start.map(|t| t.elapsed()).unwrap_or_default();
        let mb = s.bytes as f64 / 1_048_576.0;
        let speed = if elapsed.as_secs_f64() > 0.0 {
            mb / elapsed.as_secs_f64()
        } else {
            0.0
        };
        let wait = if s.net.is_zero() { "未单独计时".to_string() } else { format!("{:.3}s", s.net.as_secs_f64()) };
        let line = format!(
            "[lan-perf] {label} 完成 id={id} name={name} 文件={size}B 本次={mb:.2}MiB 块数={} 总耗时={:.3}s 平均={:.1}MiB/s 本地文件I/O={:.3}s 传输等待={wait}",
            s.chunks,
            elapsed.as_secs_f64(),
            speed,
            s.disk.as_secs_f64()
        );
        tracing::info!("{line}");
        #[cfg(test)]
        if self.0.test_inbox.is_some() { return; }
        append_perf_log(&line);
    }

    /// 启动发现 + HTTP 服务（幂等）
    pub async fn start(&self) -> AppResult<LanSelfInfo> {
        let _start = self.0.start_lock.lock().await;
        if self.0.running.load(Ordering::SeqCst) {
            return Ok(self.info());
        }
        let me = Arc::new(self.clone());
        let (stop_tx, stop_rx) = watch::channel(false);
        *self.0.stop_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);

        // HTTP 文件服务：优先固定端口（移动端重启后端口不变，PC 心跳缓存不会失效），
        // 被占用时退化为随机端口（同机多实例 / 模拟器场景）。
        let (listener, port) = match TcpListener::bind(("0.0.0.0", LAN_HTTP_PORT)).await {
            Ok(l) => {
                let p = l.local_addr()?.port();
                (l, p)
            }
            Err(e) => {
                tracing::warn!("[lan] 固定端口 {LAN_HTTP_PORT} 绑定失败({e})，退化为随机端口");
                let l = TcpListener::bind("0.0.0.0:0").await?;
                let p = l.local_addr()?.port();
                (l, p)
            }
        };
        *self.0.http_port.lock().unwrap_or_else(|e| e.into_inner()) = port;

        self.0.running.store(true, Ordering::SeqCst);

        // 1) HTTP accept 循环
        {
            let me = me.clone();
            let mut rx = stop_rx.clone();
            let connection_limit = Arc::new(tokio::sync::Semaphore::new(MAX_HTTP_CONNECTIONS));
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rx.changed() => break,
                        accepted = listener.accept() => {
                            match accepted {
                                Ok((stream, _)) => {
                                    if let Err(e) = stream.set_nodelay(true) {
                                        tracing::debug!("[lan] 设置 TCP_NODELAY 失败: {e}");
                                    }
                                    match connection_limit.clone().try_acquire_owned() {
                                        Ok(permit) => {
                                            let me2 = me.clone();
                                            tokio::spawn(async move {
                                                let _permit = permit;
                                                me2.handle_http(stream).await;
                                            });
                                        }
                                        Err(_) => {
                                            tracing::debug!("[lan] HTTP 并发连接已达上限");
                                            let mut stream = stream;
                                            tokio::spawn(async move {
                                                respond(&mut stream, "503 Service Unavailable", "text/plain", b"server busy").await;
                                                let _ = stream.shutdown().await;
                                            });
                                        }
                                    }
                                }
                                Err(e) => tracing::warn!("[lan] accept 失败: {e}"),
                            }
                        }
                    }
                }
                tracing::info!("[lan] HTTP 服务已停止");
            });
        }

        // 2) UDP 心跳发送
        {
            let me = me.clone();
            let mut rx = stop_rx.clone();
            tokio::spawn(async move {
                loop {
                    // 每轮重新枚举网卡并逐网卡绑定发送：
                    // 全局广播 255.255.255.255 只会从默认路由网卡发出（多网卡时
                    // 有线/虚拟机网卡 metric 更低，WiFi 网段的手机永远收不到），
                    // 绑定到每个网卡 IP 后强制从该网卡出口，子网定向广播 + 全局广播双发。
                    let addrs = local_ipv4_addrs();
                    let mut sockets: Vec<(Ipv4Addr, UdpSocket, Option<Ipv4Addr>)> = Vec::new();
                    if addrs.is_empty() {
                        if let Ok(s) = UdpSocket::bind("0.0.0.0:0").await {
                            let _ = s.set_broadcast(true);
                            sockets.push((Ipv4Addr::UNSPECIFIED, s, None));
                        }
                    } else {
                        if let Ok(addrs_info) = if_addrs::get_if_addrs() {
                            for iface in addrs_info {
                                if let IpAddr::V4(v4) = iface.ip() {
                                    if addrs.contains(&v4) {
                                        if let Ok(s) = UdpSocket::bind((v4, 0)).await {
                                            let _ = s.set_broadcast(true);
                                            let bcast = match &iface.addr {
                                                if_addrs::IfAddr::V4(v4if) => v4if
                                                    .broadcast
                                                    .or_else(|| Some(directed_broadcast(v4, v4if.prefixlen))),
                                                _ => None,
                                            };
                                            sockets.push((v4, s, bcast));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let hb = Heartbeat {
                        id: me.0.info.id.clone(),
                        installation_id: me.0.info.id.clone(),
                        name: me.0.info.name.clone(),
                        platform: me.0.info.platform.clone(),
                        port: me.0.advertised_http_port(),
                        ver: 5,
                        ip: None,
                        file_pull: true,
                        reply: false,
                        app_running: me.0.sink.app_running(),
                    };
                    for (local, socket, bcast) in &sockets {
                        let mut hb = hb.clone();
                        hb.ip = if local.is_unspecified() { None } else { Some(local.to_string()) };
                        if let Ok(json) = serde_json::to_vec(&hb) {
                            if let Some(b) = bcast {
                                let _ = socket.send_to(&json, (*b, LAN_DISCOVERY_PORT)).await;
                            }
                            let _ = socket
                                .send_to(&json, (Ipv4Addr::BROADCAST, LAN_DISCOVERY_PORT))
                                .await;
                        }
                    }
                    tokio::select! {
                        _ = rx.changed() => break,
                        _ = tokio::time::sleep(heartbeat_interval()) => {}
                    }
                }
            });
        }

        #[cfg(target_os = "android")]
        me.start_file_pull_polling(stop_rx.clone());

        // 3) UDP 心跳接收 + 设备超时清理 + 事件推送
        {
            let me = me.clone();
            let mut rx = stop_rx;
            tokio::spawn(async move {
                // 同一台机器多实例时可退化为随机端口（仅失去本机自发现，不影响跨设备）
                let socket = match UdpSocket::bind(format!("0.0.0.0:{LAN_DISCOVERY_PORT}")).await {
                    Ok(s) => s,
                    Err(_) => match UdpSocket::bind("0.0.0.0:0").await {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::error!("[lan] UDP 监听绑定失败: {e}");
                            return;
                        }
                    },
                };
                // 单播回执套接字：收到对端心跳后直接向对端回发自己的心跳，
                // 即使本端广播被网络隔离/驱动过滤，对端也能通过回执发现自己。
                let reply_socket = UdpSocket::bind("0.0.0.0:0").await.ok();
                let mut buf = [0u8; 2048];
                let mut prune = tokio::time::interval(Duration::from_secs(4));
                let mut health_tick = tokio::time::interval(Duration::from_secs(5));
                // 常驻组件每 3s 扫描一次离线暂存，对方上线后尽快自动补发。
                let mut outbox_tick = tokio::time::interval(Duration::from_secs(3));
                loop {
                    tokio::select! {
                        _ = rx.changed() => break,
                        _ = prune.tick() => me.prune_devices(),
                        _ = health_tick.tick() => {
                            let me2 = me.clone();
                            tokio::spawn(async move { me2.check_devices_health().await });
                        }
                        _ = outbox_tick.tick() => {
                            let me2 = me.clone();
                            tokio::spawn(async move { me2.scan_outbox_and_resend().await });
                        }
                        recv = socket.recv_from(&mut buf) => {
                            if let Ok((n, addr)) = recv {
                                if let Ok(hb) = serde_json::from_slice::<Heartbeat>(&buf[..n]) {
                                    // v5 增加跨重装的安装标识；保留旧客户端兼容。
                                    if supports_heartbeat_version(hb.ver)
                                        && hb.id != me.0.info.id && hb.port > 0
                                    {
                                        let source_ip = addr.ip().to_string();
                                        let announced = hb.ip.clone().unwrap_or_default();
                                        // 同网段时优先采用自报 IP（避免多网卡源地址选错），否则用包源地址
                                        let ip = if !announced.is_empty() && same_subnet(&announced, &source_ip) {
                                            announced
                                        } else {
                                            source_ip.clone()
                                        };
                                        let new_heartbeat = me.upsert_device(LanDevice {
                                            id: hb.id,
                                            installation_id: hb.installation_id,
                                            name: hb.name,
                                            platform: hb.platform,
                                            ip: ip.clone(),
                                            port: hb.port,
                                            last_seen: now_millis(),
                                            reachable: None,
                                            health_fails: 0,
                                            file_pull: hb.file_pull,
                                            app_running: hb.app_running,
                                            app_running_at: 0,
                                        });
                                        // 单播回执（ver=1 兼容旧版接收过滤），目标用包源地址保证可达
                                        if let Some(rs) = reply_socket.as_ref().filter(|_| !hb.reply && new_heartbeat) {
                                            let reply = Heartbeat {
                                                id: me.0.info.id.clone(),
                                                installation_id: me.0.info.id.clone(),
                                                name: me.0.info.name.clone(),
                                                platform: me.0.info.platform.clone(),
                                                port: me.0.advertised_http_port(),
                                                ver: if hb.ver >= 4 { hb.ver } else { 1 },
                                                ip: Some(me.0.info.ip.clone()),
                                                file_pull: true,
                                                reply: true,
                                                app_running: me.0.sink.app_running(),
                                            };
                                            if let Ok(json) = serde_json::to_vec(&reply) {
                                                let _ = rs.send_to(&json, (addr.ip(), LAN_DISCOVERY_PORT)).await;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                tracing::info!("[lan] 设备发现已停止");
                me.emit_devices();
            });
        }

        // Android：按「前后台 / 在途传输 / 用户开关」统一裁决保活（见 evaluate_keepalive），
        // 前台启动时不拉服务、不挂常驻通知。iOS：保留原来的后台任务续期启动方式。
        #[cfg(target_os = "android")]
        self.evaluate_keepalive();
        #[cfg(target_os = "ios")]
        self.0.sink.start_keepalive(
            "本地互传运行中".into(),
            "正在后台保持局域网连接，可继续传输文件".into(),
            crate::common::paths::lan_shared_dir().to_string_lossy().to_string(),
            ANDROID_NATIVE_HTTP_PORT,
        );

        Ok(self.info())
    }

    /// 停止服务
    pub fn stop(&self) {
        if !self.0.running.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = self.0.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(true);
        }
        *self.0.http_port.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        self.0.pending_pulls.lock().unwrap_or_else(|e| e.into_inner()).clear();
        // 移动端：停止前台保活
        #[cfg(mobile)]
        {
            self.0.keepalive_wanted.store(false, Ordering::SeqCst);
            #[cfg(target_os = "android")]
            self.0.native_keepalive_running.store(false, Ordering::SeqCst);
            self.0.sink.stop_keepalive();
        }
    }

    /// 用户设置「切到后台后保持互传连接」变更（前端下发），立即重估保活。
    pub fn set_keepalive_background(&self, enabled: bool) {
        #[cfg(mobile)]
        {
            KEEPALIVE_BG_ENABLED.store(enabled, Ordering::SeqCst);
            self.evaluate_keepalive();
        }
        #[cfg(not(mobile))]
        {
            let _ = enabled;
        }
    }

    /// 统一裁决前台保活服务的启停（仅 Android；iOS 走 start() 里的后台任务续期）。
    ///
    /// 需要保活 = 有正在进行的传输（无论前后台，避免传一半被杀）
    ///          或（用户允许后台保活 且 Activity 不在前台）。
    /// 由原生 onResume/onPause、传输状态变化、用户设置变更三个入口触发；
    /// 期望值去重，避免服务反复启停（频繁启停会触发系统 FGS 契约超时杀进程）。
    /// Kotlin 侧停止前还会检查原生接收器是否仍在收分片，活跃时延迟停止。
    pub fn evaluate_keepalive(&self) {
        #[cfg(target_os = "android")]
        {
            let service = self.clone();
            tauri::async_runtime::spawn_blocking(move || service.apply_keepalive());
        }
    }

    #[cfg(target_os = "android")]
    fn apply_keepalive(&self) {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if !self.0.running.load(Ordering::SeqCst) { return; }
        let active = self.0.transfers.lock().unwrap_or_else(|e| e.into_inner())
            .iter().any(|t| t.status == LanTransferStatus::Receiving);
        // 原生接收器在独立进程常驻：前台同样保持运行，统一在固定端口 47779 接收并写共享库，
        // 避免前台用 47778、后台用 47779 造成对端缓存端口失效与通知通道割裂。
        let need = active || KEEPALIVE_BG_ENABLED.load(Ordering::SeqCst)
            || ANDROID_APP_FOREGROUND.load(Ordering::SeqCst);
        if !need && !self.0.keepalive_wanted.swap(false, Ordering::SeqCst) {
            return;
        }
        self.0.keepalive_wanted.store(need, Ordering::SeqCst);
        if need {
            self.0.native_keepalive_running.store(true, Ordering::SeqCst);
            self.0.sink.start_keepalive(
                "本地互传运行中".into(),
                "正在后台保持局域网连接，可继续传输文件".into(),
                crate::common::paths::lan_shared_dir().to_string_lossy().to_string(),
                ANDROID_NATIVE_HTTP_PORT,
            );
        } else {
            self.0.native_keepalive_running.store(false, Ordering::SeqCst);
            self.0.sink.stop_keepalive();
        }
    }

    pub fn status(&self) -> LanStatus {
        LanStatus {
            running: self.0.running.load(Ordering::SeqCst),
            self_info: Some(self.info()),
            devices: self.list_devices(),
            transfers: self.list_transfers(),
        }
    }

    pub fn list_devices(&self) -> Vec<LanDevice> {
        let mut devices: Vec<LanDevice> = self
            .0
            .devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        devices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        devices
    }

    async fn find_device(&self, id: &str) -> Option<LanDevice> {
        if id == self.0.info.id { return None; }
        if let Some(device) = self.list_devices().into_iter().find(|d| {
            d.id == id || (!d.installation_id.is_empty() && d.installation_id == id)
        }) {
            return Some(device);
        }
        let pool = self.0.sink.db_pool()?;
        crate::repositories::lan_repo::LanRepository::new(&pool)
            .list_devices().await.ok()?.into_iter()
            .find(|record| record.id == id || record.installation_id == id)
            .map(LanDevice::from_record)
    }

    pub fn list_transfers(&self) -> Vec<LanTransfer> {
        self.0
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn transfer_by_id(&self, id: &str) -> Option<LanTransfer> {
        self.0.transfers.lock().unwrap_or_else(|e| e.into_inner())
            .iter().find(|t| t.id == id).cloned()
    }

    /// 从内存设备表移除指定设备（删除设备功能；DB 清理由命令层负责）。
    /// 移除后若对端仍在广播，心跳会重新发现它——这是预期行为（删除≠拉黑）。
    pub fn forget_device(&self, id: &str, installation_id: &str) {
        {
            let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, d| {
                d.id != id && (installation_id.is_empty() || d.installation_id != installation_id)
            });
        }
        self.emit_devices();
    }

    fn upsert_device(&self, mut device: LanDevice) -> bool {
        let now = now_millis();
        let new_heartbeat = {
            let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
            let mut new_heartbeat = true;
            if let Some(old) = map.get(&device.id) {
                // 旧客户端的单播回执未带标识，限制回执频率以免两端循环应答。
                new_heartbeat = device.last_seen.saturating_sub(old.last_seen) >= 500;
                // 地址/端口未变时保留已有可达性校验结果，避免列表闪烁
                if old.ip == device.ip && old.port == device.port {
                    device.reachable = old.reachable;
                    device.health_fails = old.health_fails;
                }
                // GUI 与常驻服务会同时发心跳（appRunning 分别为 true / false）。
                // 宽限期内只要收到过 true 就保持亮显，避免列表在两种心跳间闪烁；
                // 主程序关闭后超过宽限期没有被新的 true 刷新，才灰显。
                device.app_running_at = old.app_running_at;
                if device.app_running {
                    device.app_running_at = now;
                } else if now.saturating_sub(old.app_running_at) < APP_RUNNING_GRACE_MS {
                    device.app_running = true;
                }
            } else if device.app_running {
                device.app_running_at = now;
            }
            map.insert(device.id.clone(), device.clone());
            new_heartbeat
        };
        self.emit_devices();
        // V2：首次发现即落库（离线设备列表依赖此记录）。app_running 来自 v4 心跳，
        // 旧版心跳默认 true（在线），保证向后兼容。
        self.persist_device(&device);
        new_heartbeat
    }

    /// 设备落库（best-effort，不阻塞发现）
    fn persist_device(&self, d: &LanDevice) {
        let Some(pool) = self.0.sink.db_pool() else { return };
        let d = d.clone();
        tokio::spawn(async move {
            use crate::repositories::lan_repo::LanRepository;
            let repo = LanRepository::new(&pool);
            let _ = repo.upsert_device(
                &d.id, &d.installation_id, &d.name, &d.platform, &d.ip, d.port,
                d.app_running, d.file_pull, now_millis() as i64,
            ).await;
        });
    }

    /// 周期校验已发现设备的 HTTP 可达性（/ping 同时校验设备 ID）：
    /// 移动端被系统回收后心跳缓存可能仍在，但端口已拒绝连接（os 10061）。
    /// 不可达且心跳超时的设备立即移除；心跳仍在但端口拒绝的标记 reachable=false，
    /// 前端灰显并提示，避免用户向「僵尸设备」发送文件。
    async fn check_devices_health(&self) {
        let devices = self.list_devices();
        if devices.is_empty() {
            return;
        }
        let now = now_millis();
        let mut changed = false;
        for d in devices {
            // 每个设备按目标网段绑定源地址，避免多网卡时健康检查选错出口而误判离线
            let client = match direct_client_for(&d.ip) {
                Ok(c) => c,
                Err(_) => continue,
            };
            // 用共享探测：缓存端口 → 固定端口，避免手机重启换端口后被误判离线
            let probed = self.probe_reachable_base(&d.ip, d.port, &client).await;
            let mut reachable = false;
            if let Some((base, _port)) = probed {
                if let Ok(resp) = client
                    .get(format!("{base}/ping"))
                    .timeout(Duration::from_millis(1500))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(info) = resp.json::<LanSelfInfo>().await {
                            reachable = info.id == d.id;
                        }
                    }
                }
            }
            let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cur) = map.get_mut(&d.id) {
                if reachable {
                    cur.health_fails = 0;
                    if cur.reachable != Some(true) {
                        cur.reachable = Some(true);
                        changed = true;
                    }
                } else {
                    cur.health_fails = cur.health_fails.saturating_add(1);
                    // 移动端切后台瞬间可能短暂无响应：连续 3 次失败才标离线，避免绿点闪烁
                    if cur.health_fails >= 3 && cur.reachable != Some(false) {
                        cur.reachable = Some(false);
                        changed = true;
                    }
                    if now.saturating_sub(cur.last_seen) > peer_device_ttl_millis(&cur.platform) {
                        map.remove(&d.id);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.emit_devices();
        }
    }

    fn prune_devices(&self) {
        let now = now_millis();
        let changed = {
            let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
            let before = map.len();
            map.retain(|_, d| {
                now.saturating_sub(d.last_seen) < peer_device_ttl_millis(&d.platform)
            });
            map.len() != before
        };
        if changed {
            self.emit_devices();
        }
    }

    fn emit_devices(&self) {
        let devices = self.list_devices();
        self.0.sink.emit("lan-devices", serde_json::to_value(devices).unwrap_or_default());
    }

    fn emit_transfer(&self, transfer: &LanTransfer, event: &str) {
        self.0.sink.emit(event, serde_json::to_value(transfer).unwrap_or_default());
        // 关键状态点每次都落库；progress 高频，按 1 秒节流写一次断点。
        // done/cancelled 等关键事件不受节流影响，保证最终状态准确。
        let is_progress = matches!(event, "lan-progress" | "lan-send-progress")
            && transfer.status == LanTransferStatus::Receiving;
        let should_persist = if is_progress {
            let now = now_millis();
            let mut map = self.0.progress_persist_at.lock()
                .unwrap_or_else(|e| e.into_inner());
            match map.get(&transfer.id) {
                Some(last) if now.saturating_sub(*last) < 1000 => false,
                _ => {
                    map.insert(transfer.id.clone(), now);
                    true
                }
            }
        } else {
            self.0.progress_persist_at.lock().unwrap_or_else(|e| e.into_inner()).remove(&transfer.id);
            matches!(
                event,
                "lan-progress" | "lan-send-progress" | "lan-offer" | "lan-done" | "lan-received"
                    | "lan-cancelled" | "lan-paused" | "lan-resumed"
                    | "lan-send-start" | "lan-send-done"
            )
        };
        if should_persist {
            self.persist_transfer(transfer);
        }
    }

    /// 异步写传输记录到 SQLite（best-effort：拿不到 pool 时跳过，不影响传输本身）
    fn persist_transfer(&self, transfer: &LanTransfer) {
        let Some(pool) = self.0.sink.db_pool() else { return };
        let t = transfer.clone();
        tokio::spawn(async move {
            use crate::repositories::lan_repo::LanRepository;
            let repo = LanRepository::new(&pool);
            let status = match &t.status {
                crate::services::lan_transfer::LanTransferStatus::Receiving => "receiving",
                crate::services::lan_transfer::LanTransferStatus::Paused => "paused",
                crate::services::lan_transfer::LanTransferStatus::Cancelled => "cancelled",
                crate::services::lan_transfer::LanTransferStatus::Pending => "pending",
                crate::services::lan_transfer::LanTransferStatus::Done => "done",
                crate::services::lan_transfer::LanTransferStatus::Failed => "failed",
            };
            let now = now_millis() as i64;
            let _ = repo.upsert_transfer(
                &t.id, &t.direction, &t.peer_id, &t.name,
                t.size as i64, t.received as i64, status, &t.path,
                &t.session_key, now,
            ).await;
            if t.direction == "out" {
                let file_json = serde_json::to_string(&t).unwrap_or_default();
                let _ = repo.insert_message(
                    &t.id,
                    &t.session_key,
                    "out",
                    "file",
                    &t.peer_id,
                    &t.peer_name,
                    "",
                    &file_json,
                    now,
                ).await;
            }
        });
    }

    /// 统一对端会话键：设备表保留的可能是旧版设备 ID，而消息里携带的是跨重装安装 ID。
    /// 新消息与通知深链都归一到设备表主键，前端再兼容合并旧会话。
    async fn canonical_session_key(&self, peer_id: &str, peer_name: &str) -> String {
        if let Some(pool) = self.0.sink.db_pool() {
            if !peer_id.trim().is_empty() {
                let found = sqlx::query_scalar::<_, String>(
                    "SELECT id FROM lan_device WHERE id=? OR installation_id=? \
                     ORDER BY CASE WHEN id=? THEN 0 ELSE 1 END, last_seen DESC LIMIT 1",
                )
                .bind(peer_id)
                .bind(peer_id)
                .bind(peer_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten();
                if let Some(id) = found {
                    return id;
                }
            }
            if !peer_name.trim().is_empty() {
                let found = sqlx::query_scalar::<_, String>(
                    "SELECT id FROM lan_device WHERE name=? ORDER BY last_seen DESC LIMIT 1",
                )
                .bind(peer_name)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten();
                if let Some(id) = found {
                    return id;
                }
            }
        }
        if peer_id.trim().is_empty() {
            format!("name:{peer_name}")
        } else {
            peer_id.to_string()
        }
    }

    /// 收到的文件写入消息表（供"打开 JC Shell 看到历史消息"）。
    /// file_json 存完整 LanTransfer，前端按既有消息模型还原，不影响老格式。
    async fn persist_received_message(&self, t: &LanTransfer) {
        let Some(pool) = self.0.sink.db_pool() else { return };
        let session = if t.session_key.is_empty() {
            format!("name:{}", t.peer_name)
        } else {
            t.session_key.clone()
        };
        let file_json = serde_json::to_string(t).unwrap_or_default();
        let repo = crate::repositories::lan_repo::LanRepository::new(&pool);
        let _ = repo.insert_message(
            &t.id, &session, "in", "file", &t.peer_id, &t.peer_name,
            "", &file_json, now_millis() as i64,
        ).await;
    }

    /// 收到的文本消息落库（供"打开 JC Shell 看到历史消息"）
    async fn persist_text_message(
        &self,
        m: &LanTextMessage,
        session: &str,
        notification: Option<(String, String, String, String, i64)>,
    ) -> crate::AppResult<bool> {
        let Some(pool) = self.0.sink.db_pool() else {
            return Err(crate::common::AppError::Internal("互传 DB 未初始化".into()));
        };
        use crate::repositories::lan_repo::LanRepository;
        let repo = LanRepository::new(&pool);
        repo.insert_message_with_notification(
            &m.id, session, "in", "text", &m.peer_id, &m.peer_name,
            &m.text, "", m.timestamp as i64, notification,
        ).await
    }

    fn upsert_transfer(&self, transfer: LanTransfer) {
        {
            let mut list = self.0.transfers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = list.iter_mut().find(|t| t.id == transfer.id) {
                *existing = transfer;
            } else {
                list.insert(0, transfer);
            }
            if list.len() > MAX_TRANSFERS {
                list.truncate(MAX_TRANSFERS);
            }
        }
        // 传输开始/结束都经过这里：重估保活（接收中必须保活，全部结束且前台则撤服务）
        self.evaluate_keepalive();
    }

    fn transfer_write_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.0.transfer_write_locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lock) = locks.get(id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        // 正在处理的 offer 可能尚未入表，锁的生命周期仅由持有者和等待者决定。
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(id.to_string(), Arc::downgrade(&lock));
        lock
    }

    fn patch_transfer<F: FnOnce(&mut LanTransfer)>(&self, id: &str, f: F) -> Option<LanTransfer> {
        let out = {
            let mut list = self.0.transfers.lock().unwrap_or_else(|e| e.into_inner());
            let t = list.iter_mut().find(|t| t.id == id)?;
            let previous = t.status.clone();
            f(t);
            (t.clone(), previous != t.status)
        };
        if out.1 {
            self.evaluate_keepalive();
        }
        Some(out.0)
    }

    fn inbox_dir(&self) -> AppResult<std::path::PathBuf> {
        // V2：互传收件箱放共享目录（SYSTEM 服务与用户 GUI 都能访问）。
        let dir = crate::common::paths::lan_shared_dir().join("lan-inbox");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// 按设备会话分目录：每个设备一个子文件夹，历史文件互不混杂。
    /// 老记录 session_key 为空时仍落 `lan-inbox` 根目录，保持兼容。
    fn inbox_dir_for(&self, session: &str) -> AppResult<std::path::PathBuf> {
        #[cfg(not(test))]
        let base = crate::common::paths::lan_shared_dir().join("lan-inbox");
        #[cfg(test)]
        let base = self.0.test_inbox.clone().unwrap_or_else(|| crate::common::paths::lan_shared_dir().join("lan-inbox"));
        let dir = if session.trim().is_empty() {
            base
        } else {
            base.join(session)
        };
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    // ===== HTTP 文件服务（手写极简 HTTP/1.1，复用 OAuth 回调服务做法）=====

    async fn handle_http(self: Arc<Self>, mut stream: TcpStream) {
        // 单连接处理多个请求：reqwest 默认连接池会复用 /offer→/chunk×N→/done，
        // 避免每个分片重新 TCP 握手 + 慢启动（局域网 WiFi 下这是最大瓶颈）。
        let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut tmp = [0u8; 64 * 1024];
        const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

        loop {
            let request_started = Instant::now();
            let head_end = loop {
                if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                    break pos + 4;
                }
                if buf.len() > 32 * 1024 { return; }
                let remaining = HTTP_REQUEST_TIMEOUT.saturating_sub(request_started.elapsed());
                if remaining.is_zero() { return; }
                match tokio::time::timeout(IDLE_TIMEOUT.min(remaining), stream.read(&mut tmp)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
                    Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
                }
            };
            if head_end > 32 * 1024 {
                respond(&mut stream, "431 Request Header Fields Too Large", "text/plain", b"request headers too large").await;
                let _ = stream.shutdown().await;
                return;
            }
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let mut lines = head.lines();
            let request_line = lines.next().unwrap_or("");
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let target = parts.next().unwrap_or("").to_string();
            let mut content_len = 0usize;
            let mut content_len_seen = false;
            let mut invalid_headers = false;
            let mut close_after = false;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let value = v.trim();
                    if key.eq_ignore_ascii_case("content-length") {
                        if content_len_seen {
                            invalid_headers = true;
                        }
                        content_len_seen = true;
                        match value.parse::<usize>() {
                            Ok(length) => content_len = length,
                            Err(_) => invalid_headers = true,
                        }
                    } else if key.eq_ignore_ascii_case("transfer-encoding") {
                        invalid_headers = true;
                    } else if key.eq_ignore_ascii_case("connection")
                        && value.eq_ignore_ascii_case("close")
                    {
                        close_after = true;
                    }
                }
            }
            if invalid_headers || content_len > MAX_HTTP_BODY_SIZE {
                let (status, message): (&str, &[u8]) = if content_len > MAX_HTTP_BODY_SIZE {
                    ("413 Payload Too Large", b"request body too large")
                } else {
                    ("400 Bad Request", b"invalid request headers")
                };
                respond(&mut stream, status, "text/plain", message).await;
                let _ = stream.shutdown().await;
                return;
            }
            let needed = head_end.saturating_add(content_len);
            while buf.len() < needed {
                let remaining = HTTP_REQUEST_TIMEOUT.saturating_sub(request_started.elapsed());
                if remaining.is_zero() { return; }
                match tokio::time::timeout(IDLE_TIMEOUT.min(remaining), stream.read(&mut tmp)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
                    Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            // Keep the request body in the connection buffer. Chunk uploads can be
            // several MiB, so copying it here needlessly doubles peak memory traffic.
            let body = &buf[head_end..needed];
            let (path, query) = match target.split_once('?') {
                Some((p, q)) => (p, Some(q)),
                None => (target.as_str(), None),
            };

            let (status, ctype, resp) = match (method.as_str(), path) {
                ("GET", "/file-pull") => {
                    self.serve_file_pull(&mut stream, query).await;
                    return;
                }
                ("POST", "/file-pull/received") => self.confirm_file_pull(&stream, query),
                ("GET", "/ping") => {
                    let info = self.info();
                    (
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&info).unwrap_or_default(),
                    )
                }
                ("POST", "/offer") => self.handle_offer(body).await,
                ("POST", "/chunk") => self.handle_chunk(query, body).await,
                ("POST", "/done") => self.handle_done(query).await,
                ("POST", "/cancel") => self.handle_remote_cancel(query),
                ("POST", "/text") => self.handle_text(body).await,
                ("GET", "/health") => ("200 OK", "text/plain", b"ok".to_vec()),
                _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
            };
            respond(&mut stream, status, ctype, &resp).await;
            if close_after {
                let _ = stream.shutdown().await;
                return;
            }
            buf.drain(..needed);
        }
    }

    async fn handle_offer(&self, body: &[u8]) -> (&'static str, &'static str, Vec<u8>) {
        let payload: OfferPayload = match serde_json::from_slice(body) {
            Ok(p) => p,
            Err(e) => return ("400 Bad Request", "text/plain", e.to_string().into_bytes()),
        };
        let id = if payload.id.trim().is_empty() {
            random_id()
        } else {
            payload.id
        };
        if !is_safe_transfer_id(&id) {
            return ("400 Bad Request", "text/plain", b"invalid transfer id".to_vec());
        }
        let _transfer_guard = self.transfer_write_lock(&id).lock_owned().await;
        let name = safe_file_name(&payload.name);
        if let Some(existing) = self.transfer_by_id(&id) {
            if existing.direction != "in" || existing.peer_id != payload.from_id
                || existing.name != name || existing.size != payload.size
            {
                return ("409 Conflict", "text/plain", b"transfer id already in use".to_vec());
            }
            if existing.status == LanTransferStatus::Paused {
                return ("423 Locked", "text/plain", b"transfer paused".to_vec());
            }
            if existing.status == LanTransferStatus::Done {
                let completed_path = std::path::Path::new(&existing.path);
                if std::fs::metadata(completed_path)
                    .map(|meta| meta.len() == existing.size)
                    .unwrap_or(false)
                {
                    let ack = OfferAck { ok: true, resume_from: Some(existing.size), stream: false };
                    let body = serde_json::to_vec(&ack).unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    return ("200 OK", "application/json", body);
                }
            }
        }
        // v3：按对端会话分目录保存；老版 payload 无 session_key 时回退到「设备 ID 目录」。
        let raw_session = if payload.session_key.trim().is_empty() {
            payload.from_id.clone()
        } else {
            payload.session_key.clone()
        };
        let session = self.canonical_session_key(&raw_session, &payload.from).await;
        let dir = match self.inbox_dir_for(&safe_session_key(&session)) {
            Ok(d) => d,
            Err(e) => return ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
        };
        let temp_path = dir.join(format!("{id}.part"));

        // 断点续传判定（仅 v3 且发送端声明 resume_from > 0）：
        //   · .part 存在且长度 >= resume_from → 保留分片，从该偏移继续写；
        //   · 否则（老版 / 文件已改名 / 长度不匹配）→ 从 0 开始，清空残留。
        // 关键：老版 send_file 发的 chunk 用 append 语义，必须保持「offer 即清空」的行为，
        // 否则残留分片会被追加导致文件损坏。故 resume 只在 ver>=3 时生效。
        let part_len = std::fs::metadata(&temp_path).ok().map(|meta| meta.len());
        let resume_from = resumable_offer_offset(payload.ver, payload.resume_from, payload.size, part_len);
        if resume_from == 0 {
            let _ = std::fs::remove_file(&temp_path);
            if let Err(e) = std::fs::File::create(&temp_path) {
                return ("500 Internal Server Error", "text/plain", e.to_string().into_bytes());
            }
        }
        let transfer = LanTransfer {
            id: id.clone(),
            direction: "in".into(),
            peer_name: payload.from,
            peer_id: payload.from_id,
            name,
            size: payload.size,
            received: resume_from,
            status: LanTransferStatus::Receiving,
            path: temp_path.to_string_lossy().to_string(),
            mime: payload.mime,
            session_key: session,
            resumable: payload.ver >= 3,
        };
        self.0.controls.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        self.perf_discard(&id);
        self.perf_start(&id);
        self.upsert_transfer(transfer.clone());
        // 后台静默收：offer 到不弹确认，仅推事件给前端刷新进度；收完再发通知。
        self.emit_transfer(&transfer, "lan-offer");
        // 记录必须在 offer 阶段就可见：服务模式下 GUI 每 2s 从共享 DB 轮询，
        // 若等 done 才写 lan_message，大文件会出现“传完才冒出会话”的错觉。
        self.persist_received_message(&transfer).await;
        let stream = payload.ver >= 3;
        #[cfg(test)]
        let stream = stream && !self.0.test_legacy.load(Ordering::Relaxed);
        let ack = OfferAck { ok: true, resume_from: Some(resume_from), stream };
        let body = serde_json::to_vec(&ack).unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
        ("200 OK", "application/json", body)
    }

    /// 收到文本消息：即时推送给前端，并落库供离线恢复与通知去重。
    async fn handle_text(&self, body: &[u8]) -> (&'static str, &'static str, Vec<u8>) {
        let payload: TextPayload = match serde_json::from_slice(body) {
            Ok(p) => p,
            Err(e) => return ("400 Bad Request", "text/plain", e.to_string().into_bytes()),
        };
        let mut msg = LanTextMessage {
            id: if payload.id.trim().is_empty() { random_id() } else { payload.id },
            peer_name: payload.from,
            peer_id: payload.from_id,
            text: payload.text,
            timestamp: now_millis(),
            session_key: String::new(),
            pending: false,
        };
        // V2：文本消息也落库；会话键归一到设备表主键，避免安装 ID 与旧设备 ID 分裂。
        let session = self.canonical_session_key(&msg.peer_id, &msg.peer_name).await;
        msg.session_key = session.clone();
        let deep_link = format!("jc-shell://transfer?open={}", urlencode(&session));
        let notification = if self.0.sink.queues_text_notifications() {
            Some((
                format!("{} 发来消息", msg.peer_name),
                msg.text.clone(),
                deep_link,
                session.clone(),
                msg.timestamp as i64,
            ))
        } else {
            None
        };
        let inserted = match self.persist_text_message(&msg, &session, notification).await {
            Ok(inserted) => inserted,
            Err(e) => {
                tracing::error!("[lan] 文本消息落库失败，要求发送端重试: {e}");
                return ("500 Internal Server Error", "text/plain", b"message not persisted".to_vec());
            }
        };
        if inserted {
            self.0.sink.emit("lan-text", serde_json::to_value(&msg).unwrap_or_default());
        }
        // 服务模式已在同一事务写入通知队列；移动端由原生插件弹通知。
        if inserted && !self.0.sink.queues_text_notifications() {
            self.0.sink.notify(
                format!("{} 发来消息", msg.peer_name),
                msg.text.clone(),
                format!("jc-shell://transfer?open={}", urlencode(&session)),
            );
        }
        ("200 OK", "application/json", br#"{"ok":true}"#.to_vec())
    }

    async fn handle_chunk(&self, query: Option<&str>, body: &[u8]) -> (&'static str, &'static str, Vec<u8>) {
        let (id, offset, resumable) = match parse_query(query) {
            Some(m) if m.contains_key("id") => (
                m.get("id").cloned().unwrap_or_default(),
                m.get("offset").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0),
                m.get("v").and_then(|s| s.parse::<u8>().ok()).unwrap_or(2) >= 3,
            ),
            _ => return ("400 Bad Request", "text/plain", b"missing id".to_vec()),
        };
        if !is_safe_transfer_id(&id) {
            return ("400 Bad Request", "text/plain", b"invalid transfer id".to_vec());
        }
        match self.transfer_by_id(&id) {
            Some(t) if t.direction == "in" && matches!(t.status, LanTransferStatus::Receiving | LanTransferStatus::Paused) => {}
            Some(_) => return ("409 Conflict", "text/plain", b"transfer is not receiving".to_vec()),
            None => return ("404 Not Found", "text/plain", b"unknown transfer".to_vec()),
        }
        let _transfer_guard = self.transfer_write_lock(&id).lock_owned().await;
        if self.wait_if_paused(&id).await.is_err() {
            return ("409 Conflict", "text/plain", b"transfer was cancelled".to_vec());
        }
        let (path, size, received) = match self.transfer_by_id(&id) {
            Some(t) if t.direction == "in" && t.status == LanTransferStatus::Receiving => {
                (std::path::PathBuf::from(t.path), t.size, t.received)
            }
            _ => return ("404 Not Found", "text/plain", b"unknown transfer".to_vec()),
        };
        if self.control_snapshot(&id).cancelled {
            return ("409 Conflict", "text/plain", b"transfer was cancelled".to_vec());
        }
        if body.len() > CHUNK_SIZE {
            return ("413 Payload Too Large", "text/plain", b"chunk too large".to_vec());
        }
        if !chunk_fits_transfer(size, received, offset, body.len(), resumable) {
            return (
                "416 Range Not Satisfiable",
                "text/plain",
                b"chunk exceeds file size".to_vec(),
            );
        }
        use std::io::{Seek, SeekFrom, Write};
        let w0 = Instant::now();
        let write_result = if resumable {
            // v3：offset 是分片在最终文件中的绝对位置。seek 到该偏移覆盖写，
            // 使断开重连后已落盘的分片无需重传（配合 handle_offer 的 resume_from）。
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|mut file| {
                    file.seek(SeekFrom::Start(offset))?;
                    file.write_all(body)
                })
        } else {
            // 老版发送端：offer 已清空 .part，分片按到达顺序 append（忽略 offset）。
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .and_then(|mut file| file.write_all(body))
        };
        if let Err(e) = write_result {
            return ("500 Internal Server Error", "text/plain", e.to_string().into_bytes());
        }
        self.perf_record(&id, body.len() as u64, w0.elapsed(), Duration::ZERO);
        // 以实际写盘结果为准更新进度：v3 用 offset+len 作为绝对已收字节，
        // 老版用累加，避免重传分片时进度被重复计数。
        let received = if resumable {
            offset.saturating_add(body.len() as u64)
        } else {
            received.saturating_add(body.len() as u64)
        };
        if let Some(t) = self.patch_transfer(&id, |t| t.received = received) {
            self.emit_transfer(&t, "lan-progress");
        }
        ("200 OK", "application/json", br#"{"ok":true}"#.to_vec())
    }

    /// 对端通知取消：标记本端入站传输为 Cancelled。
    /// 保留 .part 分片（供后续手动续传），仅把记录状态改为 cancelled。
    fn handle_remote_cancel(&self, query: Option<&str>) -> (&'static str, &'static str, Vec<u8>) {
        let id = match parse_query(query).and_then(|m| m.get("id").cloned()) {
            Some(id) => id,
            None => return ("400 Bad Request", "text/plain", b"missing id".to_vec()),
        };
        if !is_safe_transfer_id(&id) {
            return ("400 Bad Request", "text/plain", b"invalid transfer id".to_vec());
        }
        if let Some(t) = self.patch_transfer(&id, |t| {
            if t.status != LanTransferStatus::Done {
                t.status = LanTransferStatus::Cancelled;
            }
        }) {
            if t.status == LanTransferStatus::Done {
                return ("200 OK", "application/json", br#"{"ok":true}"#.to_vec());
            }
            self.set_cancelled(&id);
            self.perf_discard(&id);
            self.emit_transfer(&t, "lan-cancelled");
        }
        ("200 OK", "application/json", br#"{"ok":true}"#.to_vec())
    }

    async fn handle_done(&self, query: Option<&str>) -> (&'static str, &'static str, Vec<u8>) {
        let id = match parse_query(query).and_then(|m| m.get("id").cloned()) {
            Some(id) => id,
            None => return ("400 Bad Request", "text/plain", b"missing id".to_vec()),
        };
        if !is_safe_transfer_id(&id) {
            return ("400 Bad Request", "text/plain", b"invalid transfer id".to_vec());
        }
        let _transfer_guard = self.transfer_write_lock(&id).lock_owned().await;
        // 先从记录里读出临时路径与目标路径，再落盘改名（避免在闭包里给外部变量赋值）
        let (temp, final_name, expected_size, received) = {
            let list = self.0.transfers.lock().unwrap_or_else(|e| e.into_inner());
            let t = match list.iter().find(|t| t.id == id) {
                Some(t) => t,
                None => return ("404 Not Found", "text/plain", b"unknown transfer".to_vec()),
            };
            if t.direction != "in" {
                return ("409 Conflict", "text/plain", b"transfer is not receiving".to_vec());
            }
            if t.status == LanTransferStatus::Done {
                return ("200 OK", "application/json", br#"{"ok":true}"#.to_vec());
            }
            if t.status != LanTransferStatus::Receiving {
                return ("409 Conflict", "text/plain", b"transfer is not receiving".to_vec());
            }
            let temp = std::path::PathBuf::from(&t.path);
            (temp, t.name.clone(), t.size, t.received)
        };
        let file_len = match std::fs::metadata(&temp) {
            Ok(metadata) => metadata.len(),
            Err(e) => return ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
        };
        if self.control_snapshot(&id).cancelled
            || !received_file_is_complete(expected_size, received, file_len)
        {
            return (
                "409 Conflict",
                "text/plain",
                b"received file size does not match offer".to_vec(),
            );
        }
        let parent = temp.parent().unwrap_or_else(|| std::path::Path::new("."));
        let final_path = match commit_incoming_file(&temp, parent, &final_name) {
            Ok(path) => path,
            Err(e) => return ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
        };
        if let Some(t) = self.patch_transfer(&id, |t| {
            t.path = final_path.to_string_lossy().to_string();
            t.status = LanTransferStatus::Done;
            t.received = t.size;
        }) {
            self.emit_transfer(&t, "lan-done");
            self.perf_finish(&t.id, "接收", &t.name, t.size);
            // 后台静默收策略：文件完整落盘后才通知（桌面 toast / 移动端原生通知），
            // 通知层监听 lan-received 事件，payload 自带 transferId 供 deep-link 定位。
            // V2：同时写入 SQLite 消息表，用户稍后打开 JC Shell 能从库中看到这条历史。
            self.persist_received_message(&t).await;
            self.0.sink.emit("lan-received", serde_json::to_value(&t).unwrap_or_default());
            // 系统通知：服务模式写 lan_notify 队列由通知器弹；GUI 模式 no-op（前端已弹）。
            let session = if t.session_key.is_empty() {
                format!("name:{}", t.peer_name)
            } else {
                t.session_key.clone()
            };
            self.0.sink.notify(
                format!("{} 发来文件", t.peer_name),
                format!("{}（{}）已保存到 JC Shell 文件夹",
                    final_name, format_size(t.size)),
                format!(
                    "jc-shell://transfer?open={}&transfer={}",
                    urlencode(&session),
                    urlencode(&t.id)
                ),
            );
        }
        ("200 OK", "application/json", br#"{"ok":true}"#.to_vec())
    }

    // ===== 发送端 =====

    /// 解析对端当前真正可用的 HTTP 地址。
    ///
    /// 背景：移动端 App 会被系统反复回收重启，HTTP 端口每次变化；PC 端心跳缓存的
    /// 端口可能滞后（设备能被 UDP 发现，但缓存端口已失效 → Connection refused 10061）。
    /// 这里按「心跳缓存端口 → 固定端口」依次用 /health 探测，选第一个真正在线的地址，
    /// 从而不依赖用户手动刷新、也不依赖对端是否已升级到固定端口版本。
    async fn resolve_base(&self, device: &LanDevice, client: &reqwest::Client) -> AppResult<String> {
        match self.probe_reachable_base(&device.ip, device.port, client).await {
            Some((base, port)) => {
                let changed = {
                    let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(cur) = map.get_mut(&device.id)
                        .filter(|cur| cur.ip == device.ip && cur.port == device.port)
                    {
                        let changed = cur.port != port || cur.reachable != Some(true);
                        cur.port = port;
                        cur.health_fails = 0;
                        cur.reachable = Some(true);
                        changed
                    } else {
                        false
                    }
                };
                if changed {
                    self.emit_devices();
                }
                Ok(base)
            }
            None => {
                // 标记不可达，前端灰显该设备，避免反复向僵尸设备发送
                {
                    let mut map = self.0.devices.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(cur) = map.get_mut(&device.id) {
                        cur.reachable = Some(false);
                    }
                }
                self.emit_devices();
                Err(AppError::Http(format!(
                    "无法连接 {}（发现端口 {}，默认端口 {}）。请确认对方互传页已打开。若 Android 运行在兼容环境中，请更新两端以支持手机主动接收。",
                    device.ip, device.port, LAN_HTTP_PORT
                )))
            }
        }
    }

    /// 探测对端真实可用的 HTTP 基址：缓存端口 → 固定端口，返回 (base, 端口)。
    /// 发送与健康检查共用这一份逻辑，确保端口纠正行为一致。
    async fn probe_reachable_base(&self, ip: &str, cached_port: u16, client: &reqwest::Client) -> Option<(String, u16)> {
        let mut candidates: Vec<u16> = vec![cached_port];
        if cached_port != LAN_HTTP_PORT {
            candidates.push(LAN_HTTP_PORT);
        }
        if !candidates.contains(&ANDROID_NATIVE_HTTP_PORT) {
            candidates.push(ANDROID_NATIVE_HTTP_PORT);
        }
        use futures_util::future::join_all;
        let probes = candidates.into_iter().map(|port| {
            let client = client.clone();
            let base = format!("http://{}:{}", ip, port);
            async move {
                if let Ok(resp) = client.get(format!("{base}/health"))
                    .timeout(Duration::from_secs(3)).send().await
                {
                    if resp.status().is_success() { return Some((base, port)); }
                }
                None
            }
        });
        for found in join_all(probes).await {
            if found.is_some() { return found; }
        }
        None
    }

    /// P5：扫描发送方离线暂存，设备恢复可达后用原 transferId 自动补发。
    /// 仅在常驻组件运行时生效（PC 服务 / Android 前台服务；iOS 不支持）。
    async fn scan_outbox_and_resend(&self) {
        use crate::services::lan_outbox;
        let Some(_dispatch) = lan_outbox::claim() else { return };
        let pending = lan_outbox::list_pending();
        if pending.is_empty() { return; }
        for item in pending {
            let Some(device) = self.find_device(&item.device_id).await else { continue };
            if let Some(text) = item.text.as_deref() {
                match self.send_text_payload(&device, &item.id, text).await {
                    Ok(()) => {
                        let _ = lan_outbox::remove(&item.id);
                    }
                    Err(e) => {
                        lan_outbox::mark_attempt(&item.id);
                        tracing::warn!("[lan] 离线文本补发失败({}): {e}", item.device_name);
                    }
                }
                continue;
            }
            if now_millis().saturating_sub(device.last_seen)
                >= peer_device_ttl_millis(&device.platform)
            {
                continue;
            }
            if !std::path::Path::new(&item.path).exists() {
                let _ = lan_outbox::remove(&item.id);
                continue;
            }
            match self.send_file_to(device, &item.path, Some(&item)).await {
                Ok(_) => {
                    // 只删元数据、保留副本：发送端气泡的缩略图还要读这个路径
                    let _ = lan_outbox::finish(&item.id);
                }
                Err(e) => {
                    lan_outbox::mark_attempt(&item.id);
                    tracing::warn!("[lan] 离线补发失败({}): {e}", item.name);
                }
            }
        }
    }

    /// 发送文本消息给指定设备（直连对端 /text 端点）。
    /// 失败时写入共享补发队列；进程重启后仍以同一消息 ID 重试，接收端据此去重。
    pub async fn send_text(&self, device_id: &str, text: &str) -> AppResult<LanTextMessage> {
        let device = self
            .find_device(device_id).await
            .ok_or_else(|| AppError::NotFound("目标设备不存在".into()))?;
        let id = random_id();
        let timestamp = now_millis();
        let session_key = if device.installation_id.trim().is_empty() {
            device.id.clone()
        } else {
            device.installation_id.clone()
        };
        let pending = match self.send_text_payload(&device, &id, text).await {
            Ok(()) => false,
            Err(_) => {
                crate::services::lan_outbox::enqueue_text(
                    device.id.clone(),
                    device.name.clone(),
                    session_key.clone(),
                    text.to_string(),
                    id.clone(),
                )?;
                true
            }
        };
        Ok(LanTextMessage {
            id,
            peer_name: device.name,
            peer_id: device.id,
            text: text.to_string(),
            timestamp,
            session_key,
            pending,
        })
    }

    async fn send_text_payload(&self, device: &LanDevice, id: &str, text: &str) -> AppResult<()> {
        let client = direct_client_for(&device.ip).map_err(|e| AppError::Http(e.to_string()))?;
        let base = self.resolve_base(device, &client).await?;
        let payload = TextPayload {
            id: id.to_string(),
            from: self.0.info.name.clone(),
            from_id: self.0.info.id.clone(),
            text: text.to_string(),
        };
        client
            .post(format!("{base}/text"))
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await
            .map_err(|e| AppError::Http(format!("连接对端失败: {}", describe_http_error(&e))))?
            .error_for_status()
            .map_err(|e| AppError::Http(format!("对端接收失败: {e}")))?;
        Ok(())
    }

    // ===== 传输控制（取消 / 暂停 / 恢复 / 续传）=====

    fn set_cancelled(&self, id: &str) {
        if let Ok(mut map) = self.0.controls.lock() {
            if let Some(ctl) = map.get_mut(id) {
                ctl.cancelled = true;
            } else {
                map.insert(id.to_string(), TransferControl { cancelled: true, paused: false });
            }
        }
    }

    fn control_snapshot(&self, id: &str) -> TransferControl {
        self.0.controls.lock()
            .ok()
            .and_then(|m| m.get(id).copied())
            .unwrap_or_default()
    }

    /// 发送/接收进度循环共用：检查是否取消；暂停时每 200ms 复查一次。
    /// 返回 Err 表示应终止循环（取消）。
    async fn wait_if_paused(&self, id: &str) -> AppResult<()> {
        loop {
            let ctl = self.control_snapshot(id);
            if ctl.cancelled {
                return Err(AppError::Validation("传输已取消".into()));
            }
            if !ctl.paused {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// 取消传输。发送端会通知对端；接收端保留 .part 供续传。
    pub async fn cancel_transfer(&self, id: &str) -> AppResult<()> {
        let t = self.transfer_by_id(id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if t.status == LanTransferStatus::Done {
            return Err(AppError::Validation("已完成的传输无法取消".into()));
        }
        self.set_cancelled(id);
        // 通知对端（入站取消时发送端可能还在推流，双方都停）
        if let Some(peer) = self.list_devices().into_iter().find(|d| d.id == t.peer_id) {
            if let Ok(client) = direct_client_for(&peer.ip) {
                if let Some((base, _)) = self.probe_reachable_base(&peer.ip, peer.port, &client).await {
                    let _ = client.post(format!("{base}/cancel?id={id}"))
                        .timeout(Duration::from_secs(3)).send().await;
                }
            }
        }
        if let Some(t) = self.patch_transfer(id, |t| t.status = LanTransferStatus::Cancelled) {
            self.emit_transfer(&t, "lan-cancelled");
            if t.direction == "out" && t.status == LanTransferStatus::Cancelled {
                let _ = crate::services::lan_outbox::remove(id);
            }
        }
        Ok(())
    }

    /// 暂停传输（仅内存标志；分片循环在下一片前挂起）
    pub fn pause_transfer(&self, id: &str) -> AppResult<()> {
        let t = self.transfer_by_id(id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if t.status != LanTransferStatus::Receiving {
            return Err(AppError::Validation("只有传输中的任务可以暂停".into()));
        }
        {
            let mut map = self.0.controls.lock().unwrap_or_else(|e| e.into_inner());
            let ctl = map.entry(id.to_string()).or_default();
            ctl.paused = true;
        }
        if let Some(t) = self.patch_transfer(id, |t| t.status = LanTransferStatus::Paused) {
            self.emit_transfer(&t, "lan-paused");
        }
        Ok(())
    }

    /// 恢复暂停的传输
    pub fn resume_transfer(&self, id: &str) -> AppResult<()> {
        let t = self.transfer_by_id(id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if t.status != LanTransferStatus::Paused {
            return Err(AppError::Validation("该任务未处于暂停状态".into()));
        }
        {
            let mut map = self.0.controls.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ctl) = map.get_mut(id) {
                ctl.paused = false;
            }
        }
        if let Some(t) = self.patch_transfer(id, |t| t.status = LanTransferStatus::Receiving) {
            self.emit_transfer(&t, "lan-resumed");
        }
        Ok(())
    }

    /// 断点续传：从失败/中断处重发同一文件。
    /// 使用原 transfer id 与已发送字节作为 resume_from，对端 v3 会保留 .part 并从该偏移继续写。
    pub async fn retry_transfer(&self, id: &str) -> AppResult<LanTransfer> {
        let t = self.transfer_by_id(id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if t.direction != "out" {
            return Err(AppError::Validation("仅发送任务支持续传".into()));
        }
        if t.status == LanTransferStatus::Done {
            return Err(AppError::Validation("已完成的传输无需续传".into()));
        }
        let device = self.find_device(&t.peer_id).await
            .ok_or_else(|| AppError::NotFound("目标设备不在线，无法续传".into()))?;
        let was_pending = t.status == LanTransferStatus::Pending;
        let offset = if t.status == LanTransferStatus::Cancelled { 0 } else { t.received };
        let client = direct_client_for(&device.ip).map_err(|e| AppError::Http(e.to_string()))?;
        let base = self.resolve_base(&device, &client).await?;

        // 清除上一次的取消/暂停标志，否则循环会立刻退出
        self.0.controls.lock().unwrap_or_else(|e| e.into_inner()).remove(id);

        let offer = OfferPayload {
            id: t.id.clone(),
            from: self.0.info.name.clone(),
            from_id: self.0.info.id.clone(),
            name: t.name.clone(),
            size: t.size,
            mime: t.mime.clone(),
            ver: 3,
            session_key: self.0.info.id.clone(),
            resume_from: offset,
        };
        self.patch_transfer(id, |x| {
            x.status = LanTransferStatus::Receiving;
            x.received = offset;
        });
        let result = self.push_file(&client, &base, std::path::Path::new(&t.path), &offer, offset).await;
        let succeeded = result.is_ok();
        let final_t = self.patch_transfer(id, |x| {
            if succeeded {
                x.status = LanTransferStatus::Done;
                x.received = x.size;
            } else if self.control_snapshot(id).cancelled {
                x.status = LanTransferStatus::Cancelled;
            } else if was_pending {
                x.status = LanTransferStatus::Pending;
            } else {
                x.status = LanTransferStatus::Failed;
            }
        }).unwrap_or(t);
        self.emit_transfer(&final_t, if succeeded { "lan-send-done" } else { "lan-send-progress" });
        result?;
        Ok(final_t)
    }

    /// 把本机文件发给指定设备（流式分片 POST 到对端 HTTP 服务）
    pub async fn send_file(&self, device_id: &str, path: &str) -> AppResult<LanTransfer> {
        let device = self.find_device(device_id).await
            .ok_or_else(|| AppError::NotFound("目标设备尚未发现".into()))?;
        self.send_file_to(device, path, None).await
    }

    /// 离线补发专用：沿用原 transferId，接收端据此去重，避免同一文件重复送达
    async fn send_file_to(
        &self,
        device: LanDevice,
        path: &str,
        pending: Option<&crate::services::lan_outbox::PendingItem>,
    ) -> AppResult<LanTransfer> {
        let file_path = std::path::PathBuf::from(path);
        let meta = tokio::fs::metadata(&file_path).await?;
        let size = meta.len();
        let raw_name = file_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let name = pending.map_or_else(|| safe_file_name(&raw_name), |item| safe_file_name(&item.name));
        let id = pending.map_or_else(random_id, |item| item.id.clone());
        let mime = pending.map_or_else(|| mime_from_name(&name), |item| item.mime.clone());
        let transfer = LanTransfer {
            id: id.clone(),
            direction: "out".into(),
            peer_name: device.name.clone(),
            peer_id: device.id.clone(),
            name: name.clone(),
            size,
            received: 0,
            status: LanTransferStatus::Receiving,
            path: path.to_string(),
            mime: mime.clone(),
            session_key: safe_session_key(&device.id),
            resumable: true,
        };
        let client = direct_client_for(&device.ip).map_err(|e| AppError::Http(e.to_string()))?;
        // 先落出站气泡并下发 start 事件，让前端立即显示，不被握手/探测耗时阻塞。
        self.upsert_transfer(transfer.clone());
        self.emit_transfer(&transfer, "lan-send-start");
        let direct = match self.resolve_base(&device, &client).await {
            Ok(base) => Some(base),
            Err(_) if supports_mobile_pull(&device.platform, device.file_pull)
                && now_millis().saturating_sub(device.last_seen)
                    < peer_device_ttl_millis(&device.platform) => None,
            Err(e) if self.control_snapshot(&id).cancelled => return Err(e),
            Err(_) if pending.is_none() => {
                let item = crate::services::lan_outbox::enqueue(
                    device.id.clone(),
                    device.name.clone(),
                    device.id.clone(),
                    path,
                    name.clone(),
                    mime.clone(),
                    id.clone(),
                )?;
                let mut pending = transfer.clone();
                pending.status = LanTransferStatus::Pending;
                pending.path = item.path;
                crate::commands::lan_transfer_cmd::persist_pending_transfer(&pending).await?;
                self.upsert_transfer(pending.clone());
                self.emit_transfer(&pending, "lan-send-progress");
                return Ok(pending);
            }
            Err(e) => {
                // 探测即失败：把已下发的 start 气泡置为失败，避免卡在“传输中”。
                let failed = self.patch_transfer(&id, |t| {
                    t.status = LanTransferStatus::Failed;
                }).unwrap_or_else(|| {
                    let mut f = transfer.clone();
                    f.status = LanTransferStatus::Failed;
                    f
                });
                self.emit_transfer(&failed, "lan-send-progress");
                return Err(e);
            }
        };
        let offer = OfferPayload {
            id: id.clone(),
            from: self.0.info.name.clone(),
            from_id: self.0.info.id.clone(),
            name: name.clone(),
            size,
            mime: transfer.mime.clone(),
            ver: 3,
            session_key: self.0.info.id.clone(),
            resume_from: 0,
        };
        let result = match direct {
            Some(base) => self.push_file(&client, &base, &file_path, &offer, 0).await,
            None => match self.queue_file_pull(&device, file_path, offer).await {
                Ok(()) => Ok(()),
                Err(error) if self.control_snapshot(&id).cancelled => Err(error),
                Err(_) if pending.is_none() => {
                    let item = crate::services::lan_outbox::enqueue(
                        device.id.clone(),
                        device.name.clone(),
                        device.id.clone(),
                        path,
                        name.clone(),
                        mime.clone(),
                        id.clone(),
                    )?;
                    let mut waiting = transfer.clone();
                    waiting.status = LanTransferStatus::Pending;
                    waiting.path = item.path;
                    crate::commands::lan_transfer_cmd::persist_pending_transfer(&waiting).await?;
                    self.upsert_transfer(waiting.clone());
                    self.emit_transfer(&waiting, "lan-send-progress");
                    return Ok(waiting);
                }
                Err(error) => Err(error),
            },
        };
        let succeeded = result.is_ok();
        let final_t = self.patch_transfer(&id, |t| {
            if succeeded {
                t.status = LanTransferStatus::Done;
                t.received = size;
            } else if self.control_snapshot(&id).cancelled {
                t.status = LanTransferStatus::Cancelled;
            } else {
                t.status = if pending.is_some() { LanTransferStatus::Pending } else { LanTransferStatus::Failed };
            }
        }).unwrap_or(transfer);
        self.emit_transfer(&final_t, if succeeded { "lan-send-done" } else { "lan-send-progress" });
        result?;
        Ok(final_t)
    }

    async fn push_file(
        &self,
        client: &reqwest::Client,
        base: &str,
        file_path: &std::path::Path,
        offer: &OfferPayload,
        requested_offset: u64,
    ) -> AppResult<()> {
        let id = &offer.id;
        self.perf_start(id);
        let resp = client
            .post(format!("{base}/offer"))
            .json(offer)
            .send()
            .await
            .map_err(|e| AppError::Http(format!(
                "发送失败({base}): {}。已自动探测过缓存端口与固定端口，若仍失败请确认手机端互传在后台保活运行（通知常驻）、双方同版本同 WiFi。"
            , describe_http_error(&e))))?;
        if !resp.status().is_success() {
            return Err(AppError::Http(format!("对端拒绝接收: {}", resp.status())));
        }
        // v3 应答给出接收端实际续传偏移；老版返回 {"ok":true} → 解析为 0。
        let ack: OfferAck = resp.json().await.unwrap_or(OfferAck {
            ok: true,
            resume_from: None,
            stream: false,
        });
        let mut sent = resumable_offer_offset(offer.ver, requested_offset, offer.size, ack.resume_from);

        // 2) 分片流式上传（从续传偏移开始读）
        use tokio::io::AsyncSeekExt;
        let mut file = tokio::fs::File::open(file_path).await?;
        if sent > 0 {
            file.seek(std::io::SeekFrom::Start(sent)).await?;
            self.patch_transfer(id, |t| t.received = sent);
        }
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            // 暂停挂起 / 取消退出：每片发送前检查，用户点终止后最多一片延迟生效。
            self.wait_if_paused(id).await?;
            let r0 = Instant::now();
            let n = file.read(&mut buf).await?;
            let read_t = r0.elapsed();
            if n == 0 {
                break;
            }
            let n0 = Instant::now();
            // v3 是覆盖写语义，同一 offset 重试不会重复追加；手机切后台/前台时
            // 47779 服务瞬时切换最容易让单片请求失败，这里做短重试并把错误链展开。
            // Bytes is reference-counted, so retries reuse the same allocation instead
            // of copying a full chunk for every attempt.
            let body = Bytes::copy_from_slice(&buf[..n]);
            let mut last_error = String::new();
            let mut resp = None;
            for attempt in 0..3u8 {
                match client
                    .post(format!("{base}/chunk?id={id}&offset={sent}&v=3"))
                    .header("content-type", "application/octet-stream")
                    .body(body.clone())
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => { resp = Some(r); break }
                    Ok(r) => last_error = format!("对端拒绝接收文件分片: {}", r.status()),
                    Err(e) => last_error = describe_http_error(&e),
                }
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
                }
            }
            let _resp = resp.ok_or_else(|| AppError::Http(format!(
                "传输中断（同分片已重试 3 次）: {last_error}"
            )))?;
            let net_t = n0.elapsed();
            sent += n as u64;
            self.perf_record(id, n as u64, read_t, net_t);
            if let Some(t) = self.patch_transfer(id, |t| t.received = sent) {
                self.emit_transfer(&t, "lan-send-progress");
            }
        }

        // 3) done（取消后不收尾，否则对端会把半截 .part 改名成完整文件）
        if self.control_snapshot(id).cancelled {
            return Err(AppError::Validation("传输已取消".into()));
        }
        let mut done = false;
        let mut last_done_error = String::new();
        for attempt in 0..3u8 {
            match client.post(format!("{base}/done?id={id}")).send().await {
                Ok(resp) if resp.status().is_success() => {
                    done = true;
                    break;
                }
                Ok(resp) => {
                    return Err(AppError::Http(format!("对端收尾失败: {}", resp.status())));
                }
                Err(error) => {
                    last_done_error = describe_http_error(&error);
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(200 * (attempt as u64 + 1))).await;
                    }
                }
            }
        }
        if !done {
            return Err(AppError::Http(format!("收尾失败（已重试 3 次）: {last_done_error}")));
        }

        self.perf_finish(id, "push发送", &offer.name, offer.size);
        Ok(())
    }

    /// 保存接收完成的文件到用户指定路径
    pub async fn save_as(&self, id: &str, target: &str) -> AppResult<String> {
        let transfer = self
            .list_transfers()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if transfer.status != LanTransferStatus::Done || transfer.direction != "in" {
            return Err(AppError::Validation("文件尚未接收完成".into()));
        }
        let target_path = std::path::PathBuf::from(target);
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        tokio::fs::copy(&transfer.path, &target_path).await?;
        Ok(target_path.to_string_lossy().to_string())
    }

    /// 图片保存到系统「图片」目录（移动端为应用可访问的图片子目录）
    pub async fn save_to_gallery(&self, id: &str) -> AppResult<String> {
        let transfer = self
            .list_transfers()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        if transfer.status != LanTransferStatus::Done {
            return Err(AppError::Validation("文件尚未接收完成".into()));
        }
        let base = dirs::picture_dir()
            .unwrap_or_else(|| crate::common::paths::app_data_dir().join("Pictures"))
            .join("JC Shell");
        std::fs::create_dir_all(&base)?;
        let target = base.join(&transfer.name);
        tokio::fs::copy(&transfer.path, &target).await?;
        Ok(target.to_string_lossy().to_string())
    }

    /// 获取接收完成文件的本地路径（供前端预览 / opener 打开）
    pub fn local_path(&self, id: &str) -> AppResult<String> {
        let transfer = self
            .list_transfers()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        Ok(transfer.path)
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::{
        chunk_fits_transfer, commit_incoming_file, is_safe_transfer_id, received_file_is_complete,
        resolve_offer_offset, resumable_offer_offset, supports_heartbeat_version,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir() -> std::path::PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("jc-lan-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn transfer_id_is_limited_to_safe_filename_characters() {
        assert!(is_safe_transfer_id("0123456789abcdef0123456789abcdef"));
        assert!(is_safe_transfer_id("legacy_id-1"));
        assert!(!is_safe_transfer_id(""));
        assert!(!is_safe_transfer_id("../outside"));
        assert!(!is_safe_transfer_id("C:stream"));
        assert!(!is_safe_transfer_id(&"a".repeat(65)));
    }

    #[test]
    fn heartbeat_versions_one_through_five_are_supported() {
        for version in 1..=5 {
            assert!(supports_heartbeat_version(version), "version {version}");
        }
        assert!(!supports_heartbeat_version(0));
        assert!(!supports_heartbeat_version(6));
    }

    #[test]
    fn chunk_range_must_fit_declared_file_size() {
        assert!(chunk_fits_transfer(10, 4, 4, 6, true));
        assert!(chunk_fits_transfer(10, 10, 4, 6, true));
        assert!(!chunk_fits_transfer(10, 4, 5, 1, true));
        assert!(!chunk_fits_transfer(10, 4, 5, 6, true));
        assert!(chunk_fits_transfer(10, 4, 0, 6, false));
        assert!(!chunk_fits_transfer(10, 8, 0, 3, false));
        assert!(!chunk_fits_transfer(10, 0, u64::MAX, 1, true));
    }

    #[test]
    fn completion_requires_matching_received_and_disk_sizes() {
        assert!(received_file_is_complete(10, 10, 10));
        assert!(!received_file_is_complete(10, 9, 10));
        assert!(!received_file_is_complete(10, 10, 9));
        assert!(!received_file_is_complete(10, 11, 11));
    }

    #[test]
    fn resume_progress_comes_from_the_part_file_and_requested_offset() {
        assert_eq!(resumable_offer_offset(3, 0, 100, Some(80)), 0);
        assert_eq!(resumable_offer_offset(3, 40, 100, Some(80)), 80);
        assert_eq!(resumable_offer_offset(3, 90, 100, Some(80)), 0);
        assert_eq!(resumable_offer_offset(3, 40, 100, None), 0);
        assert_eq!(resumable_offer_offset(2, 40, 100, Some(80)), 0);
    }

    #[test]
    fn legacy_offer_without_confirmation_restarts_at_zero() {
        assert_eq!(resolve_offer_offset(Some(0), 100), 0);
        assert_eq!(resolve_offer_offset(Some(60), 100), 60);
        assert_eq!(resolve_offer_offset(None, 100), 0);
        assert_eq!(resolve_offer_offset(Some(120), 100), 0);
    }

    #[test]
    fn mobile_pull_requires_an_advertised_receiver() {
        assert!(super::supports_mobile_pull("HarmonyOS", true));
        assert!(super::supports_mobile_pull("android", true));
        assert!(!super::supports_mobile_pull("HarmonyOS", false));
        assert!(!super::supports_mobile_pull("Windows", true));
    }

    #[test]
    fn concurrent_same_name_commits_never_replace_existing_file() {
        let dir = test_dir();
        let first_temp = dir.join("first.part");
        let second_temp = dir.join("second.part");
        std::fs::write(&first_temp, b"first").unwrap();
        std::fs::write(&second_temp, b"second").unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let first_barrier = barrier.clone();
        let first_dir = dir.clone();
        let first_thread = std::thread::spawn(move || {
            first_barrier.wait();
            commit_incoming_file(&first_temp, &first_dir, "report.txt").unwrap()
        });
        let second_barrier = barrier.clone();
        let second_dir = dir.clone();
        let second_thread = std::thread::spawn(move || {
            second_barrier.wait();
            commit_incoming_file(&second_temp, &second_dir, "report.txt").unwrap()
        });
        let first = first_thread.join().unwrap();
        let second = second_thread.join().unwrap();

        assert_ne!(first, second);
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        assert_eq!(std::fs::read(second).unwrap(), b"second");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

fn parse_query(query: Option<&str>) -> Option<HashMap<String, String>> {
    let mut map = HashMap::new();
    for pair in query?.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    Some(map)
}

fn mime_from_name(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" | "json" | "csv" => "text/plain",
        "html" | "htm" => "text/html",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

async fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: keep-alive\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}
