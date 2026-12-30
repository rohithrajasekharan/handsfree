//! Decides, outside the model, which actions need the user's say-so. The model
//! reads whatever is on screen, so nothing it says can switch this off.
//!
//! Looking and moving around needs no asking. What is known to change something
//! does, and so does whatever can't be told: a control without a name, a button
//! with an unfamiliar one, a key in an app that doesn't say what has the keyboard.
//! That something is a link, a menu or an item in a list says nothing about what a
//! click on it does. So links are gone to by their address, without a click, and the
//! others ask, except on a few sites known by the address the browser gives.
//!
//! A yes is for one [`Action`]: the operation, what it lands on and what goes with
//! it. It's compared again right before acting, and used once.

use crate::{
    a11y::Node,
    dsl::Cmd,
    hands::Button,
    hypr::Window,
    omarchy::{apps, config::{self, Bind}},
    prompt::Holds,
    readonly::is_read_only,
};
use regex::Regex;
use std::sync::LazyLock;

/// One action, exactly as it would be carried out.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    cmd: Cmd,
    /// The window it goes to: its address, app and title.
    address: String,
    class: String,
    title: String,
    /// What it lands on, or what has the focus or is selected for a key.
    on: Vec<Spot>,
    /// Text typed into this window since the last Enter.
    typed: String,
    /// Whether that is all there can be where it was typed.
    sure: bool,
    /// What the shortcut is and does, and whether that's clear.
    shortcut: Option<(String, String, bool)>,
    /// What has the keyboard in a terminal.
    holds: Holds,
    /// In a browser, the addresses of the pages that what it lands on is in, from the
    /// inside out. Empty for the browser's own controls, `None` if that isn't known.
    pages: Option<Vec<String>>,
    /// Something else is in the same place, and a click may land on that.
    covered: bool,
    /// The user wants to go by what things are called, in any app.
    labels: bool,
    /// The user named this very action, with no model in between.
    theirs: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Spot {
    Control { id: String, kind: &'static str, name: String, field: Field, to: Option<String> },
    /// Somewhere the app names nothing, and where its window was.
    Bare { at: (i32, i32), window: (i32, i32) },
}

/// What has to be looked up in the app before it's clear what an action does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Needs {
    /// What a terminal passes the keyboard on to.
    Program,
    /// The control a key goes to, or what's written in it.
    Focus,
    /// What's selected.
    Selection,
}

/// Whether it's something to write in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    No,
    /// Enter does something with it.
    Line,
    /// Enter usually starts a new line.
    Text,
}

impl From<&Node> for Spot {
    fn from(n: &Node) -> Self {
        let field = match () {
            _ if !n.is_editable() => Field::No,
            _ if n.has_lines() => Field::Text,
            _ => Field::Line,
        };
        // A link without an address does something instead, like a button.
        let kind = if n.kind == "link" && n.address.is_none() { "button" } else { n.kind };
        Spot::Control { id: n.id.clone(), kind, name: n.name.clone(), field, to: n.address.clone() }
    }
}

/// What an action comes to, as far as can be told from outside the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// It shows something, moves around, or writes in a field without sending it.
    Looks,
    /// It's known for changing something that counts.
    Acts,
    /// It may change something. There's no telling.
    Unclear,
}

static BUTTONS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(?:send|delete|remove|erase|discard|empty\ trash|move\ to\ trash|buy|purchase|pay|order|checkout|subscribe|unsubscribe|submit|post|publish|tweet|repost|reply\ all|transfer|withdraw|donate|book\ now|reserve|sign\ out|log\ out|uninstall|install|format|factory\ reset|reset|overwrite|replace|authorize|allow|grant|merge|deploy|share|invite|block|report|deactivate|revoke)\b",
    )
    .unwrap()
});
static CHAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)whatsapp|signal|telegram|discord|slack|messenger|messages|gmail|\bmail\b|\binbox\b|outlook|thunderbird|\bteams\b|element|matrix|mattermost|zulip|twitter|/ x$|instagram|linkedin|\bhey\b|proton").unwrap()
});
/// Buttons that in a call are for the microphone or the camera.
static MEDIA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)mute|camera|\bmic|^\W*(?:video|audio)\W*$").unwrap());
/// What a link, a list item or a menu can be called that does more than show something.
static ACTIONS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^\W*(?:accept|activate|add|agree|allow|apply|approve|archive|cancel|clear|confirm|connect|decline|deny|disable|disconnect|dislike|download|enable|end|follow|join|leave|like|mark|mute|ok|okay|pause|pin|proceed|renew|restart|restore|revert|run|save|set|start|stop|switch|turn|unfollow|unlock|unmute|unpin|update|upgrade|upload|verify|vote|yes)\b",
    )
    .unwrap()
});
static TERMINAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:foot|footclient|alacritty|kitty|.*ghostty|.*wezterm|.*console|konsole|xterm|herdr.*|org\.omarchy\..*|tui.*)$").unwrap());
static FILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)folio|nautilus|thunar|dolphin|nemo|pcmanfm|file.?manager|^files$").unwrap());
static SHORTCUTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)close all|shut ?down|power ?off|restart|reboot|log ?out|suspend|hibernate|\bclear\b|\bdelete\b|\bremove\b|\breset\b").unwrap()
});

static BIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:trash|bin|wastebasket)\b").unwrap());
/// Terminals and shells know these as moving around or editing the line.
static LINE_KEYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:shift\+)?[^+]|space|backspace|delete|tab|escape|esc|(?:ctrl\+|alt\+)?(?:up|down|left|right|home|end)|ctrl\+[aeuklwrgc])$").unwrap());
/// Keys that show another part or place, or nothing at all, whatever the app.
static MOVES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:shift\+|ctrl\+)*(?:up|down|left|right|page_?up|page_?down|home|end|tab)|alt\+(?:left|right|(?:shift\+)?tab)|escape|esc|f1|f3|f5|f6|f11|ctrl\+(?:f|c|a|plus|minus|equal|0)|xf86audio(?:raisevolume|lowervolume|mute|play|pause|next|prev)|xf86monbrightness(?:up|down))$").unwrap()
});
/// The same in anything that shows web pages.
static BROWSES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:ctrl\+(?:[ltnwrgk1-9]|shift\+[tnr])|alt\+[1-9])$").unwrap());
/// Moving around and copying within one.
static STAYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:shift\+|ctrl\+)*(?:up|down|left|right|home|end)|ctrl\+[ac])$").unwrap());
/// Editing in a field, where it shows and can be undone.
static EDITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:shift\+)?[^+]|space|(?:shift\+|ctrl\+)*(?:backspace|delete)|ctrl\+[vxzybiu]|ctrl\+shift\+[vz])$").unwrap());
/// Apps and sites to watch or listen to. A site goes by the address the browser
/// gives, never by its title, which any page can choose.
static PLAYERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:mpv|vlc|spotify|(?:.*\.)?omaview)$").unwrap());
const PLAYER_SITES: &[&str] =
    &["www.youtube.com", "m.youtube.com", "music.youtube.com", "www.netflix.com", "www.twitch.tv", "vimeo.com", "www.primevideo.com", "www.disneyplus.com", "tv.apple.com", "open.spotify.com"];
