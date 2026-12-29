//! What there is to see and click in the window; `ui/app.js` draws it.

use crate::config::{Activation, Config};
use crate::country::{self, Shown};
use crate::gui::{self, Place, Stage};
use crate::net::{Network, IDENTITY_CHANGED};
use crate::state::{Link, Online, Shared, State};
use crate::stats::Report;
use crate::transfer::{self, Source, Transfers};
use crate::update::{self, Progress};
use crate::{audio, install, keys};
use acre_proto::{Author, Ban, Country, File, Grade, Quality, Role, Said};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one stays, unless closed.
const WARNING: Duration = Duration::from_secs(20);

pub fn options(place: Option<Place>) -> gui::Options {
    let folder = gui::folder().join("window");
    gui::Options { size: (420.0, 640.0), smallest: Some((340.0, 420.0)), place, theme: None, folder }
}

/// What the page can ask for.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Connect,
    Disconnect,
    Join {
        channel: u16,
        password: String,
    },
    Mute {
        microphone: bool,
        sound: bool,
    },
    Volume {
        name: String,
        volume: Option<f32>,
    },
    Dismiss {
        id: u16,
        ban: bool,
        reason: String,
    },
    LogIn(String),
    /// Conversations are named after the number of the other person as an author; the one of
    /// the channel is not.
    Say {
        to: Option<u64>,
        text: String,
    },
    OpenChat(Option<u64>),
    CloseChat(u64),
    /// Deletes our side of it.
    ForgetChat(u64),
    /// All of it has been seen.
    Read(Option<u64>),
    OpenLink(String),
    React {
        to: Option<u64>,
        number: u64,
        emoji: char,
        on: bool,
    },
    /// Without a text the message is deleted.
    Change {
        to: Option<u64>,
        number: u64,
        text: Option<String>,
    },
    DeleteAll(Option<u64>),
    Earlier,
    GiveRole {
        id: u16,
        role: u8,
    },
    /// Lets the user choose files to send.
    Attach,
    /// Sends something from the clipboard, which is in base 64.
    Paste {
        name: String,
        data: String,
    },
    /// Takes back a file that would go with the next message.
    Detach(u32),
    /// Saves a file that is with a message there, or shows where it is if that has been done.
    Save {
        to: Option<u64>,
        number: u64,
        id: String,
    },
    /// Whether a text is being written.
    Typing(bool),
    LiftBan(u32),
    CloseWarning,
    TrustIdentity,
    Restart,
    OpenSettings(bool),
    /// A key is about to be pressed that shall do this from now on.
    Choose(Key),
    Clear(Key),
    Set(Setting),
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Key {
    Talk,
    MuteMicrophone,
    MuteSound,
}

impl Key {
    fn slot(self, c: &mut Config) -> &mut Option<u16> {
        match self {
            Self::Talk => &mut c.talk_key,
            Self::MuteMicrophone => &mut c.mute_microphone_key,
            Self::MuteSound => &mut c.mute_sound_key,
        }
    }
}

/// Named as in `Config`.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Setting {
    Name(String),
    Server(String),
    Password(String),
    ConnectOnStart(bool),
    Microphone(Option<String>),
    Speakers(Option<String>),
    AutomaticGain(bool),
    MicrophoneGain(f32),
    Volume(f32),
    NoiseSuppression(bool),
    EchoCancellation(bool),
    Activation(Activation),
    VoiceThreshold(f32),
    FollowGame(bool),
    AutomaticUpdates(bool),
    Country(Shown),
    ChatOpen(bool),
}

/// Everything there is to see.
#[derive(Serialize)]
struct View {
    title: String,
    /// One of these three, or `channels`.
    login: Option<Login>,
    waiting: Option<Waiting>,
    settings: Option<Settings>,
    channels: Vec<Room>,
    statistics: Option<Statistics>,
    update: Option<Ready>,
    warning: Option<String>,
    problems: Vec<Problem>,
    needs_key: bool,
    speaking: Speaking,
    me: Me,
    chat: Option<Chat>,
    chat_open: bool,
    /// Whether to have room for the chat. Not only once it is there: the window should not
    /// change with every break of the connection.
    wide: bool,
    /// Goes up when somebody wants something.
    calls: u64,
    game: Game,
    microphone_muted: bool,
    sound_muted: bool,
    /// Those we can give, by their place in the list; none if we cannot.
    roles: Vec<(u8, String)>,
}

