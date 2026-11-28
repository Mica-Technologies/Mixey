//! Builds a channel's effect chain from preset settings, keeping a live control for each effect.

use mixey_core::Processor;
use mixey_denoise::{ChannelMode, DenoiseControl, DenoiseMode, NoiseSuppressor, UNLIMITED_DB};
use mixey_dsp::{
    Compressor, CompressorControl, CompressorSettings, EqControl, Gate, GateControl, GateSettings,
    Limiter, ParametricEq,
};
use mixey_presets::{ChannelPreset, DenoiseChoice};
use mixey_spatial::SpatialControl;
use mixey_voice::{VoiceChanger, VoiceControl, VoiceSettings};

/// A built effect, ready to be pushed into the engine.
pub struct Stage {
    pub processor: Box<dyn Processor>,
}

/// Live handles to a channel's effects. Cheap to clone.
#[derive(Clone)]
pub struct ChannelControls {
    /// Noise suppression (every channel has it; off unless enabled).
    pub denoise: DenoiseControl,
    /// Every channel has an EQ (an empty one passes audio untouched).
    pub eq: EqControl,
    /// Present on the mic, and on any channel whose preset has one.
    pub gate: Option<GateControl>,
    pub voice: Option<VoiceControl>,
    pub compressor: Option<CompressorControl>,
    pub limiter: bool,
    /// Headphone surround, on every channel but the mic. It runs on the capture thread before
    /// the chain, so the session sets it, not `build_chain`.
    pub spatial: Option<SpatialControl>,
}

impl ChannelControls {
    /// Names of the effects that currently change the sound, in chain order.
    pub fn active_effects(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.spatial.as_ref().is_some_and(|s| s.enabled()) {
            out.push("surround".to_owned());
        }
        match self.denoise.mode() {
            DenoiseMode::Off => {}
            DenoiseMode::Rnnoise => out.push("RNNoise".to_owned()),
            DenoiseMode::DeepFilter => out.push("DeepFilterNet".to_owned()),
        }
        if self.gate.as_ref().is_some_and(|g| g.settings().enabled) {
            out.push("gate".to_owned());
        }
        if self.voice.as_ref().is_some_and(|v| v.settings().enabled) {
            out.push("voice".to_owned());
        }
        let eq = self.eq.settings();
        if !eq.bands.is_empty() || eq.preamp_db != 0.0 {
            out.push("EQ".to_owned());
        }
        if self
            .compressor
            .as_ref()
            .is_some_and(|c| c.settings().enabled)
        {
            out.push("compressor".to_owned());
        }
        if self.limiter {
            out.push("limiter".to_owned());
        }
        out
    }
}

pub struct Chain {
    pub stages: Vec<Stage>,
    pub controls: ChannelControls,
}

impl Chain {
    /// Active effect names, for display.
    pub fn labels(&self) -> Vec<String> {
        self.controls.active_effects()
    }
}

/// The engine for a preset's denoise choice.
pub fn denoise_mode(choice: Option<DenoiseChoice>) -> DenoiseMode {
    match choice {
        Some(DenoiseChoice::Rnnoise) => DenoiseMode::Rnnoise,
        Some(DenoiseChoice::DeepFilterNet) => DenoiseMode::DeepFilter,
        Some(DenoiseChoice::Off) | None => DenoiseMode::Off,
    }
}

