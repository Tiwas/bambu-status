use crate::config::{ConnectionMode, PrinterModel};
use crate::i18n::I18n;
use chrono::{DateTime, Duration, Local};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrintState {
    Offline,
    Idle,
    Prepare,
    Running,
    Pause,
    Finish,
    Failed,
}

impl Default for PrintState {
    fn default() -> Self {
        Self::Offline
    }
}

impl PrintState {
    pub fn from_gcode_state(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "RUNNING" | "RUNNABLE" => Self::Running,
            "PREPARE" => Self::Prepare,
            "PAUSE" | "PAUSED" => Self::Pause,
            "FINISH" | "FINISHED" => Self::Finish,
            "FAILED" => Self::Failed,
            "IDLE" | "SLICING" => Self::Idle,
            _ => Self::Idle,
        }
    }

    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::Offline => "status.offline",
            Self::Idle => "status.idle",
            Self::Prepare => "status.prepare",
            Self::Running => "status.running",
            Self::Pause => "status.pause",
            Self::Finish => "status.finish",
            Self::Failed => "status.failed",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TempReading {
    pub current: f32,
    pub target: f32,
}

#[derive(Clone, Debug, Default)]
pub struct NozzleInfo {
    pub id: u8,
    pub temp: TempReading,
    pub diameter: String,
    pub nozzle_type: String,
    pub active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FilamentTray {
    pub id: u8,
    pub material: String,
    pub sub_brand: String,
    pub name: String,
    pub info_idx: String,
    /// Primary color as 0xRRGGBB (alpha ignored for swatch). None if empty/unset.
    pub color_rgb: Option<u32>,
    /// Optional secondary color for dual-color / gradient filaments.
    pub color2_rgb: Option<u32>,
    /// Remaining percentage 0..=100, or None if unknown / non-RFID.
    pub remain_pct: Option<i32>,
    pub temp_min: Option<u16>,
    pub temp_max: Option<u16>,
    pub bed_temp: Option<u16>,
    pub k_factor: Option<f32>,
    pub diameter_mm: Option<f32>,
    pub weight_g: Option<u16>,
    pub drying_temp: Option<u16>,
    pub drying_time_h: Option<u16>,
}

impl FilamentTray {
    pub fn is_empty(&self) -> bool {
        self.material.is_empty() && self.sub_brand.is_empty() && self.color_rgb.is_none()
    }

    pub fn is_empty_external(&self) -> bool {
        self.material.is_empty() && self.sub_brand.is_empty()
    }

    pub fn display_profile(&self) -> String {
        if !self.sub_brand.is_empty() {
            return self.sub_brand.clone();
        }
        if let Some(preset) = preset_name_from_idx(&self.info_idx) {
            return preset.to_string();
        }
        if !self.material.is_empty() {
            return self.material.clone();
        }
        "?".to_string()
    }

    pub fn display_color_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        if let Some(rgb) = self.color_rgb {
            return color_name_from_rgb(rgb).to_string();
        }
        String::new()
    }
}

#[derive(Clone, Debug, Default)]
pub struct AmsUnit {
    pub id: u8,
    /// Humidity index 1..=5 (5 = driest in Bambu Studio).
    pub humidity_level: Option<u8>,
    /// Raw relative humidity percentage if provided.
    pub humidity_pct: Option<u8>,
    pub temp_c: Option<f32>,
    /// Active drying minutes remaining (AMS 2 Pro / AMS HT).
    pub dry_time_mins: Option<u32>,
    pub trays: Vec<FilamentTray>,
}

#[derive(Clone, Debug)]
pub struct HmsAlert {
    pub code: String,
    pub severity: u8, // 1=fatal, 2=serious, 3=common, 4=info
}

#[derive(Clone, Debug, Default)]
pub struct CameraSnapshot {
    pub jpeg_bytes: Vec<u8>,
    pub updated_at: Option<DateTime<Local>>,
    pub source_label: String,
    pub status_hint: String,
    pub fetching: bool,
    pub is_live_streaming: bool,
    pub needs_ffmpeg: bool,
    pub install_progress_pct: Option<u8>,
    pub install_status: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PrinterTelemetry {
    pub printer_id: String,
    pub name: String,
    pub model: PrinterModel,
    pub connection_mode: ConnectionMode,
    pub is_demo: bool,

    pub connected: bool,
    pub connection_error: Option<String>,
    pub last_update: Option<DateTime<Local>>,

    pub state: PrintState,
    pub stage_code: i32,
    pub subtask_name: String,
    pub gcode_file: String,
    pub progress_pct: u8,
    pub remaining_mins: u32,
    pub layer_num: u32,
    pub total_layers: u32,

    /// Speed profile: 1=Silent, 2=Standard, 3=Sport, 4=Ludicrous
    pub speed_level: u8,
    /// Speed magnitude percentage (e.g. 50, 100, 124, 166)
    pub speed_mag: u16,

    /// Primary nozzle (single-nozzle printers, or currently active nozzle on dual-nozzle)
    pub nozzle: TempReading,
    /// Optional dual-nozzle array (populated for H2D / X2D)
    pub nozzles: Vec<NozzleInfo>,
    pub active_nozzle_idx: Option<u8>,
    pub nozzle_diameter: String,
    pub nozzle_type: String,

    pub bed: TempReading,
    pub chamber: TempReading,
    pub has_chamber_sensor: bool,

    /// Fan speeds normalized 0..=100%
    pub part_fan_pct: u8,
    pub aux_fan_pct: u8,
    pub chamber_fan_pct: u8,
    pub heatbreak_fan_pct: u8,

    pub wifi_signal: String,
    pub chamber_light_on: Option<bool>,
    pub sdcard_present: Option<bool>,
    pub timelapse_enabled: Option<bool>,
    pub spaghetti_detector: Option<bool>,

    pub ams_units: Vec<AmsUnit>,
    pub external_spools: Vec<FilamentTray>,
    /// Global active tray index: 0..15 for AMS slots (unit*4 + slot), 254/253 = external/aux spool, 255 = none
    pub active_tray: Option<u16>,

    pub hms_alerts: Vec<HmsAlert>,
    pub print_error: u64,

    pub camera: CameraSnapshot,
}

impl PrinterTelemetry {
    pub fn new(
        printer_id: String,
        name: String,
        model: PrinterModel,
        connection_mode: ConnectionMode,
    ) -> Self {
        let has_chamber_sensor = matches!(
            model,
            PrinterModel::H2D
                | PrinterModel::X2D
                | PrinterModel::H2S
                | PrinterModel::X1C
                | PrinterModel::X1E
                | PrinterModel::P2S
        );
        let nozzles = if model.is_dual_nozzle() {
            vec![
                NozzleInfo {
                    id: 0,
                    active: true,
                    ..Default::default()
                },
                NozzleInfo {
                    id: 1,
                    active: false,
                    ..Default::default()
                },
            ]
        } else {
            Vec::new()
        };
        Self {
            printer_id,
            name,
            model,
            connection_mode,
            is_demo: false,
            connected: false,
            connection_error: None,
            last_update: None,
            state: PrintState::Offline,
            stage_code: -1,
            subtask_name: String::new(),
            gcode_file: String::new(),
            progress_pct: 0,
            remaining_mins: 0,
            layer_num: 0,
            total_layers: 0,
            speed_level: 2,
            speed_mag: 100,
            nozzle: TempReading::default(),
            nozzles,
            active_nozzle_idx: None,
            nozzle_diameter: String::new(),
            nozzle_type: String::new(),
            bed: TempReading::default(),
            chamber: TempReading::default(),
            has_chamber_sensor,
            part_fan_pct: 0,
            aux_fan_pct: 0,
            chamber_fan_pct: 0,
            heatbreak_fan_pct: 0,
            wifi_signal: String::new(),
            chamber_light_on: None,
            sdcard_present: None,
            timelapse_enabled: None,
            spaghetti_detector: None,
            ams_units: Vec::new(),
            external_spools: Vec::new(),
            active_tray: None,
            hms_alerts: Vec::new(),
            print_error: 0,
            camera: CameraSnapshot::default(),
        }
    }

