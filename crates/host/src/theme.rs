//! The look that all NOAH programs share: its colours, its letters and its measures. They are those of
//! `packages/ui/tokens.css` in the NOAH repository; change them there first. What is made of them is in `parts.rs`.

use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, vec2};
use eframe::egui::{CornerRadius, Role, Sense, TextStyle, Theme, Visuals, WidgetInfo};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

use crate::lines;

const ANUPHAN: &[u8] = include_bytes!("../assets/Anuphan.ttf");
/// The logo of this program.
const ICON: &[u8] = include_bytes!("../assets/icon.png");

/// How high a button is, and what is typed in.
pub const BUTTON: f32 = 36.0;
pub const FIELD: f32 = 40.0;
/// The larger the thing, the rounder.
pub const CONTROL: CornerRadius = CornerRadius::same(9);
pub const CARD: CornerRadius = CornerRadius::same(14);
pub const SHEET: CornerRadius = CornerRadius::same(18);
/// How long it takes to answer the mouse, and to show that something has changed.
pub const QUICK: f32 = 0.11;
pub const CALM: f32 = 0.2;

#[derive(Clone, Copy, PartialEq)]
pub struct Colours {
    /// Grounds, from the lowest up. The window is `ground`, a page lies on `surface`, what can be picked up is `raised`.
    pub sunken: Color32,
    pub ground: Color32,
    pub surface: Color32,
    pub raised: Color32,
    /// Washes over whatever is below, under the mouse and while it is pressed.
    pub hover: Color32,
    pub press: Color32,
    /// Lines: between things, around a button, around what is typed in or chosen.
    pub line: Color32,
    pub line_2: Color32,
    pub edge: Color32,
    pub ink: Color32,
    pub ink_2: Color32,
    pub ink_3: Color32,
    /// The one thing to do next.
    pub accent: Color32,
    pub accent_ink: Color32,
    pub accent_soft: Color32,
    pub good: Color32,
    pub good_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    /// The ground of a moai whose device shows something: the colour of this program.
    pub stage: Color32,
    /// What is chosen out of a few, lifted out of its trough.
    pub lifted: Color32,
    pub lifted_ink: Color32,
    /// The colours are those of a contrast theme, where every ground is the same: what is only a wash gets an edge.
    pub is_contrast: bool,
}

const fn hex(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

const fn wash(rgb: u32, percent: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgba_unmultiplied_const(r, g, b, (percent * 255 / 100) as u8)
}

const LIGHT: Colours = Colours {
    sunken: hex(0xe6e3e7),
    ground: hex(0xeeecef),
    surface: hex(0xfaf9fa),
    raised: hex(0xffffff),
    hover: wash(0x1d1a1f, 6),
    press: wash(0x1d1a1f, 11),
    line: hex(0xdfdbe1),
    line_2: hex(0xcfcad2),
    edge: hex(0x857d89),
    ink: hex(0x1d1a1f),
    ink_2: hex(0x504a54),
    ink_3: hex(0x69626d),
    accent: hex(0x1c5bd0),
    accent_ink: hex(0xffffff),
    accent_soft: hex(0xe3ecfd),
    good: hex(0x17703f),
    good_soft: hex(0xdff2e6),
    warn: hex(0x875000),
    warn_soft: hex(0xfcefd9),
    danger: hex(0xad271b),
    danger_soft: hex(0xfbe7e4),
    stage: hex(0xdaeff2),
    lifted: hex(0xffffff),
    lifted_ink: hex(0x1d1a1f),
    is_contrast: false,
};

const DARK: Colours = Colours {
    sunken: hex(0x100e12),
    ground: hex(0x141216),
    surface: hex(0x1b191d),
    raised: hex(0x262329),
    hover: wash(0xf3f0f4, 8),
    press: wash(0xf3f0f4, 14),
    line: hex(0x353138),
    line_2: hex(0x4a454f),
    edge: hex(0x7f7785),
    ink: hex(0xf3f0f4),
    ink_2: hex(0xc1bac5),
    ink_3: hex(0x9b93a0),
    accent: hex(0x8fb5ff),
    accent_ink: hex(0x0e1a33),
    accent_soft: hex(0x1d2a45),
    good: hex(0x74d49e),
    good_soft: hex(0x17301f),
    warn: hex(0xf0b661),
    warn_soft: hex(0x35280f),
    danger: hex(0xff9d92),
    danger_soft: hex(0x42201d),
    stage: hex(0x2f4149),
    lifted: hex(0x262329),
    lifted_ink: hex(0xf3f0f4),
    is_contrast: false,
};

// ---- What Windows says ----

/// The colours of the contrast theme that the user has chosen in Windows, while there is one.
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
        sunken: ground,
        ground,
        surface: ground,
        raised: ground,
        hover: Color32::TRANSPARENT,
        press: Color32::TRANSPARENT,
        line: ink,
        line_2: ink,
        edge: ink,
        ink,
        ink_2: ink,
        ink_3: ink,
        accent: chosen,
        accent_ink: chosen_ink,
        accent_soft: ground,
        good: ink,
        good_soft: ground,
        warn: ink,
        warn_soft: ground,
        danger: ink,
        danger_soft: ground,
        stage: ground,
        lifted: chosen,
        lifted_ink: chosen_ink,
        is_contrast: true,
    }
}

