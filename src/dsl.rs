//! The one-line-per-action language the model answers in. Lines are short, so
//! they arrive sooner, and each one runs the moment its newline does.

use anyhow::{Result, bail};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A control from the list, `e12`.
    Id(String),
    /// A control by its visible name, for ones that aren't on screen yet.
    Name(String),
    /// Pixels in the screenshot.
    Point(f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    Window(String),
    Text(String),
    Gone(String),
    Change,
    Still,
    Millis(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    Circle(Target),
    Box(Target),
    Arrow(Option<Target>, Target),
    Text(Target),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Say(String),
    Open(String),
    Shortcut(String),
    Focus(String),
    Click { target: Target, button: crate::hands::Button, count: u32 },
    Hover(Target),
    Type(String),
    Key(String),
    Scroll { horizontal: bool, notches: i32, at: Option<Target> },
    Drag(Target, Target),
    Wait(Until),
    Look,
    Draw(Draw, String),
    Clear,
    Shell(String),
    Confirm(String),
    Ask(String),
    Done(String),
}

pub fn parse(line: &str) -> Result<Option<Cmd>> {
    use crate::hands::Button;
    let line = line.trim().trim_start_matches("- ").trim_matches('`').trim();
    if line.is_empty() {
        return Ok(None);
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let need = |what: &str| if rest.is_empty() { bail!("{verb} needs {what}") } else { Ok(rest.to_string()) };
    Ok(Some(match verb.to_ascii_lowercase().as_str() {
        "say" => Cmd::Say(rest.into()),
        "open" => Cmd::Open(unquote(&need("a name or address")?)),
        "shortcut" => Cmd::Shortcut(unquote(&need("a name")?)),
        "focus" => Cmd::Focus(unquote(&need("a window")?)),
        "click" => {
            let (target, tail) = target(rest)?;
            let has = |w: &str| tail.split_whitespace().any(|t| t == w);
            Cmd::Click {
                target,
                button: if has("right") { Button::Right } else if has("middle") { Button::Middle } else { Button::Left },
                count: if has("double") { 2 } else if has("triple") { 3 } else { 1 },
            }
        }
        "hover" => Cmd::Hover(target(rest)?.0),
        "type" => Cmd::Type(unescape(&unquote(&need("text")?))),
        "key" => Cmd::Key(need("a key")?),
        "scroll" => {
            let mut words = rest.split_whitespace();
            let (horizontal, sign) = match words.next() {
                Some("down") => (false, 1),
                Some("up") => (false, -1),
                Some("right") => (true, 1),
                Some("left") => (true, -1),
                _ => bail!("scroll needs a direction"),
            };
            let mut notches = 5;
            let mut at = None;
            let after = rest.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim());
            let after = match after.split_once(char::is_whitespace).unwrap_or((after, "")) {
                (n, tail) if n.parse::<i32>().is_ok() => {
                    notches = n.parse::<i32>().unwrap().clamp(1, 100);
                    tail.trim()
                }
                _ => after,
            };
            if !after.is_empty() {
                at = Some(target(after)?.0);
            }
            Cmd::Scroll { horizontal, notches: sign * notches, at }
        }
        "drag" => {
            let (from, tail) = target(rest)?;
            Cmd::Drag(from, target(tail.trim_start_matches("to "))?.0)
        }
        "wait" => Cmd::Wait(match rest.split_once(':') {
            Some(("window", p)) => Until::Window(unquote(p.trim())),
            Some(("text", p)) => Until::Text(unquote(p.trim())),
            Some(("gone", p)) => Until::Gone(unquote(p.trim())),
            _ => match rest {
                "change" => Until::Change,
                "still" | "" => Until::Still,
                n => match n.trim_end_matches("ms").parse::<u64>() {
                    Ok(ms) => Until::Millis(ms.min(10_000)),
                    Err(_) => bail!("wait needs window:, text:, gone:, change, still or milliseconds"),
                },
            },
        }),
        "look" => Cmd::Look,
        "circle" | "box" | "note" => {
            let (at, label) = target(rest)?;
            let shape = match verb.to_ascii_lowercase().as_str() {
                "circle" => Draw::Circle(at),
                "box" => Draw::Box(at),
                _ => Draw::Text(at),
            };
            Cmd::Draw(shape, unescape(&unquote(label)))
        }
        "arrow" => {
            let (first, tail) = target(rest)?;
            match tail.strip_prefix("to ") {
                Some(tail) => {
                    let (to, label) = target(tail)?;
                    Cmd::Draw(Draw::Arrow(Some(first), to), unescape(&unquote(label)))
                }
                None => Cmd::Draw(Draw::Arrow(None, first), unescape(&unquote(tail))),
            }
        }
        "clear" => Cmd::Clear,
        "sh" => Cmd::Shell(need("a command")?),
        "confirm" => Cmd::Confirm(need("what you're about to do")?),
        "ask" => Cmd::Ask(need("a question")?),
        "done" => Cmd::Done(unescape(rest)),
        // A stray sentence is worth showing, not worth another round trip.
        _ => Cmd::Say(line.into()),
    }))
}

/// Read one target off the front; returns what follows it.
fn target(text: &str) -> Result<(Target, &str)> {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('"') {
        let Some(end) = inner.find('"') else { bail!("missing closing quote") };
        return Ok((Target::Name(inner[..end].into()), inner[end + 1..].trim()));
    }
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    if word.len() > 1 && word.starts_with('e') && word[1..].bytes().all(|b| b.is_ascii_digit()) {
        return Ok((Target::Id(word.into()), rest.trim()));
    }
    // "640,360", "640, 360" and "(640,360)" all mean the same point.
    let open = text.trim_start_matches('(');
    if let Some((x, tail)) = open.split_once(',')
        && let Ok(x) = x.trim().parse::<f64>()
    {
        let tail = tail.trim_start();
        let end = tail.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(tail.len());
        if let Ok(y) = tail[..end].parse::<f64>() {
            return Ok((Target::Point(x, y), tail[end..].trim_start_matches(')').trim()));
        }
    }
    bail!("expected a control id, a quoted name or x,y but got {text:?}")
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s).to_string()
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => out.extend(['\\', other]),
                None => out.push('\\'),
            },
            (c, _) => out.push(c),
        }
    }
    out
}

