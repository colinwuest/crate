//! The desktop voice client: everything except its window.

pub mod audio;
pub mod codec;
pub mod config;
#[cfg(windows)]
pub mod console;
pub mod country;
#[cfg(windows)]
pub mod install;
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
#[cfg(windows)]
pub mod update;
