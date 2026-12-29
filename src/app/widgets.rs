//! The app's look, taken from the current Omarchy theme, and its few controls.

use crate::omarchy::theme::{self, Rgb, Theme, mix};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Layout, Rect, Response, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

pub const BODY: f32 = 14.0;
pub const SMALL: f32 = 12.5;
const CONTROL: f32 = 30.0;

#[derive(Clone, PartialEq)]
pub struct Look {
    pub background: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    /// Readable on the accent color.
    pub on_accent: Color32,
    pub danger: Color32,
    pub good: Color32,
    pub rounding: CornerRadius,
    font: String,
}

fn color(c: Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn luminance(c: Rgb) -> f32 {
    0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32
}

impl Look {
    pub fn new(theme: &Theme) -> Self {
        let step = |t| color(mix(theme.background, theme.foreground, t));
        Self {
            background: color(theme.background),
            raised: step(0.05),
            hover: step(0.11),
            line: step(0.15),
            text: color(theme.foreground),
            muted: color(theme.muted),
            accent: color(theme.accent),
            on_accent: if luminance(theme.accent) > 140.0 { Color32::from_rgb(16, 18, 20) } else { Color32::WHITE },
            danger: color(theme.danger),
            good: color(theme.accent),
            rounding: CornerRadius::same(theme.rounding.min(8.0) as u8),
            font: theme.font.clone(),
        }
    }

    pub fn current() -> Self {
        Self::new(&theme::current())
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let mut fonts = FontDefinitions::default();
        if let Some(bytes) = font_file(&self.font).and_then(|f| std::fs::read(f).ok()) {
            fonts.font_data.insert("theme".into(), Arc::new(FontData::from_owned(bytes)));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().insert(0, "theme".into());
            }
        }
        ctx.set_fonts(fonts);
        ctx.all_styles_mut(|style| {
            for font in style.text_styles.values_mut() {
                font.size = BODY;
            }
            style.spacing.item_spacing = vec2(8.0, 6.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            style.spacing.interact_size.y = CONTROL;
            style.spacing.combo_height = 320.0;
            let v = &mut style.visuals;
            v.panel_fill = self.background;
            v.window_fill = self.raised;
            v.window_stroke = Stroke::new(1.0, self.line);
            v.window_corner_radius = self.rounding;
            v.menu_corner_radius = self.rounding;
            v.extreme_bg_color = self.background;
            v.faint_bg_color = self.raised;
            v.override_text_color = Some(self.text);
            v.selection.bg_fill = self.accent.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, self.accent);
            v.hyperlink_color = self.accent;
            v.popup_shadow = egui::Shadow::NONE;
            v.text_cursor.stroke = Stroke::new(1.5, self.accent);
            let states = [
                (&mut v.widgets.noninteractive, self.background, self.line),
                (&mut v.widgets.inactive, self.raised, self.line),
                (&mut v.widgets.hovered, self.hover, self.muted),
                (&mut v.widgets.active, self.hover, self.accent),
                (&mut v.widgets.open, self.hover, self.accent),
            ];
            for (state, fill, edge) in states {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, edge);
                state.fg_stroke = Stroke::new(1.0, self.text);
                state.corner_radius = self.rounding;
                state.expansion = 0.0;
            }
        });
    }
}

fn font_file(family: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}", &format!("{family}:style=Regular")]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned()).filter(|f| !f.is_empty())
}

fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn text(ui: &mut Ui, look: &Look, words: &str) {
    ui.add(egui::Label::new(egui::RichText::new(words).size(BODY).color(look.text)).wrap());
}

pub fn small(ui: &mut Ui, color: Color32, words: &str) {
    ui.add(egui::Label::new(egui::RichText::new(words).size(SMALL).color(color)).wrap());
}

pub fn title(ui: &mut Ui, look: &Look, words: &str) {
    ui.add(egui::Label::new(egui::RichText::new(words).size(21.0).color(look.text)));
    ui.add_space(6.0);
}

pub fn group(ui: &mut Ui, look: &Look, words: &str) {
    ui.add_space(22.0);
    small(ui, look.accent, words);
}

