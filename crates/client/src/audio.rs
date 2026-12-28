//! Sound devices: opens the chosen (or default) ones and reopens them when they
//! change or fail.

use crate::microphone::Microphone;
use crate::resample::Resampler;
use crate::state::Shared;
use acre_core::{FRAME, SAMPLE_RATE};
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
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

struct Open<S> {
    _stream: S,
    id: String,
    failed: Arc<AtomicBool>,
}

type StreamOf<H> = <<H as HostTrait>::Device as DeviceTrait>::Stream;

fn keep_open(state: Shared, input: bool) {
    let host = cpal::default_host();
    let mut open = None;
    loop {
        report(&state, input, attend(&host, &state, input, &mut open));
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn report(state: &Shared, input: bool, result: Result<()>) {
    let area = if input { "microphone" } else { "speakers" };
    match result {
        Ok(()) => state.lock().problems.remove(area),
        Err(e) => state.lock().problems.insert(area, format!("{e:#}")),
    };
}

/// Opens the device that should be open, unless it is.
fn attend<H: HostTrait>(host: &H, state: &Shared, input: bool, open: &mut Option<Open<StreamOf<H>>>) -> Result<()> {
    let config = state.lock().config.clone();
    let choice = if input { config.microphone } else { config.speakers };
    let found = find(host, choice.as_deref(), input);
    let right = |o: &Open<_>| found.as_ref().is_ok_and(|(_, id)| o.id == *id) && !o.failed.load(Ordering::Relaxed);
    if !open.as_ref().is_some_and(right) {
        // The old one first: some devices can only be open once.
        *open = None;
        let (device, id) = found?;
        *open = Some(open_device(state, &device, id, input)?);
    }
    Ok(())
}

fn find<H: HostTrait>(host: &H, choice: Option<&str>, input: bool) -> Result<(H::Device, String)> {
    let chosen = choice.and_then(|id| host.device_by_id(&id.parse().ok()?));
    // A chosen headset that is unplugged should not mean silence.
    let device = chosen.or_else(|| if input { host.default_input_device() } else { host.default_output_device() });
    let device = device.context("no device found")?;
    let id = device.id()?.to_string();
    Ok((device, id))
}

fn open_device<D: DeviceTrait>(state: &Shared, device: &D, id: String, input: bool) -> Result<Open<D::Stream>> {
    let config = if input { device.default_input_config()? } else { device.default_output_config()? };
    let failed = Arc::new(AtomicBool::new(false));
    let stream = match (config.sample_format(), input) {
        (SampleFormat::F32, true) => capture::<f32, D>(state, device, &config, failed.clone())?,
        (SampleFormat::I16, true) => capture::<i16, D>(state, device, &config, failed.clone())?,
        (SampleFormat::I32, true) => capture::<i32, D>(state, device, &config, failed.clone())?,
        (SampleFormat::F32, false) => playback::<f32, D>(state, device, &config, failed.clone())?,
        (SampleFormat::I16, false) => playback::<i16, D>(state, device, &config, failed.clone())?,
        (SampleFormat::I32, false) => playback::<i32, D>(state, device, &config, failed.clone())?,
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

fn capture<T, D: DeviceTrait>(
    state: &Shared,
    device: &D,
    config: &SupportedStreamConfig,
    failed: Arc<AtomicBool>,
) -> Result<D::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let config: StreamConfig = config.config();
    let mut ear = Capture::new(state, config.channels, config.sample_rate)?;
    Ok(device.build_input_stream(config, move |data: &[T], _: &_| ear.take(data), on_error(failed), None)?)
}

fn playback<T, D: DeviceTrait>(
    state: &Shared,
    device: &D,
    config: &SupportedStreamConfig,
    failed: Arc<AtomicBool>,
) -> Result<D::Stream>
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

    /// A sound card that hums, and may break.
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
    struct Card {
        format: SampleFormat,
        breaks: bool,
    }

    impl std::fmt::Display for Card {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "{self:?}")
        }
    }

    impl Card {
        /// Half full scale in the middle of it, whatever the format.
        fn samples(&self) -> (Vec<u32>, usize) {
            let half = match self.format {
                SampleFormat::F32 => 0.5f32.to_bits(),
                SampleFormat::I16 => 0x4000_4000,
                _ => 0x4000_0000,
            };
            (vec![half; 4800], 4800 * 4 / self.format.sample_size())
        }

        fn config(&self) -> Result<SupportedStreamConfig, cpal::Error> {
            Ok(SupportedStreamConfig::new(2, 48_000, cpal::SupportedBufferSize::Unknown, self.format))
        }

        fn end(
            &self,
            on_data: impl std::any::Any,
            mut on_error: impl FnMut(cpal::Error),
        ) -> Result<Still, cpal::Error> {
            if self.breaks {
                on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
            }
            Ok(Still { _on_data: Box::new(on_data) })
        }
    }

    /// Keeps what it was given until it is closed, as real ones do.
    struct Still {
        _on_data: Box<dyn std::any::Any>,
    }

    impl StreamTrait for Still {
        fn play(&self) -> Result<(), cpal::Error> {
            Ok(())
        }
        fn pause(&self) -> Result<(), cpal::Error> {
            Ok(())
        }
        fn buffer_size(&self) -> Result<cpal::FrameCount, cpal::Error> {
            Ok(480)
        }
        fn now(&self) -> cpal::StreamInstant {
            cpal::StreamInstant::from_millis(0)
        }
    }

    impl DeviceTrait for Card {
        type SupportedInputConfigs = std::iter::Empty<cpal::SupportedStreamConfigRange>;
        type SupportedOutputConfigs = std::iter::Empty<cpal::SupportedStreamConfigRange>;
        type Stream = Still;

        fn description(&self) -> Result<cpal::DeviceDescription, cpal::Error> {
            unimplemented!()
        }
        fn id(&self) -> Result<cpal::DeviceId, cpal::Error> {
            Ok(cpal::DeviceId::new(cpal::default_host().id(), format!("{self}")))
        }
        fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, cpal::Error> {
            Ok(std::iter::empty())
        }
        fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, cpal::Error> {
            Ok(std::iter::empty())
        }
        fn default_input_config(&self) -> Result<SupportedStreamConfig, cpal::Error> {
            self.config()
        }
        fn default_output_config(&self) -> Result<SupportedStreamConfig, cpal::Error> {
            self.config()
        }
        fn build_input_stream_raw<D, E>(
            &self,
            _: StreamConfig,
            format: SampleFormat,
            mut on_data: D,
            on_error: E,
            _: Option<Duration>,
        ) -> Result<Still, cpal::Error>
        where
            D: FnMut(&cpal::Data, &cpal::InputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            let (mut samples, n) = self.samples();
            let data = unsafe { cpal::Data::from_parts(samples.as_mut_ptr().cast(), n, format) };
            let now = cpal::StreamInstant::from_millis(0);
            on_data(&data, &cpal::InputCallbackInfo::new(cpal::InputStreamTimestamp { callback: now, capture: now }));
            self.end(on_data, on_error)
        }
        fn build_output_stream_raw<D, E>(
            &self,
            _: StreamConfig,
            format: SampleFormat,
            mut on_data: D,
            on_error: E,
            _: Option<Duration>,
        ) -> Result<Still, cpal::Error>
        where
            D: FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            let (mut samples, n) = self.samples();
            let mut data = unsafe { cpal::Data::from_parts(samples.as_mut_ptr().cast(), n, format) };
            let now = cpal::StreamInstant::from_millis(0);
            let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: now, playback: now });
            on_data(&mut data, &info);
            assert!(samples.iter().all(|s| *s == 0), "silence replaces all that was there");
            self.end(on_data, on_error)
        }
    }

    struct Pc(Option<Card>);

    impl HostTrait for Pc {
        type Devices = std::option::IntoIter<Card>;
        type Device = Card;
        fn is_available() -> bool {
            true
        }
        fn devices(&self) -> Result<Self::Devices, cpal::Error> {
            Ok(self.0.into_iter())
        }
        fn default_input_device(&self) -> Option<Card> {
            self.0
        }
        fn default_output_device(&self) -> Option<Card> {
            self.0
        }
    }

    #[test]
    fn devices_of_every_kind_come_and_go() {
        let s = state();
        for input in [true, false] {
            let mut open = None;
            for format in [SampleFormat::F32, SampleFormat::I16, SampleFormat::I32] {
                s.lock().input_level = 0.0;
                attend(&Pc(Some(Card { format, breaks: false })), &s, input, &mut open).unwrap();
                assert!(open.as_ref().unwrap().id.contains(&format!("{format:?}")), "the new one");
                let level = s.lock().input_level;
                assert_eq!(level > 0.3, input, "{format:?}: {level}");
                // Only if something changed.
                s.lock().input_level = 0.0;
                attend(&Pc(Some(Card { format, breaks: false })), &s, input, &mut open).unwrap();
                assert_eq!(s.lock().input_level, 0.0);
            }
            let e = attend(&Pc(Some(Card { format: SampleFormat::U8, breaks: false })), &s, input, &mut open);
            assert!(e.unwrap_err().to_string().contains("unsupported") && open.is_none());
            let broken = Pc(Some(Card { format: SampleFormat::F32, breaks: true }));
            for _ in 0..2 {
                attend(&broken, &s, input, &mut open).unwrap();
                assert!(open.as_ref().unwrap().failed.load(Ordering::Relaxed), "opened again, and broken again");
            }
            report(&s, input, attend(&Pc(None), &s, input, &mut open));
            assert!(open.is_none() && s.lock().problems.values().any(|p| p.contains("no device")));
            report(&s, input, attend(&broken, &s, input, &mut open));
            assert!(s.lock().problems.is_empty());
        }
    }

    /// Without sound hardware, as on build machines, there is at least an explanation.
    #[test]
    fn missing_devices_are_a_problem_not_a_crash() {
        for input in [true, false] {
            assert!(devices(input).iter().all(|(id, name)| !id.is_empty() && !name.is_empty()));
            match find(&cpal::default_host(), Some("no such device"), input) {
                Ok((_, id)) => assert!(!id.is_empty()),
                Err(e) => assert!(!e.to_string().is_empty()),
            }
        }
    }
}
