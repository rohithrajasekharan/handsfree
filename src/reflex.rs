//! Requests that don't need a model: anything the user's own shortcuts, apps,
//! themes and defaults already name. Resolving one takes microseconds.

use crate::{
    guard, learn,
    omarchy::{
        apps::App,
        config::{Bind, Desktop},
    },
    sounds::Phrases,
};
use regex::Regex;
use std::{
    sync::{Arc, LazyLock, OnceLock},
    time::Duration,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Shortcut(Box<Shortcut>),
    /// Focus a window whose class or title matches, else start the app.
    App(App),
    /// A site, in the user's web app for it if there is one.
    Url(String),
    /// A site in the browser, because they asked for that.
    Tab(String),
    Theme(String),
    Scroll { horizontal: bool, notches: i32 },
    Key(String),
    /// Something browsers do, with the key for it.
    Browser(Browse),
    Type(String),
    Reply(String),
    ShowConfig,
    ReloadConfig,
    Mic(bool),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Browse {
    pub label: &'static str,
    pub key: &'static str,
    /// Only a browser has tabs; a web app's window can still go back or reload.
    pub tabs: bool,
}

pub const NEW_TAB: &str = "ctrl+t";

/// What people say about tabs and pages once words like "the" are gone.
const BROWSE: &[(&str, &str, bool, &[&str])] = &[
    ("New tab", NEW_TAB, true, &["open new tab", "new tab", "open tab", "open another tab", "open up new tab", "create new tab", "add new tab", "make new tab", "open new browser tab"]),
    ("Close tab", "ctrl+w", true, &["close current tab", "close tab", "close new tab", "close browser tab", "close current browser tab"]),
    ("Reopen closed tab", "ctrl+shift+t", true, &["reopen closed tab", "reopen last tab", "reopen tab", "reopen last closed tab", "open last closed tab", "open closed tab", "restore tab", "restore closed tab", "bring back tab", "bring back closed tab", "undo close tab"]),
    ("Next tab", "ctrl+Tab", true, &["next tab", "go to next tab", "switch to next tab", "move to next tab", "open next tab", "switch tab", "switch tabs", "change tab"]),
    ("Previous tab", "ctrl+shift+Tab", true, &["previous tab", "go to previous tab", "switch to previous tab", "move to previous tab", "open previous tab", "last tab", "go to last tab", "go back to previous tab", "go back to last tab"]),
    ("New browser window", "ctrl+n", true, &["open new window", "new window", "open new browser window", "open another window", "new browser window"]),
    ("Back", "alt+Left", false, &["go back", "back", "go back page", "go to previous page", "previous page"]),
    ("Forward", "alt+Right", false, &["go forward", "forward", "go forward page"]),
    ("Reload", "ctrl+r", false, &["refresh", "reload", "refresh page", "reload page", "refresh tab", "reload tab", "refresh current page", "reload current page", "refresh current tab", "refresh website", "reload website", "refresh browser"]),
    ("Zoom in", "ctrl+plus", false, &["zoom in", "zoom in page"]),
    ("Zoom out", "ctrl+minus", false, &["zoom out", "zoom out page"]),
    ("Normal size", "ctrl+0", false, &["reset zoom", "reset zoom level"]),
];

/// The same for whatever is playing, with the shortcut that does it.
const PLAYER: &[(&str, &[&str])] = &[
    ("Pause", &["pause", "pause video", "pause music", "pause song", "pause it", "stop video", "stop music", "stop song", "stop playing", "pause movie"]),
    ("Play", &["play", "resume", "unpause", "play video", "play music", "resume video", "resume music", "resume song", "continue video", "continue playing", "play it", "resume playing"]),
    ("Next track", &["next song", "next track", "skip song", "skip this song", "play next song", "play next track", "next video", "play next video", "skip video"]),
    ("Previous track", &["previous song", "previous track", "play previous song", "last song", "previous video", "play previous video"]),
];

impl Do {
    /// The label for the bar, without words that were only heard.
    pub fn spoken_label(&self) -> String {
        match self {
            Do::Type(_) => "Type what you said".into(),
            Do::Url(u) | Do::Tab(u) => format!("Open {}", u.split('?').next().unwrap_or_default()),
            other => other.label(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Do::Shortcut(s) => s.0.description.clone(),
            Do::App(a) => format!("Open {}", a.name),
            Do::Url(u) => format!("Open {u}"),
            Do::Tab(u) => format!("Open {u} in the browser"),
            Do::Theme(t) => format!("Theme {t}"),
            Do::Scroll { .. } => "Scroll".into(),
            Do::Key(k) => format!("Press {k}"),
            Do::Browser(b) => b.label.into(),
            Do::Type(t) if t.chars().count() > 60 => format!("Type “{}…”", t.chars().take(59).collect::<String>()),
            Do::Type(t) => format!("Type “{t}”"),
            _ => String::new(),
        }
    }
}

/// Just enough of a bind to run it later, comparable for tests.
#[derive(Clone, Debug)]
pub struct Shortcut(pub Bind);
impl PartialEq for Shortcut {
    fn eq(&self, other: &Self) -> bool {
        self.0.description == other.0.description && self.0.chord() == other.0.chord()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub steps: Vec<Do>,
    /// What's left for the model, in the user's words.
    pub rest: Option<String>,
}

pub struct Reflex {
    pub desktop: Arc<Desktop>,
    pub apps: Vec<App>,
    pub themes: Vec<String>,
    /// Requests that only need to be told apart by ear.
    phrases: OnceLock<Phrases>,
    /// What's installed, by how it sounds.
    names: OnceLock<Phrases>,
}

/// Sites people name without a domain, with a search address where there is one.
const SITES: &[(&str, &str, &str)] = &[
    ("youtube", "https://www.youtube.com", "https://www.youtube.com/results?search_query="),
    ("google", "https://www.google.com", "https://www.google.com/search?q="),
    ("github", "https://github.com", "https://github.com/search?q="),
    ("reddit", "https://www.reddit.com", "https://www.reddit.com/search/?q="),
    ("wikipedia", "https://en.wikipedia.org", "https://en.wikipedia.org/w/index.php?search="),
    ("amazon", "https://www.amazon.com", "https://www.amazon.com/s?k="),
    ("youtube music", "https://music.youtube.com", "https://music.youtube.com/search?q="),
    ("x", "https://x.com", "https://x.com/search?q="),
    ("twitter", "https://x.com", "https://x.com/search?q="),
    ("google maps", "https://maps.google.com", "https://www.google.com/maps/search/"),
    ("hacker news", "https://news.ycombinator.com", "https://hn.algolia.com/?q="),
    ("arch wiki", "https://wiki.archlinux.org", "https://wiki.archlinux.org/index.php?search="),
    ("aur", "https://aur.archlinux.org", "https://aur.archlinux.org/packages?K="),
    ("gmail", "https://mail.google.com", ""),
    ("google drive", "https://drive.google.com", ""),
    ("google calendar", "https://calendar.google.com", ""),
    ("google slides", "https://docs.google.com/presentation", ""),
    ("google docs", "https://docs.google.com/document", ""),
    ("google sheets", "https://docs.google.com/spreadsheets", ""),
    ("google forms", "https://docs.google.com/forms", ""),
    ("google meet", "https://meet.google.com", ""),
    ("google keep", "https://keep.google.com", ""),
    ("google photos", "https://photos.google.com", ""),
    ("google contacts", "https://contacts.google.com", ""),
    ("google translate", "https://translate.google.com", ""),
    ("google news", "https://news.google.com", ""),
    ("google flights", "https://www.google.com/travel/flights", ""),
    ("whatsapp", "https://web.whatsapp.com", ""),
    ("spotify", "https://open.spotify.com", "https://open.spotify.com/search/"),
    ("facebook", "https://www.facebook.com", ""),
    ("stack overflow", "https://stackoverflow.com", "https://stackoverflow.com/search?q="),
    ("notion", "https://www.notion.so", ""),
    ("figma", "https://www.figma.com", ""),
    ("canva", "https://www.canva.com", ""),
    ("discord", "https://discord.com/app", ""),
    ("slack", "https://app.slack.com", ""),
    ("pinterest", "https://www.pinterest.com", "https://www.pinterest.com/search/pins/?q="),
    ("prime video", "https://www.primevideo.com", ""),
    ("outlook", "https://outlook.live.com", ""),
    ("chatgpt", "https://chatgpt.com", ""),
    ("claude", "https://claude.ai", ""),
    ("netflix", "https://www.netflix.com", ""),
    ("linkedin", "https://www.linkedin.com", ""),
    ("twitch", "https://www.twitch.tv", ""),
    ("instagram", "https://www.instagram.com", ""),
];

static POLITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:hey|hi|ok|okay|so|now|um|uh|please|just|hands ?free|can you|could you|would you|will you|i want to|i want you to|i'd like to|i need to|let's|lets|go ahead and)[ ,]+)+").unwrap()
});
static POLITE_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:[ ,]+(?:please|for me|thanks|thank you|real quick|right now|now))+$").unwrap());
static JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:,\s*)?\b(?:and then|then|and)\b\s*|,\s+").unwrap());
static DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:https?://)?(?:[a-z0-9-]+\.)+(?:com|org|net|io|dev|ai|app|co|edu|gov|me|tv|so|sh|xyz|in|uk|de|fr|jp|eu|us|ca|au|dk|nl|se|news|wiki|blog)(?:[:/]\S*)?$").unwrap()
});

