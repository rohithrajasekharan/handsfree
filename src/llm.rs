//! Streams the model's answer: straight from the Claude API when there are
//! credentials, otherwise through the signed-in Claude Code command, kept
//! running so only the first request pays for starting it.
//!
//! Either way the conversation only ever grows. Claude ties its thinking to the
//! exact history before it, and an unchanged prefix is also what gets cached.

use crate::settings::{self, Provider};
use anthropic::{
    Client,
    streaming::MessageStream,
    types::beta::messages::{
        BetaBase64ImageSourceMediaType, BetaCacheControl, BetaContentBlockParam, BetaEffortLevel, BetaFallbacksParam, BetaImageBlockParam,
        BetaMessageParam, BetaMessageStreamEvent, BetaOutputConfig, BetaStopReason, MessageCreateParams,
    },
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
};

pub struct Turn {
    pub text: String,
    pub jpeg: Option<Vec<u8>>,
}

pub struct Llm {
    backend: Backend,
    pub turns: u32,
}

enum Backend {
    Api(Box<Api>),
    ClaudeCode(Box<ClaudeCode>),
}

struct Api {
    client: Client,
    model: String,
    effort: String,
    system: String,
    history: Vec<BetaMessageParam>,
    stream: Option<MessageStream<BetaMessageStreamEvent>>,
    said: String,
}

struct ClaudeCode {
    child: Child,
    /// Lines go through a task, so giving up on a request can't leave half of one behind.
    stdin: mpsc::UnboundedSender<String>,
    out: Lines<BufReader<ChildStdout>>,
    busy: bool,
    requests: u32,
}

/// Models to offer, with what sets them apart. Any other name can be typed in.
pub const MODELS: [(&str, &str, &str); 4] = [
    ("claude-opus-5-6", "Opus 5.6", "The default"),
    ("claude-sonnet-5-6", "Sonnet 5.6", "Half the price of Opus through the API"),
    ("claude-haiku-5-5", "Haiku 5.5", "The smallest, and by far the cheapest"),
    ("claude-fable-5-2", "Fable 5.2", "The most capable, at twice the price of Opus through the API"),
];

/// Models the API can hand to another one when they decline a request.
const FALL_BACK: [&str; 7] =
    ["claude-fable-5-2", "claude-fable-5-1", "claude-opus-5-6", "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-6", "claude-sonnet-5-5"];

/// Which way requests will go, and why, for `handsfree config`.
pub fn choose(settings: &settings::Model) -> Result<(Provider, String)> {
    let api = api_credentials();
    let cli = claude_command();
    match (settings.provider, api, cli) {
        (Provider::Auto | Provider::Api, Some(found), _) => Ok((Provider::Api, format!("Claude API, {found}"))),
        (Provider::Auto | Provider::ClaudeCode, _, Some(path)) => Ok((Provider::ClaudeCode, format!("Claude Code at {}", crate::omarchy::config::tilde(&path.to_string_lossy())))),
        (Provider::Api, None, _) => bail!("no Claude API credentials found: run `ant auth login`, or set ANTHROPIC_API_KEY in ~/.config/uwsm/env.d"),
        (Provider::ClaudeCode, _, None) => bail!("the `claude` command isn't installed"),
        (Provider::Auto, None, None) => {
            bail!("no model to talk to: install Claude Code and sign in with `claude`, or run `ant auth login` for the Claude API")
        }
    }
}

fn api_credentials() -> Option<&'static str> {
    for name in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
        if std::env::var(name).is_ok_and(|v| !v.trim().is_empty()) {
            return Some(name);
        }
    }
    // Only whether a sign-in exists; the SDK reads and refreshes it.
    let store = crate::omarchy::config::config_home().join("anthropic/credentials");
    std::fs::read_dir(store).ok()?.next().map(|_| "signed in with ant")
}

fn claude_command() -> Option<PathBuf> {
    let home = crate::omarchy::config::home();
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain([home.join(".local/bin"), home.join(".claude/local")])
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
}

