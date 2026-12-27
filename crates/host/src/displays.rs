//! The displays that Windows shows its desktop on, and what is connected.

use std::thread;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, LPARAM, LUID, POINTL, RECT, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
use windows::core::{BOOL, HSTRING};

use crate::layout::letterbox;
use crate::vdd;
use crate::words::Words;

/// While Windows rearranges the displays, its lists do not agree with each other.
const ATTEMPTS: u32 = 20;
const ATTEMPT_INTERVAL: Duration = Duration::from_millis(50);

const NOT_READABLE: Words = Words(
    "อ่านรายชื่อจอจาก Windows ไม่ได้ ลองอีกครั้ง",
    "Windows did not say which displays there are. Try again",
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Turn {
    Landscape,
    Portrait,
}

/// A size that a display offers, before it is turned: never taller than wide.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
}

/// The mode and direction that fill `window` best: the least black, then the closest number
/// of pixels.
pub fn best_mode(modes: &[Mode], window: (u32, u32)) -> Option<(Mode, Turn)> {
    let turn = if window.0 >= window.1 {
        Turn::Landscape
    } else {
        Turn::Portrait
    };
    let area = |(width, height): (u32, u32)| u64::from(width) * u64::from(height);
    let badness = |mode: &Mode| {
        let picture = letterbox(mode.turned(turn), window);
        let black = area(window).saturating_sub(area((picture.w, picture.h)));
        let pixels = area((mode.width, mode.height));
        (black, pixels.abs_diff(area(window)))
    };
    let best = modes.iter().copied().min_by_key(badness)?;
    Some((best, turn))
}

impl Mode {
    /// The size on the desktop.
    pub(crate) fn turned(self, turn: Turn) -> (u32, u32) {
        match turn {
            Turn::Landscape => (self.width, self.height),
            Turn::Portrait => (self.height, self.width),
        }
    }
}

/// A display that is part of the desktop. All sizes are in real pixels, whatever the scale.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Display {
    /// Such as `\\.\DISPLAY1`.
    pub name: String,
    /// Its `HMONITOR`, which can be a different one after any change to the displays.
    pub monitor: isize,
    pub size: (u32, u32),
    pub origin: (i32, i32),
    pub primary: bool,
    /// How often it is refreshed in a second.
    pub hz: u32,
}

/// The displays that make up the desktop now.
pub fn attached() -> anyhow::Result<Vec<Display>> {
    for _ in 0..ATTEMPTS {
        if let Some(displays) = try_attached() {
            return Ok(displays);
        }
        thread::sleep(ATTEMPT_INTERVAL);
    }
    bail!(NOT_READABLE)
}

/// `None` in the middle of a change.
fn try_attached() -> Option<Vec<Display>> {
    let monitors = monitors();
    let mut displays = Vec::new();
    for i in 0.. {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(None, i, &mut device, 0) }.as_bool() {
            break;
        }
        let has = |flag| device.StateFlags.contains(flag);
        if !has(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) {
            continue;
        }
        let name = text(&device.DeviceName);
        let (_, monitor) = monitors.iter().find(|(of, _)| *of == name)?;
        let mode = settings(&name, ENUM_CURRENT_SETTINGS)?;
        let position = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        displays.push(Display {
            name,
            monitor: *monitor,
            size: (mode.dmPelsWidth, mode.dmPelsHeight),
            origin: (position.x, position.y),
            primary: has(DISPLAY_DEVICE_PRIMARY_DEVICE),
            hz: mode.dmDisplayFrequency,
        });
    }
    (!displays.is_empty()).then_some(displays)
}

/// The name and the `HMONITOR` of each display.
fn monitors() -> Vec<(String, isize)> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: this is the list below, which nothing else uses meanwhile.
        let list = unsafe { &mut *(list.0 as *mut Vec<(String, isize)>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool() {
            list.push((text(&info.szDevice), monitor.0 as isize));
        }
        true.into()
    }
    let mut list = Vec::new();
    let pointer = LPARAM(&raw mut list as isize);
    // Without the ones that failed, the caller finds a display missing.
    _ = unsafe { EnumDisplayMonitors(None, None, Some(add), pointer) };
    list
}

