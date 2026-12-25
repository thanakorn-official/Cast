//! Switches real virtual displays on and off, so these need a desktop session and the Parsec
//! driver: `cargo test -p castnoah-host --test virtual_display -- --ignored --test-threads=1`

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};
use std::{env, io, thread};

use castnoah_host::displays::{Display, attached};
use castnoah_host::patience::Patience;
use castnoah_host::vdd::VirtualDisplay;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::core::HSTRING;

/// Makes the test program hold a display, for the test that kills it.
const HOLD: &str = "CASTNOAH_TEST_HOLDS_A_DISPLAY";
const HOLDING: &str = "holding";

/// The driver removes a display no sooner than this after it added one.
const DRIVER_PAUSE: Duration = Duration::from_secs(3);

/// One test at a time, so that they do not see each other's displays.
fn exclusive() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Everything but the handle, which Windows changes for all displays when one comes or goes.
fn without_handle(display: Display) -> Display {
    Display {
        monitor: 0,
        ..display
    }
}

/// The displays and how often each is refreshed.
fn arrangement() -> Vec<(Display, u32)> {
    loop {
        let displays = attached().unwrap().into_iter().map(without_handle);
        let rated = displays.map(|display| {
            let rate = refresh_rate(&display)?;
            Some((display, rate))
        });
        // One of them can go away in between.
        if let Some(rated) = rated.collect() {
            return rated;
        }
    }
}

/// `None` if the display is gone.
fn refresh_rate(display: &Display) -> Option<u32> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let name = HSTRING::from(&display.name);
    let found = unsafe { EnumDisplaySettingsW(&name, ENUM_CURRENT_SETTINGS, &mut mode) };
    found.as_bool().then_some(mode.dmDisplayFrequency)
}

/// The displays that are not in `before`, all of which must be unchanged.
fn added_to(before: &[(Display, u32)]) -> Vec<Display> {
    let now = arrangement();
    for old in before {
        assert!(now.contains(old), "{old:?} has changed: {now:?}");
    }
    let new = now.into_iter().filter(|display| !before.contains(display));
    new.map(|(display, _)| display).collect()
}

#[test]
#[ignore = "needs the Parsec driver"]
fn appears_beside_the_primary_and_goes_away() {
    let _guard = exclusive();
    let before = arrangement();
    let start = Instant::now();
    let display = VirtualDisplay::add(&Patience::default()).unwrap();
    println!("added after {:?}", start.elapsed());

    let added = added_to(&before);
    assert_eq!(added, [without_handle(display.display().unwrap())]);
    assert!(!added[0].primary);

    thread::sleep(DRIVER_PAUSE);
    let start = Instant::now();
    drop(display);
    println!("removed after {:?}", start.elapsed());
    assert_eq!(arrangement(), before);
}

#[test]
#[ignore = "needs the Parsec driver"]
fn fits_both_directions() {
    let _guard = exclusive();
    let before = arrangement();
    let display = VirtualDisplay::add(&Patience::default()).unwrap();
    for size in [(1280, 800), (800, 1280), (1280, 800)] {
        let start = Instant::now();
        assert_eq!(display.fit(size, 60).unwrap(), None, "{size:?}");
        println!("{size:?} after {:?}", start.elapsed());
        let now = without_handle(display.display().unwrap());
        assert_eq!(now.size, size);
        assert_eq!(added_to(&before), [now]);
    }
    // No display has this size.
    assert!(display.fit((1234, 566), 60).unwrap().unwrap().bars);
    drop(display);
    assert_eq!(arrangement(), before);
}

#[test]
#[ignore = "needs the Parsec driver"]
fn add_right_after_drop() {
    let _guard = exclusive();
    let before = arrangement();
    for _ in 0..3 {
        let start = Instant::now();
        let display = VirtualDisplay::add(&Patience::default()).unwrap();
        println!("added after {:?}", start.elapsed());
        assert_eq!(
            added_to(&before),
            [without_handle(display.display().unwrap())]
        );
        // Sooner than the driver can remove it, so this may give up waiting.
        drop(display);
    }
    let dropped = Instant::now();
    while arrangement() != before {
        assert!(dropped.elapsed() < Duration::from_secs(2), "still there");
        thread::sleep(Duration::from_millis(20));
    }
}

