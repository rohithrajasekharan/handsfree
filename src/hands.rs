//! Pointer and keyboard input through the compositor's virtual device
//! protocols. One persistent connection: an action is a socket write, not a
//! `wtype` process.

use crate::hypr;
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    io::Write,
    os::fd::{AsFd, FromRawFd},
    sync::Mutex,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_keyboard::KeymapFormat, wl_pointer::{Axis, AxisSource, ButtonState}, wl_registry, wl_seat::WlSeat},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};
use xkbcommon::xkb;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    fn code(self) -> u32 {
        match self {
            Button::Left => 0x110,
            Button::Right => 0x111,
            Button::Middle => 0x112,
        }
    }
}

struct Globals;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Globals {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(Globals: ignore WlSeat);
delegate_noop!(Globals: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Globals: ZwpVirtualKeyboardV1);
delegate_noop!(Globals: ZwlrVirtualPointerManagerV1);
delegate_noop!(Globals: ZwlrVirtualPointerV1);

/// Where a character lives on the user's own layout.
#[derive(Clone, Copy)]
struct Stroke {
    code: u32,
    mods: u32,
}

struct Inner {
    queue: EventQueue<Globals>,
    pointer: ZwlrVirtualPointerV1,
    /// Carries the user's layout, so chords match their shortcuts.
    keys: ZwpVirtualKeyboardV1,
    /// Carries a throwaway keymap for characters their layout can't type.
    extra: ZwpVirtualKeyboardV1,
    chars: HashMap<char, Stroke>,
    syms: HashMap<u32, Stroke>,
    mod_codes: [(u32, u32); 4],
    born: Instant,
}

pub struct Hands {
    inner: Mutex<Inner>,
    /// Where we last put the pointer, to tell our movement from the user's.
    last: Mutex<Option<(f64, f64)>>,
    /// When we last sent Escape, so it isn't mistaken for the user's.
    pub escaped: Mutex<Option<Instant>>,
}

const SHIFT: u32 = 1;
const CTRL: u32 = 4;
const ALT: u32 = 8;
const SUPER: u32 = 64;
const ALTGR: u32 = 128;

impl Hands {
    pub fn connect(layout: &str, variant: &str, options: &str) -> Result<Self> {
        let conn = Connection::connect_to_env().context("connecting to Wayland")?;
        let (globals, mut queue) = registry_queue_init::<Globals>(&conn)?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=7, ())?;
        let vk: ZwpVirtualKeyboardManagerV1 = globals.bind(&qh, 1..=1, ()).context("compositor has no virtual keyboard")?;
        let vp: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=2, ()).context("compositor has no virtual pointer")?;
        let keys = vk.create_virtual_keyboard(&seat, &qh, ());
        let extra = vk.create_virtual_keyboard(&seat, &qh, ());
        let pointer = vp.create_virtual_pointer(Some(&seat), &qh, ());

        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&ctx, "", "", layout, variant, Some(options.to_string()), xkb::KEYMAP_COMPILE_NO_FLAGS)
            .or_else(|| xkb::Keymap::new_from_names(&ctx, "", "", "us", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS))
            .context("compiling the keyboard layout")?;
        set_keymap(&keys, &keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))?;
        let (chars, syms) = index(&keymap);
        let code = |name: &str| syms.get(&xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS).raw()).map_or(0, |s: &Stroke| s.code);
        let mod_codes = [(SUPER, code("Super_L")), (CTRL, code("Control_L")), (ALT, code("Alt_L")), (SHIFT, code("Shift_L"))];
        queue.roundtrip(&mut Globals)?;
        Ok(Self {
            inner: Mutex::new(Inner { queue, pointer, keys, extra, chars, syms, mod_codes, born: Instant::now() }),
            last: Mutex::new(None),
            escaped: Mutex::new(None),
        })
    }

    pub fn last_position(&self) -> Option<(f64, f64)> {
        *self.last.lock().unwrap()
    }

    pub fn forget_position(&self) {
        *self.last.lock().unwrap() = None;
    }

    /// Move to a point in layout coordinates.
    pub fn move_to(&self, x: f64, y: f64) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        i.motion(x, y)?;
        i.sync()?;
        *self.last.lock().unwrap() = Some((x, y));
        Ok(())
    }

    /// Travel in a short eased glide, for people who want to follow along.
    pub fn glide_to(&self, x: f64, y: f64, over: Duration) -> Result<()> {
        if let Some((fx, fy)) = hypr::cursor().filter(|_| !over.is_zero()) {
            let steps = (over.as_millis() / 8).max(1) as i32;
            for n in 1..steps {
                let t = n as f64 / steps as f64;
                let e = 1.0 - (1.0 - t).powi(3);
                self.move_to(fx + (x - fx) * e, fy + (y - fy) * e)?;
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        self.move_to(x, y)
    }

    pub fn click(&self, button: Button, count: u32) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        for _ in 0..count {
            for state in [ButtonState::Pressed, ButtonState::Released] {
                i.pointer.button(i.now(), button.code(), state);
                i.pointer.frame();
                i.sync()?;
            }
        }
        Ok(())
    }

    pub fn drag(&self, from: (f64, f64), to: (f64, f64)) -> Result<()> {
        self.move_to(from.0, from.1)?;
        self.button(ButtonState::Pressed)?;
        // Toolkits only start a drag after seeing motion past a threshold.
        let result = (|| {
            for n in 1..=12 {
                let t = n as f64 / 12.0;
                self.move_to(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)?;
                std::thread::sleep(Duration::from_millis(6));
            }
            Ok(())
        })();
        self.button(ButtonState::Released)?;
        result
    }

    fn button(&self, state: ButtonState) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        i.pointer.button(i.now(), Button::Left.code(), state);
        i.pointer.frame();
        i.sync()
    }

    /// Scroll by wheel notches; positive is down or right.
    pub fn scroll(&self, horizontal: bool, notches: i32) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        let axis = if horizontal { Axis::HorizontalScroll } else { Axis::VerticalScroll };
        for _ in 0..notches.unsigned_abs() {
            let dir = notches.signum();
            i.pointer.axis_source(AxisSource::Wheel);
            i.pointer.axis_discrete(i.now(), axis, 15.0 * dir as f64, dir);
            i.pointer.frame();
            i.sync()?;
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }

    /// Press a chord such as `ctrl+shift+t`, `Return` or `SUPER + code:12`.
    pub fn chord(&self, chord: &str) -> Result<()> {
        let mut parts: Vec<&str> = chord.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if chord.trim_end().ends_with('+') {
            parts.push("plus");
        }
        let name = parts.pop().context("empty key")?;
        let mut mods = 0;
        for part in &parts {
            mods |= match part.to_ascii_lowercase().as_str() {
                "super" | "win" | "meta" | "cmd" | "logo" => SUPER,
                "ctrl" | "control" => CTRL,
                "alt" | "option" => ALT,
                "shift" => SHIFT,
                other => bail!("unknown modifier {other:?}"),
            };
        }
        self.press(mods, name)
    }

    pub fn press(&self, mods: u32, name: &str) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        let stroke = i.find_key(name).with_context(|| format!("no key called {name:?}"))?;
        if name.eq_ignore_ascii_case("escape") || name.eq_ignore_ascii_case("esc") {
            *self.escaped.lock().unwrap() = Some(Instant::now());
        }
        i.stroke(Stroke { code: stroke.code, mods: mods | stroke.mods })
    }

    pub fn type_text(&self, text: &str) -> Result<()> {
        let mut i = self.inner.lock().unwrap();
        let missing: Vec<char> = {
            let mut seen: Vec<char> = text.chars().filter(|c| !matches!(c, '\n' | '\t' | '\r') && !i.chars.contains_key(c)).collect();
            seen.sort_unstable();
            seen.dedup();
            seen.truncate(SLOTS.len());
            seen
        };
        if !missing.is_empty() {
            set_keymap(&i.extra, &keymap_for(&missing))?;
            i.sync()?;
        }
        for c in text.chars() {
            let known = match c {
                '\r' => continue,
                '\n' => i.find_key("Return"),
                '\t' => i.find_key("Tab"),
                c => i.chars.get(&c).copied(),
            };
            if let Some(stroke) = known {
                i.stroke(stroke)?;
            } else if let Ok(slot) = missing.binary_search(&c) {
                let code = SLOTS[slot] - 8;
                i.extra.key(i.now(), code, 1);
                i.extra.key(i.now(), code, 0);
                i.sync()?;
            }
            // Fast enough to look instant, slow enough that web apps which
            // re-render on every key don't drop any.
            std::thread::sleep(Duration::from_micros(700));
        }
        Ok(())
    }
}

