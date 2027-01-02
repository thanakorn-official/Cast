//! What the PCs say to each other. All of it goes through `link`, which encrypts it.

/// A PC, for as long as this program is installed on it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Id(pub [u8; 16]);

impl Id {
    /// `None` if Windows has no random numbers to give.
    pub fn random() -> Option<Id> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).ok()?;
        Some(Id(bytes))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Top => Side::Bottom,
            Side::Bottom => Side::Top,
        }
    }
}

/// A place on the edge of a desktop. `at` is how far along it, of 65535, from the top or the left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Edge {
    pub side: Side,
    pub at: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    /// Windows' name for it, which some keys have instead of a place.
    pub vk: u16,
    /// Its place on the keyboard: the other PC may have another language.
    pub scan: u16,
    pub extended: bool,
}

/// What one PC lets another one do with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rights {
    /// Look at its screen.
    pub see: bool,
    /// Use its mouse and keyboard, and the devices plugged into it.
    pub steer: bool,
    /// Give it text that was copied, and get what was copied on it.
    pub copy: bool,
    /// Ask its AI Workspace about the projects that are shared there.
    pub projects: bool,
    /// Press and look at what its Deck has on its panel.
    pub deck: bool,
}

impl Rights {
    pub const NONE: Rights = Rights::of(0);

    pub fn bits(self) -> u8 {
        let bits = [self.see, self.steer, self.copy, self.projects, self.deck];
        bits.iter()
            .rev()
            .fold(0, |all, on| all << 1 | u8::from(*on))
    }

    /// Bits of a newer version count for nothing.
    pub const fn of(bits: u8) -> Rights {
        Rights {
            see: bits & 1 != 0,
            steer: bits & 2 != 0,
            copy: bits & 4 != 0,
            projects: bits & 8 != 0,
            deck: bits & 16 != 0,
        }
    }
}

/// Looking is off until the user of that PC allows it. The others need the key, and nothing else.
impl Default for Rights {
    fn default() -> Rights {
        Rights {
            see: false,
            ..Rights::of(u8::MAX)
        }
    }
}

/// What a visit is for. Each has a connection of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Screen,
    Projects,
    Deck,
}

impl Place {
    const ALL: [Place; 3] = [Place::Screen, Place::Projects, Place::Deck];
}

/// Why a visitor does not get in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Closed {
    /// Its user has not allowed it.
    NotAllowed,
    /// What answers there is not open, or not installed.
    NobodyHome,
    /// The two are not connected now.
    Away,
    /// Its user has just ended the last visit.
    Stopped,
}

/// A phone or tablet plugged into a PC, as its row there reads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Phone {
    pub serial: String,
    pub name: String,
    pub status: String,
    /// It shows the screen, or is about to.
    pub runs: bool,
    /// The button there can be pressed.
    pub ready: bool,
}

/// Another PC, as a program on this one gets to know it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Near {
    pub id: Id,
    pub name: String,
    pub address: String,
    /// What it lets this PC do. `None` if its program is too old to say.
    pub lets: Option<Rights>,
    /// What this PC lets it do.
    pub allowed: Rights,
}

/// Whether and with whom Cast connects this PC.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Around {
    pub on: bool,
    pub has_key: bool,
    /// It should be connected and cannot be. Cast says why.
    pub stuck: bool,
    /// Those that are connected.
    pub near: Vec<Near>,
}

/// Where a PC stands: its name, column and row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cell {
    pub id: Id,
    pub name: String,
    pub place: (i8, i8),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Nothing, so that silence means that the other one is gone.
    Alive,
    /// Comes first. `run` is another one each time Cast begins.
    Hello {
        id: Id,
        run: u64,
        name: String,
    },
    /// Where the PCs stand. Of two, the one with the higher `(rev, by)` counts.
    Layout {
        rev: u64,
        by: Id,
        cells: Vec<Cell>,
    },
    /// The pointer comes in here, and what follows is for the receiver.
    Enter(Edge),
    /// The pointer went elsewhere.
    Leave,
    /// From the receiver: its pointer was pushed over this edge.
    Over(Edge),
    Move {
        dx: i16,
        dy: i16,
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
    Press {
        key: Key,
        down: bool,
    },
    /// A piece of a text that was copied.
    Copied {
        text: String,
        last: bool,
    },
    /// Where the sender takes visits.
    Listens {
        port: u16,
    },
    /// From another program of the same PC: it takes visits to that place. With `Listens`, which is older, it takes those
    /// to the projects.
    ListensFor {
        port: u16,
        to: Place,
    },
    /// What the sender lets the receiver do. Older programs never say it, and know no visits.
    Lets(Rights),
    /// The first thing on a connection of its own. The ticket is that of `CallBack`, if it follows one.
    Visit {
        id: Id,
        to: Place,
        ticket: Ticket,
    },
    /// The visitor may go on: what follows belongs to the programs at both ends.
    Welcome,
    Refused(Closed),
    /// The sender cannot get through to the receiver, which is to connect to it instead.
    CallBack {
        ticket: Ticket,
    },
    /// What is plugged into the sender.
    Phones(Vec<Phone>),
    /// From Cast to the other programs of the same PC.
    Around(Around),
    /// Press the button in the row of that phone.
    Tap {
        serial: String,
        start: bool,
    },
    /// From the receiver: a program in front there was opened as administrator and Cast was not, so Windows
    /// keeps its pointer where it is. The mouse and keyboard go back.
    Kept,
}

