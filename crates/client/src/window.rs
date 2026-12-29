//! What there is to see and click in the window; `ui/app.js` draws it.

use crate::chat::Line;
use crate::config::{Activation, Config};
use crate::country::{self, Shown};
use crate::gui::{self, Place, Stage};
use crate::net::{Network, IDENTITY_CHANGED};
use crate::state::{Link, Online, Shared, State};
use crate::stats::Report;
use crate::update::{self, Progress};
use crate::{audio, install, keys};
use acre_proto::{Ban, Country, Grade, Quality};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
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
    /// Conversations are named after the other person; the one of the channel is not.
    Say {
        to: Option<String>,
        text: String,
    },
    OpenChat(Option<String>),
    CloseChat(String),
    /// All of it has been seen.
    Read(Option<String>),
    OpenLink(String),
    React {
        to: Option<String>,
        number: u64,
        emoji: char,
        on: bool,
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
    ChatBeside(bool),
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
    /// Whether it is there next to the channels, if there is room.
    chat_beside: bool,
    /// Goes up when somebody wants something.
    calls: u64,
    game: Game,
    microphone_muted: bool,
    sound_muted: bool,
    admin: bool,
}

/// Who we are to the others.
#[derive(Serialize)]
struct Me {
    name: String,
    flag: Option<(usize, &'static str)>,
    /// What one has to do to talk.
    how: String,
}

#[derive(Serialize)]
struct Chat {
    talks: Vec<Talk>,
    /// Of the one that is open.
    lines: Vec<Line>,
    /// Our name there, to find our own reactions by.
    me: String,
}

#[derive(Serialize)]
struct Talk {
    who: Option<String>,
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
    admin: bool,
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
    /// Whether we are an administrator, if that is possible here.
    admin: Option<bool>,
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
    program: PathBuf,
    update: update::Status,
    state: Shared,
    network: Network,
    settings_open: bool,
    /// With whom; without a name, the channel.
    talk: Option<String>,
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
            program,
            update,
            state,
            network,
            settings_open: false,
            talk: None,
            choosing: None,
            devices: Default::default(),
            replaced: false,
        }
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
            admin: online.filter(|o| o.administrators).map(Online::am_admin),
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
        let s = self.state.lock();
        let c = &s.config;
        let online = s.online();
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
                flag: c.country.country().and_then(country::find),
                how: match (s.activation(), c.talk_key) {
                    (Activation::Voice, _) => "Voice activation".into(),
                    (_, Some(key)) => format!("Push to talk: {}", keys::name(key)),
                    (_, None) => "Push to talk".into(),
                },
            },
            chat_beside: c.chat_beside,
            chat: online.filter(|o| o.chat).map(|o| chat(&s, o, self.talk.as_deref())),
            calls: s.chat.calls,
            game: Game {
                connected: in_game,
                version: s.engine.mod_version().filter(|_| in_game).map(|v| format!("ACRE2 {v}")),
            },
            microphone_muted: s.microphone_muted,
            sound_muted: s.sound_muted,
            admin: online.is_some_and(Online::am_admin),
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
            Action::Say { to, text } => self.state.lock().say(to.as_deref(), text),
            Action::React { to, number, emoji, on } => self.state.lock().react(to.as_deref(), number, emoji, on),
            Action::OpenChat(who) => {
                if let Some(name) = &who {
                    self.state.lock().chat.start(name);
                }
                self.talk = who;
            }
            Action::CloseChat(who) => {
                self.state.lock().chat.people.remove(&who);
                self.talk.take_if(|t| *t == who);
            }
            Action::Read(who) => {
                if let Some(talk) = self.state.lock().chat.with(who.as_deref()) {
                    talk.unread = 0;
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
        Setting::ChatBeside(v) => c.chat_beside = v,
    }
}

fn rooms(s: &State, o: &Online) -> Vec<Room> {
    let here = o.users.get(&o.id).map(|u| u.channel);
    let mut users: Vec<_> = o.users.values().map(|u| (u.name.to_lowercase(), u)).collect();
    users.sort_by(|a, b| a.0.cmp(&b.0));
    let someone = |u: &acre_proto::User| {
        let person = o.person(u.id);
        Someone {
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

fn chat(s: &State, o: &Online, open: Option<&str>) -> Chat {
    // Somebody whose conversation is gone, as after a disconnect, is not open either.
    let open = open.filter(|name| s.chat.people.contains_key(*name));
    let channel = o.channels.iter().find(|c| c.id == o.my_channel());
    let first = Talk {
        who: None,
        name: channel.map_or(String::new(), |c| c.name.clone()),
        symbol: channel.and_then(|c| c.symbol),
        here: true,
        unread: s.chat.channel.unread,
        open: open.is_none(),
    };
    let others = s.chat.people.iter().map(|(name, talk)| Talk {
        who: Some(name.clone()),
        name: name.clone(),
        symbol: None,
        here: o.users.values().any(|u| u.name == *name),
        unread: talk.unread,
        open: open == Some(name),
    });
    let shown = open.map_or(&s.chat.channel, |name| &s.chat.people[name]);
    Chat {
        talks: std::iter::once(first).chain(others).collect(),
        lines: shown.lines.iter().cloned().collect(),
        me: o.users.get(&o.id).map_or(String::new(), |u| u.name.clone()),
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
