//! Opens the real windows for another PC on this one, for a look at them.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use castnoah_host::session::{ScreenMode, Session, SessionState};
use castnoah_host::sign::{Says, Sign};
use castnoah_host::watch::Watch;
use castnoah_share::wire::Closed;

fn seconds() -> Duration {
    let given = std::env::var("LOOK_SECONDS").ok();
    Duration::from_secs(given.and_then(|n| n.parse().ok()).unwrap_or(2))
}

/// The mouse and the keyboard of this PC are left alone.
#[test]
#[ignore = "opens a window, and needs a screen and a graphics card"]
fn a_screen_is_seen_in_the_window() {
    let (sender, sessions) = channel();
    let dial = move || {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Closed::Away)?;
        let address = listener.local_addr().map_err(|_| Closed::Away)?;
        let there = TcpStream::connect(address).map_err(|_| Closed::Away)?;
        let (here, _) = listener.accept().map_err(|_| Closed::Away)?;
        let session = Session::for_pc(here, ScreenMode::Mirror, Arc::default());
        _ = sender.send(session);
        Ok(there)
    };
    let may_steer = Arc::new(AtomicBool::new(false));
    let watch = Watch::open("PC-TWO".into(), Arc::new(dial), may_steer, || {}).unwrap();
    let session = sessions.recv_timeout(Duration::from_secs(5)).unwrap();
    thread::sleep(seconds());
    assert!(watch.is_open());
    assert_eq!(session.state(), SessionState::Streaming);
    let stats = session.stats();
    println!("{stats:?}");
    drop(watch);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(session.state(), SessionState::Ended(None));
}

#[test]
#[ignore = "opens a window"]
fn a_window_says_why_there_is_nothing_to_see() {
    let dial = || Err(Closed::NotAllowed);
    let watch = Watch::open("PC-TWO".into(), Arc::new(dial), Arc::default(), || {}).unwrap();
    thread::sleep(seconds());
    assert!(watch.is_open());
}

#[test]
#[ignore = "opens a window"]
fn a_sign_says_who_looks() {
    let sign = Sign::put_up(Says::who_looks(&["PC-TWO".into()]), |_| {}).unwrap();
    thread::sleep(seconds());
    drop(sign);
}

#[test]
#[ignore = "opens a window"]
fn a_sign_warns() {
    let says = Says {
        text: "เมาส์จาก PC-TWO ใช้กับโปรแกรมนี้ไม่ได้ เพราะเปิดแบบผู้ดูแลระบบ".into(),
        button: Some("ให้สิทธิ์ Cast"),
        warns: true,
    };
    let sign = Sign::put_up(says, |_| {}).unwrap();
    thread::sleep(seconds());
    drop(sign);
}
