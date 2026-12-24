// 托盘悬停快捷未读入口：鼠标悬停托盘图标时弹出微信式深色圆角卡片，
// 仅展示有未读消息的设备会话；点击某条会话直接呼出主窗口并进入对应会话。
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri::tray::TrayIconEvent;

pub const POPUP_LABEL: &str = "tray-popup";
const POPUP_WIDTH: f64 = 260.0;
const ROW_HEIGHT: f64 = 48.0;
const CARD_PAD_Y: f64 = 8.0;
const WINDOW_MARGIN: f64 = 10.0; // 外层透明阴影边距
const MAX_VISIBLE_ROWS: usize = 6;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct TrayUnreadItem {
    pub key: String,
    pub name: String,
    pub platform: String,
    pub count: u32,
}

static ITEMS: OnceLock<Mutex<Vec<TrayUnreadItem>>> = OnceLock::new();
/// 最后已知的托盘图标矩形（物理像素 x, y, w, h）
static TRAY_RECT: OnceLock<Mutex<(f64, f64, f64, f64)>> = OnceLock::new();
static HIDE_GEN: AtomicU64 = AtomicU64::new(0);

fn items_cell() -> &'static Mutex<Vec<TrayUnreadItem>> {
    ITEMS.get_or_init(|| Mutex::new(Vec::new()))
}

fn tray_rect_cell() -> &'static Mutex<(f64, f64, f64, f64)> {
    TRAY_RECT.get_or_init(|| Mutex::new((0.0, 0.0, 32.0, 32.0)))
}

fn cancel_hide() {
    HIDE_GEN.fetch_add(1, Ordering::SeqCst);
}

fn current_items() -> Vec<TrayUnreadItem> {
    items_cell().lock().map(|v| v.clone()).unwrap_or_default()
}

fn logical_window_height(item_count: usize) -> f64 {
    let rows = item_count.clamp(1, MAX_VISIBLE_ROWS) as f64;
    rows * ROW_HEIGHT + CARD_PAD_Y * 2.0 + WINDOW_MARGIN * 2.0
}

/// 预创建隐藏的悬停弹窗窗口，避免第一次悬停时现场建窗口的加载延迟。
pub fn precreate(app: &AppHandle) {
    #[cfg(desktop)]
    {
        if let Err(e) = ensure_popup(app) {
            tracing::warn!("预创建托盘悬停弹窗失败: {e}");
        }
    }
}

fn ensure_popup(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(win) = app.get_webview_window(POPUP_LABEL) {
        return Ok(win);
    }
    let width = POPUP_WIDTH + WINDOW_MARGIN * 2.0;
    let height = logical_window_height(1);
    let win = WebviewWindowBuilder::new(app, POPUP_LABEL, WebviewUrl::App("#/tray-popup".into()))
        .title("JC Shell")
        .inner_size(width, height)
        .resizable(false)
        .visible(false)
        .devtools(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .focusable(false) // WS_EX_NOACTIVATE：悬停显示与点击均不抢主窗口焦点，由后端显式呼出
        .build()?;
    Ok(win)
}

/// 将弹窗定位在托盘图标上方（任务栏在屏幕底部时）或下方（任务栏在顶部时），并夹在显示器工作区内。
fn position_popup(popup: &WebviewWindow, item_count: usize) {
    let scale = popup.scale_factor().unwrap_or(1.0);
    let logical_w = POPUP_WIDTH + WINDOW_MARGIN * 2.0;
    let logical_h = logical_window_height(item_count);
    let _ = popup.set_size(tauri::Size::Logical(tauri::LogicalSize::new(logical_w, logical_h)));
    let w_px = (logical_w * scale).round() as i32;
    let h_px = (logical_h * scale).round() as i32;

    let (tx, ty, tw, th) = tray_rect_cell().lock().map(|r| *r).unwrap_or((0.0, 0.0, 32.0, 32.0));
    let cx = (tx + tw / 2.0).round();
    let cy = (ty + th / 2.0).round();
    let mon = popup
        .monitor_from_point(cx, cy)
        .ok()
        .flatten()
        .or_else(|| popup.primary_monitor().ok().flatten());
    if let Some(mon) = mon {
        let wa = mon.work_area();
        let left = wa.position.x;
        let top = wa.position.y;
        let right = left + wa.size.width as i32;
        let bottom = top + wa.size.height as i32;
        // 图标中心离工作区顶部很近说明任务栏在顶部
        let taskbar_on_top = cy < (top as f64 + 64.0);
        let gap_px = (10.0 * scale).round() as i32;
        let y = if taskbar_on_top {
            (ty + th).round() as i32 + gap_px
        } else {
            ty.round() as i32 - h_px - gap_px
        };
        let min_y = top + 4;
        let max_y = (bottom - h_px - 4).max(min_y);
        let y = y.clamp(min_y, max_y);

        let min_x = left + 4;
        let max_x = (right - w_px - 4).max(min_x);
        let x = (cx.round() as i32 - w_px / 2).clamp(min_x, max_x);
        let _ = popup.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(x, y)));
    }
}

