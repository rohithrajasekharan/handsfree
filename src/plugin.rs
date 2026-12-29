//! handsfree in the Omarchy shell: the bar widget, the app launcher entry, and
//! where the icon sits.

use crate::omarchy::config::{config_home, home, omarchy_path};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Place {
    #[default]
    Off,
    Left,
    Center,
    Right,
}

/// The same for everyone, and for good: it's what plugins.omarchy.org knows it by.
pub const ID: &str = "rohith.handsfree";

fn dir() -> PathBuf {
    config_home().join("omarchy/plugins").join(ID)
}

/// Added with `omarchy plugin add`, which then updates and removes it.
pub fn from_repository() -> bool {
    dir().join(".git").exists()
}

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map_or_else(|| home().join(".local/share"), PathBuf::from)
}

pub fn shell_present() -> bool {
    omarchy_path().join("shell/shell.qml").is_file()
}

/// Where the widget goes inside the plugin. Until it restarts, the shell
/// remembers a file's code and a folder's files by name, so different code
/// needs a different folder to show up.
fn folder(widget: &str) -> String {
    let hash = widget.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    format!("{}-{hash:08x}", env!("CARGO_PKG_VERSION"))
}

fn files(program: &str, plugin: bool) -> Vec<(PathBuf, String)> {
    let mut files = vec![
        (
            data_home().join("applications/handsfree.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Handsfree\nComment=Say or type what you want and it happens on your desktop\nExec={} app\nIcon=handsfree\nTerminal=false\nCategories=Utility;\nKeywords=voice;assistant;computer use;claude;\nStartupWMClass=handsfree\n",
                // Desktop files quote with double quotes, not single ones.
                if program.starts_with('\'') { format!("\"{}\"", program.trim_matches('\'')) } else { program.into() }
            ),
        ),
        (data_home().join("icons/hicolor/scalable/apps/handsfree.svg"), include_str!("../assets/handsfree.svg").into()),
    ];
    if plugin {
        let dir = dir();
        // Both the shell command and the QML string it sits in need it quoted.
        let in_qml = program.replace('\\', "\\\\").replace('"', "\\\"");
        let widget = include_str!("../plugin/BarWidget.qml").replacen("string program: \"\"", &format!("string program: \"{in_qml}\""), 1);
        let words = include_str!("../plugin/i18n/en.json");
        let folder = folder(&format!("{widget}{words}"));
        // Last, since it names the others.
        let manifest = include_str!("../manifest.json").replace("\"plugin/BarWidget.qml\"", &format!("\"{folder}/BarWidget.qml\""));
        files.push((dir.join(&folder).join("BarWidget.qml"), widget));
        files.push((dir.join(&folder).join("i18n/en.json"), words.into()));
        files.push((dir.join("manifest.json"), manifest));
    }
    files
}

/// Write what's missing or out of date. Says whether anything was.
pub fn install(program: &str) -> Result<bool> {
    write(program, shell_present() && !from_repository())
}

/// The same after an update or a move, without bringing back a plugin that was removed.
pub fn refresh(program: &str) -> Result<bool> {
    write(program, shell_present() && !from_repository() && dir().join("manifest.json").exists())
}

