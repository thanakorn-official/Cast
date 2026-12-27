//! Windows side of Cast.

pub mod adb;
mod alarm;
pub mod annexb;
pub mod asleep;
pub mod bell;
pub mod capture;
pub mod care;
pub mod displays;
pub mod driver;
pub mod encoder;
pub mod fit;
pub mod gate;
mod hand;
pub mod layout;
pub mod patience;
mod picture;
pub mod platform_tools;
pub mod ports;
mod screen;
pub mod session;
pub mod settings;
pub mod sign;
pub mod stats;
mod touch;
pub mod vdd;
pub mod watch;
pub mod words;

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/decoder/mod.rs"]
mod decoder;
// So that it can say `castnoah_host`, like the other tests that use it.
#[cfg(test)]
extern crate self as castnoah_host;
