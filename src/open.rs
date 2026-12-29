//! Talks to everyone but Claude. They all took over one of OpenAI's two
//! formats: Responses, which can hand a model its earlier reasoning back, or the
//! older Chat Completions.

use crate::{
    llm::{Turn, base64},
    providers,
    settings::{self, Provider},
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wire {
    Responses,
    Chat,
}

/// Room for one answer, reasoning included.
const MOST: u32 = 16_000;
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

pub struct Open {
    http: reqwest::Client,
    provider: Provider,
    name: &'static str,
    url: String,
    key: Option<String>,
    wire: Wire,
    model: String,
    takes: Takes,
    /// What was found out about this model is kept here.
    known_as: String,
    cache_key: String,
    history: Vec<Value>,
    answer: Option<Answer>,
}

/// What a model takes is only known by asking, so these go when it objects.
#[derive(Clone)]
struct Takes {
    effort: Option<usize>,
    limit: bool,
    include: bool,
    cache_key: bool,
}

/// So the next conversation doesn't have to find out again.
static KNOWN: LazyLock<Mutex<HashMap<String, Takes>>> = LazyLock::new(Default::default);

/// One answer on its way in.
struct Answer {
    response: reqwest::Response,
    events: Events,
    said: String,
    thought: Thought,
    /// Chat Completions says why it ended before it ends.
    ended: bool,
}

pub fn http() -> Result<reqwest::Client> {
    // A model can think for minutes without a word.
    // Nobody here has a reason to send a screen on to another address.
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    Ok(client.connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(300)).build()?)
}