/// Sites whose search field does what it says.
const SEARCH_SITES: &[&str] = &["www.google.com", "duckduckgo.com", "www.bing.com", "search.brave.com"];
/// The browser's own buttons, outside any page. They do what a key does too, and those
/// need no asking either.
const BROWSER_BUTTONS: &[&str] = &["back", "forward", "reload", "new tab", "close", "close tab", "tab search", "search tabs"];
/// Addresses that do something just by being opened.
static CHANGES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[/?&=](?:(?:log|sign)[-_]?(?:out|off)|(?:un)?subscribe|delete|remove|confirm|verify|activate|deactivate|accept|approve|decline|reject|cancel|revoke|checkout|purchase|buy|pay|transfer|reset|disable|enable|vote|follow|unfollow|join|leave)(?:$|[/?&=#.])").unwrap()
});
static PLAYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:space|[kjlfmct0-9]|shift\+[np]|comma|period)$").unwrap());
/// Fields that only look something up, in some of the languages Omarchy speaks.
static SEARCHES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:url|location)$|\b(?:search|find|filter|address bar|(?:web|enter) address|look up|suche?n?|buscar?|pesquis\w+|recherche\w*|cerca|zoek\w*|sök\w*|søg\w*|søk\w*|haku|szukaj|hledat|căutare|ara)\b|поиск|пошук|搜索|搜尋|検索|검색|खोज|தேடு|തിരയു|αναζήτηση|بحث|חיפוש").unwrap()
});
/// Where Enter is only a new line.
static EDITORS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)omawrite|\bplain\b|gedit|text ?editor|\bkate\b|kwrite|mousepad|libreoffice|soffice|obsidian|typora|\bcode\b|codium|\bzed\b|sublime").unwrap()
});
/// Parts of an editor where Enter runs or sends what's written.
static CONSOLES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:terminal|console|shell|repl|commands?|prompt|chat|message|input)\b").unwrap());
/// Shortcuts that put or take something where there's no telling what it does.
static HANDLES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:paste|cut|\w*recording|microphone|share|eject|disable|laptop display)\b").unwrap());
/// Fields that look something up to do it.
static COMMANDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:commands?|actions?)\b").unwrap());
/// Chats and mail put the number of unread messages in front, which changes nothing.
static UNREAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\(\d+\+?\)\s*").unwrap());

impl Action {
    pub fn new(cmd: &Cmd, window: Option<&Window>, on: Vec<Spot>) -> Self {
        // A command or an address goes to no window, so it's the same whatever is in front.
        let window = window.filter(|_| !matches!(cmd, Cmd::Shell(_) | Cmd::Open(_)));
        let (address, class, title) = window.map_or_else(Default::default, |w| {
            let title = w.title.split_whitespace().collect::<Vec<_>>().join(" ");
            // Terminals change their title all the time, and it isn't what a command goes to.
            // A shortcut is for the window in front, whatever that shows.
            let title = if is_terminal(&w.class) || matches!(cmd, Cmd::Shortcut(_)) { String::new() } else { UNREAD.replace(&title, "").into_owned() };
            (w.address.clone(), w.class.clone(), title)
        });
        Self { cmd: cmd.clone(), address, class, title, on, typed: String::new(), sure: true, shortcut: None, holds: Holds::Unknown, pages: None, covered: false, labels: false, theirs: false }
    }

    pub fn after(self, typed: &str, sure: bool) -> Self {
        Self { typed: typed.into(), sure, ..self }
    }

    pub fn running(self, bind: &Bind) -> Self {
        // Omarchy's own do what they're called. Of the user's, only opening something is sure to.
        let clear = !HANDLES.is_match(&bind.description) && (!bind.custom || matches!(&bind.action, config::Action::Exec(c) if opens(c)));
        Self { shortcut: Some((bind.description.clone(), format!("{} {:?}", bind.chord(), bind.action), clear)), ..self }
    }

    pub fn held_by(self, holds: Holds) -> Self {
        Self { holds, ..self }
    }

    pub fn within(self, pages: Option<Vec<String>>) -> Self {
        Self { pages, ..self }
    }

    pub fn covered(self) -> Self {
        Self { covered: true, ..self }
    }

    pub fn trusting_labels(self, labels: bool) -> Self {
        Self { labels, ..self }
    }

    /// Whether this would really click on something, without asking.
    pub fn clicks_unasked(&self) -> bool {
        matches!(self.cmd, Cmd::Click { .. }) && self.follows().is_none() && self.effect() == Effect::Looks
    }

    /// Whether knowing the page could show that this is harmless, or a better way to do it.
    pub fn depends_on_the_page(&self) -> bool {
        let link = matches!(self.on.first(), Some(Spot::Control { kind: "link", .. }));
        !self.theirs && self.pages.is_none() && self.is_web() && !matches!(self.on.first(), Some(Spot::Bare { .. })) && (link || self.effect() == Effect::Unclear)
    }

    /// The address to go to instead of clicking a link, since what a click does is up
    /// to the page's script. Going there is no more than opening an address.
    pub fn follows(&self) -> Option<&str> {
        let Cmd::Click { button: Button::Left | Button::Middle, count: 0 | 1, .. } = &self.cmd else { return None };
        let Some(Spot::Control { kind: "link", name, to: Some(to), .. }) = self.on.first() else { return None };
        let page = self.pages.as_ref()?.last()?;
        // A web app has no address bar. What isn't on its site opens in the browser anyway.
        let can = apps::is_browser(&self.class) || self.is_web() && host(to) != host(page);
        // On these the click itself is known to go there.
        let clicked = self.plays() && is_player(to);
        let odd = to.len() > 1000 || to.contains(|c: char| c.is_whitespace() || c.is_control()) || is_near(host(to)) && host(to) != host(page);
        (can && !odd && !clicked && !self.theirs && !name.is_empty() && !does(name) && !BUTTONS.is_match(name) && !changes(to)).then_some(to)
    }

    pub fn depends_on(&self) -> Option<Needs> {
        match &self.cmd {
            Cmd::Key(_) | Cmd::Type(_) if is_terminal(&self.class) => Some(Needs::Program),
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => Some(Needs::Selection),
            Cmd::Key(_) | Cmd::Type(_) => Some(Needs::Focus),
            // A button in a chat sends what's written in the field that has the focus.
            Cmd::Click { .. } if self.is_chat() && self.effect() == Effect::Acts => Some(Needs::Focus),
            _ => None,
        }
    }

    /// Whether it may send off what's written somewhere.
    pub fn sends(&self) -> bool {
        self.enters() || matches!(self.cmd, Cmd::Click { .. })
    }

    /// Whether what has the keyboard is still to be found out. Right after a click or
    /// a command it can take a moment to get where it's going.
    pub fn is_settling(&self) -> bool {
        match &self.cmd {
            _ if self.theirs => false,
            Cmd::Key(_) | Cmd::Type(_) if is_terminal(&self.class) => self.holds != Holds::Shell && self.effect() != Effect::Looks,
            Cmd::Key(_) => self.on.is_empty() && self.effect() == Effect::Unclear,
            Cmd::Type(_) => !matches!(self.on.first(), Some(Spot::Control { field: Field::Line | Field::Text, .. })),
            _ => false,
        }
    }

    /// The control that has the keyboard, if that was looked up.
    pub fn focus(&self) -> Option<&str> {
        match (&self.cmd, self.on.first()) {
            (Cmd::Key(_) | Cmd::Type(_), Some(Spot::Control { id, .. })) => Some(id),
            _ => None,
        }
    }

    /// Whether the keyboard is sure to stay where it is after this.
    pub fn keeps_the_keyboard(&self) -> bool {
        let field = matches!(self.on.first(), Some(Spot::Control { field: Field::Line | Field::Text, .. }));
        match &self.cmd {
            Cmd::Type(_) | Cmd::Key(_) if self.enters() => false,
            Cmd::Type(text) if is_terminal(&self.class) => !text.contains('\t'),
            Cmd::Type(text) => field && !text.contains('\t'),
            Cmd::Key(key) if is_terminal(&self.class) => LINE_KEYS.is_match(&tidy(key)),
            Cmd::Key(key) => field && (EDITS.is_match(&tidy(key)) || STAYS.is_match(&tidy(key))),
            Cmd::Click { .. } | Cmd::Drag(..) | Cmd::Open(_) | Cmd::Shortcut(_) | Cmd::Shell(_) | Cmd::Focus(_) => false,
            _ => true,
        }
    }

    pub fn by_the_user(self) -> Self {
        Self { theirs: true, ..self }
    }

    /// Whether this may go ahead: it needs no asking, or it is what was agreed to.
    /// `asked` is what the user last said yes to for this step, and `must` that the
    /// model wants them asked.
    pub fn allowed(&self, asked: Option<&Action>, must: bool) -> bool {
        match asked {
            Some(agreed) => agreed == self,
            None => !must && !self.needs_asking(),
        }
    }

    /// Someone who names an action themselves needn't be asked what they can't tell
    /// us, only about what counts. The model has to have them asked about both.
    pub fn needs_asking(&self) -> bool {
        match self.effect() {
            Effect::Looks => false,
            Effect::Acts => true,
            Effect::Unclear => !self.theirs,
        }
    }