/// Who we are to the others.
#[derive(Serialize)]
struct Me {
    name: String,
    color: Option<String>,
    flag: Option<(usize, &'static str)>,
    /// What one has to do to talk.
    how: String,
}

#[derive(Serialize)]
struct Chat {
    talks: Vec<Talk>,
    /// Changes when those of the open one do, which the page then asks for: there can be
    /// very many of them.
    lines: u64,
    /// Whether there are older ones to ask for.
    more: bool,
    /// What will go with the next message there.
    uploads: Vec<Upload>,
    files: bool,
    reactions: bool,
    /// Those of others.
    delete_messages: bool,
}

/// Which conversation, and what has happened to messages and to downloads.
type Lines = (Option<u64>, u64, u64);

#[derive(Serialize)]
struct Upload {
    key: u32,
    name: String,
    size: u64,
    /// 0 to 1; 1 is ready to go.
    share: f64,
    error: Option<String>,
}

#[derive(Serialize)]
struct Line {
    /// The server's, to tell them apart.
    number: u64,
    name: String,
    color: Option<String>,
    author: u64,
    mine: bool,
    /// Seconds since 1970.
    at: u64,
    text: String,
    files: Vec<Attached>,
    reactions: Vec<Reaction>,
    edited: bool,
    /// By whom; empty if by the one who wrote it.
    deleted: Option<String>,
}

#[derive(Serialize)]
struct Attached {
    /// As a text: it has more digits than a number in the page.
    id: String,
    name: String,
    size: u64,
    picture: Option<(u32, u32)>,
    link: Option<String>,
    /// How much of it has been saved, 0 to 1.
    saving: Option<f64>,
    saved: bool,
    error: Option<String>,
}

#[derive(Serialize)]
struct Reaction {
    emoji: char,
    names: Vec<String>,
    mine: bool,
}

#[derive(Serialize)]
struct Talk {
    who: Option<u64>,
    name: String,
    symbol: Option<char>,
    here: bool,
    unread: usize,
    open: bool,
}

#[derive(Serialize)]
struct Login {
    name: String,
    server: String,
    password: String,
    connect_on_start: bool,
}

#[derive(Serialize)]
struct Waiting {
    text: String,
    /// Whether one could try right now instead.
    paused: bool,
}

#[derive(Serialize)]
struct Room {
    id: u16,
    name: String,
    symbol: Option<char>,
    locked: bool,
    /// How many others it is inside of.
    depth: u8,
    here: bool,
    people: Vec<Someone>,
}

#[derive(Serialize)]
struct Someone {
    id: u16,
    name: String,
    me: bool,
    talking: bool,
    /// Place of the flag, and whose it is.
    flag: Option<(usize, &'static str)>,
    /// Number as an author; servers from before CRATE 0.3 have none.
    author: Option<u64>,
    color: Option<String>,
    /// Its name, and place in the list.
    role: String,
    rank: u8,
    /// Whether they can kick or ban.
    admin: bool,
    /// What we can do to them.
    can_kick: bool,
    can_ban: bool,
    can_give: bool,
    in_game: bool,
    microphone_muted: bool,
    sound_muted: bool,
    volume: f32,
    line: Option<Signal>,
}

/// How good somebody's connection is.
#[derive(Serialize)]
struct Signal {
    grade: &'static str,
    ping: String,
    meaning: String,
}

#[derive(Serialize)]
struct Statistics {
    parts: [Part; 4],
    meaning: String,
}

#[derive(Serialize)]
struct Part {
    icon: &'static str,
    name: &'static str,
    value: String,
    bad: bool,
}

#[derive(Serialize)]
struct Ready {
    text: String,
    possible: bool,
}

#[derive(Serialize)]
struct Problem {
    text: String,
    /// It is that the server is not who it was.
    identity: bool,
}

#[derive(Serialize)]
struct Speaking {
    on: bool,
    icon: &'static str,
    text: &'static str,
}

#[derive(Serialize)]
struct Game {
    connected: bool,
    version: Option<String>,
}

#[derive(Serialize)]
struct Settings {
    speakers: Devices,
    volume: f32,
    microphone: Devices,
    /// 0 to 1.
    level: f32,
    automatic_gain: bool,
    microphone_gain: f32,
    noise_suppression: bool,
    echo_cancellation: bool,
    /// The one in effect, and whether there is a choice.
    activation: Activation,
    voice_activation: bool,
    voice_threshold: f32,
    hears_speech: bool,
    keys: Vec<Choice>,
    country: Shown,
    /// Name of the one set in Windows.
    region: &'static str,
    follow_game: bool,
    automatic_updates: bool,
    version: String,
    /// The name of ours, if there are any here.
    role: Option<String>,
    /// Whether one can get one with a password.
    role_passwords: bool,
    ban: bool,
    bans: Vec<Banned>,
}

#[derive(Serialize)]
struct Devices {
    /// None: as in Windows.
    chosen: Option<String>,
    unplugged: bool,
    all: Vec<(String, String)>,
}

#[derive(Serialize)]
struct Choice {
    key: Key,
    label: &'static str,
    name: Option<String>,
    choosing: bool,
}

#[derive(Serialize)]
struct Banned {
    number: u32,
    name: String,
    why: String,
}

pub struct App {
    /// Looks for a held key, when choosing one.
    pub pressed: fn() -> Option<u16>,
    /// Shows a page in the browser.
    pub browse: fn(&str),
    /// Lets the user choose files.
    pub choose_files: fn() -> Vec<PathBuf>,
    /// Shows a file in its folder.
    pub reveal: fn(&Path),
    pub downloads: PathBuf,
    program: PathBuf,
    update: update::Status,
    state: Shared,
    network: Network,
    settings_open: bool,
    /// With whom; without a name, the channel.
    talk: Option<u64>,
    /// What the messages were made of last, and how often that has changed.
    lines: (Option<Lines>, u64),
    /// For what, and whether no key has been down since, as the one that brought us here
    /// is not meant.
    choosing: Option<(Key, bool)>,
    /// Microphones, speakers.
    devices: [Vec<(String, String)>; 2],
    /// Replaced by a newer version, which is running already.
    replaced: bool,
}

impl App {
    pub fn new(program: PathBuf, state: Shared, network: Network, update: update::Status) -> Self {
        Self {
            pressed: keys::any_down,
            browse: install::open_page,
            choose_files: install::choose_files,
            reveal: install::reveal,
            downloads: install::downloads(),
            program,
            update,
            state,
            network,
            settings_open: false,
            talk: None,
            lines: (None, 0),
            choosing: None,
            devices: Default::default(),
            replaced: false,
        }
    }

