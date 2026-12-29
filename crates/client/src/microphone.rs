//! From raw microphone samples to voice packets.

use crate::codec::Encoder;
use crate::config::Activation;
use crate::echo::Canceller;
use crate::leveler::Leveler;
use crate::state::Shared;
use acre_core::FRAME;
use acre_proto::Voice;
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

/// How long voice activation stays open after the last speech, in 10 ms frames.
const HOLD: u32 = 30;
/// Audio kept back in voice activation so that first syllables are not clipped.
const LOOKBACK: usize = 4;

pub struct Microphone {
    state: Shared,
    encoder: Encoder,
    /// Starts afresh whenever it is switched on.
    canceller: Option<Canceller>,
    denoiser: Box<DenoiseState<'static>>,
    leveler: Leveler,
    input: Vec<f32>,
    delayed: VecDeque<Vec<i16>>,
    packet: Vec<i16>,
    sequence: u16,
    hold: u32,
    sending: bool,
}

impl Microphone {
    pub fn new(state: Shared) -> anyhow::Result<Self> {
        Ok(Self {
            state,
            encoder: Encoder::new()?,
            canceller: None,
            denoiser: DenoiseState::new(),
            leveler: Leveler::default(),
            input: Vec::new(),
            delayed: VecDeque::new(),
            packet: Vec::new(),
            // Continuing the count across device changes is unnecessary, but it must
            // not restart below what listeners have already heard.
            sequence: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| (d.as_millis() / 10) as u16),
            hold: 0,
            sending: false,
        })
    }

    /// Takes mono samples at 48 kHz, -1 to 1, in any amount.
    pub fn push(&mut self, samples: &[f32]) {
        self.input.extend_from_slice(samples);
        while self.input.len() >= FRAME {
            let frame: Vec<f32> = self.input.drain(..FRAME).collect();
            self.frame(&frame);
        }
    }

    fn frame(&mut self, raw: &[f32]) {
        let (played, automatic, gain, denoise, by_voice, threshold) = {
            let mut s = self.state.lock();
            let played = s.take_played();
            let c = &s.config;
            let gain = if c.automatic_gain { 1.0 } else { c.microphone_gain };
            let by_voice = s.activation() == Activation::Voice;
            (played, c.automatic_gain, gain, c.noise_suppression, by_voice, c.voice_threshold)
        };
        let without_echo = played.map(|p| self.canceller.get_or_insert_default().clean(&p, raw));
        if without_echo.is_none() {
            self.canceller = None;
        }
        let raw = without_echo.as_deref().unwrap_or(raw);
        let loud: Vec<f32> = raw.iter().map(|s| (s * gain * 32_767.0).clamp(-32_768.0, 32_767.0)).collect();
        let level = (loud.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt() / 32_768.0;
        let mut clean = vec![0.0; FRAME];
        // Always run: it also judges what is speech, and needs continuous input.
        let speech = self.denoiser.process_frame(&mut clean, &loud);
        // Fainter than about -55 dB it is somebody else's voice, or nobody's. With
        // automatic volume the microphone itself may be that faint.
        let floor = if automatic { 0.0006 } else { 0.0018 };
        if speech >= threshold && level > floor {
            self.hold = HOLD;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }

        let mut chosen = if denoise { clean } else { loud };
        if automatic {
            chosen.iter_mut().for_each(|s| *s /= 32_768.0);
            // Learn only from what is sent: with the key up, speech may be the TV.
            self.leveler.process(&mut chosen, self.sending && speech >= 0.6 && level > floor);
            chosen.iter_mut().for_each(|s| *s *= 32_768.0);
        }
        let level = (chosen.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt() / 32_768.0;
        self.delayed.push_back(chosen.iter().map(|s| s.round().clamp(-32_768.0, 32_767.0) as i16).collect());
        while self.delayed.len() > if by_voice { LOOKBACK } else { 1 } {
            self.delayed.pop_front();
        }
        let samples = self.delayed.front().unwrap();

        let (open, length) = {
            let mut s = self.state.lock();
            s.input_level = level.max(s.input_level * 0.85);
            s.input_speech = speech;
            (s.microphone_open(self.hold > 0), s.voice_packet)
        };
        if open {
            self.packet.extend_from_slice(samples);
            if self.packet.len() >= length {
                self.send(false);
            }
        } else if self.sending {
            self.packet.resize(length, 0);
            self.send(true);
        }
        self.sending = open;
    }

    fn send(&mut self, last: bool) {
        let bitrate = self.state.lock().voice_bitrate;
        self.encoder.set_bitrate(bitrate);
        let opus = self.encoder.encode(&self.packet).into();
        self.packet.clear();
        self.sequence = self.sequence.wrapping_add(1);
        self.state.lock().send_voice(&Voice { sequence: self.sequence, last, opus });
    }
}

impl Drop for Microphone {
    /// The device went away: nobody should be left talking.
    fn drop(&mut self) {
        let mut s = self.state.lock();
        s.microphone_open(false);
        s.engine.set_direct(false);
        s.transmitting = false;
        s.input_level = 0.0;
        s.tick();
    }
}
