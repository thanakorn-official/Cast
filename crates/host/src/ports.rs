//! Which ports of this PC somebody listens on, and what to do about calls to one of the others.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

/// How often the table may grow while it is read.
const ATTEMPTS: u32 = 5;

/// Whether a program waits for calls on `port`. Calling it would tell as well, but Windows
/// takes 2 s to refuse a call. `None` if Windows does not say.
pub fn is_listened_on(port: u16) -> Option<bool> {
    let v4 = local_ports::<MIB_TCPROW_OWNER_PID>(
        AF_INET.0.into(),
        std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table),
        |row| row.dwLocalPort,
    )?;
    let v6 = local_ports::<MIB_TCP6ROW_OWNER_PID>(
        AF_INET6.0.into(),
        std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
        |row| row.dwLocalPort,
    )?;
    Some(v4.contains(&port) || v6.contains(&port))
}

/// The ports in the table of `family`, whose rows begin at `offset`.
fn local_ports<Row: Copy>(family: u32, offset: usize, port: fn(&Row) -> u32) -> Option<Vec<u16>> {
    let mut size = 0;
    for _ in 0..ATTEMPTS {
        // In whole numbers of 8 bytes, so that the rows are where they may be read from.
        let mut table = vec![0u64; (size as usize).div_ceil(8)];
        let start = (size > 0).then(|| table.as_mut_ptr().cast());
        let kind = TCP_TABLE_OWNER_PID_LISTENER;
        let result = unsafe { GetExtendedTcpTable(start, &mut size, false, family, kind, 0) };
        if result == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        if result != NO_ERROR.0 || start.is_none() {
            return None;
        }
        let bytes = table.len() * 8;
        let start = table.as_ptr().cast::<u8>();
        // SAFETY: the table begins with the number of rows, and is as long as `bytes`.
        let count = unsafe { start.cast::<u32>().read() } as usize;
        let fits = (bytes - offset) / size_of::<Row>();
        let row = |i| unsafe { start.add(offset).cast::<Row>().add(i).read_unaligned() };
        // The port is in the first two bytes, the higher one first.
        let ports = (0..count.min(fits)).map(|i| u16::from_be(port(&row(i)) as u16));
        return Some(ports.collect());
    }
    None
}

/// Takes the calls on a port of this PC and hangs up at once, until this is dropped.
///
/// `adb` does nothing else while it calls a port for a device. Windows takes 2 s to refuse each
/// call to a port that nobody listens on, so a page that calls again and again stops `adb`
/// altogether: not even `adb devices` gets an answer. An answered call takes no time.
pub struct Door {
    port: u16,
    closing: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Door {
    /// `None` if another program has the port.
    pub fn open(port: u16) -> Option<Door> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let closing = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let closing = closing.clone();
            move || {
                for call in listener.incoming() {
                    drop(call);
                    if closing.load(SeqCst) {
                        break;
                    }
                }
            }
        });
        Some(Door {
            port,
            closing,
            thread: Some(thread),
        })
    }
}

impl Drop for Door {
    /// The port is free again after this.
    fn drop(&mut self) {
        self.closing.store(true, SeqCst);
        // One more call, so that the thread looks.
        let called = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        if let (Ok(_), Some(thread)) = (called, self.thread.take()) {
            _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    #[test]
    fn a_door_hangs_up_at_once_and_leaves_the_port_free() {
        let door = Door::open(0).unwrap();
        let port = door.port;
        assert!(Door::open(port).is_none(), "somebody else has it");
        let start = Instant::now();
        for _ in 0..50 {
            let mut call = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            // Nothing, or an error because it was hung up.
            assert!(!call.read(&mut [0]).is_ok_and(|n| n > 0));
        }
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(door);
        assert_eq!(is_listened_on(port), Some(false));
        drop(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap());
    }

    #[test]
    fn finds_who_listens_and_who_has_stopped() {
        for address in ["127.0.0.1:0", "0.0.0.0:0", "[::1]:0"] {
            let listener = TcpListener::bind(address).unwrap();
            let port = listener.local_addr().unwrap().port();
            assert_eq!(is_listened_on(port), Some(true), "{address}");
            drop(listener);
            assert_eq!(is_listened_on(port), Some(false), "{address}");
        }
    }
}
