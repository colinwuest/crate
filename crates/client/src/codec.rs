//! Safe wrappers around the Opus codec: mono, 48 kHz, packets of 10 ms.
//!
//! The encoder uses Opus's full-band music mode. Compared with its speech mode at the
//! same rate, the noise it adds to a voice is about 6 dB lower, and it still comes out
//! ahead when a quarter of all packets are lost. Below 50 kbit/s or so, where the speech
//! mode is better, Opus switches to it by itself.

use acre_proto::MAX_OPUS;
use anyhow::{ensure, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};
use unsafe_libopus::*;

pub const PACKET: usize = 480;
/// What CRATE sent before 0.2.2, and all that servers from then have room for.
pub const LONG_PACKET: usize = 960;
/// Bits per second, unless the server asks for something else.
pub const BITRATE: i32 = 96_000;

pub struct Encoder(*mut OpusEncoder, i32);
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new() -> Result<Self> {
        unsafe {
            let mut error = 0;
            let e = opus_encoder_create(48_000, 1, OPUS_APPLICATION_AUDIO, &mut error);
            ensure!(!e.is_null() && error == OPUS_OK, "Opus encoder: error {error}");
            opus_encoder_ctl!(e, OPUS_SET_BITRATE_REQUEST, BITRATE);
            opus_encoder_ctl!(e, OPUS_SET_COMPLEXITY_REQUEST, 10i32);
            // Makes packets depend less on the ones before, which may get lost.
            opus_encoder_ctl!(e, OPUS_SET_PACKET_LOSS_PERC_REQUEST, 10i32);
            Ok(Self(e, BITRATE))
        }
    }

    pub fn set_bitrate(&mut self, bits: i32) {
        let bits = bits.clamp(24_000, 160_000);
        if bits != self.1 {
            self.1 = bits;
            unsafe { opus_encoder_ctl!(self.0, OPUS_SET_BITRATE_REQUEST, bits) };
        }
    }

    /// `pcm` is one packet, of either length.
    pub fn encode(&mut self, pcm: &[i16]) -> Vec<u8> {
        let mut out = vec![0u8; MAX_OPUS.min(500)];
        let n = unsafe { opus_encode(self.0, pcm.as_ptr(), pcm.len() as i32, out.as_mut_ptr(), out.len() as i32) };
        out.truncate(n.max(0) as usize);
        out
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.0) }
    }
}

pub struct Decoder(*mut OpusDecoder);
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self> {
        let mut error = 0;
        let d = unsafe { opus_decoder_create(48_000, 1, &mut error) };
        ensure!(!d.is_null() && error == OPUS_OK, "Opus decoder: error {error}");
        Ok(Self(d))
    }

    /// `None` conceals a lost packet of `length` samples. `recover` takes the copy of the
    /// previous packet out of this one instead.
    pub fn decode(&mut self, opus: Option<&[u8]>, recover: bool, length: usize) -> Vec<i16> {
        let mut out = vec![0i16; 5760];
        let opus = opus.filter(|o| !o.is_empty());
        let (data, len) = opus.map_or((std::ptr::null(), 0), |o| (o.as_ptr(), o.len() as i32));
        let room = if opus.is_none() || recover { length } else { out.len() };
        // Packets come from other people: a panic on nonsense must not end playback.
        let n = catch_unwind(AssertUnwindSafe(|| unsafe {
            opus_decode(self.0, data, len, out.as_mut_ptr(), room as i32, recover as i32)
        }))
        .unwrap_or(-1);
        out.truncate(if n > 0 { n as usize } else { length });
        out
    }
}

/// How many samples are in a packet, going by what it says itself: 10 ms, or 20 for
/// anything else.
pub fn length(opus: &[u8]) -> usize {
    let length = |o: &u8| unsafe { opus_packet_get_samples_per_frame(o, 48_000) } as usize;
    if opus.first().map(length) == Some(PACKET) {
        PACKET
    } else {
        LONG_PACKET
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds of something like a voice: a gliding tone with overtones up to
    /// 14 kHz, and hiss.
    fn voice() -> Vec<i16> {
        let (mut phase, mut noise) = (0f32, 1u32);
        (0..96_000)
            .map(|i| {
                phase += (140.0 + 30.0 * (i as f32 / 9000.0).sin()) / 48_000.0;
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (noise >> 16) as f32 / 32_768.0 - 1.0;
                let tones: f32 = (1..100).map(|k| (phase * k as f32 * std::f32::consts::TAU).sin() / k as f32).sum();
                (tones * 5000.0 + hiss * 50.0) as i16
            })
            .collect()
    }

    /// Coding noise relative to the signal in dB, and mean bits per second.
    fn measure(bitrate: i32, packet: usize) -> (f32, f32) {
        let (mut encoder, mut decoder) = (Encoder::new().unwrap(), Decoder::new().unwrap());
        encoder.set_bitrate(bitrate);
        let pcm = voice();
        let packets: Vec<_> = pcm.chunks(packet).map(|c| encoder.encode(c)).collect();
        assert!(packets.iter().all(|p| length(p) == packet));
        let full_band = packets.iter().all(|p| p[0] >> 3 >= 16);
        assert!(full_band || bitrate < BITRATE);
        let out: Vec<i16> = packets.iter().flat_map(|p| decoder.decode(Some(p), false, packet)).collect();
        let power = |x: &mut dyn Iterator<Item = f32>| x.map(|v| v * v).sum::<f32>();
        // The codec delays by a few milliseconds.
        let part = 9600..80_000;
        let noise = (0..480)
            .map(|d| power(&mut part.clone().map(|i| out[i + d] as f32 - pcm[i] as f32)))
            .fold(f32::MAX, f32::min);
        let signal = power(&mut part.clone().map(|i| pcm[i] as f32));
        let bits = packets.iter().map(|p| p.len() * 8).sum::<usize>() as f32 / 2.0;
        (10.0 * (noise / signal).log10(), bits)
    }

    #[test]
    fn voices_come_through_clean() {
        let (noise, bits) = measure(BITRATE, PACKET);
        assert!(noise < -15.0, "{noise} dB");
        assert!((75_000.0..110_000.0).contains(&bits), "{bits}");
        let (long, _) = measure(BITRATE, LONG_PACKET);
        assert!(noise < long + 1.0, "short packets are about as good: {noise} {long}");
        let (less, few) = measure(24_000, PACKET);
        let (more, many) = measure(128_000, PACKET);
        assert!(less > noise && noise > more, "{less} {noise} {more}");
        assert!(few < 32_000.0 && many > 100_000.0, "{few} {many}");
    }

    #[test]
    fn odd_packets_do_no_harm() {
        let (mut encoder, mut decoder) = (Encoder::new().unwrap(), Decoder::new().unwrap());
        encoder.set_bitrate(i32::MAX);
        assert!(encoder.encode(&[1000; PACKET]).len() <= MAX_OPUS);
        encoder.set_bitrate(-1);
        assert!(!encoder.encode(&[1000; PACKET]).is_empty());
        let mut seed = 1u32;
        for length in (0..400).chain(0..400) {
            let junk: Vec<u8> = (0..length)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect();
            for recover in [false, true] {
                let n = decoder.decode(Some(&junk), recover, PACKET).len();
                assert!((120..=5760).contains(&n), "{n}");
            }
        }
        for packet in [PACKET, LONG_PACKET] {
            assert_eq!(decoder.decode(None, false, packet).len(), packet);
        }
    }
}