/// Random, so that a connection is known to be the one that was asked for.
pub type Ticket = [u8; 16];

/// What fits in one message, and the most names and places that are taken in.
pub const PIECE: usize = 60_000;
const MOST_CELLS: usize = 32;
const MOST_PHONES: usize = 16;
const LONGEST_STATUS: usize = 1000;
const LONGEST_NAME: usize = 64;

/// `text` cut to at most `most` bytes, between two letters.
pub fn cut(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        let name = |out: &mut Vec<u8>, name: &str| {
            let name = cut(name, LONGEST_NAME);
            out.push(name.len() as u8);
            out.extend(name.as_bytes());
        };
        match self {
            Message::Alive => out.push(0),
            Message::Hello { id, run, name: n } => {
                out.push(1);
                out.extend(id.0);
                out.extend(run.to_be_bytes());
                name(&mut out, n);
            }
            Message::Layout { rev, by, cells } => {
                out.push(2);
                out.extend(rev.to_be_bytes());
                out.extend(by.0);
                for cell in cells.iter().take(MOST_CELLS) {
                    out.extend(cell.id.0);
                    out.extend([cell.place.0 as u8, cell.place.1 as u8]);
                    name(&mut out, &cell.name);
                }
            }
            Message::Enter(edge) => {
                out.extend([3, edge.side as u8]);
                out.extend(edge.at.to_be_bytes());
            }
            Message::Leave => out.push(4),
            Message::Over(edge) => {
                out.extend([5, edge.side as u8]);
                out.extend(edge.at.to_be_bytes());
            }
            Message::Move { dx, dy } => {
                out.push(6);
                out.extend(dx.to_be_bytes());
                out.extend(dy.to_be_bytes());
            }
            Message::Button { button, down } => out.extend([7, *button, u8::from(*down)]),
            Message::Wheel { sideways, delta } => {
                out.extend([8, u8::from(*sideways)]);
                out.extend(delta.to_be_bytes());
            }
            Message::Press { key, down } => {
                out.push(9);
                out.extend(key.vk.to_be_bytes());
                out.extend(key.scan.to_be_bytes());
                out.extend([u8::from(key.extended), u8::from(*down)]);
            }
            Message::Copied { text, last } => {
                out.extend([10, u8::from(*last)]);
                out.extend(cut(text, PIECE).as_bytes());
            }
            Message::Listens { port } => {
                out.push(11);
                out.extend(port.to_be_bytes());
            }
            Message::ListensFor { port, to } => {
                out.push(21);
                out.extend(port.to_be_bytes());
                out.push(*to as u8);
            }
            Message::Lets(rights) => out.extend([12, rights.bits()]),
            Message::Visit { id, to, ticket } => {
                out.push(13);
                out.extend(id.0);
                out.push(*to as u8);
                out.extend(ticket);
            }
            Message::Welcome => out.push(14),
            Message::Refused(why) => out.extend([15, *why as u8]),
            Message::CallBack { ticket } => {
                out.push(16);
                out.extend(ticket);
            }
            Message::Phones(phones) => {
                out.push(17);
                for phone in phones.iter().take(MOST_PHONES) {
                    name(&mut out, &phone.serial);
                    name(&mut out, &phone.name);
                    let status = cut(&phone.status, LONGEST_STATUS);
                    out.extend((status.len() as u16).to_be_bytes());
                    out.extend(status.as_bytes());
                    out.extend([u8::from(phone.runs), u8::from(phone.ready)]);
                }
            }
            Message::Around(around) => {
                let flags = [around.on, around.has_key, around.stuck];
                out.push(19);
                out.extend(flags.map(u8::from));
                for near in around.near.iter().take(MOST_CELLS) {
                    out.extend(near.id.0);
                    name(&mut out, &near.name);
                    name(&mut out, &near.address);
                    // With a bit that says that there are some.
                    out.push(near.lets.map_or(0, |rights| 0x80 | rights.bits()));
                    out.push(near.allowed.bits());
                }
            }
            Message::Tap { serial, start } => {
                out.push(18);
                name(&mut out, serial);
                out.push(u8::from(*start));
            }
            Message::Kept => out.push(20),
        }
        out
    }

    /// `None` for what a newer version may say, and for nonsense.
    pub fn decode(bytes: &[u8]) -> Option<Message> {
        let mut rest = Rest(bytes);
        let message = match rest.byte()? {
            0 => Message::Alive,
            1 => Message::Hello {
                id: rest.id()?,
                run: rest.long()?,
                name: rest.name()?,
            },
            2 => {
                let (rev, by) = (rest.long()?, rest.id()?);
                let mut cells = Vec::new();
                while !rest.0.is_empty() && cells.len() < MOST_CELLS {
                    let id = rest.id()?;
                    let place = (rest.byte()? as i8, rest.byte()? as i8);
                    let name = rest.name()?;
                    cells.push(Cell { id, name, place });
                }
                Message::Layout { rev, by, cells }
            }
            3 => Message::Enter(rest.edge()?),
            4 => Message::Leave,
            5 => Message::Over(rest.edge()?),
            6 => Message::Move {
                dx: rest.short()? as i16,
                dy: rest.short()? as i16,
            },
            7 => Message::Button {
                button: rest.byte().filter(|button| *button < 5)?,
                down: rest.flag()?,
            },
            8 => Message::Wheel {
                sideways: rest.flag()?,
                delta: rest.short()? as i16,
            },
            9 => Message::Press {
                key: Key {
                    vk: rest.short()?,
                    scan: rest.short()?,
                    extended: rest.flag()?,
                },
                down: rest.flag()?,
            },
            10 => {
                let last = rest.flag()?;
                let text = std::str::from_utf8(std::mem::take(&mut rest.0)).ok()?;
                Message::Copied {
                    text: text.into(),
                    last,
                }
            }
            11 => Message::Listens {
                port: rest.short()?,
            },
            12 => Message::Lets(Rights::of(rest.byte()?)),
            13 => Message::Visit {
                id: rest.id()?,
                to: *Place::ALL.get(usize::from(rest.byte()?))?,
                ticket: rest.take()?,
            },
            14 => Message::Welcome,
            15 => {
                let all = [
                    Closed::NotAllowed,
                    Closed::NobodyHome,
                    Closed::Away,
                    Closed::Stopped,
                ];
                Message::Refused(*all.get(usize::from(rest.byte()?))?)
            }
            16 => Message::CallBack {
                ticket: rest.take()?,
            },
            17 => {
                let mut phones = Vec::new();
                while !rest.0.is_empty() && phones.len() < MOST_PHONES {
                    phones.push(Phone {
                        serial: rest.name()?,
                        name: rest.name()?,
                        status: {
                            let length = rest.short()?.into();
                            rest.text(length, LONGEST_STATUS)?
                        },
                        runs: rest.flag()?,
                        ready: rest.flag()?,
                    });
                }
                Message::Phones(phones)
            }
            19 => {
                let mut around = Around {
                    on: rest.flag()?,
                    has_key: rest.flag()?,
                    stuck: rest.flag()?,
                    near: Vec::new(),
                };
                while !rest.0.is_empty() && around.near.len() < MOST_CELLS {
                    around.near.push(Near {
                        id: rest.id()?,
                        name: rest.name()?,
                        address: rest.name()?,
                        lets: Some(rest.byte()?)
                            .filter(|bits| bits & 0x80 != 0)
                            .map(Rights::of),
                        allowed: Rights::of(rest.byte()?),
                    });
                }
                Message::Around(around)
            }
            18 => Message::Tap {
                serial: rest.name()?,
                start: rest.flag()?,
            },
            20 => Message::Kept,
            21 => Message::ListensFor {
                port: rest.short()?,
                to: *Place::ALL.get(usize::from(rest.byte()?))?,
            },
            _ => return None,
        };
        rest.0.is_empty().then_some(message)
    }
}

