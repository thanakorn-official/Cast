//! A connection of its own between a program here and one on another PC, such as for the picture of a screen. To
//! both programs it is an ordinary connection within their PC; what goes over the network is encrypted.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use crate::link::{PART, Reader, Writer};
use crate::wire::{Closed, Id, Message, Place, Ticket};

const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// What waits between the program and the network. More would only make a picture late.
const PARTS: usize = 2;
/// Git may work for a while before it takes more. That the other PC is gone is noticed sooner, by its silence.
const SLOW: Duration = Duration::from_secs(600);

/// Somebody at the door, who has shown to have the key.
pub struct Visitor {
    pub id: Id,
    pub to: Place,
    pub(crate) reader: Reader,
    pub(crate) writer: Writer,
}

impl Visitor {
    /// Lets it in. What it is told and asks is on the connection that this returns.
    pub fn welcome(self) -> io::Result<TcpStream> {
        let (inside, outside) = pair()?;
        self.lead_to(outside)?;
        Ok(inside)
    }

    /// Lets it in to a program that has a connection already.
    pub fn lead_to(mut self, program: TcpStream) -> io::Result<()> {
        self.writer.write(&[Message::Welcome])?;
        join(self.reader, self.writer, program, self.to)
    }

    pub fn refuse(mut self, why: Closed) {
        // It learns nothing if it is gone.
        _ = self.writer.write(&[Message::Refused(why)]);
        _ = self.writer.stream().shutdown(Shutdown::Write);
        // It hangs up when it has read that. Closing first could take the answer back.
        _ = self.reader.read();
    }
}

/// Let in by another PC.
pub struct Within {
    reader: Reader,
    writer: Writer,
    to: Place,
}

impl Within {
    pub fn lead_to(self, program: TcpStream) -> io::Result<()> {
        join(self.reader, self.writer, program, self.to)
    }
}

/// Asks to be let in at the other end of a connection.
pub(crate) fn knock(
    (mut reader, mut writer): (Reader, Writer),
    me: Id,
    to: Place,
) -> Result<Within, Closed> {
    let ticket = Ticket::default();
    let asked = writer.write(&[Message::Visit { id: me, to, ticket }]);
    asked.map_err(|_| Closed::Away)?;
    loop {
        match reader.read() {
            Ok(Message::Welcome) => return Ok(Within { reader, writer, to }),
            Ok(Message::Refused(why)) => return Err(why),
            // It says who it is, too.
            Ok(_) => {}
            Err(_) => return Err(Closed::Away),
        }
    }
}

/// Both ends of a connection within this PC.
pub fn pair() -> io::Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let one = TcpStream::connect(listener.local_addr()?)?;
    let is_ours = one.local_addr()?;
    // Any program of this PC could have been quicker.
    let other = loop {
        let (stream, from) = listener.accept()?;
        if from == is_ours {
            break stream;
        }
    };
    one.set_nodelay(true)?;
    other.set_nodelay(true)?;
    Ok((one, other))
}

/// Carries everything between the program and the other PC, until both have said all.
fn join(
    reader: Reader,
    writer: Writer,
    program: TcpStream,
    to: Place,
) -> io::Result<()> {
    if to == Place::Projects {
        writer.stream().set_write_timeout(Some(SLOW))?;
    }
    program.set_read_timeout(None)?;
    program.set_write_timeout(None)?;
    let (parts, to_send) = sync_channel(PARTS);
    let (from, back) = (program.try_clone()?, program.try_clone()?);
    thread::spawn(move || collect(from, &parts));
    thread::spawn(move || send(writer, &to_send, &back));
    thread::spawn(move || receive(reader, program));
    Ok(())
}

fn collect(mut program: TcpStream, parts: &SyncSender<Vec<u8>>) {
    let mut buffer = vec![0; PART];
    while let Ok(length @ 1..) = program.read(&mut buffer) {
        if parts.send(buffer[..length].to_vec()).is_err() {
            return;
        }
    }
}

fn send(mut writer: Writer, parts: &Receiver<Vec<u8>>, program: &TcpStream) {
    loop {
        // Nothing also has to be said now and then: silence means that this PC is gone.
        let part = match parts.recv_timeout(ALIVE_EVERY) {
            Ok(part) => part,
            Err(RecvTimeoutError::Timeout) => Vec::new(),
            Err(RecvTimeoutError::Disconnected) => {
                _ = writer.stream().shutdown(Shutdown::Write);
                return;
            }
        };
        if writer.write_part(&part).is_err() {
            _ = program.shutdown(Shutdown::Both);
            _ = writer.stream().shutdown(Shutdown::Both);
            return;
        }
    }
}

fn receive(mut reader: Reader, mut program: TcpStream) {
    let mut buffer = vec![0; PART];
    loop {
        match reader.read_part(&mut buffer) {
            Ok(length) => {
                if program.write_all(&buffer[..length]).is_err() {
                    _ = reader.stream().shutdown(Shutdown::Both);
                    return;
                }
            }
            // The other program has said all.
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                _ = program.shutdown(Shutdown::Write);
                return;
            }
            Err(_) => {
                _ = program.shutdown(Shutdown::Both);
                return;
            }
        }
    }
}