/// A named setting: words on the left, the control on the right, or underneath
/// when there isn't room for both.
pub fn row(ui: &mut Ui, look: &Look, name: &str, detail: &str, control: impl FnOnce(&mut Ui)) {
    let key = ui.scope_id().with(("control", name));
    let wide = ui.available_width();
    let measured = ui.data(|d| d.get_temp::<f32>(key));
    let needs = measured.unwrap_or(220.0);
    let words = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        text(ui, look, name);
        if !detail.is_empty() {
            small(ui, look.muted, detail);
        }
    };
    ui.add_space(11.0);
    let used;
    if wide - needs < 210.0 {
        words(ui);
        ui.add_space(5.0);
        used = ui.horizontal_wrapped(control).response.rect.width();
    } else {
        let top = ui.cursor().min;
        let left = Rect::from_min_size(top, vec2(wide - needs - 24.0, 0.0));
        let centered = |ui: &mut Ui| {
            if detail.is_empty() {
                // One line sits level with its control.
                ui.add_space((CONTROL - BODY * 1.3) / 2.0);
            }
            words(ui);
        };
        let left = ui.scope_builder(UiBuilder::new().max_rect(left).layout(Layout::top_down(Align::Min)), centered).response.rect;
        let height = left.height().max(CONTROL);
        let right = Rect::from_min_size(pos2(top.x, top.y), vec2(wide, height));
        let shown = ui.scope_builder(UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center)), control).response.rect;
        used = shown.width();
        ui.advance_cursor_after_rect(Rect::from_min_size(top, vec2(wide, height)));
    }
    if measured.is_none_or(|m| (m - used).abs() > 0.5) {
        ui.data_mut(|d| d.insert_temp(key, used));
        ui.ctx().request_discard("a control changed width");
    }
    ui.add_space(11.0);
    let y = ui.cursor().min.y;
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, look.line.gamma_multiply(0.7)));
}

fn focus_ring(ui: &Ui, look: &Look, response: &Response, rect: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), look.rounding, Stroke::new(1.5, look.accent), StrokeKind::Outside);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Main,
    Plain,
}