    pub fn effect(&self) -> Effect {
        use Effect::*;
        let focus = self.on.first();
        let field = match focus {
            Some(Spot::Control { field, .. }) => *field,
            _ => Field::No,
        };
        match &self.cmd {
            Cmd::Shell(command) if is_read_only(command) => Looks,
            Cmd::Shell(_) => Acts,
            Cmd::Shortcut(name) => match &self.shortcut {
                Some((description, ..)) if risky_shortcut(description) => Acts,
                None if risky_shortcut(name) => Acts,
                Some((_, _, true)) => Looks,
                _ => Unclear,
            },
            Cmd::Open(what) if starts(what) || what.contains("://") && changes(what) => Unclear,
            // Keys nobody has on a keyboard, for whatever they do.
            Cmd::Type(text) if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) => Unclear,
            Cmd::Click { .. } if self.follows().is_some() => Looks,
            Cmd::Click { button, count, .. } => match self.pressing(focus, *button) {
                // The second one may go to what the first brought up.
                Looks if self.covered || *count > 1 && field == Field::No => Unclear,
                effect => effect,
            },
            Cmd::Drag(..) => match self.on.get(1) {
                Some(Spot::Control { name, .. }) if BIN.is_match(name) => Acts,
                _ => Unclear,
            },
            Cmd::Key(_) | Cmd::Type(_) if is_terminal(&self.class) => self.in_terminal(),
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => Acts,
            Cmd::Key(_) | Cmd::Type(_) if self.enters() => self.entering(focus, field),
            // A tab moves on to who knows what.
            Cmd::Type(text) if field != Field::No && (!text.contains('\t') || self.is_editor()) => Looks,
            Cmd::Type(_) => Unclear,
            Cmd::Key(key) => {
                let key = tidy(key);
                // Moving around in one of these picks another value.
                let picks = matches!(focus, Some(Spot::Control { kind: "slider" | "spinner" | "dial" | "radio" | "combobox", field: Field::No, .. }));
                match () {
                    _ if field != Field::No && EDITS.is_match(&key) => Looks,
                    _ if MOVES.is_match(&key) && !picks => Looks,
                    _ if self.is_web() && BROWSES.is_match(&key) => Looks,
                    // Space presses the button that has the focus.
                    _ if key == "space" && (focus.is_some() || self.is_web()) => self.pressing(focus, Button::Left),
                    _ if field == Field::No && PLAYS.is_match(&key) && self.plays() => Looks,
                    _ => Unclear,
                }
            }
            _ => Looks,
        }
    }

    fn in_terminal(&self) -> Effect {
        let shell = self.holds == Holds::Shell;
        match &self.cmd {
            _ if self.enters() => {
                let line = self.line();
                // One Enter, at the end: what follows an earlier one goes to whatever that started.
                let one = line.strip_suffix('\n').filter(|l| !l.contains('\n'));
                if shell && self.sure && one.is_some_and(is_read_only) { Effect::Looks } else { Effect::Acts }
            }
            Cmd::Type(_) if shell => Effect::Looks,
            Cmd::Key(key) if window_key(key) || ["page_up", "page_down"].contains(&tidy(key).as_str()) || shell && LINE_KEYS.is_match(&tidy(key)) => Effect::Looks,
            _ => Effect::Unclear,
        }
    }

    /// What clicking a control does, or pressing it with a key.
    fn pressing(&self, spot: Option<&Spot>, button: Button) -> Effect {
        let Some(Spot::Control { kind, name, field, to, .. }) = spot else { return Effect::Unclear };
        match *kind {
            // A middle click pastes there.
            _ if *field != Field::No => if button == Button::Middle { Effect::Unclear } else { Effect::Looks },
            // A song or a film can be called anything, but these sites' links only go there.
            "link" if self.plays() && !name.is_empty() && to.as_ref().is_some_and(|to| is_player(to) && !changes(to)) => Effect::Looks,
            _ if BUTTONS.is_match(name) => Effect::Acts,
            _ if name.is_empty() || button == Button::Middle => Effect::Unclear,
            // The row of tabs is the browser's own. One in a page is whatever that makes of it.
            "tab" if apps::is_browser(&self.class) && self.is_the_browser() => Effect::Looks,
            "tab" | "slider" if self.plays() && !does(name) => Effect::Looks,
            "button" if self.is_the_browser() && BROWSER_BUTTONS.contains(&name.trim().to_lowercase().as_str()) => Effect::Looks,
            "button" | "toggle" if self.plays() && only_shows(name, true) => Effect::Looks,
            // Anywhere else, what something is called is up to the app or page, and so is
            // what it does. The user can choose to go by that all the same.
            _ if !self.labels => Effect::Unclear,
            // That may be someone's microphone or camera.
            "button" | "toggle" if MEDIA.is_match(name) => Effect::Unclear,
            "button" | "toggle" | "menuitem" if only_shows(name, false) => Effect::Looks,
            "link" if does(name) || to.as_ref().is_none_or(|to| changes(to) || is_near(host(to))) => Effect::Unclear,
            "link" => Effect::Looks,
            "heading" | "tab" | "combobox" | "menu" | "listitem" | "treeitem" | "cell" if !does(name) => Effect::Looks,
            _ => Effect::Unclear,
        }
    }

    /// What Enter does outside a terminal.
    fn entering(&self, focus: Option<&Spot>, field: Field) -> Effect {
        let name = match focus {
            Some(Spot::Control { name, .. }) => name.as_str(),
            _ => "",
        };
        let text = if let Cmd::Type(text) = &self.cmd { text } else { "\n" };
        // What comes after an Enter goes to whatever that brought up.
        let one = text.find(['\n', '\t']) == Some(text.len() - 1);
        match field {
            Field::No if focus.is_some() && matches!(self.cmd, Cmd::Key(_)) => self.pressing(focus, Button::Left),
            Field::Line | Field::Text if one && self.searches(name) => Effect::Looks,
            _ if self.is_chat() && self.theirs && self.line().trim().is_empty() => Effect::Unclear,
            _ if self.is_chat() => Effect::Acts,
            Field::Text if self.is_editor() && !CONSOLES.is_match(name) && !matches!(&self.cmd, Cmd::Key(k) if tidy(k).contains('+')) => Effect::Looks,
            _ => Effect::Unclear,
        }
    }

    /// Whether Enter in a field of this name only looks something up.
    fn searches(&self, name: &str) -> bool {
        let line = self.line();
        let known = match () {
            // An address can do something just by being opened, so it has to be known.
            _ if self.is_the_browser() => self.sure && !changes(line.trim()),
            _ => self.labels || self.plays() || self.on_pages(|page| page.starts_with("https://") && SEARCH_SITES.contains(&host(page))),
        };
        known && SEARCHES.is_match(name) && !COMMANDS.is_match(name) && !line.to_lowercase().contains("javascript:")
    }

    /// What the user is asked, in full. Never shortened: whoever shows it has to
    /// show all of it, or not go ahead.
    pub fn question(&self) -> String {
        let place = match &self.holds {
            Holds::Program(name) if is_terminal(&self.class) => format!("{name}, in the terminal"),
            _ if is_terminal(&self.class) => "the terminal".into(),
            _ if !self.title.is_empty() => self.title.clone(),
            _ if !self.class.is_empty() => self.class.clone(),
            _ if matches!(self.cmd, Cmd::Key(_) | Cmd::Type(_)) => "whatever has the keyboard".into(),
            _ => "no window".into(),
        };
        let spot = |i: usize| match self.on.get(i) {
            Some(Spot::Control { name, .. }) if !name.is_empty() => format!("“{name}”"),
            Some(Spot::Control { kind, .. }) => format!("a {kind} without a name"),
            _ => "a spot the app has no name for".into(),
        };
        // Where keys go: a field by its name, if it has one.
        let into = match self.on.first() {
            Some(Spot::Control { name, .. }) if !name.is_empty() => format!("“{name}” in {place}"),
            _ => place.clone(),
        };
        let line = self.line();
        let line = line.trim();
        let more = |how: String| match (line.is_empty(), is_terminal(&self.class)) {
            (true, _) => format!("{how} in {place}, whatever is written there"),
            (false, true) => format!("{how} in {place}, where `{line}` was typed and there may be more"),
            (false, false) => format!("{how} in {place}, where “{line}” was typed and there may be more"),
        };
        let what = match &self.cmd {
            Cmd::Shell(command) => format!("Run `{command}`"),
            Cmd::Click { .. } if self.follows().is_some() => format!("Open {}", self.follows().unwrap_or_default()),
            Cmd::Click { button, count, .. } => {
                let how = match (button, count) {
                    (Button::Right, _) => "Right-click",
                    (Button::Middle, _) => "Middle-click",
                    (_, 0 | 1) => "Click",
                    _ => "Double-click",
                };
                let what = format!("{how} {} in {place}", spot(0));
                match self.typed.trim() {
                    "" => what,
                    _ if !self.is_chat() || !self.needs_asking() => what,
                    // Not what's agreed to, only what it's about; the app shows all of it.
                    text if text.chars().count() > 300 => format!("{what}\n\nWritten there: “{}…” and more, {} characters in all", text.chars().take(299).collect::<String>(), text.chars().count()),
                    text => format!("{what}\n\nWritten there: “{text}”"),
                }
            }
            Cmd::Drag(..) => format!("Drag {} to {} in {place}", spot(0), spot(1)),
            Cmd::Open(what) => format!("Open {what}"),
            Cmd::Shortcut(name) => self.shortcut.as_ref().map_or(name, |s| &s.0).clone(),
            Cmd::Key(_) | Cmd::Type(_) if self.enters() && is_terminal(&self.class) => match &self.holds {
                _ if line.is_empty() || !self.sure || line.contains('\t') => more("Press Enter".into()),
                Holds::Program(_) => format!("Enter “{line}” into {place}"),
                _ => format!("Run `{line}` in the terminal"),
            },
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => match self.on.len() {
                0 => format!("Delete what's selected in {place}"),
                n => format!("Delete everything selected in {place}. In view: {}", (0..n).map(spot).collect::<Vec<_>>().join(", ")),
            },
            Cmd::Key(key) if presses(key) && matches!(self.on.first(), Some(Spot::Control { field: Field::No, .. })) => format!("Press {key} on {} in {place}", spot(0)),
            Cmd::Key(_) | Cmd::Type(_) if self.enters() => match self.is_chat() {
                true if line.is_empty() || !self.sure || line.contains('\t') => more("Press Enter".into()),
                true => format!("Send “{line}” in {place}"),
                false if line.is_empty() => format!("Press Enter in {into}"),
                false => format!("Enter “{line}” into {into}"),
            },
            Cmd::Key(key) => format!("Press {key} in {into}"),
            Cmd::Type(text) => format!("Type “{text}” into {into}"),
            other => format!("{other:?}"),
        };
        plain(&match self.why() {
            Some(why) => format!("{what}\n\n{why}"),
            None => what,
        })
    }

    /// Why it's asked, when the action itself doesn't show that.
    fn why(&self) -> Option<String> {
        let unnamed = |s: Option<&Spot>| !matches!(s, Some(Spot::Control { name, .. }) if !name.is_empty());
        match &self.cmd {
            _ if self.effect() != Effect::Unclear => None,
            Cmd::Click { .. } if self.covered => Some("Something else is in the same place, and the click may land on that.".into()),
            Cmd::Click { .. } if unnamed(self.on.first()) => Some("The app doesn't say what that does.".into()),
            Cmd::Click { .. } => match self.on.first() {
                Some(Spot::Control { to: Some(to), .. }) if to.len() > 300 => Some(format!("It has a long address on {}.", host(to))),
                Some(Spot::Control { to: Some(to), .. }) => Some(format!("Its address is {to}")),
                _ => None,
            },
            Cmd::Key(_) | Cmd::Type(_) if self.on.is_empty() && !is_terminal(&self.class) => Some("The app doesn't say what has the keyboard, so it could do anything there.".into()),
            _ => None,
        }
    }

    fn is_editor(&self) -> bool {
        let document = |page: &String| ["/document/", "/presentation/"].iter().any(|kind| page.strip_prefix("https://docs.google.com").is_some_and(|rest| rest.starts_with(kind)));
        if self.is_web() { self.on_pages(document) } else { EDITORS.is_match(&self.class) }
    }

    /// Whether it's a part of the browser itself, and not of a page.
    fn is_the_browser(&self) -> bool {
        self.is_web() && self.pages.as_ref().is_some_and(Vec::is_empty)
    }

    /// Whether it's something to watch or listen to.
    fn plays(&self) -> bool {
        if self.is_web() { self.on_pages(|page| is_player(page)) } else { PLAYERS.is_match(&self.class) }
    }

    /// Whether it's in a page, and that and every page around it are like this. One
    /// that's shown in another could have that one's controls on top.
    fn on_pages(&self, like: impl Fn(&String) -> bool) -> bool {
        self.pages.as_ref().is_some_and(|pages| !pages.is_empty() && pages.iter().all(like))
    }

    fn is_web(&self) -> bool {
        apps::is_browser(&self.class) || apps::is_web_page(&self.class)
    }

    fn enters(&self) -> bool {
        match &self.cmd {
            Cmd::Key(key) => is_enter(key),
            Cmd::Type(text) => text.contains('\n'),
            _ => false,
        }
    }

    /// Everything that would be entered, not just what this step adds to it.
    fn line(&self) -> String {
        let added = if let Cmd::Type(text) = &self.cmd { text } else { "\n" };
        format!("{}{added}", self.typed)
    }

    fn is_chat(&self) -> bool {
        CHAT.is_match(&self.class) || CHAT.is_match(&self.title)
    }
}

