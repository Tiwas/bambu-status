use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    Lan,
    Cloud,
}

impl Default for ConnectionMode {
    fn default() -> Self {
        Self::Lan
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrinterModel {
    H2D,
    X2D,
    H2S,
    X1C,
    X1E,
    X1,
    P2S,
    P1S,
    P1P,
    A1,
    A1Mini,
    Other,
}

impl Default for PrinterModel {
    fn default() -> Self {
        Self::H2D
    }
}

impl PrinterModel {
    pub const ALL: &'static [PrinterModel] = &[
        PrinterModel::H2D,
        PrinterModel::X2D,
        PrinterModel::H2S,
        PrinterModel::X1C,
        PrinterModel::X1E,
        PrinterModel::X1,
        PrinterModel::P2S,
        PrinterModel::P1S,
        PrinterModel::P1P,
        PrinterModel::A1,
        PrinterModel::A1Mini,
        PrinterModel::Other,
    ];

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::H2D => "H2D",
            Self::X2D => "X2D",
            Self::H2S => "H2S",
            Self::X1C => "X1C",
            Self::X1E => "X1E",
            Self::X1 => "X1",
            Self::P2S => "P2S",
            Self::P1S => "P1S",
            Self::P1P => "P1P",
            Self::A1 => "A1",
            Self::A1Mini => "A1 mini",
            Self::Other => "Other",
        }
    }

    pub fn from_model_str(s: &str) -> Self {
        let u = s.to_uppercase();
        if u.contains("X2D") || u.contains("20P") {
            Self::X2D
        } else if u.contains("H2D") || u.contains("O1D") {
            Self::H2D
        } else if u.contains("H2S") {
            Self::H2S
        } else if u.contains("X1E") {
            Self::X1E
        } else if u.contains("X1C") || u.contains("BL-P001") {
            Self::X1C
        } else if u.contains("X1") {
            Self::X1
        } else if u.contains("P2S") {
            Self::P2S
        } else if u.contains("P1S") || u.contains("C12") {
            Self::P1S
        } else if u.contains("P1P") || u.contains("C11") {
            Self::P1P
        } else if u.contains("A1 MINI") || u.contains("A1MINI") || u.contains("N1") {
            Self::A1Mini
        } else if u.contains("A1") || u.contains("N2S") {
            Self::A1
        } else {
            Self::Other
        }
    }

    /// True if this printer family uses RTSPS on port 322 (Linux-based printers).
    pub fn uses_rtsps(&self) -> bool {
        matches!(
            self,
            Self::H2D | Self::X2D | Self::H2S | Self::X1C | Self::X1E | Self::X1 | Self::P2S
        )
    }

    /// True if this printer family has dual nozzles.
    pub fn is_dual_nozzle(&self) -> bool {
        matches!(self, Self::H2D | Self::X2D)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CameraMode {
    Auto,
    Rtsps322,
    Tcp6000,
    HttpUrl,
    CloudCover,
    Disabled,
}

impl Default for CameraMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl CameraMode {
    pub const ALL: &'static [CameraMode] = &[
        CameraMode::Auto,
        CameraMode::Rtsps322,
        CameraMode::Tcp6000,
        CameraMode::HttpUrl,
        CameraMode::CloudCover,
        CameraMode::Disabled,
    ];

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Auto => "Auto (RTSPS 322 / TCP 6000)",
            Self::Rtsps322 => "RTSPS :322 (X1 / H2 / X2)",
            Self::Tcp6000 => "TCP :6000 JPEG (P1 / A1)",
            Self::HttpUrl => "Custom HTTP Snapshot URL",
            Self::CloudCover => "Cloud Job Cover Preview",
            Self::Disabled => "Disabled",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudRegion {
    Global,
    China,
}

impl Default for CloudRegion {
    fn default() -> Self {
        Self::Global
    }
}

impl CloudRegion {
    pub fn api_base(&self) -> &'static str {
        match self {
            Self::Global => "https://api.bambulab.com",
            Self::China => "https://api.bambulab.cn",
        }
    }

    pub fn mqtt_host(&self) -> &'static str {
        match self {
            Self::Global => "us.mqtt.bambulab.com",
            Self::China => "cn.mqtt.bambulab.com",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Global => "Global / Europe / US",
            Self::China => "China (CN)",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CloudAccount {
    pub region: CloudRegion,
    pub email: String,
    pub uid: String,
    pub access_token: String,
}

impl CloudAccount {
    pub fn is_signed_in(&self) -> bool {
        !self.uid.is_empty() && !self.access_token.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrinterConfig {
    pub id: String,
    pub name: String,
    pub model: PrinterModel,
    pub connection: ConnectionMode,
    pub ip: String,
    pub serial: String,
    pub access_code: String,
    #[serde(default)]
    pub camera_mode: CameraMode,
    #[serde(default)]
    pub camera_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_language")]
    pub language: String,
    /// Snapshot refresh interval in seconds. `0` = manual refresh only.
    #[serde(default = "default_snapshot_interval")]
    pub snapshot_interval_secs: u64,
    /// When true, streams continuous live camera preview while the full popup is visible.
    #[serde(default)]
    pub camera_live: bool,
    #[serde(default = "default_true")]
    pub smart_camera_pause: bool,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default)]
    pub stay_on_top: bool,
    #[serde(default)]
    pub compact_view: bool,
    #[serde(default)]
    pub pinned_x: Option<i32>,
    #[serde(default)]
    pub pinned_y: Option<i32>,
    /// Optional per-printer saved window positions `(x, y)` for multi-printer floating windows.
    #[serde(default)]
    pub printer_positions: HashMap<String, (i32, i32)>,
    #[serde(default)]
    pub window_width: Option<i32>,
    #[serde(default)]
    pub window_height: Option<i32>,
    #[serde(default)]
    pub ffmpeg_path: String,
    #[serde(default)]
    pub demo_mode: bool,
    #[serde(default)]
    pub active_printer_index: usize,
    #[serde(default)]
    pub cloud: CloudAccount,
    #[serde(default)]
    pub printers: Vec<PrinterConfig>,
}

fn default_language() -> String {
    "en".to_string()
}

fn default_snapshot_interval() -> u64 {
    30
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: default_language(),
            snapshot_interval_secs: default_snapshot_interval(),
            camera_live: false,
            smart_camera_pause: true,
            notifications_enabled: true,
            stay_on_top: false,
            compact_view: false,
            pinned_x: None,
            pinned_y: None,
            printer_positions: HashMap::new(),
            window_width: None,
            window_height: None,
            ffmpeg_path: String::new(),
            demo_mode: true, // Starts in Demo Mode until user adds a printer
            active_printer_index: 0,
            cloud: CloudAccount::default(),
            printers: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        // Portable mode: if config.json exists next to the executable, use exe dir
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                if dir.join("config.json").exists() {
                    return dir.to_path_buf();
                }
            }
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("BambuStatus");
        }
        PathBuf::from(".")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn plugins_dir() -> PathBuf {
        Self::config_dir().join("plugins")
    }

    pub fn locale_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                dirs.push(dir.join("locales"));
            }
        }
        dirs.push(Self::config_dir().join("locales"));
        dirs.push(PathBuf::from("locales"));
        dirs
    }

    pub fn dedupe_printers(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        self.printers.retain(|p| {
            let key = p.serial.trim().to_ascii_uppercase();
            if key.is_empty() || seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        });
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
                cfg.dedupe_printers();
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let mut clean = self.clone();
        clean.dedupe_printers();
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(&clean)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        fs::write(&path, json).map_err(|e| format!("Failed to write config: {e}"))?;
        Ok(())
    }
}
