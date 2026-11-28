//! A parametric head-related transfer function, after Brown and Duda, "A structural model for
//! binaural sound synthesis" (IEEE Trans. Speech and Audio Processing, 1998).
//!
//! Each ear gets, for a source at azimuth `az` in the horizontal plane:
//! - an interaural time difference from a spherical head (Woodworth's formula as Brown and Duda
//!   state it per ear),
//! - head shadow: a one-pole, one-zero filter that boosts treble on the near side and cuts it on
//!   the far side,
//! - pinna echoes: five short reflections whose delays depend on where the source is, which
//!   gives the front/back difference,
//! - a gentle treble cut for sources behind, which the brain also reads as "behind".
//!
//! No measured data, so nothing to license; it could be replaced by measured responses later.

use std::f32::consts::{FRAC_PI_2, PI};

/// Head radius (m) and speed of sound (m/s).
const HEAD_RADIUS: f32 = 0.0875;
const SPEED_OF_SOUND: f32 = 343.0;
/// Ears sit slightly behind the head's left-right axis.
const EAR_AZIMUTH: f32 = 100.0 * PI / 180.0;
/// Head-shadow parameters from the paper.
const ALPHA_MIN: f32 = 0.1;
const THETA_MIN: f32 = 150.0 * PI / 180.0;
/// Pinna echoes: reflection gain, and delay = A cos(az/2) sin(D 90°) + B samples at 44.1 kHz
/// (elevation zero). The values are the ones commonly reproduced from the paper's table (D is a
/// per-listener fit there); they were not re-checked against the original for this code.
const PINNA_RHO: [f32; 5] = [0.5, -1.0, 0.5, -0.25, 0.25];
const PINNA_A: [f32; 5] = [1.0, 5.0, 5.0, 5.0, 5.0];
const PINNA_B: [f32; 5] = [2.0, 4.0, 7.0, 11.0, 13.0];
const PINNA_D: [f32; 5] = [1.0, 0.5, 0.5, 0.5, 0.5];
/// How strongly the pinna echoes are mixed in (the paper's full strength colours music a lot).
const PINNA_AMOUNT: f32 = 0.5;
/// Treble cut for sources behind: at most this fraction, above about this frequency.
const REAR_CUT: f32 = 0.45;
const REAR_CUT_HZ: f32 = 4_000.0;

/// The longest delay any ear path reads, in samples at 48 kHz, plus headroom.
pub const MAX_DELAY: usize = 64;

/// Which ear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ear {
    Left,
    Right,
}

/// Everything one ear needs for one source direction.
#[derive(Debug, Clone, Copy, Default)]
pub struct EarPath {
    /// Delay of the direct sound, in samples.
    pub delay: f32,
    /// Pinna echoes: (extra delay in samples, gain).
    pub echoes: [(f32, f32); 5],
    /// Head shadow, bilinear one-pole one-zero: y = b0 x + b1 x1 - a1 y1.
    pub b0: f32,
    pub b1: f32,
    pub a1: f32,
    /// Fraction of treble removed (0 in front).
    pub rear_cut: f32,
}

impl EarPath {
    /// `azimuth` in radians: 0 ahead, negative to the left, positive to the right.
    pub fn new(azimuth: f32, ear: Ear, sample_rate: f32) -> Self {
        let ear_azimuth = match ear {
            Ear::Left => -EAR_AZIMUTH,
            Ear::Right => EAR_AZIMUTH,
        };
        let theta = angle_between(azimuth, ear_azimuth);

        // Interaural time difference, offset so the earliest ear has no negative delay.
        let head = HEAD_RADIUS / SPEED_OF_SOUND;
        let t = if theta < FRAC_PI_2 {
            -head * theta.cos()
        } else {
            head * (theta - FRAC_PI_2)
        };
        let delay = (t + head) * sample_rate;

        // Head shadow.
        let alpha =
            (1.0 + ALPHA_MIN / 2.0) + (1.0 - ALPHA_MIN / 2.0) * (theta / THETA_MIN * PI).cos();
        let w0 = SPEED_OF_SOUND / HEAD_RADIUS;
        let k = 2.0 * sample_rate;
        let norm = 2.0 * w0 + k;
        let (b0, b1, a1) = (
            (2.0 * w0 + alpha * k) / norm,
            (2.0 * w0 - alpha * k) / norm,
            (2.0 * w0 - k) / norm,
        );

        // Pinna echoes, scaled from 44.1 kHz samples.
        let scale = sample_rate / 44_100.0;
        let front = (azimuth / 2.0).cos().abs();
        let mut echoes = [(0.0, 0.0); 5];
        for (n, echo) in echoes.iter_mut().enumerate() {
            let tau = PINNA_A[n] * front * (PINNA_D[n] * FRAC_PI_2).sin() + PINNA_B[n];
            *echo = (tau * scale, PINNA_RHO[n] * PINNA_AMOUNT);
        }

        let behind = ((azimuth.abs() - FRAC_PI_2) / FRAC_PI_2).clamp(0.0, 1.0);
        Self {
            delay,
            echoes,
            b0,
            b1,
            a1,
            rear_cut: behind * REAR_CUT,
        }
    }
}

