//! Theme and custom widgets.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align2, Button, Color32, Context, CornerRadius, CursorIcon, DragValue, Event, FontId,
    Frame, Margin, MouseWheelUnit, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};

pub const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x19);
pub const CARD: Color32 = Color32::from_rgb(0x1c, 0x1f, 0x27);
pub const LINE: Color32 = Color32::from_rgb(0x2e, 0x33, 0x3f);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe9, 0xf0);
pub const WEAK: Color32 = Color32::from_rgb(0x93, 0x9b, 0xad);
pub const BLUE: Color32 = Color32::from_rgb(0x5b, 0x9d, 0xff);
pub const GREEN: Color32 = Color32::from_rgb(0x4c, 0xc3, 0x8a);
pub const AMBER: Color32 = Color32::from_rgb(0xf2, 0xb1, 0x34);
pub const RED: Color32 = Color32::from_rgb(0xf2, 0x5f, 0x6b);
pub const CYAN: Color32 = Color32::from_rgb(0x5c, 0xcf, 0xe6);

pub const RADIUS: CornerRadius = CornerRadius::same(8);

pub fn apply_theme(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 4.0);
        style.spacing.interact_size.y = 26.0;
        style.interaction.selectable_labels = false;
        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(14);
        v.extreme_bg_color = BG;
        v.override_text_color = Some(TEXT);
        v.weak_text_color = Some(WEAK);
        v.selection.bg_fill = BLUE.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, BLUE);
        let w = &mut v.widgets;
        for (state, fill) in [
            (&mut w.inactive, LINE.gamma_multiply(0.7)),
            (&mut w.hovered, LINE),
            (&mut w.active, LINE.gamma_multiply(1.3)),
            (&mut w.open, LINE),
        ] {
            state.weak_bg_fill = fill;
            state.bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.corner_radius = RADIUS;
            state.expansion = 0.0;
        }
    });
}

pub fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).color(WEAK)
}

/// Card background. Returns true when pressed anywhere inside.
pub fn card(ui: &mut Ui, rect: Rect, selected: Option<Color32>) -> bool {
    let stroke = match selected {
        Some(color) => Stroke::new(1.5, color),
        None => Stroke::new(1.0, LINE),
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        CARD,
        stroke,
        StrokeKind::Inside,
    );
    pressed(ui, rect)
}

pub fn pressed(ui: &Ui, rect: Rect) -> bool {
    ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.any_pressed())
}

/// Below this level faders are compressed: the useful range gets most of the travel.
const KNEE: f64 = -60.0;
const KNEE_AT: f64 = 0.1;

pub struct Fader<'a> {
    pub label: &'a str,
    pub range: RangeInclusive<f64>,
    pub step: f64,
    pub color: Color32,
    /// Fill from the middle instead of the low end.
    pub centered: bool,
    /// Vertical level fader of this height.
    pub height: Option<f32>,
}

impl Fader<'_> {
    fn to_travel(&self, v: f64) -> f64 {
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let v = v.clamp(lo, hi);
        if self.height.is_none() {
            (v - lo) / (hi - lo)
        } else if v < KNEE {
            KNEE_AT * (v - lo) / (KNEE - lo)
        } else {
            KNEE_AT + (1.0 - KNEE_AT) * (v - KNEE) / (hi - KNEE)
        }
    }

    fn to_value(&self, travel: f64) -> f64 {
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let t = travel.clamp(0.0, 1.0);
        let v = if self.height.is_none() {
            lo + t * (hi - lo)
        } else if t < KNEE_AT {
            lo + t / KNEE_AT * (KNEE - lo)
        } else {
            KNEE + (t - KNEE_AT) / (1.0 - KNEE_AT) * (hi - KNEE)
        };
        self.snap(v)
    }

    /// `+ 0.0` turns -0.0 into 0.0.
    fn snap(&self, v: f64) -> f64 {
        let v = (v / self.step).round() * self.step;
        v.clamp(*self.range.start(), *self.range.end()) + 0.0
    }

    /// Relative drag and mouse wheel. A stray click never jumps the level.
    /// The device may report values out of range: they stay until the user moves the fader.
    pub fn show(self, ui: &mut Ui, value: &mut f64) -> bool {
        let vertical = self.height.is_some();
        let size = vec2(ui.available_width(), self.height.unwrap_or(22.0));
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let response = response.on_hover_and_drag_cursor(if vertical {
            CursorIcon::ResizeVertical
        } else {
            CursorIcon::ResizeHorizontal
        });
        let rail = rect.shrink(9.0);
        let length = if vertical {
            rail.height()
        } else {
            rail.width()
        };
        let before = *value;

        if response.drag_started() {
            ui.data_mut(|d| d.insert_temp(response.id, before));
        }
        if response.dragged()
            && let Some(start) = ui.data(|d| d.get_temp::<f64>(response.id))
            && let Some(delta) = response.total_drag_delta()
        {
            let delta = if vertical { -delta.y } else { delta.x };
            if delta != 0.0 {
                *value = self.to_value(self.to_travel(start) + f64::from(delta / length));
            }
        }
        if response.hovered() {
            let steps = wheel_steps(ui, &response);
            if steps != 0.0 {
                let start = value.clamp(*self.range.start(), *self.range.end());
                *value = self.snap(start + steps * self.step);
            }
        }

        let at = |v: f64| {
            let travel = self.to_travel(v) as f32;
            if vertical {
                pos2(rail.center().x, rail.bottom() - rail.height() * travel)
            } else {
                pos2(rail.left() + rail.width() * travel, rail.center().y)
            }
        };
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let painter = ui.painter();
        let line = |from: Pos2, to: Pos2, color| {
            painter.rect_filled(Rect::from_two_pos(from, to).expand(2.5), 2.5, color);
        };
        let tick = |v: f64, reach: f32| {
            let side = if vertical {
                vec2(reach, 0.0)
            } else {
                vec2(0.0, reach)
            };
            let stroke = Stroke::new(1.0, WEAK.gamma_multiply(0.6));
            painter.line_segment([at(v) - side, at(v) + side], stroke);
        };
        line(at(lo), at(hi), LINE);
        let origin = if self.centered { (lo + hi) / 2.0 } else { lo };
        if vertical {
            for v in [0.0, -12.0, -24.0, -40.0, KNEE] {
                tick(v, if v == 0.0 { 13.0 } else { 7.0 });
            }
        }
        if at(*value) != at(origin) {
            line(at(origin), at(*value), self.color);
        }
        if self.centered {
            tick(origin, 6.0);
        }
        let active = response.hovered() || response.dragged();
        let radius = if active { 8.0 } else { 7.0 };
        painter.circle(at(*value), radius, TEXT, Stroke::new(3.0, self.color));

        response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), *value, self.label));
        *value != before
    }
}

