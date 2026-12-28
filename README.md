# Bambu Status — Lightweight Windows Tray Monitor for Bambu Lab Printers

A tiny, native Windows system tray application built in **Rust + Win32 + Direct2D** (~2.3 MB single `.exe`, ~2.6 MB private RAM) that shows live Bambu Studio telemetry for your Bambu Lab 3D printer(s) without keeping Bambu Studio open.

> **Testers, feedback & contributions are very welcome!**
> This project is actively tested on a Bambu Lab X2D, and I would love help testing it across other Bambu Lab models (**H2D, H2S, X1C/X1E, P1P/P1S/P2S, A1/A1 mini**), different AMS setups (**AMS, AMS Lite, AMS 2 Pro, AMS HT, Aux/External spools**), and firmware versions. Feel free to open an [Issue](../../issues) for bug reports or ideas, or submit a Pull Request with your own improvements, fixes, or translations!

## Highlights

- **Ultra-lightweight footprint**: Single native Windows executable (no Electron, no WebView2, no Python runtime). Releases GPU Direct2D resources whenever hidden and uses a single event-driven background I/O thread.
- **Full View & Compact View**: Switch between the full Bambu Studio-style dashboard and a sleek **Compact View** floating mini-widget with one click.
- **Stay on Top (Draggable Floating Widget)**: Pin the status window on top while you work, drag it by the header bar to any monitor or corner, and its position is remembered automatically.
- **All Bambu Lab models supported**: X2D / H2D (including dual-nozzle temperatures & active chamber heater), H2S, X1 / X1C / X1E, P1P / P1S / P2S, A1 / A1 mini.
- **Local LAN & Bambu Cloud**:
  - **Local LAN**: Read-only MQTT over TLS (`:8883`) with one-click **LAN Auto-Discovery** (SSDP UDP `:2021/:1990` + fast local `/24` TLS `:8883` certificate probe that even works across VLANs!).
  - **Bambu Cloud**: Global & China regions, supports email verification codes & 2FA, automatic bound printer import.
- **Rich Bambu Studio telemetry**:
  - Live progress bar, percentage, layer count (`current / total`), remaining time, local ETA, print stage (`Auto Bed Leveling`, `Changing Filament`, etc.), and speed profile (`Silent`, `Standard`, `Sport`, `Ludicrous` + `%`).
  - Temperatures: single or dual nozzles (with active nozzle indicator), heatbed, and chamber (including active heater target).
  - Fans & extras: Part, Aux, Chamber, and Heatbreak fans, Wi-Fi RSSI, chamber light, hotend size/material, SD/AI/Timelapse indicators, and HMS alert codes.
  - **AMS & Aux / External Filaments**: Visual color swatches (including split dual-color swatches), material type, remaining % bar, active loaded spool highlight, AMS humidity, temperature, drying timer (AMS 2 Pro / HT), and **Aux / External Spool** color & material (`vt_tray` & `vir_slot`).
