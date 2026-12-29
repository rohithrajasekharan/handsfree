//! Draws the prompt bar, its panel and the on-screen annotations. No Wayland
//! here, so every state can be rendered to a picture and looked at.

use crate::{
    omarchy::theme::{Rgb, Theme, mix},
    settings::Position,
};
use cosmic_text::{Attrs, Buffer, Color as TextColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap};
use std::sync::Arc;
use tiny_skia::{Color, FillRule, LineCap, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8, Rect, Stroke, Transform};

pub const WIDTH: f32 = 680.0;
pub const HEIGHT: f32 = 600.0;
const PAD: f32 = 16.0;
const ROW: f32 = 48.0;
const SIZE: f32 = 15.0;
const SMALL: f32 = 13.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    /// Waiting for a request.
    #[default]
    Input,
    Thinking,
    Acting,
    /// The user has the mouse.
    Yielded,
    Confirm,
    /// Finished, showing the outcome.
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Running,
    Ok,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Panel {
    pub sections: Vec<(String, Vec<Row>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub left: String,
    pub right: String,
    pub note: String,
}

impl Row {
    /// Whether all of these lowercase words are in it or its section's name.
    pub fn matches(&self, title: &str, words: &[String]) -> bool {
        let all = format!("{title} {} {} {}", self.left, self.right, self.note).to_lowercase();
        words.iter().all(|w| all.contains(w))
    }
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub phase: Phase,
    /// The headline while working, confirming or done.
    pub line: String,
    /// Someone is speaking right now. The words themselves aren't shown.
    pub hearing: bool,
    pub steps: Vec<Step>,
    pub reply: String,
    pub panel: Option<Arc<Panel>>,
    pub listening: bool,
    /// The microphone is on but not giving any sound yet.
    pub waking: bool,
    pub voice: bool,
    /// Windows need the keyboard more than the bar does.
    pub hands_off: bool,
    /// Waiting for a request, with nothing going on.
    pub ready: bool,
    /// The next keys pressed become the shortcut.
    pub recording: bool,
    pub hint: String,
}

/// State the bar keeps between keystrokes.
#[derive(Clone, Debug, Default)]
pub struct Editor {
    pub text: String,
    pub caret: usize,
    pub scroll: usize,
    pub level: f32,
    pub focused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as f32, y as f32);
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// Where things ended up, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub bar: Area,
    /// Stop while working, microphone while waiting.
    pub button: Area,
    pub rows: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Circle(Area),
    Box(Area),
    Arrow { from: (f32, f32), to: (f32, f32) },
    Text(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub shape: Shape,
    pub label: String,
}

/// The bar's canvas on a screen of this size.
pub fn canvas((w, h): (f32, f32)) -> (f32, f32) {
    (WIDTH.min(w - 24.0), HEIGHT.min(h - 48.0))
}

/// How many lines of a question there's room for.
fn question_lines(height: f32) -> usize {
    ((height - ROW - 14.0) / (SIZE * 1.45).round()).max(1.0) as usize
}

/// How wide text is, in letters.
pub fn cells(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// Whether all of a question can be read on a canvas of this size. Nobody should
/// agree to half of one, so when it's close the answer is no.
pub fn fits(question: &str, (w, h): (f32, f32)) -> bool {
    // Wider than a monospaced letter is, and twice that for anything unusual.
    let across = ((w - 2.0 * PAD) / 10.0) as usize;
    let lines: usize = question
        .split('\n')
        .map(|line| {
            let (mut lines, mut used) = (1, 0);
            for word in line.split_inclusive(' ') {
                let mut wide = cells(word);
                if used + wide > across {
                    // Too long for a line of its own as well: it's broken anywhere.
                    lines += 1 + wide / across;
                    wide %= across;
                    used = 0;
                }
                used += wide;
            }
            lines
        })
        .sum();
    lines <= question_lines(h)
}

pub struct Painter {
    /// Logical size of the bar's canvas; smaller screens get a smaller one.
    pub size: (f32, f32),
    fonts: FontSystem,
    glyphs: SwashCache,
}

struct Style {
    size: f32,
    color: Rgb,
    lines: usize,
}

impl Painter {
    pub fn new() -> Self {
        Self { fonts: FontSystem::new(), glyphs: SwashCache::new(), size: (WIDTH, HEIGHT) }
    }

    /// Lay out text and draw it when `target` is given. Returns width and height.
    fn text(&mut self, target: Option<(&mut Pixmap, f32, f32)>, scale: f32, font: &str, text: &str, width: f32, style: Style) -> (f32, f32) {
        let line_height = (style.size * 1.45).round();
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(style.size * scale, line_height * scale));
        if style.lines == 1 {
            buffer.set_wrap(Wrap::None);
        } else {
            buffer.set_wrap(Wrap::WordOrGlyph);
        }
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(style.lines)));
        buffer.set_size(Some(width * scale), None);
        let attrs = Attrs::new().family(Family::Name(font));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let (mut w, mut n) = (0f32, 0);
        for run in buffer.layout_runs() {
            w = w.max(run.line_w);
            n += 1;
        }
        if let Some((pixmap, x, y)) = target {
            let [r, g, b] = style.color;
            let (ox, oy) = ((x * scale).round() as i32, (y * scale).round() as i32);
            let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
            let pixels = pixmap.pixels_mut();
            buffer.draw(&mut self.fonts, &mut self.glyphs, TextColor::rgb(r, g, b), |gx, gy, gw, gh, color| {
                for py in gy..gy + gh as i32 {
                    for px in gx..gx + gw as i32 {
                        let (px, py) = (px + ox, py + oy);
                        if px >= 0 && py >= 0 && px < pw && py < ph && color.a() > 0 {
                            blend(&mut pixels[(py * pw + px) as usize], color);
                        }
                    }
                }
            });
        }
        (w / scale, n as f32 * line_height)
    }

    /// Draw the bar at `scale` into a canvas of `self.size`.
    pub fn bar(&mut self, view: &View, editor: &Editor, theme: &Theme, position: Position, scale: f32) -> (Pixmap, Hit) {
        let mut pix = Pixmap::new((self.size.0 * scale).round() as u32, (self.size.1 * scale).round() as u32).expect("canvas size");
        let font = theme.font.clone();
        let inner = self.size.0 - 2.0 * PAD;

        // Measure what goes with the main row before placing anything.
        let steps: Vec<&Step> = match view.phase {
            Phase::Thinking | Phase::Acting | Phase::Yielded | Phase::Failed => view.steps.iter().rev().take(4).rev().collect(),
            _ => vec![],
        };
        let small = (SMALL * 1.45).round();
        let lines = if view.phase == Phase::Confirm { question_lines(self.size.1) } else { 12 };
        let reply_height = if view.reply.is_empty() || view.panel.is_some() {
            0.0
        } else {
            self.text(None, scale, &font, &view.reply, inner, Style { size: SIZE, color: theme.foreground, lines }).1
        };
        let rows = view.panel.as_deref().map(|p| filter(p, &editor.text)).unwrap_or_default();
        let visible = (((self.size.1 - ROW - 20.0) / 24.0) as usize).clamp(3, 19);
        let mut body = 0.0;
        if view.panel.is_some() {
            body += rows.len().clamp(1, visible) as f32 * 24.0 + 2.0 * 10.0;
        }
        if !steps.is_empty() {
            body += steps.len() as f32 * (small + 3.0) + 12.0;
        }
        if reply_height > 0.0 {
            body += reply_height + 14.0;
        }
        let height = (ROW + body).min(self.size.1);
        let top = if position == Position::Bottom { self.size.1 - height } else { 0.0 };
        let bar = Area { x: 0.0, y: top, w: self.size.0, h: height };
        let row_y = if position == Position::Bottom { top + height - ROW } else { top };
        let body_y = if position == Position::Bottom { top } else { top + ROW };

        let edge = match view.phase {
            Phase::Confirm | Phase::Failed => theme.danger,
            Phase::Input | Phase::Done => mix(theme.background, theme.foreground, 0.35),
            _ => theme.accent,
        };
        let radius = theme.rounding.min(16.0);
        let half = 1.0 / scale;
        let frame = Area { x: half, y: top + half, w: self.size.0 - 2.0 * half, h: height - 2.0 * half };
        fill(&mut pix, &rounded(frame, radius), theme.background, 0.97, scale);
        stroke(&mut pix, &rounded(frame, radius), edge, 1.0, 2.0 / scale, scale);
        if body > 0.0 {
            let y = if position == Position::Bottom { row_y } else { row_y + ROW };
            fill(&mut pix, &rect(PAD, y, inner, 1.0 / scale), theme.foreground, 0.14, scale);
        }

        // Main row: state on the left, words, what the keys do on the right.
        let mid = row_y + ROW / 2.0;
        let button = Area { x: PAD - 6.0, y: mid - 14.0, w: 28.0, h: 28.0 };
        self.glyph(&mut pix, view, editor.level, theme, (PAD + 8.0, mid), scale);
        let text_x = PAD + 32.0;
        let hint_width = self.text(None, scale, &font, &view.hint, inner, Style { size: SMALL, color: theme.muted, lines: 1 }).0;
        let room = self.size.0 - PAD - text_x - if hint_width > 0.0 { hint_width + 20.0 } else { 0.0 };
        if hint_width > 0.0 {
            self.text(Some((&mut pix, self.size.0 - PAD - hint_width, mid - small / 2.0)), scale, &font, &view.hint, hint_width + 4.0, Style { size: SMALL, color: theme.muted, lines: 1 });
        }
        let line_y = mid - (SIZE * 1.45).round() / 2.0;
        let typing = editor.focused || matches!(view.phase, Phase::Input) || view.panel.is_some();
        if typing && view.phase != Phase::Confirm {
            self.input(&mut pix, view, editor, theme, (text_x, line_y), room, scale);
        } else {
            self.text(Some((&mut pix, text_x, line_y)), scale, &font, &view.line, room, Style { size: SIZE, color: theme.foreground, lines: 1 });
        }

        let mut y = body_y + 8.0;
        for step in steps {
            let (mark, color) = match step.outcome {
                Outcome::Running => ("·", theme.accent),
                Outcome::Ok => ("✓", theme.muted),
                Outcome::Failed => ("✗", theme.danger),
            };
            self.text(Some((&mut pix, PAD + 4.0, y)), scale, &font, mark, 20.0, Style { size: SMALL, color, lines: 1 });
            self.text(Some((&mut pix, text_x, y)), scale, &font, &step.text, inner - 32.0, Style { size: SMALL, color: theme.muted, lines: 1 });
            y += small + 3.0;
        }
        if reply_height > 0.0 {
            self.text(Some((&mut pix, PAD, y)), scale, &font, &view.reply, inner, Style { size: SIZE, color: theme.foreground, lines });
        }
        if view.panel.is_some() {
            self.panel(&mut pix, &rows, editor.scroll, visible, theme, body_y + 10.0, scale);
        }
        (pix, Hit { bar, button, rows: rows.len().saturating_sub(visible) })
    }

    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, pix: &mut Pixmap, view: &View, editor: &Editor, theme: &Theme, (x, y): (f32, f32), room: f32, scale: f32) {
        let font = theme.font.clone();
        let style = |color| Style { size: SIZE, color, lines: 1 };
        let line = (SIZE * 1.45).round();
        if editor.text.is_empty() {
            let (text, color) = match view {
                _ if view.recording => ("Press the new shortcut", theme.foreground),
                _ if view.panel.is_some() => ("Type to filter", theme.muted),
                _ if view.hearing => ("Listening…", theme.foreground),
                _ if view.listening && view.waking => ("One moment, the microphone is starting", theme.muted),
                _ if view.ready && !editor.focused && view.listening => ("Say what's next, or click to type", theme.muted),
                _ if view.ready && !editor.focused => ("Click to type", theme.muted),
                _ if view.listening => ("Say it or type it", theme.muted),
                _ => ("What should happen?", theme.muted),
            };
            self.text(Some((pix, x, y)), scale, &font, text, room, style(color));
            if editor.focused && !view.hearing {
                fill(pix, &rect(x - 2.0, y + 2.0, 1.5, line - 4.0), theme.accent, 1.0, scale);
            }
            return;
        }
        // Keep the caret in view by dropping characters off the front.
        let (before, after) = editor.text.split_at(editor.caret);
        let mut head = before;
        let mut caret = self.advance(scale, &font, head);
        while caret > room - 8.0 && !head.is_empty() {
            let skip = head.chars().next().map_or(1, char::len_utf8);
            head = &head[skip..];
            caret = self.advance(scale, &font, head);
        }
        self.text(Some((pix, x, y)), scale, &font, &format!("{head}{after}"), room, style(theme.foreground));
        if editor.focused {
            fill(pix, &rect(x + caret, y + 2.0, 1.5, line - 4.0), theme.accent, 1.0, scale);
        }
    }

    fn advance(&mut self, scale: f32, font: &str, text: &str) -> f32 {
        // A trailing space has no ink but still moves the caret.
        let marked = format!("{text}|");
        let style = || Style { size: SIZE, color: [0; 3], lines: 1 };
        self.text(None, scale, font, &marked, 1e5, style()).0 - self.text(None, scale, font, "|", 1e5, style()).0
    }

    fn glyph(&mut self, pix: &mut Pixmap, view: &View, level: f32, theme: &Theme, (x, y): (f32, f32), scale: f32) {
        match view.phase {
            Phase::Thinking | Phase::Acting | Phase::Yielded => {
                // A stop button for the whole run.
                fill(pix, &rounded(Area { x: x - 6.0, y: y - 6.0, w: 12.0, h: 12.0 }, 1.5), theme.accent, 1.0, scale);
            }
            Phase::Confirm | Phase::Failed => {
                fill(pix, &rect(x - 1.25, y - 8.0, 2.5, 10.0), theme.danger, 1.0, scale);
                fill(pix, &rect(x - 1.25, y + 5.0, 2.5, 2.5), theme.danger, 1.0, scale);
            }
            _ if view.listening => {
                for (i, weight) in [0.55, 1.0, 0.75, 0.4].into_iter().enumerate() {
                    let h = 3.0 + 15.0 * (level * weight).clamp(0.0, 1.0);
                    fill(pix, &rect(x - 8.0 + i as f32 * 4.5, y - h / 2.0, 2.5, h), theme.accent, 1.0, scale);
                }
            }
            _ => {
                let mut b = PathBuilder::new();
                b.move_to(x - 4.0, y - 6.0);
                b.line_to(x + 3.0, y);
                b.line_to(x - 4.0, y + 6.0);
                stroke(pix, &b.finish().unwrap(), theme.accent, 1.0, 2.0, scale);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn panel(&mut self, pix: &mut Pixmap, rows: &[Line], scroll: usize, visible: usize, theme: &Theme, top: f32, scale: f32) {
        let font = theme.font.clone();
        let inner = self.size.0 - 2.0 * PAD;
        let mut y = top;
        if rows.is_empty() {
            self.text(Some((pix, PAD, y)), scale, &font, "Nothing matches", inner, Style { size: SMALL, color: theme.muted, lines: 1 });
        }
        let start = scroll.min(rows.len().saturating_sub(visible));
        for line in &rows[start..(start + visible).min(rows.len())] {
            match line {
                Line::Heading(text) => {
                    self.text(Some((pix, PAD, y + 3.0)), scale, &font, text, inner, Style { size: SMALL, color: theme.accent, lines: 1 });
                }
                Line::Row(row) => {
                    let left = 236.0;
                    self.text(Some((pix, PAD, y + 2.0)), scale, &font, &row.left, left - 12.0, Style { size: SMALL, color: theme.foreground, lines: 1 });
                    let note = self.text(None, scale, &font, &row.note, 190.0, Style { size: 11.0, color: theme.muted, lines: 1 }).0;
                    self.text(Some((pix, PAD + left, y + 2.0)), scale, &font, &row.right, inner - left - note - 10.0, Style { size: SMALL, color: theme.muted, lines: 1 });
                    if note > 0.0 {
                        self.text(Some((pix, self.size.0 - PAD - note, y + 4.0)), scale, &font, &row.note, 190.0, Style { size: 11.0, color: theme.muted, lines: 1 });
                    }
                }
            }
            y += 24.0;
        }
        if rows.len() > visible {
            let track = visible as f32 * 24.0;
            let h = (track * visible as f32 / rows.len() as f32).max(20.0);
            let at = (track - h) * start as f32 / (rows.len() - visible) as f32;
            fill(pix, &rect(self.size.0 - 6.0, top + at, 2.0, h), theme.foreground, 0.35, scale);
        }
    }

    /// Annotations for a whole monitor.
    pub fn marks(&mut self, marks: &[Mark], theme: &Theme, (w, h): (f32, f32), scale: f32) -> Pixmap {
        let mut pix = Pixmap::new((w * scale).round() as u32, (h * scale).round() as u32).expect("canvas size");
        let font = theme.font.clone();
        // Where a label shouldn't go: on another mark, or on another label.
        let mut busy: Vec<Area> = marks
            .iter()
            .filter_map(|m| match &m.shape {
                Shape::Circle(a) | Shape::Box(a) => Some(*a),
                _ => None,
            })
            .collect();
        for mark in marks {
            let around = match &mark.shape {
                // An ellipse around a long row cuts through its ends.
                Shape::Circle(a) if a.w < a.h * 5.0 => {
                    let grow = Area { x: a.x - 10.0, y: a.y - 8.0, w: a.w + 20.0, h: a.h + 16.0 };
                    if let Some(path) = Rect::from_xywh(grow.x, grow.y, grow.w, grow.h).and_then(PathBuilder::from_oval) {
                        outline(&mut pix, &path, theme, scale);
                    }
                    grow
                }
                Shape::Circle(a) | Shape::Box(a) => {
                    let grow = Area { x: a.x - 5.0, y: a.y - 5.0, w: a.w + 10.0, h: a.h + 10.0 };
                    outline(&mut pix, &rounded(grow, theme.rounding.min(8.0)), theme, scale);
                    grow
                }
                Shape::Arrow { from, to } => {
                    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                    let len = dx.hypot(dy).max(1.0);
                    let (ux, uy) = (dx / len, dy / len);
                    let mut b = PathBuilder::new();
                    b.move_to(from.0, from.1);
                    b.line_to(to.0, to.1);
                    for side in [-1.0, 1.0] {
                        b.move_to(to.0, to.1);
                        b.line_to(to.0 - 14.0 * ux + side * 8.0 * uy, to.1 - 14.0 * uy - side * 8.0 * ux);
                    }
                    if let Some(path) = b.finish() {
                        outline(&mut pix, &path, theme, scale);
                    }
                    Area { x: from.0, y: from.1, w: 0.0, h: 0.0 }
                }
                Shape::Text(x, y) => Area { x: *x, y: *y, w: 0.0, h: 0.0 },
            };
            if !mark.label.is_empty() {
                let (tw, th) = self.text(None, scale, &font, &mark.label, 360.0, Style { size: SIZE, color: theme.foreground, lines: 6 });
                let tag = place(&around, (tw + 20.0, th + 10.0), (w, h), &busy);
                busy.push(tag);
                fill(&mut pix, &rounded(tag, theme.rounding.min(8.0)), theme.background, 0.95, scale);
                stroke(&mut pix, &rounded(tag, theme.rounding.min(8.0)), theme.accent, 1.0, 1.5, scale);
                self.text(Some((&mut pix, tag.x + 10.0, tag.y + 5.0)), scale, &font, &mark.label, 360.0, Style { size: SIZE, color: theme.foreground, lines: 6 });
            }
        }
        pix
    }
}

/// Put a label by what it's about without covering its neighbours.
fn place(around: &Area, (w, h): (f32, f32), (screen_w, screen_h): (f32, f32), busy: &[Area]) -> Area {
    let middle = (around.x + (around.w - w) / 2.0, around.y + (around.h - h) / 2.0);
    let at = |x: f32, y: f32| Area { x: x.clamp(4.0, (screen_w - w - 4.0).max(4.0)), y: y.clamp(4.0, (screen_h - h - 4.0).max(4.0)), w, h };
    // Long rows have their text on the left or in the middle, and often another
    // row right below, so use the empty end.
    if around.w > w * 2.5 + 40.0 {
        return at(around.x + around.w - w - 6.0, middle.1);
    }
    let spots = [
        at(middle.0, around.y + around.h + 8.0),
        at(middle.0, around.y - h - 8.0),
        at(around.x + around.w + 8.0, middle.1),
        at(around.x - w - 8.0, middle.1),
    ];
    let free = |a: &Area| !busy.iter().chain([around]).any(|b| a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h);
    spots.iter().find(|a| free(a)).copied().unwrap_or(spots[0])
}

enum Line {
    Heading(String),
    Row(Row),
}

fn filter(panel: &Panel, query: &str) -> Vec<Line> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
    let mut out = Vec::new();
    for (title, rows) in &panel.sections {
        let mut kept = rows.iter().filter(|r| r.matches(title, &words)).peekable();
        if kept.peek().is_some() {
            out.push(Line::Heading(title.clone()));
            out.extend(kept.cloned().map(Line::Row));
        }
    }
    out
}

fn blend(dst: &mut PremultipliedColorU8, c: TextColor) {
    let a = c.a() as u32;
    let mix = |s: u8, d: u8| ((s as u32 * a + d as u32 * (255 - a)) / 255) as u8;
    let alpha = mix(255, dst.alpha());
    let (r, g, b) = (mix(c.r(), dst.red()), mix(c.g(), dst.green()), mix(c.b(), dst.blue()));
    *dst = PremultipliedColorU8::from_rgba(r.min(alpha), g.min(alpha), b.min(alpha), alpha).unwrap();
}

fn paint(color: Rgb, alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba(color[0] as f32 / 255.0, color[1] as f32 / 255.0, color[2] as f32 / 255.0, alpha).unwrap());
    p
}

