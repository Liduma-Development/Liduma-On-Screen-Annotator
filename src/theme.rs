use std::env;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// RGBA color with 0..=255 components.
pub type Rgba = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Auto => "Auto",
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    pub fn upper_label(self) -> &'static str {
        match self {
            ThemeMode::Auto => "AUTO",
            ThemeMode::Dark => "DARK",
            ThemeMode::Light => "LIGHT",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            ThemeMode::Auto => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Auto,
        }
    }
}

/// System-derived theme for Losa (overlay HUD + TUI).
#[derive(Debug, Clone)]
pub struct Theme {
    pub mode: ThemeMode,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub bg: Rgba,
    pub surface: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub is_dark: bool,
    pub palette: Vec<Rgba>,
}

impl Theme {
    /// Detect the system theme (KDE kdeglobals first, then env override, then orange fallback).
    pub fn detect() -> Self {
        Self::detect_with_mode(ThemeMode::Auto)
    }

    /// Detect system accent color and apply the requested Light/Dark/Auto mode.
    pub fn detect_with_mode(mode: ThemeMode) -> Self {
        let mut accent = [233, 100, 58, 255]; // KDE Breeze orange fallback (#E9643A)
        let mut system_dark = true;

        // 1. Check gsettings color-scheme (works on Niri, GNOME, Hyprland, KDE)
        if let Ok(out) = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                if s.contains("prefer-light") {
                    system_dark = false;
                } else if s.contains("prefer-dark") {
                    system_dark = true;
                }
            }
        }

        // 2. Check GTK 3/4 settings.ini
        for gtk_ver in ["gtk-4.0", "gtk-3.0"] {
            if let Some(cfg_dir) = xdg_config_dir() {
                let p = cfg_dir.join(gtk_ver).join("settings.ini");
                if let Ok(content) = fs::read_to_string(p) {
                    for line in content.lines() {
                        let l = line.trim();
                        if let Some(val) = l.strip_prefix("gtk-application-prefer-dark-theme=") {
                            if val.trim() == "1" || val.trim().eq_ignore_ascii_case("true") {
                                system_dark = true;
                            } else if val.trim() == "0" || val.trim().eq_ignore_ascii_case("false") {
                                system_dark = false;
                            }
                        }
                    }
                }
            }
        }

        // 3. Check KDE kdeglobals (AccentColor & ColorScheme)
        if let Some(kde_path) = kdeglobals_path() {
            if let Ok(content) = fs::read_to_string(kde_path) {
                if let Some(rgb) = parse_kde_accent(&content) {
                    accent = [rgb[0], rgb[1], rgb[2], 255];
                }
                if let Some(dark) = parse_kde_is_dark(&content) {
                    system_dark = dark;
                }
            }
        }

        // 4. Check Noctalia palette if present (e.g. ~/.config/noctalia/palettes/*.json)
        if let Some(cfg_dir) = xdg_config_dir() {
            let pal_dir = cfg_dir.join("noctalia").join("palettes");
            if let Ok(entries) = fs::read_dir(pal_dir) {
                for entry in entries.flatten() {
                    if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Ok(json_str) = fs::read_to_string(entry.path()) {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str) {
                                if let Some(hex) = val
                                    .get("dark")
                                    .and_then(|d| d.get("hover").or_else(|| d.get("primary")))
                                    .and_then(|v| v.as_str())
                                {
                                    if let Some(rgba) = parse_hex_color(hex) {
                                        accent = rgba;
                                    }
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }

        if let Ok(hex) = env::var("LOSA_ACCENT") {
            if let Some(rgba) = parse_hex_color(&hex) {
                accent = rgba;
            }
        }

        let is_dark = match mode {
            ThemeMode::Auto => system_dark,
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        };

        let accent_soft = [accent[0], accent[1], accent[2], 64];

        let (bg, surface, border, text, text_muted) = if is_dark {
            (
                [34, 37, 46, 244],
                [54, 58, 72, 250],
                [98, 104, 126, 255],
                [245, 246, 250, 255],
                [182, 186, 200, 255],
            )
        } else {
            (
                [242, 244, 248, 246],
                [255, 255, 255, 252],
                [180, 186, 202, 255],
                [24, 26, 32, 255],
                [96, 102, 118, 255],
            )
        };

        let palette = vec![
            accent,                  // 1: System accent (KDE orange)
            [239, 68, 68, 255],      // 2: Red
            [34, 197, 94, 255],      // 3: Green
            [59, 130, 246, 255],     // 4: Blue
            [250, 204, 21, 255],     // 5: Yellow
            [168, 85, 247, 255],     // 6: Purple
            [255, 255, 255, 255],    // 7: White
            [20, 20, 24, 255],       // 8: Near-black
        ];

        Self {
            mode,
            accent,
            accent_soft,
            bg,
            surface,
            border,
            text,
            text_muted,
            is_dark,
            palette,
        }
    }

    pub fn accent_hex(&self) -> String {
        rgba_to_hex(self.accent)
    }

    pub fn apply_custom_palette(&mut self, hexes: &[String]) {
        for (i, h) in hexes.iter().enumerate() {
            if i < self.palette.len() {
                if let Some(rgba) = parse_hex_color(h) {
                    self.palette[i] = rgba;
                }
            }
        }
    }
}

pub fn rgba_to_hex(rgba: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2])
}

fn xdg_config_dir() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        Some(PathBuf::from(xdg))
    } else {
        env::var("HOME").ok().map(|h| PathBuf::from(h).join(".config"))
    }
}

fn kdeglobals_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg).join("kdeglobals");
        if p.exists() {
            return Some(p);
        }
    }
    env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config").join("kdeglobals"))
        .filter(|p| p.exists())
}

fn parse_kde_accent(content: &str) -> Option<[u8; 3]> {
    for line in content.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("AccentColor=") {
            let parts: Vec<&str> = val.split(',').collect();
            if parts.len() >= 3 {
                if let (Ok(r), Ok(g), Ok(b)) = (
                    parts[0].trim().parse::<u8>(),
                    parts[1].trim().parse::<u8>(),
                    parts[2].trim().parse::<u8>(),
                ) {
                    return Some([r, g, b]);
                }
            }
        }
    }
    None
}

fn parse_kde_is_dark(content: &str) -> Option<bool> {
    for line in content.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("ColorScheme=") {
            let lower = val.to_ascii_lowercase();
            return Some(lower.contains("dark"));
        }
    }
    None
}

pub fn parse_hex_color(s: &str) -> Option<Rgba> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some([r, g, b, 255])
    } else {
        None
    }
}

impl Theme {
    pub fn apply_custom_accent(&mut self, custom_accent: Option<&str>) {
        if let Some(hex) = custom_accent {
            if let Some(c) = parse_hex_color(hex) {
                self.accent = c;
                self.accent_soft = [c[0], c[1], c[2], if self.is_dark { 58 } else { 42 }];
            }
        }
    }
}
