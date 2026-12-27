//! Messages exchanged between the CastNoah host (PC) and the Android app.
//!
//! Wire format: type `u8`, payload length `u32` little-endian, then the payload:
//! the fields in declaration order, integers little-endian, booleans as one
//! byte (0 or 1). `Frame::data`, `Touch::fingers` and `Failed::text` are not
//! length-prefixed; they are the rest of the payload.

pub mod viewer;

use std::io::{self, Read, Write};

/// Protocol version carried by [`Message::Hello`].
pub const VERSION: u16 = 4;
/// Largest payload either side may send.
pub const MAX_PAYLOAD: usize = 8 * 1024 * 1024;
/// Most fingers in one [`Message::Touch`].
pub const MAX_FINGERS: usize = 10;

/// A finger on the window. Its position is in 65536ths of the window's width and height,
/// from the top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finger {
    /// Stays the same until the finger is lifted.
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Android -> PC.
    Hello {
        version: u16,
        token: [u8; 16],
        width: u32,
        height: u32,
        /// How often the device can show another picture in a second.
        hz: u32,
    },
    /// Android -> PC. Also sent when coming back from `Pause`.
    Resize {
        width: u32,
        height: u32,
    },
    /// Android -> PC.
    Pause,
    /// The frame has been queued into the decoder.
    Ack {
        seq: u32,
    },
    /// The frame has been released for display.
    Rendered {
        seq: u32,
        device_us: u64,
    },
    /// PC -> Android, before the first frame of every size.
    Start {
        width: u32,
        height: u32,
        fps: u32,
    },
    Frame {
        seq: u32,
        keyframe: bool,
        data: Vec<u8>,
    },
    Ping {
        host_us: u64,
    },
    Pong {
        host_us: u64,
        device_us: u64,
    },
    /// Android -> PC, whenever a finger comes, moves or goes.
    Touch {
        /// The fingers that are gone were not lifted: Android has taken the touch away.
        cancelled: bool,
        /// All that are there now.
        fingers: Vec<Finger>,
    },
    /// From another PC that shows the screen: the pointer, in 65536ths of the picture.
    Pointer {
        x: u16,
        y: u16,
    },
    /// 0 left, 1 right, 2 middle, 3 and 4 the ones at the side.
    Button {
        button: u8,
        down: bool,
    },
    Wheel {
        sideways: bool,
        delta: i16,
    },
    Key {
        /// Windows' name for it, which some keys have instead of a place.
        vk: u16,
        /// Its place on the keyboard: the other PC may have another language.
        scan: u16,
        extended: bool,
        down: bool,
    },
    /// To another PC: why nothing more will come, in words for its user.
    Failed {
        text: String,
    },
}

// Type bytes on the wire.
const HELLO: u8 = 1;
const RESIZE: u8 = 2;
const PAUSE: u8 = 3;
const ACK: u8 = 4;
const RENDERED: u8 = 5;
const START: u8 = 6;
const FRAME: u8 = 7;
const PING: u8 = 8;
const PONG: u8 = 9;
const TOUCH: u8 = 10;
const POINTER: u8 = 11;
const BUTTON: u8 = 12;
const WHEEL: u8 = 13;
const KEY: u8 = 14;
const FAILED: u8 = 15;

/// Type byte and payload length.
const HEADER_LEN: usize = 5;

/// Parses the token of [`Message::Hello`] from the 32 hex digits it is passed as when
/// the app is launched.
pub fn parse_token(text: &str) -> Option<[u8; 16]> {
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    let mut token = [0; 16];
    if pairs.len() != token.len() {
        return None;
    }
    for (byte, &[high, low]) in token.iter_mut().zip(pairs) {
        *byte = digit(high)? << 4 | digit(low)?;
    }
    Some(token)
}

