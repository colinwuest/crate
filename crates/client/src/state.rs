//! What the client knows, and how its parts affect each other. The network, the
//! game pipe, the audio callbacks and the window all go through one lock.

use crate::chat::Chat;
use crate::codec;
use crate::config::{Activation, Config};
use crate::echo::{both_sides, Played};
use crate::jitter::Stream;
use crate::stats::{Report, Stats, Totals};
use crate::transfer::Transfers;
use acre_core::{channel, Action, Engine, Whereabouts, FRAME};
use acre_proto::{
    tidy_name, Ban, Channel, Country, House, Member, Order, Person, Quality, Rights, Status, ToClient, ToServer, User,
    Voice,
};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{mpsc::SyncSender, Arc};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub type Shared = Arc<Mutex<State>>;

pub struct Online {
    pub id: u16,
    pub server: String,
    pub channels: Vec<Channel>,
    pub users: BTreeMap<u16, User>,
    outbox: UnboundedSender<ToServer>,
    connection: quinn::Connection,
    stats: Stats,
    /// Country and connection of everyone, as far as told.
    people: HashMap<u16, Person>,
    /// Whether there are passwords for roles here.
    pub administrators: bool,
    /// How things are here; servers from before CRATE 0.3 do not say.
    pub house: Option<House>,
    members: HashMap<u16, Member>,
    /// Only those who may ban get these.
    pub bans: Vec<Ban>,
    /// What transfers run on.
    runtime: tokio::runtime::Handle,
    /// Tells servers apart.
    identity: String,
    told_country: Option<Country>,
    told_quality: Option<(Quality, Instant)>,
    /// Voice from people who have since left, so that totals never shrink.
    departed: (u64, u64),
}

impl Online {
    pub fn report(&self) -> Report {
        self.stats.report()
    }

    pub fn person(&self, id: u16) -> Option<&Person> {
        self.people.get(&id)
    }

    /// Lets the others know what changed about us; does nothing most of the time.
    fn introduce(&mut self, country: Option<Country>) {
        let quality = self.stats.quality();
        self.people.insert(self.id, Person { id: self.id, country, quality: Some(quality) });
        if self.told_country != country {
            self.told_country = country;
            let _ = self.outbox.send(ToServer::Country(country));
        }
        let news = self.told_quality.is_none_or(|(old, at)| {
            // The ping always wavers a little; that is not worth telling everyone.
            let moved = old.ping_ms.abs_diff(quality.ping_ms) > 10 + old.ping_ms / 5;
            let changed = moved || (old.loss_out, old.loss_in) != (quality.loss_out, quality.loss_in);
            changed && at.elapsed() >= Duration::from_secs(3)
        });
        if news {
            self.told_quality = Some((quality, Instant::now()));
            let _ = self.outbox.send(ToServer::Quality(quality));
        }
    }

    pub fn connection(&self) -> quinn::Connection {
        self.connection.clone()
    }

    pub fn runtime(&self) -> tokio::runtime::Handle {
        self.runtime.clone()
    }

    /// The one at the other end, if something is between `from` and `to`; `Some(None)` if it
    /// is in the channel, and nothing if nobody knows who that is.
    fn other(&self, from: u16, to: Option<u16>) -> Option<Option<u64>> {
        let Some(to) = to else { return Some(None) };
        let other = if from == self.id { to } else { from };
        self.members.get(&other).map(|m| Some(m.author))
    }

    pub fn member(&self, id: u16) -> Option<&Member> {
        self.members.get(&id)
    }

    /// Who is here under that number as an author.
    pub fn present(&self, author: u64) -> Option<&User> {
        self.members.values().find(|m| m.author == author).and_then(|m| self.users.get(&m.id))
    }

    pub fn role(&self, id: u16) -> Option<&acre_proto::Role> {
        self.house.as_ref()?.roles.get(self.members.get(&id)?.role as usize)
    }

    /// What we may do here.
    pub fn rights(&self) -> Rights {
        let admin = self.users.get(&self.id).is_some_and(|u| u.admin);
        // Before there were roles.
        let old = Rights { kick: admin, ban: admin, ..Rights::default() };
        if self.house.is_none() {
            return old;
        }
        self.role(self.id).map_or_else(Rights::default, |r| r.rights)
    }

