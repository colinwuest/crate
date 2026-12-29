//! What the voice client and server say to each other over QUIC.
//!
//! One bidirectional stream carries length-prefixed control messages in order;
//! voice travels in unreliable datagrams.

use anyhow::{bail, Context, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Both sides need the same one.
pub const VERSION: u16 = 2;
/// This and the next are never shown; the program's former name stays in them so that
/// existing server identities keep working, and that versions too far apart can still
/// tell each other.
pub const ALPN: &[u8] = b"acre-voice";
/// Name in the self-signed certificate; clients pin the certificate instead.
pub const TLS_NAME: &str = "acre-voice";
pub const DEFAULT_PORT: u16 = 9990;
/// Largest message to a client; a full list of users has to fit.
pub const MAX_MESSAGE: usize = 256 * 1024;
/// Largest message to a server. It has to set memory aside before it knows who is there.
pub const MAX_REQUEST: usize = 4096;
pub const MAX_NAME: usize = 40;
pub const MAX_REASON: usize = 200;
pub const MAX_PLUGIN_TEXT: usize = 1024;
/// Characters and lines in one written message.
pub const MAX_SAID: usize = 500;
pub const MAX_LINES: usize = 20;
/// Different reactions to one message, and all of them together.
pub const MAX_EMOJI: usize = 20;
pub const MAX_REACTIONS: usize = 100;
/// The one refusal worth waiting out.
pub const FULL: &str = "The server is full.";
/// Largest Opus payload accepted in one voice packet.
pub const MAX_OPUS: usize = 1000;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Status {
    pub microphone_muted: bool,
    pub sound_muted: bool,
    pub in_game: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Channel {
    pub id: u16,
    pub name: String,
    pub locked: bool,
    /// How many others it is inside of. The one right around it comes before it.
    pub depth: u8,
    /// Shown before the name.
    pub symbol: Option<char>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct User {
    pub id: u16,
    pub name: String,
    pub channel: u16,
    pub status: Status,
    pub admin: bool,
}

/// Stands for a part of a PC, without telling what it is. Differs from server to server.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MachineId(pub [u8; 32]);

/// As text, which is also how it gets into a file.
impl Serialize for MachineId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }
}

impl<'de> Deserialize<'de> for MachineId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let mut id = [0; 32];
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(serde::de::Error::custom("not the id of a PC"));
        }
        id.iter_mut().enumerate().for_each(|(i, b)| *b = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap());
        Ok(Self(id))
    }
}

/// Somebody who may not come in.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Ban {
    pub number: u32,
    pub name: String,
    pub by: String,
    pub reason: String,
    /// Year, month and day.
    pub date: String,
}

/// ISO 3166 code of a country, in capitals.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Country([u8; 2]);

impl Country {
    pub fn new(code: &str) -> Option<Self> {
        let code: [u8; 2] = code.as_bytes().try_into().ok()?;
        Some(Self(code)).filter(Self::is_valid)
    }

    /// Anything may arrive over the network.
    pub fn is_valid(&self) -> bool {
        self.0.iter().all(u8::is_ascii_uppercase)
    }
}

/// How well someone's connection does, as they measure it themselves.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Quality {
    pub ping_ms: u16,
    /// Hundredths of a percent of what they send that gets lost.
    pub loss_out: u16,
    /// The same for the voices sent to them; `None` if nobody talked lately.
    pub loss_in: Option<u16>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grade {
    Good,
    Fair,
    Poor,
}

impl Quality {
    pub fn grade(&self) -> Grade {
        let (out, inward) = (self.loss_out, self.loss_in.unwrap_or(0));
        if out >= 50 || inward >= 500 {
            Grade::Poor
        } else if out >= 10 || inward >= 100 {
            Grade::Fair
        } else {
            Grade::Good
        }
    }
}

/// What changes about somebody all the time.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Person {
    pub id: u16,
    pub country: Option<Country>,
    pub quality: Option<Quality>,
}

