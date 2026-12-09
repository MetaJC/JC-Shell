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

//! 离线暂存队列（P5）
//!
//! 发给「常驻服务在线但 JC Shell 未运行」设备（或完全离线设备）的文件，
//! 复制到发送方共享目录 `lan-outbox/pending/`，由常驻组件持续监测心跳，
//! 对方上线后用同一个 transferId 自动重发，成功后删除暂存。
//! 放在共享目录而不是应用私有目录：SYSTEM 服务与 GUI 进程都能读写。
//! 作者：JC

use crate::common::{paths, AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const DEFAULT_RETENTION_DAYS: u64 = 7;

pub struct DispatchGuard(std::fs::File);

#[cfg(unix)]
impl Drop for DispatchGuard {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN); }
    }
}

/// 一条待补发记录。元数据与文件副本分开存放：
/// meta/<id>.json、files/<id>_<name>
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingItem {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub session_key: String,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub mime: String,
    pub created_at: u64,
    pub attempts: u32,
    #[serde(default)]
    pub text: Option<String>,
}

pub fn outbox_root() -> PathBuf { paths::lan_shared_dir().join("lan-outbox") }
fn meta_dir() -> PathBuf { outbox_root().join("pending").join("meta") }
fn files_dir() -> PathBuf { outbox_root().join("pending").join("files") }

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// 暂存保留天数：独立纯文本文件，GUI 与服务进程都能读写；非法值回退默认 7
pub fn retention_days() -> u64 {
    std::fs::read_to_string(outbox_root().join("retention.txt"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|d| d.clamp(1, 30))
        .unwrap_or(DEFAULT_RETENTION_DAYS)
}

pub fn set_retention_days(days: u64) -> AppResult<()> {
    let root = outbox_root();
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("retention.txt"), days.clamp(1, 30).to_string())?;
    Ok(())
}

fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>()
        .trim_matches('.')
        .to_string()
        .chars()
        .take(120)
        .collect()
}

/// 入队：把源文件复制到共享目录并写元数据。
/// 源文件由调用方（GUI）读取，因此可以是应用私有目录；副本落到共享目录供服务重发。
#[allow(clippy::too_many_arguments)]
pub fn enqueue(
    device_id: String,
    device_name: String,
    session_key: String,
    source: &str,
    name: String,
    mime: String,
    id: String,
) -> AppResult<PendingItem> {
    std::fs::create_dir_all(meta_dir())?;
    std::fs::create_dir_all(files_dir())?;
    let src = std::path::Path::new(source);
    let size = std::fs::metadata(src)?.len();
    let dest = files_dir().join(format!("{}_{}", id, safe_name(&name)));
    if src != dest {
        std::fs::copy(src, &dest)?;
    }
    let item = PendingItem {
        id,
        device_id,
        device_name,
        session_key,
        name,
        path: dest.to_string_lossy().into_owned(),
        size,
        mime,
        created_at: now_millis(),
        attempts: 0,
        text: None,
    };
    let tmp = meta_dir().join(format!("{}.json.tmp", item.id));
    let final_path = meta_dir().join(format!("{}.json", item.id));
    std::fs::write(&tmp, serde_json::to_vec(&item)?)?;
    std::fs::rename(&tmp, &final_path)?;
    Ok(item)
}

pub fn enqueue_text(
    device_id: String,
    device_name: String,
    session_key: String,
    text: String,
    id: String,
) -> AppResult<PendingItem> {
    std::fs::create_dir_all(meta_dir())?;
    let item = PendingItem {
        id,
        device_id,
        device_name,
        session_key,
        name: "文本消息".into(),
        path: String::new(),
        size: 0,
        mime: "text/plain".into(),
        created_at: now_millis(),
        attempts: 0,
        text: Some(text),
    };
    let tmp = meta_dir().join(format!("{}.json.tmp", item.id));
    let final_path = meta_dir().join(format!("{}.json", item.id));
    std::fs::write(&tmp, serde_json::to_vec(&item)?)?;
    std::fs::rename(&tmp, &final_path)?;
    Ok(item)
}

fn remove_meta(item: &PendingItem) {
    let _ = std::fs::remove_file(meta_dir().join(format!("{}.json", item.id)));
    let _ = std::fs::remove_file(&item.path);
}

/// 列出未过期暂存；顺带清理过期项（默认 7 天，配置 1~30）
pub fn list_pending() -> Vec<PendingItem> {
    let cutoff = now_millis().saturating_sub(retention_days() * 24 * 60 * 60 * 1000);
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(meta_dir()) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") { continue; }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(item) = serde_json::from_slice::<PendingItem>(&bytes) else { continue };
        if item.text.is_none() && item.created_at < cutoff {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&item.path);
            continue;
        }
        out.push(item);
    }
    out.sort_by_key(|x| x.created_at);
    out
}

/// 重发尝试计数 +1（失败时保留，下次继续重试）
pub fn mark_attempt(id: &str) {
    let path = meta_dir().join(format!("{id}.json"));
    let Ok(bytes) = std::fs::read(&path) else { return };
    let Ok(mut item) = serde_json::from_slice::<PendingItem>(&bytes) else { return };
    item.attempts = item.attempts.saturating_add(1);
    if let Ok(data) = serde_json::to_vec(&item) {
        let _ = std::fs::write(&path, data);
    }
}

pub fn remove(id: &str) -> AppResult<()> {
    if let Ok(bytes) = std::fs::read(meta_dir().join(format!("{id}.json"))) {
        if let Ok(item) = serde_json::from_slice::<PendingItem>(&bytes) {
            remove_meta(&item);
            return Ok(());
        }
    }
    Err(AppError::NotFound(format!("暂存记录不存在: {id}")))
}

/// Claim a queued transfer across GUI/service processes before starting a resend.
pub fn claim() -> Option<DispatchGuard> {
    std::fs::create_dir_all(outbox_root()).ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = std::fs::OpenOptions::new()
            .read(true).write(true).create(true).truncate(false)
            .open(outbox_root().join("dispatch.lock")).ok()?;
        let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        locked.then_some(DispatchGuard(file))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true).write(true).create(true).truncate(false).share_mode(0)
            .open(outbox_root().join("dispatch.lock")).ok()?;
        Some(DispatchGuard(file))
    }
}
