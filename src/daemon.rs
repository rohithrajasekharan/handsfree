//! The background process: owns the bar, the shortcut, and the current run.

use crate::{
    a11y::A11y,
    agent::{Agent, Control, Drive, Finish, Input, Screen, best_answer, spoken_yes},
    guard, hypr, learn, log, mic,
    omarchy::{apps, config, theme},
    panel, providers,
    reflex::{self, Do, Reflex},
    settings::{Settings, path},
    sounds,
    voice::{self, Heard, Voice},
    ui::{self, FromUi, ToUi, paint::{Phase, View}},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

pub fn socket_path() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR isn't set")?);
    // One per compositor, so a nested session doesn't take over the real one.
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".into());
    let display = display.rsplit('/').next().unwrap_or("wayland-1").to_string();
    Ok(dir.join(format!("handsfree-{display}.sock")))
}

pub fn read_reflex() -> Result<Reflex> {
    Ok(Reflex::new(Arc::new(config::read()?), apps::installed(), apps::themes()))
}

struct Running {
    /// How it went, and what was said to it that it never got to.
    task: JoinHandle<(Result<Finish>, Vec<String>)>,
    drive: Arc<watch::Sender<Drive>>,
    input: mpsc::UnboundedSender<Input>,
    watcher: JoinHandle<()>,
    /// Whoever asked over the socket and is waiting for the outcome.
    waiting: Option<oneshot::Sender<Result<Finish>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

struct Daemon {
    agent: Arc<Agent>,
    run: Option<Running>,
    /// A run the user closed the bar on, until it has let go of everything.
    ending: Option<Running>,
    open: bool,
    /// Opened with the shortcut, so it stays until the shortcut closes it.
    stay: bool,
    /// When a result has been up long enough.
    hide_at: Option<Instant>,
    escaped: Option<Instant>,
    /// Hold back a reload until the config files stop changing.
    reload_at: Option<Instant>,
    voice: Option<Voice>,
    heard: mpsc::UnboundedSender<Heard>,
    listening: bool,
    /// It's on, but nothing comes from it yet.
    waking: bool,
    early: Option<Early>,
    /// The start of a request whose end they haven't said yet, and how long to
    /// wait for that.
    begun: Option<(String, Instant)>,
    /// Requests made while another was carried out, in order.
    next: VecDeque<String>,
    trial: Option<Trial>,
    /// What seems to be true of what was heard: learned unless they object.
    lesson: Option<(String, String, Instant)>,
    /// The last request, for "do that again".
    last: String,
    /// Someone watching what the microphone hears, to try it out.
    tester: Option<mpsc::UnboundedSender<Value>>,
    /// Someone waiting for the next keys pressed to use as a shortcut.
    recorder: Option<mpsc::UnboundedSender<Value>>,
    state: &'static str,
    /// When the apps handsfree knows were last added to.
    apps: Option<SystemTime>,
}

/// The last thing said, to learn from if they have to say it again.
struct Trial {
    heard: String,
    /// What it was understood as without the model.
    means: Option<String>,
    at: Instant,
    /// It meant that because of something learned.
    learned: bool,
    /// Nothing came of it, or they stopped it.
    failed: bool,
}

/// The part of a spoken request that's already under way.
struct Early {
    step: Do,
    task: JoinHandle<Result<()>>,
}

/// A request over the socket, and where its answers go: one, or a stream of them.
type Ask = (Value, mpsc::UnboundedSender<Value>);

pub async fn main() -> Result<()> {
    let socket = socket_path()?;
    if UnixStream::connect(&socket).await.is_ok() {
        bail!("handsfree is already running");
    }
    let settings = Settings::load()?;
    learn::load(settings.voice.learn);
    // Chromium and Electron apps only publish their controls once this is on.
    if let Err(e) = A11y::enable().await {
        eprintln!("handsfree: {e:#}. Apps will be read from pictures instead");
    }
    let apps_seen = apps::changed();
    let reflex = read_reflex()?;
    let (ui, mut from_ui) = ui::start(theme::current(), settings.ui.position)?;
    let agent = Arc::new(Agent::new(settings, reflex, Screen::new(ui))?);
    let mut events = hypr::events().subscribe();

    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let (asks_tx, mut asks) = mpsc::unbounded_channel::<Ask>();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream, asks_tx.clone()));
        }
    });

    let (heard_tx, mut heard) = mpsc::unbounded_channel();
    let mut d = Daemon {
        agent,
        run: None,
        ending: None,
        open: false,
        stay: false,
        hide_at: None,
        escaped: None,
        reload_at: None,
        voice: None,
        heard: heard_tx,
        listening: false,
        waking: false,
        early: None,
        begun: None,
        next: VecDeque::new(),
        trial: None,
        lesson: None,
        last: String::new(),
        tester: None,
        recorder: None,
        state: "",
        apps: apps_seen,
    };
    log::note(concat!("handsfree ", env!("CARGO_PKG_VERSION"), " started"));
    tokio::task::block_in_place(mic::recover);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut slow = tokio::time::interval(Duration::from_secs(60));
    loop {
        d.publish();
        let soonest = [d.hide_at, d.reload_at, d.begun.as_ref().map(|b| b.1)].into_iter().flatten().min();
        let timer = async {
            match soonest {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        // Whoever asked for a shortcut gave up waiting.
        let recorder = d.recorder.clone();
        let left = async {
            match &recorder {
                Some(recorder) => recorder.closed().await,
                None => std::future::pending().await,
            }
        };
        let finished = async {
            match &mut d.run {
                Some(run) => (&mut run.task).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ended = finished => {
                let (result, unheard) = ended.unwrap_or_else(|e| (Err(anyhow::anyhow!("something broke: {e}")), vec![]));
                d.finished(result, unheard);
            }
            Some(event) = from_ui.recv() => d.ui_event(event).await,
            Some(heard) = heard.recv() => d.heard(heard).await,
            Some((ask, reply)) = asks.recv() => {
                if ask["cmd"] == "quit" {
                    drop(d.voice.take());
                    let _ = reply.send(json!({"ok": true}));
                    // Let the answer reach whoever asked.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    break;
                }
                d.asked(ask, reply).await;
            }
            event = events.recv() => if let Ok(e) = event && e.name == "configreloaded" {
                d.reload_at = Some(Instant::now() + Duration::from_millis(250));
            },
            _ = left => d.hide(),
            _ = timer => d.timer().await,
            _ = slow.tick() => d.idle().await,
            _ = terminate.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    drop(d.voice.take());
    write_state("off");
    if let Some(run) = d.run.take() {
        run.drive.send_modify(|s| s.stop = true);
        run.task.abort();
        escape_bind(false);
    }
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

fn is_stop(text: &str) -> bool {
    let text = text.trim().trim_end_matches(['.', '!', ',']).to_lowercase();
    matches!(text.as_str(), "stop" | "stop stop" | "stop it" | "stop that" | "cancel" | "cancel that" | "abort" | "never mind")
}

/// A short "stop" in a noisy room is easily heard as "start", which makes no
/// sense to say in the middle of a run. Stopping by mistake does no harm.
fn sounds_like_stop(text: &str) -> bool {
    let mut words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable();
    is_stop(text) || words.peek().is_some() && words.all(|w| matches!(w.to_lowercase().as_str(), "stop" | "start" | "stopped" | "top"))
}

/// Two ways of hearing the same words are at most this far apart.
const SAME_WORDS: f32 = 0.55;

/// Whether this says that what was just done was wrong.
fn objects(text: &str) -> bool {
    let text = text.to_lowercase();
    let first = text.split(|c: char| !c.is_alphabetic()).find(|w| !w.is_empty()).unwrap_or("");
    is_stop(&text) || ["no", "not", "nope", "wrong", "undo"].contains(&first) || ["close it", "close that", "close this"].contains(&text.trim_end_matches(['.', '!']))
}

/// Whether this can be done as it is, without the model.
fn recognised(reflex: &Reflex, text: &str) -> bool {
    is_stop(text) || reflex::wants_a_repeat(text) || reflex.plan(text).rest.is_none()
}

/// Sounds people make while thinking.
pub fn is_filler(text: &str) -> bool {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).all(|w| {
        matches!(w, "uh" | "um" | "hm" | "hmm" | "mm" | "mhm" | "ah" | "oh" | "so" | "okay" | "ok" | "yeah" | "the" | "a" | "i")
    })
}

/// Escape only belongs to handsfree while a run is going, and even then the app
/// in front still gets it.
fn escape_bind(on: bool) {
    let code = if on {
        r#"if not handsfree_escape then handsfree_escape = hl.bind("ESCAPE", hl.dsp.global("handsfree:escape"), { non_consuming = true }) end"#
    } else {
        "if handsfree_escape then handsfree_escape:remove() handsfree_escape = nil end"
    };
    if let Err(e) = hypr::eval(code) {
        eprintln!("handsfree: Escape can't stop runs here: {e:#}");
    }
}

/// Notice the user taking the mouse: movement we didn't make, lasting longer
/// than a bump of the desk.
async fn watch_mouse(agent: Arc<Agent>, drive: Arc<watch::Sender<Drive>>) {
    let mut previous = hypr::cursor();
    let mut moving = 0;
    let mut still_since = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(35)).await;
        let hands = agent.hands();
        let before = hands.last_position();
        let Some(now) = hypr::cursor() else { continue };
        let ours = before != hands.last_position() || before.is_some_and(|p| (p.0 - now.0).hypot(p.1 - now.1) < 4.0);
        let moved = previous.is_some_and(|p| (p.0 - now.0).hypot(p.1 - now.1) > 2.0);
        previous = Some(now);
        if moved && !ours {
            moving += 1;
            still_since = Instant::now();
        } else if still_since.elapsed() > Duration::from_millis(200) {
            moving = 0;
        }
        if moving >= 3 {
            drive.send_if_modified(|d| !std::mem::replace(&mut d.mouse, true));
        } else if still_since.elapsed() > Duration::from_millis(1200) {
            drive.send_if_modified(|d| std::mem::replace(&mut d.mouse, false));
        }
    }
}

impl Daemon {
    async fn ui_event(&mut self, event: FromUi) {
        match event {
            FromUi::Toggle => self.toggle(),
            FromUi::Escape => {
                let ours = self.agent.hands().escaped.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(200));
                // While the bar has the keyboard it reads Escape itself. Tools
                // that type for people can hit this shortcut by accident.
                let typing = self.run.as_ref().is_some_and(|r| r.drive.borrow().composing || matches!(self.agent.screen.phase(), Phase::Input | Phase::Confirm));
                if ours || typing {
                    return;
                }
                if self.run.is_none() {
                    self.hide();
                } else if self.escaped.is_some_and(|t| t.elapsed() < Duration::from_millis(700)) {
                    self.stop();
                } else {
                    self.escaped = Some(Instant::now());
                }
            }
            FromUi::Dismiss => match &self.run {
                Some(run) => {
                    let _ = run.input.send(Input::Reject);
                }
                None if self.stay && self.recorder.is_none() && self.agent.screen.has_panel() => self.ready(false),
                None => self.hide(),
            },
            FromUi::Submit(text) => self.submit(Input::Text(text), None).await,
            FromUi::Composing(on) => {
                if let Some(run) = &self.run {
                    run.drive.send_modify(|d| d.composing = on);
                } else if on && self.stay {
                    self.ready(true);
                } else if self.stay {
                    self.agent.screen.update(|v| v.hands_off = true);
                }
            }
            FromUi::Button => {
                if self.run.is_some() {
                    self.stop();
                } else {
                    self.listen(!self.listening);
                }
            }
            FromUi::Chord(keys) => {
                if let Some(recorder) = self.recorder.take() {
                    let _ = recorder.send(json!({"ok": true, "keys": keys}));
                }
                self.hide();
            }
            FromUi::Reload => {
                self.reload().await;
            }
        }
    }

    /// The shortcut: open, and open it stays until this closes it.
    fn toggle(&mut self) {
        if self.open && (self.stay || self.hide_at.is_none()) {
            self.hide();
        } else {
            self.show();
        }
    }

    /// Wait for the next request. Unless they're `typing`, windows have the keyboard.
    fn ready(&mut self, typing: bool) {
        self.hide_at = None;
        self.agent.screen.send(ToUi::Marks(vec![]));
        let (voice, listening, waking) = (self.voice.is_some(), self.listening, self.waking);
        let hint = self.closes();
        self.agent.screen.update(|v| *v = View { ready: true, hands_off: !typing, hint, voice, listening, waking, ..View::default() });
    }

    /// How to close it, for the corner of the bar.
    fn closes(&self) -> String {
        match self.agent.settings.read().unwrap().hotkey.as_str() {
            "" => "Esc closes".into(),
            key => format!("{key} closes"),
        }
    }

    fn show(&mut self) {
        log::note("opened");
        self.open = true;
        self.stay = true;
        self.agent.screen.open();
        escape_bind(false);
        self.early = None;
        self.tester = None;
        self.recorder = None;
        self.ready(true);
        let listen = self.agent.settings.read().unwrap().voice.listen_on_open;
        self.listen(listen);
        let new_apps = self.look_for_apps();
        // Start the model session while they're still typing.
        let agent = self.agent.clone();
        tokio::spawn(async move {
            if new_apps {
                agent.forget().await;
            }
            if let Err(e) = agent.warm().await {
                agent.screen.update(|v| v.reply = format!("{e:#}"));
            }
        });
    }

    /// Turn the microphone on or off, if voice is set up.
    fn listen(&mut self, on: bool) {
        if self.voice.is_none() && voice::installed() {
            let (agent, also) = (self.agent.clone(), self.agent.clone());
            let request = move |text: &str| {
                let reflex = agent.reflex();
                spoken_yes(text).is_some() || is_filler(text) || recognised(&reflex, &reflex.understand(text))
            };
            let known = voice::Known { request: Box::new(request), names: Box::new(move |text| also.reflex().names(text)) };
            self.voice = Some(Voice::start(self.heard.clone(), known));
        }
        let Some(voice) = &self.voice else { return };
        if on {
            let wants = self.agent.settings.read().unwrap().voice.clone();
            voice.listen(&wants.microphone, wants.auto_level);
        } else {
            voice.pause();
        }
        self.listening = on;
        self.waking = false;
        if self.open {
            self.agent.screen.update(|v| {
                v.voice = true;
                v.listening = on;
                v.waking = false;
                v.hearing = false;
            });
        }
    }

    async fn heard(&mut self, heard: Heard) {
        if !self.listening {
            return;
        }
        if let Heard::Final(text, _) = &heard {
            // How much, not what.
            let during = if self.run.is_some() { " during a request" } else { "" };
            log::note(&format!("heard {} words{during}", text.split_whitespace().count()));
        }
        if matches!(heard, Heard::Partial(..) | Heard::Final(..)) && hypr::locked() {
            // Whoever is speaking may not be the user.
            return self.hide();
        }
        if let Heard::Waking(on) = heard {
            self.waking = on;
            return self.agent.screen.update(|v| v.waking = on);
        }
        if let Some(tester) = &self.tester {
            let (message, over) = match &heard {
                Heard::Waking(_) => return,
                Heard::Level(level) => (json!({"ok": true, "level": level}), false),
                // That someone spoke, not what they said.
                Heard::Partial(..) => (json!({"ok": true, "speech": "started"}), false),
                Heard::Final(text, _) => (json!({"ok": true, "speech": if text.is_empty() { "nothing" } else { "ended" }}), false),
                Heard::Problem(why) => (json!({"ok": false, "text": why}), true),
            };
            // They closed the page, or it can't work.
            if tester.send(message).is_err() || over {
                self.tester = None;
                self.listen(false);
            }
            return;
        }
        match heard {
            Heard::Waking(_) => {}
            Heard::Level(level) => self.agent.screen.send(ToUi::Level(level)),
            Heard::Problem(why) => {
                self.listening = false;
                self.agent.screen.update(|v| {
                    v.listening = false;
                    v.reply = why;
                });
            }
            Heard::Partial(text, paused) if self.run.is_some() => {
                crate::trace!("heard during a run: {text}");
                self.keep_waiting();
                // Don't wait for the end of the sentence to stop, unless it goes on.
                if paused && is_stop(&text) {
                    self.stop();
                }
            }
            Heard::Partial(text, _) => {
                self.keep_waiting();
                if self.agent.screen.has_panel() || self.hide_at.is_some() && !self.stay {
                    return;
                }
                crate::trace!("heard so far: {text}");
                if self.early.is_none()
                    && self.begun.is_none()
                    && let Some((step, _)) = self.agent.reflex().early(&text)
                    && !matches!(&step, Do::Shortcut(s) if guard::risky_shortcut(&s.0.description))
                {
                    crate::trace!("starting early: {}", step.label());
                    let (agent, doing) = (self.agent.clone(), step.clone());
                    // Out of the way of the last result, and of the keyboard.
                    self.ready(false);
                    self.agent.screen.update(|v| v.hint = step.spoken_label());
                    self.early = Some(Early { step, task: tokio::spawn(async move { agent.early(&doing).await }) });
                }
                self.agent.screen.update(|v| v.hearing = true);
            }
            Heard::Final(text, other) => {
                crate::trace!("heard: {text}{}", other.as_ref().map(|o| format!(" / {o}")).unwrap_or_default());
                self.agent.screen.update(|v| v.hearing = false);
                let mut tries: Vec<String> = std::iter::once(text).chain(other).filter(|t| !t.is_empty()).collect();
                if tries.is_empty() {
                    return;
                }
                if let Some(run) = &self.run {
                    let phase = self.agent.screen.phase();
                    // An answer to a question can be any word.
                    if tries.iter().any(|t| is_stop(t) || phase != Phase::Input && sounds_like_stop(t)) {
                        self.object();
                        self.next.clear();
                        self.begun = None;
                        return self.stop();
                    }
                    let answer = match phase {
                        Phase::Confirm => best_answer(&tries),
                        _ => reflex::either(&tries),
                    };
                    if matches!(phase, Phase::Confirm | Phase::Input) {
                        let _ = run.input.send(Input::Voice(answer));
                        return;
                    }
                } else if !self.stay && self.hide_at.is_some() || self.agent.screen.has_panel() {
                    return;
                }
                tries.retain(|t| !is_filler(t));
                if tries.is_empty() {
                    return;
                }
                let reflex = self.agent.reflex();
                if let Some(early) = self.early.take() {
                    // Later words can change earlier ones, so look again
                    // at where the finished part ends.
                    let rests: Vec<String> = tries
                        .iter()
                        .filter_map(|t| reflex.early(t).filter(|(step, _)| *step == early.step).map(|(_, used)| t[used..].trim().to_string()))
                        .collect();
                    let rest = match rests.iter().find(|r| r.is_empty() || recognised(&reflex, r)) {
                        Some(known) => known.clone(),
                        None if rests.is_empty() => reflex::either(&tries),
                        None => reflex::either(&rests),
                    };
                    return self.start(rest, true, vec![early.step.label()], None, Some(early.task));
                }
                if let Some((start, _)) = self.begun.take() {
                    let start = start.trim_end_matches(['.', ',', '?', '!']);
                    for text in &mut tries {
                        // Unless they started over with a whole request.
                        if reflex::continues(start, text) {
                            *text = format!("{start} {text}");
                        }
                    }
                }
                let heard = tries[0].clone();
                let tries: Vec<String> = tries.iter().map(|t| reflex.understand(t)).collect();
                let (text, wait) = match tries.iter().position(|t| recognised(&reflex, t)) {
                    Some(i) => {
                        if i > 0 {
                            log::note("understood at the second try");
                        }
                        (tries[i].clone(), reflex::unfinished(&tries[i]))
                    }
                    None if tries.iter().all(|t| reflex::unfinished(t).is_some()) => (tries[0].clone(), reflex::unfinished(&tries[0])),
                    None => (reflex::either(&tries), None),
                };
                crate::trace!("understood: {text}");
                if let Some(wait) = wait {
                    self.begun = Some((text, Instant::now() + wait));
                    return self.agent.screen.update(|v| {
                        v.hearing = v.ready;
                        v.hint = "go on".into();
                    });
                }
                let second = tries.len() > 1 && tries[1] == text;
                self.learn_from(heard, recognised(&reflex, &text).then(|| text.clone()), second);
                self.request(text).await;
            }
        }
    }

    /// Learn from how requests follow each other: what the second model made of
    /// one, or what they said when the first try didn't work.
    fn learn_from(&mut self, heard: String, means: Option<String>, second: bool) {
        // Long ones are rarely said the same way again.
        if !self.agent.settings.read().unwrap().voice.learn || heard.split_whitespace().count() > 8 {
            (self.trial, self.lesson) = (None, None);
            return;
        }
        if objects(&heard) {
            self.object();
        }
        let reflex = self.agent.reflex();
        let teachable = means.as_deref().is_some_and(|m| reflex.teachable(m));
        let before = self.trial.take().filter(|t| t.at.elapsed() < Duration::from_secs(30));
        // The same request twice is just that, unless nobody understood it.
        let retry = before.filter(|t| (t.means != means || means.is_none()) && [Some(&heard), means.as_ref()].into_iter().flatten().any(|now| sounds::apart(&t.heard, now) < SAME_WORDS));
        match (&retry, self.lesson.take()) {
            // They'd have said so if it was wrong.
            (None, Some((heard, means, _))) => {
                learn::teach(&heard, &means);
                log::note("learned how something is misheard");
            }
            (Some(t), _) if t.learned => learn::forget(&t.heard),
            _ => {}
        }
        if let (Some(t), Some(means)) = (&retry, &means)
            && t.means.is_none()
            && teachable
            // If something was done the first time, it may have been right.
            && (t.failed || sounds::apart(&t.heard, means) < 0.4)
        {
            learn::teach(&t.heard, means);
            log::note("learned how something is misheard, as it was said again");
        }
        let learned = means.is_some() && learn::recall(&heard) == means;
        if let Some(means) = means.as_ref().filter(|m| second && teachable && sounds::apart(&heard, m) < SAME_WORDS) {
            self.lesson = Some((heard.clone(), means.clone(), Instant::now()));
        }
        self.trial = Some(Trial { heard, means, at: Instant::now(), learned, failed: false });
    }

    /// What was just done isn't what they wanted.
    fn object(&mut self) {
        self.lesson = None;
        if let Some(t) = &mut self.trial
            && t.at.elapsed() < Duration::from_secs(15)
        {
            t.failed = true;
            if std::mem::take(&mut t.learned) {
                learn::forget(&t.heard);
                log::note("unlearned something");
            }
        }
    }

    /// They're still talking, so whatever they began isn't over.
    fn keep_waiting(&mut self) {
        if let Some((_, until)) = &mut self.begun {
            *until = Instant::now() + Duration::from_secs(5);
        }
    }

    /// Carry out something said, after what is already going on.
    async fn request(&mut self, text: String) {
        let text = if reflex::wants_a_repeat(&text) && !self.last.is_empty() { self.last.clone() } else { text };
        let Some(run) = &self.run else { return self.submit(Input::Voice(text), None).await };
        let reflex = self.agent.reflex();
        if !text.split(" / ").any(|t| reflex.is_request(t)) {
            log::note("taken as a remark about the current request");
            let _ = run.input.send(Input::Voice(text));
            return;
        }
        log::note("kept for after the current request");
        self.next.push_back(text);
        let hint = format!("then {} more", self.next.len());
        self.agent.screen.update(|v| v.hint = hint);
    }

    /// One word for the icon in the Omarchy bar.
    fn now(&self) -> &'static str {
        match self.agent.screen.phase() {
            Phase::Confirm | Phase::Input if self.run.is_some() => "waiting",
            _ if self.run.is_some() => "working",
            _ if self.listening => "listening",
            _ if self.open && self.hide_at.is_none() => "open",
            _ => "idle",
        }
    }

    fn publish(&mut self) {
        let now = self.now();
        if now != self.state {
            self.state = now;
            write_state(now);
        }
    }

    /// Close the bar, ending whatever is going on.
    fn hide(&mut self) {
        if self.open {
            log::note("closed");
        }
        self.stop();
        if let Some(mut run) = self.run.take() {
            if let Some(waiting) = run.waiting.take() {
                let _ = waiting.send(Ok(Finish::Stopped));
            }
            self.ending = Some(run);
        }
        // Dropping these tells whoever is waiting that nothing will come.
        self.recorder = None;
        self.tester = None;
        self.begun = None;
        self.next.clear();
        self.trial = None;
        // Long enough to have said that it was wrong.
        if let Some((heard, means, _)) = self.lesson.take().filter(|l| l.2.elapsed() > Duration::from_secs(5)) {
            learn::teach(&heard, &means);
            log::note("learned how something is misheard");
        }
        self.open = false;
        self.stay = false;
        self.hide_at = None;
        self.early = None;
        self.listen(false);
        escape_bind(false);
        self.agent.screen.close();
    }

    /// Read everything again if apps came or went, which Hyprland doesn't report.
    fn look_for_apps(&mut self) -> bool {
        let now = apps::changed();
        if now == self.apps {
            return false;
        }
        self.apps = now;
        tokio::task::block_in_place(read_reflex).and_then(|reflex| self.agent.adopt(reflex)).is_ok()
    }

    /// Now and then: nobody should be waited on forever.
    async fn idle(&mut self) {
        if self.run.is_some() {
            return;
        }
        if !self.open {
            self.agent.cool().await;
        } else if hypr::locked() {
            self.hide();
        } else if self.stay {
            // The next request may come any time, so have a session ready.
            let new_apps = self.look_for_apps();
            let agent = self.agent.clone();
            tokio::spawn(async move {
                if new_apps {
                    agent.forget().await;
                }
                agent.warm().await
            });
        }
    }

    fn stop(&mut self) {
        if let Some(run) = &self.run {
            run.drive.send_modify(|d| d.stop = true);
        }
    }

    async fn submit(&mut self, input: Input, waiting: Option<oneshot::Sender<Result<Finish>>>) {
        let text = match &input {
            Input::Text(t) | Input::Voice(t) => t.trim().to_string(),
            _ => String::new(),
        };
        if let Input::Text(typed) = &input {
            // Typing it after saying it didn't work is the clearest lesson.
            let means = recognised(&self.agent.reflex(), typed).then(|| typed.clone());
            self.learn_from(typed.clone(), means, false);
            self.trial = None;
        }
        if let Some(run) = &self.run {
            let input = if text.is_empty() { Input::Accept } else { input };
            let _ = run.input.send(input);
            return;
        }
        if text.is_empty() {
            return;
        }
        match self.agent.reflex().plan(&text).steps.first() {
            Some(Do::ShowConfig) => return self.show_config(),
            Some(Do::ReloadConfig) => {
                let said = self.reload().await;
                self.agent.screen.update(|v| v.reply = said);
                return;
            }
            // Nothing is going on, and only the shortcut closes it.
            Some(Do::Stop) if self.stay => return self.ready(false),
            Some(Do::Stop) => return self.hide(),
            Some(Do::Mic(on)) => return self.listen(*on),
            _ => {}
        }
        self.start(text, matches!(input, Input::Voice(_)), vec![], waiting, None);
    }

    fn start(
        &mut self,
        text: String,
        spoken: bool,
        already: Vec<String>,
        waiting: Option<oneshot::Sender<Result<Finish>>>,
        first: Option<JoinHandle<Result<()>>>,
    ) {
        log::note(if spoken { "spoken request" } else { "typed request" });
        if !text.is_empty() {
            self.last.clone_from(&text);
        }
        let (drive, drive_rx) = watch::channel(Drive::default());
        let drive = Arc::new(drive);
        let (input, input_rx) = mpsc::unbounded_channel();
        self.open = true;
        self.agent.screen.open();
        // Until the run says so itself, it isn't waiting for anyone.
        self.agent.screen.update(|v| v.phase = Phase::Thinking);
        self.hide_at = None;
        self.escaped = None;
        escape_bind(true);
        let new_apps = self.look_for_apps();
        self.agent.hands().forget_position();
        if let Some(voice) = &self.voice {
            let window = hypr::active_window().map(|w| format!("{} {}", w.class, w.title)).unwrap_or_default();
            voice.request_began(&[&text, &window]);
        }
        let agent = self.agent.clone();
        let mut control = Control { drive: drive_rx, input: input_rx };
        let before = self.ending.take();
        let task = tokio::spawn(async move {
            if let Some(mut before) = before {
                let _ = (&mut before.task).await;
            }
            if let Some(first) = first
                && let Err(e) = first.await.map_err(Into::into).flatten()
            {
                return (Err(e), vec![]);
            }
            if new_apps {
                agent.forget().await;
            }
            let result = agent.run(&text, spoken, &already, &mut control).await;
            // What was said as it finished belongs to nobody yet.
            let mut unheard = vec![];
            while let Ok(input) = control.input.try_recv() {
                if let Input::Voice(text) = input {
                    unheard.push(text);
                }
            }
            (result, unheard)
        });
        let watcher = if self.agent.settings.read().unwrap().safety.yield_to_mouse {
            tokio::spawn(watch_mouse(self.agent.clone(), drive.clone()))
        } else {
            tokio::spawn(async {})
        };
        self.run = Some(Running { task, drive, input, watcher, waiting });
    }

    fn finished(&mut self, result: Result<Finish>, unheard: Vec<String>) {
        if let Some(voice) = &self.voice {
            voice.request_over();
        }
        for text in unheard.into_iter().rev().filter(|t| !is_filler(t)) {
            self.next.push_front(text);
        }
        if matches!(result, Ok(Finish::Stopped)) {
            self.next.clear();
        }
        let came_to = self.agent.came_to.lock().unwrap().take();
        if let Some(t) = &mut self.trial {
            t.at = Instant::now();
            t.failed |= match &result {
                Ok(Finish::Done(text)) => text.starts_with("Didn't catch"),
                _ => true,
            };
            let reflex = self.agent.reflex();
            if let (None, false, Some(means)) = (&t.means, t.failed, came_to)
                && reflex.teachable(&means)
                && sounds::apart(&t.heard, &means) < SAME_WORDS
            {
                self.lesson = Some((t.heard.clone(), means, Instant::now()));
            }
        }
        if !self.stay {
            self.listen(false);
        }
        match &result {
            Ok(Finish::Done(_)) => log::note("request done"),
            Ok(Finish::Nothing) => log::note("nothing done: it wasn't understood, or not meant for handsfree"),
            Ok(Finish::Stopped) => log::note("request stopped"),
            Err(e) => log::note(&format!("request failed: {e:#}")),
        }
        let waiting = self.run.take().and_then(|mut r| r.waiting.take());
        if self.agent.screen.has_panel() {
            // They've moved on to reading their config.
            escape_bind(false);
            if let Some(waiting) = waiting {
                let _ = waiting.send(result);
            }
            return;
        }
        let (phase, line, reply) = match &result {
            Ok(Finish::Done(text)) if text.chars().count() <= 60 && !text.contains('\n') => {
                (Phase::Done, if text.is_empty() { "Done".into() } else { text.clone() }, String::new())
            }
            Ok(Finish::Done(text)) => (Phase::Done, "Done".into(), text.clone()),
            Ok(Finish::Nothing) => (Phase::Done, "Didn't catch that, say it again".into(), String::new()),
            Ok(Finish::Stopped) => (Phase::Done, "Stopped".into(), String::new()),
            Err(e) => (Phase::Failed, "That didn't work".into(), format!("{e:#}")),
        };
        // Long enough to read, then out of the way, or back to waiting.
        let words = line.len() + reply.len();
        let linger = if words <= 8 { 1100 } else { (2500 + words as u64 * 45).min(30_000) };
        self.hide_at = Some(Instant::now() + Duration::from_millis(linger));
        let hint = match self.stay {
            true => self.closes(),
            false if linger > 2000 => "Esc closes".into(),
            false => String::new(),
        };
        self.agent.screen.update(|v| {
            v.phase = phase;
            v.line = line;
            v.reply = reply;
            v.hint = hint;
        });
        if let Some(waiting) = waiting {
            let _ = waiting.send(result);
        }
        if let Some(text) = self.next.pop_front() {
            self.start(text, true, vec![], None, None);
        }
    }

    async fn timer(&mut self) {
        let now = Instant::now();
        if self.begun.as_ref().is_some_and(|(_, until)| *until <= now)
            && let Some((text, _)) = self.begun.take()
        {
            if reflex::says_enough(&text) {
                self.request(text).await;
            } else if self.run.is_none() {
                self.ready(false);
            }
        }
        if self.hide_at.is_some_and(|t| t <= now) {
            if self.stay { self.ready(false) } else { self.hide() }
        }
        if self.reload_at.is_some_and(|t| t <= now) {
            self.reload_at = None;
            self.reload().await;
            if self.run.is_some() {
                // The reload dropped every bind made at runtime.
                escape_bind(true);
            }
        }
    }

    fn show_config(&mut self) {
        let panel = panel::build(&self.agent.reflex().desktop, &self.agent.settings.read().unwrap());
        self.open = true;
        self.agent.screen.open();
        self.hide_at = None;
        self.agent.screen.update(|v| *v = View { panel: Some(Arc::new(panel)), hint: "Ctrl+R read again · Esc".into(), ..View::default() });
    }

    /// Read everything again. Says how it went.
    async fn reload(&mut self) -> String {
        let read = tokio::task::block_in_place(|| -> Result<_> { Ok((Settings::load()?, read_reflex()?)) });
        let said = match read {
            Ok((settings, reflex)) => {
                let d = &reflex.desktop;
                let said = format!("Read {} shortcuts from {} files in {:.0} ms.", d.binds.len(), d.files.len(), d.read_in.as_secs_f64() * 1000.0);
                let position = settings.ui.position;
                crate::account::forget();
                let new_key = tokio::task::block_in_place(providers::recheck_keys);
                let changed = *self.agent.settings.read().unwrap() != settings || new_key;
                learn::load(settings.voice.learn);
                *self.agent.settings.write().unwrap() = settings;
                if let Err(e) = self.agent.adopt(reflex) {
                    return format!("{e:#}");
                }
                if changed && self.run.is_none() {
                    self.agent.forget().await;
                }
                if self.run.is_none() {
                    self.agent.screen.send(ToUi::Look(Box::new(theme::current()), position));
                    // That took the bar down; put it back up if it was open.
                    self.agent.screen.update(|_| {});
                    if changed && self.listening && self.tester.is_none() {
                        // It may be another microphone now.
                        self.listen(true);
                    }
                }
                said
            }
            Err(e) => format!("Still using what was read before. {e:#}"),
        };
        if self.agent.screen.has_panel() {
            self.show_config();
        }
        said
    }

    async fn asked(&mut self, ask: Value, reply: mpsc::UnboundedSender<Value>) {
        let ok = |text: String| json!({"ok": true, "text": text});
        let answer = match ask["cmd"].as_str() {
            Some("toggle") => {
                self.toggle();
                ok(String::new())
            }
            Some("stop") => {
                self.stop();
                ok(String::new())
            }
            // For testing: as if the speech models had written this down.
            Some("hear") if cfg!(debug_assertions) => {
                let said = |key: &str| ask[key].as_str().map(str::to_string);
                self.heard(Heard::Final(said("text").unwrap_or_default(), said("other"))).await;
                ok(String::new())
            }
            Some("config") => {
                self.show_config();
                ok(String::new())
            }
            Some("reload") => ok(self.reload().await),
            Some("state") => json!({
                "ok": true,
                "state": self.now(),
                "shortcuts": self.agent.reflex().desktop.binds.len(),
                "version": env!("CARGO_PKG_VERSION"),
            }),
            Some("hear") => {
                if !voice::installed() {
                    json!({"ok": false, "text": "the speech model isn't installed yet"})
                } else if self.run.is_some() || self.open {
                    json!({"ok": false, "text": "handsfree is open and already listening. Close it first"})
                } else {
                    self.tester = Some(reply);
                    self.listen(true);
                    return;
                }
            }
            Some("record") => {
                if self.run.is_some() {
                    json!({"ok": false, "text": "handsfree is busy"})
                } else {
                    self.show();
                    self.listen(false);
                    self.recorder = Some(reply);
                    self.agent.screen.update(|v| {
                        v.ready = false;
                        v.recording = true;
                        v.hint = "Esc cancels".into();
                    });
                    return;
                }
            }
            Some("status") => {
                let reflex = self.agent.reflex();
                let settings = self.agent.settings.read().unwrap().clone();
                ok(format!(
                    "Running. {} shortcuts known, {}. Settings: {}",
                    reflex.desktop.binds.len(),
                    if self.run.is_some() { format!("busy ({:?})", self.agent.screen.phase()) } else { "idle".into() },
                    config::tilde(&path().to_string_lossy()) + if settings.hotkey.is_empty() { " (no shortcut set up yet)" } else { "" },
                ))
            }
            Some("run") if self.run.is_some() => json!({"ok": false, "text": "handsfree is already busy; `handsfree stop` ends that first"}),
            Some("run") => {
                let (tx, rx) = oneshot::channel();
                self.submit(Input::Text(ask["text"].as_str().unwrap_or("").into()), Some(tx)).await;
                tokio::spawn(async move {
                    let _ = reply.send(match rx.await {
                        Ok(Ok(Finish::Done(text))) => json!({"ok": true, "text": text}),
                        Ok(Ok(Finish::Nothing)) => json!({"ok": false, "text": "Nothing was done"}),
                        Ok(Ok(Finish::Stopped)) => json!({"ok": false, "text": "Stopped"}),
                        Ok(Err(e)) => json!({"ok": false, "text": format!("{e:#}")}),
                        // Handled on the spot, like showing the config.
                        Err(_) => json!({"ok": true, "text": ""}),
                    });
                });
                return;
            }
            _ => json!({"ok": false, "text": "unknown command"}),
        };
        let _ = reply.send(answer);
    }
}