pub fn button(ui: &mut Ui, look: &Look, label: &str, kind: Kind) -> bool {
    let galley = ui.painter().layout_no_wrap(label.into(), font(BODY), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 26.0, CONTROL), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let hot = response.hovered() && enabled;
    let (fill, ink, edge) = match kind {
        Kind::Main => (if hot { look.accent.gamma_multiply(0.88) } else { look.accent }, look.on_accent, look.accent),
        Kind::Plain => (if hot { look.hover } else { look.raised }, look.text, look.line),
    };
    let fade = if enabled { 1.0 } else { 0.45 };
    ui.painter().rect(rect, look.rounding, fill.gamma_multiply(fade), Stroke::new(1.0, edge.gamma_multiply(fade)), StrokeKind::Inside);
    ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, ink.gamma_multiply(fade));
    focus_ring(ui, look, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// One choice out of a few, all in view.
pub fn choice<T: Copy + PartialEq>(ui: &mut Ui, look: &Look, name: &str, value: &mut T, options: &[(T, &str)]) -> bool {
    let widths: Vec<f32> = options.iter().map(|(_, l)| ui.painter().layout_no_wrap((*l).into(), font(BODY), look.text).size().x + 24.0).collect();
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), CONTROL), Sense::hover());
    ui.painter().rect(rect, look.rounding, look.raised, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let mut x = rect.min.x;
    let mut changed = false;
    for ((option, label), width) in options.iter().zip(widths) {
        let part = Rect::from_min_size(pos2(x, rect.min.y), vec2(width, CONTROL));
        x += width;
        let selected = option == value;
        let response = ui.interact(part, ui.scope_id().with((name, *label)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, format!("{name}: {label}")));
        let ink = if selected {
            ui.painter().rect_filled(part.shrink(3.0), look.rounding, look.accent);
            look.on_accent
        } else if response.hovered() {
            look.text
        } else {
            look.muted
        };
        ui.painter().text(part.center(), Align2::CENTER_CENTER, label, font(BODY), ink);
        focus_ring(ui, look, &response, part.shrink(3.0));
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    changed
}

pub fn switch(ui: &mut Ui, look: &Look, name: &str, on: &mut bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(44.0, 24.0), Sense::click());
    let (enabled, now) = (ui.is_enabled(), *on);
    response.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, now, name));
    if response.clicked() {
        *on = !*on;
    }
    let at = ui.ctx().animate_bool_with_time(response.id, *on, 0.12);
    let round = CornerRadius::same(look.rounding.nw.min(12));
    let fade = if enabled { 1.0 } else { 0.45 };
    let track = if *on { look.accent } else { look.raised };
    ui.painter().rect(rect, round, track.gamma_multiply(fade), Stroke::new(1.0, if *on { look.accent } else { look.line }), StrokeKind::Inside);
    let knob = Rect::from_min_size(pos2(rect.min.x + 4.0 + at * 20.0, rect.min.y + 4.0), Vec2::splat(16.0));
    ui.painter().rect_filled(knob, CornerRadius::same(look.rounding.nw.min(8)), if *on { look.on_accent } else { look.muted });
    focus_ring(ui, look, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A row that is itself the choice, for lists where each needs a few words.
pub fn option(ui: &mut Ui, look: &Look, name: &str, detail: &str, aside: &str, selected: bool) -> bool {
    let wide = ui.available_width();
    let side = ui.painter().layout_no_wrap(aside.into(), font(SMALL), look.muted);
    let words = ui.painter().layout(detail.into(), font(SMALL), look.muted, (wide - 60.0 - side.size().x).max(80.0));
    let height = if detail.is_empty() { 40.0 } else { 38.0 + words.size().y };
    let (rect, response) = ui.allocate_exact_size(vec2(wide, height), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, format!("{name}. {detail}")));
    let fill = if selected || response.hovered() { look.hover } else { look.raised };
    ui.painter().rect(rect, look.rounding, fill, Stroke::new(1.0, if selected { look.accent } else { look.line }), StrokeKind::Inside);
    let dot = pos2(rect.min.x + 19.0, rect.min.y + 20.0);
    ui.painter().circle_stroke(dot, 6.0, Stroke::new(1.5, if selected { look.accent } else { look.muted }));
    if selected {
        ui.painter().circle_filled(dot, 3.0, look.accent);
    }
    ui.painter().text(pos2(rect.min.x + 38.0, rect.min.y + 11.0), Align2::LEFT_TOP, name, font(BODY), look.text);
    ui.painter().galley(pos2(rect.min.x + 38.0, rect.min.y + 29.0), words, look.muted);
    ui.painter().galley(pos2(rect.max.x - 14.0 - side.size().x, rect.center().y - side.size().y / 2.0), side, look.muted);
    focus_ring(ui, look, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

pub fn tab(ui: &mut Ui, look: &Look, icon: &str, label: &str, selected: bool, narrow: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, label));
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, look.rounding, if selected { look.hover } else { look.raised });
    }
    if selected {
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2.5, rect.height())), 0.0, look.accent);
    }
    let ink = if selected { look.text } else { look.muted };
    let icon_x = if narrow { rect.center().x } else { rect.min.x + 22.0 };
    ui.painter().text(pos2(icon_x, rect.center().y), Align2::CENTER_CENTER, icon, font(17.0), if selected { look.accent } else { look.muted });
    if !narrow {
        ui.painter().text(pos2(rect.min.x + 42.0, rect.center().y), Align2::LEFT_CENTER, label, font(BODY), ink);
    }
    focus_ring(ui, look, &response, rect);
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let clicked = response.clicked();
    if narrow {
        response.on_hover_text(label);
    }
    clicked
}

pub fn meter(ui: &mut Ui, look: &Look, level: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Meter, true, format!("Microphone level {:.0}%", level * 100.0)));
    let n = ((rect.width() / 9.0) as usize).max(1);
    for i in 0..n {
        let on = (i as f32 + 0.5) / (n as f32) < level;
        let bar = Rect::from_min_size(pos2(rect.min.x + i as f32 * 9.0, rect.min.y), vec2(5.0, rect.height()));
        ui.painter().rect_filled(bar, 1.0, if on { look.accent } else { look.hover });
    }
}

/// Something worth noticing, with room for a button.
pub fn card(ui: &mut Ui, look: &Look, edge: Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(look.raised).stroke(Stroke::new(1.0, edge)).corner_radius(look.rounding).inner_margin(14.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}
