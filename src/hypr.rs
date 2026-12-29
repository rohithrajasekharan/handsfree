//! Hyprland over its Unix sockets. A request takes around a tenth of a
//! millisecond, so callers just ask instead of caching.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};
use tokio::sync::broadcast;

#[derive(Clone, Debug, Deserialize)]
pub struct LiveBind {
    pub modmask: u32,
    pub key: String,
    pub keycode: u32,
    pub submap: String,
    pub description: String,
    pub release: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkspaceRef {
    /// Left out for "no special workspace".
    #[serde(default)]
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub address: String,
    pub class: String,
    pub title: String,
    pub at: (i32, i32),
    pub size: (i32, i32),
    pub workspace: WorkspaceRef,
    pub pid: i32,
    #[serde(rename = "focusHistoryID", default)]
    pub focus_order: i32,
    #[serde(default)]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
}

impl Window {
    /// Addresses are used again once a window has closed, so they aren't enough to remember one by.
    pub fn id(&self) -> String {
        format!("{} {}", self.address, self.pid)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub transform: i32,
    pub focused: bool,
    pub active_workspace: WorkspaceRef,
    pub special_workspace: WorkspaceRef,
}

impl Monitor {
    /// Size in layout coordinates, the space windows and the pointer live in.
    pub fn logical(&self) -> (f64, f64) {
        let (w, h) = (self.width as f64 / self.scale, self.height as f64 / self.scale);
        if self.transform % 2 == 1 { (h, w) } else { (w, h) }
    }
}

fn socket(name: &str) -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR isn't set")?;
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").context("not inside a Hyprland session")?;
    Ok(PathBuf::from(runtime).join("hypr").join(instance).join(name))
}

pub fn request(command: &str) -> Result<String> {
    let mut s = UnixStream::connect(socket(".socket.sock")?).context("connecting to Hyprland")?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.write_all(command.as_bytes())?;
    let mut out = Vec::with_capacity(4096);
    s.read_to_end(&mut out)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn json<T: DeserializeOwned>(what: &str) -> Result<T> {
    let text = request(&format!("j/{what}"))?;
    serde_json::from_str(&text).with_context(|| format!("reading Hyprland's {what}"))
}

pub fn binds() -> Result<Vec<LiveBind>> {
    json("binds")
}

/// Every window there is, shown or not.
pub fn window_ids() -> Result<HashSet<String>> {
    Ok(json::<Vec<Window>>("clients")?.iter().map(Window::id).collect())
}

pub fn windows() -> Result<Vec<Window>> {
    let mut all: Vec<Window> = json("clients")?;
    all.retain(|w| w.mapped && !w.hidden);
    all.sort_by_key(|w| w.focus_order);
    Ok(all)
}

pub fn active_window() -> Option<Window> {
    json("activewindow").ok()
}

/// The window a click there would go to.
pub fn window_at((x, y): (f64, f64)) -> Option<Window> {
    let shown: Vec<i64> = monitors().ok()?.iter().flat_map(|m| [m.active_workspace.id, m.special_workspace.id]).filter(|id| *id != 0).collect();
    let inside = |at: i32, size: i32, p: f64| p >= at as f64 && p < (at + size) as f64;
    windows().ok()?.into_iter().find(|w| shown.contains(&w.workspace.id) && inside(w.at.0, w.size.0, x) && inside(w.at.1, w.size.1, y))
}

pub fn monitors() -> Result<Vec<Monitor>> {
    json("monitors")
}

pub fn focused_monitor() -> Result<Monitor> {
    let all = monitors()?;
    all.iter().find(|m| m.focused).or(all.first()).cloned().context("no monitor")
}

pub fn monitor_at(x: i32, y: i32) -> Option<Monitor> {
    monitors().ok()?.into_iter().find(|m| {
        let (w, h) = m.logical();
        x >= m.x && y >= m.y && ((x - m.x) as f64) < w && ((y - m.y) as f64) < h
    })
}

/// Whether the lock screen is up.
pub fn locked() -> bool {
    request("locked").is_ok_and(|said| said.trim() == "true")
}

pub fn cursor() -> Option<(f64, f64)> {
    let text = request("cursorpos").ok()?;
    let (x, y) = text.trim().split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Run a dispatcher expression such as `hl.dsp.window.close()`.
pub fn dispatch(expression: &str) -> Result<()> {
    expect_ok(request(&format!("dispatch {expression}"))?)
}

pub fn eval(code: &str) -> Result<()> {
    expect_ok(request(&format!("eval {code}"))?)
}

fn expect_ok(reply: String) -> Result<()> {
    match reply.trim() {
        "ok" | "" => Ok(()),
        error => bail!("Hyprland: {error}"),
    }
}

/// Start a program from the compositor, so it gets the session's environment
/// and outlives this process.
pub fn exec(command: &str) -> Result<()> {
    dispatch(&format!("hl.dsp.exec_cmd({})", lua_string(command)))
}

pub fn focus_window(address: &str) -> Result<()> {
    dispatch(&format!("hl.dsp.focus({{ window = {} }})", lua_string(&format!("address:{address}"))))
}

pub fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Clone, Debug)]
pub struct Event {
    pub name: String,
}

/// Follow compositor events on a thread, reconnecting if Hyprland restarts.
pub fn events() -> broadcast::Sender<Event> {
    let (tx, _) = broadcast::channel(512);
    let out = tx.clone();
    std::thread::Builder::new()
        .name("hypr-events".into())
        .spawn(move || {
            loop {
                if let Ok(stream) = socket(".socket2.sock").and_then(|p| Ok(UnixStream::connect(p)?)) {
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        if let Some((name, _)) = line.split_once(">>") {
                            let _ = tx.send(Event { name: name.into() });
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .expect("spawning a thread");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_lua_strings() {
        assert_eq!(lua_string("a \"b\" \\ \n"), r#""a \"b\" \\ \n""#);
    }
}