/// Whether Windows shows movements. Some people get sick of them.
fn moves() -> bool {
    let mut moves = BOOL(1);
    let to = Some((&raw mut moves).cast());
    let how = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, to, how) };
    moves.as_bool()
}

/// Takes over the contrast theme of Windows, or puts the usual colours back, and moves only if Windows does.
pub fn follow_windows(ctx: &egui::Context) {
    let time = if moves() { CALM } else { 0.0 };
    if ctx.global_style().animation_time != time {
        ctx.all_styles_mut(|style| style.animation_time = time);
    }
    let (now, before) = (from_windows(), contrast());
    if now.as_ref() == before {
        return;
    }
    // Once for each time that the user changes the theme.
    let now = now.map(|colours| &*Box::leak(Box::new(colours)));
    *CONTRAST.lock().unwrap_or_else(PoisonError::into_inner) = now;
    paint_with(ctx);
}

/// What the frame of the window looks like: its title bar and its edge.
#[derive(Clone, Copy, PartialEq)]
pub struct Dress {
    title: u32,
    edge: u32,
}

impl Dress {
    /// The title bar has the ground of the window, as in the other programs. A contrast theme keeps its own.
    pub fn of(ui: &egui::Ui) -> Dress {
        let colours = colours(ui);
        if colours.is_contrast {
            return Dress {
                title: DWMWA_COLOR_DEFAULT,
                edge: DWMWA_COLOR_DEFAULT,
            };
        }
        let of = |colour: Color32| u32::from_le_bytes([colour.r(), colour.g(), colour.b(), 0]);
        Dress {
            title: of(colours.ground),
            edge: of(colours.line_2),
        }
    }

    pub fn put_on(self, window: HWND) {
        let round = DWMWCP_ROUND.0 as u32;
        for (which, value) in [
            (DWMWA_CAPTION_COLOR, self.title),
            (DWMWA_BORDER_COLOR, self.edge),
            // Also as the card beside the clock, which has no title bar.
            (DWMWA_WINDOW_CORNER_PREFERENCE, round),
        ] {
            let size = size_of_val(&value) as u32;
            // Only a wish.
            _ = unsafe { DwmSetWindowAttribute(window, which, (&raw const value).cast(), size) };
        }
    }
}

// ---- Letters ----

/// The kinds of text, and no others. Thai stacks marks over and under its letters, so lines stay open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    /// What a page says, once.
    Title,
    Heading,
    /// Of a thing, such as a device.
    Name,
    /// On a button, and what a switch is called.
    Label,
    Body,
    /// What a thing means, quieter than the thing.
    Hint,
    /// One of a few that belong together.
    Choice,
    Small,
}

