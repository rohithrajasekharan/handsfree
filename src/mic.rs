//! Microphones: which there are, and keeping the one in use at a level speech
//! can be made out at.
//!
//! Many laptops come with every microphone gain at its maximum. Room noise then
//! fills most of the range, and speech on top of it is cut off into noise that
//! no recogniser can read. So while handsfree listens it turns such a microphone
//! down, and puts the user's own level back when it stops.

use crate::omarchy::config::state_home;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    io::Read,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mic {
    /// PipeWire's name, which settings store.
    pub name: String,
    /// What people call it.
    pub label: String,
    pub default: bool,
    pub muted: bool,
    /// Raw per-channel volumes; 65536 is 100%.
    volumes: Vec<u32>,
    /// The volume at which the hardware amplifies nothing.
    base: u32,
}

impl Mic {
    /// Where to start with a microphone never heard before: more than 36 dB of
    /// amplification has drowned speech wherever it was seen.
    fn guess(&self) -> f32 {
        let loudest = self.volumes.iter().copied().max().unwrap_or(0);
        if self.base == 0 || loudest == 0 {
            return 0.0;
        }
        let amplified = 60.0 * (loudest as f32 / self.base as f32).log10();
        (36.0 - amplified).clamp(-30.0, 0.0)
    }
}

/// Ask the sound system something. It can hang, and then nothing that waits
/// for it ever hears back.
pub fn ask(program: &str, args: &[&str]) -> Result<Output> {
    ask_within(Duration::from_secs(3), program, args)
}

