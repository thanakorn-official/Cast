//! What the pages are made of: the parts of `packages/ui` in the NOAH repository, for a window that is no web page.
//! The colours, letters and measures are in `theme.rs`.

use castnoah_host::words::Words;
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, Painter, Rect, Response};
use eframe::egui::{Role, Sense, Shape, Stroke, StrokeKind, UiBuilder, Vec2, WidgetInfo, vec2};

use crate::lines;
use crate::theme::{self, BUTTON, CALM, CARD, CONTROL, Colours, QUICK, Text};

/// The moai of this program, which stands for a device.
const MOAI: &[u8] = include_bytes!("../assets/moai.png");
/// Its logo, for the window and for what is said about the program.
const MARK: &[u8] = include_bytes!("../assets/icon.png");
/// Between what is said and the edge of the box it is in.
pub const PAD: f32 = 16.0;
/// Between two boxes, with the space that is there anyway.
pub const BETWEEN: f32 = 4.0;
/// Beside the text of a button.
const SIDE: f32 = 13.0;
/// In a choice: the edge of the trough, the space between two names, and that around each.
const TROUGH: f32 = 3.0;
const GAP: f32 = 2.0;
const AROUND_NAME: f32 = 30.0;

/// `time`, unless Windows shows no movements.
fn time(ui: &egui::Ui, time: f32) -> f32 {
    if ui.style().animation_time > 0.0 {
        time
    } else {
        0.0
    }
}

/// How far something has got from off (0) to on (1).
pub fn turn(ui: &egui::Ui, id: egui::Id, is_on: bool, takes: f32) -> f32 {
    (ui.ctx()).animate_bool_with_time(id, is_on, time(ui, takes))
}

/// For those who hear the window: what something is about, where the same is there more than once.
pub fn belongs_to(ui: &egui::Ui, response: &Response, name: &str) {
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(name));
}

// ---- Layout ----

/// A column of that width, as high as what is in it.
pub fn column<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    column_shown(ui, width, add).inner
}

fn column_shown<R>(
    ui: &mut egui::Ui,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let size = vec2(width.max(0.0), 0.0);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(size.x);
        add(ui)
    })
}

/// `start` on the left and `end` on the right, with their tops in line. `end` is `width` wide. With less than `least`
/// for `start` it goes below. From left to right is also the way of the keyboard.
pub fn beside<R>(
    ui: &mut egui::Ui,
    (width, least): (f32, f32),
    start: impl FnOnce(&mut egui::Ui),
    end: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    const GAP: f32 = 12.0;
    let left = ui.available_width() - width - GAP;
    if left < least {
        start(ui);
        ui.add_space(4.0);
        return ui.horizontal_wrapped(end).inner;
    }
    let within = ui.spacing().item_spacing.x;
    let shown = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        let start = column_shown(ui, left, |ui| {
            ui.spacing_mut().item_spacing.x = within;
            start(ui);
        });
        // Beside a line or two it is in the middle, beside more than that at the top.
        let high = start.response.rect.height();
        let high = if high <= 44.0 {
            high.max(BUTTON)
        } else {
            BUTTON
        };
        ui.spacing_mut().item_spacing.x = within;
        ui.allocate_ui_with_layout(vec2(width, high), Layout::right_to_left(Align::Center), end)
            .inner
    });
    shown.inner
}

/// How much lower a line of text begins that is in line with a button.
pub fn above_line(ui: &egui::Ui, kind: Text) -> f32 {
    let height = ui.fonts_mut(|fonts| fonts.row_height(&kind.font()));
    ((BUTTON - height) / 2.0).max(0.0)
}

/// Two ways to go on, side by side, or one below the other where there is less than `wide`. In boxes, which are as high
/// as the higher one, or on the ground they stand on.
pub fn pair<A, B>(
    ui: &mut egui::Ui,
    (wide, in_boxes): (f32, bool),
    first: impl FnOnce(&mut egui::Ui) -> A,
    second: impl FnOnce(&mut egui::Ui) -> B,
) -> (A, B) {
    let (between, pad) = if in_boxes { (12.0, PAD) } else { (24.0, 0.0) };
    let all = ui.available_width();
    if all < wide {
        if in_boxes {
            let first = card(ui, first);
            ui.add_space(BETWEEN);
            return (first, card(ui, second));
        }
        let first = first(ui);
        ui.add_space(12.0);
        return (first, second(ui));
    }
    let width = (all - between) / 2.0;
    let within = ui.spacing().item_spacing.x;
    // Below them, once it is known how high they are.
    let below = ui.painter().add(Shape::Noop);
    let (places, answers) = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = between;
            let first = padded(ui, width, pad, within, first);
            let second = padded(ui, width, pad, within, second);
            let places = [first.response.rect, second.response.rect];
            (places, (first.inner, second.inner))
        })
        .inner;
    if in_boxes {
        let colours = theme::colours(ui);
        let line = Stroke::new(1.0, colours.line);
        let high = places.map(|place| place.height()).into_iter();
        let high = high.fold(0.0, f32::max);
        let ground = |place: Rect| -> Shape {
            let place = Rect::from_min_size(place.min, vec2(width, high));
            let inside = StrokeKind::Inside;
            egui::epaint::RectShape::new(place, CARD, colours.raised, line, inside).into()
        };
        let grounds = places.map(ground).to_vec();
        ui.painter().set(below, Shape::Vec(grounds));
    }
    answers
}

