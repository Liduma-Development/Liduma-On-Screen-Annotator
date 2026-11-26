use std::env;
use std::fs;
use std::path::PathBuf;

/// RGBA color with 0..=255 components.
pub type Rgba = [u8; 4];

/// System-derived theme for Losa (overlay HUD + TUI).
#[derive(Debug, Clone)]
pub struct Theme {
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
        let mut accent = [233, 100, 58, 255]; // KDE Breeze orange fallback (#E9643A)
        let mut is_dark = true;

        if let Some(kde_path) = kdeglobals_path() {
            if let Ok(content) = fs::read_to_string(kde_path) {
                if let Some(rgb) = parse_kde_accent(&content) {
                    accent = [rgb[0], rgb[1], rgb[2], 255];
                }
                if let Some(dark) = parse_kde_is_dark(&content) {
                    is_dark = dark;
                }
            }
        }

        if let Ok(hex) = env::var("LOSA_ACCENT") {
            if let Some(rgba) = parse_hex_color(&hex) {
                accent = rgba;
            }
        }

        let accent_soft = [accent[0], accent[1], accent[2], 64];

        let (bg, surface, border, text, text_muted) = if is_dark {
            (
                [24, 24, 28, 232],
                [36, 37, 43, 242],
                [64, 66, 76, 255],
                [244, 244, 246, 255],
                [168, 170, 180, 255],
            )
        } else {
            (
                [245, 245, 248, 236],
                [255, 255, 255, 245],
                [200, 202, 210, 255],
                [28, 28, 32, 255],
                [105, 108, 118, 255],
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
        format!("#{:02X}{:02X}{:02X}", self.accent[0], self.accent[1], self.accent[2])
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
