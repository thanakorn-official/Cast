//! The look that all NOAH programs share. The colours are those of `packages/ui/tokens.css` in the
//! NOAH repository; change them there first.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, vec2};
use eframe::egui::{Button, CornerRadius, Margin, Sense, TextStyle, Theme, Visuals};

const ANUPHAN: &[u8] = include_bytes!("../assets/Anuphan.ttf");
/// The moai of this program, without a background.
const ICON: &[u8] = include_bytes!("../assets/icon.png");
const STRONG: &str = "strong";
/// The height of a button.
pub const BUTTON: f32 = 36.0;
const ROUND: CornerRadius = CornerRadius::same(9);

pub struct Colours {
    pub sky: Color32,
    pub field: Color32,
    hover: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub ink_2: Color32,
    pub stone_dark: Color32,
    pub accent: Color32,
    accent_ink: Color32,
    danger: Color32,
    danger_soft: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

const LIGHT: Colours = Colours {
    sky: hex(0xeceaec),
    field: hex(0xffffff),
    hover: hex(0xe2dfe3),
    line: hex(0xd5d1d6),
    ink: hex(0x252327),
    ink_2: hex(0x5d5960),
    stone_dark: hex(0x938c94),
    accent: hex(0x2b57d6),
    accent_ink: hex(0xffffff),
    danger: hex(0xa92a20),
    danger_soft: hex(0xf8e4e2),
};

const DARK: Colours = Colours {
    sky: hex(0x28262a),
    field: hex(0x3a373d),
    hover: hex(0x434047),
    line: hex(0x454148),
    ink: hex(0xf0eef0),
    ink_2: hex(0xb9b4bb),
    stone_dark: hex(0x79727a),
    accent: hex(0x9db3ff),
    accent_ink: hex(0x17171c),
    danger: hex(0xff9c93),
    danger_soft: hex(0x4a2b2b),
};

pub fn colours(ui: &egui::Ui) -> &'static Colours {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    for (name, weight) in [("regular", 400.0), (STRONG, 600.0)] {
        let mut font = FontData::from_static(ANUPHAN);
        font.tweak.coords.push(b"wght", weight);
        fonts.font_data.insert(name.into(), Arc::new(font));
    }
    for (family, name) in [
        (FontFamily::Proportional, "regular"),
        (FontFamily::Monospace, "regular"),
        (FontFamily::Name(STRONG.into()), STRONG),
    ] {
        fonts.families.insert(family, vec![name.into()]);
    }
    ctx.set_fonts(fonts);
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.set_visuals_of(theme, visuals(theme.default_visuals(), colours));
    }
    ctx.all_styles_mut(|style| {
        for (kind, font) in &mut style.text_styles {
            if matches!(kind, TextStyle::Body | TextStyle::Button) {
                font.size = 15.0;
            }
        }
        style.spacing.button_padding = vec2(13.0, 5.0);
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.interact_size.y = BUTTON;
    });
}

fn visuals(mut visuals: Visuals, colours: &Colours) -> Visuals {
    let line = Stroke::new(1.0, colours.line);
    for (widget, fill) in [
        (&mut visuals.widgets.noninteractive, colours.sky),
        (&mut visuals.widgets.inactive, colours.field),
        (&mut visuals.widgets.hovered, colours.hover),
        (&mut visuals.widgets.active, colours.hover),
        (&mut visuals.widgets.open, colours.hover),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = line;
        widget.fg_stroke = Stroke::new(1.0, colours.ink);
        widget.corner_radius = ROUND;
        widget.expansion = 0.0;
    }
    // What is chosen is ink, not blue: blue is for the one thing to do next.
    visuals.selection.bg_fill = colours.ink;
    visuals.selection.stroke = Stroke::new(1.0, colours.sky);
    visuals.panel_fill = colours.sky;
    visuals.window_fill = colours.sky;
    visuals.warn_fg_color = colours.danger;
    visuals.error_fg_color = colours.danger;
    visuals.disabled_alpha = 0.6;
    visuals
}

pub fn strong_family() -> FontFamily {
    FontFamily::Name(STRONG.into())
}

pub fn strong(text: &str) -> RichText {
    RichText::new(text).family(strong_family())
}

