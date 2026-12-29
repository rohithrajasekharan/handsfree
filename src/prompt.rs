//! What has the keyboard in a terminal: a shell waiting for a command, or some
//! program. The same words mean very different things to the two.

use crate::hypr::Window;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    process::{Command, Stdio},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Holds {
    Shell,
    Program(String),
    /// Several terminals in one process, a connection to another computer, or nothing to go by.
    Unknown,
}

const SHELLS: &[&str] = &["bash", "zsh", "fish", "sh", "dash", "ksh", "nu"];
/// What's typed into these goes on to something they don't tell about.
const BEYOND: &[&str] = &["ssh", "mosh-client", "zellij", "screen", "docker", "podman", "distrobox", "toolbox", "kubectl", "machinectl", "su", "sudo"];

pub fn holds(window: &Window) -> Holds {
    if window.class.to_lowercase().starts_with("herdr") {
        return if arguments(window.pid).len() > 1 { Holds::Unknown } else { herdr(0) };
    }
    let processes = processes();
    let mut inside = vec![window.pid];
    let mut ttys: BTreeMap<i32, i32> = BTreeMap::new();
    while let Some(pid) = inside.pop() {
        for (child, p) in processes.iter().filter(|(_, p)| p.parent == pid) {
            inside.push(*child);
            if p.tty != 0 && p.front > 0 {
                ttys.insert(p.tty, p.front);
            }
        }
    }
    // With more than one there's no telling which of them this window shows.
    let [front] = ttys.into_values().collect::<Vec<_>>()[..] else { return Holds::Unknown };
    match processes.get(&front) {
        Some(p) => reading(&p.name, front, &arguments(front), 0),
        None => Holds::Unknown,
    }
}

/// Whether a shell waits for a command again, given a moment to stop what ran.
pub fn is_back(window: &Window) -> bool {
    (0..6).any(|i| {
        std::thread::sleep(std::time::Duration::from_millis(if i == 0 { 0 } else { 20 }));
        holds(window) == Holds::Shell
    })
}

/// What the program in front does with what's typed. `depth` is how many
/// others, each with terminals of its own, it was found in.
fn reading(name: &str, pid: i32, arguments: &[String], depth: u8) -> Holds {
    match name {
        _ if depth > 2 => Holds::Unknown,
        _ if name.starts_with("tmux") => tmux(pid, depth + 1),
        // With arguments it may be showing another session, or another computer's.
        "herdr" if arguments.len() > 1 => Holds::Unknown,
        "herdr" => herdr(depth + 1),
        _ => kind(name, arguments),
    }
}

fn kind(name: &str, arguments: &[String]) -> Holds {
    let name = name.trim_start_matches('-');
    match () {
        _ if SHELLS.contains(&name) && waits(arguments) => Holds::Shell,
        // One that runs a script reads what's typed as answers to that.
        _ if SHELLS.contains(&name) => Holds::Program(format!("a {name} script")),
        _ if name.is_empty() || BEYOND.contains(&name) => Holds::Unknown,
        _ => Holds::Program(name.into()),
    }
}

/// Whether a shell started this way takes commands from the keyboard.
fn waits(arguments: &[String]) -> bool {
    let mut rest = arguments.iter().skip(1);
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--rcfile" | "--init-file" => _ = rest.next(),
            "-l" | "-i" | "-il" | "-li" | "--login" | "--interactive" | "--posix" | "--norc" | "--noprofile" => {}
            _ => return false,
        }
    }
    !arguments.is_empty()
}

fn arguments(pid: i32) -> Vec<String> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    line.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect()
}

struct Process {
    name: String,
    parent: i32,
    tty: i32,
    /// The process group in front on its terminal, which is its first process's id.
    front: i32,
}

fn processes() -> HashMap<i32, Process> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return HashMap::new() };
    dir.flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            Some((pid, parse(&std::fs::read_to_string(entry.path().join("stat")).ok()?)?))
        })
        .collect()
}

