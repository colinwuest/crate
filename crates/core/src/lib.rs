//! Game-facing half of the ACRE2 voice plugin, independent of any voice transport.
//!
//! [`Engine`] consumes the text messages the unmodified ACRE2 mod writes to its
//! named pipe, consumes decoded voice frames, and produces mixed audio plus a
//! list of [`Action`]s for the host application to carry out.

pub mod channel;
pub mod dsp;
mod engine;
pub mod msg;
pub mod sound;
pub mod spatial;

pub use engine::{Action, Engine, Settings, Speaking, Whereabouts};

/// The mod complains on screen about any plugin version but its own, so each gets
/// the answer it wants. These have been compared with the originals; mods of other
/// versions get the last one if they ask about the voice server, which began with 2.10.
pub const VERSIONS: [&str; 3] = [OLD_VERSION, "2.14.0.1064", NEW_VERSION];
pub const OLD_VERSION: &str = "2.9.0.1042";
pub const NEW_VERSION: &str = "2.15.0.1066";
pub const SAMPLE_RATE: u32 = 48_000;
/// Mixing block: 10 ms, the block TeamSpeak hands to plugins.
pub const FRAME: usize = 480;