impl Text {
    pub fn font(self) -> FontId {
        let (size, family) = match self {
            Text::Title => (26.0, BOLD),
            Text::Heading => (17.0, STRONG),
            Text::Name => (15.0, STRONG),
            Text::Label => (15.0, MEDIUM),
            Text::Body => (15.0, REGULAR),
            Text::Hint => (13.5, REGULAR),
            Text::Choice => (13.5, MEDIUM),
            Text::Small => (12.5, MEDIUM),
        };
        FontId::new(size, FontFamily::Name(family.into()))
    }

    fn colour(self, colours: &Colours) -> Color32 {
        match self {
            Text::Hint | Text::Small => colours.ink_2,
            _ => colours.ink,
        }
    }
}

const REGULAR: &str = "regular";
const MEDIUM: &str = "medium";
const STRONG: &str = "strong";
const BOLD: &str = "bold";

/// Says something on the page, in as many lines as it needs.
pub fn text(ui: &mut egui::Ui, kind: Text, text: &str) -> egui::Response {
    let colour = kind.colour(colours(ui));
    coloured(ui, kind, colour, text)
}

pub fn coloured(ui: &mut egui::Ui, kind: Text, colour: Color32, text: &str) -> egui::Response {
    let laid = lines::laid(ui, text, kind.font(), ui.available_width());
    let (place, response) = ui.allocate_exact_size(laid.size(), Sense::hover());
    if ui.is_rect_visible(place) {
        ui.painter().galley(place.min, laid, colour);
    }
    // Without the breaks between its lines.
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
    response
}

/// How wide a text is in one line.
pub fn width_of(ui: &egui::Ui, kind: Text, text: &str) -> f32 {
    lines::laid(ui, text, kind.font(), f32::INFINITY).size().x
}

// ---- The style of egui ----

pub fn colours(ui: &egui::Ui) -> &'static Colours {
    if let Some(colours) = contrast() {
        colours
    } else if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

fn paint_with(ctx: &egui::Context) {
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        let colours = contrast().unwrap_or(colours);
        ctx.set_visuals_of(theme, visuals(theme.default_visuals(), colours));
    }
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    for (name, weight) in [
        (REGULAR, 400.0),
        (MEDIUM, 500.0),
        (STRONG, 600.0),
        (BOLD, 700.0),
    ] {
        let mut font = FontData::from_static(ANUPHAN);
        font.tweak.coords.push(b"wght", weight);
        fonts.font_data.insert(name.into(), Arc::new(font));
        let family = FontFamily::Name(name.into());
        fonts.families.insert(family, vec![name.into()]);
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, vec![REGULAR.into()]);
    }
    ctx.set_fonts(fonts);
    paint_with(ctx);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Body, Text::Body),
            (TextStyle::Button, Text::Label),
            (TextStyle::Heading, Text::Heading),
            (TextStyle::Monospace, Text::Body),
            (TextStyle::Small, Text::Small),
        ]
        .map(|(style, kind)| (style, kind.font()))
        .into();
        style.animation_time = CALM;
        style.interaction.selectable_labels = false;
        style.spacing.button_padding = vec2(13.0, 5.0);
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.interact_size.y = BUTTON;
        // A line at the edge that says there is more, and grows under the mouse.
        let scroll = &mut style.spacing.scroll;
        scroll.floating_width = 4.0;
        scroll.bar_width = 9.0;
        scroll.bar_outer_margin = 3.0;
        scroll.handle_min_length = 32.0;
        scroll.dormant_handle_opacity = 0.35;
        scroll.active_handle_opacity = 0.45;
        scroll.interact_handle_opacity = 0.7;
        scroll.active_background_opacity = 0.0;
        scroll.interact_background_opacity = 0.0;
    });
}

