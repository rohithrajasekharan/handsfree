//! What each page of the app shows.

use super::{
    widgets::{self as w, Kind, Look},
    *,
};
use crate::{
    account,
    providers::Key as ApiKey,
    settings::{Cursor, Position},
};
use eframe::egui::{Align, ComboBox, Key, Layout, RichText, TextEdit, Ui};

/// Quicker than this isn't worth announcing.
const SLOW: Duration = Duration::from_millis(300);

fn seconds(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f32())
}

/// A file or an address, in whatever the user has for it.
fn show(what: impl AsRef<std::ffi::OsStr>) -> Result<()> {
    std::process::Command::new("xdg-open").arg(what).spawn().context("opening it")?;
    Ok(())
}

/// A text field; true when what's in it was entered with Enter.
fn field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> bool {
    let response = ui.add(TextEdit::singleline(value).hint_text(hint).desired_width(width).margin(egui::Margin::symmetric(10, 7)));
    response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

impl App {
    pub(super) fn notices(&mut self, ui: &mut Ui, look: &Look) {
        if let Err(why) = self.around.settings.clone() {
            w::card(ui, look, look.danger, |ui| {
                w::text(ui, look, "Your settings file has a mistake in it, so nothing here can be saved.");
                w::small(ui, look.muted, &why);
                if w::button(ui, look, "Open the file", Kind::Plain)
                    && let Err(e) = show(settings::path())
                {
                    self.say(format!("{e:#}"), true);
                }
            });
            ui.add_space(14.0);
        }
    }

    /// What's happening, or just did: over the page, so nothing moves under
    /// the pointer.
    pub(super) fn toast(&mut self, ctx: &egui::Context, look: &Look) {
        let slow = self.working.filter(|(_, since)| since.elapsed() > SLOW);
        if self.working.is_some() && slow.is_none() {
            ctx.request_repaint_after(SLOW);
        }
        if slow.is_none() && self.notice.is_none() {
            return;
        }
        let mut dismissed = false;
        let bad = slow.is_none() && self.notice.as_ref().is_some_and(|n| n.bad);
        egui::Area::new(egui::Id::unique("toast")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -20.0]).show(ctx, |ui| {
            ui.set_max_width((ctx.content_rect().width() - 48.0).min(520.0));
            egui::Frame::new().fill(look.raised).stroke(egui::Stroke::new(1.0, if bad { look.danger } else { look.accent })).corner_radius(look.rounding).inner_margin(14.0).show(ui, |ui| {
                if let Some((doing, _)) = slow {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0).color(look.accent));
                        w::text(ui, look, doing);
                    });
                } else if let Some(notice) = &self.notice {
                    w::text(ui, look, &notice.text);
                    if notice.bad {
                        ui.add_space(4.0);
                        dismissed = w::button(ui, look, "OK", Kind::Plain);
                    }
                }
            });
        });
        if dismissed {
            self.notice = None;
        }
    }

    pub(super) fn page(&mut self, ui: &mut Ui, look: &Look) {
        match self.page {
            Page::General => self.general(ui, look),
            Page::Model => self.model(ui, look),
            Page::Voice => self.voice(ui, look),
            Page::Safety => self.safety(ui, look),
            Page::Config => self.your_config(ui, look),
        }
    }

    fn general(&mut self, ui: &mut Ui, look: &Look) {
        w::title(ui, look, "Handsfree");
        let running = self.around.state.is_some();
        let (name, detail) = match self.around.state.as_deref() {
            None if self.settings.hotkey.is_empty() => (
                "Not set up yet",
                "Setup picks a free shortcut, starts handsfree when you log in, and lets it read web pages in your browser. Each file it changes is backed up first.",
            ),
            None => ("Not running", "Nothing listens for your shortcut until it's started."),
            Some("listening") => ("Listening", "Say what you want done."),
            Some("working") => ("Working on it", "Your shortcut stops it and closes it. Escape twice only stops it."),
            Some("waiting") => ("Waiting for your answer", "Look at the handsfree bar."),
            Some(_) => ("Ready", "Say or type what you want, and it happens on your desktop."),
        };
        w::row(ui, look, name, detail, |ui| {
            if self.settings.hotkey.is_empty() && !running {
                if w::button(ui, look, "Set up", Kind::Main) {
                    self.work("Setting up…", || {
                        setup::run(setup::Options { key: None, replace: false, dry_run: false, voice: false, browser: true }).map(|_| "Handsfree is ready")
                    });
                }
            } else if !running {
                if w::button(ui, look, "Start", Kind::Main) {
                    self.work("Starting…", || setup::start_running().map(|_| ""));
                }
            } else {
                if w::button(ui, look, "Open the bar", Kind::Main) {
                    self.desk.start(|_| Event::Done(Line::open(&json!({"cmd": "toggle"})).and_then(|mut l| l.next()).map(|_| "")));
                }
                if w::button(ui, look, "Quit", Kind::Plain) {
                    self.work("Stopping…", || {
                        setup::quit_running();
                        Ok("")
                    });
                }
            }
        });

        w::group(ui, look, "Shortcut");
        let keys = if self.settings.hotkey.is_empty() { "None yet".into() } else { panel::pretty(&self.settings.hotkey) };
        let detail = match (&self.chord, running) {
            (Chord::Recording, _) => "Press the new keys now. Esc cancels.",
            (_, false) => "Start handsfree to change it.",
            _ => "Opens handsfree, and it stays open until you press it again.",
        };
        w::row(ui, look, &keys, detail, |ui| {
            let recording = matches!(self.chord, Chord::Recording);
            ui.add_enabled_ui(running && !recording && self.working.is_none(), |ui| {
                if w::button(ui, look, if recording { "Press the keys…" } else { "Change…" }, Kind::Plain) {
                    self.record();
                }
            });
        });
        if let Chord::Taken(keys, what) = &self.chord {
            let (keys, what) = (keys.clone(), what.clone());
            ui.add_space(10.0);
            w::card(ui, look, look.accent, |ui| {
                w::text(ui, look, &format!("{keys} is already used for “{what}”."));
                w::small(ui, look.muted, "If handsfree takes it, that stops working until you give it other keys in Hyprland.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if w::button(ui, look, "Use it for handsfree", Kind::Main) {
                        self.use_chord(keys);
                    }
                    if w::button(ui, look, "Try other keys", Kind::Plain) {
                        self.record();
                    }
                    if w::button(ui, look, "Cancel", Kind::Plain) {
                        self.chord = Chord::Idle;
                    }
                });
            });
        }

        w::group(ui, look, "Omarchy bar");
        let shell = plugin::shell_present();
        let detail = if shell { "Click it for this window, right-click to talk or type." } else { "The Omarchy shell isn't installed here." };
        w::row(ui, look, "Icon in the top bar", detail, |ui| {
            ui.add_enabled_ui(shell && self.working.is_none(), |ui| {
                let mut place = self.around.place;
                let places = [(Place::Off, "Off"), (Place::Left, "Left"), (Place::Center, "Center"), (Place::Right, "Right")];
                if w::choice(ui, look, "Icon in the top bar", &mut place, &places) {
                    self.around.place = place;
                    self.work("Moving the icon…", move || {
                        plugin::install(&setup::program()?)?;
                        plugin::set_place(place).map(|_| "")
                    });
                }
            });
        });

        w::group(ui, look, "While it works");
        let mut changed = false;
        w::row(ui, look, "Where handsfree's own bar sits", "", |ui| {
            changed |= w::choice(ui, look, "Position", &mut self.settings.ui.position, &[(Position::Top, "Top"), (Position::Bottom, "Bottom")]);
        });
        w::row(ui, look, "Pointer", "How it moves to what it clicks. Instant is quickest.", |ui| {
            let speeds = [(Cursor::Instant, "Instant"), (Cursor::Fast, "Fast"), (Cursor::Slow, "Slow")];
            changed |= w::choice(ui, look, "Pointer", &mut self.settings.ui.cursor, &speeds);
        });
        if changed {
            self.save();
        }
        w::row(ui, look, "Start when you log in", "", |ui| {
            let mut on = self.around.login;
            if w::switch(ui, look, "Start when you log in", &mut on) {
                self.around.login = on;
                self.work("Saving…", move || setup::set_starts_at_login(on).map(|_| ""));
            }
        });
    }

    fn model(&mut self, ui: &mut Ui, look: &Look) {
        w::title(ui, look, "Model");
        w::small(ui, look.muted, "Many requests never need it: opening apps, your own shortcuts and simple commands run straight away.");
        w::group(ui, look, "Who answers");
        let (mut changed, ready) = self.provider(ui, look);
        if self.settings.model.provider == Provider::Nobody {
            if changed {
                self.save();
            }
            return;
        }
        w::group(ui, look, "Which model");
        changed |= self.which_model(ui, look);

        w::group(ui, look, "How hard it works");
        w::row(ui, look, "Effort", "Low answers fastest, and is enough for most things on a desktop. Where a model lacks a level, a lower one or its own default is used.", |ui| {
            const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
            let mut level = LEVELS.iter().position(|l| *l == self.settings.model.effort).unwrap_or(0);
            if w::choice(ui, look, "Effort", &mut level, &[(0, "Low"), (1, "Medium"), (2, "High"), (3, "Extra"), (4, "Max")]) {
                self.settings.model.effort = LEVELS[level].into();
                changed = true;
            }
        });
        w::row(ui, look, "Give up after", "Steps the model may take on one request.", |ui| {
            let mut turns = self.settings.model.max_turns;
            if w::choice(ui, look, "Give up after", &mut turns, &[(20, "20"), (40, "40"), (80, "80"), (150, "150")]) {
                self.settings.model.max_turns = turns;
                changed = true;
            }
        });

        w::group(ui, look, "Speed here");
        let detail = match &self.timing {
            Timing::Never => "Sends three short made-up requests, which a paid key is charged for. Nothing on your screen is sent.".into(),
            Timing::Running => "Asking…".into(),
            Timing::Took(first, later) => format!("First action after {}, counting the time to connect. After that, {}.", seconds(*first), seconds(*later)),
            Timing::Failed(why) => why.clone(),
        };
        w::row(ui, look, "Time this model", &detail, |ui| {
            ui.add_enabled_ui(!matches!(self.timing, Timing::Running) && ready, |ui| {
                if w::button(ui, look, "Try it", Kind::Plain) {
                    self.time_model();
                }
            });
        });
        if changed {
            self.timing = Timing::Never;
            self.save();
        }
    }

    /// Who answers and what it takes to reach them. Says whether that changed,
    /// and whether they can be asked.
    fn provider(&mut self, ui: &mut Ui, look: &Look) -> (bool, bool) {
        let before = self.settings.model.clone();
        let mut provider = before.provider;
        let code = (provider == Provider::ClaudeCode).then(account::command).flatten();
        let known = providers::key_known(provider) && (code.is_none() || account::seen().is_some());
        let stale = code.is_some() && account::is_stale();
        let code_waits = code.is_some() && !matches!(account::seen(), Some(account::Account::Plan(_)));
        if (!known || stale) && !self.finding_key {
            self.finding_key = true;
            self.desk.start(move |_| {
                providers::key(provider);
                if let Some(path) = code {
                    account::look(&path);
                }
                Event::KeyFound
            });
        }
        // Someone may sign in while this is open.
        if code_waits {
            ui.ctx().request_repaint_after(Duration::from_secs(4));
        }
        let found = known.then(|| llm::choose(&before));
        let detail = match &found {
            Some(Ok((_, how))) => format!("Using {how}."),
            Some(Err(_)) if provider == Provider::Nobody => "Choose who answers. Until you do, handsfree only does what needs no model, and no plan, account or key of yours is used. Once chosen, it says here who pays.".into(),
            Some(Err(_)) if !matches!(provider, Provider::Custom | Provider::ClaudeApi) && providers::takes_key(provider) && providers::key(provider).is_none() => "Not ready: it needs a key.".into(),
            Some(Err(_)) if before.name.is_empty() && providers::address(&before).is_ok() => "Not ready: pick a model below.".into(),
            Some(Err(e)) => format!("Not ready: {e:#}."),
            None if providers::takes_key(provider) => "Asking your keyring for the key…".into(),
            None => "Asking Claude Code who's signed in…".into(),
        };
        w::row(ui, look, "Provider", &detail, |ui| {
            let shown = providers::ALL.iter().find(|p| p.0 == provider).map_or("", |p| p.1);
            ComboBox::from_id_salt("provider").width(200.0).height(400.0).selected_text(shown).show_ui(ui, |ui| {
                for (p, name) in providers::ALL {
                    ui.selectable_value(&mut provider, p, name);
                }
            });
        });
        if provider != before.provider {
            self.switch(provider);
            return (true, false);
        }
        let about = providers::about(provider);
        if matches!(provider, Provider::Local | Provider::Custom) {
            let detail = if before.address.is_empty() { about.base } else { &before.address };
            w::row(ui, look, "Address", detail, |ui| {
                let hint = if about.base.is_empty() { "https://…/v1" } else { about.base };
                let entered = field(ui, &mut self.address, hint, 240.0);
                if (entered || (!self.address.is_empty() && w::button(ui, look, "Use", Kind::Plain))) && !self.address.trim().is_empty() {
                    let address = self.address.trim().to_string();
                    match providers::address(&settings::Model { address: address.clone(), ..before.clone() }) {
                        Ok(_) => {
                            self.settings.model.address = address;
                            self.address.clear();
                            self.notice = None;
                            self.offer = Offer::Unasked;
                        }
                        Err(e) => self.say(format!("{e:#}"), true),
                    }
                }
            });
        }
        let signed_in = provider == Provider::ClaudeApi && llm::api_credentials().is_some();
        if known && providers::takes_key(provider) && !signed_in {
            self.key(ui, look, provider);
        }
        if !about.note.is_empty() {
            ui.add_space(6.0);
            w::small(ui, look.muted, about.note);
        }
        (self.settings.model != before, matches!(found, Some(Ok(_))))
    }

    fn key(&mut self, ui: &mut Ui, look: &Look, provider: Provider) {
        let about = providers::about(provider);
        match providers::key(provider) {
            Some(ApiKey::Env(name, _)) => w::row(ui, look, "Key", &format!("From {name}, which is set in your environment."), |_| {}),
            Some(ApiKey::Saved(_)) => w::row(ui, look, "Key", "Saved in your keyring.", |ui| {
                if w::button(ui, look, "Remove", Kind::Plain) {
                    self.work("Removing the key…", move || {
                        providers::remove_key(provider)?;
                        reload()?;
                        Ok("Key removed")
                    });
                }
            }),
            None => w::row(ui, look, "Key", "Kept in your keyring, not in the settings file.", |ui| {
                let edit = TextEdit::singleline(&mut self.new_key).password(true).hint_text("Paste it here").desired_width(190.0);
                let edit = ui.add(edit.margin(egui::Margin::symmetric(10, 7)));
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if self.new_key.trim().is_empty() {
                    if !about.keys.is_empty()
                        && w::button(ui, look, "Get one", Kind::Plain)
                        && let Err(e) = show(about.keys)
                    {
                        self.say(format!("{e:#}"), true);
                    }
                } else if w::button(ui, look, "Save", Kind::Main) || entered {
                    let key = std::mem::take(&mut self.new_key);
                    self.work("Saving the key…", move || {
                        providers::save_key(provider, &key)?;
                        reload()?;
                        Ok("Key saved")
                    });
                }
            }),
        }
    }

    /// Go to another provider, and back to the model last used there.
    fn switch(&mut self, provider: Provider) {
        let model = &mut self.settings.model;
        self.last_used.insert(providers::about(model.provider).name, model.name.clone());
        let about = providers::about(provider);
        model.name = self.last_used.get(about.name).cloned().unwrap_or_else(|| about.models.first().map_or(String::new(), |m| m.0.into()));
        model.provider = provider;
        model.address.clear();
        self.new_key.clear();
        self.address.clear();
        self.other_model.clear();
        self.offer = Offer::Unasked;
    }

    fn which_model(&mut self, ui: &mut Ui, look: &Look) -> bool {
        const MOST: usize = 12;
        let provider = self.settings.model.provider;
        let about = providers::about(provider);
        let using = self.settings.model.name.clone();
        let mut pick = None;
        ui.add_space(8.0);
        for (id, name, what) in about.models {
            if w::option(ui, look, name, what, id, using == *id) {
                pick = Some(id.to_string());
            }
        }
        let detail = match &self.offer {
            Offer::Failed(why) => format!("{why}."),
            Offer::Asking => "Asking what there is…".into(),
            _ if !using.is_empty() && !about.models.iter().any(|m| m.0 == using) => format!("Using {using}."),
            Offer::All(_) => "Type part of its name to find it.".into(),
            _ => "Type its exact name.".into(),
        };
        let claude = matches!(provider, Provider::ClaudeApi | Provider::ClaudeCode);
        let (title, hint) = if about.models.is_empty() { ("Model", "its name") } else { ("Another model", about.models[0].0) };
        w::row(ui, look, title, &detail, |ui| {
            let entered = field(ui, &mut self.other_model, hint, 200.0);
            let name = self.other_model.trim().to_string();
            if !name.is_empty() && (w::button(ui, look, "Use", Kind::Plain) || entered) {
                pick = Some(name);
            } else if name.is_empty() && !claude && matches!(self.offer, Offer::Unasked | Offer::Failed(_)) && w::button(ui, look, "Show all", Kind::Plain) {
                self.offer = Offer::Asking;
                let model = self.settings.model.clone();
                self.desk.start(move |_| {
                    let ask = || tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(providers::list(&model));
                    Event::Offer(model.provider, ask())
                });
            }
        });
        if let Offer::All(all) = &self.offer {
            let typed = self.other_model.trim().to_lowercase();
            let fits: Vec<&String> = all.iter().filter(|id| id.to_lowercase().contains(&typed)).collect();
            for id in fits.iter().take(MOST) {
                if w::option(ui, look, id, "", "", using == **id) {
                    pick = Some(id.to_string());
                }
            }
            if fits.len() > MOST {
                w::small(ui, look.muted, &format!("And {} more. Type part of a name above to find it.", fits.len() - MOST));
            }
        }
        match pick {
            Some(name) => {
                self.other_model.clear();
                let new = name != using;
                self.settings.model.name = name;
                new
            }
            None => false,
        }
    }

    fn voice(&mut self, ui: &mut Ui, look: &Look) {
        w::title(ui, look, "Voice");
        w::small(ui, look.muted, "What you say is turned into words on this computer. The sound never leaves it.");
        if !self.around.voice {
            ui.add_space(16.0);
            w::card(ui, look, look.accent, |ui| {
                w::text(ui, look, "Talking to handsfree needs speech models.");
                w::small(ui, look.muted, "A 145 MB download, once. Until then you can type.");
                ui.add_space(6.0);
                if self.working.is_some() {
                    let done = voice::progress();
                    ui.add(egui::ProgressBar::new(done).fill(look.accent).desired_height(8.0));
                    w::small(ui, look.muted, &if done < 0.999 { format!("{:.0}%", done * 100.0) } else { "Unpacking…".into() });
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                } else if w::button(ui, look, "Download", Kind::Main) {
                    self.work("Downloading the speech models…", || {
                        voice::install()?;
                        reload()?;
                        Ok("You can talk to handsfree now")
                    });
                }
            });
            return;
        }
        let mut changed = false;
        w::group(ui, look, "Microphone");
        let mics = self.around.mics.clone();
        let chosen = self.settings.voice.microphone.clone();
        let gone = !chosen.is_empty() && !mics.iter().any(|m| m.name == chosen);
        let used = mics.iter().find(|m| m.name == chosen).or_else(|| mics.iter().find(|m| m.default)).or(mics.first()).cloned();
        let detail = match &used {
            None => "This computer has no microphone.",
            Some(_) if gone => "The one you chose isn't connected, so the system's is used.",
            Some(m) if m.name.starts_with("bluez") => "Needs a second or two to start. While something plays, handsfree listens through the computer's own microphone instead, so the sound stays good.",
            Some(_) => "",
        };
        let default = mics.iter().find(|m| m.default).map_or("System default".to_string(), |m| format!("System default: {}", m.label));
        w::row(ui, look, "Listen with", detail, |ui| {
            let shown = if chosen.is_empty() || gone { default.clone() } else { used.as_ref().map_or(chosen.clone(), |m| m.label.clone()) };
            ComboBox::from_id_salt("microphone").width(300.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                let mut pick = |ui: &mut Ui, name: &str, label: &str| {
                    if ui.selectable_label(chosen == name, label).clicked() && chosen != name {
                        self.settings.voice.microphone = name.into();
                        changed = true;
                    }
                };
                pick(ui, "", &default);
                for m in &mics {
                    pick(ui, &m.name, &m.label);
                }
            });
        });
        if let Some(m) = used.filter(|m| m.muted) {
            w::row(ui, look, &format!("{} is muted", m.label), "Handsfree can't hear anything until it's on.", |ui| {
                if w::button(ui, look, "Unmute", Kind::Main) {
                    self.work("Unmuting…", move || mic::unmute(&m.name).map(|_| ""));
                }
            });
        }
        w::row(
            ui,
            look,
            "Set the level for me",
            "If the microphone is turned up so far that noise drowns speech, handsfree turns it down while it listens and puts your level back afterwards.",
            |ui| changed |= w::switch(ui, look, "Set the level for me", &mut self.settings.voice.auto_level),
        );

        w::group(ui, look, "Learning");
        w::row(
            ui,
            look,
            "Learn how it mishears you",
            "When it works out what you meant, or you say it again, handsfree remembers which words that was. Only for things it can open or do for you, and only on this computer.",
            |ui| changed |= w::switch(ui, look, "Learn how it mishears you", &mut self.settings.voice.learn),
        );
        let learned = crate::learn::count();
        if learned > 0 {
            w::row(ui, look, &format!("{learned} learned"), "Start over if it keeps getting something wrong.", |ui| {
                if w::button(ui, look, "Forget", Kind::Plain) {
                    self.work("Forgetting…", || {
                        crate::learn::clear()?;
                        reload()?;
                        Ok("Forgotten")
                    });
                }
            });
        }

        w::group(ui, look, "Try it");
        let on = self.listening.line.is_some();
        let running = self.around.state.is_some();
        let detail = if !running {
            "Start handsfree on the General page first."
        } else if on {
            "Say something. Nothing is carried out."
        } else {
            "See whether handsfree hears you, and not your speakers."
        };
        w::row(ui, look, if on { "Listening" } else { "Test the microphone" }, detail, |ui| {
            ui.add_enabled_ui(running, |ui| {
                if on {
                    if w::button(ui, look, "Stop", Kind::Plain) {
                        self.stop_listening();
                    }
                } else if w::button(ui, look, "Start", Kind::Main) {
                    self.listen();
                }
            });
        });
        if let Some(problem) = &self.listening.problem {
            ui.add_space(10.0);
            w::card(ui, look, look.danger, |ui| w::text(ui, look, problem));
        }
        if on {
            ui.add_space(12.0);
            w::meter(ui, look, self.listening.level);
            ui.add_space(6.0);
            match (self.listening.speech, self.listening.heard) {
                (true, _) => w::text(ui, look, "Hearing you speak…"),
                (false, true) => w::text(ui, look, "It heard you. Now play a video and stay quiet: this shouldn't change to “Hearing you speak”."),
                (false, false) => w::small(ui, look.muted, "No speech yet"),
            }
        }

        w::group(ui, look, "When it opens");
        w::row(ui, look, "Listen straight away", "When it's off you type, or click the microphone in the bar to talk.", |ui| {
            changed |= w::switch(ui, look, "Listen straight away", &mut self.settings.voice.listen_on_open);
        });
        if changed {
            self.save();
        }
    }

    fn safety(&mut self, ui: &mut Ui, look: &Look) {
        w::title(ui, look, "Safety");
        w::small(ui, look.muted, "Handsfree asks before it sends, buys, deletes or installs something, runs a command that may change something, or uses something in an app or page whose effect it can't be sure of. Press Enter or Escape, or say yes or no. It waits until you do, and a yes is only for the one action it shows. Commands that only look, like ls, run at once. It never types passwords.");
        let mut changed = false;

        w::group(ui, look, "While it works");
        w::row(ui, look, "Let go when I move the mouse", "It pauses, and you carry on from where it was.", |ui| {
            changed |= w::switch(ui, look, "Let go when I move the mouse", &mut self.settings.safety.yield_to_mouse);
        });

        w::group(ui, look, "Fewer questions");
        w::row(ui, look, "Trust what things are called", "Less safe. Buttons, links, menus, lists and search fields with harmless names, like “Next” or “Search”, go ahead in every app and page, but any of them can lie about what it does. What says it sends, buys or deletes, and commands that may change something, still ask.", |ui| {
            changed |= w::switch(ui, look, "Trust what things are called", &mut self.settings.safety.trust_labels);
        });

        w::group(ui, look, "Never look at");
        ui.add_space(6.0);
        w::small(ui, look.muted, "While one of these is on screen, no picture is taken, and what's in it is never read. Part of an app's name is enough.");
        ui.add_space(8.0);
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (i, name) in self.settings.privacy.never_look_at.iter().enumerate() {
                if ui.add(egui::Button::new(format!("{name}  ×"))).on_hover_text(format!("Stop hiding {name}")).clicked() {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            self.settings.privacy.never_look_at.remove(i);
            changed = true;
        }
        w::row(ui, look, "Add an app", "", |ui| {
            let entered = field(ui, &mut self.new_private, "signal", 200.0);
            let name = self.new_private.trim().to_lowercase();
            if (entered || (!name.is_empty() && w::button(ui, look, "Add", Kind::Plain))) && !name.is_empty() {
                if !self.settings.privacy.never_look_at.contains(&name) {
                    self.settings.privacy.never_look_at.push(name);
                    changed = true;
                }
                self.new_private.clear();
            }
        });
        if changed {
            self.save();
        }
    }

    fn your_config(&mut self, ui: &mut Ui, look: &Look) {
        w::title(ui, look, "Your config");
        w::small(ui, look.muted, "What handsfree read from your Omarchy and Hyprland files. It uses these shortcuts and apps when you ask for something.");
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            // The button's width, its gap, and the field's own margins.
            field(ui, &mut self.filter, "Search", ui.available_width() - 150.0);
            if w::button(ui, look, "Read again", Kind::Plain) {
                self.read_config();
                self.desk.start(|_| Event::Done(reload().map(|_| "Read your config again")));
            }
        });
        let panel = match &self.config {
            None => return,
            Some(Err(why)) => {
                ui.add_space(12.0);
                return w::card(ui, look, look.danger, |ui| w::text(ui, look, why));
            }
            Some(Ok(panel)) => panel,
        };
        let words: Vec<String> = self.filter.to_lowercase().split_whitespace().map(String::from).collect();
        let mut any = false;
        for (name, rows) in &panel.sections {
            let shown: Vec<_> = rows.iter().filter(|r| r.matches(name, &words)).collect();
            if shown.is_empty() {
                continue;
            }
            any = true;
            w::group(ui, look, name);
            ui.add_space(4.0);
            let left = (ui.available_width() * 0.42).min(270.0);
            for r in shown {
                if r.left.is_empty() {
                    w::small(ui, look.text, &r.right);
                    continue;
                }
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(left, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(left);
                        ui.add(egui::Label::new(RichText::new(&r.left).size(w::SMALL).color(look.text)).wrap());
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        w::small(ui, look.text, &r.right);
                        if !r.note.is_empty() {
                            w::small(ui, look.muted, &r.note);
                        }
                    });
                });
            }
        }
        if !any {
            ui.add_space(20.0);
            w::text(ui, look, "Nothing matches.");
        }
    }
}
