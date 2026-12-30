//! Who can answer besides Claude: where they are, which models to suggest, and
//! the keys for them, which come from the environment or the system keyring.

use crate::{
    open::Wire,
    settings::{self, Provider},
};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::Write,
    process::{Command, Stdio},
    sync::{LazyLock, Mutex},
    time::Duration,
};

/// A model's id, what people call it, and what sets it apart.
pub type Model = (&'static str, &'static str, &'static str);

pub struct About {
    pub name: &'static str,
    pub base: &'static str,
    pub wire: Wire,
    /// Environment variables that may hold the key; the first is the usual one.
    pub env: &'static [&'static str],
    /// Where to make a key.
    pub keys: &'static str,
    /// The first is the default. Any other id can be typed in or picked from their list.
    pub models: &'static [Model],
    pub note: &'static str,
}

pub const ALL: [(Provider, &str); 11] = [
    (Provider::Nobody, "Nobody yet"),
    (Provider::ClaudeCode, "Claude Code, your plan"),
    (Provider::ClaudeApi, "Claude API"),
    (Provider::Openai, "OpenAI"),
    (Provider::Google, "Google Gemini"),
    (Provider::Xai, "xAI Grok"),
    (Provider::Meta, "Meta Muse"),
    (Provider::Mistral, "Mistral"),
    (Provider::Openrouter, "OpenRouter"),
    (Provider::Local, "On this computer"),
    (Provider::Custom, "Another address"),
];

const CLAUDE: About = About {
    name: "Claude",
    base: "https://api.anthropic.com/v1",
    wire: Wire::Chat,
    env: &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"],
    keys: "https://platform.claude.com/settings/keys",
    models: &[
        ("claude-opus-5-6", "Opus 5.6", "The default"),
        ("claude-sonnet-5-6", "Sonnet 5.6", "Half the price of Opus through the API"),
        ("claude-haiku-5-5", "Haiku 5.5", "The smallest, and by far the cheapest"),
        ("claude-fable-5-2", "Fable 5.2", "The most capable, at twice the price of Opus through the API"),
    ],
    note: "",
};

const OPENAI: About = About {
    name: "OpenAI",
    base: "https://api.openai.com/v1",
    wire: Wire::Responses,
    env: &["OPENAI_API_KEY"],
    keys: "https://platform.openai.com/api-keys",
    models: &[
        ("gpt-6.1-terra", "GPT-6.1 Terra", "Fast, and made for precise computer use"),
        ("gpt-6.2-sol", "GPT-6.2 Sol", "Their everyday model, at twice the price of Terra"),
        ("gpt-6-luna", "GPT-6 Luna", "The smallest and cheapest"),
        ("gpt-6.3-astra", "GPT-6.3 Astra", "The most capable, and the most expensive"),
    ],
    note: "",
};

const GOOGLE: About = About {
    name: "Google",
    base: "https://generativelanguage.googleapis.com/v1beta/openai",
    wire: Wire::Chat,
    env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
    keys: "https://aistudio.google.com/apikey",
    models: &[
        ("gemini-helium", "Gemini Helium", "Quick and efficient"),
        ("gemini-4-neon", "Gemini 4 Neon", "More capable, at twice the price"),
        ("gemini-4-carbon", "Gemini 4 Carbon", "Their strongest at reasoning"),
    ],
    note: "On Google's free quota, Google uses what's sent, pictures of your screen included, to improve its products, and people there may read it. With billing on, it doesn't.",
};

const XAI: About = About {
    name: "xAI",
    base: "https://api.x.ai/v1",
    wire: Wire::Responses,
    env: &["XAI_API_KEY"],
    keys: "https://console.x.ai",
    models: &[("grok-4.7", "Grok 4.7", "Their most capable"), ("grok-4.3", "Grok 4.3", "Cheaper")],
    note: "",
};