fn padded<R>(
    ui: &mut egui::Ui,
    width: f32,
    pad: f32,
    within: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    column_shown(ui, width, |ui| {
        ui.spacing_mut().item_spacing.x = within;
        let frame = egui::Frame::new().inner_margin(pad);
        frame.show(ui, add).inner
    })
}

/// A box for one thing that has more to it than a line.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let colours = theme::colours(ui);
    let frame = egui::Frame::new()
        .fill(colours.raised)
        .stroke(Stroke::new(1.0, colours.line))
        .corner_radius(CARD)
        .inner_margin(PAD);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    shown.inner
}

/// The rows of a box, with a line between them.
pub struct Rows<'a> {
    ui: &'a mut egui::Ui,
    is_first: bool,
}

/// A box for things that belong together, each in a row.
pub fn group<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut Rows) -> R) -> R {
    let colours = theme::colours(ui);
    let frame = egui::Frame::new()
        .fill(colours.raised)
        .stroke(Stroke::new(1.0, colours.line))
        .corner_radius(CARD);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(&mut Rows { ui, is_first: true })
    });
    shown.inner
}

impl Rows<'_> {
    pub fn add<R>(&mut self, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        let before = ui_spacing(self.ui, 0.0);
        if !std::mem::take(&mut self.is_first) {
            let y = self.ui.cursor().top();
            let line = Stroke::new(1.0, theme::colours(self.ui).line);
            let across = self.ui.max_rect().x_range();
            self.ui.painter().hline(across, y, line);
        }
        let frame = egui::Frame::new().inner_margin(Margin::symmetric(PAD as i8, 10));
        let shown = frame.show(self.ui, |ui| {
            ui_spacing(ui, before);
            ui.set_width(ui.available_width());
            add(ui)
        });
        ui_spacing(self.ui, before);
        shown.inner
    }
}

/// Changes the space between lines, and returns what it was.
fn ui_spacing(ui: &mut egui::Ui, y: f32) -> f32 {
    std::mem::replace(&mut ui.spacing_mut().item_spacing.y, y)
}

/// The top of a page: what it says, and more about that below. `close` is what the X is called, for a page that is
/// put away with one. Returns whether that was pressed.
pub fn head(ui: &mut egui::Ui, title: &str, below: Option<&str>, close: Option<&str>) -> bool {
    let mut is_closed = false;
    ui.horizontal_top(|ui| {
        let side = if close.is_some() { BUTTON + 8.0 } else { 0.0 };
        column(ui, ui.available_width() - side, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let title = theme::text(ui, Text::Title, title);
            ui.ctx().accesskit_node_builder(title.id, |node| {
                node.set_role(Role::Heading);
            });
            if let Some(below) = below {
                theme::text(ui, Text::Hint, below);
            }
        });
        if let Some(name) = close {
            is_closed = ui.add(Button::sign(Sign::Close, name)).clicked();
        }
    });
    ui.add_space(16.0);
    is_closed
}

/// The name of a part of a page, with a line on it.
pub fn section(ui: &mut egui::Ui, title: Words, below: Option<Words>) {
    ui.add_space(18.0);
    let title = theme::text(ui, Text::Heading, title.get());
    ui.ctx().accesskit_node_builder(title.id, |node| {
        node.set_role(Role::Heading);
    });
    if let Some(below) = below {
        ui.add_space(-4.0);
        theme::text(ui, Text::Hint, below.get());
    }
    ui.add_space(4.0);
}

// ---- Signs ----

/// Those of Lucide, which the other programs use: lines on a square of 24.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sign {
    Settings,
    Close,
    Alert,
    Phone,
    Screen,
    /// Of the mouse.
    Pointer,
    /// To the right; it turns down when it is opened.
    Chevron(f32),
}

