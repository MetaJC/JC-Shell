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

//! 局域网互传 Tauri Commands（社区版功能）
//! 作者：JC

use std::sync::{Arc, Mutex};
use std::time::Duration;
use serde::{Deserialize, Serialize};

/// 资源管理器右键菜单传入的待发送文件路径（进程内队列，取走即清空）。
/// 多选文件时 Windows 可能启动多个进程并分别回调，也可能是单进程追加 argv，
/// 因此必须使用追加式队列，不能覆盖，否则只剩最后一个文件。
static PENDING_SEND_PATHS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PENDING_DEEP_LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 路径去重键：Windows 大小写不敏感，统一斜杠；无法规范化时按原字符串比较。
fn send_path_key(path: &str) -> String {
    let canonical = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    let normalized = canonical.replace('/', "\\").to_lowercase();
    normalized
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanNotificationStatus {
    pub permission_granted: bool,
    pub channel_importance: i32,
    pub dnd_active: bool,
}

#[tauri::command]
pub fn lan_notification_status(app: tauri::AppHandle) -> Option<LanNotificationStatus> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive().notification_status().ok()
            .and_then(|value| serde_json::from_value(value).ok())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = &app;
        None
    }
}

#[tauri::command]
pub fn lan_open_notification_settings(app: tauri::AppHandle, dnd: bool) -> bool {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive().open_notification_settings(dnd).is_ok()
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, dnd);
        false
    }
}

pub fn queue_deep_link(url: String) {
    if let Ok(mut guard) = PENDING_DEEP_LINKS.lock() {
        if !guard.contains(&url) {
            guard.push(url);
        }
    }
}