impl Inner {
    fn now(&self) -> u32 {
        self.born.elapsed().as_millis() as u32
    }

    /// Wait until the compositor has handled everything sent so far.
    fn sync(&mut self) -> Result<()> {
        self.queue.roundtrip(&mut Globals)?;
        Ok(())
    }

    fn motion(&mut self, x: f64, y: f64) -> Result<()> {
        let monitors = hypr::monitors()?;
        let left = monitors.iter().map(|m| m.x as f64).fold(f64::MAX, f64::min);
        let top = monitors.iter().map(|m| m.y as f64).fold(f64::MAX, f64::min);
        let right = monitors.iter().map(|m| m.x as f64 + m.logical().0).fold(f64::MIN, f64::max);
        let bottom = monitors.iter().map(|m| m.y as f64 + m.logical().1).fold(f64::MIN, f64::max);
        // Absolute motion is a fraction of the whole layout; scale it up so
        // integer extents keep sub-pixel precision.
        const K: f64 = 16.0;
        let (w, h) = ((right - left) * K, (bottom - top) * K);
        let px = ((x - left) * K).clamp(0.0, w - 1.0);
        let py = ((y - top) * K).clamp(0.0, h - 1.0);
        self.pointer.motion_absolute(self.now(), px as u32, py as u32, w as u32, h as u32);
        self.pointer.frame();
        Ok(())
    }

