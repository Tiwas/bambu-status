use crate::cloud;
use crate::config::{AppConfig, CameraMode, ConnectionMode, PrinterConfig};
use crate::discovery;
use crate::mqtt::{build_insecure_tls_config, TelemetryMap, UiNotifier};
use crate::telemetry::PrintState;
use chrono::Local;
use futures_util::StreamExt;
use rustls::pki_types::ServerName;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsConnector;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FFMPEG_ZIP_URLS: &[&str] = &[
    // Official GyanD essentials build hosted on fast GitHub global CDN (88 MB)
    "https://github.com/GyanD/codexffmpeg/releases/download/7.1.1/ffmpeg-7.1.1-essentials_build.zip",
    // Official fallback mirror
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveViewState {
    pub popup_visible: bool,
    pub active_printer_id: Option<String>,
}

/// Background periodic snapshot loop.
/// Automatically yields while Live streaming is active so the two never compete.
pub async fn run_camera_loop(
    mut config_rx: watch::Receiver<AppConfig>,
    mut manual_refresh_rx: mpsc::UnboundedReceiver<Option<String>>,
    popup_visible: Arc<AtomicBool>,
    telemetry: TelemetryMap,
    notify_ui: UiNotifier,
) {
    loop {
        let cfg = config_rx.borrow().clone();
        let interval_secs = cfg.snapshot_interval_secs;

        let forced_id = if interval_secs == 0 {
            tokio::select! {
                changed = config_rx.changed() => {
                    if changed.is_err() { break; }
                    continue;
                }
                req = manual_refresh_rx.recv() => {
                    match req {
                        Some(target) => Some(target),
                        None => break,
                    }
                }
            }
        } else {
            let clamped = interval_secs.clamp(5, 3600);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(clamped)) => None,
                changed = config_rx.changed() => {
                    if changed.is_err() { break; }
                    continue;
                }
                req = manual_refresh_rx.recv() => {
                    match req {
                        Some(target) => Some(target),
                        None => break,
                    }
                }
            }
        };

        let cfg = config_rx.borrow().clone();
        if cfg.printers.is_empty() {
            continue;
        }

        let is_manual = forced_id.is_some();
        let target_filter = forced_id.flatten();
        let is_popup_open = popup_visible.load(Ordering::Relaxed);

        for printer in &cfg.printers {
            if let Some(ref only_id) = target_filter {
                if only_id != &printer.id {
                    continue;
                }
            }
            if printer.camera_mode == CameraMode::Disabled {
                update_camera_hint(&telemetry, &printer.id, "Camera disabled", false, false);
                continue;
            }

            // Skip periodic snapshot if Live stream is currently active on this printer
            let currently_live = telemetry
                .lock()
                .ok()
                .and_then(|m| m.get(&printer.id).map(|t| t.camera.is_live_streaming))
                .unwrap_or(false);
            if currently_live && !is_manual {
                continue;
            }

            // Smart resource saving: skip periodic capture when printer is idle and popup is closed
            if !is_manual && cfg.smart_camera_pause && !is_popup_open {
                let is_active = telemetry
                    .lock()
                    .ok()
                    .and_then(|m| {
                        m.get(&printer.id).map(|t| {
                            matches!(
                                t.state,
                                PrintState::Running | PrintState::Prepare | PrintState::Pause
                            )
                        })
                    })
                    .unwrap_or(false);
                if !is_active {
                    continue;
                }
            }

            update_camera_hint(&telemetry, &printer.id, "Capturing snapshot...", true, false);
            notify_ui(None);

            let result = capture_snapshot_for_printer(printer, &cfg).await;
            match result {
                Ok((jpeg, source)) => {
                    if let Ok(mut map) = telemetry.lock() {
                        if let Some(t) = map.get_mut(&printer.id) {
                            t.camera.jpeg_bytes = jpeg;
                            t.camera.updated_at = Some(Local::now());
                            t.camera.source_label = source;
                            t.camera.status_hint.clear();
                            t.camera.fetching = false;
                            t.camera.needs_ffmpeg = false;
                        }
                    }
                }
                Err((hint, needs_ff)) => {
                    update_camera_hint(&telemetry, &printer.id, &hint, false, needs_ff);
                }
            }
            notify_ui(None);
        }
    }
}