/// What the server decides for everyone.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Rules {
    /// How many bits a second everyone is to spend on their voice.
    pub voice_bits: u32,
    /// Whether that is allowed, or everyone has to push to talk.
    pub voice_activation: bool,
    /// Whether there is a password to become an administrator with.
    pub administrators: bool,
}

/// What somebody wrote.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Said {
    /// By which it can be told apart from all others.
    pub number: u64,
    pub from: u16,
    /// Of the one who wrote it, who may have left since.
    pub name: String,
    /// For whom; without that, for the channel one is in.
    pub to: Option<u16>,
    /// Seconds since 1970.
    pub at: u64,
    /// From before one came here.
    pub old: bool,
    pub text: String,
    /// In the order in which they first appeared.
    pub reactions: Vec<Reaction>,
}

/// One kind of reaction to a message, and who has it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Reaction {
    pub emoji: char,
    pub names: Vec<String>,
}

/// Adds somebody's reaction, or takes it back. Says whether that changed anything.
pub fn react(reactions: &mut Vec<Reaction>, name: &str, emoji: char, on: bool) -> bool {
    let place = reactions.iter().position(|r| r.emoji == emoji);
    let had = place.and_then(|i| reactions[i].names.iter().position(|n| n == name));
    match (place, had) {
        (Some(i), Some(n)) if !on => {
            reactions[i].names.remove(n);
            if reactions[i].names.is_empty() {
                reactions.remove(i);
            }
        }
        (_, None) if on && is_emoji(emoji) => {
            if reactions.iter().map(|r| r.names.len()).sum::<usize>() >= MAX_REACTIONS {
                return false;
            }
            match place {
                Some(i) => reactions[i].names.push(name.to_owned()),
                None if reactions.len() < MAX_EMOJI => reactions.push(Reaction { emoji, names: vec![name.to_owned()] }),
                None => return false,
            }
        }
        _ => return false,
    }
    true
}

/// Whether it is a picture, and not a letter to spell something with.
pub fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x231a..=0x23ff | 0x25a0..=0x27bf | 0x2b00..=0x2bff | 0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f7e0..=0x1f7eb | 0x1f900..=0x1faff)
        && !matches!(c as u32, 0x1f3fb..=0x1f3ff)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum ToServer {
    /// Has to stay the first, and to begin with the version.
    Hello {
        version: u16,
        name: String,
        password: String,
        /// Of which PC this is. Any one of them is enough to recognise it.
        machines: Vec<MachineId>,
    },
    Join {
        channel: u16,
        password: String,
    },
    Status(Status),
    /// ACRE's own message to everyone else in the channel.
    Plugin(String),
    Country(Option<Country>),
    Quality(Quality),
    /// Asks to become an administrator, with the password for that.
    Admin(String),
    /// Only from administrators.
    Order(Order),
    /// Asks for what is written, as clients from before CRATE 0.3 do not know it. This and
    /// the next only to servers that have said they take it.
    ReadsChat,
    /// To one person, or to the channel one is in.
    Say {
        to: Option<u16>,
        text: String,
    },
    /// To a message in the channel one is in, or in the conversation with one person.
    React {
        to: Option<u16>,
        number: u64,
        emoji: char,
        on: bool,
    },
}

/// What administrators can do.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Order {
    Kick {
        id: u16,
        reason: String,
    },
    Ban {
        id: u16,
        reason: String,
    },
    /// By its number.
    LiftBan(u32),
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum ToClient {
    /// Has to stay the first, so that every version understands it.
    Refused(String),
    Welcome {
        id: u16,
        server: String,
        rules: Rules,
        channels: Vec<Channel>,
        users: Vec<User>,
        people: Vec<Person>,
    },
    Joined(User),
    Left(u16),
    Moved {
        id: u16,
        channel: u16,
    },
    Status {
        id: u16,
        status: Status,
    },
    Plugin {
        from: u16,
        text: String,
    },
    Notice(String),
    People(Vec<Person>),
    /// Somebody has become an administrator.
    Admin(u16),
    /// All of them, to administrators only.
    Bans(Vec<Ban>),
    /// Why one has to leave.
    Dismissed(String),
    /// Only to those who asked for it.
    Said(Said),
    /// Somebody has added a reaction or taken it back. `to` as in `Said`.
    Reacted {
        from: u16,
        name: String,
        to: Option<u16>,
        number: u64,
        emoji: char,
        on: bool,
    },
}

