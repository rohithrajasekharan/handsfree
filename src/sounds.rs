//! Finds the known request that something misheard sounds like: "close the
//! stab" is "close this tab". Only close calls count, since anything else is
//! better judged by the model, which also sees the screen.

/// How different two phrases may be, from 0 to 1, and how much further away the
/// runner-up has to be. Ordinary sentences stay well clear of these.
const NEAR: f32 = 0.16;
const CLEAR: f32 = 0.03;

#[derive(Default)]
pub struct Phrases(Vec<Phrase>);

struct Phrase {
    /// What it means, which several phrases can share.
    means: String,
    sound: Vec<char>,
}

impl Phrases {
    pub fn add(&mut self, sounds: &str, means: &str) {
        let sound = sound(sounds);
        // The first to claim a sound keeps it.
        if sound.len() >= 5 && !self.0.iter().any(|p| p.sound == sound) {
            self.0.push(Phrase { means: means.into(), sound });
        }
    }

    pub fn nearest(&self, heard: &str) -> Option<&str> {
        self.within(heard, NEAR, CLEAR)
    }

    /// The same with other limits, for when little else could be meant.
    pub fn within(&self, heard: &str, near_enough: f32, clear: f32) -> Option<&str> {
        // "The first video" isn't a poorly heard "next video".
        const WHICH: [&str; 9] = ["first", "second", "third", "fourth", "fifth", "last", "top", "bottom", "other"];
        if heard.to_lowercase().split(|c: char| !c.is_alphabetic()).any(|w| WHICH.contains(&w)) {
            return None;
        }
        let heard = sound(heard);
        if heard.len() < 5 {
            return None;
        }
        let mut best: Option<(f32, &str)> = None;
        let mut other = f32::MAX;
        for phrase in &self.0 {
            let longest = heard.len().max(phrase.sound.len()) as f32;
            // Too different in length to ever be near.
            if heard.len().abs_diff(phrase.sound.len()) as f32 * 0.5 / longest > near_enough + clear {
                continue;
            }
            let far = distance(&heard, &phrase.sound) / longest;
            match best {
                Some((near, means)) if means == phrase.means => best = Some((near.min(far), means)),
                Some((near, _)) if far >= near => other = other.min(far),
                _ => {
                    other = best.map_or(other, |b| b.0);
                    best = Some((far, &phrase.means));
                }
            }
        }
        best.filter(|(near, _)| *near <= near_enough && other - near >= clear).map(|b| b.1)
    }
}

/// How different two phrases sound, from 0 to about 1. Unrelated ones of the
/// same length are around 0.6.
pub fn apart(a: &str, b: &str) -> f32 {
    let (a, b) = (sound(a), sound(b));
    distance(&a, &b) / a.len().max(b.len()).max(1) as f32
}

/// Letters by how they sound, without spaces, as those are misheard too.
fn sound(text: &str) -> Vec<char> {
    let letters: String = text.to_lowercase().chars().filter(char::is_ascii_alphabetic).collect();
    let mut s = letters;
    for (from, to) in [("wh", "w"), ("ph", "f"), ("ck", "k"), ("sh", "S"), ("ch", "C"), ("th", "D"), ("oo", "u"), ("ee", "i"), ("q", "k"), ("x", "ks"), ("ce", "se"), ("ci", "si"), ("ge", "je"), ("c", "k")] {
        s = s.replace(from, to);
    }
    let mut out: Vec<char> = s.chars().collect();
    out.dedup();
    out
}

fn is_vowel(c: char) -> bool {
    "aeiouy".contains(c)
}

fn change(a: char, b: char) -> f32 {
    const ALIKE: [&str; 8] = ["bp", "tdD", "kg", "szSCj", "fv", "mn", "lr", "wv"];
    if a == b {
        0.0
    } else if is_vowel(a) && is_vowel(b) || ALIKE.iter().any(|g| g.contains(a) && g.contains(b)) {
        0.35
    } else {
        1.0
    }
}

fn gap(c: char) -> f32 {
    if is_vowel(c) || matches!(c, 'h' | 'w') { 0.5 } else { 1.0 }
}

fn distance(a: &[char], b: &[char]) -> f32 {
    let mut row = vec![0.0f32];
    for &c in b {
        row.push(row.last().unwrap() + gap(c));
    }
    for &x in a {
        let mut corner = row[0];
        row[0] += gap(x);
        for (j, &y) in b.iter().enumerate() {
            let changed = corner + change(x, y);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + gap(x)).min(row[j] + gap(y));
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_misses_and_nothing_else() {
        let mut p = Phrases::default();
        for s in ["open new tab", "close this tab", "refresh the page", "go to google slides", "go to google sheets", "open youtube", "go to the next tab"] {
            p.add(s, s);
        }
        p.add("close tab", "close this tab");
        for (heard, meant) in [
            ("Close the stab.", "close this tab"),
            ("closed his tab", "close this tab"),
            ("refresh the beach", "refresh the page"),
            ("good to google slides", "go to google slides"),
            ("oban youtube", "open youtube"),
        ] {
            assert_eq!(p.nearest(heard), Some(meant), "{heard}");
        }
        for heard in ["", "close", "go to the next page", "close the third tab", "go to google", "open your letters", "we should go home now"] {
            assert_eq!(p.nearest(heard), None, "{heard}");
        }
    }
}