#[tauri::command]
pub fn lan_take_pending_deep_links(app: tauri::AppHandle) -> Vec<String> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        if let Ok(urls) = app.lan_keepalive().take_pending_deep_links() {
            if let Ok(mut guard) = PENDING_DEEP_LINKS.lock() {
                for url in urls {
                    if !guard.contains(&url) {
                        guard.push(url);
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = &app;
    PENDING_DEEP_LINKS.lock().ok().map(|mut links| std::mem::take(&mut *links)).unwrap_or_default()
}

/// 由启动参数 / 单实例回调入队；多进程回调按路径去重后全部追加。
pub fn queue_send_paths(paths: Vec<String>) {
    if let Ok(mut guard) = PENDING_SEND_PATHS.lock() {
        for path in paths {
            if path.trim().is_empty() { continue; }
            let key = send_path_key(&path);
            if guard.iter().any(|existing| send_path_key(existing) == key) { continue; }
            guard.push(path);
        }
    }
}

/// 前端取走全部待发送路径（只消费一次）
#[tauri::command]
pub fn lan_take_pending_send() -> Vec<String> {
    PENDING_SEND_PATHS.lock().ok()
        .map(|mut guard| std::mem::take(&mut *guard))
        .unwrap_or_default()
}

use tauri::AppHandle;
#[cfg(target_os = "android")]
use tauri::Manager;

use crate::common::{AppError, AppResult};
use crate::repositories::setting_repo::SettingRepository;
use crate::services::lan_transfer::{
    LanSelfInfo, LanService, LanStatus, LanTransfer, LanTransferStatus, random_id_public, safe_file_name,
};
use crate::services::lan_outbox;

/// P5：目标设备离线时把文件暂存到发送方共享目录，待对方上线由常驻组件自动补发。
/// 返回一条状态为 Pending 的传输记录，前端将其显示为「等待对方上线」。
#[tauri::command]
pub async fn lan_queue_offline_file(
    device_id: String,
    device_name: String,
    source: String,
    name: String,
    mime: String,
) -> AppResult<LanTransfer> {
    let id = random_id_public();
    // 整文件复制到暂存目录是阻塞 IO，放到阻塞线程池，避免拖住 WebView 的命令响应
    // 与互传心跳/事件循环。
    let q_device = device_id.clone();
    let q_device_name = device_name.clone();
    let q_source = source.clone();
    let q_file_name = name.clone();
    let q_mime = mime.clone();
    let q_id = id.clone();
    let item = tokio::task::spawn_blocking(move || {
        lan_outbox::enqueue(
            q_device.clone(),
            q_device_name,
            q_device,
            &q_source,
            q_file_name,
            q_mime,
            q_id,
        )
    })
    .await
    .map_err(|e| AppError::Internal(format!("暂存任务启动失败: {e}")))?
    .map_err(|e| AppError::Internal(format!("暂存文件失败: {e}")))?;
    let transfer = pending_transfer(item, mime);
    persist_pending_transfer(&transfer).await?;
    Ok(transfer)
}

fn pending_transfer(item: lan_outbox::PendingItem, mime: String) -> LanTransfer {
    LanTransfer {
        id: item.id,
        direction: "out".into(),
        peer_name: item.device_name,
        peer_id: item.device_id.clone(),
        name: item.name,
        size: item.size,
        received: 0,
        status: LanTransferStatus::Pending,
        path: item.path,
        mime,
        session_key: item.device_id,
        resumable: true,
    }
}

pub(crate) async fn persist_pending_transfer(transfer: &LanTransfer) -> AppResult<()> {
    let pool = shared_lan_pool()
        .ok_or_else(|| crate::common::AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    repo.upsert_transfer(
        &transfer.id,
        &transfer.direction,
        &transfer.peer_id,
        &transfer.name,
        transfer.size as i64,
        0,
        "pending",
        &transfer.path,
        &transfer.session_key,
        now,
    )
    .await?;
    repo.insert_message(
        &transfer.id,
        &transfer.session_key,
        "out",
        "file",
        &transfer.peer_id,
        &transfer.peer_name,
        "",
        &serde_json::to_string(transfer)?,
        now,
    )
    .await
    .map(|_| ())
}

/// P5：移动端选图/拍照拿到的是字节，直接入暂存队列（无需前端先落盘）
#[tauri::command]
pub async fn lan_queue_offline_bytes(
    device_id: String,
    device_name: String,
    name: String,
    mime: String,
    data_base64: String,
) -> AppResult<LanTransfer> {
    use base64::Engine;
    // base64 解码 + 落盘是 CPU/IO 密集操作，不能占着 async 运行时线程，
    // 否则移动端大图会让整个命令通道卡住（表现就是点发送后 APP 假死）。
    let bytes = tokio::task::spawn_blocking(move || -> AppResult<Vec<u8>> {
        base64::engine::general_purpose::STANDARD
            .decode(&data_base64)
            .map_err(|e| crate::common::AppError::Validation(format!("文件数据无效: {e}")))
    })
    .await
    .map_err(|e| crate::common::AppError::Internal(format!("文件解码任务失败: {e}")))??;
    let id = random_id_public();
    let tmp = crate::common::paths::writable_temp_dir().join(format!("jc-offline-{id}"));
    let tmp_write = tmp.clone();
    tokio::task::spawn_blocking(move || std::fs::write(&tmp_write, &bytes))
        .await
        .map_err(|e| crate::common::AppError::Internal(format!("文件暂存任务失败: {e}")))??;
    let result = lan_outbox::enqueue(
        device_id.clone(), device_name, device_id, &tmp.to_string_lossy(), name, mime.clone(), id,
    );
    let _ = std::fs::remove_file(&tmp);
    let transfer = pending_transfer(result?, mime);
    persist_pending_transfer(&transfer).await?;
    Ok(transfer)
}

/// 离线暂存保留天数（1~30，默认 7）
#[tauri::command]
pub fn lan_outbox_retention_days() -> u32 { lan_outbox::retention_days() as u32 }

#[tauri::command]
pub fn lan_set_outbox_retention_days(days: u32) -> AppResult<()> {
    lan_outbox::set_retention_days(days as u64)
}

/// 桌面消息系统通知开关：仅「在软件运行时开启通知」，独立通知器进程读取同一共享文件
#[tauri::command]
pub fn lan_set_notify_prefs(in_running: bool) -> AppResult<()> {
    crate::services::lan_notify_pref::set_in_running(in_running)
}

/// 启动互传服务的内核实现（供命令与后台模式共用）
pub async fn lan_start_inner(app: &AppHandle) -> AppResult<LanSelfInfo> {
    // V2：先初始化共享 DB（SYSTEM 服务与用户 GUI 共用同一份历史）
    let db_started = std::time::Instant::now();
    init_shared_lan_pool().await?;
    tracing::info!("[lan] 共享 DB 初始化耗时 {}ms", db_started.elapsed().as_millis());
    // 单例构造含同步系统调用（Android 读设备名等），installation_id 是同步 JNI 往返；
    // 冷启动 CPU 饱和时这些同步操作若跑在异步运行时线程上会卡住整个命令通道数秒
    // （冷启动首点互传卡 3~5 秒的根因），统一放到阻塞线程池执行。
    let app_for_init = app.clone();
    let service = tokio::task::spawn_blocking(move || {
        #[cfg(mobile)]
        {
            use tauri_plugin_lan_keepalive::LanKeepAliveExt;
            if let Ok(id) = app_for_init.lan_keepalive().installation_id() {
                crate::services::lan_transfer::set_mobile_installation_id(id);
            }
        }
        let singleton_started = std::time::Instant::now();
        let service = LanService::get_or_init(&app_for_init);
        tracing::info!("[lan] 服务单例构造耗时 {}ms", singleton_started.elapsed().as_millis());
        service
    })
    .await
    .map_err(|e| AppError::Internal(format!("互传服务初始化任务失败: {e}")))?;
    let start_started = std::time::Instant::now();
    let info = service.start().await?;
    tracing::info!("[lan] 服务启动耗时 {}ms", start_started.elapsed().as_millis());
    Ok(info)
}

/// 启动互传服务（UDP 发现 + HTTP 文件服务），返回本机信息
#[tauri::command]
pub async fn lan_start(app: AppHandle) -> AppResult<LanSelfInfo> {
    lan_start_inner(&app).await
}

/// 停止互传服务
#[tauri::command]
pub async fn lan_stop() -> AppResult<()> {
    let service = LanService::get()?;
    service.stop();
    Ok(())
}

/// 下发「切到后台后保持互传连接」用户设置（移动端）。保活服务的实际启停由
/// Rust 按前后台状态 + 在途传输统一裁决（evaluate_keepalive），前端只同步开关值。
#[tauri::command]
pub async fn lan_keepalive_config(app: AppHandle, bg_enabled: bool) -> AppResult<()> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let _ = app.lan_keepalive().set_keepalive_config(bg_enabled).await;
    }
    LanService::get_or_init(&app).set_keepalive_background(bg_enabled);
    Ok(())
}

/// 打开厂商自启动管理页（MIUI 等国产 ROM 自启动拦截会影响进程重启与开机恢复）
#[tauri::command]
pub async fn lan_open_autostart_settings(app: AppHandle) -> AppResult<()> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .open_autostart_settings()
            .await
            .map_err(|e| AppError::Internal(format!("打开自启动设置失败: {e}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(())
    }
}

/// 当前状态（本机信息 + 在线设备 + 传输记录）
#[tauri::command]
pub async fn lan_status(app: AppHandle) -> AppResult<LanStatus> {
    Ok(LanService::get_or_init(&app).status())
}

/// 在线设备列表
#[tauri::command]
pub async fn lan_devices(app: AppHandle) -> AppResult<Vec<crate::services::lan_transfer::LanDevice>> {
    Ok(LanService::get_or_init(&app).list_devices())
}

/// 传输记录列表
#[tauri::command]
pub async fn lan_transfers(app: AppHandle) -> AppResult<Vec<LanTransfer>> {
    Ok(LanService::get_or_init(&app).list_transfers())
}

/// 发送本机文件给指定设备
#[tauri::command]
pub async fn lan_send_file(
    app: AppHandle,
    device_id: String,
    path: String,
) -> AppResult<LanTransfer> {
    LanService::get_or_init(&app).send_file(&device_id, &path).await
}

/// 诊断本机互传服务状态：本机信息 + 本地 HTTP 服务自检
#[tauri::command]
pub async fn lan_diag(app: AppHandle) -> AppResult<serde_json::Value> {
    use crate::services::lan_transfer::LanService;
    let svc = LanService::get_or_init(&app);
    let info = svc.info();
    let client = reqwest::Client::builder().no_proxy().build()
        .map_err(|e| crate::common::AppError::Http(e.to_string()))?;
    let health = match client.get(format!("http://127.0.0.1:{}/health", info.port)).send().await {
        Ok(r) => format!("OK (HTTP {})", r.status()),
        Err(e) => format!("FAIL: {e}"),
    };
    // 关键：用本机局域网 IP 自检。回环 OK 但局域网 IP 不通 = 服务只绑了 127.0.0.1
    // （或被系统防火墙限制），这正是对端能发现 UDP 心跳却连不上 HTTP 的典型原因。
    let lan_health = if info.port > 0 && !info.ip.is_empty() {
        match client.get(format!("http://{}:{}/health", info.ip, info.port)).send().await {
            Ok(r) => format!("OK (HTTP {})", r.status()),
            Err(e) => format!("FAIL: {}", crate::services::lan_transfer::describe_http_error(&e)),
        }
    } else {
        "N/A (服务未启动)".to_string()
    };
    let ifaces = crate::services::lan_transfer::local_ipv4_addrs_for_diag();
    Ok(serde_json::json!({
        "self": info,
        "localHttpHealth": health,
        "localLanHealth": lan_health,
        "localIfaces": ifaces,
        "hint": "本机 HTTP 自检只检查手机或电脑能否访问自己的服务。即使两项自检都通过，系统或 Android 兼容环境仍可能阻止其他设备连接此端口。对端探测只反映本机到对端的直连结果。"
    }))
}

/// 探测对端 TCP 端口可达性（区分 refused / timeout）。
/// 与发送链路一致：若存在同网段本地网卡，则绑定该源地址探测，避免多网卡选错出口。
#[tauri::command]
pub async fn lan_probe(host: String, port: u16) -> AppResult<String> {
    use std::net::SocketAddr;
    use tokio::net::TcpSocket;
    use tokio::time::timeout;

    let src = crate::services::lan_transfer::local_ip_in_subnet_of(&host);
    let addr: SocketAddr = match format!("{host}:{port}").parse() {
        Ok(a) => a,
        Err(e) => return Ok(format!("地址无效 {host}:{port}: {e}")),
    };
    let src_note = src.map(|ip| format!(" [源地址 {ip}]")).unwrap_or_default();

    let attempt = async move {
        let socket = TcpSocket::new_v4()?;
        if let Some(ip) = src {
            socket.bind(SocketAddr::from((ip, 0)))?;
        }
        socket.connect(addr).await.map(|_| ())
    };

    match timeout(Duration::from_secs(3), attempt).await {
        Ok(Ok(_)) => Ok(format!("REACHABLE {host}:{port}{src_note}")),
        Ok(Err(e)) => Ok(format!("REFUSED/UNREACHABLE {host}:{port}{src_note}: {e}")),
        Err(_) => Ok(format!("TIMEOUT {host}:{port}{src_note} (可能被后台冻结或防火墙拦截)")),
    }
}

/// 发送文本消息给指定设备
#[tauri::command]
pub async fn lan_send_text(
    app: AppHandle,
    device_id: String,
    text: String,
) -> AppResult<crate::services::lan_transfer::LanTextMessage> {
    LanService::get_or_init(&app).send_text(&device_id, &text).await
}

/// 把本机测速诊断日志（lan-perf.log）作为文本消息发送给指定设备。
/// 仅取末尾 300 行 / 256KB，避免文本载荷过大。
#[tauri::command]
pub async fn lan_send_perf_log(
    app: AppHandle,
    device_id: String,
) -> AppResult<crate::services::lan_transfer::LanTextMessage> {
    let path = crate::common::paths::perf_log_file();
    let raw = tokio::fs::read_to_string(&path)
        .await
        .map_err(|_| AppError::Validation("本机暂无测速日志，请先跑一次文件传输".into()))?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err(AppError::Validation("本机测速日志为空".into()));
    }
    const MAX_LINES: usize = 300;
    const MAX_BYTES: usize = 256 * 1024;
    let mut lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() > MAX_LINES {
        lines = lines[lines.len() - MAX_LINES..].to_vec();
    }
    let mut body = lines.join("\n");
    if body.len() > MAX_BYTES {
        body = body[body.len() - MAX_BYTES..].to_string();
    }
    let self_name = LanService::get_or_init(&app).info().name;
    let payload = format!("[测速日志] 本机 {self_name} 记录（末尾 {} 行）：\n{body}", lines.len());
    LanService::get_or_init(&app).send_text(&device_id, &payload).await
}

/// 打开本机测速诊断日志文件（桌面端用系统默认程序；移动端走原生 FileProvider）。
#[tauri::command]
pub async fn lan_open_perf_log(app: AppHandle) -> AppResult<()> {
    let path = crate::common::paths::perf_log_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !path.exists() {
        std::fs::write(&path, "")?;
    }
    let path_str = path.to_string_lossy().into_owned();
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .open_file(path_str, "text/plain".to_string())
            .map_err(|e| AppError::Internal(format!("打开日志失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_path(path_str, None::<&str>)
            .map_err(|e| AppError::Internal(format!("打开日志失败: {e}")))
    }
}

/// 选择要发送的文件（桌面端走原生对话框；移动端返回 None，改走 lan_send_bytes）
#[tauri::command]
pub fn lan_pick_file() -> AppResult<Option<String>> {
    #[cfg(desktop)]
    {
        Ok(rfd::FileDialog::new().set_title("选择要发送的文件").pick_file().map(|p| p.to_string_lossy().to_string()))
    }
    #[cfg(mobile)]
    {
        Ok(None)
    }
}

/// 移动端发送：前端 <input type=file> 读出的字节(base64) 落入持久缓存后直连对端。
/// 复用现有移动端文件选择链路（useFileDrag 的 base64 IPC），不引入 fs 插件。
#[tauri::command]
pub async fn lan_send_bytes(
    app: AppHandle,
    device_id: String,
    file_name: String,
    data_base64: String,
) -> AppResult<LanTransfer> {
    use base64::Engine;
    let name = crate::services::lan_transfer::safe_file_name(&file_name);
    let name = if name.is_empty() {
        "file".to_string()
    } else {
        name
    };
    // 完成事件和 SQLite 从发送开始就记录同一路径，避免事后复制导致旧临时路径覆盖持久路径。
    // 解码与写盘放到阻塞线程池，避免大图把 Tauri 命令通道堵死。
    let (cached, cached_path) = tokio::task::spawn_blocking(move || -> AppResult<(std::path::PathBuf, String)> {
        let data = base64::engine::general_purpose::STANDARD
            .decode(data_base64.as_bytes())
            .map_err(|e| crate::common::AppError::Validation(format!("文件数据解码失败: {e}")))?;
        let cache_dir = crate::common::paths::app_data_dir()
            .join("lan-outbox")
            .join(format!(
                "send-{}",
                crate::services::lan_transfer::random_id_public()
            ));
        std::fs::create_dir_all(&cache_dir)?;
        let cached = cache_dir.join(name);
        std::fs::write(&cached, &data)?;
        let cached_path = cached.to_string_lossy().into_owned();
        Ok((cached, cached_path))
    })
    .await
    .map_err(|e| crate::common::AppError::Internal(format!("文件落盘任务失败: {e}")))??;
    let result = LanService::get_or_init(&app)
        .send_file(&device_id, &cached_path)
        .await;
    match result {
        Ok(transfer) => {
            if transfer.path != cached_path {
                let _ = tokio::fs::remove_file(&cached).await;
                if let Some(dir) = cached.parent() { let _ = tokio::fs::remove_dir(dir).await; }
            }
            Ok(transfer)
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&cached).await;
            if let Some(dir) = cached.parent() { let _ = tokio::fs::remove_dir(dir).await; }
            Err(e)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LanSaveTarget {
    Local { path: String },
    Android { uri: String },
}

/// 选择另存为路径：桌面端使用本地路径，Android 使用系统文件选择器返回 content URI。
#[tauri::command]
pub fn lan_pick_save_path(app: AppHandle, default_name: String, mime: Option<String>) -> AppResult<Option<LanSaveTarget>> {
    #[cfg(desktop)]
    {
        let _ = (&app, mime);
        Ok(rfd::FileDialog::new()
            .set_title("另存为")
            .set_file_name(&default_name)
            .save_file()
            .map(|path| LanSaveTarget::Local { path: path.to_string_lossy().to_string() }))
    }
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .pick_save_path(default_name, mime.unwrap_or_default())
            .map(|picked| picked.map(|picked| LanSaveTarget::Android { uri: picked.uri }))
            .map_err(|e| AppError::Internal(format!("选择保存位置失败: {e}")))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (&app, default_name, mime);
        Ok(None)
    }
}

/// 视频预览：封面 data URL 或应用内播放所需 content:// URI
///
/// 必须是 async：原生侧封面解码在后台线程（主线程解码会冻住整个界面），
/// 同步命令会阻塞调用方等结果。前端的封面请求是逐条并发发出的，同步会造成排队。
#[tauri::command]
pub async fn lan_video_data(app: AppHandle, path: String, thumbnail: bool, max_px: Option<i32>) -> AppResult<String> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .video_data(path, thumbnail, max_px.unwrap_or(360))
            .await
            .map_err(|e| AppError::Internal(format!("视频预览失败: {e}")))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path, thumbnail, max_px);
        Err(AppError::Validation("当前平台不支持视频预览".into()))
    }
}

/// 桌面端抽取视频真实封面，返回 JPEG data URL。
/// WebView 不支持 H.265/AV1 时 canvas 抽帧只会得到黑图，所以桌面统一走原生解码：
/// Windows 用 WPF MediaPlayer + RenderTargetBitmap（底层是系统 Media Foundation），
/// 其它平台优先调用 ffmpeg（如果 PATH 中存在）。
#[tauri::command]
pub async fn lan_video_thumbnail(path: String, max_px: Option<i32>) -> AppResult<String> {
    crate::common::blocking::run(move || video_thumbnail_inner(&path, max_px.unwrap_or(360).clamp(160, 960))).await
}

fn video_thumbnail_inner(path: &str, max_px: i32) -> AppResult<String> {
    use base64::Engine;
    let meta = std::fs::metadata(path)
        .map_err(|e| AppError::NotFound(format!("视频文件不存在: {e}")))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(AppError::Validation("视频文件为空".into()));
    }
    let b64 = base64::engine::general_purpose::STANDARD;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let encoded_path = b64.encode(path.as_bytes());
        let script = format!(r#"
$ErrorActionPreference = 'Stop'
$path = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded_path}'))
$maxPx = {max_px}
if (-not (Test-Path -LiteralPath $path)) {{ throw '视频文件不存在' }}
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
$player = New-Object System.Windows.Media.MediaPlayer
$player.Open([Uri]([System.IO.Path]::GetFullPath($path)))
$player.IsMuted = $true
$deadline = (Get-Date).AddSeconds(8)
while (-not $player.NaturalDuration.HasTimeSpan -and (Get-Date) -lt $deadline) {{ Start-Sleep -Milliseconds 100 }}
if (-not $player.NaturalDuration.HasTimeSpan) {{ throw '读取视频时长超时' }}
$seconds = $player.NaturalDuration.TimeSpan.TotalSeconds
$seek = [Math]::Min([Math]::Max($seconds / 10.0, 0.2), 2.0)
if ($seek -lt $seconds) {{ $player.Position = [TimeSpan]::FromSeconds($seek) }}
Start-Sleep -Milliseconds 700
$vw = [double]$player.NaturalVideoWidth
$vh = [double]$player.NaturalVideoHeight
if ($vw -le 0 -or $vh -le 0) {{ throw '视频无可解码画面' }}
$scale = $maxPx / [Math]::Max($vw, $vh)
if ($scale -gt 1) {{ $scale = 1 }}
$w = [int][Math]::Max(16, [Math]::Round($vw * $scale))
$h = [int][Math]::Max(16, [Math]::Round($vh * $scale))
$visual = New-Object System.Windows.Media.DrawingVisual
$dc = $visual.RenderOpen()
$brush = New-Object System.Windows.Media.VisualBrush($player)
$brush.Stretch = [System.Windows.Media.Stretch]::Uniform
$brush.AlignmentX = [System.Windows.Media.AlignmentX]::Center
$brush.AlignmentY = [System.Windows.Media.AlignmentY]::Center
$dc.DrawRectangle($brush, $null, (New-Object System.Windows.Rect(0, 0, $w, $h)))
$dc.Close()
$bmp = New-Object System.Windows.Media.Imaging.RenderTargetBitmap($w, $h, 96, 96, [System.Windows.Media.PixelFormats]::Pbgra32)
$bmp.Render($visual)
$encoder = New-Object System.Windows.Media.Imaging.JpegBitmapEncoder
$encoder.QualityLevel = 82
$encoder.Frames.Add([System.Windows.Media.Imaging.BitmapFrame]::Create($bmp))
$ms = New-Object System.IO.MemoryStream
$encoder.Save($ms)
[Convert]::ToBase64String($ms.ToArray())
"#);
        let encoded_cmd = b64.encode(script.as_bytes());
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-NonInteractive", "-EncodedCommand"])
            .arg(encoded_cmd)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| AppError::Internal(format!("调用系统媒体解码失败: {e}")))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(AppError::Internal(format!("系统媒体解码失败: {err}")));
        }
        let data = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if data.is_empty() {
            return Err(AppError::Internal("系统媒体解码未返回封面".into()));
        }
        return Ok(format!("data:image/jpeg;base64,{data}"));
    }

    #[cfg(not(windows))]
    {
        let scale = format!("scale='min({max_px},iw)':-2");
        let output = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-ss", "1", "-i", path, "-frames:v", "1", "-vf", &scale, "-f", "image2pipe", "-vcodec", "mjpeg", "pipe:1"])
            .output()
            .map_err(|e| AppError::Internal(format!("ffmpeg 不可用: {e}")))?;
        if !output.status.success() {
            return Err(AppError::Internal("ffmpeg 抽取视频封面失败".into()));
        }
        if output.stdout.is_empty() {
            return Err(AppError::Internal("ffmpeg 未返回封面数据".into()));
        }
        Ok(format!("data:image/jpeg;base64,{}", b64.encode(&output.stdout)))
    }
}

