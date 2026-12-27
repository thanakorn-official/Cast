//! Waits that end early when nobody needs what is waited for any more.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);

/// Shared by a session and everything in it that waits. The default lasts for ever.
#[derive(Clone, Default)]
pub struct Patience {
    /// The session was asked to stop. Only this decides that it ends without a message.
    stop: Arc<AtomicBool>,
    /// The connection to the device has ended.
    lost: Arc<AtomicBool>,
}

/// Why a wait ended early. The user gets to read something else instead.
#[derive(Debug, PartialEq, Eq)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        crate::words::Words("หยุดก่อนจะเสร็จ", "stopped before it was done").fmt(f)
    }
}

impl std::error::Error for Interrupted {}

impl Patience {
    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }

    pub(crate) fn lose_device(&self) {
        self.lost.store(true, SeqCst);
    }

    pub fn is_over(&self) -> bool {
        self.is_stopped() || self.lost.load(SeqCst)
    }

    pub fn check(&self) -> Result<(), Interrupted> {
        if self.is_over() {
            Err(Interrupted)
        } else {
            Ok(())
        }
    }

    pub fn sleep(&self, duration: Duration) -> Result<(), Interrupted> {
        let deadline = Instant::now() + duration;
        loop {
            self.check()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(POLL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn sleeps_as_long_as_asked() {
        let start = Instant::now();
        assert_eq!(
            Patience::default().sleep(Duration::from_millis(120)),
            Ok(())
        );
        let slept = start.elapsed();
        assert!((120..200).contains(&slept.as_millis()), "{slept:?}");
    }

    #[test]
    fn a_stop_or_a_lost_device_ends_every_sleep() {
        for end in [Patience::stop, Patience::lose_device] {
            let patience = Patience::default();
            let other = patience.clone();
            let start = Instant::now();
            thread::scope(|scope| {
                scope.spawn(|| {
                    thread::sleep(Duration::from_millis(80));
                    end(&other);
                });
                assert_eq!(patience.sleep(MINUTE), Err(Interrupted));
            });
            assert!(start.elapsed() < Duration::from_millis(250));
            // The next one does not even begin.
            assert_eq!(patience.sleep(Duration::ZERO), Err(Interrupted));
            assert_eq!(patience.check(), Err(Interrupted));
        }
    }

    #[test]
    fn a_lost_device_is_no_stop() {
        let patience = Patience::default();
        patience.lose_device();
        assert!(patience.is_over());
        assert!(!patience.is_stopped());
    }
}