/// One of a few pages, of which one is open.
pub fn tab(ui: &mut egui::Ui, is_open: bool, text: &str) -> bool {
    let button = Button::new(text).selected(is_open);
    ui.add(button).clicked() && !is_open
}

/// As high as the buttons beside it.
pub fn field(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let colours = colours(ui);
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, colours.stone_dark);
        ui.visuals_mut().selection.stroke = Stroke::new(2.0, colours.accent);
        ui.visuals_mut().selection.bg_fill = colours.accent.gamma_multiply(0.35);
        ui.visuals_mut().extreme_bg_color = colours.field;
        ui.add(
            edit.margin(Margin::symmetric(11, 0))
                .min_size(vec2(0.0, BUTTON))
                .align(egui::Align2::LEFT_CENTER),
        )
    })
    .inner
}

/// An X that takes something away. `name` says what.
pub fn close(ui: &mut egui::Ui, place: egui::Rect, name: &str) -> egui::Response {
    let id = ui.scope_id().with(("close", name));
    let response = ui.interact(place, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let colours = colours(ui);
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(place, ROUND, colours.hover);
    }
    let (middle, half) = (place.center(), 5.0);
    let line = Stroke::new(1.8, colours.ink);
    painter.line_segment([middle - vec2(half, half), middle + vec2(half, half)], line);
    painter.line_segment(
        [middle - vec2(half, -half), middle + vec2(half, -half)],
        line,
    );
    response.on_hover_text(name)
}

/// The button for the one thing to do next.
pub fn primary(ui: &egui::Ui, text: &str) -> Button<'static> {
    let colours = colours(ui);
    Button::new(RichText::new(text).color(colours.accent_ink))
        .fill(colours.accent)
        .stroke(Stroke::new(1.0, colours.accent))
}

/// A setting that is on or off, whose box can be told from the background. Returns whether it
/// was changed.
pub fn check(ui: &mut egui::Ui, on: &mut bool, text: &str) -> bool {
    let colours = colours(ui);
    let changed = ui.scope(|ui| {
        ui.spacing_mut().icon_width = 20.0;
        ui.spacing_mut().icon_width_inner = 12.0;
        let widgets = &mut ui.visuals_mut().widgets;
        for widget in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            widget.bg_stroke = Stroke::new(1.5, colours.stone_dark);
            widget.fg_stroke = Stroke::new(2.0, colours.ink);
            widget.corner_radius = CornerRadius::same(5);
        }
        ui.checkbox(on, RichText::new(text).color(colours.ink))
            .changed()
    });
    changed.inner
}

/// What went wrong and what to do about it.
pub fn problem(ui: &mut egui::Ui, text: &str) {
    let colours = colours(ui);
    egui::Frame::new()
        .fill(colours.danger_soft)
        .corner_radius(ROUND)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).color(colours.danger)).wrap());
        });
}

/// How a device stands: the moai is whole while the device shows the screen, faint when it can start,
/// and rises halfway while something is missing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stone {
    Whole,
    Half,
    Outline,
}

pub fn stone(ui: &mut egui::Ui, stone: Stone) {
    let (place, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
    let Some(moai) = texture(ui.ctx()) else {
        return;
    };
    let painter = ui.painter();
    let draw = |clip, strength| {
        let all = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let tint = Color32::WHITE.gamma_multiply(strength);
        painter
            .with_clip_rect(clip)
            .image(moai.id(), place, all, tint);
    };
    match stone {
        Stone::Whole => draw(place, 1.0),
        Stone::Outline => draw(place, 0.35),
        Stone::Half => {
            draw(place.with_max_y(place.center().y), 0.35);
            draw(place.with_min_y(place.center().y), 1.0);
        }
    }
}

pub fn icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(ICON).ok()
}

/// The moai on the graphics card, put there once.
fn texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique("moai");
    if let Some(known) = ctx.data(|data| data.get_temp(id)) {
        return Some(known);
    }
    let icon = icon()?;
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    let made = ctx.load_texture("moai", image, options);
    ctx.data_mut(|data| data.insert_temp(id, made.clone()));
    Some(made)
}
