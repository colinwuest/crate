//! Sound devices: opens the chosen (or default) ones and reopens them when they
//! change or fail.

use crate::microphone::Microphone;
use crate::resample::Resampler;
use crate::state::Shared;
use acre_core::{FRAME, SAMPLE_RATE};
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// (id, name) of every device.
pub fn devices(input: bool) -> Vec<(String, String)> {
    let host = cpal::default_host();
    let Ok(all) = host.devices() else { return Vec::new() };
    all.filter(|d| if input { d.supports_input() } else { d.supports_output() })
        .filter_map(|d| Some((d.id().ok()?.to_string(), d.description().ok()?.name().to_owned())))
        .collect()
}

/// Runs the devices for as long as the program lives.
pub fn start(state: Shared) {
    for input in [true, false] {
        let state = state.clone();
        std::thread::spawn(move || keep_open(state, input));
    }
}

struct Open {
    _stream: cpal::Stream,
    id: String,
    failed: Arc<AtomicBool>,
}

fn keep_open(state: Shared, input: bool) {
    let area = if input { "microphone" } else { "speakers" };
    let mut open: Option<Open> = None;
    loop {
        let choice = {
            let c = &state.lock().config;
            if input {
                c.microphone.clone()
            } else {
                c.speakers.clone()
            }
        };
        match find(choice.as_deref(), input) {
            Ok((device, id)) => {
                if open.as_ref().is_none_or(|o| o.id != id || o.failed.load(Ordering::Relaxed)) {
                    drop(open.take());
                    match open_device(&state, &device, id, input) {
                        Ok(o) => {
                            open = Some(o);
                            state.lock().problems.remove(area);
                        }
                        Err(e) => {
                            state.lock().problems.insert(area, format!("{e:#}"));
                        }
                    }
                }
            }
            Err(e) => {
                open = None;
                state.lock().problems.insert(area, format!("{e:#}"));
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn find(choice: Option<&str>, input: bool) -> Result<(Device, String)> {
    let host = cpal::default_host();
    let chosen = choice.and_then(|id| host.device_by_id(&id.parse().ok()?));
    // A chosen headset that is unplugged should not mean silence.
    let device = chosen.or_else(|| if input { host.default_input_device() } else { host.default_output_device() });
    let device = device.context("no device found")?;
    let id = device.id()?.to_string();
    Ok((device, id))
}

fn open_device(state: &Shared, device: &Device, id: String, input: bool) -> Result<Open> {
    let config = if input { device.default_input_config()? } else { device.default_output_config()? };
    let failed = Arc::new(AtomicBool::new(false));
    let stream = match (config.sample_format(), input) {
        (SampleFormat::F32, true) => capture::<f32>(state, device, &config, failed.clone())?,
        (SampleFormat::I16, true) => capture::<i16>(state, device, &config, failed.clone())?,
        (SampleFormat::I32, true) => capture::<i32>(state, device, &config, failed.clone())?,
        (SampleFormat::F32, false) => playback::<f32>(state, device, &config, failed.clone())?,
        (SampleFormat::I16, false) => playback::<i16>(state, device, &config, failed.clone())?,
        (SampleFormat::I32, false) => playback::<i32>(state, device, &config, failed.clone())?,
        (other, _) => bail!("unsupported sample format {other:?}"),
    };
    stream.play()?;
    Ok(Open { _stream: stream, id, failed })
}

fn on_error(failed: Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        use cpal::ErrorKind::*;
        // These two are hiccups; anything else means the stream is finished.
        if !matches!(e.kind(), Xrun | RealtimeDenied) {
            failed.store(true, Ordering::Relaxed);
        }
    }
}

fn capture<T>(
    state: &Shared,
    device: &Device,
    config: &SupportedStreamConfig,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let config: StreamConfig = config.config();
    let mut ear = Capture::new(state, config.channels, config.sample_rate)?;
    Ok(device.build_input_stream(config, move |data: &[T], _: &_| ear.take(data), on_error(failed), None)?)
}

fn playback<T>(
    state: &Shared,
    device: &Device,
    config: &SupportedStreamConfig,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let config: StreamConfig = config.config();
    let mut mouth = Playback::new(state, config.channels, config.sample_rate);
    Ok(device.build_output_stream(config, move |data: &mut [T], _: &_| mouth.fill(data), on_error(failed), None)?)
}

/// Turns what a device records into what the microphone wants.
struct Capture {
    channels: usize,
    resampler: Resampler,
    microphone: Microphone,
    mono: Vec<f32>,
    converted: Vec<f32>,
}

impl Capture {
    fn new(state: &Shared, channels: u16, rate: u32) -> Result<Self> {
        Ok(Self {
            channels: channels as usize,
            resampler: Resampler::new(rate, SAMPLE_RATE, 1),
            microphone: Microphone::new(state.clone())?,
            mono: Vec::new(),
            converted: Vec::new(),
        })
    }

    fn take<T: SizedSample>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
    {
        let share = 1.0 / self.channels as f32;
        self.mono.clear();
        let frames = data.chunks_exact(self.channels);
        self.mono.extend(frames.map(|f| f.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() * share));
        self.converted.clear();
        self.resampler.process(&self.mono, &mut self.converted);
        self.microphone.push(&self.converted);
    }
}

/// Makes what is to be heard fit a device.
struct Playback {
    state: Shared,
    channels: usize,
    /// How many of these get sound.
    outputs: usize,
    resampler: Resampler,
    block: Vec<i16>,
    floats: Vec<f32>,
    converted: Vec<f32>,
    ready: VecDeque<f32>,
}

impl Playback {
    fn new(state: &Shared, channels: u16, rate: u32) -> Self {
        let channels = channels as usize;
        // Layouts the 3D audio knows; on anything else use the first two channels.
        let outputs = if matches!(channels, 1 | 2 | 4 | 6 | 8) { channels } else { 2 };
        Self {
            state: state.clone(),
            channels,
            outputs,
            resampler: Resampler::new(SAMPLE_RATE, rate, outputs),
            block: vec![0; FRAME * outputs],
            floats: Vec::new(),
            converted: Vec::new(),
            ready: VecDeque::new(),
        }
    }

    fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let frames = data.len() / self.channels;
        while self.ready.len() < frames * self.outputs {
            self.state.lock().render(&mut self.block, self.outputs);
            self.floats.clear();
            self.floats.extend(self.block.iter().map(|&s| s as f32 / 32_768.0));
            self.converted.clear();
            self.resampler.process(&self.floats, &mut self.converted);
            self.ready.extend(&self.converted);
        }
        for frame in data.chunks_mut(self.channels) {
            frame.fill(T::EQUILIBRIUM);
            for s in frame.iter_mut().take(self.outputs) {
                *s = T::from_sample(self.ready.pop_front().unwrap_or(0.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Activation, Config};
    use crate::state::State;

    fn state() -> Shared {
        let config = Config {
            activation: Activation::PushToTalk,
            noise_suppression: false,
            automatic_gain: false,
            ..Config::default()
        };
        State::new(config, None).shared()
    }

    #[test]
    fn any_microphone_will_do() {
        for (rate, channels) in [(48_000, 1), (44_100, 2), (16_000, 1), (96_000, 6)] {
            let s = state();
            let mut ear = Capture::new(&s, channels, rate).unwrap();
            let frames = rate as usize / 2;
            let hum: Vec<i16> = (0..frames)
                .flat_map(|i| {
                    let value = (i as f32 / rate as f32 * 400.0 * std::f32::consts::TAU).sin() * 16_000.0;
                    std::iter::repeat_n(value as i16, channels as usize)
                })
                .collect();
            hum.chunks(channels as usize * 441).for_each(|part| ear.take(part));
            assert!(s.lock().input_level > 0.2, "{rate} Hz: {}", s.lock().input_level);
        }
    }

    #[test]
    fn any_speakers_will_do() {
        for (rate, channels) in [(48_000, 2), (44_100, 2), (96_000, 8), (48_000, 3), (48_000, 1)] {
            let s = state();
            // A click of the game is the simplest thing to hear.
            {
                let mut s = s.lock();
                let (game, _) = std::sync::mpsc::sync_channel(16);
                s.on_game_connected(game);
                let wav = "UklGRgAAAABXQVZFZm10IBAAAAABAAEAgLsAAAB3AQACABAAZGF0YQD//w8";
                let loud = "AH0Aff".repeat(4000).replace("ff", "8A");
                s.on_game_message(&format!("loadSound:click,1,1,{wav}{loud},"));
                s.on_game_message("loadSound:click,2,1,,");
                s.on_game_message("playLoadedSound:click,0,0,0,0,1,0,1,0,");
            }
            let mut mouth = Playback::new(&s, channels, rate);
            let mut heard = vec![0f32; channels as usize];
            for _ in 0..20 {
                let mut data = vec![1f32; channels as usize * 333];
                mouth.fill(&mut data);
                for frame in data.chunks(channels as usize) {
                    heard.iter_mut().zip(frame).for_each(|(h, s)| *h = h.max(s.abs()));
                }
            }
            assert!(heard[0] > 0.01 && heard.iter().all(|h| *h < 1.0), "{rate} Hz: {heard:?}");
            if channels == 3 {
                assert_eq!(heard[2], 0.0, "unknown layouts use two speakers");
            }
        }
    }

    #[test]
    fn hiccups_do_not_reopen_a_device() {
        let failed = Arc::new(AtomicBool::new(false));
        let mut on_error = on_error(failed.clone());
        on_error(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(!failed.load(Ordering::Relaxed));
        on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(failed.load(Ordering::Relaxed));
    }

    /// Without sound hardware, as on build machines, there is at least an explanation.
    #[test]
    fn missing_devices_are_a_problem_not_a_crash() {
        for input in [true, false] {
            assert!(devices(input).iter().all(|(id, name)| !id.is_empty() && !name.is_empty()));
            match find(Some("no such device"), input) {
                Ok((_, id)) => assert!(!id.is_empty()),
                Err(e) => assert!(!e.to_string().is_empty()),
            }
        }
    }
}