    /// Generates a rich demo H2D / X2D telemetry state so users can preview the full UI immediately.
    pub fn demo() -> Self {
        let mut t = Self::new(
            "demo-h2d".to_string(),
            "Bambu X2D / H2D (Demo)".to_string(),
            PrinterModel::X2D,
            ConnectionMode::Lan,
        );
        t.is_demo = true;
        t.connected = true;
        t.last_update = Some(Local::now());
        t.state = PrintState::Running;
        t.stage_code = 0;
        t.subtask_name = "Voron_Cable_Chain_MultiColor.3mf".to_string();
        t.progress_pct = 64;
        t.remaining_mins = 74;
        t.layer_num = 192;
        t.total_layers = 300;
        t.speed_level = 3; // Sport
        t.speed_mag = 124;
        t.nozzle = TempReading {
            current: 220.4,
            target: 220.0,
        };
        t.nozzles = vec![
            NozzleInfo {
                id: 0,
                temp: TempReading {
                    current: 220.4,
                    target: 220.0,
                },
                diameter: "0.4".to_string(),
                nozzle_type: "hardened_steel".to_string(),
                active: true,
            },
            NozzleInfo {
                id: 1,
                temp: TempReading {
                    current: 175.0,
                    target: 175.0,
                },
                diameter: "0.4".to_string(),
                nozzle_type: "hardened_steel".to_string(),
                active: false,
            },
        ];
        t.active_nozzle_idx = Some(0);
        t.nozzle_diameter = "0.4".to_string();
        t.nozzle_type = "hardened_steel".to_string();
        t.bed = TempReading {
            current: 60.1,
            target: 60.0,
        };
        t.chamber = TempReading {
            current: 42.3,
            target: 45.0,
        };
        t.has_chamber_sensor = true;
        t.part_fan_pct = 80;
        t.aux_fan_pct = 50;
        t.chamber_fan_pct = 40;
        t.heatbreak_fan_pct = 100;
        t.wifi_signal = "-48dBm".to_string();
        t.chamber_light_on = Some(true);
        t.sdcard_present = Some(true);
        t.timelapse_enabled = Some(true);
        t.spaghetti_detector = Some(true);
        t.active_tray = Some(1);
        t.ams_units = vec![
            AmsUnit {
                id: 0,
                humidity_level: Some(4),
                humidity_pct: Some(18),
                temp_c: Some(26.4),
                dry_time_mins: None,
                trays: vec![
                    FilamentTray {
                        id: 0,
                        material: "PLA".to_string(),
                        sub_brand: "PLA Matte".to_string(),
                        name: "Charcoal".to_string(),
                        info_idx: "GFA01".to_string(),
                        color_rgb: Some(0x2B2D30),
                        remain_pct: Some(82),
                        temp_min: Some(190),
                        temp_max: Some(230),
                        bed_temp: Some(55),
                        k_factor: Some(0.020),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 1,
                        material: "PLA".to_string(),
                        sub_brand: "PLA Basic".to_string(),
                        name: "Bambu Green".to_string(),
                        info_idx: "GFA00".to_string(),
                        color_rgb: Some(0x00AE42),
                        remain_pct: Some(58),
                        temp_min: Some(190),
                        temp_max: Some(230),
                        bed_temp: Some(55),
                        k_factor: Some(0.020),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 2,
                        material: "PETG".to_string(),
                        sub_brand: "PETG HF".to_string(),
                        name: "Signal Orange".to_string(),
                        info_idx: "GFG02".to_string(),
                        color_rgb: Some(0xFF6A13),
                        remain_pct: Some(91),
                        temp_min: Some(230),
                        temp_max: Some(260),
                        bed_temp: Some(70),
                        k_factor: Some(0.030),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 3,
                        material: "PLA".to_string(),
                        sub_brand: "PLA Silk Dual".to_string(),
                        name: "Gold / Blue".to_string(),
                        info_idx: "GFA05".to_string(),
                        color_rgb: Some(0xE6B422),
                        color2_rgb: Some(0x2563EB),
                        remain_pct: Some(34),
                        temp_min: Some(210),
                        temp_max: Some(230),
                        bed_temp: Some(55),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                ],
            },
            AmsUnit {
                id: 1,
                humidity_level: Some(5),
                humidity_pct: Some(12),
                temp_c: Some(44.8),
                dry_time_mins: Some(145),
                trays: vec![
                    FilamentTray {
                        id: 0,
                        material: "ABS".to_string(),
                        sub_brand: "ABS-GF".to_string(),
                        name: "Titanium Gray".to_string(),
                        info_idx: "GFB50".to_string(),
                        color_rgb: Some(0x7A828E),
                        remain_pct: Some(76),
                        temp_min: Some(240),
                        temp_max: Some(270),
                        bed_temp: Some(90),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 1,
                        material: "Support".to_string(),
                        sub_brand: "Support for PLA".to_string(),
                        name: "White".to_string(),
                        info_idx: "GFS00".to_string(),
                        color_rgb: Some(0xF1F5F9),
                        remain_pct: Some(64),
                        temp_min: Some(190),
                        temp_max: Some(220),
                        bed_temp: Some(55),
                        diameter_mm: Some(1.75),
                        weight_g: Some(500),
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 2,
                        ..Default::default()
                    },
                    FilamentTray {
                        id: 3,
                        material: "PAHT-CF".to_string(),
                        sub_brand: "PAHT-CF".to_string(),
                        name: "Carbon Black".to_string(),
                        info_idx: "GFN04".to_string(),
                        color_rgb: Some(0x18181B),
                        remain_pct: Some(45),
                        temp_min: Some(260),
                        temp_max: Some(290),
                        bed_temp: Some(100),
                        diameter_mm: Some(1.75),
                        weight_g: Some(1000),
                        ..Default::default()
                    },
                ],
            },
        ];
        t.external_spools = vec![FilamentTray {
            id: 254,
            material: "TPU 95A".to_string(),
            sub_brand: "TPU 95A HF".to_string(),
            name: "Crimson Red".to_string(),
            info_idx: "GFU01".to_string(),
            color_rgb: Some(0xDC2626),
            temp_min: Some(220),
            temp_max: Some(240),
            bed_temp: Some(35),
            k_factor: Some(0.040),
            diameter_mm: Some(1.75),
            weight_g: Some(1000),
            drying_temp: Some(70),
            drying_time_h: Some(8),
            ..Default::default()
        }];
        t.camera.status_hint = "Demo mode — configure your printer in Settings".to_string();
        t
    }

    pub fn display_job_name(&self, i18n: &I18n) -> String {
        if !self.subtask_name.is_empty() {
            return self.subtask_name.clone();
        }
        if !self.gcode_file.is_empty() {
            return self
                .gcode_file
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&self.gcode_file)
                .to_string();
        }
        i18n.t("label.no_job").to_string()
    }