/// The current mode of the display `name`, or the one with this number.
fn settings(name: &str, number: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let found = unsafe {
        EnumDisplaySettingsExW(
            &HSTRING::from(name),
            number,
            &mut mode,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        )
    };
    found.as_bool().then_some(mode)
}

/// The modes that the display `name` offers, each once.
pub(crate) fn modes(name: &str) -> Vec<Mode> {
    let mut modes = Vec::new();
    for (mode, _) in offers(name) {
        if !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    modes
}

/// The refresh rate closest to `wanted` that does not slow it down, or else the highest. A
/// rate like 59.94 can be listed as 59 or as 60.
fn best_rate(rates: impl IntoIterator<Item = u32>, wanted: u32) -> Option<u32> {
    let badness = |rate: &u32| (rate + 1 < wanted, rate.abs_diff(wanted));
    rates.into_iter().min_by_key(badness)
}

/// The refresh rate that the display `name` can have in `mode` for `wanted` pictures a second.
pub(crate) fn rate(name: &str, mode: Mode, wanted: u32) -> Option<u32> {
    let offers = offers(name).into_iter();
    let rates = offers.filter_map(|(m, s)| (m == mode).then_some(s.dmDisplayFrequency));
    best_rate(rates, wanted)
}

/// Gives the display `name` a mode and a refresh rate that it offers, until the displays
/// change again. The primary display is refused, unless it is the only one there is.
pub(crate) fn set_mode(
    name: &str,
    mode: Mode,
    turn: Turn,
    hz: u32,
    is_only: bool,
) -> anyhow::Result<()> {
    let displays = attached()?;
    let display = displays.iter().find(|display| display.name == name);
    let display = display.context("the display is gone")?;
    ensure!(
        !display.primary || is_only,
        "the primary display must stay as it is"
    );
    let (_, mut settings) = offers(name)
        .into_iter()
        .filter(|(offered, _)| *offered == mode)
        .min_by_key(|(_, settings)| settings.dmDisplayFrequency.abs_diff(hz))
        .context("the display does not offer this mode")?;
    (settings.dmPelsWidth, settings.dmPelsHeight) = mode.turned(turn);
    settings.Anonymous1.Anonymous2.dmDisplayOrientation = match turn {
        Turn::Landscape => DMDO_DEFAULT,
        Turn::Portrait => DMDO_90,
    };
    // Not the position, which is up to Windows.
    settings.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY | DM_DISPLAYORIENTATION;
    let result = unsafe {
        let name = HSTRING::from(name);
        // No flags: nothing is saved.
        ChangeDisplaySettingsExW(&name, Some(&settings), None, CDS_TYPE(0), None)
    };
    ensure!(
        result == DISP_CHANGE_SUCCESSFUL,
        "Windows refused the mode, code {}",
        result.0
    );
    Ok(())
}

/// Every combination of mode and refresh rate that the display `name` offers.
fn offers(name: &str) -> Vec<(Mode, DEVMODEW)> {
    (0..)
        .map_while(|i| settings(name, ENUM_DISPLAY_SETTINGS_MODE(i)))
        .filter_map(|settings| {
            // They are listed the way the display is turned now.
            let turn = match unsafe { settings.Anonymous1.Anonymous2.dmDisplayOrientation } {
                DMDO_90 | DMDO_270 => Turn::Portrait,
                _ => Turn::Landscape,
            };
            let listed = Mode {
                width: settings.dmPelsWidth,
                height: settings.dmPelsHeight,
            };
            let (width, height) = listed.turned(turn);
            (width >= height).then_some((Mode { width, height }, settings))
        })
        .collect()
}

/// A connected display, whether or not it is part of the desktop. It stays the same for as
/// long as it is connected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Target {
    pub(crate) adapter: LUID,
    pub(crate) id: u32,
}