    /// Whether people can write to each other here.
    pub fn chat(&self) -> bool {
        self.house.as_ref().is_some_and(|h| h.chat)
    }

    pub fn my_channel(&self) -> u16 {
        self.users.get(&self.id).map_or(0, |u| u.channel)
    }
}

#[allow(clippy::large_enum_variant)] // there is only one
pub enum Link {
    Offline,
    Connecting,
    Online(Online),
}

struct GameChannel {
    wanted: String,
    password: String,
    server: String,
}

pub struct State {
    pub config: Config,
    pub config_path: Option<PathBuf>,
    pub engine: Engine,
    pub link: Link,
    pub microphone_muted: bool,
    pub sound_muted: bool,
    /// The user's own push-to-talk key is held.
    pub talk_key_down: bool,
    /// Keys are for a text right now.
    pub typing: bool,
    pub transmitting: bool,
    /// What the server wants a voice to take, in bits per second.
    pub voice_bitrate: i32,
    /// Samples in one packet; the server has to have room for short ones.
    pub voice_packet: usize,
    /// Whether the server allows it.
    pub voice_activation: bool,
    /// Loudness of the microphone, 0 to 1, and how speech-like it is.
    pub input_level: f32,
    pub input_speech: f32,
    /// Lasting problems by area ("game", "microphone", ...), shown until resolved.
    pub problems: BTreeMap<&'static str, String>,
    pub notices: VecDeque<String>,
    /// What the user should know now, and since when they can see it.
    pub warning: Option<(String, Instant)>,
    pub chat: Chat,
    pub transfers: Transfers,
    streams: HashMap<u16, Stream>,
    /// "Stopped talking" messages held until the talker's last words have played.
    stopping: HashMap<u16, (String, Instant)>,
    game: Option<SyncSender<String>>,
    game_channel: Option<GameChannel>,
    /// Where the user was before the game moved them.
    home: Option<(String, String)>,
    /// The connection dropped, and this is when the next attempt starts.
    pub retry_at: Option<Instant>,
    /// Times the connection has dropped since the user asked for it.
    pub drops: u32,
    /// Last channel and its password, for reconnecting.
    last_channel: Option<(String, String)>,
    /// For the server we are on: one that was right, to use again after a connection
    /// dropped, and one it has not answered yet. Neither is written to disk.
    admin_password: Option<String>,
    tried_password: Option<String>,
    mix: Vec<i16>,
    /// What the speakers got since the microphone last asked, if its echo is to go.
    played: VecDeque<Played>,
}

/// What this PC cannot do.
fn lacking(spatial_audio: bool) -> BTreeMap<&'static str, String> {
    let text = "Windows' positional audio library is missing; direction and distance will not work.";
    (!spatial_audio).then(|| ("3D audio", text.into())).into_iter().collect()
}

impl State {
    pub fn new(config: Config, config_path: Option<PathBuf>) -> Self {
        let mut engine = Engine::new(config.acre());
        if let Some(dir) = config_path.as_ref().and_then(|p| p.parent()) {
            engine.cache_sounds_in(dir.join("sounds"));
        }
        let problems = lacking(engine.has_spatial_audio());
        Self {
            config,
            config_path,
            engine,
            link: Link::Offline,
            microphone_muted: false,
            sound_muted: false,
            talk_key_down: false,
            typing: false,
            transmitting: false,
            voice_bitrate: codec::BITRATE,
            voice_packet: codec::PACKET,
            voice_activation: true,
            input_level: 0.0,
            input_speech: 0.0,
            problems,
            notices: VecDeque::new(),
            warning: None,
            chat: Chat::default(),
            transfers: Transfers::default(),
            streams: HashMap::new(),
            stopping: HashMap::new(),
            game: None,
            game_channel: None,
            home: None,
            retry_at: None,
            drops: 0,
            last_channel: None,
            admin_password: None,
            tried_password: None,
            mix: Vec::new(),
            played: VecDeque::new(),
        }
    }

    pub fn shared(self) -> Shared {
        Arc::new(Mutex::new(self))
    }