    /// Somebody whose conversation is gone, as after a disconnect, is not open either.
    fn open_talk(&self) -> Option<u64> {
        self.talk.filter(|who| self.state.lock().chat.people.get(who).is_some_and(|c| c.shown))
    }

    fn edit(&self, change: impl FnOnce(&mut Config)) {
        let mut s = self.state.lock();
        let before = s.config.clone();
        change(&mut s.config);
        if s.config != before {
            s.save_config();
        }
    }

    fn choose(&mut self) {
        const ESCAPE: u16 = 0x1b;
        let Some((key, ready)) = self.choosing else { return };
        match (self.pressed)() {
            None => self.choosing = Some((key, true)),
            Some(pressed) if ready => {
                self.choosing = None;
                if pressed != ESCAPE {
                    self.edit(|c| *key.slot(c) = Some(pressed));
                }
            }
            Some(_) => {}
        }
    }

    fn restart(&mut self) {
        let (in_game, connect) = {
            let s = self.state.lock();
            (s.engine.game_connected(), !matches!(s.link, Link::Offline))
        };
        if in_game {
            return;
        }
        match update::apply_and_restart(&self.program, connect) {
            Ok(_) => self.replaced = true,
            Err(e) => *self.update.lock() = Progress::Failed(format!("{e:#}")),
        }
    }

