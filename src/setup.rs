//! `handsfree setup`: read the user's config, find a shortcut that's free in it,
//! and add two marked blocks to their Hyprland files.

use crate::{
    daemon, hypr, llm,
    omarchy::config::{self, Desktop, config_home, parse_chord, tilde},
    panel::pretty,
    plugin,
    settings::{Provider, Settings},
    voice,
};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::{
    io::Write,
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BEGIN: &str = "-- >>> handsfree begin";
const END: &str = "-- <<< handsfree end";
/// Tried in order; the first one nothing uses wins.
const CHORDS: &[&str] = &["SUPER + D", "SUPER + Y", "SUPER + I", "SUPER + ALT + D", "SUPER + CTRL + D", "SUPER + SHIFT + D", "SUPER + ALT + Y", "SUPER + CTRL + ALT + D"];

pub struct Options {
    pub key: Option<String>,
    pub replace: bool,
    pub dry_run: bool,
    pub voice: bool,
    pub browser: bool,
}

pub fn run(options: Options) -> Result<()> {
    let desktop = config::read()?;
    let custom = desktop.binds.iter().filter(|b| b.custom).count();
    println!("Read {} shortcuts ({custom} your own) from {} files in {:.0} ms.", desktop.binds.len(), desktop.files.len(), desktop.read_in.as_secs_f64() * 1000.0);
    for warning in &desktop.warnings {
        println!("  note: {warning}");
    }

    let mut settings = Settings::load()?;
    let (key, taken) = choose(&desktop, options.key.as_deref(), &settings.hotkey, options.replace)?;
    match &taken {
        Some(what) => println!("Shortcut: {}, replacing “{what}”", pretty(&key)),
        None => println!("Shortcut: {}, which nothing else uses", pretty(&key)),
    }
    match llm::choose(&settings.model) {
        Ok((_, how)) => println!("Model: {} through {how}", settings.model.name),
        Err(e) => println!("Model: {e}"),
    }
    settings.hotkey = key.clone();

    let program = program()?;
    let changes = [(hypr_file("bindings.lua")?, bind_line(&key, taken.is_some())), (hypr_file("autostart.lua")?, start_line(&program))];
    let mut edits = Vec::new();
    for (file, line) in &changes {
        let before = std::fs::read_to_string(file).with_context(|| format!("reading {}", tilde(&file.to_string_lossy())))?;
        let after = with_block(&before, line);
        println!("\n{}{}", tilde(&file.to_string_lossy()), if before == after { " already has this" } else { " gets" });
        println!("  {BEGIN}\n  {line}\n  {END}");
        if before != after {
            edits.push((file.clone(), before, after));
        }
    }
    // Chromium browsers keep page controls to themselves without this. Reading
    // them is several times faster than looking at pictures.
    if options.browser {
        for file in browser_flags() {
            let before = std::fs::read_to_string(&file).unwrap_or_default();
            if before.contains("--force-renderer-accessibility") {
                continue;
            }
            let after = with_flag(&before);
            println!("\n{} gets\n  {FLAG_NOTE}\n  {FLAG}", tilde(&file.to_string_lossy()));
            edits.push((file, before, after));
        }
    }
    println!("\nThe Handsfree app goes in the app launcher{}", if plugin::shell_present() { ", with a plugin for its icon in the Omarchy bar" } else { "" });
    if options.voice && !voice::installed() || voice::outdated() {
        println!("\nSpeech models: up to 290 MB into {}", tilde(&voice::model_dir().to_string_lossy()));
    }
    if options.dry_run {
        println!("\nNothing was changed. Run without --dry-run to apply this.");
        return Ok(());
    }
    if options.voice || voice::outdated() {
        voice::install()?;
    }
    apply(&edits, true)?;
    settings.save()?;
    plugin::install(&program)?;
    if edits.iter().any(|(f, ..)| f.extension().is_some_and(|e| e == "conf")) {
        println!("Restart your browser once so it shares its pages' controls.");
    }
    if !voice::installed() {
        println!("Voice is off. `handsfree setup --voice` adds it.");
    }
    // Autostart only counts from the next login, and an older copy may be running.
    quit_running();
    start_running().context("your config is ready, but handsfree didn't start; run `handsfree daemon` to see why")?;
    if settings.model.provider == Provider::Nobody {
        println!("\nOne thing left: open Handsfree from the app launcher and choose who answers. Then press {} and say or type what you want.", pretty(&key));
    } else {
        println!("\nReady: press {}, or open Handsfree from the app launcher for its settings.", pretty(&key));
    }
    Ok(())
}

fn hypr_file(name: &str) -> Result<PathBuf> {
    Ok(config::hyprland_lua().parent().context("no Hyprland config folder")?.join(name))
}

fn bind_line(key: &str, taken: bool) -> String {
    let call = if taken { "o.rebind" } else { "o.bind" };
    format!("{call}({}, \"Handsfree\", hl.dsp.global(\"handsfree:toggle\"))", hypr::lua_string(key))
}

fn start_line(program: &str) -> String {
    format!("o.launch_on_start({})", hypr::lua_string(&format!("{program} daemon")))
}

/// Have Hyprland run handsfree in the background, and wait until it answers.
pub fn start_running() -> Result<()> {
    if answers() {
        let state = daemon::Line::open(&json!({"cmd": "state"})).and_then(daemon::Line::at_once).and_then(|mut l| l.next());
        if matches!(state, Ok(Some(s)) if s["version"] == env!("CARGO_PKG_VERSION")) {
            return Ok(());
        }
        // Left running from before an update.
        quit_running();
    }
    hypr::exec(&format!("{} daemon", program()?))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !answers() {
        if Instant::now() > deadline {
            bail!("handsfree didn't start");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// How a shortcut is written, and what it does now if it's taken.
pub fn conflict(key: &str) -> Result<(String, Option<String>)> {
    choose(&config::read()?, Some(key), "", true)
}

/// Move handsfree to another shortcut. The caller has settled any conflict.
pub fn change_hotkey(key: &str) -> Result<()> {
    let (key, taken) = conflict(key)?;
    // Only our own block changes, and a refusal puts it back, so no backup.
    edit("bindings.lua", |text| with_block(text, &bind_line(&key, taken.is_some())))?;
    let mut settings = Settings::load()?;
    settings.hotkey = key;
    settings.save()
}

pub fn starts_at_login() -> bool {
    hypr_file("autostart.lua").and_then(|f| Ok(std::fs::read_to_string(f)?)).is_ok_and(|t| t.contains(BEGIN))
}

pub fn set_starts_at_login(on: bool) -> Result<()> {
    let line = start_line(&program()?);
    edit("autostart.lua", |text| if on { with_block(text, &line) } else { without_block(text) })
}

fn edit(name: &str, change: impl Fn(&str) -> String) -> Result<()> {
    let file = hypr_file(name)?;
    let before = std::fs::read_to_string(&file).with_context(|| format!("reading {}", tilde(&file.to_string_lossy())))?;
    let after = change(&before);
    if before == after { Ok(()) } else { apply(&[(file, before, after)], false) }
}

fn answers() -> bool {
    crate::daemon::socket_path().is_ok_and(|p| UnixStream::connect(p).is_ok())
}

/// End the handsfree that's running in this session, if there is one.
pub fn quit_running() {
    let Ok(Ok(mut stream)) = crate::daemon::socket_path().map(UnixStream::connect) else { return };
    let mut who = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // Safe: `who` is as large as `size` says, and outlives the call.
    unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut size) };
    let running = || who.pid > 0 && std::fs::read_to_string(format!("/proc/{}/comm", who.pid)).is_ok_and(|name| name.trim() == "handsfree");
    let _ = stream.write_all(b"{\"cmd\":\"quit\"}\n");
    // It puts the microphone and headset back first, and gives up on that after a while.
    let deadline = Instant::now() + Duration::from_secs(10);
    while running() {
        if Instant::now() > deadline {
            // Stuck. The next one puts back what it couldn't.
            // Safe: it's still the same program, as checked just now.
            unsafe { libc::kill(who.pid, libc::SIGKILL) };
            std::thread::sleep(Duration::from_millis(100));
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn uninstall() -> Result<()> {
    let dir = config::hyprland_lua().parent().context("no Hyprland config folder")?.to_path_buf();
    let mut edits = Vec::new();
    for name in ["bindings.lua", "autostart.lua"] {
        let file = dir.join(name);
        let before = std::fs::read_to_string(&file)?;
        let after = without_block(&before);
        if after != before {
            println!("Taking handsfree out of {}", tilde(&file.to_string_lossy()));
            edits.push((file, before, after));
        }
    }
    for file in browser_flags() {
        let before = std::fs::read_to_string(&file)?;
        let after = before.replace(&format!("{FLAG_NOTE}\n{FLAG}\n"), "");
        if after != before {
            println!("Taking the accessibility flag out of {}", tilde(&file.to_string_lossy()));
            edits.push((file, before, after));
        }
    }
    if edits.is_empty() {
        println!("handsfree isn't in your config.");
    }
    apply(&edits, true)?;
    quit_running();
    plugin::uninstall()?;
    println!("Your settings are still in {}.", tilde(&config_home().join("handsfree").to_string_lossy()));
    if voice::installed() {
        println!("The speech model is still in {}.", tilde(&voice::model_dir().to_string_lossy()));
    }
    Ok(())
}

const FLAG: &str = "--force-renderer-accessibility";
const FLAG_NOTE: &str = "# handsfree: share page controls, so it can read instead of look";

/// Flag files of the Chromium browsers on this machine. Their launchers skip
/// comment lines.
fn browser_flags() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(config_home()) else { return vec![] };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            name.strip_suffix("-flags.conf").is_some_and(|b| ["brave", "chrom", "google-chrome", "microsoft-edge", "vivaldi", "helium"].iter().any(|k| b.starts_with(k)))
        })
        .collect();
    files.sort();
    files
}

fn with_flag(text: &str) -> String {
    let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    format!("{text}{gap}{FLAG_NOTE}\n{FLAG}\n")
}

/// Pick a shortcut. Returns what it replaces, if the user allowed that.
fn choose(desktop: &Desktop, asked: Option<&str>, current: &str, replace: bool) -> Result<(String, Option<String>)> {
    let user = |key: &str| {
        desktop.using(key).filter(|b| b.description != "Handsfree").map(|b| if b.description.is_empty() { b.source.clone() } else { b.description.clone() })
    };
    if let Some(key) = asked {
        let (mods, _) = parse_chord(key).with_context(|| format!("{key:?} isn't a shortcut; write it like \"SUPER + D\""))?;
        if mods & !1 == 0 {
            bail!("{} would take a key you type with; add SUPER, CTRL or ALT", pretty(key));
        }
        return match user(key) {
            Some(what) if !replace => bail!("{} is already “{what}”. Pick another, or add --replace to take it over", pretty(key)),
            taken => Ok((pretty(key), taken)),
        };
    }
    if !current.is_empty() && user(current).is_none() {
        return Ok((current.to_string(), None));
    }
    let free = CHORDS.iter().find(|c| user(c).is_none());
    Ok((free.context("every shortcut handsfree would suggest is taken; choose one with --key")?.to_string(), None))
}

/// How Hyprland should start us: by full path, since folders like ~/.cargo/bin
/// are often on a terminal's PATH and not on Hyprland's.
pub fn program() -> Result<String> {
    let me = std::env::current_exe()?;
    if me.parent().is_some_and(|d| d == Path::new("/usr/bin") || d == Path::new("/usr/local/bin")) {
        return Ok("handsfree".into());
    }
    Ok(format!("'{}'", me.to_string_lossy().replace('\'', "'\\''")))
}

fn without_block(text: &str) -> String {
    let (Some(start), Some(end)) = (text.find(BEGIN), text.find(END)) else { return text.to_string() };
    if end < start {
        return text.to_string();
    }
    let head = text[..start].trim_end_matches('\n');
    let tail = text[end + END.len()..].trim_start_matches('\n');
    match (head.is_empty(), tail.is_empty()) {
        (true, _) => tail.to_string(),
        (false, true) => format!("{head}\n"),
        (false, false) => format!("{head}\n\n{tail}"),
    }
}

fn with_block(text: &str, line: &str) -> String {
    let block = format!("{BEGIN}\n{line}\n{END}");
    // Replace in place, so running setup again never moves or repeats it.
    if let (Some(start), Some(end)) = (text.find(BEGIN), text.find(END))
        && start < end
    {
        return format!("{}{block}{}", &text[..start], &text[end + END.len()..]);
    }
    let head = text.trim_end();
    if head.is_empty() { format!("{block}\n") } else { format!("{head}\n\n{block}\n") }
}

/// Write the files, have Hyprland check them, and put them back if it objects.
fn apply(edits: &[(PathBuf, String, String)], back_up: bool) -> Result<()> {
    if edits.is_empty() {
        return Ok(());
    }
    let errors_before = config_errors();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    for (file, before, after) in edits {
        if !back_up {
            write(file, after)?;
            continue;
        }
        let mut backup = PathBuf::from(format!("{}.bak.{stamp}", file.display()));
        while backup.exists() {
            backup.as_mut_os_string().push("a");
        }
        std::fs::write(&backup, before).with_context(|| format!("backing up to {}", backup.display()))?;
        write(file, after)?;
        println!("Backed up {} to {}", tilde(&file.to_string_lossy()), backup.file_name().unwrap().to_string_lossy());
    }
    let Some(before) = errors_before else { return Ok(()) };
    let _ = hypr::request("reload");
    std::thread::sleep(std::time::Duration::from_millis(400));
    let after = config_errors().unwrap_or_default();
    if after != before && !after.is_empty() {
        for (file, before, _) in edits {
            write(file, before)?;
        }
        let _ = hypr::request("reload");
        bail!("Hyprland didn't accept the change, so your files are back as they were:\n{after}");
    }
    Ok(())
}

/// Through symlinks, since dotfile managers link these files.
fn write(file: &Path, text: &str) -> Result<()> {
    let real = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let temp = real.with_extension("handsfree-new");
    std::fs::write(&temp, text)?;
    if let Ok(meta) = std::fs::metadata(&real) {
        std::fs::set_permissions(&temp, meta.permissions())?;
    }
    std::fs::rename(&temp, &real).with_context(|| format!("writing {}", real.display()))
}

fn config_errors() -> Option<String> {
    let text = hypr::request("configerrors").ok()?;
    let text = text.trim();
    Some(if text == "no errors" { String::new() } else { text.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omarchy::config::{Action, Bind};

    fn desktop(taken: &[&str]) -> Desktop {
        let bind = |c: &&str| {
            let (mods, key) = parse_chord(c).unwrap();
            Bind { mods, key, description: format!("uses {c}"), action: Action::Press, source: "x:1".into(), custom: false, release: false }
        };
        Desktop { binds: taken.iter().map(bind).collect(), ..Default::default() }
    }

    #[test]
    fn picks_the_first_free_shortcut() {
        assert_eq!(choose(&desktop(&[]), None, "", false).unwrap().0, "SUPER + D");
        assert_eq!(choose(&desktop(&["SUPER + D", "SUPER + y"]), None, "", false).unwrap().0, "SUPER + I");
        assert_eq!(choose(&desktop(&["SUPER + D"]), None, "SUPER + Z", false).unwrap().0, "SUPER + Z", "keeps the one already set");
        assert!(choose(&desktop(CHORDS), None, "", false).is_err());
    }

    #[test]
    fn never_takes_a_used_shortcut_without_being_told() {
        let d = desktop(&["SUPER + K"]);
        assert!(choose(&d, Some("super+k"), "", false).unwrap_err().to_string().contains("uses SUPER + K"));
        assert_eq!(choose(&d, Some("super+k"), "", true).unwrap(), ("SUPER + K".into(), Some("uses SUPER + K".into())));
        assert!(choose(&d, Some("SHIFT + A"), "", true).is_err(), "typing keys are off limits");
    }

    #[test]
    fn the_browser_flag_comes_back_out() {
        let before = "--ozone-platform=wayland\n";
        assert_eq!(with_flag(before).replace(&format!("{FLAG_NOTE}\n{FLAG}\n"), ""), before);
        assert!(with_flag("--a").starts_with("--a\n#"));
    }

    #[test]
    fn blocks_go_in_once_and_come_out_clean() {
        let original = "-- mine\no.bind(\"SUPER + K\", \"K\", \"k\")\n";
        let once = with_block(original, "one");
        let twice = with_block(&once, "two");
        assert_eq!(once.matches(BEGIN).count(), 1);
        assert_eq!(twice, once.replace("\none\n", "\ntwo\n"));
        assert_eq!(without_block(&twice), original);
        let followed = format!("{twice}\n-- later\n");
        assert_eq!(without_block(&followed), format!("{original}\n-- later\n"));
        assert_eq!(without_block(&with_block("", "x")), "");
    }
}
