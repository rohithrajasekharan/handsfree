//! Decides, outside the model, which actions need the user's say-so. The model
//! reads whatever is on screen, so nothing it says can switch this off.
//!
//! A yes is for one [`Action`]: the operation, what it lands on and what goes with
//! it. It's compared again right before acting, and used once.

use crate::{
    a11y::Node,
    dsl::Cmd,
    hands::Button,
    hypr::Window,
    omarchy::config::Bind,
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
    /// What the shortcut is and does.
    shortcut: Option<(String, String)>,
    /// The user named this very action, with no model in between.
    theirs: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Spot {
    Control { id: String, kind: &'static str, name: String },
    /// Somewhere the app names nothing, and where its window was.
    Bare { at: (i32, i32), window: (i32, i32) },
}

/// What has to be looked up in the app before it's clear what an action does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Needs {
    /// The control a key goes to, or what's written in it.
    Focus,
    /// What's selected.
    Selection,
}

impl From<&Node> for Spot {
    fn from(n: &Node) -> Self {
        Spot::Control { id: n.id.clone(), kind: n.kind, name: n.name.clone() }
    }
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
static TERMINAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:foot|footclient|alacritty|kitty|.*ghostty|.*wezterm|.*console|konsole|xterm|herdr.*|org\.omarchy\..*|tui.*)$").unwrap());
static FILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)folio|nautilus|thunar|dolphin|nemo|pcmanfm|file.?manager|^files$").unwrap());
static SHORTCUTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)close all|shut ?down|power ?off|restart|reboot|log ?out|suspend|hibernate|\bclear\b|\bdelete\b|\bremove\b|\breset\b").unwrap()
});

static BIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:trash|bin|wastebasket)\b").unwrap());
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
        Self { cmd: cmd.clone(), address, class, title, on, typed: String::new(), sure: true, shortcut: None, theirs: false }
    }

    pub fn after(self, typed: &str, sure: bool) -> Self {
        Self { typed: typed.into(), sure, ..self }
    }

    pub fn running(self, bind: &Bind) -> Self {
        Self { shortcut: Some((bind.description.clone(), format!("{} {:?}", bind.chord(), bind.action))), ..self }
    }

    pub fn depends_on(&self) -> Option<Needs> {
        match &self.cmd {
            _ if is_terminal(&self.class) => None,
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => Some(Needs::Selection),
            Cmd::Key(key) if presses(key) => Some(Needs::Focus),
            // A button in a chat sends what's written in the field that has the focus.
            Cmd::Type(_) if self.enters() && self.is_chat() => Some(Needs::Focus),
            Cmd::Click { .. } if self.is_chat() && self.needs_asking() => Some(Needs::Focus),
            _ => None,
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

    pub fn needs_asking(&self) -> bool {
        let named = |of: &Regex, s: Option<&Spot>| matches!(s, Some(Spot::Control { name, .. }) if of.is_match(name));
        match &self.cmd {
            Cmd::Shell(command) => !is_read_only(command),
            Cmd::Click { .. } => named(&BUTTONS, self.on.first()),
            Cmd::Drag(..) => named(&BIN, self.on.get(1)),
            Cmd::Shortcut(name) => risky_shortcut(self.shortcut.as_ref().map_or(name, |s| &s.0)),
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => true,
            Cmd::Key(_) | Cmd::Type(_) if self.enters() && is_terminal(&self.class) => {
                let line = self.line();
                // One Enter, at the end: what follows an earlier one goes to whatever that started.
                let one = line.strip_suffix('\n').filter(|l| !l.contains('\n'));
                !(self.sure && one.is_some_and(is_read_only))
            }
            // Enter and Space press the button that has the focus.
            Cmd::Key(key) if presses(key) && !self.on.is_empty() => named(&BUTTONS, self.on.first()),
            Cmd::Key(_) | Cmd::Type(_) if self.enters() && self.is_chat() => !(self.theirs && self.line().trim().is_empty()),
            _ => false,
        }
    }

    /// What the user is asked, in full. Never shortened: whoever shows it has to
    /// show all of it, or not go ahead.
    pub fn question(&self) -> String {
        let place = match () {
            _ if is_terminal(&self.class) => "the terminal",
            _ if !self.title.is_empty() => &self.title,
            _ if !self.class.is_empty() => &self.class,
            _ => "no window",
        };
        let spot = |i: usize| match self.on.get(i) {
            Some(Spot::Control { name, .. }) if !name.is_empty() => format!("“{name}”"),
            Some(Spot::Control { kind, .. }) => format!("a {kind} without a name"),
            _ => "a spot the app has no name for".into(),
        };
        let line = self.line();
        let line = line.trim();
        let more = |how: String| match (line.is_empty(), is_terminal(&self.class)) {
            (true, _) => format!("{how} in {place}, whatever is written there"),
            (false, true) => format!("{how} in {place}, where `{line}` was typed and there may be more"),
            (false, false) => format!("{how} in {place}, where “{line}” was typed and there may be more"),
        };
        plain(&match &self.cmd {
            Cmd::Shell(command) => format!("Run `{command}`"),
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
            Cmd::Key(key) if presses(key) && !self.on.is_empty() => format!("Press {key} on {} in {place}", spot(0)),
            Cmd::Key(_) | Cmd::Type(_) if self.enters() && (is_terminal(&self.class) || self.is_chat()) => match &self.cmd {
                _ if line.is_empty() || !self.sure || line.contains('\t') => more("Press Enter".into()),
                _ if is_terminal(&self.class) => format!("Run `{line}` in the terminal"),
                _ => format!("Send “{line}” in {place}"),
            },
            Cmd::Key(key) if is_delete(key) && FILES.is_match(&self.class) => match self.on.len() {
                0 => format!("Delete what's selected in {place}"),
                n => format!("Delete everything selected in {place}. In view: {}", (0..n).map(spot).collect::<Vec<_>>().join(", ")),
            },
            Cmd::Key(key) => format!("Press {key} in {place}"),
            Cmd::Type(text) => format!("Type “{text}” in {place}"),
            other => format!("{other:?}"),
        })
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
    let key = key.to_ascii_lowercase().replace(' ', "").replace("control", "ctrl");
    ["ctrl+c", "ctrl+l", "ctrl+shift+t", "ctrl+shift+n", "shift+page_up", "shift+page_down", "page_up", "page_down"].contains(&key.as_str())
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

    fn button(id: &str, name: &str) -> Vec<Spot> {
        vec![Spot::Control { id: id.into(), kind: "button", name: name.into() }]
    }

    fn act(cmd: &str, class: &str, title: &str, typed: &str) -> Action {
        Action::new(&parse(cmd).unwrap().unwrap(), Some(&window(class, title)), vec![]).after(typed, true)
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
        assert!(!spares_the_line("Up") && !spares_the_line("ctrl+r") && !spares_the_line("ctrl+shift+v") && spares_the_line("ctrl+c"));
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
        assert!(asks("key ctrl+Return", "brave-origin", "Inbox - Gmail", "hi Sam"));
        assert!(!asks("key Return", "brave-origin", "YouTube", "rust tutorials"));
        // Something may be written there from before. Saying "press enter" is asking for just that.
        let enter = act("key Return", "signal", "Signal", "");
        assert!(enter.needs_asking() && !enter.by_the_user().needs_asking());
        assert!(act("key Return", "signal", "Signal", "hi Sam").by_the_user().needs_asking());
    }

    #[test]
    fn a_key_is_no_way_around_the_button_rule() {
        let on = |cmd: &str, name: &str| Action::new(&parse(cmd).unwrap().unwrap(), Some(&window("shop", "Kettles")), button("e1", name));
        for cmd in ["click e1", "key Return", "key space"] {
            assert!(on(cmd, "Buy now").needs_asking() && !on(cmd, "Next page").needs_asking(), "{cmd}");
        }
        assert_eq!(on("key space", "Buy now").question(), "Press space on “Buy now” in Kettles");
        assert!(!on("key Tab", "Buy now").needs_asking());
        let drag = |to: &str| Action::new(&parse("drag e1 to e2").unwrap().unwrap(), None, [button("e1", "notes.txt"), button("e2", to)].concat());
        assert!(drag("Trash").needs_asking() && !drag("Documents").needs_asking());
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
        let harmless = click("e1", "Next page", "Sam", "0x1");
        assert!(harmless.allowed(None, false) && !harmless.allowed(Some(&agreed), false) && !harmless.allowed(None, true));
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
        assert!(!bare((0, 0)).needs_asking() && !bare((9, 0)).allowed(Some(&bare((0, 0))), true));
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