/// 判断视频编码是否超出 WebView 解码能力（H.265 / AV1）。
/// 这类文件直接交给系统播放器，不再进入 WebView 触发「无法播放」弹窗。
#[tauri::command]
pub fn lan_video_external_required(path: String) -> AppResult<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(&path)
        .map_err(|e| AppError::NotFound(format!("视频文件不存在: {e}")))?;
    let len = file.metadata()
        .map_err(|e| AppError::Internal(format!("读取视频信息失败: {e}")))?
        .len();
    const CHUNK: u64 = 16 * 1024 * 1024;
    let head = len.min(CHUNK);
    let mut bytes = vec![0u8; head as usize];
    file.read_exact(&mut bytes)
        .map_err(|e| AppError::Internal(format!("读取视频头失败: {e}")))?;
    if len > head {
        let tail = (len - head).min(CHUNK);
        let mut tail_buf = vec![0u8; tail as usize];
        file.seek(SeekFrom::End(-(tail as i64)))
            .map_err(|e| AppError::Internal(format!("读取视频尾失败: {e}")))?;
        file.read_exact(&mut tail_buf)
            .map_err(|e| AppError::Internal(format!("读取视频尾失败: {e}")))?;
        bytes.extend_from_slice(&tail_buf);
    }
    bytes.make_ascii_lowercase();
    const MARKERS: [&[u8]; 5] = [b"hvc1", b"hev1", b"av01", b"v_mpegh", b"hevc"];
    Ok(MARKERS.iter().any(|m| bytes.windows(m.len()).any(|w| w == *m)))
}

