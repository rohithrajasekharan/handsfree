//! The controls on screen, by name, from each app's accessibility tree.
//!
//! Every property of every control is its own D-Bus call, so walking a tree one
//! reply at a time takes seconds. Here the app filters the tree itself and all
//! property calls go out at once.

use crate::hypr::{self, Window};
use anyhow::{Context, Result};
use futures_util::future::join_all;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::OnceCell;
use zbus::{Connection, zvariant::OwnedObjectPath};

const LIMIT: usize = 400;
const PATIENCE: Duration = Duration::from_millis(700);
const ROOT: &str = "/org/a11y/atspi/accessible/root";

pub const PASSWORD: u32 = 40;
const WEB_PAGE: u32 = 95;
const FRAME: u32 = 23;
const WINDOW: u32 = 69;
const APPLICATION: u32 = 75;
/// Role number and the word the model sees.
const ROLES: &[(u32, &str)] = &[
    (7, "checkbox"),
    (8, "menuitem"),
    (11, "combobox"),
    (15, "dial"),
    (32, "listitem"),
    (33, "menu"),
    (35, "menuitem"),
    (37, "tab"),
    (PASSWORD, "password"),
    (43, "button"),
    (44, "radio"),
    (45, "menuitem"),
    (51, "slider"),
    (52, "spinner"),
    (56, "cell"),
    (61, "text"),
    (62, "toggle"),
    (77, "entry"),
    (79, "entry"),
    (83, "heading"),
    (88, "link"),
    (91, "treeitem"),
    (129, "button"),
    (130, "switch"),
];

mod state {
    pub const CHECKED: u32 = 4;
    pub const EDITABLE: u32 = 7;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSED: u32 = 12;
    pub const MULTI_LINE: u32 = 17;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const ACTIVE: u32 = 1;
}

type Ref = (String, OwnedObjectPath);

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Stable for as long as the control exists, e.g. `e12`.
    pub id: String,
    pub role: u32,
    pub kind: &'static str,
    pub name: String,
    /// Layout coordinates: x, y, width, height.
    pub rect: (i32, i32, i32, i32),
    states: u64,
    /// Where a link goes, as the browser has it. One without is a button by another name.
    pub address: Option<String>,
    /// What the app's own numbers have to be divided by.
    scale: f64,
}

impl Node {
    fn has(&self, s: u32) -> bool {
        self.states & (1 << s) != 0
    }

    pub fn center(&self) -> (f64, f64) {
        (self.rect.0 as f64 + self.rect.2 as f64 / 2.0, self.rect.1 as f64 + self.rect.3 as f64 / 2.0)
    }

    pub fn is_editable(&self) -> bool {
        self.has(state::EDITABLE)
    }

    pub fn has_lines(&self) -> bool {
        self.has(state::MULTI_LINE)
    }

    pub fn is_selected(&self) -> bool {
        self.has(state::SELECTED)
    }

    pub fn covers(&self, (x, y): (f64, f64)) -> bool {
        let (left, top, w, h) = self.rect;
        x >= left as f64 && y >= top as f64 && x < (left + w) as f64 && y < (top + h) as f64
    }

    pub fn is_password(&self) -> bool {
        self.role == PASSWORD
    }

    pub fn is_focused(&self) -> bool {
        self.has(state::FOCUSED)
    }

    pub fn describe(&self) -> String {
        let mut line = format!("{} {} {:?}", self.id, self.kind, self.name);
        for (bit, word) in [(state::FOCUSED, "focused"), (state::CHECKED, "on"), (state::SELECTED, "selected"), (state::EXPANDED, "expanded")] {
            if self.has(bit) {
                line.push(' ');
                line.push_str(word);
            }
        }
        if !self.has(state::SENSITIVE) && self.kind != "heading" {
            line.push_str(" disabled");
        }
        line
    }
}

/// The box a site is searched with: the one called that, or the only place to
/// type if it's an unnamed one that suggests things, as on Google Maps.
pub fn search_box(nodes: &[Node]) -> Option<&Node> {
    const COMBO_BOX: u32 = 11;
    let mut fields = nodes.iter().filter(|n| n.has(state::EDITABLE));
    let named = fields.clone().find(|n| !n.is_password() && n.name.to_lowercase().contains("search"));
    named.or_else(|| fields.next().filter(|n| fields.next().is_none() && n.role == COMBO_BOX && n.name.is_empty()))
}