    pub fn format_remaining(&self) -> String {
        if self.remaining_mins == 0 {
            return "--".to_string();
        }
        let h = self.remaining_mins / 60;
        let m = self.remaining_mins % 60;
        if h > 0 {
            format!("{h}h {m:02}m")
        } else {
            format!("{m}m")
        }
    }

    pub fn format_eta(&self) -> String {
        if self.remaining_mins == 0 || !matches!(self.state, PrintState::Running | PrintState::Prepare)
        {
            return "--:--".to_string();
        }
        let eta = Local::now() + Duration::minutes(self.remaining_mins as i64);
        eta.format("%H:%M").to_string()
    }

    pub fn speed_label<'a>(&self, i18n: &'a I18n) -> &'a str {
        match self.speed_level {
            1 => i18n.t("speed.silent"),
            2 => i18n.t("speed.standard"),
            3 => i18n.t("speed.sport"),
            4 => i18n.t("speed.ludicrous"),
            _ => i18n.t("speed.standard"),
        }
    }

    pub fn stage_label<'a>(&self, i18n: &'a I18n) -> &'a str {
        match self.stage_code {
            0 => i18n.t("stage.printing"),
            1 => i18n.t("stage.auto_bed_leveling"),
            2 => i18n.t("stage.heatbed_preheating"),
            3 => i18n.t("stage.sweeping_xy"),
            4 => i18n.t("stage.changing_filament"),
            5 => i18n.t("stage.m400_pause"),
            6 => i18n.t("stage.paused_filament_runout"),
            7 => i18n.t("stage.heating_hotend"),
            8 => i18n.t("stage.calibrating_extrusion"),
            9 => i18n.t("stage.scanning_bed"),
            10 => i18n.t("stage.inspecting_first_layer"),
            11 => i18n.t("stage.identifying_plate"),
            12 => i18n.t("stage.calibrating_lidar"),
            13 => i18n.t("stage.homing"),
            14 => i18n.t("stage.cleaning_nozzle"),
            15 => i18n.t("stage.checking_extruder"),
            16 => i18n.t("stage.paused_user"),
            17 => i18n.t("stage.front_cover_falling"),
            19 => i18n.t("stage.calibrating_flow"),
            20 => i18n.t("stage.paused_nozzle_temp"),
            21 => i18n.t("stage.paused_bed_temp"),
            22 => i18n.t("stage.unloading_filament"),
            24 => i18n.t("stage.loading_filament"),
            25 => i18n.t("stage.motor_noise_cal"),
            26 => i18n.t("stage.paused_ams_lost"),
            27 => i18n.t("stage.paused_heatbreak_fan"),
            28 => i18n.t("stage.paused_chamber_temp"),
            29 => i18n.t("stage.cooling_chamber"),
            30 => i18n.t("stage.paused_gcode"),
            32 => i18n.t("stage.nozzle_covered"),
            33 => i18n.t("stage.cutter_error"),
            34 => i18n.t("stage.first_layer_error"),
            35 => i18n.t("stage.nozzle_clog"),
            255 | -1 => i18n.t(self.state.i18n_key()),
            _ => i18n.t(self.state.i18n_key()),
        }
    }

    pub fn format_tooltip(&self, i18n: &I18n) -> String {
        let state_str = i18n.t(self.state.i18n_key());
        if !self.connected && !self.is_demo {
            return format!("{} - {}", self.name, state_str);
        }
        let mut tip = match self.state {
            PrintState::Running | PrintState::Prepare | PrintState::Pause => {
                format!(
                    "{}: {} {}% ({})\nN:{:.0}° B:{:.0}°",
                    self.name,
                    state_str,
                    self.progress_pct,
                    self.format_remaining(),
                    self.nozzle.current,
                    self.bed.current
                )
            }
            _ => {
                format!(
                    "{}: {}\nN:{:.0}° B:{:.0}°",
                    self.name, state_str, self.nozzle.current, self.bed.current
                )
            }
        };
        if self.has_chamber_sensor && self.chamber.current > 0.1 {
            tip.push_str(&format!(" C:{:.0}°", self.chamber.current));
        }
        if tip.chars().count() > 120 {
            tip = tip.chars().take(120).collect();
        }
        tip
    }

    /// Merges an incoming Bambu Lab MQTT JSON message into this telemetry snapshot.
    /// Returns true if meaningful state fields were updated.
    pub fn merge_mqtt_json(&mut self, payload: &[u8]) -> bool {
        let Ok(root) = serde_json::from_slice::<Value>(payload) else {
            return false;
        };
        let Some(p) = root.get("print") else {
            return false;
        };
        let Some(obj) = p.as_object() else {
            return false;
        };

        self.connected = true;
        self.connection_error = None;
        self.last_update = Some(Local::now());

        if let Some(s) = obj.get("gcode_state").and_then(|v| v.as_str()) {
            self.state = PrintState::from_gcode_state(s);
        }
        if let Some(v) = json_i64(obj.get("stg_cur")) {
            self.stage_code = v as i32;
        }
        if let Some(s) = obj.get("subtask_name").and_then(|v| v.as_str()) {
            self.subtask_name = s.to_string();
        }
        if let Some(s) = obj.get("gcode_file").and_then(|v| v.as_str()) {
            self.gcode_file = s.to_string();
        }
        if let Some(v) = json_i64(obj.get("mc_percent")) {
            self.progress_pct = v.clamp(0, 100) as u8;
        }
        if let Some(v) = json_i64(obj.get("mc_remaining_time")) {
            self.remaining_mins = v.max(0) as u32;
        }
        if let Some(v) = json_i64(obj.get("layer_num")) {
            self.layer_num = v.max(0) as u32;
        }
        if let Some(v) = json_i64(obj.get("total_layer_num")) {
            self.total_layers = v.max(0) as u32;
        }
        if let Some(v) = json_i64(obj.get("spd_lvl")) {
            self.speed_level = v.clamp(1, 4) as u8;
        }
        if let Some(v) = json_i64(obj.get("spd_mag")) {
            self.speed_mag = v.clamp(1, 300) as u16;
        }

        // Standard single-nozzle / primary temperatures
        if let Some(v) = json_f32(obj.get("nozzle_temper")) {
            self.nozzle.current = v;
        }
        if let Some(v) = json_f32(obj.get("nozzle_target_temper")) {
            self.nozzle.target = v;
        }
        if let Some(v) = json_f32(obj.get("bed_temper")) {
            self.bed.current = v;
        }
        if let Some(v) = json_f32(obj.get("bed_target_temper")) {
            self.bed.target = v;
        }
        if let Some(v) = json_f32(obj.get("chamber_temper")) {
            self.chamber.current = v;
            self.has_chamber_sensor = true;
        }
        if let Some(v) = json_f32(obj.get("chamber_target_temper")) {
            self.chamber.target = v;
            self.has_chamber_sensor = true;
        }

        // Flat dual-nozzle fields (if firmware emits nozzle_temper_1 / nozzle_temper_2)
        if obj.contains_key("nozzle_temper_1") || obj.contains_key("nozzle_temper_2") {
            self.ensure_nozzle_slots(2);
            if let Some(v) = json_f32(obj.get("nozzle_temper_1")) {
                self.nozzles[0].temp.current = v;
            }
            if let Some(v) = json_f32(obj.get("nozzle_target_temper_1")) {
                self.nozzles[0].temp.target = v;
            }
            if let Some(v) = json_f32(obj.get("nozzle_temper_2")) {
                self.nozzles[1].temp.current = v;
            }
            if let Some(v) = json_f32(obj.get("nozzle_target_temper_2")) {
                self.nozzles[1].temp.target = v;
            }
        }
        if let Some(s) = obj.get("connected_nozzle").and_then(|v| v.as_str()) {
            let idx = if s.eq_ignore_ascii_case("right") { 1 } else { 0 };
            self.set_active_nozzle(idx);
        }
        if let Some(v) = json_i64(obj.get("active_extruder").or_else(|| obj.get("active_extrular")))
        {
            if v == 0 || v == 1 {
                self.set_active_nozzle(v as u8);
            }
        }

        // H2D / X2D nested `device` object (extruder, ctc chamber heater, nozzle, bed)
        if let Some(dev) = obj.get("device").and_then(|v| v.as_object()) {
            self.merge_device_object(dev);
        }

        // Fallback: if dual-nozzle printer only received top-level nozzle_temper, sync active nozzle
        if !self.nozzles.is_empty() && self.nozzle.current > 0.5 {
            let active = self.active_nozzle_idx.unwrap_or(0) as usize;
            if let Some(n) = self.nozzles.get_mut(active) {
                if n.temp.current < 1.5 {
                    n.temp = self.nozzle.clone();
                }
            }
        }

        // Nozzle hardware info
        if let Some(s) = obj.get("nozzle_diameter").and_then(|v| v.as_str()) {
            self.nozzle_diameter = s.to_string();
        }
        if let Some(s) = obj.get("nozzle_type").and_then(|v| v.as_str()) {
            self.nozzle_type = s.to_string();
        }

        // Fans
        if let Some(v) = json_i64(obj.get("cooling_fan_speed")) {
            self.part_fan_pct = normalize_fan_pct(v);
        }
        if let Some(v) = json_i64(obj.get("big_fan1_speed").or_else(|| obj.get("big_fan1"))) {
            self.aux_fan_pct = normalize_fan_pct(v);
        }
        if let Some(v) = json_i64(obj.get("big_fan2_speed").or_else(|| obj.get("big_fan2"))) {
            self.chamber_fan_pct = normalize_fan_pct(v);
        }
        if let Some(v) = json_i64(obj.get("heatbreak_fan_speed")) {
            self.heatbreak_fan_pct = normalize_fan_pct(v);
        }

        // Wi-Fi, SD card, lights, xcam, ipcam
        if let Some(s) = obj.get("wifi_signal").and_then(|v| v.as_str()) {
            self.wifi_signal = s.to_string();
        }
        if let Some(b) = obj.get("sdcard").and_then(|v| v.as_bool()) {
            self.sdcard_present = Some(b);
        }
        if let Some(lights) = obj.get("lights_report").and_then(|v| v.as_array()) {
            for light in lights {
                if light.get("node").and_then(|v| v.as_str()) == Some("chamber_light") {
                    if let Some(mode) = light.get("mode").and_then(|v| v.as_str()) {
                        self.chamber_light_on = Some(mode.eq_ignore_ascii_case("on"));
                    }
                }
            }
        }
        if let Some(ipcam) = obj.get("ipcam").and_then(|v| v.as_object()) {
            if let Some(tl) = ipcam.get("timelapse").and_then(|v| v.as_str()) {
                self.timelapse_enabled = Some(tl.eq_ignore_ascii_case("enable"));
            }
        }
        if let Some(xcam) = obj.get("xcam").and_then(|v| v.as_object()) {
            if let Some(sp) = xcam.get("spaghetti_detector").and_then(|v| v.as_bool()) {
                self.spaghetti_detector = Some(sp);
            }
        }

        // AMS & External / Aux spools (`vt_tray` object or array, plus `vir_slot` array on H2D/X2D)
        if let Some(ams_obj) = obj.get("ams").and_then(|v| v.as_object()) {
            self.merge_ams_object(ams_obj);
        }
        if let Some(vt_val) = obj.get("vt_tray") {
            self.merge_external_spools_value(vt_val);
        }
        if let Some(vir_val) = obj.get("vir_slot") {
            self.merge_external_spools_value(vir_val);
        }

        // Print errors & HMS
        if let Some(err) = json_i64(obj.get("print_error")) {
            self.print_error = err.max(0) as u64;
        }
        if let Some(hms_arr) = obj.get("hms").and_then(|v| v.as_array()) {
            let mut alerts = Vec::new();
            for item in hms_arr {
                let attr = json_i64(item.get("attr")).unwrap_or(0) as u64;
                let code = json_i64(item.get("code")).unwrap_or(0) as u64;
                if attr != 0 || code != 0 {
                    let sev = ((code >> 16) & 0xFFFF) as u8;
                    let formatted = format!(
                        "HMS_{:04X}-{:04X}-{:04X}-{:04X}",
                        (attr >> 16) & 0xFFFF,
                        attr & 0xFFFF,
                        (code >> 16) & 0xFFFF,
                        code & 0xFFFF
                    );
                    alerts.push(HmsAlert {
                        code: formatted,
                        severity: if sev == 0 { 3 } else { sev },
                    });
                }
            }
            self.hms_alerts = alerts;
        }

        true
    }

    fn ensure_nozzle_slots(&mut self, count: usize) {
        while self.nozzles.len() < count {
            let id = self.nozzles.len() as u8;
            self.nozzles.push(NozzleInfo {
                id,
                ..Default::default()
            });
        }
    }

    fn set_active_nozzle(&mut self, idx: u8) {
        self.active_nozzle_idx = Some(idx);
        for n in &mut self.nozzles {
            n.active = n.id == idx;
        }
    }

    fn merge_device_object(&mut self, dev: &serde_json::Map<String, Value>) {
        // H2D / X2D active chamber heater (`device.ctc.info.temp`)
        if let Some(ctc) = dev.get("ctc").and_then(|v| v.as_object()) {
            if let Some(info) = ctc.get("info").and_then(|v| v.as_object()) {
                if let Some(raw) = json_i64(info.get("temp")) {
                    let (cur, tar) = decode_packed_temp(raw);
                    self.chamber.current = cur;
                    if tar > 0.0 || raw > 1000 {
                        self.chamber.target = tar;
                    }
                    self.has_chamber_sensor = true;
                }
            }
        }

        // H2D / X2D dual extruder (`device.extruder.info[]` and `device.extruder.state`)
        if let Some(ext) = dev.get("extruder").and_then(|v| v.as_object()) {
            if let Some(state_bits) = json_i64(ext.get("state")) {
                // Bitmask encodes currently active extruder index in bits 4..7 on H2D
                let active_idx = ((state_bits >> 4) & 0x0F) as u8;
                if active_idx <= 1 {
                    self.set_active_nozzle(active_idx);
                }
            }
            if let Some(arr) = ext.get("info").and_then(|v| v.as_array()) {
                if !arr.is_empty() {
                    self.ensure_nozzle_slots(arr.len());
                    for (pos, item) in arr.iter().enumerate() {
                        let id = json_i64(item.get("id")).unwrap_or(pos as i64) as usize;
                        if id >= self.nozzles.len() {
                            self.ensure_nozzle_slots(id + 1);
                        }
                        if let Some(raw) = json_i64(item.get("temp")) {
                            let (cur, tar) = decode_packed_temp(raw);
                            self.nozzles[id].temp.current = cur;
                            if tar > 0.0 || raw > 1000 {
                                self.nozzles[id].temp.target = tar;
                            }
                        }
                        // Note: `hnow` / `htar` on H2D/X2D are hotend indices (0/1), NOT temperatures!
                    }
                    // Keep primary `nozzle` in sync with active nozzle if top-level wasn't sent
                    let active = self.active_nozzle_idx.unwrap_or(0) as usize;
                    if let Some(n) = self.nozzles.get(active) {
                        if n.temp.current > 0.0 {
                            self.nozzle = n.temp.clone();
                        }
                    }
                }
            }
        }

        // H2D nozzle hardware info (`device.nozzle.info[]`)
        if let Some(noz) = dev.get("nozzle").and_then(|v| v.as_object()) {
            if let Some(arr) = noz.get("info").and_then(|v| v.as_array()) {
                self.ensure_nozzle_slots(arr.len());
                for (pos, item) in arr.iter().enumerate() {
                    let id = json_i64(item.get("id")).unwrap_or(pos as i64) as usize;
                    if id >= self.nozzles.len() {
                        self.ensure_nozzle_slots(id + 1);
                    }
                    if let Some(d) = json_f32(item.get("diameter")) {
                        self.nozzles[id].diameter = format!("{d:.1}");
                    } else if let Some(d) = item.get("diameter").and_then(|v| v.as_str()) {
                        self.nozzles[id].diameter = d.to_string();
                    }
                    if let Some(ty) = item.get("type").and_then(|v| v.as_str()) {
                        self.nozzles[id].nozzle_type = ty.to_string();
                    }
                }
            }
        }
    }

    fn merge_external_spools_value(&mut self, val: &Value) {
        if let Some(obj) = val.as_object() {
            let id = json_i64(obj.get("id")).unwrap_or(254) as u8;
            let tray = if let Some(ex) = self.external_spools.iter_mut().find(|t| t.id == id) {
                ex
            } else {
                self.external_spools.push(FilamentTray {
                    id,
                    ..Default::default()
                });
                self.external_spools.last_mut().unwrap()
            };
            merge_tray_fields(tray, obj);
            if tray.remain_pct == Some(0) {
                tray.remain_pct = None;
            }
        } else if let Some(arr) = val.as_array() {
            for (idx, item) in arr.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let default_id = 254u8.saturating_sub(idx as u8);
                let id = json_i64(obj.get("id")).unwrap_or(default_id as i64) as u8;
                let tray = if let Some(ex) = self.external_spools.iter_mut().find(|t| t.id == id) {
                    ex
                } else {
                    self.external_spools.push(FilamentTray {
                        id,
                        ..Default::default()
                    });
                    self.external_spools.last_mut().unwrap()
                };
                merge_tray_fields(tray, obj);
                // External/virtual spools have no RFID remaining sensor and report 0
                if tray.remain_pct == Some(0) {
                    tray.remain_pct = None;
                }
            }
        }
        self.external_spools.sort_by_key(|t| t.id);
    }

    fn merge_ams_object(&mut self, ams_obj: &serde_json::Map<String, Value>) {
        if let Some(vir_val) = ams_obj.get("vir_slot") {
            self.merge_external_spools_value(vir_val);
        }
        if let Some(tray_now) = json_i64(ams_obj.get("tray_now")) {
            if tray_now >= 0 && tray_now <= 255 {
                self.active_tray = Some(tray_now as u16);
            }
        }
        if let Some(units) = ams_obj.get("ams").and_then(|v| v.as_array()) {
            for unit_val in units {
                let Some(u_obj) = unit_val.as_object() else {
                    continue;
                };
                let id = json_i64(u_obj.get("id")).unwrap_or(0) as u8;
                let unit = if let Some(existing) = self.ams_units.iter_mut().find(|u| u.id == id) {
                    existing
                } else {
                    self.ams_units.push(AmsUnit {
                        id,
                        ..Default::default()
                    });
                    self.ams_units.last_mut().unwrap()
                };

                if let Some(h) = json_i64(u_obj.get("humidity")) {
                    if (1..=5).contains(&h) {
                        unit.humidity_level = Some(h as u8);
                    } else if (6..=100).contains(&h) {
                        unit.humidity_pct = Some(h as u8);
                    }
                }
                if let Some(h_raw) = json_i64(u_obj.get("humidity_raw")) {
                    if (0..=100).contains(&h_raw) {
                        unit.humidity_pct = Some(h_raw as u8);
                    }
                }
                if let Some(temp) = json_f32(u_obj.get("temp")) {
                    unit.temp_c = Some(temp);
                }
                if let Some(dry) = json_i64(u_obj.get("dry_time")) {
                    unit.dry_time_mins = if dry > 0 { Some(dry as u32) } else { None };
                }

                if let Some(trays) = u_obj.get("tray").and_then(|v| v.as_array()) {
                    for t_val in trays {
                        let Some(t_obj) = t_val.as_object() else {
                            continue;
                        };
                        let tid = json_i64(t_obj.get("id")).unwrap_or(0) as u8;
                        let tray = if let Some(ex) = unit.trays.iter_mut().find(|t| t.id == tid) {
                            ex
                        } else {
                            unit.trays.push(FilamentTray {
                                id: tid,
                                ..Default::default()
                            });
                            unit.trays.last_mut().unwrap()
                        };
                        merge_tray_fields(tray, t_obj);
                    }
                    unit.trays.sort_by_key(|t| t.id);
                }
            }
            self.ams_units.sort_by_key(|u| u.id);
        }
    }
}

