//! Whether Windows has switched the monitors off to save power. Some of them look
//! disconnected then.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use castnoah_share::desk::wake_screens;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    POWERBROADCAST_SETTING, PowerSettingRegisterNotification, SetThreadExecutionState,
};
use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE};
use windows::core::GUID;

/// `GUID_CONSOLE_DISPLAY_STATE`, whose value is 0 while they are off.
const DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

/// Keeps the PC and its screens on. For the thread that it was made on.
pub(crate) struct Awake(PhantomData<*const ()>);

impl Awake {
    pub fn begin() -> Awake {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)
        };
        if are_asleep() {
            wake_screens();
        }
        Awake(PhantomData)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

static ASLEEP: AtomicBool = AtomicBool::new(false);

/// `false` if Windows does not say.
pub fn are_asleep() -> bool {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        // Windows copies it, but takes a pointer that could also be written to.
        let mut recipient = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(changed),
            ..Default::default()
        };
        // Kept until the program ends. Windows calls back at once with the state as it is.
        let mut registration = std::ptr::null_mut();
        let result = unsafe {
            PowerSettingRegisterNotification(
                &DISPLAY_STATE,
                DEVICE_NOTIFY_CALLBACK,
                HANDLE((&raw mut recipient).cast()),
                &mut registration,
            )
        };
        if let Err(e) = result.ok() {
            eprintln!("cannot tell whether the monitors are asleep: {e}");
        }
    });
    ASLEEP.load(SeqCst)
}

unsafe extern "system" fn changed(_: *const c_void, event: u32, setting: *const c_void) -> u32 {
    if event == PBT_POWERSETTINGCHANGE && !setting.is_null() {
        // SAFETY: this is what comes with that event, for as long as this function runs.
        let setting = unsafe { &*setting.cast::<POWERBROADCAST_SETTING>() };
        if setting.PowerSetting == DISPLAY_STATE {
            ASLEEP.store(setting.Data[0] == 0, SeqCst);
        }
    }
    0
}
