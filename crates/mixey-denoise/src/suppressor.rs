//! One noise-suppression slot per channel that can switch engines while running.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use mixey_core::Processor;
use mixey_core::param::AtomicF32;

use crate::deepfilter::{DEEP_FILTER_LATENCY, DeepFilter, UNLIMITED_DB};
use crate::{ChannelMode, RNNOISE_FRAME, Rnnoise, RnnoiseControl};

/// Which engine cleans the audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DenoiseMode {
    #[default]
    Off,
    /// RNNoise: very light, good on fans and hum (10 ms).
    Rnnoise,
    /// DeepFilterNet3: stronger, also handles hiss, keyboards and background voices (40 ms).
    DeepFilter,
}

impl DenoiseMode {
    fn to_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Rnnoise => 1,
            Self::DeepFilter => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Rnnoise,
            2 => Self::DeepFilter,
            _ => Self::Off,
        }
    }
}

struct Shared {
    mode: AtomicU8,
    strength_db: AtomicF32,
}

/// Live control of a [`NoiseSuppressor`]. Cheap to clone.
#[derive(Clone)]
pub struct DenoiseControl {
    shared: Arc<Shared>,
}

impl DenoiseControl {
    pub fn set_mode(&self, mode: DenoiseMode) {
        self.shared.mode.store(mode.to_u8(), Ordering::Relaxed);
    }

    pub fn mode(&self) -> DenoiseMode {
        DenoiseMode::from_u8(self.shared.mode.load(Ordering::Relaxed))
    }

    /// Whether any engine is on.
    pub fn enabled(&self) -> bool {
        self.mode() != DenoiseMode::Off
    }

    /// DeepFilterNet strength in dB (how far noise may be pushed down; 100 = no limit).
    pub fn set_strength_db(&self, db: f32) {
        let db = if db.is_finite() {
            db.clamp(0.0, UNLIMITED_DB)
        } else {
            UNLIMITED_DB
        };
        self.shared.strength_db.set(db);
    }

    pub fn strength_db(&self) -> f32 {
        self.shared.strength_db.get()
    }
}

/// A channel's noise suppression: off, RNNoise or DeepFilterNet, switchable while running.
/// Both engines are built up front (construction allocates), so switching never allocates.
pub struct NoiseSuppressor {
    shared: Arc<Shared>,
    rnnoise: Rnnoise,
    rnnoise_switch: RnnoiseControl,
    deep: DeepFilter,
    active: DenoiseMode,
}

impl NoiseSuppressor {
    pub fn new(
        channels: ChannelMode,
        mode: DenoiseMode,
        strength_db: f32,
    ) -> (Self, DenoiseControl) {
        let shared = Arc::new(Shared {
            mode: AtomicU8::new(mode.to_u8()),
            strength_db: AtomicF32::new(strength_db),
        });
        let control = DenoiseControl {
            shared: Arc::clone(&shared),
        };
        control.set_strength_db(strength_db);
        let (rnnoise, rnnoise_switch) =
            Rnnoise::with_control(channels, mode == DenoiseMode::Rnnoise);
        let suppressor = Self {
            rnnoise,
            rnnoise_switch,
            deep: DeepFilter::new(channels, control.strength_db()),
            active: mode,
            shared,
        };
        (suppressor, control)
    }
}

impl Processor for NoiseSuppressor {
    fn process(&mut self, block: &mut [f32]) {
        let mode = DenoiseMode::from_u8(self.shared.mode.load(Ordering::Relaxed));
        if mode != self.active {
            // RNNoise restarts itself when switched back on; DeepFilterNet is reset here.
            self.rnnoise_switch
                .set_enabled(mode == DenoiseMode::Rnnoise);
            if mode == DenoiseMode::DeepFilter {
                self.deep.restart();
            }
            self.active = mode;
        }
        match mode {
            DenoiseMode::Off => {}
            DenoiseMode::Rnnoise => self.rnnoise.process(block),
            DenoiseMode::DeepFilter => {
                self.deep.set_strength_db(self.shared.strength_db.get());
                self.deep.process(block);
            }
        }
    }

    fn latency_frames(&self) -> usize {
        match DenoiseMode::from_u8(self.shared.mode.load(Ordering::Relaxed)) {
            DenoiseMode::Off => 0,
            DenoiseMode::Rnnoise => RNNOISE_FRAME,
            DenoiseMode::DeepFilter => DEEP_FILTER_LATENCY,
        }
    }

