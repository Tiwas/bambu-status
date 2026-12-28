use crate::config::ConnectionMode;
use crate::i18n::I18n;
use crate::telemetry::{AmsUnit, FilamentTray, PrintState, PrinterTelemetry};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

pub const FLYOUT_WIDTH_DIP: f32 = 432.0;
pub const FLYOUT_MAX_HEIGHT_DIP: f32 = 845.0;
pub const COMPACT_WIDTH_DIP: f32 = 348.0;
pub const COMPACT_HEIGHT_DIP: f32 = 176.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HitAction {
    SelectPrinter(usize),
    SelectSpool(u16),
    ToggleStayOnTop,
    ToggleCompact,
    ToggleCameraLive,
    InstallFfmpegPlugin,
    ShowLanVideoGuide,
    RefreshCamera,
    OpenSettings,
    HideWindow,
    OpenSnapshotImage,
}

#[derive(Clone, Debug)]
pub struct HitRegion {
    pub rect: D2D_RECT_F,
    pub action: HitAction,
}

pub struct FlyoutRenderer {
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    wic_factory: IWICImagingFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    // Text formats
    f_title: IDWriteTextFormat,
    f_section: IDWriteTextFormat,
    f_body_bold: IDWriteTextFormat,
    f_small: IDWriteTextFormat,
    f_small_bold: IDWriteTextFormat,
    f_big_num: IDWriteTextFormat,
    f_med_num: IDWriteTextFormat,
    // Cached camera bitmap
    cached_cam_len: usize,
    cached_cam_hash: u64,
    cached_cam_bmp: Option<ID2D1Bitmap>,
    // Interactive layout state
    pub hit_regions: Vec<HitRegion>,
    pub header_bottom_dip: f32,
    pub selected_spool: Option<u16>,
    pub scroll_y: f32,
    pub content_height: f32,
}