    /// For what is not to be seen elsewhere, and matters.
    pub fn warn(&mut self, text: impl Into<String>) {
        self.notice(text);
        self.warning = self.notices.back().map(|n| (n.clone(), Instant::now()));
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        // Some come from the server.
        self.notices.push_back(text.into().chars().take(500).collect());
        while self.notices.len() > 200 {
            self.notices.pop_front();
        }
    }

    pub fn save_config(&mut self) {
        if let Some(Err(e)) = self.config_path.as_ref().map(|p| self.config.save(p)) {
            self.warn(format!("Settings could not be saved: {e:#}"));
        }
    }

    /// The user's choice, as far as the server they are on allows it.
    pub fn activation(&self) -> Activation {
        if self.online().is_some() && !self.voice_activation {
            return Activation::PushToTalk;
        }
        self.config.activation
    }

    pub fn online(&self) -> Option<&Online> {
        if let Link::Online(o) = &self.link {
            Some(o)
        } else {
            None
        }
    }

    pub fn is_talking(&self, id: u16) -> bool {
        match self.online() {
            Some(o) if o.id == id => self.transmitting,
            _ => self.streams.get(&id).is_some_and(Stream::is_playing),
        }
    }

    fn send(&self, message: ToServer) {
        if let Some(o) = self.online() {
            let _ = o.outbox.send(message);
        }
    }

    // ---- game ----------------------------------------------------------------

    pub fn on_game_connected(&mut self, game: SyncSender<String>) {
        self.game = Some(game);
        self.engine.on_game_connected();
        self.settle();
        self.notice("Arma 3 connected.");
        self.join_game_channel();
    }

    pub fn on_game_disconnected(&mut self) {
        self.engine.on_game_disconnected();
        self.settle();
        self.game = None;
        self.game_channel = None;
        self.notice("Arma 3 disconnected.");
    }

    pub fn on_game_message(&mut self, text: &str) {
        if text.starts_with("getVOIP") {
            self.engine.whereabouts = self.whereabouts();
        }
        self.engine.on_game_message(text);
        self.settle();
    }

    fn whereabouts(&self) -> Whereabouts {
        let Some(o) = self.online() else { return Whereabouts::default() };
        let channel = o.channels.iter().find(|c| c.id == o.my_channel());
        let address = self.config.server.trim().to_lowercase();
        Whereabouts {
            server: o.server.clone(),
            server_id: self.config.known_servers.get(&address).cloned().unwrap_or_default(),
            channel: channel.map_or(String::new(), |c| c.name.clone()),
            channel_id: channel.map_or(String::new(), |c| c.id.to_string()),
        }
    }

    /// Carries out what the engine asked for and tells the server what changed.
    fn settle(&mut self) {
        for action in self.engine.take_actions() {
            match action {
                Action::Game(text) => {
                    if let Some(g) = &self.game {
                        // Full only if the game stopped reading; it catches up by itself.
                        let _ = g.try_send(text);
                    }
                }
                Action::Broadcast(text) => self.send(ToServer::Plugin(text)),
                Action::JoinGameChannel { wanted, password, server } => {
                    self.game_channel = Some(GameChannel { wanted, password, server });
                    self.join_game_channel();
                }
                Action::LeaveGameChannel => {
                    if let Some((name, password)) = self.home.take() {
                        self.join_named(&name, password);
                    }
                }
                Action::SettingsChanged => {
                    self.config.set_acre(&self.engine.settings);
                    self.save_config();
                }
            }
        }
        let status = Status {
            microphone_muted: self.microphone_muted,
            sound_muted: self.sound_muted,
            in_game: self.engine.game_connected(),
        };
        let mut changed = false;
        if let Link::Online(o) = &mut self.link {
            if let Some(me) = o.users.get_mut(&o.id) {
                changed = me.status != status;
                me.status = status;
            }
        }
        if changed {
            self.send(ToServer::Status(status));
        }
    }