fn ask_within(limit: Duration, program: &str, args: &[&str]) -> Result<Output> {
    let child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = child.with_context(|| format!("running {program}"))?;
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    // Reads along, since a long answer doesn't fit in a pipe.
    let reader = std::thread::spawn(move || {
        let (mut stdout, mut stderr) = (vec![], vec![]);
        let _ = out.read_to_end(&mut stdout);
        let _ = err.read_to_end(&mut stderr);
        (stdout, stderr)
    });
    let until = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the computer's sound system isn't answering. `omarchy restart audio` in a terminal starts it again");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let (stdout, stderr) = reader.join().unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = ask("pactl", args)?;
    if !out.status.success() {
        bail!("pactl {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn list() -> Result<Vec<Mic>> {
    let all = serde_json::from_str(&pactl(&["-f", "json", "list", "sources"])?)?;
    Ok(parse(&all, &pactl(&["get-default-source"]).unwrap_or_default()))
}

fn parse(sources: &Value, default: &str) -> Vec<Mic> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut mics: Vec<Mic> = sources
        .as_array()
        .into_iter()
        .flatten()
        // A monitor records what the speakers play, which is never the user.
        .filter(|s| !text(&s["name"]).ends_with(".monitor") && s["properties"]["device.class"] != "monitor" && s["monitor_source"].as_str().unwrap_or("").is_empty())
        .map(|s| {
            let name = text(&s["name"]);
            let port = text(&s["active_port"]);
            let port = s["ports"].as_array().into_iter().flatten().find(|p| p["name"] == port.as_str()).map(|p| text(&p["description"])).unwrap_or_default();
            let device = text(&s["description"]);
            Mic {
                default: name == default,
                label: if port.is_empty() || port == "Microphone" { device } else { format!("{port} ({device})") },
                muted: s["mute"] == true,
                volumes: s["volume"].as_object().into_iter().flatten().filter_map(|(_, v)| v["value"].as_u64()).map(|v| v as u32).collect(),
                base: s["base_volume"]["value"].as_u64().unwrap_or(0) as u32,
                name,
            }
        })
        .collect();
    mics.sort_by_key(|m| (!m.default, m.label.clone()));
    mics
}

/// The one a setting means: by name, or the system default when empty or gone.
pub fn find(setting: &str) -> Result<Mic> {
    let mics = list()?;
    mics.iter()
        .find(|m| !setting.is_empty() && m.name == setting)
        .or_else(|| mics.iter().find(|m| m.default))
        .or(mics.first())
        .cloned()
        .context("this computer has no microphone")
}

/// One to use while a headset plays music: the computer's own if it has one.
pub fn besides_headsets() -> Option<Mic> {
    let own = |m: &Mic| m.name.starts_with("alsa_input.pci");
    let mut mics: Vec<Mic> = list().ok()?.into_iter().filter(|m| !m.muted && !m.name.starts_with("bluez")).collect();
    mics.sort_by_key(|m| !own(m));
    mics.into_iter().next()
}

pub fn unmute(name: &str) -> Result<()> {
    pactl(&["set-source-mute", name, "0"]).map(drop)
}

fn db(level: f32) -> f32 {
    20.0 * level.max(1e-5).log10()
}

/// How loud a moment is, leaving out any constant offset.
pub fn loudness(samples: &[f32]) -> f32 {
    let n = samples.len().max(1) as f32;
    let mean = samples.iter().sum::<f32>() / n;
    db((samples.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / n).sqrt())
}

/// For a meter: 0 is a quiet room, 1 is as loud as it goes.
pub fn meter(samples: &[f32]) -> f32 {
    ((loudness(samples) + 52.0) / 46.0).clamp(0.0, 1.0)
}

fn clipped(samples: &[f32]) -> f32 {
    samples.iter().filter(|s| s.abs() > 0.985).count() as f32 / samples.len().max(1) as f32
}

/// Moments the leveler looks back over: 0.8 seconds holds a gap between words.
const WINDOW: usize = 10;

/// What to multiply the microphone's gain by, in decibels, if anything.
fn correction(clipped: f32, quietest: Option<f32>, lowered: bool) -> Option<f32> {
    if clipped > 0.01 {
        return Some(-12.0);
    }
    match quietest? {
        // Leave speech at least 30 dB above the noise before it's cut off.
        floor if floor > -32.0 => Some(-36.0 - floor),
        // The room went quiet, or it was turned down too far.
        floor if floor < -62.0 && lowered => Some(8.0),
        _ => None,
    }
}

/// PipeWire's volume scale is cubic.
fn scaled(volume: u32, gain_db: f32) -> u32 {
    (volume as f32 * 10f32.powf(gain_db / 60.0)).round() as u32
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    /// The level that worked last time, so the first word is clear too.
    learned: BTreeMap<String, f32>,
    /// The user's own volumes, while ours are in place.
    restore: BTreeMap<String, Vec<u32>>,
}

impl Memory {
    fn path() -> PathBuf {
        state_home().join("handsfree/microphones.json")
    }
    fn load() -> Self {
        std::fs::read(Self::path()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }
    fn save(&self) {
        let path = Self::path();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(self).unwrap()) {
            eprintln!("handsfree: couldn't remember the microphone's level: {e}");
        }
    }
}

fn set(name: &str, volumes: &[u32]) -> Result<()> {
    let volumes: Vec<String> = volumes.iter().map(u32::to_string).collect();
    let mut args = vec!["set-source-volume", name];
    args.extend(volumes.iter().map(String::as_str));
    pactl(&args).map(drop)
}

/// Put back levels a handsfree that was killed couldn't.
pub fn recover() {
    let mut memory = Memory::load();
    if memory.restore.is_empty() {
        return;
    }
    // What can't be put back now is tried again next time.
    memory.restore.retain(|name, volumes| set(name, volumes).is_err());
    memory.save();
}

/// Holds one microphone at a usable level until dropped.
pub struct Leveler {
    name: String,
    was: Vec<u32>,
    /// How far below the user's level it is, in decibels.
    cut: f32,
    recent: VecDeque<f32>,
    /// Moments still to come that were recorded before the last change.
    settling: usize,
}

impl Leveler {
    pub fn new(mic: &Mic) -> Self {
        let mut leveler = Self { name: mic.name.clone(), was: mic.volumes.clone(), cut: 0.0, recent: VecDeque::new(), settling: 0 };
        // Before anything is recorded, so the first word is clear too.
        leveler.change(Memory::load().learned.get(&mic.name).copied().unwrap_or(mic.guess()));
        // Some crackle for half a second when they're switched on.
        leveler.settling = 8;
        leveler
    }

    fn change(&mut self, gain_db: f32) {
        let cut = (self.cut + gain_db).clamp(-48.0, 0.0);
        if (cut - self.cut).abs() < 1.0 || self.was.is_empty() {
            return;
        }
        // Written down first, so there is no moment a crash could lose it.
        let mut memory = Memory::load();
        memory.restore.entry(self.name.clone()).or_insert_with(|| self.was.clone());
        memory.learned.insert(self.name.clone(), cut);
        memory.save();
        let volumes: Vec<u32> = self.was.iter().map(|v| scaled(*v, cut)).collect();
        match set(&self.name, &volumes) {
            Ok(()) => {
                crate::trace!("microphone gain {:+.0} dB, now {cut:.0} dB from the user's level", cut - self.cut);
                self.cut = cut;
                self.recent.clear();
            }
            Err(e) => eprintln!("handsfree: {e:#}"),
        }
    }

    /// `waiting` is how many more moments are already recorded, unread.
    pub fn hear(&mut self, samples: &[f32], waiting: usize) {
        if self.settling > 0 {
            self.settling -= 1;
            return;
        }
        self.recent.push_back(loudness(samples));
        if self.recent.len() > WINDOW {
            self.recent.pop_front();
        }
        let quietest = (self.recent.len() == WINDOW).then(|| self.recent.iter().copied().fold(0.0, f32::min));
        if let Some(gain) = correction(clipped(samples), quietest, self.cut < 0.0) {
            self.change(gain);
            // Those were recorded at the old level, and PipeWire takes a moment.
            self.settling = waiting + 4;
        }
    }
}

impl Drop for Leveler {
    fn drop(&mut self) {
        if self.cut == 0.0 {
            return;
        }
        let ours: Vec<u32> = self.was.iter().map(|v| scaled(*v, self.cut)).collect();
        // Unless someone moved the slider meanwhile; then theirs stands.
        let put_back = list().and_then(|all| {
            let untouched = all.iter().any(|m| m.name == self.name && m.volumes.iter().zip(&ours).all(|(a, b)| a.abs_diff(*b) < 700));
            if untouched { set(&self.name, &self.was) } else { Ok(()) }
        });
        if put_back.is_err() {
            // `recover` tries again.
            return;
        }
        let mut memory = Memory::load();
        memory.restore.remove(&self.name);
        memory.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doesnt_wait_forever() {
        let started = Instant::now();
        let error = ask_within(Duration::from_millis(80), "sleep", &["20"]).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2) && error.to_string().contains("isn't answering"));
        let long = ask_within(Duration::from_secs(20), "seq", &["60000"]).unwrap();
        assert!(long.status.success() && long.stdout.ends_with(b"\n60000\n"), "all of it, though it doesn't fit in a pipe");
    }

    #[test]
    fn reads_pactl() {
        let sources = serde_json::json!([
            {"name": "speakers.monitor", "description": "Monitor", "volume": {}},
            {"name": "cam", "description": "USB Webcam Mono", "mute": true, "volume": {"mono": {"value": 65536}}, "active_port": "m", "ports": [{"name": "m", "description": "Microphone"}]},
            {"name": "laptop", "description": "Built-in Audio", "mute": false, "volume": {"front-left": {"value": 65536}, "front-right": {"value": 30000}}, "base_volume": {"value": 6554}, "active_port": "i", "ports": [{"name": "h", "description": "Headset"}, {"name": "i", "description": "Internal Microphone"}]},
        ]);
        let mics = parse(&sources, "laptop");
        let labels: Vec<_> = mics.iter().map(|m| (m.label.as_str(), m.default, m.muted)).collect();
        assert_eq!(labels, [("Internal Microphone (Built-in Audio)", true, false), ("USB Webcam Mono", false, true)]);
        assert_eq!(mics[0].volumes, [65536, 30000]);
        assert!((mics[0].guess() + 24.0).abs() < 0.1, "60 dB of amplification is too much");
        assert_eq!(mics[1].guess(), 0.0);
    }

    #[test]
    fn turns_a_drowned_microphone_down_and_leaves_a_good_one() {
        // The laptop this was found on: noise at -11 dBFS, peaks cut off.
        assert_eq!(correction(0.0, Some(-11.0), false), Some(-25.0));
        assert_eq!(correction(0.05, None, false), Some(-12.0));
        assert_eq!(correction(0.0, Some(-36.0), true), None);
        assert_eq!(correction(0.0, Some(-50.0), false), None);
        assert_eq!(correction(0.0, Some(-70.0), false), None, "never above the user's level");
        assert_eq!(correction(0.0, Some(-70.0), true), Some(8.0));
        // 40% on the slider is 24 dB down.
        assert!(scaled(65536, -24.0).abs_diff(65536 * 2 / 5) < 200);
    }

    #[test]
    fn measures_loudness_without_the_offset() {
        assert!(loudness(&[0.2; 1280]) < -90.0);
        assert!((loudness(&(0..1280).map(|i| if i % 2 == 0 { 0.1 } else { -0.1 }).collect::<Vec<_>>()) + 20.0).abs() < 0.1);
        assert_eq!(meter(&[0.0; 1280]), 0.0);
    }
}
