#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod camera;
mod cloud;
mod config;
mod discovery;
mod flyout;
mod i18n;
mod mqtt;
mod settings_ui;
mod startup;
mod telemetry;
mod tray_icon;

use crate::camera::LiveViewState;
use crate::config::AppConfig;
use crate::flyout::{
    FlyoutRenderer, HitAction, COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, FLYOUT_MAX_HEIGHT_DIP,
    FLYOUT_WIDTH_DIP,
};
use crate::i18n::I18n;
use crate::mqtt::{NotificationEvent, TelemetryMap};
use crate::telemetry::{PrintState, PrinterTelemetry};
use crate::tray_icon::{TrayManager, WM_TRAY_CALLBACK};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TrackPopupMenu,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    MINMAXINFO, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPI_GETWORKAREA, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    TPM_BOTTOMALIGN, TPM_RIGHTALIGN, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY,
    WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_APP_TELEMETRY: u32 = WM_APP + 10;
const WM_APP_CONFIG_APPLIED: u32 = WM_APP + 11;
const WM_APP_SETTINGS_CLOSED: u32 = WM_APP + 12;

const MENU_OPEN_ALL: usize = 1001;
const MENU_MINIMIZE_ALL: usize = 1009;
const MENU_STAY_ON_TOP: usize = 1007;
const MENU_COMPACT: usize = 1008;
const MENU_REFRESH_CAM: usize = 1002;
const MENU_SETTINGS: usize = 1003;
const MENU_STARTUP: usize = 1004;
const MENU_DEMO: usize = 1005;
const MENU_QUIT: usize = 1006;
// Dynamic per-printer toggle menu IDs: MENU_PRINTER_BASE + index
const MENU_PRINTER_BASE: usize = 2000;

struct PrinterWindow {
    hwnd: HWND,
    renderer: FlyoutRenderer,
    hover_pt: Option<(f32, f32)>,
}

struct PrinterWndData {
    app: *mut AppUiState,
    printer_id: String,
}

struct AppUiState {
    tray_hwnd: HWND,
    cfg: AppConfig,
    i18n: I18n,
    telemetry: TelemetryMap,
    pending_notifs: Arc<Mutex<Vec<NotificationEvent>>>,
    pending_cfg: Arc<Mutex<Option<AppConfig>>>,
    config_tx: watch::Sender<AppConfig>,
    live_view_tx: watch::Sender<LiveViewState>,
    cam_refresh_tx: mpsc::UnboundedSender<Option<String>>,
    popup_visible: Arc<AtomicBool>,
    ffmpeg_installing: Arc<AtomicBool>,
    tokio_handle: tokio::runtime::Handle,
    tray: TrayManager,
    windows: HashMap<String, PrinterWindow>,
    last_focused_printer_id: Option<String>,
    settings_hwnd: Option<HWND>,
    /// Snapshot of printer IDs in order for the most recently opened tray menu
    menu_printer_ids: Vec<String>,
}

impl AppUiState {
    fn ordered_printers(&self) -> Vec<PrinterTelemetry> {
        let map = self.telemetry.lock().unwrap();
        let mut out = Vec::new();
        if self.cfg.demo_mode || self.cfg.printers.is_empty() {
            if let Some(d) = map.get("demo-h2d") {
                out.push(d.clone());
            }
        }
        for p in &self.cfg.printers {
            if let Some(t) = map.get(&p.id) {
                out.push(t.clone());
            }
        }
        if out.is_empty() {
            out.push(PrinterTelemetry::demo());
        }
        out
    }

    fn get_printer_telemetry(&self, printer_id: &str) -> Option<PrinterTelemetry> {
        let list = self.ordered_printers();
        list.into_iter().find(|p| p.printer_id == printer_id)
    }

    fn primary_printer(&self) -> PrinterTelemetry {
        let list = self.ordered_printers();
        if let Some(ref fid) = self.last_focused_printer_id {
            if let Some(found) = list.iter().find(|p| &p.printer_id == fid) {
                return found.clone();
            }
        }
        let idx = self.cfg.active_printer_index.min(list.len().saturating_sub(1));
        list[idx].clone()
    }

    fn is_printer_visible(&self, printer_id: &str) -> bool {
        self.windows
            .get(printer_id)
            .map(|w| unsafe { IsWindowVisible(w.hwnd).as_bool() })
            .unwrap_or(false)
    }

