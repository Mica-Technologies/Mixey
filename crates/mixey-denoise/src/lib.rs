//! Noise suppression for the mic and for incoming chat.
//!
//! - [`Rnnoise`] wraps `nnnoiseless`, a pure-Rust port of RNNoise: very light, good on steady
//!   noise (fans, hum).
//! - [`DeepFilter`] runs DeepFilterNet3 through `dfn3_rs`: stronger, also on hiss, keyboards and
//!   background voices, at more CPU and 40 ms of delay.
//! - [`NoiseSuppressor`] holds both and switches between off, RNNoise and DeepFilterNet live.

pub mod deepfilter;
pub mod suppressor;

pub use deepfilter::{DEEP_FILTER_LATENCY, DeepFilter, UNLIMITED_DB};
pub use suppressor::{DenoiseControl, DenoiseMode, NoiseSuppressor};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mixey_core::{FRAME_CHANNELS, Processor};
use nnnoiseless::DenoiseState;

/// Sample rate RNNoise is trained for. The engine must run at this rate when it is used.
pub const RNNOISE_SAMPLE_RATE: u32 = 48_000;

/// RNNoise works on blocks of this many frames (10 ms at 48 kHz).
pub const RNNOISE_FRAME: usize = DenoiseState::FRAME_SIZE;

/// RNNoise expects samples on the 16-bit integer scale.
const SCALE: f32 = 32_768.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelMode {
    /// Downmix to mono, denoise once, write the result to both sides. Right for a microphone.
    Mono,
    /// Denoise left and right separately (twice the CPU). Right for stereo chat audio.
    Stereo,
}

/// Switches a running [`Rnnoise`] on and off. Cheap to clone.
#[derive(Clone, Debug)]
pub struct RnnoiseControl {
    enabled: Arc<AtomicBool>,
}

impl RnnoiseControl {
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

/// RNNoise as a channel effect. While on, it adds exactly [`RNNOISE_FRAME`] frames of delay,
/// whatever block size the engine uses; while off it passes audio straight through.
pub struct Rnnoise {
    mode: ChannelMode,
    enabled: Arc<AtomicBool>,
    was_enabled: bool,
    states: Vec<Box<DenoiseState<'static>>>,
    input: Vec<[f32; RNNOISE_FRAME]>,
    output: Vec<[f32; RNNOISE_FRAME]>,
    position: usize,
    voice_probability: f32,
}

impl Rnnoise {
    /// An always-on denoiser.
    pub fn new(mode: ChannelMode) -> Self {
        Self::with_control(mode, true).0
    }

    /// A denoiser that can be switched on and off while it runs.
    pub fn with_control(mode: ChannelMode, enabled: bool) -> (Self, RnnoiseControl) {
        let sides = match mode {
            ChannelMode::Mono => 1,
            ChannelMode::Stereo => 2,
        };
        let enabled = Arc::new(AtomicBool::new(enabled));
        let control = RnnoiseControl {
            enabled: Arc::clone(&enabled),
        };
        let denoiser = Self {
            mode,
            was_enabled: enabled.load(Ordering::Relaxed),
            enabled,
            states: (0..sides).map(|_| DenoiseState::new()).collect(),
            input: vec![[0.0; RNNOISE_FRAME]; sides],
            output: vec![[0.0; RNNOISE_FRAME]; sides],
            position: 0,
            voice_probability: 0.0,
        };
        (denoiser, control)
    }

    /// RNNoise's estimate (0..1) that the last 10 ms held speech. Useful for a voice gate.
    pub fn voice_probability(&self) -> f32 {
        self.voice_probability
    }
}

impl Processor for Rnnoise {
    fn process(&mut self, block: &mut [f32]) {
        let enabled = self.enabled.load(Ordering::Relaxed);
        if !enabled {
            self.was_enabled = false;
            return;
        }
        if !self.was_enabled {
            // Switched back on: start from silence rather than replaying stale audio. (The model
            // state is kept; recreating it would allocate on the audio thread.)
            self.input.iter_mut().for_each(|b| b.fill(0.0));
            self.output.iter_mut().for_each(|b| b.fill(0.0));
            self.position = 0;
            self.was_enabled = true;
        }
        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            let i = self.position;
            match self.mode {
                ChannelMode::Mono => {
                    self.input[0][i] = (frame[0] + frame[1]) * 0.5 * SCALE;
                    let v = self.output[0][i] / SCALE;
                    frame[0] = v;
                    frame[1] = v;
                }
                ChannelMode::Stereo => {
                    self.input[0][i] = frame[0] * SCALE;
                    self.input[1][i] = frame[1] * SCALE;
                    frame[0] = self.output[0][i] / SCALE;
                    frame[1] = self.output[1][i] / SCALE;
                }
            }
            self.position += 1;
            if self.position == RNNOISE_FRAME {
                self.position = 0;
                let mut vad = 0.0_f32;
                for ((state, input), output) in self
                    .states
                    .iter_mut()
                    .zip(&self.input)
                    .zip(&mut self.output)
                {
                    vad = vad.max(state.process_frame(output, input));
                }
                self.voice_probability = vad;
            }
        }
    }

