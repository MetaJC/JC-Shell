// 托盘未读闪烁：在原位置切换正常图标与全透明图标，始终保留通知区占位。
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use tauri::{image::Image, AppHandle};

static APP: OnceLock<AppHandle> = OnceLock::new();
static NORMAL_ICON: OnceLock<Image<'static>> = OnceLock::new();
static FLASHING: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
const TRANSPARENT_RGBA: [u8; 32 * 32 * 4] = [0; 32 * 32 * 4];

pub fn register(app: AppHandle, normal_icon: Image<'static>) {
    let _ = APP.set(app);
    let _ = NORMAL_ICON.set(normal_icon);
}

fn set_tray_lit(lit: bool) {
    #[cfg(desktop)]
    {
        let Some(app) = APP.get() else { return };
        let Some(tray) = app.tray_by_id("jc-shell-tray") else { return };
        let Some(normal_icon) = NORMAL_ICON.get() else { return };
        let icon = if lit {
            normal_icon.clone()
        } else {
            Image::new(&TRANSPARENT_RGBA, 32, 32)
        };
        if let Err(error) = tray.set_icon(Some(icon)) {
            tracing::warn!("切换托盘闪烁图标失败: {error}");
        }
    }
}

/// 打开/关闭托盘闪烁。重复调用同一状态不会启动多个定时器。
#[tauri::command]
pub fn lan_set_tray_unread(active: bool) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    FLASHING.store(active, Ordering::SeqCst);
    if !active {
        set_tray_lit(true);
        return;
    }
    tauri::async_runtime::spawn(async move {
        while FLASHING.load(Ordering::SeqCst)
            && GENERATION.load(Ordering::SeqCst) == generation
        {
            set_tray_lit(true);
            tokio::time::sleep(Duration::from_millis(550)).await;
            if !FLASHING.load(Ordering::SeqCst)
                || GENERATION.load(Ordering::SeqCst) != generation
            {
                return;
            }
            set_tray_lit(false);
            tokio::time::sleep(Duration::from_millis(550)).await;
        }
    });
}
