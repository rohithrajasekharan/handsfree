//! The handsfree window: `handsfree app`, the launcher entry and the bar icon.
//!
//! Every change is saved and applied at once. Anything that can take a moment
//! happens on a thread that reports back, so the window never stalls.

mod pages;
mod widgets;

use crate::{
    agent, bench,
    daemon::{self, Line},
    hypr, llm,
    mic::{self, Mic},
    omarchy::config,
    panel,
    plugin::{self, Place},
    providers,
    settings::{self, Provider, Settings},
    setup,
    ui::paint::Panel,
    voice,
};
use anyhow::{Context, Result, anyhow};
use eframe::egui;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};
use widgets::Look;

const APP_ID: &str = "handsfree";
/// How often to notice changes made elsewhere: the theme, the bar, the file.
const LOOK_AROUND: Duration = Duration::from_millis(700);
const RECORD_FOR: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    General,
    Model,
    Voice,
    Safety,
    Config,
}

const PAGES: [(Page, &str, &str); 5] = [
    (Page::General, "\u{F062E}", "General"),
    (Page::Model, "\u{F0674}", "Model"),
    (Page::Voice, "\u{F036C}", "Voice"),
    (Page::Safety, "\u{F0499}", "Safety"),
    (Page::Config, "\u{F0EAF}", "Your config"),
];

/// What the rest of the system looks like right now.
#[derive(Clone, PartialEq)]
struct Around {
    look: Look,
    settings: Result<Settings, String>,
    /// The running handsfree's one-word state, or None when it isn't running.
    state: Option<String>,
    place: Place,
    login: bool,
    voice: bool,
    mics: Vec<Mic>,
}