    fn join_game_channel(&mut self) {
        let Some(o) = self.online().filter(|_| self.config.follow_game) else { return };
        let list: Vec<_> = o.channels.iter().map(|c| (c.id, c.name.clone())).collect();
        let here = o.my_channel();
        let here_name = list.iter().find(|c| c.0 == here).map_or("", |c| &c.1).to_owned();
        let (found, password) = match &self.game_channel {
            Some(g) => (channel::find(&list, &g.wanted, &g.server), g.password.clone()),
            // The mission has not said which yet: any ACRE channel will do.
            None if here_name.contains("ACRE") => return,
            None => (channel::find(&list, "", ""), String::new()),
        };
        let found = found.or_else(|| list.iter().find(|c| c.1.contains("ACRE")).map(|c| c.0));
        match found {
            Some(id) if id != here => {
                if self.home.is_none() {
                    let password =
                        self.last_channel.clone().filter(|l| l.0 == here_name).map_or(String::new(), |l| l.1);
                    self.home = Some((here_name, password));
                }
                // What newer versions of the original try when the mission has none.
                let password = if password.is_empty() { "acre".to_owned() } else { password };
                self.join(id, password);
            }
            Some(_) => {}
            None => self.warn("This voice server has no channel for the mission (none with \"ACRE\" in its name)."),
        }
    }

    // ---- user ----------------------------------------------------------------

    pub fn join(&mut self, channel: u16, password: String) {
        if let Some(name) =
            self.online().and_then(|o| o.channels.iter().find(|c| c.id == channel)).map(|c| c.name.clone())
        {
            self.last_channel = Some((name, password.clone()));
            self.send(ToServer::Join { channel, password });
        }
    }

    fn join_named(&mut self, name: &str, password: String) -> bool {
        let id = self.online().and_then(|o| o.channels.iter().find(|c| c.name == name)).map(|c| c.id);
        if let Some(id) = id {
            self.join(id, password);
        }
        id.is_some()
    }

    /// Writes to that person, or to everyone in the channel. Files that are ready go with it.
    pub fn say(&mut self, to: Option<u64>, text: String) {
        if let Some(to) = self.address(to) {
            // For whoever it was about before.
            let files = self.transfers.take(to.0);
            self.send(ToServer::Say { to: to.1, text, files });
        }
    }

    /// Adds a reaction to a message there, or takes it back.
    pub fn react(&mut self, to: Option<u64>, number: u64, emoji: char, on: bool) {
        if let Some((_, to)) = self.address(to) {
            self.send(ToServer::React { to, number, emoji, on });
        }
    }

    /// Edits a message, or deletes it if there is no text.
    pub fn change(&mut self, to: Option<u64>, number: u64, text: Option<String>) {
        let gone = to.is_some_and(|who| self.online().is_none_or(|o| o.present(who).is_none()));
        if gone && text.is_none() {
            // They keep theirs, but that is no reason to keep ours.
            let me = acre_proto::Author { number: self.chat.me, name: String::new() };
            return self.chat.change(to, true, number, acre_proto::Change::Deleted(me));
        }
        if let Some((_, to)) = self.address(to) {
            self.send(ToServer::Change { to, number, text });
        }
    }

    /// Everything in the channel, or all by one author there.
    pub fn delete_all(&mut self, author: Option<u64>) {
        self.send(ToServer::DeleteAll(author));
    }

    /// Asks for messages from before those that are there, unless that has been done.
    pub fn earlier(&mut self) {
        let first = self.chat.channel.lines.front().map(|s| s.number);
        if let (Some(first), true) = (first, std::mem::take(&mut self.chat.channel.more)) {
            self.send(ToServer::Earlier(first));
        }
    }

    pub fn give_role(&mut self, id: u16, role: u8) {
        self.send(ToServer::GiveRole { id, role });
    }

    /// The same person as the server knows them, if they are here.
    #[allow(clippy::type_complexity)]
    fn address(&mut self, to: Option<u64>) -> Option<(Option<u64>, Option<u16>)> {
        let Some(who) = to else { return Some((None, None)) };
        let id = self.online()?.present(who).map(|u| u.id);
        if id.is_none() {
            let name = self.chat.people.get(&who).map_or("This person", |c| &c.name).to_owned();
            self.warn(format!("{name} is not here any more."));
        }
        id.map(|id| (to, Some(id)))
    }

