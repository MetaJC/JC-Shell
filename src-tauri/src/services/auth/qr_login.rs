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

//! 扫码登录（PC 生成二维码 ↔ 手机 APP 扫码确认）
//! 作者：JC
//! 后端票据接口在 jc-official: /api/openjc/client/auth/qr/**

use serde::{Deserialize, Serialize};

use crate::common::{AppError, AppResult};
use crate::services::auth::{OAuthClient, UserInfo};

/// PC 创建二维码票据返回
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrTicket {
    pub ticket: String,
    pub qr_content: String,
    pub expires_in: u64,
    pub poll_interval: u64,
    pub status: String,
}

/// 轮询状态；CONFIRMED 时携带 token（一次消费）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QrStatus {
    pub status: String,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// 手机确认结果
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QrConfirmResult {
    pub status: String,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
}

impl OAuthClient {
    /// PC：创建扫码票据
    pub async fn qr_create(
        &self,
        platform: Option<String>,
        device_id: Option<String>,
        os_family: Option<String>,
        app_version: Option<String>,
    ) -> AppResult<QrTicket> {
        let cfg = self.cfg_snapshot().await;
        let body = serde_json::json!({
            "clientId": cfg.client_id,
            "scope": cfg.scopes,
            "clientType": "JC_SHELL",
            "platform": platform,
            "deviceId": device_id,
            "osFamily": os_family,
            "appVersion": app_version,
        });
        self.post_json("/api/openjc/client/auth/qr/create", body)
            .await?
            .data
            .ok_or_else(|| AppError::Internal("后端未返回扫码票据".into()))
    }

    /// PC：轮询扫码状态（匿名）
    pub async fn qr_status(&self, ticket: &str) -> AppResult<QrStatus> {
        let path = format!(
            "/api/openjc/client/auth/qr/status?ticket={}",
            urlencode(ticket)
        );
        self.get_public_json(&path)
            .await?
            .data
            .ok_or_else(|| AppError::Internal("后端未返回扫码状态".into()))
    }

    /// PC：取消二维码
    pub async fn qr_cancel(&self, ticket: &str) -> AppResult<()> {
        let cfg = self.cfg_snapshot().await;
        let body = serde_json::json!({ "ticket": ticket, "clientId": cfg.client_id });
        self.post_json::<serde_json::Value>("/api/openjc/client/auth/qr/cancel", body)
            .await?;
        Ok(())
    }

    /// 手机：扫码标记（匿名）
    pub async fn qr_scan(&self, ticket: &str, client_id: Option<String>) -> AppResult<()> {
        let body = serde_json::json!({ "ticket": ticket, "clientId": client_id });
        self.post_json::<serde_json::Value>("/api/openjc/client/auth/qr/scan", body)
            .await?;
        Ok(())
    }

    /// 手机：确认登录（Bearer JWT，需手机端已登录）
    pub async fn qr_confirm(&self, ticket: &str) -> AppResult<QrConfirmResult> {
        let access = self.ensure_access_token().await?;
        let cfg = self.cfg_snapshot().await;
        let body = serde_json::json!({ "ticket": ticket, "clientId": cfg.client_id });
        let path = "/api/openjc/client/auth/qr/confirm";
        let url = format!("{}{}", cfg.server_base_url.trim_end_matches('/'), path);
        let resp = self
            .http()
            .post(&url)
            .bearer_auth(&access)
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Internal(format!("HTTP 请求失败: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(AppError::Internal(format!("HTTP {status}: {text}")));
        }
        let parsed: super::oauth_impl::ApiData<QrConfirmResult> = serde_json::from_str(&text)
            .map_err(|e| AppError::Internal(format!("响应解析失败({path}): {e}")))?;
        if parsed.code != 0 {
            return Err(AppError::Internal(
                parsed.message.unwrap_or_else(|| format!("业务失败 code={}", parsed.code)),
            ));
        }
        parsed
            .data
            .ok_or_else(|| AppError::Internal("后端未返回确认结果".into()))
    }

    /// 扫码确认后：验证 token、持久化并写入缓存；返回用户信息供事件广播
    pub async fn finish_qr_login(
        &self,
        access: &str,
        refresh: &str,
        expires_in: u64,
    ) -> AppResult<UserInfo> {
        if access.is_empty() {
            return Err(AppError::Unauthorized("后端未返回 access_token".into()));
        }
        let user = self
            .get_json::<UserInfo>("/api/openjc/client/auth/me", access)
            .await?
            .data
            .ok_or_else(|| AppError::Internal("后端未返回用户信息".into()))?;
        OAuthClient::store_tokens(access, refresh, expires_in)?;
        self.cache_access_token(access).await;
        Ok(user)
    }
}

/// 极简 URL 编码（票据为 base64url，实际只编码少数特殊字符）
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
