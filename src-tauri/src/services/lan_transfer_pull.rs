// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0

//! 文件直连失败时，允许 Android 从发送端主动取件。

use std::path::PathBuf;
use std::time::Instant;
use tokio::time::timeout;

use base64::{engine::general_purpose::STANDARD, Engine};

use super::*;

const IDLE_TIMEOUT: Duration = Duration::from_secs(25);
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

        let result = loop {
            let state = *updates.borrow_and_update();
            match state {
                PullProgress::Waiting => {}
                PullProgress::Streaming(bytes) => {
                    if let Some(t) = self.patch_transfer(&id, |t| t.received = bytes) {
                        self.emit_transfer(&t, "lan-send-progress");
                    }
                }
                PullProgress::Received => break Ok(()),
                PullProgress::Failed => break Err(AppError::Http("手机主动接收时连接中断".into())),
            }
            if !matches!(timeout(IDLE_TIMEOUT, updates.changed()).await, Ok(Ok(()))) {
                let message = match state {
                    PullProgress::Waiting => {
                        "手机未向电脑发起接收，请保持手机互传页打开并确认手机能访问电脑"
                    }
                    _ => "手机主动接收超时，请检查手机与电脑的连接",
                };
                break Err(AppError::Http(message.into()));
            }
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
            let accepted = file.progress.send_if_modified(|state| {
                if matches!(state, PullProgress::Streaming(_)) {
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
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let poll = async {
                    let devices = service.list_devices();
                    futures_util::future::join_all(
                        devices
                            .iter()
                            .filter(|device| device.file_pull)
                            .map(|device| service.poll_file_pull(device)),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                };
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    _ = poll => {}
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

    #[cfg(target_os = "android")]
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
        let mut response = response.error_for_status()?;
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
        let session = if offer.session_key.trim().is_empty() {
            safe_session_key(&offer.from_id)
        } else {
            safe_session_key(&offer.session_key)
        };
        let temp = self.inbox_dir_for(&session)?.join(format!("{id}.part"));
        let (status, _, _) = self.handle_offer(&serde_json::to_vec(&offer)?).await;
        anyhow::ensure!(status == "200 OK", "无法创建接收文件");

        self.perf_start(id);
        let result = async {
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .open(&temp)
                .await?;
            let mut received = 0;
            while let Some(bytes) = timeout(IDLE_TIMEOUT, response.chunk()).await?? {
                received += bytes.len() as u64;
                anyhow::ensure!(received <= offer.size, "文件长度超出发送信息");
                let w0 = Instant::now();
                file.write_all(&bytes).await?;
                self.perf_record(id, bytes.len() as u64, w0.elapsed(), Duration::ZERO);
                if let Some(t) = self.patch_transfer(id, |t| t.received = received) {
                    self.emit_transfer(&t, "lan-progress");
                }
            }
            anyhow::ensure!(received == offer.size, "文件接收不完整");
            file.flush().await?;
            drop(file);
            let (status, _, body) = self.handle_done(Some(&format!("id={id}"))).await;
            anyhow::ensure!(
                status == "200 OK",
                "保存文件失败: {}",
                String::from_utf8_lossy(&body)
            );
            self.perf_finish(id, "pull接收", &offer.name, offer.size);
            Ok::<_, anyhow::Error>(())
        }
        .await;

        if let Err(e) = result {
            let _ = tokio::fs::remove_file(&temp).await;
            if let Some(t) = self.patch_transfer(id, |t| t.status = LanTransferStatus::Failed) {
                self.emit_transfer(&t, "lan-progress");
            }
            return Err(e);
        }

        client
            .post(format!("{base}/file-pull/received"))
            .query(&[("id", id), ("device", device_id)])
            .timeout(Duration::from_secs(4))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}