/// Writes one message. Does not flush.
///
/// Fails with `InvalidInput`, writing nothing, if the payload would exceed
/// [`MAX_PAYLOAD`].
pub fn write_message(w: &mut impl Write, m: &Message) -> io::Result<()> {
    // Everything but frame data is collected here, after room for the header.
    let mut head = vec![0; HEADER_LEN];
    let mut data: &[u8] = &[];
    let kind = match m {
        Message::Hello {
            version,
            token,
            width,
            height,
            hz,
        } => {
            head.extend_from_slice(&version.to_le_bytes());
            head.extend_from_slice(token);
            head.extend_from_slice(&width.to_le_bytes());
            head.extend_from_slice(&height.to_le_bytes());
            head.extend_from_slice(&hz.to_le_bytes());
            HELLO
        }
        Message::Resize { width, height } => {
            head.extend_from_slice(&width.to_le_bytes());
            head.extend_from_slice(&height.to_le_bytes());
            RESIZE
        }
        Message::Pause => PAUSE,
        Message::Ack { seq } => {
            head.extend_from_slice(&seq.to_le_bytes());
            ACK
        }
        Message::Rendered { seq, device_us } => {
            head.extend_from_slice(&seq.to_le_bytes());
            head.extend_from_slice(&device_us.to_le_bytes());
            RENDERED
        }
        Message::Start { width, height, fps } => {
            head.extend_from_slice(&width.to_le_bytes());
            head.extend_from_slice(&height.to_le_bytes());
            head.extend_from_slice(&fps.to_le_bytes());
            START
        }
        Message::Frame {
            seq,
            keyframe,
            data: frame,
        } => {
            head.extend_from_slice(&seq.to_le_bytes());
            head.push(u8::from(*keyframe));
            data = frame;
            FRAME
        }
        Message::Ping { host_us } => {
            head.extend_from_slice(&host_us.to_le_bytes());
            PING
        }
        Message::Pong { host_us, device_us } => {
            head.extend_from_slice(&host_us.to_le_bytes());
            head.extend_from_slice(&device_us.to_le_bytes());
            PONG
        }
        Message::Touch { cancelled, fingers } => {
            head.push(u8::from(*cancelled));
            for Finger { id, x, y } in fingers {
                head.push(*id);
                head.extend_from_slice(&x.to_le_bytes());
                head.extend_from_slice(&y.to_le_bytes());
            }
            TOUCH
        }
        Message::Pointer { x, y } => {
            head.extend_from_slice(&x.to_le_bytes());
            head.extend_from_slice(&y.to_le_bytes());
            POINTER
        }
        Message::Button { button, down } => {
            head.extend_from_slice(&[*button, u8::from(*down)]);
            BUTTON
        }
        Message::Wheel { sideways, delta } => {
            head.push(u8::from(*sideways));
            head.extend_from_slice(&delta.to_le_bytes());
            WHEEL
        }
        Message::Key {
            vk,
            scan,
            extended,
            down,
        } => {
            head.extend_from_slice(&vk.to_le_bytes());
            head.extend_from_slice(&scan.to_le_bytes());
            head.extend_from_slice(&[u8::from(*extended), u8::from(*down)]);
            KEY
        }
        Message::Failed { text } => {
            data = text.as_bytes();
            FAILED
        }
    };

    let len = head.len() - HEADER_LEN + data.len();
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload exceeds MAX_PAYLOAD",
        ));
    }
    head[0] = kind;
    head[1..HEADER_LEN].copy_from_slice(&(len as u32).to_le_bytes());

    w.write_all(&head)?;
    w.write_all(data)
}

/// Reads one message, blocking until it is complete.
///
/// Fails with `UnexpectedEof` if the stream ends first, and with `InvalidData`
/// if the bytes are not a valid message.
pub fn read_message(r: &mut impl Read) -> io::Result<Message> {
    let mut header = [0; HEADER_LEN];
    r.read_exact(&mut header)?;
    let [kind, len @ ..] = header;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_PAYLOAD {
        return Err(invalid_data("payload exceeds MAX_PAYLOAD"));
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload)?;

    let mut p = Payload(&payload);
    // Struct fields are evaluated as written, which is the wire order.
    let message = match kind {
        HELLO => Message::Hello {
            version: u16::from_le_bytes(p.take()?),
            token: p.take()?,
            width: p.u32()?,
            height: p.u32()?,
            hz: p.u32()?,
        },
        RESIZE => Message::Resize {
            width: p.u32()?,
            height: p.u32()?,
        },
        PAUSE => Message::Pause,
        ACK => Message::Ack { seq: p.u32()? },
        RENDERED => Message::Rendered {
            seq: p.u32()?,
            device_us: p.u64()?,
        },
        START => Message::Start {
            width: p.u32()?,
            height: p.u32()?,
            fps: p.u32()?,
        },
        FRAME => {
            let seq = p.u32()?;
            let keyframe = p.bool()?;
            // Reuse the payload buffer for the data instead of allocating.
            let fixed = len - p.0.len();
            payload.drain(..fixed);
            return Ok(Message::Frame {
                seq,
                keyframe,
                data: payload,
            });
        }
        PING => Message::Ping { host_us: p.u64()? },
        PONG => Message::Pong {
            host_us: p.u64()?,
            device_us: p.u64()?,
        },
        TOUCH => {
            let cancelled = p.bool()?;
            let mut fingers = Vec::new();
            while !p.0.is_empty() {
                if fingers.len() == MAX_FINGERS {
                    return Err(invalid_data("too many fingers"));
                }
                let [id] = p.take()?;
                let x = u16::from_le_bytes(p.take()?);
                let y = u16::from_le_bytes(p.take()?);
                fingers.push(Finger { id, x, y });
            }
            Message::Touch { cancelled, fingers }
        }
        POINTER => Message::Pointer {
            x: u16::from_le_bytes(p.take()?),
            y: u16::from_le_bytes(p.take()?),
        },
        BUTTON => {
            let [button] = p.take()?;
            if button > 4 {
                return Err(invalid_data("no such button"));
            }
            let down = p.bool()?;
            Message::Button { button, down }
        }
        WHEEL => Message::Wheel {
            sideways: p.bool()?,
            delta: i16::from_le_bytes(p.take()?),
        },
        KEY => Message::Key {
            vk: u16::from_le_bytes(p.take()?),
            scan: u16::from_le_bytes(p.take()?),
            extended: p.bool()?,
            down: p.bool()?,
        },
        FAILED => {
            let text = String::from_utf8(payload);
            let text = text.map_err(|_| invalid_data("not a text"))?;
            return Ok(Message::Failed { text });
        }
        _ => return Err(invalid_data("unknown message type")),
    };
    if !p.0.is_empty() {
        return Err(invalid_data("trailing bytes in payload"));
    }
    Ok(message)
}

