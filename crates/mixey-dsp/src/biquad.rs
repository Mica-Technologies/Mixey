//! Second-order IIR filters from Robert Bristow-Johnson's "Audio EQ Cookbook".
//!
//! Coefficients and state are `f64`: low bass filters at 48 kHz have poles very close to the unit
//! circle, where `f32` adds audible noise.

use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FilterKind {
    /// Bell boost or cut around the frequency.
    Peaking,
    /// Boost or cut everything below the frequency.
    LowShelf,
    /// Boost or cut everything above the frequency.
    HighShelf,
    /// Remove everything above the frequency.
    LowPass,
    /// Remove everything below the frequency.
    HighPass,
    /// Remove a narrow band (hum).
    Notch,
    /// Keep only a band around the frequency.
    BandPass,
}

impl FilterKind {
    /// Whether the gain parameter affects this filter.
    pub fn uses_gain(self) -> bool {
        matches!(self, Self::Peaking | Self::LowShelf | Self::HighShelf)
    }
}

pub const MIN_FREQ_HZ: f32 = 10.0;
pub const MIN_Q: f32 = 0.05;
pub const MAX_Q: f32 = 50.0;
pub const MAX_GAIN_DB: f32 = 30.0;

/// Normalised coefficients (`a0` = 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    /// Passes audio unchanged.
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Designs a filter. Out-of-range parameters are clamped to safe values.
    pub fn design(kind: FilterKind, freq_hz: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let nyquist_guard = sample_rate * 0.49;
        let freq = sanitize(freq_hz, 1_000.0).clamp(MIN_FREQ_HZ, nyquist_guard) as f64;
        let q = sanitize(q, 0.707).clamp(MIN_Q, MAX_Q) as f64;
        let gain_db = sanitize(gain_db, 0.0).clamp(-MAX_GAIN_DB, MAX_GAIN_DB) as f64;

        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate as f64;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => (
                a * ((a + 1.0) - (a - 1.0) * cos + sqrt_a_alpha),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - sqrt_a_alpha),
                (a + 1.0) + (a - 1.0) * cos + sqrt_a_alpha,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - sqrt_a_alpha,
            ),
            FilterKind::HighShelf => (
                a * ((a + 1.0) + (a - 1.0) * cos + sqrt_a_alpha),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - sqrt_a_alpha),
                (a + 1.0) - (a - 1.0) * cos + sqrt_a_alpha,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - sqrt_a_alpha,
            ),
            FilterKind::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Gain of the filter at `freq_hz`, in dB. Used by tests and the EQ curve in the UI.
    pub fn magnitude_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq_hz as f64 / sample_rate as f64;
        // z^-1 = e^{-jw}, z^-2 = e^{-2jw}
        let (s1, c1) = (-w).sin_cos();
        let (s2, c2) = (-2.0 * w).sin_cos();
        let num_re = self.b0 + self.b1 * c1 + self.b2 * c2;
        let num_im = self.b1 * s1 + self.b2 * s2;
        let den_re = 1.0 + self.a1 * c1 + self.a2 * c2;
        let den_im = self.a1 * s1 + self.a2 * s2;
        let power = (num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im);
        (10.0 * power.max(1e-30).log10()) as f32
    }
}

fn sanitize(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Filter memory for one audio channel (transposed direct form II).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    pub fn process(&mut self, c: &BiquadCoeffs, x: f32) -> f32 {
        let x = x as f64;
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y as f32
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn near(actual: f32, expected: f32, tolerance: f32) -> bool {
        (actual - expected).abs() <= tolerance
    }

    #[test]
    fn peaking_hits_its_gain_at_the_centre_and_is_flat_far_away() {
        let c = BiquadCoeffs::design(FilterKind::Peaking, 1_000.0, 1.0, 6.0, SR);
        assert!(near(c.magnitude_db(1_000.0, SR), 6.0, 0.01));
        assert!(near(c.magnitude_db(20.0, SR), 0.0, 0.1));
        assert!(near(c.magnitude_db(20_000.0, SR), 0.0, 0.3));
    }

    #[test]
    fn shelves_reach_their_gain_on_the_shelf_side() {
        let low = BiquadCoeffs::design(FilterKind::LowShelf, 200.0, 0.707, -8.0, SR);
        assert!(near(low.magnitude_db(20.0, SR), -8.0, 0.2));
        assert!(near(low.magnitude_db(10_000.0, SR), 0.0, 0.1));
        assert!(near(low.magnitude_db(200.0, SR), -4.0, 0.1));
        let high = BiquadCoeffs::design(FilterKind::HighShelf, 5_000.0, 0.707, 4.0, SR);
        assert!(near(high.magnitude_db(20_000.0, SR), 4.0, 0.3));
        assert!(near(high.magnitude_db(100.0, SR), 0.0, 0.1));
    }

    #[test]
    fn pass_filters_are_minus_3_db_at_cutoff_with_butterworth_q() {
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let lp = BiquadCoeffs::design(FilterKind::LowPass, 2_000.0, q, 0.0, SR);
        assert!(near(lp.magnitude_db(2_000.0, SR), -3.01, 0.05));
        assert!(lp.magnitude_db(16_000.0, SR) < -30.0);
        let hp = BiquadCoeffs::design(FilterKind::HighPass, 80.0, q, 0.0, SR);
        assert!(near(hp.magnitude_db(80.0, SR), -3.01, 0.05));
        assert!(hp.magnitude_db(20.0, SR) < -20.0);
    }

    #[test]
    fn notch_removes_its_frequency() {
        let c = BiquadCoeffs::design(FilterKind::Notch, 50.0, 10.0, 0.0, SR);
        assert!(c.magnitude_db(50.0, SR) < -60.0);
        assert!(near(c.magnitude_db(1_000.0, SR), 0.0, 0.1));
    }

    #[test]
    fn filtering_a_sine_matches_the_designed_response() {
        let c = BiquadCoeffs::design(FilterKind::Peaking, 1_000.0, 2.0, -12.0, SR);
        let mut state = BiquadState::default();
        let mut peak = 0.0f32;
        for n in 0..48_000 {
            let x = (2.0 * std::f32::consts::PI * 1_000.0 * n as f32 / SR).sin();
            let y = state.process(&c, x);
            if n > 24_000 {
                peak = peak.max(y.abs());
            }
        }
        assert!(near(20.0 * peak.log10(), -12.0, 0.1), "peak {peak}");
    }

    #[test]
    fn bad_parameters_are_clamped_not_propagated() {
        let c = BiquadCoeffs::design(FilterKind::Peaking, f32::NAN, 0.0, 1e9, SR);
        for v in [c.b0, c.b1, c.b2, c.a1, c.a2] {
            assert!(v.is_finite());
        }
        let c = BiquadCoeffs::design(FilterKind::LowPass, 1e9, f32::INFINITY, 0.0, SR);
        assert!(c.magnitude_db(100.0, SR).is_finite());
    }
}
