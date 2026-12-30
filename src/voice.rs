//! Listens on this machine only: microphone to words, looking at what was said
//! so far now and then, so work can start before a sentence ends.

use crate::{
    mic::{self, Leveler, Mic},
    omarchy::config::home,
};
use anyhow::{Context, Result, bail};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// The sentence so far; later words can still change earlier ones. Whether
    /// the speaker is pausing, and may be done.
    Partial(String, bool),
    /// What was said, and how the second model heard it if that differs. It's
    /// only asked when the first try is nothing handsfree knows.
    Final(String, Option<String>),
    Level(f32),
    /// The microphone is on but gives nothing yet, or now it does.
    Waking(bool),
    Problem(String),
}

/// NVIDIA's Parakeet for English in its small size, converted by the sherpa-onnx
/// project. It hears a sentence as a whole, which short commands need: a model
/// that writes along word by word got six in ten of them wrong.
const NAME: &str = "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2";
const SHA256: &str = "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b";
/// Silero's detector of whether someone is speaking.
const DETECTOR: &str = "silero_vad.int8.onnx";
const DETECTOR_SHA256: &str = "c36d490aff5ab924ca6c7aeec4d8f6bd3d22db6fa17611b9c5b17eae58ac3a20";
const URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/";
/// Telegram's TinyASR for a second try. It can be told which names to expect, which
/// the first can't, but often hears nothing in a single word like "stop".
const SECOND: &str = "en-ru-uk.tzf";
const SECOND_DETECTOR: &str = "silero_vad.onnx";
const SECOND_FILES: [(&str, &str); 2] = [
    (SECOND_DETECTOR, "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13"),
    (SECOND, "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53"),
];
const SECOND_URL: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/";

pub fn model_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home().join(".local/share"), PathBuf::from)
        .join("handsfree/speech")
}

fn second_dir() -> PathBuf {
    model_dir().join("second")
}

/// How much of the download is here, from 0 to 1.
pub fn progress() -> f32 {
    const SIZE: f32 = 108_035_095.0;
    const SECOND_SIZE: f32 = 33_400_935.0;
    let size = |file: PathBuf| std::fs::metadata(file).map_or(0.0, |m| m.len() as f32);
    let first = if installed() { SIZE } else { size(partial()) };
    ((first + size(fresh("second").join(format!("{SECOND}.gz")))) / (SIZE + SECOND_SIZE)).min(1.0)
}

fn partial() -> PathBuf {
    model_dir().with_file_name("speech.tar.bz2.part")
}

/// Where a model is put together, so that a half-finished one is never used.
fn fresh(of: &str) -> PathBuf {
    model_dir().with_file_name(format!("{of}.new"))
}

pub fn installed() -> bool {
    cfg!(feature = "voice") && model_dir().join("tokens.txt").is_file()
}

fn complete() -> bool {
    installed() && second_dir().join(SECOND).is_file()
}

/// Whether voice was set up by an earlier version, which had other models.
pub fn outdated() -> bool {
    cfg!(feature = "voice") && !complete() && (installed() || model_dir().with_file_name("voice").join("tokens.txt").is_file())
}

/// Download the models, check them, and unpack them.
pub fn install() -> Result<()> {
    if !cfg!(feature = "voice") {
        bail!("this handsfree was built without voice");
    }
    let dir = model_dir();
    let parent = dir.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    if !installed() {
        println!("Downloading the speech model (108 MB)…");
        first(&dir)?;
        // The one it replaces, which nothing uses any more.
        let _ = std::fs::remove_dir_all(parent.join("voice"));
    }
    if !complete() {
        println!("Downloading the second speech model, for names (35 MB)…");
        if let Err(e) = second(&second_dir()) {
            // Talking works without it.
            eprintln!("The second speech model isn't here yet ({e:#}). Run `handsfree setup --voice` to try again.");
        }
    }
    Ok(())
}

/// Download the first model and put it at `place`, whole or not at all.
fn first(place: &std::path::Path) -> Result<()> {
    let fresh = fresh("speech");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    let archive = partial();
    fetch(&format!("{URL}{NAME}"), SHA256, &archive)?;
    run("tar", &["-xjf".as_ref(), archive.as_ref(), "-C".as_ref(), fresh.as_ref(), "--exclude=test_wavs".as_ref()])?;
    // The archive wraps it in a folder or two.
    let model = holding(&fresh, "tokens.txt", 3).context("the download holds no speech model")?;
    fetch(&format!("{URL}{DETECTOR}"), DETECTOR_SHA256, &model.join("detector.onnx"))?;
    let _ = std::fs::remove_dir_all(place);
    std::fs::rename(&model, place)?;
    let _ = std::fs::remove_dir_all(&fresh);
    let _ = std::fs::remove_file(&archive);
    Ok(())
}

/// The folder in or under `dir` with a file of this name.
fn holding(dir: &std::path::Path, name: &str, depth: usize) -> Option<PathBuf> {
    if dir.join(name).is_file() {
        return Some(dir.into());
    }
    let inside = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir());
    if depth == 0 { None } else { inside.filter_map(|d| holding(&d, name, depth - 1)).next() }
}

/// The same for the second model. Takes the place of the one before 0.7.0, too.
fn second(place: &std::path::Path) -> Result<()> {
    let fresh = fresh("second");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    for (file, sha256) in SECOND_FILES {
        let packed = fresh.join(format!("{file}.gz"));
        fetch(&format!("{SECOND_URL}{file}.gz"), sha256, &packed)?;
        run("gzip", &["-d".as_ref(), packed.as_ref()])?;
    }
    let _ = std::fs::remove_dir_all(place);
    std::fs::rename(&fresh, place)?;
    Ok(())
}

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let status = std::process::Command::new(program).args(args).status().with_context(|| format!("running {program}"))?;
    if status.success() { Ok(()) } else { bail!("{program} failed ({status})") }
}