enum Event {
    Around(Box<Around>),
    /// Keys pressed for a new shortcut, and what they do now.
    Chord(Result<Option<(String, Option<String>)>>),
    Tested(Result<(Duration, Duration)>),
    /// The keyring answered; `providers` remembers what.
    KeyFound,
    /// What a provider has on offer.
    Offer(Provider, Result<Vec<String>>),
    Heard(Value),
    HeardLast(Option<String>),
    Config(Result<Panel>),
    /// A job ended: what to say if it worked.
    Done(Result<&'static str>),
}

/// Runs things off the window's thread and wakes it with the answer.
#[derive(Clone)]
struct Desk {
    events: mpsc::Sender<Event>,
    ctx: egui::Context,
}

impl Desk {
    fn send(&self, event: Event) -> bool {
        let sent = self.events.send(event).is_ok();
        self.ctx.request_repaint();
        sent
    }
    fn start(&self, job: impl FnOnce(&Desk) -> Event + Send + 'static) {
        let desk = self.clone();
        std::thread::spawn(move || {
            let event = job(&desk);
            desk.send(event);
        });
    }
}

struct Notice {
    text: String,
    bad: bool,
    until: Option<Instant>,
}

#[derive(Default)]
enum Chord {
    #[default]
    Idle,
    Recording,
    /// Taken: the keys, and what they do now.
    Taken(String, String),
}

#[derive(Default)]
enum Timing {
    #[default]
    Never,
    Running,
    Took(Duration, Duration),
    Failed(String),
}

#[derive(Default)]
enum Offer {
    #[default]
    Unasked,
    Asking,
    All(Vec<String>),
    Failed(String),
}

#[derive(Default)]
struct Listening {
    line: Option<UnixStream>,
    level: f32,
    /// Someone is speaking right now.
    speech: bool,
    /// They were heard to the end of a sentence at least once.
    heard: bool,
    problem: Option<String>,
}

struct App {
    desk: Desk,
    events: mpsc::Receiver<Event>,
    around: Around,
    /// What the controls show; `around.settings` follows once it's saved.
    settings: Settings,
    page: Page,
    /// The voice page is open, so microphones are worth listing.
    want_mics: Arc<AtomicBool>,
    notice: Option<Notice>,
    /// What it's busy with, and since when.
    working: Option<(&'static str, Instant)>,
    chord: Chord,
    timing: Timing,
    listening: Listening,
    config: Option<Result<Panel, String>>,
    filter: String,
    other_model: String,
    new_key: String,
    address: String,
    finding_key: bool,
    offer: Offer,
    /// The model last used with each provider.
    last_used: HashMap<&'static str, String>,
    new_private: String,
}

fn look_around(mics: bool) -> Around {
    crate::learn::load(true);
    let state = Line::open(&json!({"cmd": "state"})).and_then(Line::at_once).and_then(|mut l| l.next()).ok().flatten().filter(|s| s["version"] == env!("CARGO_PKG_VERSION"));
    Around {
        look: Look::current(),
        settings: Settings::load().map_err(|e| format!("{e:#}")),
        state: state.and_then(|s| s["state"].as_str().map(String::from)),
        place: plugin::place(),
        login: setup::starts_at_login(),
        voice: voice::installed(),
        mics: if mics { mic::list().unwrap_or_default() } else { vec![] },
    }
}

/// Tell a running handsfree to read the settings again.
fn reload() -> Result<()> {
    if let Ok(mut line) = Line::open(&json!({"cmd": "reload"})) {
        line.next()?;
    }
    Ok(())
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (tx, events) = mpsc::channel();
        let desk = Desk { events: tx, ctx: cc.egui_ctx.clone() };
        let around = look_around(false);
        around.look.apply(&cc.egui_ctx);
        let want_mics = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let (desk, want, mut last) = (desk.clone(), want_mics.clone(), around.clone());
            move || {
                loop {
                    std::thread::sleep(LOOK_AROUND);
                    let now = look_around(want.load(Relaxed));
                    if now != last {
                        last = now.clone();
                        if !desk.send(Event::Around(Box::new(now))) {
                            return;
                        }
                    }
                }
            }
        });
        // A moved or updated program needs its launcher entry and plugin to follow.
        desk.start(|_| Event::Done(setup::program().and_then(|p| plugin::refresh(&p)).map(|_| "")));
        let settings = around.settings.clone().unwrap_or_default();
        // The first thing to do is choose who answers.
        let page = if settings.model.provider == Provider::Nobody { Page::Model } else { Page::General };
        Self {
            desk,
            events,
            settings,
            around,
            page,
            want_mics,
            notice: None,
            working: None,
            chord: Chord::Idle,
            timing: Timing::Never,
            listening: Listening::default(),
            config: None,
            filter: String::new(),
            other_model: String::new(),
            new_key: String::new(),
            address: String::new(),
            finding_key: false,
            offer: Offer::Unasked,
            last_used: HashMap::new(),
            new_private: String::new(),
        }
    }

    fn say(&mut self, text: impl Into<String>, bad: bool) {
        let until = (!bad).then(|| Instant::now() + Duration::from_secs(4));
        self.notice = Some(Notice { text: text.into(), bad, until });
    }

    /// Start something slow that changes the system, one at a time.
    fn work(&mut self, doing: &'static str, job: impl FnOnce() -> Result<&'static str> + Send + 'static) {
        if self.working.is_none() {
            self.working = Some((doing, Instant::now()));
            self.notice = None;
            self.desk.start(|_| Event::Done(job()));
        }
    }

    fn take(&mut self, event: Event, ctx: &egui::Context) {
        match event {
            Event::Around(now) => {
                if now.look != self.around.look {
                    now.look.apply(ctx);
                }
                // Changed by hand or by setup, not by us a moment ago.
                if now.settings != self.around.settings
                    && let Ok(settings) = &now.settings
                {
                    self.settings = settings.clone();
                }
                self.around = *now;
            }
            Event::Chord(Ok(Some((keys, Some(what))))) => self.chord = Chord::Taken(keys, what),
            Event::Chord(Ok(Some((keys, None)))) => self.use_chord(keys),
            Event::Chord(Ok(None)) => self.chord = Chord::Idle,
            Event::Chord(Err(e)) => {
                self.chord = Chord::Idle;
                self.say(format!("{e:#}"), true);
            }
            Event::Tested(Ok((first, next))) => self.timing = Timing::Took(first, next),
            Event::Tested(Err(e)) => self.timing = Timing::Failed(format!("{e:#}")),
            Event::KeyFound => self.finding_key = false,
            Event::Offer(from, _) if from != self.settings.model.provider => {}
            Event::Offer(_, Ok(all)) => self.offer = Offer::All(all),
            Event::Offer(_, Err(e)) => self.offer = Offer::Failed(format!("{e:#}")),
            // Late news from a test that was already stopped.
            Event::Heard(_) | Event::HeardLast(_) if self.listening.line.is_none() => {}
            Event::Heard(heard) => {
                if let Some(level) = heard["level"].as_f64() {
                    // Up at once, down gently, so short words still show.
                    self.listening.level = (level as f32).max(self.listening.level - 0.08);
                } else if let Some(speech) = heard["speech"].as_str() {
                    self.listening.speech = speech == "started";
                    self.listening.heard |= speech == "ended";
                }
            }
            Event::HeardLast(problem) => {
                self.listening.line = None;
                self.listening.level = 0.0;
                self.listening.problem = problem;
            }
            Event::Config(read) => self.config = Some(read.map_err(|e| format!("{e:#}"))),
            Event::Done(result) => {
                self.working = None;
                match result {
                    Ok("") => {}
                    Ok(text) => self.say(text, false),
                    Err(e) => self.say(format!("{e:#}"), true),
                }
            }
        }
    }

    /// Save what the controls show, and have a running handsfree follow.
    fn save(&mut self) {
        if self.around.settings.is_err() {
            return self.say("Fix the settings file first; saving now would throw away what's in it", true);
        }
        if let Err(e) = self.settings.save() {
            return self.say(format!("{e:#}"), true);
        }
        self.around.settings = Ok(self.settings.clone());
        let again = self.listening.line.is_some();
        self.stop_listening();
        self.desk.start(|_| Event::Done(reload().map(|_| "")));
        if again {
            self.listen();
        }
    }

    fn record(&mut self) {
        self.chord = Chord::Recording;
        self.notice = None;
        self.desk.start(|_| {
            Event::Chord((|| {
                let mut line = Line::open(&json!({"cmd": "record"}))?;
                let stream = line.hang_up().context("lost handsfree")?;
                std::thread::spawn(move || {
                    std::thread::sleep(RECORD_FOR);
                    let _ = stream.shutdown(Shutdown::Both);
                });
                let Some(answer) = line.next()? else { return Ok(None) };
                let keys = answer["keys"].as_str().unwrap_or_default();
                setup::conflict(keys).map(Some)
            })())
        });
    }

    fn use_chord(&mut self, keys: String) {
        self.chord = Chord::Idle;
        self.work("Changing the shortcut…", move || setup::change_hotkey(&keys).map(|_| "Shortcut changed"));
    }

    fn listen(&mut self) {
        self.listening = Listening::default();
        let opened = Line::open(&json!({"cmd": "hear"})).and_then(|line| line.hang_up().context("lost handsfree").map(|s| (line, s)));
        match opened {
            Err(e) => self.listening.problem = Some(format!("{e:#}")),
            Ok((mut line, stream)) => {
                self.listening.line = Some(stream);
                self.desk.start(move |desk| {
                    loop {
                        match line.next() {
                            Ok(Some(heard)) => {
                                desk.send(Event::Heard(heard));
                            }
                            Ok(None) => return Event::HeardLast(None),
                            Err(e) => return Event::HeardLast(Some(format!("{e:#}"))),
                        }
                    }
                });
            }
        }
    }

    fn stop_listening(&mut self) {
        if let Some(line) = self.listening.line.take() {
            let _ = line.shutdown(Shutdown::Both);
        }
        self.listening.level = 0.0;
        self.listening.speech = false;
    }

    fn time_model(&mut self) {
        self.timing = Timing::Running;
        let settings = self.settings.clone();
        self.desk.start(move |_| {
            Event::Tested((|| {
                let system = agent::system_prompt(&daemon::read_reflex()?, &settings);
                let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
                let took = runtime.block_on(async {
                    tokio::time::timeout(Duration::from_secs(60), bench::model_times(&settings.model, system, 3)).await.map_err(|_| anyhow!("no answer within a minute"))?
                })?;
                let mut later = took.first;
                later.sort();
                let typical = later.get(later.len() / 2).copied().context("it answered, but not with anything handsfree can do")?;
                Ok((took.start, typical))
            })())
        });
    }

    fn read_config(&mut self) {
        let settings = self.settings.clone();
        self.desk.start(move |_| Event::Config(config::read().map(|desktop| panel::build(&desktop, &settings))));
    }

    fn go(&mut self, page: Page) {
        if self.page == Page::Voice && page != Page::Voice {
            self.stop_listening();
        }
        self.page = page;
        self.notice = None;
        self.want_mics.store(page == Page::Voice, Relaxed);
        if page == Page::Voice && self.around.mics.is_empty() {
            self.around.mics = mic::list().unwrap_or_default();
        }
        if page == Page::Config {
            self.read_config();
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(event) = self.events.try_recv() {
            self.take(event, ctx);
        }
        if let Some(until) = self.notice.as_ref().and_then(|n| n.until) {
            match until.checked_duration_since(Instant::now()) {
                Some(left) => ctx.request_repaint_after(left),
                None => self.notice = None,
            }
        }
        // Ctrl+1 to Ctrl+5, and Ctrl+W or Ctrl+Q to close.
        let (page, close) = ctx.input_mut(|i| {
            use egui::{Key, Modifiers};
            let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5];
            let page = keys.into_iter().position(|k| i.consume_key(Modifiers::CTRL, k));
            (page, i.consume_key(Modifiers::CTRL, Key::W) || i.consume_key(Modifiers::CTRL, Key::Q))
        });
        if let Some(n) = page {
            self.go(PAGES[n].0);
        }
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let look = self.around.look.clone();
        let narrow = ui.available_width() < 640.0;
        let side = egui::Frame::new().fill(look.background).inner_margin(egui::Margin::symmetric(10, 18));
        egui::Panel::left("pages").exact_size(if narrow { 56.0 } else { 190.0 }).resizable(false).show_separator_line(false).frame(side).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for (page, icon, label) in PAGES {
                if widgets::tab(ui, &look, icon, label, self.page == page, narrow) {
                    self.go(page);
                }
            }
            let edge = ui.max_rect().expand2(egui::vec2(10.0, 18.0));
            ui.painter().with_clip_rect(edge).vline(edge.max.x - 0.5, edge.y_range(), egui::Stroke::new(1.0, look.line));
        });
        let body = egui::Frame::new().fill(look.background);
        egui::CentralPanel::default().frame(body).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink([false, false]).show(ui, |ui| {
                let margin = if narrow { 18 } else { 32 };
                egui::Frame::new().inner_margin(egui::Margin { left: margin, right: margin, top: 24, bottom: 32 }).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(720.0));
                    self.notices(ui, &look);
                    self.page(ui, &look);
                });
            });
        });
        self.toast(ui.ctx(), &look);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.stop_listening();
    }
}

pub fn run() -> Result<()> {
    if let Some(open) = hypr::windows().unwrap_or_default().iter().find(|w| w.class == APP_ID) {
        return hypr::focus_window(&open.address);
    }
    let viewport = egui::ViewportBuilder::default().with_app_id(APP_ID).with_title("Handsfree").with_inner_size([900.0, 680.0]).with_min_inner_size([360.0, 300.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(APP_ID, options, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| anyhow!("couldn't open a window: {e}"))
}