fn fill(pix: &mut Pixmap, path: &Path, color: Rgb, alpha: f32, scale: f32) {
    pix.fill_path(path, &paint(color, alpha), FillRule::Winding, Transform::from_scale(scale, scale), None);
}

fn stroke(pix: &mut Pixmap, path: &Path, color: Rgb, alpha: f32, width: f32, scale: f32) {
    let s = Stroke { width, line_cap: LineCap::Round, ..Default::default() };
    pix.stroke_path(path, &paint(color, alpha), &s, Transform::from_scale(scale, scale), None);
}

/// Accent line over a dark halo, so it reads on any wallpaper or app.
fn outline(pix: &mut Pixmap, path: &Path, theme: &Theme, scale: f32) {
    stroke(pix, path, theme.background, 0.7, 7.0, scale);
    stroke(pix, path, theme.accent, 1.0, 3.0, scale);
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Path {
    PathBuilder::from_rect(Rect::from_xywh(x, y, w.max(0.1), h.max(0.1)).unwrap())
}

fn rounded(a: Area, r: f32) -> Path {
    let r = r.min(a.w / 2.0).min(a.h / 2.0);
    if r < 0.5 {
        return rect(a.x, a.y, a.w, a.h);
    }
    let (x0, y0, x1, y1) = (a.x, a.y, a.x + a.w, a.y + a.h);
    // Distance of a cubic's control point that best approximates a quarter circle.
    let k = r * 0.5523;
    let mut b = PathBuilder::new();
    b.move_to(x0 + r, y0);
    b.line_to(x1 - r, y0);
    b.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    b.line_to(x1, y1 - r);
    b.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    b.line_to(x0 + r, y1);
    b.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    b.line_to(x0, y0 + r);
    b.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    b.close();
    b.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_shown_whole_or_not_at_all() {
        let mut painter = Painter::new();
        let small = canvas((800.0, 420.0));
        let texts = [
            "Run `make`".to_string(),
            "word ".repeat(200),
            "x".repeat(1400),
            // Words that leave almost half of every line empty.
            format!("{} ", "y".repeat(37)).repeat(22),
            "WWWW MMMM ".repeat(110),
            "漢字".repeat(300),
            "a\n".repeat(20),
            "/usr/share/some-folder/file.txt --flag=value ".repeat(22),
        ];
        let mut shown = 0;
        for (text, size) in texts.iter().flat_map(|t| [(t, canvas((1536.0, 864.0))), (t, small)]) {
            // Drawn with no limit, it has to stay within what the bar draws.
            let height = painter.text(None, 1.0, "monospace", text, size.0 - 2.0 * PAD, Style { size: SIZE, color: [0; 3], lines: 500 }).1;
            let lines = (height / (SIZE * 1.45).round()) as usize;
            if fits(text, size) {
                shown += 1;
                assert!(lines <= question_lines(size.1), "{lines} lines: {}", &text[..12.min(text.len())]);
            }
        }
        assert!(shown > 8, "{shown}");
        assert!(!fits(&"x".repeat(1800), canvas((1536.0, 864.0))) && !fits(&"a\n".repeat(30), canvas((1536.0, 864.0))));
    }

    #[test]
    fn labels_keep_off_the_neighbours() {
        let screen = (1536.0, 864.0);
        // Two full-width rows, one right under the other.
        let rows = [Area { x: 40.0, y: 200.0, w: 700.0, h: 32.0 }, Area { x: 40.0, y: 240.0, w: 700.0, h: 32.0 }];
        let label = place(&rows[0], (180.0, 32.0), screen, &rows);
        assert!(label.y + label.h < rows[1].y && label.x > 500.0, "{label:?}");
        // Small buttons with another one below: go above.
        let small = [Area { x: 300.0, y: 300.0, w: 80.0, h: 30.0 }, Area { x: 300.0, y: 340.0, w: 80.0, h: 30.0 }];
        assert!(place(&small[0], (120.0, 32.0), screen, &small).y < 300.0);
        // Nothing around: below, as expected, and never off the screen.
        assert!(place(&small[1], (120.0, 32.0), screen, &small[1..]).y > 370.0);
        let edge = place(&Area { x: 1500.0, y: 840.0, w: 30.0, h: 20.0 }, (120.0, 32.0), screen, &[]);
        assert!(edge.x + edge.w <= 1536.0 && edge.y + edge.h <= 864.0);
    }
}
