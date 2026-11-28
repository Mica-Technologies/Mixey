//! Balance between two channels: Sonar's ChatMix, generalised to any pair.

use std::f32::consts::FRAC_PI_4;

/// How a balance slider maps its position to the two channel gains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BalanceLaw {
    /// Centre leaves both channels at full volume; moving toward one side fades the *other*
    /// channel down to silence. This is how ChatMix behaves and what users expect from
    /// "make game louder than chat".
    #[default]
    Attenuate,
    /// Constant total power: both channels at -3 dB in the centre, one at 0 dB and the other
    /// silent at the ends.
    EqualPower,
}

/// Gains `(a, b)` for a slider `position` from -1.0 (only A) through 0.0 (centre) to 1.0 (only B).
pub fn balance_gains(position: f32, law: BalanceLaw) -> (f32, f32) {
    let p = if position.is_nan() {
        0.0
    } else {
        position.clamp(-1.0, 1.0)
    };
    match law {
        BalanceLaw::Attenuate => {
            if p <= 0.0 {
                (1.0, 1.0 + p)
            } else {
                (1.0 - p, 1.0)
            }
        }
        BalanceLaw::EqualPower => {
            let theta = (p + 1.0) * FRAC_PI_4;
            (theta.cos(), theta.sin())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn attenuate_law() {
        assert_eq!(balance_gains(0.0, BalanceLaw::Attenuate), (1.0, 1.0));
        assert_eq!(balance_gains(-1.0, BalanceLaw::Attenuate), (1.0, 0.0));
        assert_eq!(balance_gains(1.0, BalanceLaw::Attenuate), (0.0, 1.0));
        assert_eq!(balance_gains(-0.25, BalanceLaw::Attenuate), (1.0, 0.75));
        assert_eq!(balance_gains(5.0, BalanceLaw::Attenuate), (0.0, 1.0));
        assert_eq!(balance_gains(f32::NAN, BalanceLaw::Attenuate), (1.0, 1.0));
    }

    #[test]
    fn equal_power_law_keeps_power_constant() {
        for i in -10..=10 {
            let (a, b) = balance_gains(i as f32 / 10.0, BalanceLaw::EqualPower);
            assert!(close(a * a + b * b, 1.0));
        }
        let (a, b) = balance_gains(-1.0, BalanceLaw::EqualPower);
        assert!(close(a, 1.0) && close(b, 0.0));
    }
}