/// Other names for some of them.
const ALSO: &[(&str, &str)] = &[
    ("slides", "google slides"),
    ("google slide", "google slides"),
    ("docs", "google docs"),
    ("google doc", "google docs"),
    ("sheets", "google sheets"),
    ("google sheet", "google sheets"),
    ("google mail", "gmail"),
    ("g mail", "gmail"),
    ("maps", "google maps"),
    ("you tube", "youtube"),
    ("whats app", "whatsapp"),
    ("what's app", "whatsapp"),
    ("chat gpt", "chatgpt"),
    ("google meets", "google meet"),
    ("stackoverflow", "stack overflow"),
];

/// Words a request starts with, as opposed to a remark about the one before.
static VERB_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:open|close|go|search|look up|look for|play|pause|resume|stop the|click|press|scroll|type|write|switch|show|run|take|create|make|start|launch|find|",
        r"send|reply|download|install|delete|remove|copy|paste|save|move|turn|set|increase|decrease|raise|lower|mute|unmute|zoom|refresh|reload|reopen|restore|",
        r"minimi[sz]e|maximi[sz]e|new|next|previous|back|forward|undo|redo|select|read|tell|give|bring|pull|visit|focus|lock|restart|what|who|when|where|how|is|are|can|does)\b"
    ))
    .unwrap()
});

impl Reflex {
    pub fn new(desktop: Arc<Desktop>, apps: Vec<App>, themes: Vec<String>) -> Self {
        Self { desktop, apps, themes, phrases: OnceLock::new(), names: OnceLock::new() }
    }

    /// What was meant by something heard, if that's a request known here.
    pub fn understand(&self, heard: &str) -> String {
        let said = tidy(heard);
        // Single words leave the ear little to go by. None of these is a request.
        const ALONE: [(&str, &[&str]); 3] = [
            ("pause", &["paws", "pose", "boss", "bos", "plus", "poss", "pores", "cause"]),
            ("play", &["clay", "flay", "plea", "pley"]),
            ("go back", &["bag", "pack", "beck"]),
        ];
        if let Some((meant, _)) = ALONE.iter().find(|(meant, sounds)| sounds.contains(&said.to_lowercase().as_str()) && self.whole(meant).is_some()) {
            return meant.to_string();
        }
        let Some(rest) = self.plan(&said).rest else { return said };
        if JOIN.find_iter(&rest).any(|m| m.start() > 0) {
            return said;
        }
        let near = self.phrases.get_or_init(|| self.phrases()).nearest(&again(&rest)).map(str::to_string);
        // What was learned may be about something that's gone by now.
        let learned = || learn::recall(&rest).filter(|m| self.plan(m).rest.is_none());
        match near.or_else(learned).or_else(|| self.sounds_installed(&rest)) {
            Some(meant) => format!("{}{meant}", said.strip_suffix(rest.as_str()).unwrap_or_default()),
            None => said,
        }
    }

    /// "Open" and a name nearly always means something installed, so a name
    /// that's nothing else can be further off than other words.
    fn sounds_installed(&self, text: &str) -> Option<String> {
        const NEAR: f32 = 0.38;
        const CLEAR: f32 = 0.08;
        let name = strip_open(text)?.to_lowercase();
        let name = ["the ", "my ", "a "].iter().find_map(|w| name.strip_prefix(w)).unwrap_or(&name);
        let about_a_page = name.split(' ').any(|w| matches!(w, "link" | "tab" | "page" | "file" | "folder" | "result" | "email" | "message" | "video" | "window" | "one" | "it" | "this" | "that" | "in" | "on" | "for" | "from" | "with"));
        if about_a_page || name.split(' ').count() > 4 {
            return None;
        }
        let names = self.names.get_or_init(|| {
            let mut names = Phrases::default();
            for app in &self.apps {
                names.add(&app.name, &app.name.to_lowercase());
            }
            names
        });
        // Part of a longer name is something else: "settings" isn't Print Settings.
        let as_long = |n: &str| n.len().abs_diff(name.len()) * 4 <= n.len().max(name.len());
        names.within(name, NEAR, CLEAR).filter(|n| as_long(n)).map(|n| format!("open {n}")).filter(|m| self.plan(m).rest.is_none())
    }