const META: About = About {
    name: "Meta",
    base: "https://api.meta.ai/v1",
    wire: Wire::Responses,
    env: &["MODEL_API_KEY", "META_API_KEY"],
    keys: "https://dev.meta.ai",
    models: &[
        ("muse-spark-1.3", "Muse Spark 1.3", "The all-rounder"),
        ("muse-ember-1.1", "Muse Ember 1.1", "Small and cheap"),
        ("muse-wonder-1.0", "Muse Wonder 1.0", "The most capable, and the most expensive"),
    ],
    note: "Meta may train on what's sent to models with “contributor” in their name.",
};

const MISTRAL: About = About {
    name: "Mistral",
    base: "https://api.mistral.ai/v1",
    wire: Wire::Chat,
    env: &["MISTRAL_API_KEY"],
    keys: "https://console.mistral.ai/api-keys",
    models: &[("mistral-large-4-0", "Mistral Large 4", "Their most capable"), ("mistral-small-latest", "Mistral Small", "Smaller and cheaper")],
    note: "",
};

const OPENROUTER: About = About {
    name: "OpenRouter",
    base: "https://openrouter.ai/api/v1",
    wire: Wire::Chat,
    env: &["OPENROUTER_API_KEY"],
    keys: "https://openrouter.ai/settings/keys",
    models: &[
        ("openai/gpt-6.1-terra", "GPT-6.1 Terra", "OpenAI"),
        ("google/gemini-helium", "Gemini Helium", "Google"),
        ("x-ai/grok-4.7", "Grok 4.7", "xAI"),
        ("meta/muse-spark-1.3", "Muse Spark 1.3", "Meta"),
        ("anthropic/claude-sonnet-5.6", "Claude Sonnet 5.6", "Anthropic"),
        ("moonshotai/kimi-k3.2-flash", "Kimi K3.2 Flash", "Moonshot"),
    ],
    note: "One key for models from nearly everyone. Who runs a model, and what they keep, differs: see your privacy settings at OpenRouter.",
};

const LOCAL: About = About {
    name: "The model on this computer",
    base: "http://localhost:11434/v1",
    wire: Wire::Chat,
    env: &[],
    keys: "",
    models: &[],
    note: "Nothing leaves this computer, unless you pick one of Ollama's cloud models. It needs Ollama or something like it running, a model that can see pictures, and at least 32,000 tokens of context. Ollama often starts with 4,000, which is too few.",
};

const CUSTOM: About = About {
    name: "Your provider",
    base: "",
    wire: Wire::Chat,
    env: &["HANDSFREE_API_KEY"],
    keys: "",
    models: &[],
    note: "Anything that works like OpenAI's Chat Completions: usually an address that ends in /v1.",
};

pub fn about(provider: Provider) -> &'static About {
    match provider {
        Provider::Nobody | Provider::ClaudeCode | Provider::ClaudeApi => &CLAUDE,
        Provider::Openai => &OPENAI,
        Provider::Google => &GOOGLE,
        Provider::Xai => &XAI,
        Provider::Meta => &META,
        Provider::Mistral => &MISTRAL,
        Provider::Openrouter => &OPENROUTER,
        Provider::Local => &LOCAL,
        Provider::Custom => &CUSTOM,
    }
}

/// These point at a picture on a grid from 0 to 1000, whatever its size.
pub fn uses_grid(model: &settings::Model) -> bool {
    let name = model.name.to_lowercase();
    ["gemini", "muse", "qwen"].iter().any(|m| name.contains(m)) && !name.contains("qwen2")
}