struct Rest<'a>(&'a [u8]);

impl Rest<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take().map(|[byte]| byte)
    }

    fn flag(&mut self) -> Option<bool> {
        match self.byte()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn short(&mut self) -> Option<u16> {
        self.take().map(u16::from_be_bytes)
    }

    fn long(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }

    fn id(&mut self) -> Option<Id> {
        self.take().map(Id)
    }

    fn edge(&mut self) -> Option<Edge> {
        let side = *Side::ALL.get(usize::from(self.byte()?))?;
        let at = self.short()?;
        Some(Edge { side, at })
    }

    fn name(&mut self) -> Option<String> {
        let length = usize::from(self.byte()?);
        let name = self.text(length, LONGEST_NAME)?;
        Some(name.replace('\n', ""))
    }

    fn text(&mut self, length: usize, most: usize) -> Option<String> {
        if length > most || length > self.0.len() {
            return None;
        }
        let (text, rest) = self.0.split_at(length);
        self.0 = rest;
        // It is shown in the window.
        let text = std::str::from_utf8(text).ok()?;
        let is_shown = |c: &char| !c.is_control() || *c == '\n';
        Some(text.chars().filter(is_shown).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_arrives_as_it_was_said() {
        let edge = Edge {
            side: Side::Bottom,
            at: 40_000,
        };
        let key = Key {
            vk: 0x41,
            scan: 0x1e,
            extended: true,
        };
        let cell = |n: u8| Cell {
            id: Id([n; 16]),
            name: format!("คอม {n}"),
            place: (-(n as i8), 2),
        };
        for message in [
            Message::Alive,
            Message::Hello {
                id: Id([7; 16]),
                run: 1 << 40,
                name: "โต๊ะ".into(),
            },
            Message::Layout {
                rev: 9,
                by: Id([1; 16]),
                cells: vec![cell(1), cell(2)],
            },
            Message::Enter(edge),
            Message::Leave,
            Message::Over(edge),
            Message::Move { dx: -300, dy: 7 },
            Message::Button {
                button: 4,
                down: true,
            },
            Message::Wheel {
                sideways: true,
                delta: -120,
            },
            Message::Press { key, down: false },
            Message::Copied {
                text: "ข้อความ".into(),
                last: true,
            },
            Message::Listens { port: 45_991 },
            Message::ListensFor {
                port: 45_991,
                to: Place::Deck,
            },
            Message::Lets(Rights::default()),
            Message::Visit {
                id: Id([3; 16]),
                to: Place::Projects,
                ticket: [9; 16],
            },
            Message::Welcome,
            Message::Refused(Closed::Stopped),
            Message::CallBack { ticket: [8; 16] },
            Message::Phones(vec![
                Phone {
                    serial: "R58".into(),
                    name: "มือถือ".into(),
                    status: "สายหลุด\nเสียบใหม่".into(),
                    runs: false,
                    ready: true,
                };
                2
            ]),
            Message::Tap {
                serial: "R58".into(),
                start: true,
            },
            Message::Around(Around {
                on: true,
                has_key: true,
                stuck: false,
                near: [None, Some(Rights::NONE), Some(Rights::default())]
                    .map(|lets| Near {
                        id: Id([4; 16]),
                        name: "โน้ตบุ๊ก".into(),
                        address: "10.0.0.7".into(),
                        lets,
                        allowed: Rights::default(),
                    })
                    .into(),
            }),
            Message::Kept,
        ] {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
    }

    #[test]
    fn nonsense_is_not_believed() {
        for bytes in [
            &[][..],
            &[99],
            &[0, 0],
            &[3, 4, 0, 0],
            &[7, 5, 1],
            &[7, 0, 2],
            &[1, 1, 2, 3],
            &[10, 1, 0xff],
            &[13, 0],
            &[15, 4],
            &[17, 1, 65],
        ] {
            assert_eq!(Message::decode(bytes), None, "{bytes:?}");
        }
        let long = Message::Hello {
            id: Id::default(),
            run: 0,
            name: "ก".repeat(500),
        };
        let Some(Message::Hello { name, .. }) = Message::decode(&long.encode()) else {
            panic!("a long name is cut");
        };
        assert_eq!(name, "ก".repeat(21));
    }

    #[test]
    fn looking_is_off_at_first_and_the_rest_is_not() {
        let usual = Rights::default();
        assert!(!usual.see && usual.steer && usual.copy && usual.projects && usual.deck);
        for bits in 0..32 {
            assert_eq!(Rights::of(bits).bits(), bits);
        }
        assert_eq!(Rights::of(0xe0), Rights::NONE);
    }
}