    /// Names that may be in something heard, the likeliest first, and whether it's
    /// likely to be one of them.
    pub fn names(&self, heard: &str) -> (Vec<String>, bool) {
        let name = strip_open(heard);
        let sounds_like = name.unwrap_or(heard);
        let mut names: Vec<&str> = vec![];
        // "Mirror screen to TV (experimental)" is said without the last word.
        for known in self.apps.iter().map(|a| a.name.split(" (").next().unwrap_or(&a.name)).chain(SITES.iter().map(|s| s.0)) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(known)) {
                names.push(known);
            }
        }
        names.sort_by_cached_key(|n| (crate::sounds::apart(n, sounds_like) * 1000.0) as u32);
        let words = |t: &str| t.split_whitespace().count();
        // "Open" itself is often misheard: "Auburn Stada" is "open Instagram".
        let likely = match name {
            Some(name) => words(name) <= 4,
            None => (2..=4).contains(&words(heard)) && !VERB_FIRST.is_match(heard) && !has_verb(heard),
        };
        (names.into_iter().map(str::to_string).collect(), likely)
    }

    /// Whether a misheard request may be remembered as meaning this: one plain
    /// action, harmless if it turns out to be wrong.
    pub fn teachable(&self, means: &str) -> bool {
        let plan = self.plan(means);
        match (plan.steps.as_slice(), plan.rest) {
            ([Do::App(_) | Do::Browser(_)], None) => true,
            ([Do::Url(u) | Do::Tab(u)], None) => !u.contains('?') && !means.contains("://"),
            ([Do::Shortcut(s)], None) => !guard::risky_shortcut(&s.0.description),
            _ => false,
        }
    }

    /// Everything that can be asked for by name and is harmless if it wasn't.
    fn phrases(&self) -> Phrases {
        let mut phrases = Phrases::default();
        let mut add = |sounds: &str, means: &str| {
            if self.whole(means).is_some() {
                phrases.add(sounds, means);
            }
        };
        for (_, _, _, said) in BROWSE {
            for s in *said {
                add(s, said[0]);
            }
        }
        for s in ["open a new tab", "open the new tab", "open your tab", "open you tab", "open new tap", "open a new tap"] {
            add(s, "open new tab");
        }
        for s in ["open you too", "open you tube", "open your tube", "open you do", "open you two"] {
            add(s, "open youtube");
        }
        for s in ["close this tab", "close the tab", "close that tab", "close the current tab", "close the stab"] {
            add(s, "close current tab");
        }
        for s in ["refresh the page", "refresh this page", "reload the page", "reload this page"] {
            add(s, "refresh");
        }
        for s in ["reopen the closed tab", "we open the closed tab", "reopen the last tab"] {
            add(s, "reopen closed tab");
        }
        for (_, said) in PLAYER {
            for s in *said {
                add(s, said[0]);
                add(&s.replacen(' ', " the ", 1), said[0]);
            }
        }
        for s in ["scroll up", "scroll down", "scroll to the top", "scroll to the bottom"] {
            add(s, s);
        }
        let names = SITES.iter().map(|s| s.0).chain(ALSO.iter().map(|a| a.0)).map(String::from).chain(self.apps.iter().map(|a| a.name.to_lowercase()));
        for name in names {
            // Too short to tell from other words.
            if name.chars().filter(char::is_ascii_alphabetic).count() < 5 {
                continue;
            }
            let open = format!("open {name}");
            add(&open, &open);
            add(&format!("go to {name}"), &open);
        }
        for bind in self.desktop.binds.iter().filter(|b| b.runnable() && !guard::risky_shortcut(&b.description)) {
            let name = bind.description.to_lowercase();
            // Locking or switching something off by mistake is a nuisance.
            if !["lock", "off", "sleep", "suspend", "all", "log"].iter().any(|w| name.split(' ').any(|n| n == *w)) {
                add(&name, &name);
            }
        }
        phrases
    }

    /// A tab, page or player request, however it's worded.
    fn known(&self, text: &str) -> Option<Do> {
        let text = again(text);
        let text = text.split_whitespace().filter(|w| !matches!(*w, "the" | "a" | "an" | "my" | "that" | "this")).collect::<Vec<_>>().join(" ");
        let browse = BROWSE.iter().find(|(.., said)| said.contains(&text.as_str()));
        if let Some((label, key, tabs, _)) = browse {
            return Some(Do::Browser(Browse { label, key, tabs: *tabs }));
        }
        let (shortcut, _) = PLAYER.iter().find(|(_, said)| said.contains(&text.as_str()))?;
        self.desktop.binds.iter().find(|b| b.runnable() && b.description == *shortcut).map(|b| Do::Shortcut(Box::new(Shortcut(b.clone()))))
    }

    /// Whether something said while a request is carried out is another one,
    /// rather than about it ("the second one", "for tomorrow").
    pub fn is_request(&self, text: &str) -> bool {
        let text = tidy(text);
        VERB_FIRST.is_match(&text) || self.plan(&text).rest.is_none()
    }

    pub fn plan(&self, request: &str) -> Plan {
        let text = tidy(request);
        if text.is_empty() {
            return Plan::default();
        }
        // One thought in one go first: "search for cats and dogs" isn't two.
        if let Some(step) = self.whole(&text) {
            return Plan { steps: vec![step], rest: None };
        }
        let mut steps = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let left = &text[at..];
            let cut = JOIN.find_iter(left).find(|m| m.start() > 0);
            let clause = tidy(cut.map_or(left, |m| &left[..m.start()]));
            // Only naming a thing to open means the same with or without what
            // came before it; anything else depends on the screen by then.
            match self.clause(&clause) {
                Some(step) => steps.push(step),
                None => return Plan { steps, rest: Some(left.trim().to_string()) },
            }
            at = cut.map_or(text.len(), |m| at + m.end());
        }
        Plan { steps, rest: None }
    }

    /// While someone is still talking: the part before "and" is finished, so
    /// start on it. Returns the steps and how much of the transcript they cover.
    pub fn early(&self, partial: &str) -> Option<(Do, usize)> {
        let cut = JOIN.find_iter(partial).find(|m| m.start() > 0 && !m.as_str().starts_with(','))?;
        let clause = tidy(&partial[..cut.start()]);
        // Sites with search are likely one request with what follows.
        let subject = strip_open(&clause).unwrap_or(&clause).to_lowercase();
        if SITES.iter().any(|(n, _, search)| *n == subject && !search.is_empty()) {
            return None;
        }
        let step = self.clause(&clause)?;
        matches!(step, Do::App(_) | Do::Url(_) | Do::Tab(_) | Do::Shortcut(_)).then_some((step, cut.end()))
    }

    fn whole(&self, text: &str) -> Option<Do> {
        let lower = text.to_lowercase();
        match lower.trim_end_matches(['.', '!']) {
            "stop" | "cancel" | "never mind" | "nevermind" | "abort" | "stop it" | "stop that" => return Some(Do::Stop),
            "stop listening" | "mute the mic" | "mic off" => return Some(Do::Mic(false)),
            "start listening" | "mic on" => return Some(Do::Mic(true)),
            "/config" | "config" | "settings" | "show config" | "show my config" | "show the config" | "show settings"
            | "show my shortcuts" | "what are my shortcuts" | "show my keybindings" | "show shortcuts" => return Some(Do::ShowConfig),
            "/reload" | "reload config" | "reload my config" | "reload the config" | "read my config again" => return Some(Do::ReloadConfig),
            _ => {}
        }
        if let Some(step) = self.known(&lower) {
            return Some(step);
        }
        if let Some(answer) = self.shortcut_question(&lower) {
            return Some(Do::Reply(answer));
        }
        static SEARCH: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)^(?:open |go to )?(?:(?P<a>[a-z ]+?) and )?(?:search|look)(?: on)?(?: (?P<b>[a-z ]+?))? for (?P<q>.+?)(?: (?:on|in) (?P<c>[a-z ]+))?$").unwrap()
        });
        let (asked, browser) = in_browser(text);
        if let Some(c) = SEARCH.captures(asked) {
            let query = c["q"].trim();
            // "…and open the first one" needs eyes.
            if !JOIN.is_match(query) || query.split_whitespace().count() <= 4 && !has_verb(query) {
                let named = ["a", "b", "c"].iter().find_map(|g| c.name(g)).map(|m| m.as_str().trim().to_lowercase());
                match named.as_deref().map(|n| n.trim_start_matches("the ")) {
                    None | Some("web" | "internet" | "online") => return Some(visit(browser, format!("{}{}", SITES[1].2, encode(query)))),
                    Some(site) => {
                        if let Some((_, _, url)) = SITES.iter().find(|(n, _, s)| *n == site && !s.is_empty()) {
                            return Some(visit(browser, format!("{url}{}", encode(query))));
                        }
                    }
                }
            }
        }
        static TYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^type (?:in |out )?(.+)$").unwrap());
        // "type hello into the search box" names a place, which takes eyes.
        // Quotes settle it: everything inside them is the text.
        static PLACE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\b(?:into|(?:in|on|at|to|as|under|inside|after|before|below|above|next to) (?:the|this|that|my|your|its|it|here|there))\b|\b(?:field|box|here|there)$").unwrap());
        if let Some(c) = TYPE.captures(text) {
            let quoted = c[1].len() > 2 && c[1].starts_with('"') && c[1].ends_with('"') && c[1].matches('"').count() == 2;
            if quoted || !JOIN.is_match(&c[1]) && !PLACE.is_match(&c[1]) {
                return Some(Do::Type(c[1].trim_matches('"').to_string()));
            }
        }
        self.clause(text)
    }

    fn clause(&self, text: &str) -> Option<Do> {
        if text.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        if let Some(step) = self.known(&lower) {
            return Some(step);
        }
        if let Some(theme) = self.theme(&lower) {
            return Some(Do::Theme(theme));
        }
        if let Some(step) = scroll(&lower).or_else(|| press(&lower)) {
            return Some(step);
        }
        // The user's own shortcuts outrank our idea of what an app is called.
        if let Some(bind) = self.shortcut(&lower) {
            return Some(Do::Shortcut(Box::new(Shortcut(bind.clone()))));
        }
        let (text, browser) = in_browser(text);
        let subject = strip_open(text)?;
        let name = subject.to_lowercase();
        let name = name.trim_start_matches("the ").trim_start_matches("my ").trim_end_matches(" app").trim_end_matches(" website");
        // Asked for in the browser, even an app's own site isn't the app.
        if let Some(app) = self.app(name).filter(|_| !browser) {
            return Some(Do::App(app.clone()));
        }
        let name = ALSO.iter().find(|(also, _)| *also == name).map_or(name, |(_, site)| *site);
        if let Some(app) = self.app(name).filter(|_| !browser) {
            return Some(Do::App(app.clone()));
        }
        if let Some((_, url, _)) = SITES.iter().find(|(n, ..)| *n == name) {
            return Some(visit(browser, url.to_string()));
        }
        let spoken = name.replace(" dot ", ".");
        if DOMAIN.is_match(&spoken) {
            let address = if spoken == name { subject } else { &spoken };
            return Some(visit(browser, if address.contains("://") { address.into() } else { format!("https://{address}") }));
        }
        None
    }

    fn app(&self, name: &str) -> Option<&App> {
        let squash = |s: &str| s.to_lowercase().replace([' ', '-', '_', '.'], "");
        let want = squash(name);
        if want.is_empty() {
            return None;
        }
        self.apps
            .iter()
            .find(|a| squash(&a.name) == want)
            .or_else(|| self.apps.iter().find(|a| squash(&a.id) == want))
            .or_else(|| self.apps.iter().find(|a| a.id.rsplit('.').next().is_some_and(|l| squash(l) == want)))
            .or_else(|| self.part_of_a_name(name))
            .or_else(|| {
                // Speech recognition spells names its own way ("cromium").
                let slack = match want.chars().count() {
                    0..=4 => return None,
                    5..=7 => 1,
                    _ => 2,
                };
                let mut close = self.apps.iter().filter(|a| distance(&squash(&a.name), &want) <= slack);
                close.next().filter(|_| close.next().is_none())
            })
    }

    /// "Maps" for the web app Google Maps, or "space rally" for Space Rally 2.0,
    /// if that's true of only one.
    fn part_of_a_name(&self, name: &str) -> Option<&App> {
        let want: Vec<&str> = name.split_whitespace().collect();
        if name.len() < 4 {
            return None;
        }
        let fits = |a: &App| {
            let full = a.name.to_lowercase();
            let full: Vec<&str> = full.split_whitespace().collect();
            full.windows(want.len()).any(|w| w == want) && (a.address().is_some() || want.len() > 1 && full.starts_with(&want))
        };
        let mut found = self.apps.iter().filter(|a| fits(a));
        found.next().filter(|_| found.next().is_none())
    }

    /// A shortcut whose description says the same thing, word for word once
    /// filler is gone. Near misses go to the model instead.
    pub fn shortcut(&self, text: &str) -> Option<&Bind> {
        let want = words(text);
        if want.is_empty() {
            return None;
        }
        let mut found: Vec<&Bind> = self.desktop.binds.iter().filter(|b| b.runnable() && words(&b.description) == want).collect();
        found.sort_by_key(|b| !b.custom);
        let first = *found.first()?;
        // Two shortcuts that read alike but differ aren't ours to pick between.
        found.iter().all(|b| b.description == first.description || b.custom != first.custom).then_some(first)
    }

    fn theme(&self, text: &str) -> Option<String> {
        static THEME: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:(?:set|change|switch)(?: the| my)? theme to (?P<a>.+)|(?:use|switch to|change to|set|apply)(?: the)? (?P<b>.+) theme)$").unwrap()
        });
        let c = THEME.captures(text)?;
        let name = c.name("a").or(c.name("b"))?.as_str().trim().trim_start_matches("the ").trim_end_matches(" theme").replace(' ', "-");
        self.themes.iter().find(|t| t.eq_ignore_ascii_case(&name)).cloned()
    }

    fn shortcut_question(&self, text: &str) -> Option<String> {
        static ASK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:what(?:'s| is| are)? (?:the |my )?(?:shortcut|keybinding|key ?bind|hotkey|key|keys)s? (?:for|to)|which keys?|how do i use the keyboard to) (?P<q>.+?)\??$").unwrap()
        });
        let query = words(&ASK.captures(text)?["q"]);
        let mut scored: Vec<(usize, usize, &Bind)> = self
            .desktop
            .binds
            .iter()
            .filter(|b| b.runnable())
            .filter_map(|b| {
                let have = words(&b.description);
                let hits = query.iter().filter(|w| have.contains(w)).count();
                (hits > 0 && hits * 2 >= query.len()).then_some((hits, have.len(), b))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        if scored.is_empty() {
            return Some("Nothing in your Hyprland config matches that.".into());
        }
        let best = scored[0].0;
        let lines: Vec<String> =
            scored.iter().take_while(|s| s.0 == best).take(5).map(|(_, _, b)| format!("{}   {}", b.chord(), b.description)).collect();
        Some(lines.join("\n"))
    }
}