pub fn draw(painter: &Painter, sign: Sign, place: Rect, colour: Color32) {
    let scale = place.width() / 24.0;
    let at = |x: f32, y: f32| place.min + vec2(x, y) * scale;
    let stroke = Stroke::new(2.0 * scale, colour);
    let line = |points: &[egui::Pos2]| {
        for end in [points[0], points[points.len() - 1]] {
            painter.circle_filled(end, scale, colour);
        }
        painter.line(points.to_vec(), stroke);
    };
    let ring = |x, y, radius: f32| _ = painter.circle_stroke(at(x, y), radius * scale, stroke);
    let frame = |x, y, size: Vec2| {
        let place = Rect::from_min_size(at(x, y), size * scale);
        painter.rect_stroke(place, 2.0 * scale, stroke, StrokeKind::Middle);
    };
    match sign {
        Sign::Settings => {
            line(&[at(5.0, 17.0), at(14.0, 17.0)]);
            line(&[at(10.0, 7.0), at(19.0, 7.0)]);
            ring(17.0, 17.0, 3.0);
            ring(7.0, 7.0, 3.0);
        }
        Sign::Close => {
            line(&[at(6.0, 6.0), at(18.0, 18.0)]);
            line(&[at(18.0, 6.0), at(6.0, 18.0)]);
        }
        Sign::Alert => {
            ring(12.0, 12.0, 10.0);
            line(&[at(12.0, 7.5), at(12.0, 12.5)]);
            painter.circle_filled(at(12.0, 16.5), 1.3 * scale, colour);
        }
        Sign::Phone => {
            frame(5.0, 2.0, vec2(14.0, 20.0));
            line(&[at(11.5, 18.0), at(12.5, 18.0)]);
        }
        Sign::Screen => {
            frame(2.0, 3.0, vec2(20.0, 14.0));
            line(&[at(8.0, 21.0), at(16.0, 21.0)]);
            line(&[at(12.0, 17.0), at(12.0, 21.0)]);
        }
        Sign::Pointer => {
            let [tip, right, middle, left] =
                [at(4.2, 4.2), at(20.6, 10.9), at(13.4, 13.4), at(10.9, 20.6)];
            for half in [vec![tip, right, middle], vec![tip, middle, left]] {
                painter.add(Shape::convex_polygon(half, colour, stroke));
            }
        }
        Sign::Chevron(open) => {
            let turned = egui::emath::Rot2::from_angle(open * std::f32::consts::FRAC_PI_2);
            let middle = place.center();
            let around = |x: f32, y: f32| middle + turned * vec2(x, y) * scale;
            line(&[around(-3.0, -6.0), around(3.0, 0.0), around(-3.0, 6.0)]);
        }
    }
}

/// A sign in a line of text of that kind.
fn beside_text(ui: &mut egui::Ui, size: f32, kind: Text) -> Rect {
    let height = ui.fonts_mut(|fonts| fonts.row_height(&kind.font()));
    let (place, _) = ui.allocate_exact_size(vec2(size, height), Sense::hover());
    Rect::from_center_size(place.center(), Vec2::splat(size))
}

/// What a thing is, on a tile.
pub fn tile(ui: &mut egui::Ui, sign: Sign, is_on: bool) {
    const SIZE: f32 = 40.0;
    let colours = theme::colours(ui);
    let (place, _) = ui.allocate_exact_size(Vec2::splat(SIZE), Sense::hover());
    let (ground, ink) = if is_on {
        (colours.stage, colours.ink)
    } else {
        (colours.hover, colours.ink_3)
    };
    let painter = ui.painter();
    painter.rect(place, 11.0, ground, edge_of(colours), StrokeKind::Inside);
    let sign_place = Rect::from_center_size(place.center(), Vec2::splat(20.0));
    draw(painter, sign, sign_place, ink);
}

/// The edge that a ground has only where all of them look the same.
fn edge_of(colours: &Colours) -> Stroke {
    if colours.is_contrast {
        Stroke::new(1.0, colours.ink)
    } else {
        Stroke::NONE
    }
}

// ---- Buttons ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    /// For the one thing to do next.
    Primary,
    /// The same where there are several of them.
    Soft,
    /// Only text until the mouse is over it.
    Quiet,
}

pub struct Button<'a> {
    text: &'a str,
    sign: Option<Sign>,
    look: Look,
    least: Vec2,
    is_chosen: bool,
}