/// Whole wheel steps since the last frame. Takes the scroll away from parents.
fn wheel_steps(ui: &Ui, response: &Response) -> f64 {
    let id = response.id.with("wheel");
    let mut total = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
    ui.input_mut(|i| {
        for event in &i.events {
            if let Event::MouseWheel { unit, delta, .. } = event {
                total += match unit {
                    MouseWheelUnit::Point => delta.y / 30.0, // touchpads
                    _ => delta.y,
                };
            }
        }
        i.smooth_scroll_delta = Vec2::ZERO;
    });
    let steps = total.trunc();
    ui.data_mut(|d| d.insert_temp(id, total - steps));
    f64::from(steps)
}

/// Digital full scale, minus rounding.
const CLIP: f64 = -0.01;
/// Fall of the bars, dB per second.
const FALL: f64 = 26.0;
pub const METER_HEIGHT: f32 = 12.0;

#[derive(Clone, Copy)]
pub struct Meter {
    pub level: f64,
    /// Stays on until the user clears it.
    pub clip: bool,
}

impl Meter {
    pub const MIN: f64 = -60.0;

    pub fn new() -> Self {
        Self {
            level: Self::MIN,
            clip: false,
        }
    }

    /// Up at once, down slowly.
    pub fn update(&mut self, peak: f64, seconds: f64) {
        self.level = peak.max(self.level - FALL * seconds).max(Self::MIN);
        self.clip |= peak >= CLIP;
    }
}

/// One bar per channel, each with a clip light at the end. Returns true when clicked.
pub fn meters(ui: &mut Ui, name: &str, bars: &[Meter], muted: bool) -> bool {
    const LIGHT: f32 = 12.0;
    let size = vec2(ui.available_width(), METER_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let gap = 2.0;
    let count = bars.len() as f32;
    let height = ((rect.height() - gap * (count - 1.0)) / count).min(8.0);
    let mut top = rect.center().y - (height * count + gap * (count - 1.0)) / 2.0;
    for bar in bars {
        let row = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), height));
        top += height + gap;
        let (rail, light) = row.split_left_right_at_x(row.right() - LIGHT);
        let rail = rail.with_max_x(rail.right() - 3.0);
        let x = |db: f64| rail.left() + rail.width() * (1.0 - db / Meter::MIN) as f32;
        let painter = ui.painter();
        painter.rect_filled(rail, 2.0, LINE);
        for (from, to, color) in [
            (Meter::MIN, -12.0, GREEN),
            (-12.0, -3.0, AMBER),
            (-3.0, 0.0, RED),
        ] {
            let end = bar.level.min(to);
            if end > from {
                let part = Rect::from_x_y_ranges(x(from)..=x(end), rail.y_range());
                painter.rect_filled(part, 2.0, if muted { WEAK } else { color });
            }
        }
        painter.rect_filled(light, 2.0, if bar.clip { RED } else { LINE });
    }
    let clip = bars.iter().any(|b| b.clip);
    response.widget_info(|| {
        WidgetInfo::selected(egui::accesskit::Role::CheckBox, ui.is_enabled(), clip, name)
    });
    let hint = "Peak level, -60 to 0 dBFS. The red light means it clipped: click to clear it.";
    response.on_hover_text(hint).clicked()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Db,
    /// Decibels where -128 is silence.
    MixDb,
    Percent,
    Pan,
}

