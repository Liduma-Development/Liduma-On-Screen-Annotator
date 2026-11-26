use std::env;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::canvas::EraserMode;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LosaConfig {
    #[serde(default)]
    pub eraser_mode: EraserMode,
}

impl Default for LosaConfig {
    fn default() -> Self {
        Self {
            eraser_mode: EraserMode::Instant,
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        Some(PathBuf::from(xdg).join("losa").join("config.json"))
    } else {
        env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join(".config").join("losa").join("config.json"))
    }
}

pub fn load_config() -> LosaConfig {
    let Some(path) = config_path() else {
        return LosaConfig::default();
    };
    let Ok(data) = fs::read_to_string(path) else {
        return LosaConfig::default();
    };
    serde_json::from_str(&data).unwrap_or_default()
}

pub fn save_config(cfg: &LosaConfig) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(path, json);
    }
}