impl<'a> Button<'a> {
    pub fn new(text: &'a str) -> Button<'a> {
        Button {
            text,
            sign: None,
            look: Look::Plain,
            least: vec2(0.0, BUTTON),
            is_chosen: false,
        }
    }

    pub fn primary(text: &'a str) -> Button<'a> {
        Button {
            look: Look::Primary,
            ..Button::new(text)
        }
    }

    pub fn soft(text: &'a str) -> Button<'a> {
        Button {
            look: Look::Soft,
            ..Button::new(text)
        }
    }

    pub fn quiet(text: &'a str) -> Button<'a> {
        Button {
            look: Look::Quiet,
            ..Button::new(text)
        }
    }

    /// Only a sign. `name` says what it does, to those who hear the window and under the mouse.
    pub fn sign(sign: Sign, name: &'a str) -> Button<'a> {
        Button {
            sign: Some(sign),
            least: Vec2::splat(BUTTON),
            ..Button::quiet(name)
        }
    }

    pub fn plain(self) -> Button<'a> {
        Button {
            look: Look::Plain,
            ..self
        }
    }

    pub fn wide(self, width: f32) -> Button<'a> {
        let least = vec2(width, self.least.y);
        Button { least, ..self }
    }

    pub fn tall(self, height: f32) -> Button<'a> {
        let least = vec2(self.least.x, height);
        Button { least, ..self }
    }

    /// What it opens is open.
    pub fn chosen(self, is_chosen: bool) -> Button<'a> {
        Button { is_chosen, ..self }
    }
}

impl egui::Widget for Button<'_> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let colours = theme::colours(ui);
        let laid = self.sign.is_none().then(|| {
            let width = ui.available_width() - 2.0 * SIDE;
            lines::laid(ui, self.text, Text::Label.font(), width.max(40.0))
        });
        let size = (laid.as_ref()).map_or(Vec2::ZERO, |laid| laid.size() + vec2(2.0 * SIDE, 10.0));
        let (place, response) = ui.allocate_exact_size(size.max(self.least), Sense::click());
        let is_enabled = ui.is_enabled();
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Button, is_enabled, self.text);
            info.selected = self.is_chosen.then_some(true);
            info
        });
        let over = response.hovered() && is_enabled;
        let over = turn(ui, response.id.with("over"), over, QUICK);
        let is_down = response.is_pointer_button_down_on();
        let (ground, edge, ink) = match self.look {
            _ if self.is_chosen => (colours.accent_soft, colours.accent, colours.ink),
            Look::Primary => (colours.accent, colours.accent, colours.accent_ink),
            Look::Soft if colours.is_contrast => (colours.raised, colours.ink, colours.ink),
            Look::Soft => (colours.accent_soft, colours.accent_soft, colours.accent),
            Look::Plain => (
                colours.raised,
                colours.line_2.lerp_to_gamma(colours.edge, over * 0.6),
                colours.ink,
            ),
            Look::Quiet => (
                Color32::TRANSPARENT,
                edge_of(colours).color,
                colours.ink_2.lerp_to_gamma(colours.ink, over),
            ),
        };
        let place = if is_down { place.shrink(0.5) } else { place };
        let painter = ui.painter();
        let line = Stroke::new(1.0, edge);
        painter.rect(place, CONTROL, ground, line, StrokeKind::Inside);
        let wash = if is_down {
            colours.press
        } else {
            colours.hover.gamma_multiply(over)
        };
        painter.rect_filled(place, CONTROL, wash);
        if let Some(sign) = self.sign {
            let place = Rect::from_center_size(place.center(), Vec2::splat(18.0));
            draw(painter, sign, place, ink);
        }
        if let Some(laid) = laid {
            painter.galley(place.center() - laid.size() / 2.0, laid, ink);
        }
        if !is_enabled {
            return response;
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if self.sign.is_some() {
            response.on_hover_text(self.text)
        } else {
            response
        }
    }
}

/// How wide a `choice` of these names is where there is room.
pub fn choice_width(ui: &egui::Ui, names: &[&str]) -> f32 {
    let texts = names
        .iter()
        .map(|name| theme::width_of(ui, Text::Choice, name));
    let count = names.len() as f32;
    texts.sum::<f32>() + count * AROUND_NAME + 2.0 * TROUGH + GAP * (count - 1.0)
}