/// Whether a name says that it does something. Titles of pages can start like that too, but are longer.
fn does(name: &str) -> bool {
    ACTIONS.is_match(name) && name.split_whitespace().count() <= 5
}

/// The site in an address, without a port.
fn host(address: &str) -> &str {
    let rest = address.split_once("://").map_or("", |(_, rest)| rest);
    let site = &rest[..rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len())];
    let site = site.rsplit('@').next().unwrap_or(site);
    if site.starts_with('[') { site.split_inclusive(']').next().unwrap_or(site) } else { site.split(':').next().unwrap_or(site) }
}

fn is_player(address: &str) -> bool {
    address.starts_with("https://") && PLAYER_SITES.contains(&host(address))
}

/// Whether opening an address may be all it takes to change something.
fn changes(address: &str) -> bool {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.find(['/', '?', '#']).is_some_and(|at| CHANGES.is_match(&rest[at..]))
}

/// Whether a site is on this computer or in the user's own network, like a router. Other
/// pages have no business sending someone there.
fn is_near(host: &str) -> bool {
    use std::net::IpAddr;
    match host.trim_matches(['[', ']']).parse() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified() || ip.is_unique_local() || ip.is_unicast_link_local() || ip.to_ipv4_mapped().is_some(),
        Err(_) => !host.contains('.') || [".local", ".localhost", ".lan", ".internal", ".home.arpa"].iter().any(|end| host.ends_with(end)),
    }
}

