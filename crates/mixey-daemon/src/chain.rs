//! Builds a channel's effect chain from preset settings.

use mixey_core::Processor;
use mixey_denoise::{ChannelMode, Rnnoise};
use mixey_dsp::{Compressor, Gate, Limiter, ParametricEq};
use mixey_presets::{ChannelPreset, DenoiseChoice};
use mixey_voice::{VoiceChanger, VoiceControl, VoiceSettings};

/// A built effect with a short label for display.
pub struct Stage {
    pub label: &'static str,
    pub processor: Box<dyn Processor>,
}

pub struct Chain {
    pub stages: Vec<Stage>,
    /// Live control of the voice changer, when the chain has one.
    pub voice: Option<VoiceControl>,
}

impl Chain {
    pub fn labels(&self) -> Vec<&'static str> {
        self.stages.iter().map(|s| s.label).collect()
    }
}

/// Effects in their fixed order: denoise, gate, voice, EQ, compressor, limiter.
///
/// `mic` picks the mono denoise mode and always adds a voice changer (switched off unless the
/// preset turns it on), so voices can be changed live.
pub fn build_chain(preset: &ChannelPreset, mic: bool, sample_rate: u32) -> Chain {
    let mut stages = Vec::new();
    let mut voice = None;
    if preset.denoise == DenoiseChoice::Rnnoise {
        let mode = if mic {
            ChannelMode::Mono
        } else {
            ChannelMode::Stereo
        };
        stages.push(Stage {
            label: "RNNoise",
            processor: Box::new(Rnnoise::new(mode)),
        });
    }
    if let Some(gate) = &preset.gate {
        stages.push(Stage {
            label: "gate",
            processor: Box::new(Gate::new(gate, sample_rate).0),
        });
    }
    if mic || preset.voice.is_some() {
        let settings = preset
            .voice
            .as_ref()
            .map(|spec| spec.resolve())
            .unwrap_or_else(VoiceSettings::off);
        // Only fails if the C++ pitch shifter cannot allocate; the chain then has no voice.
        if let Some((changer, control)) = VoiceChanger::new(&settings, sample_rate) {
            stages.push(Stage {
                label: if settings.enabled {
                    "voice"
                } else {
                    "voice (off)"
                },
                processor: Box::new(changer),
            });
            voice = Some(control);
        }
    }
    if let Some(eq) = &preset.eq {
        stages.push(Stage {
            label: "EQ",
            processor: Box::new(ParametricEq::new(eq, sample_rate).0),
        });
    }
    if let Some(compressor) = &preset.compressor {
        stages.push(Stage {
            label: "compressor",
            processor: Box::new(Compressor::new(compressor, sample_rate).0),
        });
    }
    if let Some(ceiling) = preset.limiter_ceiling_db {
        stages.push(Stage {
            label: "limiter",
            processor: Box::new(Limiter::new(ceiling, 50.0, sample_rate)),
        });
    }
    Chain { stages, voice }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_dsp::{CompressorSettings, EqSettings, GateSettings};
    use mixey_voice::{VoiceSpec, VoiceStyle};

    #[test]
    fn empty_preset_builds_nothing_except_the_mic_voice_slot() {
        let game = build_chain(&ChannelPreset::default(), false, 48_000);
        assert!(game.stages.is_empty() && game.voice.is_none());
        let mic = build_chain(&ChannelPreset::default(), true, 48_000);
        assert_eq!(mic.labels(), ["voice (off)"]);
        assert!(mic.voice.is_some());
    }

    #[test]
    fn stages_come_in_fixed_order() {
        let preset = ChannelPreset {
            denoise: DenoiseChoice::Rnnoise,
            gate: Some(GateSettings::default()),
            voice: Some(VoiceSpec {
                style: Some(VoiceStyle::Deep),
                ..VoiceSpec::default()
            }),
            eq: Some(EqSettings::ten_band_flat()),
            compressor: Some(CompressorSettings::default()),
            limiter_ceiling_db: Some(-1.0),
        };
        let chain = build_chain(&preset, true, 48_000);
        assert_eq!(
            chain.labels(),
            ["RNNoise", "gate", "voice", "EQ", "compressor", "limiter"]
        );
    }
}