fn invalid_data(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// The not yet decoded part of a payload.
struct Payload<'a>(&'a [u8]);

impl Payload<'_> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (field, rest) = self
            .0
            .split_first_chunk()
            .ok_or_else(|| invalid_data("payload too short"))?;
        self.0 = rest;
        Ok(*field)
    }

    fn u32(&mut self) -> io::Result<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> io::Result<u64> {
        self.take().map(u64::from_le_bytes)
    }

    fn bool(&mut self) -> io::Result<bool> {
        match self.take()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid_data("boolean is not 0 or 1")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn parses_only_32_hex_digits_as_a_token() {
        let token = std::array::from_fn(|i| i as u8 * 0x11);
        assert_eq!(parse_token("00112233445566778899aAbBcCdDeEfF"), Some(token));
        for bad in [
            "",
            "00112233445566778899aabbccddeef",
            "00112233445566778899aabbccddeeff0",
            "00112233445566778899aabbccddeefg",
            "+0112233445566778899aabbccddeeff",
            "é0112233445566778899aabbccddeef",
        ] {
            assert_eq!(parse_token(bad), None, "{bad}");
        }
    }

    fn every_variant() -> Vec<Message> {
        vec![
            Message::Hello {
                version: VERSION,
                token: std::array::from_fn(|i| i as u8),
                width: 2400,
                height: 1080,
                hz: 90,
            },
            Message::Resize {
                width: 1080,
                height: 2400,
            },
            Message::Pause,
            Message::Ack { seq: u32::MAX },
            Message::Rendered {
                seq: 7,
                device_us: u64::MAX - 1,
            },
            Message::Start {
                width: 1920,
                height: 1080,
                fps: 60,
            },
            Message::Frame {
                seq: 1,
                keyframe: true,
                data: vec![0, 0, 0, 1, 0x65],
            },
            Message::Frame {
                seq: 2,
                keyframe: false,
                data: Vec::new(),
            },
            Message::Ping { host_us: 123 },
            Message::Pong {
                host_us: 123,
                device_us: 456,
            },
            Message::Touch {
                cancelled: false,
                fingers: vec![finger(0, 0, 65535), finger(255, 0x0102, 0x0304)],
            },
            Message::Touch {
                cancelled: true,
                fingers: vec![],
            },
            Message::Pointer { x: 1, y: 0xfffe },
            Message::Button {
                button: 4,
                down: true,
            },
            Message::Wheel {
                sideways: true,
                delta: -120,
            },
            Message::Key {
                vk: 0x41,
                scan: 0x1e,
                extended: false,
                down: true,
            },
            Message::Failed {
                text: "ไม่มีจอ".into(),
            },
        ]
    }

    fn finger(id: u8, x: u16, y: u16) -> Finger {
        Finger { id, x, y }
    }

    fn encode(m: &Message) -> Vec<u8> {
        let mut out = Vec::new();
        write_message(&mut out, m).unwrap();
        out
    }

    /// A message with an arbitrary type byte and payload.
    fn raw(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn read_error(bytes: &[u8]) -> ErrorKind {
        read_message(&mut &bytes[..]).unwrap_err().kind()
    }

    /// Returns at most one byte per read, like a badly fragmented stream.
    struct OneByte<'a>(&'a [u8]);

    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn round_trips_every_variant() {
        let messages = every_variant();
        let stream: Vec<u8> = messages.iter().flat_map(encode).collect();
        let mut r = &stream[..];
        for expected in &messages {
            assert_eq!(&read_message(&mut r).unwrap(), expected);
        }
        assert!(r.is_empty());
    }

    #[test]
    fn writes_little_endian_fields_in_order() {
        let frame = Message::Frame {
            seq: 0x0403_0201,
            keyframe: true,
            data: vec![0xaa, 0xbb],
        };
        assert_eq!(encode(&frame), [7, 7, 0, 0, 0, 1, 2, 3, 4, 1, 0xaa, 0xbb]);
    }

    #[test]
    fn reads_across_split_packets() {
        let messages = every_variant();
        let stream: Vec<u8> = messages.iter().flat_map(encode).collect();
        let mut r = OneByte(&stream);
        for expected in &messages {
            assert_eq!(&read_message(&mut r).unwrap(), expected);
        }
    }

    #[test]
    fn rejects_oversized_length() {
        // Header only: InvalidData (not UnexpectedEof) shows that the length
        // is rejected before any attempt to read, or make room for, a payload.
        for len in [MAX_PAYLOAD as u32 + 1, u32::MAX] {
            let mut header = vec![7];
            header.extend_from_slice(&len.to_le_bytes());
            assert_eq!(read_error(&header), ErrorKind::InvalidData);
        }
    }

    #[test]
    fn payload_limit_is_inclusive() {
        // 5 bytes of the payload are `seq` and `keyframe`.
        let largest = Message::Frame {
            seq: 1,
            keyframe: false,
            data: vec![0x5a; MAX_PAYLOAD - 5],
        };
        assert_eq!(read_message(&mut &encode(&largest)[..]).unwrap(), largest);

        let too_large = Message::Frame {
            seq: 1,
            keyframe: false,
            data: vec![0; MAX_PAYLOAD - 4],
        };
        let mut out = Vec::new();
        let err = write_message(&mut out, &too_large).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(out.is_empty(), "nothing may reach the stream");
    }

    #[test]
    fn rejects_unknown_type_and_short_payload() {
        for kind in [0, 16, 255] {
            assert_eq!(read_error(&raw(kind, &[])), ErrorKind::InvalidData);
        }
        // Every variant with fields, cut one byte short of its fixed part.
        for m in every_variant() {
            let bytes = encode(&m);
            let fixed = match &m {
                Message::Pause | Message::Failed { .. } => continue,
                Message::Frame { .. } => 5,
                _ => bytes.len() - 5,
            };
            let short = raw(bytes[0], &bytes[5..5 + fixed - 1]);
            assert_eq!(read_error(&short), ErrorKind::InvalidData, "{m:?}");
        }
    }

    #[test]
    fn rejects_trailing_bytes() {
        for m in every_variant() {
            // Frame data takes whatever follows the fixed fields.
            if matches!(m, Message::Frame { .. } | Message::Failed { .. }) {
                continue;
            }
            let bytes = encode(&m);
            let mut payload = bytes[5..].to_vec();
            payload.push(0);
            let long = raw(bytes[0], &payload);
            assert_eq!(read_error(&long), ErrorKind::InvalidData, "{m:?}");
        }
    }

    #[test]
    fn takes_only_as_many_fingers_as_there_can_be() {
        let touch = |n: usize| Message::Touch {
            cancelled: false,
            fingers: vec![finger(1, 2, 3); n],
        };
        let most = touch(MAX_FINGERS);
        assert_eq!(read_message(&mut &encode(&most)[..]).unwrap(), most);
        let too_many = encode(&touch(MAX_FINGERS + 1));
        assert_eq!(read_error(&too_many), ErrorKind::InvalidData);
    }

    #[test]
    fn writes_fingers_one_after_the_other() {
        let touch = Message::Touch {
            cancelled: false,
            fingers: vec![finger(9, 0x0201, 0x0403)],
        };
        assert_eq!(encode(&touch), [10, 6, 0, 0, 0, 0, 9, 1, 2, 3, 4]);
    }

    #[test]
    fn rejects_bool_other_than_0_or_1() {
        assert_eq!(
            read_error(&raw(7, &[1, 0, 0, 0, 2])),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn eof_inside_a_message_is_unexpected_eof() {
        let bytes = encode(&Message::Ack { seq: 9 });
        for len in 0..bytes.len() {
            assert_eq!(read_error(&bytes[..len]), ErrorKind::UnexpectedEof);
        }
    }
}