/// Supervises continuous live camera streaming.
/// Streams ONLY when `cfg.camera_live && popup_visible && !cfg.compact_view`,
/// immediately terminating `ffmpeg.exe` / TLS sockets when hidden or switched off!
pub async fn run_live_camera_supervisor(
    mut config_rx: watch::Receiver<AppConfig>,
    mut view_rx: watch::Receiver<LiveViewState>,
    telemetry: TelemetryMap,
    notify_ui: UiNotifier,
) {
    let mut active_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut active_id: Option<String> = None;

    loop {
        // Stop any previous live task cleanly
        if let Some(h) = active_task.take() {
            h.abort();
        }
        if let Some(prev_id) = active_id.take() {
            set_live_flag(&telemetry, &prev_id, false);
            notify_ui(None);
        }

        let cfg = config_rx.borrow().clone();
        let view = view_rx.borrow().clone();

        let should_stream = cfg.camera_live && view.popup_visible && !cfg.compact_view;
        if should_stream {
            if let Some(target_printer) = select_active_printer(&cfg, view.active_printer_id.as_deref()) {
                if target_printer.camera_mode != CameraMode::Disabled {
                    let pid = target_printer.id.clone();
                    active_id = Some(pid.clone());
                    let telem = telemetry.clone();
                    let cb = notify_ui.clone();
                    let cfg_clone = cfg.clone();
                    active_task = Some(tokio::spawn(async move {
                        run_live_stream_for_printer(target_printer, cfg_clone, telem, cb).await;
                    }));
                }
            }
        }

        tokio::select! {
            res = config_rx.changed() => {
                if res.is_err() { break; }
            }
            res = view_rx.changed() => {
                if res.is_err() { break; }
            }
        }
    }

    if let Some(h) = active_task {
        h.abort();
    }
}

fn select_active_printer(cfg: &AppConfig, active_id: Option<&str>) -> Option<PrinterConfig> {
    if let Some(id) = active_id {
        if let Some(p) = cfg.printers.iter().find(|p| p.id == id) {
            return Some(p.clone());
        }
    }
    cfg.printers
        .get(cfg.active_printer_index)
        .or_else(|| cfg.printers.first())
        .cloned()
}

fn set_live_flag(telemetry: &TelemetryMap, id: &str, live: bool) {
    if let Ok(mut map) = telemetry.lock() {
        if let Some(t) = map.get_mut(id) {
            t.camera.is_live_streaming = live;
        }
    }
}