    fn any_window_visible(&self) -> bool {
        self.windows
            .values()
            .any(|w| unsafe { IsWindowVisible(w.hwnd).as_bool() })
    }

    fn update_live_view_state(&self) {
        let any_vis = self.any_window_visible();
        self.popup_visible.store(any_vis, Ordering::Relaxed);

        let active_id = if any_vis {
            self.last_focused_printer_id
                .clone()
                .filter(|id| self.is_printer_visible(id))
                .or_else(|| {
                    self.windows
                        .iter()
                        .find(|(_, w)| unsafe { IsWindowVisible(w.hwnd).as_bool() })
                        .map(|(id, _)| id.clone())
                })
        } else {
            None
        };

        let _ = self.live_view_tx.send(LiveViewState {
            popup_visible: any_vis,
            active_printer_id: active_id,
        });
    }

    fn update_tray(&mut self) {
        let printers = self.ordered_printers();
        let active = self.primary_printer();
        let has_alert = printers
            .iter()
            .any(|p| !p.hms_alerts.is_empty() || p.print_error != 0);

        let tip = if printers.len() > 1 {
            let mut lines = Vec::new();
            for p in printers.iter().take(3) {
                let st_txt = self.i18n.t(p.state.i18n_key());
                if matches!(p.state, PrintState::Running | PrintState::Pause | PrintState::Prepare) {
                    lines.push(format!("{}: {}% ({})", p.name, p.progress_pct, p.format_remaining()));
                } else {
                    lines.push(format!("{}: {st_txt}", p.name));
                }
            }
            let joined = lines.join("\n");
            if joined.chars().count() > 120 {
                joined.chars().take(120).collect()
            } else {
                joined
            }
        } else {
            active.format_tooltip(&self.i18n)
        };

        self.tray
            .update(&active.state, active.progress_pct, has_alert, &tip);
    }