/// How many times `removal_keeps_windows_drawing` adds and removes a display.
const REMOVALS: &str = "CASTNOAH_REMOVALS";

/// How long DWM may take to draw a frame before it counts as frozen.
const DRAW_DEADLINE: Duration = Duration::from_secs(2);

/// Whether DWM finishes drawing a frame within `DRAW_DEADLINE`. A frozen DWM can block
/// `DwmFlush` for good, so it runs on a thread of its own that is left behind if it hangs.
fn dwm_draws() -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let flushed = unsafe { DwmFlush() }.map_err(|e| e.to_string());
        _ = sender.send(flushed);
    });
    match receiver.recv_timeout(DRAW_DEADLINE) {
        Ok(flushed) => flushed,
        Err(_) => Err(format!("DwmFlush did not return within {DRAW_DEADLINE:?}")),
    }
}

/// Removes the display the way the program does, with `drop`, many times over, and checks
/// after each removal that Windows still draws.
#[test]
#[ignore = "needs the Parsec driver"]
fn removal_keeps_windows_drawing() {
    let _guard = exclusive();
    let passes: u32 = match env::var(REMOVALS) {
        Ok(passes) => passes.parse().expect("CASTNOAH_REMOVALS must be a number"),
        Err(_) => 100,
    };
    let before = arrangement();
    for pass in 1..=passes {
        let display = VirtualDisplay::add(&Patience::default())
            .unwrap_or_else(|e| panic!("pass {pass}: could not add a display: {e:?}"));
        // So the driver really removes it.
        thread::sleep(DRIVER_PAUSE);
        drop(display);
        if let Err(e) = dwm_draws() {
            panic!("pass {pass} of {passes}: Windows stopped drawing after the removal: {e}");
        }
    }
    println!("{passes} removals, and Windows still draws");
    assert_eq!(arrangement(), before);
}

/// This test program once more, with a display of its own, until this is dropped.
struct Holder(Child);

impl Holder {
    /// `test` must begin with `hold_if_asked`.
    fn start(test: &str) -> Holder {
        let child = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", test])
            .env(HOLD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut holder = Holder(child);
        let output = BufReader::new(holder.0.stdout.take().unwrap());
        let holding = output.lines().any(|line| line.unwrap().contains(HOLDING));
        assert!(holding, "the other program did not add a display");
        holder
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

/// In the program that `Holder` starts, holds a display until it is killed, or until the
/// program that started it is gone.
fn hold_if_asked() {
    if env::var_os(HOLD).is_some() {
        let display = VirtualDisplay::add(&Patience::default()).unwrap();
        thread::sleep(DRIVER_PAUSE);
        println!("{HOLDING}");
        io::stdout().flush().unwrap();
        _ = io::stdin().read(&mut [0]);
        drop(display);
        std::process::exit(0);
    }
}

#[test]
#[ignore = "needs the Parsec driver"]
fn goes_away_when_the_program_is_killed() {
    hold_if_asked();
    let _guard = exclusive();
    let before = arrangement();
    let holder = Holder::start("goes_away_when_the_program_is_killed");
    assert_eq!(added_to(&before).len(), 1);

    let killed = Instant::now();
    drop(holder);
    while arrangement() != before {
        assert!(killed.elapsed() < Duration::from_secs(3), "still there");
        thread::sleep(Duration::from_millis(20));
    }
    println!("removed {:?} after the kill", killed.elapsed());
}

/// The new pings must not keep the old display alive.
#[test]
#[ignore = "needs the Parsec driver"]
fn add_right_after_a_kill() {
    hold_if_asked();
    let _guard = exclusive();
    let before = arrangement();
    drop(Holder::start("add_right_after_a_kill"));
    let start = Instant::now();
    let display = VirtualDisplay::add(&Patience::default()).unwrap();
    println!("added after {:?}", start.elapsed());
    assert_eq!(
        added_to(&before),
        [without_handle(display.display().unwrap())]
    );
    thread::sleep(DRIVER_PAUSE);
    drop(display);
    assert_eq!(arrangement(), before);
}
