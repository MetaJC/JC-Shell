// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// 局域网互传后台保活插件：
//  - Android：前台服务（常驻通知）+ WiFi Lock + WakeLock，保证切后台/锁屏后
//    Rust 的 UDP 发现心跳与 HTTP 文件服务继续运行，大文件可后台续传。
//  - iOS：尽力而为的 beginBackgroundTask 续期（无 VoIP/音频 entitlement 时
//    系统仍会限制时长，需向用户说明）。
//  - 桌面：no-op（cfg(mobile) 下整个 crate 才有效，桌面端不引入本依赖）。
#![cfg(mobile)]

use tauri::{
    plugin::{Builder, PluginHandle, TauriPlugin},
    Manager, Runtime,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(mobile)]
    #[error(transparent)]
    PluginInvoke(#[from] tauri::plugin::mobile::PluginInvokeError),
    #[error("{0}")]
    Message(String),
}

impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(target_os = "android")]
const PLUGIN_IDENTIFIER: &str = "app.tauri.lankeepalive";

#[cfg(target_os = "ios")]
tauri::ios_plugin_binding!(init_plugin_lan_keepalive);

/// 访问 LAN 保活原生能力
pub struct LanKeepAlive<R: Runtime>(PluginHandle<R>);

impl<R: Runtime> LanKeepAlive<R> {
    /// 启动前台保活（传入通知标题/内容、共享数据目录与原生离线监听端口）
    pub fn start(
        &self,
        title: String,
        body: String,
        shared_dir: String,
        http_port: u16,
    ) -> crate::Result<()> {
        self.0
            .run_mobile_plugin(
                "start",
                serde_json::json!({
                    "title": title,
                    "body": body,
                    "sharedDir": shared_dir,
                    "httpPort": http_port,
                    "appRunning": true,
                }),
            )
            .map_err(Error::PluginInvoke)
    }

    /// 停止前台保活
    pub fn stop(&self) -> crate::Result<()> {
        self.0.run_mobile_plugin("stop", ()).map_err(Error::PluginInvoke)
    }

    /// 查询是否处于保活状态（原生侧返回 JSObject { active }）
    pub fn is_active(&self) -> crate::Result<bool> {
        #[derive(serde::Deserialize)]
        struct Active { active: bool }
        let r: Active = self.0.run_mobile_plugin("is_active", ()).map_err(Error::PluginInvoke)?;
        Ok(r.active)
    }