fn fetch(url: &str, sha256: &str, to: &std::path::Path) -> Result<()> {
    run("curl", &["-fL".as_ref(), "--progress-bar".as_ref(), "-o".as_ref(), to.as_ref(), url.as_ref()])?;
    let sum = std::process::Command::new("sha256sum").arg(to).output()?;
    if !String::from_utf8_lossy(&sum.stdout).starts_with(sha256) {
        let _ = std::fs::remove_file(to);
        bail!("the download doesn't match its published checksum, so it was thrown away");
    }
    Ok(())
}

/// What handsfree knows, to hear by.
pub struct Known {
    /// Whether words are something it can act on as they are.
    pub request: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// Names that may have been said, given what was heard, the likeliest first; and
    /// whether it's likely to be one of them.
    pub names: Box<dyn Fn(&str) -> Names + Send + Sync>,
}

pub type Names = (Vec<String>, bool);

#[cfg(feature = "voice")]
pub use engine::Voice;

#[cfg(not(feature = "voice"))]
pub struct Voice;

#[cfg(not(feature = "voice"))]
impl Voice {
    pub fn start(_: tokio::sync::mpsc::UnboundedSender<Heard>, _: Known) -> Self {
        Self
    }
    pub fn listen(&self, _: &str, _: bool) {}
    pub fn pause(&self) {}
    pub fn request_began(&self, _: &[&str]) {}
    pub fn request_over(&self) {}
}

