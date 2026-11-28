//! Parametric EQ: up to [`MAX_BANDS`] biquads plus a preamp, adjustable while audio runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use mixey_core::param::{AtomicF32, Smoothed};
use mixey_core::{FRAME_CHANNELS, Processor};

use crate::biquad::{BiquadCoeffs, BiquadState, FilterKind};
use crate::db_to_gain;

/// Sonar has 10 bands; Equalizer APO / AutoEQ files can carry a few more.
pub const MAX_BANDS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EqBand {
    #[cfg_attr(feature = "serde", serde(default = "enabled_default"))]
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq_hz: f32,
    #[cfg_attr(feature = "serde", serde(default = "q_default"))]
    pub q: f32,
    #[cfg_attr(feature = "serde", serde(default))]
    pub gain_db: f32,
}

#[cfg(feature = "serde")]
fn enabled_default() -> bool {
    true
}

#[cfg(feature = "serde")]
fn q_default() -> f32 {
    std::f32::consts::FRAC_1_SQRT_2
}

impl EqBand {
    pub fn new(kind: FilterKind, freq_hz: f32, q: f32, gain_db: f32) -> Self {
        Self {
            enabled: true,
            kind,
            freq_hz,
            q,
            gain_db,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EqSettings {
    #[cfg_attr(feature = "serde", serde(default))]
    pub preamp_db: f32,
    #[cfg_attr(feature = "serde", serde(default))]
    pub bands: Vec<EqBand>,
}

impl EqSettings {
    /// Sonar's default 10-band layout: flat peaking bands at octave centres from 31 Hz to 16 kHz.
    pub fn ten_band_flat() -> Self {
        let centres = [
            31.0, 62.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
        ];
        Self {
            preamp_db: 0.0,
            bands: centres
                .iter()
                .map(|&f| EqBand::new(FilterKind::Peaking, f, 1.41, 0.0))
                .collect(),
        }
    }

    /// Combined response of all enabled bands plus the preamp at `freq_hz`, in dB.
    pub fn response_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        self.preamp_db
            + self
                .bands
                .iter()
                .filter(|b| b.enabled)
                .map(|b| {
                    BiquadCoeffs::design(b.kind, b.freq_hz, b.q, b.gain_db, sample_rate)
                        .magnitude_db(freq_hz, sample_rate)
                })
                .sum::<f32>()
    }
}

fn kind_to_u8(kind: FilterKind) -> u8 {
    match kind {
        FilterKind::Peaking => 0,
        FilterKind::LowShelf => 1,
        FilterKind::HighShelf => 2,
        FilterKind::LowPass => 3,
        FilterKind::HighPass => 4,
        FilterKind::Notch => 5,
        FilterKind::BandPass => 6,
    }
}

fn kind_from_u8(value: u8) -> FilterKind {
    match value {
        1 => FilterKind::LowShelf,
        2 => FilterKind::HighShelf,
        3 => FilterKind::LowPass,
        4 => FilterKind::HighPass,
        5 => FilterKind::Notch,
        6 => FilterKind::BandPass,
        _ => FilterKind::Peaking,
    }
}

#[derive(Default)]
struct BandShared {
    enabled: AtomicBool,
    kind: AtomicU8,
    freq_hz: AtomicF32,
    q: AtomicF32,
    gain_db: AtomicF32,
}

struct EqShared {
    preamp_db: AtomicF32,
    bands: [BandShared; MAX_BANDS],
    /// Bumped after every change; the audio thread redesigns its filters when it moves.
    version: AtomicU64,
}

/// Thread-safe handle for changing an EQ while it runs. Cheap to clone.
#[derive(Clone)]
pub struct EqControl {
    shared: Arc<EqShared>,
}

impl EqControl {
    /// Replaces all bands. Bands past [`MAX_BANDS`] are ignored; returns how many were applied.
    pub fn apply(&self, settings: &EqSettings) -> usize {
        let s = &self.shared;
        s.preamp_db.set(settings.preamp_db);
        let applied = settings.bands.len().min(MAX_BANDS);
        for (i, slot) in s.bands.iter().enumerate() {
            match settings.bands.get(i) {
                Some(band) => store_band(slot, band),
                None => slot.enabled.store(false, Ordering::Relaxed),
            }
        }
        s.version.fetch_add(1, Ordering::Release);
        applied
    }

    /// Changes one band. Returns false when `index` is out of range.
    pub fn set_band(&self, index: usize, band: &EqBand) -> bool {
        let Some(slot) = self.shared.bands.get(index) else {
            return false;
        };
        store_band(slot, band);
        self.shared.version.fetch_add(1, Ordering::Release);
        true
    }

    pub fn set_preamp_db(&self, db: f32) {
        self.shared.preamp_db.set(db);
        self.shared.version.fetch_add(1, Ordering::Release);
    }

    /// The current settings (all band slots that are enabled).
    pub fn settings(&self) -> EqSettings {
        EqSettings {
            preamp_db: self.shared.preamp_db.get(),
            bands: self
                .shared
                .bands
                .iter()
                .filter(|b| b.enabled.load(Ordering::Relaxed))
                .map(load_band)
                .collect(),
        }
    }
}

fn store_band(slot: &BandShared, band: &EqBand) {
    slot.kind.store(kind_to_u8(band.kind), Ordering::Relaxed);
    slot.freq_hz.set(band.freq_hz);
    slot.q.set(band.q);
    slot.gain_db.set(band.gain_db);
    slot.enabled.store(band.enabled, Ordering::Relaxed);
}

fn load_band(slot: &BandShared) -> EqBand {
    EqBand {
        enabled: slot.enabled.load(Ordering::Relaxed),
        kind: kind_from_u8(slot.kind.load(Ordering::Relaxed)),
        freq_hz: slot.freq_hz.get(),
        q: slot.q.get(),
        gain_db: slot.gain_db.get(),
    }
}

/// The audio-thread half of the EQ.
pub struct ParametricEq {
    shared: Arc<EqShared>,
    sample_rate: f32,
    seen_version: u64,
    active: usize,
    coeffs: [BiquadCoeffs; MAX_BANDS],
    states: [[BiquadState; FRAME_CHANNELS]; MAX_BANDS],
    preamp: Smoothed,
    preamp_target: f32,
}

impl ParametricEq {
    pub fn new(settings: &EqSettings, sample_rate: u32) -> (Self, EqControl) {
        let shared = Arc::new(EqShared {
            preamp_db: AtomicF32::new(0.0),
            bands: Default::default(),
            version: AtomicU64::new(0),
        });
        let control = EqControl {
            shared: Arc::clone(&shared),
        };
        control.apply(settings);
        let preamp_target = db_to_gain(settings.preamp_db);
        let mut eq = Self {
            shared,
            sample_rate: sample_rate as f32,
            seen_version: u64::MAX,
            active: 0,
            coeffs: [BiquadCoeffs::IDENTITY; MAX_BANDS],
            states: [[BiquadState::default(); FRAME_CHANNELS]; MAX_BANDS],
            preamp: Smoothed::new(preamp_target, 10.0, sample_rate as f32),
            preamp_target,
        };
        eq.refresh();
        (eq, control)
    }

    /// Redesigns the filters if the control side changed anything. No allocation.
    fn refresh(&mut self) {
        let version = self.shared.version.load(Ordering::Acquire);
        if version == self.seen_version {
            return;
        }
        self.seen_version = version;
        self.preamp_target = db_to_gain(self.shared.preamp_db.get());
        let mut active = 0;
        for slot in &self.shared.bands {
            if !slot.enabled.load(Ordering::Relaxed) {
                continue;
            }
            let band = load_band(slot);
            let coeffs = BiquadCoeffs::design(
                band.kind,
                band.freq_hz,
                band.q,
                band.gain_db,
                self.sample_rate,
            );
            // Keep each band's memory when only its settings changed, so a slider move does
            // not click.
            self.coeffs[active] = coeffs;
            active += 1;
        }
        for state in &mut self.states[active..self.active.max(active)] {
            *state = [BiquadState::default(); FRAME_CHANNELS];
        }
        self.active = active;
    }
}

impl Processor for ParametricEq {
    fn process(&mut self, block: &mut [f32]) {
        self.refresh();
        let target = self.preamp_target;
        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            let pre = self.preamp.next(target);
            for (ch, sample) in frame.iter_mut().enumerate() {
                let mut x = *sample * pre;
                for band in 0..self.active {
                    x = self.states[band][ch].process(&self.coeffs[band], x);
                }
                *sample = x;
            }
        }
    }

    fn reset(&mut self) {
        for bands in &mut self.states {
            bands.iter_mut().for_each(BiquadState::reset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine_gain_db(eq: &mut ParametricEq, freq: f32) -> f32 {
        let mut block = vec![0.0f32; 480 * FRAME_CHANNELS];
        let mut peak = 0.0f32;
        let mut n = 0usize;
        for blk in 0..100 {
            for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
                let x = (2.0 * std::f32::consts::PI * freq * n as f32 / SR as f32).sin() * 0.25;
                frame.fill(x);
                n += 1;
            }
            eq.process(&mut block);
            if blk >= 50 {
                peak = block.iter().fold(peak, |m, &s| m.max(s.abs()));
            }
        }
        20.0 * (peak / 0.25).log10()
    }

    #[test]
    fn flat_ten_band_is_transparent() {
        let settings = EqSettings::ten_band_flat();
        for f in [40.0, 1_000.0, 12_000.0] {
            assert!(settings.response_db(f, SR as f32).abs() < 1e-3);
        }
        let (mut eq, _) = ParametricEq::new(&settings, SR);
        assert!(sine_gain_db(&mut eq, 1_000.0).abs() < 0.05);
    }

    #[test]
    fn bands_and_preamp_combine() {
        let settings = EqSettings {
            preamp_db: -3.0,
            bands: vec![EqBand::new(FilterKind::Peaking, 1_000.0, 1.0, 6.0)],
        };
        assert!((settings.response_db(1_000.0, SR as f32) - 3.0).abs() < 0.01);
        let (mut eq, _) = ParametricEq::new(&settings, SR);
        assert!((sine_gain_db(&mut eq, 1_000.0) - 3.0).abs() < 0.1);
    }

    #[test]
    fn live_changes_reach_the_audio_thread() {
        let (mut eq, control) = ParametricEq::new(&EqSettings::default(), SR);
        assert!(sine_gain_db(&mut eq, 500.0).abs() < 0.05);
        assert!(control.set_band(0, &EqBand::new(FilterKind::Peaking, 500.0, 1.0, -9.0)));
        assert!((sine_gain_db(&mut eq, 500.0) + 9.0).abs() < 0.1);
        let mut off = control.settings().bands[0];
        off.enabled = false;
        control.set_band(0, &off);
        assert!(sine_gain_db(&mut eq, 500.0).abs() < 0.05);
        assert!(!control.set_band(MAX_BANDS, &off));
    }

    #[test]
    fn extra_bands_are_dropped_and_reported() {
        let settings = EqSettings {
            preamp_db: 0.0,
            bands: vec![EqBand::new(FilterKind::Peaking, 1_000.0, 1.0, 0.0); MAX_BANDS + 4],
        };
        let (_, control) = ParametricEq::new(&EqSettings::default(), SR);
        assert_eq!(control.apply(&settings), MAX_BANDS);
        assert_eq!(control.settings().bands.len(), MAX_BANDS);
    }
}
