use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Operating modes matching `led_controller_app.py` and `matrix_config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OperationMode {
    #[serde(rename = "All On")]
    AllOn,
    #[serde(rename = "System Status")]
    SystemStatus,
    #[serde(rename = "Vertical Spectrum")]
    VerticalSpectrum,
    #[serde(rename = "Horizontal Waveform")]
    HorizontalWaveform,
    #[serde(rename = "Twinkling Stars")]
    TwinklingStars,
    #[serde(rename = "Off")]
    Off,
}

impl OperationMode {
    pub const ALL: [OperationMode; 6] = [
        OperationMode::AllOn,
        OperationMode::SystemStatus,
        OperationMode::VerticalSpectrum,
        OperationMode::HorizontalWaveform,
        OperationMode::TwinklingStars,
        OperationMode::Off,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            OperationMode::AllOn => "All On Mode",
            OperationMode::SystemStatus => "System Monitor",
            OperationMode::VerticalSpectrum => "Classic Spectrum",
            OperationMode::HorizontalWaveform => "Mirror Wave",
            OperationMode::TwinklingStars => "Stars",
            OperationMode::Off => "All Off",
        }
    }

    #[cfg(windows)]
    pub fn tray_name(self) -> &'static str {
        match self {
            OperationMode::AllOn => "All On",
            OperationMode::SystemStatus => "System Status",
            OperationMode::VerticalSpectrum => "Classic Spectrum",
            OperationMode::HorizontalWaveform => "Mirror Wave",
            OperationMode::TwinklingStars => "Stars",
            OperationMode::Off => "All Off",
        }
    }

    pub fn is_audio_mode(self) -> bool {
        matches!(
            self,
            OperationMode::VerticalSpectrum | OperationMode::HorizontalWaveform
        )
    }

    pub fn has_extra_params(self) -> bool {
        matches!(
            self,
            OperationMode::TwinklingStars
                | OperationMode::VerticalSpectrum
                | OperationMode::HorizontalWaveform
                | OperationMode::SystemStatus
        )
    }
}

/// Mirror alignment axis for Horizontal Waveform mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirrorType {
    #[serde(rename = "Center")]
    Center,
    #[serde(rename = "Edges")]
    Edges,
}

/// Physical side of a Framework 16 LED Matrix panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelSide {
    Left,
    Right,
}

impl PanelSide {
    pub fn as_str(self) -> &'static str {
        match self {
            PanelSide::Left => "Left",
            PanelSide::Right => "Right",
        }
    }
}

/// Persistent configuration serialized to `matrix_config.json`.
/// Schema is 100% compatible with `led_controller_app.py`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub left_port: Option<String>,
    pub right_port: Option<String>,
    pub mode: OperationMode,
    pub brightness: u8,
    pub star_density: f32,
    pub noise_gate: f32,
    pub manual_waveform_gain: f32,
    pub auto_gain_enabled: bool,
    pub waveform_mirror_type: MirrorType,
    pub left_flip_v: bool,
    pub left_flip_h: bool,
    pub right_flip_v: bool,
    pub right_flip_h: bool,
    pub stereo_separation: bool,
    pub show_spectrum_peaks: bool,
    pub preview_paused: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            left_port: None,
            right_port: None,
            mode: OperationMode::AllOn,
            brightness: 128,
            star_density: 0.10,
            noise_gate: 0.05,
            manual_waveform_gain: 1.0,
            auto_gain_enabled: true,
            waveform_mirror_type: MirrorType::Center,
            left_flip_v: false,
            left_flip_h: true,
            right_flip_v: false,
            right_flip_h: false,
            stereo_separation: true,
            show_spectrum_peaks: false,
            preview_paused: false,
        }
    }
}

/// Resolve `matrix_config.json` path: prefer beside the executable, or fall back to cwd
/// if a config file already exists there (useful during `cargo run`).
pub fn resolve_config_path() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_cfg = cwd.join("matrix_config.json");
        if cwd_cfg.exists() {
            return cwd_cfg;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("matrix_config.json");
        }
    }
    PathBuf::from("matrix_config.json")
}

pub fn load_config_from(path: &Path) -> AppConfig {
    match fs::read_to_string(path) {
        Ok(content) => match serde_json::from_str::<AppConfig>(&content) {
            Ok(mut cfg) => {
                // Clamp loaded floats to safe UI ranges
                cfg.star_density = cfg.star_density.clamp(0.05, 0.20);
                cfg.noise_gate = cfg.noise_gate.clamp(0.0, 0.30);
                cfg.manual_waveform_gain = cfg.manual_waveform_gain.clamp(0.1, 4.0);
                cfg
            }
            Err(err) => {
                log::warn!("Failed to parse config {}: {err}; using defaults", path.display());
                AppConfig::default()
            }
        },
        Err(_) => AppConfig::default(),
    }
}

pub fn save_config_to(path: &Path, config: &AppConfig) {
    match serde_json::to_string_pretty(config) {
        Ok(json) => {
            if let Err(err) = fs::write(path, json) {
                log::error!("Failed to save config to {}: {err}", path.display());
            }
        }
        Err(err) => {
            log::error!("Failed to serialize config: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_existing_python_matrix_config() {
        let sample = r#"{
            "left_port": "COM5",
            "right_port": "COM3",
            "mode": "Vertical Spectrum",
            "brightness": 127,
            "star_density": 0.1,
            "noise_gate": 0.05,
            "manual_waveform_gain": 1.0,
            "auto_gain_enabled": true,
            "waveform_mirror_type": "Center",
            "left_flip_v": false,
            "left_flip_h": true,
            "right_flip_v": false,
            "right_flip_h": false,
            "stereo_separation": true,
            "show_spectrum_peaks": false,
            "preview_paused": true
        }"#;
        let cfg: AppConfig = serde_json::from_str(sample).expect("valid config json");
        assert_eq!(cfg.left_port.as_deref(), Some("COM5"));
        assert_eq!(cfg.right_port.as_deref(), Some("COM3"));
        assert_eq!(cfg.mode, OperationMode::VerticalSpectrum);
        assert_eq!(cfg.brightness, 127);
        assert_eq!(cfg.waveform_mirror_type, MirrorType::Center);
        assert!(cfg.left_flip_h);
        assert!(!cfg.right_flip_h);
        assert!(cfg.preview_paused);
    }
}
