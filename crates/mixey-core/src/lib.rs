//! Mixey's real-time audio engine.
//!
//! The engine takes one block of audio per *channel* (Game, Chat, Media, Aux, Mic, ...), runs each
//! channel's effect chain, and sums the channels into one or more *output mixes* (the personal
//! mix in your headset, the stream mix for OBS, the virtual mic) through a gain matrix.
//!
//! Everything a user can move (channel volume, mute, matrix cells, balance sliders) lives in
//! lock-free atomics behind [`EngineControl`], which the UI side may call from any thread.
//! [`Engine::process`] runs on the audio thread: it never allocates, locks or blocks.
//!
//! All audio is interleaved stereo `f32` ([`FRAME_CHANNELS`] samples per frame).

pub mod balance;
pub mod engine;
pub mod param;

pub use balance::{BalanceLaw, balance_gains};
pub use engine::{
    BalanceSpec, ChannelKind, ChannelSpec, Engine, EngineConfig, EngineControl, MixSpec, Processor,
};

/// Samples per frame in every buffer the engine sees (interleaved stereo).
pub const FRAME_CHANNELS: usize = 2;