/// For the plugin, which watches this file. Written in place so the watch holds.
fn write_state(state: &str) {
    if let Ok(path) = socket_path() {
        let _ = std::fs::write(path.with_extension("json"), json!({"state": state}).to_string());
    }
}

async fn serve(stream: UnixStream, asks: mpsc::UnboundedSender<Ask>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    if let Ok(Some(line)) = lines.next_line().await
        && let Ok(ask) = serde_json::from_str::<Value>(&line)
    {
        let (tx, mut rx) = mpsc::unbounded_channel();
        if asks.send((ask, tx)).is_err() {
            return;
        }
        loop {
            tokio::select! {
                answer = rx.recv() => match answer {
                    Some(answer) if write.write_all(format!("{answer}\n").as_bytes()).await.is_ok() => {}
                    _ => return,
                },
                // Leaving is how a client says it has heard enough.
                line = lines.next_line() => if !matches!(line, Ok(Some(_))) { return },
            }
        }
    }
}

/// Send one command to the running daemon.
pub async fn ask(message: Value) -> Result<String> {
    let mut stream = UnixStream::connect(socket_path()?).await.context("handsfree isn't running; start it with `handsfree daemon`")?;
    stream.write_all(format!("{message}\n").as_bytes()).await?;
    let line = BufReader::new(stream).lines().next_line().await?.context("handsfree stopped before answering")?;
    let answer: Value = serde_json::from_str(&line)?;
    let text = answer["text"].as_str().unwrap_or("").to_string();
    if answer["ok"] == true { Ok(text) } else { bail!("{text}") }
}