    pub fn become_admin(&mut self, password: String) {
        self.tried_password = Some(password.clone());
        self.send(ToServer::Admin(password));
    }

    pub fn forget_admin_password(&mut self) {
        (self.admin_password, self.tried_password) = (None, None);
    }

    /// Kicks somebody, or also bans them. Only for administrators, like the next.
    pub fn dismiss(&mut self, id: u16, ban: bool, reason: String) {
        self.send(ToServer::Order(if ban { Order::Ban { id, reason } } else { Order::Kick { id, reason } }));
    }

    pub fn lift_ban(&mut self, number: u32) {
        self.send(ToServer::Order(Order::LiftBan(number)));
    }

    pub fn set_muted(&mut self, microphone: bool, sound: bool) {
        if sound != self.sound_muted {
            // The server sends no voice meanwhile; that must not count as loss.
            self.retire_streams();
        }
        self.microphone_muted = microphone;
        self.sound_muted = sound;
        self.settle();
    }

    // ---- voice server --------------------------------------------------------

    pub fn on_online(
        &mut self,
        welcome: ToClient,
        modern: bool,
        identity: String,
        outbox: UnboundedSender<ToServer>,
        connection: quinn::Connection,
    ) {
        let ToClient::Welcome { id, server, rules, channels, users, people } = welcome else { return };
        self.notice(format!("Connected to {server}."));
        let back = self.last_channel.take();
        let users = users.into_iter().map(|u| (u.id, u)).collect();
        let mut online = Online {
            id,
            server,
            channels,
            users,
            outbox,
            connection,
            stats: Stats::default(),
            people: people.into_iter().map(|p| (p.id, p)).collect(),
            administrators: rules.administrators,
            house: None,
            members: HashMap::new(),
            bans: Vec::new(),
            runtime: tokio::runtime::Handle::current(),
            identity,
            told_country: None,
            told_quality: None,
            departed: (0, 0),
        };
        online.introduce(self.config.country.country());
        self.link = Link::Online(online);
        self.voice_bitrate = rules.voice_bits.min(i32::MAX as u32) as i32;
        self.voice_activation = rules.voice_activation;
        self.retry_at = None;
        self.engine.on_voice_connected(id);
        self.settle();
        self.chat.leave_channel();
        if modern {
            self.send(ToServer::Modern);
        }
        if let Some(password) = self.admin_password.take() {
            self.become_admin(password);
        }
        let returned = back.is_some_and(|(name, password)| self.join_named(&name, password));
        if !returned && self.engine.game_connected() {
            self.join_game_channel();
        }
    }

    pub fn on_offline(&mut self, next: Link) {
        if let Link::Online(o) = &self.link {
            o.connection.close(0u32.into(), b"");
            self.notice("Disconnected from the voice server.");
        }
        self.forget_everyone();
        self.transfers.news += 1;
        // The server has forgotten them, too.
        self.transfers.uploads.clear();
        self.transfers.downloads.retain(|_, d| d.path.is_some());
        self.chat.save();
        self.link = next;
        self.settle();
    }

    fn forget_everyone(&mut self) {
        self.retire_streams();
        self.stopping.clear();
        self.engine.forget_peers();
    }

    fn retire_streams(&mut self) {
        let ids: Vec<u16> = self.streams.keys().copied().collect();
        ids.into_iter().for_each(|id| self.retire(id));
    }

    fn retire(&mut self, id: u16) {
        let (Some(s), Link::Online(o)) = (self.streams.remove(&id), &mut self.link) else { return };
        let score = s.score();
        o.departed = (o.departed.0 + score.0, o.departed.1 + score.1);
    }

    fn forget(&mut self, id: u16) {
        self.retire(id);
        self.stopping.remove(&id);
        self.engine.on_peer_gone(id);
    }