/// 查询能打开文件的已安装应用（推荐排序）
#[tauri::command]
pub fn lan_query_open_with(app: AppHandle, path: String, mime: String) -> AppResult<Vec<serde_json::Value>> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let apps = app.lan_keepalive()
            .query_open_with(path, mime)
            .map_err(|e| AppError::Internal(format!("查询应用列表失败: {e}")))?;
        Ok(apps.into_iter().map(|a| serde_json::json!({
            "packageName": a.package_name,
            "label": a.label,
            "icon": a.icon,
        })).collect())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path, mime);
        Ok(Vec::new())
    }
}

/// 用指定应用打开文件
#[tauri::command]
pub fn lan_open_with_package(app: AppHandle, path: String, mime: String, package_name: String) -> AppResult<()> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .open_with_package(path, mime, package_name)
            .map_err(|e| AppError::Internal(format!("打开失败: {e}")))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path, mime, package_name);
        Err(AppError::Validation("当前平台不支持该操作".into()))
    }
}

/// 把本地文件写入 Android 系统文件选择器授权的 URI。
#[tauri::command]
pub async fn lan_save_to_uri(app: AppHandle, path: String, uri: String) -> AppResult<String> {
    #[cfg(target_os = "android")]
    {
        crate::common::blocking::run(move || {
            use tauri_plugin_lan_keepalive::LanKeepAliveExt;
            app.lan_keepalive()
                .save_to_uri(path, uri)
                .map_err(|e| AppError::Internal(format!("保存到所选位置失败: {e}")))
        })
        .await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path, uri);
        Err(AppError::Validation("当前平台不支持选择保存位置".into()))
    }
}

/// 为 Android 下载创建应用缓存中的临时位置，完成后复制到用户所选 URI 并清理。
#[tauri::command]
pub async fn lan_create_temp_download(app: AppHandle, name: String) -> AppResult<String> {
    #[cfg(target_os = "android")]
    {
        crate::common::blocking::run(move || {
            let root = app
                .path()
                .app_cache_dir()
                .map_err(|e| AppError::Internal(format!("获取缓存目录失败: {e}")))?
                .join("lan-downloads");
            let dir = root.join(crate::common::security::gen_session_id());
            std::fs::create_dir_all(&dir)?;
            let name = safe_file_name(&name);
            let path = dir.join(if name.is_empty() { "download".to_string() } else { name });
            Ok(path.to_string_lossy().to_string())
        })
        .await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, name);
        Err(AppError::Validation("当前平台不支持临时下载".into()))
    }
}

/// 仅允许清理 lan-downloads 下本次创建的直接子目录，避免误删用户文件。
#[tauri::command]
pub async fn lan_remove_temp_download(app: AppHandle, path: String) -> AppResult<()> {
    #[cfg(target_os = "android")]
    {
        crate::common::blocking::run(move || {
            let root = app
                .path()
                .app_cache_dir()
                .map_err(|e| AppError::Internal(format!("获取缓存目录失败: {e}")))?
                .join("lan-downloads");
            let file = std::path::Path::new(&path);
            let dir = file.parent().ok_or_else(|| AppError::Validation("无效的临时下载路径".into()))?;
            if dir.parent() != Some(root.as_path()) {
                return Err(AppError::Validation("临时下载路径不在允许范围内".into()));
            }
            if file.exists() {
                std::fs::remove_file(file)?;
            }
            let _ = std::fs::remove_dir(dir);
            Ok(())
        })
        .await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path);
        Ok(())
    }
}

/// 另存为：把接收到的文件复制到用户指定路径
#[tauri::command]
pub async fn lan_save_as(
    app: AppHandle,
    id: String,
    target_path: String,
) -> AppResult<String> {
    LanService::get_or_init(&app).save_as(&id, &target_path).await
}

/// 取消传输（发送中随时终止，接收端同步停止）
#[tauri::command]
pub async fn lan_cancel(app: AppHandle, id: String) -> AppResult<()> {
    LanService::get_or_init(&app).cancel_transfer(&id).await
}

/// 暂停传输（可恢复）
#[tauri::command]
pub async fn lan_pause(app: AppHandle, id: String) -> AppResult<()> {
    LanService::get_or_init(&app).pause_transfer(&id)
}

/// 恢复暂停的传输
#[tauri::command]
pub async fn lan_resume(app: AppHandle, id: String) -> AppResult<()> {
    LanService::get_or_init(&app).resume_transfer(&id)
}

/// 断点续传：从中断处重发同一文件
#[tauri::command]
pub async fn lan_retry(app: AppHandle, id: String) -> AppResult<LanTransfer> {
    LanService::get_or_init(&app).retry_transfer(&id).await
}

