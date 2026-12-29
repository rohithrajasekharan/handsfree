//! Bluetooth headsets, which can either play music well or be a microphone.
//!
//! Recording from one makes the sound system switch it to call quality. So
//! handsfree only does that while nothing plays on it: when something does, or is
//! about to, it lets go and puts the headset back to music itself, as the sound
//! system would only do so four seconds later.

use crate::{echo::tied, mic::ask};
use regex::Regex;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// The part of its name that a headset's microphone and speakers share.
pub fn address(node: &str) -> Option<String> {
    let rest = node.strip_prefix("bluez_input.").or_else(|| node.strip_prefix("bluez_output."))?;
    Some(rest.split('.').next().unwrap_or(rest).replace(':', "_"))
}

/// Whether a request, or the window it's made in, is about something with sound.
pub fn is_about_sound(text: &str) -> bool {
    static SOUND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(play|plays|playing|resume|unpause|replay|watch|listen|videos?|songs?|music|albums?|playlists?|movies?|films?|episodes?|trailers?|podcasts?|radio|",
            r"youtube|spotify|netflix|twitch|vimeo|soundcloud|hulu|disney|tidal|deezer|mpv|vlc|celluloid|omaview|jellyfin|plex)\b"
        ))
        .unwrap()
    });
    SOUND.is_match(text)
}

fn json(program: &str, args: &[&str]) -> Option<Value> {
    serde_json::from_slice(&ask(program, args).ok()?.stdout).ok()
}

/// The speakers and headphones that apps are playing sound on.
pub fn played_on() -> Vec<String> {
    let Some(streams) = json("pactl", &["-f", "json", "list", "sink-inputs"]) else { return vec![] };
    if !streams.as_array().is_some_and(|s| s.iter().any(sounds)) {
        return vec![];
    }
    json("pactl", &["-f", "json", "list", "sinks"]).map(|sinks| outputs(&streams, &sinks)).unwrap_or_default()
}

fn sounds(stream: &Value) -> bool {
    stream["corked"] == false && stream["mute"] == false
}

fn outputs(streams: &Value, sinks: &Value) -> Vec<String> {
    let playing: Vec<&Value> = streams.as_array().into_iter().flatten().filter(|s| sounds(s)).map(|s| &s["sink"]).collect();
    sinks.as_array().into_iter().flatten().filter(|s| playing.contains(&&s["index"])).filter_map(|s| s["name"].as_str()).map(Into::into).collect()
}

/// Knows whether an app plays sound on a headset, without asking all the time.
pub struct Playback {
    address: String,
    child: Child,
    changed: Arc<AtomicBool>,
    playing: bool,
}

impl Playback {
    pub fn follow(address: String) -> Option<Self> {
        let mut command = Command::new("pactl");
        command.arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = tied(&mut command).spawn().ok()?;
        let lines = BufReader::new(child.stdout.take()?).lines();
        let changed = Arc::new(AtomicBool::new(true));
        let tell = changed.clone();
        // Ends with the command.
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok).filter(|l| l.contains("sink-input")) {
                crate::trace!("sound: {line}");
                tell.store(true, Ordering::Relaxed);
            }
        });
        Some(Self { address, child, changed, playing: false })
    }

    pub fn playing(&mut self) -> bool {
        if self.changed.swap(false, Ordering::Relaxed) {
            self.playing = played_on().iter().any(|s| address(s).is_some_and(|a| a == self.address));
        }
        self.playing
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How a headset played music before its microphone was used. Dropping this puts
/// it back, so do that after the last recording from it has stopped.
pub struct Music {
    microphone: String,
    device: u64,
    profile: u64,
}

impl Music {
    /// Nothing if it's in a call already, which isn't ours to end.
    pub fn of(microphone: &str) -> Option<Self> {
        let (device, profile) = music_profile(&json("pw-dump", &[])?, &address(microphone)?)?;
        Some(Self { microphone: microphone.into(), device, profile })
    }

    /// Whether something still records from it.
    fn in_use(&self) -> bool {
        let id = json("pactl", &["-f", "json", "list", "sources"])
            .and_then(|s| s.as_array()?.iter().find(|s| s["name"] == self.microphone.as_str()).map(|s| s["index"].clone()));
        let recordings = json("pactl", &["-f", "json", "list", "source-outputs"]);
        id.is_some_and(|id| recordings.as_ref().and_then(Value::as_array).is_some_and(|r| r.iter().any(|r| r["source"] == id)))
    }
}

fn music_profile(dump: &Value, address: &str) -> Option<(u64, u64)> {
    let name = format!("bluez_card.{address}");
    let device = dump.as_array()?.iter().find(|o| o["info"]["props"]["device.name"] == name.as_str())?;
    let profile = &device["info"]["params"]["Profile"][0];
    let playing = profile["name"].as_str().is_some_and(|n| n.starts_with("a2dp") || n == "bap-sink");
    playing.then(|| Some((device["id"].as_u64()?, profile["index"].as_u64()?)))?
}

impl Drop for Music {
    fn drop(&mut self) {
        // Handsfree's own recordings take a moment to go. What stays is someone
        // else's, such as a call, and needs the microphone.
        for _ in 0..8 {
            if !self.in_use() {
                // Not saved: it's how things were, not a new choice.
                let profile = format!("{{ index: {}, save: false }}", self.profile);
                return crate::log::note(match ask("pw-cli", &["set-param", &self.device.to_string(), "Profile", &profile]) {
                    Ok(_) => "headset back to music",
                    Err(_) => "the sound system didn't answer when the headset went back to music",
                });
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        crate::log::note("headset left as it is, something else uses its microphone");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_headsets_parts_belong_together() {
        assert_eq!(address("bluez_input.00:11:22:33:44:55"), address("bluez_output.00_11_22_33_44_55.1"));
        assert_eq!(address("alsa_input.pci-0000_00_1f.3.analog-stereo"), None);
    }

    #[test]
    fn knows_where_sound_plays() {
        let sinks = json!([{"index": 58, "name": "tv"}, {"index": 66, "name": "bluez_output.00_11.1"}]);
        let stream = |corked: bool, mute: bool| json!([{"sink": 66, "corked": corked, "mute": mute}]);
        assert_eq!(outputs(&stream(false, false), &sinks), ["bluez_output.00_11.1"]);
        assert!(outputs(&stream(true, false), &sinks).is_empty(), "paused");
        assert!(outputs(&stream(false, true), &sinks).is_empty(), "muted");
    }

    #[test]
    fn only_goes_back_to_music() {
        let dump = |name: &str| json!([{"id": 7, "info": {}}, {"id": 116, "info": {"props": {"device.name": "bluez_card.00_11"}, "params": {"Profile": [{"index": 131076, "name": name}]}}}]);
        assert_eq!(music_profile(&dump("a2dp-sink"), "00_11"), Some((116, 131076)));
        assert_eq!(music_profile(&dump("headset-head-unit"), "00_11"), None);
        assert_eq!(music_profile(&dump("a2dp-sink"), "11_22"), None);
    }

    #[test]
    fn expects_sound() {
        for text in ["play the first one", "search for jazz on YouTube", "resume", "open the video", "(3) Lofi - YouTube"] {
            assert!(is_about_sound(text), "{text}");
        }
        for text in ["open a terminal", "show my display settings", "run ls", "player piano"] {
            assert!(!is_about_sound(text), "{text}");
        }
    }
}