fn show_popup_at(app: &AppHandle, rect_px: Option<(f64, f64, f64, f64)>) {
    #[cfg(desktop)]
    {
        if crate::is_lan_host_mode() {
            return;
        }
        if let Some(r) = rect_px {
            if let Ok(mut guard) = tray_rect_cell().lock() {
                *guard = r;
            }
        }
        let items = current_items();
        if items.is_empty() {
            hide_now(app);
            return;
        }
        cancel_hide();
        match ensure_popup(app) {
            Ok(popup) => {
                position_popup(&popup, items.len());
                let _ = app.emit_to(POPUP_LABEL, "tray-popup-items", &items);
                let _ = popup.show();
            }
            Err(e) => tracing::warn!("显示托盘悬停弹窗失败: {e}"),
        }
    }
}

pub fn hide_now(app: &AppHandle) {
    cancel_hide();
    if let Some(popup) = app.get_webview_window(POPUP_LABEL) {
        let _ = popup.hide();
    }
}

fn cursor_pos() -> Option<(f64, f64)> {
    #[cfg(desktop)]
    {
        static DEVICE: OnceLock<Mutex<device_query::DeviceState>> = OnceLock::new();
        use device_query::DeviceQuery;
        let dev = DEVICE.get_or_init(|| Mutex::new(device_query::DeviceState::new()));
        let d = dev.lock().ok()?;
        let (x, y) = d.get_mouse().coords;
        Some((x as f64, y as f64))
    }
    #[cfg(not(desktop))]
    {
        None
    }
}

/// 判断光标是否仍在弹窗内、弹窗与托盘之间的过渡桥内，或托盘图标矩形内。
fn cursor_in_keep_zone(popup: &WebviewWindow) -> bool {
    let Some((px, py)) = cursor_pos() else { return false };
    let scale = popup.scale_factor().unwrap_or(1.0);
    if let Ok(pos) = popup.outer_position() {
        if let Ok(size) = popup.outer_size() {
            let ox = pos.x as f64;
            let oy = pos.y as f64;
            let ow = size.width as f64;
            let oh = size.height as f64;
            let pad = 6.0 * scale;
            if px >= ox - pad && px <= ox + ow + pad && py >= oy - pad && py <= oy + oh + pad {
                return true;
            }
            // 弹窗底部到托盘图标之间的过渡桥（含水平方向左右 24px 容差）
            if let Ok((tx, ty, tw, th)) = tray_rect_cell().lock().map(|r| *r) {
                let bridge_top = oy;
                let bridge_bottom = (ty + th).max(oy + oh);
                let in_x = px >= ox.min(tx) - 24.0 * scale && px <= (ox + ow).max(tx + tw) + 24.0 * scale;
                if in_x && py >= bridge_top && py <= bridge_bottom {
                    return true;
                }
            }
        }
    }
    false
}

fn schedule_hide(app: AppHandle, delay_ms: u64) {
    let gen = HIDE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if HIDE_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        if let Some(popup) = app.get_webview_window(POPUP_LABEL) {
            if !popup.is_visible().unwrap_or(false) {
                return;
            }
            if !cursor_in_keep_zone(&popup) {
                let _ = popup.hide();
                return;
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
            if HIDE_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            if popup.is_visible().unwrap_or(false) && !cursor_in_keep_zone(&popup) {
                let _ = popup.hide();
            }
        }
    });
}

