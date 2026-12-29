//! What the voice client and server say to each other over QUIC.
//!
//! One bidirectional stream carries length-prefixed control messages in order;
//! voice travels in unreliable datagrams.

use anyhow::{bail, Context, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::{Duration, Instant};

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
/// Files with one message.
pub const MAX_FILES: usize = 10;
/// Largest picture to be shown without asking for it.
pub const MAX_PICTURE: u64 = 10 << 20;
/// Characters in the name of a file.
pub const MAX_FILE_NAME: usize = 120;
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

/// What a role lets people do.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Rights {
    /// Or they have to push to talk.
    pub voice_activation: bool,
    pub reactions: bool,
    /// Pictures they send, or have a link to, are shown to everyone.
    pub image_previews: bool,
    /// Largest file they can send; 0 for none.
    pub file_bytes: u64,
    pub kick: bool,
    pub ban: bool,
    /// Messages of others.
    pub delete_messages: bool,
    pub give_roles: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Role {
    pub name: String,
    /// Red, green and blue.
    pub color: Option<[u8; 3]>,
    pub rights: Rights,
}

/// Somebody, as far as it matters for what they have written: the same person tomorrow, on
/// the same PC, has the same number.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Author {
    pub number: u64,
    pub name: String,
}

/// A file on the server that belongs to a message.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct File {
    /// Cannot be guessed. Whoever knows it can have the file.
    pub id: u64,
    pub name: String,
    pub size: u64,
    /// Width and height, if it is one to be shown.
    pub picture: Option<(u32, u32)>,
    /// Where the server got it from, if it was not sent but only linked to.
    pub link: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Member {
    pub id: u16,
    /// Their number as an author.
    pub author: u64,
    /// The place of their role in the list.
    pub role: u8,
}

/// How things are on this server.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct House {
    /// Whether people can write to each other.
    pub chat: bool,
    /// The highest first. The last is for everyone who has no other.
    pub roles: Vec<Role>,
    /// Who one is to those who read one's messages.
    pub author: u64,
}

/// What somebody wrote.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Said {
    /// By which it can be told apart from all others. Later ones have higher ones.
    pub number: u64,
    pub author: Author,
    /// The name of the role they had.
    pub role: String,
    /// For whom; without that, for the channel one is in.
    pub to: Option<u16>,
    /// Seconds since 1970.
    pub at: u64,
    /// From before one came here.
    pub old: bool,
    pub text: String,
    pub files: Vec<File>,
    /// In the order in which they first appeared.
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    /// Then nothing is left of it but who deleted it.
    pub deleted: Option<Author>,
}

impl Said {
    pub fn apply(&mut self, change: Change) {
        if self.deleted.is_some() {
            return;
        }
        match change {
            Change::Text(text) => {
                self.files.retain(|f| f.link.as_ref().is_none_or(|link| links(&text).any(|l| l == link)));
                (self.text, self.edited) = (text, true);
            }
            Change::Deleted(by) => {
                (self.text, self.files, self.reactions) = Default::default();
                self.deleted = Some(by);
            }
            Change::Preview(file) => self.files.push(file),
        }
    }
}

/// What can happen to a message afterwards.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub enum Change {
    Text(String),
    Deleted(Author),
    Preview(File),
}

/// One kind of reaction to a message, and who has it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Reaction {
    pub emoji: char,
    pub who: Vec<Author>,
}

/// Adds somebody's reaction, or takes it back. Says whether that changed anything.
pub fn react(reactions: &mut Vec<Reaction>, author: &Author, emoji: char, on: bool) -> bool {
    let place = reactions.iter().position(|r| r.emoji == emoji);
    let had = place.and_then(|i| reactions[i].who.iter().position(|a| a.number == author.number));
    match (place, had) {
        (Some(i), Some(n)) if !on => {
            reactions[i].who.remove(n);
            if reactions[i].who.is_empty() {
                reactions.remove(i);
            }
        }
        (_, None) if on && is_emoji(emoji) => {
            if reactions.iter().map(|r| r.who.len()).sum::<usize>() >= MAX_REACTIONS {
                return false;
            }
            match place {
                Some(i) => reactions[i].who.push(author.clone()),
                None if reactions.len() < MAX_EMOJI => {
                    reactions.push(Reaction { emoji, who: vec![author.clone()] });
                }
                None => return false,
            }
        }
        _ => return false,
    }
    true
}

/// Addresses of web pages in a text.
pub fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace().filter_map(|word| {
        let start = word.find("https://").or_else(|| word.find("http://"))?;
        // What ends a sentence is not part of the address.
        let link = word[start..].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '>']);
        (link.len() > 8).then_some(link)
    })
}

/// What one connection can have under way on its streams.
pub const SEND_WINDOW: u64 = 1 << 20;

