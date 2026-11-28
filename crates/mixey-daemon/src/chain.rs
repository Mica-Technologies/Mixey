//! Builds a channel's effect chain from preset settings.

use mixey_core::Processor;
use mixey_denoise::{ChannelMode, Rnnoise};
use mixey_dsp::{Compressor, Gate, Limiter, ParametricEq};
use mixey_presets::{ChannelPreset, DenoiseChoice};

/// A built effect with a short label for display.
pub struct Stage {
    pub label: &'static str,
    pub processor: Box<dyn Processor>,
}

/// Effects in their fixed order: denoise, gate, EQ, compressor, limiter. `mono` picks the mic
/// (downmixed) denoise mode.
pub fn build_chain(preset: &ChannelPreset, mono: bool, sample_rate: u32) -> Vec<Stage> {
    let mut stages = Vec::new();
    if preset.denoise == DenoiseChoice::Rnnoise {
        let mode = if mono {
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
    stages
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_dsp::{CompressorSettings, EqSettings, GateSettings};

    #[test]
    fn empty_preset_builds_nothing() {
        assert!(build_chain(&ChannelPreset::default(), true, 48_000).is_empty());
    }

    #[test]
    fn stages_come_in_fixed_order() {
        let preset = ChannelPreset {
            denoise: DenoiseChoice::Rnnoise,
            gate: Some(GateSettings::default()),
            eq: Some(EqSettings::ten_band_flat()),
            compressor: Some(CompressorSettings::default()),
            limiter_ceiling_db: Some(-1.0),
        };
        let labels: Vec<_> = build_chain(&preset, true, 48_000)
            .iter()
            .map(|s| s.label)
            .collect();
        assert_eq!(labels, ["RNNoise", "gate", "EQ", "compressor", "limiter"]);
    }
}