/// One of a few, side by side in a trough, with the chosen one lifted out of it. Each is a value, its name and what it
/// means, which is said under the mouse. `of` is what it is about. Returns another one that was chosen.
pub fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    of: &str,
    picks: &[(T, &str, &str)],
    chosen: T,
    fills: bool,
) -> Option<T> {
    const HEIGHT: f32 = 32.0;
    let colours = theme::colours(ui);
    let id = ui.scope_id().with(("choice", of));
    let name = |text| lines::laid(ui, text, Text::Choice.font(), f32::INFINITY);
    let names: Vec<_> = picks.iter().map(|(_, text, _)| name(text)).collect();
    let texts: f32 = names.iter().map(|name| name.size().x).sum();
    let count = picks.len() as f32;
    let around = 2.0 * TROUGH + GAP * (count - 1.0);
    let room = ui.available_width() - around;
    let is_row = texts + count * 12.0 <= room;
    let wanted = texts + count * AROUND_NAME;
    let inner = if fills { room } else { room.min(wanted) };
    let size = if is_row {
        vec2(inner + around, HEIGHT + 2.0 * TROUGH)
    } else {
        // Not even their names fit side by side.
        vec2(
            ui.available_width(),
            count * HEIGHT + (count - 1.0) * GAP + 2.0 * TROUGH,
        )
    };
    let (trough, _) = ui.allocate_exact_size(size, Sense::hover());
    let more = (inner - texts) / count;
    let mut at = trough.min + Vec2::splat(TROUGH);
    let places: Vec<Rect> = (names.iter())
        .map(|name| {
            let width = if is_row {
                name.size().x + more
            } else {
                trough.width() - 2.0 * TROUGH
            };
            let place = Rect::from_min_size(at, vec2(width, HEIGHT));
            at += if is_row {
                vec2(width + GAP, 0.0)
            } else {
                vec2(0.0, HEIGHT + GAP)
            };
            place
        })
        .collect();
    let line = edge_of(colours);
    let painter = ui.painter();
    painter.rect(trough, 11.0, colours.sunken, line, StrokeKind::Inside);
    if let Some(i) = picks.iter().position(|(value, ..)| *value == chosen) {
        let slides = |what: &str, to: f32| {
            (ui.ctx()).animate_value_with_time(id.with(what), to, time(ui, CALM))
        };
        let place = places[i];
        // It slides there, wherever the trough itself is.
        let from = vec2(
            slides("x", place.left() - trough.left()),
            slides("y", place.top() - trough.top()),
        );
        let lifted = Rect::from_min_size(
            trough.min + from,
            vec2(slides("w", place.width()), place.height()),
        );
        let ring = Stroke::new(1.0, colours.edge);
        painter.rect(lifted, 8.0, colours.lifted, ring, StrokeKind::Inside);
    }
    let mut picked = None;
    for (i, ((value, text, means), name)) in picks.iter().zip(names).enumerate() {
        let place = places[i];
        let is_chosen = *value == chosen;
        let response = ui.interact(place, id.with(i), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), is_chosen, text)
        });
        belongs_to(ui, &response, of);
        let over = turn(ui, response.id.with("over"), response.hovered(), QUICK);
        let ink = if is_chosen {
            colours.lifted_ink
        } else {
            let wash = colours.hover.gamma_multiply(over);
            ui.painter().rect_filled(place, 8.0, wash);
            colours.ink_2.lerp_to_gamma(colours.ink, over)
        };
        (ui.painter()).galley(place.center() - name.size() / 2.0, name, ink);
        if response.clicked() && !is_chosen {
            picked = Some(*value);
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if !means.is_empty() {
            response.on_hover_text(*means);
        }
    }
    picked
}

/// Something that is on or off, with what it means below. The whole line can be pressed. Returns whether it was
/// changed.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, text: &str, below: Option<&str>) -> bool {
    const TRACK: Vec2 = vec2(42.0, 24.0);
    const LINES: f32 = 1.0;
    let colours = theme::colours(ui);
    let width = ui.available_width();
    let room = (width - TRACK.x - 16.0).max(40.0);
    let title = lines::laid(ui, text, Text::Label.font(), room);
    let below = below.map(|below| lines::laid(ui, below, Text::Hint.font(), room));
    let more = (below.as_ref()).map_or(0.0, |below| below.size().y + LINES);
    let height = title.size().y + more;
    let size = vec2(width, height.max(BUTTON));
    let (place, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::Switch, ui.is_enabled(), *on, text));
    let painter = ui.painter();
    let at = egui::pos2(place.left(), place.center().y - height / 2.0);
    let next = at + vec2(0.0, title.size().y + LINES);
    painter.galley(at, title, colours.ink);
    if let Some(below) = below {
        painter.galley(next, below, colours.ink_2);
    }
    let middle = egui::pos2(place.right() - TRACK.x / 2.0, place.center().y);
    let track = Rect::from_center_size(middle, TRACK);
    let is_on = turn(ui, response.id.with("on"), *on, CALM);
    let ground = colours.edge.lerp_to_gamma(colours.accent, is_on);
    let knob = Color32::WHITE.lerp_to_gamma(colours.accent_ink, is_on);
    let (ground, knob, line) = if colours.is_contrast && !*on {
        (colours.ground, colours.ink, Stroke::new(1.0, colours.ink))
    } else {
        (ground, knob, Stroke::NONE)
    };
    painter.rect(track, 12.0, ground, line, StrokeKind::Inside);
    painter.circle_filled(middle + vec2(is_on * 18.0 - 9.0, 0.0), 9.0, knob);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.changed()
}

/// Something to type in, of one line. `hint` says what while it is empty.
pub fn field(ui: &mut egui::Ui, text: &mut String, hint: &str, most: usize) -> Response {
    let colours = theme::colours(ui);
    let id = ui.scope_id().with(("field", hint));
    let line = if ui.memory(|memory| memory.has_focus(id)) {
        Stroke::new(1.5, colours.accent)
    } else {
        Stroke::new(1.0, colours.edge)
    };
    let frame = egui::Frame::new()
        .fill(colours.raised)
        .stroke(line)
        .corner_radius(CONTROL)
        .inner_margin(Margin::symmetric(12, 0));
    let field = egui::TextEdit::singleline(text)
        .id(id)
        .hint_text(hint)
        .char_limit(most)
        .frame(frame)
        .align(egui::Align2::LEFT_CENTER)
        .min_size(vec2(0.0, theme::FIELD))
        .desired_width(f32::INFINITY);
    ui.add(field)
}