fn merge_tray_fields(tray: &mut FilamentTray, obj: &serde_json::Map<String, Value>) {
    if let Some(s) = obj.get("tray_type").and_then(|v| v.as_str()) {
        tray.material = s.to_string();
    }
    if let Some(s) = obj.get("tray_sub_brands").and_then(|v| v.as_str()) {
        tray.sub_brand = s.to_string();
    }
    if let Some(s) = obj.get("tray_name").and_then(|v| v.as_str()) {
        tray.name = s.to_string();
    }
    if let Some(s) = obj.get("tray_info_idx").and_then(|v| v.as_str()) {
        tray.info_idx = s.to_string();
    }
    if let Some(hex) = obj.get("tray_color").and_then(|v| v.as_str()) {
        tray.color_rgb = parse_hex_rgb(hex);
    }
    // Dual / multi-color filament array (`cols: ["RRGGBBAA", "RRGGBBAA"]`)
    if let Some(cols) = obj.get("cols").and_then(|v| v.as_array()) {
        if let Some(c1) = cols.first().and_then(|v| v.as_str()).and_then(parse_hex_rgb) {
            tray.color_rgb = Some(c1);
        }
        tray.color2_rgb = cols.get(1).and_then(|v| v.as_str()).and_then(parse_hex_rgb);
    }
    if let Some(rem) = json_i64(obj.get("remain")) {
        tray.remain_pct = if (1..=100).contains(&rem) {
            Some(rem as i32)
        } else {
            None
        };
    }
    if let Some(tmin) = json_i64(obj.get("nozzle_temp_min")) {
        if tmin > 0 {
            tray.temp_min = Some(tmin as u16);
        }
    }
    if let Some(tmax) = json_i64(obj.get("nozzle_temp_max")) {
        if tmax > 0 {
            tray.temp_max = Some(tmax as u16);
        }
    }
    if let Some(bt) = json_i64(obj.get("bed_temp")) {
        if bt > 0 {
            tray.bed_temp = Some(bt as u16);
        }
    }
    if let Some(k) = json_f32(obj.get("k")) {
        if k > 0.0 {
            tray.k_factor = Some(k);
        }
    }
    if let Some(d) = json_f32(obj.get("tray_diameter")) {
        if d > 0.5 {
            tray.diameter_mm = Some(d);
        }
    }
    if let Some(w) = json_i64(obj.get("tray_weight")) {
        if w > 0 {
            tray.weight_g = Some(w as u16);
        }
    }
    if let Some(dt) = json_i64(obj.get("drying_temp")) {
        if dt > 0 {
            tray.drying_temp = Some(dt as u16);
        }
    }
    if let Some(dh) = json_i64(obj.get("drying_time")) {
        if dh > 0 {
            tray.drying_time_h = Some(dh as u16);
        }
    }
    // If a slot was unloaded (`tray_type` is empty and no color), clear stale fields
    if obj.contains_key("tray_type")
        && tray.material.is_empty()
        && !obj.contains_key("tray_color")
    {
        tray.color_rgb = None;
        tray.color2_rgb = None;
        tray.remain_pct = None;
        tray.name.clear();
        tray.sub_brand.clear();
    }
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    let trimmed = hex.trim().trim_start_matches('#');
    // 8-char RGBA with 00 alpha (e.g. "00000000") means empty/unset slot in Bambu MQTT
    if trimmed.len() == 8 && &trimmed[6..8] == "00" {
        return None;
    }
    if trimmed.len() >= 6 {
        u32::from_str_radix(&trimmed[0..6], 16).ok()
    } else {
        None
    }
}

