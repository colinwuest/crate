//! Safe wrappers around the Opus voice codec: mono, 48 kHz, 20 ms packets.

use acre_proto::MAX_OPUS;
use anyhow::{ensure, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};
use unsafe_libopus::*;

pub const PACKET: usize = 960;
const BITRATE: i32 = 40_000;

pub struct Encoder(*mut OpusEncoder);
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new() -> Result<Self> {
        unsafe {
            let mut error = 0;
            let e = opus_encoder_create(48_000, 1, OPUS_APPLICATION_VOIP, &mut error);
            ensure!(!e.is_null() && error == OPUS_OK, "Opus encoder: error {error}");
            opus_encoder_ctl!(e, OPUS_SET_BITRATE_REQUEST, BITRATE);
            // Each packet carries a rough copy of the previous one, to cover losses.
            opus_encoder_ctl!(e, OPUS_SET_INBAND_FEC_REQUEST, 1i32);
            opus_encoder_ctl!(e, OPUS_SET_PACKET_LOSS_PERC_REQUEST, 10i32);
            Ok(Self(e))
        }
    }

    pub fn encode(&mut self, pcm: &[i16; PACKET]) -> Vec<u8> {
        let mut out = vec![0u8; MAX_OPUS.min(500)];
        let n = unsafe { opus_encode(self.0, pcm.as_ptr(), PACKET as i32, out.as_mut_ptr(), out.len() as i32) };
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

    /// `None` conceals a lost packet. `recover` takes the copy of the previous
    /// packet out of this one instead.
    pub fn decode(&mut self, opus: Option<&[u8]>, recover: bool) -> Vec<i16> {
        let mut out = vec![0i16; 5760];
        let opus = opus.filter(|o| !o.is_empty());
        let (data, len) = opus.map_or((std::ptr::null(), 0), |o| (o.as_ptr(), o.len() as i32));
        let room = if opus.is_none() || recover { PACKET } else { out.len() };
        // Packets come from other people: a panic on nonsense must not end playback.
        let n = catch_unwind(AssertUnwindSafe(|| unsafe {
            opus_decode(self.0, data, len, out.as_mut_ptr(), room as i32, recover as i32)
        }))
        .unwrap_or(-1);
        out.truncate(if n > 0 { n as usize } else { PACKET });
        out
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.0) }
    }
}