/// Sends a file only as fast as it goes without anybody noticing: voices take the same way,
/// and as soon as that takes longer than it did, there is less of the file on it.
pub struct Pace {
    connection: quinn::Connection,
    window: Window,
}

struct Window {
    /// Bytes on their way.
    now: f64,
    /// The shortest time there and back.
    best: Duration,
    /// Whether it has been too much before. Until then it grows quickly.
    found: bool,
    judged: Instant,
}

impl Pace {
    /// How much of it to send at a time.
    pub const PIECE: usize = 16 * 1024;

    pub fn new(connection: &quinn::Connection) -> Self {
        let window = Window { now: 32_000.0, best: connection.rtt(), found: false, judged: Instant::now() };
        connection.set_send_window(window.now as u64);
        Self { connection: connection.clone(), window }
    }

    /// To be called before each piece.
    pub fn adjust(&mut self) {
        if self.window.judge(self.connection.rtt(), Instant::now()) {
            self.connection.set_send_window(self.window.now as u64);
        }
    }
}

impl Drop for Pace {
    fn drop(&mut self) {
        self.connection.set_send_window(SEND_WINDOW);
    }
}

impl Window {
    const SMALLEST: f64 = 8_000.0;
    /// So much longer it may take because of a file. Every line varies by some of that.
    const NORMAL: Duration = Duration::from_millis(15);

    /// Says whether it is another one now. Not again before what it did last can be seen.
    fn judge(&mut self, takes: Duration, now: Instant) -> bool {
        self.best = takes.min(self.best);
        if now.saturating_duration_since(self.judged) < takes.max(Duration::from_millis(10)) {
            return false;
        }
        self.judged = now;
        let free = 1.0 - (takes - self.best).as_secs_f64() / (Self::NORMAL + self.best / 8).as_secs_f64();
        self.found |= free < 0.0;
        // The closer to the limit, the smaller the steps.
        let step = if self.found { (free * 0.2).max(-0.3) } else { 0.5 };
        self.now = (self.now * (1.0 + step)).clamp(Self::SMALLEST, SEND_WINDOW as f64);
        true
    }
}

/// The first thing on a stream of its own, on which a file travels.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Transfer {
    /// To be answered with `Go`; then the file follows, and that is answered with `Done`.
    Put { name: String, size: u64 },
    /// To be answered with `Go`, and the file.
    Get { id: u64 },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum TransferAnswer {
    Go {
        size: u64,
    },
    Done(File),
    /// In words.
    No(String),
}