impl Unit {
    pub fn format(self, v: f64) -> String {
        match self {
            Self::MixDb if v <= -128.0 => "Off".into(),
            Self::Db | Self::MixDb => format!("{v:+.1} dB"),
            Self::Percent => format!("{v:.0}%"),
            Self::Pan if v == 0.0 => "C".into(),
            Self::Pan if v < 0.0 => format!("L {:.0}", -v),
            Self::Pan => format!("R {v:.0}"),
        }
    }

    pub fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim().to_lowercase().replace(',', ".");
        let number = |t: &str| {
            let t = t.trim_end_matches("db").trim_end_matches('%');
            t.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        };
        match self {
            Self::MixDb if text == "off" => Some(-128.0),
            Self::Pan if text == "c" => Some(0.0),
            Self::Pan if text.starts_with('l') => number(&text[1..]).map(|v| -v),
            Self::Pan if text.starts_with('r') => number(&text[1..]),
            _ => number(&text),
        }
    }
}

/// Editable value. Returns true when changed.
pub fn value_box(
    ui: &mut Ui,
    width: f32,
    value: &mut f64,
    range: RangeInclusive<f64>,
    step: f64,
    unit: Unit,
    name: &str,
) -> bool {
    let widget = DragValue::new(value)
        .range(range)
        .clamp_existing_to_range(false)
        .speed(step / 4.0)
        .fixed_decimals(1)
        .update_while_editing(false)
        .custom_formatter(move |v, _| unit.format(v))
        .custom_parser(move |t| unit.parse(t));
    let sized = |ui: &mut Ui| {
        ui.spacing_mut().button_padding.x = 2.0; // narrow columns
        ui.add_sized([width, 24.0], widget)
    };
    let response = ui.scope(sized).inner;
    if response.dragged() {
        *value = (*value / step).round() * step + 0.0;
    }
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(format!("{name} value")));
    response.changed()
}

/// Small on/off button, filled with `color` when on.
pub fn toggle(ui: &mut Ui, width: f32, text: &str, name: &str, on: bool, color: Color32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    let (fill, ink) = match (on, response.hovered()) {
        (true, _) => (color, BG),
        (false, true) => (LINE, TEXT),
        (false, false) => (LINE.gamma_multiply(0.7), WEAK),
    };
    ui.painter().rect_filled(rect, RADIUS, fill);
    let font = FontId::proportional(12.5);
    let center = rect.center();
    ui.painter()
        .text(center, Align2::CENTER_CENTER, text, font, ink);
    response.widget_info(|| {
        WidgetInfo::selected(egui::accesskit::Role::CheckBox, ui.is_enabled(), on, name)
    });
    response.on_hover_text(name).clicked()
}

/// One choice of a segmented control.
pub fn segment(ui: &mut Ui, text: &str, on: bool, color: Color32) -> bool {
    let ink = if on { BG } else { WEAK };
    let fill = if on { color } else { Color32::TRANSPARENT };
    let text = RichText::new(text).color(ink).strong();
    let button = Button::new(text).fill(fill).corner_radius(RADIUS);
    ui.add(button.selected(false)).clicked()
}

/// Row of segments on a shared background. Returns the clicked index.
pub fn segments(ui: &mut Ui, items: &[String], current: usize, color: Color32) -> Option<usize> {
    let frame = Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3));
    let mut clicked = None;
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (i, item) in items.iter().enumerate() {
                if segment(ui, item, i == current, color) {
                    clicked = Some(i);
                }
            }
        });
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::{Meter, Unit};

    #[test]
    fn meter_falls_slowly_and_holds_clip() {
        let mut meter = Meter::new();
        meter.update(0.0, 0.03);
        assert!(meter.level == 0.0 && meter.clip);
        meter.update(-100.0, 0.5);
        assert!(meter.level == -13.0 && meter.clip);
        meter.update(-100.0, 10.0);
        assert!(meter.level == Meter::MIN && meter.clip);

        let mut meter = Meter::new();
        meter.update(-0.1, 0.03);
        assert!(!meter.clip);
    }

    #[test]
    fn units_round_trip() {
        for (unit, value, text) in [
            (Unit::Db, -12.0, "-12.0 dB"),
            (Unit::MixDb, -128.0, "Off"),
            (Unit::MixDb, 6.0, "+6.0 dB"),
            (Unit::Percent, 34.0, "34%"),
            (Unit::Pan, -65.0, "L 65"),
            (Unit::Pan, 0.0, "C"),
            (Unit::Pan, 100.0, "R 100"),
        ] {
            assert_eq!(unit.format(value), text);
            assert_eq!(unit.parse(text), Some(value));
        }
        assert_eq!(Unit::Db.parse("-12,5"), Some(-12.5));
        assert_eq!(Unit::Pan.parse("-30"), Some(-30.0));
        assert_eq!(Unit::Db.parse("nan"), None);
    }
}
