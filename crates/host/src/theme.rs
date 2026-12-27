//! The look that all NOAH programs share. The colours are those of `packages/ui/tokens.css` in the
//! NOAH repository; change them there first.

use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, vec2};
use eframe::egui::{Button, CornerRadius, Margin, Sense, TextStyle, Theme, Visuals};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::*;

const ANUPHAN: &[u8] = include_bytes!("../assets/Anuphan.ttf");
/// The logo of this program.
const ICON: &[u8] = include_bytes!("../assets/icon.png");
/// Its moai, which stands for a device.
const MOAI: &[u8] = include_bytes!("../assets/moai.png");
const STRONG: &str = "strong";
/// The height of a button.
pub const BUTTON: f32 = 36.0;
const ROUND: CornerRadius = CornerRadius::same(9);

#[derive(Clone, Copy, PartialEq)]
pub struct Colours {
    pub sky: Color32,
    pub field: Color32,
    hover: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub ink_2: Color32,
    pub stone_dark: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    danger: Color32,
    danger_soft: Color32,
    /// Something is on right now.
    pub live: Color32,
    /// What is chosen is ink, not blue: blue is for the one thing to do next.
    chosen: Color32,
    chosen_ink: Color32,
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
    live: hex(0x28804f),
    chosen: hex(0x252327),
    chosen_ink: hex(0xeceaec),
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
    live: hex(0x4cc583),
    chosen: hex(0xf0eef0),
    chosen_ink: hex(0x28262a),
};

/// Those of the contrast theme that the user has chosen in Windows, while there is one.
static CONTRAST: Mutex<Option<&'static Colours>> = Mutex::new(None);

fn contrast() -> Option<&'static Colours> {
    *CONTRAST.lock().unwrap_or_else(PoisonError::into_inner)
}

fn from_windows() -> Option<Colours> {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let to = Some((&raw mut contrast).cast());
    let how = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, to, how) }.ok()?;
    let is_on = contrast.dwFlags.contains(HCF_HIGHCONTRASTON);
    is_on.then(|| contrast_colours(|which| COLORREF(unsafe { GetSysColor(which) })))
}

/// The few colours of a contrast theme, each used for what Windows means it for.
fn contrast_colours(colour: impl Fn(SYS_COLOR_INDEX) -> COLORREF) -> Colours {
    let of = |which| {
        // Blue is in the high byte.
        let [r, g, b, _] = colour(which).0.to_le_bytes();
        Color32::from_rgb(r, g, b)
    };
    let (ground, ink) = (of(COLOR_WINDOW), of(COLOR_WINDOWTEXT));
    let (chosen, chosen_ink) = (of(COLOR_HIGHLIGHT), of(COLOR_HIGHLIGHTTEXT));
    Colours {
        sky: ground,
        field: ground,
        hover: ground,
        line: ink,
        ink,
        ink_2: ink,
        stone_dark: ink,
        accent: chosen,
        accent_ink: chosen_ink,
        danger: ink,
        danger_soft: ground,
        live: chosen,
        chosen,
        chosen_ink,
    }
}

/// Takes over the contrast theme of Windows, or puts the usual colours back.
pub fn follow_contrast(ctx: &egui::Context) {
    let (now, before) = (from_windows(), contrast());
    if now.as_ref() == before {
        return;
    }
    // Once for each time that the user changes the theme.
    let now = now.map(|colours| &*Box::leak(Box::new(colours)));
    *CONTRAST.lock().unwrap_or_else(PoisonError::into_inner) = now;
    paint_with(ctx);
}

fn paint_with(ctx: &egui::Context) {
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        let colours = contrast().unwrap_or(colours);
        ctx.set_visuals_of(theme, visuals(theme.default_visuals(), colours));
    }
}

pub fn colours(ui: &egui::Ui) -> &'static Colours {
    if let Some(colours) = contrast() {
        colours
    } else if ui.visuals().dark_mode {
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
    paint_with(ctx);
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
    visuals.selection.bg_fill = colours.chosen;
    visuals.selection.stroke = Stroke::new(1.0, colours.chosen_ink);
    visuals.panel_fill = colours.sky;
    visuals.text_edit_bg_color = Some(colours.field);
    visuals.weak_text_color = Some(colours.ink_2);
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

/// The title of a page.
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(strong(text).size(18.0)));
}

/// Quieter than the rest.
pub fn hint(ui: &mut egui::Ui, text: &str) {
    let text = RichText::new(text).color(colours(ui).ink_2);
    ui.add(egui::Label::new(text).wrap());
}

