//! The prompt bar and annotation overlay, on their own thread and Wayland
//! connection so drawing can never hold up input.

pub mod paint;

use crate::{
    hypr::{self, Monitor},
    omarchy::theme::Theme,
    settings::Position,
};
use anyhow::{Context, Result};
use calloop::{
    EventLoop, LoopHandle,
    channel::{self, Sender},
};
use paint::{Area, Editor, HEIGHT, Hit, Mark, Painter, Phase, Shape, View, WIDTH};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    reexports::calloop_wayland_source::WaylandSource,
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keymap, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, QueueHandle, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};
use wayland_protocols::wp::{
    keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as InhibitManager,
        zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Inhibitor,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use wayland_protocols_hyprland::global_shortcuts::v1::client::{
    hyprland_global_shortcut_v1::{self, HyprlandGlobalShortcutV1},
    hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1,
};
use xkbcommon::xkb;

pub enum ToUi {
    Show(Box<View>),
    Hide,
    /// Annotations in layout coordinates; empty clears them.
    Marks(Vec<Mark>),
    Level(f32),
    /// Let clicks through the bar for a moment.
    Pass(bool),
    Look(Box<Theme>, Position),
}

#[derive(Clone, Debug, PartialEq)]
pub enum FromUi {
    /// The handsfree shortcut.
    Toggle,
    /// Escape while the bar isn't focused.
    Escape,
    /// Escape inside the bar.
    Dismiss,
    Submit(String),
    /// The user started or stopped writing a correction during a run.
    Composing(bool),
    /// The button on the left: stop, or toggle the microphone.
    Button,
    Reload,
    /// Keys pressed while recording a shortcut, like "SUPER + D".
    Chord(String),
}

/// Names registered with the compositor; `hl.dsp.global("handsfree:toggle")` presses one.
pub const APP: &str = "handsfree";

struct Surface {
    layer: LayerSurface,
    viewport: WpViewport,
    pool: SlotPool,
    ready: bool,
}

struct Ui {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    shell: LayerShell,
    shm: Shm,
    viewporter: WpViewporter,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    modifiers: Modifiers,
    keymap: Option<xkb::Keymap>,
    inhibit: Option<InhibitManager>,
    /// While this lives, Hyprland hands every shortcut to us instead.
    inhibitor: Option<Inhibitor>,
    handle: LoopHandle<'static, Ui>,
    qh: QueueHandle<Ui>,

    out: tokio::sync::mpsc::UnboundedSender<FromUi>,
    painter: Painter,
    theme: Theme,
    position: Position,
    view: View,
    editor: Editor,
    composing: bool,
    pass: bool,
    monitor: Option<Monitor>,
    bar: Option<Surface>,
    overlay: Option<Surface>,
    marks: Vec<Mark>,
    hit: Hit,
    dirty: bool,
}

struct Shortcut(FromUi);

impl Dispatch2<HyprlandGlobalShortcutV1, Ui> for Shortcut {
    fn event(&self, ui: &mut Ui, _: &HyprlandGlobalShortcutV1, event: hyprland_global_shortcut_v1::Event, _: &Connection, _: &QueueHandle<Ui>) {
        if let hyprland_global_shortcut_v1::Event::Pressed { .. } = event {
            let _ = ui.out.send(self.0.clone());
        }
    }
}
delegate_noop!(Ui: HyprlandGlobalShortcutsManagerV1);
delegate_noop!(Ui: WpViewporter);
delegate_noop!(Ui: WpViewport);
delegate_noop!(Ui: InhibitManager);
delegate_noop!(Ui: ignore Inhibitor);

pub fn start(theme: Theme, position: Position) -> Result<(Sender<ToUi>, tokio::sync::mpsc::UnboundedReceiver<FromUi>)> {
    let (tx, rx) = channel::channel();
    let (out, events) = tokio::sync::mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("ui".into()).spawn(move || match setup(theme, position, out, rx) {
        Ok((mut event_loop, mut ui)) => {
            let _ = ready_tx.send(Ok(()));
            let result = event_loop.run(None, &mut ui, |ui| {
                if std::mem::take(&mut ui.dirty) {
                    ui.draw_bar();
                }
            });
            if let Err(e) = result {
                eprintln!("handsfree: the display connection closed: {e}");
                std::process::exit(1);
            }
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
        }
    })?;
    ready_rx.recv().context("UI thread died")??;
    Ok((tx, events))
}

fn setup(
    theme: Theme,
    position: Position,
    out: tokio::sync::mpsc::UnboundedSender<FromUi>,
    rx: channel::Channel<ToUi>,
) -> Result<(EventLoop<'static, Ui>, Ui)> {
    let conn = Connection::connect_to_env().context("connecting to Wayland")?;
    let (globals, queue) = registry_queue_init::<Ui>(&conn)?;
    let qh = queue.handle();
    let event_loop: EventLoop<Ui> = EventLoop::try_new()?;
    WaylandSource::new(conn, queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    event_loop
        .handle()
        .insert_source(rx, |event, _, ui: &mut Ui| {
            if let channel::Event::Msg(msg) = event {
                ui.receive(msg);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let shortcuts: HyprlandGlobalShortcutsManagerV1 =
        globals.bind(&qh, 1..=1, ()).context("handsfree needs Hyprland's global shortcuts")?;
    for (id, event, what) in [
        ("toggle", FromUi::Toggle, "Open handsfree, or stop what it's doing"),
        ("escape", FromUi::Escape, "Stop handsfree (press twice)"),
    ] {
        shortcuts.register_shortcut(id.into(), APP.into(), what.into(), String::new(), &qh, Shortcut(event));
    }

    let ui = Ui {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        shell: LayerShell::bind(&globals, &qh)?,
        shm: Shm::bind(&globals, &qh)?,
        viewporter: globals.bind(&qh, 1..=1, ())?,
        keyboard: None,
        pointer: None,
        modifiers: Modifiers::default(),
        keymap: None,
        inhibit: globals.bind(&qh, 1..=1, ()).ok(),
        inhibitor: None,
        handle: event_loop.handle(),
        qh,
        out,
        painter: Painter::new(),
        theme,
        position,
        view: View::default(),
        editor: Editor::default(),
        composing: false,
        pass: false,
        monitor: None,
        bar: None,
        overlay: None,
        marks: vec![],
        hit: Hit::default(),
        dirty: false,
    };
    Ok((event_loop, ui))
}

impl Ui {
    fn receive(&mut self, msg: ToUi) {
        match msg {
            ToUi::Show(view) => {
                let starting = view.phase == Phase::Thinking && matches!(self.view.phase, Phase::Input | Phase::Done | Phase::Failed);
                if self.bar.is_none() || starting {
                    let monitor = hypr::focused_monitor().ok();
                    // A new request belongs where the user is now.
                    if monitor.as_ref().map(|m| &m.name) != self.monitor.as_ref().map(|m| &m.name) {
                        self.bar = None;
                        self.monitor = monitor;
                    }
                }
                if self.bar.is_none() {
                    if let Some(m) = &self.monitor {
                        let (w, h) = m.logical();
                        self.painter.size = (WIDTH.min(w as f32 - 24.0), HEIGHT.min(h as f32 - 48.0));
                    }
                    self.editor = Editor::default();
                    self.bar = self.surface(false);
                }
                // The filter text and scroll belong to one panel.
                if self.view.panel.is_some() != view.panel.is_some() {
                    self.editor.scroll = 0;
                    self.clear();
                }
                self.view = *view;
                self.set_focus_mode();
                self.set_recording();
                self.dirty = true;
            }
            ToUi::Hide => {
                self.view.recording = false;
                self.set_recording();
                self.clear();
                self.bar = None;
                self.overlay = None;
                self.marks.clear();
            }
            ToUi::Marks(marks) => {
                self.marks = marks;
                if self.marks.is_empty() {
                    self.overlay = None;
                } else {
                    self.monitor = hypr::focused_monitor().ok();
                    if self.overlay.is_none() {
                        self.overlay = self.surface(true);
                    } else {
                        self.draw_overlay();
                    }
                }
            }
            ToUi::Level(level) => {
                // Fall slower than it rises, so speech reads as a wave.
                let level = level.max(self.editor.level * 0.7);
                let shown = self.view.listening && matches!(self.view.phase, Phase::Input | Phase::Done);
                // It can stay open for hours; a quiet room isn't worth drawing.
                if (level - self.editor.level).abs() > 0.02 {
                    self.editor.level = level;
                    self.dirty |= shown;
                }
            }
            ToUi::Pass(on) => {
                self.pass = on;
                self.set_input_region();
                if let Some(bar) = &self.bar {
                    bar.layer.commit();
                }
            }
            ToUi::Look(theme, position) => {
                self.theme = *theme;
                self.position = position;
                self.bar = None;
            }
        }
    }

    fn surface(&self, overlay: bool) -> Option<Surface> {
        let monitor = self.monitor.as_ref()?;
        let output = self.outputs.outputs().find(|o| self.outputs.info(o).is_some_and(|i| i.name.as_deref() == Some(&monitor.name)));
        let wl = self.compositor.create_surface(&self.qh);
        let viewport = self.viewporter.get_viewport(&wl, &self.qh, ());
        let namespace = if overlay { "handsfree-marks" } else { "handsfree" };
        let layer = self.shell.create_layer_surface(&self.qh, wl, Layer::Overlay, Some(namespace), output.as_ref());
        let pixels = if overlay {
            let (w, h) = monitor.logical();
            layer.set_anchor(Anchor::all());
            layer.set_exclusive_zone(-1);
            layer.set_size(0, 0);
            (w * h * monitor.scale * monitor.scale) as usize
        } else {
            layer.set_anchor(if self.position == Position::Bottom { Anchor::BOTTOM } else { Anchor::TOP });
            let (w, h) = self.painter.size;
            layer.set_size(w as u32, h as u32);
            layer.set_margin(12, 0, 24, 0);
            layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            (w as f64 * h as f64 * monitor.scale * monitor.scale) as usize
        };
        // Clicks fall through everything we haven't drawn on.
        if let Ok(empty) = Region::new(&self.compositor) {
            layer.wl_surface().set_input_region(Some(empty.wl_region()));
        }
        layer.commit();
        let pool = SlotPool::new((pixels * 4).max(4096), &self.shm).ok()?;
        Some(Surface { layer, viewport, pool, ready: false })
    }

    /// Take the keyboard only while there is something to answer; while the
    /// agent types, every key has to reach the app.
    fn set_focus_mode(&mut self) {
        let Some(bar) = &self.bar else { return };
        let asks = matches!(self.view.phase, Phase::Input | Phase::Confirm) && !self.view.hands_off;
        let wants = self.composing || asks || self.view.panel.is_some();
        bar.layer.set_keyboard_interactivity(match wants {
            false => KeyboardInteractivity::None,
            // Once the bar has the keyboard, clicking a window takes it back.
            // Before that Hyprland would only hand it over on a second click.
            true if self.view.ready && !self.view.recording && self.editor.focused => KeyboardInteractivity::OnDemand,
            true => KeyboardInteractivity::Exclusive,
        });
        bar.layer.commit();
    }

    fn set_recording(&mut self) {
        if !self.view.recording {
            if let Some(inhibitor) = self.inhibitor.take() {
                inhibitor.destroy();
            }
        } else if self.inhibitor.is_none()
            && let (Some(manager), Some(bar), Some(seat)) = (&self.inhibit, &self.bar, self.seats.seats().next())
        {
            self.inhibitor = Some(manager.inhibit_shortcuts(bar.layer.wl_surface(), &seat, &self.qh, ()));
        }
    }

    fn record(&mut self, event: &KeyEvent) {
        let m = self.modifiers;
        if event.keysym.is_modifier_key() || matches!(event.keysym, Keysym::ISO_Level3_Shift | Keysym::Multi_key) {
            return;
        }
        if event.keysym == Keysym::Escape && !(m.logo || m.ctrl || m.alt) {
            let _ = self.out.send(FromUi::Dismiss);
            return;
        }
        // The key's own name, not what Shift turns it into.
        let code = xkb::Keycode::new(event.raw_code + 8);
        let plain = self.keymap.as_ref().and_then(|k| k.key_get_syms_by_level(code, 0, 0).first().copied()).unwrap_or(event.keysym);
        let mut chord = String::new();
        for (held, name) in [(m.logo, "SUPER"), (m.ctrl, "CTRL"), (m.alt, "ALT"), (m.shift, "SHIFT")] {
            if held {
                chord += &format!("{name} + ");
            }
        }
        chord += &xkb::keysym_get_name(plain).to_uppercase();
        let _ = self.out.send(FromUi::Chord(chord));
    }

    /// Clicking the bar during a run opens it for a correction.
    fn compose(&mut self, on: bool) {
        if self.composing != on {
            self.composing = on;
            let _ = self.out.send(FromUi::Composing(on));
            self.set_focus_mode();
            self.dirty = true;
        }
    }

    fn set_input_region(&self) {
        let (Some(bar), Ok(region)) = (&self.bar, Region::new(&self.compositor)) else { return };
        if !self.pass {
            region.add(self.hit.bar.x as i32, self.hit.bar.y as i32, self.hit.bar.w as i32, self.hit.bar.h as i32);
        }
        bar.layer.wl_surface().set_input_region(Some(region.wl_region()));
    }

    fn draw_bar(&mut self) {
        if !self.bar.as_ref().is_some_and(|b| b.ready) {
            return;
        }
        let scale = self.monitor.as_ref().map_or(1.0, |m| m.scale) as f32;
        let (pix, hit) = self.painter.bar(&self.view, &self.editor, &self.theme, self.position, scale);
        self.hit = hit;
        self.set_input_region();
        let (w, h) = self.painter.size;
        if let Some(bar) = &mut self.bar {
            present(bar, &pix, (w as i32, h as i32));
        }
    }

    fn draw_overlay(&mut self) {
        let Some(monitor) = &self.monitor else { return };
        let Some(overlay) = self.overlay.as_mut().filter(|o| o.ready) else { return };
        let (w, h) = monitor.logical();
        let (ox, oy) = (monitor.x as f32, monitor.y as f32);
        let local: Vec<Mark> = self
            .marks
            .iter()
            .map(|m| {
                let area = |a: &Area| Area { x: a.x - ox, y: a.y - oy, ..*a };
                let shape = match &m.shape {
                    Shape::Circle(a) => Shape::Circle(area(a)),
                    Shape::Box(a) => Shape::Box(area(a)),
                    Shape::Arrow { from, to } => Shape::Arrow { from: (from.0 - ox, from.1 - oy), to: (to.0 - ox, to.1 - oy) },
                    Shape::Text(x, y) => Shape::Text(x - ox, y - oy),
                };
                Mark { shape, label: m.label.clone() }
            })
            .collect();
        let pix = self.painter.marks(&local, &self.theme, (w as f32, h as f32), monitor.scale as f32);
        present(overlay, &pix, (w as i32, h as i32));
    }

    fn clear(&mut self) {
        self.editor.text.clear();
        self.editor.caret = 0;
        self.compose(false);
    }

    fn key(&mut self, event: KeyEvent) {
        if self.view.recording {
            return self.record(&event);
        }
        let e = &mut self.editor;
        let ctrl = self.modifiers.ctrl;
        let prev = |e: &Editor| e.text[..e.caret].char_indices().next_back().map_or(0, |(i, _)| i);
        match event.keysym {
            Keysym::Escape => {
                let more = self.composing || self.view.ready && !self.editor.text.is_empty();
                self.clear();
                if !more {
                    let _ = self.out.send(FromUi::Dismiss);
                }
                self.dirty = true;
                return;
            }
            Keysym::Return | Keysym::KP_Enter => {
                if self.view.panel.is_none() {
                    let text = std::mem::take(&mut e.text);
                    e.caret = 0;
                    let _ = self.out.send(FromUi::Submit(text.trim().to_string()));
                    self.compose(false);
                }
                self.dirty = true;
                return;
            }
            Keysym::r if ctrl => {
                let _ = self.out.send(FromUi::Reload);
                return;
            }
            Keysym::comma if ctrl => {
                let _ = self.out.send(FromUi::Submit("/config".into()));
                return;
            }
            Keysym::v if ctrl => {
                // The clipboard belongs to another app; let wl-paste do the handshake.
                if let Ok(o) = std::process::Command::new("wl-paste").args(["-n", "-t", "text"]).output() {
                    let text = String::from_utf8_lossy(&o.stdout).replace(['\n', '\r', '\t'], " ");
                    e.text.insert_str(e.caret, &text);
                    e.caret += text.len();
                }
            }
            Keysym::u if ctrl => {
                e.text.drain(..e.caret);
                e.caret = 0;
            }
            Keysym::w if ctrl => {
                let start = e.text[..e.caret].trim_end().rfind(' ').map_or(0, |i| i + 1);
                e.text.drain(start..e.caret);
                e.caret = start;
            }
            Keysym::a if ctrl => e.caret = 0,
            Keysym::e if ctrl => e.caret = e.text.len(),
            Keysym::BackSpace => {
                let start = prev(e);
                e.text.drain(start..e.caret);
                e.caret = start;
            }
            Keysym::Delete => {
                if e.caret < e.text.len() {
                    e.text.remove(e.caret);
                }
            }
            Keysym::Left => e.caret = prev(e),
            Keysym::Right => e.caret += e.text[e.caret..].chars().next().map_or(0, char::len_utf8),
            Keysym::Home => e.caret = 0,
            Keysym::End => e.caret = e.text.len(),
            Keysym::Down => e.scroll = (e.scroll + 1).min(self.hit.rows),
            Keysym::Up => e.scroll = e.scroll.min(self.hit.rows).saturating_sub(1),
            Keysym::Page_Down => e.scroll = (e.scroll + 18).min(self.hit.rows),
            Keysym::Page_Up => e.scroll = e.scroll.min(self.hit.rows).saturating_sub(18),
            _ => {
                if let Some(text) = event.utf8.filter(|t| !ctrl && !t.chars().any(char::is_control)) {
                    e.text.insert_str(e.caret, &text);
                    e.caret += text.len();
                    e.scroll = 0;
                }
            }
        }
        self.dirty = true;
    }
}

fn present(surface: &mut Surface, pix: &tiny_skia::Pixmap, (w, h): (i32, i32)) {
    let (pw, ph) = (pix.width() as i32, pix.height() as i32);
    let Ok((buffer, canvas)) = surface.pool.create_buffer(pw, ph, pw * 4, wl_shm::Format::Argb8888) else { return };
    for (dst, src) in canvas.as_chunks_mut::<4>().0.iter_mut().zip(pix.data().as_chunks::<4>().0) {
        dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
    }
    let wl = surface.layer.wl_surface();
    surface.viewport.set_destination(w, h);
    wl.damage_buffer(0, 0, pw, ph);
    if buffer.attach_to(wl).is_ok() {
        surface.layer.commit();
    }
}

impl LayerShellHandler for Ui {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // The monitor went away.
        self.overlay.take_if(|s| s.layer == *layer);
        if self.bar.take_if(|s| s.layer == *layer).is_some() {
            // It may be listening, which should never be out of sight.
            self.monitor = hypr::focused_monitor().ok();
            self.editor.focused = false;
            self.bar = self.surface(false);
            self.set_focus_mode();
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        if let Some(bar) = self.bar.as_mut().filter(|s| s.layer == *layer) {
            bar.ready = true;
            self.dirty = true;
        } else if let Some(overlay) = self.overlay.as_mut().filter(|s| s.layer == *layer) {
            overlay.ready = true;
            self.draw_overlay();
        }
    }
}

impl KeyboardHandler for Ui {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.editor.focused = true;
        self.dirty = true;
        self.set_focus_mode();
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &wl_surface::WlSurface, _: u32) {
        self.editor.focused = false;
        self.dirty = true;
        // Not when this is about a bar that has closed since.
        if self.view.ready && self.bar.as_ref().is_some_and(|b| b.layer.wl_surface() == surface) {
            let _ = self.out.send(FromUi::Composing(false));
        }
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.key(event);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.key(event);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, modifiers: Modifiers, _: RawModifiers, _: u32) {
        self.modifiers = modifiers;
    }
    fn update_keymap(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, keymap: Keymap<'_>) {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        self.keymap = xkb::Keymap::new_from_string(&ctx, keymap.as_string(), xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
    }
}

impl PointerHandler for Ui {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for event in events {
            match event.kind {
                PointerEventKind::Press { button: 0x110, .. } if self.hit.button.contains(event.position.0, event.position.1) => {
                    let _ = self.out.send(FromUi::Button);
                }
                PointerEventKind::Press { button: 0x110, .. } if matches!(self.view.phase, Phase::Thinking | Phase::Acting | Phase::Yielded) => {
                    self.compose(true);
                }
                PointerEventKind::Press { button: 0x110, .. } if self.view.ready || matches!(self.view.phase, Phase::Done | Phase::Failed) => {
                    let _ = self.out.send(FromUi::Composing(true));
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let by = (vertical.absolute / 8.0) as i64;
                    self.editor.scroll = (self.editor.scroll as i64 + by).clamp(0, self.hit.rows as i64) as usize;
                    self.dirty = true;
                }
                _ => {}
            }
        }
    }
}

impl SeatHandler for Ui {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let handle = self.handle.clone();
            self.keyboard = self.seats.get_keyboard_with_repeat(qh, &seat, None, handle, Box::new(|ui: &mut Ui, _, event| ui.key(event))).ok();
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard => self.keyboard = None,
            Capability::Pointer => self.pointer = None,
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl CompositorHandler for Ui {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Ui {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Ui {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Ui {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Ui);
delegate_dispatch2!(Ui);