    fn latency_frames(&self) -> usize {
        if self.enabled.load(Ordering::Relaxed) {
            RNNOISE_FRAME
        } else {
            0
        }
    }

    fn reset(&mut self) {
        for state in &mut self.states {
            *state = DenoiseState::new();
        }
        self.input.iter_mut().for_each(|b| b.fill(0.0));
        self.output.iter_mut().for_each(|b| b.fill(0.0));
        self.position = 0;
        self.voice_probability = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic brown (low-frequency, fan-like) noise, uncorrelated between left and right.
    ///
    /// Not white noise: RNNoise scores synthetic white noise as speech (VAD 0.7-0.9) and removes
    /// only about 1 dB of it, while fan-like noise drops by 40-60 dB.
    fn noise(frames: usize, amp: f32) -> Vec<f32> {
        let mut x: u32 = 0x1234_5678;
        let mut state = [0.0f32; FRAME_CHANNELS];
        let mut out = Vec::with_capacity(frames * FRAME_CHANNELS);
        for _ in 0..frames {
            for s in &mut state {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let white = (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp;
                *s = (*s + white * 0.1) * 0.995;
                out.push(*s);
            }
        }
        out
    }

    fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt()
    }

    #[test]
    fn switched_off_passes_audio_through_and_back_on_denoises() {
        let (mut dn, control) = Rnnoise::with_control(ChannelMode::Mono, false);
        assert_eq!(dn.latency_frames(), 0);
        let original = noise(4_800, 0.05);
        let mut block = original.clone();
        dn.process(&mut block);
        assert_eq!(block, original, "off = untouched");

        control.set_enabled(true);
        assert!(control.enabled());
        assert_eq!(dn.latency_frames(), RNNOISE_FRAME);
        let mut signal = noise(48_000 * 2, 0.05);
        for b in signal.chunks_mut(480 * FRAME_CHANNELS) {
            dn.process(b);
        }
        let half = 48_000 * FRAME_CHANNELS;
        assert!(
            rms(&signal[half..]) < rms(&noise(48_000, 0.05)) * 0.1,
            "on = denoised"
        );
    }

    #[test]
    fn output_is_delayed_by_one_rnnoise_frame() {
        let mut dn = Rnnoise::new(ChannelMode::Mono);
        let mut block = vec![0.5; RNNOISE_FRAME * FRAME_CHANNELS];
        dn.process(&mut block);
        // The first frame out is the zero-filled delay line.
        assert!(block.iter().all(|&s| s == 0.0));
        assert_eq!(dn.latency_frames(), RNNOISE_FRAME);
    }

    /// RMS of what the denoiser actually sees: the mono downmix in Mono mode.
    fn fed_rms(signal: &[f32], mode: ChannelMode) -> f32 {
        match mode {
            ChannelMode::Stereo => rms(signal),
            ChannelMode::Mono => {
                let mono: Vec<f32> = signal
                    .as_chunks::<FRAME_CHANNELS>()
                    .0
                    .iter()
                    .map(|f| (f[0] + f[1]) * 0.5)
                    .collect();
                rms(&mono)
            }
        }
    }

    #[test]
    fn suppresses_a_steady_noise_floor() {
        const AMP: f32 = 0.05;
        for mode in [ChannelMode::Mono, ChannelMode::Stereo] {
            let mut dn = Rnnoise::new(mode);
            let original = noise(48_000 * 2, AMP);
            let mut signal = original.clone();
            // Odd block size: the internal FIFO must cope with blocks that do not line up.
            for block in signal.chunks_mut(333 * FRAME_CHANNELS) {
                dn.process(block);
            }
            let half = 48_000 * FRAME_CHANNELS;
            let before = fed_rms(&original[half..], mode);
            let after = rms(&signal[half..]);
            let reduction_db = 20.0 * (after / before).log10();
            println!("{mode:?}: {reduction_db:.1} dB");
            assert!(
                reduction_db < -20.0,
                "{mode:?}: noise only fell by {reduction_db:.1} dB"
            );
        }
    }
}