    pub fn on_server_message(&mut self, message: ToClient) {
        let Link::Online(o) = &mut self.link else { return };
        let (me, here) = (o.id, o.my_channel());
        match message {
            ToClient::Joined(user) => {
                let near = user.channel == here;
                let text = format!("{} connected.", user.name);
                o.users.insert(user.id, user);
                self.notice(text);
                if near {
                    self.engine.announce_again();
                }
            }
            ToClient::People(people) => {
                for p in people.into_iter().filter(|p| p.id != me && o.users.contains_key(&p.id)) {
                    o.people.insert(p.id, p);
                }
            }
            ToClient::Left(id) => {
                o.people.remove(&id);
                o.members.remove(&id);
                if let Some(u) = o.users.remove(&id) {
                    self.notice(format!("{} disconnected.", u.name));
                }
                self.forget(id);
            }
            ToClient::Moved { id, channel } => {
                let Some(u) = o.users.get_mut(&id) else { return };
                let before = std::mem::replace(&mut u.channel, channel);
                if id == me {
                    // The server sends what was written there.
                    self.chat.leave_channel();
                    self.forget_everyone();
                    self.engine.announce_again();
                } else if channel == here {
                    self.engine.announce_again();
                } else if before == here {
                    self.forget(id);
                }
            }
            ToClient::Status { id, status } => {
                if let Some(u) = o.users.get_mut(&id).filter(|_| id != me) {
                    u.status = status;
                }
            }
            ToClient::Plugin { from, text } => self.on_peer_message(from, text),
            ToClient::Notice(text) => self.warn(text),
            ToClient::Admin(id) => {
                if let Some(u) = o.users.get_mut(&id) {
                    u.admin = true;
                }
                // Others remember who one is by themselves.
                let forgetful = o.house.is_none();
                if id == me {
                    self.admin_password = self.tried_password.take().filter(|_| forgetful);
                }
            }
            ToClient::Bans(bans) => o.bans = bans,
            ToClient::House(mut house) => {
                house.roles.iter_mut().for_each(|r| r.name = tidy_name(&r.name));
                let folder = self.config_path.as_ref().and_then(|p| p.parent());
                let name: String = o.identity.chars().take(32).collect();
                let path = folder.map(|f| f.join("messages").join(format!("{name}.json")));
                self.chat.begin(house.author, path);
                o.house = Some(house);
            }
            ToClient::Members(members) => {
                let before = o.members.get(&me).map(|m| m.role);
                for m in members.into_iter().filter(|m| o.users.contains_key(&m.id)) {
                    o.members.insert(m.id, m);
                    if let Some(u) = o.users.get(&m.id).filter(|_| self.chat.people.contains_key(&m.author)) {
                        // They may have another name now.
                        self.chat.people.get_mut(&m.author).expect("just been there").name = tidy_name(&u.name);
                    }
                }
                let (now, rights) = (o.role(me).map(|r| r.name.clone()), o.rights());
                if !rights.ban {
                    o.bans.clear();
                }
                let changed = before.is_some() && before != o.members.get(&me).map(|m| m.role);
                self.voice_activation = rights.voice_activation;
                if let Some(name) = now.filter(|_| changed) {
                    self.warn(if name.is_empty() {
                        "You have no role any more.".to_owned()
                    } else {
                        format!("Your role is now {name}.")
                    });
                }
            }
            ToClient::Said(said) => {
                let with = match said.to {
                    None => None,
                    Some(to) if said.author.number == self.chat.me => {
                        let (Some(m), Some(u)) = (o.members.get(&to), o.users.get(&to)) else { return };
                        Some((m.author, u.name.clone()))
                    }
                    Some(_) => Some((said.author.number, said.author.name.clone())),
                };
                self.chat.add(said, with.as_ref().map(|(who, name)| (*who, name.as_str())));
            }
            ToClient::Reacted { from, author, to, number, emoji, on } => {
                if let Some(with) = o.other(from, to) {
                    self.chat.react(with, number, &author, emoji, on);
                }
            }
            ToClient::Changed { from, to, number, change } => {
                if let Some(with) = o.other(from, to) {
                    self.chat.change(with, from == me, number, change);
                }
            }
            ToClient::DeletedAll { author, by } => {
                self.chat.delete_all(author);
                self.notice(format!("{} deleted messages in this channel.", by.name));
            }
            ToClient::Earlier(more) => self.chat.channel.more = more,
            ToClient::Welcome { .. } | ToClient::Refused(_) | ToClient::Dismissed(_) => {}
        }
        self.settle();
    }