    /// 获取跨重装稳定的安装标识（Android ID / iOS Keychain UUID）
    pub fn installation_id(&self) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct InstallationId { id: String }
        let r: InstallationId = self.0
            .run_mobile_plugin("installation_id", ())
            .map_err(Error::PluginInvoke)?;
        Ok(r.id)
    }

    /// Android 原生 intent 中待消费的互传深链（冷启动与温启动统一队列）
    #[cfg(target_os = "android")]
    pub fn take_pending_deep_links(&self) -> crate::Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Pending { urls: Vec<String> }
        let r: Pending = self
            .0
            .run_mobile_plugin("take_pending_deep_links", ())
            .map_err(Error::PluginInvoke)?;
        Ok(r.urls)
    }

    /// 获取真实设备名（原生侧返回 JSObject { name }，Android 为蓝牙名/型号）
    pub fn device_name(&self) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct DeviceName { name: String }
        let r: DeviceName = self.0.run_mobile_plugin("device_name", ()).map_err(Error::PluginInvoke)?;
        Ok(r.name)
    }

    /// 生成图片预览 data URL（原生按最大边长缩放后返回 base64）
    ///
    /// 必须用异步 JNI：同步版 run_mobile_plugin 会阻塞 Tokio worker 等待 Android
    /// 主线程回调，大图解码时表现为「发送图片后整个 APP 卡住」。
    pub async fn image_data(&self, path: String, max_px: i32) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct ImageData { data: String }
        let r: ImageData = self
            .0
            .run_mobile_plugin_async("image_data", serde_json::json!({ "path": path, "maxPx": max_px }))
            .await
            .map_err(Error::PluginInvoke)?;
        Ok(r.data)
    }

    /// 视频预览：封面 data URL 或应用内播放用的 content:// URI
    ///
    /// 必须用异步 JNI：原生侧把封面解码放到了后台线程（主线程解码会直接冻住界面），
    /// 同步版 run_mobile_plugin 会一直占着调用线程等主线程回调。
    pub async fn video_data(&self, path: String, thumbnail: bool, max_px: i32) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct VideoData { data: Option<String>, uri: Option<String> }
        let r: VideoData = self
            .0
            .run_mobile_plugin_async("video_data", serde_json::json!({ "path": path, "thumbnail": thumbnail, "maxPx": max_px }))
            .await
            .map_err(Error::PluginInvoke)?;
        r.data.or(r.uri).ok_or_else(|| Error::Message("原生插件未返回可用的视频数据".into()))
    }

    /// 把视频写入视频媒体库并拉起系统播放器，返回媒体库 URI
    pub async fn play_video(&self, path: String, name: String, mime: String) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct PlayVideo { uri: String }
        let r: PlayVideo = self.0.run_mobile_plugin_async("play_video", serde_json::json!({
            "path": path, "name": name, "mime": mime
        })).await.map_err(Error::PluginInvoke)?;
        Ok(r.uri)
    }

    /// 在 JC Shell 自身的全屏 Activity 中播放视频，不经过系统应用 chooser
    pub async fn play_video_in_app(&self, path: String, name: String) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct PlayVideo { uri: String }
        let r: PlayVideo = self.0.run_mobile_plugin_async("play_video_in_app", serde_json::json!({
            "path": path, "name": name
        })).await.map_err(Error::PluginInvoke)?;
        Ok(r.uri)
    }

    #[cfg(target_os = "android")]
    pub async fn scan_qr(&self) -> crate::Result<serde_json::Value> {
        self.0.run_mobile_plugin_async("scan_qr", ()).await.map_err(Error::PluginInvoke)
    }

    /// 查询能打开指定文件的已安装应用（按推荐排序）
    pub fn query_open_with(&self, path: String, mime: String) -> crate::Result<Vec<OpenWithApp>> {
        #[derive(serde::Deserialize)]
        struct Apps { apps: Vec<OpenWithApp> }
        let r: Apps = self
            .0
            .run_mobile_plugin("query_open_with", serde_json::json!({ "path": path, "mime": mime }))
            .map_err(Error::PluginInvoke)?;
        Ok(r.apps)
    }

    /// 用指定应用打开文件
    pub fn open_with_package(&self, path: String, mime: String, package_name: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("open_with_package", serde_json::json!({
                "path": path, "mime": mime, "packageName": package_name
            }))
            .map_err(Error::PluginInvoke)
    }

    /// PDF 页尺寸（pt），用于前端按比例占位后逐页懒加载
    pub fn pdf_info(&self, path: String) -> crate::Result<serde_json::Value> {
        let v: serde_json::Value = self
            .0
            .run_mobile_plugin("pdf_info", serde_json::json!({ "path": path }))
            .map_err(Error::PluginInvoke)?;
        Ok(v)
    }

    /// 渲染 PDF 单页为 JPEG data URL
    pub fn pdf_page(&self, path: String, index: i32, max_width: i32) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct Page { data: String }
        let r: Page = self
            .0
            .run_mobile_plugin(
                "pdf_page",
                serde_json::json!({ "path": path, "index": index, "maxWidth": max_width }),
            )
            .map_err(Error::PluginInvoke)?;
        Ok(r.data)
    }

    /// 用系统默认程序打开文件（原生经 FileProvider 授权 content:// URI）
    pub fn open_file(&self, path: String, mime: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("open_file", serde_json::json!({ "path": path, "mime": mime }))
            .map_err(Error::PluginInvoke)
    }

    /// 通过 MediaStore 保存到系统相册，返回 content:// URI
    pub async fn save_to_gallery(&self, path: String, name: String, mime: String) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct Saved { path: String }
        let r: Saved = self
            .0
            .run_mobile_plugin_async(
                "save_to_gallery",
                serde_json::json!({ "path": path, "name": name, "mime": mime }),
            )
            .await
            .map_err(Error::PluginInvoke)?;
        Ok(r.path)
    }

    /// 写入公共 Download/JC Shell 目录（系统文件管理器可见），返回 content:// 或 file:// URI
    #[cfg(target_os = "android")]
    pub async fn save_to_downloads(&self, path: String, name: String, mime: String) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct Saved { path: String }
        let r: Saved = self
            .0
            .run_mobile_plugin_async(
                "save_to_downloads",
                serde_json::json!({ "path": path, "name": name, "mime": mime }),
            )
            .await
            .map_err(Error::PluginInvoke)?;
        Ok(r.path)
    }

    /// Android 系统文件选择器：选择任意可写入位置并返回 content URI
    #[cfg(target_os = "android")]
    pub fn pick_save_path(&self, default_name: String, mime: String) -> crate::Result<Option<PickedSavePath>> {
        #[derive(serde::Deserialize)]
        struct Picked {
            uri: Option<String>,
            #[serde(default)]
            cancelled: bool,
        }
        let r: Picked = self
            .0
            .run_mobile_plugin("pick_save_path", serde_json::json!({ "defaultName": default_name, "mime": mime }))
            .map_err(Error::PluginInvoke)?;
        if r.cancelled {
            Ok(None)
        } else {
            Ok(r.uri.map(|uri| PickedSavePath { uri }))
        }
    }

    /// 在 Android 系统文件管理器中打开本地文件所在目录
    #[cfg(target_os = "android")]
    pub fn reveal_path(&self, path: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("reveal_path", serde_json::json!({ "path": path }))
            .map_err(Error::PluginInvoke)
    }

    /// 复制文件到系统剪贴板（ClipData URI，先对齐到公共下载目录）
    #[cfg(target_os = "android")]
    pub fn copy_file_to_clipboard(&self, path: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("copy_file_to_clipboard", serde_json::json!({ "path": path }))
            .map_err(Error::PluginInvoke)
    }

    /// 转发文件到其他应用（系统分享面板：微信 / QQ / 邮件等）
    #[cfg(target_os = "android")]
    pub fn share_file(&self, path: String, mime: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("share_file", serde_json::json!({ "path": path, "mime": mime }))
            .map_err(Error::PluginInvoke)
    }

    /// 把本地文件写入用户在系统文件选择器中授权的 content URI
    #[cfg(target_os = "android")]
    pub fn save_to_uri(&self, path: String, uri: String) -> crate::Result<String> {
        #[derive(serde::Deserialize)]
        struct Saved { path: String }
        let r: Saved = self
            .0
            .run_mobile_plugin(
                "save_to_uri",
                serde_json::json!({ "path": path, "uri": uri }),
            )
            .map_err(Error::PluginInvoke)?;
        Ok(r.path)
    }

    /// 打开系统相册并读取所选图片（base64）
    ///
    /// 相册会挂起等待用户选择，绝不能阻塞 Tokio worker；用异步 JNI 等回调。
    pub async fn pick_images(&self) -> crate::Result<Vec<PickedImage>> {
        self.pick_media(false).await
    }

    /// 打开系统相册/媒体选择器；`include_video` 为真时同时允许选中视频。
    pub async fn pick_media(&self, include_video: bool) -> crate::Result<Vec<PickedImage>> {
        #[derive(serde::Deserialize)]
        struct Picked { images: Vec<PickedImage> }
        let r: Picked = self
            .0
            .run_mobile_plugin_async(
                "pick_images",
                serde_json::json!({ "includeVideo": include_video }),
            )
            .await
            .map_err(Error::PluginInvoke)?;
        Ok(r.images)
    }

    /// 调起系统相机拍照，返回已落盘的缓存文件（path 即实际路径）。
    pub async fn capture_photo(&self) -> crate::Result<PickedImage> {
        #[derive(serde::Deserialize)]
        struct Shot { name: String, path: String }
        let r: Shot = self
            .0
            .run_mobile_plugin_async("capture_photo", ())
            .await
            .map_err(Error::PluginInvoke)?;
        Ok(PickedImage { name: r.name, data: String::new(), path: r.path })
    }

    /// 移动端系统级通知
    pub fn show_notification(&self, title: String, body: String, deep_link: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin(
                "show_notification",
                serde_json::json!({ "title": title, "body": body, "deepLink": deep_link }),
            )
            .map_err(Error::PluginInvoke)
    }

    #[cfg(target_os = "android")]
    pub fn notification_status(&self) -> crate::Result<serde_json::Value> {
        self.0
            .run_mobile_plugin("notification_status", ())
            .map_err(Error::PluginInvoke)
    }

    #[cfg(target_os = "android")]
    pub fn open_notification_settings(&self, dnd: bool) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("open_notification_settings", serde_json::json!({ "dnd": dnd }))
            .map_err(Error::PluginInvoke)
    }

    /// 更新系统桌面应用图标角标
    pub fn set_badge(&self, count: u32) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("set_badge", serde_json::json!({ "count": count }))
            .map_err(Error::PluginInvoke)
    }

    /// 首次启动申请后台运行权限（通知 + 电池优化白名单）
    pub async fn request_background(&self) -> crate::Result<serde_json::Value> {
        self.0
            .run_mobile_plugin_async("request_background", ())
            .await.map_err(Error::PluginInvoke)
    }

    #[cfg(target_os = "android")]
    pub async fn set_keepalive_config(&self, bg_enabled: bool) -> crate::Result<()> {
        self.0
            .run_mobile_plugin_async(
                "set_keepalive_config",
                serde_json::json!({ "bgEnabled": bg_enabled }),
            )
            .await
            .map(|_: serde_json::Value| ())
            .map_err(Error::PluginInvoke)
    }

    /// 后台离线接收菜单用：查询系统侧真实状态（通知授权 / 电池优化白名单 / 保活服务是否在跑）
    #[cfg(target_os = "android")]
    pub fn background_status(&self) -> crate::Result<serde_json::Value> {
        self.0
            .run_mobile_plugin("background_status", ())
            .map_err(Error::PluginInvoke)
    }

    /// 申请电池优化白名单：优先弹系统授权弹窗，不支持时原生回退到系统设置页
    #[cfg(target_os = "android")]
    pub async fn request_battery_exemption(&self) -> crate::Result<serde_json::Value> {
        self.0
            .run_mobile_plugin_async("request_battery_exemption", ())
            .await
            .map_err(Error::PluginInvoke)
    }

    #[cfg(target_os = "android")]
    pub async fn open_autostart_settings(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin_async::<serde_json::Value>("open_autostart_settings", ())
            .await
            .map(|_| ())
            .map_err(Error::PluginInvoke)
    }

    /// 按需请求 Android 运行时权限（gallery / camera / notifications）
    pub async fn request_permission(&self, kind: String) -> crate::Result<()> {
        self.0
            .run_mobile_plugin_async("request_permission", serde_json::json!({ "kind": kind }))
            .await.map_err(Error::PluginInvoke)
    }

    /// 相机权限真实状态（granted / asked / canAskAgain / hasCamera）
    pub fn camera_state(&self) -> crate::Result<serde_json::Value> {
        self.0
            .run_mobile_plugin("camera_state", ())
            .map_err(Error::PluginInvoke)
    }

    /// 打开本应用的系统设置页（权限被永久拒绝后唯一的出路）
    pub fn open_app_settings(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("open_app_settings", ())
            .map_err(Error::PluginInvoke)
    }

    /// 还原 WebView 背景色（扫码 windowed 模式会把它设成透明，且不会自己还原）
    pub fn restore_webview_bg(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin("restore_webview_bg", ())
            .map_err(Error::PluginInvoke)
    }

    /// 读取系统底部导航栏 insets（区分全面屏手势 / 传统三键）
    pub fn navigation_insets(&self) -> crate::Result<NavigationInsets> {
        self.0
            .run_mobile_plugin("navigation_insets", ())
            .map_err(Error::PluginInvoke)
    }
}