/// 图片保存到系统图片目录
#[tauri::command]
pub async fn lan_save_to_gallery(app: AppHandle, id: String) -> AppResult<String> {
    LanService::get_or_init(&app).save_to_gallery(&id).await
}

/// 获取接收完成文件的本地路径（供前端 asset 协议预览）
#[tauri::command]
pub async fn lan_local_path(app: AppHandle, id: String) -> AppResult<String> {
    LanService::get_or_init(&app).local_path(&id)
}

/// 用系统默认程序打开接收完成的文件（预览兜底，PDF/视频/压缩包等）
#[tauri::command]
pub async fn lan_open_file(app: AppHandle, id: String) -> AppResult<()> {
    let service = LanService::get_or_init(&app);
    #[cfg(mobile)]
    {
        // 移动端裸路径不能直接作为 ACTION_VIEW 的 URI，必须走原生 FileProvider 链路。
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let transfer = service
            .list_transfers()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| AppError::NotFound("传输记录不存在".into()))?;
        app.lan_keepalive()
            .open_file(transfer.path.clone(), transfer.mime.clone())
            .map_err(|e| AppError::Internal(format!("打开文件失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use tauri_plugin_opener::OpenerExt;
        let path = service.local_path(&id)?;
        app.opener()
            .open_path(path, None::<&str>)
            .map_err(|e| AppError::Internal(format!("打开文件失败: {e}")))
    }
}

/// 打开文件所在目录并选中（Windows 资源管理器 / macOS Finder / Android 系统文件选择器）。
/// 用于"已保存到 xxx"提示：让用户一眼看到文件落在哪里。
#[tauri::command]
pub async fn lan_reveal_path(app: AppHandle, path: String) -> AppResult<()> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        return app.lan_keepalive()
            .reveal_path(path)
            .map_err(|e| crate::common::AppError::Internal(format!("打开所在目录失败: {e}")))
    }
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .reveal_item_in_dir(&path)
            .map_err(|e| crate::common::AppError::Internal(format!("打开所在目录失败: {e}")))
    }
}

/// 用系统默认程序打开任意本地路径（历史消息用缓存 path 预览，不依赖内存态传输记录）
#[tauri::command]
pub async fn lan_open_path(app: AppHandle, path: String) -> AppResult<()> {
    use tauri_plugin_opener::OpenerExt;
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| crate::common::AppError::Internal(format!("打开文件失败: {e}")))
}

/// 按本地路径另存为（历史消息用缓存 path，不依赖内存态传输记录）
#[tauri::command]
pub async fn lan_copy_file(source: String, target: String) -> AppResult<String> {
    std::fs::metadata(&source)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    if let Some(parent) = std::path::Path::new(&target).parent() {
        std::fs::create_dir_all(parent)?;
    }
    tokio::fs::copy(&source, &target).await?;
    Ok(target)
}

const LAN_RECEIVED_DOWNLOAD_DIR: &str = "lan.received.download_dir";

#[cfg(desktop)]
async fn pick_lan_download_dir() -> AppResult<Option<String>> {
    crate::common::blocking::run(|| {
        Ok(rfd::FileDialog::new()
            .set_title("选择接收文件下载目录")
            .pick_folder()
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
}

#[cfg(mobile)]
async fn pick_lan_download_dir() -> AppResult<Option<String>> {
    Ok(None)
}

/// Windows Toast「下载文件」：从共享 DB 找回已接收文件，首次选目录，之后复用。
#[tauri::command]
pub async fn lan_download_received(
    id: String,
    state: tauri::State<'_, Arc<crate::AppState>>,
) -> AppResult<String> {
    let state = state.inner().clone();
    let pool = shared_lan_pool()
        .ok_or_else(|| AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    let row = repo
        .list_messages()
        .await?
        .into_iter()
        .find(|row| row.id == id && row.kind == "file")
        .ok_or_else(|| AppError::NotFound("未找到对应的接收文件".into()))?;
    let transfer: LanTransfer = serde_json::from_str(&row.file_json)?;
    let source = std::path::Path::new(&transfer.path);
    if !source.is_file() {
        return Err(AppError::NotFound(format!("接收文件已不存在: {}", transfer.path)));
    }

    let settings = SettingRepository::new(&state.db);
    let remembered = settings
        .get(LAN_RECEIVED_DOWNLOAD_DIR)
        .await?
        .map(|setting| setting.value)
        .filter(|dir| std::path::Path::new(dir).is_dir());
    let (dir, should_remember) = match remembered {
        Some(dir) => (dir, false),
        None => match pick_lan_download_dir().await? {
            Some(dir) => (dir, true),
            None => return Err(AppError::Cancelled("已取消选择下载目录".into())),
        },
    };

    let target = std::path::Path::new(&dir).join(safe_file_name(&transfer.name));
    tokio::fs::copy(source, &target).await?;
    if should_remember {
        settings.upsert(LAN_RECEIVED_DOWNLOAD_DIR, &dir).await?;
    }
    Ok(target.to_string_lossy().to_string())
}

/// 按本地路径保存到系统图片目录（历史消息用）
#[tauri::command]
pub async fn lan_copy_to_gallery(source: String, name: String) -> AppResult<String> {
    std::fs::metadata(&source)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    let base = dirs::picture_dir()
        .unwrap_or_else(|| crate::common::paths::app_data_dir().join("Pictures"))
        .join("JC Shell");
    std::fs::create_dir_all(&base)?;
    let target = base.join(&name);
    tokio::fs::copy(&source, &target).await?;
    Ok(target.to_string_lossy().to_string())
}

/// 按本地路径保存到下载目录（移动端非图片文件的「保存」落点）
#[tauri::command]
pub async fn lan_copy_to_downloads(source: String, name: String) -> AppResult<String> {
    std::fs::metadata(&source)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    let base = dirs::download_dir()
        .unwrap_or_else(|| crate::common::paths::app_data_dir().join("Downloads"))
        .join("JC Shell");
    std::fs::create_dir_all(&base)?;
    let target = base.join(&name);
    tokio::fs::copy(&source, &target).await?;
    Ok(target.to_string_lossy().to_string())
}

/// 系统相册选出的图片（移动端原生照片选择器返回）
#[derive(Debug, serde::Serialize)]
pub struct GalleryImage {
    pub name: String,
    pub data: String,
    #[serde(default)]
    pub path: String,
}

/// 直接打开系统相册/照片选择器并读取所选图片（base64，无 data URL 前缀）
///
/// `include_video` 为真时同时放行视频——「发送图片」按钮要能直接选相册里的视频，
/// 落盘后与图片走同一条发送链路（path 直连，不经过 base64）。
#[tauri::command]
pub async fn lan_pick_gallery_images(
    app: AppHandle,
    include_video: Option<bool>,
) -> AppResult<Vec<GalleryImage>> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        // pick_images 已改为异步 JNI：直接用 await 等待系统相册回调，
        // 不再用 spawn_blocking 占死一个 Tokio 线程。
        let images = app
            .lan_keepalive()
            .pick_media(include_video.unwrap_or(false))
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("读取相册失败: {e}")))?;
        Ok(images
            .into_iter()
            .map(|i| GalleryImage { name: i.name, data: i.data, path: i.path })
            .collect())
    }
    #[cfg(not(mobile))]
    {
        let _ = (app, include_video);
        Ok(Vec::new())
    }
}

/// 调起系统相机拍照，返回已落盘的缓存文件（手机端专属）
///
/// WebView 的 `<input type=file capture>` 在 Android 上会被忽略、只弹相册，
/// 必须由原生 ACTION_IMAGE_CAPTURE 打开相机。
#[tauri::command]
pub async fn lan_capture_photo(app: AppHandle) -> AppResult<GalleryImage> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let shot = app
            .lan_keepalive()
            .capture_photo()
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("拍照失败: {e}")))?;
        Ok(GalleryImage { name: shot.name, data: shot.data, path: shot.path })
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Err(crate::common::AppError::Internal("拍照仅在移动端可用".into()))
    }
}

/// 前端据此决定是否在首帧后 show 主窗口（后台互传模式下必须保持隐藏）。
#[tauri::command]
pub fn is_lan_host_mode() -> bool {
    crate::is_lan_host_mode()
}