impl EarPath {
    /// Energy of this ear's impulse response (direct sound, echoes, shadow and rear cut), for
    /// level normalisation. Allocation-free; runs the same filters as the spatializer.
    pub fn energy(&self, rear_coeff: f32) -> f32 {
        const LEN: usize = 512;
        let mut energy = 0.0;
        let (mut x1, mut y1, mut lp) = (0.0f32, 0.0f32, 0.0f32);
        for n in 0..LEN {
            // The input is a unit impulse at n = 0, so reading it `delay` samples back is a
            // linearly interpolated tap.
            let tap = |delay: f32| {
                let whole = delay.max(0.0) as usize;
                let frac = delay.max(0.0) - whole as f32;
                if n == whole {
                    1.0 - frac
                } else if n == whole + 1 {
                    frac
                } else {
                    0.0
                }
            };
            let mut s = tap(self.delay);
            for &(extra, gain) in &self.echoes {
                s += gain * tap(self.delay + extra);
            }
            let y = self.b0 * s + self.b1 * x1 - self.a1 * y1;
            (x1, y1) = (s, y);
            lp = y + (lp - y) * rear_coeff;
            let shaped = y - self.rear_cut * (y - lp);
            energy += shaped * shaped;
        }
        energy
    }
}

/// The smaller angle between two azimuths, in 0..=π.
fn angle_between(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(2.0 * PI);
    if d > PI { 2.0 * PI - d } else { d }
}

/// One-pole low-pass coefficient for the rear treble cut.
pub fn rear_lowpass_coeff(sample_rate: f32) -> f32 {
    (-2.0 * PI * REAR_CUT_HZ / sample_rate).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn near_ear_hears_first_and_brighter() {
        let az = -FRAC_PI_2; // hard left
        let left = EarPath::new(az, Ear::Left, SR);
        let right = EarPath::new(az, Ear::Right, SR);
        assert!(left.delay < right.delay);
        // Interaural delay for a source at the side is about 0.6-0.7 ms.
        let itd_ms = (right.delay - left.delay) / SR * 1000.0;
        assert!((0.5..0.8).contains(&itd_ms), "ITD {itd_ms} ms");
        // Nyquist gain of the shadow filter: (b0 - b1) / (1 - a1).
        let hf = |p: &EarPath| (p.b0 - p.b1) / (1.0 - p.a1);
        assert!(
            hf(&left) > 1.5 && hf(&right) < 0.5,
            "{} {}",
            hf(&left),
            hf(&right)
        );
        // DC passes unchanged on both sides.
        for p in [left, right] {
            assert!(((p.b0 + p.b1) / (1.0 + p.a1) - 1.0).abs() < 1e-5);
        }
        assert!(left.delay + left.echoes[4].0 < MAX_DELAY as f32);
        assert!(right.delay + right.echoes[4].0 < MAX_DELAY as f32);
    }

    #[test]
    fn ahead_is_symmetric_and_behind_is_darker() {
        let l = EarPath::new(0.0, Ear::Left, SR);
        let r = EarPath::new(0.0, Ear::Right, SR);
        assert!((l.delay - r.delay).abs() < 1e-4);
        assert_eq!(l.rear_cut, 0.0);
        let back = EarPath::new(PI, Ear::Left, SR);
        assert!(back.rear_cut > 0.4);
        // Pinna echo timing differs between front and back.
        assert!((l.echoes[1].0 - back.echoes[1].0).abs() > 2.0);
    }
}
