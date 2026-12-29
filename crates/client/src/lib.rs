//! The desktop voice client: everything except how it starts.

pub mod arma;
pub mod audio;
pub mod chat;
pub mod codec;
pub mod config;
#[cfg(windows)]
pub mod console;
pub mod country;
pub mod echo;
#[cfg(windows)]
pub mod gui;
#[cfg(windows)]
pub mod install;
pub mod jitter;
pub mod keys;
pub mod leveler;
#[cfg(windows)]
pub mod machine;
pub mod microphone;
pub mod net;
#[cfg(windows)]
pub mod pipe;
pub mod resample;
#[cfg(windows)]
pub mod setup;
pub mod state;
pub mod stats;
pub mod test_voice;
#[cfg(windows)]
pub mod transfer;
pub mod update;
#[cfg(windows)]
pub mod window;