    fn reset(&mut self) {
        self.deep.restart();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_core::FRAME_CHANNELS;

    /// Deterministic white noise in -amp..amp, the same on both sides.
    fn white(frames: usize, amp: f32) -> Vec<f32> {
        let mut x: u32 = 0x1234_5678;
        (0..frames)
            .flat_map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let v = (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp;
                [v, v]
            })
            .collect()
    }

    fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
    }

    fn run(p: &mut dyn Processor, signal: &mut [f32]) {
        for block in signal.chunks_mut(480 * FRAME_CHANNELS) {
            p.process(block);
        }
    }

    #[test]
    fn deep_filter_removes_hiss_that_rnnoise_keeps() {
        let level_after = |mode: DenoiseMode| {
            let (mut s, _) = NoiseSuppressor::new(ChannelMode::Mono, mode, UNLIMITED_DB);
            let mut signal = white(48_000 * 2, 0.05);
            run(&mut s, &mut signal);
            let tail = &signal[48_000 * FRAME_CHANNELS..];
            20.0 * (rms(tail) / rms(&white(48_000, 0.05))).log10()
        };
        let rnnoise = level_after(DenoiseMode::Rnnoise);
        let deep = level_after(DenoiseMode::DeepFilter);
        println!("white noise: RNNoise {rnnoise:.1} dB, DeepFilterNet {deep:.1} dB");
        assert!(deep < -10.0, "DeepFilterNet only reached {deep:.1} dB");
        assert!(deep < rnnoise - 6.0);
    }

    #[test]
    fn modes_switch_live_with_their_own_delay() {
        let (mut s, control) =
            NoiseSuppressor::new(ChannelMode::Stereo, DenoiseMode::Off, UNLIMITED_DB);
        assert!(!control.enabled());
        let original = white(4_800, 0.1);
        let mut block = original.clone();
        run(&mut s, &mut block);
        assert_eq!(block, original, "off = untouched");
        assert_eq!(s.latency_frames(), 0);

        control.set_mode(DenoiseMode::Rnnoise);
        assert_eq!(s.latency_frames(), RNNOISE_FRAME);
        control.set_mode(DenoiseMode::DeepFilter);
        assert_eq!(s.latency_frames(), DEEP_FILTER_LATENCY);
        run(&mut s, &mut white(4_800, 0.1));
        assert_eq!(control.mode(), DenoiseMode::DeepFilter);
    }

    #[test]
    fn zero_strength_keeps_the_sound() {
        let (mut s, control) =
            NoiseSuppressor::new(ChannelMode::Mono, DenoiseMode::DeepFilter, 0.0);
        assert_eq!(control.strength_db(), 0.0);
        let mut signal = white(48_000, 0.05);
        run(&mut s, &mut signal);
        let tail = &signal[24_000 * FRAME_CHANNELS..];
        let level = 20.0 * (rms(tail) / rms(&white(24_000, 0.05))).log10();
        assert!(
            level.abs() < 1.0,
            "0 dB strength changed the level by {level:.1} dB"
        );
        control.set_strength_db(f32::NAN);
        assert_eq!(control.strength_db(), UNLIMITED_DB);
    }

    /// CPU per channel, for the README. Run with
    /// `cargo test --release -p mixey-denoise -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure_cpu() {
        for mode in [DenoiseMode::Rnnoise, DenoiseMode::DeepFilter] {
            let (mut s, _) = NoiseSuppressor::new(ChannelMode::Mono, mode, UNLIMITED_DB);
            let mut signal = white(48_000 * 10, 0.05);
            let start = std::time::Instant::now();
            run(&mut s, &mut signal);
            println!(
                "{mode:?}: {:.2}% of one core",
                start.elapsed().as_secs_f64() / 10.0 * 100.0
            );
        }
        // Worst case: every DeepFilterNet stage forced on (as with continuous speech).
        let mut d = dfn3_rs::Denoiser::new();
        d.set_thresholds(-100.0, 100.0, 100.0);
        let mono: Vec<f32> = white(dfn3_rs::FRAME_SIZE, 0.05)
            .iter()
            .step_by(FRAME_CHANNELS)
            .copied()
            .collect();
        let frame: [f32; dfn3_rs::FRAME_SIZE] = mono.try_into().unwrap();
        let mut out = [0.0f32; dfn3_rs::FRAME_SIZE];
        let start = std::time::Instant::now();
        // 1000 frames of 10 ms = 10 s of audio.
        for _ in 0..1_000 {
            d.process(&frame, &mut out);
        }
        println!(
            "DeepFilter, all stages: {:.2}% of one core",
            start.elapsed().as_secs_f64() / 10.0 * 100.0
        );
    }
}
