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

//! 局域网互传持久化（V2 离线收发）
//!
//! 常驻服务与主程序共享同一 SQLite。离线收到的消息/文件由常驻服务写入本层，
//! 用户稍后打开 JC Shell 时从本层加载历史，实现"打开即看到之前的消息"。
//! 作者：JC

use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::SqlitePool;

use crate::common::AppResult;

const APP_RUNNING_GRACE_MS: i64 = 10_000;

/// 持久化的设备记录（含离线设备：安装过但当前无心跳）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanDeviceRow {
    pub id: String,
    pub installation_id: String,
    pub name: String,
    pub platform: String,
    pub ip: String,
    pub port: u16,
    pub last_seen: i64,
    pub app_running: bool,
    pub file_pull: bool,
    pub installed_at: i64,
}

/// 持久化的消息记录（文本 + 文件统一模型）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanMessageRow {
    pub id: String,
    pub session_key: String,
    pub direction: String,
    pub kind: String,
    pub peer_id: String,
    pub peer_name: String,
    pub text: String,
    pub file_json: String,
    pub ts: i64,
    pub is_read: bool,
}

/// 持久化的传输记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanTransferRow {
    pub id: String,
    pub direction: String,
    pub peer_id: String,
    pub name: String,
    pub size: i64,
    pub received: i64,
    pub status: String,
    pub path: String,
    pub session_key: String,
    pub updated_at: i64,
}

pub struct LanRepository<'a> {
    pub pool: &'a SqlitePool,
}

impl<'a> LanRepository<'a> {
    pub const fn new(pool: &'a SqlitePool) -> Self {
        Self { pool }
    }

    /// 打开互传专用 DB（共享目录，SYSTEM 服务与用户 GUI 都能读写），并确保表存在。
    /// 独立服务 exe 与 GUI 都通过此函数拿连接池，保证看到同一份历史消息。
    pub async fn open_shared() -> AppResult<SqlitePool> {
        use sqlx::sqlite::SqlitePoolOptions;
        let dir = crate::common::paths::lan_shared_dir();
        std::fs::create_dir_all(&dir)?;
        let db_path = dir.join("lan.db");
        let url = format!("sqlite://{}?mode=rwc", db_path.to_string_lossy().replace('\\', "/"));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await?;
        Self::ensure_tables(&pool).await?;
        Ok(pool)
    }

