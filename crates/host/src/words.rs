//! Everything that the user reads, in Thai and in English. The language is one for the whole program.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static ENGLISH: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    Thai,
    English,
}

pub fn use_language(language: Language) {
    ENGLISH.store(language == Language::English, Relaxed);
}

pub fn language() -> Language {
    if ENGLISH.load(Relaxed) {
        Language::English
    } else {
        Language::Thai
    }
}

/// The same in Thai and in English. It reads as whichever is chosen by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words(pub &'static str, pub &'static str);

impl Words {
    pub fn get(self) -> &'static str {
        match language() {
            Language::Thai => self.0,
            Language::English => self.1,
        }
    }
}

impl fmt::Display for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.get())
    }
}

impl From<Words> for String {
    fn from(words: Words) -> String {
        words.get().into()
    }
}

impl PartialEq<Words> for String {
    fn eq(&self, other: &Words) -> bool {
        self == other.get()
    }
}

/// `format!` with a Thai and an English text, which take the same arguments.
#[macro_export]
macro_rules! say {
    ($thai:literal, $english:literal $(, $argument:expr)* $(,)?) => {
        match $crate::words::language() {
            $crate::words::Language::Thai => format!($thai $(, $argument)*),
            $crate::words::Language::English => format!($english $(, $argument)*),
        }
    };
}