#[derive(Default)]
pub struct A11y {
    bus: OnceCell<Connection>,
    /// Which bus name belongs to a window's process.
    apps: Mutex<HashMap<i32, String>>,
    ids: Mutex<HashMap<(String, String), u32>>,
}

impl A11y {
    /// Ask apps to publish their controls. Browsers don't until told to.
    pub async fn enable() -> Result<()> {
        let session = Connection::session().await?;
        session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &("org.a11y.Status", "IsEnabled", zbus::zvariant::Value::from(true)),
            )
            .await
            .context("turning on desktop accessibility")?;
        Ok(())
    }

    async fn bus(&self) -> Result<&Connection> {
        self.bus
            .get_or_try_init(|| async {
                let session = Connection::session().await?;
                let reply = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).await?;
                let address: String = reply.body().deserialize()?;
                anyhow::Ok(zbus::connection::Builder::address(address.as_str())?.build().await?)
            })
            .await
    }

    /// Controls visible in a window, in reading order.
    pub async fn controls(&self, window: &Window) -> Result<Vec<Node>> {
        tokio::time::timeout(PATIENCE, self.read(window)).await.context("the app was too slow to list its controls")?
    }

    async fn read(&self, window: &Window) -> Result<Vec<Node>> {
        let bus = self.bus().await?;
        let app = self.app_for(bus, window.pid).await?;
        let frame = self.frame(bus, &app, &window.title).await?;
        let started = std::time::Instant::now();
        let mut refs = match matches(bus, &frame).await {
            Ok(found) => found,
            // Not every toolkit can search its own tree.
            Err(e) => {
                crate::trace!("walking the tree: {e:#}");
                walk(bus, &frame).await
            }
        };
        crate::trace!("{} controls found in {:?}", refs.len(), started.elapsed());
        let mut seen = HashSet::new();
        refs.retain(|r| seen.insert(r.1.to_string()));

        // Chromium measures its own toolbar in logical pixels but the page in
        // physical ones, so on a scaled monitor the two need telling apart.
        let monitor = hypr::monitor_at(window.at.0 + window.size.0 / 2, window.at.1 + window.size.1 / 2).map_or(1.0, |m| m.scale);
        let mut pages: HashMap<String, f64> = HashMap::new();
        let mut whole = 1.0;
        if monitor != 1.0 {
            whole = extents(bus, &frame).await.map_or(1.0, |f| oversize((0, 0, f.2, f.3), window.size, monitor));
            let wanted = roles();
            for page in find(bus, &frame, &[WEB_PAGE], SEEN).await.unwrap_or_default() {
                let (rect, inside) = tokio::join!(extents(bus, &page), find(bus, &page, &wanted, SEEN));
                if let (Ok(rect), Ok(inside)) = (rect, inside) {
                    let scale = oversize(rect, window.size, monitor);
                    pages.extend(inside.into_iter().map(|r| (r.1.to_string(), scale)));
                }
            }
        }
        refs.truncate(LIMIT);

        let details = join_all(refs.iter().map(|r| async move {
            tokio::join!(role(bus, r), states(bus, r), extents(bus, r), property(bus, r, "Name"))
        }))
        .await;

        let (wx, wy) = window.at;
        let (ww, wh) = window.size;
        let mut nodes = Vec::new();
        for (r, (role, states, rect, name)) in refs.iter().zip(details) {
            let (Ok(role), Ok(states), Ok((x, y, w, h))) = (role, states, rect) else { continue };
            let Some(&(_, kind)) = ROLES.iter().find(|(n, _)| *n == role) else { continue };
            let scale = pages.get(r.1.as_str()).copied().unwrap_or(whole);
            let (x, y, w, h) = shrink((x, y, w, h), scale);
            // Offscreen rows and collapsed panels report sizes too.
            let inside = w > 1 && h > 1 && x + w / 2 >= 0 && y + h / 2 >= 0 && x + w / 2 <= ww && y + h / 2 <= wh;
            let name = tidy(&name.unwrap_or_default());
            let editable = states & (1 << state::EDITABLE) != 0;
            if !inside || (name.is_empty() && !editable && matches!(kind, "cell" | "text" | "heading" | "listitem")) {
                continue;
            }
            // Static text shares a role with text fields.
            if kind == "text" && !editable {
                continue;
            }
            nodes.push(Node { id: self.id(r), role, kind, name, rect: (wx + x, wy + y, w, h), states, address: None, scale });
        }
        crate::trace!("{} usable, {:?} with details", nodes.len(), started.elapsed());
        // Reading order, treating things within half a line as the same row.
        nodes.sort_by_key(|n| ((n.rect.1 + n.rect.3 / 2) / 14, n.rect.0));
        nodes.dedup_by(|a, b| a.kind == b.kind && a.name == b.name && a.rect == b.rect);
        Ok(nodes)
    }

    /// Where a control is right now; fails if it no longer exists or shows.
    /// Its name is read again too, since a button can turn into another one.
    pub async fn locate(&self, node: &Node, window: &Window) -> Result<Node> {
        let r = self.reference(node)?;
        let bus = self.bus().await?;
        let (states, rect, name) = tokio::join!(states(bus, &r), extents(bus, &r), property(bus, &r, "Name"));
        let states = states?;
        if states & (1 << state::SHOWING) == 0 {
            anyhow::bail!("it isn't showing");
        }
        let name = match name {
            Ok(name) => tidy(&name),
            Err(_) if node.name.is_empty() => String::new(),
            Err(e) => return Err(e),
        };
        let (x, y, w, h) = shrink(rect?, node.scale);
        Ok(Node { name, states, rect: (window.at.0 + x, window.at.1 + y, w, h), ..node.clone() })
    }

    /// Where a link goes, if it goes anywhere.
    pub async fn address(&self, link: &Node) -> Option<String> {
        let look = async { address(self.bus().await.ok()?, &self.reference(link).ok()?, link.kind).await };
        tokio::time::timeout(PATIENCE, look).await.ok()?
    }

    /// The addresses of the pages a control is in, from the inside out: one in a
    /// frame is in two. None at all means it's the browser's own. The browser
    /// says so, not the page, which can only choose its title.
    pub async fn pages(&self, node: &Node) -> Result<Vec<String>> {
        let look = async {
            let bus = self.bus().await?;
            let mut pages = Vec::new();
            for (r, role) in around(bus, self.reference(node)?).await? {
                if role == WEB_PAGE {
                    pages.push(page_address(bus, &r).await?);
                }
            }
            Ok(pages)
        };
        tokio::time::timeout(PATIENCE, look).await.context("the app was too slow to say where that is")?
    }

    /// What a control is in, by id, from the inside out.
    pub async fn around(&self, node: &Node) -> Result<Vec<String>> {
        let look = async { anyhow::Ok(around(self.bus().await?, self.reference(node)?).await?.iter().map(|(r, _)| self.id(r)).collect()) };
        tokio::time::timeout(PATIENCE, look).await.context("the app was too slow to say where that is")?
    }

    /// Whether something that has nothing to do with this control is in the same
    /// place, like a menu that opened over it. A click may land on that instead.
    pub async fn is_covered(&self, node: &Node, at: (f64, f64), window: &Window) -> Result<bool> {
        let nodes = self.controls(window).await?;
        let around = self.around(node).await?;
        for other in nodes.iter().filter(|n| n.covers(at) && n.id != node.id && !around.contains(&n.id)) {
            if !self.around(other).await?.contains(&node.id) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The address of the page a window shows.
    pub async fn page(&self, window: &Window) -> Result<String> {
        let look = async {
            let bus = self.bus().await?;
            let app = self.app_for(bus, window.pid).await?;
            let frame = self.frame(bus, &app, &window.title).await?;
            // The ones in frames come after the one they're in.
            let pages = find(bus, &frame, &[WEB_PAGE], SEEN).await?;
            page_address(bus, pages.first().context("no page is showing")?).await
        };
        tokio::time::timeout(PATIENCE, look).await.context("the app was too slow to say what it shows")?
    }

    /// The control that has the keyboard, even one that's too small or too far
    /// off to be listed: some editors type into a field nobody sees.
    pub async fn focused(&self, window: &Window) -> Result<Option<Node>> {
        let look = async {
            let bus = self.bus().await?;
            let app = self.app_for(bus, window.pid).await?;
            let frame = self.frame(bus, &app, &window.title).await?;
            let Ok(mut found) = find(bus, &frame, &roles(), &[state::FOCUSED]).await else {
                // Not every toolkit can search its own tree.
                return Ok(self.read(window).await?.into_iter().find(Node::is_focused));
            };
            if found.len() > 1 {
                // A page keeps its own while the browser's address bar has the keyboard.
                let pages = find(bus, &frame, &[WEB_PAGE], SEEN).await?;
                let inside = join_all(pages.iter().map(|page| async move { find(bus, page, &roles(), &[state::FOCUSED]).await })).await;
                let inside: Vec<Ref> = inside.into_iter().collect::<Result<Vec<_>>>()?.concat();
                if found.iter().any(|r| !inside.contains(r)) {
                    found.retain(|r| !inside.contains(r));
                }
            }
            let roles = join_all(found.iter().map(|r| role(bus, r))).await;
            // A field in a group that has the focus comes after the group. Should more than
            // one claim to have it, a password is what matters.
            let secret = roles.iter().position(|r| r.as_ref().is_ok_and(|r| *r == PASSWORD));
            let Some(i) = secret.or(found.len().checked_sub(1)) else { return Ok(None) };
            let (r, role) = (&found[i], *roles[i].as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?);
            let kind = ROLES.iter().find(|(n, _)| *n == role).context("an unknown kind of control")?.1;
            let (states, rect, name, address) = tokio::join!(states(bus, r), extents(bus, r), property(bus, r, "Name"), address(bus, r, kind));
            let (x, y, w, h) = rect.unwrap_or_default();
            anyhow::Ok(Some(Node { id: self.id(r), role, kind, name: tidy(&name.unwrap_or_default()), rect: (window.at.0 + x, window.at.1 + y, w, h), states: states?, address, scale: 1.0 }))
        };
        tokio::time::timeout(PATIENCE, look).await.context("the app was too slow to say what has the keyboard")?
    }

    /// What's written in a field right now, all of it.
    pub async fn written(&self, node: &Node) -> Result<String> {
        let r = self.reference(node)?;
        let bus = self.bus().await?;
        tokio::time::timeout(PATIENCE, text(bus, r, 0)).await.context("the app was too slow to say what's written")?
    }

    /// How many characters stay in front of what's typed next, if the rest is selected
    /// and gives way to it.
    pub async fn kept(&self, node: &Node) -> Result<Option<usize>> {
        const TEXT: &str = "org.a11y.atspi.Text";
        let r = self.reference(node)?;
        let bus = self.bus().await?;
        let look = async {
            if call::<_, i32>(bus, &r, TEXT, "GetNSelections", &()).await? != 1 {
                return Ok(None);
            }
            let (own, (from, to)): (String, (i32, i32)) = tokio::try_join!(call(bus, &r, TEXT, "GetText", &(0i32, -1i32)), call(bus, &r, TEXT, "GetSelection", &(0i32,)))?;
            Ok(gives_way(&own, from, to))
        };
        tokio::time::timeout(PATIENCE, look).await.context("the app was too slow to say what's selected")?
    }

    fn reference(&self, node: &Node) -> Result<Ref> {
        let ids = self.ids.lock().unwrap();
        let (key, _) = ids.iter().find(|(_, n)| node.id[1..].parse() == Ok(**n)).context("unknown control")?;
        Ok((key.0.clone(), key.1.as_str().try_into()?))
    }

    fn id(&self, r: &Ref) -> String {
        let mut ids = self.ids.lock().unwrap();
        let next = ids.len() as u32 + 1;
        format!("e{}", ids.entry((r.0.clone(), r.1.to_string())).or_insert(next))
    }

    async fn app_for(&self, bus: &Connection, pid: i32) -> Result<String> {
        if let Some(name) = self.apps.lock().unwrap().get(&pid) {
            return Ok(name.clone());
        }
        let registry: Ref = ("org.a11y.atspi.Registry".into(), ROOT.try_into()?);
        let apps = children(bus, &registry).await?;
        let pids = join_all(apps.iter().map(|a| async move {
            let reply = bus
                .call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(&a.0,))
                .await?;
            anyhow::Ok(reply.body().deserialize::<u32>()?)
        }))
        .await;
        let mut known = self.apps.lock().unwrap();
        known.clear();
        for (app, found) in apps.into_iter().zip(pids) {
            if let Ok(found) = found {
                known.insert(found as i32, app.0);
            }
        }
        known.get(&pid).cloned().context("the app doesn't publish its controls")
    }

    async fn frame(&self, bus: &Connection, app: &str, title: &str) -> Result<Ref> {
        let root: Ref = (app.into(), ROOT.try_into()?);
        let frames = match children(bus, &root).await {
            Ok(f) => f,
            Err(e) => {
                // The app restarted under the same pid slot, or quit.
                self.apps.lock().unwrap().retain(|_, v| v != app);
                return Err(e);
            }
        };
        let details = join_all(frames.iter().map(|f| async move { tokio::join!(states(bus, f), property(bus, f, "Name")) })).await;
        let score = |i: usize| {
            let (states, name) = &details[i];
            let states = states.as_ref().copied().unwrap_or(0);
            let named = name.as_ref().is_ok_and(|n| n == title);
            (named as u32) * 2 + (states & (1 << state::ACTIVE) != 0) as u32
        };
        let best = (0..frames.len()).max_by_key(|i| (score(*i), usize::MAX - i)).context("the app has no window")?;
        Ok(frames[best].clone())
    }
}