/// The address requests go to, if it's one a key and a screen may be sent to.
pub fn address(model: &settings::Model) -> Result<String> {
    let given = model.address.trim().trim_end_matches('/');
    let own = matches!(model.provider, Provider::Local | Provider::Custom);
    if !own || given.is_empty() && model.provider == Provider::Local {
        return Ok(about(model.provider).base.into());
    }
    if given.is_empty() {
        bail!("no address yet: enter the one your provider gives");
    }
    let url = reqwest::Url::parse(given).with_context(|| format!("{given} isn't an address"))?;
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    let ip = host.parse::<std::net::IpAddr>().ok();
    let here = host == "localhost" || ip.is_some_and(|ip| ip.is_loopback());
    if model.provider == Provider::Local && !here {
        bail!("{host} isn't this computer: choose “Another address” for it");
    }
    let near = here || host.ends_with(".local") || ip.is_some_and(|ip| match ip {
        std::net::IpAddr::V4(ip) => ip.is_private(),
        std::net::IpAddr::V6(ip) => ip.is_unique_local(),
    });
    match url.scheme() {
        "https" => Ok(given.into()),
        "http" if near => Ok(given.into()),
        "http" => bail!("{host} needs an https:// address, or anyone on the way could read your screen"),
        _ => bail!("an address starts with https://"),
    }
}

/// A key, and where it was found.
#[derive(Clone, PartialEq)]
pub enum Key {
    Env(&'static str, String),
    Saved(String),
}

impl Key {
    pub fn value(&self) -> &str {
        match self {
            Key::Env(_, value) | Key::Saved(value) => value,
        }
    }

    pub fn from(&self) -> &'static str {
        match self {
            Key::Env(name, _) => name,
            Key::Saved(_) => "the key in your keyring",
        }
    }
}

/// What the keyring said, so it's asked once and not for every request.
static SAVED: LazyLock<Mutex<HashMap<&'static str, Option<String>>>> = LazyLock::new(Default::default);

fn from_env(provider: Provider) -> Option<Key> {
    about(provider).env.iter().find_map(|name| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).map(|v| Key::Env(name, v)))
}

/// Whether a key can be saved for them. Claude's other ways in have their own sign-in.
pub fn takes_key(provider: Provider) -> bool {
    !matches!(provider, Provider::Nobody | Provider::ClaudeCode | Provider::Local)
}

/// Takes a moment the first time, and as long as the user does if their keyring is locked.
pub fn key(provider: Provider) -> Option<Key> {
    if !takes_key(provider) {
        return None;
    }
    let about = about(provider);
    from_env(provider).or_else(|| {
        let known = SAVED.lock().unwrap().get(about.name).cloned();
        known.unwrap_or_else(|| {
            let found = look_up(about.name);
            SAVED.lock().unwrap().insert(about.name, found.clone());
            found
        })
        .map(Key::Saved)
    })
}

/// Whether `key` can answer without asking the keyring.
pub fn key_known(provider: Provider) -> bool {
    !takes_key(provider) || from_env(provider).is_some() || SAVED.lock().unwrap().contains_key(about(provider).name)
}

/// Ask the keyring again. Says whether anything is different.
pub fn recheck_keys() -> bool {
    let before = SAVED.lock().unwrap().clone();
    let now: HashMap<_, _> = before.keys().map(|name| (*name, look_up(name))).collect();
    let changed = now != before;
    *SAVED.lock().unwrap() = now;
    changed
}

fn secret_tool(verb: &str, name: &str) -> Command {
    let mut command = Command::new("secret-tool");
    command.arg(verb);
    if verb == "store" {
        command.arg(format!("--label=handsfree: {name} key"));
    }
    command.args(["application", "handsfree", "provider", &name.to_lowercase()]).stderr(Stdio::null());
    command
}

fn look_up(name: &str) -> Option<String> {
    let out = secret_tool("lookup", name).stdin(Stdio::null()).output().ok()?;
    let key = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !key.is_empty()).then_some(key)
}

/// Keep a key in the system keyring. It goes in through a pipe, since other
/// programs can read a command line.
pub fn save_key(provider: Provider, key: &str) -> Result<()> {
    let name = about(provider).name;
    let key = key.trim();
    if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c.is_control() || !c.is_ascii()) {
        bail!("that doesn't look like a key");
    }
    let mut child = secret_tool("store", name)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("the `secret-tool` command is missing: install libsecret")?;
    child.stdin.take().unwrap().write_all(key.as_bytes())?;
    if !child.wait()?.success() {
        bail!("your keyring didn't take the key");
    }
    SAVED.lock().unwrap().insert(name, Some(key.into()));
    Ok(())
}

