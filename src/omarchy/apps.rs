//! Installed apps and the user's Omarchy defaults.

use super::config::{config_home, home, omarchy_path};
use regex::Regex;
use std::{collections::HashMap, path::PathBuf, sync::LazyLock};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// Desktop file id without the extension.
    pub id: String,
    pub name: String,
    pub exec: String,
    pub wm_class: String,
    pub keywords: String,
    pub terminal: bool,
}

/// An address without what differs between two ways of writing the same one:
/// "https://www.youtube.com/results" is "youtube.com/results".
fn plain(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let (host, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = host.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = path.trim_end_matches('/');
    match host {
        "google.com" if path == "/maps" || path.starts_with("/maps/") => format!("maps.google.com{}", &path[5..]),
        "twitter.com" => format!("x.com{path}"),
        "whatsapp.com" => format!("web.whatsapp.com{path}"),
        _ => format!("{host}{path}"),
    }
}

fn host(plain: &str) -> &str {
    &plain[..plain.find(['/', '?', '#']).unwrap_or(plain.len())]
}

impl App {
    /// The command with its quotes resolved, as the desktop entry rules have it.
    fn words(&self) -> Vec<String> {
        let (mut words, mut word, mut quoted, mut any) = (vec![], String::new(), false, false);
        let mut chars = self.exec.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => (quoted, any) = (!quoted, true),
                '\\' if quoted => word.extend(chars.next()),
                ' ' if !quoted => {
                    if any || !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    any = false;
                }
                c => word.push(c),
            }
        }
        if any || !word.is_empty() {
            words.push(word);
        }
        words
    }

    /// The address, for a site installed as a web app.
    pub fn address(&self) -> Option<String> {
        let words = self.words();
        let launcher = words.iter().any(|w| w.rsplit('/').next().is_some_and(|w| w.starts_with("omarchy-launch") && w.contains("webapp")));
        words.iter().map(|w| w.strip_prefix("--app=").unwrap_or(if launcher { w } else { "" })).find(|w| w.starts_with("https://") || w.starts_with("http://")).map(str::to_string)
    }

    /// The command that opens this web app at another of the site's addresses.
    pub fn command_at(&self, address: &str) -> Option<Vec<String>> {
        let home = self.address()?;
        let mut words: Vec<String> = self.words().into_iter().map(|w| if w == home || w.strip_prefix("--app=") == Some(&home) { w.replace(&home, address) } else { w }).collect();
        if let Some(i) = words.iter().position(|w| w.ends_with("omarchy-launch-or-focus-webapp")) {
            // That would only bring up the window as it is; it also takes a window pattern.
            words[i] = words[i].replace("-or-focus", "");
            words.remove(i + 1);
        }
        if !words[0].starts_with("omarchy-launch") {
            words.splice(0..0, ["uwsm-app".to_string(), "--".to_string()]);
        }
        Some(words)
    }

    /// Whether a window of this class is this web app. Browsers build the class
    /// from the address: "brave-www.youtube.com__results-Default".
    pub fn owns(&self, class: &str) -> bool {
        let Some(home) = self.address() else { return false };
        let Some((site, path)) = class.split_once('-').and_then(|(_, rest)| rest.split_once("__")) else { return false };
        let shown = plain(&format!("{site}/{}", path.rsplit_once('-').map_or(path, |(path, _profile)| path).replace('_', "/")));
        let port = |h: &str| h.split(':').next().unwrap_or(h).to_string();
        port(host(&plain(&home))) == host(&shown)
    }
}

/// The web app an address belongs in, if the user has one for that site.
pub fn web_app<'a>(apps: &'a [App], address: &str) -> Option<&'a App> {
    let want = plain(address);
    let same: Vec<(&App, String)> =
        apps.iter().filter_map(|a| Some((a, plain(&a.address()?)))).filter(|(_, home)| host(home) == host(&want)).collect();
    // Two apps can share a site, like Docs and Sheets. The path tells them apart.
    let inside = same.iter().filter(|(_, home)| want.strip_prefix(home.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#'])));
    inside.max_by_key(|(_, home)| home.len()).or(if same.len() == 1 { same.first() } else { None }).map(|(app, _)| *app)
}

/// Whether windows of this class are a browser with tabs, not a web app.
pub fn is_browser(class: &str) -> bool {
    static BROWSER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:brave|chromium|google-chrome|chrome|firefox|org\.mozilla\.firefox|librewolf|zen|vivaldi|microsoft-edge|opera|helium|floorp|waterfox|thorium|ungoogled-chromium|app\.zen_browser)").unwrap()
    });
    BROWSER.is_match(class) && !class.contains("__")
}

/// Whether windows of this class show a page: a browser's or a web app's.
pub fn is_web_page(class: &str) -> bool {
    is_browser(class.split("__").next().unwrap_or(class))
}