impl Llm {
    pub fn start(settings: &settings::Model, system: String) -> Result<Self> {
        let backend = match choose(settings)?.0 {
            Provider::Api => Backend::Api(Box::new(Api {
                client: Client::from_env()?,
                model: settings.name.clone(),
                effort: settings.effort.clone(),
                system,
                history: vec![],
                stream: None,
                said: String::new(),
            })),
            _ => Backend::ClaudeCode(Box::new(ClaudeCode::spawn(settings, &system)?)),
        };
        Ok(Self { backend, turns: 0 })
    }

    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        self.turns += 1;
        match &mut self.backend {
            Backend::Api(api) => api.send(turn).await,
            Backend::ClaudeCode(cc) => cc.send(turn).await,
        }
    }

    /// The next piece of the answer; `None` once it's complete. Safe to drop
    /// while waiting.
    pub async fn next(&mut self) -> Result<Option<String>> {
        match &mut self.backend {
            Backend::Api(api) => api.next().await,
            Backend::ClaudeCode(cc) => cc.next().await,
        }
    }

    /// Whether it's still there to answer.
    pub fn alive(&mut self) -> bool {
        match &mut self.backend {
            Backend::Api(_) => true,
            Backend::ClaudeCode(cc) => matches!(cc.child.try_wait(), Ok(None)),
        }
    }

    /// Stop the current answer, keeping the conversation usable.
    pub async fn cancel(&mut self) -> Result<()> {
        match &mut self.backend {
            Backend::Api(api) => api.cancel(),
            Backend::ClaudeCode(cc) => cc.cancel().await?,
        }
        Ok(())
    }
}

impl Api {
    async fn send(&mut self, turn: Turn) -> Result<()> {
        self.cancel();
        let mut content: Vec<BetaContentBlockParam> = Vec::new();
        if let Some(jpeg) = turn.jpeg {
            content.push(BetaImageBlockParam::from_bytes(jpeg, BetaBase64ImageSourceMediaType::Jpeg).into());
        }
        content.push(BetaContentBlockParam::text(turn.text));
        self.history.push(BetaMessageParam::user(content));
        let effort = match self.effort.as_str() {
            "medium" => BetaEffortLevel::Medium,
            "high" => BetaEffortLevel::High,
            "xhigh" => BetaEffortLevel::XHigh,
            "max" => BetaEffortLevel::Max,
            _ => BetaEffortLevel::Low,
        };
        let mut params = MessageCreateParams::new(self.model.as_str(), self.history.clone(), 8000)
            .system(self.system.as_str())
            .output_config(BetaOutputConfig::new().effort(effort))
            .cache_control(BetaCacheControl::ephemeral());
        if FALL_BACK.contains(&self.model.as_str()) {
            // If a safety classifier declines, another model answers instead.
            params = params.add_beta("server-side-fallback-2026-07-01").fallbacks(BetaFallbacksParam::Default);
        }
        self.said.clear();
        match self.client.beta().messages().create_stream(params).accumulate().await {
            Ok(stream) => self.stream = Some(stream),
            Err(e) => {
                self.history.pop();
                return Err(e).context("asking Claude");
            }
        }
        Ok(())
    }

    async fn next(&mut self) -> Result<Option<String>> {
        let Some(stream) = &mut self.stream else { return Ok(None) };
        while let Some(event) = stream.try_next().await.context("reading Claude's answer")? {
            if let Some(text) = event.text_delta() {
                self.said.push_str(text);
                return Ok(Some(text.to_string()));
            }
        }
        let mut message = self.stream.take().unwrap().final_message().await?;
        if message.stop_reason == Some(BetaStopReason::Refusal) {
            self.history.pop();
            bail!("Claude declined this request");
        }
        // Thinking before a fallback came from the model that declined.
        if let Some(at) = message.content.iter().position(|b| b.kind() == "fallback") {
            let mut n = 0;
            message.content.retain(|b| {
                n += 1;
                n > at || !b.kind().contains("thinking")
            });
        }
        self.history.push(message.into());
        Ok(None)
    }