impl FlyoutRenderer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;

            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

            let wic_factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory failed: {e}"))?;

            let f_title = make_format(&dwrite_factory, 15.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let f_section = make_format(&dwrite_factory, 10.5, DWRITE_FONT_WEIGHT_BOLD)?;
            let f_body_bold = make_format(&dwrite_factory, 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let f_small = make_format(&dwrite_factory, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let f_small_bold = make_format(&dwrite_factory, 11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let f_big_num = make_format(&dwrite_factory, 24.0, DWRITE_FONT_WEIGHT_BOLD)?;
            let f_med_num = make_format(&dwrite_factory, 16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                wic_factory,
                rt: None,
                f_title,
                f_section,
                f_body_bold,
                f_small,
                f_small_bold,
                f_big_num,
                f_med_num,
                cached_cam_len: 0,
                cached_cam_hash: 0,
                cached_cam_bmp: None,
                hit_regions: Vec::new(),
                header_bottom_dip: 56.0,
                selected_spool: None,
                scroll_y: 0.0,
                content_height: 500.0,
            })
        }
    }

    /// Frees GPU render target & cached bitmap when hidden so idle footprint stays tiny.
    pub fn release_gpu_resources(&mut self) {
        self.cached_cam_bmp = None;
        self.cached_cam_len = 0;
        self.cached_cam_hash = 0;
        self.rt = None;
    }

    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<HitAction> {
        for r in &self.hit_regions {
            if x_dip >= r.rect.left
                && x_dip <= r.rect.right
                && y_dip >= r.rect.top
                && y_dip <= r.rect.bottom
            {
                return Some(r.action.clone());
            }
        }
        None
    }

    pub fn scroll_by(&mut self, delta_dip: f32, view_height_dip: f32) {
        let max_scroll = (self.content_height - view_height_dip).max(0.0);
        self.scroll_y = (self.scroll_y - delta_dip).clamp(0.0, max_scroll);
    }

    fn ensure_rt(&mut self, hwnd: HWND, dpi: f32) -> Result<ID2D1HwndRenderTarget, String> {
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w_px = (rc.right - rc.left).max(1) as u32;
            let h_px = (rc.bottom - rc.top).max(1) as u32;

            if let Some(ref rt) = self.rt {
                let sz = rt.GetPixelSize();
                if sz.width != w_px || sz.height != h_px {
                    let _ = rt.Resize(&D2D_SIZE_U {
                        width: w_px,
                        height: h_px,
                    });
                }
                rt.SetDpi(dpi, dpi);
                return Ok(rt.clone());
            }

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w_px,
                    height: h_px,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self
                .d2d_factory
                .CreateHwndRenderTarget(&rt_props, &hwnd_props)
                .map_err(|e| format!("CreateHwndRenderTarget failed: {e}"))?;
            self.rt = Some(rt.clone());
            Ok(rt)
        }
    }

    fn decode_camera_bitmap(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        bytes: &[u8],
    ) -> Option<ID2D1Bitmap> {
        if bytes.len() < 16 {
            self.cached_cam_bmp = None;
            self.cached_cam_len = 0;
            self.cached_cam_hash = 0;
            return None;
        }
        let hash = quick_hash(bytes);
        if self.cached_cam_len == bytes.len() && self.cached_cam_hash == hash {
            if self.cached_cam_bmp.is_some() {
                return self.cached_cam_bmp.clone();
            }
        }

        unsafe {
            let stream = self.wic_factory.CreateStream().ok()?;
            stream.InitializeFromMemory(bytes).ok()?;
            let decoder = self
                .wic_factory
                .CreateDecoderFromStream(
                    &stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let converter = self.wic_factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let bmp = rt.CreateBitmapFromWicBitmap(&converter, None).ok()?;
            self.cached_cam_len = bytes.len();
            self.cached_cam_hash = hash;
            self.cached_cam_bmp = Some(bmp.clone());
            Some(bmp)
        }
    }

    pub fn render(
        &mut self,
        hwnd: HWND,
        dpi: f32,
        printers: &[PrinterTelemetry],
        active_idx: usize,
        i18n: &I18n,
        stay_on_top: bool,
        compact_view: bool,
        camera_live: bool,
        snapshot_interval_secs: u64,
        hover_pt: Option<(f32, f32)>,
    ) {
        let Ok(rt) = self.ensure_rt(hwnd, dpi) else {
            return;
        };

        self.hit_regions.clear();
        let _ = &self.dwrite_factory;

        if compact_view {
            self.render_compact(&rt, printers, active_idx, i18n, stay_on_top, hover_pt);
            return;
        }

        let active = printers.get(active_idx).or_else(|| printers.first());
        let cam_bmp = active.and_then(|t| self.decode_camera_bitmap(&rt, &t.camera.jpeg_bytes));

        unsafe {
            let size = rt.GetSize();
            let w = size.width;
            let h = size.height;

            rt.BeginDraw();
            rt.Clear(Some(&rgb(0x111318)));

            let pad = 14.0f32;
            let inner_w = w - pad * 2.0;

            // --- Fixed Header Bar (not scrolled) ---
            let mut header_y = 12.0f32;

            // Multi-printer tabs if > 1 printer
            if printers.len() > 1 {
                let mut tx = pad;
                for (idx, p) in printers.iter().enumerate() {
                    let tab_w = ((inner_w - 6.0 * (printers.len() as f32 - 1.0))
                        / printers.len() as f32)
                        .clamp(72.0, 140.0);
                    let r = rect(tx, header_y, tx + tab_w, header_y + 24.0);
                    let is_sel = idx == active_idx;
                    let fill = if is_sel { rgb(0x1F2937) } else { rgb(0x181B22) };
                    fill_round_rect(&rt, r, 6.0, fill);
                    if is_sel {
                        stroke_round_rect(&rt, r, 6.0, rgb(0x00AE42), 1.2);
                    }
                    // Tiny state dot
                    fill_circle(
                        &rt,
                        tx + 10.0,
                        header_y + 12.0,
                        3.5,
                        state_color(&p.state, !p.hms_alerts.is_empty()),
                    );
                    draw_text(
                        &rt,
                        &self.f_small_bold,
                        &p.name,
                        rect(tx + 18.0, header_y, tx + tab_w - 6.0, header_y + 24.0),
                        if is_sel { rgb(0xF8FAFC) } else { rgb(0x94A3B8) },
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: r,
                        action: HitAction::SelectPrinter(idx),
                    });
                    tx += tab_w + 6.0;
                }
                header_y += 30.0;
            }

            // Header title + action buttons (Compact, Pin, Refresh, Settings, and Close when pinned)
            let btn_h = 24.0f32;
            let mut right_cursor = w - pad;

            if stay_on_top {
                let close_r = rect(right_cursor - 22.0, header_y, right_cursor, header_y + btn_h);
                draw_button(&rt, &self.f_small_bold, close_r, "×", hover_pt, false);
                self.hit_regions.push(HitRegion {
                    rect: close_r,
                    action: HitAction::HideWindow,
                });
                right_cursor = close_r.left - 4.0;
            }

            let settings_r = rect(right_cursor - 60.0, header_y, right_cursor, header_y + btn_h);
            right_cursor = settings_r.left - 4.0;

            let refresh_r = rect(right_cursor - 54.0, header_y, right_cursor, header_y + btn_h);
            right_cursor = refresh_r.left - 4.0;

            let pin_label = if stay_on_top {
                i18n.t("label.pinned")
            } else {
                i18n.t("label.pin")
            };
            let pin_w = if stay_on_top { 48.0 } else { 36.0 };
            let pin_r = rect(right_cursor - pin_w, header_y, right_cursor, header_y + btn_h);
            right_cursor = pin_r.left - 4.0;

            let cmp_r = rect(right_cursor - 54.0, header_y, right_cursor, header_y + btn_h);

            draw_button(
                &rt,
                &self.f_small_bold,
                cmp_r,
                i18n.t("label.compact"),
                hover_pt,
                false,
            );
            draw_button(&rt, &self.f_small_bold, pin_r, pin_label, hover_pt, stay_on_top);
            draw_button(
                &rt,
                &self.f_small_bold,
                refresh_r,
                i18n.t("label.refresh"),
                hover_pt,
                false,
            );
            draw_button(
                &rt,
                &self.f_small_bold,
                settings_r,
                i18n.t("label.settings"),
                hover_pt,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: cmp_r,
                action: HitAction::ToggleCompact,
            });
            self.hit_regions.push(HitRegion {
                rect: pin_r,
                action: HitAction::ToggleStayOnTop,
            });
            self.hit_regions.push(HitRegion {
                rect: refresh_r,
                action: HitAction::RefreshCamera,
            });
            self.hit_regions.push(HitRegion {
                rect: settings_r,
                action: HitAction::OpenSettings,
            });

            if let Some(t) = active {
                // Printer name (also serves as drag handle when pinned)
                let title_right = cmp_r.left - 8.0;
                draw_text(
                    &rt,
                    &self.f_title,
                    &t.name,
                    rect(pad, header_y - 2.0, title_right, header_y + 20.0),
                    rgb(0xF8FAFC),
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );

                // Sub-row: single combined model • connection badge + last update time
                let badge_y = header_y + 22.0;
                let conn_text = if t.is_demo {
                    i18n.t("conn.demo")
                } else {
                    match t.connection_mode {
                        ConnectionMode::Lan => i18n.t("conn.lan"),
                        ConnectionMode::Cloud => i18n.t("conn.cloud"),
                    }
                };
                let combined_label = format!("{} • {}", t.model.display_name(), conn_text);
                let combined_pill = rect(pad, badge_y, pad + 108.0, badge_y + 17.0);
                fill_round_rect(
                    &rt,
                    combined_pill,
                    4.0,
                    if t.is_demo { rgb(0x3B2F12) } else { rgb(0x162921) },
                );
                draw_text(
                    &rt,
                    &self.f_small_bold,
                    &combined_label,
                    combined_pill,
                    if t.is_demo { rgb(0xFBBF24) } else { rgb(0x86EFAC) },
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );

                let upd_txt = if let Some(ts) = t.last_update {
                    format!("{}: {}", i18n.t("label.updated"), ts.format("%H:%M:%S"))
                } else {
                    i18n.t("status.connecting").to_string()
                };
                draw_text(
                    &rt,
                    &self.f_small,
                    &upd_txt,
                    rect(combined_pill.right + 8.0, badge_y, w - pad, badge_y + 17.0),
                    rgb(0x94A3B8),
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );

                let scroll_top = badge_y + 24.0;
                self.header_bottom_dip = scroll_top;
                // Divider line under header
                draw_line(
                    &rt,
                    pad,
                    scroll_top - 4.0,
                    w - pad,
                    scroll_top - 4.0,
                    rgb(0x232732),
                    1.0,
                );

                // Push clip for scrollable content area
                let clip_r = rect(0.0, scroll_top, w, h - 4.0);
                rt.PushAxisAlignedClip(&clip_r, windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let mut y = scroll_top + 4.0 - self.scroll_y;

                // 0. Connection error / Demo hint banner
                if let Some(ref err) = t.connection_error {
                    let r = rect(pad, y, w - pad, y + 32.0);
                    fill_round_rect(&rt, r, 8.0, rgb(0x2E1A1E));
                    stroke_round_rect(&rt, r, 8.0, rgb(0xEF4444), 1.0);
                    draw_text(
                        &rt,
                        &self.f_small,
                        err,
                        rect(r.left + 10.0, r.top, r.right - 10.0, r.bottom),
                        rgb(0xFCA5A5),
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        false,
                    );
                    y += 40.0;
                } else if t.is_demo {
                    let r = rect(pad, y, w - pad, y + 28.0);
                    fill_round_rect(&rt, r, 8.0, rgb(0x262115));
                    stroke_round_rect(&rt, r, 8.0, rgb(0xB45309), 0.9);
                    draw_text(
                        &rt,
                        &self.f_small,
                        i18n.t("label.configure_hint"),
                        rect(r.left + 10.0, r.top, r.right - 10.0, r.bottom),
                        rgb(0xFDE68A),
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        false,
                    );
                    y += 36.0;
                }

                // 1. PRINT PROGRESS CARD
                y = self.draw_progress_card(&rt, t, i18n, pad, y, inner_w);

                // 2. HMS ALERTS (only if active)
                if !t.hms_alerts.is_empty() || t.print_error != 0 {
                    y = self.draw_hms_card(&rt, t, i18n, pad, y, inner_w);
                }

                // 3. TEMPERATURES CARD (Single or Dual-Nozzle H2D/X2D + Bed + Chamber)
                y = self.draw_temperatures_card(&rt, t, i18n, pad, y, inner_w);

                // 4. FANS & TELEMETRY CARD
                y = self.draw_fans_card(&rt, t, i18n, pad, y, inner_w);

                // 5. AMS & FILAMENTS SECTION
                y = self.draw_filaments_section(&rt, t, i18n, pad, y, inner_w, scroll_top);

                // 6. CAMERA SNAPSHOT / LIVE SECTION
                y = self.draw_camera_section(
                    &rt,
                    t,
                    i18n,
                    cam_bmp.as_ref(),
                    camera_live,
                    snapshot_interval_secs,
                    pad,
                    y,
                    inner_w,
                    scroll_top,
                    hover_pt,
                );

                rt.PopAxisAlignedClip();

                self.content_height = (y + self.scroll_y) + 12.0;
                let max_scroll = (self.content_height - h).max(0.0);
                if self.scroll_y > max_scroll {
                    self.scroll_y = max_scroll;
                }

                // Subtle scrollbar indicator if overflowing
                if max_scroll > 2.0 {
                    let track_h = (h - scroll_top - 10.0).max(20.0);
                    let thumb_h = ((h / self.content_height) * track_h).clamp(24.0, track_h);
                    let thumb_y = scroll_top + (self.scroll_y / max_scroll) * (track_h - thumb_h);
                    fill_round_rect(
                        &rt,
                        rect(w - 5.0, thumb_y, w - 2.0, thumb_y + thumb_h),
                        2.0,
                        rgb(0x475569),
                    );
                }
            }

            // Crisp outer 1px border
            stroke_round_rect(&rt, rect(0.5, 0.5, w - 0.5, h - 0.5), 10.0, rgb(0x282D38), 1.0);

            if rt.EndDraw(None, None).is_err() {
                self.release_gpu_resources();
            }
        }
    }

    fn render_compact(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        printers: &[PrinterTelemetry],
        active_idx: usize,
        i18n: &I18n,
        stay_on_top: bool,
        hover_pt: Option<(f32, f32)>,
    ) {
        let active = printers.get(active_idx).or_else(|| printers.first());

        unsafe {
            let size = rt.GetSize();
            let w = size.width;
            let h = size.height;

            rt.BeginDraw();
            rt.Clear(Some(&rgb(0x111318)));

            let pad = 11.0f32;
            let mut y = 9.0f32;

            // Multi-printer tabs if > 1 printer
            if printers.len() > 1 {
                let inner_w = w - pad * 2.0;
                let mut tx = pad;
                for (idx, p) in printers.iter().enumerate() {
                    let tab_w = ((inner_w - 5.0 * (printers.len() as f32 - 1.0))
                        / printers.len() as f32)
                        .clamp(64.0, 120.0);
                    let r = rect(tx, y, tx + tab_w, y + 20.0);
                    let is_sel = idx == active_idx;
                    fill_round_rect(rt, r, 5.0, if is_sel { rgb(0x1F2937) } else { rgb(0x181B22) });
                    if is_sel {
                        stroke_round_rect(rt, r, 5.0, rgb(0x00AE42), 1.1);
                    }
                    fill_circle(
                        rt,
                        tx + 9.0,
                        y + 10.0,
                        3.0,
                        state_color(&p.state, !p.hms_alerts.is_empty()),
                    );
                    draw_text(
                        rt,
                        &self.f_small_bold,
                        &p.name,
                        rect(tx + 16.0, y, tx + tab_w - 4.0, y + 20.0),
                        if is_sel { rgb(0xF8FAFC) } else { rgb(0x94A3B8) },
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: r,
                        action: HitAction::SelectPrinter(idx),
                    });
                    tx += tab_w + 5.0;
                }
                y += 24.0;
            }

            // Compact header: [Status dot + Name] ... [Full] [Pin] [×]
            let btn_h = 22.0f32;
            let mut right_cursor = w - pad;

            if stay_on_top {
                let close_r = rect(right_cursor - 22.0, y, right_cursor, y + btn_h);
                draw_button(rt, &self.f_small_bold, close_r, "×", hover_pt, false);
                self.hit_regions.push(HitRegion {
                    rect: close_r,
                    action: HitAction::HideWindow,
                });
                right_cursor = close_r.left - 4.0;
            }

            let pin_label = if stay_on_top {
                i18n.t("label.pinned")
            } else {
                i18n.t("label.pin")
            };
            let pin_w = if stay_on_top { 48.0 } else { 36.0 };
            let pin_r = rect(right_cursor - pin_w, y, right_cursor, y + btn_h);
            right_cursor = pin_r.left - 4.0;

            let full_r = rect(right_cursor - 42.0, y, right_cursor, y + btn_h);

            draw_button(rt, &self.f_small_bold, full_r, i18n.t("label.full"), hover_pt, false);
            draw_button(rt, &self.f_small_bold, pin_r, pin_label, hover_pt, stay_on_top);
            self.hit_regions.push(HitRegion {
                rect: full_r,
                action: HitAction::ToggleCompact,
            });
            self.hit_regions.push(HitRegion {
                rect: pin_r,
                action: HitAction::ToggleStayOnTop,
            });

            self.header_bottom_dip = y + btn_h + 4.0;

            if let Some(t) = active {
                let accent = state_color(&t.state, !t.hms_alerts.is_empty());
                fill_circle(rt, pad + 5.0, y + 11.0, 4.0, accent);
                draw_text(
                    rt,
                    &self.f_body_bold,
                    &t.name,
                    rect(pad + 14.0, y, full_r.left - 6.0, y + btn_h),
                    rgb(0xF8FAFC),
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );

                y += 28.0;

                // Row 1: Job name + Big %
                let job = t.display_job_name(i18n);
                draw_text(
                    rt,
                    &self.f_small_bold,
                    &job,
                    rect(pad, y, w - pad - 56.0, y + 18.0),
                    rgb(0xE2E8F0),
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
                draw_text(
                    rt,
                    &self.f_med_num,
                    &format!("{}%", t.progress_pct),
                    rect(w - pad - 58.0, y - 3.0, w - pad, y + 20.0),
                    rgb(0xF8FAFC),
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
                y += 21.0;

                // Slim progress bar
                let bar = rect(pad, y, w - pad, y + 6.0);
                fill_round_rect(rt, bar, 3.0, rgb(0x252B36));
                let fw = (bar.right - bar.left) * (t.progress_pct as f32 / 100.0);
                if fw > 1.5 {
                    fill_round_rect(rt, rect(bar.left, bar.top, bar.left + fw, bar.bottom), 3.0, accent);
                }
                y += 10.0;

                // Row 2: Compact telemetry stats (Layer • Remaining (ETA) • Speed)
                let layer = if t.total_layers > 0 {
                    format!("{} {}/{}", i18n.t("label.layer"), t.layer_num, t.total_layers)
                } else {
                    i18n.t(t.state.i18n_key()).to_string()
                };
                let stats = format!(
                    "{layer}  •  {} ({})  •  {}%",
                    t.format_remaining(),
                    t.format_eta(),
                    t.speed_mag
                );
                draw_text(
                    rt,
                    &self.f_small,
                    &stats,
                    rect(pad, y, w - pad, y + 16.0),
                    rgb(0x94A3B8),
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
                y += 21.0;

                // Row 3: Compact Temperatures + Part Fan card
                let temp_card = rect(pad, y, w - pad, y + 30.0);
                fill_round_rect(rt, temp_card, 7.0, rgb(0x181C24));
                stroke_round_rect(rt, temp_card, 7.0, rgb(0x252B36), 1.0);

                let noz_str = if t.nozzles.len() >= 2 {
                    format!(
                        "L:{:.0}° R:{:.0}°",
                        t.nozzles[0].temp.current, t.nozzles[1].temp.current
                    )
                } else {
                    format!("N:{:.0}°", t.nozzle.current)
                };
                let mut temp_parts = vec![noz_str, format!("B:{:.0}°", t.bed.current)];
                if t.has_chamber_sensor || t.chamber.current > 0.5 {
                    temp_parts.push(format!("C:{:.0}°", t.chamber.current));
                }
                temp_parts.push(format!("Fan:{}%", t.part_fan_pct));
                draw_text(
                    rt,
                    &self.f_small_bold,
                    &temp_parts.join("   "),
                    rect(temp_card.left + 8.0, temp_card.top, temp_card.right - 8.0, temp_card.bottom),
                    rgb(0xE2E8F0),
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
                y += 36.0;

                // Row 4: Compact AMS color swatches strip (all loaded spools + active highlight)
                let mut sx = pad + 10.0;
                let sy = y + 11.0;
                let mut active_mat = String::new();
                for unit in &t.ams_units {
                    for tray in &unit.trays {
                        if tray.is_empty() {
                            continue;
                        }
                        if sx > w - pad - 86.0 {
                            break;
                        }
                        let global_slot = (unit.id as u16) * 4 + (tray.id as u16);
                        let is_act = t.active_tray == Some(global_slot);
                        if is_act {
                            fill_circle(rt, sx, sy, 10.5, rgb(0x00AE42));
                            active_mat = tray.material.clone();
                        }
                        draw_spool_swatch(rt, sx, sy, 8.0, tray);
                        sx += 22.0;
                    }
                }
                for ext in &t.external_spools {
                    if !ext.is_empty_external() && sx <= w - pad - 86.0 {
                        if t.active_tray == Some(ext.id as u16) {
                            fill_circle(rt, sx, sy, 10.5, rgb(0x00AE42));
                            active_mat = format!("Aux {}", ext.material);
                        }
                        draw_spool_swatch(rt, sx, sy, 8.0, ext);
                        sx += 22.0;
                    }
                }

                let right_meta = if !t.hms_alerts.is_empty() {
                    format!("HMS ({})", t.hms_alerts.len())
                } else if !active_mat.is_empty() {
                    format!("● {active_mat}")
                } else {
                    t.stage_label(i18n).to_string()
                };
                draw_text(
                    rt,
                    &self.f_small_bold,
                    &right_meta,
                    rect(w - pad - 108.0, y, w - pad, y + 22.0),
                    if !t.hms_alerts.is_empty() {
                        rgb(0xF87171)
                    } else {
                        rgb(0x4ADE80)
                    },
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
            }

            stroke_round_rect(&rt, rect(0.5, 0.5, w - 0.5, h - 0.5), 10.0, rgb(0x282D38), 1.0);

            if rt.EndDraw(None, None).is_err() {
                self.release_gpu_resources();
            }
        }
    }

    unsafe fn draw_progress_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let card_h = 114.0f32;
        let card = rect(x, y, x + w, y + card_h);
        fill_round_rect(rt, card, 10.0, rgb(0x181C24));
        stroke_round_rect(rt, card, 10.0, rgb(0x252B36), 1.0);

        let accent = state_color(&t.state, !t.hms_alerts.is_empty());

        // Status pill
        let state_txt = i18n.t(t.state.i18n_key());
        let pill_r = rect(x + 12.0, y + 10.0, x + 98.0, y + 30.0);
        fill_round_rect(rt, pill_r, 6.0, with_alpha(accent, 0.18));
        fill_circle(rt, pill_r.left + 10.0, pill_r.top + 10.0, 3.5, accent);
        draw_text(
            rt,
            &self.f_small_bold,
            state_txt,
            rect(pill_r.left + 18.0, pill_r.top, pill_r.right - 4.0, pill_r.bottom),
            accent,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Current print stage
        draw_text(
            rt,
            &self.f_small,
            t.stage_label(i18n),
            rect(pill_r.right + 8.0, y + 10.0, x + w - 72.0, y + 30.0),
            rgb(0x94A3B8),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Big percentage on right
        let pct_str = format!("{}%", t.progress_pct);
        draw_text(
            rt,
            &self.f_big_num,
            &pct_str,
            rect(x + w - 82.0, y + 6.0, x + w - 12.0, y + 38.0),
            rgb(0xF8FAFC),
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Job name
        let job = t.display_job_name(i18n);
        draw_text(
            rt,
            &self.f_body_bold,
            &job,
            rect(x + 12.0, y + 34.0, x + w - 12.0, y + 52.0),
            rgb(0xE2E8F0),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Sleek Progress Bar
        let bar_r = rect(x + 12.0, y + 57.0, x + w - 12.0, y + 65.0);
        fill_round_rect(rt, bar_r, 4.0, rgb(0x252B36));
        let fill_w = ((bar_r.right - bar_r.left) * (t.progress_pct as f32 / 100.0)).max(0.0);
        if fill_w > 2.0 {
            fill_round_rect(
                rt,
                rect(bar_r.left, bar_r.top, bar_r.left + fill_w, bar_r.bottom),
                4.0,
                accent,
            );
        }

        // 4 compact metric columns: Layer | Remaining | ETA | Speed
        let col_y = y + 72.0;
        let col_w = (w - 24.0) / 4.0;
        let layer_val = if t.total_layers > 0 {
            format!("{} / {}", t.layer_num, t.total_layers)
        } else {
            "--".to_string()
        };
        let speed_val = format!("{} {}%", t.speed_label(i18n), t.speed_mag);
        let cols = [
            (i18n.t("label.layer"), layer_val),
            (i18n.t("label.remaining"), t.format_remaining()),
            (i18n.t("label.eta"), t.format_eta()),
            (i18n.t("label.speed"), speed_val),
        ];

        for (i, (lbl, val)) in cols.iter().enumerate() {
            let cx = x + 12.0 + col_w * i as f32;
            draw_text(
                rt,
                &self.f_small,
                lbl,
                rect(cx, col_y, cx + col_w - 4.0, col_y + 15.0),
                rgb(0x94A3B8),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            draw_text(
                rt,
                &self.f_small_bold,
                val,
                rect(cx, col_y + 16.0, cx + col_w - 4.0, col_y + 34.0),
                rgb(0xF1F5F9),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
        }

        y + card_h + 10.0
    }

    unsafe fn draw_hms_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let count = t.hms_alerts.len().min(3).max(1);
        let card_h = 26.0 + count as f32 * 18.0 + 8.0;
        let r = rect(x, y, x + w, y + card_h);
        fill_round_rect(rt, r, 10.0, rgb(0x2A161A));
        stroke_round_rect(rt, r, 10.0, rgb(0xEF4444), 1.0);

        draw_text(
            rt,
            &self.f_section,
            i18n.t("section.alerts"),
            rect(x + 12.0, y + 6.0, x + w - 12.0, y + 22.0),
            rgb(0xF87171),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        let mut ay = y + 24.0;
        if t.hms_alerts.is_empty() && t.print_error != 0 {
            draw_text(
                rt,
                &self.f_small_bold,
                &format!("Print Error: 0x{:08X}", t.print_error),
                rect(x + 12.0, ay, x + w - 12.0, ay + 18.0),
                rgb(0xFECACA),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
        } else {
            for alert in t.hms_alerts.iter().take(3) {
                let col = if alert.severity <= 2 {
                    rgb(0xFECACA)
                } else {
                    rgb(0xFDE68A)
                };
                draw_text(
                    rt,
                    &self.f_small_bold,
                    &format!("• {}", alert.code),
                    rect(x + 12.0, ay, x + w - 12.0, ay + 18.0),
                    col,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
                ay += 18.0;
            }
        }

        y + card_h + 10.0
    }

    unsafe fn draw_temperatures_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        draw_text(
            rt,
            &self.f_section,
            i18n.t("section.temperatures"),
            rect(x + 2.0, y, x + w, y + 16.0),
            rgb(0x64748B),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );
        let top = y + 18.0;

        // Build temperature tiles dynamically: dual-nozzle (H2D/X2D) gets 4 tiles, single-nozzle gets 2 or 3 tiles
        let mut tiles: Vec<(String, f32, f32, D2D1_COLOR_F, bool)> = Vec::new();
        if t.nozzles.len() >= 2 {
            tiles.push((
                i18n.t("label.nozzle_left").to_string(),
                t.nozzles[0].temp.current,
                t.nozzles[0].temp.target,
                rgb(0xFB923C),
                t.nozzles[0].active,
            ));
            tiles.push((
                i18n.t("label.nozzle_right").to_string(),
                t.nozzles[1].temp.current,
                t.nozzles[1].temp.target,
                rgb(0xF97316),
                t.nozzles[1].active,
            ));
        } else {
            tiles.push((
                i18n.t("label.nozzle").to_string(),
                t.nozzle.current,
                t.nozzle.target,
                rgb(0xFB923C),
                false,
            ));
        }
        tiles.push((
            i18n.t("label.bed").to_string(),
            t.bed.current,
            t.bed.target,
            rgb(0x38BDF8),
            false,
        ));
        if t.has_chamber_sensor || t.chamber.current > 0.5 {
            tiles.push((
                i18n.t("label.chamber").to_string(),
                t.chamber.current,
                t.chamber.target,
                rgb(0xA78BFA),
                false,
            ));
        }

        let gap = 8.0f32;
        let tile_w = (w - gap * (tiles.len() as f32 - 1.0)) / tiles.len() as f32;
        let tile_h = 56.0f32;

        for (i, (label, cur, tar, accent, is_active)) in tiles.iter().enumerate() {
            let tx = x + (tile_w + gap) * i as f32;
            let tr = rect(tx, top, tx + tile_w, top + tile_h);
            fill_round_rect(rt, tr, 9.0, rgb(0x181C24));
            stroke_round_rect(
                rt,
                tr,
                9.0,
                if *is_active { rgb(0x00AE42) } else { rgb(0x252B36) },
                if *is_active { 1.3 } else { 1.0 },
            );

            // Top accent strip
            fill_round_rect(rt, rect(tx + 8.0, top + 6.0, tx + 24.0, top + 8.5), 1.5, *accent);
            if *is_active {
                fill_circle(rt, tx + tile_w - 10.0, top + 10.0, 3.2, rgb(0x00AE42));
            }

            draw_text(
                rt,
                &self.f_small,
                label,
                rect(tx + 8.0, top + 11.0, tx + tile_w - 6.0, top + 25.0),
                rgb(0x94A3B8),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );

            let main_txt = format!("{cur:.0}°C");
            draw_text(
                rt,
                &self.f_med_num,
                &main_txt,
                rect(tx + 8.0, top + 26.0, tx + tile_w - 6.0, top + 46.0),
                rgb(0xF8FAFC),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );

            if *tar > 0.5 {
                let tar_txt = format!("/{tar:.0}°");
                draw_text(
                    rt,
                    &self.f_small,
                    &tar_txt,
                    rect(tx + 8.0, top + 30.0, tx + tile_w - 8.0, top + 46.0),
                    rgb(0x94A3B8),
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
            }
        }

        top + tile_h + 10.0
    }

    unsafe fn draw_fans_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        draw_text(
            rt,
            &self.f_section,
            i18n.t("section.fans_info"),
            rect(x + 2.0, y, x + w, y + 16.0),
            rgb(0x64748B),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );
        let top = y + 18.0;
        let card_h = 68.0f32;
        let card = rect(x, top, x + w, top + card_h);
        fill_round_rect(rt, card, 10.0, rgb(0x181C24));
        stroke_round_rect(rt, card, 10.0, rgb(0x252B36), 1.0);

        // Row 1: 4 Fans with tiny bar
        let fans = [
            (i18n.t("label.part_fan"), t.part_fan_pct),
            (i18n.t("label.aux_fan"), t.aux_fan_pct),
            (i18n.t("label.chamber_fan"), t.chamber_fan_pct),
            (i18n.t("label.heatbreak_fan"), t.heatbreak_fan_pct),
        ];
        let col_w = (w - 24.0) / 4.0;
        for (i, (lbl, pct)) in fans.iter().enumerate() {
            let fx = x + 12.0 + col_w * i as f32;
            draw_text(
                rt,
                &self.f_small,
                lbl,
                rect(fx, top + 8.0, fx + col_w - 4.0, top + 22.0),
                rgb(0x94A3B8),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            draw_text(
                rt,
                &self.f_small_bold,
                &format!("{pct}%"),
                rect(fx, top + 8.0, fx + col_w - 8.0, top + 22.0),
                rgb(0xE2E8F0),
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            let bar = rect(fx, top + 26.0, fx + col_w - 8.0, top + 30.0);
            fill_round_rect(rt, bar, 2.0, rgb(0x262C38));
            let fw = (bar.right - bar.left) * (*pct as f32 / 100.0);
            if fw > 1.0 {
                fill_round_rect(
                    rt,
                    rect(bar.left, bar.top, bar.left + fw, bar.bottom),
                    2.0,
                    rgb(0x38BDF8),
                );
            }
        }

        draw_line(rt, x + 12.0, top + 39.0, x + w - 12.0, top + 39.0, rgb(0x232732), 1.0);

        // Row 2: Telemetry strip (Wi-Fi, Chamber Light, Hotend, SD/AI/Timelapse)
        let mut items: Vec<String> = Vec::new();
        if !t.wifi_signal.is_empty() {
            items.push(format!("{}: {}", i18n.t("label.wifi"), t.wifi_signal));
        }
        if let Some(on) = t.chamber_light_on {
            items.push(format!(
                "{}: {}",
                i18n.t("label.light"),
                if on {
                    i18n.t("label.light_on")
                } else {
                    i18n.t("label.light_off")
                }
            ));
        }
        if !t.nozzle_diameter.is_empty() {
            let short_ty = if t.nozzle_type.contains("hardened") {
                "HS"
            } else if t.nozzle_type.contains("stainless") {
                "SS"
            } else {
                ""
            };
            items.push(format!("{}mm {}", t.nozzle_diameter, short_ty).trim().to_string());
        }
        if t.sdcard_present == Some(true) {
            items.push("SD".to_string());
        }
        if t.spaghetti_detector == Some(true) {
            items.push("AI".to_string());
        }
        if t.timelapse_enabled == Some(true) {
            items.push("TL".to_string());
        }
        let strip = if items.is_empty() {
            "--".to_string()
        } else {
            items.join("  •  ")
        };
        draw_text(
            rt,
            &self.f_small,
            &strip,
            rect(x + 12.0, top + 44.0, x + w - 12.0, top + 62.0),
            rgb(0x94A3B8),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        top + card_h + 10.0
    }

    unsafe fn draw_filaments_section(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
        scroll_top: f32,
    ) -> f32 {
        if t.ams_units.is_empty()
            && t.external_spools.iter().all(|e| e.is_empty_external())
        {
            return y;
        }

        draw_text(
            rt,
            &self.f_section,
            i18n.t("section.filaments"),
            rect(x + 2.0, y, x + w, y + 16.0),
            rgb(0x64748B),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );
        let mut cy = y + 18.0;

        let mut selected_detail: Option<(String, &FilamentTray)> = None;

        for unit in &t.ams_units {
            cy = self.draw_ams_unit(rt, unit, t.active_tray, i18n, x, cy, w, scroll_top);
            for tray in &unit.trays {
                let gid = (unit.id as u16) * 4 + (tray.id as u16);
                if self.selected_spool == Some(gid) && !tray.is_empty() {
                    let slot_code = format!("{}{}", (b'A' + (unit.id % 26)) as char, tray.id + 1);
                    selected_detail = Some((format!("AMS {} • {}", unit.id + 1, slot_code), tray));
                }
            }
        }

        let non_empty_ext: Vec<&FilamentTray> = t
            .external_spools
            .iter()
            .filter(|e| !e.is_empty_external())
            .collect();
        if non_empty_ext.is_empty() && !t.external_spools.is_empty() {
            let row_h = 34.0f32;
            let r = rect(x, cy, x + w, cy + row_h);
            fill_round_rect(rt, r, 8.0, rgb(0x14171F));
            stroke_round_rect(rt, r, 8.0, rgb(0x232834), 1.0);
            draw_empty_spool_icon(rt, x + 20.0, cy + row_h * 0.5, 9.5);
            let txt = format!("{}: {}", i18n.t("label.ext_spool"), i18n.t("label.empty"));
            draw_text(
                rt,
                &self.f_small,
                &txt,
                rect(x + 38.0, cy, x + w - 12.0, cy + row_h),
                rgb(0x64748B),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            cy += row_h + 8.0;
        }
        for (idx, ext) in non_empty_ext.iter().enumerate() {
            let gid = ext.id as u16;
            let is_active = t.active_tray == Some(gid);
            let is_selected = self.selected_spool == Some(gid);
            let row_h = 46.0f32;
            let r = rect(x, cy, x + w, cy + row_h);

            fill_round_rect(
                rt,
                r,
                8.0,
                if is_selected {
                    rgb(0x1E2634)
                } else if is_active {
                    rgb(0x162920)
                } else {
                    rgb(0x181C24)
                },
            );
            stroke_round_rect(
                rt,
                r,
                8.0,
                if is_selected {
                    rgb(0x38BDF8)
                } else if is_active {
                    rgb(0x00AE42)
                } else {
                    rgb(0x252B36)
                },
                if is_selected || is_active { 1.3 } else { 1.0 },
            );

            draw_spool_swatch(rt, x + 20.0, cy + row_h * 0.5, 11.0, ext);

            let slot_label = if non_empty_ext.len() > 1 {
                format!("{} #{}", i18n.t("label.ext_spool"), idx + 1)
            } else {
                i18n.t("label.ext_spool").to_string()
            };
            let profile = ext.display_profile();
            let color_name = ext.display_color_name();
            let line1 = if !color_name.is_empty() {
                format!("{slot_label}: {profile} • {color_name}")
            } else {
                format!("{slot_label}: {profile}")
            };

            let mut sub_parts = Vec::new();
            if let (Some(mn), Some(mx)) = (ext.temp_min, ext.temp_max) {
                sub_parts.push(format!("{mn}–{mx}°C"));
            }
            if let Some(bt) = ext.bed_temp {
                sub_parts.push(format!("Bed {bt}°C"));
            }
            if let Some(d) = ext.diameter_mm {
                sub_parts.push(format!("{d:.2}mm"));
            }
            if let Some(k) = ext.k_factor {
                sub_parts.push(format!("K:{k:.3}"));
            }
            let line2 = sub_parts.join("  •  ");

            draw_text(
                rt,
                &self.f_small_bold,
                &line1,
                rect(x + 38.0, cy + 5.0, x + w - 62.0, cy + 23.0),
                rgb(0xF1F5F9),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            draw_text(
                rt,
                &self.f_small,
                &line2,
                rect(x + 38.0, cy + 23.0, x + w - 62.0, cy + 41.0),
                rgb(0x94A3B8),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );

            if is_active {
                draw_text(
                    rt,
                    &self.f_small_bold,
                    i18n.t("label.active"),
                    rect(x + w - 60.0, cy, x + w - 10.0, cy + row_h),
                    rgb(0x4ADE80),
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
            }

            if r.bottom > scroll_top {
                self.hit_regions.push(HitRegion {
                    rect: rect(r.left, r.top.max(scroll_top), r.right, r.bottom),
                    action: HitAction::SelectSpool(gid),
                });
            }

            if is_selected {
                selected_detail = Some((slot_label, ext));
            }
            cy += row_h + 8.0;
        }

        // Inline Spool Inspector card when user clicks any AMS or Aux spool!
        if let Some((title, tray)) = selected_detail {
            cy = self.draw_spool_detail_card(rt, &title, tray, x, cy, w);
        }

        cy + 2.0
    }

    unsafe fn draw_spool_detail_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        title: &str,
        tray: &FilamentTray,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let card_h = 68.0f32;
        let card = rect(x, y, x + w, y + card_h);
        fill_round_rect(rt, card, 9.0, rgb(0x161D29));
        stroke_round_rect(rt, card, 9.0, rgb(0x38BDF8), 1.0);

        draw_spool_swatch(rt, x + 22.0, y + 24.0, 12.0, tray);

        let profile = tray.display_profile();
        let cname = tray.display_color_name();
        let hex_str = tray
            .color_rgb
            .map(|c| format!("#{c:06X}"))
            .unwrap_or_default();
        let header = format!("{title}  —  {profile}");
        draw_text(
            rt,
            &self.f_small_bold,
            &header,
            rect(x + 42.0, y + 7.0, x + w - 12.0, y + 24.0),
            rgb(0xF8FAFC),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        let mut row1 = Vec::new();
        if !cname.is_empty() {
            row1.push(format!("{cname} ({hex_str})"));
        }
        if !tray.material.is_empty() && !profile.contains(&tray.material) {
            row1.push(tray.material.clone());
        }
        if let Some(rem) = tray.remain_pct {
            row1.push(format!("Remain: {rem}%"));
        }
        if !tray.info_idx.is_empty() {
            row1.push(format!("ID: {}", tray.info_idx));
        }
        draw_text(
            rt,
            &self.f_small,
            &row1.join("  •  "),
            rect(x + 42.0, y + 25.0, x + w - 12.0, y + 42.0),
            rgb(0xCBD5E1),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        let mut row2 = Vec::new();
        if let (Some(mn), Some(mx)) = (tray.temp_min, tray.temp_max) {
            row2.push(format!("Nozzle: {mn}–{mx}°C"));
        }
        if let Some(bt) = tray.bed_temp {
            row2.push(format!("Bed: {bt}°C"));
        }
        if let Some(k) = tray.k_factor {
            row2.push(format!("K: {k:.3}"));
        }
        if let Some(d) = tray.diameter_mm {
            row2.push(format!("{d:.2}mm"));
        }
        if let Some(wg) = tray.weight_g {
            row2.push(format!("{wg}g"));
        }
        if let (Some(dt), Some(dh)) = (tray.drying_temp, tray.drying_time_h) {
            row2.push(format!("Dry: {dt}°C/{dh}h"));
        }
        let row2_str = if row2.is_empty() {
            "No extra profile metadata reported by printer".to_string()
        } else {
            row2.join("  •  ")
        };
        draw_text(
            rt,
            &self.f_small,
            &row2_str,
            rect(x + 12.0, y + 44.0, x + w - 12.0, y + 62.0),
            rgb(0x94A3B8),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        y + card_h + 8.0
    }

    unsafe fn draw_ams_unit(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        unit: &AmsUnit,
        active_tray: Option<u16>,
        i18n: &I18n,
        x: f32,
        y: f32,
        w: f32,
        scroll_top: f32,
    ) -> f32 {
        let card_h = 112.0f32;
        let card = rect(x, y, x + w, y + card_h);
        fill_round_rect(rt, card, 10.0, rgb(0x181C24));
        stroke_round_rect(rt, card, 10.0, rgb(0x252B36), 1.0);

        // Header: AMS 1 | Humidity | Temp | Drying
        let unit_label = if unit.trays.len() == 1 {
            format!("{} {}", i18n.t("label.ams_ht"), unit.id + 1)
        } else {
            format!("{} {}", i18n.t("label.ams"), unit.id + 1)
        };
        draw_text(
            rt,
            &self.f_small_bold,
            &unit_label,
            rect(x + 12.0, y + 6.0, x + 110.0, y + 22.0),
            rgb(0xE2E8F0),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        let mut meta = Vec::new();
        if let Some(dry) = unit.dry_time_mins {
            meta.push(format!("{}: {}h {:02}m", i18n.t("label.drying"), dry / 60, dry % 60));
        }
        if let Some(hpct) = unit.humidity_pct {
            meta.push(format!("{} {hpct}%", i18n.t("label.humidity")));
        } else if let Some(hlvl) = unit.humidity_level {
            meta.push(format!("{} {hlvl}/5", i18n.t("label.humidity")));
        }
        if let Some(tc) = unit.temp_c {
            meta.push(format!("{tc:.1}°C"));
        }
        draw_text(
            rt,
            &self.f_small,
            &meta.join("  •  "),
            rect(x + 95.0, y + 6.0, x + w - 12.0, y + 22.0),
            rgb(0x94A3B8),
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Spool slots (usually 4 per AMS, or 1 for AMS HT)
        let slot_count = unit.trays.len().clamp(1, 4);
        let gap = 6.0f32;
        let slot_w = (w - 20.0 - gap * (slot_count as f32 - 1.0)) / slot_count as f32;
        let slot_y = y + 26.0;
        let slot_h = 78.0f32;

        for (i, tray) in unit.trays.iter().take(4).enumerate() {
            let sx = x + 10.0 + (slot_w + gap) * i as f32;
            let sr = rect(sx, slot_y, sx + slot_w, slot_y + slot_h);
            let global_slot = (unit.id as u16) * 4 + (tray.id as u16);
            // Never highlight an empty slot as active
            let is_active = !tray.is_empty() && active_tray == Some(global_slot);
            let is_selected = !tray.is_empty() && self.selected_spool == Some(global_slot);

            fill_round_rect(
                rt,
                sr,
                7.0,
                if is_selected {
                    rgb(0x1E2634)
                } else if is_active {
                    rgb(0x162920)
                } else {
                    rgb(0x12151B)
                },
            );
            stroke_round_rect(
                rt,
                sr,
                7.0,
                if is_selected {
                    rgb(0x38BDF8)
                } else if is_active {
                    rgb(0x00AE42)
                } else {
                    rgb(0x232834)
                },
                if is_selected || is_active { 1.4 } else { 1.0 },
            );

            if !tray.is_empty() && sr.bottom > scroll_top {
                self.hit_regions.push(HitRegion {
                    rect: rect(sr.left, sr.top.max(scroll_top), sr.right, sr.bottom),
                    action: HitAction::SelectSpool(global_slot),
                });
            }

            // Slot number badge (A1..A4 or 1..4)
            let slot_code = format!("{}{}", (b'A' + (unit.id % 26)) as char, tray.id + 1);
            draw_text(
                rt,
                &self.f_small,
                &slot_code,
                rect(sx + 5.0, slot_y + 2.0, sx + 26.0, slot_y + 15.0),
                rgb(0x64748B),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );

            if is_active {
                fill_circle(rt, sx + slot_w - 8.0, slot_y + 9.0, 3.0, rgb(0x00AE42));
            }

            if tray.is_empty() {
                draw_empty_spool_icon(rt, sx + slot_w * 0.5, slot_y + 27.0, 10.5);
                draw_text(
                    rt,
                    &self.f_small,
                    i18n.t("label.empty"),
                    rect(sx + 4.0, slot_y + 44.0, sx + slot_w - 4.0, slot_y + 60.0),
                    rgb(0x475569),
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
            } else {
                draw_spool_swatch(rt, sx + slot_w * 0.5, slot_y + 21.0, 10.5, tray);

                let mat = if !tray.material.is_empty() {
                    tray.material.as_str()
                } else {
                    "?"
                };
                draw_text(
                    rt,
                    &self.f_small_bold,
                    mat,
                    rect(sx + 4.0, slot_y + 34.0, sx + slot_w - 4.0, slot_y + 48.0),
                    rgb(0xF1F5F9),
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );

                // Show color name + diameter (e.g. "Brown" or "Black • 1.75")
                let cname = tray.display_color_name();
                let sub = if !cname.is_empty() {
                    if let Some(d) = tray.diameter_mm {
                        format!("{cname} {d:.2}")
                    } else {
                        cname
                    }
                } else if let Some(d) = tray.diameter_mm {
                    format!("{d:.2}mm")
                } else {
                    String::new()
                };
                if !sub.is_empty() {
                    draw_text(
                        rt,
                        &self.f_small,
                        &sub,
                        rect(sx + 3.0, slot_y + 48.0, sx + slot_w - 3.0, slot_y + 62.0),
                        rgb(0x94A3B8),
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        false,
                    );
                }

                // Remaining % bar at bottom when RFID data is present
                if let Some(rem) = tray.remain_pct {
                    let bar = rect(sx + 8.0, slot_y + 66.0, sx + slot_w - 8.0, slot_y + 70.0);
                    fill_round_rect(rt, bar, 2.0, rgb(0x262C38));
                    let fill_col = tray.color_rgb.map(rgb).unwrap_or_else(|| rgb(0x00AE42));
                    let fw = (bar.right - bar.left) * (rem.clamp(0, 100) as f32 / 100.0);
                    if fw > 1.0 {
                        fill_round_rect(
                            rt,
                            rect(bar.left, bar.top, bar.left + fw, bar.bottom),
                            2.0,
                            fill_col,
                        );
                    }
                }
            }
        }

        y + card_h + 8.0
    }

    unsafe fn draw_camera_section(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        t: &PrinterTelemetry,
        i18n: &I18n,
        bmp: Option<&ID2D1Bitmap>,
        camera_live: bool,
        snapshot_interval_secs: u64,
        x: f32,
        y: f32,
        w: f32,
        scroll_top: f32,
        hover_pt: Option<(f32, f32)>,
    ) -> f32 {
        let sec_label = if camera_live {
            i18n.t("section.camera_live")
        } else {
            i18n.t("section.camera")
        };

        let mut title_x = x + 2.0;
        if t.camera.is_live_streaming {
            fill_circle(rt, x + 6.0, y + 10.0, 3.5, rgb(0x22C55E));
            title_x = x + 14.0;
        }
        draw_text(
            rt,
            &self.f_section,
            sec_label,
            rect(title_x, y, x + 132.0, y + 20.0),
            if t.camera.is_live_streaming {
                rgb(0x4ADE80)
            } else {
                rgb(0x64748B)
            },
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        // Right-aligned camera header controls: [Live / Snapshot] [?]
        let help_r = rect(x + w - 22.0, y, x + w, y + 20.0);
        let live_r = rect(help_r.left - 58.0, y, help_r.left - 4.0, y + 20.0);
        let live_lbl = if camera_live {
            i18n.t("label.live")
        } else {
            i18n.t("label.snapshot")
        };
        draw_button(rt, &self.f_small_bold, live_r, live_lbl, hover_pt, camera_live);
        draw_button(rt, &self.f_small_bold, help_r, "?", hover_pt, false);

        if live_r.bottom > scroll_top {
            self.hit_regions.push(HitRegion {
                rect: rect(live_r.left, live_r.top.max(scroll_top), live_r.right, live_r.bottom),
                action: HitAction::ToggleCameraLive,
            });
            self.hit_regions.push(HitRegion {
                rect: rect(help_r.left, help_r.top.max(scroll_top), help_r.right, help_r.bottom),
                action: HitAction::ShowLanVideoGuide,
            });
        }

        let freq_txt = if camera_live {
            if t.camera.is_live_streaming {
                "6 FPS".to_string()
            } else {
                i18n.t("label.live").to_string()
            }
        } else {
            format_interval_short(snapshot_interval_secs, i18n)
        };
        let meta = if let Some(ts) = t.camera.updated_at {
            format!("{} • {}", ts.format("%H:%M:%S"), t.camera.source_label)
        } else if t.camera.fetching {
            i18n.t("camera.fetching").to_string()
        } else {
            freq_txt
        };
        draw_text(
            rt,
            &self.f_small,
            &meta,
            rect(x + 114.0, y, live_r.left - 6.0, y + 20.0),
            rgb(0x94A3B8),
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        );

        let top = y + 24.0;
        let is_installing = t.camera.install_status.is_some();
        let extra_install_h = if is_installing {
            42.0
        } else if t.camera.needs_ffmpeg {
            34.0
        } else {
            0.0
        };
        let img_h = (w * 0.49).clamp(186.0, 380.0);
        let box_h = if bmp.is_some() {
            img_h + extra_install_h
        } else {
            76.0 + extra_install_h
        };
        let card = rect(x, top, x + w, top + box_h);
        fill_round_rect(rt, card, 10.0, rgb(0x151820));
        stroke_round_rect(rt, card, 10.0, rgb(0x252B36), 1.0);

        let content_bottom = top + box_h - extra_install_h;

        if let Some(bitmap) = bmp {
            let bsz = bitmap.GetSize();
            if bsz.width > 0.0 && bsz.height > 0.0 {
                let avail_w = w - 8.0;
                let avail_h = (content_bottom - top) - 8.0;
                let scale = (avail_w / bsz.width).min(avail_h / bsz.height);
                let dw = bsz.width * scale;
                let dh = bsz.height * scale;
                let dx = x + (w - dw) * 0.5;
                let dy = top + ((content_bottom - top) - dh) * 0.5;
                let dst = rect(dx, dy, dx + dw, dy + dh);
                rt.DrawBitmap(
                    bitmap,
                    Some(&dst),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            // Show non-empty status hint as subtle dark bar over bottom of preview (e.g. port 322 closed while showing Cloud Cover)
            if !t.camera.status_hint.is_empty() {
                let bar_r = rect(x + 6.0, content_bottom - 26.0, x + w - 6.0, content_bottom - 4.0);
                fill_round_rect(rt, bar_r, 5.0, with_alpha(rgb(0x0B0E14), 0.85));
                draw_text(
                    rt,
                    &self.f_small,
                    &t.camera.status_hint,
                    rect(bar_r.left + 8.0, bar_r.top, bar_r.right - 8.0, bar_r.bottom),
                    rgb(0xFDE68A),
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                    false,
                );
            }
            if content_bottom > scroll_top {
                let hit = rect(card.left, card.top.max(scroll_top), card.right, content_bottom);
                self.hit_regions.push(HitRegion {
                    rect: hit,
                    action: HitAction::OpenSnapshotImage,
                });
            }
        } else {
            let hint = if !t.camera.status_hint.is_empty() {
                t.camera.status_hint.as_str()
            } else {
                i18n.t("camera.waiting")
            };
            draw_text(
                rt,
                &self.f_small,
                hint,
                rect(x + 14.0, top + 6.0, x + w - 14.0, content_bottom - 6.0),
                rgb(0x94A3B8),
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                true,
            );
            if !t.camera.needs_ffmpeg && content_bottom > scroll_top {
                let hit = rect(card.left, card.top.max(scroll_top), card.right, content_bottom);
                self.hit_regions.push(HitRegion {
                    rect: hit,
                    action: HitAction::RefreshCamera,
                });
            }
        }

        // Persistent download progress bar OR one-click install button inside camera card!
        if let Some(ref dl_txt) = t.camera.install_status {
            let pct = t.camera.install_progress_pct.unwrap_or(0).clamp(0, 100);
            draw_text(
                rt,
                &self.f_small_bold,
                dl_txt,
                rect(x + 12.0, content_bottom + 2.0, x + w - 12.0, content_bottom + 20.0),
                rgb(0x86EFAC),
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
            );
            let bar = rect(x + 14.0, content_bottom + 24.0, x + w - 14.0, content_bottom + 32.0);
            fill_round_rect(rt, bar, 4.0, rgb(0x252B36));
            let fw = (bar.right - bar.left) * (pct as f32 / 100.0);
            if fw > 2.0 {
                fill_round_rect(
                    rt,
                    rect(bar.left, bar.top, bar.left + fw, bar.bottom),
                    4.0,
                    rgb(0x00AE42),
                );
            }
        } else if t.camera.needs_ffmpeg {
            let btn_r = rect(x + 14.0, content_bottom + 2.0, x + w - 14.0, top + box_h - 6.0);
            draw_button(
                rt,
                &self.f_small_bold,
                btn_r,
                i18n.t("label.install_ffmpeg"),
                hover_pt,
                true,
            );
            if btn_r.bottom > scroll_top {
                self.hit_regions.push(HitRegion {
                    rect: rect(btn_r.left, btn_r.top.max(scroll_top), btn_r.right, btn_r.bottom),
                    action: HitAction::InstallFfmpegPlugin,
                });
            }
        }

        top + box_h + 10.0
    }
}

unsafe fn draw_empty_spool_icon(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
) {
    if let Ok(brush) = rt.CreateSolidColorBrush(&with_alpha(rgb(0x64748B), 0.35), None) {
        rt.DrawEllipse(
            &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: radius,
                radiusY: radius,
            },
            &brush,
            1.2,
            None,
        );
        rt.DrawEllipse(
            &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: radius * 0.32,
                radiusY: radius * 0.32,
            },
            &brush,
            1.0,
            None,
        );
    }
}

unsafe fn draw_spool_swatch(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
    tray: &FilamentTray,
) {
    let c1 = tray.color_rgb.map(rgb).unwrap_or_else(|| rgb(0x64748B));
    fill_circle(rt, cx, cy, radius, c1);

    // If dual-color / gradient filament, clip right half with second color!
    if let Some(c2_hex) = tray.color2_rgb {
        let clip = rect(cx, cy - radius - 1.0, cx + radius + 1.0, cy + radius + 1.0);
        rt.PushAxisAlignedClip(
            &clip,
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        fill_circle(rt, cx, cy, radius, rgb(c2_hex));
        rt.PopAxisAlignedClip();
    }

    // Center spool hub hole: use a subtle light hub dot on very dark/black spools so it clearly looks filled
    let is_very_dark = tray
        .color_rgb
        .map(|c| {
            let r = (c >> 16) & 0xFF;
            let g = (c >> 8) & 0xFF;
            let b = c & 0xFF;
            r < 45 && g < 45 && b < 45
        })
        .unwrap_or(false);
    fill_circle(
        rt,
        cx,
        cy,
        radius * 0.28,
        if is_very_dark { rgb(0x475569) } else { rgb(0x12151B) },
    );
    // Crisp ring outline (brighter on dark spools so black filament stands out clearly from dark UI)
    let outline = if is_very_dark {
        with_alpha(rgb(0xCBD5E1), 0.72)
    } else {
        with_alpha(rgb(0xFFFFFF), 0.30)
    };
    if let Ok(brush) = rt.CreateSolidColorBrush(&outline, None) {
        rt.DrawEllipse(
            &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: radius,
                radiusY: radius,
            },
            &brush,
            if is_very_dark { 1.3 } else { 1.0 },
            None,
        );
    }
}

unsafe fn draw_button(
    rt: &ID2D1HwndRenderTarget,
    format: &IDWriteTextFormat,
    r: D2D_RECT_F,
    label: &str,
    hover: Option<(f32, f32)>,
    active: bool,
) {
    let hovered = hover
        .map(|(x, y)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
        .unwrap_or(false);
    let bg = if active {
        if hovered { rgb(0x19402B) } else { rgb(0x143322) }
    } else if hovered {
        rgb(0x283040)
    } else {
        rgb(0x1C212C)
    };
    let border = if active {
        rgb(0x00AE42)
    } else if hovered {
        rgb(0x475569)
    } else {
        rgb(0x2A3140)
    };
    let fg = if active { rgb(0x4ADE80) } else { rgb(0xE2E8F0) };

    fill_round_rect(rt, r, 6.0, bg);
    stroke_round_rect(rt, r, 6.0, border, if active { 1.2 } else { 1.0 });
    draw_text(
        rt,
        format,
        label,
        r,
        fg,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    );
}

fn format_interval_short(secs: u64, i18n: &I18n) -> String {
    if secs == 0 {
        i18n.t("label.manual").to_string()
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

unsafe fn make_format(
    factory: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat, String> {
    factory
        .CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )
        .map_err(|e| format!("CreateTextFormat failed: {e}"))
}

unsafe fn fill_round_rect(
    rt: &ID2D1HwndRenderTarget,
    r: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: r,
                radiusX: radius,
                radiusY: radius,
            },
            &brush,
        );
    }
}

unsafe fn stroke_round_rect(
    rt: &ID2D1HwndRenderTarget,
    r: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
    width: f32,
) {
    if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
        rt.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: r,
                radiusX: radius,
                radiusY: radius,
            },
            &brush,
            width,
            None,
        );
    }
}

unsafe fn fill_circle(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    r: f32,
    color: D2D1_COLOR_F,
) {
    if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
        rt.FillEllipse(
            &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r,
                radiusY: r,
            },
            &brush,
        );
    }
}

unsafe fn draw_line(
    rt: &ID2D1HwndRenderTarget,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: D2D1_COLOR_F,
    width: f32,
) {
    if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
        rt.DrawLine(
            D2D_POINT_2F { x: x1, y: y1 },
            D2D_POINT_2F { x: x2, y: y2 },
            &brush,
            width,
            None,
        );
    }
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    format: &IDWriteTextFormat,
    text: &str,
    r: D2D_RECT_F,
    color: D2D1_COLOR_F,
    h_align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    v_align: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: bool,
) {
    let _ = format.SetTextAlignment(h_align);
    let _ = format.SetParagraphAlignment(v_align);
    let _ = format.SetWordWrapping(if wrap {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    });
    let wide: Vec<u16> = text.encode_utf16().collect();
    if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
        let brush_base: &windows::Win32::Graphics::Direct2D::ID2D1Brush = &brush.cast().unwrap();
        rt.DrawText(&wide, format, &r, brush_base, D2D1_DRAW_TEXT_OPTIONS_CLIP, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
    }
    let _ = PCWSTR::null();
    let _ = std::mem::size_of::<ID2D1SolidColorBrush>();
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rgb(hex: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

fn with_alpha(mut c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    c.a = a;
    c
}

fn state_color(state: &PrintState, has_alert: bool) -> D2D1_COLOR_F {
    if has_alert {
        return rgb(0xEF4444);
    }
    match state {
        PrintState::Running => rgb(0x00AE42),
        PrintState::Prepare => rgb(0xF59E0B),
        PrintState::Pause => rgb(0xFB923C),
        PrintState::Finish => rgb(0x06B6D4),
        PrintState::Failed => rgb(0xEF4444),
        PrintState::Idle => rgb(0x22C55E),
        PrintState::Offline => rgb(0x64748B),
    }
}

fn quick_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let step = (bytes.len() / 64).max(1);
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(0x100000001b3);
        i += step;
    }
    h
}
