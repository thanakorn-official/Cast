//! Makes sure that the program runs only once. Two copies would end each other's sessions.

use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::HSTRING;

/// As long as this exists, no other can be claimed under the same name. Windows also ends it
/// when the program crashes.
pub struct Instance {
    _mutex: OwnedHandle,
}

impl Instance {
    /// `None` if there is one already, in this program or in another.
    pub fn claim(name: &str) -> Option<Instance> {
        // Two copies can be tried out on one PC, as if they were on two.
        #[cfg(debug_assertions)]
        let name = &match std::env::var("CASTNOAH_NAME") {
            Ok(copy) => format!("{name}.{copy}"),
            Err(_) => name.into(),
        };
        let name = HSTRING::from(name);
        // Only whether it exists matters; nobody waits for it or owns it. Creating it fails
        // if it belongs to a copy that runs as administrator.
        let mutex = unsafe { CreateMutexW(None, false, &name) }.ok()?;
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: the handle is new, and nobody else closes it.
        let mutex = unsafe { OwnedHandle::from_raw_handle(mutex.0) };
        (!existed).then_some(Instance { _mutex: mutex })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_be_claimed_once_at_a_time() {
        let name = r"Local\CastNoah test of single instance";
        let first = Instance::claim(name).expect("nobody else has it");
        assert!(Instance::claim(name).is_none());
        // A failed attempt changes nothing.
        assert!(Instance::claim(name).is_none());
        assert!(Instance::claim(r"Local\CastNoah test of another name").is_some());
        drop(first);
        assert!(Instance::claim(name).is_some());
    }
}
