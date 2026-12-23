//! Waiting for a moment or for news, whichever comes first.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Instant;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::*;

/// The waits of the standard library that can be interrupted are up to 16 ms late, a whole
/// frame. This one is precise.
pub struct Alarm {
    /// Set by `ring`, and reset by the wait that it ends.
    rung: OwnedHandle,
    timer: OwnedHandle,
}

impl Alarm {
    pub fn new() -> windows::core::Result<Alarm> {
        // SAFETY: both handles are new, and nobody else closes them.
        unsafe {
            let rung = CreateEventW(None, false, false, None)?;
            let rung = OwnedHandle::from_raw_handle(rung.0);
            let timer = CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )?;
            let timer = OwnedHandle::from_raw_handle(timer.0);
            Ok(Alarm { rung, timer })
        }
    }

    /// Ends the wait of another thread, or its next one if it is not waiting now.
    pub fn ring(&self) {
        // Cannot fail: the handle is valid.
        _ = unsafe { SetEvent(HANDLE(self.rung.as_raw_handle())) };
    }

    /// Returns at `deadline`, or earlier after a `ring`. Only one thread may wait.
    pub fn wait_until(&self, deadline: Instant) -> windows::core::Result<()> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        // In units of 100 ns, and negative because it is not a time of day.
        let due = -(left.as_nanos().div_ceil(100) as i64);
        let timer = HANDLE(self.timer.as_raw_handle());
        unsafe {
            SetWaitableTimer(timer, &due, 0, None, None, false)?;
            let handles = [HANDLE(self.rung.as_raw_handle()), timer];
            WaitForMultipleObjects(&handles, false, INFINITE);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn waits_precisely() {
        let alarm = Alarm::new().unwrap();
        let mut late = Vec::new();
        for _ in 0..20 {
            let deadline = Instant::now() + Duration::from_millis(3);
            alarm.wait_until(deadline).unwrap();
            assert!(Instant::now() >= deadline);
            late.push(deadline.elapsed());
        }
        late.sort();
        // Half of them: other programs may take the processor away at times.
        assert!(late[10] < Duration::from_millis(2), "{late:?}");
    }

    #[test]
    fn a_ring_ends_the_wait_even_if_it_comes_first() {
        let alarm = Alarm::new().unwrap();
        let start = Instant::now();
        let hour = start + Duration::from_secs(3600);
        alarm.ring();
        alarm.wait_until(hour).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                alarm.ring();
            });
            alarm.wait_until(hour).unwrap();
        });
        assert!(start.elapsed() >= Duration::from_millis(30));
        // Used up: this one runs to its end.
        let deadline = Instant::now() + Duration::from_millis(20);
        alarm.wait_until(deadline).unwrap();
        assert!(Instant::now() >= deadline);
    }
}