/// The connected displays whose monitor ID is `monitor`.
pub(crate) fn connected(monitor: &str) -> anyhow::Result<Vec<Target>> {
    let mut targets = available(&paths(QDC_ALL_PATHS)?);
    // One without a path was disconnected just now.
    targets.retain(|target| target.has_id(monitor));
    Ok(targets)
}

/// Whether a monitor is connected, on or off, not counting displays that only exist in
/// software. `None` if this program cannot tell, as in a remote session.
pub fn has_monitor() -> Option<bool> {
    if unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0 {
        return None;
    }
    let paths = paths(QDC_ALL_PATHS).ok()?;
    Some(has_real(&paths, |target| target.has_id(vdd::MONITOR_ID)))
}

/// `is_ours` tells the virtual displays of our driver, which look like others to Windows.
fn has_real(paths: &[DISPLAYCONFIG_PATH_INFO], is_ours: impl Fn(Target) -> bool) -> bool {
    let is_virtual = |path: &&DISPLAYCONFIG_PATH_INFO| {
        path.targetInfo.outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
    };
    let real: Vec<_> = paths.iter().filter(|p| !is_virtual(p)).copied().collect();
    available(&real).into_iter().any(|target| !is_ours(target))
}

/// Whether every connected display is part of the desktop on its own, so that extending it
/// changes none of them. Those whose monitor ID is `ignored` do not count.
pub(crate) fn all_extended_except(ignored: &str) -> anyhow::Result<bool> {
    let paths = paths(QDC_ALL_PATHS)?;
    let mut counted = available(&paths);
    counted.retain(|target| !target.has_id(ignored));
    Ok(are_extended(&paths, &counted))
}

/// Whether each of `targets` shows a part of the desktop that no other of them shows.
fn are_extended(paths: &[DISPLAYCONFIG_PATH_INFO], targets: &[Target]) -> bool {
    let shown: Vec<_> = paths
        .iter()
        .filter(|path| path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0)
        .filter(|path| targets.contains(&target_of(path)))
        .collect();
    targets.iter().all(|target| {
        let path = shown.iter().find(|path| target_of(path) == *target);
        path.is_some_and(|path| {
            let same = shown.iter().filter(|p| source_of(p) == source_of(path));
            same.count() == 1
        })
    })
}

/// The connected displays, each once.
fn available(paths: &[DISPLAYCONFIG_PATH_INFO]) -> Vec<Target> {
    let mut targets = Vec::new();
    for path in paths {
        let target = target_of(path);
        if path.targetInfo.targetAvailable.as_bool() && !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

impl Target {
    /// The name of the display that shows only this, or `None` if it shows nothing or the
    /// same as another.
    pub(crate) fn name(self) -> anyhow::Result<Option<String>> {
        let paths = paths(QDC_ONLY_ACTIVE_PATHS)?;
        let Some(path) = paths.iter().find(|path| target_of(path) == self) else {
            return Ok(None);
        };
        let source = source_of(path);
        if paths
            .iter()
            .filter(|path| source_of(path) == source)
            .count()
            > 1
        {
            return Ok(None);
        }
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: source.0,
                id: source.1,
            },
            ..Default::default()
        };
        succeeded(unsafe { DisplayConfigGetDeviceInfo((&raw mut name).cast()) })
            .context(NOT_READABLE)?;
        Ok(Some(text(&name.viewGdiDeviceName)))
    }

    fn has_id(self, monitor: &str) -> bool {
        let marker = format!("#{monitor}#");
        self.path().is_ok_and(|path| path.contains(&marker))
    }

    /// Contains the monitor ID between `#`.
    fn path(self) -> anyhow::Result<String> {
        let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: self.adapter,
                id: self.id,
            },
            ..Default::default()
        };
        succeeded(unsafe { DisplayConfigGetDeviceInfo((&raw mut name).cast()) })?;
        Ok(text(&name.monitorDevicePath))
    }
}

