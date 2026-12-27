//! What the user chose for each device, kept in a small text file.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::session::ScreenMode;
use crate::words::Language;

/// One line for each device: its serial number, a space, and one of the words in `MODES`.
/// Older versions leave out the line `NOT_ALONE`, like any other that they cannot read.
pub struct Settings {
    path: PathBuf,
    modes: BTreeMap<String, ScreenMode>,
    when_alone: bool,
    keep_running: bool,
    language: Language,
    /// How much larger everything in the window is than usual.
    zoom: f32,
}

/// There if a device is not to show the desktop by itself when the PC has no monitor.
const NOT_ALONE: &str = "without-monitor off";
/// There if closing the window ends the program.
const NOT_KEPT: &str = "keep-running off";
const IN_ENGLISH: &str = "language english";
/// Followed by the number.
const ZOOM: &str = "zoom ";

const MODES: [(&str, ScreenMode); 3] = [
    ("mirror", ScreenMode::Mirror),
    ("extend", ScreenMode::Extend),
    ("main", ScreenMode::Main),
];

impl Settings {
    /// Leaves out whatever cannot be read.
    pub fn load(path: &Path) -> Settings {
        // It does not exist until something has been chosen.
        let text = fs::read_to_string(path).unwrap_or_default();
        let modes = text.lines().filter_map(|line| {
            let (serial, word) = line.split_once(' ')?;
            let (_, mode) = MODES.iter().find(|(name, _)| *name == word)?;
            Some((serial.into(), *mode))
        });
        Settings {
            path: path.into(),
            modes: modes.collect(),
            when_alone: !text.lines().any(|line| line == NOT_ALONE),
            keep_running: !text.lines().any(|line| line == NOT_KEPT),
            language: if text.lines().any(|line| line == IN_ENGLISH) {
                Language::English
            } else {
                Language::Thai
            },
            zoom: (text.lines())
                .find_map(|line| line.strip_prefix(ZOOM)?.parse().ok())
                .filter(|zoom| (0.5..=4.0).contains(zoom))
                .unwrap_or(1.0),
        }
    }

    /// Whether a device is to show the desktop by itself when the PC has no monitor.
    pub fn when_alone(&self) -> bool {
        self.when_alone
    }

    /// Like `set_mode`.
    pub fn set_when_alone(&mut self, on: bool) -> io::Result<()> {
        self.when_alone = on;
        self.save()
    }

    /// Whether the program goes on beside the clock when its window is closed.
    pub fn keep_running(&self) -> bool {
        self.keep_running
    }

