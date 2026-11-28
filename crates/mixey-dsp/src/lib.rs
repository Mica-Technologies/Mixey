//! Mixey effects that run inside a channel's chain. Each implements [`mixey_core::Processor`] and
//! comes with a cloneable control handle for changing it while audio runs.
//!
//! - [`ParametricEq`]: up to 16 RBJ biquad bands plus preamp (Sonar's 10-band layout is
//!   [`EqSettings::ten_band_flat`]).
//! - [`Gate`]: noise gate with hysteresis, hold and adjustable range.
//! - [`Compressor`]: soft-knee feed-forward compressor with a gain-reduction meter.
//! - [`Limiter`]: zero-latency peak limiter.

pub mod biquad;
pub mod dynamics;
pub mod eq;

pub use biquad::{BiquadCoeffs, BiquadState, FilterKind};
pub use dynamics::{
    Compressor, CompressorControl, CompressorSettings, Gate, GateControl, GateSettings, Limiter,
    compressor_curve_db,
};
pub use eq::{EqBand, EqControl, EqSettings, MAX_BANDS, ParametricEq};

/// Converts decibels to a linear gain.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Converts a linear level to decibels, flooring silence at -200 dB.
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-10).log10()
}