impl Open {
    pub fn new(settings: &settings::Model, system: String) -> Result<Self> {
        let about = providers::about(settings.provider);
        let wire = about.wire;
        let url = format!("{}/{}", providers::address(settings)?, if wire == Wire::Responses { "responses" } else { "chat/completions" });
        let known_as = format!("{url} {} {}", settings.name, settings.effort);
        let takes = KNOWN.lock().unwrap().get(&known_as).cloned().unwrap_or_else(|| Takes {
            effort: Some(EFFORTS.iter().position(|e| *e == settings.effort).unwrap_or(0)),
            limit: true,
            include: true,
            cache_key: matches!(settings.provider, Provider::Openai | Provider::Xai),
        });
        // They route a conversation by this to where its start is still in
        // memory, so it only has to differ between conversations.
        let mut id = [0u8; 16];
        std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut id)?;
        Ok(Self {
            http: http()?,
            provider: settings.provider,
            name: about.name,
            url,
            key: providers::key(settings.provider).map(|k| k.value().to_string()),
            wire,
            model: settings.name.clone(),
            takes,
            known_as,
            cache_key: id.iter().map(|b| format!("{b:02x}")).collect(),
            history: vec![json!({"role": "system", "content": system})],
            answer: None,
        })
    }

    /// Have a line open by the time there's something to ask.
    pub fn connect(&self) {
        let hello = self.http.get(&self.url).timeout(Duration::from_secs(10));
        tokio::spawn(async move {
            let _ = hello.send().await;
        });
    }

    fn body(&self) -> Value {
        let effort = self.takes.effort.map(|e| EFFORTS[e]);
        let mut body = json!({"model": self.model, "stream": true});
        match self.wire {
            Wire::Responses => {
                body["input"] = json!(self.history);
                // Nothing is kept there, so its reasoning comes back here, sealed.
                body["store"] = json!(false);
                if self.takes.include {
                    body["include"] = json!(["reasoning.encrypted_content"]);
                }
                if let Some(effort) = effort {
                    body["reasoning"] = json!({"effort": effort});
                }
                if self.takes.limit {
                    body["max_output_tokens"] = json!(MOST);
                }
            }
            Wire::Chat => {
                body["messages"] = json!(self.history);
                match effort {
                    Some(effort) if self.provider == Provider::Openrouter => body["reasoning"] = json!({"effort": effort}),
                    Some(effort) => body["reasoning_effort"] = json!(effort),
                    None => {}
                }
                if self.takes.limit {
                    body["max_tokens"] = json!(MOST);
                }
            }
        }
        if self.takes.cache_key {
            body["prompt_cache_key"] = json!(self.cache_key);
        }
        body
    }

    /// Leave out what it objected to. False when that isn't the trouble.
    fn give_in(&mut self, why: &str) -> bool {
        let why = why.to_lowercase();
        let about = |words: &[&str]| words.iter().any(|w| why.contains(w));
        let takes = &mut self.takes;
        if takes.include && self.wire == Wire::Responses && about(&["encrypted", "include"]) {
            takes.include = false;
        } else if takes.limit && about(&["max_tokens", "max_output_tokens", "max_completion_tokens"]) {
            takes.limit = false;
        } else if takes.cache_key && about(&["prompt_cache_key"]) {
            takes.cache_key = false;
        } else if takes.effort.is_some() && about(&["effort", "reasoning", "thinking"]) {
            // The top ones are the rarest. Without any it uses its own default.
            takes.effort = takes.effort.filter(|e| *e > 2).map(|e| e - 1);
        } else {
            return false;
        }
        true
    }

    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        self.cancel();
        let picture = turn.jpeg.map(|jpeg| format!("data:image/jpeg;base64,{}", base64(&jpeg)));
        let content = match self.wire {
            Wire::Responses => {
                let picture = picture.map(|p| json!({"type": "input_image", "image_url": p}));
                picture.into_iter().chain([json!({"type": "input_text", "text": turn.text})]).collect::<Vec<_>>()
            }
            Wire::Chat => {
                let picture = picture.map(|p| json!({"type": "image_url", "image_url": {"url": p}}));
                picture.into_iter().chain([json!({"type": "text", "text": turn.text})]).collect()
            }
        };
        self.history.push(json!({"role": "user", "content": content}));
        match self.ask().await {
            Ok(response) => {
                self.answer = Some(Answer { response, events: Events::default(), said: String::new(), thought: Thought::default(), ended: false });
                Ok(())
            }
            Err(e) => {
                self.history.pop();
                Err(e)
            }
        }
    }

    async fn ask(&mut self) -> Result<reqwest::Response> {
        let mut tries = 0;
        loop {
            let mut request = self.http.post(&self.url).header("content-type", "application/json").body(self.body().to_string());
            if let Some(key) = &self.key {
                request = request.bearer_auth(key);
            }
            let (wait, why) = match request.send().await {
                Ok(response) if response.status().is_success() => {
                    KNOWN.lock().unwrap().insert(self.known_as.clone(), self.takes.clone());
                    return Ok(response);
                }
                Ok(response) => {
                    let status = response.status().as_u16();
                    let wait = response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<f32>().ok());
                    let text = response.text().await.unwrap_or_default();
                    if matches!(status, 400 | 422) && self.give_in(&message(&text)) {
                        continue;
                    }
                    let why = anyhow!("{}", complaint(self.name, status, &text));
                    if !matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529) {
                        return Err(why);
                    }
                    (wait, why)
                }
                Err(e) => (None, unreachable(self.name, &e)),
            };
            // Longer than this, and the user had better know.
            let wait = wait.unwrap_or(0.4 * (tries + 1) as f32);
            if tries == 2 || wait > 4.0 {
                return Err(why);
            }
            tries += 1;
            tokio::time::sleep(Duration::from_secs_f32(wait.max(0.0))).await;
        }
    }

    /// The next piece of the answer. Nothing is lost if it's dropped while waiting.
    pub async fn next(&mut self) -> Result<Option<String>> {
        loop {
            let Some(answer) = &mut self.answer else { return Ok(None) };
            let news = match answer.events.next() {
                Some(event) if event == "[DONE]" => News::End(None),
                Some(event) => match serde_json::from_str::<Value>(&event) {
                    Ok(event) => {
                        answer.ended |= event["choices"][0]["finish_reason"].is_string();
                        read(self.wire, &event)
                    }
                    Err(_) => continue,
                },
                None => match answer.response.chunk().await {
                    Ok(Some(bytes)) => {
                        answer.events.push(&bytes);
                        continue;
                    }
                    Ok(None) if answer.events.finish() => continue,
                    Ok(None) if answer.ended => News::End(None),
                    Ok(None) | Err(_) => News::Failed("the answer broke off".into()),
                },
            };
            match news {
                News::Text(text) => {
                    answer.said.push_str(&text);
                    let text = answer.thought.strip(&text);
                    if !text.is_empty() {
                        return Ok(Some(text));
                    }
                }
                News::Nothing => {}
                News::End(output) => {
                    let said = self.answer.take().unwrap().said;
                    match output.filter(|o| !o.is_empty()) {
                        Some(output) => self.history.extend(output),
                        None => self.history.push(spoken(&said, "(no answer)")),
                    }
                    return Ok(None);
                }
                News::Failed(why) => {
                    self.answer = None;
                    self.history.pop();
                    bail!("{}: {why}", self.name);
                }
                News::Declined => {
                    self.answer = None;
                    self.history.pop();
                    bail!("{} declined this request", self.name);
                }
            }
        }
    }

    pub fn cancel(&mut self) {
        // Hanging up is what stops it.
        if let Some(answer) = self.answer.take() {
            self.history.push(spoken(&answer.said, "(interrupted)"));
        } else if self.history.last().is_some_and(|m| m["role"] == "user") {
            // Given up on before it got through.
            self.history.pop();
        }
    }
}

