use crate::cloud;
use crate::config::{AppConfig, CameraMode, ConnectionMode, PrinterConfig};
use crate::mqtt::{build_insecure_tls_config, TelemetryMap, UiNotifier};
use crate::telemetry::PrintState;
use chrono::Local;
use rustls::pki_types::ServerName;
use std::path::PathBuf;
use std::process::Command;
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

/// Background camera snapshot loop.
/// Designed for tiny footprint: fetches 1 JPEG frame on interval (or on manual trigger),
/// and pauses automatically when idle + popup closed if `smart_camera_pause` is enabled.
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
            // Manual-only mode: zero background polling, wait for manual refresh or config change
            tokio::select! {
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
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
                    if changed.is_err() {
                        break;
                    }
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
                update_camera_hint(&telemetry, &printer.id, "Camera snapshot disabled", false);
                continue;
            }

            // Smart resource saving: skip periodic capture when printer is idle and popup is closed
            if !is_manual && cfg.smart_camera_pause && !is_popup_open {
                let is_active = telemetry
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&printer.id).map(|t| {
                        matches!(t.state, PrintState::Running | PrintState::Prepare | PrintState::Pause)
                    }))
                    .unwrap_or(false);
                if !is_active {
                    continue;
                }
            }

            update_camera_hint(&telemetry, &printer.id, "Capturing snapshot...", true);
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
                        }
                    }
                }
                Err(hint) => {
                    update_camera_hint(&telemetry, &printer.id, &hint, false);
                }
            }
            notify_ui(None);
        }
    }
}

fn update_camera_hint(telemetry: &TelemetryMap, id: &str, hint: &str, fetching: bool) {
    if let Ok(mut map) = telemetry.lock() {
        if let Some(t) = map.get_mut(id) {
            t.camera.status_hint = hint.to_string();
            t.camera.fetching = fetching;
        }
    }
}

async fn capture_snapshot_for_printer(
    printer: &PrinterConfig,
    cfg: &AppConfig,
) -> Result<(Vec<u8>, String), String> {
    let has_lan_creds = !printer.ip.trim().is_empty() && !printer.access_code.trim().is_empty();

    let effective_mode = match printer.camera_mode {
        CameraMode::Auto => {
            if has_lan_creds {
                if printer.model.uses_rtsps() {
                    CameraMode::Rtsps322
                } else {
                    CameraMode::Tcp6000
                }
            } else if printer.connection == ConnectionMode::Cloud && cfg.cloud.is_signed_in() {
                CameraMode::CloudCover
            } else {
                return Err(
                    "Set Local IP & Access Code for live camera, or sign in to Cloud for cover preview"
                        .to_string(),
                );
            }
        }
        ref other => other.clone(),
    };

    match effective_mode {
        CameraMode::Tcp6000 => {
            if !has_lan_creds {
                return Err("Local IP & Access Code required for TCP :6000 camera".to_string());
            }
            let bytes = capture_tcp_6000_jpeg(printer.ip.trim(), printer.access_code.trim()).await?;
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
                return Err("Local IP & Access Code required for RTSPS :322 camera".to_string());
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
                    // Graceful fallback to Cloud print cover if signed in
                    if cfg.cloud.is_signed_in() {
                        if let Ok(bytes) = cloud::fetch_latest_task_cover_bytes(
                            &cfg.cloud.region,
                            &cfg.cloud.access_token,
                            printer.serial.trim(),
                        )
                        .await
                        {
                            return Ok((bytes, "Cloud Cover (no ffmpeg)".to_string()));
                        }
                    }
                    Err(err)
                }
            }
        }
        CameraMode::HttpUrl => {
            if printer.camera_url.trim().is_empty() {
                return Err("Custom snapshot URL is empty".to_string());
            }
            let bytes = capture_http_snapshot(printer.camera_url.trim()).await?;
            Ok((bytes, "HTTP".to_string()))
        }
        CameraMode::CloudCover => {
            if !cfg.cloud.is_signed_in() {
                return Err("Sign in to Bambu Cloud for print cover preview".to_string());
            }
            let bytes = cloud::fetch_latest_task_cover_bytes(
                &cfg.cloud.region,
                &cfg.cloud.access_token,
                printer.serial.trim(),
            )
            .await?;
            Ok((bytes, "Cloud Cover".to_string()))
        }
        CameraMode::Disabled | CameraMode::Auto => Err("Camera disabled".to_string()),
    }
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

    // Build 80-byte Bambu auth packet:
    // u32(0x40), u32(0x3000), u32(0), u32(0), [u8;32] "bblp", [u8;32] access_code
    let mut auth = [0u8; 80];
    auth[0..4].copy_from_slice(&0x40u32.to_le_bytes());
    auth[4..8].copy_from_slice(&0x3000u32.to_le_bytes());
    let user = b"bblp";
    auth[16..16 + user.len()].copy_from_slice(user);
    let pass = access_code.as_bytes();
    let pass_len = pass.len().min(32);
    auth[48..48 + pass_len].copy_from_slice(&pass[..pass_len]);

    stream
        .write_all(&auth)
        .await
        .map_err(|e| format!("Camera auth send failed: {e}"))?;

    // Read 16-byte frame header + payload (try up to 2 frames in case first is empty)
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
    let ffmpeg_bin = find_ffmpeg(custom_ffmpeg).ok_or_else(|| {
        "RTSPS :322 camera requires ffmpeg.exe in PATH or Settings".to_string()
    })?;

    let url = format!("rtsps://bblp:{access_code}@{ip}:322/streaming/live/1");

    let handle = tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&ffmpeg_bin);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-rtsp_transport",
            "tcp",
            "-i",
            &url,
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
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

pub fn find_ffmpeg(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.is_empty() {
        let p = PathBuf::from(custom_path);
        if p.exists() {
            return Some(p);
        }
    }
    // Check next to our executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("ffmpeg.exe");
            if local.exists() {
                return Some(local);
            }
        }
    }
    // Check PATH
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