/// A line that opens to show more. `below` is what there is to say while it is closed.
pub fn fold(
    ui: &mut egui::Ui,
    name: &str,
    of: &str,
    below: Option<&str>,
    add: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.scope_id().with(("fold", name));
    let mut is_open = ui.data(|data| data.get_temp(id)).unwrap_or(false);
    let colours = theme::colours(ui);
    let width = ui.available_width();
    let room = (width - 24.0).max(40.0);
    let title = lines::laid(ui, name, Text::Label.font(), room);
    let below = below.filter(|_| !is_open);
    let below = below.map(|below| lines::laid(ui, below, Text::Hint.font(), room));
    let height = title.size().y + below.as_ref().map_or(0.0, |below| below.size().y);
    let (place, _) = ui.allocate_exact_size(vec2(width, height.max(BUTTON)), Sense::hover());
    let response = ui.interact(place, id, Sense::click());
    if response.clicked() {
        is_open = !is_open;
        ui.data_mut(|data| data.insert_temp(id, is_open));
        ui.ctx().request_repaint();
    }
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), name));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_expanded(is_open);
        if !of.is_empty() {
            node.set_description(of);
        }
    });
    let over = turn(ui, id.with("over"), response.hovered(), QUICK);
    let open = turn(ui, id.with("open"), is_open, CALM);
    let ink = colours.ink_2.lerp_to_gamma(colours.ink, over);
    let painter = ui.painter();
    let at = egui::pos2(place.left() + 24.0, place.center().y - height / 2.0);
    let middle = egui::pos2(place.left() + 8.0, at.y + title.size().y / 2.0);
    let sign = Rect::from_center_size(middle, Vec2::splat(16.0));
    draw(painter, Sign::Chevron(open), sign, ink);
    let next = at + vec2(0.0, title.size().y);
    painter.galley(at, title, colours.ink);
    if let Some(below) = below {
        painter.galley(next, below, colours.ink_2);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if is_open {
        add(ui);
    }
}

// ---- What is said about something ----

/// How something stands. Its colour never says so alone: there is a sign, or a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    /// On right now.
    Live,
    /// It takes a moment.
    Busy,
    /// Something is for the user to do.
    Warns,
    /// It went wrong.
    Danger,
}

impl Tone {
    /// How much room its sign takes up in a note, with the space after it.
    fn sign_width(self) -> f32 {
        match self {
            Tone::Quiet => 0.0,
            Tone::Live => 22.0,
            Tone::Busy => 26.0,
            Tone::Warns | Tone::Danger => 30.0,
        }
    }

    fn colour(self, colours: &Colours) -> Color32 {
        match self {
            Tone::Quiet | Tone::Busy => colours.ink_2,
            Tone::Live => colours.good,
            Tone::Warns => colours.warn,
            Tone::Danger => colours.danger,
        }
    }
}

fn dot(ui: &mut egui::Ui, kind: Text) {
    let place = beside_text(ui, 10.0, kind);
    let colours = theme::colours(ui);
    ui.painter()
        .circle_filled(place.center(), 4.5, colours.good);
}

/// Turns while something takes a moment.
fn spinner(ui: &mut egui::Ui, kind: Text) {
    let place = beside_text(ui, 14.0, kind);
    let turned = if time(ui, 1.0) > 0.0 {
        ui.ctx().request_repaint();
        ui.input(|input| (input.time / 0.9).fract()) as f32
    } else {
        0.0
    };
    let point = |i: i32| {
        let angle = (turned + i as f32 / 32.0) * std::f32::consts::TAU;
        place.center() + egui::Vec2::angled(angle) * 6.0
    };
    let line = Stroke::new(2.0, theme::colours(ui).ink_2);
    (ui.painter()).line((0..=24).map(point).collect(), line);
}

