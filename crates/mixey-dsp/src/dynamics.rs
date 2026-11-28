//! Noise gate, compressor and limiter. Each reads its settings from a shared control block
//! every audio block, so the UI can change them while audio runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mixey_core::param::AtomicF32;
use mixey_core::{FRAME_CHANNELS, Processor};

use crate::{db_to_gain, gain_to_db};

/// Coefficient of a one-pole filter with time constant `ms`.
fn time_coeff(ms: f32, sample_rate: f32) -> f32 {
    let samples = (ms.max(0.01) * 0.001 * sample_rate).max(1.0);
    (-1.0 / samples).exp()
}

#[inline]
fn frame_peak(frame: &[f32]) -> f32 {
    frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
}

// ---------------------------------------------------------------------------------------------
// Gate

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct GateSettings {
    pub enabled: bool,
    /// Level above which the gate opens.
    pub threshold_db: f32,
    /// The gate closes only once the level is this far below the threshold (stops chatter).
    pub hysteresis_db: f32,
    pub attack_ms: f32,
    /// How long the gate stays open after the level drops.
    pub hold_ms: f32,
    pub release_ms: f32,
    /// Attenuation while closed: -80 is near silence, -10 only ducks the background.
    pub range_db: f32,
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: -45.0,
            hysteresis_db: 6.0,
            attack_ms: 1.0,
            hold_ms: 120.0,
            release_ms: 150.0,
            range_db: -80.0,
        }
    }
}

struct GateShared {
    enabled: AtomicBool,
    threshold_db: AtomicF32,
    hysteresis_db: AtomicF32,
    attack_ms: AtomicF32,
    hold_ms: AtomicF32,
    release_ms: AtomicF32,
    range_db: AtomicF32,
    is_open: AtomicBool,
}

#[derive(Clone)]
pub struct GateControl {
    shared: Arc<GateShared>,
}

impl GateControl {
    pub fn apply(&self, s: &GateSettings) {
        let g = &self.shared;
        g.threshold_db.set(s.threshold_db);
        g.hysteresis_db.set(s.hysteresis_db.max(0.0));
        g.attack_ms.set(s.attack_ms);
        g.hold_ms.set(s.hold_ms.max(0.0));
        g.release_ms.set(s.release_ms);
        g.range_db.set(s.range_db.min(0.0));
        g.enabled.store(s.enabled, Ordering::Relaxed);
    }

    pub fn settings(&self) -> GateSettings {
        let g = &self.shared;
        GateSettings {
            enabled: g.enabled.load(Ordering::Relaxed),
            threshold_db: g.threshold_db.get(),
            hysteresis_db: g.hysteresis_db.get(),
            attack_ms: g.attack_ms.get(),
            hold_ms: g.hold_ms.get(),
            release_ms: g.release_ms.get(),
            range_db: g.range_db.get(),
        }
    }

    /// Whether the gate was open at the end of the last block (for a UI indicator).
    pub fn is_open(&self) -> bool {
        self.shared.is_open.load(Ordering::Relaxed)
    }
}

pub struct Gate {
    shared: Arc<GateShared>,
    sample_rate: f32,
    envelope: f32,
    gain_db: f32,
    open: bool,
    hold_left: usize,
}

impl Gate {
    pub fn new(settings: &GateSettings, sample_rate: u32) -> (Self, GateControl) {
        let shared = Arc::new(GateShared {
            enabled: AtomicBool::new(false),
            threshold_db: AtomicF32::new(0.0),
            hysteresis_db: AtomicF32::new(0.0),
            attack_ms: AtomicF32::new(0.0),
            hold_ms: AtomicF32::new(0.0),
            release_ms: AtomicF32::new(0.0),
            range_db: AtomicF32::new(0.0),
            is_open: AtomicBool::new(false),
        });
        let control = GateControl {
            shared: Arc::clone(&shared),
        };
        control.apply(settings);
        let gate = Self {
            shared,
            sample_rate: sample_rate as f32,
            envelope: 0.0,
            gain_db: settings.range_db.min(0.0),
            open: false,
            hold_left: 0,
        };
        (gate, control)
    }
}