/// Makes every connected display a part of the desktop of its own, where the user last had
/// them. That includes those that are off or show the same as another.
pub(crate) fn extend() -> windows::core::Result<()> {
    succeeded(unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND) })
}

/// Takes the display `target` off the desktop, as the settings of Windows can do. The others
/// keep their modes, and nothing is saved. Does nothing if it is not on, or if no other is.
pub(crate) fn switch_off(target: Target) -> anyhow::Result<()> {
    let (mut paths, mut modes) = config(QDC_ONLY_ACTIVE_PATHS)?;
    let before = paths.len();
    paths.retain(|path| target_of(path) != target);
    if paths.is_empty() || paths.len() == before {
        return Ok(());
    }
    arrange(&paths, &mut modes)
}

/// Makes `paths` all that the desktop is shown on. Nothing is saved, so Windows goes back to
/// what it knows when a display comes or goes.
fn arrange(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &mut [DISPLAYCONFIG_MODE_INFO],
) -> anyhow::Result<()> {
    make_one_primary(paths, modes);
    let apply = |more| {
        let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | more;
        succeeded(unsafe { SetDisplayConfig(Some(paths), Some(modes), flags) })
    };
    // Windows may have to close a gap that it leaves between the others.
    apply(SET_DISPLAY_CONFIG_FLAGS(0)).or_else(|_| apply(SDC_ALLOW_CHANGES))?;
    Ok(())
}

/// Makes the display `target`, which must be on, all that the desktop is shown on. Whatever
/// Windows still draws elsewhere, perhaps on a screen that nobody can see any more, moves here.
/// Does nothing if that is so already. Returns whether it did something.
pub(crate) fn make_sole(target: Target) -> anyhow::Result<bool> {
    let (paths, mut modes) = config(QDC_ONLY_ACTIVE_PATHS)?;
    let Some(own) = only_path(&paths, target)? else {
        return Ok(false);
    };
    arrange(&[own], &mut modes)?;
    Ok(true)
}

/// The path of `target`, or `None` if there is no other.
fn only_path(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    target: Target,
) -> anyhow::Result<Option<DISPLAYCONFIG_PATH_INFO>> {
    let own = paths.iter().find(|path| target_of(path) == target);
    let own = own.context("the display is not on")?;
    Ok((paths.len() > 1).then_some(*own))
}

/// The displays that were on at one time, and how.
pub(crate) struct Arrangement {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

impl Arrangement {
    pub(crate) fn now() -> anyhow::Result<Arrangement> {
        let (paths, modes) = config(QDC_ONLY_ACTIVE_PATHS)?;
        Ok(Arrangement { paths, modes })
    }

    /// Switches those on again that are still connected, as they were, and the others off.
    /// Returns false, having done nothing, if there are none.
    pub(crate) fn restore(mut self) -> anyhow::Result<bool> {
        self.keep(&available(&paths(QDC_ALL_PATHS)?));
        if self.paths.is_empty() {
            return Ok(false);
        }
        arrange(&self.paths, &mut self.modes)?;
        Ok(true)
    }

    fn keep(&mut self, connected: &[Target]) {
        self.paths.retain(|p| connected.contains(&target_of(p)));
    }
}

/// Makes the display `target` the primary one, as the user can do. Nothing is saved.
#[cfg(test)]
pub(crate) fn make_primary(target: Target) {
    let (paths, mut modes) = config(QDC_ONLY_ACTIVE_PATHS).unwrap();
    let path = paths.iter().find(|path| target_of(path) == target).unwrap();
    let to = unsafe {
        let mode = path.sourceInfo.Anonymous.modeInfoIdx as usize;
        modes[mode].Anonymous.sourceMode.position
    };
    move_origin(&mut modes, to);
    let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG;
    succeeded(unsafe { SetDisplayConfig(Some(&paths), Some(&modes), flags) }).unwrap();
}

/// Whether the display `target` shows a part of the desktop. Also if nobody can tell.
pub(crate) fn is_on(target: Target) -> bool {
    paths(QDC_ONLY_ACTIVE_PATHS).map_or(true, |paths| {
        paths.iter().any(|path| target_of(path) == target)
    })
}

/// Moves the desktop so that the first of `paths` shows its origin, unless one does already.
/// Windows takes no arrangement without a primary display, which is the one at the origin.
fn make_one_primary(paths: &[DISPLAYCONFIG_PATH_INFO], modes: &mut [DISPLAYCONFIG_MODE_INFO]) {
    let origins: Vec<_> = paths
        .iter()
        .filter_map(|path| {
            let mode = modes.get(unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize)?;
            if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                return None;
            }
            Some(unsafe { mode.Anonymous.sourceMode.position })
        })
        .collect();
    if origins.iter().any(|origin| (origin.x, origin.y) == (0, 0)) {
        return;
    }
    if let Some(first) = origins.first() {
        move_origin(modes, *first);
    }
}

