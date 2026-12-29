//! Hearing the person and not the computer.
//!
//! A microphone also picks up whatever the speakers play, so a video could give
//! orders. PipeWire comes with the echo canceller browsers use for calls: it
//! compares the microphone with what is being played and takes that out. It runs
//! as a process of its own while handsfree listens, and only handsfree uses it.

use anyhow::{Context, Result};
use std::{
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
};

/// What to record from. Not an ordinary source, so it never shows up in sound
/// settings or becomes anyone's default microphone.
pub const TARGET: &str = "handsfree.voice";

const CONF: &str = r#"
context.properties = { log.level = 1 }
context.spa-libs = {
  audio.convert.* = audioconvert/libspa-audioconvert
  support.* = support/libspa-support
}
context.modules = [
  { name = libpipewire-module-rt args = { nice.level = -11 } flags = [ ifexists nofail ] }
  { name = libpipewire-module-protocol-native }
  { name = libpipewire-module-client-node }
  { name = libpipewire-module-adapter }
  { name = libpipewire-module-echo-cancel args = {
    library.name = aec/libspa-aec-webrtc
    # Listen in on the speakers instead of standing between them and the apps.
    monitor.mode = true
    audio.rate = 48000
    audio.channels = 1
    audio.position = [ MONO ]
    aec.args = {
      webrtc.gain_control = false
      # Made for human ears; it costs the speech model words.
      webrtc.noise_suppression = false
      webrtc.high_pass_filter = true
    }
    capture.props = { node.name = handsfree.microphone target.object = @MIC@ node.passive = true audio.channels = 1 audio.position = [ MONO ] }
    # Without a target it follows the user's default speakers.
    sink.props = { node.name = handsfree.speakers node.passive = true audio.channels = 1 audio.position = [ MONO ] }
    source.props = { node.name = @TARGET@ node.description = "Handsfree" media.class = "Audio/Source/Internal" }
  } }
]
"#;

fn conf(microphone: &str) -> String {
    CONF.replace("@MIC@", &serde_json::Value::from(microphone).to_string()).replace("@TARGET@", TARGET)
}

/// Have a command end when handsfree does, even if that is killed. It goes by the
/// thread that starts it, which has to live as long as the command should.
pub fn tied(command: &mut Command) -> &mut Command {
    // Safe: prctl is all that happens between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        })
    }
}

/// Runs until dropped.
pub struct Canceller(Child);

impl Canceller {
    pub fn start(microphone: &str) -> Result<Self> {
        let path = crate::daemon::socket_path()?.with_extension("echo.conf");
        std::fs::write(&path, conf(microphone)).with_context(|| format!("writing {}", path.display()))?;
        let mut command = Command::new("pipewire");
        command.arg("-c").arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(Self(tied(&mut command).spawn().context("starting pipewire's echo canceller")?))
    }
}

impl Drop for Canceller {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphones_name_stays_a_name() {
        let conf = conf("alsa_input.pci\" node.passive = false");
        assert!(conf.contains(r#"target.object = "alsa_input.pci\" node.passive = false" node.passive = true"#));
        assert!(!conf.contains('@'));
    }
}