impl Processor for Gate {
    fn process(&mut self, block: &mut [f32]) {
        let g = &self.shared;
        if !g.enabled.load(Ordering::Relaxed) {
            self.gain_db = 0.0;
            self.open = true;
            g.is_open.store(true, Ordering::Relaxed);
            return;
        }
        let open_level = db_to_gain(g.threshold_db.get());
        let close_level = db_to_gain(g.threshold_db.get() - g.hysteresis_db.get());
        let closed_db = g.range_db.get();
        let attack = time_coeff(g.attack_ms.get(), self.sample_rate);
        let release = time_coeff(g.release_ms.get(), self.sample_rate);
        let hold = (g.hold_ms.get() * 0.001 * self.sample_rate) as usize;
        // Peak detector with a 10 ms decay, so the gate follows speech, not each waveform cycle.
        let detector = time_coeff(10.0, self.sample_rate);

        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            let level = frame_peak(frame);
            self.envelope = level.max(self.envelope * detector);
            if self.envelope >= open_level {
                self.open = true;
                self.hold_left = hold;
            } else if self.open && self.envelope < close_level {
                if self.hold_left == 0 {
                    self.open = false;
                } else {
                    self.hold_left -= 1;
                }
            }
            // Smooth in dB: a linear-domain release would hang around -20 dB for far too long.
            let (target_db, coeff) = if self.open {
                (0.0, attack)
            } else {
                (closed_db, release)
            };
            self.gain_db = target_db + (self.gain_db - target_db) * coeff;
            let gain = db_to_gain(self.gain_db);
            for s in frame.iter_mut() {
                *s *= gain;
            }
        }
        g.is_open.store(self.open, Ordering::Relaxed);
    }

    fn reset(&mut self) {
        self.envelope = 0.0;
        self.open = false;
        self.hold_left = 0;
    }
}

// ---------------------------------------------------------------------------------------------
// Compressor

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct CompressorSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    /// 4.0 means 4 dB over the threshold comes out as 1 dB over.
    pub ratio: f32,
    /// Width of the soft knee around the threshold.
    pub knee_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: -18.0,
            ratio: 3.0,
            knee_db: 6.0,
            attack_ms: 5.0,
            release_ms: 80.0,
            makeup_db: 0.0,
        }
    }
}

/// Static gain curve: output level for input level `x_db`, with a quadratic soft knee.
pub fn compressor_curve_db(x_db: f32, threshold_db: f32, ratio: f32, knee_db: f32) -> f32 {
    let ratio = ratio.max(1.0);
    let over = x_db - threshold_db;
    if knee_db > 0.0 && 2.0 * over.abs() <= knee_db {
        let t = over + knee_db / 2.0;
        x_db + (1.0 / ratio - 1.0) * t * t / (2.0 * knee_db)
    } else if over > 0.0 {
        threshold_db + over / ratio
    } else {
        x_db
    }
}

struct CompressorShared {
    enabled: AtomicBool,
    threshold_db: AtomicF32,
    ratio: AtomicF32,
    knee_db: AtomicF32,
    attack_ms: AtomicF32,
    release_ms: AtomicF32,
    makeup_db: AtomicF32,
    /// Deepest gain reduction in the last block, in dB (0 or negative), for the UI meter.
    reduction_db: AtomicF32,
}

#[derive(Clone)]
pub struct CompressorControl {
    shared: Arc<CompressorShared>,
}

impl CompressorControl {
    pub fn apply(&self, s: &CompressorSettings) {
        let c = &self.shared;
        c.threshold_db.set(s.threshold_db);
        c.ratio.set(s.ratio.max(1.0));
        c.knee_db.set(s.knee_db.max(0.0));
        c.attack_ms.set(s.attack_ms);
        c.release_ms.set(s.release_ms);
        c.makeup_db.set(s.makeup_db);
        c.enabled.store(s.enabled, Ordering::Relaxed);
    }

    pub fn settings(&self) -> CompressorSettings {
        let c = &self.shared;
        CompressorSettings {
            enabled: c.enabled.load(Ordering::Relaxed),
            threshold_db: c.threshold_db.get(),
            ratio: c.ratio.get(),
            knee_db: c.knee_db.get(),
            attack_ms: c.attack_ms.get(),
            release_ms: c.release_ms.get(),
            makeup_db: c.makeup_db.get(),
        }
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.shared.reduction_db.get()
    }
}