/// How a thing stands, in a line or more, with what is measured beside it. `means` says under the mouse what that is.
pub fn status(ui: &mut egui::Ui, tone: Tone, text: &str, figures: &[String], means: &str) {
    let colours = theme::colours(ui);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        match tone {
            Tone::Quiet => {}
            Tone::Live => dot(ui, Text::Hint),
            Tone::Busy => spinner(ui, Text::Hint),
            Tone::Warns | Tone::Danger => {
                let place = beside_text(ui, 15.0, Text::Hint);
                draw(ui.painter(), Sign::Alert, place, tone.colour(colours));
            }
        }
        let ink = match tone {
            Tone::Live => colours.good,
            Tone::Warns => colours.ink,
            tone => tone.colour(colours),
        };
        let room = ui.available_width();
        column(ui, room, |ui| {
            if figures.is_empty() {
                theme::coloured(ui, Text::Hint, ink, text);
                return;
            }
            // The line is as high as its text, not as a button.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                theme::coloured(ui, Text::Hint, ink, text);
                for figure in figures {
                    theme::text(ui, Text::Hint, figure).on_hover_text(means);
                }
            });
        });
    });
}

/// A word or two beside a name.
pub fn badge(ui: &mut egui::Ui, text: &str) {
    let colours = theme::colours(ui);
    let laid = lines::laid(ui, text, Text::Small.font(), f32::INFINITY);
    let size = laid.size() + vec2(16.0, 3.0);
    let (place, response) = ui.allocate_exact_size(size, Sense::hover());
    let round = size.y / 2.0;
    let painter = ui.painter();
    painter.rect(
        place,
        round,
        colours.hover,
        edge_of(colours),
        StrokeKind::Inside,
    );
    painter.galley(place.center() - laid.size() / 2.0, laid, colours.ink_2);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
}

/// Something the page has to say before all else, on a ground of its tone. `close` is what its X is called, if it has
/// one. Returns whether that was pressed.
pub fn note(
    ui: &mut egui::Ui,
    tone: Tone,
    close: Option<&str>,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let side = if close.is_some() { BUTTON - 4.0 } else { 0.0 };
    let place = on_note(ui, tone, 0.0, |ui| {
        column(ui, ui.available_width() - side, add);
    });
    let Some(name) = close else { return false };
    let corner = place.right_top() + vec2(-BUTTON - 5.0, 5.0);
    let corner = Rect::from_min_size(corner, Vec2::splat(BUTTON));
    let mut corner = ui.new_child(UiBuilder::new().max_rect(corner));
    corner.add(Button::sign(Sign::Close, name)).clicked()
}

/// A note with the one thing to do about it on its right. `percent` is how much has arrived of what it is about.
pub fn offer(
    ui: &mut egui::Ui,
    tone: Tone,
    text: &str,
    percent: Option<u8>,
    button: Button,
) -> Response {
    const LEAST: f32 = 190.0;
    let width = theme::width_of(ui, Text::Label, button.text) + 2.0 * SIDE;
    let width = width.max(button.least.x);
    let room = ui.available_width() - 2.0 * PAD - tone.sign_width() - width - 12.0;
    let high = lines::laid(ui, text, Text::Body.font(), room).size().y;
    // One line is in line with the button.
    let is_line = room >= LEAST && percent.is_none();
    let above = if is_line {
        ((BUTTON - high) / 2.0).max(0.0)
    } else {
        0.0
    };
    let mut shown = None;
    on_note(ui, tone, above, |ui| {
        let says = |ui: &mut egui::Ui| {
            ui.add_space(above);
            theme::text(ui, Text::Body, text);
            if let Some(percent) = percent {
                progress(ui, percent);
            }
        };
        shown = Some(beside(ui, (width, LEAST), says, |ui| ui.add(button)));
    });
    shown.expect("it was just added")
}

/// What is on the ground of a note, beside the sign of its tone, which is `above` lower than the top. Returns where
/// all of it is.
fn on_note(ui: &mut egui::Ui, tone: Tone, above: f32, add: impl FnOnce(&mut egui::Ui)) -> Rect {
    let colours = theme::colours(ui);
    let ground = match tone {
        Tone::Quiet | Tone::Busy => colours.accent_soft,
        Tone::Live => colours.good_soft,
        Tone::Warns => colours.warn_soft,
        Tone::Danger => colours.danger_soft,
    };
    let frame = egui::Frame::new()
        .fill(ground)
        .stroke(edge_of(colours))
        .corner_radius(CARD)
        .inner_margin(Margin::symmetric(PAD as i8, 12));
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            column(ui, tone.sign_width(), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(above);
                match tone {
                    Tone::Quiet => {}
                    Tone::Live => dot(ui, Text::Body),
                    Tone::Busy => spinner(ui, Text::Body),
                    Tone::Warns | Tone::Danger => {
                        let place = beside_text(ui, 18.0, Text::Body);
                        draw(ui.painter(), Sign::Alert, place, tone.colour(colours));
                    }
                }
            });
            column(ui, ui.available_width(), |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                add(ui);
            });
        });
    });
    shown.response.rect
}