    fn stroke(&mut self, s: Stroke) -> Result<()> {
        let held: Vec<u32> = self.mod_codes.iter().filter(|(bit, code)| s.mods & bit != 0 && *code != 0).map(|(_, c)| *c).collect();
        for code in &held {
            self.keys.key(self.now(), *code, 1);
        }
        self.keys.modifiers(s.mods, 0, 0, 0);
        self.keys.key(self.now(), s.code, 1);
        self.keys.key(self.now(), s.code, 0);
        for code in held.iter().rev() {
            self.keys.key(self.now(), *code, 0);
        }
        self.keys.modifiers(0, 0, 0, 0);
        self.sync()
    }

    fn find_key(&self, name: &str) -> Option<Stroke> {
        if let Some(code) = name.strip_prefix("code:") {
            return Some(Stroke { code: code.parse::<u32>().ok()?.checked_sub(8)?, mods: 0 });
        }
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            // Chords name the key, not the character: ctrl+T is not ctrl+shift+t.
            let c = c.to_lowercase().next().unwrap_or(c);
            return self.chars.get(&c).copied();
        }
        let alias = match name.to_ascii_lowercase().as_str() {
            "enter" | "return" => "Return",
            "esc" | "escape" => "Escape",
            "del" | "delete" => "Delete",
            "ins" | "insert" => "Insert",
            "backspace" | "bksp" => "BackSpace",
            "space" | "spacebar" => "space",
            "tab" => "Tab",
            "up" | "arrowup" => "Up",
            "down" | "arrowdown" => "Down",
            "left" | "arrowleft" => "Left",
            "right" | "arrowright" => "Right",
            "pageup" | "pgup" | "page_up" | "prior" => "Prior",
            "pagedown" | "pgdn" | "page_down" | "next" => "Next",
            "home" => "Home",
            "end" => "End",
            "plus" => return self.chars.get(&'+').copied(),
            _ => "",
        };
        let name = if alias.is_empty() { name } else { alias };
        let sym = match xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS).raw() {
            0 => xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE).raw(),
            sym => sym,
        };
        self.syms.get(&sym).copied().filter(|_| sym != 0)
    }
}