    fn settings(&self, s: &State) -> Settings {
        let c = &s.config;
        let devices = |chosen: &Option<String>, all: &[(String, String)]| Devices {
            chosen: chosen.clone(),
            unplugged: chosen.as_ref().is_some_and(|id| !all.iter().any(|d| d.0 == *id)),
            all: all.to_vec(),
        };
        let slots = [
            (Key::Talk, "Push-to-talk key", c.talk_key),
            (Key::MuteMicrophone, "Mute mic key", c.mute_microphone_key),
            (Key::MuteSound, "Mute sound key", c.mute_sound_key),
        ];
        let version = format!("CRATE {}", acre_update::CURRENT);
        let online = s.online();
        Settings {
            speakers: devices(&c.speakers, &self.devices[1]),
            volume: c.volume,
            microphone: devices(&c.microphone, &self.devices[0]),
            // Finer than anybody sees would mean news all the time.
            level: (((20.0 * s.input_level.max(1e-5).log10() + 60.0) / 60.0).clamp(0.0, 1.0) * 100.0).round() / 100.0,
            automatic_gain: c.automatic_gain,
            microphone_gain: c.microphone_gain,
            noise_suppression: c.noise_suppression,
            echo_cancellation: c.echo_cancellation,
            activation: s.activation(),
            voice_activation: s.voice_activation || online.is_none(),
            voice_threshold: c.voice_threshold,
            hears_speech: s.input_speech >= c.voice_threshold,
            keys: slots
                .map(|(key, label, slot)| Choice {
                    key,
                    label,
                    name: slot.map(keys::name),
                    choosing: self.choosing.is_some_and(|c| c.0 == key),
                })
                .into(),
            country: c.country.clone(),
            region: country::region().and_then(country::find).map_or("not set", |f| f.1),
            follow_game: c.follow_game,
            automatic_updates: c.automatic_updates,
            version: match &*self.update.lock() {
                Progress::Latest => format!("{version}, the latest version"),
                Progress::Downloading(new) => format!("{version}. Downloading {new}…"),
                Progress::Ready(new) => format!("{version}. {new} is ready"),
                Progress::Failed(e) => format!("{version}. No update: {e}"),
                Progress::Unknown => version,
            },
            role: online.filter(|o| o.administrators || o.house.as_ref().is_some_and(|h| h.roles.len() > 1)).map(|o| {
                let old = if o.rights().ban { "Administrator" } else { "" };
                o.role(o.id).map_or(old, |r| &r.name).to_owned()
            }),
            role_passwords: online.is_some_and(|o| o.administrators),
            ban: online.is_some_and(|o| o.rights().ban),
            bans: online.map_or(Vec::new(), |o| o.bans.iter().map(banned).collect()),
        }
    }
}

impl Stage for App {
    fn view(&mut self) -> Option<Value> {
        self.choose();
        if self.replaced {
            return None;
        }
        let open = self.open_talk();
        let s = self.state.lock();
        let c = &s.config;
        let online = s.online();
        let lines = online.map(|_| (open, s.chat.news, s.transfers.news));
        if self.lines.0 != lines {
            self.lines = (lines, self.lines.1 + 1);
        }
        let offline = matches!(s.link, Link::Offline);
        let in_game = s.engine.game_connected();
        let retry_in = s.retry_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs() + 1);
        let view = View {
            title: install::title(online.map(|o| o.server.as_str())),
            login: offline.then(|| Login {
                name: c.name.clone(),
                server: c.server.clone(),
                password: c.password.clone(),
                connect_on_start: c.connect_on_start,
            }),
            waiting: (!offline && online.is_none()).then(|| Waiting {
                text: match (retry_in, s.drops) {
                    (Some(t), 1..) => format!("Connection lost. Reconnecting in {t} s…"),
                    (Some(t), 0) => format!("No connection yet. Trying again in {t} s…"),
                    (None, 1..) => format!("Reconnecting to {}…", c.server),
                    (None, 0) => format!("Connecting to {}…", c.server),
                },
                paused: retry_in.is_some(),
            }),
            settings: self.settings_open.then(|| self.settings(&s)),
            channels: online.map_or(Vec::new(), |o| rooms(&s, o)),
            statistics: online.map(|o| statistics(&o.report(), s.drops)),
            update: match &*self.update.lock() {
                Progress::Ready(v) => Some(Ready { text: format!("CRATE {v} is ready"), possible: !in_game }),
                _ => None,
            },
            warning: s.warning.as_ref().filter(|w| w.1.elapsed() < WARNING).map(|w| w.0.clone()),
            problems: s
                .problems
                .iter()
                .map(|(area, problem)| Problem {
                    text: format!("{}{}: {problem}", area[..1].to_uppercase(), &area[1..]),
                    identity: problem == IDENTITY_CHANGED,
                })
                .collect(),
            needs_key: s.activation() == Activation::PushToTalk && c.talk_key.is_none(),
            speaking: speaking(s.transmitting, s.engine.speaking_as()),
            me: Me {
                name: online.and_then(|o| o.users.get(&o.id)).map_or(&c.name, |u| &u.name).clone(),
                color: online.and_then(|o| color(o, o.id)),
                flag: c.country.country().and_then(country::find),
                how: match (s.activation(), c.talk_key) {
                    (Activation::Voice, _) => "Voice activation".into(),
                    (_, Some(key)) => format!("Push to talk: {}", keys::name(key)),
                    (_, None) => "Push to talk".into(),
                },
            },
            chat_open: c.chat_open,
            wide: c.chat_open && !offline && online.is_none_or(Online::chat),
            chat: online.filter(|o| o.chat()).map(|o| chat(&s, o, self.talk, self.lines.1)),
            calls: s.chat.calls,
            game: Game {
                connected: in_game,
                version: s.engine.mod_version().filter(|_| in_game).map(|v| format!("ACRE2 {v}")),
            },
            microphone_muted: s.microphone_muted,
            sound_muted: s.sound_muted,
            roles: online.map_or(Vec::new(), roles),
        };
        Some(serde_json::to_value(view).expect("nothing in it can fail"))
    }

