use crate::dsp::{self, Babel, Radio, Rng};
use crate::msg::Message;
use crate::spatial::{Falloff, Listener, Source, Spatializer};
use crate::{sound, NEW_VERSION, OLD_VERSION, VERSIONS};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

/// How a player is currently being transmitted. Values are part of the protocol.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Speaking {
    Direct = 0,
    Radio = 1,
    Unknown = 2,
    Intercom = 3,
    Spectate = 4,
    God = 5,
    Zeus = 6,
}

impl Speaking {
    fn from_int(v: i32) -> Self {
        match v {
            0 => Self::Direct,
            1 => Self::Radio,
            3 => Self::Intercom,
            4 => Self::Spectate,
            5 => Self::God,
            6 => Self::Zeus,
            _ => Self::Unknown,
        }
    }
}

/// Work for the host application, in order.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// Send to the game over the pipe.
    Game(String),
    /// Send to everybody else in the voice channel.
    Broadcast(String),
    /// Move to the channel matching this mission.
    JoinGameChannel {
        wanted: String,
        password: String,
        server: String,
    },
    /// Go back to where the user was before `JoinGameChannel`.
    LeaveGameChannel,
    SettingsChanged,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub global_volume: f32,
    pub premix_volume: f32,
    pub disable_unmute: bool,
    /// No static on radios. Only newer mods have this option.
    pub disable_radio_noise: bool,
}

/// Where the user is on the voice server, for missions that ask.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Whereabouts {
    pub server: String,
    pub server_id: String,
    pub channel: String,
    pub channel_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { global_volume: 1.0, premix_volume: 1.0, disable_unmute: false, disable_radio_noise: false }
    }
}

/// Voice waiting to be mixed: 100 ms, as in the original.
const VOICE_BUFFER: usize = 4800;
const MAX_CHANNELS: usize = 32;
/// Upper bound on one uploaded sound, so a bad mission cannot exhaust memory.
/// Uploads at the same time, and sounds in all.
const MAX_UPLOADS: usize = 64;
const MAX_SOUNDS: usize = 1000;
const MAX_SOUND_BASE64: usize = 32 << 20;

struct RadioInsert {
    radio: Radio,
    quality: f32,
    noise: bool,
}

struct Placement {
    world: bool,
    kind: Speaking,
    position: [f32; 3],
    facing: [f32; 3],
    curve_scale: f32,
}

/// One audible copy of a voice or sound effect: buffer plus effect chain.
struct Channel {
    buffer: VecDeque<i16>,
    babel: Option<Babel>,
    radio: Option<RadioInsert>,
    volume: f32,
    previous_volume: f32,
    placement: Option<Placement>,
}

impl Channel {
    fn new(babel: bool) -> Self {
        Self {
            buffer: VecDeque::new(),
            babel: babel.then(Babel::default),
            radio: None,
            volume: 1.0,
            previous_volume: 1.0,
            placement: None,
        }
    }

    fn feed(&mut self, samples: &[i16]) {
        if self.buffer.len() + samples.len() <= VOICE_BUFFER {
            self.buffer.extend(samples);
        }
    }
}

struct Speaker {
    language: i32,
    net_id: String,
    kind: Speaking,
    radio_id: String,
    curve_scale: f32,
    /// Which `updateSpeakingData` type channel 0 was built for.
    built_for: String,
    channels: [Option<Channel>; MAX_CHANNELS],
}

#[derive(Default)]
struct Me {
    id: u16,
    net_id: String,
    language: i32,
    position: [f32; 3],
    facing: [f32; 3],
    curve_scale: f32,
}

pub struct Engine {
    pub settings: Settings,
    pub whereabouts: Whereabouts,
    connected: bool,
    /// Whether this is a mod newer than 2.9, once it has given itself away.
    newer: Option<bool>,
    /// The exact version of a newer mod, from elsewhere, as it does not tell.
    installed: Option<&'static str>,
    /// It asked for our version and has not been answered.
    version_asked: bool,
    /// Set by the mod during briefing: voices pass through unprocessed.
    bypass: bool,
    curve_model: i32,
    me: Me,
    /// Push-to-talk modes the game holds down, most recent last.
    held: Vec<(Speaking, String)>,
    /// The microphone is live outside of any game push-to-talk.
    direct: bool,
    silenced: bool,
    current: Option<(Speaking, String)>,
    speakers: HashMap<u16, Speaker>,
    muted: HashSet<u16>,
    effects: Vec<Channel>,
    uploads: HashMap<String, String>,
    sounds: HashMap<String, Vec<i16>>,
    sound_dir: Option<PathBuf>,
    spatializer: Option<Spatializer>,
    rng: Rng,
    started: std::time::Instant,
    actions: Vec<Action>,
}

impl Engine {
    pub fn new(settings: Settings) -> Self {
        let seed =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u32);
        Self {
            settings,
            whereabouts: Whereabouts::default(),
            connected: false,
            newer: None,
            installed: None,
            version_asked: false,
            bypass: false,
            curve_model: 0,
            me: Me { curve_scale: 1.0, ..Me::default() },
            held: Vec::new(),
            direct: false,
            silenced: false,
            current: None,
            speakers: HashMap::new(),
            muted: HashSet::new(),
            effects: Vec::new(),
            uploads: HashMap::new(),
            sounds: HashMap::new(),
            sound_dir: None,
            spatializer: Spatializer::new().map_err(|e| eprintln!("{e}; positional audio disabled")).ok(),
            rng: Rng::new(seed),
            started: std::time::Instant::now(),
            actions: Vec::new(),
        }
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn has_spatial_audio(&self) -> bool {
        self.spatializer.is_some()
    }

