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

//! 本地媒体服务：只监听 127.0.0.1 的极简静态文件服务器。
//!
//! 用途：Android WebView 里的 `<video>` 无法加载 `file://`、`asset://`，也无法直接读
//! `content://`（FileProvider URI 只对其它 App 生效）。视频要能边下边播、随意拖动进度，
//! 最可靠的做法是把它映射成一个支持 Range 的 http://127.0.0.1:<port> 地址。
//!
//! 安全约束：只绑定回环地址；路径不直接暴露在 URL 上，而是换成一次性随机 token，
//! 外部（局域网内其它设备）无法访问，也无法借此读取任意文件。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use rand::Rng;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

/// 最多同时登记的文件数；超出后整体清空（前端每次打开预览都会重新登记）
const MAX_ENTRIES: usize = 200;
const CHUNK: usize = 256 * 1024;

struct MediaServer {
    port: u16,
    files: Mutex<HashMap<String, PathBuf>>,
}

static SERVER: OnceLock<Arc<MediaServer>> = OnceLock::new();

/// 登记文件并返回可供 WebView 播放的本地地址（幂等启动服务）
pub async fn local_url(path: &str) -> Result<String, String> {
    let server = match SERVER.get() {
        Some(s) => s.clone(),
        None => {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|e| format!("本地媒体服务启动失败: {e}"))?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("本地媒体服务启动失败: {e}"))?
                .port();
            let server = Arc::new(MediaServer {
                port,
                files: Mutex::new(HashMap::new()),
            });
            let accept = server.clone();
            tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            let srv = accept.clone();
                            tokio::spawn(async move { srv.handle(stream).await; });
                        }
                        Err(e) => {
                            tracing::warn!("[media] accept 失败: {e}");
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        }
                    }
                }
            });
            // 并发调用时可能已被别的调用抢先写入，两种结果都可用
            let _ = SERVER.set(server.clone());
            SERVER.get().cloned().unwrap_or(server)
        }
    };

    let file = PathBuf::from(path);
    if !file.is_file() {
        return Err("文件不存在或已被移动".to_string());
    }
    let token: String = {
        let mut rng = rand::thread_rng();
        (0..24)
            .map(|_| {
                let idx = rng.gen_range(0..16);
                char::from_digit(idx, 16).unwrap_or('0')
            })
            .collect()
    };
    {
        let mut files = server.files.lock().await;
        if files.len() >= MAX_ENTRIES {
            files.clear();
        }
        files.insert(token.clone(), file);
    }
    Ok(format!("http://127.0.0.1:{}/m/{}", server.port, token))
}

impl MediaServer {
    async fn handle(&self, mut stream: TcpStream) {
        let mut buf = Vec::with_capacity(8 * 1024);
        let mut tmp = [0u8; 8 * 1024];
        let head_end = loop {
            if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 16 * 1024 {
                return;
            }
            match tokio::time::timeout(std::time::Duration::from_secs(20), stream.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
                Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.lines();
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_ascii_uppercase();
        let target = parts.next().unwrap_or("").to_string();
        let mut range_header: Option<String> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("range") {
                    range_header = Some(v.trim().to_string());
                }
            }
        }
        let token = target
            .split_once('?')
            .map(|(p, _)| p)
            .unwrap_or(target.as_str())
            .trim_start_matches("/m/")
            .to_string();
        let file = {
            let files = self.files.lock().await;
            files.get(&token).cloned()
        };
        let Some(file) = file else {
            respond_head_only(&mut stream, "404 Not Found").await;
            return;
        };
        let meta = match tokio::fs::metadata(&file).await {
            Ok(m) => m,
            Err(_) => {
                respond_head_only(&mut stream, "404 Not Found").await;
                return;
            }
        };
        let size = meta.len();
        let mime = mime_for(&file);
        let (start, end) = parse_range(range_header.as_deref(), size);

        let mut f = match tokio::fs::File::open(&file).await {
            Ok(f) => f,
            Err(_) => {
                respond_head_only(&mut stream, "404 Not Found").await;
                return;
            }
        };
        if start > 0 && f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            respond_head_only(&mut stream, "500 Internal Server Error").await;
            return;
        }
        let len = end.saturating_sub(start) + 1;
        let head_str = if start == 0 && end + 1 >= size {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\n\
                 Accept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            )
        } else {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {len}\r\n\
                 Content-Range: bytes {start}-{end}/{size}\r\nAccept-Ranges: bytes\r\n\
                 Access-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            )
        };
        if method == "HEAD" {
            let _ = stream.write_all(head_str.as_bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }
        if stream.write_all(head_str.as_bytes()).await.is_err() {
            return;
        }
        let mut remaining = len;
        let mut chunk = vec![0u8; CHUNK];
        while remaining > 0 {
            let want = remaining.min(CHUNK as u64) as usize;
            match f.read(&mut chunk[..want]).await {
                Ok(0) => break,
                Ok(n) => {
                    if stream.write_all(&chunk[..n]).await.is_err() {
                        return;
                    }
                    remaining -= n as u64;
                }
                Err(_) => return,
            }
        }
        let _ = stream.flush().await;
        let _ = stream.shutdown().await;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_range(header: Option<&str>, size: u64) -> (u64, u64) {
    if size == 0 {
        return (0, 0);
    }
    let last = size - 1;
    let Some(header) = header else { return (0, last) };
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return (0, last);
    };
    let spec = spec.split(',').next().unwrap_or("").trim();
    let (a, b) = match spec.split_once('-') {
        Some(v) => v,
        None => return (0, last),
    };
    if a.is_empty() {
        // bytes=-N：最后 N 字节
        if let Ok(n) = b.parse::<u64>() {
            if n == 0 {
                return (0, last);
            }
            return (size.saturating_sub(n), last);
        }
        return (0, last);
    }
    let start = a.parse::<u64>().unwrap_or(0).min(last);
    let end = if b.is_empty() {
        last
    } else {
        b.parse::<u64>().unwrap_or(last).min(last)
    };
    if end < start {
        (start, last)
    } else {
        (start, end)
    }
}

fn mime_for(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "pdf" => "application/pdf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

async fn respond_head_only(stream: &mut TcpStream, status: &str) {
    let head = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.shutdown().await;
}
