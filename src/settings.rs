//! handsfree's own settings: `~/.config/handsfree/config.toml`.

use crate::omarchy::config::config_home;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct Settings {
    /// The shortcut `handsfree setup` wrote into your Hyprland config.
    pub hotkey: String,
    pub model: Model,
    pub ui: Ui,
    pub safety: Safety,
    pub privacy: Privacy,
    pub voice: Voice,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Model {
    pub provider: Provider,
    /// The model's id, as its provider writes it.
    pub name: String,
    /// Where to find it, for `local` and `custom`. Usually ends in /v1.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// low, medium, high, xhigh or max. Low answers fastest.
    pub effort: String,
    /// Stop after this many model turns on one request.
    pub max_turns: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    /// Nobody, until the user chooses. No account, plan or key is looked for or used
    /// before that. Up to 0.6.8 `auto` took whatever Claude sign-in it found, and
    /// nobody chose that, so it means this too.
    #[serde(rename = "none", alias = "auto")]
    Nobody,
    /// The Claude API directly.
    #[serde(alias = "api")]
    ClaudeApi,
    /// Your `claude` command, as long as a Claude plan includes it.
    ClaudeCode,
    Openai,
    Google,
    Xai,
    Meta,
    Mistral,
    Openrouter,
    /// Ollama, or anything like it, on this computer.
    Local,
    /// Any address that works like OpenAI's Chat Completions.
    Custom,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    pub position: Position,
    pub cursor: Cursor,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Cursor {
    /// Jump straight to the target.
    Instant,
    /// A short glide you can follow.
    Fast,
    /// Slow enough to watch every step.
    Slow,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Safety {
    /// Before 0.6.5, how long until a risky action went ahead without an answer.
    /// Now nothing does, but a file that still says this is fine.
    #[serde(rename = "confirm_seconds", skip_serializing)]
    _confirm_seconds: IgnoredAny,
    /// Let go when you move the mouse.
    pub yield_to_mouse: bool,
    /// Go by what buttons, links, menus, lists and search fields are called in any
    /// app or page, instead of asking. They can be called anything. It's only
    /// written when it's on, so older versions can still read the file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trust_labels: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    /// While a window whose class contains one of these is on screen, nothing
    /// is captured, and its controls are never read.
    pub never_look_at: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Voice {
    /// Listen as soon as handsfree opens.
    pub listen_on_open: bool,
    /// PipeWire source to record from; empty follows the system default.
    pub microphone: String,
    /// Turn a microphone that's drowning in its own noise down while
    /// listening, and put your level back afterwards.
    pub auto_level: bool,
    /// Remember what misheard requests turned out to mean.
    pub learn: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self { provider: Provider::Nobody, name: "claude-opus-5-6".into(), address: String::new(), effort: "low".into(), max_turns: 40 }
    }
}

impl Default for Ui {
    fn default() -> Self {
        Self { position: Position::Bottom, cursor: Cursor::Fast }
    }
}

impl Default for Safety {
    fn default() -> Self {
        Self { _confirm_seconds: IgnoredAny, yield_to_mouse: true, trust_labels: false }
    }
}

impl Default for Privacy {
    fn default() -> Self {
        let apps = ["1password", "bitwarden", "keepassxc", "proton-pass", "gcr-prompter", "polkit"];
        Self { never_look_at: apps.map(String::from).to_vec() }
    }
}

impl Default for Voice {
    fn default() -> Self {
        Self { listen_on_open: true, microphone: String::new(), auto_level: true, learn: true }
    }
}

pub fn path() -> PathBuf {
    config_home().join("handsfree/config.toml")
}

impl Settings {
    /// Missing file means defaults; a broken one is an error worth showing.
    pub fn load() -> Result<Self> {
        match std::fs::read_to_string(path()) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("in {}", path().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path().display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let text = format!("# handsfree settings. `handsfree config` shows what's in effect.\n\n{}", toml::to_string_pretty(self)?);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
    }

    pub fn is_private(&self, class: &str) -> bool {
        let class = class.to_lowercase();
        self.privacy.never_look_at.iter().any(|p| !p.is_empty() && class.contains(&p.to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_typos() {
        let s = Settings::default();
        assert_eq!(toml::from_str::<Settings>(&toml::to_string_pretty(&s).unwrap()).unwrap(), s);
        assert_eq!(toml::from_str::<Settings>("[model]\neffort = \"high\"").unwrap().model.name, "claude-opus-5-6");
        assert!(toml::from_str::<Settings>("[model]\nefort = \"high\"").is_err());
        assert!(s.is_private("com.bitwarden.desktop"));
        // Files from before nothing went ahead on a timer still load, and forget about it.
        let old: Settings = toml::from_str("[safety]\nconfirm_seconds = 3\nyield_to_mouse = false").unwrap();
        assert!(!old.safety.yield_to_mouse && !toml::to_string_pretty(&old).unwrap().contains("confirm_seconds"));
        // Nobody chose what older versions wrote there by themselves.
        for file in ["", "[model]\nprovider = \"auto\"", "[model]\nprovider = \"none\""] {
            assert_eq!(toml::from_str::<Settings>(file).unwrap().model.provider, Provider::Nobody, "{file}");
        }
        assert_eq!(toml::from_str::<Settings>("[model]\nprovider = \"claude-code\"").unwrap().model.provider, Provider::ClaudeCode);
        // What an app calls its buttons counts for something only if you say so.
        assert!(!old.safety.trust_labels && !toml::to_string_pretty(&old).unwrap().contains("trust_labels"));
        let on: Settings = toml::from_str("[safety]\ntrust_labels = true").unwrap();
        assert!(on.safety.trust_labels && toml::from_str::<Settings>(&toml::to_string_pretty(&on).unwrap()).unwrap() == on);
    }
}