/// 互传专用共享 DB 连接池（SYSTEM 服务与用户 GUI 共用）。
/// 必须在 async 上下文中通过 init_shared_lan_pool() 初始化后再读取。
static SHARED_LAN_POOL: std::sync::OnceLock<sqlx::SqlitePool> = std::sync::OnceLock::new();

/// 初始化互斥锁：冷启动时多个入口（启动命令/后台模式/历史恢复）可能并发调用，
/// 无锁时每个调用都会各自建库建表，白白拖慢启动。
static SHARED_LAN_INIT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 初始化共享池（async）。在服务/GUI 启动早期调用一次。
pub async fn init_shared_lan_pool() -> AppResult<()> {
    let _guard = SHARED_LAN_INIT_LOCK.lock().await;
    if SHARED_LAN_POOL.get().is_none() {
        let pool = crate::repositories::lan_repo::LanRepository::open_shared().await?;
        let _ = SHARED_LAN_POOL.set(pool);
    }
    Ok(())
}

/// 取共享池（须先 init）。未初始化时返回 None，调用方 best-effort 跳过。
pub fn shared_lan_pool() -> Option<&'static sqlx::SqlitePool> {
    SHARED_LAN_POOL.get()
}

/// 从 SQLite 加载历史消息（离线收到的也在这里），供主程序启动后恢复会话。
#[tauri::command]
pub async fn lan_load_messages() -> AppResult<Vec<serde_json::Value>> {
    let pool = shared_lan_pool().ok_or_else(|| crate::common::AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    let rows = repo.list_messages().await?;
    Ok(rows.into_iter().map(|r| serde_json::json!({
        "id": r.id,
        "sessionKey": r.session_key,
        "direction": r.direction,
        "kind": r.kind,
        "peerId": r.peer_id,
        "peerName": r.peer_name,
        "text": r.text,
        "fileJson": r.file_json,
        "timestamp": r.ts,
        "read": r.is_read,
    })).collect())
}

/// 从 SQLite 加载所有已知设备（含离线：安装过但当前无心跳）。
#[tauri::command]
pub async fn lan_load_known_devices() -> AppResult<Vec<serde_json::Value>> {
    let pool = shared_lan_pool().ok_or_else(|| crate::common::AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    let rows = repo.list_devices().await?;
    Ok(rows.into_iter().map(|r| serde_json::json!({
        "id": r.id,
        "installationId": r.installation_id,
        "name": r.name,
        "platform": r.platform,
        "ip": r.ip,
        "port": r.port,
        "lastSeen": r.last_seen,
        "appRunning": r.app_running,
        "filePull": r.file_pull,
    })).collect())
}

/// 桌面端 UI 设备列表的权威来源：共享 DB + 本机信息，去重并过滤自身回环。
/// 服务模式下 GUI 收不到 UDP 广播，事件列表可能是空的；前端定时调用本命令，
/// 避免任何事件覆盖导致「未发现设备」。
#[tauri::command]
pub async fn lan_get_ui_devices(app: tauri::AppHandle) -> AppResult<Vec<serde_json::Value>> {
    let pool = shared_lan_pool().ok_or_else(|| crate::common::AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    let rows = repo.list_devices().await?;
    let me = crate::services::lan_transfer::LanService::get_or_init(&app).info();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let mut picked: std::collections::HashMap<String, (i32, serde_json::Value)> = std::collections::HashMap::new();
    for r in rows {
        // GUI 与服务的广播回环会把自己的心跳写进设备表，按 id/名称/IP 排除。
        // 旧版记录没有 installation_id，换 IP 后仍可能残留，因此本机名称+平台也作为兜底。
        let legacy_self = r.installation_id.is_empty()
            && r.platform.eq_ignore_ascii_case(&me.platform)
            && !me.name.is_empty()
            && r.name.eq_ignore_ascii_case(&me.name);
        if r.id == me.id
            || legacy_self
            || (!me.name.is_empty() && !me.ip.is_empty() && r.name == me.name && r.ip == me.ip)
        {
            continue;
        }
        let peer_ttl = if r.platform.eq_ignore_ascii_case("android")
            || r.platform.eq_ignore_ascii_case("ios")
        {
            40_000
        } else {
            15_000
        };
        let fresh = now.saturating_sub(r.last_seen) < peer_ttl;
        let app_running = fresh && r.app_running;
        let score = if app_running { 2 } else { 0 };
        let key = if r.installation_id.is_empty() {
            format!("legacy|{}|{}|{}", r.platform, r.name, r.ip)
        } else {
            format!("installation|{}", r.installation_id)
        };
        let value = serde_json::json!({
            "id": r.id,
            "installationId": r.installation_id,
            "name": r.name,
            "platform": r.platform,
            "ip": r.ip,
            "port": r.port,
            "lastSeen": r.last_seen,
            "appRunning": app_running,
            "reachable": fresh,
            "filePull": r.file_pull,
            "knownOnly": !fresh,
            "fromDb": true,
        });
        match picked.get(&key) {
            Some((old_score, _)) if *old_score >= score => {}
            _ => { picked.insert(key, (score, value)); }
        }
    }
    let mut devices: Vec<_> = picked.into_values().map(|(_, v)| v).collect();
    devices.sort_by(|a, b| {
        let a_name = a["name"].as_str().unwrap_or_default();
        let b_name = b["name"].as_str().unwrap_or_default();
        a_name.cmp(b_name)
            .then_with(|| a["platform"].as_str().unwrap_or_default().cmp(b["platform"].as_str().unwrap_or_default()))
            .then_with(|| a["installationId"].as_str().unwrap_or_default().cmp(b["installationId"].as_str().unwrap_or_default()))
    });
    Ok(devices)
}

/// 标记会话为已读（打开会话时调用；read 字段兼作"已通知"标记）
#[tauri::command]
pub async fn lan_mark_read(
    session_key: String,
) -> AppResult<()> {
    let pool = shared_lan_pool().ok_or_else(|| crate::common::AppError::Internal("互传 DB 未初始化".into()))?;
    let repo = crate::repositories::lan_repo::LanRepository::new(pool);
    repo.mark_session_read(&session_key).await
}

/// 删除已知设备：清掉内存与共享 DB 中的设备记录及该会话的消息/传输记录。
/// 前端同时清理本地会话缓存、备注与置顶状态。
#[tauri::command]
pub async fn lan_forget_device(
    app: AppHandle,
    id: String,
    installation_id: String,
    session_keys: Vec<String>,
) -> AppResult<()> {
    LanService::get_or_init(&app).forget_device(&id, &installation_id);
    let Some(pool) = shared_lan_pool() else { return Ok(()); };
    if !installation_id.is_empty() {
        let _ = sqlx::query("DELETE FROM lan_device WHERE id=? OR installation_id=?")
            .bind(&id).bind(&installation_id)
            .execute(pool).await;
    } else {
        let _ = sqlx::query("DELETE FROM lan_device WHERE id=?")
            .bind(&id).execute(pool).await;
    }
    for key in session_keys.iter().filter(|k| !k.is_empty()) {
        let _ = sqlx::query("DELETE FROM lan_message WHERE session_key=?")
            .bind(key).execute(pool).await;
        let _ = sqlx::query("DELETE FROM lan_transfer WHERE session_key=?")
            .bind(key).execute(pool).await;
    }
    Ok(())
}

/// 通知点击：显示主窗口并让前端切到互传页、定位到指定设备会话。
/// 桌面与移动端通用；移动端只需 emit 事件（界面已在前台或热启动后可见）。
#[tauri::command]
pub async fn lan_reveal_transfer(app: AppHandle, session_key: String) -> AppResult<()> {
    #[cfg(desktop)]
    crate::show_main_window(&app);
    #[cfg(not(desktop))]
    let _ = &app;
    use tauri::Emitter;
    let _ = app.emit("lan:reveal-transfer", serde_json::json!({ "sessionKey": session_key }));
    Ok(())
}

/// 系统级消息通知：移动端走原生 NotificationManager，桌面端交给前端 Web Notification
#[tauri::command]
pub async fn lan_show_notification(
    app: AppHandle,
    title: String,
    body: String,
    #[allow(unused_variables)] deep_link: Option<String>,
) -> AppResult<()> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .show_notification(title, body, deep_link.unwrap_or_default())
            .map_err(|e| crate::common::AppError::Internal(format!("通知失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (&app, title, body);
        Ok(())
    }
}

/// 更新移动端系统桌面角标
#[tauri::command]
pub async fn lan_set_badge(app: AppHandle, count: u32) -> AppResult<()> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive().set_badge(count)
            .map_err(|e| crate::common::AppError::Internal(format!("更新角标失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (&app, count);
        Ok(())
    }
}

/// 首次启动申请后台运行所需权限（通知 + 电池优化白名单）
#[tauri::command]
pub async fn lan_request_background(app: AppHandle) -> AppResult<serde_json::Value> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        tokio::time::timeout(Duration::from_secs(60), app.lan_keepalive().request_background())
            .await
            .map_err(|_| AppError::Internal("后台权限请求未收到系统响应".into()))?
            .map_err(|e| AppError::Internal(format!("后台权限申请失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Ok(serde_json::json!({ "done": true, "notificationsGranted": true }))
    }
}

/// 「我的 → 后台离线接收」：查询系统侧真实状态（通知授权 / 电池优化白名单 / 保活服务）
#[tauri::command]
pub async fn lan_background_status(app: AppHandle) -> AppResult<serde_json::Value> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let res = tokio::task::spawn_blocking(move || app.lan_keepalive().background_status())
            .await
            .map_err(|e| AppError::Internal(format!("查询后台状态失败: {e}")))?;
        res.map_err(|e| AppError::Internal(format!("查询后台状态失败: {e}")))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(serde_json::json!({
            "notificationsGranted": true,
            "batteryOptimizationIgnored": true,
            "serviceActive": false
        }))
    }
}

/// 「我的 → 后台离线接收」：申请电池优化白名单（系统授权弹窗优先，不支持时回退对应设置页）
#[tauri::command]
pub async fn lan_request_battery_exemption(app: AppHandle) -> AppResult<serde_json::Value> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        tokio::time::timeout(
            Duration::from_secs(10),
            app.lan_keepalive().request_battery_exemption(),
        )
        .await
        .map_err(|_| AppError::Internal("打开电池优化设置未收到系统响应".into()))?
        .map_err(|e| AppError::Internal(format!("申请电池优化白名单失败: {e}")))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(serde_json::json!({ "shown": false, "batteryOptimizationIgnored": true }))
    }
}

#[tauri::command]
pub async fn lan_scan_qr(app: AppHandle) -> AppResult<serde_json::Value> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive().scan_qr().await
            .map_err(|e| AppError::Internal(e.to_string()))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Err(AppError::Internal("原生扫码仅支持 Android".into()))
    }
}