/// Whether a button's name promises to show something and no more. It knows a list of
/// words and takes everything else for a change, as with commands. With `strictly`
/// it has to know every word, except in what's played.
fn only_shows(name: &str, strictly: bool) -> bool {
    /// Whatever follows is what's shown or played.
    const LEADS: &[&str] = &["show", "view", "see", "search", "expand", "collapse", "zoom", "preview"];
    const WORDS: &[&str] = &[
        "a", "ad", "ads", "all", "and", "back", "backward", "backwards", "bar", "bottom", "by", "captions", "chapter", "close", "content", "current", "day", "details", "dialog", "down", "drawer", "fast", "filter",
        "filters", "find", "first", "forward", "forwards", "full", "fullscreen", "grid", "help", "home", "image", "in", "intro", "last", "left", "less", "list", "main", "menu", "menus", "miniplayer", "mode",
        "month", "more", "mute", "navigation", "next", "of", "open", "options", "out", "overview", "page", "panel", "pause", "photo", "picture", "play", "popup", "prev", "previous", "recap", "refresh", "reload", "result", "results",
        "rewind", "right", "screen", "scroll", "section", "seek", "settings", "sidebar", "skip", "slide", "slider", "song", "sort", "subtitles", "suggestions", "tab", "the", "theater", "theatre", "this", "time",
        "to", "today", "toggle", "toolbar", "tools", "top", "track", "unmute", "up", "video", "volume", "week", "year", "your",
    ];
    const WHOLE: &[&str] = &["new tab", "exit full screen", "exit fullscreen", "not now", "no thanks", "no, thanks", "maybe later", "dismiss", "got it", "reject all cookies", "only necessary cookies", "necessary cookies only"];
    // The key for it, as players put it: "Pause (k)", "Mute keyboard shortcut m".
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*(?:\([^()]*\)|keyboard shortcut.*)$").unwrap());
    static SECRETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"password|secret|token|\bkeys?\b|\bpin\b|\bcodes?\b|card").unwrap());
    let name = name.to_lowercase();
    let name = KEY.replace(name.trim(), "");
    if WHOLE.contains(&name.trim_end_matches('.')) {
        return true;
    }
    let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable();
    let Some(&first) = words.peek() else { return false };
    match () {
        // In a file dialog that hands the file over, and "close all" can lose work.
        _ if name.trim() == "open" || risky_shortcut(&name) => false,
        _ if first == "play" => true,
        _ if LEADS.contains(&first) && !strictly => !SECRETS.is_match(&name) && !words.any(|w| ACTIONS.is_match(w)),
        _ => words.all(|w| WORDS.contains(&w) || LEADS.contains(&w) || w.parse::<u32>().is_ok()),
    }
}

/// Whether a shortcut can be used to open something, without asking.
pub fn only_opens(bind: &Bind) -> bool {
    Action::new(&Cmd::Shortcut(bind.description.clone()), None, vec![]).running(bind).effect() == Effect::Looks
}

/// Whether opening this file runs it.
fn starts(what: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if !what.starts_with('/') && !what.starts_with("~/") {
        return false;
    }
    let path = config::home().join(what.trim_start_matches("~/"));
    let runs = |m: std::fs::Metadata| m.is_file() && m.permissions().mode() & 0o111 != 0;
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("desktop")) || path.metadata().is_ok_and(runs)
}

/// Whether a command starts or shows an app, and does nothing after that.
fn opens(command: &str) -> bool {
    static STARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:omarchy[- ]launch[- ]|uwsm[- ]app |uwsm app |xdg-open |gtk-launch )").unwrap());
    STARTS.is_match(command) && !command.contains([';', '|', '&', '`', '$', '>', '\n'])
}

/// A key's name in one way of writing it.
fn tidy(key: &str) -> String {
    key.to_lowercase().replace(' ', "").replace("control", "ctrl")
}

/// Whether it's an action a `confirm` before it can be about.
pub fn acts(cmd: &Cmd) -> bool {
    matches!(cmd, Cmd::Open(_) | Cmd::Shortcut(_) | Cmd::Click { .. } | Cmd::Type(_) | Cmd::Key(_) | Cmd::Drag(..) | Cmd::Shell(_))
}

pub fn risky_shortcut(description: &str) -> bool {
    SHORTCUTS.is_match(description)
}

fn is_delete(key: &str) -> bool {
    key.to_ascii_lowercase().ends_with("delete")
}

/// Whether a key presses the button that has the focus.
fn presses(key: &str) -> bool {
    is_enter(key) || key.trim().eq_ignore_ascii_case("space")
}

/// The text with anything that hides or reorders it spelled out.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push(c),
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}' => {
                out.extend(c.escape_unicode())
            }
            c if c.is_control() => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
    out
}

pub fn is_terminal(class: &str) -> bool {
    TERMINAL.is_match(class)
}

/// Whether a key leaves a command line as it was. Most don't: the arrows bring
/// back old commands, Tab completes, and others paste.
pub fn spares_the_line(key: &str) -> bool {
    ["ctrl+c", "ctrl+l"].contains(&tidy(key).as_str()) || window_key(key)
}

/// Whether a key gives up what's on a command line, and leaves an empty one.
pub fn clears_the_line(key: &str) -> bool {
    tidy(key) == "ctrl+c"
}

/// Whether a key is for the terminal's window, whatever runs in it.
fn window_key(key: &str) -> bool {
    ["ctrl+shift+t", "ctrl+shift+n", "shift+page_up", "shift+page_down"].contains(&tidy(key).as_str())
}

