//! Colors, font and corner style from the current Omarchy theme.

use super::config::{config_home, state_home};
use crate::hypr;
use std::{path::PathBuf, process::Command};

pub type Rgb = [u8; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    pub background: Rgb,
    pub foreground: Rgb,
    pub accent: Rgb,
    pub muted: Rgb,
    pub danger: Rgb,
    pub font: String,
    pub rounding: f32,
}

pub fn dir() -> PathBuf {
    let state = state_home().join("omarchy/current");
    if state.join("theme").exists() { state } else { config_home().join("omarchy/current") }
}

pub fn current() -> Theme {
    let dir = dir();
    let colors: toml::Table =
        std::fs::read_to_string(dir.join("theme/colors.toml")).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    let color = |names: &[&str], fallback: Rgb| {
        names.iter().find_map(|n| colors.get(*n)?.as_str().and_then(hex)).unwrap_or(fallback)
    };
    let background = color(&["background"], [16, 18, 20]);
    let foreground = color(&["foreground"], [235, 235, 230]);
    Theme {
        name: std::fs::read_to_string(dir.join("theme.name")).map(|n| n.trim().to_string()).unwrap_or_default(),
        background,
        foreground,
        accent: color(&["accent", "color4"], [120, 170, 240]),
        // Theme "muted" colors are often too faint to read; mixing the text
        // color into the background keeps contrast on any theme.
        muted: mix(background, foreground, 0.62),
        danger: color(&["red", "color1"], [228, 110, 110]),
        font: monospace(),
        rounding: rounding(),
    }
}

fn hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_start_matches('#');
    if s.len() < 6 || !s.is_ascii() {
        return None;
    }
    let part = |i| u8::from_str_radix(&s[i..i + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// Omarchy's font command sets the system monospace alias.
fn monospace() -> String {
    Command::new("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "monospace".into())
}

fn rounding() -> f32 {
    hypr::request("j/getoption decoration:rounding")
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["int"].as_f64())
        .unwrap_or(0.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hex_colors() {
        assert_eq!(hex("#61D6FF"), Some([0x61, 0xD6, 0xFF]));
        assert_eq!(hex("nope"), None);
        assert_eq!(mix([0, 0, 0], [100, 200, 50], 0.5), [50, 100, 25]);
    }
}