    /// Like `set_mode`.
    pub fn set_keep_running(&mut self, on: bool) -> io::Result<()> {
        self.keep_running = on;
        self.save()
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// Like `set_mode`.
    pub fn set_language(&mut self, language: Language) -> io::Result<()> {
        self.language = language;
        self.save()
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Like `set_mode`.
    pub fn set_zoom(&mut self, zoom: f32) -> io::Result<()> {
        self.zoom = zoom;
        self.save()
    }

    /// Whether the user has chosen a mode for the device.
    pub fn knows(&self, serial: &str) -> bool {
        self.modes.contains_key(serial)
    }

    /// `Mirror` for a device that nothing is known about.
    pub fn mode(&self, serial: &str) -> ScreenMode {
        self.modes.get(serial).copied().unwrap_or_default()
    }

    /// If this fails, the choice still counts until the program ends.
    pub fn set_mode(&mut self, serial: &str, mode: ScreenMode) -> io::Result<()> {
        self.modes.insert(serial.into(), mode);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let mut text = String::new();
        if !self.when_alone {
            text += &format!("{NOT_ALONE}\n");
        }
        if !self.keep_running {
            text += &format!("{NOT_KEPT}\n");
        }
        if self.language == Language::English {
            text += &format!("{IN_ENGLISH}\n");
        }
        if self.zoom != 1.0 {
            text += &format!("{ZOOM}{}\n", self.zoom);
        }
        for (serial, mode) in &self.modes {
            for (word, _) in MODES.iter().filter(|(_, m)| m == mode) {
                text += &format!("{serial} {word}\n");
            }
        }
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(&self.path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that does not exist yet, and is removed afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Folder {
            let name = format!("castnoah-settings-{test}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            _ = fs::remove_dir_all(&folder);
            Folder(folder)
        }

        fn file(&self) -> PathBuf {
            self.0.join("settings.txt")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn remembers_the_language_and_the_zoom() {
        let folder = Folder::new("language");
        let mut settings = Settings::load(&folder.file());
        assert_eq!(
            (settings.language(), settings.zoom()),
            (Language::Thai, 1.0)
        );
        settings.set_language(Language::English).unwrap();
        settings.set_zoom(1.5).unwrap();
        settings.set_mode("a", ScreenMode::Extend).unwrap();
        let settings = Settings::load(&folder.file());
        assert_eq!(
            (settings.language(), settings.zoom()),
            (Language::English, 1.5)
        );
        assert_eq!(settings.mode("a"), ScreenMode::Extend);
        assert!(!settings.knows("zoom") && !settings.knows("language"));
        fs::write(folder.file(), "zoom 900\n").unwrap();
        assert_eq!(Settings::load(&folder.file()).zoom(), 1.0);
    }

    #[test]
    fn remembers_the_mode_of_each_device() {
        let folder = Folder::new("remembers");
        let mut settings = Settings::load(&folder.file());
        assert_eq!(settings.mode("a"), ScreenMode::Mirror);
        settings.set_mode("a", ScreenMode::Extend).unwrap();
        settings.set_mode("b", ScreenMode::Extend).unwrap();
        settings.set_mode("b", ScreenMode::Mirror).unwrap();
        assert_eq!(settings.mode("a"), ScreenMode::Extend);

        let again = Settings::load(&folder.file());
        assert_eq!(again.mode("a"), ScreenMode::Extend);
        assert_eq!(again.mode("b"), ScreenMode::Mirror);
        assert_eq!(again.mode("c"), ScreenMode::Mirror);
    }

    #[test]
    fn remembers_that_no_device_is_to_show_by_itself() {
        let folder = Folder::new("alone");
        let mut settings = Settings::load(&folder.file());
        assert!(settings.when_alone());
        settings.set_mode("a", ScreenMode::Extend).unwrap();
        settings.set_when_alone(false).unwrap();
        settings.set_mode("b", ScreenMode::Mirror).unwrap();

        let mut again = Settings::load(&folder.file());
        assert!(!again.when_alone());
        assert_eq!(again.mode("a"), ScreenMode::Extend);
        assert!(again.knows("b") && !again.knows("without-monitor"));
        again.set_when_alone(true).unwrap();
        assert!(Settings::load(&folder.file()).when_alone());
    }

    #[test]
    fn remembers_that_closing_the_window_ends_the_program() {
        let folder = Folder::new("kept");
        let mut settings = Settings::load(&folder.file());
        assert!(settings.keep_running());
        settings.set_keep_running(false).unwrap();
        let again = Settings::load(&folder.file());
        assert!(!again.keep_running() && again.when_alone() && !again.knows("keep-running"));
    }

    #[test]
    fn a_damaged_file_means_mirror_and_can_be_written_again() {
        let folder = Folder::new("damaged");
        fs::create_dir_all(&folder.0).unwrap();
        for damaged in [
            &b"\xff\xfe\x00a extend"[..],
            b"a\na what\nextend\n\n a",
            b"",
        ] {
            fs::write(folder.file(), damaged).unwrap();
            let mut settings = Settings::load(&folder.file());
            assert_eq!(settings.mode("a"), ScreenMode::Mirror, "{damaged:?}");
            settings.set_mode("a", ScreenMode::Extend).unwrap();
            assert_eq!(Settings::load(&folder.file()).mode("a"), ScreenMode::Extend);
        }
    }

    #[test]
    fn one_damaged_line_does_not_affect_the_others() {
        let folder = Folder::new("line");
        fs::create_dir_all(&folder.0).unwrap();
        fs::write(folder.file(), "a extend\r\nb exte\nc extend").unwrap();
        let settings = Settings::load(&folder.file());
        assert_eq!(settings.mode("a"), ScreenMode::Extend);
        assert_eq!(settings.mode("b"), ScreenMode::Mirror);
        assert_eq!(settings.mode("c"), ScreenMode::Extend);
    }

    #[test]
    fn a_choice_that_cannot_be_saved_still_counts() {
        let folder = Folder::new("unsaved");
        // A folder is where the file should be.
        fs::create_dir_all(folder.file()).unwrap();
        let mut settings = Settings::load(&folder.file());
        assert!(settings.set_mode("a", ScreenMode::Extend).is_err());
        assert_eq!(settings.mode("a"), ScreenMode::Extend);
    }
}