/// Maps official Bambu Lab `tray_info_idx` codes to human-readable filament profile names.
fn preset_name_from_idx(idx: &str) -> Option<&'static str> {
    match idx.trim() {
        "GFA00" => Some("Bambu PLA Basic"),
        "GFA01" => Some("Bambu PLA Matte"),
        "GFA02" => Some("Bambu PLA Metal"),
        "GFA03" => Some("Bambu PLA Impact"),
        "GFA05" => Some("Bambu PLA Silk"),
        "GFA07" => Some("Bambu PLA Marble"),
        "GFA08" => Some("Bambu PLA Sparkle"),
        "GFA09" => Some("Bambu PLA Tough"),
        "GFA11" => Some("Bambu PLA Aero"),
        "GFA12" => Some("Bambu PLA Glow"),
        "GFA50" => Some("Bambu PLA-CF"),
        "GFA99" => Some("Generic PLA"),
        "GFG00" => Some("Bambu PETG Basic"),
        "GFG01" => Some("Bambu PETG Translucent"),
        "GFG02" => Some("Bambu PETG HF"),
        "GFG50" => Some("Bambu PETG-CF"),
        "GFG99" => Some("Generic PETG"),
        "GFB00" => Some("Bambu ABS"),
        "GFB01" => Some("Bambu ASA"),
        "GFB50" => Some("Bambu ABS-GF"),
        "GFB98" => Some("Generic ASA"),
        "GFB99" => Some("Generic ABS"),
        "GFU00" => Some("Bambu TPU 95A HF"),
        "GFU01" => Some("Bambu TPU 95A"),
        "GFU99" => Some("Generic TPU"),
        "GFC00" => Some("Bambu PC"),
        "GFC99" => Some("Generic PC"),
        "GFN03" => Some("Bambu PA-CF"),
        "GFN04" => Some("Bambu PAHT-CF"),
        "GFN05" => Some("Bambu PA6-CF"),
        "GFN08" => Some("Bambu PA6-GF"),
        "GFS00" => Some("Support for PLA"),
        "GFS01" => Some("Support for PA/PET"),
        "GFS02" => Some("Support for PLA/PETG"),
        "GFS03" => Some("Support for ABS"),
        _ => None,
    }
}