async fn run_live_stream_for_printer(
    mut printer: PrinterConfig,
    cfg: AppConfig,
    telemetry: TelemetryMap,
    notify_ui: UiNotifier,
) {
    // Auto-discover local Wi-Fi IP by serial if missing (e.g. printer was imported via Bambu Cloud!)
    if printer.ip.trim().is_empty() && !printer.serial.trim().is_empty() {
        update_camera_hint(
            &telemetry,
            &printer.id,
            "Auto-discovering printer's local Wi-Fi IP...",
            true,
            false,
        );
        notify_ui(None);
        let report = discovery::discover_printers(None).await;
        if let Some(found) = report
            .printers
            .iter()
            .find(|d| d.serial.eq_ignore_ascii_case(printer.serial.trim()))
        {
            printer.ip = found.ip.clone();
            // Persist discovered IP into config.json so future launches connect instantly
            let mut saved_cfg = AppConfig::load();
            if let Some(p) = saved_cfg
                .printers
                .iter_mut()
                .find(|p| p.serial.eq_ignore_ascii_case(printer.serial.trim()))
            {
                if p.ip.trim().is_empty() {
                    p.ip = found.ip.clone();
                    let _ = saved_cfg.save();
                }
            }
        }
    }

    let has_lan_creds = !printer.ip.trim().is_empty() && !printer.access_code.trim().is_empty();
    let mode = resolve_camera_mode(&printer, &cfg, has_lan_creds);

    match mode {
        CameraMode::Tcp6000 => {
            if !has_lan_creds {
                update_camera_hint(
                    &telemetry,
                    &printer.id,
                    "Set Local IP & Access Code in Settings for Live TCP :6000 video (click ? for guide)",
                    false,
                    false,
                );
                notify_ui(None);
                return;
            }
            stream_tcp_6000_live(&printer, &telemetry, &notify_ui).await;
        }
        CameraMode::Rtsps322 => {
            if !has_lan_creds {
                update_camera_hint(
                    &telemetry,
                    &printer.id,
                    "Live video needs Local IP & Access Code (click Settings -> Scan LAN, or ? for guide)",
                    false,
                    false,
                );
                notify_ui(None);
                return;
            }
            let Some(ffmpeg_bin) = find_ffmpeg(cfg.ffmpeg_path.trim()) else {
                update_camera_hint(
                    &telemetry,
                    &printer.id,
                    "FFmpeg camera plugin required for Live RTSPS video — click Install below",
                    false,
                    true,
                );
                notify_ui(None);
                return;
            };
            // Fast pre-flight check on port 322 so user gets a clear message if LAN Only Preview is off
            if !check_tcp_port_open(printer.ip.trim(), 322).await {
                update_camera_hint(
                    &telemetry,
                    &printer.id,
                    &format!(
                        "Port 322 is closed on {} — enable 'LAN Only Preview' / 'LAN Mode Liveview' on printer screen (click ? for guide)",
                        printer.ip.trim()
                    ),
                    false,
                    false,
                );
                notify_ui(None);
                return;
            }
            stream_rtsps_ffmpeg_live(&printer, ffmpeg_bin, &telemetry, &notify_ui).await;
        }
        CameraMode::HttpUrl => {
            if printer.camera_url.trim().is_empty() {
                update_camera_hint(&telemetry, &printer.id, "Custom snapshot URL is empty", false, false);
                notify_ui(None);
                return;
            }
            set_live_flag(&telemetry, &printer.id, true);
            loop {
                match capture_http_snapshot(printer.camera_url.trim()).await {
                    Ok(bytes) => {
                        push_live_frame(&telemetry, &printer.id, bytes, "LIVE HTTP");
                        notify_ui(None);
                    }
                    Err(e) => {
                        update_camera_hint(&telemetry, &printer.id, &e, false, false);
                        notify_ui(None);
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        continue;
                    }
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
        }
        CameraMode::CloudCover => {
            update_camera_hint(
                &telemetry,
                &printer.id,
                "Could not find printer on local Wi-Fi. Set Local IP in Settings + enable 'LAN Only Preview' (click ?)",
                false,
                false,
            );
            notify_ui(None);
        }
        CameraMode::Disabled | CameraMode::Auto => {}
    }
}

async fn check_tcp_port_open(ip: &str, port: u16) -> bool {
    let addr = format!("{ip}:{port}");
    matches!(
        tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(&addr)).await,
        Ok(Ok(_))
    )
}

async fn stream_tcp_6000_live(
    printer: &PrinterConfig,
    telemetry: &TelemetryMap,
    notify_ui: &UiNotifier,
) {
    let ip = printer.ip.trim();
    let access_code = printer.access_code.trim();

    loop {
        update_camera_hint(telemetry, &printer.id, "Connecting to live camera (:6000)...", true, false);
        notify_ui(None);

        let addr = format!("{ip}:6000");
        let Ok(Ok(tcp)) = tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(&addr)).await else {
            update_camera_hint(telemetry, &printer.id, "Camera port 6000 unreachable — retrying...", false, false);
            notify_ui(None);
            tokio::time::sleep(Duration::from_secs(4)).await;
            continue;
        };

        let tls_cfg = build_insecure_tls_config();
        let connector = TlsConnector::from(tls_cfg);
        let Ok(server_name) = ServerName::try_from(ip.to_string())
            .or_else(|_| ServerName::try_from("bambu.local".to_string()))
        else {
            return;
        };

        let Ok(Ok(mut stream)) =
            tokio::time::timeout(Duration::from_secs(6), connector.connect(server_name, tcp)).await
        else {
            update_camera_hint(telemetry, &printer.id, "Camera TLS handshake failed — retrying...", false, false);
            notify_ui(None);
            tokio::time::sleep(Duration::from_secs(4)).await;
            continue;
        };

        let auth = build_port_6000_auth(access_code);
        if stream.write_all(&auth).await.is_err() {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        }

        set_live_flag(telemetry, &printer.id, true);
        loop {
            let mut hdr = [0u8; 16];
            if tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut hdr))
                .await
                .map(|r| r.is_err())
                .unwrap_or(true)
            {
                break;
            }
            let payload_len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            if payload_len == 0 || payload_len > 8 * 1024 * 1024 {
                continue;
            }
            let mut buf = vec![0u8; payload_len];
            if tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut buf))
                .await
                .map(|r| r.is_err())
                .unwrap_or(true)
            {
                break;
            }
            if buf.len() >= 4 && buf[0] == 0xFF && buf[1] == 0xD8 {
                push_live_frame(telemetry, &printer.id, buf, "LIVE :6000");
                notify_ui(None);
            }
        }
        set_live_flag(telemetry, &printer.id, false);
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn stream_rtsps_ffmpeg_live(
    printer: &PrinterConfig,
    ffmpeg_bin: PathBuf,
    telemetry: &TelemetryMap,
    notify_ui: &UiNotifier,
) {
    let url = format!(
        "rtsps://bblp:{}@{}:322/streaming/live/1",
        printer.access_code.trim(),
        printer.ip.trim()
    );

    loop {
        update_camera_hint(telemetry, &printer.id, "Starting live stream (RTSPS :322)...", true, false);
        notify_ui(None);

        let mut cmd = tokio::process::Command::new(&ffmpeg_bin);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-probesize",
            "200000",
            "-analyzeduration",
            "500000",
            "-rtsp_transport",
            "tcp",
            "-i",
            &url,
            "-vf",
            "scale=640:-2",
            "-r",
            "5",
            "-f",
            "mjpeg",
            "-q:v",
            "5",
            "-flush_packets",
            "1",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let Ok(mut child) = cmd.spawn() else {
            update_camera_hint(telemetry, &printer.id, "Failed to start ffmpeg.exe", false, true);
            notify_ui(None);
            return;
        };

        let Some(mut stdout) = child.stdout.take() else {
            return;
        };

        set_live_flag(telemetry, &printer.id, true);
        let mut accum: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut chunk = [0u8; 8192];
        let mut got_first = false;

        loop {
            let read_timeout = if got_first {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(20)
            };
            match tokio::time::timeout(read_timeout, stdout.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    accum.extend_from_slice(&chunk[..n]);
                    // Extract complete JPEG frames (SOI 0xFF 0xD8 .. EOI 0xFF 0xD9)
                    while let Some(frame) = extract_next_jpeg(&mut accum) {
                        got_first = true;
                        push_live_frame(telemetry, &printer.id, frame, "LIVE :322");
                        notify_ui(None);
                    }
                    if accum.len() > 2 * 1024 * 1024 {
                        accum.clear();
                    }
                }
                _ => break,
            }
        }

        let _ = child.kill().await;
        set_live_flag(telemetry, &printer.id, false);
        update_camera_hint(
            telemetry,
            &printer.id,
            "Live stream disconnected — retrying...",
            false,
            false,
        );
        notify_ui(None);
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

fn extract_next_jpeg(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let start = buf.windows(2).position(|w| w == [0xFF, 0xD8])?;
    if start > 0 {
        buf.drain(..start);
    }
    let end_rel = buf[2..].windows(2).position(|w| w == [0xFF, 0xD9])?;
    let end = 2 + end_rel + 2;
    let frame = buf[..end].to_vec();
    buf.drain(..end);
    Some(frame)
}

fn push_live_frame(telemetry: &TelemetryMap, id: &str, jpeg: Vec<u8>, label: &str) {
    if let Ok(mut map) = telemetry.lock() {
        if let Some(t) = map.get_mut(id) {
            t.camera.jpeg_bytes = jpeg;
            t.camera.updated_at = Some(Local::now());
            t.camera.source_label = label.to_string();
            t.camera.status_hint.clear();
            t.camera.fetching = false;
            t.camera.is_live_streaming = true;
            t.camera.needs_ffmpeg = false;
        }
    }
}

fn update_camera_hint(
    telemetry: &TelemetryMap,
    id: &str,
    hint: &str,
    fetching: bool,
    needs_ffmpeg: bool,
) {
    if let Ok(mut map) = telemetry.lock() {
        if let Some(t) = map.get_mut(id) {
            t.camera.status_hint = hint.to_string();
            t.camera.fetching = fetching;
            t.camera.needs_ffmpeg = needs_ffmpeg;
        }
    }
}

fn resolve_camera_mode(printer: &PrinterConfig, cfg: &AppConfig, has_lan_creds: bool) -> CameraMode {
    match printer.camera_mode {
        CameraMode::Auto => {
            if has_lan_creds {
                if printer.model.uses_rtsps() {
                    CameraMode::Rtsps322
                } else {
                    CameraMode::Tcp6000
                }
            } else if printer.connection == ConnectionMode::Cloud && cfg.cloud.is_signed_in() {
                CameraMode::CloudCover
            } else if printer.model.uses_rtsps() {
                CameraMode::Rtsps322
            } else {
                CameraMode::Tcp6000
            }
        }
        ref other => other.clone(),
    }
}

async fn capture_snapshot_for_printer(
    printer: &PrinterConfig,
    cfg: &AppConfig,
) -> Result<(Vec<u8>, String), (String, bool)> {
    let has_lan_creds = !printer.ip.trim().is_empty() && !printer.access_code.trim().is_empty();
    let effective_mode = resolve_camera_mode(printer, cfg, has_lan_creds);

    match effective_mode {
        CameraMode::Tcp6000 => {
            if !has_lan_creds {
                return Err(("Local IP & Access Code required for TCP :6000 camera".into(), false));
            }
            let bytes = capture_tcp_6000_jpeg(printer.ip.trim(), printer.access_code.trim())
                .await
                .map_err(|e| (e, false))?;
            Ok((bytes, "LAN :6000".to_string()))
        }
        CameraMode::Rtsps322 => {
            if !has_lan_creds {
                if cfg.cloud.is_signed_in() {
                    if let Ok(bytes) = cloud::fetch_latest_task_cover_bytes(
                        &cfg.cloud.region,
                        &cfg.cloud.access_token,
                        printer.serial.trim(),
                    )
                    .await
                    {
                        return Ok((bytes, "Cloud Cover".to_string()));
                    }
                }
                return Err(("Local IP & Access Code required for RTSPS :322 camera".into(), false));
            }
            if find_ffmpeg(cfg.ffmpeg_path.trim()).is_none() {
                if cfg.cloud.is_signed_in() {
                    if let Ok(bytes) = cloud::fetch_latest_task_cover_bytes(
                        &cfg.cloud.region,
                        &cfg.cloud.access_token,
                        printer.serial.trim(),
                    )
                    .await
                    {
                        return Ok((bytes, "Cloud Cover".to_string()));
                    }
                }
                return Err((
                    "FFmpeg camera plugin not installed — click Install below".into(),
                    true,
                ));
            }
            match capture_rtsps_ffmpeg(
                printer.ip.trim(),
                printer.access_code.trim(),
                cfg.ffmpeg_path.trim(),
            )
            .await
            {
                Ok(bytes) => Ok((bytes, "RTSPS :322".to_string())),
                Err(err) => {
                    if cfg.cloud.is_signed_in() {
                        if let Ok(bytes) = cloud::fetch_latest_task_cover_bytes(
                            &cfg.cloud.region,
                            &cfg.cloud.access_token,
                            printer.serial.trim(),
                        )
                        .await
                        {
                            return Ok((bytes, "Cloud Cover".to_string()));
                        }
                    }
                    Err((err, false))
                }
            }
        }
        CameraMode::HttpUrl => {
            if printer.camera_url.trim().is_empty() {
                return Err(("Custom snapshot URL is empty".into(), false));
            }
            let bytes = capture_http_snapshot(printer.camera_url.trim())
                .await
                .map_err(|e| (e, false))?;
            Ok((bytes, "HTTP".to_string()))
        }
        CameraMode::CloudCover => {
            if !cfg.cloud.is_signed_in() {
                return Err(("Sign in to Bambu Cloud for print cover preview".into(), false));
            }
            let bytes = cloud::fetch_latest_task_cover_bytes(
                &cfg.cloud.region,
                &cfg.cloud.access_token,
                printer.serial.trim(),
            )
            .await
            .map_err(|e| (e, false))?;
            Ok((bytes, "Cloud Cover".to_string()))
        }
        CameraMode::Disabled | CameraMode::Auto => Err(("Camera disabled".into(), false)),
    }
}

fn build_port_6000_auth(access_code: &str) -> [u8; 80] {
    let mut auth = [0u8; 80];
    auth[0..4].copy_from_slice(&0x40u32.to_le_bytes());
    auth[4..8].copy_from_slice(&0x3000u32.to_le_bytes());
    let user = b"bblp";
    auth[16..16 + user.len()].copy_from_slice(user);
    let pass = access_code.as_bytes();
    let pass_len = pass.len().min(32);
    auth[48..48 + pass_len].copy_from_slice(&pass[..pass_len]);
    auth
}

/// Pure-Rust Bambu P1/A1 binary TLS JPEG capture on TCP port 6000. Zero external tools!
pub async fn capture_tcp_6000_jpeg(ip: &str, access_code: &str) -> Result<Vec<u8>, String> {
    let addr = format!("{ip}:6000");
    let tcp = tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(&addr))
        .await
        .map_err(|_| "Camera port 6000 timed out".to_string())?
        .map_err(|e| format!("Camera port 6000 connect error: {e}"))?;

    let tls_cfg = build_insecure_tls_config();
    let connector = TlsConnector::from(tls_cfg);
    let server_name = ServerName::try_from(ip.to_string())
        .or_else(|_| ServerName::try_from("bambu.local".to_string()))
        .map_err(|_| "Invalid host name".to_string())?;

    let mut stream = tokio::time::timeout(
        Duration::from_secs(6),
        connector.connect(server_name, tcp),
    )
    .await
    .map_err(|_| "Camera TLS handshake timed out".to_string())?
    .map_err(|e| format!("Camera TLS handshake failed: {e}"))?;

    let auth = build_port_6000_auth(access_code);
    stream
        .write_all(&auth)
        .await
        .map_err(|e| format!("Camera auth send failed: {e}"))?;

    for _ in 0..2 {
        let mut hdr = [0u8; 16];
        tokio::time::timeout(Duration::from_secs(8), stream.read_exact(&mut hdr))
            .await
            .map_err(|_| "Camera frame read timed out".to_string())?
            .map_err(|e| format!("Camera header read error: {e}"))?;

        let payload_len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        if payload_len == 0 || payload_len > 8 * 1024 * 1024 {
            continue;
        }
        let mut buf = vec![0u8; payload_len];
        tokio::time::timeout(Duration::from_secs(8), stream.read_exact(&mut buf))
            .await
            .map_err(|_| "Camera JPEG read timed out".to_string())?
            .map_err(|e| format!("Camera payload read error: {e}"))?;

        if buf.len() >= 4 && buf[0] == 0xFF && buf[1] == 0xD8 {
            return Ok(buf);
        }
    }

    Err("No valid JPEG frame received from port 6000".to_string())
}

