//! What handsfree read from this machine, for the panel in the bar and for
//! `handsfree config`.

use crate::{
    hypr, llm,
    omarchy::{
        apps,
        config::{Action, Desktop, chord_name, home, parse_chord, tilde},
        theme,
    },
    settings::{self, Settings},
    ui::paint::{Panel, Row},
};

fn row(left: impl Into<String>, right: impl Into<String>, note: impl Into<String>) -> Row {
    Row { left: left.into(), right: right.into(), note: note.into() }
}

/// `bindings.lua:63` says enough on one line; the folder is in "Files read".
fn short(source: &str) -> String {
    source.rsplit('/').next().unwrap_or(source).to_string()
}

pub fn build(desktop: &Desktop, settings: &Settings) -> Panel {
    let mut sections = Vec::new();
    if !desktop.warnings.is_empty() {
        sections.push(("Problems".to_string(), desktop.warnings.iter().map(|w| row("", w, "")).collect()));
    }

    let hotkey = if settings.hotkey.is_empty() { "not set, run `handsfree setup`".into() } else { pretty(&settings.hotkey) };
    let model = match llm::choose(&settings.model) {
        Ok((_, how)) => how,
        Err(e) => e.to_string(),
    };
    let confirm = match settings.safety.confirm_seconds {
        0 => "waits for your answer".to_string(),
        n => format!("goes ahead after {n}s unless you say no"),
    };
    sections.push((
        "handsfree".into(),
        vec![
            row("Shortcut", hotkey, ""),
            row("Model", format!("{}, {} effort", settings.model.name, settings.model.effort), ""),
            row("Through", model, ""),
            row("Voice", if crate::voice::installed() { "ready, runs on this machine" } else { "off, `handsfree setup --voice` adds it" }, ""),
            row("Risky actions", confirm, ""),
            row("Never looks at", settings.privacy.never_look_at.join(", "), ""),
            row("Settings file", tilde(&settings::path().to_string_lossy()), ""),
        ],
    ));

    let theme = theme::current();
    let option = |name: &str| desktop.option(name).filter(|v| !v.is_empty()).unwrap_or("default").to_string();
    let mut yours = vec![
        row("Theme", theme.name, ""),
        row("Font", theme.font, ""),
        row("Keyboard layout", option("input.kb_layout"), ""),
        row("Keyboard options", option("input.kb_options"), ""),
    ];
    if let Ok(monitors) = hypr::monitors() {
        yours.extend(monitors.iter().map(|m| row("Monitor", format!("{} {}x{} at {}x", m.name, m.width, m.height, m.scale), "")));
    }
    yours.extend(apps::defaults().into_iter().map(|(k, v)| row(format!("Default {k}"), v, "")));
    sections.push(("Your setup".into(), yours));

    let bind = |b: &crate::omarchy::config::Bind| {
        let what = if b.description.is_empty() {
            match &b.action {
                Action::Exec(c) => c.clone(),
                Action::Dispatch(d) => d.clone(),
                Action::Press => "(no description)".into(),
            }
        } else {
            b.description.clone()
        };
        row(b.chord(), what, short(&b.source))
    };
    let (mine, stock): (Vec<_>, Vec<_>) = desktop.binds.iter().partition(|b| b.custom);
    if !mine.is_empty() {
        sections.push((format!("Shortcuts you added ({})", mine.len()), mine.into_iter().map(bind).collect()));
    }
    sections.push((format!("Omarchy's shortcuts ({})", stock.len()), stock.into_iter().map(bind).collect()));
    sections.push((format!("Hyprland options ({})", desktop.options.len()), desktop.options.iter().map(|(k, v)| row(k, v, "")).collect()));
    sections.push((
        format!("Files read in {:.0} ms", desktop.read_in.as_secs_f64() * 1000.0),
        desktop.files.iter().map(|f| row("", tilde(&f.to_string_lossy()), "")).collect(),
    ));
    Panel { sections }
}

pub fn pretty(chord: &str) -> String {
    parse_chord(chord).map_or_else(|| chord.to_string(), |(mods, key)| chord_name(mods, &key))
}

/// The same thing as plain text, for a terminal or a pipe.
pub fn text(panel: &Panel, filter: &str) -> String {
    let words: Vec<String> = filter.to_lowercase().split_whitespace().map(String::from).collect();
    let mut out = String::new();
    for (title, rows) in &panel.sections {
        let rows: Vec<&Row> = rows.iter().filter(|r| r.matches(title, &words)).collect();
        if rows.is_empty() {
            continue;
        }
        let width = rows.iter().map(|r| r.left.chars().count()).max().unwrap_or(0);
        out.push_str(&format!("{title}\n"));
        for r in rows {
            let gap = if width > 0 { "  " } else { "" };
            let note = if r.note.is_empty() { String::new() } else { format!("  [{}]", r.note) };
            out.push_str(format!("  {:width$}{gap}{}{note}", r.left, r.right).trim_end());
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// For scripts.
pub fn json(desktop: &Desktop) -> serde_json::Value {
    let home = home();
    serde_json::json!({
        "home": home,
        "files": desktop.files,
        "warnings": desktop.warnings,
        "options": desktop.options,
        "defaults": apps::defaults().into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "theme": theme::current().name,
        "binds": desktop.binds.iter().map(|b| serde_json::json!({
            "keys": b.chord(),
            "description": b.description,
            "action": match &b.action {
                Action::Exec(c) => serde_json::json!({"exec": c}),
                Action::Dispatch(d) => serde_json::json!({"dispatch": d}),
                Action::Press => serde_json::json!("press"),
            },
            "source": b.source,
            "custom": b.custom,
        })).collect::<Vec<_>>(),
    })
}
