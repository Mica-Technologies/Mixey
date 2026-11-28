//! A Mixey session as a library: which devices feed which channels, which mixes play where,
//! the effects on each channel, and a running engine that can be controlled and observed.
//!
//! Both the `mixey` command-line tool and the desktop app drive audio through this crate.

pub mod chain;
pub mod commands;
pub mod config;
pub mod running;

pub use commands::{HELP, Reply, apply_command, describe_voice};
pub use config::{CHANNELS, Latency, MIXES, SessionConfig, channel_index, mix_index};
pub use running::{
    ChannelStatus, InputSummary, MixStatus, OutputSummary, RunningSession, SAMPLE_RATE,
    SessionSummary, Status, load_apo,
};