fn spoken(said: &str, otherwise: &str) -> Value {
    let said = said.trim_end();
    json!({"role": "assistant", "content": if said.trim().is_empty() { otherwise } else { said }})
}

/// What a piece of an answer comes to.
#[derive(Debug, PartialEq)]
enum News {
    Text(String),
    Nothing,
    /// It's over; with what to hand back next time, if that isn't just the words.
    End(Option<Vec<Value>>),
    Failed(String),
    Declined,
}

const TOO_LONG: &str = "it ran out of room before it finished. Try a lower effort";

fn read(wire: Wire, event: &Value) -> News {
    if wire == Wire::Chat {
        if !event["error"].is_null() {
            return News::Failed(message(&event.to_string()));
        }
        let choice = &event["choices"][0];
        match choice["finish_reason"].as_str() {
            Some("length") => return News::Failed(TOO_LONG.into()),
            Some("content_filter" | "refusal") => return News::Declined,
            _ => {}
        }
        let text = match &choice["delta"]["content"] {
            Value::String(text) => text.clone(),
            // Mistral sends its reasoning and its words as separate parts.
            Value::Array(parts) => parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect(),
            _ => String::new(),
        };
        return if text.is_empty() { News::Nothing } else { News::Text(text) };
    }
    let response = &event["response"];
    match event["type"].as_str().unwrap_or("") {
        "response.output_text.delta" => News::Text(event["delta"].as_str().unwrap_or("").into()),
        "response.refusal.done" => News::Declined,
        "response.completed" => {
            let keep = |item: &&Value| match item["type"].as_str() {
                Some("message") => true,
                // Without its seal it can't be handed back.
                Some("reasoning") => item["encrypted_content"].is_string(),
                _ => false,
            };
            let output: Vec<Value> = response["output"].as_array().into_iter().flatten().filter(keep).cloned().collect();
            News::End(output.iter().any(|i| i["type"] == "message").then_some(output))
        }
        "response.incomplete" if response["incomplete_details"]["reason"] == "content_filter" => News::Declined,
        "response.incomplete" => News::Failed(TOO_LONG.into()),
        "response.failed" => News::Failed(message(&json!({"error": response["error"]}).to_string())),
        "error" => News::Failed(message(&event.to_string())),
        _ => News::Nothing,
    }
}

/// Server-sent events, put together from whatever pieces arrive.
#[derive(Default)]
struct Events {
    bytes: Vec<u8>,
    data: Vec<String>,
    ready: std::collections::VecDeque<String>,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        while let Some(end) = self.bytes.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.bytes.drain(..=end).collect();
            self.line(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']));
        }
    }

    fn line(&mut self, line: &str) {
        if let Some(data) = line.strip_prefix("data:") {
            self.data.push(data.strip_prefix(' ').unwrap_or(data).into());
        } else if line.is_empty() && !self.data.is_empty() {
            self.ready.push_back(std::mem::take(&mut self.data).join("\n"));
        }
    }

    /// The line closed: whether that leaves something to read.
    fn finish(&mut self) -> bool {
        if !self.bytes.is_empty() {
            self.push(b"\n");
        }
        self.line("");
        !self.ready.is_empty()
    }

    fn next(&mut self) -> Option<String> {
        self.ready.pop_front()
    }
}

/// Some servers leave a model's thinking in its answer, between two tags.
#[derive(Default)]
enum Thought {
    #[default]
    Unsure,
    Held(String),
    Over,
}

impl Thought {
    fn strip(&mut self, text: &str) -> String {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        let mut held = match self {
            Thought::Over => return text.into(),
            Thought::Unsure => String::new(),
            Thought::Held(held) => std::mem::take(held),
        };
        held.push_str(text);
        let start = held.trim_start();
        if let Some(inside) = start.strip_prefix(OPEN) {
            if let Some((_, after)) = inside.split_once(CLOSE) {
                let after = after.trim_start().to_string();
                *self = Thought::Over;
                return after;
            }
        } else if !OPEN.starts_with(start) {
            *self = Thought::Over;
            return held;
        }
        *self = Thought::Held(held);
        String::new()
    }
}

