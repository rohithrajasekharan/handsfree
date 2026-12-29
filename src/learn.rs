//! What this user's requests come out as when they're misheard. The speech
//! models stay as they are; this is a list of "that meant this", kept only for
//! requests handsfree could work out, and never for anything else that's said.

use crate::{omarchy::config::state_home, sounds::Phrases};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{LazyLock, RwLock},
};

/// Beyond this the oldest go.
const MOST: usize = 300;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Lesson {
    heard: String,
    means: String,
}

#[derive(Default)]
struct Lessons {
    list: Vec<Lesson>,
    phrases: Phrases,
}

static LESSONS: LazyLock<RwLock<Lessons>> = LazyLock::new(Default::default);

pub fn path() -> PathBuf {
    state_home().join("handsfree/learned.json")
}

impl Lessons {
    fn new(list: Vec<Lesson>) -> Self {
        let mut phrases = Phrases::default();
        // The first to claim a sound keeps it, and the latest lesson counts.
        for lesson in list.iter().rev() {
            phrases.add(&lesson.heard, &lesson.means);
        }
        Self { list, phrases }
    }

    fn teach(&self, heard: &str, means: &str) -> Self {
        let mut list: Vec<Lesson> = self.list.iter().filter(|l| !l.heard.eq_ignore_ascii_case(heard)).cloned().collect();
        list.push(Lesson { heard: heard.to_lowercase(), means: means.to_lowercase() });
        list.drain(..list.len().saturating_sub(MOST));
        Self::new(list)
    }

    fn find(&self, heard: &str) -> Option<&str> {
        // Looser than for other phrases, as nobody says a thing the same way
        // twice. Any looser, and ordinary sentences start to match.
        self.phrases.within(heard, 0.22, 0.05)
    }

    /// Unlearn whatever makes this sound mean what it does.
    fn forget(&self, heard: &str) -> Self {
        let Some(wrong) = self.find(heard) else { return Self::new(self.list.clone()) };
        let near = |l: &Lesson| {
            l.means == wrong && Self::new(vec![l.clone()]).find(heard).is_some()
        };
        Self::new(self.list.iter().filter(|l| !near(l)).cloned().collect())
    }
}

/// Read what was learned before; nothing if it shouldn't be used.
pub fn load(on: bool) {
    let list = if on { std::fs::read(path()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default() } else { vec![] };
    *LESSONS.write().unwrap() = Lessons::new(list);
}

pub fn recall(heard: &str) -> Option<String> {
    LESSONS.read().unwrap().find(heard).map(str::to_string)
}

pub fn teach(heard: &str, means: &str) {
    if recall(heard).is_some_and(|m| m.eq_ignore_ascii_case(means)) {
        return;
    }
    change(|l| l.teach(heard, means));
}

pub fn forget(heard: &str) {
    change(|l| l.forget(heard));
}

pub fn count() -> usize {
    LESSONS.read().unwrap().list.len()
}

pub fn clear() -> std::io::Result<()> {
    *LESSONS.write().unwrap() = Lessons::default();
    match std::fs::remove_file(path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn change(how: impl Fn(&Lessons) -> Lessons) {
    let mut lessons = LESSONS.write().unwrap();
    *lessons = how(&lessons);
    if cfg!(test) {
        return;
    }
    let save = || -> std::io::Result<()> {
        let path = path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        // Whole or not at all, and for the user's eyes only.
        let fresh = path.with_extension("new");
        let _ = std::fs::remove_file(&fresh);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&fresh)?;
        file.write_all(&serde_json::to_vec_pretty(&lessons.list)?)?;
        std::fs::rename(fresh, path)
    };
    if let Err(e) = save() {
        eprintln!("handsfree: couldn't remember what it learned: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_and_unlearns() {
        let l = Lessons::default().teach("Auburn Utah", "open youtube").teach("Open Hans fee", "open handsfree");
        assert_eq!(l.find("Auburn Utah."), Some("open youtube"));
        assert_eq!(l.find("Auburn Uta"), Some("open youtube"), "and what's nearly the same");
        assert_eq!(l.find("we drove through Auburn"), None);
        let l = l.teach("auburn utah", "open notion");
        assert_eq!((l.list.len(), l.find("Auburn Utah")), (2, Some("open notion")), "the latest counts");
        let l = l.forget("Auburn Utah.");
        assert_eq!((l.list.len(), l.find("Auburn Utah")), (1, None));
        assert_eq!(l.find("open hans fee"), Some("open handsfree"));
        let many = (0..400).fold(l, |l, i| l.teach(&format!("lesson number {i}"), "open youtube"));
        assert_eq!(many.list.len(), MOST);
    }
}
