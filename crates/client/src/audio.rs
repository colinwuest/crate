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
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE, 1);
    let mut microphone = Microphone::new(state.clone())?;
    let (mut mono, mut converted) = (Vec::new(), Vec::new());
    let on_data = move |data: &[T], _: &_| {
        mono.clear();
        mono.extend(
            data.chunks_exact(channels).map(|f| f.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32),
        );
        converted.clear();
        resampler.process(&mono, &mut converted);
        microphone.push(&converted);
    };
    Ok(device.build_input_stream(config, on_data, on_error(failed), None)?)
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
    let channels = config.channels as usize;
    // Layouts the 3D audio knows; on anything else use the first two channels.
    let outputs = if matches!(channels, 1 | 2 | 4 | 6 | 8) { channels } else { 2 };
    let mut resampler = Resampler::new(SAMPLE_RATE, config.sample_rate, outputs);
    let state = state.clone();
    let mut block = vec![0i16; FRAME * outputs];
    let (mut floats, mut converted) = (Vec::new(), Vec::new());
    let mut ready: VecDeque<f32> = VecDeque::new();
    let on_data = move |data: &mut [T], _: &_| {
        let frames = data.len() / channels;
        while ready.len() < frames * outputs {
            state.lock().render(&mut block, outputs);
            floats.clear();
            floats.extend(block.iter().map(|&s| s as f32 / 32_768.0));
            converted.clear();
            resampler.process(&floats, &mut converted);
            ready.extend(&converted);
        }
        for frame in data.chunks_mut(channels) {
            frame.fill(T::EQUILIBRIUM);
            for s in frame.iter_mut().take(outputs) {
                *s = T::from_sample(ready.pop_front().unwrap_or(0.0));
            }
        }
    };
    Ok(device.build_output_stream(config, on_data, on_error(failed), None)?)
}