/// 按需请求移动端运行时权限。
#[tauri::command]
pub async fn lan_request_permission(app: AppHandle, kind: String) -> AppResult<()> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        tokio::time::timeout(Duration::from_secs(30), app.lan_keepalive().request_permission(kind))
            .await
            .map_err(|_| AppError::Internal("权限请求未收到系统响应".into()))?
            .map_err(|e| AppError::Internal(format!("权限请求失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (&app, kind);
        Ok(())
    }
}

/// 相机权限真实状态：{ granted, asked, canAskAgain, hasCamera }
///
/// 扫码页靠它区分「从没申请过 / 用户拒绝过 / 被永久拒绝」，从而决定是弹系统框
/// 还是直接引导用户去系统设置。桌面端恒为已授权（没有相机权限这回事）。
#[tauri::command]
pub async fn lan_camera_state(app: AppHandle) -> AppResult<serde_json::Value> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let task = tokio::task::spawn_blocking(move || app.lan_keepalive().camera_state());
        match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(crate::common::AppError::Internal(format!("读取相机权限状态失败: {e}"))),
            Ok(Err(e)) => Err(crate::common::AppError::Internal(format!("读取相机权限状态失败: {e}"))),
            Err(_) => Err(crate::common::AppError::Internal("读取相机权限状态超时".into())),
        }
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Ok(serde_json::json!({
            "granted": true, "asked": true, "canAskAgain": true, "hasCamera": false
        }))
    }
}

/// 打开本应用的系统设置页（相机权限被「拒绝且不再询问」后只能这样恢复）
#[tauri::command]
pub async fn lan_open_app_settings(app: AppHandle) -> AppResult<()> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        let task = tokio::task::spawn_blocking(move || app.lan_keepalive().open_app_settings());
        match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(e))) => Err(crate::common::AppError::Internal(format!("打开系统设置失败: {e}"))),
            Ok(Err(e)) => Err(crate::common::AppError::Internal(format!("打开系统设置失败: {e}"))),
            Err(_) => Err(crate::common::AppError::Internal("打开系统设置超时".into())),
        }
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Ok(())
    }
}

/// 还原 WebView 背景色。
///
/// barcode-scanner 的 windowed 扫码会把 WebView 背景设成透明好让相机透出来，
/// 结束后不还原；透明背景留下后，任何一次「没绘制」都会整屏黑（只能杀进程）。
#[tauri::command]
pub fn lan_restore_webview_bg(app: AppHandle) -> AppResult<()> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        return app
            .lan_keepalive()
            .restore_webview_bg()
            .map_err(|e| crate::common::AppError::Internal(format!("还原 WebView 背景失败: {e}")));
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Ok(())
    }
}

/// 把文件本身（而非路径文本）放入系统剪贴板，可在资源管理器里直接 Ctrl+V。
/// Windows 走 PowerShell Set-Clipboard -LiteralPath（写 CF_HDROP），
/// macOS 走 Finder AppleScript，Linux 走 xclip 的 text/uri-list。
#[tauri::command]
pub fn lan_copy_file_to_clipboard(app: AppHandle, path: String) -> AppResult<()> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;

    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        return app.lan_keepalive()
            .copy_file_to_clipboard(path)
            .map_err(|e| crate::common::AppError::Internal(format!("复制文件失败: {e}")));
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ps = format!("Set-Clipboard -LiteralPath '{}'", path.replace('\'', "''"));
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| crate::common::AppError::Internal(format!("调用 PowerShell 失败: {e}")))?;
        if !status.success() {
            return Err(crate::common::AppError::Internal("复制文件到剪贴板失败".into()));
        }
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "set the clipboard to (POSIX file \"{}\")",
            path.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let status = std::process::Command::new("osascript")
            .arg("-e").arg(&script)
            .status()
            .map_err(|e| crate::common::AppError::Internal(format!("调用 osascript 失败: {e}")))?;
        if !status.success() {
            return Err(crate::common::AppError::Internal("复制文件到剪贴板失败".into()));
        }
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        let abs = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone().into());
        let uri = format!("file://{}", abs.to_string_lossy().replace(' ', "%20"));
        let mut child = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "text/uri-list"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| crate::common::AppError::Internal(format!("调用 xclip 失败: {e}")))?;
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(uri.as_bytes());
        }
        let status = child.wait()
            .map_err(|e| crate::common::AppError::Internal(format!("等待 xclip 失败: {e}")))?;
        if !status.success() {
            return Err(crate::common::AppError::Internal("复制文件到剪贴板失败".into()));
        }
        return Ok(());
    }

    #[cfg(not(target_os = "android"))]
    let _ = &app;

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    Err(crate::common::AppError::Internal("当前平台不支持复制文件".into()))
}

/// 读取剪贴板中的文件路径，供输入框「粘贴」把文件加入待发送列表。
/// Windows 读 CF_HDROP（Get-Clipboard -Format FileDropList），Linux 读 text/uri-list。
#[tauri::command]
pub fn lan_read_clipboard_paths() -> AppResult<Vec<String>> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ps = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard -Format FileDropList | ForEach-Object { $_.FullName }";
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| crate::common::AppError::Internal(format!("读取剪贴板失败: {e}")))?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let paths = text
            .lines()
            .map(str::trim)
            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
            .map(str::to_string)
            .collect();
        return Ok(paths);
    }

    #[cfg(target_os = "linux")]
    {
        let targets = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "TARGETS", "-o"])
            .output();
        if let Ok(targets) = targets {
            let names = String::from_utf8_lossy(&targets.stdout);
            if names.lines().any(|line| line.trim() == "text/uri-list") {
                if let Ok(out) = std::process::Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", "text/uri-list", "-o"])
                    .output()
                {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let paths = text
                        .lines()
                        .map(str::trim)
                        .filter_map(|line| line.strip_prefix("file://"))
                        .map(|p| p.replace("%20", " ").replace("%5C", "\\"))
                        .filter(|p| std::path::Path::new(p).is_file())
                        .collect();
                    return Ok(paths);
                }
            }
        }
        return Ok(Vec::new());
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    Ok(Vec::new())
}