/// Maps an RGB hex value to a readable color name (exact Bambu colors + perceptual fallback).
fn color_name_from_rgb(rgb: u32) -> &'static str {
    let r = ((rgb >> 16) & 0xFF) as i32;
    let g = ((rgb >> 8) & 0xFF) as i32;
    let b = (rgb & 0xFF) as i32;

    if r < 40 && g < 40 && b < 40 {
        return "Black";
    }
    if r > 225 && g > 225 && b > 225 {
        return "White";
    }
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    if max_c - min_c < 24 {
        return if max_c > 165 {
            "Light Gray"
        } else if max_c > 95 {
            "Gray"
        } else {
            "Dark Gray"
        };
    }

    // Nearest named filament swatch
    let palette: &[(i32, i32, i32, &str)] = &[
        (0x00, 0xAE, 0x42, "Bambu Green"),
        (0x16, 0x16, 0x16, "Black"),
        (0xFF, 0xFF, 0xFF, "White"),
        (0xC1, 0x2E, 0x1F, "Red"),
        (0xFF, 0x6A, 0x13, "Orange"),
        (0xF4, 0xEE, 0x2A, "Yellow"),
        (0xE6, 0xB4, 0x22, "Gold"),
        (0x0A, 0x29, 0x89, "Blue"),
        (0x00, 0x86, 0xD6, "Cyan"),
        (0x5E, 0x43, 0xB7, "Purple"),
        (0xE8, 0xAF, 0xCF, "Pink"),
        (0x9D, 0x43, 0x2C, "Brown"),
        (0xF7, 0xE6, 0xDE, "Beige"),
        (0x3F, 0x8E, 0x43, "Green"),
    ];
    let mut best = "Custom";
    let mut best_dist = i32::MAX;
    for &(pr, pg, pb, name) in palette {
        let d = (r - pr).pow(2) + (g - pg).pow(2) + (b - pb).pow(2);
        if d < best_dist {
            best_dist = d;
            best = name;
        }
    }
    best
}