/// Whether a browser window with this title shows a tab nothing was opened in.
pub fn is_empty_tab(title: &str) -> bool {
    let title = title.to_lowercase();
    ["new tab", "new private tab", "new incognito tab"].iter().any(|t| title.strip_prefix(t).is_some_and(|rest| rest.is_empty() || rest.starts_with(" - ") || rest.starts_with(" — ")))
        || title == "mozilla firefox"
}

/// Whether an address is just the site, and nothing in particular on it.
pub fn is_front_page(address: &str) -> bool {
    let plain = plain(address);
    host(&plain) == plain
}

/// The query, if the address is a search at `search` and nothing more.
pub fn query(address: &str, search: &str) -> Option<String> {
    let bare = |a: &'_ str| a.split_once("://").map_or(a, |(_, rest)| rest).trim_start_matches("www.").to_string();
    let query = bare(address).strip_prefix(&bare(search))?.to_string();
    if query.contains(['&', '#', '/']) {
        return None;
    }
    let (mut out, mut bytes) = (vec![], query.bytes());
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => u8::from_str_radix(&format!("{}{}", bytes.next()? as char, bytes.next()? as char), 16).ok()?,
            b => b,
        });
    }
    String::from_utf8(out).ok().map(|q| q.trim().to_string()).filter(|q| !q.is_empty() && !q.contains(char::is_control))
}

/// Visible desktop entries; an entry in the user's folder replaces the system one.
pub fn installed() -> Vec<App> {
    let mut dirs = vec![data_home()];
    let system = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let system = if system.is_empty() { "/usr/local/share:/usr/share".to_string() } else { system };
    dirs.extend(system.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
    let mut seen: HashMap<String, Option<App>> = HashMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir.join("applications")) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = file.strip_suffix(".desktop") else { continue };
            if !seen.contains_key(id) {
                let app = std::fs::read_to_string(entry.path()).ok().and_then(|t| parse(id, &t));
                seen.insert(id.to_string(), app);
            }
        }
    }
    let mut apps: Vec<App> = seen.into_values().flatten().collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// Changes whenever an app is added to or taken out of the user's own folder.
pub fn changed() -> Option<std::time::SystemTime> {
    std::fs::metadata(data_home().join("applications")).and_then(|m| m.modified()).ok()
}

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
}

fn parse(id: &str, text: &str) -> Option<App> {
    let mut fields: HashMap<&str, &str> = HashMap::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with('[') {
            inside = line.trim() == "[Desktop Entry]";
        } else if inside && let Some((k, v)) = line.split_once('=') {
            fields.entry(k.trim()).or_insert(v.trim());
        }
    }
    let on = |k: &str| fields.get(k) == Some(&"true");
    if fields.get("Type").is_some_and(|t| *t != "Application") || on("NoDisplay") || on("Hidden") {
        return None;
    }
    // Field codes like %U stand for files we aren't passing.
    let exec = fields.get("Exec")?.split(' ').filter(|w| !(w.len() == 2 && w.starts_with('%'))).collect::<Vec<_>>().join(" ");
    Some(App {
        id: id.to_string(),
        name: fields.get("Name")?.to_string(),
        exec,
        wm_class: fields.get("StartupWMClass").unwrap_or(&"").to_string(),
        keywords: fields.get("Keywords").unwrap_or(&"").to_lowercase(),
        terminal: on("Terminal"),
    })
}

