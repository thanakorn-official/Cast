//! The connection to the PC.

use std::io::{self, BufReader, BufWriter, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use android_activity::AndroidAppWaker;
use castnoah_proto::{Message, read_message, write_message};

/// Messages to the PC are tiny, so one that has to wait this long is never sent.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// Closes when dropped.
pub struct Connection {
    writer: BufWriter<TcpStream>,
    incoming: Receiver<io::Result<Message>>,
}

impl Connection {
    /// Connects to the PC, through `adb reverse`. `waker` is called whenever `receive`
    /// has something new.
    pub fn open(port: u16, waker: AndroidAppWaker) -> io::Result<Connection> {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let (sender, incoming) = mpsc::channel();
        // Ends when the stream is shut down, or when nobody listens any more. The PC
        // waits for acknowledgements, so the channel holds only a few frames.
        thread::Builder::new()
            .name("network".into())
            .spawn(move || {
                loop {
                    let message = read_message(&mut reader);
                    let last = message.is_err();
                    if sender.send(message).is_err() {
                        break;
                    }
                    waker.wake();
                    if last {
                        break;
                    }
                }
            })?;
        Ok(Connection {
            writer: BufWriter::new(stream),
            incoming,
        })
    }

    pub fn send(&mut self, message: &Message) -> io::Result<()> {
        write_message(&mut self.writer, message)?;
        self.writer.flush()
    }

    /// The next message that has arrived, without waiting for one. Fails once the
    /// connection is lost.
    pub fn receive(&self) -> io::Result<Option<Message>> {
        self.incoming.try_recv().ok().transpose()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Also stops the reader. An error means that the PC closed it first.
        _ = self.writer.get_ref().shutdown(Shutdown::Both);
    }
}