fn to_px_rect(rect: &tauri::Rect, scale: f64) -> (f64, f64, f64, f64) {
    let (x, y) = match rect.position {
        tauri::Position::Physical(p) => (p.x as f64, p.y as f64),
        tauri::Position::Logical(l) => (l.x * scale, l.y * scale),
    };
    let (w, h) = match rect.size {
        tauri::Size::Physical(s) => (s.width as f64, s.height as f64),
        tauri::Size::Logical(s) => (s.width * scale, s.height * scale),
    };
    (x, y, w, h)
}

/// 接入 lib.rs 的 on_tray_icon_event。
pub fn on_tray_event(app: &AppHandle, event: &TrayIconEvent) {
    let scale = app
        .get_webview_window(POPUP_LABEL)
        .and_then(|w| w.scale_factor().ok())
        .unwrap_or(1.0);
    match event {
        TrayIconEvent::Enter { rect, .. } => {
            show_popup_at(app, Some(to_px_rect(rect, scale)));
        }
        TrayIconEvent::Move { rect, .. } => {
            cancel_hide();
            if let Ok(mut guard) = tray_rect_cell().lock() {
                *guard = to_px_rect(rect, scale);
            }
            let need_show = app
                .get_webview_window(POPUP_LABEL)
                .map(|p| !p.is_visible().unwrap_or(false))
                .unwrap_or(true);
            if need_show {
                show_popup_at(app, None);
            }
        }
        TrayIconEvent::Leave { .. } => {
            schedule_hide(app.clone(), 320);
        }
        TrayIconEvent::Click { .. } => {
            // 左键会走 show_main_window，右键要弹原生菜单，均立即收起悬停卡片
            hide_now(app);
        }
        _ => {}
    }
}

#[tauri::command]
pub fn lan_set_tray_unread_items(app: AppHandle, items: Vec<TrayUnreadItem>) {
    if let Ok(mut guard) = items_cell().lock() {
        *guard = items.clone();
    }
    let _ = app.emit_to(POPUP_LABEL, "tray-popup-items", &items);
    if let Ok(popup) = ensure_popup(&app) {
        if items.is_empty() {
            if popup.is_visible().unwrap_or(false) {
                hide_now(&app);
            }
        } else if popup.is_visible().unwrap_or(false) {
            position_popup(&popup, items.len());
        }
    }
}

#[tauri::command]
pub fn tray_popup_get_items() -> Vec<TrayUnreadItem> {
    current_items()
}

#[tauri::command]
pub fn tray_popup_hover() {
    cancel_hide();
}

#[tauri::command]
pub fn tray_popup_leave(app: AppHandle) {
    schedule_hide(app, 260);
}

#[tauri::command]
pub fn tray_popup_close(app: AppHandle) {
    hide_now(&app);
}

#[tauri::command]
pub fn tray_popup_open_session(app: AppHandle, key: String) {
    hide_now(&app);
    crate::show_main_window(&app);
    let _ = app.emit("lan:reveal-transfer", serde_json::json!({ "sessionKey": key }));
}

/// 诊断/自检只读状态：弹窗可见性、物理矩形、当前未读条目、隐藏计时代数。
#[tauri::command]
pub fn tray_popup_state(app: AppHandle) -> serde_json::Value {
    let popup = app.get_webview_window(POPUP_LABEL);
    let visible = popup.as_ref().and_then(|p| p.is_visible().ok()).unwrap_or(false);
    let rect: Vec<i32> = popup
        .as_ref()
        .and_then(|p| Some((p.outer_position().ok()?, p.outer_size().ok()?)))
        .map(|(pos, sz)| vec![pos.x, pos.y, sz.width as i32, sz.height as i32])
        .unwrap_or_default();
    let tray_rect: Vec<f64> = tray_rect_cell()
        .lock()
        .map(|r| vec![r.0, r.1, r.2, r.3])
        .unwrap_or_default();
    serde_json::json!({
        "visible": visible,
        "rect": rect,
        "items": current_items(),
        "trayRect": tray_rect,
        "hideGen": HIDE_GEN.load(Ordering::SeqCst),
    })
}