/// A setting that is on or off, with what it means below. The whole line can be pressed. Returns whether
/// it was changed.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, text: &str, below: Option<&str>) -> bool {
    const TRACK: egui::Vec2 = vec2(42.0, 24.0);
    let colours = colours(ui);
    let width = ui.available_width();
    let font = |size| egui::FontId::proportional(size);
    let room = width - TRACK.x - 16.0;
    let title = (ui.painter()).layout(text.into(), font(15.0), colours.ink, room);
    let below = below.map(|below| {
        ui.painter()
            .layout(below.into(), font(14.0), colours.ink_2, room)
    });
    let height = title.size().y + below.as_ref().map_or(0.0, |below| below.size().y + 2.0);
    let size = vec2(width, (height + 14.0).max(BUTTON));
    let (place, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *on, text));
    let painter = ui.painter();
    let mut at = egui::pos2(place.left(), place.center().y - height / 2.0);
    let next = title.size().y + 2.0;
    painter.galley(at, title, colours.ink);
    at.y += next;
    if let Some(below) = below {
        painter.galley(at, below, colours.ink_2);
    }
    let middle = egui::pos2(place.right() - TRACK.x / 2.0, place.center().y);
    let track = egui::Rect::from_center_size(middle, TRACK);
    let (fill, knob, side) = if *on {
        (colours.accent, colours.accent_ink, 1.0)
    } else {
        (colours.stone_dark, colours.field, -1.0)
    };
    painter.rect_filled(track, CornerRadius::same(12), fill);
    painter.circle_filled(middle + vec2(side * 9.0, 0.0), 9.0, knob);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.changed()
}

/// A frame around what the keyboard is on. To be called at the end of what scrolls, which then also shows it.
pub fn show_focus(ui: &egui::Ui) {
    let focused = ui.memory(|memory| memory.focused());
    let Some(response) = focused.and_then(|id| ui.ctx().read_response(id)) else {
        return;
    };
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let all = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("focus"));
    let line = Stroke::new(2.0, colours(ui).ink);
    let place = response.rect.expand(3.0);
    let round = CornerRadius::same(11);
    (ui.ctx().layer_painter(all)).rect_stroke(place, round, line, egui::StrokeKind::Middle);
}

/// A dot for something that is on now.
pub fn live_dot(ui: &mut egui::Ui) {
    let height = ui.text_style_height(&TextStyle::Body);
    let (place, _) = ui.allocate_exact_size(vec2(9.0, height), Sense::hover());
    (ui.painter()).circle_filled(place.center(), 4.5, colours(ui).live);
}

/// What went wrong and what to do about it.
pub fn problem(ui: &mut egui::Ui, text: &str) {
    let colours = colours(ui);
    egui::Frame::new()
        .fill(colours.danger_soft)
        .stroke(Stroke::new(1.0, colours.danger))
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
    let icon = eframe::icon_data::from_png_bytes(MOAI).ok()?;
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    let made = ctx.load_texture("moai", image, options);
    ctx.data_mut(|data| data.insert_temp(id, made.clone()));
    Some(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 2.2: how far apart two colours are, from 1 to 21.
    fn between(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn everything_can_be_read_in_light_and_dark() {
        for c in [&LIGHT, &DARK] {
            for (text, ground) in [
                (c.ink, c.sky),
                (c.ink, c.field),
                (c.ink, c.hover),
                (c.ink_2, c.sky),
                (c.accent_ink, c.accent),
                (c.chosen_ink, c.chosen),
                (c.danger, c.danger_soft),
            ] {
                assert!(between(text, ground) >= 4.5, "{text:?} on {ground:?}");
            }
            for part in [c.live, c.accent, c.stone_dark] {
                assert!(between(part, c.sky) >= 2.6, "{part:?}");
            }
        }
    }

    #[test]
    fn a_contrast_theme_is_used_as_windows_means_it() {
        // Blue, green, red.
        let theme = |which| match which {
            COLOR_WINDOW => COLORREF(0x00_00_00),
            COLOR_HIGHLIGHT => COLORREF(0xff_eb_1a),
            COLOR_HIGHLIGHTTEXT => COLORREF(0x00_00_00),
            _ => COLORREF(0xff_ff_ff),
        };
        let c = contrast_colours(theme);
        assert_eq!(c.accent, hex(0x1aebff));
        assert_eq!((c.sky, c.ink), (Color32::BLACK, Color32::WHITE));
        assert!(between(c.accent, c.sky) > 7.0 && between(c.line, c.sky) > 7.0);
    }
}