/// Talk to the running handsfree without async, for setup and the app.
pub struct Line(std::io::BufReader<std::os::unix::net::UnixStream>);

impl Line {
    pub fn open(message: &Value) -> Result<Self> {
        use std::io::Write;
        let mut stream = std::os::unix::net::UnixStream::connect(socket_path()?).context("handsfree isn't running")?;
        stream.write_all(format!("{message}\n").as_bytes())?;
        Ok(Self(std::io::BufReader::new(stream)))
    }

    /// For questions that take no time, so a stuck handsfree can't hold up who asks.
    pub fn at_once(self) -> Result<Self> {
        self.0.get_ref().set_read_timeout(Some(Duration::from_secs(4)))?;
        Ok(self)
    }

    /// The next answer; None once there will be no more.
    pub fn next(&mut self) -> Result<Option<Value>> {
        use std::io::BufRead;
        let mut line = String::new();
        if self.0.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let answer: Value = serde_json::from_str(&line)?;
        if answer["ok"] == true { Ok(Some(answer)) } else { bail!("{}", answer["text"].as_str().unwrap_or("handsfree couldn't do that")) }
    }

    /// Cuts `next` short from another thread.
    pub fn hang_up(&self) -> Option<std::os::unix::net::UnixStream> {
        self.0.get_ref().try_clone().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_misheard_stop_still_stops() {
        for said in ["stop", "Stop.", "stop it", "start", "stop start", "never mind"] {
            assert!(sounds_like_stop(said), "{said}");
        }
        for said in ["", "start over with the first one", "stop at the second row", "the top one"] {
            assert!(!sounds_like_stop(said), "{said}");
        }
    }
}