/// How many letters have to change to turn one word into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let change = corner + usize::from(ca != *cb);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// Without the "again" of "open a new tab again", which changes nothing.
fn again(text: &str) -> String {
    static AGAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[ ,]+(?:again|once more|one more time|once again)[.!]?$").unwrap());
    AGAIN.replace(text, "").into_owned()
}

/// Whether they want the last request done once more.
pub fn wants_a_repeat(text: &str) -> bool {
    let text = tidy(text).to_lowercase();
    matches!(text.as_str(), "again" | "do it again" | "do that again" | "once more" | "one more time" | "repeat" | "repeat that" | "one more" | "same again" | "once again" | "try again")
}

/// How long to wait for the rest of a request that isn't finished yet. People
/// pause after "open" or "go to", and what follows makes no sense by itself.
pub fn unfinished(text: &str) -> Option<Duration> {
    let text = tidy(text).to_lowercase();
    let last = text.rsplit(' ').next()?;
    let open_ended = match last {
        "to" => true,
        "the" | "a" | "an" | "my" | "for" | "and" | "then" | "of" | "with" | "from" | "into" | "current" | "new" | "your" | "called" | "named" => true,
        "open" | "close" | "go" | "search" | "launch" | "create" | "make" | "switch" | "show" | "click" | "type" | "run" | "press" | "find" | "visit" | "reopen" | "write" | "send" => {
            text.split(' ').count() == 1 || matches!(text.as_str(), "click on" | "search on" | "look for")
        }
        "on" | "in" => matches!(text.as_str(), "click on" | "search on" | "search in" | "look in" | "go in" | "open in"),
        _ => false,
    };
    if open_ended {
        return Some(Duration::from_secs(4));
    }
    // "Go to google … slides."
    matches!(text.as_str(), "open google" | "go to google" | "open the google" | "launch google" | "scroll").then_some(Duration::from_millis(900))
}