async fn call<B, R>(bus: &Connection, r: &Ref, interface: &str, method: &str, body: &B) -> Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType + Sync,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let reply = bus.call_method(Some(r.0.as_str()), &r.1, Some(interface), method, body).await?;
    Ok(reply.body().deserialize()?)
}

async fn children(bus: &Connection, r: &Ref) -> Result<Vec<Ref>> {
    call(bus, r, "org.a11y.atspi.Accessible", "GetChildren", &()).await
}

/// The text of a control. Web pages put a mark where a paragraph or an emoji
/// goes and keep what's in it in a child.
async fn text(bus: &Connection, r: Ref, depth: u32) -> Result<String> {
    const CHILD: char = '\u{fffc}';
    /// Paragraph and section, which start on a line of their own.
    const BLOCKS: [u32; 2] = [73, 85];
    let own: String = call(bus, &r, "org.a11y.atspi.Text", "GetText", &(0i32, -1i32)).await?;
    if !own.contains(CHILD) {
        return Ok(own);
    }
    anyhow::ensure!(depth < 6, "its text goes too deep");
    let inner = children(bus, &r).await?;
    let marks = own.matches(CHILD).count();
    anyhow::ensure!(marks == inner.len() && marks <= 200, "its parts don't add up");
    let parts = join_all(inner.into_iter().map(|c| async move {
        let (block, words) = tokio::join!(role(bus, &c), Box::pin(text(bus, c.clone(), depth + 1)));
        // A picture has no text of its own, but usually a name.
        let words = match words {
            Ok(words) => words,
            Err(_) => property(bus, &c, "Name").await?,
        };
        anyhow::Ok((BLOCKS.contains(&block?), words))
    }))
    .await;
    let mut parts = parts.into_iter();
    let mut out = String::new();
    for c in own.chars() {
        match c {
            CHILD => {
                let (block, words) = parts.next().context("a part is missing")??;
                if block && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&words);
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

async fn role(bus: &Connection, r: &Ref) -> Result<u32> {
    call(bus, r, "org.a11y.atspi.Accessible", "GetRole", &()).await
}

async fn states(bus: &Connection, r: &Ref) -> Result<u64> {
    let bits: Vec<u32> = call(bus, r, "org.a11y.atspi.Accessible", "GetState", &()).await?;
    Ok(bits.first().copied().unwrap_or(0) as u64 | (bits.get(1).copied().unwrap_or(0) as u64) << 32)
}

/// Relative to the window: Wayland apps don't know where they are on screen.
async fn extents(bus: &Connection, r: &Ref) -> Result<(i32, i32, i32, i32)> {
    let rect: ((i32, i32, i32, i32),) = call(bus, r, "org.a11y.atspi.Component", "GetExtents", &1u32).await?;
    Ok(rect.0)
}

async fn parent(bus: &Connection, r: &Ref) -> Result<Ref> {
    let reply = bus
        .call_method(Some(r.0.as_str()), &r.1, Some("org.freedesktop.DBus.Properties"), "Get", &("org.a11y.atspi.Accessible", "Parent"))
        .await?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
    Ok(Ref::try_from(value)?)
}

/// A control and everything it's in, up to its window.
async fn around(bus: &Connection, from: Ref) -> Result<Vec<(Ref, u32)>> {
    let mut found = Vec::new();
    let mut at = from;
    for _ in 0..200 {
        let (role, up) = tokio::join!(role(bus, &at), parent(bus, &at));
        let role = role?;
        found.push((at, role));
        if [FRAME, WINDOW, APPLICATION].contains(&role) {
            return Ok(found);
        }
        at = up?;
    }
    anyhow::bail!("it's in no window")
}

/// Where a selection that runs to the end of a text starts. Not if there are other
/// things in the text, which count as one character each.
fn gives_way(text: &str, from: i32, to: i32) -> Option<usize> {
    let (from, to) = (from.min(to), from.max(to));
    (from >= 0 && from < to && to as usize == text.chars().count() && !text.contains('\u{fffc}')).then_some(from as usize)
}

async fn page_address(bus: &Connection, page: &Ref) -> Result<String> {
    // Chromium's name for it, then Firefox's.
    for name in ["URI", "DocURL"] {
        if let Ok(address) = call::<_, String>(bus, page, "org.a11y.atspi.Document", "GetAttributeValue", &(name,)).await
            && !address.is_empty()
        {
            return Ok(address);
        }
    }
    anyhow::bail!("the browser doesn't say which page that is")
}

/// Where a link goes. Some only do something, and have no address or a stand-in for one.
async fn address(bus: &Connection, r: &Ref, kind: &str) -> Option<String> {
    if kind != "link" {
        return None;
    }
    call::<_, String>(bus, r, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await.ok().filter(|to| is_place(to))
}

fn is_place(address: &str) -> bool {
    (address.starts_with("https://") || address.starts_with("http://")) && !address.ends_with('#')
}

async fn property(bus: &Connection, r: &Ref, name: &str) -> Result<String> {
    let reply = bus
        .call_method(Some(r.0.as_str()), &r.1, Some("org.freedesktop.DBus.Properties"), "Get", &("org.a11y.atspi.Accessible", name))
        .await?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
    Ok(String::try_from(value)?)
}

/// The monitor's scale if a box only fits the window once divided by it.
fn oversize((x, y, w, h): (i32, i32, i32, i32), (ww, wh): (i32, i32), monitor: f64) -> f64 {
    let spills = x + w > ww + 3 || y + h > wh + 3;
    let fits = (x + w) as f64 / monitor <= ww as f64 + 3.0 && (y + h) as f64 / monitor <= wh as f64 + 3.0;
    if monitor > 1.0 && spills && fits { monitor } else { 1.0 }
}

/// A control's name on one line, and not a whole article.
fn tidy(name: &str) -> String {
    let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // Chromium keeps a running memory count in every tab's name.
    if let Some(at) = name.find(" - Memory usage - ") {
        name.truncate(at);
    }
    if name.chars().count() > 80 { name.chars().take(79).chain(['…']).collect() } else { name }
}

fn shrink((x, y, w, h): (i32, i32, i32, i32), by: f64) -> (i32, i32, i32, i32) {
    let s = |v: i32| (v as f64 / by).round() as i32;
    (s(x), s(y), s(w), s(h))
}

fn roles() -> Vec<u32> {
    ROLES.iter().map(|(role, _)| *role).collect()
}

async fn matches(bus: &Connection, frame: &Ref) -> Result<Vec<Ref>> {
    let found = find(bus, frame, &roles(), SEEN).await?;
    if found.is_empty() {
        anyhow::bail!("nothing matched");
    }
    Ok(found)
}

const SEEN: &[u32] = &[state::SHOWING, state::VISIBLE];

/// Have the app find its own controls: one call for the whole tree.
async fn find(bus: &Connection, under: &Ref, wanted: &[u32], having: &[u32]) -> Result<Vec<Ref>> {
    const ALL: i32 = 1;
    const ANY: i32 = 2;
    let mut roles = [0i32; 5];
    for role in wanted {
        roles[*role as usize / 32] |= 1 << (role % 32);
    }
    let states = [having.iter().fold(0i32, |all, s| all | 1 << s), 0];
    let rule = (&states[..], ALL, HashMap::<&str, &str>::new(), ALL, &roles[..], ANY, Vec::<&str>::new(), ALL, false);
    const CANONICAL: u32 = 1;
    call(bus, under, "org.a11y.atspi.Collection", "GetMatches", &(rule, CANONICAL, LIMIT as i32, true)).await
}

/// Breadth first, a whole level per round trip, skipping anything hidden.
async fn walk(bus: &Connection, frame: &Ref) -> Vec<Ref> {
    let mut level = vec![frame.clone()];
    let mut out = Vec::new();
    for _ in 0..40 {
        if level.is_empty() || out.len() >= LIMIT {
            break;
        }
        level.truncate(600);
        let next = join_all(level.iter().map(|r| async move { tokio::join!(states(bus, r), role(bus, r), children(bus, r)) })).await;
        let mut below = Vec::new();
        for (r, (states, role, kids)) in level.into_iter().zip(next) {
            if states.unwrap_or(0) & (1 << state::SHOWING) == 0 {
                continue;
            }
            if role.is_ok_and(|n| ROLES.iter().any(|(known, _)| *known == n)) {
                out.push(r);
            }
            below.extend(kids.unwrap_or_default());
        }
        level = below;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_without_an_address_leads_nowhere() {
        assert!(is_place("https://example.com/a#part") && is_place("http://example.com/"));
        assert!(!is_place("") && !is_place("https://example.com/#") && !is_place("javascript:void(0)") && !is_place("file:///etc/passwd"));
    }

    #[test]
    fn typing_replaces_what_is_selected() {
        assert_eq!(gives_way("shop.example/älter", 0, 18), Some(0));
        assert_eq!(gives_way("shop.example/älter", 18, 4), Some(4));
        for (from, to) in [(0, 0), (0, 5), (18, 18), (-1, -1), (0, 40)] {
            assert_eq!(gives_way("shop.example/älter", from, to), None, "{from} {to}");
        }
        assert_eq!(gives_way("a\u{fffc}", 0, 2), None);
    }

    #[test]
    fn finds_the_box_to_search_with() {
        let node = |id: &str, role, name: &str, editable: bool| Node {
            id: id.into(),
            role,
            kind: "combobox",
            name: name.into(),
            rect: (0, 0, 10, 10),
            states: (editable as u64) << state::EDITABLE,
            address: None,
            scale: 1.0,
        };
        let found = |nodes: &[Node]| search_box(nodes).map(|n| n.id.clone());
        let (button, tube, maps) = (node("e1", 43, "Search", false), node("e2", 11, "Search", true), node("e3", 11, "", true));
        assert_eq!(found(&[button.clone(), tube.clone()]).as_deref(), Some("e2"));
        assert_eq!(found(&[button.clone(), maps.clone()]).as_deref(), Some("e3"));
        assert_eq!(found(&[maps.clone(), tube]).as_deref(), Some("e2"));
        // Directions have two boxes, and neither is the search.
        assert_eq!(found(&[maps.clone(), maps]), None);
        assert_eq!(found(&[button, node("e4", 79, "Message", true), node("e5", PASSWORD, "Search", true)]), None);
        assert_eq!(found(&[node("e6", 79, "", true)]), None);
    }

    #[test]
    fn page_positions_are_corrected_only_when_they_spill() {
        // Numbers Chromium gave for a 741x822 window on a 1.25x monitor.
        let page = (0, 108, 927, 919);
        assert_eq!(oversize(page, (741, 822), 1.25), 1.25);
        assert_eq!(shrink((304, 251, 42, 28), 1.25), (243, 201, 34, 22));
        // A page that already fits is left alone, as is any unscaled monitor.
        assert_eq!(oversize((0, 87, 741, 735), (741, 822), 1.25), 1.0);
        assert_eq!(oversize(page, (741, 822), 1.0), 1.0);
        // Spilling for some other reason isn't scale.
        assert_eq!(oversize((0, 0, 2000, 822), (741, 822), 1.25), 1.0);
    }
}
