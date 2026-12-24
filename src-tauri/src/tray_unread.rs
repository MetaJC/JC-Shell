// 托盘未读闪烁：在原位置切换正常图标与全透明图标，始终保留通知区占位。
// 规则：仅在软件处于后台（主窗口不可见或未聚焦）时闪烁；前台有未读角标也不闪，
// 一旦软件被呼出到前台（含点击托盘图标）立即停止闪烁。
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use tauri::{image::Image, AppHandle, Emitter, Manager};

static APP: OnceLock<AppHandle> = OnceLock::new();
static NORMAL_ICON: OnceLock<Image<'static>> = OnceLock::new();
static FLASHING: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static SET_COUNT: AtomicU64 = AtomicU64::new(0);
const TRANSPARENT_RGBA: [u8; 32 * 32 * 4] = [0; 32 * 32 * 4];

pub fn register(app: AppHandle, normal_icon: Image<'static>) {
    let _ = APP.set(app);
    let _ = NORMAL_ICON.set(normal_icon);
}

/// 主窗口是否正在前台运行（可见且处于焦点）。
pub fn is_main_window_foreground() -> bool {
    APP.get()
        .and_then(|app| app.get_webview_window("main"))
        .map(|w| {
            let visible = w.is_visible().unwrap_or(false);
            let focused = w.is_focused().unwrap_or(false);
            let minimized = w.is_minimized().unwrap_or(false);
            visible && !minimized && focused
        })
        .unwrap_or(false)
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
        } else {
            SET_COUNT.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// 立即停止托盘闪烁并恢复常亮图标，同时通知主窗口同步停止任务栏闪烁。
pub fn stop_flash(app: &AppHandle) {
    let was = FLASHING.swap(false, Ordering::SeqCst);
    GENERATION.fetch_add(1, Ordering::SeqCst);
    set_tray_lit(true);
    if was {
        let _ = app.emit_to("main", "tray-flash-stopped", ());
    }
}

/// 打开/关闭托盘闪烁。重复调用同一状态不会重启闪烁定时器，保持闪烁节奏平滑。
#[tauri::command]
pub fn lan_set_tray_unread(active: bool) {
    // 软件在前台时无论未读数如何都不允许托盘闪烁
    let active = active && !is_main_window_foreground();
    let prev = FLASHING.swap(active, Ordering::SeqCst);
    if prev == active {
        if !active {
            set_tray_lit(true);
        }
        return;
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if !active {
        set_tray_lit(true);
        return;
    }
    tauri::async_runtime::spawn(async move {
        while FLASHING.load(Ordering::SeqCst)
            && GENERATION.load(Ordering::SeqCst) == generation
        {
            // 双保险：一旦检测到主窗口回到前台，立即自停并同步任务栏停止闪烁
            if is_main_window_foreground() {
                FLASHING.store(false, Ordering::SeqCst);
                set_tray_lit(true);
                if let Some(app) = APP.get() {
                    let _ = app.emit_to("main", "tray-flash-stopped", ());
                }
                return;
            }
            set_tray_lit(true);
            tokio::time::sleep(Duration::from_millis(550)).await;
            if !FLASHING.load(Ordering::SeqCst)
                || GENERATION.load(Ordering::SeqCst) != generation
            {
                return;
            }
            if is_main_window_foreground() {
                FLASHING.store(false, Ordering::SeqCst);
                set_tray_lit(true);
                if let Some(app) = APP.get() {
                    let _ = app.emit_to("main", "tray-flash-stopped", ());
                }
                return;
            }
            set_tray_lit(false);
            tokio::time::sleep(Duration::from_millis(550)).await;
        }
    });
}

/// 只读查询当前托盘未读闪烁开关与累计 set_icon 成功次数（用于诊断与自检）。
#[tauri::command]
pub fn lan_get_tray_unread() -> (bool, u64) {
    (FLASHING.load(Ordering::SeqCst), SET_COUNT.load(Ordering::SeqCst))
}