/// Two tries at writing down the same words, as the model is told to expect them.
pub fn either(tries: &[String]) -> String {
    let plain = |t: &str| t.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "");
    match tries {
        [a, b] if plain(a) != plain(b) => format!("{a} / {b}"),
        [a, ..] => a.clone(),
        [] => String::new(),
    }
}

/// Whether what came after a pause belongs to what was said before it, even if
/// it could stand by itself: "open … new tab", "search for … open source".
pub fn continues(start: &str, rest: &str) -> bool {
    let rest = tidy(rest).to_lowercase();
    !["open", "close", "go", "search", "play", "pause", "scroll", "click", "press", "switch", "show", "run", "take", "create", "refresh", "reload", "reopen", "zoom"]
        .contains(&rest.split(' ').next().unwrap_or(""))
        || tidy(start).to_lowercase().ends_with("search for")
}

/// Whether there's enough in an unfinished request to act on after all.
pub fn says_enough(text: &str) -> bool {
    tidy(text).split(' ').filter(|w| !matches!(w.to_lowercase().as_str(), "the" | "a" | "an" | "my" | "to" | "for" | "and" | "then" | "new" | "current" | "on" | "in" | "your" | "go")).count() > 1
        || unfinished(text).is_some_and(|d| d < Duration::from_secs(1))
}

/// Trim filler from both ends but keep the user's own capitalisation.
fn tidy(text: &str) -> String {
    let text = text.trim().trim_end_matches(['.', '!', '?', ',']).trim();
    let text = POLITE.replace(text, "");
    POLITE_END.replace(&text, "").trim().to_string()
}

/// Whether they want a site in the browser rather than wherever it belongs,
/// and what's left of the request without that.
pub fn in_browser(text: &str) -> (&str, bool) {
    static BROWSER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(.+?),? (?:in|with|using) (?:the |my |a |a new )?(?:web |default )?(?:browser|tab|browser tab)$").unwrap());
    match BROWSER.captures(text) {
        Some(c) => (c.get(1).unwrap().as_str(), true),
        None => (text, false),
    }
}

fn visit(browser: bool, address: String) -> Do {
    if browser { Do::Tab(address) } else { Do::Url(address) }
}

/// What an address searches for, if it's a plain search on a site we know.
pub fn searched(address: &str) -> Option<String> {
    SITES.iter().filter(|(.., search)| !search.is_empty()).find_map(|(.., search)| crate::omarchy::apps::query(address, search))
}

fn strip_open(text: &str) -> Option<&str> {
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:open up|open|launch|start|go to|switch to|bring up|pull up|show me|focus(?: on)?|visit) (.+)$").unwrap());
    OPEN.captures(text).map(|c| c.get(1).unwrap().as_str().trim())
}

fn has_verb(text: &str) -> bool {
    static VERB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:open|click|play|send|write|type|copy|tell|show|find|read|download|buy|add|pick|choose|select|scroll|go|close|save)\b").unwrap()
    });
    VERB.is_match(text)
}

/// The words that carry meaning, sorted, with synonyms folded together.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .to_lowercase()
        .replace("fullscreen", "full screen")
        .replace("screen shot", "screenshot")
        .replace("files", "file manager")
        // Here it's what the menu is called, not what to do with it.
        .replace("toggle menu", "togglemenu")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter_map(|w| {
            Some(match w {
                "the" | "a" | "an" | "my" | "this" | "that" | "to" | "of" | "on" | "in" | "it" | "is" | "me" | "window" | "current" | "active"
                | "open" | "show" | "launch" | "start" | "run" | "go" | "bring" | "pull" | "take" | "make" | "toggle" | "turn" | "switch"
                | "please" | "do" | "s" => return None,
                "screen" | "computer" | "laptop" | "pc" | "machine" => "system",
                "windows" => "all",
                "one" => "1",
                "two" => "2",
                "three" => "3",
                "four" => "4",
                "five" => "5",
                "six" => "6",
                "seven" => "7",
                "eight" => "8",
                "nine" => "9",
                "ten" => "10",
                "wallpaper" => "background",
                "maximize" => "full",
                "louder" => "volume",
                w => w,
            }
            .to_string())
        })
        .collect();
    // Without saying which, it's the one with everything in it.
    if matches!(out.iter().map(String::as_str).collect::<Vec<_>>()[..], ["menu"] | ["main", "menu"]) {
        out = vec!["omarchy".into(), "menu".into()];
    }
    out.sort();
    out.dedup();
    out
}

