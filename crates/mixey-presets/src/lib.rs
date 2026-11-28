//! Mixey presets: per-channel effect settings stored as TOML, plus import of Equalizer APO and
//! AutoEQ `ParametricEQ.txt` files.

pub mod apo;
pub mod preset;

pub use apo::{ApoImport, parse_apo};
pub use preset::{ChannelPreset, DenoiseChoice, Preset, PresetError};
