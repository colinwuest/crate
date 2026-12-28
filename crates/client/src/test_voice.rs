//! A stand-in player for trying things out alone: joins the voice server and
//! speaks as whichever unit in the mission it is told to be.

use crate::config::Config;
use crate::microphone::Microphone;
use crate::net::Network;
use crate::state::{Shared, State};
use acre_core::FRAME;
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::{Duration, Instant};

/// Pasted into Arma's debug console. Creates the soldier and the menu entries.
pub const SCRIPT: &str = include_str!("test_voice.sqf");
/// How the menu entries reach us: they put a line starting like this on the clipboard.
pub const PREFIX: &str = "crate-test:";
pub const NAME: &str = "Test voice";

/// Frames of silence between repeats of the sample, and after which the user is
/// taken to have finished speaking.
const PAUSE: usize = 150;
const FINISHED: usize = 50;
const LONGEST: usize = 48_000 * 20;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Quiet,
    Talk,
    Repeat,
}

pub struct TestVoice {
    pub state: Shared,
    pub network: Network,
    microphone: Microphone,
    _game: Receiver<String>,
    /// Whose channel to be in.
    owner: String,
    asked_to_move: Option<Instant>,
    sample: Vec<f32>,
    act: Act,
    /// The radio to speak on; none for direct speech.
    radio: Option<String>,
    speech: Vec<f32>,
    at: usize,
    speaking: bool,
    pause: usize,
    heard: Vec<f32>,
    silence: usize,
}

impl TestVoice {
    /// `config` is the user's own; `sample` is what "talk" says, at 48 kHz.
    pub fn new(config: &Config, sample: Vec<f32>) -> anyhow::Result<Self> {
        let own = Config {
            name: NAME.into(),
            server: config.server.clone(),
            password: config.password.clone(),
            known_servers: config.known_servers.clone(),
            noise_suppression: false,
            follow_game: false,
            country: crate::country::Shown::Nothing,
            ..Config::default()
        };
        let state = State::new(own, None).shared();
        let (game, _game) = sync_channel(16);
        {
            // As far as the voice side can tell this is a player like any other,
            // except that it hears everybody plainly.
            let mut s = state.lock();
            s.on_game_connected(game);
            s.on_game_message("setSoundSystemMasterOverride:1,");
            s.notices.clear();
        }
        let mut network = Network::new(state.clone())?;
        network.connect();
        Ok(Self {
            microphone: Microphone::new(state.clone())?,
            state,
            network,
            _game,
            owner: config.name.clone(),
            asked_to_move: None,
            sample,
            act: Act::Quiet,
            radio: None,
            speech: Vec::new(),
            at: 0,
            speaking: false,
            pause: 0,
            heard: Vec::new(),
            silence: 0,
        })
    }

    /// Obeys a line from the game; returns what to tell the user.
    pub fn command(&mut self, line: &str) -> Option<String> {
        let mut parts = line.trim().strip_prefix(PREFIX)?.split(',');
        let (unit, mode, radio) = (parts.next()?, parts.next()?, parts.next().unwrap_or(""));
        let act = match mode.rsplit('-').next()? {
            "talk" => Act::Talk,
            "repeat" => Act::Repeat,
            _ => Act::Quiet,
        };
        if act == Act::Talk && self.sample.is_empty() {
            return Some("There is no recorded voice to talk with; use \"repeat what I say\".".into());
        }
        self.stop();
        self.act = act;
        self.radio = mode.starts_with("radio").then(|| radio.to_owned());
        self.heard.clear();
        self.pause = 0;
        self.state.lock().on_game_message(&format!("getClientID:{unit},{NAME},"));
        let how = if self.radio.is_some() { format!(" on radio {radio}") } else { String::new() };
        Some(match act {
            Act::Talk => format!("Unit {unit} is talking{how}."),
            Act::Repeat => format!("Unit {unit} repeats what you say{how}, once you stop."),
            Act::Quiet => "Quiet.".into(),
        })
    }

    fn start(&mut self, speech: Vec<f32>) {
        self.speech = speech;
        self.at = 0;
        self.speaking = true;
        let mut s = self.state.lock();
        match &self.radio {
            Some(r) => s.on_game_message(&format!("startRadioSpeaking:{r},")),
            None => s.talk_key_down = true,
        }
    }

    fn stop(&mut self) {
        if !std::mem::take(&mut self.speaking) {
            return;
        }
        let mut s = self.state.lock();
        match &self.radio {
            Some(_) => s.on_game_message("stopRadioSpeaking:,"),
            None => s.talk_key_down = false,
        }
    }

    /// Call every 10 ms.
    pub fn frame(&mut self) {
        self.follow_owner();
        let mut mixed = [0i16; FRAME];
        {
            let mut s = self.state.lock();
            s.tick();
            s.render(&mut mixed, 1);
        }
        if self.speaking {
            if self.at >= self.speech.len() {
                self.stop();
                self.pause = PAUSE;
            }
        } else {
            match self.act {
                Act::Quiet => {}
                Act::Talk if self.pause > 0 => self.pause -= 1,
                Act::Talk => self.start(self.sample.clone()),
                Act::Repeat => self.listen(&mixed),
            }
        }
        let mut out = [0f32; FRAME];
        if self.speaking {
            let rest = &self.speech[self.at..];
            let n = rest.len().min(FRAME);
            out[..n].copy_from_slice(&rest[..n]);
            self.at += FRAME;
        }
        self.microphone.push(&out);
    }

    fn listen(&mut self, mixed: &[i16]) {
        let audible = mixed.iter().any(|&s| s != 0);
        if !audible && self.heard.is_empty() {
            return;
        }
        self.heard.extend(mixed.iter().map(|&s| s as f32 / 32_768.0));
        self.silence = if audible { 0 } else { self.silence + 1 };
        if self.silence >= FINISHED || self.heard.len() >= LONGEST {
            let mut speech = std::mem::take(&mut self.heard);
            speech.truncate(speech.len() - self.silence * FRAME);
            self.silence = 0;
            self.start(speech);
        }
    }

    fn follow_owner(&mut self) {
        let mut s = self.state.lock();
        let Some(o) = s.online() else { return };
        let Some(there) = o.users.values().find(|u| u.name == self.owner).map(|u| u.channel) else { return };
        let recently = self.asked_to_move.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        if there != o.my_channel() && !recently {
            self.asked_to_move = Some(Instant::now());
            s.join(there, String::new());
        }
    }
}
