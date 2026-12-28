use crate::camera;
use crate::cloud::{self, LoginResult};
use crate::config::{
    AppConfig, CameraMode, CloudRegion, ConnectionMode, PrinterConfig, PrinterModel,
};
use crate::discovery::{self, DiscoveryReport};
use crate::i18n::I18n;
use crate::startup;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle as TokioHandle;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, HBRUSH, HFONT, WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{BST_CHECKED, BST_UNCHECKED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetDlgItem, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MessageBoxW, PostMessageW, RegisterClassW,
    SendMessageW, SetWindowLongPtrW, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_GROUPBOX, BS_PUSHBUTTON, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL,
    CB_SETCURSEL, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, IDC_ARROW,
    LBS_NOTIFY, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_CLIENTEDGE, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const WM_CLOUD_RESULT: u32 = WM_APP + 50;
const WM_SCAN_RESULT: u32 = WM_APP + 51;
const WM_FFMPEG_PROGRESS: u32 = WM_APP + 52;

// Control IDs
const IDC_PRINTER_LIST: i32 = 101;
const IDC_NAME: i32 = 102;
const IDC_MODEL: i32 = 103;
const IDC_CONN: i32 = 104;
const IDC_IP: i32 = 105;
const IDC_SERIAL: i32 = 106;
const IDC_ACCESS_CODE: i32 = 107;
const IDC_CAM_MODE: i32 = 108;
const IDC_CAM_URL: i32 = 109;
const IDC_BTN_ADD_PRINTER: i32 = 110;
const IDC_BTN_REMOVE_PRINTER: i32 = 111;
const IDC_BTN_SCAN_LAN: i32 = 112;
const IDC_LAN_HINT: i32 = 113;

const IDC_CLOUD_REGION: i32 = 201;
const IDC_CLOUD_EMAIL: i32 = 202;
const IDC_CLOUD_PASS: i32 = 203;
const IDC_CLOUD_CODE: i32 = 204;
const IDC_BTN_CLOUD_LOGIN: i32 = 205;
const IDC_BTN_CLOUD_VERIFY: i32 = 206;
const IDC_CLOUD_STATUS: i32 = 207;

const IDC_LANG: i32 = 301;
const IDC_INTERVAL: i32 = 302;
const IDC_FFMPEG: i32 = 303;
const IDC_BTN_INSTALL_FFMPEG: i32 = 310;
const IDC_BTN_LAN_VIDEO_GUIDE: i32 = 311;
const IDC_CHK_CAM_LIVE: i32 = 312;
const IDC_CHK_STAY_ON_TOP: i32 = 304;
const IDC_CHK_COMPACT: i32 = 309;
const IDC_CHK_STARTUP: i32 = 305;
const IDC_CHK_NOTIFY: i32 = 306;
const IDC_CHK_SMART_CAM: i32 = 307;
const IDC_CHK_DEMO: i32 = 308;

const SNAPSHOT_PRESETS: &[(u64, &str)] = &[
    (0, "Manual only (Off)"),
    (10, "Every 10 seconds"),
    (30, "Every 30 seconds"),
    (60, "Every 1 minute"),
    (120, "Every 2 minutes"),
    (300, "Every 5 minutes"),
    (600, "Every 10 minutes"),
    (900, "Every 15 minutes"),
    (1800, "Every 30 minutes"),
];

const IDC_BTN_SAVE: i32 = 401;
const IDC_BTN_CLOSE: i32 = 402;

enum CloudAsyncReply {
    StatusMessage(String, bool),
    NeedsCode { is_tfa: bool, tfa_key: String },
    SignedIn {
        region: CloudRegion,
        email: String,
        uid: String,
        token: String,
        imported: Vec<PrinterConfig>,
    },
}

struct SettingsState {
    cfg: AppConfig,
    i18n: I18n,
    languages: Vec<(String, String)>,
    tokio: TokioHandle,
    on_apply: Arc<dyn Fn(AppConfig) + Send + Sync>,
    on_closed: Arc<dyn Fn() + Send + Sync>,
    font: HFONT,
    pending_tfa_key: Option<String>,
    pending_cloud_result: Arc<Mutex<Option<CloudAsyncReply>>>,
    pending_scan_result: Arc<Mutex<Option<DiscoveryReport>>>,
    pending_ffmpeg_msg: Arc<Mutex<Option<(String, Option<Result<String, String>>)>>>,
}

static REGISTER_ONCE: std::sync::Once = std::sync::Once::new();

pub fn open_settings_window(
    cfg: AppConfig,
    i18n: I18n,
    tokio: TokioHandle,
    on_apply: Arc<dyn Fn(AppConfig) + Send + Sync>,
    on_closed: Arc<dyn Fn() + Send + Sync>,
) -> HWND {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("BambuStatusSettingsWnd");

        REGISTER_ONCE.call_once(|| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });

        let title = to_wide(i18n.t("settings.title"));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            200,
            120,
            820,
            640,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            return hwnd;
        }

        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let scale = dpi / 96.0;
        let s = |v: i32| ((v as f32) * scale).round() as i32;

        // Resize window cleanly for current DPI
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            None,
            s(160),
            s(70),
            s(820),
            s(676),
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
        );

        let font = CreateFontW(
            -s(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            0,
            0,
            0,
            5,
            0,
            w!("Segoe UI"),
        );

        let languages = i18n.available_languages();
        let state = Box::new(SettingsState {
            cfg: cfg.clone(),
            i18n: i18n.clone(),
            languages: languages.clone(),
            tokio,
            on_apply,
            on_closed,
            font,
            pending_tfa_key: None,
            pending_cloud_result: Arc::new(Mutex::new(None)),
            pending_scan_result: Arc::new(Mutex::new(None)),
            pending_ffmpeg_msg: Arc::new(Mutex::new(None)),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        build_controls(hwnd, hinstance.into(), font, &cfg, &i18n, &languages, scale);
        populate_printer_list(hwnd, &cfg);
        if !cfg.printers.is_empty() {
            load_printer_into_fields(hwnd, &cfg.printers[0]);
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        hwnd
    }
}

unsafe fn build_controls(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    cfg: &AppConfig,
    i18n: &I18n,
    languages: &[(String, String)],
    scale: f32,
) {
    let s = |v: i32| ((v as f32) * scale).round() as i32;

    // --- LEFT COLUMN: PRINTERS ---
    make_group(parent, hinst, font, i18n.t("settings.printers"), s(14), s(10), s(386), s(532));

    make_ctrl(
        parent,
        hinst,
        font,
        "LISTBOX",
        "",
        WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
        WS_EX_CLIENTEDGE,
        s(26),
        s(30),
        s(362),
        s(88),
        IDC_PRINTER_LIST,
    );

    let mut y = 124;
    let lbl_w = 138;
    let fld_x = 168;
    let fld_w = 220;

    make_label(parent, hinst, font, i18n.t("settings.name"), s(26), s(y + 3), s(lbl_w), s(20));
    make_edit(parent, hinst, font, "", s(fld_x), s(y), s(fld_w), s(24), IDC_NAME, false);
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.model"), s(26), s(y + 3), s(lbl_w), s(20));
    let cb_model = make_combo(parent, hinst, font, s(fld_x), s(y), s(fld_w), s(220), IDC_MODEL);
    for m in PrinterModel::ALL {
        combo_add(cb_model, m.display_name());
    }
    SendMessageW(cb_model, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.conn_mode"), s(26), s(y + 3), s(lbl_w), s(20));
    let cb_conn = make_combo(parent, hinst, font, s(fld_x), s(y), s(fld_w), s(100), IDC_CONN);
    combo_add(cb_conn, "Local LAN (MQTT :8883)");
    combo_add(cb_conn, "Bambu Cloud (MQTT :8883)");
    SendMessageW(cb_conn, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.ip"), s(26), s(y + 3), s(lbl_w), s(20));
    make_edit(parent, hinst, font, "", s(fld_x), s(y), s(fld_w), s(24), IDC_IP, false);
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.serial"), s(26), s(y + 3), s(lbl_w), s(20));
    make_edit(parent, hinst, font, "", s(fld_x), s(y), s(fld_w), s(24), IDC_SERIAL, false);
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.access_code"), s(26), s(y + 3), s(lbl_w), s(20));
    make_edit(parent, hinst, font, "", s(fld_x), s(y), s(fld_w), s(24), IDC_ACCESS_CODE, false);
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.camera_mode"), s(26), s(y + 3), s(lbl_w), s(20));
    let cb_cam = make_combo(parent, hinst, font, s(fld_x), s(y), s(fld_w), s(180), IDC_CAM_MODE);
    for c in CameraMode::ALL {
        combo_add(cb_cam, c.display_name());
    }
    SendMessageW(cb_cam, CB_SETCURSEL, WPARAM(0), LPARAM(0));
    y += 29;

    make_label(parent, hinst, font, i18n.t("settings.camera_url"), s(26), s(y + 3), s(lbl_w), s(20));
    make_edit(parent, hinst, font, "", s(fld_x), s(y), s(fld_w), s(24), IDC_CAM_URL, false);
    y += 32;

    make_button(parent, hinst, font, i18n.t("settings.scan_lan"), s(26), s(y), s(362), s(28), IDC_BTN_SCAN_LAN);
    y += 34;

    make_button(parent, hinst, font, i18n.t("settings.add_lan"), s(26), s(y), s(210), s(28), IDC_BTN_ADD_PRINTER);
    make_button(parent, hinst, font, i18n.t("settings.remove"), s(244), s(y), s(144), s(28), IDC_BTN_REMOVE_PRINTER);
    y += 34;

    make_ctrl(
        parent,
        hinst,
        font,
        "STATIC",
        i18n.t("settings.lan_hint"),
        WS_CHILD | WS_VISIBLE,
        WINDOW_EX_STYLE(0),
        s(26),
        s(y),
        s(362),
        s(76),
        IDC_LAN_HINT,
    );

    // --- RIGHT COLUMN TOP: BAMBU CLOUD ---
    let rx = 414;
    let rw = 376;
    make_group(parent, hinst, font, i18n.t("settings.cloud_group"), s(rx), s(10), s(rw), s(246));

    let mut cy = 34;
    let clbl_w = 114;
    let cfld_x = rx + 126;
    let cfld_w = 236;

    make_label(parent, hinst, font, i18n.t("settings.cloud_region"), s(rx + 12), s(cy + 3), s(clbl_w), s(20));
    let cb_reg = make_combo(parent, hinst, font, s(cfld_x), s(cy), s(cfld_w), s(100), IDC_CLOUD_REGION);
    combo_add(cb_reg, CloudRegion::Global.display_name());
    combo_add(cb_reg, CloudRegion::China.display_name());
    let reg_idx = if cfg.cloud.region == CloudRegion::China { 1 } else { 0 };
    SendMessageW(cb_reg, CB_SETCURSEL, WPARAM(reg_idx), LPARAM(0));
    cy += 30;

    make_label(parent, hinst, font, i18n.t("settings.cloud_email"), s(rx + 12), s(cy + 3), s(clbl_w), s(20));
    make_edit(parent, hinst, font, &cfg.cloud.email, s(cfld_x), s(cy), s(cfld_w), s(24), IDC_CLOUD_EMAIL, false);
    cy += 30;

    make_label(parent, hinst, font, i18n.t("settings.cloud_password"), s(rx + 12), s(cy + 3), s(clbl_w), s(20));
    make_edit(parent, hinst, font, "", s(cfld_x), s(cy), s(cfld_w), s(24), IDC_CLOUD_PASS, true);
    cy += 30;

    make_label(parent, hinst, font, i18n.t("settings.cloud_code"), s(rx + 12), s(cy + 3), s(clbl_w), s(20));
    make_edit(parent, hinst, font, "", s(cfld_x), s(cy), s(cfld_w), s(24), IDC_CLOUD_CODE, false);
    cy += 34;

    make_button(parent, hinst, font, i18n.t("settings.cloud_login"), s(rx + 12), s(cy), s(174), s(28), IDC_BTN_CLOUD_LOGIN);
    make_button(parent, hinst, font, i18n.t("settings.cloud_verify"), s(rx + 194), s(cy), s(168), s(28), IDC_BTN_CLOUD_VERIFY);
    cy += 36;

    let cloud_status = if cfg.cloud.is_signed_in() {
        i18n.tf("settings.cloud_status_ok", &[("uid", &cfg.cloud.uid)])
    } else {
        i18n.t("settings.cloud_status_none").to_string()
    };
    make_ctrl(
        parent,
        hinst,
        font,
        "STATIC",
        &cloud_status,
        WS_CHILD | WS_VISIBLE,
        WINDOW_EX_STYLE(0),
        s(rx + 12),
        s(cy),
        s(350),
        s(42),
        IDC_CLOUD_STATUS,
    );

    // --- RIGHT COLUMN BOTTOM: GENERAL & CAMERA ---
    make_group(parent, hinst, font, i18n.t("settings.general_group"), s(rx), s(266), s(rw), s(324));

    let mut gy = 286;
    make_label(parent, hinst, font, i18n.t("settings.language"), s(rx + 12), s(gy + 3), s(134), s(20));
    let cb_lang = make_combo(parent, hinst, font, s(rx + 150), s(gy), s(212), s(180), IDC_LANG);
    let mut lang_sel = 0usize;
    for (idx, (code, name)) in languages.iter().enumerate() {
        combo_add(cb_lang, &format!("{name} ({code})"));
        if code == &cfg.language {
            lang_sel = idx;
        }
    }
    SendMessageW(cb_lang, CB_SETCURSEL, WPARAM(lang_sel), LPARAM(0));
    gy += 28;

    make_label(parent, hinst, font, i18n.t("settings.snapshot_interval"), s(rx + 12), s(gy + 3), s(134), s(20));
    let cb_int = make_combo(parent, hinst, font, s(rx + 150), s(gy), s(212), s(220), IDC_INTERVAL);
    let mut best_idx = 2usize; // default 30s
    let mut best_diff = u64::MAX;
    for (idx, (secs, label)) in SNAPSHOT_PRESETS.iter().enumerate() {
        combo_add(cb_int, label);
        let diff = secs.abs_diff(cfg.snapshot_interval_secs);
        if diff < best_diff {
            best_diff = diff;
            best_idx = idx;
        }
    }
    SendMessageW(cb_int, CB_SETCURSEL, WPARAM(best_idx), LPARAM(0));
    gy += 28;

    make_label(parent, hinst, font, i18n.t("settings.ffmpeg_path"), s(rx + 12), s(gy + 3), s(134), s(20));
    make_edit(parent, hinst, font, &cfg.ffmpeg_path, s(rx + 150), s(gy), s(212), s(24), IDC_FFMPEG, false);
    gy += 28;

    let ff_label = if camera::find_ffmpeg(&cfg.ffmpeg_path).is_some() {
        format!("{} (OK)", i18n.t("settings.install_ffmpeg"))
    } else {
        i18n.t("settings.install_ffmpeg").to_string()
    };
    make_button(parent, hinst, font, &ff_label, s(rx + 12), s(gy), s(206), s(26), IDC_BTN_INSTALL_FFMPEG);
    make_button(parent, hinst, font, i18n.t("label.lan_video_help"), s(rx + 224), s(gy), s(138), s(26), IDC_BTN_LAN_VIDEO_GUIDE);
    gy += 32;

    let chk_live = make_checkbox(parent, hinst, font, i18n.t("settings.camera_live"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_CAM_LIVE);
    set_check(chk_live, cfg.camera_live);
    gy += 23;

    let chk_pin = make_checkbox(parent, hinst, font, i18n.t("settings.stay_on_top"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_STAY_ON_TOP);
    set_check(chk_pin, cfg.stay_on_top);
    gy += 23;

    let chk_cmp = make_checkbox(parent, hinst, font, i18n.t("settings.compact_view"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_COMPACT);
    set_check(chk_cmp, cfg.compact_view);
    gy += 23;

    let chk_start = make_checkbox(parent, hinst, font, i18n.t("settings.start_windows"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_STARTUP);
    set_check(chk_start, startup::is_auto_start_enabled());
    gy += 23;

    let chk_notify = make_checkbox(parent, hinst, font, i18n.t("settings.notifications"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_NOTIFY);
    set_check(chk_notify, cfg.notifications_enabled);
    gy += 23;

    let chk_smart = make_checkbox(parent, hinst, font, i18n.t("settings.smart_camera"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_SMART_CAM);
    set_check(chk_smart, cfg.smart_camera_pause);
    gy += 23;

    let chk_demo = make_checkbox(parent, hinst, font, i18n.t("settings.demo_mode"), s(rx + 12), s(gy), s(352), s(21), IDC_CHK_DEMO);
    set_check(chk_demo, cfg.demo_mode);

    // --- BOTTOM BAR ---
    make_button(parent, hinst, font, i18n.t("settings.save"), s(546), s(598), s(126), s(32), IDC_BTN_SAVE);
    make_button(parent, hinst, font, i18n.t("settings.cancel"), s(680), s(598), s(110), s(32), IDC_BTN_CLOSE);
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;

            match id {
                IDC_PRINTER_LIST if code == 1 => {
                    // LBN_SELCHANGE
                    if let Ok(lb) = GetDlgItem(hwnd, IDC_PRINTER_LIST) {
                        let sel = SendMessageW(lb, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        if sel >= 0 && (sel as usize) < st.cfg.printers.len() {
                            load_printer_into_fields(hwnd, &st.cfg.printers[sel as usize]);
                        }
                    }
                }
                IDC_BTN_SCAN_LAN => {
                    handle_scan_lan(hwnd, st);
                }
                IDC_BTN_ADD_PRINTER => {
                    handle_add_or_update_printer(hwnd, st);
                }
                IDC_BTN_REMOVE_PRINTER => {
                    if let Ok(lb) = GetDlgItem(hwnd, IDC_PRINTER_LIST) {
                        let sel = SendMessageW(lb, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        if sel >= 0 && (sel as usize) < st.cfg.printers.len() {
                            st.cfg.printers.remove(sel as usize);
                            populate_printer_list(hwnd, &st.cfg);
                        }
                    }
                }
                IDC_BTN_CLOUD_LOGIN => {
                    handle_cloud_login(hwnd, st);
                }
                IDC_BTN_CLOUD_VERIFY => {
                    handle_cloud_verify(hwnd, st);
                }
                IDC_BTN_INSTALL_FFMPEG => {
                    handle_install_ffmpeg(hwnd, st);
                }
                IDC_BTN_LAN_VIDEO_GUIDE => {
                    show_guide_dialog(hwnd, &st.i18n);
                }
                IDC_BTN_SAVE => {
                    handle_save(hwnd, st);
                }
                IDC_BTN_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_FFMPEG_PROGRESS => {
            let item = st.pending_ffmpeg_msg.lock().ok().and_then(|mut g| g.take());
            if let Some((status_txt, done)) = item {
                set_ctrl_text(hwnd, IDC_BTN_INSTALL_FFMPEG, &status_txt);
                if let Some(res) = done {
                    match res {
                        Ok(path) => {
                            let ok_lbl = format!("{} (OK)", st.i18n.t("settings.install_ffmpeg"));
                            set_ctrl_text(hwnd, IDC_BTN_INSTALL_FFMPEG, &ok_lbl);
                            show_msg(
                                hwnd,
                                &format!("FFmpeg camera plugin installed privately at:\n{path}\n\nClick 'Save & Apply' to start using Live / RTSPS camera!"),
                                false,
                            );
                        }
                        Err(e) => {
                            set_ctrl_text(
                                hwnd,
                                IDC_BTN_INSTALL_FFMPEG,
                                st.i18n.t("settings.install_ffmpeg"),
                            );
                            show_msg(hwnd, &format!("FFmpeg install failed: {e}"), true);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_SCAN_RESULT => {
            let report = st.pending_scan_result.lock().ok().and_then(|mut g| g.take());
            if let Some(report) = report {
                let printers = report.printers;
                if printers.is_empty() {
                    let subnet_info = report
                        .scanned_subnet
                        .map(|s| format!(" (scanned {s})"))
                        .unwrap_or_default();
                    let err_info = report
                        .probe_error
                        .map(|e| format!("\nProbe details: {e}"))
                        .unwrap_or_default();
                    let msg_txt = format!(
                        "No Bambu printer found via LAN scan{subnet_info}.{err_info}\nTip: Enter the printer's IP address above and click Scan again, or check Settings -> Device on the printer screen."
                    );
                    set_ctrl_text(hwnd, IDC_LAN_HINT, &msg_txt);
                    show_msg(hwnd, &msg_txt, false);
                } else {
                    let first = &printers[0];
                    // If this serial already exists (e.g. imported from Cloud), preserve its access code & connection mode and update its IP!
                    let mut existing_conn = 0usize;
                    if let Some(ex) = st
                        .cfg
                        .printers
                        .iter_mut()
                        .find(|p| p.serial.eq_ignore_ascii_case(&first.serial))
                    {
                        ex.ip = first.ip.clone();
                        if !ex.access_code.is_empty() {
                            set_ctrl_text(hwnd, IDC_ACCESS_CODE, &ex.access_code);
                        }
                        if ex.connection == ConnectionMode::Cloud {
                            existing_conn = 1;
                        }
                    }
                    set_ctrl_text(hwnd, IDC_NAME, &first.name);
                    set_ctrl_text(hwnd, IDC_IP, &first.ip);
                    set_ctrl_text(hwnd, IDC_SERIAL, &first.serial);
                    let model_idx = PrinterModel::ALL
                        .iter()
                        .position(|m| m == &first.model)
                        .unwrap_or(0);
                    set_combo_sel(hwnd, IDC_MODEL, model_idx);
                    set_combo_sel(hwnd, IDC_CONN, existing_conn);

                    let summary = if printers.len() == 1 {
                        format!(
                            "Found {} ({}) at {} via {}!\nNow enter the 8-character LAN Access Code from the printer screen and click 'Add / Update Printer'.",
                            first.name, first.serial, first.ip, first.source
                        )
                    } else {
                        let names: Vec<String> = printers
                            .iter()
                            .map(|p| format!("{} ({} @ {})", p.name, p.serial, p.ip))
                            .collect();
                        format!(
                            "Found {} printers: {}. Loaded {} into the form — enter its LAN Access Code and click 'Add / Update Printer'.",
                            printers.len(),
                            names.join(", "),
                            first.name
                        )
                    };
                    set_ctrl_text(hwnd, IDC_LAN_HINT, &summary);
                    show_msg(hwnd, &summary, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOUD_RESULT => {
            let reply = st.pending_cloud_result.lock().ok().and_then(|mut g| g.take());
            if let Some(reply) = reply {
                match reply {
                    CloudAsyncReply::StatusMessage(msg_txt, is_err) => {
                        set_ctrl_text(hwnd, IDC_CLOUD_STATUS, &msg_txt);
                        if is_err {
                            show_msg(hwnd, &msg_txt, true);
                        }
                    }
                    CloudAsyncReply::NeedsCode { is_tfa, tfa_key } => {
                        st.pending_tfa_key = if is_tfa { Some(tfa_key) } else { None };
                        let prompt = if is_tfa {
                            "2FA required: Enter your authenticator code above and click 'Submit Verification Code'."
                        } else {
                            "Verification email sent! Enter the 6-digit code above and click 'Submit Verification Code'."
                        };
                        set_ctrl_text(hwnd, IDC_CLOUD_STATUS, prompt);
                        show_msg(hwnd, prompt, false);
                    }
                    CloudAsyncReply::SignedIn {
                        region,
                        email,
                        uid,
                        token,
                        imported,
                    } => {
                        st.cfg.cloud.region = region;
                        st.cfg.cloud.email = email;
                        st.cfg.cloud.uid = uid.clone();
                        st.cfg.cloud.access_token = token;
                        st.pending_tfa_key = None;

                        let mut added_count = 0usize;
                        for imp in imported {
                            if let Some(existing) = st
                                .cfg
                                .printers
                                .iter_mut()
                                .find(|p| p.serial.eq_ignore_ascii_case(&imp.serial))
                            {
                                existing.name = imp.name;
                                existing.model = imp.model;
                                if existing.ip.is_empty() && !imp.ip.is_empty() {
                                    existing.ip = imp.ip;
                                }
                                if existing.access_code.is_empty() {
                                    existing.access_code = imp.access_code;
                                }
                            } else {
                                st.cfg.printers.push(imp);
                                added_count += 1;
                            }
                        }
                        st.cfg.dedupe_printers();
                        if !st.cfg.printers.is_empty() {
                            st.cfg.demo_mode = false;
                            if let Ok(chk) = GetDlgItem(hwnd, IDC_CHK_DEMO) {
                                set_check(chk, false);
                            }
                        }
                        populate_printer_list(hwnd, &st.cfg);
                        let status = format!(
                            "Signed in (UID: {uid}). Imported {added_count} new printer(s). Click 'Save & Apply'!"
                        );
                        set_ctrl_text(hwnd, IDC_CLOUD_STATUS, &status);
                        show_msg(hwnd, &status, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let boxed = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DeleteObject(boxed.font);
            (boxed.on_closed)();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_install_ffmpeg(hwnd: HWND, st: &mut SettingsState) {
    set_ctrl_text(hwnd, IDC_BTN_INSTALL_FFMPEG, "Downloading... 0%");
    let slot = st.pending_ffmpeg_msg.clone();
    let hwnd_raw = hwnd.0 as usize;

    st.tokio.spawn(async move {
        let slot_prog = slot.clone();
        let res = camera::install_ffmpeg_plugin(move |pct, msg| {
            let short = if pct < 92 {
                format!("Downloading... {pct}%")
            } else {
                msg.to_string()
            };
            if let Ok(mut g) = slot_prog.lock() {
                *g = Some((short, None));
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut core::ffi::c_void),
                    WM_FFMPEG_PROGRESS,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        })
        .await;

        let final_res = res.map(|p| p.display().to_string());
        if let Ok(mut g) = slot.lock() {
            *g = Some(("Done".to_string(), Some(final_res)));
        }
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut core::ffi::c_void),
                WM_FFMPEG_PROGRESS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

pub unsafe fn show_guide_dialog(parent: HWND, i18n: &I18n) {
    let body = to_wide(i18n.t("camera.lan_guide_body"));
    let title = to_wide(i18n.t("camera.lan_guide_title"));
    let _ = MessageBoxW(
        parent,
        PCWSTR(body.as_ptr()),
        PCWSTR(title.as_ptr()),
        MB_OK | MB_ICONINFORMATION,
    );
}

unsafe fn handle_scan_lan(hwnd: HWND, st: &mut SettingsState) {
    let hint_ip = get_ctrl_text(hwnd, IDC_IP).trim().to_string();
    let msg = if hint_ip.is_empty() {
        "Scanning local network for Bambu Lab printers (SSDP UDP :2021, ~4 sec)..."
    } else {
        "Scanning LAN (SSDP :2021) and probing printer TLS certificate on port 8883 (~4 sec)..."
    };
    set_ctrl_text(hwnd, IDC_LAN_HINT, msg);

    let slot = st.pending_scan_result.clone();
    let hwnd_raw = hwnd.0 as usize;

    st.tokio.spawn(async move {
        let found = discovery::discover_printers(if hint_ip.is_empty() {
            None
        } else {
            Some(hint_ip.as_str())
        })
        .await;
        if let Ok(mut g) = slot.lock() {
            *g = Some(found);
        }
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut core::ffi::c_void),
            WM_SCAN_RESULT,
            WPARAM(0),
            LPARAM(0),
        );
    });
}

unsafe fn handle_add_or_update_printer(hwnd: HWND, st: &mut SettingsState) {
    let name = get_ctrl_text(hwnd, IDC_NAME).trim().to_string();
    let ip = get_ctrl_text(hwnd, IDC_IP).trim().to_string();
    let serial = get_ctrl_text(hwnd, IDC_SERIAL).trim().to_string();
    let access_code = get_ctrl_text(hwnd, IDC_ACCESS_CODE).trim().to_string();
    let camera_url = get_ctrl_text(hwnd, IDC_CAM_URL).trim().to_string();

    if serial.is_empty() {
        show_msg(hwnd, "Serial Number is required.", true);
        return;
    }

    let model_idx = get_combo_sel(hwnd, IDC_MODEL);
    let model = PrinterModel::ALL
        .get(model_idx)
        .cloned()
        .unwrap_or(PrinterModel::H2D);
    let conn = if get_combo_sel(hwnd, IDC_CONN) == 1 {
        ConnectionMode::Cloud
    } else {
        ConnectionMode::Lan
    };
    if conn == ConnectionMode::Lan && (ip.is_empty() || access_code.is_empty()) {
        show_msg(
            hwnd,
            "Local IP and LAN Access Code are required for LAN mode.",
            true,
        );
        return;
    }

    let cam_idx = get_combo_sel(hwnd, IDC_CAM_MODE);
    let camera_mode = CameraMode::ALL
        .get(cam_idx)
        .cloned()
        .unwrap_or(CameraMode::Auto);

    let display_name = if name.is_empty() {
        format!("Bambu {}", model.display_name())
    } else {
        name
    };

    if let Some(existing) = st
        .cfg
        .printers
        .iter_mut()
        .find(|p| p.serial.eq_ignore_ascii_case(&serial))
    {
        existing.name = display_name;
        existing.model = model;
        existing.connection = conn;
        existing.ip = ip;
        existing.serial = serial;
        existing.access_code = access_code;
        existing.camera_mode = camera_mode;
        existing.camera_url = camera_url;
    } else {
        st.cfg.printers.push(PrinterConfig {
            id: format!("printer-{serial}"),
            name: display_name,
            model,
            connection: conn,
            ip,
            serial,
            access_code,
            camera_mode,
            camera_url,
        });
    }
    st.cfg.dedupe_printers();

    st.cfg.demo_mode = false;
    if let Ok(chk) = GetDlgItem(hwnd, IDC_CHK_DEMO) {
        set_check(chk, false);
    }
    populate_printer_list(hwnd, &st.cfg);
}

unsafe fn handle_cloud_login(hwnd: HWND, st: &mut SettingsState) {
    let region = if get_combo_sel(hwnd, IDC_CLOUD_REGION) == 1 {
        CloudRegion::China
    } else {
        CloudRegion::Global
    };
    let email = get_ctrl_text(hwnd, IDC_CLOUD_EMAIL).trim().to_string();
    let pass = get_ctrl_text(hwnd, IDC_CLOUD_PASS);

    if email.is_empty() || pass.is_empty() {
        show_msg(hwnd, "Please enter your Bambu Cloud email and password.", true);
        return;
    }

    set_ctrl_text(hwnd, IDC_CLOUD_STATUS, "Signing in to Bambu Cloud...");
    let slot = st.pending_cloud_result.clone();
    let hwnd_raw = hwnd.0 as usize;

    st.tokio.spawn(async move {
        let reply = match cloud::login(&region, &email, &pass).await {
            Ok(LoginResult::Authenticated { access_token, uid }) => {
                let devices = cloud::fetch_bound_devices(&region, &access_token)
                    .await
                    .unwrap_or_default();
                let lan_report = discovery::discover_printers(None).await;
                let imported = devices
                    .iter()
                    .map(|d| {
                        let mut pc = cloud::cloud_device_to_config(d);
                        if let Some(local) = lan_report
                            .printers
                            .iter()
                            .find(|lp| lp.serial.eq_ignore_ascii_case(&pc.serial))
                        {
                            pc.ip = local.ip.clone();
                        }
                        pc
                    })
                    .collect();
                CloudAsyncReply::SignedIn {
                    region,
                    email,
                    uid,
                    token: access_token,
                    imported,
                }
            }
            Ok(LoginResult::NeedsEmailCode) => CloudAsyncReply::NeedsCode {
                is_tfa: false,
                tfa_key: String::new(),
            },
            Ok(LoginResult::NeedsTfa { tfa_key }) => CloudAsyncReply::NeedsCode {
                is_tfa: true,
                tfa_key,
            },
            Err(e) => CloudAsyncReply::StatusMessage(e, true),
        };
        if let Ok(mut g) = slot.lock() {
            *g = Some(reply);
        }
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut core::ffi::c_void),
            WM_CLOUD_RESULT,
            WPARAM(0),
            LPARAM(0),
        );
    });
}

unsafe fn handle_cloud_verify(hwnd: HWND, st: &mut SettingsState) {
    let region = if get_combo_sel(hwnd, IDC_CLOUD_REGION) == 1 {
        CloudRegion::China
    } else {
        CloudRegion::Global
    };
    let email = get_ctrl_text(hwnd, IDC_CLOUD_EMAIL).trim().to_string();
    let code = get_ctrl_text(hwnd, IDC_CLOUD_CODE).trim().to_string();
    if email.is_empty() || code.is_empty() {
        show_msg(hwnd, "Please enter both your email and the verification code.", true);
        return;
    }
    let tfa_key = st.pending_tfa_key.clone();
    set_ctrl_text(hwnd, IDC_CLOUD_STATUS, "Verifying code...");
    let slot = st.pending_cloud_result.clone();
    let hwnd_raw = hwnd.0 as usize;

    st.tokio.spawn(async move {
        let reply =
            match cloud::verify_code_login(&region, &email, &code, tfa_key.as_deref()).await {
                Ok((access_token, uid)) => {
                    let devices = cloud::fetch_bound_devices(&region, &access_token)
                        .await
                        .unwrap_or_default();
                    let lan_report = discovery::discover_printers(None).await;
                    let imported = devices
                        .iter()
                        .map(|d| {
                            let mut pc = cloud::cloud_device_to_config(d);
                            if let Some(local) = lan_report
                                .printers
                                .iter()
                                .find(|lp| lp.serial.eq_ignore_ascii_case(&pc.serial))
                            {
                                pc.ip = local.ip.clone();
                            }
                            pc
                        })
                        .collect();
                    CloudAsyncReply::SignedIn {
                        region,
                        email,
                        uid,
                        token: access_token,
                        imported,
                    }
                }
                Err(e) => CloudAsyncReply::StatusMessage(e, true),
            };
        if let Ok(mut g) = slot.lock() {
            *g = Some(reply);
        }
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut core::ffi::c_void),
            WM_CLOUD_RESULT,
            WPARAM(0),
            LPARAM(0),
        );
    });
}

unsafe fn handle_save(hwnd: HWND, st: &mut SettingsState) {
    // Automatically commit any unsaved edits in the currently displayed printer fields!
    let serial = get_ctrl_text(hwnd, IDC_SERIAL).trim().to_string();
    if !serial.is_empty() {
        let name = get_ctrl_text(hwnd, IDC_NAME).trim().to_string();
        let ip = get_ctrl_text(hwnd, IDC_IP).trim().to_string();
        let access_code = get_ctrl_text(hwnd, IDC_ACCESS_CODE).trim().to_string();
        let camera_url = get_ctrl_text(hwnd, IDC_CAM_URL).trim().to_string();
        let model = PrinterModel::ALL
            .get(get_combo_sel(hwnd, IDC_MODEL))
            .cloned()
            .unwrap_or(PrinterModel::H2D);
        let conn = if get_combo_sel(hwnd, IDC_CONN) == 1 {
            ConnectionMode::Cloud
        } else {
            ConnectionMode::Lan
        };
        let camera_mode = CameraMode::ALL
            .get(get_combo_sel(hwnd, IDC_CAM_MODE))
            .cloned()
            .unwrap_or(CameraMode::Auto);

        if let Some(existing) = st
            .cfg
            .printers
            .iter_mut()
            .find(|p| p.serial.eq_ignore_ascii_case(&serial))
        {
            if !name.is_empty() {
                existing.name = name;
            }
            existing.model = model;
            existing.connection = conn;
            existing.ip = ip;
            existing.access_code = access_code;
            existing.camera_mode = camera_mode;
            existing.camera_url = camera_url;
        }
    }

    let lang_idx = get_combo_sel(hwnd, IDC_LANG);
    if let Some((code, _)) = st.languages.get(lang_idx) {
        st.cfg.language = code.clone();
    }

    let int_idx = get_combo_sel(hwnd, IDC_INTERVAL);
    if let Some((secs, _)) = SNAPSHOT_PRESETS.get(int_idx) {
        st.cfg.snapshot_interval_secs = *secs;
    }
    st.cfg.ffmpeg_path = get_ctrl_text(hwnd, IDC_FFMPEG).trim().to_string();
    st.cfg.camera_live = get_check(hwnd, IDC_CHK_CAM_LIVE);
    st.cfg.stay_on_top = get_check(hwnd, IDC_CHK_STAY_ON_TOP);
    st.cfg.compact_view = get_check(hwnd, IDC_CHK_COMPACT);
    st.cfg.notifications_enabled = get_check(hwnd, IDC_CHK_NOTIFY);
    st.cfg.smart_camera_pause = get_check(hwnd, IDC_CHK_SMART_CAM);
    st.cfg.demo_mode = get_check(hwnd, IDC_CHK_DEMO);

    let want_startup = get_check(hwnd, IDC_CHK_STARTUP);
    if let Err(e) = startup::set_auto_start(want_startup) {
        show_msg(hwnd, &format!("Startup registry error: {e}"), true);
    }

    if let Err(e) = st.cfg.save() {
        show_msg(hwnd, &format!("Failed to save config: {e}"), true);
        return;
    }

    (st.on_apply)(st.cfg.clone());
    let _ = DestroyWindow(hwnd);
}

unsafe fn populate_printer_list(hwnd: HWND, cfg: &AppConfig) {
    if let Ok(lb) = GetDlgItem(hwnd, IDC_PRINTER_LIST) {
        SendMessageW(lb, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for p in &cfg.printers {
            let mode = match p.connection {
                ConnectionMode::Lan => "LAN",
                ConnectionMode::Cloud => "Cloud",
            };
            let line = to_wide(&format!(
                "{} [{} • {}] ({})",
                p.name,
                p.model.display_name(),
                mode,
                p.serial
            ));
            SendMessageW(lb, LB_ADDSTRING, WPARAM(0), LPARAM(line.as_ptr() as isize));
        }
        if !cfg.printers.is_empty() {
            SendMessageW(lb, LB_SETCURSEL, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn load_printer_into_fields(hwnd: HWND, p: &PrinterConfig) {
    set_ctrl_text(hwnd, IDC_NAME, &p.name);
    set_ctrl_text(hwnd, IDC_IP, &p.ip);
    set_ctrl_text(hwnd, IDC_SERIAL, &p.serial);
    set_ctrl_text(hwnd, IDC_ACCESS_CODE, &p.access_code);
    set_ctrl_text(hwnd, IDC_CAM_URL, &p.camera_url);

    let model_idx = PrinterModel::ALL
        .iter()
        .position(|m| m == &p.model)
        .unwrap_or(0);
    set_combo_sel(hwnd, IDC_MODEL, model_idx);
    set_combo_sel(
        hwnd,
        IDC_CONN,
        if p.connection == ConnectionMode::Cloud { 1 } else { 0 },
    );
    let cam_idx = CameraMode::ALL
        .iter()
        .position(|c| c == &p.camera_mode)
        .unwrap_or(0);
    set_combo_sel(hwnd, IDC_CAM_MODE, cam_idx);
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn make_ctrl(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    class: &str,
    text: &str,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    let cls = to_wide(class);
    let txt = to_wide(text);
    let h = CreateWindowExW(
        ex_style,
        PCWSTR(cls.as_ptr()),
        PCWSTR(txt.as_ptr()),
        style,
        x,
        y,
        w,
        h,
        parent,
        windows::Win32::UI::WindowsAndMessaging::HMENU(id as isize as *mut core::ffi::c_void),
        hinst,
        None,
    )
    .unwrap_or_default();
    SendMessageW(h, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    h
}

unsafe fn make_group(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    make_ctrl(
        parent,
        hinst,
        font,
        "BUTTON",
        text,
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_GROUPBOX as u32),
        WINDOW_EX_STYLE(0),
        x,
        y,
        w,
        h,
        0,
    )
}

unsafe fn make_label(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    make_ctrl(
        parent,
        hinst,
        font,
        "STATIC",
        text,
        WS_CHILD | WS_VISIBLE,
        WINDOW_EX_STYLE(0),
        x,
        y,
        w,
        h,
        0,
    )
}

unsafe fn make_edit(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    password: bool,
) -> HWND {
    let mut style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
    if password {
        style |= WINDOW_STYLE(ES_PASSWORD as u32);
    }
    make_ctrl(parent, hinst, font, "EDIT", text, style, WS_EX_CLIENTEDGE, x, y, w, h, id)
}

unsafe fn make_combo(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    make_ctrl(
        parent,
        hinst,
        font,
        "COMBOBOX",
        "",
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        WINDOW_EX_STYLE(0),
        x,
        y,
        w,
        h,
        id,
    )
}

unsafe fn make_button(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    make_ctrl(
        parent,
        hinst,
        font,
        "BUTTON",
        text,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
        WINDOW_EX_STYLE(0),
        x,
        y,
        w,
        h,
        id,
    )
}

unsafe fn make_checkbox(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    make_ctrl(
        parent,
        hinst,
        font,
        "BUTTON",
        text,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        WINDOW_EX_STYLE(0),
        x,
        y,
        w,
        h,
        id,
    )
}

unsafe fn combo_add(cb: HWND, text: &str) {
    let w = to_wide(text);
    SendMessageW(cb, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
}

unsafe fn set_combo_sel(parent: HWND, id: i32, idx: usize) {
    if let Ok(cb) = GetDlgItem(parent, id) {
        SendMessageW(cb, CB_SETCURSEL, WPARAM(idx), LPARAM(0));
    }
}

unsafe fn get_combo_sel(parent: HWND, id: i32) -> usize {
    if let Ok(cb) = GetDlgItem(parent, id) {
        let sel = SendMessageW(cb, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        return sel.max(0) as usize;
    }
    0
}

unsafe fn set_check(chk: HWND, checked: bool) {
    let state = if checked { BST_CHECKED.0 } else { BST_UNCHECKED.0 };
    SendMessageW(chk, BM_SETCHECK, WPARAM(state as usize), LPARAM(0));
}

unsafe fn get_check(parent: HWND, id: i32) -> bool {
    if let Ok(chk) = GetDlgItem(parent, id) {
        return SendMessageW(chk, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as u32 == BST_CHECKED.0;
    }
    false
}

unsafe fn set_ctrl_text(parent: HWND, id: i32, text: &str) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        let w = to_wide(text);
        let _ = SetWindowTextW(ctrl, PCWSTR(w.as_ptr()));
    }
}

unsafe fn get_ctrl_text(parent: HWND, id: i32) -> String {
    let Ok(ctrl) = GetDlgItem(parent, id) else {
        return String::new();
    };
    let len = GetWindowTextLengthW(ctrl);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = GetWindowTextW(ctrl, &mut buf);
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn show_msg(parent: HWND, text: &str, is_err: bool) {
    let t = to_wide(text);
    let cap = to_wide("Bambu Status");
    let flags = MB_OK | if is_err { MB_ICONERROR } else { MB_ICONINFORMATION };
    let _ = MessageBoxW(parent, PCWSTR(t.as_ptr()), PCWSTR(cap.as_ptr()), flags);
}