/// How much of something has arrived.
pub fn progress(ui: &mut egui::Ui, percent: u8) {
    let colours = theme::colours(ui);
    let width = ui.available_width().min(360.0);
    let (place, response) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let part = f32::from(percent.min(100)) / 100.0;
    let full = place.with_max_x(place.left() + (width * part).max(6.0));
    let painter = ui.painter();
    let line = edge_of(colours);
    painter.rect(place, 3.0, colours.line_2, line, StrokeKind::Inside);
    painter.rect_filled(full, 3.0, colours.accent);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(Role::ProgressIndicator);
        node.set_numeric_value(f64::from(percent));
    });
}

/// What to do, one after the other: each step, and how.
pub fn steps(ui: &mut egui::Ui, steps: &[(Words, Words)]) {
    const DISC: f32 = 26.0;
    let colours = theme::colours(ui);
    for (i, (what, how)) in steps.iter().enumerate() {
        if i > 0 {
            ui.add_space(8.0);
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let (place, _) = ui.allocate_exact_size(Vec2::splat(DISC), Sense::hover());
            let number = lines::laid(ui, &(i + 1).to_string(), Text::Choice.font(), DISC);
            let painter = ui.painter();
            painter.circle(place.center(), DISC / 2.0, colours.hover, edge_of(colours));
            painter.galley(place.center() - number.size() / 2.0, number, colours.ink);
            column(ui, ui.available_width(), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add_space(1.0);
                theme::text(ui, Text::Name, what.get());
                theme::text(ui, Text::Hint, how.get());
            });
        });
    }
}

// ---- Pictures ----

/// How a device stands: the moai is whole while the device shows the screen, faint when it can start, and rises halfway
/// while something is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stone {
    Whole,
    Half,
    Outline,
}

/// The moai of a device, on ground that has the colour of this program while the device shows something.
pub fn stand(ui: &egui::Ui, place: Rect, round: CornerRadius, stone: Stone) -> Shape {
    /// Where the picture has the statue itself, without the free space around it.
    const FIGURE: Rect = Rect {
        min: egui::pos2(0.03, 0.06),
        max: egui::pos2(0.95, 0.98),
    };
    let colours = theme::colours(ui);
    let ground = match stone {
        Stone::Whole => colours.stage,
        _ => colours.hover,
    };
    let ground =
        egui::epaint::RectShape::new(place, round, ground, edge_of(colours), StrokeKind::Inside);
    let mut shapes = vec![ground.into()];
    if let Some(moai) = picture(ui.ctx(), "moai", MOAI) {
        let side = (place.width() - 14.0).min(place.height() - 8.0).min(104.0);
        let at = egui::pos2(place.center().x - side / 2.0, place.bottom() - side);
        let all = Rect::from_min_size(at, Vec2::splat(side));
        let mut draw = |from: f32, to: f32, strength: f32| {
            let part = |rect: Rect| {
                let y = |part: f32| rect.top() + rect.height() * part;
                Rect::from_x_y_ranges(rect.x_range(), y(from)..=y(to))
            };
            let tint = Color32::WHITE.gamma_multiply(strength);
            shapes.push(Shape::image(moai.id(), part(all), part(FIGURE), tint));
        };
        match stone {
            Stone::Whole => draw(0.0, 1.0, 1.0),
            Stone::Outline => draw(0.0, 1.0, 0.5),
            Stone::Half => {
                draw(0.0, 0.5, 0.35);
                draw(0.5, 1.0, 1.0);
            }
        }
    }
    Shape::Vec(shapes)
}

/// The logo of this program.
pub fn mark(ui: &mut egui::Ui, size: f32) {
    let (place, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    // The file has some space around it.
    let part = Rect::from_min_max(egui::pos2(0.0625, 0.0625), egui::pos2(0.9375, 0.9375));
    if let Some(mark) = picture(ui.ctx(), "mark", MARK) {
        ui.painter().image(mark.id(), place, part, Color32::WHITE);
    }
}

/// A picture on the graphics card, put there once.
fn picture(ctx: &egui::Context, name: &str, file: &[u8]) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(("picture", name));
    if let Some(known) = ctx.data(|data| data.get_temp(id)) {
        return Some(known);
    }
    let icon = eframe::icon_data::from_png_bytes(file).ok()?;
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    let made = ctx.load_texture(name, image, options);
    ctx.data_mut(|data| data.insert_temp(id, made.clone()));
    Some(made)
}

// ---- The keyboard ----

/// A ring around what the keyboard is on. To be called at the end of what scrolls, which then also shows it.
pub fn show_focus(ui: &egui::Ui) {
    let focused = ui.memory(|memory| memory.focused());
    let Some(response) = focused.and_then(|id| ui.ctx().read_response(id)) else {
        return;
    };
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let all = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("focus"));
    let line = Stroke::new(2.0, theme::colours(ui).accent);
    let place = response.rect.expand(3.0);
    let round = CornerRadius::same(12);
    (ui.ctx().layer_painter(all)).rect_stroke(place, round, line, StrokeKind::Middle);
}