- **Snapshot & Live Camera Preview**:
  - **One-click `Snapshot` ↔ `Live` toggle** right in the camera header! Live preview streams continuously only while the Full View popup is open, and immediately stops when hidden or switched to Compact View (0% idle CPU).
  - **Built-in Private FFmpeg Plugin Installer**: For RTSPS printers (**X2D / H2D / H2S / X1C / X1E / P2S**), click **Install Camera Plugin (FFmpeg)** directly in the app or Settings to automatically download and extract only `ffmpeg.exe` into `%APPDATA%\BambuStatus\plugins\` (private to Bambu Status — no system PATH pollution).
  - **P1P / P1S / A1 / A1 mini**: Native pure-Rust live & snapshot TLS JPEG stream on TCP port `6000` (zero external tools needed).
  - **In-app Local Video Setup Guide (`?`)**: Built-in step-by-step instructions for enabling **LAN Only Preview / LAN Mode Liveview** over your home Wi-Fi/LAN on the printer touchscreen (`Settings → LAN Only` / `Settings → General` depending on firmware).
    > **Note (Single Stream Limit):** Bambu Lab printers generally only allow **one active live camera stream at a time**. If live video doesn't start, make sure live preview isn't already open in Bambu Studio, Bambu Handy, or Home Assistant!
  - **Cloud Cover Fallback & Custom HTTP URL**: Falls back to Bambu Cloud print preview when local camera isn't configured, or use any custom HTTP snapshot URL (e.g., `go2rtc`).
  - **Snapshot Frequency Presets**: Choose `Manual only (Off)`, `10s`, `30s`, `1m`, `2m`, `5m`, `10m`, `15m`, or `30m`, plus smart power-saving when idle and hidden.
- **Windows Integration**:
  - Dynamic tray icon with live progress ring, color-coded status, and hover tooltip.
  - Optional Windows notifications when prints finish, pause, fail, or raise an HMS alert.
  - One-click **Start with Windows** (`HKCU\...\Run`, no admin rights required).
- **Easy i18n / Translations**:
  - Defaults to **English (`en`)**, includes **Norwegian Bokmål (`nb`)** out of the box.
  - Drop any `<lang>.json` file (copied from [`locales/en.json`](locales/en.json)) into a `locales/` folder next to `bambu-status.exe` (or in `%APPDATA%\BambuStatus\locales\`) and select it in Settings — no recompilation needed!

## Download (Windows)

Don't want to compile from source? Download the latest prebuilt **`bambu-status.exe`** or **`bambu-status-windows-x64.zip`** from the [Releases](../../releases) page!

- Portable, single-file native Windows executable (~2.4 MB, no installer or runtime required).
- For live RTSPS camera preview on X2D / H2D / X1 / P2S, use the built-in **Install FFmpeg Plugin** button inside Settings.

## Building from Source

Requires the [Rust toolchain](https://rustup.rs/) on Windows 10/11:

```powershell
cargo build --release
```

The standalone executable will be built at `target\release\bambu-status.exe`.

## Configuration

Settings are saved to `%APPDATA%\BambuStatus\config.json` (or `config.json` next to `bambu-status.exe` for portable mode).

On first launch, **Demo Mode** is enabled so you can immediately preview the UI. Click **Settings** in the popup or right-click the tray icon to connect via **Bambu Cloud** or **Local LAN** (using **Scan LAN / Probe IP**).

## Contributing & Testing Welcome

Contributions of all kinds are warmly welcomed:

- **Model & firmware testing**: Try it on your A1, A1 mini, P1P, P1S, P2S, X1C, X1E, H2D, H2S, or X2D and open an issue if any sensor, fan, AMS/Aux slot, or camera mode behaves differently on your firmware.
- **New translations**: Copy [`locales/en.json`](locales/en.json) to `locales/<code>.json`, translate the strings, and open a Pull Request.
- **Feature improvements & bug fixes**: Fork the repo, create a feature branch, run `cargo test` and `cargo build --release`, and submit a Pull Request!

## Porting to macOS / Linux (Forks & PRs Welcome!)

v1 is built specifically with native Windows APIs (`Win32` + `Direct2D` + `DirectWrite` + `WIC`) to keep the footprint under ~2.5 MB RAM and ~2.4 MB disk with zero Electron/WebView overhead.

However, the codebase is cleanly separated so that **the entire Bambu Lab backend is already pure, cross-platform Rust**:

| Layer | Files | Cross-platform? |
| :--- | :--- | :--- |
| **Bambu MQTT & Telemetry** | `src/telemetry.rs`, `src/mqtt.rs` | Yes (pure Rust + `rumqttc` + `rustls`) |
| **Bambu Cloud API (Login + 2FA + Devices)** | `src/cloud.rs` | Yes (pure Rust + `reqwest`) |
| **LAN Discovery (SSDP + TLS `:8883` probe)** | `src/discovery.rs` | Yes (pure Rust + `socket2` + `tokio-rustls`) |
| **Camera (TCP `:6000` + RTSPS FFmpeg)** | `src/camera.rs` | Mostly yes *(replace `CREATE_NO_WINDOW` / `.exe` path & plugin download URL for macOS/Linux)* |
| **Config & i18n** | `src/config.rs`, `src/i18n.rs`, `locales/*.json` | Mostly yes *(update `AppConfig::config_dir()` to `~/Library/Application Support/BambuStatus` on macOS or `$XDG_CONFIG_HOME/bambu-status` on Linux)* |
| **UI, Tray & Startup** | `src/main.rs`, `src/flyout.rs`, `src/settings_ui.rs`, `src/tray_icon.rs`, `src/startup.rs` | **Windows-only** (replace per platform) |

### What's needed to port to macOS or Linux

1. **Extract or reuse the core modules** (`telemetry`, `mqtt`, `cloud`, `discovery`, `camera`, `config`, `i18n`) — ideally into a shared `lib.rs` or workspace crate (`bambu-core`).
2. **Replace the 5 OS/UI modules** behind `#[cfg(target_os = "...")]`:
   - **Tray / Menu Bar (`tray_icon.rs`)**:
     - *macOS:* `NSStatusItem` (via `objc2-app-kit` / `tray-icon` crate) + `NSMenu` / `NSPopover`.
     - *Linux:* StatusNotifierItem / AppIndicator (`ksni` or `tray-icon` crate).
   - **Status Popup & Settings UI (`flyout.rs`, `settings_ui.rs`, `main.rs`)**:
     - *macOS:* Native AppKit / SwiftUI popover (via FFI/UniFFI) or lightweight Rust UI (`iced` / `slint` / `egui`).
     - *Linux:* GTK4 (`gtk4-rs`), `slint`, or `egui`.
   - **Auto-start on login (`startup.rs`)**:
     - *macOS:* `SMAppService` or `~/Library/LaunchAgents/com.bambustatus.app.plist`.
     - *Linux:* XDG autostart `.desktop` entry in `~/.config/autostart/bambu-status.desktop`.
   - **Config & FFmpeg paths (`config.rs`, `camera.rs`)**:
     - Use standard OS config directories and check `ffmpeg` in `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, or download static macOS/Linux FFmpeg builds.

If you create a macOS or Linux fork (or want to contribute cross-platform support upstream), feel free to open an Issue or PR — I'd love to link to community ports or merge shared core refactoring!

## Roadmap — v2 (Print Farm Edition)

v1 already supports multiple printers via tabs at the top of the window. Planned enhancements for **v2** targeting multi-printer farms:

- **Farm Overview Grid**: Compact multi-printer dashboard showing all printers side-by-side (progress, ETA, active filament, temperatures, and alerts at a glance).
- **Per-Printer Pinned Mini-Widgets**: Pin multiple compact printer cards simultaneously on a secondary monitor.
- **Batch LAN Discovery & Grouping**: One-click import of all printers discovered via SSDP/Cloud with custom farm tags/groups.
- **Aggregate Tray Badge & Smart Alert Routing**: Show active print count and highlight whichever printer finishes next or raises an HMS alert.

## License

MIT — see [`LICENSE`](LICENSE).