/// Which key, with which modifiers, produces each character and symbol.
fn index(keymap: &xkb::Keymap) -> (HashMap<char, Stroke>, HashMap<u32, Stroke>) {
    let (mut chars, mut syms) = (HashMap::new(), HashMap::new());
    let mut state = xkb::State::new(keymap);
    for mods in [0, SHIFT, ALTGR, ALTGR | SHIFT] {
        state.update_mask(mods, 0, 0, 0, 0, 0);
        for code in keymap.min_keycode().raw()..=keymap.max_keycode().raw().min(255) {
            let key = xkb::Keycode::new(code);
            let sym = state.key_get_one_sym(key).raw();
            if sym == 0 || code < 8 {
                continue;
            }
            let stroke = Stroke { code: code - 8, mods };
            syms.entry(sym).or_insert(stroke);
            if let Some(c) = char::from_u32(state.key_get_utf32(key)).filter(|c| !c.is_control()) {
                chars.entry(c).or_insert(stroke);
            }
        }
    }
    (chars, syms)
}

/// Keycodes of letters and digits on every keyboard. Hyprland matches shortcuts
/// by keycode whatever our keymap says, so a character sitting on Escape's or a
/// media key's code would set that off.
const SLOTS: [u32; 45] = [
    10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 52, 53,
    54, 55, 56, 57, 58, 59, 60, 61,
];

fn keymap_for(chars: &[char]) -> String {
    let mut codes = String::new();
    let mut symbols = String::new();
    for (n, (c, code)) in chars.iter().zip(SLOTS).enumerate() {
        codes += &format!("<K{n}> = {code};\n");
        symbols += &format!("key <K{n}> {{ [ U{:04X} ] }};\n", *c as u32);
    }
    format!(
        "xkb_keymap {{\nxkb_keycodes \"handsfree\" {{ minimum = 8; maximum = 255;\n{codes}}};\n\
         xkb_types \"handsfree\" {{ include \"complete\" }};\n\
         xkb_compatibility \"handsfree\" {{ include \"complete\" }};\n\
         xkb_symbols \"handsfree\" {{\n{symbols}}};\n}};\n"
    )
}

fn set_keymap(keyboard: &ZwpVirtualKeyboardV1, keymap: &str) -> Result<()> {
    let mut file = memfd("handsfree-keymap")?;
    file.write_all(keymap.as_bytes())?;
    file.write_all(&[0])?;
    keyboard.keymap(KeymapFormat::XkbV1 as u32, file.as_fd(), keymap.len() as u32 + 1);
    Ok(())
}

pub fn memfd(name: &str) -> Result<std::fs::File> {
    let name = std::ffi::CString::new(name)?;
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("memfd_create");
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_keycodes_are_letters_and_digits() {
        // Escape, Tab, Return, modifiers and anything past the letters.
        assert!(SLOTS.iter().all(|c| ![9, 22, 23, 36, 37, 50, 51, 62, 64, 65].contains(c) && *c < 62));
        assert!(SLOTS.windows(2).all(|w| w[0] < w[1]));
    }

    /// `CLICK=x,y cargo test -- --ignored clicks_for_testing`
    #[test]
    #[ignore]
    fn clicks_for_testing() {
        let hands = Hands::connect("us", "", "").unwrap();
        if let Ok(keys) = std::env::var("PRESS") {
            return hands.chord(&keys).unwrap();
        }
        let at = std::env::var("CLICK").unwrap();
        let (x, y) = at.split_once(',').unwrap();
        hands.move_to(x.parse().unwrap(), y.parse().unwrap()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        hands.click(Button::Left, 1).unwrap();
    }
}