    fn cancel(&mut self) {
        if self.stream.take().is_some() {
            let said = if self.said.trim().is_empty() { "(interrupted)" } else { self.said.trim_end() };
            self.history.push(BetaMessageParam::assistant(said));
        }
    }
}

impl ClaudeCode {
    fn spawn(settings: &settings::Model, system: &str) -> Result<Self> {
        let path = claude_command().context("the `claude` command isn't installed")?;
        // An empty folder, so no project instructions or files come along.
        let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR isn't set")?).join("handsfree-empty");
        std::fs::create_dir_all(&dir)?;
        let mut child = Command::new(path)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--include-partial-messages", "--verbose"])
            // It only answers. handsfree decides what runs.
            .args(["--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"])
            .args(["--model", &settings.name, "--effort", &settings.effort, "--system-prompt", system])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting Claude Code")?;
        let mut pipe: ChildStdin = child.stdin.take().unwrap();
        let (stdin, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if pipe.write_all(line.as_bytes()).await.is_err() || pipe.flush().await.is_err() {
                    break;
                }
            }
        });
        let out = BufReader::with_capacity(1 << 16, child.stdout.take().unwrap()).lines();
        Ok(Self { child, stdin, out, busy: false, requests: 0 })
    }

    fn write(&mut self, message: Value) -> Result<()> {
        self.stdin.send(format!("{message}\n")).ok().context("Claude Code stopped")
    }

    async fn send(&mut self, turn: Turn) -> Result<()> {
        if self.busy {
            self.cancel().await?;
        }
        let mut content = Vec::new();
        if let Some(jpeg) = turn.jpeg {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": base64(&jpeg)}}));
        }
        content.push(json!({"type": "text", "text": turn.text}));
        self.write(json!({"type": "user", "message": {"role": "user", "content": content}}))?;
        self.busy = true;
        Ok(())
    }

    async fn next(&mut self) -> Result<Option<String>> {
        while self.busy {
            let Some(line) = self.out.next_line().await? else {
                self.busy = false;
                let status = self.child.wait().await?;
                bail!("Claude Code stopped ({status}). Try running `claude` in a terminal to check you're signed in");
            };
            let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
            match event["type"].as_str() {
                Some("stream_event") => {
                    if let Some(text) = event["event"]["delta"]["text"].as_str() {
                        return Ok(Some(text.to_string()));
                    }
                }
                Some("result") => {
                    self.busy = false;
                    if event["is_error"] == true {
                        bail!("{}", event["result"].as_str().unwrap_or("Claude Code reported an error"));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    async fn cancel(&mut self) -> Result<()> {
        if !self.busy {
            return Ok(());
        }
        self.requests += 1;
        let id = format!("handsfree-{}", self.requests);
        self.write(json!({"type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}}))?;
        // An interrupted answer ends in a result marked as an error.
        let drain = async { while let Ok(Some(_)) = self.next().await {} };
        let _ = tokio::time::timeout(Duration::from_secs(3), drain).await;
        if self.busy {
            bail!("Claude Code didn't stop when asked");
        }
        Ok(())
    }
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }

    /// Talks to the real model: `cargo test -- --ignored interrupt`.
    #[tokio::test]
    #[ignore]
    async fn interrupting_keeps_the_conversation() {
        let mut llm = Llm::start(&settings::Model::default(), "Do exactly as asked, with no extra words.".into()).unwrap();
        llm.send(Turn { text: "The secret word is plum. Count from 1 to 400, one number per line.".into(), jpeg: None }).await.unwrap();
        let mut seen = String::new();
        while !seen.contains("5\n") {
            seen.push_str(&llm.next().await.unwrap().expect("ended early"));
        }
        let started = std::time::Instant::now();
        llm.cancel().await.unwrap();
        println!("cancelled in {:?}", started.elapsed());
        llm.send(Turn { text: "What is the secret word?".into(), jpeg: None }).await.unwrap();
        let mut answer = String::new();
        while let Some(text) = llm.next().await.unwrap() {
            answer.push_str(&text);
        }
        println!("{answer:?} after {:?}", started.elapsed());
        assert!(answer.to_lowercase().contains("plum"));
    }
}
