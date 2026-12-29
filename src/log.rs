//! A short diary of what handsfree did, for finding out why something went wrong.
//! Never what was said or typed, only that something was.

use crate::omarchy::config::state_home;
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

/// Then the old half makes way.
const LIMIT: u64 = 200_000;

pub fn path() -> PathBuf {
    state_home().join("handsfree/log")
}

pub fn note(text: &str) {
    crate::trace!("log: {text}");
    // Tests shouldn't write in the user's.
    if cfg!(test) {
        return;
    }
    let path = path();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LIMIT) {
        let _ = std::fs::rename(&path, path.with_extension("old"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&path) {
        let _ = writeln!(file, "{}  {}", crate::agent::now(c"%Y-%m-%d %H:%M:%S"), text.replace('\n', " "));
    }
}
