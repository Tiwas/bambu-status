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
use crate::telemetry::PrinterTelemetry;
use crate::tray_icon::{TrayManager, WM_TRAY_CALLBACK};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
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
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOPMOST, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MINMAXINFO, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_BOTTOMALIGN, TPM_RIGHTALIGN, WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const WM_APP_TELEMETRY: u32 = WM_APP + 10;
const WM_APP_CONFIG_APPLIED: u32 = WM_APP + 11;
const WM_APP_SETTINGS_CLOSED: u32 = WM_APP + 12;

const MENU_OPEN: usize = 1001;
const MENU_STAY_ON_TOP: usize = 1007;
const MENU_COMPACT: usize = 1008;
const MENU_REFRESH_CAM: usize = 1002;
const MENU_SETTINGS: usize = 1003;
const MENU_STARTUP: usize = 1004;
const MENU_DEMO: usize = 1005;
const MENU_QUIT: usize = 1006;

struct AppUiState {
    hwnd: HWND,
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
    renderer: FlyoutRenderer,
    settings_hwnd: Option<HWND>,
    hover_pt: Option<(f32, f32)>,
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

    fn active_printer(&self) -> PrinterTelemetry {
        let list = self.ordered_printers();
        let idx = self.cfg.active_printer_index.min(list.len().saturating_sub(1));
        list[idx].clone()
    }

    fn update_tray(&mut self) {
        let active = self.active_printer();
        let tip = active.format_tooltip(&self.i18n);
        let has_alert = !active.hms_alerts.is_empty() || active.print_error != 0;
        self.tray
            .update(&active.state, active.progress_pct, has_alert, &tip);
    }

    fn notify_live_view(&self, visible: bool) {
        let active_id = if self.cfg.printers.is_empty() {
            None
        } else {
            Some(self.active_printer().printer_id)
        };
        let _ = self.live_view_tx.send(LiveViewState {
            popup_visible: visible,
            active_printer_id: active_id,
        });
    }

    fn toggle_camera_live(&mut self) {
        self.cfg.camera_live = !self.cfg.camera_live;
        let _ = self.cfg.save();
        let _ = self.config_tx.send(self.cfg.clone());
        let visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        self.notify_live_view(visible);
        if !self.cfg.camera_live {
            let active_id = self.active_printer().printer_id;
            let _ = self.cam_refresh_tx.send(Some(active_id));
        }
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn start_ffmpeg_plugin_install(&mut self) {
        if self.ffmpeg_installing.swap(true, Ordering::SeqCst) {
            return;
        }
        let active_id = self.active_printer().printer_id;
        let telem = self.telemetry.clone();
        let flag = self.ffmpeg_installing.clone();
        let hwnd_raw = self.hwnd.0 as usize;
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

    fn show_flyout(&mut self) {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96) as f32;
            let scale = dpi / 96.0;

            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );

            let printers = self.ordered_printers();
            let (w_px, h_px) = if self.cfg.compact_view {
                let extra_tabs = if printers.len() > 1 { 24.0 } else { 0.0 };
                (
                    (COMPACT_WIDTH_DIP * scale).round() as i32,
                    ((COMPACT_HEIGHT_DIP + extra_tabs) * scale).round() as i32,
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
            let default_x = work.right - w_px - margin;
            let default_y = work.bottom - h_px - margin;

            let (x, y) = if self.cfg.stay_on_top {
                if let (Some(px), Some(py)) = (self.cfg.pinned_x, self.cfg.pinned_y) {
                    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(800);
                    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(600);
                    let cx = px.clamp(vx, vx + vw - 100);
                    let cy = py.clamp(vy, vy + vh - 100);
                    (cx, cy)
                } else {
                    (default_x, default_y)
                }
            } else {
                (default_x, default_y)
            };

            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w_px,
                h_px,
                SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(self.hwnd);
            self.popup_visible.store(true, Ordering::Relaxed);
            self.notify_live_view(true);
            // If active printer has no camera snapshot yet, trigger one right when popup opens
            let active = self.active_printer();
            if !active.is_demo && !self.cfg.camera_live && active.camera.jpeg_bytes.is_empty() && !active.camera.fetching {
                let _ = self.cam_refresh_tx.send(Some(active.printer_id));
            }
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn hide_flyout(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            self.popup_visible.store(false, Ordering::Relaxed);
            self.notify_live_view(false);
            // Release Direct2D GPU render target & decoded bitmap so idle footprint stays minimal!
            self.renderer.release_gpu_resources();
        }
    }

    fn toggle_flyout(&mut self) {
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                self.hide_flyout();
            } else {
                self.show_flyout();
            }
        }
    }

