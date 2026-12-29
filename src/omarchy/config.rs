//! Reads the user's Omarchy setup: evaluates their Hyprland Lua config the way
//! the compositor does, so custom and removed shortcuts come out right, then
//! reconciles the result with what the running compositor reports.

use crate::hypr;
use anyhow::{Context, Result, anyhow};
use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Table, VmState};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// A shell command.
    Exec(String),
    /// A Lua dispatcher expression the compositor runs as is.
    Dispatch(String),
    /// A function that depends on live state: only pressing the keys is faithful.
    Press,
}

#[derive(Clone, Debug)]
pub struct Bind {
    pub mods: u32,
    pub key: String,
    pub description: String,
    pub action: Action,
    /// `file:line`, or "live" when only the compositor knows about it.
    pub source: String,
    /// Written in the user's own config rather than Omarchy's defaults.
    pub custom: bool,
    pub release: bool,
}

impl Bind {
    pub fn chord(&self) -> String {
        chord_name(self.mods, &self.key)
    }

    /// Shortcuts that make sense to look up or run by name.
    pub fn runnable(&self) -> bool {
        !self.description.is_empty()
            && !self.release
            && !self.key.starts_with("mouse")
            && !self.key.starts_with("switch:")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Desktop {
    pub binds: Vec<Bind>,
    /// Flattened `hl.config` values, e.g. `input.kb_layout`.
    pub options: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub files: Vec<PathBuf>,
    pub read_in: Duration,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

pub fn config_home() -> PathBuf {
    env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"))
}

pub fn state_home() -> PathBuf {
    env_dir("XDG_STATE_HOME").unwrap_or_else(|| home().join(".local/state"))
}

pub fn omarchy_path() -> PathBuf {
    env_dir("OMARCHY_PATH").unwrap_or_else(|| "/usr/share/omarchy".into())
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn hyprland_lua() -> PathBuf {
    config_home().join("hypr/hyprland.lua")
}

/// Read the config files, then check them against the live compositor if there is one.
pub fn read() -> Result<Desktop> {
    let started = Instant::now();
    let mut desktop = read_files(&hyprland_lua())?;
    match hypr::binds() {
        Ok(live) => reconcile(&mut desktop, &live),
        Err(e) => desktop.warnings.push(format!("Hyprland isn't reachable, so only the files were read: {e}")),
    }
    desktop.read_in = started.elapsed();
    Ok(desktop)
}

pub fn read_files(entry: &Path) -> Result<Desktop> {
    let source = std::fs::read(entry).with_context(|| format!("reading {}", entry.display()))?;
    // `debug` is needed to know which line wrote a bind; the shim removes
    // everything that could write files or start programs before user code runs.
    let lua = unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) };
    let deadline = Instant::now() + Duration::from_secs(3);
    lua.set_hook(HookTriggers::new().every_nth_instruction(20_000), move |_, _| {
        if Instant::now() > deadline {
            return Err(mlua::Error::runtime("config took too long to evaluate"));
        }
        Ok(VmState::Continue)
    })?;
    lua.load(include_str!("shim.lua")).set_name("=handsfree").exec()?;

    let mut desktop = Desktop::default();
    // A mistake halfway down shouldn't lose the binds above it.
    if let Err(e) = lua.load(source).set_name(format!("@{}", entry.display())).exec() {
        let text = e.to_string();
        desktop.warnings.push(format!("{}: {}", entry.display(), text.lines().next().unwrap_or("error")));
    }
    let (binds, options): (Vec<Table>, Table) = lua
        .globals()
        .get::<mlua::Function>("__handsfree_finish")?
        .call(())
        .map_err(|e| anyhow!("collecting binds: {e}"))?;

    let mine = config_home();
    for b in binds {
        let file: String = b.get("file")?;
        let text: String = b.get("text")?;
        let kind: String = b.get("kind")?;
        let custom = Path::new(&file).starts_with(&mine);
        let path = PathBuf::from(&file);
        if !file.is_empty() && !desktop.files.contains(&path) {
            desktop.files.push(path);
        }
        desktop.binds.push(Bind {
            mods: b.get("mods")?,
            key: b.get("key")?,
            description: b.get("description")?,
            action: match kind.as_str() {
                "exec" => Action::Exec(text),
                "dispatch" => Action::Dispatch(text),
                _ => Action::Press,
            },
            source: format!("{}:{}", tilde(&file), b.get::<i64>("line")?),
            custom,
            release: b.get("release")?,
        });
    }
    for pair in options.pairs::<String, String>() {
        let (k, v) = pair?;
        desktop.options.insert(k, v);
    }
    Ok(desktop)
}

/// The compositor is the authority on which binds exist; the files are the
/// authority on what they do.
fn reconcile(desktop: &mut Desktop, live: &[hypr::LiveBind]) {
    let mut unmatched: Vec<&hypr::LiveBind> = live.iter().filter(|b| b.submap.is_empty()).collect();
    let before = desktop.binds.len();
    desktop.binds.retain(|b| {
        let found = unmatched.iter().position(|l| {
            l.modmask == b.mods && l.description == b.description && same_key(l, &b.key)
        });
        found.map(|i| unmatched.remove(i)).is_some()
    });
    let stale = before - desktop.binds.len();
    if stale > 0 {
        desktop.warnings.push(format!(
            "{stale} shortcut(s) in the files aren't active in Hyprland; run `hyprctl reload` if you just edited them"
        ));
    }
    for l in unmatched {
        let key = if l.keycode > 0 { format!("code:{}", l.keycode) } else { l.key.clone() };
        desktop.binds.push(Bind {
            mods: l.modmask,
            key,
            description: l.description.clone(),
            action: Action::Press,
            source: "live".into(),
            custom: true,
            release: l.release,
        });
    }
}

fn same_key(live: &hypr::LiveBind, key: &str) -> bool {
    match key.strip_prefix("code:") {
        Some(code) => code.parse() == Ok(live.keycode),
        None => live.key.eq_ignore_ascii_case(key),
    }
}

pub fn tilde(path: &str) -> String {
    match path.strip_prefix(&*home().to_string_lossy()) {
        Some(rest) => format!("~{rest}"),
        None => path.to_string(),
    }
}

const MODS: [(u32, &str); 4] = [(64, "SUPER"), (4, "CTRL"), (8, "ALT"), (1, "SHIFT")];

/// Parse `SUPER + SHIFT + D` into a modifier mask and key.
pub fn parse_chord(chord: &str) -> Option<(u32, String)> {
    let mut parts: Vec<&str> = chord.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let key = parts.pop()?.to_string();
    let mut mods = 0;
    for part in parts {
        mods |= match part.to_ascii_uppercase().as_str() {
            "SUPER" | "WIN" | "META" | "LOGO" | "CMD" => 64,
            "CTRL" | "CONTROL" => 4,
            "ALT" => 8,
            "SHIFT" => 1,
            _ => return None,
        };
    }
    Some((mods, key))
}

pub fn chord_name(mods: u32, key: &str) -> String {
    let mut out: Vec<String> =
        MODS.iter().filter(|(bit, _)| mods & bit != 0).map(|(_, name)| name.to_string()).collect();
    // The number row is bound by keycode so it works on every layout.
    let key = match key.strip_prefix("code:").and_then(|c| c.parse::<u32>().ok()) {
        Some(code @ 10..=18) => (code - 9).to_string(),
        Some(19) => "0".into(),
        Some(20) => "MINUS".into(),
        Some(21) => "EQUAL".into(),
        Some(34) => "[".into(),
        Some(35) => "]".into(),
        Some(49) => "GRAVE".into(),
        _ => key.to_uppercase(),
    };
    out.push(key);
    out.join(" + ")
}

impl Desktop {
    /// Which shortcut, if any, already uses this chord?
    pub fn using(&self, chord: &str) -> Option<&Bind> {
        let (mods, key) = parse_chord(chord)?;
        let digit = key.parse::<u32>().ok().filter(|_| key.len() == 1).map(|d| format!("code:{}", if d == 0 { 19 } else { d + 9 }));
        self.binds.iter().find(|b| {
            b.mods == mods && (b.key.eq_ignore_ascii_case(&key) || Some(&b.key) == digit.as_ref())
        })
    }

    pub fn by_name(&self, name: &str) -> Option<&Bind> {
        let name = name.trim();
        self.binds.iter().find(|b| b.runnable() && b.description.eq_ignore_ascii_case(name))
    }

    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(lua: &str) -> Desktop {
        let dir = std::env::temp_dir().join(format!("handsfree-cfg-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hyprland.lua");
        std::fs::write(&file, lua).unwrap();
        let d = read_files(&file).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        d
    }

    #[test]
    fn records_commands_expressions_and_live_functions() {
        let d = eval(
            r#"
            hl.bind("SUPER + T", hl.dsp.exec_cmd("foot"), { description = "Terminal" })
            hl.bind("SUPER + code:12", function() hl.dispatch(hl.dsp.focus({ workspace = "3" })) end, { description = "Workspace 3" })
            hl.bind("SUPER + Z", function() if hl.get_active_window() then hl.dispatch(hl.dsp.window.close()) end end, { description = "Depends" })
            "#,
        );
        assert_eq!(d.binds[0].action, Action::Exec("foot".into()));
        assert_eq!(d.binds[1].action, Action::Dispatch(r#"hl.dsp.focus({ workspace = "3" })"#.into()));
        assert_eq!(d.binds[1].chord(), "SUPER + 3");
        assert_eq!(d.binds[2].action, Action::Press);
        assert!(d.binds[0].source.ends_with("hyprland.lua:2"));
    }

    #[test]
    fn unbind_and_rebind_leave_only_the_last_word() {
        let d = eval(
            r#"
            hl.bind("SUPER + SHIFT + B", hl.dsp.exec_cmd("chromium"), { description = "Browser" })
            hl.unbind("SHIFT + SUPER + b")
            hl.bind("SUPER + SHIFT + B", hl.dsp.exec_cmd("firefox"), { description = "Browser" })
            "#,
        );
        assert_eq!(d.binds.len(), 1);
        assert_eq!(d.using("super+shift+b").unwrap().action, Action::Exec("firefox".into()));
    }

    #[test]
    fn reading_never_writes_or_runs_anything() {
        let marker = std::env::temp_dir().join(format!("handsfree-marker-{}", std::process::id()));
        let m = marker.display();
        let d = eval(&format!(
            r#"
            os.execute("touch {m}")
            local p = io.popen("touch {m}") if p then p:close() end
            local f = io.open("{m}", "w") if f then f:write("x") f:close() end
            hl.exec_cmd("touch {m}")
            hl.on("hyprland.start", function() hl.exec_cmd("touch {m}") end)
            hl.bind("SUPER + X", hl.dsp.exec_cmd("touch {m}"), {{ description = "Touch" }})
            "#
        ));
        assert!(!marker.exists());
        assert_eq!(d.binds.len(), 1);
    }

    #[test]
    fn survives_errors_and_endless_loops() {
        let d = eval("hl.bind('SUPER + A', hl.dsp.exec_cmd('a'), { description = 'A' })\nerror('boom')");
        assert_eq!((d.binds.len(), d.warnings.len()), (1, 1));
        let d = eval("hl.bind('SUPER + A', hl.dsp.exec_cmd('a'), { description = 'A' })\nwhile true do end");
        assert_eq!((d.binds.len(), d.warnings.len()), (1, 1));
    }
}