#[cfg(feature = "voice")]
mod engine {
    use super::*;
    use crate::{
        echo::{Canceller, tied},
        headset::{self, Music, Playback},
        log,
    };
    use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};
    use std::{
        collections::VecDeque,
        io::Read,
        os::fd::AsRawFd,
        path::Path,
        process::{Child, Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };
    use tokio::sync::mpsc::UnboundedSender;

    const RATE: i32 = 16_000;
    /// 80 ms.
    const CHUNK: usize = RATE as usize * 80 / 1000;
    const THREADS: usize = 3;
    /// The first model takes about a second to load, so keep it for a while.
    const KEEP: Duration = Duration::from_secs(600);
    /// How long a headset has to be quiet before its microphone is used again:
    /// longer than a page takes to start a video, or the gap between two songs.
    const QUIET: Duration = Duration::from_secs(8);

    enum Order {
        /// Which microphone, or the default; and whether to manage its level.
        Listen(String, bool),
        Pause,
        /// Whether a request is being carried out that may play something.
        ExpectSound(bool),
    }

    /// Handle to the listening thread. Dropping it waits until the microphone
    /// is back at the user's level.
    pub struct Voice(Option<mpsc::Sender<Order>>, Option<std::thread::JoinHandle<()>>);

    impl Drop for Voice {
        fn drop(&mut self) {
            drop(self.0.take());
            let Some(thread) = self.1.take() else { return };
            // It may have a sound system to wait for that no longer answers.
            let until = Instant::now() + Duration::from_secs(8);
            while !thread.is_finished() {
                if Instant::now() > until {
                    return log::note("the voice part didn't stop in time");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = thread.join();
        }
    }

    /// Turns sound into sentences.
    pub struct Ears {
        recognizer: OfflineRecognizer,
        detector: VoiceActivityDetector,
        /// The sentence so far, from a little before it began.
        sound: Vec<f32>,
        speaking: bool,
        /// Moments since the last word.
        quiet: u32,
        /// How much of the sentence was looked at last, and how long that took.
        looked: usize,
        took: Duration,
        last: String,
        second: Second,
        /// How loud the last few seconds were.
        room: VecDeque<f32>,
        /// How the second model heard it.
        other: Option<String>,
    }

    /// Loaded after the first, so that can start listening.
    enum Second {
        None,
        Loading(std::thread::JoinHandle<Option<tinyasr::Models>>),
        Ready(Box<tinyasr::Models>),
    }

    impl Second {
        fn load(dir: PathBuf) -> Self {
            if !dir.join(SECOND).is_file() {
                return Self::None;
            }
            Self::Loading(std::thread::spawn(move || {
                let mut models = tinyasr::Models::load_file(dir.join(SECOND), dir.join(SECOND_DETECTOR)).ok()?;
                models.set_threads(THREADS);
                Some(models)
            }))
        }

        fn read(&mut self, sound: &[f32], (names, likely): Names) -> Option<String> {
            /// As many as it takes.
            const NAMES: usize = 64;
            /// How much it leans towards them. Any more than its usual when no name was
            /// said, and "close the popup" turns into "Claude support".
            const LEAN: f32 = 2.5;
            if let Self::Loading(_) = self {
                let Self::Loading(thread) = std::mem::replace(self, Self::None) else { unreachable!() };
                match thread.join() {
                    Ok(Some(models)) => *self = Self::Ready(Box::new(models)),
                    _ => log::note("the second speech model didn't load"),
                }
            }
            let Self::Ready(models) = self else { return None };
            let mut reading = tinyasr::Transcription::new(models, "en", tinyasr::DEFAULT_BEAM).ok()?;
            let names: Vec<&str> = names.iter().take(NAMES).map(String::as_str).collect();
            reading.set_context_phrases(&names, if likely { LEAN } else { tinyasr::DEFAULT_CONTEXT_SCORE });
            reading.push(&padded(sound));
            reading.finish();
            let said: String = reading.flatten().map(|w| if w.join { w.text } else { format!(" {}", w.text) }).collect();
            Some(tidy(&said)).filter(|t| !t.is_empty())
        }
    }

    fn recognizer(dir: &Path) -> Option<OfflineRecognizer> {
        let files: Vec<String> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path().to_string_lossy().into_owned()).filter(|p| p.ends_with(".onnx")).collect();
        // Their names also say how they were made smaller.
        let part = |name: &str| files.iter().find(|p| p.rsplit('/').next().unwrap().starts_with(name)).cloned();
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.transducer.encoder = Some(part("encoder")?);
        config.model_config.transducer.decoder = Some(part("decoder")?);
        config.model_config.transducer.joiner = Some(part("joiner")?);
        config.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
        config.model_config.model_type = Some("nemo_transducer".into());
        config.model_config.num_threads = THREADS as i32;
        config.model_config.provider = Some("cpu".into());
        config.decoding_method = Some("greedy_search".into());
        OfflineRecognizer::create(&config)
    }

    fn read(recognizer: &OfflineRecognizer, sound: &[f32]) -> String {
        let stream = recognizer.create_stream();
        stream.accept_waveform(RATE, &padded(sound));
        recognizer.decode(&stream);
        stream.get_result().map(|r| tidy(&r.text)).unwrap_or_default()
    }

    /// The models are used to a moment of silence on both sides.
    fn padded(sound: &[f32]) -> Vec<f32> {
        let mut padded = vec![0.0; RATE as usize / 5];
        padded.extend_from_slice(sound);
        padded.resize(padded.len() + RATE as usize / 4, 0.0);
        padded
    }

    /// Kept from before a sentence, since its first letter can be soft.
    const BEFORE: usize = CHUNK * 5;
    /// A quarter of a second: they may be done, so see what they said.
    const PAUSE: u32 = 2;
    /// Just over half a second, of which the detector takes a tenth.
    const END: u32 = 6;
    const LONGEST: usize = RATE as usize * 25;

    impl Ears {
        pub fn load(dir: &Path) -> Result<Self> {
            let file = |name: &str| Some(dir.join(name).to_string_lossy().into_owned());
            let again = "delete its folder and run `handsfree setup --voice` again";
            let recognizer = recognizer(dir).with_context(|| format!("the speech model didn't load; {again}"))?;
            let mut config = VadModelConfig { sample_rate: RATE, num_threads: 1, ..Default::default() };
            config.silero_vad = SileroVadModelConfig {
                model: file("detector.onnx"),
                threshold: 0.4,
                min_silence_duration: 0.1,
                min_speech_duration: 0.08,
                window_size: 512,
                max_speech_duration: 60.0,
            };
            let detector = VoiceActivityDetector::create(&config, 30.0).with_context(|| format!("the speech detector didn't load; {again}"))?;
            Ok(Self { recognizer, detector, sound: vec![], speaking: false, quiet: 0, looked: 0, took: Duration::ZERO, last: String::new(), second: Second::load(dir.join("second")), room: VecDeque::new(), other: None })
        }

        pub fn hear(&mut self, samples: &[f32], known: &Known) -> Option<Heard> {
            let louder = self.louder(samples);
            self.detector.accept_waveform(&louder);
            // Only whether there's speech is of use, not its idea of sentences.
            while !self.detector.is_empty() {
                self.detector.pop();
            }
            self.sound.extend_from_slice(samples);
            if self.detector.detected() {
                self.speaking = true;
                self.quiet = 0;
                self.other = None;
                // Often enough to notice "stop", but never half the time.
                let fresh = (self.sound.len() - self.looked) as f32 / RATE as f32;
                if fresh > (self.took.as_secs_f32() * 4.0).max(0.6) {
                    return self.look().then(|| Heard::Partial(self.last.clone(), false));
                }
            } else if !self.speaking {
                let extra = self.sound.len().saturating_sub(BEFORE);
                self.sound.drain(..extra);
                return None;
            } else {
                self.quiet += 1;
            }
            let full = self.sound.len() > LONGEST;
            if self.quiet == PAUSE || full {
                self.look();
                // Now, so it's ready by the time they turn out to be done.
                if !self.last.is_empty() && !(known.request)(&self.last) {
                    self.other = self.second.read(&self.sound, (known.names)(&self.last)).filter(|o| *o != self.last);
                }
            }
            if self.quiet >= END || full {
                let (said, other) = (std::mem::take(&mut self.last), self.other.take());
                self.forget();
                return Some(Heard::Final(said, other));
            }
            (self.quiet == PAUSE && !self.last.is_empty()).then(|| Heard::Partial(self.last.clone(), true))
        }

        /// The detector overlooks soft speech, so what it gets is turned up in a
        /// quiet room, where there's no noise to turn up along with it.
        fn louder(&mut self, samples: &[f32]) -> Vec<f32> {
            const FLOOR: f32 = -45.0;
            const MOST: f32 = 15.0;
            self.room.push_back(mic::loudness(samples));
            if self.room.len() > Gate::RECENT {
                self.room.pop_front();
            }
            let floor = self.room.iter().copied().fold(0.0, f32::min);
            let gain = 10f32.powf((FLOOR - floor).clamp(0.0, MOST) / 20.0);
            samples.iter().map(|s| (s * gain).clamp(-1.0, 1.0)).collect()
        }

        /// Read the whole sentence so far. Whether that says anything new.
        fn look(&mut self) -> bool {
            let started = Instant::now();
            let text = read(&self.recognizer, &self.sound);
            self.looked = self.sound.len();
            self.took = started.elapsed();
            let new = text != self.last && !text.is_empty();
            self.last = text;
            new
        }

        /// Whether someone is in the middle of a sentence.
        pub fn busy(&self) -> bool {
            self.speaking
        }

        fn forget(&mut self) {
            self.detector.reset();
            self.sound.clear();
            self.last.clear();
            self.other = None;
            (self.speaking, self.quiet, self.looked) = (false, 0, 0);
        }
    }

    /// Lets the speech model rest while nobody is speaking, since the bar can
    /// stay open all day.
    #[derive(Default)]
    struct Gate {
        /// How loud the last few seconds were, moment by moment.
        recent: VecDeque<f32>,
        /// The last half second, for the start of the word that opens it.
        held: VecDeque<Vec<f32>>,
        /// Moments left before it closes.
        open: u32,
    }

    impl Gate {
        const RECENT: usize = 40;
        const HELD: usize = 6;
        /// Longer than it takes to call a sentence finished.
        const LINGER: u32 = 34;

        /// What the model should hear now, and whether that starts afresh.
        fn pass(&mut self, samples: Vec<f32>) -> (Vec<Vec<f32>>, bool) {
            let loudness = mic::loudness(&samples).max(-65.0);
            let room = self.recent.iter().copied().fold(loudness, f32::min);
            self.recent.push_back(loudness);
            if self.recent.len() > Self::RECENT {
                self.recent.pop_front();
            }
            let was_open = self.open > 0;
            // Until there's a quiet moment to compare with, anything may be speech.
            if loudness > room + 6.0 || self.recent.len() < Self::HELD {
                self.open = Self::LINGER;
            } else {
                self.open = self.open.saturating_sub(1);
            }
            if was_open {
                return (vec![samples], false);
            }
            self.held.push_back(samples);
            if self.open > 0 {
                return (self.held.drain(..).collect(), true);
            }
            if self.held.len() > Self::HELD {
                self.held.pop_front();
            }
            (vec![], false)
        }
    }

    fn tidy(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    impl Voice {
        pub fn start(out: UnboundedSender<Heard>, known: Known) -> Self {
            let (tx, rx) = mpsc::channel();
            let thread = std::thread::Builder::new().name("voice".into()).spawn(move || work(rx, out, known)).expect("spawning a thread");
            Self(Some(tx), Some(thread))
        }
        pub fn listen(&self, microphone: &str, level: bool) {
            self.order(Order::Listen(microphone.into(), level));
        }
        pub fn pause(&self) {
            self.order(Order::Pause);
        }
        /// With what it's about: what was said, and the window it's for.
        pub fn request_began(&self, about: &[&str]) {
            if about.iter().any(|a| headset::is_about_sound(a)) {
                self.order(Order::ExpectSound(true));
            }
        }
        pub fn request_over(&self) {
            self.order(Order::ExpectSound(false));
        }
        fn order(&self, order: Order) {
            if let Some(orders) = &self.0 {
                let _ = orders.send(order);
            }
        }
    }

    /// One stream of sound, stopped when dropped.
    struct Recording(Child);

    impl Recording {
        fn start(target: &str, properties: &str) -> Result<Self> {
            let mut command = Command::new("pw-record");
            command
                .args(["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "--latency", "40ms"])
                .args(["--media-role", "Communication", "--properties", properties, "--target", target, "-"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let process = tied(&mut command).spawn().context("starting pw-record")?;
            // Room for 16 seconds, so nothing said while the model loads is lost.
            // Safe: the pipe is open. If it can't grow it keeps its usual size.
            unsafe { libc::fcntl(process.stdout.as_ref().unwrap().as_raw_fd(), libc::F_SETPIPE_SZ, 512 * 1024) };
            Ok(Self(process))
        }

        fn pipe(&self) -> i32 {
            self.0.stdout.as_ref().unwrap().as_raw_fd()
        }

        /// How many whole moments are recorded but not read yet.
        fn waiting(&self) -> usize {
            let mut unread: libc::c_int = 0;
            // Safe: the pipe is open and `unread` outlives the call.
            unsafe { libc::ioctl(self.pipe(), libc::FIONREAD, &mut unread) };
            unread as usize / (CHUNK * 2)
        }

        /// Whether a whole moment is there to read, or the recording ends, within this time.
        fn stirs(&self, within: Duration) -> bool {
            let until = Instant::now() + within;
            loop {
                let left = until.saturating_duration_since(Instant::now());
                let mut poll = libc::pollfd { fd: self.pipe(), events: libc::POLLIN, revents: 0 };
                // Safe: one valid descriptor, for as long as the call takes.
                if unsafe { libc::poll(&mut poll, 1, left.as_millis() as i32) } <= 0 {
                    return false;
                }
                if poll.revents & libc::POLLHUP != 0 || self.waiting() > 0 {
                    return true;
                }
                // Only part of one so far, which may be all there will be.
                if left.is_zero() {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        }

        fn ended(&mut self) -> bool {
            !matches!(self.0.try_wait(), Ok(None))
        }

        /// The next moment, waiting for it if need be.
        fn read(&mut self) -> Result<Vec<f32>> {
            let mut bytes = [0u8; CHUNK * 2];
            self.0.stdout.as_mut().unwrap().read_exact(&mut bytes)?;
            Ok(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect())
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The microphone without what the computer itself plays.
    struct Clean {
        recording: Recording,
        _canceller: Canceller,
        /// When it last gave any sound.
        alive: Instant,
    }

    impl Clean {
        fn start(mic: &str) -> Result<Self> {
            // Waits for the canceller to appear, and records nothing else instead.
            let recording = Recording::start(crate::echo::TARGET, "{ node.dont-fallback = true node.linger = true }")?;
            Ok(Self { recording, _canceller: Canceller::start(mic)?, alive: Instant::now() })
        }
    }

    struct Microphone {
        mic: Mic,
        /// As the hardware gives it, which is what its level is judged by.
        raw: Recording,
        clean: Option<Clean>,
        level: Option<Leveler>,
        /// Moments of perfect silence since it was opened, until there is any
        /// sound. Later on it means little: headsets go silent between words.
        silent: Option<u32>,
        /// When it last gave anything at all, silence included.
        alive: Instant,
        /// Whether the echo canceller is still starting, for one that was awake
        /// before: until then the raw sound will do.
        starting: bool,
        /// The headset it stands in for, or is.
        headset: Option<String>,
        /// For a headset, how to leave it. Last, since the recordings go first.
        _music: Option<Music>,
    }

    /// Which microphone to use now, and which once it's awake. A headset takes a
    /// second or two to start, and has to be left alone while it plays music, so
    /// another microphone listens until then if there is one.
    fn choose(setting: &str, music: bool) -> Result<(Mic, Option<Mic>)> {
        let mic = mic::find(setting)?;
        if headset::address(&mic.name).is_none() {
            return Ok((mic, None));
        }
        Ok(match mic::besides_headsets() {
            Some(other) => (other, (!music).then_some(mic)),
            None => (mic, None),
        })
    }

    /// A headset that's being woken while another microphone listens.
    struct Warm {
        raw: Recording,
        mic: Mic,
        since: Instant,
        awake: bool,
        /// Last, since the recording goes first.
        music: Option<Music>,
    }

    impl Warm {
        const PATIENCE: Duration = Duration::from_secs(8);

        fn start(mic: Mic) -> Result<Self> {
            let music = Music::of(&mic.name);
            Ok(Self { raw: Recording::start(&mic.name, "{}")?, mic, since: Instant::now(), awake: false, music })
        }

        fn is_awake(&mut self) -> bool {
            while self.raw.waiting() > 0 {
                let Ok(samples) = self.raw.read() else { break };
                if !self.awake && samples.iter().any(|s| *s != 0.0) {
                    self.awake = true;
                    log::note(&format!("{} ready after {:.1} s", self.mic.label, self.since.elapsed().as_secs_f32()));
                }
            }
            self.awake
        }
    }

    /// What was asked for, and whether a headset can be used for it now.
    struct Wish {
        setting: String,
        level: bool,
        /// The headset, if it is one.
        headset: Option<String>,
        /// Follows what plays on it.
        playback: Option<Playback>,
        /// When it last played something, or was about to.
        played: Option<Instant>,
        /// Whether it's left to its music at the moment.
        music: bool,
    }

    impl Wish {
        fn new(setting: String, level: bool, expected: bool) -> Self {
            let headset = mic::find(&setting).ok().and_then(|m| headset::address(&m.name));
            let mut playback = headset.clone().and_then(Playback::follow);
            let music = expected || playback.as_mut().is_some_and(Playback::playing);
            Self { setting, level, headset, playback, played: music.then(Instant::now), music }
        }

        /// Whether that has just changed.
        fn turns(&mut self, expected: bool, speaking: bool) -> bool {
            let Some(playback) = &mut self.playback else { return false };
            if playback.playing() || expected {
                self.played = Some(Instant::now());
                return !std::mem::replace(&mut self.music, true);
            }
            // Not in the middle of a sentence.
            if self.music && !speaking && self.played.is_none_or(|t| t.elapsed() > QUIET) {
                self.music = false;
                return true;
            }
            false
        }
    }

    impl Microphone {
        /// Bluetooth headsets take a second or two to go from music to talking.
        fn slow(&self) -> bool {
            self.mic.name.starts_with("bluez")
        }

        fn open(mic: Mic, level: bool, headset: Option<String>, warm: Option<Warm>) -> Result<Self> {
            if mic.muted {
                bail!("{} is muted. Unmute it, or choose another in the handsfree app", mic.label);
            }
            let awake = warm.is_some();
            let (raw, music) = match warm {
                Some(warm) => (warm.raw, warm.music),
                None => {
                    let music = Music::of(&mic.name);
                    (Recording::start(&mic.name, "{}")?, music)
                }
            };
            let clean = Clean::start(&mic.name).inspect_err(without_canceller).ok();
            // Headsets see to their own level, and a change only makes them fainter.
            let level = (level && !mic.name.starts_with("bluez")).then(|| Leveler::new(&mic));
            log::note(&format!("listening through {}{}", mic.label, if clean.is_some() { "" } else { ", without echo removal" }));
            Ok(Self { raw, clean, level, mic, silent: (!awake).then_some(0), alive: Instant::now(), starting: awake, headset, _music: music })
        }

        /// Comes back with nothing now and then if there is nothing, so whoever
        /// is waiting can be told to stop.
        fn read_raw(&mut self) -> Result<Vec<f32>> {
            if !self.raw.stirs(Duration::from_millis(100)) {
                if self.alive.elapsed() > Duration::from_secs(if self.slow() { 10 } else { 5 }) {
                    // Says so if it's not just this microphone.
                    mic::list()?;
                    bail!("{} stopped giving sound", self.mic.label);
                }
                return Ok(vec![]);
            }
            self.alive = Instant::now();
            let samples = self.raw.read().with_context(|| format!("{} stopped", self.mic.label))?;
            self.silent = self.silent.filter(|_| samples.iter().all(|s| *s == 0.0)).map(|n| n + 1);
            // Two and a half seconds, or eight.
            let patience = if self.slow() { 100 } else { 31 };
            if self.silent.is_some_and(|n| n > patience) {
                bail!("no sound is coming from {}. Choose another microphone in the handsfree app", self.mic.label);
            }
            if let Some(level) = &mut self.level {
                level.hear(&samples, self.raw.waiting());
            }
            Ok(samples)
        }

        fn read(&mut self) -> Result<Vec<f32>> {
            loop {
                self.starting &= self.clean.as_ref().is_some_and(|c| c.recording.waiting() == 0 && c.alive.elapsed() < Duration::from_secs(3));
                if self.clean.is_none() || self.starting {
                    return self.read_raw();
                }
                while self.raw.waiting() > 0 || self.raw.ended() {
                    self.read_raw()?;
                }
                let clean = self.clean.as_mut().unwrap();
                if clean.recording.stirs(Duration::from_millis(40)) {
                    if let Ok(samples) = clean.recording.read() {
                        clean.alive = Instant::now();
                        return Ok(samples);
                    }
                } else if clean.alive.elapsed() < Duration::from_secs(3) {
                    continue;
                }
                log::note("echo removal gives no sound, going on without");
                without_canceller(&anyhow::anyhow!("it gives no sound"));
                self.clean = None;
            }
        }

        /// Whether what was just heard may be the computer itself.
        fn may_be_the_computer(&self) -> bool {
            // What plays in their headset is only heard by who wears it.
            self.clean.is_none() && headset::played_on().iter().any(|s| self.headset.is_none() || headset::address(s) != self.headset)
        }
    }

    fn without_canceller(why: &anyhow::Error) {
        eprintln!("handsfree: no echo canceller ({why:#}), so nothing said while the computer plays sound is acted on");
    }

    fn work(orders: mpsc::Receiver<Order>, out: UnboundedSender<Heard>, known: Known) {
        let mut ears: Option<Ears> = None;
        let mut mic: Option<Microphone> = None;
        let mut warm: Option<Warm> = None;
        let mut gate = Gate::default();
        let mut used = Instant::now();
        let mut wish: Option<Wish> = None;
        let mut expected = false;
        // Since when there has been nothing to hear.
        let mut waking: Option<Instant> = None;
        let problem = |e: anyhow::Error| {
            log::note(&format!("microphone problem: {e:#}"));
            let _ = out.send(Heard::Problem(format!("{e:#}")));
        };
        loop {
            // Only wait for orders when there's no sound to read.
            let order = if mic.is_some() {
                match orders.try_recv() {
                    Ok(order) => Some(order),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(_) => return,
                }
            } else {
                match orders.recv_timeout(Duration::from_secs(60)) {
                    Ok(order) => Some(order),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if used.elapsed() > KEEP {
                            ears = None;
                        }
                        continue;
                    }
                    Err(_) => return,
                }
            };
            if let Some(order) = order {
                used = Instant::now();
                match order {
                    Order::ExpectSound(on) => expected = on,
                    Order::Pause => {
                        mic = None;
                        warm = None;
                        wish = None;
                        continue;
                    }
                    Order::Listen(setting, level) => {
                        // Also when already listening: it may be another microphone now.
                        drop(mic.take());
                        drop(warm.take());
                        // In case the sound system didn't answer last time.
                        mic::recover();
                        wish = Some(Wish::new(setting, level, expected));
                    }
                }
            }
            let speaking = gate.open > 0 && ears.as_ref().is_some_and(Ears::busy);
            let mut open = None;
            if let Some(w) = &mut wish {
                let turned = w.turns(expected, speaking);
                if mic.is_none() || turned {
                    // A headset has to be let go before anything else.
                    warm = None;
                    match choose(&w.setting, w.music) {
                        Ok((now, later)) => {
                            if mic.as_ref().is_none_or(|m| m.mic.name != now.name) {
                                open = Some((now, None));
                            }
                            warm = later.and_then(|m| Warm::start(m).inspect_err(|e| log::note(&format!("headset: {e:#}"))).ok());
                        }
                        Err(e) => {
                            (mic, wish) = (None, None);
                            problem(e);
                            continue;
                        }
                    }
                } else if let Some(waking) = &mut warm {
                    if waking.is_awake() {
                        if !speaking {
                            let ready = warm.take().unwrap();
                            open = Some((ready.mic.clone(), Some(ready)));
                        }
                    } else if waking.since.elapsed() > Warm::PATIENCE {
                        log::note("the headset gives no sound, going on without it");
                        warm = None;
                    }
                }
            }
            if let Some((next, ready)) = open {
                drop(mic.take());
                gate = Gate::default();
                let w = wish.as_ref().unwrap();
                // Record first: words said while the model loads aren't lost.
                match Microphone::open(next, w.level, w.headset.clone(), ready) {
                    Ok(m) => {
                        waking = (m.slow() && m.silent.is_some()).then(Instant::now);
                        let _ = out.send(Heard::Waking(waking.is_some()));
                        mic = Some(m);
                    }
                    Err(e) => {
                        (warm, wish) = (None, None);
                        problem(e);
                        continue;
                    }
                }
                match &mut ears {
                    Some(ears) => ears.forget(),
                    None => {
                        let started = Instant::now();
                        match Ears::load(&model_dir()) {
                            Ok(e) => ears = Some(e),
                            Err(e) => {
                                (mic, warm, wish) = (None, None, None);
                                problem(e);
                                continue;
                            }
                        }
                        crate::trace!("speech model loaded in {:?}", started.elapsed());
                    }
                }
            }
            let (Some(source), Some(ears)) = (&mut mic, &mut ears) else { continue };
            match source.read() {
                Ok(samples) if samples.is_empty() => {}
                Ok(samples) => {
                    match (source.silent, waking) {
                        (None, Some(since)) => {
                            log::note(&format!("first sound after {:.1} s", since.elapsed().as_secs_f32()));
                            waking = None;
                            let _ = out.send(Heard::Waking(false));
                        }
                        // A quarter of a second of nothing at all.
                        (Some(3..), None) => {
                            waking = Some(Instant::now());
                            let _ = out.send(Heard::Waking(true));
                        }
                        _ => {}
                    }
                    let _ = out.send(Heard::Level(mic::meter(&samples)));
                    let (samples, afresh) = gate.pass(samples);
                    if afresh {
                        ears.forget();
                    }
                    for samples in samples {
                        if let Some(heard) = ears.hear(&samples, &known)
                            && !source.may_be_the_computer()
                        {
                            let _ = out.send(heard);
                        }
                    }
                }
                Err(e) => {
                    (mic, warm, wish) = (None, None, None);
                    problem(e);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_recording_that_stalls_isnt_waited_for() {
            let recording = |script: &str| Recording(Command::new("sh").args(["-c", script]).stdout(Stdio::piped()).spawn().unwrap());
            let started = Instant::now();
            assert!(!recording("exec sleep 20").stirs(Duration::from_millis(50)), "nothing");
            assert!(!recording("printf half; exec sleep 20").stirs(Duration::from_millis(50)), "part of a moment");
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(recording("head -c 2560 /dev/zero; exec sleep 20").stirs(Duration::from_secs(5)), "a whole one");
            let mut over = recording("exit");
            assert!(over.stirs(Duration::from_secs(5)) && over.read().is_err(), "the end");
        }

        fn knowing(all: bool) -> Known {
            Known { request: Box::new(move |_| all), names: Box::new(|_| (vec!["YouTube".into()], true)) }
        }

        fn moment(loudness_db: f32) -> Vec<f32> {
            let level = 10f32.powf(loudness_db / 20.0);
            (0..CHUNK).map(|i| if i % 2 == 0 { level } else { -level }).collect()
        }

        #[test]
        fn rests_in_a_quiet_room_and_wakes_with_the_start_of_the_word() {
            let mut gate = Gate::default();
            let mut heard = |db: f32, times: usize| (0..times).map(|_| gate.pass(moment(db))).fold((0, 0), |(n, a), (s, afresh)| (n + s.len(), a + afresh as usize));
            heard(-45.0, 60);
            assert_eq!(heard(-45.0, 100), (0, 0), "nothing to hear");
            assert_eq!(heard(-30.0, 1), (Gate::HELD + 1, 1), "the soft start of a word comes along");
            assert_eq!(heard(-45.0, 30), (30, 0), "the end of a sentence is a pause");
            assert_eq!(heard(-46.0, 100).1, 0);
            assert_eq!(heard(-46.0, 10), (0, 0));
            // A fan that comes on is soon part of the room.
            heard(-30.0, 100);
            assert_eq!(heard(-30.0, 100), (0, 0));
        }

        /// Only how loud it is; nothing is kept or turned into words.
        /// `cargo test -- --ignored microphone_level --nocapture`
        #[test]
        #[ignore]
        fn microphone_level() {
            let setting = std::env::var("MICROPHONE").unwrap_or_default();
            let before = mic::find(&setting).unwrap();
            for round in ["first", "second"] {
                let mut source = Microphone::open(mic::find(&setting).unwrap(), true, None, None).unwrap();
                let levels: Vec<String> = (0..38).map(|_| format!("{:.0}", mic::loudness(&source.read().unwrap()))).collect();
                println!("{} {round}: {}{}", before.label, levels.join(" "), if source.clean.is_none() { " (no echo canceller)" } else { "" });
                drop(source);
                assert_eq!(mic::find(&setting).unwrap(), before, "the user's level is back");
            }
        }

        /// `XDG_DATA_HOME=empty-dir cargo test -- --ignored voice_replaces`: the real download.
        #[test]
        #[ignore]
        fn voice_replaces_the_old_model() {
            let old = super::super::model_dir().with_file_name("voice");
            assert!(!super::super::installed() && !old.exists(), "use an empty XDG_DATA_HOME");
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("tokens.txt"), "").unwrap();
            assert!(super::super::outdated());
            super::super::install().unwrap();
            assert!(super::super::installed() && !super::super::outdated() && !old.exists());
            let mut ears = Ears::load(&super::super::model_dir()).unwrap();
            assert!(ears.hear(&[0.0; CHUNK], &knowing(true)).is_none());
        }

        /// `VOICE_DIRS=dir cargo test -- --ignored voice_survives`: nothing that comes out of
        /// a microphone may bring the second model down, and handsfree with it.
        #[test]
        #[ignore]
        fn voice_survives_odd_sounds() {
            let mut second = Second::load(PathBuf::from(std::env::var("VOICE_DIRS").unwrap()).join("second"));
            let second_of = |f: &dyn Fn(usize) -> f32, n: usize| (0..n).map(f).collect::<Vec<f32>>();
            let rate = RATE as usize;
            let mut seed = 1u32;
            let noise: Vec<f32> = (0..LONGEST + CHUNK).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); seed as f32 / u32::MAX as f32 * 2.0 - 1.0 }).collect();
            let names = || ((0..200).map(|i| ["", " ", "日本語", "Ünï (x)", "YouTube", "a"][i % 6].repeat(i % 5 + 1)).collect(), true);
            for (what, sound) in [
                ("nothing", vec![]),
                ("one sample", vec![0.5]),
                ("silence", vec![0.0; rate]),
                ("a click", second_of(&|i| (i == 800) as u8 as f32, rate / 10)),
                ("a hum", second_of(&|i| (i as f32 * 0.03).sin(), rate * 3)),
                ("overdriven", second_of(&|i| if i / 40 % 2 == 0 { 1.0 } else { -1.0 }, rate * 3)),
                ("not a number", vec![f32::NAN; rate]),
                ("noise, as long as it gets", noise),
            ] {
                let started = Instant::now();
                let said = second.read(&sound, names());
                println!("{what}: {said:?} in {:?}", started.elapsed());
            }
            assert!(matches!(second, Second::Ready(_)));
        }

        /// `VOICE_DIRS=dir VOICE_LIST=list cargo test -- --ignored voice_understands --nocapture`, with
        /// lines of "file.wav<TAB>what was said". Uses the apps and shortcuts of whoever runs it.
        #[test]
        #[ignore]
        fn voice_understands_commands() {
            use crate::{omarchy::{apps, config}, reflex::Reflex};
            let reflex = Reflex::new(config::read().unwrap().into(), apps::installed(), apps::themes());
            let reflex = std::sync::Arc::new(reflex);
            let mut ears = Ears::load(&PathBuf::from(std::env::var("VOICE_DIRS").unwrap())).unwrap();
            let (asked, named) = (reflex.clone(), reflex.clone());
            let knows = Known { request: Box::new(move |t| asked.plan(&asked.understand(t)).rest.is_none()), names: Box::new(move |t| named.names(t)) };
            let known = &knows.request;
            let same = |a: &str, b: &str| {
                let (a, b) = (reflex.plan(a), reflex.plan(b));
                a == b && a.rest.is_none()
            };
            let plain = |t: &str| t.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "");
            let mut missed = 0;
            // VOICE_TRAIN=list: first be told what those meant, as a user would by repeating it.
            if let Ok(train) = std::env::var("VOICE_TRAIN") {
                for line in std::fs::read_to_string(train).unwrap().lines() {
                    let (wav, said) = line.split_once('\t').unwrap();
                    let bytes = std::fs::read(wav).unwrap();
                    let sound: Vec<f32> = bytes[44..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
                    let heard = read(&ears.recognizer, &sound);
                    let known = reflex.plan(&reflex.understand(&heard)).rest.is_none();
                    if !known && !heard.is_empty() && reflex.teachable(said) && crate::sounds::apart(&heard, said) < 0.55 {
                        crate::learn::teach(&heard, said);
                    }
                }
                println!("{} lessons", crate::learn::count());
            }
            let (mut all, mut heard_right, mut right, mut wrong, mut cut) = (0, 0, 0, 0, 0);
            for line in std::fs::read_to_string(std::env::var("VOICE_LIST").unwrap()).unwrap().lines() {
                let (wav, said) = line.split_once('\t').unwrap();
                let bytes = std::fs::read(wav).unwrap();
                let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
                // SOFTER=12 for someone further away, in decibels.
                let softer = 10f32.powf(-std::env::var("SOFTER").map_or(0.0, |v| v.parse::<f32>().unwrap()) / 20.0);
                let hiss = |i: usize| ((i * 7919 % 101) as f32 / 101.0 - 0.5) * 0.002;
                let quiet = |from: usize, n: usize| (from..from + n).map(hiss).collect::<Vec<f32>>();
                let mut samples = quiet(0, 12_800);
                samples.extend(bytes[data..].as_chunks::<2>().0.iter().enumerate().map(|(i, b)| i16::from_le_bytes(*b) as f32 / 32768.0 * softer + hiss(i)));
                samples.extend(quiet(5, 19_200));
                let (mut parts, mut others) = (vec![], vec![]);
                for chunk in samples.as_chunks::<CHUNK>().0 {
                    if let Some(Heard::Final(text, other)) = ears.hear(chunk, &knows)
                        && !text.is_empty()
                    {
                        others.push(other.unwrap_or_else(|| text.clone()));
                        parts.push(text);
                    }
                }
                ears.forget();
                missed += parts.is_empty() as usize;
                let heard = parts.join(" ");
                let other = others.join(" ");
                let meant = if !known(&heard) && known(&other) { reflex.understand(&other) } else { reflex.understand(&heard) };
                all += 1;
                cut += (parts.len() > 1) as usize;
                heard_right += (plain(&heard) == plain(said)) as usize;
                if plain(&meant) == plain(said) || same(&meant, said) {
                    right += 1;
                } else {
                    let acts = reflex.plan(&meant).rest.is_none() && !heard.is_empty();
                    wrong += acts as usize;
                    println!("{} {said} | {heard} / {other} | {meant}", if acts { "WRONG" } else { "model" });
                }
            }
            println!("{all} clips: {heard_right} heard word for word, {right} understood at once, {wrong} taken for something else, the rest left to the model; {missed} not noticed; {cut} cut in two");
        }

        /// `VOICE_DIRS=dir[:dir] VOICE_WAVS=a.wav[:b.wav] cargo test -- --ignored voice --nocapture`
        #[test]
        #[ignore]
        fn voice_reads_recordings() {
            let list = |name: &str| std::env::var(name).unwrap().split(':').map(PathBuf::from).collect::<Vec<_>>();
            for dir in list("VOICE_DIRS") {
                let started = Instant::now();
                let mut ears = Ears::load(&dir).unwrap();
                println!("{} loaded in {:?}", dir.display(), started.elapsed());
                for wav in list("VOICE_WAVS") {
                    let bytes = std::fs::read(&wav).unwrap();
                    let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
                    let mut samples: Vec<f32> = bytes[data..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
                    samples.extend(std::iter::repeat_n(0.0, RATE as usize * 3));
                    let (mut slowest, mut total, mut first, mut said) = (Duration::ZERO, Duration::ZERO, None, vec![]);
                    let (mut gate, mut rested) = (Gate::default(), 0);
                    for (i, chunk) in samples.chunks(CHUNK).enumerate() {
                        let t = Instant::now();
                        let (chunks, afresh) = gate.pass(chunk.to_vec());
                        rested += chunks.is_empty() as usize;
                        if afresh {
                            ears.forget();
                        }
                        let heard = chunks.iter().filter_map(|c| ears.hear(c, &knowing(false))).last();
                        slowest = slowest.max(t.elapsed());
                        total += t.elapsed();
                        match heard {
                            Some(Heard::Partial(p, _)) if first.is_none() => first = Some((i * 80, p)),
                            Some(Heard::Final(f, other)) if !f.is_empty() => said.push((f, other)),
                            _ => {}
                        }
                    }
                    let length = samples.len() as f32 / RATE as f32;
                    println!("  {length:.1}s of sound took {total:?}, resting for {:.1}s of it, slowest step {slowest:?}, first words at {first:?} ms\n  {said:?}", rested as f32 * 0.08);
                    assert!(!said.is_empty());
                    ears.forget();
                }
            }
        }
    }
}
