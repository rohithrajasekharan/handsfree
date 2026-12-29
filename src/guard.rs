//! Decides, outside the model, which actions need the user's say-so. The model
//! reads whatever is on screen, so nothing it says can switch this off.

use crate::{a11y::Node, dsl::Cmd, hypr::Window, readonly::is_read_only};
use regex::Regex;
use std::sync::LazyLock;

pub struct Context<'a> {
    pub window: Option<&'a Window>,
    /// The control about to be clicked.
    pub control: Option<&'a Node>,
    /// Text typed into this window since the last Enter.
    pub typed: &'a str,
    /// Whether that is all there can be on a terminal's command line.
    pub clean: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Risk {
    pub what: String,
    /// The word that makes it risky, to match against what was agreed to.
    pub word: String,
    /// Never go ahead on a timer.
    pub must_answer: bool,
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

pub fn check(cmd: &Cmd, ctx: &Context) -> Option<Risk> {
    let risk = |what: String, word: &str| Some(Risk { what, word: word.to_lowercase(), must_answer: false });
    let certain = |what: String| Some(Risk { what, word: String::new(), must_answer: true });
    let class = ctx.window.map_or("", |w| w.class.as_str());
    let title = ctx.window.map_or("", |w| w.title.as_str());
    let terminal = is_terminal(class);
    // The question names the whole line, not just what this step adds to it.
    let line = |added: &str| {
        let line = format!("{}{added}", ctx.typed);
        // One Enter, at the end: what follows an earlier one goes to whatever that started.
        let one = line.strip_suffix('\n').filter(|l| !l.contains('\n'));
        if ctx.clean && one.is_some_and(is_read_only) {
            return None;
        }
        let typed = line.trim();
        certain(if typed.is_empty() { format!("Press Enter in {title}") } else { format!("Run `{typed}` in the terminal") })
    };
    match cmd {
        Cmd::Shell(command) if is_read_only(command) => None,
        Cmd::Shell(command) => certain(format!("Run `{command}`")),
        Cmd::Click { .. } => {
            let control = ctx.control?;
            risk(format!("Click “{}” in {title}", control.name), BUTTONS.find(&control.name)?.as_str())
        }
        // Enter in a terminal runs whatever was typed, which is `sh` by another name.
        Cmd::Key(key) if is_enter(key) && terminal => line("\n"),
        Cmd::Type(text) if text.contains('\n') && terminal => line(text),
        Cmd::Key(key) if is_enter(key) && !ctx.typed.trim().is_empty() && (CHAT.is_match(class) || CHAT.is_match(title)) => {
            risk(format!("Send “{}”", clip(ctx.typed)), "send")
        }
        Cmd::Type(text) if text.contains('\n') && (CHAT.is_match(class) || CHAT.is_match(title)) => risk(format!("Send “{}”", clip(text)), "send"),
        Cmd::Key(key) if key.to_ascii_lowercase().ends_with("delete") && FILES.is_match(class) => risk(format!("Delete the selected files in {title}"), "delete"),
        Cmd::Shortcut(name) => shortcut(name),
        _ => None,
    }
}

pub fn shortcut(description: &str) -> Option<Risk> {
    let word = SHORTCUTS.find(description)?.as_str().to_lowercase();
    Some(Risk { what: description.into(), word, must_answer: false })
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

fn clip(text: &str) -> String {
    let text = text.trim().replace('\n', " ");
    if text.chars().count() > 90 { format!("{}…", text.chars().take(89).collect::<String>()) } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dsl::parse, hypr::WorkspaceRef};

    fn window(class: &str, title: &str) -> Window {
        Window { address: String::new(), class: class.into(), title: title.into(), at: (0, 0), size: (9, 9), workspace: WorkspaceRef::default(), pid: 1, focus_order: 0, mapped: true, hidden: false }
    }

    fn asks(cmd: &str, class: &str, title: &str, typed: &str) -> bool {
        let w = window(class, title);
        check(&parse(cmd).unwrap().unwrap(), &Context { window: Some(&w), control: None, typed, clean: true }).is_some()
    }

    #[test]
    fn shell_waits_for_an_answer() {
        let ask = |line: &str| check(&parse(line).unwrap().unwrap(), &Context { window: None, control: None, typed: "", clean: true });
        assert!(ask("sh rm x").unwrap().must_answer);
        assert_eq!(ask("sh ls -la"), None);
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
        // As does what may be there already.
        let (w, cmd) = (window("foot", "~"), parse(r#"type "ls\n""#).unwrap().unwrap());
        assert!(check(&cmd, &Context { window: Some(&w), control: None, typed: "", clean: false }).is_some());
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
    }

    #[test]
    fn risky_shortcuts_ask() {
        assert!(shortcut("Close all windows").is_some());
        assert!(shortcut("Close window").is_none());
    }
}
