//! What the user chose for each device, kept in a small text file.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use castnoah_share::layout::Layout;
use castnoah_share::secret::{hex, unhex};
use castnoah_share::wire::{Id, Message};

use crate::session::ScreenMode;

/// One line for each device: its serial number, a space, and one of the words in `MODES`.
/// Older versions leave out the line `NOT_ALONE`, like any other that they cannot read.
pub struct Settings {
    path: PathBuf,
    modes: BTreeMap<String, ScreenMode>,
    when_alone: bool,
    keep_running: bool,
    pcs: Pcs,
}

/// What belongs to using one mouse and keyboard on several PCs.
#[derive(Clone, PartialEq, Debug)]
pub struct Pcs {
    pub on: bool,
    /// Whether text that is copied on one PC can be pasted on the others.
    pub shares_text: bool,
    /// Which PC this is.
    pub id: Option<Id>,
    /// Sealed, so that nobody else can read it.
    pub key: Option<String>,
    /// Those that are not found by themselves.
    pub addresses: Vec<String>,
    pub layout: Layout,
}

impl Default for Pcs {
    fn default() -> Pcs {
        Pcs {
            on: false,
            shares_text: true,
            id: None,
            key: None,
            addresses: Vec::new(),
            layout: Layout::default(),
        }
    }
}

impl Pcs {
    fn read(text: &str) -> Pcs {
        let mut pcs = Pcs::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once(' ')) {
            match name {
                "pcs" => pcs.on = value == "on",
                "pcs-text" => pcs.shares_text = value != "off",
                "pcs-id" => pcs.id = unhex(value).and_then(|id| Some(Id(id.try_into().ok()?))),
                "pcs-key" => pcs.key = Some(value.into()),
                "pcs-address" => pcs.addresses.push(value.into()),
                "pcs-layout" => {
                    let message = unhex(value).and_then(|bytes| Message::decode(&bytes));
                    if let Some(Message::Layout { rev, by, cells }) = message {
                        pcs.layout = Layout { rev, by, cells };
                    }
                }
                _ => {}
            }
        }
        pcs
    }

    fn write(&self) -> String {
        let mut text = String::new();
        let mut line = |name: &str, value: &str| text += &format!("{name} {value}\n");
        if self.on {
            line("pcs", "on");
        }
        if !self.shares_text {
            line("pcs-text", "off");
        }
        if let Some(id) = self.id {
            line("pcs-id", &hex(&id.0));
        }
        if let Some(key) = &self.key {
            line("pcs-key", key);
        }
        for address in &self.addresses {
            line("pcs-address", address);
        }
        if !self.layout.cells.is_empty() {
            line("pcs-layout", &hex(&self.layout.message().encode()));
        }
        text
    }
}

/// There if a device is not to show the desktop by itself when the PC has no monitor.
const NOT_ALONE: &str = "without-monitor off";
/// There if closing the window ends the program.
const NOT_KEPT: &str = "keep-running off";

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
            pcs: Pcs::read(&text),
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

    pub fn pcs(&self) -> &Pcs {
        &self.pcs
    }

    /// Like `set_mode`.
    pub fn set_pcs(&mut self, pcs: Pcs) -> io::Result<()> {
        self.pcs = pcs;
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
        text += &self.pcs.write();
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
    fn remembers_the_other_pcs() {
        let folder = Folder::new("pcs");
        let mut settings = Settings::load(&folder.file());
        assert_eq!(*settings.pcs(), Pcs::default());
        let id = Id([0xab; 16]);
        let mut layout = Layout::default();
        layout.include(id, &[(id, "โต๊ะทำงาน".into())]);
        let pcs = Pcs {
            on: true,
            shares_text: false,
            id: Some(id),
            key: Some("00ff".into()),
            addresses: vec!["laptop".into(), "10.0.0.2:4000".into()],
            layout,
        };
        settings.set_pcs(pcs.clone()).unwrap();
        settings.set_mode("a", ScreenMode::Extend).unwrap();
        let again = Settings::load(&folder.file());
        assert_eq!(*again.pcs(), pcs);
        assert!(again.mode("a") == ScreenMode::Extend && !again.knows("pcs"));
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