/// Decodes Bambu H2D packed 32-bit temperature `(target << 16) | current`,
/// or treats small values as plain °C.
fn decode_packed_temp(raw: i64) -> (f32, f32) {
    if raw > 1000 {
        let cur = (raw & 0xFFFF) as i16 as f32;
        let tar = ((raw >> 16) & 0xFFFF) as i16 as f32;
        (cur, tar)
    } else {
        (raw as f32, 0.0)
    }
}

fn normalize_fan_pct(raw: i64) -> u8 {
    let v = raw.max(0);
    if v <= 15 {
        ((v * 100 + 7) / 15) as u8
    } else {
        v.min(100) as u8
    }
}

fn json_f32(v: Option<&Value>) -> Option<f32> {
    let v = v?;
    if let Some(f) = v.as_f64() {
        Some(f as f32)
    } else if let Some(s) = v.as_str() {
        s.parse::<f32>().ok()
    } else {
        None
    }
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    if let Some(i) = v.as_i64() {
        Some(i)
    } else if let Some(u) = v.as_u64() {
        Some(u as i64)
    } else if let Some(f) = v.as_f64() {
        Some(f.round() as i64)
    } else if let Some(s) = v.as_str() {
        s.parse::<i64>().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_incremental_deltas_and_h2d_dual_nozzles() {
        let mut t = PrinterTelemetry::new(
            "p1".into(),
            "My X2D".into(),
            PrinterModel::X2D,
            ConnectionMode::Lan,
        );

        let full = br#"{
          "print": {
            "gcode_state": "RUNNING",
            "stg_cur": 0,
            "mc_percent": 42,
            "mc_remaining_time": 95,
            "layer_num": 120,
            "total_layer_num": 300,
            "spd_lvl": 3,
            "spd_mag": 124,
            "bed_temper": 60.5,
            "bed_target_temper": 60.0,
            "cooling_fan_speed": "12",
            "big_fan1_speed": "8",
            "big_fan2_speed": "15",
            "device": {
              "ctc": { "info": { "temp": 2949162 } },
              "extruder": {
                "state": 16,
                "info": [
                  { "id": 0, "temp": 14418140 },
                  { "id": 1, "temp": 11468975 }
                ]
              }
            },
            "ams": {
              "tray_now": "1",
              "ams": [{
                "id": "0",
                "humidity": "4",
                "humidity_raw": "19",
                "temp": "27.5",
                "tray": [
                  { "id": "0", "tray_type": "PLA", "tray_color": "FF0000FF", "remain": 80 },
                  { "id": "1", "tray_type": "PETG", "cols": ["00AE42FF", "2563EBFF"], "remain": 55 }
                ]
              }]
            },
            "hms": [
              { "attr": 50331904, "code": 65543 }
            ]
          }
        }"#;

        assert!(t.merge_mqtt_json(full));
        assert_eq!(t.state, PrintState::Running);
        assert_eq!(t.progress_pct, 42);
        assert_eq!(t.part_fan_pct, 80); // 12/15 -> 80%
        assert_eq!(t.chamber_fan_pct, 100); // 15/15 -> 100%
        // ctc: (45 << 16) | 42 = 2949162
        assert_eq!(t.chamber.current, 42.0);
        assert_eq!(t.chamber.target, 45.0);
        // extruder 0: (220 << 16) | 220 = 14418140
        assert_eq!(t.nozzles.len(), 2);
        assert_eq!(t.nozzles[0].temp.current, 220.0);
        assert_eq!(t.nozzles[0].temp.target, 220.0);
        // extruder 1: (175 << 16) | 175 = 11468975
        assert_eq!(t.nozzles[1].temp.current, 175.0);
        assert_eq!(t.nozzles[1].temp.target, 175.0);
        assert_eq!(t.active_nozzle_idx, Some(1));
        assert_eq!(t.ams_units.len(), 1);
        assert_eq!(t.ams_units[0].trays[1].color_rgb, Some(0x00AE42));
        assert_eq!(t.ams_units[0].trays[1].color2_rgb, Some(0x2563EB));
        assert_eq!(t.hms_alerts.len(), 1);
        assert_eq!(t.hms_alerts[0].code, "HMS_0300-0100-0001-0007");

        // Incremental delta must preserve existing AMS & nozzle values!
        let delta = br#"{"print":{"mc_percent":43,"mc_remaining_time":93}}"#;
        assert!(t.merge_mqtt_json(delta));
        assert_eq!(t.progress_pct, 43);
        assert_eq!(t.remaining_mins, 93);
        assert_eq!(t.ams_units.len(), 1);
        assert_eq!(t.nozzles[0].temp.current, 220.0);

        // vir_slot with one empty ("00000000") slot and one populated PETG slot
        let vir = br#"{"print":{"vir_slot":[
            {"id":"254","tray_type":"","tray_color":"00000000"},
            {"id":"255","tray_type":"PETG","tray_color":"161616FF"}
        ]}}"#;
        assert!(t.merge_mqtt_json(vir));
        let active_ext: Vec<_> = t
            .external_spools
            .iter()
            .filter(|e| !e.is_empty_external())
            .collect();
        assert_eq!(active_ext.len(), 1);
        assert_eq!(active_ext[0].material, "PETG");
        assert_eq!(active_ext[0].color_rgb, Some(0x161616));
    }
}