pub fn encode<T: Serialize>(message: &T) -> Bytes {
    let body = postcard::to_stdvec(message).expect("messages always serialise");
    let mut out = BytesMut::with_capacity(body.len() + 4);
    out.put_u32_le(body.len() as u32);
    out.put_slice(&body);
    out.freeze()
}

/// Reads one message; `Ok(None)` when the peer closed the stream cleanly.
pub async fn receive<T: DeserializeOwned>(stream: &mut quinn::RecvStream, limit: usize) -> Result<Option<T>> {
    receive_bytes(stream, limit).await?.map(|b| decode(&b)).transpose()
}

/// What a server can do that not all of the same version can.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Abilities {
    /// Voices may come in packets of 10 ms, which are twice as many. Since 0.2.2.
    pub short_packets: bool,
    /// People can write to each other. Since 0.3, unless switched off.
    pub chat: bool,
}

/// How a server lets somebody in: it adds what it can do. Clients read as much of that as
/// they know, and ignore the rest.
pub fn encode_welcome(welcome: &ToClient, can: Abilities) -> Bytes {
    encode(&(welcome, can.short_packets, can.chat))
}

/// Reads the answer to a greeting, and what the server can do.
pub async fn receive_answer(stream: &mut quinn::RecvStream) -> Result<Option<(ToClient, Abilities)>> {
    receive_bytes(stream, MAX_MESSAGE).await?.map(|b| decode_answer(&b)).transpose()
}

fn decode_answer(body: &[u8]) -> Result<(ToClient, Abilities)> {
    let (answer, more) = postcard::take_from_bytes(body).context("malformed message")?;
    let can = |i: usize| more.get(i) == Some(&1);
    Ok((answer, Abilities { short_packets: can(0), chat: can(1) }))
}

/// Reads a client's first message. From another version, only that is certain.
pub async fn receive_hello(stream: &mut quinn::RecvStream) -> Result<Option<ToServer>> {
    receive_bytes(stream, MAX_REQUEST).await?.map(|b| decode_hello(&b)).transpose()
}

fn decode_hello(body: &[u8]) -> Result<ToServer> {
    match postcard::take_from_bytes::<(u8, u16)>(body) {
        Ok(((0, version), _)) if version != VERSION => {
            Ok(ToServer::Hello { version, name: String::new(), password: String::new(), machines: vec![] })
        }
        _ => decode(body),
    }
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    postcard::from_bytes(body).context("malformed message")
}