    fn act(&mut self, action: Value) -> anyhow::Result<()> {
        match serde_json::from_value(action)? {
            Action::Connect => self.network.connect(),
            Action::Disconnect => self.network.disconnect(),
            Action::Join { channel, password } => self.state.lock().join(channel, password),
            Action::Mute { microphone, sound } => self.state.lock().set_muted(microphone, sound),
            Action::Volume { name, volume: Some(volume) } => {
                self.edit(|c| _ = c.people.insert(name, volume.clamp(0.0, 3.0)));
            }
            Action::Volume { name, volume: None } => self.edit(|c| _ = c.people.remove(&name)),
            Action::Dismiss { id, ban, reason } => self.state.lock().dismiss(id, ban, reason),
            Action::LogIn(password) => self.state.lock().become_admin(password),
            Action::Say { to, text } => self.state.lock().say(to, text),
            Action::React { to, number, emoji, on } => self.state.lock().react(to, number, emoji, on),
            Action::Change { to, number, text } => self.state.lock().change(to, number, text),
            Action::DeleteAll(author) => self.state.lock().delete_all(author),
            Action::Earlier => self.state.lock().earlier(),
            Action::GiveRole { id, role } => self.state.lock().give_role(id, role),
            Action::OpenChat(who) => {
                if let Some(who) = who {
                    let mut s = self.state.lock();
                    if let Some(name) = s.online().and_then(|o| o.present(who)).map(|u| u.name.clone()) {
                        s.chat.start(who, &name);
                    }
                }
                self.talk = who;
            }
            Action::CloseChat(who) => {
                self.state.lock().chat.close(who);
                self.talk.take_if(|t| *t == who);
            }
            Action::ForgetChat(who) => {
                self.state.lock().chat.forget(who);
                self.talk.take_if(|t| *t == who);
            }
            Action::Read(who) => {
                if let Some(talk) = self.state.lock().chat.with(who) {
                    talk.unread = 0;
                }
            }
            Action::Attach => {
                // The window goes on meanwhile.
                let (choose, state, to) = (self.choose_files, self.state.clone(), self.open_talk());
                std::thread::spawn(move || {
                    choose().into_iter().for_each(|path| transfer::attach(&state, to, Source::Path(path)));
                });
            }
            Action::Paste { name, data } => {
                let data = base64::engine::general_purpose::STANDARD.decode(data)?;
                transfer::attach(&self.state, self.open_talk(), Source::Data(name, data));
            }
            Action::Detach(key) => self.state.lock().transfers.uploads.retain(|u| u.key != key),
            Action::Save { to, number, id } => {
                let mut s = self.state.lock();
                let id: u64 = id.parse()?;
                let said = s.chat.with(to).and_then(|t| t.find(number));
                let file = said.and_then(|s| s.files.iter().find(|f| f.id == id).cloned());
                let saved = s.transfers.downloads.get(&id).and_then(|d| d.path.clone()).filter(|p| p.exists());
                drop(s);
                match (saved, file) {
                    (Some(path), _) => (self.reveal)(&path),
                    (None, Some(file)) => transfer::save(&self.state, file, self.downloads.clone()),
                    _ => {}
                }
            }
            Action::Typing(typing) => self.state.lock().typing = typing,
            Action::OpenLink(address) => {
                // Nothing but web pages: other addresses can start programs.
                let page = tauri::Url::parse(&address).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
                page.iter().for_each(|p| (self.browse)(p.as_str()));
            }
            Action::LiftBan(number) => self.state.lock().lift_ban(number),
            Action::CloseWarning => self.state.lock().warning = None,
            Action::TrustIdentity => {
                self.edit(|c| _ = c.known_servers.remove(&c.server.trim().to_lowercase()));
                self.network.connect();
            }
            Action::Restart => self.restart(),
            Action::OpenSettings(open) => {
                self.settings_open = open;
                self.choosing = None;
                if open {
                    self.devices = [audio::devices(true), audio::devices(false)];
                }
            }
            Action::Choose(key) => self.choosing = Some((key, false)),
            Action::Clear(key) => self.edit(|c| *key.slot(c) = None),
            Action::Set(setting) => self.edit(|c| set(c, setting)),
        }
        Ok(())
    }

