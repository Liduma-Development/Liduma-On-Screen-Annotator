use std::env;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::canvas::EraserMode;
use crate::theme::ThemeMode;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutConfig {
    #[serde(default = "default_toggle_passthrough")]
    pub toggle_passthrough: String,
    #[serde(default = "default_toggle_cursor_dot")]
    pub toggle_cursor_dot: String,
    #[serde(default = "default_toggle_hud")]
    pub toggle_hud: String,
    #[serde(default = "default_open_settings")]
    pub open_settings: String,
    #[serde(default = "default_undo")]
    pub undo: String,
    #[serde(default = "default_redo")]
    pub redo: String,
    #[serde(default = "default_clear")]
    pub clear: String,
    #[serde(default = "default_swap_colors")]
    pub swap_colors: String,
    #[serde(default = "default_tool_pen")]
    pub tool_pen: String,
    #[serde(default = "default_tool_highlighter")]
    pub tool_highlighter: String,
    #[serde(default = "default_tool_arrow")]
    pub tool_arrow: String,
    #[serde(default = "default_tool_line")]
    pub tool_line: String,
    #[serde(default = "default_tool_rect")]
    pub tool_rect: String,
    #[serde(default = "default_tool_circle")]
    pub tool_circle: String,
    #[serde(default = "default_tool_eraser")]
    pub tool_eraser: String,
    #[serde(default = "default_quit")]
    pub quit: String,
}

fn default_toggle_passthrough() -> String { "Tab".into() }
fn default_toggle_cursor_dot() -> String { "d".into() }
fn default_toggle_hud() -> String { "h".into() }
fn default_open_settings() -> String { "s".into() }
fn default_undo() -> String { "u".into() }
fn default_redo() -> String { "r".into() }
fn default_clear() -> String { "c".into() }
fn default_swap_colors() -> String { "x".into() }
fn default_tool_pen() -> String { "1".into() }
fn default_tool_highlighter() -> String { "2".into() }
fn default_tool_arrow() -> String { "3".into() }
fn default_tool_line() -> String { "4".into() }
fn default_tool_rect() -> String { "5".into() }
fn default_tool_circle() -> String { "6".into() }
fn default_tool_eraser() -> String { "7".into() }
fn default_quit() -> String { "q".into() }

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            toggle_passthrough: default_toggle_passthrough(),
            toggle_cursor_dot: default_toggle_cursor_dot(),
            toggle_hud: default_toggle_hud(),
            open_settings: default_open_settings(),
            undo: default_undo(),
            redo: default_redo(),
            clear: default_clear(),
            swap_colors: default_swap_colors(),
            tool_pen: default_tool_pen(),
            tool_highlighter: default_tool_highlighter(),
            tool_arrow: default_tool_arrow(),
            tool_line: default_tool_line(),
            tool_rect: default_tool_rect(),
            tool_circle: default_tool_circle(),
            tool_eraser: default_tool_eraser(),
            quit: default_quit(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LosaConfig {
    #[serde(default)]
    pub eraser_mode: EraserMode,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default = "default_true")]
    pub show_cursor_dot: bool,
    #[serde(default)]
    pub hide_hud: bool,
    #[serde(default)]
    pub custom_palette: Vec<String>,
    #[serde(default)]
    pub custom_accent: Option<String>,
    #[serde(default)]
    pub shortcuts: ShortcutConfig,
}

fn default_true() -> bool {
    true
}

impl Default for LosaConfig {
    fn default() -> Self {
        Self {
            eraser_mode: EraserMode::Instant,
            theme_mode: ThemeMode::Auto,
            show_cursor_dot: true,
            hide_hud: false,
            custom_palette: Vec::new(),
            custom_accent: None,
            shortcuts: ShortcutConfig::default(),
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
