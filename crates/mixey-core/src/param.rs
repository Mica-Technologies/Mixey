//! Lock-free parameters and click-free smoothing.

use std::sync::atomic::{AtomicU32, Ordering};

/// An `f32` that can be shared between the control side and the audio thread.
#[derive(Debug, Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Raises the stored value to `value` if it is larger (used by peak meters).
    #[inline]
    pub fn fetch_max(&self, value: f32) {
        let mut current = self.0.load(Ordering::Relaxed);
        while value > f32::from_bits(current) {
            match self.0.compare_exchange_weak(
                current,
                value.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    /// Returns the stored value and resets it to `replacement`.
    #[inline]
    pub fn swap(&self, replacement: f32) -> f32 {
        f32::from_bits(self.0.swap(replacement.to_bits(), Ordering::Relaxed))
    }
}

/// One-pole smoother that moves a gain toward its target without zipper noise.
#[derive(Debug, Clone, Copy)]
pub struct Smoothed {
    current: f32,
    coeff: f32,
}

impl Smoothed {
    /// `time_ms` is the time constant (about 63 % of the way to the target).
    pub fn new(initial: f32, time_ms: f32, sample_rate: f32) -> Self {
        let samples = (time_ms * 0.001 * sample_rate).max(1.0);
        Self {
            current: initial,
            coeff: (-1.0 / samples).exp(),
        }
    }

    #[inline]
    pub fn next(&mut self, target: f32) -> f32 {
        let next = target + (self.current - target) * self.coeff;
        // In f32 a slow smoother stalls short of its target once each step is smaller than the
        // float spacing, so land exactly on it when the step vanishes or the gap is below
        // -100 dB. This also keeps us out of denormal range.
        self.current = if next == self.current || (next - target).abs() < 1e-5 {
            target
        } else {
            next
        };
        self.current
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn is_settled(&self, target: f32) -> bool {
        self.current == target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_max_only_raises() {
        let a = AtomicF32::new(0.5);
        a.fetch_max(0.2);
        assert_eq!(a.get(), 0.5);
        a.fetch_max(0.9);
        assert_eq!(a.get(), 0.9);
        assert_eq!(a.swap(0.0), 0.9);
        assert_eq!(a.get(), 0.0);
    }

    #[test]
    fn smoother_converges_and_lands_exactly() {
        let mut s = Smoothed::new(0.0, 5.0, 48_000.0);
        let mut v = 0.0;
        for _ in 0..48_000 {
            v = s.next(1.0);
        }
        assert_eq!(v, 1.0);
        assert!(s.is_settled(1.0));
    }

    #[test]
    fn smoother_is_gradual() {
        let mut s = Smoothed::new(0.0, 5.0, 48_000.0);
        let first = s.next(1.0);
        assert!(first > 0.0 && first < 0.01, "first step was {first}");
    }
}
