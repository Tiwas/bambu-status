use crate::telemetry::PrintState;
use std::f32::consts::PI;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

pub const WM_TRAY_CALLBACK: u32 = 0x8000 + 1;
const TRAY_UID: u32 = 1001;

pub struct TrayManager {
    hwnd: HWND,
    current_icon: Option<HICON>,
    added: bool,
}

impl TrayManager {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            current_icon: None,
            added: false,
        }
    }

    pub fn update(&mut self, state: &PrintState, progress_pct: u8, has_alert: bool, tooltip: &str) {
        let new_icon = create_status_icon(state, progress_pct, has_alert);
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_UID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = new_icon;
        write_wide_buf(&mut nid.szTip, tooltip);

        unsafe {
            let cmd = if self.added { NIM_MODIFY } else { NIM_ADD };
            if Shell_NotifyIconW(cmd, &nid).as_bool() {
                self.added = true;
            }
            if let Some(old) = self.current_icon.replace(new_icon) {
                let _ = DestroyIcon(old);
            }
        }
    }

    pub fn show_balloon(&self, title: &str, body: &str, is_warning: bool) {
        if !self.added {
            return;
        }
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_UID;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = if is_warning { NIIF_WARNING } else { NIIF_INFO };
        write_wide_buf(&mut nid.szInfoTitle, title);
        write_wide_buf(&mut nid.szInfo, body);

        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let mut nid = NOTIFYICONDATAW::default();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
        if let Some(icon) = self.current_icon.take() {
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        self.remove();
    }
}

fn write_wide_buf(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    for (slot, ch) in dst.iter_mut().take(max_len).zip(text.encode_utf16()) {
        *slot = ch;
    }
}

/// Renders a crisp 32x32 ARGB status ring tray icon directly into a Win32 HICON.
fn create_status_icon(state: &PrintState, progress_pct: u8, has_alert: bool) -> HICON {
    const SIZE: i32 = 32;
    let mut pixels = vec![0u32; (SIZE * SIZE) as usize];

    let accent = if has_alert {
        0xEF4444u32 // Red
    } else {
        match state {
            PrintState::Running => 0x00AE42, // Bambu Green
            PrintState::Prepare => 0xF59E0B, // Amber
            PrintState::Pause => 0xFB923C,   // Orange
            PrintState::Finish => 0x06B6D4,  // Cyan
            PrintState::Failed => 0xEF4444,  // Red
            PrintState::Idle => 0x22C55E,    // Soft green
            PrintState::Offline => 0x64748B, // Slate gray
        }
    };

    let track = 0x2C313A_u32;
    let bg = 0x14171C_u32;
    let glyph = 0xF1F5F9_u32;

    let ring_frac = match state {
        PrintState::Running | PrintState::Pause => (progress_pct as f32 / 100.0).clamp(0.05, 1.0),
        PrintState::Prepare => 0.35,
        PrintState::Finish | PrintState::Failed => 1.0,
        PrintState::Idle => 1.0,
        PrintState::Offline => 0.0,
    };

    let cx = 15.5f32;
    let cy = 15.5f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            let mut argb = 0u32;

            // Outer badge circle
            if dist <= 15.2 {
                let alpha_edge = ((15.2 - dist).clamp(0.0, 1.0) * 255.0) as u32;
                let mut col = bg;

                // Ring between radius 10.2 and 14.2
                if dist >= 10.2 && dist <= 14.3 {
                    // Angle starting at 12 o'clock, clockwise [0, 1)
                    let mut angle = dy.atan2(dx) + PI * 0.5;
                    if angle < 0.0 {
                        angle += 2.0 * PI;
                    }
                    let frac = angle / (2.0 * PI);
                    let in_arc = if *state == PrintState::Idle && !has_alert {
                        false
                    } else {
                        frac <= ring_frac
                    };
                    col = if in_arc { accent } else { track };
                }

                // Stylized printer nozzle / Bambu cube center glyph
                let ix = x - 16;
                let iy = y - 16;
                let in_nozzle_body = (-4..=3).contains(&ix) && (-6..=1).contains(&iy);
                let in_nozzle_tip = iy >= 2 && iy <= 5 && ix.abs() <= (5 - iy);
                let in_stripe = (-1..=0).contains(&ix) && (-4..=-1).contains(&iy);
                if in_nozzle_body || in_nozzle_tip {
                    col = if in_stripe {
                        accent
                    } else if *state == PrintState::Offline {
                        0x94A3B8
                    } else {
                        glyph
                    };
                }

                argb = (alpha_edge << 24) | col;
            }

            pixels[(y * SIZE + x) as usize] = argb;
        }
    }

    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = SIZE;
        bmi.bmiHeader.biHeight = -SIZE; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP = CreateDIBSection(
            HDC::default(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
        .unwrap_or_default();

        if !bits_ptr.is_null() {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr() as *const u8,
                bits_ptr as *mut u8,
                pixels.len() * 4,
            );
        }

        let mask_bmp: HBITMAP = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}
