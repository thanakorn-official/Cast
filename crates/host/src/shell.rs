//! What is around the pages: the bar at the top that leads to them, and the sheet they lie on. The card beside the
//! clock has neither.

use castnoah_host::words::Words;
use eframe::egui::{self, Align, CornerRadius, Layout, Rect, Stroke, StrokeKind, UiBuilder, Vec2};
use eframe::egui::{pos2, vec2};

use crate::parts::{self, Button, Sign};
use crate::theme::{self, BUTTON, SHEET, Text};
use crate::tray::OPEN_WINDOW;

pub const TITLE: &str = "Cast";
const DEVICES: Words = Words("อุปกรณ์", "Devices");
pub const PCS: Words = Words("คอมเครื่องอื่น", "Other PCs");
const PAGES: Words = Words("หน้า", "Page");
const SETTINGS: Words = Words("ตั้งค่า", "Settings");
/// How high the bar at the top is.
const TOP: f32 = 54.0;
/// Up to this width the sheet goes from one edge of the window to the other.
const NARROW: f32 = 640.0;
/// Lines that are longer than this are hard to read.
const PAGE: f32 = 880.0;
/// Around what is in the card.
const AROUND: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Devices,
    /// The other PCs.
    Pcs,
    Settings,
}

/// The window, with one page in it. Returns another one that the user wants to see.
pub fn show_window(
    ui: &mut egui::Ui,
    page: Page,
    by_keyboard: bool,
    add: impl FnOnce(&mut egui::Ui),
) -> Option<Page> {
    const BESIDE: f32 = 8.0;
    let colours = theme::colours(ui);
    let all = ui.max_rect();
    ui.painter().rect_filled(all, 0.0, colours.ground);
    let (top, below) = all.split_top_bottom_at_y(all.top() + TOP);
    let wanted = show_top(&mut ui.new_child(UiBuilder::new().max_rect(top)), page);
    let is_narrow = all.width() <= NARROW;
    let (sheet, round) = if is_narrow {
        (below, CornerRadius::ZERO)
    } else {
        let sides = below.shrink2(vec2(BESIDE, 0.0));
        (sheet_above(sides, BESIDE), SHEET)
    };
    let line = Stroke::new(1.0, colours.line);
    (ui.painter()).rect(sheet, round, colours.surface, line, StrokeKind::Inside);
    let around = if is_narrow { 16.0 } else { 28.0 };
    let mut inside = ui.new_child(UiBuilder::new().max_rect(sheet.shrink(1.0)));
    // Between its round corners.
    let bar = sheet.shrink2(vec2(1.0, f32::from(round.ne).max(3.0)));
    egui::ScrollArea::vertical()
        .id_salt(page)
        .scroll_bar_rect(bar)
        .auto_shrink(false)
        .show(&mut inside, |ui| {
            let room = ui.available_width() - 2.0 * around;
            let width = room.min(PAGE);
            let from = ui.cursor().min + vec2(around + (room - width) / 2.0, around);
            let place = Rect::from_min_size(from, vec2(width, f32::INFINITY));
            ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
                add(ui);
                if by_keyboard {
                    parts::show_focus(ui);
                }
            });
            ui.add_space(around);
        });
    wanted
}

fn sheet_above(place: Rect, gap: f32) -> Rect {
    place.with_max_y(place.bottom() - gap)
}

/// The ways to the pages in the middle, and that to the settings on the right.
fn show_top(ui: &mut egui::Ui, page: Page) -> Option<Page> {
    const MARK: f32 = 28.0;
    const EDGE: f32 = 12.0;
    let bar = ui.max_rect();
    let middle = bar.center().y;
    let names = [DEVICES.get(), PCS.get()];
    let choice = parts::choice_width(ui, &names);
    let name = theme::width_of(ui, Text::Heading, TITLE);
    let from = bar.left() + EDGE + MARK + 10.0;
    let to = bar.right() - EDGE - BUTTON - 8.0;
    let has_name = bar.center().x - choice / 2.0 >= from + name + 16.0;
    let left = (bar.center().x - choice / 2.0).min(to - choice).max(from);
    let part = |ui: &mut egui::Ui, from: f32, to: f32| {
        let place = Rect::from_x_y_ranges(from..=to.max(from), bar.y_range());
        let layout = Layout::left_to_right(Align::Center);
        ui.new_child(UiBuilder::new().max_rect(place).layout(layout))
    };
    let mark = Rect::from_center_size(
        pos2(bar.left() + EDGE + MARK / 2.0, middle),
        Vec2::splat(MARK),
    );
    parts::mark(&mut ui.new_child(UiBuilder::new().max_rect(mark)), MARK);
    if has_name {
        theme::text(&mut part(ui, from, left), Text::Heading, TITLE);
    }
    let picks = [(Page::Devices, names[0], ""), (Page::Pcs, names[1], "")];
    let mut wanted = parts::choice(&mut part(ui, left, to), PAGES.get(), &picks, page, false);
    let is_open = page == Page::Settings;
    let settings = Button::sign(Sign::Settings, SETTINGS.get())
        .plain()
        .chosen(is_open);
    if part(ui, to + 8.0, bar.right() - EDGE)
        .add(settings)
        .clicked()
    {
        wanted = Some(Page::Settings);
    }
    wanted.filter(|wanted| *wanted != page)
}

/// The card beside the clock. `says` is how things are, in one line. Returns whether the user wants the window, and how
/// high all of it is.
pub fn show_card(
    ui: &mut egui::Ui,
    says: &str,
    by_keyboard: bool,
    add: impl FnOnce(&mut egui::Ui),
) -> (bool, f32) {
    const MARK: f32 = 32.0;
    let all = ui.max_rect();
    (ui.painter()).rect_filled(all, 0.0, theme::colours(ui).surface);
    let mut is_wanted = false;
    let mut inside = ui.new_child(UiBuilder::new().max_rect(all));
    let shown = egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(&mut inside, |ui| {
            let from = ui.cursor().min + Vec2::splat(AROUND);
            let width = ui.available_width() - 2.0 * AROUND;
            let place = Rect::from_min_size(from, vec2(width, f32::INFINITY));
            ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
                let open = OPEN_WINDOW.get();
                let width = theme::width_of(ui, Text::Label, open) + 26.0;
                let headline = |ui: &mut egui::Ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        parts::column(ui, MARK, |ui| {
                            ui.add_space((BUTTON - MARK) / 2.0);
                            parts::mark(ui, MARK);
                        });
                        parts::column(ui, ui.available_width(), |ui| {
                            ui.add_space(parts::above_line(ui, Text::Heading));
                            theme::text(ui, Text::Heading, says);
                        });
                    });
                };
                is_wanted = parts::beside(ui, (width, 150.0), headline, |ui| {
                    ui.add(Button::new(open)).clicked()
                });
                ui.add_space(8.0);
                add(ui);
                if by_keyboard {
                    parts::show_focus(ui);
                }
            });
            ui.add_space(AROUND - ui.spacing().item_spacing.y);
        });
    (is_wanted, shown.content_size.y)
}