    /// 建表（独立于主 DB 的 init_db，服务 exe 也会调用）
    pub async fn ensure_tables(pool: &SqlitePool) -> AppResult<()> {
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS lan_device (
                id TEXT PRIMARY KEY NOT NULL, installation_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL, platform TEXT NOT NULL DEFAULT '',
                ip TEXT NOT NULL DEFAULT '', port INTEGER NOT NULL DEFAULT 0,
                last_seen INTEGER NOT NULL DEFAULT 0, app_running INTEGER NOT NULL DEFAULT 0,
                app_running_at INTEGER NOT NULL DEFAULT 0, file_pull INTEGER NOT NULL DEFAULT 0,
                installed_at INTEGER NOT NULL)"#,
        ).execute(pool).await?;
        let _ = sqlx::query("ALTER TABLE lan_device ADD COLUMN installation_id TEXT NOT NULL DEFAULT ''")
            .execute(pool).await;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_lan_device_installation ON lan_device(installation_id)")
            .execute(pool).await?;
        let _ = sqlx::query("ALTER TABLE lan_device ADD COLUMN file_pull INTEGER NOT NULL DEFAULT 0")
            .execute(pool).await;
        let _ = sqlx::query("ALTER TABLE lan_device ADD COLUMN app_running_at INTEGER NOT NULL DEFAULT 0")
            .execute(pool).await;
        sqlx::query("UPDATE lan_device SET app_running_at=last_seen WHERE app_running<>0 AND app_running_at=0")
            .execute(pool).await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS lan_message (
                id TEXT PRIMARY KEY NOT NULL, session_key TEXT NOT NULL, direction TEXT NOT NULL,
                kind TEXT NOT NULL, peer_id TEXT NOT NULL DEFAULT '', peer_name TEXT NOT NULL DEFAULT '',
                text TEXT NOT NULL DEFAULT '', file_json TEXT NOT NULL DEFAULT '',
                ts INTEGER NOT NULL, read INTEGER NOT NULL DEFAULT 0)"#,
        ).execute(pool).await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_lan_message_session ON lan_message(session_key, ts)")
            .execute(pool).await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS lan_transfer (
                id TEXT PRIMARY KEY NOT NULL, direction TEXT NOT NULL, peer_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL, size INTEGER NOT NULL DEFAULT 0, received INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL, path TEXT NOT NULL DEFAULT '', session_key TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL)"#,
        ).execute(pool).await?;
        // 通知队列：SYSTEM 服务写，用户会话通知器轮询读取并弹 toast。
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS lan_notify (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL, body TEXT NOT NULL,
                deep_link TEXT NOT NULL DEFAULT '',
                session_key TEXT NOT NULL DEFAULT '',
                ts INTEGER NOT NULL, shown INTEGER NOT NULL DEFAULT 0)"#,
        ).execute(pool).await?;
        Ok(())
    }

    // ===== 设备 =====

    /// 记录/更新设备（首次发现即落库，之后刷新心跳与在线状态）
    pub async fn upsert_device(
        &self,
        id: &str,
        installation_id: &str,
        name: &str,
        platform: &str,
        ip: &str,
        port: u16,
        app_running: bool,
        file_pull: bool,
        now: i64,
    ) -> AppResult<()> {
        let mut canonical_id = id.to_string();
        if !installation_id.is_empty() {
            if let Some(existing) = sqlx::query_scalar::<_, String>(
                "SELECT id FROM lan_device WHERE installation_id=? ORDER BY last_seen DESC LIMIT 1",
            )
            .bind(installation_id)
            .fetch_optional(self.pool)
            .await?
            {
                canonical_id = existing;
            } else if let Some(existing) = sqlx::query_scalar::<_, String>(
                "SELECT id FROM lan_device WHERE installation_id='' AND platform=? AND name=? AND ip=? \
                 ORDER BY last_seen DESC LIMIT 1",
            )
            .bind(platform)
            .bind(name)
            .bind(ip)
            .fetch_optional(self.pool)
            .await?
            {
                canonical_id = existing;
            }
        }
        sqlx::query(
            r#"INSERT INTO lan_device
               (id, installation_id, name, platform, ip, port, last_seen, app_running, app_running_at, file_pull, installed_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, CASE WHEN ? <> 0 THEN ? ELSE 0 END, ?, ?)
               ON CONFLICT(id) DO UPDATE SET
                 installation_id=CASE WHEN excluded.installation_id<>'' THEN excluded.installation_id ELSE lan_device.installation_id END,
                 name=excluded.name, platform=excluded.platform,
                 ip=CASE WHEN excluded.app_running<>0 OR lan_device.app_running=0 OR excluded.last_seen-lan_device.app_running_at >= ? THEN excluded.ip ELSE lan_device.ip END,
                 port=CASE WHEN excluded.app_running<>0 OR lan_device.app_running=0 OR excluded.last_seen-lan_device.app_running_at >= ? THEN excluded.port ELSE lan_device.port END,
                 last_seen=excluded.last_seen,
                 app_running=CASE WHEN excluded.app_running<>0 OR excluded.last_seen-lan_device.app_running_at < ? THEN 1 ELSE 0 END,
                 app_running_at=CASE WHEN excluded.app_running<>0 THEN excluded.app_running_at ELSE lan_device.app_running_at END,
                 file_pull=excluded.file_pull"#,
        )
        .bind(&canonical_id)
        .bind(installation_id)
        .bind(name)
        .bind(platform)
        .bind(ip)
        .bind(port as i64)
        .bind(now)
        .bind(if app_running { 1 } else { 0 })
        .bind(if app_running { 1 } else { 0 })
        .bind(now)
        .bind(if file_pull { 1 } else { 0 })
        .bind(now)
        .bind(APP_RUNNING_GRACE_MS)
        .bind(APP_RUNNING_GRACE_MS)
        .bind(APP_RUNNING_GRACE_MS)
        .execute(self.pool)
        .await?;
        if !installation_id.is_empty() {
            sqlx::query("DELETE FROM lan_device WHERE installation_id=? AND id<>?")
                .bind(installation_id)
                .bind(&canonical_id)
                .execute(self.pool)
                .await?;
            sqlx::query(
                "DELETE FROM lan_device WHERE installation_id='' AND platform=? AND name=? AND ip=? AND id<>?",
            )
            .bind(platform)
            .bind(name)
            .bind(ip)
            .bind(&canonical_id)
            .execute(self.pool)
            .await?;
        }
        Ok(())
    }

    /// 所有已知设备（在线 + 离线），按最后心跳倒序
    pub async fn list_devices(&self) -> AppResult<Vec<LanDeviceRow>> {
        let rows = sqlx::query(
            r#"SELECT id, installation_id, name, platform, ip, port, last_seen, app_running, file_pull, installed_at
               FROM lan_device ORDER BY last_seen DESC"#,
        )
        .fetch_all(self.pool)
        .await?;
        let mut identified = std::collections::HashMap::new();
        let mut identified_names = std::collections::HashSet::new();
        let mut identified_ips: std::collections::HashMap<(String, String), Vec<String>> =
            std::collections::HashMap::new();
        let mut legacy = Vec::new();
        for r in rows {
            let row = LanDeviceRow {
                id: r.get("id"),
                installation_id: r.get("installation_id"),
                name: r.get("name"),
                platform: r.get("platform"),
                ip: r.get("ip"),
                port: r.get::<i64, _>("port") as u16,
                last_seen: r.get("last_seen"),
                app_running: r.get::<i64, _>("app_running") != 0,
                file_pull: r.get::<i64, _>("file_pull") != 0,
                installed_at: r.get("installed_at"),
            };
            if row.installation_id.is_empty() {
                legacy.push(row);
            } else {
                identified_names.insert((
                    row.platform.trim().to_lowercase(),
                    row.name.trim().to_lowercase(),
                ));
                identified_ips
                    .entry((row.platform.trim().to_lowercase(), row.ip.trim().to_lowercase()))
                    .or_default()
                    .push(row.name.trim().to_lowercase());
                identified.entry(row.installation_id.clone()).or_insert(row);
            }
        }
        let similar_name = |a: &str, b: &str| {
            let a = a.trim().to_lowercase();
            let b = b.trim().to_lowercase();
            !a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a))
        };
        legacy.retain(|row| {
            let name_key = (
                row.platform.trim().to_lowercase(),
                row.name.trim().to_lowercase(),
            );
            if identified_names.contains(&name_key) {
                return false;
            }
            if let Some(names) = identified_ips.get(&(
                row.platform.trim().to_lowercase(),
                row.ip.trim().to_lowercase(),
            )) {
                return !names.iter().any(|name| similar_name(name, &row.name));
            }
            true
        });
        let mut devices: Vec<_> = identified.into_values().chain(legacy).collect();
        devices.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        Ok(devices)
    }

    // ===== 消息 =====

    /// 写入消息（离线收到的也落这里，供稍后打开软件查看）
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_message(
        &self,
        id: &str,
        session_key: &str,
        direction: &str,
        kind: &str,
        peer_id: &str,
        peer_name: &str,
        text: &str,
        file_json: &str,
        ts: i64,
    ) -> AppResult<bool> {
        let result = sqlx::query(
            r#"INSERT OR IGNORE INTO lan_message
               (id, session_key, direction, kind, peer_id, peer_name, text, file_json, ts, read)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0)"#,
        )
        .bind(id)
        .bind(session_key)
        .bind(direction)
        .bind(kind)
        .bind(peer_id)
        .bind(peer_name)
        .bind(text)
        .bind(file_json)
        .bind(ts)
        .execute(self.pool)
        .await?;
        let inserted = result.rows_affected() > 0;
        if !inserted {
            sqlx::query(
                r#"UPDATE lan_message
                   SET session_key=?, file_json=CASE WHEN ?<>'' THEN ? ELSE file_json END
                   WHERE id=?"#,
            )
            .bind(session_key)
            .bind(file_json)
            .bind(file_json)
            .bind(id)
            .execute(self.pool)
            .await?;
        }
        Ok(inserted)
    }

    /// 写入消息及通知队列；任一步失败都回滚，发送端可安全重试。
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_message_with_notification(
        &self,
        id: &str,
        session_key: &str,
        direction: &str,
        kind: &str,
        peer_id: &str,
        peer_name: &str,
        text: &str,
        file_json: &str,
        ts: i64,
        notification: Option<(String, String, String, String, i64)>,
    ) -> AppResult<bool> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            r#"INSERT OR IGNORE INTO lan_message
               (id, session_key, direction, kind, peer_id, peer_name, text, file_json, ts, read)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0)"#,
        )
        .bind(id)
        .bind(session_key)
        .bind(direction)
        .bind(kind)
        .bind(peer_id)
        .bind(peer_name)
        .bind(text)
        .bind(file_json)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
        let inserted = result.rows_affected() > 0;
        if !inserted {
            sqlx::query(
                r#"UPDATE lan_message
                   SET session_key=?, file_json=CASE WHEN ?<>'' THEN ? ELSE file_json END
                   WHERE id=?"#,
            )
            .bind(session_key)
            .bind(file_json)
            .bind(file_json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        } else if let Some((title, body, deep_link, notify_session, notify_ts)) = notification {
            sqlx::query(
                r#"INSERT INTO lan_notify (title, body, deep_link, session_key, ts, shown)
                   VALUES (?, ?, ?, ?, ?, 0)"#,
            )
            .bind(title)
            .bind(body)
            .bind(deep_link)
            .bind(notify_session)
            .bind(notify_ts)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(inserted)
    }

    /// 加载全部消息（启动时恢复历史）；上限 2000 条避免无限增长
    pub async fn list_messages(&self) -> AppResult<Vec<LanMessageRow>> {
        let rows = sqlx::query(
            r#"SELECT id, session_key, direction, kind, peer_id, peer_name, text, file_json, ts, read
               FROM lan_message ORDER BY ts DESC LIMIT 2000"#,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| LanMessageRow {
                id: r.get("id"),
                session_key: r.get("session_key"),
                direction: r.get("direction"),
                kind: r.get("kind"),
                peer_id: r.get("peer_id"),
                peer_name: r.get("peer_name"),
                text: r.get("text"),
                file_json: r.get("file_json"),
                ts: r.get("ts"),
                is_read: r.get::<i64, _>("read") != 0,
            })
            .collect())
    }

    /// 标记会话已读
    pub async fn mark_session_read(&self, session_key: &str) -> AppResult<()> {
        sqlx::query("UPDATE lan_message SET read=1 WHERE session_key=?")
            .bind(session_key)
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// 未通知过的接收完成消息（通知器登录后补弹用）。用 read 字段兼作"已通知"标记。
    pub async fn list_unnotified_incoming(&self) -> AppResult<Vec<LanMessageRow>> {
        let rows = sqlx::query(
            r#"SELECT id, session_key, direction, kind, peer_id, peer_name, text, file_json, ts, read
               FROM lan_message WHERE direction='in' AND read=0 ORDER BY ts ASC LIMIT 100"#,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| LanMessageRow {
                id: r.get("id"),
                session_key: r.get("session_key"),
                direction: r.get("direction"),
                kind: r.get("kind"),
                peer_id: r.get("peer_id"),
                peer_name: r.get("peer_name"),
                text: r.get("text"),
                file_json: r.get("file_json"),
                ts: r.get("ts"),
                is_read: r.get::<i64, _>("read") != 0,
            })
            .collect())
    }

    // ===== 传输 =====

    /// 记录/更新传输（含断点续传的中间状态）
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_transfer(
        &self,
        id: &str,
        direction: &str,
        peer_id: &str,
        name: &str,
        size: i64,
        received: i64,
        status: &str,
        path: &str,
        session_key: &str,
        now: i64,
    ) -> AppResult<()> {
        sqlx::query(
            r#"INSERT INTO lan_transfer
               (id, direction, peer_id, name, size, received, status, path, session_key, updated_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(id) DO UPDATE SET
                 received=excluded.received, status=excluded.status, path=excluded.path,
                 peer_id=excluded.peer_id, session_key=excluded.session_key, updated_at=excluded.updated_at"#,
        )
        .bind(id)
        .bind(direction)
        .bind(peer_id)
        .bind(name)
        .bind(size)
        .bind(received)
        .bind(status)
        .bind(path)
        .bind(session_key)
        .bind(now)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// 全部传输记录
    pub async fn list_transfers(&self) -> AppResult<Vec<LanTransferRow>> {
        let rows = sqlx::query(
            r#"SELECT id, direction, peer_id, name, size, received, status, path, session_key, updated_at
               FROM lan_transfer ORDER BY updated_at DESC LIMIT 500"#,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| LanTransferRow {
                id: r.get("id"),
                direction: r.get("direction"),
                peer_id: r.get("peer_id"),
                name: r.get("name"),
                size: r.get("size"),
                received: r.get("received"),
                status: r.get("status"),
                path: r.get("path"),
                session_key: r.get("session_key"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    /// 服务写入通知请求（通知器轮询读取）
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_notification(
        &self, title: &str, body: &str, deep_link: &str, session_key: &str, ts: i64,
    ) -> AppResult<()> {
        // 同一消息因重试/并发在极短时间内重复触发时只入队一次；正常用户两条相同文本间隔远大于 5 秒。
        sqlx::query(
            "DELETE FROM lan_notify WHERE ts < ?",
        ).bind(ts - 7 * 24 * 3600 * 1000).execute(self.pool).await?;
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM lan_notify WHERE session_key=? AND title=? AND body=? AND ts>=? LIMIT 1",
        )
        .bind(session_key).bind(title).bind(body).bind(ts - 5000)
        .fetch_optional(self.pool).await?;
        if exists.is_some() { return Ok(()); }
        sqlx::query(
            r#"INSERT INTO lan_notify (title, body, deep_link, session_key, ts, shown)
               VALUES (?, ?, ?, ?, ?, 0)"#,
        )
        .bind(title).bind(body).bind(deep_link).bind(session_key).bind(ts)
        .execute(self.pool).await?;
        Ok(())
    }

    /// 通知器读取未展示的通知（只取最近 24 小时，避免跨天积压的旧通知开机集中弹出）
    pub async fn list_pending_notifications(&self) -> AppResult<Vec<(i64, String, String, String, String)>> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let rows = sqlx::query(
            r#"SELECT id, title, body, deep_link, session_key FROM lan_notify
               WHERE shown=0 AND ts>=? ORDER BY ts ASC LIMIT 50"#,
        ).bind(now - 24 * 3600 * 1000).fetch_all(self.pool).await?;
        Ok(rows.iter().map(|r| (
            r.get::<i64, _>("id"), r.get("title"), r.get("body"),
            r.get("deep_link"), r.get("session_key"),
        )).collect())
    }

    /// 原子领取通知；多个通知器并发时只有一个能成功。
    pub async fn claim_notification(&self, id: i64) -> AppResult<bool> {
        let result = sqlx::query("UPDATE lan_notify SET shown=1 WHERE id=? AND shown=0")
            .bind(id).execute(self.pool).await?;
        Ok(result.rows_affected() > 0)
    }

    /// Toast 发送失败时归还通知，稍后重试。
    pub async fn release_notification(&self, id: i64) -> AppResult<()> {
        sqlx::query("UPDATE lan_notify SET shown=0 WHERE id=?")
            .bind(id).execute(self.pool).await?;
        Ok(())
    }

    /// 待补发的传输（发送方暂存）：状态=pending 的记录
    pub async fn list_pending_transfers(&self) -> AppResult<Vec<LanTransferRow>> {
        let rows = sqlx::query(
            r#"SELECT id, direction, peer_id, name, size, received, status, path, session_key, updated_at
               FROM lan_transfer WHERE status='pending' ORDER BY updated_at ASC"#,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| LanTransferRow {
                id: r.get("id"),
                direction: r.get("direction"),
                peer_id: r.get("peer_id"),
                name: r.get("name"),
                size: r.get("size"),
                received: r.get("received"),
                status: r.get("status"),
                path: r.get("path"),
                session_key: r.get("session_key"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }
}