    /// The voice server has let us in as `id`. Safe to call again on reconnecting.
    pub fn on_voice_connected(&mut self, id: u16) {
        // Whatever was announced under the old id never reached anyone here.
        let ongoing = self.current.take();
        if let Some((kind, radio)) = &ongoing {
            self.actions.push(Action::Game(format!("localStopSpeaking:{},{},{},", self.me.id, *kind as u8, radio)));
        }
        self.me.id = id;
        self.update_speaking();
    }

    /// Tells the channel once more that we are talking, for people who only just
    /// came within reach. Those who already know ignore it.
    pub fn announce_again(&mut self) {
        if let Some((kind, radio)) = &self.current {
            self.actions.push(Action::Broadcast(self.start_message(*kind, radio)));
        }
    }

    /// Keeps uploaded sounds in `dir` too: the mod uploads each only once, so
    /// without this a restart in mid-mission would lose them.
    pub fn cache_sounds_in(&mut self, dir: PathBuf) {
        self.sound_dir = Some(dir);
    }

    /// The mod has shut our mouth, normally because the player is dead.
    pub fn is_silenced(&self) -> bool {
        self.silenced
    }

    pub fn game_connected(&self) -> bool {
        self.connected
    }

    /// The mod's version as far as it can be told, once known.
    pub fn mod_version(&self) -> Option<&'static str> {
        self.newer.filter(|_| self.connected).map(|newer| self.version(newer))
    }

    fn version(&self, newer: bool) -> &'static str {
        if newer {
            self.installed.unwrap_or(NEW_VERSION)
        } else {
            OLD_VERSION
        }
    }

    /// Call after `on_game_connected` if the mod's version is known.
    pub fn on_mod_version(&mut self, version: &str) {
        self.installed = VERSIONS[1..].iter().find(|v| **v == version).copied();
    }

    /// Whether ACRE decides who is heard, rather than plain voice chat.
    pub fn in_control(&self) -> bool {
        self.connected && !self.bypass
    }

    pub fn is_muted(&self, id: u16) -> bool {
        self.muted.contains(&id)
    }

    /// The game wants the microphone open (radio, intercom, zeus or god key).
    pub fn wants_microphone(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn speaking_as(&self) -> Option<Speaking> {
        self.current.as_ref().map(|c| c.0)
    }

    // ---- events from the host ------------------------------------------------

    pub fn on_game_connected(&mut self) {
        self.connected = true;
        self.newer = None;
        self.installed = None;
        self.version_asked = false;
        self.bypass = false;
        self.silenced = false;
        self.muted.clear();
        self.held.clear();
        self.current = None;
        // Tell the game about anyone already mid-sentence.
        let mut ids: Vec<u16> = self.speakers.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let s = self.speakers.get_mut(&id).unwrap();
            s.channels = Default::default();
            s.built_for.clear();
            self.actions.push(announce(id, s));
        }
        self.update_speaking();
    }

    pub fn on_game_disconnected(&mut self) {
        if !self.connected {
            return;
        }
        self.held.clear();
        if self.current.take().is_some() {
            self.actions.push(Action::Broadcast(self.stop_message()));
        }
        self.actions.push(Action::Broadcast(format!("ext_reset:{},", self.me.id)));
        self.actions.push(Action::LeaveGameChannel);
        self.connected = false;
        self.bypass = false;
        self.silenced = false;
        self.muted.clear();
        self.effects.clear();
    }

    /// Reports whether the user is talking normally (their own push-to-talk key
    /// or voice activation), as opposed to through a game key.
    pub fn set_direct(&mut self, talking: bool) {
        if self.direct != talking {
            self.direct = talking;
            self.update_speaking();
        }
    }

    /// Someone left the channel or the server.
    pub fn on_peer_gone(&mut self, id: u16) {
        self.remote_stop(id);
        self.muted.remove(&id);
    }

    /// We changed channel or lost the voice server: nobody known is audible any more.
    pub fn forget_peers(&mut self) {
        let ids: Vec<u16> = self.speakers.keys().copied().collect();
        ids.into_iter().for_each(|id| self.on_peer_gone(id));
    }

    // ---- speaking state ------------------------------------------------------

    fn start_message(&self, kind: Speaking, radio: &str) -> String {
        let me = &self.me;
        format!(
            "ext_remoteStartSpeaking:{},{},{},{},{},{:.6},",
            me.id, me.language, me.net_id, kind as u8, radio, me.curve_scale
        )
    }

    fn stop_message(&self) -> String {
        format!("ext_remoteStopSpeaking:{},{},", self.me.id, self.me.net_id)
    }

    /// Emits stop/start pairs until what we announced matches what is happening.
    fn update_speaking(&mut self) {
        if !self.connected {
            return;
        }
        let wanted = self.held.last().cloned().or_else(|| self.direct.then(|| (Speaking::Direct, String::new())));
        let wanted = wanted.filter(|_| !self.silenced);
        if wanted == self.current {
            return;
        }
        if let Some((kind, radio)) = self.current.take() {
            self.actions.push(Action::Broadcast(self.stop_message()));
            self.actions.push(Action::Game(format!("localStopSpeaking:{},{},{},", self.me.id, kind as u8, radio)));
        }
        if let Some((kind, radio)) = &wanted {
            self.actions.push(Action::Broadcast(self.start_message(*kind, radio)));
            self.actions.push(Action::Game(format!(
                "localStartSpeaking:{},{},{},{},",
                self.me.id, self.me.language, *kind as u8, radio
            )));
        }
        self.current = wanted;
    }

    fn press(&mut self, kind: Speaking, radio: &str) {
        self.held.retain(|h| h.0 != kind);
        self.held.push((kind, radio.to_owned()));
        self.update_speaking();
    }

    fn release(&mut self, kind: Speaking) {
        self.held.retain(|h| h.0 != kind);
        self.update_speaking();
    }

    // ---- messages from the game ----------------------------------------------

    pub fn on_game_message(&mut self, text: &str) {
        let Some(m) = Message::parse(text) else { return };
        self.recognise(&m);
        match m.name {
            "ping" => {
                let t = self.started.elapsed().as_secs() as f64;
                self.actions.push(Action::Game(format!("pong:{t:.6},")));
            }
            "getPluginVersion" => {
                if std::mem::replace(&mut self.version_asked, true) {
                    self.tell_version();
                    self.version_asked = true;
                }
            }
            "getVOIPServerName" => self.tell("handleGetVOIPServerName", self.whereabouts.server.clone()),
            "getVOIPServerUID" => self.tell("handleGetVOIPServerUID", self.whereabouts.server_id.clone()),
            "getVOIPChannelName" => self.tell("handleGetVOIPChannelName", self.whereabouts.channel.clone()),
            "getVOIPChannelUID" => self.tell("handleGetVOIPChannelUID", self.whereabouts.channel_id.clone()),
            "getClientID" => {
                self.me.net_id = m.str(0).to_owned();
                let body = format!("{},{},", self.me.id, self.me.net_id);
                self.actions.push(Action::Broadcast(format!("ext_handleGetClientID:{body}")));
                self.actions.push(Action::Game(format!("handleGetClientID:{body}")));
            }
            // The game's axes are x-east, y-north, z-up; audio uses y-up.
            "updateSelf" => {
                self.me.position = xzy(&m, 0);
                self.me.facing = xzy(&m, 3);
                self.me.language = m.int(6);
            }
            "updateSpeakingData" => self.update_speaking_data(&m),
            "setMuted" => {
                for i in (0..m.count()).step_by(2) {
                    let Some(id) = m.id(i) else { continue };
                    if m.int(i + 1) != 0 {
                        self.muted.insert(id);
                    } else {
                        self.muted.remove(&id);
                    }
                }
            }
            "localMute" => {
                self.silenced = m.int(0) == 1;
                if self.silenced {
                    self.held.clear();
                }
                self.update_speaking();
            }
            "setVoiceCurveModel" => self.curve_model = m.int(0),
            "setSelectableVoiceCurve" => {
                self.me.curve_scale = m.float(0);
                if let Some((kind, radio)) = &self.current {
                    self.actions.push(Action::Broadcast(self.start_message(*kind, radio)));
                }
            }
            "startRadioSpeaking" => self.press(Speaking::Radio, m.str(0)),
            "stopRadioSpeaking" => self.release(Speaking::Radio),
            "startIntercomSpeaking" => self.press(Speaking::Intercom, ""),
            "stopIntercomSpeaking" => self.release(Speaking::Intercom),
            "startGodModeSpeaking" => self.press(Speaking::God, ""),
            "stopGodModeSpeaking" => self.release(Speaking::God),
            "startZeusSpeaking" => self.press(Speaking::Zeus, ""),
            "stopZeusSpeaking" => self.release(Speaking::Zeus),
            "setSoundSystemMasterOverride" => self.bypass = m.int(0) == 1,
            "setSetting" => self.set_setting(m.str(0), m.float(1)),
            "setTs3ChannelDetails" => {
                self.actions.push(Action::JoinGameChannel {
                    wanted: m.str(0).to_owned(),
                    password: m.str(1).to_owned(),
                    server: m.str(2).to_owned(),
                });
            }
            "loadSound" => self.load_sound(&m),
            "playLoadedSound" => self.play_sound(&m),
            _ => {}
        }
    }

    /// Newer mods follow the question about our version directly with questions about
    /// the voice server; 2.9 has none. So the answer waits for the next message.
    fn recognise(&mut self, m: &Message) {
        let telling = m.name.starts_with("getVOIP") || (m.name == "setSetting" && m.str(0) == "disableRadioNoise");
        if telling {
            let mistaken = self.newer == Some(false);
            self.newer = Some(true);
            if mistaken || self.version_asked {
                self.tell_version();
            }
        } else if self.version_asked && !matches!(m.name, "ping" | "getPluginVersion") {
            self.newer = Some(false);
            self.tell_version();
        }
    }

    fn tell_version(&mut self) {
        self.version_asked = false;
        let version = self.version(self.newer == Some(true));
        self.actions.push(Action::Game(format!("handleGetPluginVersion:{version}")));
    }

    /// Commas would end the text early on the other side.
    fn tell(&mut self, what: &str, text: String) {
        let text: String = text.chars().filter(|c| !c.is_control() && *c != ',').take(128).collect();
        self.actions.push(Action::Game(format!("{what}:{text}")));
    }

    fn set_setting(&mut self, name: &str, value: f32) {
        let value = (value * 100.0).round() / 100.0;
        let before = self.settings.clone();
        match name {
            "globalVolume" => self.settings.global_volume = value,
            "premixGlobalVolume" => self.settings.premix_volume = value,
            // The mod phrases these as "enable", the plugin stores "disable".
            "disableUnmuteClients" => self.settings.disable_unmute = value != 1.0,
            "disableRadioNoise" => self.settings.disable_radio_noise = value != 1.0,
            _ => return,
        }
        if before != self.settings {
            self.actions.push(Action::SettingsChanged);
        }
    }

    // ---- messages from other players -----------------------------------------

    /// `from` is the sender as vouched for by the voice server.
    pub fn on_peer_message(&mut self, from: u16, text: &str) {
        let Some(m) = Message::parse(text) else { return };
        match m.name {
            "ext_handleGetClientID" => {
                self.actions.push(Action::Game(format!("handleGetClientID:{from},{},", clean(m.str(1)))));
            }
            "ext_remoteStartSpeaking" => {
                let curve_scale = m.float(5);
                if let Some(s) = self.speakers.get_mut(&from) {
                    s.curve_scale = curve_scale;
                    return;
                }
                let s = Speaker {
                    language: m.int(1),
                    net_id: clean(m.str(2)),
                    kind: Speaking::from_int(m.int(3)),
                    radio_id: clean(m.str(4)),
                    curve_scale,
                    built_for: String::new(),
                    channels: Default::default(),
                };
                self.actions.push(announce(from, &s));
                self.speakers.insert(from, s);
            }
            "ext_remoteStopSpeaking" => self.remote_stop(from),
            "ext_reset" => self.muted.clear(),
            _ => {}
        }
    }

    fn remote_stop(&mut self, id: u16) {
        if let Some(s) = self.speakers.remove(&id) {
            self.actions
                .push(Action::Game(format!("remoteStopSpeaking:{id},{},{},{},", s.net_id, s.kind as u8, s.radio_id)));
        }
    }

    fn update_speaking_data(&mut self, m: &Message) {
        let what = m.str(0);
        let Some(id) = m.id(1) else { return };
        let babel = m.int(2) == 1;
        let newer = self.newer == Some(true);
        let hiss = !(newer && self.settings.disable_radio_noise);
        let Some(s) = self.speakers.get_mut(&id) else { return };
        match what {
            "d" | "i" | "z" => {
                let kind = if what == "i" { Speaking::Intercom } else { Speaking::Direct };
                if s.built_for != what {
                    s.built_for = what.to_owned();
                    s.channels[0] = None;
                    s.kind = kind;
                } else if s.kind == Speaking::Unknown {
                    // Walked out of earshot and back while talking.
                    s.kind = kind;
                }
                let c = s.channels[0].get_or_insert_with(|| Channel::new(babel));
                if what == "i" {
                    c.radio.get_or_insert_with(|| RadioInsert { radio: Radio::default(), quality: 1.0, noise: false });
                }
                c.volume = m.float(3);
                c.placement = Some(Placement {
                    world: true,
                    kind,
                    position: xzy(m, 4),
                    facing: xzy(m, 7),
                    curve_scale: s.curve_scale,
                });
            }
            "r" => {
                s.kind = Speaking::Radio;
                self.muted.remove(&id);
                let count = m.int(3).clamp(0, MAX_CHANNELS as i32 - 1) as usize;
                for i in 0..count {
                    let at = 4 + i * 7;
                    let c = s.channels[i + 1].get_or_insert_with(|| Channel::new(babel));
                    c.volume = m.float(at);
                    let insert = c.radio.get_or_insert_with(|| {
                        // Like the original, all of a talker's radios sound like the first.
                        let radio = if newer && m.float(7) > 0.0 { Radio::loudspeaker() } else { Radio::default() };
                        RadioInsert { radio, quality: 0.0, noise: true }
                    });
                    insert.noise = hiss;
                    insert.quality = m.float(at + 1);
                    // at + 2 is the signal model, which the original never uses either.
                    c.placement = Some(Placement {
                        world: m.float(at + 3) != 0.0, // out of a loudspeaker
                        kind: Speaking::Radio,
                        position: xzy(m, at + 4),
                        facing: [0.0, 0.0, 1.0],
                        curve_scale: s.curve_scale,
                    });
                }
            }
            "s" | "g" => {
                if s.built_for != what {
                    s.built_for = what.to_owned();
                    s.channels[0] = None;
                }
                s.kind = if what == "s" { Speaking::Spectate } else { Speaking::God };
                self.muted.remove(&id);
                s.channels[0].get_or_insert_with(|| Channel::new(false)).volume = m.float(3);
            }
            _ => s.kind = Speaking::Unknown,
        }
    }

    // ---- sound effects -------------------------------------------------------

    fn load_sound(&mut self, m: &Message) {
        let id = m.str(0);
        let part = m.str(3);
        if !part.is_empty() {
            // Missions can upload sounds of their own; they must not fill memory or disk.
            if self.uploads.len() >= MAX_UPLOADS && !self.uploads.contains_key(id) || self.sounds.len() >= MAX_SOUNDS {
                return;
            }
            let upload = self.uploads.entry(id.to_owned()).or_default();
            if upload.len() + part.len() <= MAX_SOUND_BASE64 {
                upload.push_str(part);
            }
            return;
        }
        // An empty part marks the end of the upload.
        let file = sound::base64_decode(&self.uploads.remove(id).unwrap_or_default());
        let decoded = sound::parse_wav(&file);
        let ok = decoded.is_some();
        if let Some(samples) = decoded {
            if let Some(path) = self.cached(id) {
                let _ = path.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(path, file);
            }
            self.sounds.insert(id.to_owned(), samples);
        }
        self.actions.push(Action::Game(format!("handleLoadedSound:{id},{}", u8::from(ok))));
    }

    fn cached(&self, id: &str) -> Option<PathBuf> {
        let safe = !id.is_empty() && id.len() < 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        self.sound_dir.as_ref().filter(|_| safe).map(|d| d.join(format!("{id}.wav")))
    }

    fn play_sound(&mut self, m: &Message) {
        let id = m.str(0);
        if !self.sounds.contains_key(id) {
            let file = self.cached(id).and_then(|p| std::fs::read(p).ok());
            if let Some(samples) = file.and_then(|f| sound::parse_wav(&f)) {
                self.sounds.insert(id.to_owned(), samples);
            }
        }
        let Some(samples) = self.sounds.get(id) else {
            self.actions.push(Action::Game(format!("handleSoundError:{id},")));
            return;
        };
        let world = m.int(8) == 1;
        let mut c = Channel::new(false);
        c.buffer = samples.iter().copied().collect();
        c.volume = m.float(7);
        c.placement =
            Some(Placement { world, kind: Speaking::Radio, position: xzy(m, 1), facing: xzy(m, 4), curve_scale: 1.0 });
        self.effects.push(c);
    }

    // ---- audio ---------------------------------------------------------------

    /// Queues one block of a player's decoded voice. Only meaningful while
    /// [`in_control`](Self::in_control).
    pub fn feed_voice(&mut self, id: u16, samples: &mut [i16]) {
        if self.muted.contains(&id) {
            return;
        }
        dsp::gain(samples, self.settings.premix_volume);
        if let Some(s) = self.speakers.get_mut(&id).filter(|s| s.kind != Speaking::Unknown) {
            s.channels.iter_mut().flatten().for_each(|c| c.feed(samples));
        }
    }

    /// Mixes the next block into `out` (interleaved), replacing its contents.
    pub fn mix(&mut self, out: &mut [i16], outputs: usize) {
        out.fill(0);
        let mut mono = vec![0i16; out.len() / outputs];
        let mut gains = vec![1.0f32; outputs];
        let voices = self.speakers.values_mut().flat_map(|s| s.channels.iter_mut().flatten());
        for c in voices.chain(self.effects.iter_mut()) {
            if c.buffer.is_empty() {
                continue;
            }
            let n = mono.len().min(c.buffer.len());
            mono.iter_mut().zip(c.buffer.drain(..n)).for_each(|(m, s)| *m = s);
            mono[n..].fill(0);
            if let Some(b) = &mut c.babel {
                b.process(&mut mono);
            }
            if let Some(r) = &mut c.radio {
                r.radio.process(&mut mono, r.quality, r.noise, &mut self.rng);
            }
            dsp::volume(&mut mono, c.previous_volume, c.volume);
            c.previous_volume = c.volume;

            let mut fade = 1.0;
            gains.fill(1.0);
            if let (Some(p), Some(x)) = (&c.placement, &mut self.spatializer) {
                let distance = x.gains(&listener(&self.me, p), &source(p, self.curve_model), &mut gains);
                if matches!(self.curve_model, 1 | 2) {
                    fade = (1.0 - (distance - 75.0) / 150.0).clamp(0.0, 1.0);
                }
            }
            for (frame, &s) in out.chunks_exact_mut(outputs).zip(&mono) {
                for (o, g) in frame.iter_mut().zip(&gains) {
                    *o = o.saturating_add((s as f32 * g * fade) as i16);
                }
            }
        }
        self.effects.retain(|c| !c.buffer.is_empty());
        dsp::gain(out, self.settings.global_volume);
    }
}

