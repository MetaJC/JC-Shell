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

//! 桌面端登录认证 Tauri Commands
//! 作者：JC

use std::sync::Arc;

use tauri::{AppHandle, Emitter};

use crate::common::{AppError, AppResult};
use crate::repositories::setting_repo::SettingRepository;
use crate::services::auth::{
    AuthClientConfig, AuthState, AuthService, OAuthClient, PhoneCaptchaData, QrConfirmResult,
    QrStatus, QrTicket,
};
use crate::AppState;

/// 持久化 OAuth 配置的 setting key
const SETTING_KEY_OAUTH: &str = "oauth_config";

/// 发起登录 (启动本地回调 + 打开浏览器)
#[tauri::command]
pub async fn start_login(
    app: AppHandle,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<AuthState> {
    oauth.start_login(app).await
}

/// 查询当前登录态
#[tauri::command]
pub async fn get_auth_state(
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<AuthState> {
    oauth.current_state().await
}

/// 登出 (吊销 token + 清理 KeyChain)；广播匿名态，保证所有窗口登录态同步
#[tauri::command]
pub async fn logout(
    app: AppHandle,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<()> {
    oauth.logout().await?;
    let _ = app.emit("auth_state_changed", AuthState::Anonymous);
    Ok(())
}

/// 取消登录：清除 pending 会话并广播匿名态
#[tauri::command]
pub async fn cancel_login(
    app: AppHandle,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<()> {
    oauth.cancel_login(app).await
}

/// 读取 OAuth 配置
#[tauri::command]
pub async fn get_oauth_config(
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<AuthClientConfig> {
    Ok(oauth.cfg_snapshot().await)
}

/// 保存 OAuth 配置 (内存 + 持久化到 app_setting 表)
#[tauri::command]
pub async fn set_oauth_config(
    cfg: AuthClientConfig,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
    state: tauri::State<'_, Arc<AppState>>,
) -> AppResult<()> {
    oauth.update_config(cfg.clone()).await;
    let json = serde_json::to_string(&cfg)?;
    let repo = SettingRepository::new(&state.db);
    repo.upsert(SETTING_KEY_OAUTH, &json).await
}

// ===== APP 内手机号登录（移动端，无需跳转浏览器） =====

/// 拉取滑块验证码（AJ-Captcha）
#[tauri::command]
pub async fn phone_captcha_get(
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<PhoneCaptchaData> {
    oauth.phone_captcha_get().await
}

/// 校验滑块位置：返回发送短信所需的 captchaToken
#[tauri::command]
pub async fn phone_captcha_check(
    token: String,
    secret_key: String,
    x: u32,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<String> {
    oauth.phone_captcha_check(token, secret_key, x).await
}

/// 发送短信验证码（需 captchaToken）
#[tauri::command]
pub async fn phone_sms_send(
    phone: String,
    captcha_token: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<i64> {
    oauth.phone_sms_send(phone, captcha_token).await
}

/// 查询发送冷却剩余秒数（用于恢复倒计时）
#[tauri::command]
pub async fn phone_sms_cooldown(
    phone: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<i64> {
    oauth.phone_sms_cooldown(phone).await
}

// ===== 扫码登录（PC 生成二维码 ↔ 手机 APP 扫码确认） =====

/// PC：创建扫码票据（二维码内容由 qrContent 在前端渲染）
#[tauri::command]
pub async fn qr_login_create(
    platform: Option<String>,
    device_id: Option<String>,
    os_family: Option<String>,
    app_version: Option<String>,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<QrTicket> {
    oauth.qr_create(platform, device_id, os_family, app_version).await
}

/// PC：轮询状态；CONFIRMED 时验证并保存 token，广播登录态到所有窗口
#[tauri::command]
pub async fn qr_login_status(
    app: AppHandle,
    ticket: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<QrStatus> {
    let status = oauth.qr_status(&ticket).await?;
    if status.status == "CONFIRMED" {
        let access = status.access_token.clone().unwrap_or_default();
        let refresh = status.refresh_token.clone().unwrap_or_default();
        let user = oauth.finish_qr_login(&access, &refresh, status.expires_in).await?;
        let _ = app.emit("auth_state_changed", AuthState::Authenticated { user });
    }
    Ok(status)
}

/// PC：取消二维码
#[tauri::command]
pub async fn qr_login_cancel(
    ticket: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<()> {
    oauth.qr_cancel(&ticket).await
}

/// 把 reqwest 传输层错误翻成用户能看懂的提示（原始错误附在后面便于排查）
///
/// 典型场景：手机常驻后台后连接池里的 socket 被运营商 NAT 掐断，
/// 扫码时复用到死连接会得到 `error sending request`，直接展示英文原文用户无法理解。
fn friendly_net_error(err: AppError) -> AppError {
    if let AppError::Internal(msg) = &err {
        if msg.contains("error sending request")
            || msg.contains("HTTP 请求失败")
            || msg.contains("tcp connect error")
            || msg.contains("timed out")
        {
            return AppError::Internal(format!(
                "网络连接失败：连不上后端服务器，请检查手机网络后重试。({msg})"
            ));
        }
    }
    err
}

/// 手机：扫码后标记已扫描（匿名）
#[tauri::command]
pub async fn qr_scan(
    ticket: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<()> {
    oauth
        .qr_scan(&ticket, None)
        .await
        .map_err(friendly_net_error)
}

/// 手机：确认登录（Bearer JWT，手机端需已登录）
#[tauri::command]
pub async fn qr_confirm(
    ticket: String,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<QrConfirmResult> {
    oauth.qr_confirm(&ticket).await.map_err(friendly_net_error)
}

/// 手机号 + 验证码一步登录
#[tauri::command]
pub async fn phone_login(
    phone: String,
    code: String,
    agreed_user_agreement_version: Option<String>,
    agreed_privacy_policy_version: Option<String>,
    oauth: tauri::State<'_, Arc<OAuthClient>>,
) -> AppResult<AuthState> {
    oauth
        .phone_login(
            phone,
            code,
            agreed_user_agreement_version,
            agreed_privacy_policy_version,
            crate::services::telemetry::PROJECT_CODE.to_string(),
        )
        .await
}