fn write(program: &str, plugin: bool) -> Result<bool> {
    let mut changed = false;
    let files = files(program, plugin);
    for (path, text) in &files {
        if std::fs::read_to_string(path).is_ok_and(|now| now == *text) {
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        changed = true;
    }
    if plugin {
        remove_widgets(|folder| !files.iter().any(|(f, _)| f.starts_with(folder)));
    }
    if changed && plugin {
        // The shell also watches this folder; this makes it sure and quick.
        let _ = Command::new("omarchy-shell").args(["shell", "rescanPlugins"]).output();
    }
    Ok(changed)
}

/// Take out widget folders, which are all named after a version.
fn remove_widgets(which: impl Fn(&Path) -> bool) {
    for entry in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit()) && which(&entry.path()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub fn uninstall() -> Result<()> {
    if place() != Place::Off {
        set_place(Place::Off)?;
    }
    let ours = !from_repository();
    for (path, _) in files("", ours) {
        let _ = std::fs::remove_file(path);
    }
    if !ours {
        println!("The plugin is still there; `omarchy plugin remove {ID}` takes it out.");
        return Ok(());
    }
    remove_widgets(|_| true);
    // Only when nothing else is in it.
    let _ = std::fs::remove_dir(dir());
    Ok(())
}

pub fn place() -> Place {
    std::fs::read(config_home().join("omarchy/shell.json")).ok().and_then(|t| serde_json::from_slice(&t).ok()).map_or(Place::Off, |v| find(&v, ID))
}

fn find(shell: &Value, id: &str) -> Place {
    let has = |section: &str| {
        shell["bar"]["layout"][section].as_array().is_some_and(|all| all.iter().any(|w| w.as_str() == Some(id) || w["id"] == id))
    };
    if has("left") {
        Place::Left
    } else if has("center") || has("centerBegin") || has("centerEnd") {
        Place::Center
    } else if has("right") || has("tray") {
        Place::Right
    } else {
        Place::Off
    }
}

fn omarchy(args: &[&str]) -> Result<()> {
    let out = Command::new("omarchy").args(args).output().context("running omarchy")?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    bail!("{}", why.trim().rsplit(": ").next().unwrap_or("the Omarchy shell refused"))
}

/// Put the icon on the bar, move it, or take it off, the way Omarchy does.
pub fn set_place(place: Place) -> Result<()> {
    let section = match place {
        Place::Off => return omarchy(&["plugin", "disable", ID]),
        Place::Left => "left",
        Place::Center => "center",
        // Beside the tray, with the other tools rather than after the clock and power.
        Place::Right if omarchy(&["plugin", "enable", ID, "--section", "right", "--after", "omarchy.tray"]).is_ok() => return Ok(()),
        Place::Right => "right",
    };
    omarchy(&["plugin", "enable", ID, "--section", section])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_icon_wherever_it_was_put() {
        let shell = serde_json::json!({"bar": {"layout": {"left": [{"id": "omarchy.workspaces"}], "center": ["omarchy.clock"], "centerEnd": [{"id": "me.handsfree"}], "right": []}}});
        assert_eq!(find(&shell, "me.handsfree"), Place::Center);
        assert_eq!(find(&shell, "omarchy.clock"), Place::Center);
        assert_eq!(find(&shell, "omarchy.workspaces"), Place::Left);
        assert_eq!(find(&serde_json::json!({}), "me.handsfree"), Place::Off);
    }

    /// `PLACE=left cargo test -- --ignored moves_the_real_icon`
    #[test]
    #[ignore]
    fn moves_the_real_icon() {
        let wanted = match std::env::var("PLACE").unwrap().as_str() {
            "left" => Place::Left,
            "center" => Place::Center,
            "right" => Place::Right,
            _ => Place::Off,
        };
        set_place(wanted).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while place() != wanted {
            assert!(std::time::Instant::now() < deadline, "the bar has it at {:?}", place());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn fills_in_the_plugin() {
        let all = files("'/home/a b/handsfree'", true);
        let get = |end: &str| all.iter().find(|(p, _)| p.ends_with(end)).map(|(_, t)| t.clone()).unwrap();
        assert!(get("handsfree.desktop").contains("Exec=\"/home/a b/handsfree\" app\n"));
        let manifest: Value = serde_json::from_str(&get("manifest.json")).unwrap();
        let widget = get(manifest["entryPoints"]["barWidget"].as_str().unwrap());
        assert!(widget.contains(r#"program: "'/home/a b/handsfree'""#));
        assert!(!files("handsfree", false).iter().any(|(p, _)| p.starts_with(dir())));
    }

    /// Omarchy and plugins.omarchy.org read these straight from the repository.
    #[test]
    fn the_repository_is_a_plugin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest: Value = serde_json::from_str(include_str!("../manifest.json")).unwrap();
        assert_eq!((manifest["id"].as_str(), manifest["version"].as_str()), (Some(ID), Some(env!("CARGO_PKG_VERSION"))));
        assert!(root.join(manifest["entryPoints"]["barWidget"].as_str().unwrap()).is_file());
        assert!(include_str!("../plugin/BarWidget.qml").contains(&format!("moduleName: \"{ID}\"")));
        assert!(["README.md", "LICENSE", "preview.png"].iter().all(|f| root.join(f).is_file()));
    }
}