    fn pause(&self) -> Duration {
        Duration::from_millis(match (self.choosing, self.settings_open) {
            (Some(_), _) => 15,
            (_, true) => 50,
            _ => 100,
        })
    }

    fn more(&mut self) -> Value {
        let open = self.open_talk();
        let mut s = self.state.lock();
        let s = &mut *s;
        let lines = s.chat.with(open).map(|t| &t.lines);
        let Some(lines) = lines else { return Value::Null };
        let (lines, me) = (lines.clone(), s.chat.me);
        let Some(o) = s.online() else { return Value::Null };
        let house = o.house.clone();
        let roles = house.map_or(Vec::new(), |h| h.roles);
        let lines: Vec<_> = lines.iter().map(|said| written(said, me, &roles, &s.transfers)).collect();
        serde_json::json!({ "number": self.lines.1, "with": open, "lines": lines })
    }

    fn picture(&mut self, id: u64, show: Box<dyn FnOnce(transfer::Picture) + Send>) {
        transfer::picture(&self.state, id, show);
    }

    fn dropped(&mut self, files: Vec<PathBuf>) {
        let to = self.open_talk();
        files.into_iter().for_each(|path| transfer::attach(&self.state, to, Source::Path(path)));
    }

    fn leave(&mut self, place: Place) {
        // Of a maximized one, only that.
        self.edit(|c| {
            c.window =
                Some(Place { maximized: place.maximized, ..c.window.filter(|_| place.maximized).unwrap_or(place) })
        });
    }
}

fn set(c: &mut Config, setting: Setting) {
    match setting {
        Setting::Name(v) => c.name = v,
        Setting::Server(v) => c.server = v,
        Setting::Password(v) => c.password = v,
        Setting::ConnectOnStart(v) => c.connect_on_start = v,
        Setting::Microphone(v) => c.microphone = v,
        Setting::Speakers(v) => c.speakers = v,
        Setting::AutomaticGain(v) => c.automatic_gain = v,
        Setting::MicrophoneGain(v) => c.microphone_gain = v.clamp(0.0, 4.0),
        Setting::Volume(v) => c.volume = v.clamp(0.0, 2.0),
        Setting::NoiseSuppression(v) => c.noise_suppression = v,
        Setting::EchoCancellation(v) => c.echo_cancellation = v,
        Setting::Activation(v) => c.activation = v,
        Setting::VoiceThreshold(v) => c.voice_threshold = v.clamp(0.05, 0.98),
        Setting::FollowGame(v) => c.follow_game = v,
        Setting::AutomaticUpdates(v) => c.automatic_updates = v,
        Setting::Country(v) => c.country = v,
        Setting::ChatOpen(v) => c.chat_open = v,
    }
}

fn rooms(s: &State, o: &Online) -> Vec<Room> {
    let here = o.users.get(&o.id).map(|u| u.channel);
    let mut users: Vec<_> = o.users.values().map(|u| (u.name.to_lowercase(), u)).collect();
    users.sort_by(|a, b| a.0.cmp(&b.0));
    let (mine, rights) = (o.member(o.id).map_or(0, |m| m.role), o.rights());
    let someone = |u: &acre_proto::User| {
        let person = o.person(u.id);
        let member = o.member(u.id);
        let rank = member.map_or(0, |m| m.role);
        let below = u.id != o.id && rank >= mine;
        Someone {
            author: member.map(|m| m.author),
            color: color(o, u.id),
            role: o.role(u.id).map_or(String::new(), |r| r.name.clone()),
            rank,
            can_kick: below && rights.kick,
            can_ban: below && rights.ban,
            can_give: below && rights.give_roles,
            id: u.id,
            name: u.name.clone(),
            me: u.id == o.id,
            talking: s.is_talking(u.id),
            flag: person.and_then(|p| p.country).and_then(|c: Country| country::find(c)),
            admin: u.admin,
            in_game: u.status.in_game,
            microphone_muted: u.status.microphone_muted,
            sound_muted: u.status.sound_muted,
            volume: s.config.people.get(&u.name).copied().unwrap_or(1.0),
            line: person.and_then(|p| p.quality).map(|q| line(&q)),
        }
    };
    o.channels
        .iter()
        .map(|c| Room {
            id: c.id,
            name: c.name.clone(),
            symbol: c.symbol,
            locked: c.locked,
            depth: c.depth,
            here: here == Some(c.id),
            people: users.iter().filter(|u| u.1.channel == c.id).map(|u| someone(u.1)).collect(),
        })
        .collect()
}

fn hex(color: Option<[u8; 3]>) -> Option<String> {
    color.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
}

fn color(o: &Online, id: u16) -> Option<String> {
    hex(o.role(id).and_then(|r| r.color))
}

/// Ours and those below, the last of which is none.
fn roles(o: &Online) -> Vec<(u8, String)> {
    let (Some(house), Some(me)) = (&o.house, o.member(o.id)) else { return Vec::new() };
    let below = house.roles.iter().enumerate().skip(me.role as usize);
    below.filter(|_| o.rights().give_roles).map(|(i, r)| (i as u8, r.name.clone())).collect()
}

fn chat(s: &State, o: &Online, open: Option<u64>, lines: u64) -> Chat {
    // Somebody whose conversation is gone, as after a disconnect, is not open either.
    let open = open.filter(|who| s.chat.people.get(who).is_some_and(|c| c.shown));
    let channel = o.channels.iter().find(|c| c.id == o.my_channel());
    let first = Talk {
        who: None,
        name: channel.map_or(String::new(), |c| c.name.clone()),
        symbol: channel.and_then(|c| c.symbol),
        here: true,
        unread: s.chat.channel.unread,
        open: open.is_none(),
    };
    let mut others: Vec<_> = s.chat.people.iter().filter(|(_, talk)| talk.shown).collect();
    others.sort_by_key(|(_, talk)| talk.name.to_lowercase());
    let others = others.into_iter().map(|(who, talk)| Talk {
        who: Some(*who),
        name: talk.name.clone(),
        symbol: None,
        here: o.present(*who).is_some(),
        unread: talk.unread,
        open: open == Some(*who),
    });
    let shown = open.map_or(&s.chat.channel, |who| &s.chat.people[&who]);
    let rights = o.rights();
    let uploads = s.transfers.uploads.iter().filter(|u| u.to == open).map(|u| Upload {
        key: u.key,
        name: u.name.clone(),
        size: u.size,
        share: match u.file {
            Some(_) => 1.0,
            // All of it is under way, but not there.
            None => part(u.sent, u.size).min(0.99),
        },
        error: u.error.clone(),
    });
    Chat {
        talks: std::iter::once(first).chain(others).collect(),
        lines,
        more: shown.more,
        uploads: uploads.collect(),
        files: rights.file_bytes > 0,
        reactions: rights.reactions,
        delete_messages: rights.delete_messages,
    }
}

/// Finer than anybody sees would mean news all the time.
fn part(there: u64, all: u64) -> f64 {
    (there as f64 / all.max(1) as f64 * 100.0).round() / 100.0
}

fn written(said: &Said, me: u64, roles: &[Role], transfers: &Transfers) -> Line {
    let role = roles.iter().find(|r| r.name == said.role);
    let attached = |f: &File| {
        let d = transfers.downloads.get(&f.id);
        Attached {
            id: f.id.to_string(),
            name: f.name.clone(),
            size: f.size,
            picture: f.picture,
            link: f.link.clone(),
            saving: d.filter(|d| d.path.is_none() && d.error.is_none()).map(|d| part(d.got, d.size)),
            saved: d.is_some_and(|d| d.path.is_some()),
            error: d.and_then(|d| d.error.clone()),
        }
    };
    let by = |by: &Author| if by.number == said.author.number { String::new() } else { by.name.clone() };
    let name = |a: &Author| if a.number == me { "you".into() } else { a.name.clone() };
    Line {
        number: said.number,
        name: said.author.name.clone(),
        color: hex(role.and_then(|r| r.color)),
        author: said.author.number,
        mine: said.author.number == me,
        at: said.at,
        text: said.text.clone(),
        files: said.files.iter().map(attached).collect(),
        reactions: said
            .reactions
            .iter()
            .map(|r| Reaction {
                emoji: r.emoji,
                names: r.who.iter().map(name).collect(),
                mine: r.who.iter().any(|a| a.number == me),
            })
            .collect(),
        edited: said.edited,
        deleted: said.deleted.as_ref().map(by),
    }
}

fn line(q: &Quality) -> Signal {
    let (grade, word) = match q.grade() {
        Grade::Good => ("good", "Good connection"),
        Grade::Fair => ("fair", "Some packet loss"),
        Grade::Poor => ("poor", "Bad connection"),
    };
    let share = |v: u16| format!("{:.1}%", v as f32 / 100.0);
    let (out, heard) = (share(q.loss_out), q.loss_in.map_or("–".into(), share));
    Signal {
        grade,
        ping: if q.ping_ms == 0 { "<1 ms".into() } else { format!("{} ms", q.ping_ms) },
        meaning: format!("{word}\nPing {} ms\nLoss {out} out, {heard} in", q.ping_ms),
    }
}

fn statistics(r: &Report, drops: u32) -> Statistics {
    let ping = r.ping.as_secs_f32() * 1000.0;
    let share = |l: f32| format!("{:.1}%", l * 100.0);
    let part = |icon, name, value, bad| Part { icon, name, value, bad };
    let drops = match drops {
        0 => "The connection has not dropped.".to_owned(),
        1 => "The connection dropped once and was restored.".to_owned(),
        n => format!("The connection dropped {n} times and was restored."),
    };
    Statistics {
        parts: [
            part("clock", "Connected", clock(r.connected), false),
            part("signal", "Ping", if ping < 1.0 { "<1 ms".into() } else { format!("{ping:.0} ms") }, ping > 150.0),
            part("up", "Loss out", share(r.loss_out), r.loss_out > 0.03),
            part("down", "Loss in", r.loss_in.map_or("–".into(), share), r.loss_in.is_some_and(|l| l > 0.03)),
        ],
        meaning: format!(
            "Time connected, ping, and packet loss over the last 30 seconds.\n\
             Up: what you send. Down: other people's voices, shown once someone talks.\n{drops}"
        ),
    }
}

fn speaking(on: bool, how: Option<acre_core::Speaking>) -> Speaking {
    use acre_core::Speaking::*;
    let (icon, text) = match (on, how) {
        (true, Some(Radio)) => ("radio", "Talking on the radio"),
        (true, Some(Intercom)) => ("headset", "Talking on the intercom"),
        (true, Some(Zeus | God)) => ("bolt", "Talking as Zeus"),
        _ => ("speech", "Talking"),
    };
    Speaking { on, icon, text }
}

fn banned(ban: &Ban) -> Banned {
    let text = format!("{}, by {}", ban.date, ban.by);
    let why = if ban.reason.is_empty() { text } else { format!("{text}: {}", ban.reason) };
    Banned { number: ban.number, name: ban.name.clone(), why }
}

fn clock(time: Duration) -> String {
    let s = time.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        hours => format!("{hours}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_in_hours_only_when_there_are_any() {
        let shown = [5, 65, 3599, 3600, 90_061].map(|s| clock(Duration::from_secs(s)));
        assert_eq!(shown, ["0:05", "1:05", "59:59", "1:00:00", "25:01:01"]);
    }
}