async fn receive_bytes(stream: &mut quinn::RecvStream, limit: usize) -> Result<Option<Vec<u8>>> {
    let mut head = [0u8; 4];
    match stream.read_exact(&mut head).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(head) as usize;
    if len > limit {
        bail!("oversized message ({len} bytes)");
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// One voice packet of 10 ms, or of 20 from before CRATE 0.2.2.
#[derive(Clone, PartialEq, Debug)]
pub struct Voice {
    pub sequence: u16,
    /// Last packet before the speaker goes quiet.
    pub last: bool,
    pub opus: Bytes,
}

impl Voice {
    pub fn to_server(&self) -> Bytes {
        let mut b = BytesMut::with_capacity(3 + self.opus.len());
        b.put_u16_le(self.sequence);
        b.put_u8(self.last as u8);
        b.put_slice(&self.opus);
        b.freeze()
    }

    /// Server side: checks a packet and labels it with its verified sender.
    pub fn relay(from: u16, packet: &[u8]) -> Option<Bytes> {
        if !(3..=3 + MAX_OPUS).contains(&packet.len()) {
            return None;
        }
        let mut b = BytesMut::with_capacity(2 + packet.len());
        b.put_u16_le(from);
        b.put_slice(packet);
        Some(b.freeze())
    }

    pub fn from_server(packet: Bytes) -> Option<(u16, Self)> {
        if packet.len() < 5 {
            return None;
        }
        let u16_at = |i: usize| u16::from_le_bytes([packet[i], packet[i + 1]]);
        Some((u16_at(0), Self { sequence: u16_at(2), last: packet[4] & 1 != 0, opus: packet.slice(5..) }))
    }
}

/// Characters that show nothing or reorder what is around them. With these, two different
/// names could look the same.
fn is_invisible(c: char) -> bool {
    matches!(c as u32,
        0xad | 0x34f | 0x61c | 0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x180b..=0x180f | 0x200b..=0x200f
        | 0x2028..=0x202e | 0x2060..=0x206f | 0x2800 | 0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0
        | 0xfff0..=0xfffb | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff)
}

/// Makes a user-supplied name fit for display.
pub fn tidy_name(name: &str) -> String {
    tidy(name, MAX_NAME)
}

/// The same for any other short text.
pub fn tidy(name: &str, most: usize) -> String {
    let seen: String = name.chars().filter(|c| c.is_whitespace() || !c.is_control() && !is_invisible(*c)).collect();
    // Other kinds of space, and several in a row, look like one.
    let name: String = seen.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(most).collect();
    name.trim_end().to_owned()
}

/// And for a written message, which keeps its lines.
pub fn tidy_said(text: &str) -> String {
    let lines: Vec<_> = text.trim().lines().take(MAX_LINES).map(|l| tidy(l, MAX_SAID)).collect();
    lines.join("\n").chars().take(MAX_SAID).collect::<String>().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_recognise_each_other() {
        // As sent by CRATE 0.1.3.
        let early = b"\x00\x01\x03Ann\x06sesame\x02";
        assert!(matches!(decode_hello(early).unwrap(), ToServer::Hello { version: 1, .. }));
        let hello = ToServer::Hello {
            version: VERSION,
            name: "Ann".into(),
            password: "sesame".into(),
            machines: vec![MachineId([7; 32])],
        };
        assert_eq!(decode_hello(&encode(&hello)[4..]).unwrap(), hello);
        let refusal = encode(&ToClient::Refused("no".into()));
        assert_eq!(refusal[4..], *b"\x00\x02no", "every version has to understand this one");
        assert!(decode_hello(&[]).is_err());
    }

    #[test]
    fn short_packets_only_where_they_are_welcome() {
        let answer = ToClient::Notice("in".into());
        let can = |short_packets, chat| Abilities { short_packets, chat };
        for chat in [true, false] {
            let new = encode_welcome(&answer, can(true, chat));
            assert_eq!(decode_answer(&new[4..]).unwrap(), (answer.clone(), can(true, chat)));
            assert_eq!(decode::<ToClient>(&new[4..]).unwrap(), answer, "as CRATE 0.2.1 reads it");
        }
        let before = encode(&(&answer, true));
        assert_eq!(decode_answer(&before[4..]).unwrap(), (answer.clone(), can(true, false)), "from one of 0.2.2");
        assert_eq!(decode_answer(&encode(&answer)[4..]).unwrap(), (answer, can(false, false)), "from one of 0.2.1");
        assert!(decode_answer(&[]).is_err());
    }

    #[test]
    fn grades() {
        let grade = |inward: f32, out: f32| {
            Quality {
                ping_ms: 20,
                loss_out: (out * 100.0).round() as u16,
                loss_in: Some((inward * 100.0).round() as u16),
            }
            .grade()
        };
        assert_eq!((grade(0.0, 0.0), grade(0.9, 0.05)), (Grade::Good, Grade::Good));
        assert_eq!((grade(1.0, 0.0), grade(4.9, 0.4), grade(0.0, 0.1)), (Grade::Fair, Grade::Fair, Grade::Fair));
        assert_eq!((grade(5.0, 0.0), grade(0.0, 0.5), grade(30.0, 9.0)), (Grade::Poor, Grade::Poor, Grade::Poor));
        assert_eq!(Quality { ping_ms: 900, loss_out: 0, loss_in: None }.grade(), Grade::Good);
        assert_eq!((Country::new("de"), Country::new("DEU"), Country::new("001")), (None, None, None));
    }

    #[test]
    fn names_are_what_they_look_like() {
        assert_eq!(tidy_name("  Zoë  O'Neill \u{1f600}"), "Zoë O'Neill \u{1f600}");
        for trick in ["Bob\u{200b}", "\u{202e}Bob", "B\u{ad}ob", "Bob\u{3164}", "Bo\u{0}b", "\u{a0}Bob\u{2003}"] {
            assert_eq!(tidy_name(trick), "Bob", "{trick:?}");
        }
        assert_eq!(tidy_name("\u{200b}\u{2800} \n"), "");
        // Found by fuzzing: something invisible between two spaces kept both.
        assert_eq!(tidy_name("Zoë \u{200b} O'Neill"), "Zoë O'Neill");
        assert_eq!(tidy_name(&"x".repeat(1000)).len(), MAX_NAME);
    }

    #[test]
    fn written_messages_keep_their_lines() {
        assert_eq!(tidy_said("\n Alpha  152.5 \r\n\nBravo\t153\u{202e}\n "), "Alpha 152.5\n\nBravo 153");
        assert_eq!(tidy_said(" \u{200b}\n\n "), "");
        assert_eq!(tidy_said(&"x\n".repeat(500)).lines().count(), MAX_LINES);
        assert_eq!(tidy_said(&"é".repeat(5000)).chars().count(), MAX_SAID);
    }

    #[test]
    fn machine_ids_are_checked() {
        let id = MachineId(std::array::from_fn(|i| i as u8 * 8));
        let bytes = postcard::to_stdvec(&id).unwrap();
        assert_eq!(decode::<MachineId>(&bytes).unwrap(), id);
        for bad in ["", &"g".repeat(64), &"é".repeat(32)] {
            assert!(decode::<MachineId>(&postcard::to_stdvec(bad).unwrap()).is_err());
        }
    }

    #[test]
    fn voice_round_trip() {
        let v = Voice { sequence: 65_535, last: true, opus: Bytes::from_static(b"opus") };
        let relayed = Voice::relay(300, &v.to_server()).unwrap();
        assert_eq!(Voice::from_server(relayed), Some((300, v)));
        assert_eq!(Voice::relay(1, &[0; 2]), None);
        assert_eq!(Voice::relay(1, &[0; 4 + MAX_OPUS]), None);
        assert_eq!(Voice::from_server(Bytes::from_static(&[1, 2, 3, 4])), None);
    }

    #[test]
    fn reactions_are_counted_once_for_each() {
        let mut all = Vec::new();
        assert!(react(&mut all, "Ann", '👍', true) && !react(&mut all, "Ann", '👍', true));
        assert!(react(&mut all, "Ann", '😂', true) && react(&mut all, "Bob", '👍', true));
        assert!(!react(&mut all, "Bob", '😂', false) && !react(&mut all, "Bob", '🔥', false));
        assert_eq!(all[0], Reaction { emoji: '👍', names: vec!["Ann".into(), "Bob".into()] });
        assert!(react(&mut all, "Ann", '👍', false) && react(&mut all, "Bob", '👍', false));
        assert_eq!(all, [Reaction { emoji: '😂', names: vec!["Ann".into()] }]);
        for not in ['a', 'Ω', '1', ' ', '\u{202e}', '\u{2800}', '\u{1f1e6}', '🅰', '🏿', '\u{1d400}'] {
            assert!(!react(&mut all, "Ann", not, true), "{not:?}");
        }
        // Only so many kinds, and so many in all.
        let kinds = (0x1f600..).filter_map(char::from_u32);
        let added = kinds.take(50).filter(|e| react(&mut all, "Cat", *e, true)).count();
        assert_eq!((added, all.len()), (MAX_EMOJI, MAX_EMOJI));
        let added = (0..200).filter(|n| react(&mut all, &format!("N{n}"), '😂', true)).count();
        assert_eq!(added, MAX_REACTIONS - 21);
    }
}