fn listener(me: &Me, p: &Placement) -> Listener {
    if p.world {
        Listener { position: me.position, facing: me.facing }
    } else {
        Listener { position: [0.0; 3], facing: [0.0, 1.0, 0.0] }
    }
}

fn source(p: &Placement, curve_model: i32) -> Source {
    let falloff = match (p.world && p.kind == Speaking::Direct, curve_model) {
        (true, 2) => Falloff::InverseSquare { scale: p.curve_scale },
        (true, 3) => Falloff::Table { scale: p.curve_scale },
        (true, _) => Falloff::InverseSquare { scale: 1.0 },
        (false, _) => Falloff::Table { scale: 1.0 },
    };
    Source { position: p.position, facing: p.facing, falloff }
}

fn announce(id: u16, s: &Speaker) -> Action {
    Action::Game(format!("remoteStartSpeaking:{id},{},{},{},{},", s.language, s.net_id, s.kind as u8, s.radio_id))
}

/// Reads game coordinates (x, y, z-up) as audio coordinates (x, y-up, z).
fn xzy(m: &Message, at: usize) -> [f32; 3] {
    [m.float(at), m.float(at + 2), m.float(at + 1)]
}

/// Strings from other players end up in the game; keep only what ids contain.
fn clean(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_graphic() && !matches!(c, ',' | '"' | '\'')).take(128).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut e = Engine::new(Settings::default());
        e.on_voice_connected(7);
        e.on_game_connected();
        e.on_game_message("getClientID:2:7,7656,");
        e.take_actions();
        e
    }

    fn game(e: &mut Engine) -> Vec<String> {
        e.take_actions().into_iter().filter_map(|a| if let Action::Game(s) = a { Some(s) } else { None }).collect()
    }

    #[test]
    fn takes_what_it_does_not_know_or_need() {
        let mut e = engine();
        // From a later mod, and a voice curve while nobody talks.
        e.on_game_message("somethingNew:1,2,");
        e.on_game_message("setSelectableVoiceCurve:0.5,");
        assert!(e.take_actions().is_empty());
        assert_eq!(e.me.curve_scale, 0.5);

        // Nobody takes the sound away: it stops growing.
        let mut c = Channel::new(false);
        (0..100).for_each(|_| c.feed(&[1; 480]));
        assert_eq!(c.buffer.len(), VOICE_BUFFER);
    }

    #[test]
    fn each_mod_hears_its_own_version() {
        let old = "handleGetPluginVersion:2.9.0.1042";
        let new = "handleGetPluginVersion:2.15.0.1066";
        let mut e = engine();
        e.on_game_message("getPluginVersion:,");
        assert_eq!((game(&mut e), e.mod_version()), (vec![], None));
        e.on_game_message("ping:");
        e.on_game_message("updateSelf:0,0,0,0,1,0,0,");
        assert_eq!(game(&mut e)[1..], [old]);

        let mut e = engine();
        e.whereabouts =
            Whereabouts { server: "Ours, all\n of it".into(), channel: "ACRE".into(), ..Default::default() };
        for _ in 0..2 {
            for m in [
                "getPluginVersion:,",
                "getVOIPChannelName:",
                "getVOIPChannelUID:",
                "getVOIPServerName:",
                "updateSelf:0,0",
            ] {
                e.on_game_message(m);
            }
            assert_eq!(
                game(&mut e),
                [
                    new,
                    "handleGetVOIPChannelName:ACRE",
                    "handleGetVOIPChannelUID:",
                    "handleGetVOIPServerName:Ours all of it"
                ]
            );
        }
        // Something came in between: corrected at once.
        for m in ["getPluginVersion:,", "updateSelf:0,0", "getVOIPChannelName:"] {
            e.on_game_message(m);
        }
        assert_eq!(game(&mut e), [old, new, "handleGetVOIPChannelName:ACRE"]);
        // The same game program, now with the old mod.
        e.on_game_disconnected();
        e.on_game_connected();
        e.take_actions();
        for m in ["getPluginVersion:,", "getPluginVersion:,", "setVoiceCurveModel:0,1,"] {
            e.on_game_message(m);
        }
        assert_eq!(game(&mut e), [old, old]);

        // Versions that ask the same questions are told apart by who knows.
        for (installed, told) in [
            ("2.14.0.1064", "2.14.0.1064"),
            ("2.15.0.1066", "2.15.0.1066"),
            ("2.16.0.1", "2.15.0.1066"),
            ("2.9.0.1042", "2.15.0.1066"),
        ] {
            let mut e = engine();
            e.on_mod_version(installed);
            e.on_game_message("getPluginVersion:,");
            e.on_game_message("getVOIPChannelName:");
            assert_eq!(game(&mut e)[0], format!("handleGetPluginVersion:{told}"));
            assert_eq!(e.mod_version(), Some(told));
            // The next game may have another.
            e.on_game_connected();
            e.on_game_message("getVOIPChannelName:");
            assert_eq!(e.mod_version(), Some("2.15.0.1066"));
        }
    }

    #[test]
    fn radio_interrupts_and_resumes_direct_speech() {
        let mut e = engine();
        e.set_direct(true);
        e.on_game_message("startRadioSpeaking:ACRE_PRC343_ID_1");
        assert!(e.wants_microphone());
        e.on_game_message("stopRadioSpeaking:,");
        e.set_direct(false);
        assert_eq!(
            game(&mut e),
            [
                "localStartSpeaking:7,0,0,,",
                "localStopSpeaking:7,0,,",
                "localStartSpeaking:7,0,1,ACRE_PRC343_ID_1,",
                "localStopSpeaking:7,1,ACRE_PRC343_ID_1,",
                "localStartSpeaking:7,0,0,,",
                "localStopSpeaking:7,0,,",
            ]
        );
    }

    #[test]
    fn the_dead_do_not_talk() {
        let mut e = engine();
        e.set_direct(true);
        e.on_game_message("localMute:1");
        e.on_game_message("localMute:1");
        assert!(e.is_silenced() && e.speaking_as().is_none());
        e.on_game_message("localMute:0");
        assert_eq!(
            game(&mut e),
            ["localStartSpeaking:7,0,0,,", "localStopSpeaking:7,0,,", "localStartSpeaking:7,0,0,,"]
        );
    }

    #[test]
    fn reconnecting_moves_speech_to_the_new_id() {
        let mut e = engine();
        e.on_game_message("startRadioSpeaking:R");
        e.take_actions();
        e.on_voice_connected(8);
        assert_eq!(game(&mut e), ["localStopSpeaking:7,1,R,", "localStartSpeaking:8,0,1,R,"]);
    }

    #[test]
    fn unannounced_speakers_are_silent() {
        let mut e = engine();
        let mut out = [1i16; 960];
        e.feed_voice(9, &mut [10_000; 480]);
        e.mix(&mut out, 2);
        assert!(out.iter().all(|&s| s == 0));
    }

    #[test]
    fn speaker_returning_to_earshot_is_heard_again() {
        let mut e = engine();
        e.on_game_message("updateSelf:0,0,0,0,1,0,0,");
        e.on_peer_message(9, "ext_remoteStartSpeaking:9,0,2:9,0,,1.0,");
        let direct = "updateSpeakingData:d,9,0,1,0,2,0,0,-1,0,";
        let mut out = [0i16; 960];
        for (msg, audible) in [(direct, true), ("updateSpeakingData:m,9,0,", false), (direct, true)] {
            e.on_game_message(msg);
            e.feed_voice(9, &mut [10_000; 480]);
            e.mix(&mut out, 2);
            assert_eq!(out.iter().any(|&s| s != 0), audible, "{msg}");
        }
    }

    #[test]
    fn hostile_peers_cannot_inject_or_crash() {
        let mut e = engine();
        e.on_peer_message(9, "ext_handleGetClientID:1,2:9\ngen:hint'x',");
        assert_eq!(game(&mut e), ["handleGetClientID:9,2:9gen:hintx,"]);
        e.on_peer_message(9, "gen:hint 'x',");
        e.on_peer_message(9, "ext_remoteStartSpeaking:");
        for m in [
            "updateSpeakingData:r,9,0,9999,",
            "updateSpeakingData:r,9,0,-4,1",
            "updateSpeakingData:",
            "setMuted:1",
            "loadSound:",
            "playLoadedSound:",
            ":",
            "",
        ] {
            e.on_game_message(m);
        }
        e.feed_voice(9, &mut [i16::MIN; 480]);
        e.mix(&mut [0; 960], 2);
    }

    #[test]
    fn effects_play_once() {
        let mut e = engine();
        e.sounds.insert("click".into(), vec![8000; 700]);
        e.on_game_message("playLoadedSound:click,0,0,0,0,1,0,1,0,");
        let mut out = [0i16; 960];
        e.mix(&mut out, 2);
        assert!(out[900] != 0);
        e.mix(&mut out, 2);
        assert!(out[0] != 0 && out[900] == 0);
        assert!(e.effects.is_empty());
        e.on_game_message("playLoadedSound:nope,0,0,0,0,1,0,1,0,");
        assert_eq!(game(&mut e), ["handleSoundError:nope,"]);
    }

    /// Loudness (left, right) of a hummed second as `e` hears it from player 9.
    fn hear(e: &mut Engine, outputs: usize) -> Vec<f64> {
        let mut sums = vec![0f64; outputs];
        for n in 0..100 {
            let mut hum: [i16; 480] = std::array::from_fn(|i| (((n * 480 + i) as f32 * 0.05).sin() * 6000.0) as i16);
            e.feed_voice(9, &mut hum);
            let mut out = vec![0i16; 480 * outputs];
            e.mix(&mut out, outputs);
            if n >= 50 {
                for frame in out.chunks(outputs) {
                    sums.iter_mut().zip(frame).for_each(|(sum, s)| *sum += (*s as f64).powi(2));
                }
            }
        }
        sums.iter().map(|s| (s / 24_000.0).sqrt()).collect()
    }

    /// Someone starts talking, and the game says how.
    fn talking(messages: &[&str]) -> Engine {
        let mut e = engine();
        e.on_game_message("updateSelf:0,0,0,0,1,0,0,");
        e.on_peer_message(9, "ext_remoteStartSpeaking:9,0,2:9,0,,1.0,");
        messages.iter().for_each(|m| e.on_game_message(m));
        e
    }

    #[test]
    fn every_way_of_speaking_is_told_and_understood() {
        for (name, kind) in [("Radio", 1), ("Intercom", 3), ("GodMode", 5), ("Zeus", 6)] {
            let mut e = engine();
            e.on_game_message(&format!("start{name}Speaking:,"));
            assert!(e.wants_microphone());
            assert_eq!(e.speaking_as().unwrap() as i32, kind);
            e.on_game_message(&format!("stop{name}Speaking:,"));
            assert!(!e.wants_microphone());
            let told = [format!("localStartSpeaking:7,0,{kind},,"), format!("localStopSpeaking:7,{kind},,")];
            assert_eq!(game(&mut e), told);
        }
        for kind in 0..=6 {
            let mut e = engine();
            e.on_peer_message(9, &format!("ext_remoteStartSpeaking:9,4,2:9,{kind},R,1.0,"));
            e.on_peer_message(9, "ext_remoteStopSpeaking:9,2:9,");
            let told =
                [format!("remoteStartSpeaking:9,4,2:9,{kind},R,"), format!("remoteStopSpeaking:9,2:9,{kind},R,")];
            assert_eq!(game(&mut e), told);
        }
    }

    #[test]
    fn settings_of_the_game_are_kept() {
        let mut e = engine();
        let changed = |e: &mut Engine, m: &str| {
            e.on_game_message(m);
            e.take_actions().iter().any(|a| matches!(a, Action::SettingsChanged))
        };
        assert!(changed(&mut e, "setSetting:globalVolume,0.5,"));
        assert!(!changed(&mut e, "setSetting:globalVolume,0.501,"));
        assert!(!changed(&mut e, "setSetting:somethingElse,3,"));
        assert!(changed(&mut e, "setSetting:premixGlobalVolume,0.25,"));
        assert!(changed(&mut e, "setSetting:disableUnmuteClients,0,"));
        assert!(changed(&mut e, "setSetting:disableRadioNoise,0,"));
        let expected =
            Settings { global_volume: 0.5, premix_volume: 0.25, disable_unmute: true, disable_radio_noise: true };
        assert_eq!(e.settings, expected);
    }

    #[cfg(windows)] // for its positional audio library
    #[test]
    fn distance_counts_in_every_curve_model() {
        for model in 0..=3 {
            let at = |distance: u32| {
                let mut e = talking(&[
                    &format!("setVoiceCurveModel:{model},1,"),
                    &format!("updateSpeakingData:d,9,0,1,0,{distance},0,0,-1,0,"),
                ]);
                hear(&mut e, 2)[0]
            };
            let (near, further, far) = (at(2), at(40), at(400));
            assert!(near > 500.0 && further < near / 2.0 && far < further, "{model}: {near} {further} {far}");
            if matches!(model, 1 | 2) {
                assert_eq!(far, 0.0);
            }
        }
    }

    #[cfg(windows)] // for its positional audio library
    #[test]
    fn sounds_on_all_kinds_of_speakers() {
        for outputs in [1, 2, 3, 4, 6, 8] {
            let mut e = talking(&["updateSpeakingData:d,9,0,1,2,2,0,0,-1,0,"]);
            let heard = hear(&mut e, outputs);
            assert!(heard.iter().any(|v| *v > 100.0), "{outputs}: {heard:?}");
            if outputs > 1 {
                assert!(heard[1] > heard[0], "it is to the right: {heard:?}");
            }
        }
    }

    #[test]
    fn who_is_not_in_the_world_is_heard_everywhere() {
        // Spectators, Zeus as god, and the intercom of a vehicle.
        for message in ["s,9,0,1,", "g,9,0,1,", "i,9,0,1,0,1,0,0,-1,0,"] {
            let mut e = talking(&[&format!("updateSpeakingData:{message}")]);
            assert!(hear(&mut e, 2)[0] > 500.0, "{message}");
        }
        // The volume can change while talking.
        let mut e = talking(&["updateSpeakingData:s,9,0,1,"]);
        let before = hear(&mut e, 2)[0];
        e.on_game_message("updateSpeakingData:s,9,0,0.5,");
        let after = hear(&mut e, 2)[0];
        assert!((after / before - 0.5).abs() < 0.05, "{before} {after}");
    }

    #[test]
    fn languages_one_does_not_speak_are_garbled() {
        let mut known = talking(&["updateSpeakingData:d,9,0,1,0,2,0,0,-1,0,"]);
        let mut foreign = talking(&["updateSpeakingData:d,9,1,1,0,2,0,0,-1,0,"]);
        let block = |e: &mut Engine| {
            let mut hum: [i16; 480] = std::array::from_fn(|i| ((i as f32 * 0.05).sin() * 6000.0) as i16);
            let mut out = vec![0i16; 960];
            e.feed_voice(9, &mut hum);
            e.mix(&mut out, 2);
            out
        };
        let (a, b) = (block(&mut known), block(&mut foreign));
        assert!(a != b && b.iter().any(|s| s.abs() > 100));
    }

    #[test]
    fn small_loudspeakers_lack_bass() {
        let radio = "updateSpeakingData:r,9,0,1,1,1,0,1,0,2,0,";
        let mut old = talking(&["getPluginVersion:,", "updateSelf:0,0,0,0,1,0,0,", radio]);
        let mut new = talking(&["getPluginVersion:,", "getVOIPServerName:", radio]);
        let (old, new) = (hear(&mut old, 2)[0], hear(&mut new, 2)[0]);
        assert!(new > 10.0 && new < 0.7 * old, "{old} {new}");
    }

    #[test]
    fn the_game_can_mute_people() {
        let mut e = talking(&["updateSpeakingData:s,9,0,1,", "setMuted:9,1,x,1,"]);
        assert!(e.is_muted(9) && hear(&mut e, 2)[0] == 0.0);
        e.on_game_message("setMuted:9,0,");
        assert!(!e.is_muted(9) && hear(&mut e, 2)[0] > 500.0);
        e.on_game_message("setMuted:9,1,");
        e.on_peer_message(9, "ext_reset:9,");
        assert!(!e.is_muted(9));
    }

    #[cfg(windows)] // for its positional audio library
    #[test]
    fn a_louder_voice_is_told_to_others() {
        let mut e = engine();
        e.set_direct(true);
        e.take_actions();
        e.on_game_message("setSelectableVoiceCurve:1.3,");
        let told = e.take_actions();
        let Some(Action::Broadcast(text)) = told.first() else { panic!("nobody was told") };
        assert!(text.starts_with("ext_remoteStartSpeaking:7,") && text.contains("1.3"), "{text}");
        // And changes how far the others hear one.
        let loudness = |scale: &str| {
            let mut e = talking(&["setVoiceCurveModel:2,1,"]);
            e.on_peer_message(9, &format!("ext_remoteStartSpeaking:9,0,2:9,0,,{scale},"));
            e.on_game_message("updateSpeakingData:d,9,0,1,0,20,0,0,-1,0,");
            hear(&mut e, 2)[0]
        };
        assert!(loudness("1.3") > loudness("0.4"));
    }

    fn base64(data: &[u8]) -> String {
        const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let digits = |c: &[u8]| {
            let v = c.iter().enumerate().fold(0u32, |v, (i, b)| v | (*b as u32) << (16 - 8 * i));
            (0..=c.len()).map(move |i| DIGITS[(v >> (18 - 6 * i)) as usize & 63] as char).collect::<String>()
        };
        data.chunks(3).map(digits).collect()
    }

    #[test]
    fn sounds_are_uploaded_once() {
        let dir = std::env::temp_dir().join(format!("crate-sounds-{}", std::process::id()));
        let mut file = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        file.extend(b"\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x00\x0a\0\0");
        file.extend((0..1280i32).flat_map(|i| ((i * 7919 % 20_000) as i16).to_le_bytes()));
        let text = base64(&file);

        let mut e = engine();
        e.cache_sounds_in(dir.clone());
        let (first, second) = text.split_at(1000);
        for m in [format!("loadSound:click,1,2,{first},"), format!("loadSound:click,2,2,{second},")] {
            e.on_game_message(&m);
        }
        assert!(game(&mut e).is_empty());
        e.on_game_message("loadSound:click,3,2,,");
        // Not a sound, and one that would like to be stored elsewhere.
        e.on_game_message("loadSound:broken,1,1,AAAA,");
        e.on_game_message("loadSound:broken,2,1,,");
        e.on_game_message(&format!("loadSound:../evil,1,1,{text},"));
        e.on_game_message("loadSound:../evil,2,1,,");
        assert_eq!(
            game(&mut e),
            ["handleLoadedSound:click,1", "handleLoadedSound:broken,0", "handleLoadedSound:../evil,1"]
        );
        let stored: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(stored, ["click.wav"]);
        assert!(!dir.with_file_name("evil.wav").exists());

        // The next time the game starts, the mod does not upload it again.
        let mut e = engine();
        e.cache_sounds_in(dir.clone());
        e.on_game_message("playLoadedSound:click,0,0,0,0,1,0,1,0,");
        let mut out = [0i16; 960];
        e.mix(&mut out, 2);
        assert!(out.iter().any(|s| *s != 0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn uploads_cannot_fill_the_memory() {
        let mut e = engine();
        for i in 0..MAX_UPLOADS + 50 {
            e.on_game_message(&format!("loadSound:s{i},1,9,AAAA,"));
        }
        assert_eq!(e.uploads.len(), MAX_UPLOADS);
        let part = "A".repeat(MAX_SOUND_BASE64 / 2);
        for _ in 0..4 {
            e.on_game_message(&format!("loadSound:s1,1,9,{part},"));
        }
        assert!(e.uploads["s1"].len() <= MAX_SOUND_BASE64);
    }

    #[test]
    fn a_game_that_starts_late_or_ends_early_misses_nothing() {
        let mut e = engine();
        e.on_peer_message(9, "ext_remoteStartSpeaking:9,0,2:9,0,,1.0,");
        e.on_game_message("startRadioSpeaking:R");
        e.take_actions();
        e.announce_again();
        let told = |e: &mut Engine| -> Vec<String> {
            let all = e.take_actions().into_iter();
            all.filter_map(|a| if let Action::Broadcast(s) = a { Some(s) } else { None }).collect()
        };
        assert!(told(&mut e)[0].starts_with("ext_remoteStartSpeaking:7,"));
        e.on_game_disconnected();
        let last = told(&mut e);
        assert!(
            last[0].starts_with("ext_remoteStopSpeaking:7,") && last.contains(&"ext_reset:7,".to_owned()),
            "{last:?}"
        );
        e.on_game_disconnected();
        assert!(told(&mut e).is_empty());
        e.on_game_connected();
        assert_eq!(game(&mut e), ["remoteStartSpeaking:9,0,2:9,0,,"]);
    }
}