/// For the few parts that egui draws itself: fields, bars and the notes under the mouse.
fn visuals(mut visuals: Visuals, colours: &Colours) -> Visuals {
    for (widget, fill, line) in [
        (
            &mut visuals.widgets.noninteractive,
            colours.surface,
            colours.line,
        ),
        (&mut visuals.widgets.inactive, colours.raised, colours.edge),
        (&mut visuals.widgets.hovered, colours.raised, colours.ink_3),
        (&mut visuals.widgets.active, colours.raised, colours.accent),
        (&mut visuals.widgets.open, colours.raised, colours.accent),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, line);
        widget.fg_stroke = Stroke::new(1.0, colours.ink);
        widget.corner_radius = CONTROL;
        widget.expansion = 0.0;
    }
    visuals.selection.bg_fill = if colours.is_contrast {
        colours.accent
    } else {
        colours.accent.gamma_multiply(0.28)
    };
    visuals.selection.stroke = Stroke::new(1.0, colours.accent);
    visuals.panel_fill = colours.ground;
    visuals.text_edit_bg_color = Some(colours.raised);
    visuals.weak_text_color = Some(colours.ink_3);
    visuals.window_fill = colours.raised;
    visuals.window_stroke = Stroke::new(1.0, colours.line_2);
    visuals.menu_corner_radius = CONTROL;
    visuals.warn_fg_color = colours.warn;
    visuals.error_fg_color = colours.danger;
    visuals.text_cursor.stroke = Stroke::new(1.5, colours.ink);
    visuals.disabled_alpha = 0.5;
    visuals
}

pub fn icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(ICON).ok()
}

#[cfg(test)]
pub mod tests {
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
            let grounds = [c.sunken, c.ground, c.surface, c.raised];
            let washed = grounds.map(|ground| ground.blend(c.hover));
            for ground in grounds.into_iter().chain(washed) {
                for text in [c.ink, c.ink_2] {
                    assert!(between(text, ground) >= 4.5, "{text:?} on {ground:?}");
                }
            }
            for (text, ground) in [
                (c.ink_3, c.raised),
                (c.accent_ink, c.accent),
                (c.lifted_ink, c.lifted),
                (c.good, c.raised),
                (c.good, c.good_soft),
                (c.warn, c.raised),
                (c.warn, c.warn_soft),
                (c.danger, c.danger_soft),
                (c.ink, c.accent_soft),
                (c.ink, c.warn_soft),
                (c.ink_2, c.good_soft),
            ] {
                assert!(between(text, ground) >= 4.5, "{text:?} on {ground:?}");
            }
            // What is only a shape: the edge of a field, a switch, the ring around what is chosen.
            for part in [c.edge, c.accent, c.good] {
                assert!(between(part, c.raised) >= 3.0, "{part:?}");
                assert!(between(part, c.sunken) >= 3.0, "{part:?}");
            }
        }
    }

    fn aquatic(which: SYS_COLOR_INDEX) -> COLORREF {
        // Blue, green, red.
        match which {
            COLOR_WINDOW => COLORREF(0x00_00_00),
            COLOR_HIGHLIGHT => COLORREF(0xff_eb_1a),
            COLOR_HIGHLIGHTTEXT => COLORREF(0x00_00_00),
            _ => COLORREF(0xff_ff_ff),
        }
    }

    /// For the pictures: from now on as if the user had chosen a contrast theme.
    pub fn use_contrast() {
        let colours = Box::leak(Box::new(contrast_colours(aquatic)));
        *CONTRAST.lock().unwrap() = Some(colours);
    }

    #[test]
    fn a_contrast_theme_is_used_as_windows_means_it() {
        let c = contrast_colours(aquatic);
        assert_eq!(c.accent, hex(0x1aebff));
        assert_eq!((c.ground, c.ink), (Color32::BLACK, Color32::WHITE));
        assert_eq!((c.lifted, c.lifted_ink), (c.accent, c.accent_ink));
        assert!(between(c.accent, c.ground) > 7.0 && between(c.line, c.ground) > 7.0);
    }
}