/// What `omarchy default` is set to, read from the files it writes.
pub fn defaults() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let state = super::config::state_home().join("omarchy/defaults");
    for dir in [config_home().join("omarchy/defaults"), state] {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(value) = std::fs::read_to_string(entry.path())
                && let Some(line) = value.lines().find(|l| !l.trim().is_empty() && !l.starts_with('#'))
                && line.len() < 80
                && !out.iter().any(|(n, _)| *n == name)
            {
                out.push((name, line.trim().to_string()));
            }
        }
    }
    let list = |file: &str| {
        std::fs::read_to_string(config_home().join(file)).ok()?.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string)
    };
    if let Some(terminal) = list("xdg-terminals.list") {
        out.push(("terminal".into(), terminal.trim_end_matches(".desktop").into()));
    }
    if let Ok(mime) = std::fs::read_to_string(config_home().join("mimeapps.list"))
        && let Some(browser) = mime.lines().find_map(|l| l.strip_prefix("x-scheme-handler/https="))
    {
        out.push(("browser".into(), browser.trim_end_matches(';').trim_end_matches(".desktop").into()));
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// Themes `omarchy theme set` accepts: stock ones and the user's own.
pub fn themes() -> Vec<String> {
    let mut out: Vec<String> = [omarchy_path().join("themes"), config_home().join("omarchy/themes")]
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_browsers_from_web_apps() {
        assert!(is_browser("brave-origin") && is_browser("chromium") && is_browser("firefox"));
        assert!(!is_browser("brave-www.youtube.com__-Default") && is_web_page("brave-www.youtube.com__-Default"));
        assert!(!is_web_page("foot") && !is_web_page("herdr-app"));
        assert!(is_empty_tab("New Tab - Brave") && is_empty_tab("New Tab") && !is_empty_tab("New tables - Google Docs") && !is_empty_tab("Inbox - Gmail"));
    }

    #[test]
    fn parses_only_the_main_section() {
        let app = parse(
            "firefox",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nStartupWMClass=firefox\n[Desktop Action new]\nName=New Window\nExec=firefox --new-window",
        )
        .unwrap();
        assert_eq!((app.name.as_str(), app.exec.as_str()), ("Firefox", "firefox"));
        assert!(parse("x", "[Desktop Entry]\nName=X\nExec=x\nNoDisplay=true").is_none());
    }

    fn app(name: &str, exec: &str) -> App {
        parse(name, &format!("[Desktop Entry]\nName={name}\nExec={exec}")).unwrap()
    }

    #[test]
    fn a_site_opens_in_its_web_app() {
        let apps = [
            app("YouTube", "omarchy-launch-webapp https://youtube.com/"),
            app("Youtube Music", "omarchy-launch-webapp https://music.youtube.com"),
            app("Google Maps", "omarchy-launch-webapp https://maps.google.com"),
            app("Apple TV", "omarchy-launch-webapp \"https://tv.apple.com/gb\""),
            app("X", "omarchy-launch-webapp https://x.com/"),
            app("Docs", "brave --profile-directory=\"Profile 1\" --app=https://docs.google.com/document"),
            app("Sheets", "brave --app=https://docs.google.com/spreadsheets"),
            app("Bookmark", "xdg-open https://github.com"),
            app("Browser", "brave %U"),
        ];
        for (address, want) in [
            ("https://www.youtube.com/results?search_query=cats", Some("YouTube")),
            ("https://music.youtube.com/search?q=cats", Some("Youtube Music")),
            ("https://www.google.com/maps/search/cafe", Some("Google Maps")),
            ("https://www.google.com/search?q=maps", None),
            ("https://tv.apple.com/us/show/1", Some("Apple TV")),
            ("https://twitter.com/omarchy", Some("X")),
            ("https://docs.google.com/spreadsheets/d/1", Some("Sheets")),
            ("https://docs.google.com/document/d/1", Some("Docs")),
            ("https://docs.google.com/forms", None),
            ("https://github.com/x", None),
            ("https://notyoutube.com", None),
        ] {
            assert_eq!(web_app(&apps, address).map(|a| a.name.as_str()), want, "{address}");
        }
        assert_eq!(apps[0].command_at("https://youtube.com/a?b&c").unwrap(), ["omarchy-launch-webapp", "https://youtube.com/a?b&c"]);
        assert_eq!(apps[5].command_at("https://docs.google.com/document/d/1").unwrap(), ["uwsm-app", "--", "brave", "--profile-directory=Profile 1", "--app=https://docs.google.com/document/d/1"]);
        let focusing = app("Y", "omarchy-launch-or-focus-webapp YouTube \"https://youtube.com/\" --incognito");
        assert_eq!(focusing.command_at("https://youtube.com/a").unwrap(), ["omarchy-launch-webapp", "https://youtube.com/a", "--incognito"]);
    }

    #[test]
    fn knows_a_web_apps_windows() {
        let (tube, music, maps) = (
            app("YouTube", "omarchy-launch-webapp https://youtube.com/"),
            app("Youtube Music", "omarchy-launch-webapp https://music.youtube.com"),
            app("Google Maps", "omarchy-launch-webapp https://maps.google.com"),
        );
        assert!(tube.owns("brave-youtube.com__-Default"));
        assert!(tube.owns("chrome-www.youtube.com__results-Profile_1"));
        assert!(!tube.owns("brave-music.youtube.com__-Default") && music.owns("brave-music.youtube.com__-Default"));
        assert!(maps.owns("brave-www.google.com__maps_search_cafe-Default") && !maps.owns("brave-www.google.com__-Default"));
        assert!(!tube.owns("brave-origin") && !tube.owns("youtube.com"));
    }

    #[test]
    fn reads_the_query_out_of_a_search_address() {
        let search = "https://www.youtube.com/results?search_query=";
        assert_eq!(query("https://youtube.com/results?search_query=rust+%26+c%C3%A9", search).as_deref(), Some("rust & cé"));
        for other in ["https://www.youtube.com/results?search_query=a&sp=x", "https://www.youtube.com/results?search_query=", "https://www.youtube.com/watch?v=1", "https://www.youtube.com/results?search_query=a%0Ab"] {
            assert_eq!(query(other, search), None, "{other}");
        }
        assert!(is_front_page("https://www.youtube.com/") && !is_front_page("https://youtube.com/feed"));
    }
}
