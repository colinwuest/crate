//! The desktop voice client: everything except its window.

pub mod audio;
pub mod codec;
pub mod config;
pub mod country;
pub mod jitter;
pub mod keys;
pub mod leveler;
pub mod microphone;
pub mod net;
#[cfg(windows)]
pub mod pipe;
pub mod resample;
pub mod state;
pub mod stats;
pub mod test_voice;