fn scroll(text: &str) -> Option<Do> {
    let rest = text.strip_prefix("scroll ")?;
    let (horizontal, sign) = match rest.split(' ').next()? {
        "down" => (false, 1),
        "up" => (false, -1),
        "right" => (true, 1),
        "left" => (true, -1),
        "to" => {
            return match rest {
                "to the top" | "to top" => Some(Do::Key("Home".into())),
                "to the bottom" | "to bottom" | "to the end" => Some(Do::Key("End".into())),
                _ => None,
            };
        }
        _ => return None,
    };
    let amount = match rest.split_once(' ').map(|(_, r)| r) {
        None => 5,
        Some("a bit" | "a little" | "a little bit" | "slightly") => 2,
        Some("a lot" | "more" | "a page") => 12,
        Some(_) => return None,
    };
    Some(Do::Scroll { horizontal, notches: sign * amount })
}

fn press(text: &str) -> Option<Do> {
    let keys = text.strip_prefix("press ").or_else(|| text.strip_prefix("hit "))?;
    let keys = keys.trim_start_matches("the ").trim_end_matches(" key").replace(" plus ", "+");
    let parts: Vec<&str> = keys.split([' ', '+']).filter(|p| !p.is_empty()).collect();
    let (last, mods) = parts.split_last()?;
    let known = matches!(*last, "enter" | "return" | "escape" | "tab" | "space" | "backspace" | "delete" | "up" | "down" | "left" | "right" | "home" | "end")
        || last.chars().count() == 1
        || (last.starts_with('f') && last[1..].parse::<u8>().is_ok_and(|n| n <= 24));
    let mods_ok = mods.iter().all(|m| matches!(*m, "ctrl" | "control" | "alt" | "shift" | "super"));
    (known && mods_ok).then(|| Do::Key(parts.join("+")))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omarchy::config::{Action, parse_chord};

    fn reflex() -> Reflex {
        let bind = |chord: &str, description: &str, custom| {
            let (mods, key) = parse_chord(chord).unwrap();
            Bind { mods, key, description: description.into(), action: Action::Press, source: "x:1".into(), custom, release: false }
        };
        let app = |name: &str, id: &str| App { id: id.into(), name: name.into(), exec: id.into(), wm_class: String::new(), keywords: String::new(), terminal: false };
        Reflex::new(
            Arc::new(Desktop {
                binds: vec![
                    bind("SUPER + RETURN", "Terminal", false),
                    bind("SUPER + CTRL + L", "Lock system", false),
                    bind("SUPER + code:12", "Switch to workspace 3", false),
                    bind("SUPER + SHIFT + code:13", "Move window to workspace 4", false),
                    bind("SUPER + W", "Close window", false),
                    bind("CTRL + ALT + DELETE", "Close all windows", false),
                    bind("PRINT", "Screenshot", false),
                    bind("SUPER + F", "Full screen", false),
                    bind("SUPER + SHIFT + Y", "YouTube", false),
                    bind("SUPER + SHIFT + F", "File manager", false),
                    bind("XF86AudioPause", "Pause", false),
                    bind("SUPER + CTRL + O", "Toggle menu", false),
                    bind("SUPER + SPACE", "Omarchy menu", false),
                    bind("SUPER + ESCAPE", "System menu", false),
                ],
                ..Default::default()
            }),
            vec![app("Firefox", "firefox"), app("Text Editor", "org.gnome.TextEditor")],
            vec!["tokyo-night".into(), "nord".into()],
        )
    }

    fn named(plan: &Plan) -> Vec<String> {
        plan.steps
            .iter()
            .map(|s| match s {
                Do::Shortcut(b) => b.0.description.clone(),
                Do::App(a) => a.name.clone(),
                Do::Url(u) => u.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_menu_without_a_name_is_the_main_one() {
        let r = reflex();
        for (said, menu) in [
            ("open menu", "Omarchy menu"),
            ("Open the menu.", "Omarchy menu"),
            ("menu", "Omarchy menu"),
            ("show me the main menu", "Omarchy menu"),
            ("open omarchy menu", "Omarchy menu"),
            ("toggle the menu", "Omarchy menu"),
            ("toggle menu", "Toggle menu"),
            ("open the toggle menu", "Toggle menu"),
            ("open system menu", "System menu"),
        ] {
            assert_eq!(r.shortcut(&said.to_lowercase()).map(|b| b.description.as_str()), Some(menu), "{said}");
            assert!(matches!(&r.plan(said).steps[..], [Do::Shortcut(s)] if s.0.description == menu), "{said}");
        }
    }

    #[test]
    fn expects_the_names_that_sound_alike() {
        let r = reflex();
        let (names, likely) = r.names("Open Spotted Fly.");
        assert!(likely && names[0].eq_ignore_ascii_case("spotify"), "{names:?}");
        let mut once: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), names.len(), "an app and a site of one name count once");
        assert!(r.names("Auburn Stada.").1);
        assert!(!r.names("Stop.").1);
        assert!(!r.names("Close the popup.").1);
        assert!(!r.names("Open the photo of the steam train.").1);
    }

    #[test]
    fn open_means_something_installed() {
        let app = |name: &str, exec: &str| App { id: name.into(), name: name.into(), exec: exec.into(), wm_class: String::new(), keywords: String::new(), terminal: false };
        let site = |name: &str, address: &str| app(name, &format!("omarchy-launch-webapp \"{address}\""));
        let apps = vec![
            site("Apple TV", "https://tv.apple.com/gb"),
            site("Google Keep", "https://keep.google.com"),
            site("Google Maps", "https://maps.google.com"),
            site("Youtube Music", "https://music.youtube.com"),
            app("Space Rally 2.0", "rally"),
            app("Handsfree", "handsfree"),
            app("Print Settings", "print"),
            app("Document Viewer", "papers"),
        ];
        let r = Reflex::new(Arc::new(Desktop::default()), apps, vec![]);
        let opens = |heard: &str| match r.plan(&r.understand(heard)) {
            Plan { steps, rest: None } => named(&Plan { steps, rest: None }).join(", "),
            _ => String::new(),
        };
        for (heard, name) in [
            ("Open Apple TV.", "Apple TV"),
            ("open apple", "Apple TV"),
            ("Open Apple Devi.", "Apple TV"),
            ("open keep", "Google Keep"),
            ("go to maps", "Google Maps"),
            ("open music", "Youtube Music"),
            ("open space rally", "Space Rally 2.0"),
            ("Open Hans fee.", "Handsfree"),
        ] {
            assert_eq!(opens(heard), name, "{heard}");
        }
        for heard in ["open settings", "open the second link", "open viewer", "open the new report", "open my letters", "open google flights in the browser"] {
            assert!(!["Apple TV", "Print Settings", "Document Viewer", "Handsfree", "Google Maps", "Google Keep"].contains(&opens(heard).as_str()), "{heard}: {}", opens(heard));
        }
        assert!(r.teachable("open apple tv") && !r.teachable("open https://google.com/search?q=x") && !r.teachable("press enter") && !r.teachable("open the second link"));
    }

    /// `FIRST=a.tsv THEN=b.tsv cargo test -- --ignored learning_helps --nocapture`: each voice
    /// says again what wasn't understood in the first file; does that help with the second?
    /// Lines are ".../VOICE-…<TAB>said<TAB>heard…".
    #[test]
    #[ignore]
    fn learning_helps() {
        let reflex = Reflex::new(crate::omarchy::config::read().unwrap().into(), crate::omarchy::apps::installed(), crate::omarchy::apps::themes());
        let read = |key: &str| -> Vec<[String; 3]> {
            std::fs::read_to_string(std::env::var(key).unwrap()).unwrap().lines().filter_map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                Some([c[0].rsplit('/').next()?.split('-').next()?.into(), c.get(1)?.to_string(), c.get(2)?.to_string()])
            }).collect()
        };
        let (first, then) = (read("FIRST"), read("THEN"));
        let score = |voice: &str| {
            let (mut right, mut wrong) = (0, 0);
            for [_, said, heard] in then.iter().filter(|l| l[0] == voice) {
                let got = reflex.plan(&reflex.understand(heard));
                let ok = got.rest.is_none() && got == reflex.plan(said);
                right += ok as usize;
                wrong += (got.rest.is_none() && !ok && !heard.is_empty()) as usize;
            }
            // Ordinary sentences that would be taken for one.
            let fooled = std::fs::read_to_string(std::env::var("ORDINARY").unwrap()).unwrap().lines().filter(|l| learn::recall(l).is_some()).count();
            (right, wrong, fooled)
        };
        let mut voices: Vec<&String> = first.iter().map(|l| &l[0]).collect();
        voices.sort();
        voices.dedup();
        for voice in voices {
            learn::load(false);
            let before = score(voice);
            for [_, said, heard] in first.iter().filter(|l| l[0] == *voice) {
                if reflex.plan(&reflex.understand(heard)).rest.is_some() && reflex.teachable(said) && crate::sounds::apart(heard, said) < 0.55 {
                    learn::teach(heard, said);
                }
            }
            println!("{voice}: {} lessons, (right, wrong, fooled) {before:?} -> {:?}", learn::count(), score(voice));
        }
        learn::load(false);
    }

    /// `HEARD=a.tsv[:b.tsv] cargo test -- --ignored heard_by_several --nocapture`, lines of
    /// "file<TAB>said<TAB>heard…": what each speech model's words come to, and all of them in order.
    #[test]
    #[ignore]
    fn heard_by_several() {
        let reflex = Reflex::new(crate::omarchy::config::read().unwrap().into(), crate::omarchy::apps::installed(), crate::omarchy::apps::themes());
        let files = std::env::var("HEARD").unwrap();
        let read = |f: &str| -> Vec<(String, String)> {
            std::fs::read_to_string(f).unwrap().lines().filter_map(|l| { let mut c = l.split('\t').skip(1); Some((c.next()?.into(), c.next()?.into())) }).collect()
        };
        let all: Vec<_> = files.split(':').map(read).collect();
        let plain = |t: &str| t.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "");
        let judge = |said: &str, heard: &str| -> (bool, bool) {
            let meant = reflex.understand(heard);
            let (a, b) = (reflex.plan(&meant), reflex.plan(said));
            let known = a.rest.is_none() && !heard.is_empty();
            (known, plain(&meant) == plain(said) || a == b && known)
        };
        let n = all[0].len();
        for (k, f) in files.split(':').enumerate() {
            let (mut right, mut wrong) = (0, 0);
            for (said, heard) in &all[k] { let (known, ok) = judge(said, heard); right += ok as usize; wrong += (known && !ok) as usize; if known && !ok { println!("  {said} | {heard} | {}", reflex.understand(heard)); } }
            println!("{f}: {right}/{n} right, {wrong} wrong");
        }
        let (mut right, mut wrong, mut asked) = (0, 0, 0);
        for i in 0..n {
            let said = &all[0][i].0;
            let mut got = judge(said, &all[0][i].1);
            for m in &all[1..] { if !got.0 { asked += 1; got = judge(said, &m[i].1); } }
            if got.1 { right += 1 } else if got.0 { wrong += 1 }
        }
        println!("in order: {right}/{n} right, {wrong} wrong, {asked} second opinions");
    }

    #[test]
    fn natural_wording_reaches_the_users_shortcuts() {
        let r = reflex();
        for (said, want) in [
            ("open the terminal", "Terminal"),
            ("Can you lock my screen please", "Lock system"),
            ("go to workspace three", "Switch to workspace 3"),
            ("move this to workspace 4", "Move window to workspace 4"),
            ("close this window", "Close window"),
            ("close all windows", "Close all windows"),
            ("take a screenshot", "Screenshot"),
            ("make this fullscreen", "Full screen"),
            ("show my files", "File manager"),
            ("open youtube", "YouTube"),
            ("open firefox", "Firefox"),
            ("open firefo", "Firefox"),
            ("open text editer", "Text Editor"),
        ] {
            let plan = r.plan(said);
            assert_eq!((named(&plan), plan.rest), (vec![want.to_string()], None), "{said}");
        }
    }

    #[test]
    fn searches_go_straight_to_results() {
        let r = reflex();
        assert_eq!(named(&r.plan("open youtube and search for rust tutorials")), ["https://www.youtube.com/results?search_query=rust+tutorials"]);
        assert_eq!(named(&r.plan("search for cats & dogs")), ["https://www.google.com/search?q=cats+%26+dogs"]);
        assert_eq!(named(&r.plan("search github for hyprland plugins")), ["https://github.com/search?q=hyprland+plugins"]);
        assert_eq!(named(&r.plan("go to news.ycombinator.com")), ["https://news.ycombinator.com"]);
        assert_eq!(named(&r.plan("search for lofi on youtube music")), ["https://music.youtube.com/search?q=lofi"]);
        assert_eq!(searched("https://www.youtube.com/results?search_query=rust+tutorials").as_deref(), Some("rust tutorials"));
    }

    #[test]
    fn the_browser_only_when_asked_for() {
        let r = reflex();
        let results = "https://www.youtube.com/results?search_query=rust";
        for (said, want) in [
            ("search youtube for rust", Do::Url(results.into())),
            ("search for rust in youtube", Do::Url(results.into())),
            ("search youtube for rust in the browser", Do::Tab(results.into())),
            ("search for rust on youtube in my browser", Do::Tab(results.into())),
            ("open youtube in the browser", Do::Tab("https://www.youtube.com".into())),
            ("open youtube.com in a new tab", Do::Tab("https://youtube.com".into())),
        ] {
            assert_eq!(r.plan(said).steps, [want], "{said}");
        }
    }

    #[test]
    fn only_types_word_for_word_when_no_place_is_named() {
        let r = reflex();
        for (said, want) in [("type hello there Sam", "hello there Sam"), ("type \"put it in the box\"", "put it in the box")] {
            assert_eq!(r.plan(said).steps, [Do::Type(want.into())], "{said}");
        }
        for said in ["type hunter2 into the password field", "type hello in the search box", "type my name here", "type 42 as the amount"] {
            let plan = r.plan(said);
            assert_eq!((plan.steps.len(), plan.rest.is_some()), (0, true), "{said}");
        }
    }

    #[test]
    fn does_the_known_part_and_hands_over_the_rest() {
        let r = reflex();
        let plan = r.plan("open firefox and find the cheapest flight to Oslo");
        assert_eq!(named(&plan), ["Firefox"]);
        assert_eq!(plan.rest.as_deref(), Some("find the cheapest flight to Oslo"));
        let plan = r.plan("search for flights and open the first result");
        assert_eq!((plan.steps.len(), plan.rest.is_some()), (0, true));
        let plan = r.plan("go to workspace 3 then open the terminal");
        assert_eq!(named(&plan), ["Switch to workspace 3", "Terminal"]);
        assert_eq!(plan.rest, None);
    }

    #[test]
    fn tabs_and_pages() {
        let r = reflex();
        for (said, want) in [
            ("open new tab", "New tab"),
            ("Open a new tab again.", "New tab"),
            ("close current tab", "Close tab"),
            ("close this tab", "Close tab"),
            ("please close the tab", "Close tab"),
            ("reopen the closed tab", "Reopen closed tab"),
            ("go to the next tab", "Next tab"),
            ("switch to the previous tab", "Previous tab"),
            ("go back", "Back"),
            ("refresh the page", "Reload"),
            ("pause the video", "Pause"),
        ] {
            let plan = r.plan(said);
            assert_eq!((plan.steps.iter().map(Do::label).collect::<Vec<_>>(), plan.rest), (vec![want.to_string()], None), "{said}");
        }
        assert_eq!(named(&r.plan("go to google slides")), ["https://docs.google.com/presentation"]);
        assert_eq!(named(&r.plan("open sheets")), ["https://docs.google.com/spreadsheets"]);
        let both = r.plan("open a new tab and go to google slides");
        assert_eq!((both.steps.len(), both.rest), (2, None));
        assert_eq!(r.plan("close this window").steps.len(), 1);
        assert!(matches!(&r.plan("close this window").steps[0], Do::Shortcut(_)), "that isn't a tab");
    }

    #[test]
    fn makes_sense_of_what_was_misheard() {
        let r = reflex();
        for (heard, meant) in [
            ("Open you tab.", "open new tab"),
            ("open your tab again", "open new tab"),
            ("Close the stab.", "close current tab"),
            ("refresh the beach", "refresh"),
            ("good to google slides", "open google slides"),
            ("Oban YouTube", "open youtube"),
            ("open a new tab and good to google slides", "open a new tab and open google slides"),
            // Already clear, or nothing known.
            ("Open a new tab.", "Open a new tab"),
            ("close the third tab", "close the third tab"),
            ("go to the next page", "go to the next page"),
            ("find the cheapest flight to rome", "find the cheapest flight to rome"),
            ("open the second link", "open the second link"),
            ("play the first video", "play the first video"),
            ("Paws.", "pause"),
            ("Open you too.", "open youtube"),
            ("Open you do", "open youtube"),
            ("Oben you do.", "open youtube"),
            ("Bag", "go back"),
        ] {
            assert_eq!(r.understand(heard), meant, "{heard}");
        }
    }

    #[test]
    fn waits_for_the_rest_of_a_sentence() {
        for said in ["open", "Go to.", "go to the", "close the", "open a new", "search for", "open new tab and", "click on", "open google"] {
            assert!(unfinished(said).is_some(), "{said}");
        }
        for said in ["open new tab", "go back", "close this", "stop", "turn it on", "yes", "play", "log in", "open youtube", "what's new in the news"] {
            assert!(unfinished(said).is_none(), "{said}");
        }
        assert!(says_enough("open new tab and") && says_enough("go to google") && !says_enough("open the") && !says_enough("go to"));
    }

    #[test]
    fn tells_a_new_request_from_a_remark() {
        let r = reflex();
        for said in ["close current tab", "go to google slides", "open a new tab again", "new tab", "please search for shoes"] {
            assert!(r.is_request(said), "{said}");
        }
        for said in ["the second one", "for tomorrow morning", "no the blue one", "in the other folder"] {
            assert!(!r.is_request(said), "{said}");
        }
        assert!(wants_a_repeat("Do that again.") && wants_a_repeat("once more") && !wants_a_repeat("open it again"));
    }

    #[test]
    fn unknown_requests_are_left_whole() {
        let r = reflex();
        for said in ["reply to Sam that I'm running late", "make this window half as wide", "what does this error mean", "open foxfire", "close the third tab"] {
            let plan = r.plan(said);
            assert!(plan.steps.is_empty(), "{said}: {plan:?}");
            assert_eq!(plan.rest.as_deref(), Some(said));
        }
    }

    #[test]
    fn starts_before_the_sentence_ends() {
        let r = reflex();
        assert!(r.early("open fire").is_none());
        assert!(r.early("open firefox").is_none());
        let (step, used) = r.early("open firefox and find").unwrap();
        assert!(matches!(step, Do::App(_)));
        assert_eq!(&"open firefox and find"[used..], "find");
        assert!(r.early("open youtube and").is_none(), "may become a search");
    }

    #[test]
    fn answers_shortcut_questions_from_the_config() {
        let r = reflex();
        assert_eq!(r.plan("what's the shortcut to lock the screen?").steps, [Do::Reply("SUPER + CTRL + L   Lock system".into())]);
    }

    #[test]
    fn themes_scrolling_and_keys() {
        let r = reflex();
        assert_eq!(r.plan("switch to the Tokyo Night theme").steps, [Do::Theme("tokyo-night".into())]);
        assert_eq!(r.plan("scroll down a bit").steps, [Do::Scroll { horizontal: false, notches: 2 }]);
        assert_eq!(r.plan("press ctrl shift t").steps, [Do::Key("ctrl+shift+t".into())]);
        assert_eq!(r.plan("stop!").steps, [Do::Stop]);
    }
}