/// Captures a single JPEG frame from Bambu X1/H2/X2 RTSPS port 322 using silent ffmpeg.exe.
async fn capture_rtsps_ffmpeg(
    ip: &str,
    access_code: &str,
    custom_ffmpeg: &str,
) -> Result<Vec<u8>, String> {
    let ffmpeg_bin = find_ffmpeg(custom_ffmpeg)
        .ok_or_else(|| "FFmpeg camera plugin not installed".to_string())?;

    if !check_tcp_port_open(ip, 322).await {
        return Err(format!(
            "Port 322 is closed on {ip} — enable 'LAN Mode Liveview' on printer screen"
        ));
    }

    let url = format!("rtsps://bblp:{access_code}@{ip}:322/streaming/live/1");

    let handle = tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&ffmpeg_bin);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-probesize",
            "200000",
            "-analyzeduration",
            "500000",
            "-rtsp_transport",
            "tcp",
            "-i",
            &url,
            "-frames:v",
            "1",
            "-vf",
            "scale=960:-2",
            "-f",
            "mjpeg",
            "-q:v",
            "4",
            "-",
        ]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let out = cmd
            .output()
            .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;

        if !out.status.success() || out.stdout.len() < 100 {
            let err_txt = String::from_utf8_lossy(&out.stderr);
            let short = err_txt.lines().last().unwrap_or("RTSPS capture failed");
            return Err(format!("RTSPS snapshot failed: {short}"));
        }
        Ok(out.stdout)
    });

    tokio::time::timeout(Duration::from_secs(15), handle)
        .await
        .map_err(|_| "RTSPS snapshot timed out (15s)".to_string())?
        .map_err(|e| format!("Snapshot worker error: {e}"))?
}

