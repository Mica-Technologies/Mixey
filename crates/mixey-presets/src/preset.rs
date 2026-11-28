//! Mixey's own preset format: TOML, one table per channel.
//!
//! ```toml
//! name = "Clean mic"
//!
//! [channels.mic]
//! denoise = "rnnoise"
//!
//! [channels.mic.gate]
//! threshold_db = -45.0
//!
//! [channels.mic.eq]
//! bands = [
//!   { kind = "high_pass", freq_hz = 80.0 },
//!   { kind = "peaking", freq_hz = 3000.0, q = 1.0, gain_db = 2.0 },
//! ]
//!
//! [channels.mic.compressor]
//! threshold_db = -20.0
//! ratio = 3.0
//! ```
//!
//! Effects in a channel always run in this order: denoise, gate, voice, EQ, compressor,
//! limiter. Any section can be left out; settings left out of a section take their defaults.
//!
//! ```toml
//! [channels.mic.voice]
//! style = "deep"           # deep, higher, chipmunk, monster, robot, radio, cave
//! pitch_semitones = -3.0   # any setting overrides the style's
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use mixey_dsp::{CompressorSettings, EqSettings, GateSettings};
use mixey_spatial::SpatialSettings;
use mixey_voice::VoiceSpec;
use serde::{Deserialize, Serialize};

/// Channel names a preset may use, matching the default layout.
pub const CHANNEL_NAMES: [&str; 5] = ["game", "chat", "media", "aux", "mic"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiseChoice {
    #[default]
    Off,
    /// Very light; good on fans and hum (10 ms).
    Rnnoise,
    /// Stronger; also hiss, keyboards and background voices (40 ms, more CPU).
    #[serde(rename = "deepfilternet")]
    DeepFilterNet,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelPreset {
    /// Noise suppression. Left out of a preset means off; in a session's per-channel overrides,
    /// left out means "as the preset says" and an explicit `off` turns it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<DenoiseChoice>,
    /// How far DeepFilterNet may push noise down, in dB (100 = no limit, the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise_strength_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GateSettings>,
    /// Voice changer: a `style` (deep, higher, chipmunk, monster, robot, radio, cave) and/or
    /// individual settings, which override the style's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<EqSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressor: Option<CompressorSettings>,
    /// Peak ceiling for a final limiter, in dBFS (for example -1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limiter_ceiling_db: Option<f32>,
    /// Headphone surround: `{ enabled = true, room = 0.35 }`. Not for the mic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial: Option<SpatialSettings>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub channels: BTreeMap<String, ChannelPreset>,
}

#[derive(Debug)]
pub enum PresetError {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
    UnknownChannel(String),
}

impl fmt::Display for PresetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Parse(e) => write!(f, "{e}"),
            Self::Serialize(e) => write!(f, "{e}"),
            Self::UnknownChannel(name) => write!(
                f,
                "unknown channel \"{name}\" (expected one of: {})",
                CHANNEL_NAMES.join(", ")
            ),
        }
    }
}

impl std::error::Error for PresetError {}

impl ChannelPreset {
    /// Whether noise suppression is on.
    pub fn denoise_on(&self) -> bool {
        matches!(
            self.denoise,
            Some(DenoiseChoice::Rnnoise | DenoiseChoice::DeepFilterNet)
        )
    }
}

impl Preset {
    pub fn from_toml(text: &str) -> Result<Self, PresetError> {
        let preset: Preset = toml::from_str(text).map_err(PresetError::Parse)?;
        if let Some(bad) = preset
            .channels
            .keys()
            .find(|k| !CHANNEL_NAMES.contains(&k.as_str()))
        {
            return Err(PresetError::UnknownChannel(bad.clone()));
        }
        Ok(preset)
    }

    pub fn to_toml(&self) -> Result<String, PresetError> {
        toml::to_string_pretty(self).map_err(PresetError::Serialize)
    }

    pub fn load(path: &Path) -> Result<Self, PresetError> {
        Self::from_toml(&std::fs::read_to_string(path).map_err(PresetError::Io)?)
    }

    pub fn save(&self, path: &Path) -> Result<(), PresetError> {
        std::fs::write(path, self.to_toml()?).map_err(PresetError::Io)
    }

    pub fn channel(&self, name: &str) -> Option<&ChannelPreset> {
        self.channels.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_dsp::{EqBand, FilterKind};

    const EXAMPLE: &str = r#"
name = "Clean mic"

[channels.mic]
denoise = "rnnoise"
limiter_ceiling_db = -1.0

[channels.mic.gate]
threshold_db = -50.0

[channels.mic.eq]
bands = [
  { kind = "high_pass", freq_hz = 80.0 },
  { kind = "peaking", freq_hz = 3000.0, q = 1.0, gain_db = 2.0 },
]

[channels.game.eq]
preamp_db = -2.0
"#;

    #[test]
    fn parses_and_fills_defaults() {
        let preset = Preset::from_toml(EXAMPLE).unwrap();
        assert_eq!(preset.name.as_deref(), Some("Clean mic"));
        let mic = preset.channel("mic").unwrap();
        assert_eq!(mic.denoise, Some(DenoiseChoice::Rnnoise));
        let gate = mic.gate.unwrap();
        assert_eq!(gate.threshold_db, -50.0);
        assert_eq!(gate.hold_ms, GateSettings::default().hold_ms);
        let eq = mic.eq.as_ref().unwrap();
        assert_eq!(
            eq.bands[0],
            EqBand::new(
                FilterKind::HighPass,
                80.0,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0
            )
        );
        assert!(mic.compressor.is_none());
        assert_eq!(
            preset
                .channel("game")
                .unwrap()
                .eq
                .as_ref()
                .unwrap()
                .preamp_db,
            -2.0
        );
    }

    #[test]
    fn round_trips() {
        let preset = Preset::from_toml(EXAMPLE).unwrap();
        let again = Preset::from_toml(&preset.to_toml().unwrap()).unwrap();
        assert_eq!(preset, again);
    }

    #[test]
    fn rejects_unknown_channels_and_fields() {
        assert!(matches!(
            Preset::from_toml("[channels.music]\ndenoise = \"off\""),
            Err(PresetError::UnknownChannel(name)) if name == "music"
        ));
        assert!(matches!(
            Preset::from_toml("[channels.mic]\nloudness = 3"),
            Err(PresetError::Parse(_))
        ));
    }

    #[test]
    fn shipped_presets_parse() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "toml") {
                Preset::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                count += 1;
            }
        }
        assert!(count > 0, "no presets found in {}", dir.display());
    }
}