pub fn is_enter(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let last = key.rsplit('+').next().unwrap_or("").trim();
    matches!(last, "enter" | "return" | "kp_enter") || matches!(key.replace(' ', "").as_str(), "ctrl+m" | "ctrl+j" | "control+m" | "control+j")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dsl::parse, hypr::WorkspaceRef};

    fn window(class: &str, title: &str) -> Window {
        Window { address: "0x1".into(), class: class.into(), title: title.into(), at: (0, 0), size: (9, 9), workspace: WorkspaceRef::default(), pid: 1, focus_order: 0, mapped: true, hidden: false }
    }

    fn control(kind: &'static str, name: &str, field: Field) -> Vec<Spot> {
        vec![Spot::Control { id: "e1".into(), kind, name: name.into(), field, to: None }]
    }

    fn button(id: &str, name: &str) -> Vec<Spot> {
        vec![Spot::Control { id: id.into(), kind: "button", name: name.into(), field: Field::No, to: None }]
    }

    fn link(name: &str, to: &str) -> Vec<Spot> {
        vec![Spot::Control { id: "e1".into(), kind: "link", name: name.into(), field: Field::No, to: Some(to.into()) }]
    }

    fn pages(all: &[&str]) -> Option<Vec<String>> {
        Some(all.iter().map(|p| p.to_string()).collect())
    }

    /// With a shell waiting, if it's a terminal, and nothing known about what has the keyboard if not.
    fn act(cmd: &str, class: &str, title: &str, typed: &str) -> Action {
        on(cmd, class, title, vec![]).after(typed, true).held_by(Holds::Shell)
    }

    fn on(cmd: &str, class: &str, title: &str, spots: Vec<Spot>) -> Action {
        Action::new(&parse(cmd).unwrap().unwrap(), Some(&window(class, title)), spots)
    }

    fn asks(cmd: &str, class: &str, title: &str, typed: &str) -> bool {
        act(cmd, class, title, typed).needs_asking()
    }

    #[test]
    fn commands_that_change_something_ask() {
        assert!(asks("sh rm x", "foot", "~", ""));
        assert!(!asks("sh ls -la", "foot", "~", ""));
    }

    #[test]
    fn a_terminal_runs_what_only_looks() {
        for (cmd, typed) in [(r#"type "ls\n""#, ""), ("key Return", "git status"), (r#"type " -la\n""#, "ls")] {
            assert!(!asks(cmd, "foot", "~", typed) && !asks(cmd, "herdr-app", "~", typed), "{cmd} after {typed:?}");
        }
        // What was typed before counts, and so does what comes after an Enter.
        for (cmd, typed) in [(r#"type "ls\n""#, "rm "), (r#"type "ls\nrm x\n""#, ""), (r#"type "ls\nrm x""#, ""), (r#"type "\nls\n""#, ""), ("key Return", "ls; rm x"), ("key Return", "")] {
            assert!(asks(cmd, "foot", "~", typed), "{cmd} after {typed:?}");
        }
        // As does what may be there already, and the question doesn't claim to know it.
        let unsure = act(r#"type "ls\n""#, "foot", "~", "").after("", false);
        assert!(unsure.needs_asking() && unsure.question().contains("there may be more"));
        assert!(!spares_the_line("Page_Up") && !spares_the_line("Up") && !spares_the_line("ctrl+r") && !spares_the_line("ctrl+shift+v") && spares_the_line("ctrl+c"));
        assert!(clears_the_line("ctrl+c") && !clears_the_line("ctrl+l") && !clears_the_line("ctrl+shift+c"));
    }

    #[test]
    fn a_terminal_is_no_way_around_the_shell_rule() {
        assert!(asks("key Return", "foot", "~", "rm -rf x"));
        assert!(asks("key ctrl+m", "foot", "~", "rm -rf x"));
        assert!(asks("key ctrl+j", "com.mitchellh.ghostty", "~", "make"));
        assert!(asks(r#"type "rm -rf x\n""#, "Alacritty", "~", ""));
        assert!(!asks("type ls", "foot", "~", ""));
    }

    #[test]
    fn sending_a_message_asks_but_searching_does_not() {
        assert!(asks("key Return", "chrome-web.whatsapp.com__-Default", "WhatsApp", "hi Sam"));
        assert!(asks("key ctrl+Return", "chromium", "Inbox - Gmail", "hi Sam"));
        let on = |cmd: &str, class: &str, field: &str, within: &[&str]| on(cmd, class, "Shop", control("entry", field, Field::Line)).within(pages(within));
        let (find, shop) = ("https://www.google.com/search?q=a", "https://shop.example/");
        for field in ["Search", "Search or start a new chat", "Suche"] {
            for cmd in ["key Return", r#"type "kettles\n""#] {
                assert!(!on(cmd, "chromium", field, &[find]).needs_asking(), "{cmd} {field}");
                // Any other page or app can call a field that, whatever Enter does there.
                for elsewhere in [&[shop][..], &[find, shop], &["http://www.google.com/"], &["https://www.google.com.shop.example/"]] {
                    let action = on(cmd, "chromium", field, elsewhere);
                    assert!(action.needs_asking() && !action.trusting_labels(true).needs_asking(), "{cmd} {field} {elsewhere:?}");
                }
                assert!(on(cmd, "signal", field, &[]).needs_asking() && !on(cmd, "signal", field, &[]).trusting_labels(true).needs_asking(), "{cmd} {field}");
            }
        }
        // The browser's own bar, unless the address does something by itself.
        let bar = |text: &str| on(text, "chromium", "Address and search bar", &[]).needs_asking();
        assert!(!bar(r#"type "kettles\n""#) && !bar(r#"type "shop.example/two\n""#) && bar(r#"type "shop.example/logout\n""#) && bar(r#"type "javascript:go()\n""#));
        assert!(on("key Return", "chromium", "Address and search bar", &[]).after("shop.example/", false).needs_asking());
        // Whatever else Enter does with a field, it may be more than looking something up.
        for field in ["", "Email address", "Shipping address", "Avatar URL", "Search commands", "Comment"] {
            assert!(on(r#"type "kettles\n""#, "chromium", field, &[find]).trusting_labels(true).needs_asking(), "{field}");
        }
        for text in [r#"type "a\nb""#, r#"type "a\tb\n""#, r#"type "javascript:go()\n""#] {
            assert!(on(text, "chromium", "Search", &[find]).trusting_labels(true).needs_asking(), "{text}");
        }
        // Something may be written there from before. Saying "press enter" is asking for just that.
        let enter = act("key Return", "signal", "Signal", "");
        assert!(enter.needs_asking() && !enter.by_the_user().needs_asking());
        assert!(act("key Return", "signal", "Signal", "hi Sam").by_the_user().needs_asking());
    }

    #[test]
    fn a_key_is_no_way_around_the_button_rule() {
        for cmd in ["click e1", "key Return", "key space"] {
            let on = |name: &str| on(cmd, "shop", "Kettles", button("e1", name));
            assert!(on("Buy now").needs_asking() && on("Frobnicate").needs_asking() && on("").needs_asking() && on("Next page").needs_asking(), "{cmd}");
            assert!(!on("Next page").trusting_labels(true).needs_asking() && on("Buy now").trusting_labels(true).needs_asking() && on("Frobnicate").trusting_labels(true).needs_asking(), "{cmd}");
        }
        assert_eq!(on("key space", "shop", "Kettles", button("e1", "Buy now")).question(), "Press space on “Buy now” in Kettles");
        assert!(!on("key Tab", "shop", "Kettles", button("e1", "Buy now")).needs_asking());
        let drag = |to: &str| Action::new(&parse("drag e1 to e2").unwrap().unwrap(), None, [button("e1", "notes.txt"), button("e2", to)].concat());
        assert!(drag("Trash").effect() == Effect::Acts && drag("Documents").effect() == Effect::Unclear);
    }

    #[test]
    fn what_cannot_be_told_asks() {
        let bare = || vec![Spot::Bare { at: (5, 5), window: (0, 0) }];
        let click = on("click 5,5", "shop", "Kettles", bare());
        assert!(click.needs_asking() && !click.clone().by_the_user().needs_asking());
        assert_eq!(click.question(), "Click a spot the app has no name for in Kettles\n\nThe app doesn't say what that does.");
        for (kind, name) in [("button", ""), ("link", ""), ("tab", ""), ("listitem", ""), ("button", "Löschen"), ("button", "Continue"), ("button", "Open"), ("button", "Close all"), ("menuitem", "Export"), ("toggle", "Dark"), ("checkbox", "Close"), ("switch", "Wi-Fi"), ("radio", "All"), ("link", "Confirm subscription"), ("link", "Add to cart"), ("listitem", "Turn off"), ("button", "Show password")] {
            assert!(on("click e1", "shop", "Kettles", control(kind, name, Field::No)).trusting_labels(true).needs_asking(), "{kind} {name:?}");
        }
        // Keys, where the app doesn't say what has the keyboard, or it's nothing that takes text.
        for cmd in ["key Return", "key space", "key e", "key Delete", "key ctrl+s", "key ctrl+Return", "key super+q", "key XF86AudioMicMute", "type hello", r#"type "hello\n""#] {
            assert!(asks(cmd, "shop", "Kettles", ""), "{cmd}");
            assert!(on(cmd, "shop", "Kettles", button("e1", "Frobnicate")).needs_asking(), "{cmd}");
        }
        assert!(act("key Return", "shop", "Kettles", "").question().contains("doesn't say what has the keyboard"));
        assert!(on("key Down", "shop", "Kettles", control("slider", "Price", Field::No)).needs_asking());
        assert!(asks("key space", "chromium", "Cats - YouTube", ""));
        // The second click of two may go to what the first one brought up.
        assert!(on("click e1 double", "mpv", "Kettles", button("e1", "Close")).needs_asking());
        assert!(on("click e1", "mpv", "Kettles", button("e1", "Close")).covered().needs_asking());
        assert!(on("click e1", "shop", "Kettles", button("e1", "Close")).trusting_labels(true).covered().needs_asking());
    }

    #[test]
    fn what_a_control_is_does_not_say_what_a_click_does() {
        for kind in ["button", "toggle", "link", "menu", "menuitem", "listitem", "treeitem", "cell", "heading", "tab", "combobox", "slider", "radio"] {
            for name in ["Close", "Kettle 3", "File"] {
                let click = on("click e1", "shop", "Kettles", control(kind, name, Field::No));
                assert!(click.needs_asking() && !click.clone().by_the_user().needs_asking(), "{kind} {name}");
                assert!(on("click e1", "chromium", "Kettles", control(kind, name, Field::No)).within(pages(&["https://shop.example/"])).needs_asking(), "{kind} {name}");
                assert!(on("key Return", "shop", "Kettles", control(kind, name, Field::No)).needs_asking(), "{kind} {name}");
            }
        }
        // The browser's own row of tabs is not a page's.
        let tab = |within| on("click e1", "chromium", "Kettles", control("tab", "Kettles", Field::No)).within(within).needs_asking();
        assert!(!tab(pages(&[])) && tab(None) && tab(pages(&["https://shop.example/"])));
        assert!(on("click e1", "shop", "Kettles", control("tab", "Kettles", Field::No)).within(pages(&[])).needs_asking());
    }

    #[test]
    fn someone_can_choose_to_go_by_names() {
        let on = |cmd: &str, kind, name: &str| on(cmd, "shop", "Kettles", control(kind, name, Field::No)).trusting_labels(true).needs_asking();
        for (kind, name) in [("menu", "File"), ("menuitem", "Show details"), ("listitem", "Blue kettle"), ("cell", "Kettle 3"), ("heading", "Our kettles"), ("tab", "Details"), ("combobox", "Size")] {
            assert!(!on("click e1", kind, name), "{kind} {name}");
        }
        for (kind, name) in [("menuitem", "Delete"), ("listitem", "Buy kettle"), ("cell", "Remove"), ("menu", ""), ("tab", "Turn off"), ("checkbox", "Next"), ("radio", "All"), ("slider", "Price"), ("link", "Kettle 3")] {
            assert!(on("click e1", kind, name), "{kind} {name}");
        }
        assert!(on("drag e1 to e1", "listitem", "Blue kettle"));
        // Links lead somewhere, and in a browser that's still where it goes instead of clicking.
        let to = |class: &str, to: &str| super::tests::on("click e1", class, "Kettles", link("Kettle two", to)).within(pages(&["https://shop.example/"])).trusting_labels(true);
        assert!(!to("chrome-shop.example__-Default", "https://shop.example/two").needs_asking() && to("chrome-shop.example__-Default", "https://shop.example/logout").needs_asking());
        assert!(to("chromium", "https://shop.example/two").follows().is_some());
        assert!(super::tests::on("click e1", "chromium", "Kettles", link("Kettle two", "https://shop.example/two")).trusting_labels(true).depends_on_the_page());
    }

    #[test]
    fn a_link_is_gone_to_and_not_clicked() {
        let page = || pages(&["https://shop.example/kettles"]);
        let click = |cmd: &str, class: &str, name: &str, to: &str| on(cmd, class, "Kettles", link(name, to)).within(page());
        let two = click("click e1", "chromium", "Kettle two", "https://shop.example/two");
        assert_eq!((two.follows(), two.needs_asking()), (Some("https://shop.example/two"), false));
        assert_eq!(two.question(), "Open https://shop.example/two");
        // A key on it is a click, and so is one where the page isn't known.
        assert!(click("key Return", "chromium", "Kettle two", "https://shop.example/two").needs_asking());
        assert!(on("click e1", "chromium", "Kettles", link("Kettle two", "https://shop.example/two")).needs_asking());
        // An address can do something all by itself, and so can what the link says it does.
        for (name, to) in [
            ("Kettle two", "https://shop.example/logout"), ("Kettle two", "https://shop.example/cart?action=delete&id=1"), ("Kettle two", "https://shop.example/#/delete"), ("Here", "https://shop.example/confirm?token=1"),
            ("Confirm subscription", "https://shop.example/x"), ("Unsubscribe from this list, now and for good", "https://shop.example/x"), ("", "https://shop.example/x"),
            ("Kettle two", "http://192.168.1.1/reboot"), ("Kettle two", "http://localhost:8080/"), ("Kettle two", "http://router/"), ("Kettle two", "http://[::1]/"), ("Kettle two", "https://shop.example/a b"),
        ] {
            let click = click("click e1", "chromium", name, to);
            assert!(click.follows().is_none() && click.needs_asking(), "{name:?} {to}");
        }
        assert!(click("click e1", "chromium", "How to delete a file", "https://shop.example/how-to-delete-a-file").needs_asking());
        assert!(!click("click e1", "chromium", "Files", "https://shop.example/how-to-delete-a-file").needs_asking());
        assert!(asks("open https://shop.example/logout", "foot", "~", "") && !asks("open https://shop.example/two", "foot", "~", ""));
        // A web app has no address bar. Links to elsewhere open in the browser.
        let app = "chrome-shop.example__-Default";
        assert!(click("click e1", app, "Kettle two", "https://shop.example/two").needs_asking());
        assert!(!click("click e1", app, "Contact", "https://other.example/").needs_asking());
        let question = click("click e1", app, "Kettle two", "https://shop.example/two").question();
        assert_eq!(question, "Click “Kettle two” in Kettles\n\nIts address is https://shop.example/two");
        // Someone who says what to click gets just that.
        assert!(two.by_the_user().follows().is_none());
    }

    #[test]
    fn a_site_is_known_by_its_address_not_its_title() {
        let tube = "https://www.youtube.com/results?search_query=cats";
        let song = |within| on("click e1", "chrome-youtube.com__-Default", "Cats - YouTube", link("Start Me Up", "https://www.youtube.com/watch?v=1")).within(within);
        assert!(song(pages(&[tube])).clicks_unasked());
        for other in [None, pages(&[]), pages(&["https://evil.example/www.youtube.com/"]), pages(&["https://www.youtube.com.evil.example/"]), pages(&["https://www.youtube.com@evil.example/"]), pages(&["http://www.youtube.com/"]), pages(&[tube, "https://evil.example/"])] {
            assert!(song(other.clone()).needs_asking() || song(other.clone()).follows().is_some(), "{other:?}");
            assert!(!song(other).clicks_unasked());
        }
        let key = |within| on("key k", "chromium", "Cats - YouTube", vec![]).within(within).needs_asking();
        assert!(!key(pages(&[tube])) && key(None) && key(pages(&["https://evil.example/"])));
        let item = on("click e1", "chromium", "Cats - YouTube", control("menuitem", "Not interested", Field::No)).within(pages(&[tube]));
        assert!(item.needs_asking());
        let lines = |page: &str| on(r#"type "One\nTwo\n""#, "chromium", "Notes - Google Docs", control("entry", "Document content", Field::Text)).within(pages(&[page])).needs_asking();
        assert!(!lines("https://docs.google.com/document/d/1/edit") && lines("https://docs.google.com/forms/d/1") && lines("https://evil.example/document/"));
    }

    #[test]
    fn reads_the_site_in_an_address() {
        assert_eq!(host("https://a.example:8080/x?y#z"), "a.example");
        assert_eq!(host("https://user:pw@a.example/x@y"), "a.example");
        assert_eq!(host("http://[::1]:80/"), "[::1]");
        assert_eq!(host("nonsense"), "");
        assert!(is_near("10.0.0.1") && is_near("printer.local") && is_near("[fe80::1]") && !is_near("example.com") && !is_near("8.8.8.8"));
    }

    #[test]
    fn looking_around_does_not_ask() {
        let tube = pages(&["https://www.youtube.com/watch?v=1"]);
        for (kind, name) in [("button", "Close"), ("button", "Next slide"), ("button", "Pause (k)"), ("button", "Play Any Song At All"), ("button", "Show more"), ("button", "Skip Ad"), ("button", "Page 2"), ("button", "Not now"), ("toggle", "Show sidebar")] {
            let on = |class: &str| on("click e1", class, "Kettles", control(kind, name, Field::No));
            assert!(!on("mpv").needs_asking() && !on("chromium").within(tube.clone()).needs_asking(), "{kind} {name:?}");
            // In an app or page nobody knows, only for someone who wants that.
            for action in [on("shop"), on("chromium"), on("chromium").within(pages(&["https://shop.example/"])), on("chromium").within(pages(&["https://www.youtube.com/", "https://shop.example/"]))] {
                assert!(action.needs_asking() && !action.trusting_labels(true).needs_asking(), "{kind} {name:?}");
            }
        }
        // On a known site too, every word has to be.
        assert!(on("click e1", "chromium", "Kettles", button("e1", "Show my address")).within(tube).needs_asking());
        // The browser's own buttons, but not whatever else is up there.
        let own = |name: &str, within: Option<Vec<String>>| on("click e1", "chromium", "Kettles", button("e1", name)).within(within).needs_asking();
        for name in ["Back", "Forward", "Reload", "New Tab", "Close"] {
            assert!(!own(name, pages(&[])) && own(name, None) && own(name, pages(&["https://shop.example/"])), "{name}");
        }
        assert!(own("Show more", pages(&[])) && own("Next", pages(&[])) && own("Allow", pages(&[])));
        for cmd in ["key Escape", "key Tab", "key Down", "key ctrl+Page_Down", "key ctrl+c", "key XF86AudioPlay", "key f11"] {
            assert!(!asks(cmd, "shop", "Kettles", ""), "{cmd}");
        }
        for cmd in ["key ctrl+t", "key ctrl+l", "key ctrl+r", "key alt+Left"] {
            assert!(!asks(cmd, "chromium", "Kettles", ""), "{cmd}");
        }
        for cmd in ["type hello", "key ctrl+a", "key BackSpace", "key ctrl+v", "key x", "click e1"] {
            assert!(!on(cmd, "signal", "Sam", control("entry", "Message", Field::Text)).needs_asking(), "{cmd}");
        }
        assert!(!on(r#"type "One\nTwo\n""#, "org.gnome.TextEditor", "Notes", control("text", "", Field::Text)).needs_asking());
        // An editor can have a shell in it, or someone to talk to.
        let code = |field: &str| on(r#"type "One\n""#, "code", "Notes", control("entry", field, Field::Text)).needs_asking();
        assert!(!code("notes.txt") && code("Terminal 1, bash") && code("Chat Input"));
        assert!(!asks("key space", "mpv", "Cats", ""));
    }

    #[test]
    fn some_steps_pass_the_keyboard_on() {
        let stays = |cmd: &str| on(cmd, "shop", "Kettles", control("entry", "Search", Field::Line)).keeps_the_keyboard();
        assert!(stays("type blue") && stays("key ctrl+a") && stays("key BackSpace") && stays("key Left"));
        for cmd in [r#"type "blue\n""#, r#"type "blue\tred""#, "key Tab", "key Return", "key ctrl+l", "key Escape", "click e1", "open YouTube", "shortcut Next window"] {
            assert!(!stays(cmd), "{cmd}");
        }
        assert!(!on("type blue", "shop", "Kettles", button("e1", "Close")).keeps_the_keyboard());
        assert!(!act(r#"type "ls\n""#, "foot", "~", "").keeps_the_keyboard() && act("type ls", "foot", "~", "").keeps_the_keyboard());
        assert_eq!(on("key Tab", "shop", "Kettles", button("e7", "Close")).focus(), Some("e7"));
    }

    #[test]
    fn in_a_call_the_same_words_mean_more() {
        let click = |page: &str, name: &str| on("click e1", "chromium", "Talk", button("e1", name)).within(pages(&[page])).needs_asking();
        let (tube, call) = ("https://www.youtube.com/watch?v=1", "https://talk.example/room");
        assert!(!click(tube, "Unmute") && click(call, "Unmute") && click(call, "Video") && click(call, "Turn on camera"));
        let trusting = |name: &str| on("click e1", "chromium", "Talk", button("e1", name)).within(pages(&[call])).trusting_labels(true).needs_asking();
        assert!(trusting("Unmute") && trusting("Video") && !trusting("Show more"));
    }

    #[test]
    fn a_program_in_a_terminal_is_not_a_shell() {
        for holds in [Holds::Program("vim".into()), Holds::Unknown] {
            for cmd in ["type dd", r#"type "ls\n""#, "key y", "key Return", "key ctrl+c", "key Up"] {
                assert!(act(cmd, "foot", "~", "").held_by(holds.clone()).needs_asking(), "{cmd} in {holds:?}");
            }
            assert!(!act("key Page_Up", "foot", "~", "").held_by(holds).needs_asking());
        }
        let y = act(r#"type "y\n""#, "foot", "~", "").held_by(Holds::Program("pacman".into()));
        assert_eq!(y.question(), "Enter “y” into pacman, in the terminal");
        assert!(!act(r#"type "y\n""#, "foot", "~", "").allowed(Some(&y), false));
        assert!(!asks("key Up", "foot", "~", "") && !asks("key ctrl+c", "foot", "~", ""));
        let hidden = Action::new(&Cmd::Type("ls\u{4}".into()), Some(&window("foot", "~")), vec![]).held_by(Holds::Shell);
        assert!(hidden.needs_asking());
    }

    #[test]
    fn a_shortcut_that_could_do_anything_asks() {
        let bind = |description: &str, custom: bool, action: config::Action| Bind { mods: 0, key: "x".into(), description: description.into(), action, source: String::new(), custom, release: false };
        let exec = |c: &str| config::Action::Exec(c.into());
        let asks = |b: &Bind| on("shortcut x", "foot", "~", vec![]).running(b).needs_asking();
        assert!(!asks(&bind("Next workspace", false, exec("x"))) && asks(&bind("Universal paste", false, exec("x"))) && asks(&bind("Mute microphone", false, exec("x"))));
        assert!(asks(&bind("Sync", true, exec("~/bin/sync --all"))) && asks(&bind("Mail", true, exec("uwsm-app -- mail; rm x"))));
        assert!(!asks(&bind("Mail", true, exec("uwsm-app -- thunderbird"))));
        assert!(only_opens(&bind("Next workspace", false, exec("x"))) && !only_opens(&bind("Sync", true, exec("sync"))) && !only_opens(&bind("Shut down", false, exec("x"))));
    }

    #[test]
    fn opening_a_program_file_asks() {
        assert!(asks("open /bin/ls", "foot", "~", "") && asks("open /x/evil.desktop", "foot", "~", ""));
        assert!(!asks("open /etc/hostname", "foot", "~", "") && !asks("open /etc", "foot", "~", "") && !asks("open YouTube", "foot", "~", ""));
    }

    #[test]
    fn risky_shortcuts_ask() {
        assert!(risky_shortcut("Close all windows"));
        assert!(!risky_shortcut("Close window"));
        assert!(asks("shortcut Shut down", "foot", "~", ""));
    }

    #[test]
    fn a_yes_is_for_that_action_alone() {
        let click = |id: &str, name: &str, title: &str, address: &str| {
            let w = Window { address: address.into(), ..window("signal", title) };
            Action::new(&parse("click e1").unwrap().unwrap(), Some(&w), button(id, name))
        };
        let agreed = click("e1", "Send", "Sam", "0x1");
        assert!(!agreed.allowed(None, false) && agreed.allowed(Some(&agreed), false) && agreed.allowed(Some(&agreed), true));
        // Another button, one of the same name, one that was renamed, another chat, another window.
        for other in [click("e2", "Delete", "Sam", "0x1"), click("e2", "Send", "Sam", "0x1"), click("e1", "Send to all", "Sam", "0x1"), click("e1", "Send", "Alex", "0x1"), click("e1", "Send", "Sam", "0x2")] {
            assert!(!other.allowed(Some(&agreed), false), "{other:?}");
        }
        // Even one that wouldn't have been asked about: it isn't what they said yes to.
        let harmless = click("e1", "Next page", "Sam", "0x1").trusting_labels(true);
        assert!(harmless.allowed(None, false) && !harmless.allowed(Some(&agreed.clone().trusting_labels(true)), false) && !harmless.allowed(None, true));
        // A new message elsewhere changes nothing.
        assert!(click("e1", "Send", "(3) Sam", "0x1").allowed(Some(&agreed), false));
        // The same key with other text is another message, and another command another command.
        let (hi, bye) = (act("key Return", "signal", "Sam", "hi"), act("key Return", "signal", "Sam", "bye"));
        assert!(!bye.allowed(Some(&hi), false));
        assert!(!act("sh rm b", "foot", "~", "").allowed(Some(&act("sh rm a", "foot", "~", "")), false));
        // A command is the same whatever is in front, and a shortcut whatever that shows.
        assert!(act("sh rm a", "mpv", "Another video", "").allowed(Some(&act("sh rm a", "foot", "~", "")), false));
        assert!(act("shortcut Shut down", "mpv", "One", "").allowed(Some(&act("shortcut Shut down", "mpv", "Two", "")), false));
        // Somewhere without a name is the same place only while its window stays put.
        let bare = |window| Action { on: vec![Spot::Bare { at: (5, 5), window }], ..agreed.clone() };
        assert!(bare((0, 0)).allowed(Some(&bare((0, 0))), true) && !bare((9, 0)).allowed(Some(&bare((0, 0))), true));
    }

    #[test]
    fn questions_say_it_all() {
        let long = "word ".repeat(300);
        assert!(act("key Return", "signal", "Sam", &long).question().contains(long.trim()));
        assert_eq!(act("key Return", "signal", "(2) Sam", "hi").question(), "Send “hi” in Sam");
        assert_eq!(act(r#"type "make\n""#, "foot", "~", "").question(), "Run `make` in the terminal");
        assert_eq!(act("key Return", "signal", "Sam", "hi").after("hi", false).question(), "Press Enter in Sam, where “hi” was typed and there may be more");
        // Nothing hidden in it, and nothing that turns it around.
        assert_eq!(plain("rm \u{202e}txt.a\u{200b}\r x\ny"), "rm \\u{202e}txt.a\\u{200b}\\r x\ny");
        assert_eq!(plain("नमस्ते 👨‍👩‍👧 é"), "नमस्ते 👨‍👩‍👧 é");
    }
}