    fn on_peer_message(&mut self, from: u16, text: String) {
        if text.starts_with("ext_remoteStopSpeaking:") {
            if self.streams.get(&from).is_some_and(|s| !s.is_idle()) {
                self.stopping.insert(from, (text, Instant::now()));
                return;
            }
        } else if let Some((stop, _)) = self.stopping.remove(&from) {
            self.engine.on_peer_message(from, &stop);
        }
        self.engine.on_peer_message(from, &text);
    }

    pub fn on_voice(&mut self, from: u16, voice: Voice) {
        // Late words of someone who has gone; or a server making people up, each of whom
        // would take memory.
        let Some(o) = self.online() else { return };
        if from == o.id || o.users.get(&from).is_none_or(|u| u.channel != o.my_channel()) {
            return;
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.streams.entry(from) {
            let Ok(s) = Stream::new() else { return };
            slot.insert(s);
        }
        self.streams.get_mut(&from).unwrap().push(voice);
    }

    /// Housekeeping; call every 10 ms or so.
    pub fn tick(&mut self) {
        let done: Vec<u16> = self
            .stopping
            .iter()
            .filter(|(id, (_, since))| {
                since.elapsed() > Duration::from_millis(250) || self.streams.get(id).is_none_or(Stream::is_idle)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            let (stop, _) = self.stopping.remove(&id).unwrap();
            self.engine.on_peer_message(id, &stop);
        }
        if let Link::Online(o) = &mut self.link {
            if o.stats.is_due() {
                let path = o.connection.stats().path;
                let (heard, heard_lost) =
                    self.streams.values().map(Stream::score).fold(o.departed, |a, s| (a.0 + s.0, a.1 + s.1));
                o.stats.sample(
                    Totals { sent: path.sent_packets, sent_lost: path.lost_packets, heard, heard_lost },
                    path.rtt,
                );
                o.introduce(self.config.country.country());
                self.chat.save();
            }
        }
        self.settle();
    }

    // ---- audio ---------------------------------------------------------------

    /// Decides whether this moment of microphone input goes out.
    pub fn microphone_open(&mut self, speech: bool) -> bool {
        let able = !self.microphone_muted && !self.sound_muted && !self.engine.is_silenced() && self.online().is_some();
        let (direct, send) = match self.activation() {
            Activation::PushToTalk => (self.talk_key_down, self.talk_key_down || self.engine.wants_microphone()),
            Activation::Voice => (speech, speech),
        };
        self.engine.set_direct(able && direct);
        self.settle();
        self.transmitting = able && send;
        self.transmitting
    }

    pub fn send_voice(&self, voice: &Voice) {
        if let Some(o) = self.online() {
            let _ = o.connection.send_datagram(voice.to_server());
        }
    }

    /// Produces the next 10 ms for the speakers (interleaved).
    pub fn render(&mut self, out: &mut [i16], outputs: usize) {
        self.mix.clear();
        self.mix.resize(out.len(), 0);
        for (&id, stream) in &mut self.streams {
            let Some(mut voice): Option<[i16; FRAME]> = stream.pull() else { continue };
            let user = if let Link::Online(o) = &self.link { o.users.get(&id) } else { None };
            let gain = user.and_then(|u| self.config.people.get(&u.name)).copied().unwrap_or(1.0);
            if gain != 1.0 {
                acre_core::dsp::gain(&mut voice, gain);
            }
            if self.engine.in_control() {
                self.engine.feed_voice(id, &mut voice);
            } else if !self.engine.is_muted(id) {
                for (frame, s) in self.mix.chunks_exact_mut(outputs).zip(voice) {
                    // Front speakers only.
                    frame.iter_mut().take(2).for_each(|o| *o = o.saturating_add(s));
                }
            }
        }
        self.engine.mix(out, outputs);
        out.iter_mut().zip(&self.mix).for_each(|(o, m)| *o = o.saturating_add(*m));
        let volume = if self.sound_muted { 0.0 } else { self.config.volume };
        if volume != 1.0 {
            acre_core::dsp::gain(out, volume);
        }
        if self.config.echo_cancellation {
            // Nobody asks while there is no microphone.
            self.played.truncate(49);
            self.played.push_front(both_sides(out, outputs));
        }
    }

    /// What has been played since the last time, or nothing if echo may stay.
    pub fn take_played(&mut self) -> Option<Vec<Played>> {
        let played = self.played.drain(..).rev().collect();
        self.config.echo_cancellation.then_some(played)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(config: Config) -> (State, std::sync::mpsc::Receiver<String>) {
        let (game, messages) = std::sync::mpsc::sync_channel(100);
        let mut s = State::new(config, None);
        s.on_game_connected(game);
        (s, messages)
    }

    #[test]
    fn alone_with_a_microphone() {
        assert!(lacking(true).is_empty() && lacking(false).contains_key("3D audio"));
        let mut s = State::new(Config { activation: Activation::Voice, ..Config::default() }, None);
        assert!(!s.microphone_open(true), "nobody is there to hear it");
        s.send_voice(&Voice { sequence: 1, last: true, opus: vec![1].into() });
        s.on_peer_message(3, "ext_remoteStopSpeaking:3,2:3,".into());
        // An answer for a game that has gone.
        s.on_game_message("ping:");
    }

    #[test]
    fn notices_do_not_pile_up() {
        let mut s = State::new(Config::default(), None);
        (0..500).for_each(|i| s.notice(format!("{i}")));
        assert_eq!((s.notices.len(), s.notices[0].as_str()), (200, "300"));
        s.notice("x".repeat(10_000));
        assert_eq!(s.notices.back().unwrap().len(), 500);
    }

    #[test]
    fn what_the_game_sets_is_saved() {
        let folder = std::env::temp_dir().join(format!("crate-state-{}", std::process::id()));
        let path = folder.join("config.toml");
        let mut s = State::new(Config::default(), Some(path.clone()));
        s.on_game_message("setSetting:globalVolume,0.5,");
        assert_eq!(Config::load(&path).0.acre_global_volume, 0.5);
        // Somewhere it cannot be saved.
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, "").unwrap();
        s.on_game_message("setSetting:globalVolume,0.6,");
        assert!(s.notices.back().unwrap().contains("could not be saved"));
        std::fs::remove_file(folder).unwrap();
    }

    #[test]
    fn without_a_server_the_game_still_gets_answers() {
        let (mut s, messages) = state(Config::default());
        s.on_game_message("ping:");
        s.on_game_message("getVOIPChannelName:");
        s.join(3, "x".into());
        s.set_muted(true, true);
        assert!(!s.is_talking(3) && s.online().is_none());
        // Voices, news and the end of a connection that is not there.
        s.on_voice(3, Voice { sequence: 1, last: true, opus: vec![1].into() });
        s.on_server_message(ToClient::Left(3));
        s.on_offline(Link::Offline);
        let told: Vec<_> = messages.try_iter().collect();
        assert!(told[0].starts_with("pong:") && told.contains(&"handleGetVOIPChannelName:".to_owned()), "{told:?}");
        s.on_game_disconnected();
        assert_eq!(s.notices.back().unwrap(), "Arma 3 disconnected.");
    }

    #[test]
    fn volume_and_mute_apply_to_everything() {
        let peak = |config: Config, muted: bool| {
            let (mut s, _messages) = state(config);
            s.engine.on_voice_connected(1);
            s.on_game_message("updateSelf:0,0,0,0,1,0,0,");
            s.engine.on_peer_message(9, "ext_remoteStartSpeaking:9,0,2:9,0,,1.0,");
            s.on_game_message("updateSpeakingData:s,9,0,1,");
            s.sound_muted = muted;
            s.engine.feed_voice(9, &mut [8000; FRAME]);
            let mut out = [0i16; FRAME * 2];
            s.render(&mut out, 2);
            out.iter().map(|v| v.abs()).max().unwrap()
        };
        let full = peak(Config::default(), false);
        assert!(full > 1000);
        let half = peak(Config { volume: 0.5, ..Config::default() }, false);
        assert!((full / 2 - half).abs() <= 1, "{full} {half}");
        assert_eq!(peak(Config::default(), true), 0);
    }
}