/// Turns a stream of text fragments into finished lines.
#[derive(Default)]
pub struct Lines(String);

impl Lines {
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.0.push_str(text);
        let mut out = Vec::new();
        while let Some(i) = self.0.find('\n') {
            let line: String = self.0.drain(..=i).collect();
            if !line.trim().is_empty() && !line.trim().starts_with("```") {
                out.push(line.trim().to_string());
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.0).trim().to_string();
        (!line.is_empty() && !line.starts_with("```")).then_some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hands::Button;

    fn one(s: &str) -> Cmd {
        parse(s).unwrap().unwrap()
    }

    #[test]
    fn parses_actions() {
        assert_eq!(one("click e12"), Cmd::Click { target: Target::Id("e12".into()), button: Button::Left, count: 1 });
        assert_eq!(one("click 640,360 right"), Cmd::Click { target: Target::Point(640.0, 360.0), button: Button::Right, count: 1 });
        assert_eq!(one("click \"Save as\" double"), Cmd::Click { target: Target::Name("Save as".into()), button: Button::Left, count: 2 });
        assert_eq!(one(r#"type "a \"b\"\nc""#), Cmd::Type("a \"b\"\nc".into()));
        assert_eq!(one("type hello, world"), Cmd::Type("hello, world".into()));
        assert_eq!(one("scroll down 3 e4"), Cmd::Scroll { horizontal: false, notches: 3, at: Some(Target::Id("e4".into())) });
        assert_eq!(one("scroll up"), Cmd::Scroll { horizontal: false, notches: -5, at: None });
        assert_eq!(one("wait text:Compose"), Cmd::Wait(Until::Text("Compose".into())));
        assert_eq!(one("wait 300ms"), Cmd::Wait(Until::Millis(300)));
        assert_eq!(one("drag 10,20 to 30,40"), Cmd::Drag(Target::Point(10.0, 20.0), Target::Point(30.0, 40.0)));
        assert_eq!(one("circle e3 Click here"), Cmd::Draw(Draw::Circle(Target::Id("e3".into())), "Click here".into()));
        assert_eq!(one("arrow 1,2 to e3 Then this"), Cmd::Draw(Draw::Arrow(Some(Target::Point(1.0, 2.0)), Target::Id("e3".into())), "Then this".into()));
        assert_eq!(one("done"), Cmd::Done(String::new()));
        assert_eq!(parse("  ").unwrap(), None);
        assert_eq!(one("I'll click the button"), Cmd::Say("I'll click the button".into()));
        assert!(parse("click the button").is_err());
    }

    #[test]
    fn lines_run_as_soon_as_they_end() {
        let mut l = Lines::default();
        assert!(l.push("open you").is_empty());
        assert_eq!(l.push("tube.com\nwait win"), ["open youtube.com"]);
        assert_eq!(l.push("dow:YouTube\n```\ndone ok"), ["wait window:YouTube"]);
        assert_eq!(l.finish().as_deref(), Some("done ok"));
    }
}