/// Makes `to` the origin of the desktop.
fn move_origin(modes: &mut [DISPLAYCONFIG_MODE_INFO], to: POINTL) {
    for mode in modes {
        if mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            let position = unsafe { &mut mode.Anonymous.sourceMode.position };
            position.x -= to.x;
            position.y -= to.y;
        }
    }
}

/// The possible or active connections between the desktop and the displays.
fn paths(which: QUERY_DISPLAY_CONFIG_FLAGS) -> anyhow::Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    Ok(config(which)?.0)
}

/// Those connections, and the modes that they refer to.
fn config(
    which: QUERY_DISPLAY_CONFIG_FLAGS,
) -> anyhow::Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    for _ in 0..ATTEMPTS {
        let (mut path_count, mut mode_count) = (0, 0);
        unsafe { GetDisplayConfigBufferSizes(which, &mut path_count, &mut mode_count) }
            .ok()
            .context(NOT_READABLE)?;
        if path_count == 0 {
            // Nothing is connected, and Windows takes no empty lists.
            return Ok(Default::default());
        }
        let mut paths = vec![Default::default(); path_count as usize];
        let mut modes = vec![Default::default(); mode_count as usize];
        let result = unsafe {
            QueryDisplayConfig(
                which,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        // There are more of them than a moment ago.
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        result.ok().context(NOT_READABLE)?;
        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        return Ok((paths, modes));
    }
    bail!(NOT_READABLE)
}

fn target_of(path: &DISPLAYCONFIG_PATH_INFO) -> Target {
    Target {
        adapter: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    }
}

/// The part of the desktop that `path` shows.
fn source_of(path: &DISPLAYCONFIG_PATH_INFO) -> (LUID, u32) {
    (path.sourceInfo.adapterId, path.sourceInfo.id)
}

fn succeeded(code: i32) -> windows::core::Result<()> {
    WIN32_ERROR(code as u32).ok()
}

/// The text before the first zero.
fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|unit| *unit == 0);
    String::from_utf16_lossy(&buffer[..end.unwrap_or(buffer.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Displays side by side on a desktop, each with its mode at the same place in the lists.
    fn side_by_side(
        origins: &[(i32, i32)],
    ) -> (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>) {
        let of = |(i, origin): (usize, &(i32, i32))| {
            let mut path = DISPLAYCONFIG_PATH_INFO::default();
            path.sourceInfo.Anonymous.modeInfoIdx = i as u32;
            let mut mode = DISPLAYCONFIG_MODE_INFO {
                infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                ..Default::default()
            };
            mode.Anonymous.sourceMode.position = POINTL {
                x: origin.0,
                y: origin.1,
            };
            (path, mode)
        };
        origins.iter().enumerate().map(of).unzip()
    }

    #[test]
    fn another_display_becomes_primary_when_the_primary_is_switched_off() {
        let positions = |modes: &[DISPLAYCONFIG_MODE_INFO]| -> Vec<_> {
            let position = |mode: &DISPLAYCONFIG_MODE_INFO| unsafe {
                let position = mode.Anonymous.sourceMode.position;
                (position.x, position.y)
            };
            modes.iter().map(position).collect()
        };
        let all = [(0, 0), (-1920, 100), (1280, 0)];
        let (paths, mut modes) = side_by_side(&all);
        make_one_primary(&paths[1..], &mut modes);
        assert_eq!(positions(&modes)[1..], [(0, 0), (3200, -100)]);
        // The primary stays the primary.
        let (paths, mut modes) = side_by_side(&all);
        make_one_primary(&paths[..2], &mut modes);
        assert_eq!(positions(&modes), all);
    }

    #[test]
    fn a_screen_that_is_gone_is_not_switched_on_again() {
        let mut before = Arrangement {
            paths: vec![path(0, REAL, true), path(1, SECOND, true)],
            modes: vec![],
        };
        let targets = |a: &Arrangement| a.paths.iter().map(target_of).collect::<Vec<_>>();
        let [first, second] = targets(&before)[..] else {
            panic!()
        };
        before.keep(&[first, second]);
        assert_eq!(targets(&before), [first, second]);
        before.keep(&[second]);
        assert_eq!(targets(&before), [second]);
        before.keep(&[]);
        assert!(before.paths.is_empty());
    }

    #[test]
    fn a_display_becomes_the_only_one_unless_it_is_off_or_alone() {
        let paths = [path(0, REAL, true), path(1, VIRTUAL, true)];
        let (real, own) = (target_of(&paths[0]), target_of(&paths[1]));
        let found = only_path(&paths, own).unwrap();
        assert_eq!(found.map(|p| target_of(&p)), Some(own));
        assert!(only_path(&paths[1..], own).unwrap().is_none());
        assert!(only_path(&paths[1..], real).is_err());
    }

    #[test]
    fn takes_the_rate_that_does_not_slow_the_device_down() {
        let usual = [24, 30, 60, 144, 240];
        assert_eq!(best_rate(usual, 60), Some(60));
        assert_eq!(best_rate(usual, 90), Some(144));
        assert_eq!(best_rate([60, 90, 144], 90), Some(90));
        // As Windows may list 59.94, and 89.98 of a phone.
        assert_eq!(best_rate([59, 144], 60), Some(59));
        assert_eq!(best_rate([24, 60], 90), Some(60));
        assert_eq!(best_rate([], 90), None);
    }

    const fn mode(width: u32, height: u32) -> Mode {
        Mode { width, height }
    }

    const MODES: [Mode; 6] = [
        mode(1920, 1080),
        mode(1280, 720),
        mode(1280, 800),
        mode(2560, 1600),
        mode(1600, 1200),
        mode(3440, 1440),
    ];

    /// These errors can get to the user as they are.
    #[test]
    fn a_failed_query_has_a_text_for_the_user() {
        let error = paths(QUERY_DISPLAY_CONFIG_FLAGS(0)).err().unwrap();
        assert_eq!(error.to_string(), NOT_READABLE);
    }

    #[test]
    fn takes_the_exact_size_in_both_directions() {
        let exact = mode(1280, 800);
        assert_eq!(
            best_mode(&MODES, (1280, 800)),
            Some((exact, Turn::Landscape))
        );
        assert_eq!(
            best_mode(&MODES, (800, 1280)),
            Some((exact, Turn::Portrait))
        );
        let long = [MODES.as_slice(), &[mode(1528, 720)]].concat();
        assert_eq!(
            best_mode(&long, (1528, 720)),
            Some((mode(1528, 720), Turn::Landscape))
        );
    }

    #[test]
    fn otherwise_leaves_the_least_black() {
        // 1528x720 is 2.12 wide. 3440x1440 is 2.39 and 1920x1080 is 1.78.
        assert_eq!(
            best_mode(&MODES, (1528, 720)),
            Some((mode(3440, 1440), Turn::Landscape))
        );
        assert_eq!(
            best_mode(&MODES, (720, 1528)),
            Some((mode(3440, 1440), Turn::Portrait))
        );
    }

    #[test]
    fn takes_the_closest_number_of_pixels_when_equally_black() {
        for (window, expected) in [
            ((1440, 900), mode(1280, 800)),
            ((2400, 1500), mode(2560, 1600)),
            ((900, 1440), mode(1280, 800)),
        ] {
            assert_eq!(best_mode(&MODES, window).unwrap().0, expected, "{window:?}");
        }
    }

    #[test]
    fn finds_nothing_without_modes() {
        assert_eq!(best_mode(&[], (1280, 800)), None);
    }

    const REAL: u32 = 1;
    const SECOND: u32 = 2;
    const VIRTUAL: u32 = 256;

    /// A path between part `source` of the desktop and the connected display `target`.
    fn path(source: u32, target: u32, active: bool) -> DISPLAYCONFIG_PATH_INFO {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.sourceInfo.id = source;
        path.targetInfo.id = target;
        path.targetInfo.targetAvailable = true.into();
        path.flags = if active { DISPLAYCONFIG_PATH_ACTIVE } else { 0 };
        path
    }

    /// As in `all_extended_except`, without the virtual display.
    fn real_are_extended(paths: &[DISPLAYCONFIG_PATH_INFO]) -> bool {
        let mut real = available(paths);
        real.retain(|target| target.id != VIRTUAL);
        are_extended(paths, &real)
    }

    #[test]
    fn real_displays_that_are_all_on_are_extended() {
        // Every display is listed with every part of the desktop that it could show.
        let one = [path(0, REAL, true), path(1, REAL, false)];
        assert!(real_are_extended(&one));
        let two = [
            path(0, REAL, true),
            path(1, REAL, false),
            path(0, SECOND, false),
            path(1, SECOND, true),
        ];
        assert!(real_are_extended(&two));
        // The same number on another graphics adapter is another part.
        let mut other_adapter = path(0, SECOND, true);
        other_adapter.sourceInfo.adapterId.LowPart = 1;
        assert!(real_are_extended(&[path(0, REAL, true), other_adapter]));
    }

    #[test]
    fn only_a_display_that_is_connected_and_not_virtual_is_a_monitor() {
        let has = |paths: &[_]| has_real(paths, |target| target.id == VIRTUAL);
        assert!(!has(&[]));
        assert!(!has(&[path(0, VIRTUAL, true)]));
        let mut unplugged = path(0, REAL, false);
        unplugged.targetInfo.targetAvailable = false.into();
        assert!(!has(&[unplugged, path(0, VIRTUAL, true)]));
        // That of another program.
        let mut other = path(0, SECOND, true);
        other.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL;
        assert!(!has(&[other]));
        // One that is switched off can be switched on again.
        assert!(has(&[path(0, REAL, false), path(1, VIRTUAL, true)]));
        assert!(has(&[path(0, REAL, true), other]));
    }

    #[test]
    #[ignore = "needs a monitor"]
    fn finds_the_monitor_of_this_pc() {
        let start = std::time::Instant::now();
        for _ in 0..20 {
            assert_eq!(has_monitor(), Some(true));
            assert!(!crate::asleep::are_asleep());
        }
        println!("a look takes {:?}", start.elapsed() / 20);
    }

    #[test]
    fn mirrored_or_unused_real_displays_are_not_extended() {
        let mirrored = [path(0, REAL, true), path(0, SECOND, true)];
        assert!(!real_are_extended(&mirrored));
        let one_off = [
            path(0, REAL, true),
            path(0, SECOND, false),
            path(1, SECOND, false),
        ];
        assert!(!real_are_extended(&one_off));
    }

    #[test]
    fn virtual_and_absent_displays_do_not_matter() {
        let not_on_yet = [path(0, REAL, true), path(1, VIRTUAL, false)];
        assert!(real_are_extended(&not_on_yet));
        let mirrored = [path(0, REAL, true), path(0, VIRTUAL, true)];
        assert!(real_are_extended(&mirrored));
        let mut absent = path(1, SECOND, false);
        absent.targetInfo.targetAvailable = false.into();
        assert!(real_are_extended(&[path(0, REAL, true), absent]));
    }
}