/// Effects in their fixed order: denoise, gate, voice, EQ, compressor, limiter.
///
/// `mic` picks the mono denoise mode and always adds a gate, voice changer and compressor
/// (switched off unless the preset turns them on) so they can be set up live.
pub fn build_chain(preset: &ChannelPreset, mic: bool, sample_rate: u32) -> Chain {
    let mut stages = Vec::new();
    let mode = if mic {
        ChannelMode::Mono
    } else {
        ChannelMode::Stereo
    };
    let (suppressor, denoise) = NoiseSuppressor::new(
        mode,
        denoise_mode(preset.denoise),
        preset.denoise_strength_db.unwrap_or(UNLIMITED_DB),
    );
    stages.push(Stage {
        processor: Box::new(suppressor),
    });
    let gate = match (&preset.gate, mic) {
        (Some(settings), _) => Some(*settings),
        (None, true) => Some(GateSettings {
            enabled: false,
            ..GateSettings::default()
        }),
        (None, false) => None,
    }
    .map(|settings| {
        let (gate, control) = Gate::new(&settings, sample_rate);
        stages.push(Stage {
            processor: Box::new(gate),
        });
        control
    });

    let mut voice = None;
    if mic || preset.voice.is_some() {
        let settings = preset
            .voice
            .as_ref()
            .map(|spec| spec.resolve())
            .unwrap_or_else(VoiceSettings::off);
        // Only fails if the C++ pitch shifter cannot allocate; the chain then has no voice.
        if let Some((changer, control)) = VoiceChanger::new(&settings, sample_rate) {
            stages.push(Stage {
                processor: Box::new(changer),
            });
            voice = Some(control);
        }
    }

    let (eq, eq_control) = ParametricEq::new(&preset.eq.clone().unwrap_or_default(), sample_rate);
    stages.push(Stage {
        processor: Box::new(eq),
    });

    let compressor = match (&preset.compressor, mic) {
        (Some(settings), _) => Some(*settings),
        (None, true) => Some(CompressorSettings {
            enabled: false,
            ..CompressorSettings::default()
        }),
        (None, false) => None,
    }
    .map(|settings| {
        let (compressor, control) = Compressor::new(&settings, sample_rate);
        stages.push(Stage {
            processor: Box::new(compressor),
        });
        control
    });

    let limiter = preset.limiter_ceiling_db.is_some();
    if let Some(ceiling) = preset.limiter_ceiling_db {
        stages.push(Stage {
            processor: Box::new(Limiter::new(ceiling, 50.0, sample_rate)),
        });
    }

    Chain {
        stages,
        controls: ChannelControls {
            denoise,
            eq: eq_control,
            gate,
            voice,
            compressor,
            limiter,
            spatial: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_dsp::{EqBand, EqSettings, FilterKind};
    use mixey_voice::{VoiceSpec, VoiceStyle};

    #[test]
    fn every_channel_can_be_edited_live() {
        let game = build_chain(&ChannelPreset::default(), false, 48_000);
        assert!(game.labels().is_empty(), "nothing active yet");
        game.controls.denoise.set_mode(DenoiseMode::Rnnoise);
        assert_eq!(game.labels(), ["RNNoise"]);
        game.controls.denoise.set_mode(DenoiseMode::DeepFilter);
        assert_eq!(game.labels(), ["DeepFilterNet"]);
        game.controls.denoise.set_mode(DenoiseMode::Off);
        assert!(game.controls.gate.is_none() && game.controls.voice.is_none());
        game.controls
            .eq
            .set_band(0, &EqBand::new(FilterKind::Peaking, 1_000.0, 1.0, 3.0));
        assert_eq!(game.labels(), ["EQ"]);

        let mic = build_chain(&ChannelPreset::default(), true, 48_000);
        assert!(mic.labels().is_empty());
        let gate = mic.controls.gate.as_ref().unwrap();
        gate.apply(&GateSettings::default());
        mic.controls
            .voice
            .as_ref()
            .unwrap()
            .apply(&VoiceStyle::Robot.settings());
        assert_eq!(mic.labels(), ["gate", "voice"]);
    }

    #[test]
    fn preset_effects_are_active_in_fixed_order() {
        let preset = ChannelPreset {
            denoise: Some(mixey_presets::DenoiseChoice::Rnnoise),
            denoise_strength_db: None,
            gate: Some(GateSettings::default()),
            voice: Some(VoiceSpec {
                style: Some(VoiceStyle::Deep),
                ..VoiceSpec::default()
            }),
            eq: Some(EqSettings::ten_band_flat()),
            compressor: Some(CompressorSettings::default()),
            limiter_ceiling_db: Some(-1.0),
            spatial: None,
        };
        let chain = build_chain(&preset, true, 48_000);
        assert_eq!(
            chain.labels(),
            ["RNNoise", "gate", "voice", "EQ", "compressor", "limiter"]
        );
        assert_eq!(chain.stages.len(), 6);
        chain.controls.denoise.set_mode(DenoiseMode::Off);
        assert_eq!(
            chain.labels()[0],
            "gate",
            "denoise can be switched off live"
        );
    }
}