    fn ensure_printer_window(&mut self, printer_id: &str) -> Option<HWND> {
        if let Some(w) = self.windows.get(printer_id) {
            return Some(w.hwnd);
        }

        let renderer = FlyoutRenderer::new().ok()?;
        let self_ptr = self as *mut AppUiState;
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("BambuStatusFlyoutWnd"),
                w!("Bambu Status"),
                WS_POPUP,
                0,
                0,
                432,
                680,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let dark: u32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&corner) as u32,
            );
            let border: u32 = 0x00382D28;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );

            let data = Box::new(PrinterWndData {
                app: self_ptr,
                printer_id: printer_id.to_string(),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
            hwnd
        };

        self.windows.insert(
            printer_id.to_string(),
            PrinterWindow {
                hwnd,
                renderer,
                hover_pt: None,
            },
        );
        Some(hwnd)
    }

    fn show_printer_window(&mut self, printer_id: &str, slot_offset: usize) {
        let Some(hwnd) = self.ensure_printer_window(printer_id) else {
            return;
        };

        unsafe {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;

            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );

            let (w_px, h_px) = if self.cfg.compact_view {
                (
                    (COMPACT_WIDTH_DIP * scale).round() as i32,
                    (COMPACT_HEIGHT_DIP * scale).round() as i32,
                )
            } else {
                let default_w = (FLYOUT_WIDTH_DIP * scale).round() as i32;
                let default_h = ((work.bottom - work.top - (20.0 * scale) as i32)
                    .min((FLYOUT_MAX_HEIGHT_DIP * scale).round() as i32))
                .max((420.0 * scale).round() as i32);
                let w = self
                    .cfg
                    .window_width
                    .unwrap_or(default_w)
                    .clamp((360.0 * scale).round() as i32, (960.0 * scale).round() as i32);
                let h = self
                    .cfg
                    .window_height
                    .unwrap_or(default_h)
                    .clamp((320.0 * scale).round() as i32, (work.bottom - work.top).max(420));
                (w, h)
            };

            let margin = (10.0 * scale).round() as i32;
            // Arrange multiple windows cleanly side-by-side (or stacked vertically in compact mode)
            let (default_x, default_y) = if self.cfg.compact_view {
                let dy = (h_px + margin) * slot_offset as i32;
                let y = (work.bottom - h_px - margin - dy).max(work.top + margin);
                (work.right - w_px - margin, y)
            } else {
                let dx = (w_px + margin) * slot_offset as i32;
                let x = (work.right - w_px - margin - dx).max(work.left + margin);
                (x, work.bottom - h_px - margin)
            };

            let saved_pos = self.cfg.printer_positions.get(printer_id).copied().or_else(|| {
                if slot_offset == 0 {
                    self.cfg.pinned_x.zip(self.cfg.pinned_y)
                } else {
                    None
                }
            });

            let (x, y) = if self.cfg.stay_on_top {
                if let Some((px, py)) = saved_pos {
                    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(800);
                    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(600);
                    (px.clamp(vx, vx + vw - 100), py.clamp(vy, vy + vh - 100))
                } else {
                    (default_x, default_y)
                }
            } else {
                (default_x, default_y)
            };

            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w_px, h_px, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(hwnd);
            self.last_focused_printer_id = Some(printer_id.to_string());
            self.update_live_view_state();

            if let Some(t) = self.get_printer_telemetry(printer_id) {
                if !t.is_demo
                    && !self.cfg.camera_live
                    && t.camera.jpeg_bytes.is_empty()
                    && !t.camera.fetching
                {
                    let _ = self.cam_refresh_tx.send(Some(t.printer_id));
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn hide_printer_window(&mut self, printer_id: &str) {
        if let Some(w) = self.windows.get_mut(printer_id) {
            unsafe {
                let _ = ShowWindow(w.hwnd, SW_HIDE);
            }
            // Free GPU Direct2D resources immediately when minimized!
            w.renderer.release_gpu_resources();
        }
        self.update_live_view_state();
    }

    fn toggle_printer_window(&mut self, printer_id: &str) {
        if self.is_printer_visible(printer_id) {
            self.hide_printer_window(printer_id);
        } else {
            let open_count = self
                .windows
                .values()
                .filter(|w| unsafe { IsWindowVisible(w.hwnd).as_bool() })
                .count();
            self.show_printer_window(printer_id, open_count);
        }
    }

    fn show_all_printers(&mut self) {
        let ids: Vec<String> = self
            .ordered_printers()
            .into_iter()
            .map(|p| p.printer_id)
            .collect();
        for (idx, id) in ids.iter().enumerate() {
            self.show_printer_window(id, idx);
        }
    }

    fn minimize_all_printers(&mut self) {
        let ids: Vec<String> = self.windows.keys().cloned().collect();
        for id in ids {
            self.hide_printer_window(&id);
        }
    }

    fn refresh_all_visible_windows(&self) {
        for w in self.windows.values() {
            unsafe {
                if IsWindowVisible(w.hwnd).as_bool() {
                    let _ = InvalidateRect(w.hwnd, None, false);
                }
            }
        }
    }

    fn prune_removed_printer_windows(&mut self) {
        let valid_ids: Vec<String> = self
            .ordered_printers()
            .into_iter()
            .map(|p| p.printer_id)
            .collect();
        let stale: Vec<String> = self
            .windows
            .keys()
            .filter(|id| !valid_ids.contains(id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(w) = self.windows.remove(&id) {
                unsafe {
                    let _ = DestroyWindow(w.hwnd);
                }
            }
        }
    }

    fn toggle_stay_on_top(&mut self) {
        self.cfg.stay_on_top = !self.cfg.stay_on_top;
        let _ = self.cfg.save();
        if self.cfg.stay_on_top && !self.any_window_visible() {
            let id = self.primary_printer().printer_id;
            self.show_printer_window(&id, 0);
        } else {
            self.refresh_all_visible_windows();
        }
    }

    fn toggle_compact_view(&mut self) {
        self.cfg.compact_view = !self.cfg.compact_view;
        let _ = self.cfg.save();
        let _ = self.config_tx.send(self.cfg.clone());
        let visible_ids: Vec<String> = self
            .ordered_printers()
            .into_iter()
            .map(|p| p.printer_id)
            .filter(|id| self.is_printer_visible(id))
            .collect();
        for (idx, id) in visible_ids.iter().enumerate() {
            if let Some(w) = self.windows.get_mut(id) {
                w.renderer.scroll_y = 0.0;
            }
            self.show_printer_window(id, idx);
        }
    }

    fn toggle_camera_live(&mut self, printer_id: &str) {
        self.cfg.camera_live = !self.cfg.camera_live;
        let _ = self.cfg.save();
        let _ = self.config_tx.send(self.cfg.clone());
        self.last_focused_printer_id = Some(printer_id.to_string());
        self.update_live_view_state();
        if !self.cfg.camera_live {
            let _ = self.cam_refresh_tx.send(Some(printer_id.to_string()));
        }
        self.refresh_all_visible_windows();
    }

    fn save_window_geometry(&mut self, printer_id: &str) {
        let Some(hwnd) = self.windows.get(printer_id).map(|w| w.hwnd) else {
            return;
        };
        unsafe {
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                if self.cfg.stay_on_top {
                    self.cfg
                        .printer_positions
                        .insert(printer_id.to_string(), (rc.left, rc.top));
                    if self.ordered_printers().len() <= 1 {
                        self.cfg.pinned_x = Some(rc.left);
                        self.cfg.pinned_y = Some(rc.top);
                    }
                }
                if !self.cfg.compact_view {
                    self.cfg.window_width = Some(rc.right - rc.left);
                    self.cfg.window_height = Some(rc.bottom - rc.top);
                }
                let _ = self.cfg.save();
            }
        }
    }

    fn start_ffmpeg_plugin_install(&mut self, printer_id: &str) {
        if self.ffmpeg_installing.swap(true, Ordering::SeqCst) {
            return;
        }
        let active_id = printer_id.to_string();
        let telem = self.telemetry.clone();
        let flag = self.ffmpeg_installing.clone();
        let hwnd_raw = self.tray_hwnd.0 as usize;
        let cfg_tx = self.config_tx.clone();
        let cfg_snapshot = self.cfg.clone();
        let cam_tx = self.cam_refresh_tx.clone();

        self.tokio_handle.spawn(async move {
            let telem_prog = telem.clone();
            let pid_prog = active_id.clone();
            let res = camera::install_ffmpeg_plugin(move |pct, msg| {
                if let Ok(mut map) = telem_prog.lock() {
                    if let Some(t) = map.get_mut(&pid_prog) {
                        t.camera.install_progress_pct = Some(pct);
                        t.camera.install_status = Some(msg.to_string());
                        t.camera.needs_ffmpeg = false;
                    }
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut core::ffi::c_void),
                        WM_APP_TELEMETRY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            })
            .await;

            flag.store(false, Ordering::SeqCst);
            match res {
                Ok(_) => {
                    if let Ok(mut map) = telem.lock() {
                        if let Some(t) = map.get_mut(&active_id) {
                            t.camera.install_progress_pct = None;
                            t.camera.install_status = None;
                            t.camera.status_hint =
                                "FFmpeg camera plugin installed! Connecting...".to_string();
                            t.camera.fetching = false;
                            t.camera.needs_ffmpeg = false;
                        }
                    }
                    let _ = cfg_tx.send(cfg_snapshot);
                    let _ = cam_tx.send(Some(active_id));
                }
                Err(e) => {
                    if let Ok(mut map) = telem.lock() {
                        if let Some(t) = map.get_mut(&active_id) {
                            t.camera.install_progress_pct = None;
                            t.camera.install_status = None;
                            t.camera.status_hint = format!("FFmpeg install failed: {e}");
                            t.camera.fetching = false;
                            t.camera.needs_ffmpeg = true;
                        }
                    }
                }
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut core::ffi::c_void),
                    WM_APP_TELEMETRY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn open_settings(&mut self) {
        unsafe {
            if let Some(sh) = self.settings_hwnd {
                if IsWindow(sh).as_bool() {
                    let _ = SetForegroundWindow(sh);
                    return;
                }
            }
            if !self.cfg.stay_on_top {
                self.minimize_all_printers();
            }
            let main_hwnd_raw = self.tray_hwnd.0 as usize;
            let pending_cfg = self.pending_cfg.clone();

            let on_apply = Arc::new(move |new_cfg: AppConfig| {
                if let Ok(mut g) = pending_cfg.lock() {
                    *g = Some(new_cfg);
                }
                let _ = PostMessageW(
                    HWND(main_hwnd_raw as *mut core::ffi::c_void),
                    WM_APP_CONFIG_APPLIED,
                    WPARAM(0),
                    LPARAM(0),
                );
            });

            let on_closed = Arc::new(move || {
                let _ = PostMessageW(
                    HWND(main_hwnd_raw as *mut core::ffi::c_void),
                    WM_APP_SETTINGS_CLOSED,
                    WPARAM(0),
                    LPARAM(0),
                );
            });

            let sh = settings_ui::open_settings_window(
                self.cfg.clone(),
                self.i18n.clone(),
                self.tokio_handle.clone(),
                on_apply,
                on_closed,
            );
            self.settings_hwnd = Some(sh);
        }
    }

    fn open_snapshot_in_viewer(&self, printer_id: &str) {
        let Some(p) = self.get_printer_telemetry(printer_id) else {
            return;
        };
        if p.camera.jpeg_bytes.len() < 16 {
            return;
        }
        let path = std::env::temp_dir().join("bambu_status_snapshot.jpg");
        if std::fs::write(&path, &p.camera.jpeg_bytes).is_ok() {
            let wide_path: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                ShellExecuteW(
                    self.tray_hwnd,
                    w!("open"),
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    None,
                    SW_SHOW,
                );
            }
        }
    }

    fn format_printer_menu_label(&self, p: &PrinterTelemetry) -> String {
        let st_txt = self.i18n.t(p.state.i18n_key());
        if matches!(p.state, PrintState::Running | PrintState::Pause | PrintState::Prepare) {
            format!("{}  ({} {}%)", p.name, st_txt, p.progress_pct)
        } else {
            format!("{}  ({st_txt})", p.name)
        }
    }

    /// Left-click on tray icon when >1 printer: quick picker to toggle any printer or Open/Minimize All.
    fn show_left_click_printer_menu(&mut self) {
        let printers = self.ordered_printers();
        if printers.len() <= 1 {
            if let Some(p) = printers.first() {
                self.toggle_printer_window(&p.printer_id);
            }
            return;
        }

        self.menu_printer_ids = printers.iter().map(|p| p.printer_id.clone()).collect();

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            for (idx, p) in printers.iter().enumerate() {
                let vis = self.is_printer_visible(&p.printer_id);
                let flags = MF_STRING | if vis { MF_CHECKED } else { MF_UNCHECKED };
                let lbl = self.format_printer_menu_label(p);
                append_menu(menu, flags, MENU_PRINTER_BASE + idx, &lbl);
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            append_menu(menu, MF_STRING, MENU_OPEN_ALL, self.i18n.t("tray.open_all"));
            if self.any_window_visible() {
                append_menu(
                    menu,
                    MF_STRING,
                    MENU_MINIMIZE_ALL,
                    self.i18n.t("tray.minimize_all"),
                );
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.tray_hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.tray_hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }

    /// Right-click on tray icon: per-printer open/minimize list + Open/Minimize All + settings & quit.
    fn show_context_menu(&mut self) {
        let printers = self.ordered_printers();
        self.menu_printer_ids = printers.iter().map(|p| p.printer_id.clone()).collect();

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            if printers.len() == 1 {
                let p = &printers[0];
                let vis = self.is_printer_visible(&p.printer_id);
                let lbl = if vis {
                    format!("{} — {}", self.i18n.t("tray.minimize"), p.name)
                } else {
                    format!("{} — {}", self.i18n.t("tray.open"), p.name)
                };
                append_menu(menu, MF_STRING, MENU_PRINTER_BASE, &lbl);
            } else {
                for (idx, p) in printers.iter().enumerate() {
                    let vis = self.is_printer_visible(&p.printer_id);
                    let flags = MF_STRING | if vis { MF_CHECKED } else { MF_UNCHECKED };
                    let lbl = self.format_printer_menu_label(p);
                    append_menu(menu, flags, MENU_PRINTER_BASE + idx, &lbl);
                }
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                append_menu(menu, MF_STRING, MENU_OPEN_ALL, self.i18n.t("tray.open_all"));
                if self.any_window_visible() {
                    append_menu(
                        menu,
                        MF_STRING,
                        MENU_MINIMIZE_ALL,
                        self.i18n.t("tray.minimize_all"),
                    );
                }
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let pin_flags = MF_STRING
                | if self.cfg.stay_on_top {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            append_menu(
                menu,
                pin_flags,
                MENU_STAY_ON_TOP,
                self.i18n.t("tray.stay_on_top"),
            );
            let cmp_flags = MF_STRING
                | if self.cfg.compact_view {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            append_menu(
                menu,
                cmp_flags,
                MENU_COMPACT,
                self.i18n.t("tray.compact_view"),
            );
            append_menu(
                menu,
                MF_STRING,
                MENU_REFRESH_CAM,
                self.i18n.t("tray.refresh_camera"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            append_menu(menu, MF_STRING, MENU_SETTINGS, self.i18n.t("tray.settings"));

            let start_flags = MF_STRING
                | if startup::is_auto_start_enabled() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            append_menu(
                menu,
                start_flags,
                MENU_STARTUP,
                self.i18n.t("tray.start_with_windows"),
            );

            let demo_flags = MF_STRING
                | if self.cfg.demo_mode {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            append_menu(menu, demo_flags, MENU_DEMO, self.i18n.t("tray.demo_mode"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            append_menu(menu, MF_STRING, MENU_QUIT, self.i18n.t("tray.quit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.tray_hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.tray_hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }

    fn drain_notifications(&self) {
        if !self.cfg.notifications_enabled {
            if let Ok(mut q) = self.pending_notifs.lock() {
                q.clear();
            }
            return;
        }
        let events: Vec<NotificationEvent> = {
            let mut q = self.pending_notifs.lock().unwrap();
            std::mem::take(&mut *q)
        };
        for ev in events {
            match ev {
                NotificationEvent::PrintFinished { printer, job } => {
                    let body = self.i18n.tf(
                        "notify.print_finished_body",
                        &[("printer", &printer), ("job", &job)],
                    );
                    self.tray
                        .show_balloon(self.i18n.t("notify.print_finished_title"), &body, false);
                }
                NotificationEvent::PrintFailed { printer } => {
                    let body = self
                        .i18n
                        .tf("notify.print_failed_body", &[("printer", &printer)]);
                    self.tray
                        .show_balloon(self.i18n.t("notify.print_failed_title"), &body, true);
                }
                NotificationEvent::PrintPaused { printer } => {
                    let body = self
                        .i18n
                        .tf("notify.print_paused_body", &[("printer", &printer)]);
                    self.tray
                        .show_balloon(self.i18n.t("notify.print_paused_title"), &body, true);
                }
                NotificationEvent::HmsAlert { printer, code } => {
                    let body = self
                        .i18n
                        .tf("notify.hms_body", &[("printer", &printer), ("code", &code)]);
                    self.tray
                        .show_balloon(self.i18n.t("notify.hms_title"), &body, true);
                }
            }
        }
    }
}

fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Global\\BambuStatusTraySingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let cfg = AppConfig::load();
    let i18n = I18n::load(&cfg.language, &AppConfig::locale_dirs());
    let telemetry: TelemetryMap = Arc::new(Mutex::new(HashMap::new()));
    let pending_notifs: Arc<Mutex<Vec<NotificationEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let pending_cfg: Arc<Mutex<Option<AppConfig>>> = Arc::new(Mutex::new(None));
    let popup_visible = Arc::new(AtomicBool::new(false));
    let ffmpeg_installing = Arc::new(AtomicBool::new(false));

    let (config_tx, config_rx) = watch::channel(cfg.clone());
    let (live_view_tx, live_view_rx) = watch::channel(LiveViewState {
        popup_visible: false,
        active_printer_id: cfg.printers.first().map(|p| p.id.clone()),
    });
    let (cam_refresh_tx, cam_refresh_rx) = mpsc::unbounded_channel();

    // Register both the hidden tray controller class and the floating printer window class
    let tray_hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();

        let tray_wc = WNDCLASSW {
            lpfnWndProc: Some(tray_host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("BambuStatusTrayHost"),
            ..Default::default()
        };
        RegisterClassW(&tray_wc);

        let flyout_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(printer_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("BambuStatusFlyoutWnd"),
            ..Default::default()
        };
        RegisterClassW(&flyout_wc);

        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("BambuStatusTrayHost"),
            w!("Bambu Status"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .expect("Failed to create tray host window")
    };

    // Single lightweight background thread running Tokio `current_thread` for MQTT + Camera + Live
    let (rt_handle_tx, rt_handle_rx) = std::sync::mpsc::channel();
    let hwnd_raw = tray_hwnd.0 as usize;
    let telem_bg = telemetry.clone();
    let notifs_bg = pending_notifs.clone();
    let popup_bg = popup_visible.clone();
    let config_rx_cam = config_rx.clone();
    let config_rx_live = config_rx.clone();

    std::thread::Builder::new()
        .name("bambu-io".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Failed to build tokio runtime");
            let _ = rt_handle_tx.send(rt.handle().clone());

            let notify_ui: mqtt::UiNotifier = Arc::new(move |notif| {
                if let Some(ev) = notif {
                    if let Ok(mut q) = notifs_bg.lock() {
                        q.push(ev);
                    }
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut core::ffi::c_void),
                        WM_APP_TELEMETRY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });

            rt.block_on(async move {
                let mqtt_task =
                    mqtt::run_mqtt_supervisor(config_rx, telem_bg.clone(), notify_ui.clone());
                let cam_task = camera::run_camera_loop(
                    config_rx_cam,
                    cam_refresh_rx,
                    popup_bg,
                    telem_bg.clone(),
                    notify_ui.clone(),
                );
                let live_task = camera::run_live_camera_supervisor(
                    config_rx_live,
                    live_view_rx,
                    telem_bg,
                    notify_ui,
                );
                tokio::join!(mqtt_task, cam_task, live_task);
            });
        })
        .expect("Failed to spawn IO thread");

    let tokio_handle = rt_handle_rx.recv().expect("Tokio handle init failed");
    let tray = TrayManager::new(tray_hwnd);

    let mut ui_state = Box::new(AppUiState {
        tray_hwnd,
        cfg,
        i18n,
        telemetry,
        pending_notifs,
        pending_cfg,
        config_tx,
        live_view_tx,
        cam_refresh_tx,
        popup_visible,
        ffmpeg_installing,
        tokio_handle,
        tray,
        windows: HashMap::new(),
        last_focused_printer_id: None,
        settings_hwnd: None,
        menu_printer_ids: Vec::new(),
    });
    ui_state.update_tray();
    let start_pinned = ui_state.cfg.stay_on_top;

    unsafe {
        let raw_ptr = Box::into_raw(ui_state);
        SetWindowLongPtrW(tray_hwnd, GWLP_USERDATA, raw_ptr as isize);

        if start_pinned {
            (*raw_ptr).show_all_printers();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        CoUninitialize();
    }
}

unsafe extern "system" fn tray_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppUiState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            match ev {
                WM_LBUTTONUP => st.show_left_click_printer_menu(),
                WM_RBUTTONUP => st.show_context_menu(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_TELEMETRY => {
            st.update_tray();
            st.drain_notifications();
            st.refresh_all_visible_windows();
            LRESULT(0)
        }
        WM_APP_CONFIG_APPLIED => {
            if let Some(new_cfg) = st.pending_cfg.lock().ok().and_then(|mut g| g.take()) {
                let want_pinned = new_cfg.stay_on_top;
                st.i18n.set_language(&new_cfg.language);
                st.cfg = new_cfg.clone();
                let _ = st.config_tx.send(new_cfg);
                let _ = st.cam_refresh_tx.send(None);
                st.prune_removed_printer_windows();
                st.update_tray();
                if want_pinned && !st.any_window_visible() {
                    st.show_all_printers();
                } else {
                    st.refresh_all_visible_windows();
                }
            }
            LRESULT(0)
        }
        WM_APP_SETTINGS_CLOSED => {
            st.settings_hwnd = None;
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id >= MENU_PRINTER_BASE {
                let idx = id - MENU_PRINTER_BASE;
                if let Some(pid) = st.menu_printer_ids.get(idx).cloned() {
                    st.toggle_printer_window(&pid);
                }
            } else {
                match id {
                    MENU_OPEN_ALL => st.show_all_printers(),
                    MENU_MINIMIZE_ALL => st.minimize_all_printers(),
                    MENU_STAY_ON_TOP => st.toggle_stay_on_top(),
                    MENU_COMPACT => st.toggle_compact_view(),
                    MENU_REFRESH_CAM => {
                        let _ = st.cam_refresh_tx.send(None);
                    }
                    MENU_SETTINGS => st.open_settings(),
                    MENU_STARTUP => {
                        let cur = startup::is_auto_start_enabled();
                        let _ = startup::set_auto_start(!cur);
                    }
                    MENU_DEMO => {
                        st.cfg.demo_mode = !st.cfg.demo_mode;
                        let _ = st.cfg.save();
                        let _ = st.config_tx.send(st.cfg.clone());
                        st.prune_removed_printer_windows();
                        st.update_tray();
                        st.refresh_all_visible_windows();
                    }
                    MENU_QUIT => {
                        st.tray.remove();
                        let hwnds: Vec<HWND> = st.windows.values().map(|w| w.hwnd).collect();
                        st.windows.clear();
                        for h in hwnds {
                            let _ = DestroyWindow(h);
                        }
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let mut boxed = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            boxed.tray.remove();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn printer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let data_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PrinterWndData;
    if data_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let data = &*data_ptr;
    let st = &mut *data.app;
    let pid = data.printer_id.clone();

    match msg {
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE {
                if !st.cfg.stay_on_top {
                    st.hide_printer_window(&pid);
                }
            } else {
                st.last_focused_printer_id = Some(pid.clone());
                st.update_live_view_state();
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            st.save_window_geometry(&pid);
            LRESULT(0)
        }
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = lparam.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let scale = dpi / 96.0;
                if st.cfg.compact_view {
                    (*mmi).ptMinTrackSize.x = (300.0 * scale).round() as i32;
                    (*mmi).ptMinTrackSize.y = (160.0 * scale).round() as i32;
                } else {
                    (*mmi).ptMinTrackSize.x = (360.0 * scale).round() as i32;
                    (*mmi).ptMinTrackSize.y = (320.0 * scale).round() as i32;
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let b = ((6.0 * dpi) / 96.0).round() as i32;
                let left = sx < rc.left + b;
                let right = sx >= rc.right - b;
                let top = sy < rc.top + b;
                let bottom = sy >= rc.bottom - b;

                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (_, true, true, _) => Some(HTTOPRIGHT),
                    (true, _, _, true) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    (true, _, _, _) => Some(HTLEFT),
                    (_, true, _, _) => Some(HTRIGHT),
                    (_, _, true, _) => Some(HTTOP),
                    (_, _, _, true) => Some(HTBOTTOM),
                    _ => None,
                };
                if let Some(code) = hit {
                    return LRESULT(code as isize);
                }
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                st.hide_printer_window(&pid);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let over_interactive = st
                    .windows
                    .get(&pid)
                    .and_then(|w| w.hover_pt.and_then(|(x, y)| w.renderer.hit_test(x, y)))
                    .is_some();
                let cursor_id = if over_interactive { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let in_drag_header = st
                .windows
                .get(&pid)
                .map(|w| y <= w.renderer.header_bottom_dip && w.renderer.hit_test(x, y).is_none())
                .unwrap_or(false);
            if in_drag_header {
                let _ = ReleaseCapture();
                SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    WPARAM(HTCAPTION as usize),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            if let Some(w) = st.windows.get_mut(&pid) {
                let prev_hit = w.hover_pt.and_then(|(px, py)| w.renderer.hit_test(px, py));
                let next_hit = w.renderer.hit_test(x, y);
                w.hover_pt = Some((x, y));
                if prev_hit != next_hit {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let action = st
                .windows
                .get(&pid)
                .and_then(|w| w.renderer.hit_test(x, y));
            if let Some(action) = action {
                match action {
                    HitAction::SelectSpool(gid) => {
                        if let Some(w) = st.windows.get_mut(&pid) {
                            if w.renderer.selected_spool == Some(gid) {
                                w.renderer.selected_spool = None;
                            } else {
                                w.renderer.selected_spool = Some(gid);
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    HitAction::ToggleStayOnTop => st.toggle_stay_on_top(),
                    HitAction::ToggleCompact => st.toggle_compact_view(),
                    HitAction::ToggleCameraLive => st.toggle_camera_live(&pid),
                    HitAction::InstallFfmpegPlugin => st.start_ffmpeg_plugin_install(&pid),
                    HitAction::ShowLanVideoGuide => settings_ui::show_guide_dialog(hwnd, &st.i18n),
                    HitAction::RefreshCamera => {
                        let _ = st.cam_refresh_tx.send(Some(pid.clone()));
                    }
                    HitAction::OpenSettings => st.open_settings(),
                    HitAction::HideWindow => st.hide_printer_window(&pid),
                    HitAction::OpenSnapshotImage => st.open_snapshot_in_viewer(&pid),
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let view_h = (rc.bottom - rc.top) as f32 / scale;
            if let Some(w) = st.windows.get_mut(&pid) {
                w.renderer.scroll_by(delta * 42.0, view_h);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let printer_opt = st.get_printer_telemetry(&pid);
            let stay_on_top = st.cfg.stay_on_top;
            let compact = st.cfg.compact_view;
            let cam_live = st.cfg.camera_live;
            let interval = st.cfg.snapshot_interval_secs;
            if let (Some(printer), Some(w)) = (printer_opt, st.windows.get_mut(&pid)) {
                w.renderer.render(
                    hwnd,
                    dpi,
                    &printer,
                    &st.i18n,
                    stay_on_top,
                    compact,
                    cam_live,
                    interval,
                    w.hover_pt,
                );
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = Box::from_raw(data_ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn append_menu(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
}