/// What kind of picture it begins like, and its width and height. Only those kinds that
/// everything can show, and none that take more memory than they are worth.
pub fn picture(data: &[u8]) -> Option<(&'static str, u32, u32)> {
    let small = |i: usize| Some(u32::from(u16::from_le_bytes(data.get(i..i + 2)?.try_into().ok()?)));
    let large = |i: usize| Some(u32::from(u16::from_be_bytes(data.get(i..i + 2)?.try_into().ok()?)));
    let three = |i: usize| Some(small(i)? | u32::from(*data.get(i + 2)?) << 16);
    let (kind, width, height) = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let side = |i: usize| Some(large(i)? << 16 | large(i + 2)?);
        ("image/png", side(16)?, side(20)?)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        ("image/gif", small(6)?, small(8)?)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        let (width, height) = match data.get(12..16)? {
            b"VP8 " => (small(26)? & 0x3fff, small(28)? & 0x3fff),
            b"VP8L" => {
                let bits = small(21)? | small(23)? << 16;
                ((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1)
            }
            b"VP8X" => (three(24)? + 1, three(27)? + 1),
            _ => return None,
        };
        ("image/webp", width, height)
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        let mut at = 2;
        loop {
            match data.get(at..at + 2)? {
                [0xff, 0xff] => at += 1,
                // Where the size is, in whatever way it is compressed.
                [0xff, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf] => {
                    break ("image/jpeg", large(at + 7)?, large(at + 5)?);
                }
                [0xff, _] => at += 2 + (large(at + 2)? as usize).max(2),
                _ => return None,
            }
        }
    } else {
        return None;
    };
    let fits = width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 50_000_000;
    fits.then_some((kind, width, height))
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
    /// Asks for all that clients from before CRATE 0.3 do not know. This and what follows
    /// only to servers that have said they take it.
    Modern,
    /// To one person, or to the channel one is in.
    Say {
        to: Option<u16>,
        text: String,
        /// Sent before, on streams of their own.
        files: Vec<u64>,
    },
    /// To a message in the channel one is in, or in the conversation with one person.
    React {
        to: Option<u16>,
        number: u64,
        emoji: char,
        on: bool,
    },
    /// One's own message, unless one may delete those of others. Without a text it is deleted.
    Change {
        to: Option<u16>,
        number: u64,
        text: Option<String>,
    },
    /// All in the channel one is in, or all there by one author.
    DeleteAll(Option<u64>),
    /// For those in the channel from before the one with this number.
    Earlier(u64),
    /// From then on, to whatever PC that person is at now. By its place in the list.
    GiveRole {
        id: u16,
        role: u8,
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
    /// The first after `Modern`; this and what follows only after that.
    House(House),
    /// More about people who are here.
    Members(Vec<Member>),
    Said(Said),
    /// Somebody has added a reaction or taken it back. `to` as in `Said`.
    Reacted {
        from: u16,
        author: Author,
        to: Option<u16>,
        number: u64,
        emoji: char,
        on: bool,
    },
    Changed {
        from: u16,
        to: Option<u16>,
        number: u64,
        change: Change,
    },
    /// Everything in this channel is gone, or everything by one author; and who did that.
    DeletedAll {
        author: Option<u64>,
        by: Author,
    },
    /// What was asked for has been sent. Whether there is even more.
    Earlier(bool),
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
    /// `ToServer::Modern` and what comes after it. Since 0.3.
    pub modern: bool,
}

/// How a server lets somebody in: it adds what it can do. Clients read as much of that as
/// they know, and ignore the rest.
pub fn encode_welcome(welcome: &ToClient, can: Abilities) -> Bytes {
    encode(&(welcome, can.short_packets, can.modern))
}

/// Reads the answer to a greeting, and what the server can do.
pub async fn receive_answer(stream: &mut quinn::RecvStream) -> Result<Option<(ToClient, Abilities)>> {
    receive_bytes(stream, MAX_MESSAGE).await?.map(|b| decode_answer(&b)).transpose()
}

fn decode_answer(body: &[u8]) -> Result<(ToClient, Abilities)> {
    let (answer, more) = postcard::take_from_bytes(body).context("malformed message")?;
    let can = |i: usize| more.get(i) == Some(&1);
    Ok((answer, Abilities { short_packets: can(0), modern: can(1) }))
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

/// A name that any system can store, and that shows what kind of file it is.
pub fn tidy_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let seen = tidy(last, usize::MAX);
    let plain: String = seen.chars().map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let plain = plain.trim_end_matches(['.', ' ']).trim_start();
    if plain.is_empty() {
        return "file".into();
    }
    // Devices, to Windows, whatever comes after the dot.
    let stem = plain.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |s: &str| stem.strip_prefix(s).is_some_and(|n| n.chars().count() == 1);
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str());
    let plain = if device || numbered("COM") || numbered("LPT") { format!("_{plain}") } else { plain.into() };
    let length = plain.chars().count();
    if length <= MAX_FILE_NAME {
        return plain;
    }
    let ending = plain.rfind('.').map(|i| &plain[i..]).filter(|e| e.len() <= 12).unwrap_or_default();
    plain.chars().take(MAX_FILE_NAME - ending.chars().count()).chain(ending.chars()).collect()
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
        let can = |short_packets, modern| Abilities { short_packets, modern };
        for modern in [true, false] {
            let new = encode_welcome(&answer, can(true, modern));
            assert_eq!(decode_answer(&new[4..]).unwrap(), (answer.clone(), can(true, modern)));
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
        let who = |n: &str| Author { number: n.bytes().fold(0, |a, b| a * 256 + u64::from(b)), name: n.into() };
        let mut all = Vec::new();
        let react = |all: &mut Vec<Reaction>, name: &str, emoji, on| react(all, &who(name), emoji, on);
        assert!(react(&mut all, "Ann", '👍', true) && !react(&mut all, "Ann", '👍', true));
        assert!(react(&mut all, "Ann", '😂', true) && react(&mut all, "Bob", '👍', true));
        assert!(!react(&mut all, "Bob", '😂', false) && !react(&mut all, "Bob", '🔥', false));
        assert_eq!(all[0], Reaction { emoji: '👍', who: vec![who("Ann"), who("Bob")] });
        assert!(react(&mut all, "Ann", '👍', false) && react(&mut all, "Bob", '👍', false));
        assert_eq!(all, [Reaction { emoji: '😂', who: vec![who("Ann")] }]);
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

    #[test]
    fn pictures_are_recognised() {
        let png = |w: u32, h: u32| {
            let start = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            [start, w.to_be_bytes().to_vec(), h.to_be_bytes().to_vec()].concat()
        };
        assert_eq!(picture(&png(70_000, 7)), Some(("image/png", 70_000, 7)));
        assert_eq!(picture(&png(50_000, 50_000)), None, "takes gigabytes to show");
        assert_eq!(picture(&png(0, 5)), None);
        assert_eq!(picture(b"GIF89a\x02\x01\x03\0"), Some(("image/gif", 258, 3)));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x0b\x08\x01\x02\0\x05";
        assert_eq!(picture(jpeg), Some(("image/jpeg", 5, 258)));
        let webp = |kind: &[u8], rest: &[u8]| [b"RIFF\0\0\0\0WEBP", kind, b"\0\0\0\0", rest].concat();
        assert_eq!(picture(&webp(b"VP8X", b"\0\0\0\0\x09\0\0\x04\0\0")), Some(("image/webp", 10, 5)));
        assert_eq!(picture(&webp(b"VP8 ", b"\0\0\0\x9d\x01\x2a\x0a\0\x05\0")), Some(("image/webp", 10, 5)));
        assert_eq!(picture(&webp(b"VP8L", b"\x2f\x09\0\x01\0")), Some(("image/webp", 10, 5)));
        assert_eq!(picture(&webp(b"ALPH", b"")), None);
        for not in [&b""[..], b"MZ", b"<svg>", b"\xff\xd8\xffx", b"\xff\xd8\xff\xe0\0\0", b"GIF89a"] {
            assert_eq!(picture(not), None);
        }
        // Cut off anywhere.
        (0..jpeg.len() - 2).for_each(|n| assert_eq!(picture(&jpeg[..n]), None));
    }

    #[test]
    fn links_are_found() {
        let text = "See https://a.example/b.png, (http://c.example/d?e=f). https:// ftp://x \nhttps://g.example";
        let found: Vec<_> = links(text).collect();
        assert_eq!(found, ["https://a.example/b.png", "http://c.example/d?e=f", "https://g.example"]);
    }

    #[test]
    fn names_of_files_are_harmless() {
        for (name, expected) in [
            ("photo.png", "photo.png"),
            ("../../etc/passwd", "passwd"),
            (r"C:\Windows\x.dll", "x.dll"),
            ("a<b>:\"|?*.txt", "a_b______.txt"),
            ("CON", "_CON"),
            ("com1.txt", "_com1.txt"),
            ("trailing. . ", "trailing"),
            ("invoice\u{202e}gpj.exe", "invoicegpj.exe"),
            ("..", "file"),
            ("", "file"),
        ] {
            assert_eq!(tidy_file_name(name), expected);
        }
        let long = tidy_file_name(&format!("{}.jpeg", "ä".repeat(500)));
        assert!(long.chars().count() == MAX_FILE_NAME && long.ends_with("ä.jpeg"));
        assert!(tidy_file_name(&"x.".repeat(500)).chars().count() <= MAX_FILE_NAME);
    }

    #[test]
    fn nothing_is_left_of_a_deleted_message() {
        let ann = Author { number: 1, name: "Ann".into() };
        let mut said = Said {
            number: 1,
            author: ann.clone(),
            role: String::new(),
            to: None,
            at: 0,
            old: false,
            text: "a".into(),
            files: Vec::new(),
            reactions: vec![Reaction { emoji: '👍', who: vec![ann.clone()] }],
            edited: false,
            deleted: None,
        };
        said.apply(Change::Text("b".into()));
        assert!(said.text == "b" && said.edited);
        said.apply(Change::Preview(File { id: 1, name: "x".into(), size: 1, picture: None, link: None }));
        let link = Some("https://a.example/b.png".to_owned());
        said.apply(Change::Preview(File { id: 2, name: "b".into(), size: 1, picture: None, link: link.clone() }));
        said.apply(Change::Text("Look: https://a.example/b.png".into()));
        assert_eq!(said.files.len(), 2);
        said.apply(Change::Text("Do not look: https://a.example/b.png2".into()));
        assert_eq!(said.files.len(), 1, "what is not linked to any more is not shown either");
        said.apply(Change::Deleted(ann.clone()));
        said.apply(Change::Text("c".into()));
        assert!(said.text.is_empty() && said.files.is_empty() && said.reactions.is_empty());
        assert_eq!(said.deleted, Some(ann));
    }

    #[test]
    fn a_file_gives_way_to_voices() {
        let ms = Duration::from_millis;
        let start = Instant::now();
        let mut window = Window { now: 32_000.0, best: ms(40), found: false, judged: start };
        (0..1000).for_each(|i| _ = window.judge(ms(45), start + ms(i)));
        assert_eq!(window.now, SEND_WINDOW as f64);
        assert_eq!((0..100).filter(|i| window.judge(ms(120), start + ms(1100 + i))).count(), 1);
        assert!(window.now > SEND_WINDOW as f64 * 0.6, "once in the time there and back");
        (0..100).for_each(|i| _ = window.judge(ms(120), start + ms(1300 + 120 * i)));
        assert_eq!(window.now, Window::SMALLEST);
        // From then on in small steps.
        window.judge(ms(40), start + ms(20_000));
        assert!(window.now > Window::SMALLEST && window.now <= Window::SMALLEST * 1.2);
    }
}
