//! The settings of the program and what there is to say about it. It knows only what it shows; `ui.rs` does what is
//! pressed.

use castnoah_host::words::{Language, Words, language};
use eframe::egui::{self, Label, RichText, Stroke, TextStyle};

use crate::devices_page::{Driver, show_driver};
use crate::parts;
use crate::theme::{self, CONTROL, Text};

const SETTINGS: Words = Words("ตั้งค่า", "Settings");
const CLOSE: Words = Words("ปิดตั้งค่า", "Close settings");
const WORK: Words = Words("การทำงาน", "How it runs");
const WHEN_ALONE: Words = Words(
    "แสดงบนอุปกรณ์เองเมื่อคอมไม่มีจอ",
    "Show on a device by itself when the PC has no screen",
);
const KEEP_RUNNING: Words = Words(
    "ปิดหน้าต่างแล้วยังทำงานต่อ",
    "Keep running when the window is closed",
);
const KEEP_MEANS: Words = Words(
    "อยู่ที่ไอคอนข้างนาฬิกา คลิกขวาที่ไอคอนเพื่อออก",
    "At the icon beside the clock. Right-click it to quit",
);
pub const STARTUP: Words = Words("เปิดพร้อม Windows", "Start with Windows");
const STARTUP_MEANS: Words = Words(
    "เปิดเงียบ ๆ ในแถบไอคอนข้างนาฬิกา",
    "Starts quietly, next to the clock",
);
const LANGUAGE: Words = Words("ภาษา", "Language");
const ZOOM: Words = Words(
    "ขยายหรือย่อทั้งหน้าต่างได้ด้วย Ctrl และ + หรือ - กลับเท่าเดิมด้วย Ctrl และ 0",
    "Ctrl and + or - make everything larger or smaller, Ctrl and 0 puts it back",
);
/// What the installer also puts beside the program.
const LICENCES: &str = include_str!("../../../installer/THIRD-PARTY-LICENSES.txt");
const LICENCE: &str = include_str!("../../../LICENSE");

pub struct Settings {
    pub when_alone: bool,
    /// What that means now.
    pub alone_means: Words,
    pub driver: Option<Driver>,
    /// Left out where there is no icon beside the clock to go on at.
    pub keep_running: Option<bool>,
    pub starts_itself: bool,
}

#[derive(Debug, PartialEq)]
pub enum Press {
    Close,
    WhenAlone(bool),
    InstallDriver,
    KeepRunning(bool),
    Startup(bool),
    Language(Language),
}

impl Settings {
    pub fn show(&self, ui: &mut egui::Ui) -> Option<Press> {
        let mut pressed = None;
        if parts::head(ui, SETTINGS.get(), None, Some(CLOSE.get())) {
            pressed = Some(Press::Close);
        }
        ui.add_space(-22.0);
        parts::section(ui, WORK, None);
        parts::group(ui, |rows| {
            rows.add(|ui| {
                let mut on = self.when_alone;
                let below = Some(self.alone_means.get());
                if parts::switch(ui, &mut on, WHEN_ALONE.get(), below) {
                    pressed = Some(Press::WhenAlone(on));
                }
                if let Some(driver) = &self.driver {
                    ui.add_space(4.0);
                    if show_driver(ui, driver) {
                        pressed = Some(Press::InstallDriver);
                    }
                }
            });
            if let Some(mut on) = self.keep_running {
                rows.add(|ui| {
                    if parts::switch(ui, &mut on, KEEP_RUNNING.get(), Some(KEEP_MEANS.get())) {
                        pressed = Some(Press::KeepRunning(on));
                    }
                });
            }
            rows.add(|ui| {
                let mut on = self.starts_itself;
                if parts::switch(ui, &mut on, STARTUP.get(), Some(STARTUP_MEANS.get())) {
                    pressed = Some(Press::Startup(on));
                }
            });
            rows.add(|ui| {
                let picks = [
                    (Language::Thai, "ไทย", ""),
                    (Language::English, "English", ""),
                ];
                let width = parts::choice_width(ui, &["ไทย", "English"]);
                let other = parts::beside(
                    ui,
                    (width, 90.0),
                    |ui| {
                        ui.add_space(8.0);
                        theme::text(ui, Text::Label, LANGUAGE.get());
                    },
                    |ui| parts::choice(ui, LANGUAGE.get(), &picks, language(), false),
                );
                if let Some(other) = other {
                    pressed = Some(Press::Language(other));
                }
            });
        });
        ui.add_space(2.0);
        theme::text(ui, Text::Hint, ZOOM.get());
        parts::section(ui, Words("เกี่ยวกับ Cast", "About Cast"), None);
        show_about(ui);
        pressed
    }
}

/// Who made it, and whose work is in it.
fn show_about(ui: &mut egui::Ui) {
    parts::group(ui, |rows| {
        rows.add(|ui| {
            ui.add_space(4.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                parts::mark(ui, 52.0);
                parts::column(ui, ui.available_width(), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let version = env!("CARGO_PKG_VERSION");
                    theme::text(ui, Text::Heading, &format!("Cast {version}"));
                    theme::text(ui, Text::Hint, "© 2026 Thanakorn Ruenayu");
                    let made = Words(
                        "ออกแบบและพัฒนาโดย Thanakorn Ruenayu",
                        "Designed and built by Thanakorn Ruenayu",
                    );
                    theme::text(ui, Text::Hint, made.get());
                    theme::text(ui, Text::Hint, "github.com/thanakorn-official");
                });
            });
            ui.add_space(6.0);
            let free = Words(
                "ใช้ แก้ไข และแจกต่อได้ฟรีตามสัญญาอนุญาต MIT แค่คงชื่อผู้สร้างและข้อความนี้ไว้ โปรแกรมให้ใช้ตามสภาพ ไม่มีการรับประกัน",
                "Free to use, change and pass on under the MIT licence, as long as the maker's name and this notice stay with it. It comes as it is, without warranty",
            );
            theme::text(ui, Text::Hint, free.get());
        });
        for (name, text) in [
            (Words("สัญญาอนุญาตฉบับเต็ม", "The full licence"), LICENCE),
            (
                Words(
                    "ซอฟต์แวร์ของผู้อื่นที่ใช้ในโปรแกรมนี้",
                    "Other people's software in this program",
                ),
                LICENCES,
            ),
        ] {
            rows.add(|ui| {
                parts::fold(ui, name.get(), "", None, |ui| show_lines(ui, text));
            });
        }
    });
}

/// A long text in a box of its own. Only the lines in view are laid out: there can be thousands.
fn show_lines(ui: &mut egui::Ui, text: &str) {
    let colours = theme::colours(ui);
    let frame = egui::Frame::new()
        .fill(colours.surface)
        .stroke(Stroke::new(1.0, colours.line))
        .corner_radius(CONTROL)
        .inner_margin(10);
    frame.show(ui, |ui| {
        let lines: Vec<&str> = text.lines().collect();
        let height = ui.text_style_height(&TextStyle::Small);
        egui::ScrollArea::both()
            .max_height(260.0)
            .auto_shrink([false, true])
            .show_rows(ui, height, lines.len(), |ui, shown| {
                for line in &lines[shown] {
                    ui.add(Label::new(RichText::new(*line).small()).extend());
                }
            });
    });
}