pub struct Compressor {
    shared: Arc<CompressorShared>,
    sample_rate: f32,
    /// Smoothed gain change in dB (0 or negative).
    envelope_db: f32,
    /// Peak-held input level (linear).
    level: f32,
}

impl Compressor {
    pub fn new(settings: &CompressorSettings, sample_rate: u32) -> (Self, CompressorControl) {
        let shared = Arc::new(CompressorShared {
            enabled: AtomicBool::new(false),
            threshold_db: AtomicF32::new(0.0),
            ratio: AtomicF32::new(1.0),
            knee_db: AtomicF32::new(0.0),
            attack_ms: AtomicF32::new(0.0),
            release_ms: AtomicF32::new(0.0),
            makeup_db: AtomicF32::new(0.0),
            reduction_db: AtomicF32::new(0.0),
        });
        let control = CompressorControl {
            shared: Arc::clone(&shared),
        };
        control.apply(settings);
        (
            Self {
                shared,
                sample_rate: sample_rate as f32,
                envelope_db: 0.0,
                level: 0.0,
            },
            control,
        )
    }
}

impl Processor for Compressor {
    fn process(&mut self, block: &mut [f32]) {
        let c = &self.shared;
        if !c.enabled.load(Ordering::Relaxed) {
            self.envelope_db = 0.0;
            c.reduction_db.set(0.0);
            return;
        }
        let threshold = c.threshold_db.get();
        let ratio = c.ratio.get();
        let knee = c.knee_db.get();
        let attack = time_coeff(c.attack_ms.get(), self.sample_rate);
        let release = time_coeff(c.release_ms.get(), self.sample_rate);
        let makeup = c.makeup_db.get();
        let mut deepest = 0.0f32;

        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            // Hold waveform peaks for the release time so the compressor reacts to the level,
            // not to each sample of a waveform passing through zero.
            self.level = frame_peak(frame).max(self.level * release);
            let x_db = gain_to_db(self.level);
            let wanted = compressor_curve_db(x_db, threshold, ratio, knee) - x_db;
            // Falling further (more reduction) uses attack; recovering uses release.
            let coeff = if wanted < self.envelope_db {
                attack
            } else {
                release
            };
            self.envelope_db = wanted + (self.envelope_db - wanted) * coeff;
            deepest = deepest.min(self.envelope_db);
            let gain = db_to_gain(self.envelope_db + makeup);
            for s in frame.iter_mut() {
                *s *= gain;
            }
        }
        c.reduction_db.set(deepest);
    }

    fn reset(&mut self) {
        self.envelope_db = 0.0;
        self.level = 0.0;
    }
}

// ---------------------------------------------------------------------------------------------
// Limiter

/// Keeps peaks under a ceiling with instant attack and smooth release. It has no look-ahead
/// (no added delay), so very fast transients are shaped rather than perfectly transparent.
pub struct Limiter {
    ceiling: f32,
    release: f32,
    gain: f32,
}

impl Limiter {
    pub fn new(ceiling_db: f32, release_ms: f32, sample_rate: u32) -> Self {
        Self {
            ceiling: db_to_gain(ceiling_db.min(0.0)),
            release: time_coeff(release_ms, sample_rate as f32),
            gain: 1.0,
        }
    }
}

