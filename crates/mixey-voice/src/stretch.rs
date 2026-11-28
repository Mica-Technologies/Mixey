//! Safe wrapper over the C shim around Signalsmith Stretch (mono pitch and formant shifting).

use std::ffi::c_int;
use std::ptr::NonNull;

#[repr(C)]
struct RawStretch {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn mixey_stretch_new(block_samples: c_int, interval_samples: c_int) -> *mut RawStretch;
    fn mixey_stretch_free(s: *mut RawStretch);
    fn mixey_stretch_reset(s: *mut RawStretch);
    fn mixey_stretch_latency(s: *const RawStretch) -> c_int;
    fn mixey_stretch_set_transpose_semitones(s: *mut RawStretch, semitones: f32, tonality: f32);
    fn mixey_stretch_set_formant_semitones(s: *mut RawStretch, semitones: f32, compensate: c_int);
    fn mixey_stretch_process(
        s: *mut RawStretch,
        input: *const f32,
        output: *mut f32,
        samples: c_int,
    );
}

/// A mono pitch/formant shifter. Same number of samples out as in; adds a fixed delay.
pub struct Stretch {
    ptr: NonNull<RawStretch>,
}

// The C++ object has no thread affinity; it is used from one thread at a time.
unsafe impl Send for Stretch {}

impl Stretch {
    /// `block` is the analysis window (longer = smoother, more delay); `interval` the hop.
    /// Returns `None` if the C++ side could not allocate.
    pub fn new(block_samples: usize, interval_samples: usize) -> Option<Self> {
        let block = c_int::try_from(block_samples).ok()?;
        let interval = c_int::try_from(interval_samples).ok()?;
        // SAFETY: plain constructor; a null return is handled.
        let ptr = unsafe { mixey_stretch_new(block, interval) };
        NonNull::new(ptr).map(|ptr| Self { ptr })
    }

    /// Total delay, in samples.
    pub fn latency(&self) -> usize {
        // SAFETY: `ptr` is a live object owned by `self`.
        unsafe { mixey_stretch_latency(self.ptr.as_ptr()) }.max(0) as usize
    }

    /// Pitch shift. A `tonality_limit` (as a fraction of the sample rate) above zero limits how
    /// far upper harmonics move; 0 shifts everything.
    pub fn set_transpose_semitones(&mut self, semitones: f32, tonality_limit: f32) {
        // SAFETY: live object, exclusive access through `&mut self`.
        unsafe {
            mixey_stretch_set_transpose_semitones(self.ptr.as_ptr(), semitones, tonality_limit)
        }
    }

    /// Formant shift. With `compensate_pitch`, formants stay put while the pitch moves (a
    /// natural-sounding voice) and are then shifted by `semitones`; without it they move along
    /// with the pitch (the "chipmunk" sound).
    pub fn set_formant_semitones(&mut self, semitones: f32, compensate_pitch: bool) {
        // SAFETY: live object, exclusive access.
        unsafe {
            mixey_stretch_set_formant_semitones(
                self.ptr.as_ptr(),
                semitones,
                c_int::from(compensate_pitch),
            )
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let samples = input.len().min(output.len());
        let Ok(n) = c_int::try_from(samples) else {
            output.fill(0.0);
            return;
        };
        // SAFETY: both buffers hold at least `samples` floats; the object is live and ours.
        unsafe { mixey_stretch_process(self.ptr.as_ptr(), input.as_ptr(), output.as_mut_ptr(), n) }
    }

    pub fn reset(&mut self) {
        // SAFETY: live object, exclusive access.
        unsafe { mixey_stretch_reset(self.ptr.as_ptr()) }
    }
}

impl Drop for Stretch {
    fn drop(&mut self) {
        // SAFETY: we own the object and free it exactly once.
        unsafe { mixey_stretch_free(self.ptr.as_ptr()) }
    }
}