/// What an error says in words. Everyone puts them somewhere else.
fn message(text: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return String::new() };
    let value = if value.is_array() { &value[0] } else { &value };
    let places = [&value["error"]["message"], &value["error"], &value["message"], &value["detail"], &value["detail"][0]["msg"]];
    let mut words = places.iter().find_map(|v| v.as_str()).unwrap_or("").trim().to_string();
    // OpenRouter passes on what the one behind it said.
    if let Some(raw) = value["error"]["metadata"]["raw"].as_str() {
        words = format!("{words}: {raw}");
    }
    words
}

/// Why a request was turned down, for the user.
pub fn complaint(name: &str, status: u16, text: &str) -> String {
    let said = message(text);
    let lower = said.to_lowercase();
    // Never their words here: they can repeat part of the key.
    if status == 401 || lower.contains("api key") || lower.contains("api_key") {
        return format!("{name} didn't accept the key. Save another one on the Model page");
    }
    let said: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect();
    match (status, said.is_empty()) {
        (402, _) => format!("{name} says the account is out of credit"),
        (429, true) => format!("{name} says that's too many requests for now"),
        (_, true) => format!("{name} answered with error {status}"),
        (_, false) => format!("{name}: {said}"),
    }
}

pub fn unreachable(name: &str, error: &reqwest::Error) -> anyhow::Error {
    if error.is_timeout() { anyhow!("{name} took too long to answer") } else { anyhow!("{name} can't be reached") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    /// A stand-in provider: gives these answers in turn, and keeps what it was asked.
    async fn provider(answers: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let seen = asked.clone();
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut line, _) = listener.accept().await.unwrap();
                let mut got = Vec::new();
                loop {
                    let mut part = [0; 4096];
                    let n = line.read(&mut part).await.unwrap();
                    got.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                        if body.len() >= length {
                            seen.lock().unwrap().push(serde_json::from_str(body).unwrap());
                            break;
                        }
                    }
                }
                let head = format!("HTTP/1.1 {status} X\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                line.write_all(head.as_bytes()).await.unwrap();
                // In odd pieces, like a real network.
                for piece in body.as_bytes().chunks(7) {
                    line.write_all(piece).await.unwrap();
                    line.flush().await.unwrap();
                }
            }
        });
        (url, asked)
    }

    fn open(wire: Wire, url: &str, effort: &str) -> Open {
        let settings = settings::Model { provider: Provider::Custom, address: url.into(), name: "m".into(), effort: effort.into(), ..Default::default() };
        let mut open = Open::new(&settings, "Be brief.".into()).unwrap();
        open.wire = wire;
        open
    }

    async fn all(open: &mut Open) -> Result<String> {
        let mut said = String::new();
        while let Some(text) = open.next().await? {
            said.push_str(&text);
        }
        Ok(said)
    }

    fn events(events: &[Value]) -> String {
        events.iter().map(|e| format!("event: x\r\ndata: {e}\r\n\r\n")).collect()
    }

    fn turn(text: &str) -> Turn {
        Turn { text: text.into(), jpeg: Some(b"foobar".to_vec()) }
    }

    #[tokio::test]
    async fn responses_hand_the_reasoning_back() {
        let reasoning = json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "sealed"});
        let message = json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "open é\ndone"}]});
        let whole = events(&[
            json!({"type": "response.created", "response": {}}),
            json!({"type": "response.output_text.delta", "delta": "open é\n"}),
            json!({"type": "response.output_text.delta", "delta": "done"}),
            json!({"type": "response.completed", "response": {"output": [reasoning, message]}}),
        ]);
        let (url, asked) = provider(vec![(200, whole.clone()), (200, whole)]).await;
        let mut open = open(Wire::Responses, &url, "high");
        for _ in 0..2 {
            open.send(turn("hi")).await.unwrap();
            assert_eq!(all(&mut open).await.unwrap(), "open é\ndone");
        }
        let asked = asked.lock().unwrap();
        assert_eq!((&asked[0]["store"], &asked[0]["reasoning"]["effort"]), (&json!(false), &json!("high")));
        assert_eq!(asked[0]["input"][1]["content"][0], json!({"type": "input_image", "image_url": "data:image/jpeg;base64,Zm9vYmFy"}));
        let input = asked[1]["input"].as_array().unwrap();
        assert_eq!((input.len(), &input[2], &input[3]), (5, &reasoning, &message), "as they came");
        assert_eq!(input[..2], asked[0]["input"].as_array().unwrap()[..], "the start never changes, or it isn't cached");
    }

    #[tokio::test]
    async fn chat_streams_and_remembers() {
        let part = |delta: Value, why: Value| json!({"choices": [{"delta": delta, "finish_reason": why}]});
        let whole = events(&[
            part(json!({"role": "assistant", "content": ""}), Value::Null),
            part(json!({"reasoning": "hm"}), Value::Null),
            part(json!({"content": [{"type": "thinking", "thinking": []}, {"type": "text", "text": "open x\n"}]}), Value::Null),
            part(json!({"content": "done"}), Value::Null),
        ]);
        let end = events(&[part(json!({}), json!("stop")), json!({"choices": [], "usage": {}})]);
        let (url, asked) = provider(vec![(200, format!("{whole}{end}data: [DONE]\n\n")), (200, whole.trim_end().into())]).await;
        let mut open = open(Wire::Chat, &url, "low");
        open.send(turn("hi")).await.unwrap();
        assert_eq!(all(&mut open).await.unwrap(), "open x\ndone");
        open.send(turn("again")).await.unwrap();
        assert!(all(&mut open).await.is_err(), "it never said it was over");
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0]["reasoning_effort"], "low");
        assert_eq!(asked[1]["messages"][2], json!({"role": "assistant", "content": "open x\ndone"}));
        assert_eq!(asked[1]["messages"][3]["content"][0]["image_url"]["url"], "data:image/jpeg;base64,Zm9vYmFy");
    }

    #[tokio::test]
    async fn gives_in_on_what_a_model_cant_do() {
        let no = |why: &str| (400, json!({"error": {"message": why}}).to_string());
        let yes = events(&[json!({"choices": [{"delta": {"content": "done"}, "finish_reason": "stop"}]})]);
        let (url, asked) = provider(vec![no("Unsupported value: reasoning_effort 'max'"), no("effort xhigh is not supported"), no("use max_completion_tokens"), (200, yes), no("Your account is on hold")]).await;
        let mut open = open(Wire::Chat, &url, "max");
        open.send(turn("hi")).await.unwrap();
        assert_eq!(all(&mut open).await.unwrap(), "done");
        assert_eq!(open.send(turn("hi")).await.unwrap_err().to_string(), "Your provider: Your account is on hold");
        let asked = asked.lock().unwrap();
        let tried: Vec<_> = asked.iter().map(|a| (a["reasoning_effort"].as_str().unwrap(), a["max_tokens"].is_null())).collect();
        assert_eq!(tried, [("max", false), ("xhigh", false), ("high", false), ("high", true), ("high", true)], "and remembers it");
        assert_eq!(open.history.len(), 3, "what failed isn't part of the conversation");
    }

    #[test]
    fn errors_say_what_to_do() {
        let say = |status, text: Value| complaint("X", status, &text.to_string());
        let key = "X didn't accept the key. Save another one on the Model page";
        assert_eq!(say(401, json!({"error": {"message": "Incorrect API key provided: sk-ab***yz"}})), key);
        assert_eq!(say(400, json!({"code": "invalid-argument", "error": "Incorrect API key provided."})), key);
        assert_eq!(say(400, json!([{"error": {"message": "API key not valid. Please pass a valid API key."}}])), key);
        assert_eq!(say(404, json!({"detail": "no such\n model"})), "X: no such model");
        assert_eq!(say(500, json!(null)), "X answered with error 500");
        assert_eq!(read(Wire::Responses, &json!({"type": "response.failed", "response": {"error": {"message": "overloaded"}}})), News::Failed("overloaded".into()));
        assert_eq!(read(Wire::Chat, &json!({"error": {"message": "no", "metadata": {"raw": "busy"}}})), News::Failed("no: busy".into()));
    }

    #[test]
    fn thinking_isnt_part_of_the_answer() {
        let strip = |parts: &[&str]| {
            let mut thought = Thought::default();
            parts.iter().map(|p| thought.strip(p)).collect::<String>()
        };
        assert_eq!(strip(&["<th", "ink>open y", "</thi", "nk>\n\nopen x", "\ndone"]), "open x\ndone");
        assert_eq!(strip(&["open", " x <think>"]), "open x <think>");
        assert_eq!(strip(&["\n", "done"]), "\ndone");
    }
}
