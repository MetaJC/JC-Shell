// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0

//! 文件直连失败时，允许 Android 从发送端主动取件。

use std::path::PathBuf;
use std::time::Instant;
use tokio::time::timeout;

use base64::{engine::general_purpose::STANDARD, Engine};

use super::*;

const IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const OFFER_HEADER: &str = "X-JC-File-Offer";
const SENDER_HEADER: &str = "X-JC-Device-Id";

#[derive(Clone, Copy)]
enum PullProgress {
    Waiting,
    Streaming(u64),
    Received,
    Failed,
}

pub(super) struct PendingFile {
    device_id: String,
    address: IpAddr,
    path: PathBuf,
    offer: OfferPayload,
    progress: watch::Sender<PullProgress>,
}

impl LanService {
    pub(super) async fn queue_file_pull(
        &self,
        device: &LanDevice,
        path: PathBuf,
        offer: OfferPayload,
    ) -> AppResult<()> {
        let address = device
            .ip
            .parse()
            .map_err(|_| AppError::Validation("接收设备 IP 无效".into()))?;
        let id = offer.id.clone();
        let size = offer.size;
        let (progress, mut updates) = watch::channel(PullProgress::Waiting);
        let pending = PendingFile {
            device_id: device.id.clone(),
            address,
            path,
            offer,
            progress,
        };
        self.0
            .pending_pulls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), pending);

        let mut last_update = Instant::now();
        let mut last_progress = Instant::now();
        let mut published = 0;
        let result = loop {
            let control = self.control_snapshot(&id);
            if control.cancelled {
                break Err(AppError::Cancelled("传输已取消".into()));
            }
            let state = *updates.borrow_and_update();
            match state {
                PullProgress::Waiting => {}
                PullProgress::Streaming(bytes)
                    if bytes != published
                        && (bytes == size || last_progress.elapsed() >= PROGRESS_INTERVAL) =>
                {
                    if let Some(t) = self.patch_transfer(&id, |t| t.received = bytes) {
                        self.emit_transfer(&t, "lan-send-progress");
                    }
                    last_progress = Instant::now();
                    published = bytes;
                }
                PullProgress::Streaming(_) => {}
                PullProgress::Received => break Ok(()),
                PullProgress::Failed => break Err(AppError::Http("手机主动接收时连接中断".into())),
            }
            // 等待手机取件时也要响应用户取消。暂停期间不计入空闲超时。
            match timeout(Duration::from_millis(250), updates.changed()).await {
                Ok(Ok(())) => {
                    last_update = Instant::now();
                    continue;
                }
                Err(_) if control.paused => {
                    last_update = Instant::now();
                    continue;
                }
                Err(_) if last_update.elapsed() < IDLE_TIMEOUT => continue,
                _ => {}
            }
            let message = match state {
                PullProgress::Waiting => {
                    "手机未向电脑发起接收，请保持手机互传页打开并确认手机能访问电脑"
                }
                _ => "手机主动接收超时，请检查手机与电脑的连接",
            };
            break Err(AppError::Http(message.into()));
        };

        self.0
            .pending_pulls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        result
    }

    pub(super) async fn serve_file_pull(&self, stream: &mut TcpStream, query: Option<&str>) {
        let claimed = self.claim_file_pull(stream, query);
        let Some((path, offer, progress)) = claimed else {
            respond(stream, "204 No Content", "text/plain", b"").await;
            return;
        };

        let id = offer.id.clone();
        self.perf_start(&id);
        let result = async {
            let mut file = tokio::fs::File::open(path).await?;
            let meta = file.metadata().await?;
            anyhow::ensure!(meta.is_file() && meta.len() == offer.size, "源文件长度已变化");
            let offer_header = STANDARD.encode(serde_json::to_vec(&offer)?);
            let sender_id = self.0.info.id.as_str();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\
                 {OFFER_HEADER}: {offer_header}\r\n{SENDER_HEADER}: {sender_id}\r\nConnection: close\r\n\r\n",
                offer.size
            );
            timeout(IDLE_TIMEOUT, stream.write_all(head.as_bytes())).await??;

            let mut buf = vec![0; CHUNK_SIZE];
            let mut sent = 0;
            while sent < offer.size {
                self.wait_if_paused(&id).await?;
                anyhow::ensure!(!progress.is_closed(), "主动取件任务已结束");
                let count = (offer.size - sent).min(CHUNK_SIZE as u64) as usize;
                let r0 = Instant::now();
                timeout(IDLE_TIMEOUT, file.read_exact(&mut buf[..count])).await??;
                let read_t = r0.elapsed();
                let w0 = Instant::now();
                timeout(IDLE_TIMEOUT, stream.write_all(&buf[..count])).await??;
                let write_t = w0.elapsed();
                sent += count as u64;
                self.perf_record(&id, count as u64, read_t, write_t);
                progress.send_if_modified(|state| {
                    if matches!(state, PullProgress::Streaming(_)) {
                        *state = PullProgress::Streaming(sent);
                        true
                    } else {
                        false
                    }
                });
            }
            stream.shutdown().await?;
            self.perf_finish(&id, "pull发送", &offer.name, offer.size);
            Ok::<_, anyhow::Error>(())
        }.await;

        if let Err(e) = result {
            self.perf_discard(&id);
            tracing::warn!("[lan] 手机主动接收连接中断: {e}");
            progress.send_if_modified(|state| {
                if matches!(state, PullProgress::Streaming(_)) {
                    *state = PullProgress::Failed;
                    true
                } else {
                    false
                }
            });
        }
    }

    fn claim_file_pull(
        &self,
        stream: &TcpStream,
        query: Option<&str>,
    ) -> Option<(PathBuf, OfferPayload, watch::Sender<PullProgress>)> {
        let ip = stream.peer_addr().ok()?.ip();
        let query = parse_query(query)?;
        let device_id = query.get("device")?;
        let pending = self
            .0
            .pending_pulls
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let file = pending.values().find(|file| {
            file.device_id == *device_id
                && file.address == ip
                && matches!(*file.progress.borrow(), PullProgress::Waiting)
        })?;
        file.progress.send_replace(PullProgress::Streaming(0));
        Some((file.path.clone(), file.offer.clone(), file.progress.clone()))
    }

    pub(super) fn confirm_file_pull(
        &self,
        stream: &TcpStream,
        query: Option<&str>,
    ) -> (&'static str, &'static str, Vec<u8>) {
        let confirm = || {
            let ip = stream.peer_addr().ok()?.ip();
            let query = parse_query(query)?;
            let pending = self
                .0
                .pending_pulls
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let file = pending.get(query.get("id")?)?;
            if file.address != ip || file.device_id != *query.get("device")? {
                return None;
            }
            if self.control_snapshot(&file.offer.id).cancelled {
                return None;
            }
            let accepted = file.progress.send_if_modified(|state| {
                if matches!(state, PullProgress::Streaming(sent) if *sent == file.offer.size) {
                    *state = PullProgress::Received;
                    true
                } else {
                    false
                }
            });
            accepted.then_some(())
        };
        if confirm().is_some() {
            ("200 OK", "text/plain", b"ok".to_vec())
        } else {
            ("404 Not Found", "text/plain", b"unknown transfer".to_vec())
        }
    }

    #[cfg(target_os = "android")]
    pub(super) fn start_file_pull_polling(&self, mut stop: watch::Receiver<bool>) {
        use futures_util::{stream::FuturesUnordered, StreamExt};
        use std::collections::HashSet;

        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut active = HashSet::new();
            let mut polls = FuturesUnordered::new();
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    Some(id) = polls.next(), if !polls.is_empty() => {
                        active.remove(&id);
                    }
                    _ = tick.tick() => {
                        // 大文件可能持续数分钟。其他设备继续轮询，同一设备只保留一个取件请求。
                        for device in service.list_devices() {
                            if device.file_pull && active.insert(device.id.clone()) {
                                let service = service.clone();
                                polls.push(async move {
                                    service.poll_file_pull(&device).await;
                                    device.id
                                });
                            }
                        }
                    }
                }
            }
        });
    }

    #[cfg(target_os = "android")]
    async fn poll_file_pull(&self, device: &LanDevice) {
        if let Err(e) = self.receive_file_pull(device).await {
            tracing::debug!("[lan] 从 {} 主动接收文件失败: {e}", device.ip);
        }
    }

    #[cfg(any(target_os = "android", test))]
    async fn receive_file_pull(&self, device: &LanDevice) -> anyhow::Result<()> {
        let client = direct_client_for(&device.ip)?;
        let base = format!("http://{}:{}", device.ip, device.port);
        let device_id = self.0.info.id.as_str();
        let response = timeout(
            Duration::from_secs(4),
            client
                .get(format!("{base}/file-pull"))
                .query(&[("device", device_id)])
                .send(),
        )
        .await??;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(());
        }
        let response = response.error_for_status()?;
        anyhow::ensure!(response.status() == reqwest::StatusCode::OK, "取件响应无效");
        let headers = response.headers();
        let sender = headers.get(SENDER_HEADER).and_then(|v| v.to_str().ok());
        anyhow::ensure!(sender == Some(device.id.as_str()), "发送设备身份不匹配");
        let offer_bytes = STANDARD.decode(
            headers
                .get(OFFER_HEADER)
                .ok_or_else(|| anyhow::anyhow!("缺少文件信息"))?
                .as_bytes(),
        )?;
        let mut offer: OfferPayload = serde_json::from_slice(&offer_bytes)?;
        offer.from_id.clone_from(&device.id);
        let id = offer.id.as_str();
        anyhow::ensure!(
            id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "文件传输 ID 无效"
        );
        anyhow::ensure!(
            response.content_length() == Some(offer.size),
            "响应文件长度与发送信息不符"
        );
        // GET /file-pull 始终从文件头返回完整内容，不能套用推送协议的续传偏移。
        offer.resume_from = 0;
        let (status, _, body) = self.handle_offer(&serde_json::to_vec(&offer)?).await;
        anyhow::ensure!(status == "200 OK", "无法创建接收文件");
        let ack: OfferAck = serde_json::from_slice(&body)?;
        let guard = self.transfer_write_lock(id).lock_owned().await;
        // handle_offer 可能把重装后的设备 ID 归到历史会话，必须复用它确定的真实路径。
        let transfer = self
            .transfer_by_id(id)
            .ok_or_else(|| anyhow::anyhow!("找不到接收记录"))?;
        anyhow::ensure!(
            ack.ok
                && transfer.direction == "in"
                && transfer.peer_id == device.id
                && transfer.size == offer.size
                && transfer.name == safe_file_name(&offer.name),
            "接收记录与发送信息不匹配"
        );
        if transfer.status == LanTransferStatus::Done {
            // 上次入库成功但确认丢失。读取并丢弃重发的响应体，避免提前断开让旧发送端判为失败。
            drop(guard);
            let mut response = response;
            while timeout(IDLE_TIMEOUT, response.chunk()).await??.is_some() {}
        } else {
            anyhow::ensure!(
                matches!(
                    transfer.status,
                    LanTransferStatus::Receiving | LanTransferStatus::Paused
                ) && transfer.received == 0
                    && ack.resume_from == Some(0),
                "当前任务无法接收文件"
            );
            let result = self.write_file_pull(&transfer, response).await;
            if result.is_err() && !self.control_snapshot(id).cancelled {
                // 缓冲区尚未写出的字节不能计入失败时的断点。
                let saved = tokio::fs::metadata(&transfer.path)
                    .await
                    .map(|m| m.len().min(transfer.size))
                    .unwrap_or_default();
                self.patch_transfer(id, |t| t.received = saved);
            }
            drop(guard);
            let result = match result {
                Ok(()) => {
                    let (status, _, body) = self.handle_done(Some(&format!("id={id}"))).await;
                    if status == "200 OK" {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!(
                            "保存文件失败: {}",
                            String::from_utf8_lossy(&body)
                        ))
                    }
                }
                Err(e) => Err(e),
            };
            if let Err(e) = result {
                self.perf_discard(id);
                let cancelled = self.control_snapshot(id).cancelled;
                if let Some(t) = self
                    .patch_transfer(id, |t| {
                        if !cancelled
                            && matches!(
                                t.status,
                                LanTransferStatus::Receiving | LanTransferStatus::Paused
                            )
                        {
                            t.status = LanTransferStatus::Failed;
                        }
                    })
                    .filter(|t| t.status == LanTransferStatus::Failed)
                {
                    self.emit_transfer(&t, "lan-progress");
                    self.persist_received_message(&t).await;
                }
                return Err(e);
            }
        }

        // 最后一批数据送达与发送端发布完成进度可能同时发生。仅重试确认，不重新写文件。
        let mut retries = 2;
        loop {
            let ack = client
                .post(format!("{base}/file-pull/received"))
                .query(&[("id", id), ("device", device_id)])
                .timeout(Duration::from_secs(4))
                .send()
                .await
                .and_then(reqwest::Response::error_for_status);
            match ack {
                Ok(_) => return Ok(()),
                Err(e) if retries == 0 => return Err(e.into()),
                Err(_) => {
                    retries -= 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    #[cfg(any(target_os = "android", test))]
    async fn write_file_pull(
        &self,
        transfer: &LanTransfer,
        mut response: reqwest::Response,
    ) -> anyhow::Result<()> {
        let id = &transfer.id;
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&transfer.path)
            .await?;
        // reqwest 的 chunk 常常只有几 KiB。合并系统写入，避免逐包调度阻塞线程和刷新 UI。
        let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        let mut received = 0u64;
        let mut last_progress = Instant::now();
        loop {
            self.wait_if_paused(id).await?;
            let r0 = Instant::now();
            let Some(bytes) = timeout(IDLE_TIMEOUT, response.chunk()).await?? else {
                break;
            };
            let read_time = r0.elapsed();
            anyhow::ensure!(
                bytes.len() as u64 <= transfer.size - received,
                "文件长度超出发送信息"
            );
            let w0 = Instant::now();
            writer.write_all(&bytes).await?;
            received += bytes.len() as u64;
            self.perf_record(id, bytes.len() as u64, w0.elapsed(), read_time);
            if received < transfer.size && last_progress.elapsed() >= PROGRESS_INTERVAL {
                if let Some(t) = self.patch_transfer(id, |t| t.received = received) {
                    self.emit_transfer(&t, "lan-progress");
                }
                last_progress = Instant::now();
            }
        }
        anyhow::ensure!(received == transfer.size, "文件接收不完整");
        writer.flush().await?;
        self.patch_transfer(id, |t| t.received = received);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造不启动后台监听、接收目录固定为 dir 的测试实例。
    fn test_service(name: &str, dir: std::path::PathBuf) -> LanService {
        LanService::new_for_test(name, dir)
    }

    fn device(id: &str, port: u16) -> LanDevice {
        LanDevice {
            id: id.into(),
            installation_id: id.into(),
            name: id.into(),
            platform: "Android".into(),
            ip: "127.0.0.1".into(),
            port,
            last_seen: now_millis(),
            reachable: Some(true),
            health_fails: 0,
            file_pull: true,
            app_running: true,
            app_running_at: now_millis(),
        }
    }

    fn offer(size: u64) -> OfferPayload {
        OfferPayload {
            id: random_id(),
            from: "sender".into(),
            from_id: "sender".into(),
            name: "test.bin".into(),
            size,
            mime: "application/octet-stream".into(),
            ver: 3,
            session_key: "sender".into(),
            resume_from: 0,
        }
    }

    #[tokio::test]
    async fn pull_round_trip_preserves_empty_and_multichunk_files_on_retry() {
        let root = std::env::temp_dir().join(format!("jc-pull-{}", random_id()));
        std::fs::create_dir_all(&root).unwrap();
        let sender = Arc::new(test_service("sender", root.join("unused")));
        let receiver = test_service("receiver", root.join("inbox"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = device("sender", listener.local_addr().unwrap().port());
        let target = device("receiver", 0);
        let server = sender.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(server.clone().handle_http(stream));
            }
        });
        for size in [0, CHUNK_SIZE + 37] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let offer = offer(size as u64);
            let path = root.join("source.bin");
            std::fs::write(&path, &data).unwrap();
            for _ in 0..2 {
                let (sent, received) = timeout(Duration::from_secs(8), async {
                    tokio::join!(
                        biased;
                        sender.queue_file_pull(&target, path.clone(), offer.clone()),
                        receiver.receive_file_pull(&source)
                    )
                })
                .await
                .unwrap();
                received.unwrap();
                sent.unwrap();
                let t = receiver.transfer_by_id(&offer.id).unwrap();
                assert_eq!(t.status, LanTransferStatus::Done);
                assert_eq!(t.received, size as u64);
                assert_eq!(std::fs::read(t.path).unwrap(), data);
            }
        }
        assert_eq!(
            std::fs::read_dir(root.join("inbox/sender"))
                .unwrap()
                .count(),
            2
        );
        task.abort();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn pull_rejects_early_confirmation_and_stops_on_cancel() {
        let sender = test_service("sender", std::env::temp_dir().join(random_id()));
        let target = device("receiver", 0);
        let offer = offer(1);
        let id = offer.id.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let (result, _) = tokio::join!(
            biased;
            sender.queue_file_pull(&target, PathBuf::new(), offer),
            async {
                sender.claim_file_pull(&stream, Some("device=receiver")).unwrap();
                let query = format!("id={id}&device=receiver");
                assert_ne!(sender.confirm_file_pull(&stream, Some(&query)).0, "200 OK");
                sender.set_cancelled(&id);
            }
        );
        assert!(matches!(result, Err(AppError::Cancelled(_))));
        assert!(sender.0.pending_pulls.lock().unwrap().is_empty());
    }
}