pub fn remove_key(provider: Provider) -> Result<()> {
    let name = about(provider).name;
    if !secret_tool("clear", name).status().context("asking your keyring")?.success() {
        bail!("your keyring didn't remove the key");
    }
    SAVED.lock().unwrap().insert(name, None);
    Ok(())
}

/// The ids of what a provider has on offer now, newest first when it says.
pub async fn list(model: &settings::Model) -> Result<Vec<String>> {
    let about = about(model.provider);
    let mut request = crate::open::http()?.get(format!("{}/models", address(model)?)).timeout(Duration::from_secs(20));
    if let Some(key) = key(model.provider) {
        request = request.bearer_auth(key.value());
    }
    let answer = request.send().await.map_err(|e| crate::open::unreachable(about.name, &e))?;
    let status = answer.status();
    let text = answer.text().await?;
    if !status.is_success() {
        bail!("{}", crate::open::complaint(about.name, status.as_u16(), &text));
    }
    let models = ids(&serde_json::from_str(&text).with_context(|| format!("{} sent something that isn't a list", about.name))?);
    if models.is_empty() {
        bail!("{} lists no models", about.name);
    }
    Ok(models)
}

fn ids(answer: &Value) -> Vec<String> {
    // Made for something else than answering in words.
    const OTHER: [&str; 19] = [
        "embed", "tts", "whisper", "image", "audio", "live", "realtime", "transcribe", "moderation", "video", "imagine", "sora", "veo", "lyria", "voice", "banana", "ocr", "segment", "guard",
    ];
    let mut found: Vec<(i64, String)> = answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["created"].as_i64().unwrap_or(0), m["id"].as_str()?.trim_start_matches("models/").to_string())))
        .filter(|(_, id)| !OTHER.iter().any(|o| id.contains(o)))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.dedup();
    found.into_iter().map(|m| m.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_only_goes_over_a_safe_line() {
        let at = |provider, address: &str| super::address(&settings::Model { provider, address: address.into(), ..Default::default() });
        assert_eq!(at(Provider::Openai, "http://evil.example").unwrap(), "https://api.openai.com/v1", "only their own address");
        assert_eq!(at(Provider::Local, "").unwrap(), "http://localhost:11434/v1");
        for fine in ["https://llm.example.com/v1", "http://localhost:1234/v1", "http://127.0.0.1:8080/v1", "http://192.168.1.5/v1", "http://[::1]:8080/v1"] {
            assert_eq!(at(Provider::Custom, &format!("{fine}/")).unwrap(), fine);
        }
        assert!(at(Provider::Local, "http://[::1]:8080/v1").is_ok());
        for away in ["https://llm.example.com/v1", "http://192.168.1.5/v1", "http://localhost.example.com/v1"] {
            assert!(at(Provider::Local, away).is_err(), "{away} isn't here");
        }
        for not in ["", "http://llm.example.com/v1", "http://8.8.8.8/v1", "ftp://x/v1", "llm.example.com"] {
            assert!(at(Provider::Custom, not).is_err(), "{not}");
        }
    }

    #[test]
    fn lists_only_what_can_answer() {
        let answer = serde_json::json!({"data": [
            {"id": "old-model", "created": 1}, {"id": "text-embedding-3", "created": 9}, {"id": "models/new-model", "created": 5}, {"id": "new-model-tts", "created": 6},
        ]});
        assert_eq!(ids(&answer), ["new-model", "old-model"]);
    }

    #[test]
    fn everyone_can_be_chosen() {
        for (provider, _) in ALL {
            let about = about(provider);
            assert!(about.base.is_empty() || provider == Provider::Local || about.base.starts_with("https://") && !about.base.ends_with('/'));
            assert!(about.models.is_empty() == matches!(provider, Provider::Local | Provider::Custom));
        }
    }
}