/// `pid (name) state parent group session tty front …`, where the name can hold anything.
fn parse(stat: &str) -> Option<Process> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let rest: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    let number = |i: usize| rest.get(i)?.parse().ok();
    Some(Process { name: stat.get(open + 1..close)?.into(), parent: number(1)?, tty: number(4)?, front: number(5)? })
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    // Which pane is meant is the one in front, not one this was started from.
    for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().starts_with("HERDR_") || n == "TMUX") {
        command.env_remove(name);
    }
    let out = command.args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn tmux(client: i32, depth: u8) -> Holds {
    let clients = output("tmux", &["list-clients", "-F", "#{client_pid} #{pane_pid}"]).unwrap_or_default();
    let pane = clients.lines().filter_map(|l| l.split_once(' ')).find(|(pid, _)| pid.parse() == Ok(client));
    let look = || {
        let pane = parse(&std::fs::read_to_string(format!("/proc/{}/stat", pane?.1)).ok()?)?;
        let front = parse(&std::fs::read_to_string(format!("/proc/{}/stat", pane.front)).ok()?)?;
        Some(reading(&front.name, pane.front, &arguments(pane.front), depth))
    };
    look().unwrap_or(Holds::Unknown)
}

fn herdr(depth: u8) -> Holds {
    let ask = |args: &[&str]| -> Option<Value> { serde_json::from_str(&output("herdr", args)?).ok() };
    let look = || {
        let sessions = output("herdr", &["session", "list", "--json"])?;
        if running(&serde_json::from_str(&sessions).ok()?) != 1 {
            return None;
        }
        let pane = ask(&["pane", "current"])?;
        let pane = pane.pointer("/result/pane").filter(|p| p["focused"] == true)?;
        let info = ask(&["pane", "process-info", "--pane", pane["pane_id"].as_str()?])?;
        let (name, pid, arguments) = in_front(info.pointer("/result/process_info")?)?;
        Some(reading(&name, pid, &arguments, depth))
    };
    look().unwrap_or(Holds::Unknown)
}

/// How many sessions are running, in a list of them wherever that is in the answer.
fn running(sessions: &Value) -> usize {
    match sessions {
        Value::Array(all) => all.iter().map(running).sum(),
        Value::Object(o) if o.contains_key("name") => (o.get("running") == Some(&Value::Bool(true)) || o.get("status").and_then(Value::as_str) == Some("running")) as usize,
        Value::Object(o) => o.values().map(running).sum(),
        _ => 0,
    }
}

/// The first process of the group in front: its name, id and arguments.
fn in_front(info: &Value) -> Option<(String, i32, Vec<String>)> {
    let front = info["foreground_process_group_id"].as_i64()?;
    let first = info["foreground_processes"].as_array()?.iter().find(|p| p["pid"].as_i64() == Some(front))?;
    let arguments = first["argv"].as_array()?.iter().filter_map(|a| a.as_str().map(String::from)).collect();
    Some((first["name"].as_str()?.into(), front.try_into().ok()?, arguments))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_who_is_in_front() {
        let p = parse("4242 (tmux: cli (x) ent) S 17 4242 4242 34819 4242 4194304 0 0").unwrap();
        assert_eq!((p.name.as_str(), p.parent, p.tty, p.front), ("tmux: cli (x) ent", 17, 34819, 4242));
        assert!(parse("nonsense").is_none() && parse("1 (x) S").is_none());
        let me = processes();
        assert!(me.contains_key(&(std::process::id() as i32)));
    }

    #[test]
    fn a_shell_is_not_a_program() {
        let kind = |line: &str| {
            let words: Vec<String> = line.split(' ').map(String::from).collect();
            kind(words[0].rsplit('/').next().unwrap(), &words)
        };
        for line in ["bash", "-zsh", "/usr/bin/fish", "bash --login -i", "bash --rcfile /x/rc -i"] {
            assert_eq!(kind(line), Holds::Shell, "{line}");
        }
        // These wait for an answer, not for a command.
        for line in ["bash install.sh", "sh -c make", "bash --rcfile rc x.sh"] {
            assert!(matches!(kind(line), Holds::Program(_)), "{line}");
        }
        assert_eq!(kind("nvim"), Holds::Program("nvim".into()));
        assert_eq!(kind("ssh host"), Holds::Unknown);
        assert_eq!(reading("bash", 1, &["bash".into()], 3), Holds::Unknown);
    }

    #[test]
    fn reads_what_herdr_says() {
        let info = |front: i64| serde_json::json!({"foreground_process_group_id": front, "foreground_processes": [{"name": "less", "pid": 8, "argv": ["less"]}, {"name": "git", "pid": 7, "argv": ["git", "log"]}]});
        assert_eq!(in_front(&info(7)), Some(("git".into(), 7, vec!["git".into(), "log".into()])));
        assert_eq!(in_front(&info(9)), None);
        assert_eq!(running(&serde_json::json!({"result": {"sessions": [{"name": "a", "running": true}, {"name": "b", "status": "running"}, {"name": "c", "running": false}]}})), 2);
    }
}