    fn open_settings(&mut self) {
        unsafe {
            if let Some(sh) = self.settings_hwnd {
                if IsWindow(sh).as_bool() {
                    let _ = SetForegroundWindow(sh);
                    return;
                }
            }
            self.hide_flyout();
            let main_hwnd_raw = self.hwnd.0 as usize;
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

    fn open_snapshot_in_viewer(&self) {
        let active = self.active_printer();
        if active.camera.jpeg_bytes.len() < 16 {
            return;
        }
        let path = std::env::temp_dir().join("bambu_status_snapshot.jpg");
        if std::fs::write(&path, &active.camera.jpeg_bytes).is_ok() {
            let wide_path: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                ShellExecuteW(
                    self.hwnd,
                    w!("open"),
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    None,
                    SW_SHOW,
                );
            }
        }
    }

    fn toggle_stay_on_top(&mut self) {
        self.cfg.stay_on_top = !self.cfg.stay_on_top;
        let _ = self.cfg.save();
        if self.cfg.stay_on_top {
            self.show_flyout();
        } else {
            unsafe {
                if IsWindowVisible(self.hwnd).as_bool() {
                    let _ = InvalidateRect(self.hwnd, None, false);
                }
            }
        }
    }

    fn toggle_compact_view(&mut self) {
        self.cfg.compact_view = !self.cfg.compact_view;
        let _ = self.cfg.save();
        let _ = self.config_tx.send(self.cfg.clone());
        self.renderer.scroll_y = 0.0;
        self.show_flyout();
    }

    fn save_window_geometry(&mut self) {
        unsafe {
            let mut rc = RECT::default();
            if GetWindowRect(self.hwnd, &mut rc).is_ok() {
                if self.cfg.stay_on_top {
                    self.cfg.pinned_x = Some(rc.left);
                    self.cfg.pinned_y = Some(rc.top);
                }
                if !self.cfg.compact_view {
                    self.cfg.window_width = Some(rc.right - rc.left);
                    self.cfg.window_height = Some(rc.bottom - rc.top);
                }
                let _ = self.cfg.save();
            }
        }
    }

    fn show_context_menu(&mut self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            append_menu(menu, MF_STRING, MENU_OPEN, self.i18n.t("tray.open"));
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
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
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
    // Allow rustls ring crypto provider for minimal pure-Rust binary footprint
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    unsafe {
        // Prevent duplicate tray instances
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

    // Create main Win32 flyout/tray window
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("BambuStatusFlyoutWnd");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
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
        .expect("Failed to create tray window");

        // Enable Windows 11 dark mode + rounded corners on the flyout window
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
        let border: u32 = 0x00382D28; // BGR for #282D38
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        hwnd
    };

    // Start a single lightweight background thread running Tokio `current_thread` for MQTT + Camera + Cloud
    let (rt_handle_tx, rt_handle_rx) = std::sync::mpsc::channel();
    let hwnd_raw = hwnd.0 as usize;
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
    let renderer = FlyoutRenderer::new().expect("Direct2D initialization failed");
    let tray = TrayManager::new(hwnd);

    let mut ui_state = Box::new(AppUiState {
        hwnd,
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
        renderer,
        settings_hwnd: None,
        hover_pt: None,
    });
    ui_state.update_tray();
    let start_pinned = ui_state.cfg.stay_on_top;

    unsafe {
        let raw_ptr = Box::into_raw(ui_state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);

        if start_pinned {
            (*raw_ptr).show_flyout();
        }

        // Win32 message loop (0% CPU when idle)
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        CoUninitialize();
    }
}

unsafe extern "system" fn main_wnd_proc(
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
                WM_LBUTTONUP => {
                    st.toggle_flyout();
                }
                WM_RBUTTONUP => {
                    st.show_context_menu();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_TELEMETRY => {
            st.update_tray();
            st.drain_notifications();
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_CONFIG_APPLIED => {
            if let Some(new_cfg) = st.pending_cfg.lock().ok().and_then(|mut g| g.take()) {
                let want_pinned = new_cfg.stay_on_top;
                st.i18n.set_language(&new_cfg.language);
                st.cfg = new_cfg.clone();
                let _ = st.config_tx.send(new_cfg);
                let _ = st.cam_refresh_tx.send(None);
                st.update_tray();
                if want_pinned {
                    st.show_flyout();
                } else if IsWindowVisible(hwnd).as_bool() {
                    let _ = InvalidateRect(hwnd, None, false);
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
            match id {
                MENU_OPEN => st.show_flyout(),
                MENU_STAY_ON_TOP => st.toggle_stay_on_top(),
                MENU_COMPACT => st.toggle_compact_view(),
                MENU_REFRESH_CAM => {
                    let active_id = st.active_printer().printer_id;
                    let _ = st.cam_refresh_tx.send(Some(active_id));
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
                    st.update_tray();
                    if IsWindowVisible(hwnd).as_bool() {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                MENU_QUIT => {
                    st.tray.remove();
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE && !st.cfg.stay_on_top {
                st.hide_flyout();
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            st.save_window_geometry();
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
                st.hide_flyout();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // Allow dragging the pinned floating status window by its header bar
            if st.cfg.stay_on_top {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let scale = dpi / 96.0;
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                if y <= st.renderer.header_bottom_dip && st.renderer.hit_test(x, y).is_none() {
                    let _ = ReleaseCapture();
                    SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        WPARAM(HTCAPTION as usize),
                        LPARAM(0),
                    );
                    return LRESULT(0);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let over_interactive = st
                    .hover_pt
                    .and_then(|(x, y)| st.renderer.hit_test(x, y))
                    .is_some();
                let cursor_id = if over_interactive { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let prev_hit = st.hover_pt.and_then(|(px, py)| st.renderer.hit_test(px, py));
            let next_hit = st.renderer.hit_test(x, y);
            st.hover_pt = Some((x, y));
            if prev_hit != next_hit {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            if let Some(action) = st.renderer.hit_test(x, y) {
                match action {
                    HitAction::SelectPrinter(idx) => {
                        st.cfg.active_printer_index = idx;
                        let _ = st.cfg.save();
                        st.renderer.scroll_y = 0.0;
                        st.renderer.selected_spool = None;
                        st.notify_live_view(true);
                        st.update_tray();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    HitAction::SelectSpool(gid) => {
                        if st.renderer.selected_spool == Some(gid) {
                            st.renderer.selected_spool = None;
                        } else {
                            st.renderer.selected_spool = Some(gid);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    HitAction::ToggleStayOnTop => {
                        st.toggle_stay_on_top();
                    }
                    HitAction::ToggleCompact => {
                        st.toggle_compact_view();
                    }
                    HitAction::ToggleCameraLive => {
                        st.toggle_camera_live();
                    }
                    HitAction::InstallFfmpegPlugin => {
                        st.start_ffmpeg_plugin_install();
                    }
                    HitAction::ShowLanVideoGuide => {
                        settings_ui::show_guide_dialog(hwnd, &st.i18n);
                    }
                    HitAction::RefreshCamera => {
                        let active_id = st.active_printer().printer_id;
                        let _ = st.cam_refresh_tx.send(Some(active_id));
                    }
                    HitAction::OpenSettings => {
                        st.open_settings();
                    }
                    HitAction::HideWindow => {
                        st.hide_flyout();
                    }
                    HitAction::OpenSnapshotImage => {
                        st.open_snapshot_in_viewer();
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let view_h = (rc.bottom - rc.top) as f32 / scale;
            st.renderer.scroll_by(delta * 42.0, view_h);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let printers = st.ordered_printers();
            let active_idx = st
                .cfg
                .active_printer_index
                .min(printers.len().saturating_sub(1));
            st.renderer.render(
                hwnd,
                dpi,
                &printers,
                active_idx,
                &st.i18n,
                st.cfg.stay_on_top,
                st.cfg.compact_view,
                st.cfg.camera_live,
                st.cfg.snapshot_interval_secs,
                st.hover_pt,
            );
            let _ = EndPaint(hwnd, &ps);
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

unsafe fn append_menu(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
}