/// Android 系统文件选择器选中的保存位置
#[cfg(target_os = "android")]
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PickedSavePath {
    pub uri: String,
}

/// 可打开指定文件类型的应用
#[derive(Debug, Clone, serde::Deserialize)]
pub struct OpenWithApp {
    #[serde(rename = "packageName")]
    pub package_name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub icon: String,
}

/// 系统相册选出的单张图片
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PickedImage {
    pub name: String,
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub path: String,
}

/// 系统底部导航栏信息（长度单位：CSS dp）
#[derive(Debug, Clone, serde::Deserialize)]
pub struct NavigationInsets {
    #[serde(rename = "bottomDp")]
    pub bottom_dp: f64,
    #[serde(rename = "gestureDp")]
    pub gesture_dp: f64,
    pub traditional: bool,
}

/// Extension trait
pub trait LanKeepAliveExt<R: Runtime> {
    fn lan_keepalive(&self) -> &LanKeepAlive<R>;
}

impl<R: Runtime, T: Manager<R>> LanKeepAliveExt<R> for T {
    fn lan_keepalive(&self) -> &LanKeepAlive<R> {
        self.state::<LanKeepAlive<R>>().inner()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// 初始化插件
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("lan-keepalive")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let handle = api.register_android_plugin(PLUGIN_IDENTIFIER, "LanKeepalivePlugin")?;
            #[cfg(target_os = "ios")]
            let handle = api.register_ios_plugin(init_plugin_lan_keepalive)?;
            app.manage(LanKeepAlive(handle));
            Ok(())
        })
        .build()
}