/// 转发文件到其他应用（移动端系统分享面板；桌面端暂不支持）。
#[tauri::command]
pub fn lan_share_file(app: AppHandle, path: String, mime: String) -> AppResult<()> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        return app.lan_keepalive()
            .share_file(path, mime)
            .map_err(|e| crate::common::AppError::Internal(format!("转发文件失败: {e}")));
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (&app, path, mime);
        Err(crate::common::AppError::Internal("当前平台暂不支持转发文件".into()))
    }
}

/// 保存图片到系统相册。移动端经 MediaStore 写入公共 Pictures 目录（系统相册可见），
/// 桌面端沿用复制到 Pictures/JC Shell 的行为。
#[tauri::command]
pub async fn lan_save_media_store(app: AppHandle, source: String, name: String, mime: String) -> AppResult<String> {
    std::fs::metadata(&source)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .save_to_gallery(source, name, mime)
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("保存到相册失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (&app, mime);
        lan_copy_to_gallery(source, name).await
    }
}

/// 保存非图片文件到公共下载目录（移动端 MediaStore.Downloads，桌面端 Downloads/JC Shell）。
#[tauri::command]
pub async fn lan_save_to_downloads(app: AppHandle, source: String, name: String, mime: String) -> AppResult<String> {
    std::fs::metadata(&source)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .save_to_downloads(source, name, mime)
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("保存到下载目录失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (&app, mime);
        lan_copy_to_downloads(source, name).await
    }
}

/// 生成图片预览 data URL。
/// 移动端走原生 Bitmap 解码+缩放（asset:// 在 Android WebView 不可靠），
/// 桌面端直接读文件转 base64（前端桌面仍优先用 convertFileSrc，此路径为兜底）。
#[tauri::command]
pub async fn lan_image_data(app: AppHandle, path: String, max_px: Option<i32>) -> AppResult<String> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .image_data(path, max_px.unwrap_or(960).clamp(64, 2400))
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("生成图片预览失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use base64::Engine;
        let bytes = tokio::fs::read(&path).await?;
        let mime = match path.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
            "png" => "image/png",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "svg" => "image/svg+xml",
            _ => "image/jpeg",
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let _ = (&app, max_px);
        Ok(format!("data:{mime};base64,{b64}"))
    }
}

/// 读取本地文本文件（应用内预览 TXT/MD/日志等），自动识别 UTF-8/GBK。
#[tauri::command]
pub async fn lan_read_text(path: String, max_bytes: Option<usize>) -> AppResult<String> {
    let limit = max_bytes.unwrap_or(2 * 1024 * 1024);
    let bytes = tokio::fs::read(&path).await.map_err(|e| {
        crate::common::AppError::NotFound(format!("读取文件失败: {e}"))
    })?;
    let slice = if bytes.len() > limit { &bytes[..limit] } else { &bytes[..] };
    let text = match String::from_utf8(slice.to_vec()) {
        Ok(s) => s,
        Err(_) => {
            // 简易 GBK 兼容：逐字节映射常见区间不可靠，失败时给出明确提示
            String::from_utf8_lossy(slice).to_string()
        }
    };
    Ok(text)
}

/// 读取本地文件的 base64 字节流，供前端在应用内解析 PDF / Word / Excel / PPT。
/// 限制默认 32MB，避免误选超大文件把 WebView 打爆。
#[tauri::command]
pub async fn lan_read_binary(path: String, max_bytes: Option<usize>) -> AppResult<String> {
    use base64::Engine;
    let limit = max_bytes.unwrap_or(32 * 1024 * 1024);
    let bytes = tokio::fs::read(&path).await.map_err(|e| {
        crate::common::AppError::NotFound(format!("读取文件失败: {e}"))
    })?;
    if bytes.len() > limit {
        return Err(crate::common::AppError::Validation(format!(
            "文件超过 {limit} 字节，暂无法在应用内预览"
        )))
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(&bytes))
}

/// 把本地文件映射成 WebView 可播放/可加载的 127.0.0.1 地址（支持 Range，仅回环可访问）
#[tauri::command]
pub async fn lan_local_media_url(path: String) -> AppResult<String> {
    crate::services::local_media::local_url(&path)
        .await
        .map_err(crate::common::AppError::Internal)
}

/// PDF 页尺寸（移动端用系统 PdfRenderer 解析；桌面端由前端 pdfjs 自行处理）
#[tauri::command]
pub fn lan_pdf_info(app: AppHandle, path: String) -> AppResult<serde_json::Value> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .pdf_info(path)
            .map_err(|e| crate::common::AppError::Internal(format!("解析 PDF 失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (app, path);
        Err(crate::common::AppError::Validation("桌面端请使用内置 pdfjs 渲染".into()))
    }
}

/// 渲染 PDF 单页为 JPEG data URL（移动端原生渲染，规避 WebView 里 pdfjs worker 不可用）
#[tauri::command]
pub fn lan_pdf_page(app: AppHandle, path: String, index: i32, max_width: Option<i32>) -> AppResult<String> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .pdf_page(path, index, max_width.unwrap_or(1400))
            .map_err(|e| crate::common::AppError::Internal(format!("渲染 PDF 失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = (app, path, index, max_width);
        Err(crate::common::AppError::Validation("桌面端请使用内置 pdfjs 渲染".into()))
    }
}

/// PDF 应用内预览：移动端返回 FileProvider content URI（带读取授权），桌面端返回 asset 路径由前端转换。
#[tauri::command]
pub async fn lan_pdf_uri(app: AppHandle, path: String) -> AppResult<String> {
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .video_data(path, false, 0)
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("生成 PDF 预览失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Ok(path)
    }
}

/// 用系统默认程序打开任意本地文件。
/// 移动端走原生 FileProvider（裸路径不能直接作为 ACTION_VIEW 的 URI），
/// 桌面端沿用 tauri-plugin-opener。
#[tauri::command]
pub async fn lan_open_with(app: AppHandle, path: String, mime: String) -> AppResult<()> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .open_file(path, mime)
            .map_err(|e| crate::common::AppError::Internal(format!("打开文件失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use tauri_plugin_opener::OpenerExt;
        let _ = mime;
        app.opener()
            .open_path(path, None::<&str>)
            .map_err(|e| crate::common::AppError::Internal(format!("打开文件失败: {e}")))
    }
}

/// 手机端点视频：写入视频媒体库后直接交给系统播放器，绕开 WebView 的编码限制。
#[tauri::command]
pub async fn lan_play_video(app: AppHandle, path: String, name: String, mime: String) -> AppResult<String> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("视频文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .play_video(path, name, mime)
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("播放视频失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use tauri_plugin_opener::OpenerExt;
        let _ = (name, mime);
        app.opener()
            .open_path(path.clone(), None::<&str>)
            .map_err(|e| crate::common::AppError::Internal(format!("播放视频失败: {e}")))?;
        Ok(String::new())
    }
}

/// 手机端点视频：在 JC Shell 自己的 Activity 中用原生解码器预览，不弹系统选择打开方式。
#[tauri::command]
pub async fn lan_play_video_in_app(app: AppHandle, path: String, name: String) -> AppResult<String> {
    std::fs::metadata(&path)
        .map_err(|e| crate::common::AppError::NotFound(format!("视频文件不存在: {e}")))?;
    #[cfg(mobile)]
    {
        use tauri_plugin_lan_keepalive::LanKeepAliveExt;
        app.lan_keepalive()
            .play_video_in_app(path, name)
            .await
            .map_err(|e| crate::common::AppError::Internal(format!("应用内播放视频失败: {e}")))
    }
    #[cfg(not(mobile))]
    {
        use tauri_plugin_opener::OpenerExt;
        let _ = name;
        app.opener()
            .open_path(path.clone(), None::<&str>)
            .map_err(|e| crate::common::AppError::Internal(format!("播放视频失败: {e}")))?;
        Ok(String::new())
    }
}