impl Processor for Limiter {
    fn process(&mut self, block: &mut [f32]) {
        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            let peak = frame_peak(frame);
            let needed = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };
            // Recover toward unity, but never above what this frame allows.
            self.gain = (1.0 + (self.gain - 1.0) * self.release).min(needed);
            for s in frame.iter_mut() {
                *s *= self.gain;
            }
        }
    }

    fn reset(&mut self) {
        self.gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn tone(amp: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| {
                let x = (2.0 * std::f32::consts::PI * 440.0 * n as f32 / SR as f32).sin() * amp;
                [x, x]
            })
            .collect()
    }

    fn run(p: &mut dyn Processor, signal: &mut [f32]) {
        for block in signal.chunks_mut(480 * FRAME_CHANNELS) {
            p.process(block);
        }
    }

    fn peak_db(buf: &[f32]) -> f32 {
        gain_to_db(buf.iter().fold(0.0f32, |m, &s| m.max(s.abs())))
    }

    #[test]
    fn gate_passes_speech_level_and_silences_the_floor() {
        let (mut gate, control) = Gate::new(&GateSettings::default(), SR);
        let mut loud = tone(db_to_gain(-20.0), 48_000);
        run(&mut gate, &mut loud);
        assert!((peak_db(&loud[48_000..]) + 20.0).abs() < 0.2);
        assert!(control.is_open());

        let mut quiet = tone(db_to_gain(-60.0), 48_000);
        run(&mut gate, &mut quiet);
        assert!(peak_db(&quiet[48_000..]) < -120.0);
        assert!(!control.is_open());
    }

    #[test]
    fn gate_hysteresis_keeps_it_open_just_below_threshold() {
        let (mut gate, _) = Gate::new(&GateSettings::default(), SR);
        let mut opener = tone(db_to_gain(-40.0), 4_800);
        run(&mut gate, &mut opener);
        // -48 dB is under the -45 dB threshold but above the -51 dB close point.
        let mut sag = tone(db_to_gain(-48.0), 48_000);
        run(&mut gate, &mut sag);
        assert!((peak_db(&sag[48_000..]) + 48.0).abs() < 0.2);
    }

    #[test]
    fn gate_range_only_ducks() {
        let settings = GateSettings {
            range_db: -12.0,
            ..GateSettings::default()
        };
        let (mut gate, _) = Gate::new(&settings, SR);
        let mut quiet = tone(db_to_gain(-60.0), 48_000);
        run(&mut gate, &mut quiet);
        assert!((peak_db(&quiet[48_000..]) + 72.0).abs() < 0.3);
    }

    #[test]
    fn compressor_curve_matches_the_ratio() {
        assert_eq!(compressor_curve_db(-30.0, -18.0, 3.0, 6.0), -30.0);
        assert!((compressor_curve_db(-6.0, -18.0, 3.0, 6.0) + 14.0).abs() < 1e-4);
        // In the knee the curve sits between the straight lines and is continuous at its edges.
        let lo = compressor_curve_db(-21.0, -18.0, 3.0, 6.0);
        let hi = compressor_curve_db(-15.0, -18.0, 3.0, 6.0);
        assert!((lo + 21.0).abs() < 1e-4);
        assert!((hi - (-18.0 + 3.0 / 3.0)).abs() < 1e-4);
    }

    #[test]
    fn compressor_reduces_loud_signals_and_reports_it() {
        let settings = CompressorSettings {
            knee_db: 0.0,
            ..CompressorSettings::default()
        };
        let (mut comp, control) = Compressor::new(&settings, SR);
        let mut loud = tone(db_to_gain(-6.0), 48_000);
        run(&mut comp, &mut loud);
        // -6 dB in, threshold -18, ratio 3: -14 dB out.
        assert!((peak_db(&loud[48_000..]) + 14.0).abs() < 0.5);
        assert!((control.gain_reduction_db() + 8.0).abs() < 0.5);
    }

    #[test]
    fn disabled_processors_are_transparent() {
        let mut signal = tone(0.5, 4_800);
        let original = signal.clone();
        let (mut gate, gc) = Gate::new(&GateSettings::default(), SR);
        let (mut comp, cc) = Compressor::new(&CompressorSettings::default(), SR);
        gc.apply(&GateSettings {
            enabled: false,
            ..GateSettings::default()
        });
        cc.apply(&CompressorSettings {
            enabled: false,
            ..CompressorSettings::default()
        });
        run(&mut gate, &mut signal);
        run(&mut comp, &mut signal);
        assert_eq!(signal, original);
    }

    #[test]
    fn limiter_holds_the_ceiling() {
        let mut limiter = Limiter::new(-1.0, 50.0, SR);
        let mut hot = tone(db_to_gain(6.0), 48_000);
        run(&mut limiter, &mut hot);
        assert!(peak_db(&hot) <= -1.0 + 1e-4);
        let mut quiet = tone(db_to_gain(-20.0), 48_000);
        run(&mut limiter, &mut quiet);
        assert!((peak_db(&quiet[48_000..]) + 20.0).abs() < 0.01);
    }
}