async fn capture_http_snapshot(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("HTTP error: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Snapshot HTTP error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Snapshot HTTP status {}", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Snapshot read error: {e}"))?;
    Ok(bytes.to_vec())
}

/// Searches: 1) custom path, 2) private app plugin (`%APPDATA%\BambuStatus\plugins\ffmpeg.exe`),
/// 3) next to executable, 4) system PATH.
pub fn find_ffmpeg(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.is_empty() {
        let p = PathBuf::from(custom_path);
        if p.exists() {
            return Some(p);
        }
    }
    let plugin = AppConfig::plugins_dir().join("ffmpeg.exe");
    if plugin.exists() {
        return Some(plugin);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("ffmpeg.exe");
            if local.exists() {
                return Some(local);
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ffmpeg.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Downloads official FFmpeg Essentials and extracts ONLY `ffmpeg.exe` into
/// `%APPDATA%\BambuStatus\plugins\ffmpeg.exe` (private to Bambu Status, zero system pollution).
pub async fn install_ffmpeg_plugin<F>(mut on_progress: F) -> Result<PathBuf, String>
where
    F: FnMut(u8, &str) + Send + 'static,
{
    on_progress(0, "Connecting to GitHub CDN (FFmpeg plugin)...");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut resp_opt = None;
    let mut last_err = String::from("No download URL succeeded");
    for &url in FFMPEG_ZIP_URLS {
        match client.get(url).send().await {
            Ok(r) if r.status().is_success() => {
                resp_opt = Some(r);
                break;
            }
            Ok(r) => last_err = format!("HTTP {} from {url}", r.status()),
            Err(e) => last_err = format!("{e}"),
        }
    }
    let resp = resp_opt.ok_or_else(|| format!("FFmpeg download failed: {last_err}"))?;

    let total = resp.content_length().unwrap_or(0);
    let tmp_zip = std::env::temp_dir().join("bambu_status_ffmpeg_essentials.zip");
    let raw_file = std::fs::File::create(&tmp_zip)
        .map_err(|e| format!("Failed to create temp file: {e}"))?;
    let mut file = std::io::BufWriter::with_capacity(256 * 1024, raw_file);

    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;
    let mut stream = resp.bytes_stream();

    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| format!("Download interrupted: {e}"))?;
        file.write_all(&chunk)
            .map_err(|e| format!("Write error: {e}"))?;
        downloaded += chunk.len() as u64;
        if total > 0 {
            let pct = ((downloaded * 90) / total).min(90) as u8;
            if pct >= last_pct + 1 || pct == 90 {
                last_pct = pct;
                on_progress(
                    pct,
                    &format!(
                        "Downloading FFmpeg... {}% ({:.1}/{:.1} MB)",
                        (downloaded * 100) / total,
                        downloaded as f64 / 1_048_576.0,
                        total as f64 / 1_048_576.0
                    ),
                );
            }
        }
    }
    file.flush().map_err(|e| format!("Flush error: {e}"))?;
    drop(file);

    on_progress(92, "Extracting ffmpeg.exe into Bambu Status plugins...");

    let dest_dir = AppConfig::plugins_dir();
    std::fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("Failed to create plugins folder: {e}"))?;
    let dest_exe = dest_dir.join("ffmpeg.exe");
    let zip_path_clone = tmp_zip.clone();
    let dest_clone = dest_exe.clone();

    let extract_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let f = std::fs::File::open(&zip_path_clone)
            .map_err(|e| format!("Failed to open zip: {e}"))?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| format!("Invalid zip archive: {e}"))?;

        let mut target_index = None;
        for i in 0..archive.len() {
            if let Ok(entry) = archive.by_index(i) {
                let name = entry.name().to_ascii_lowercase();
                if name.ends_with("/bin/ffmpeg.exe") || name == "ffmpeg.exe" {
                    target_index = Some(i);
                    break;
                }
            }
        }

        let idx = target_index
            .ok_or_else(|| "ffmpeg.exe was not found inside the downloaded archive".to_string())?;
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("Failed reading archive entry: {e}"))?;
        let mut out = std::fs::File::create(&dest_clone)
            .map_err(|e| format!("Failed creating plugin ffmpeg.exe: {e}"))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("Failed extracting ffmpeg.exe: {e}"))?;
        Ok(())
    })
    .await
    .map_err(|e| format!("Extraction task failed: {e}"))?;

    let _ = std::fs::remove_file(&tmp_zip);
    extract_res?;

    on_progress(100, "FFmpeg camera plugin installed!");
    Ok(dest_exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_multiple_jpegs_from_mjpeg_stream() {
        let mut buf = vec![0x00, 0x11, 0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9, 0xFF, 0xD8, 0xAA, 0xFF, 0xD9, 0x99];
        let f1 = extract_next_jpeg(&mut buf).expect("first jpeg");
        assert_eq!(f1, vec![0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9]);
        let f2 = extract_next_jpeg(&mut buf).expect("second jpeg");
        assert_eq!(f2, vec![0xFF, 0xD8, 0xAA, 0xFF, 0xD9]);
        assert!(extract_next_jpeg(&mut buf).is_none());
    }
}
