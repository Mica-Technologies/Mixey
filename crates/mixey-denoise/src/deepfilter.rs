//! DeepFilterNet3 through `dfn3_rs`: a neural noise suppressor that also handles hiss, keyboard
//! clicks and voices in the background, where RNNoise is weak. Heavier on the CPU than RNNoise.

use dfn3_rs::{ALGORITHM_DELAY, Denoiser, FRAME_SIZE};
use mixey_core::{FRAME_CHANNELS, Processor};

use crate::ChannelMode;

/// Delay of [`DeepFilter`]: one frame of buffering plus the model's own look-ahead (40 ms).
pub const DEEP_FILTER_LATENCY: usize = FRAME_SIZE + ALGORITHM_DELAY;

/// Strength value meaning "no limit" (full suppression).
pub const UNLIMITED_DB: f32 = 100.0;

/// DeepFilterNet3 as a channel effect.
pub struct DeepFilter {
    mode: ChannelMode,
    sides: Vec<Denoiser>,
    input: Vec<[f32; FRAME_SIZE]>,
    output: Vec<[f32; FRAME_SIZE]>,
    position: usize,
    strength_db: f32,
}

impl DeepFilter {
    /// Builds the model state (allocates; call outside the audio callback). `strength_db` limits
    /// how far noise is pushed down: 100 or more means no limit.
    pub fn new(mode: ChannelMode, strength_db: f32) -> Self {
        let sides = match mode {
            ChannelMode::Mono => 1,
            ChannelMode::Stereo => 2,
        };
        let mut filter = Self {
            mode,
            sides: (0..sides).map(|_| Denoiser::new()).collect(),
            input: vec![[0.0; FRAME_SIZE]; sides],
            output: vec![[0.0; FRAME_SIZE]; sides],
            position: 0,
            strength_db: f32::NAN,
        };
        filter.set_strength_db(strength_db);
        filter
    }

    /// Changes the strength smoothly (over 20 ms). Allocation-free; call between blocks.
    pub fn set_strength_db(&mut self, db: f32) {
        let db = if db.is_finite() {
            db.clamp(0.0, UNLIMITED_DB)
        } else {
            UNLIMITED_DB
        };
        if db == self.strength_db {
            return;
        }
        let first = self.strength_db.is_nan();
        self.strength_db = db;
        for side in &mut self.sides {
            if first {
                side.set_attenuation_limit(db);
            } else {
                side.set_attenuation_limit_smooth(db, std::time::Duration::from_millis(20));
            }
        }
    }

    pub fn strength_db(&self) -> f32 {
        self.strength_db
    }

    /// Starts from silence (after being bypassed). Allocation-free.
    pub fn restart(&mut self) {
        for side in &mut self.sides {
            side.reset();
        }
        self.input.iter_mut().for_each(|b| b.fill(0.0));
        self.output.iter_mut().for_each(|b| b.fill(0.0));
        self.position = 0;
    }
}

impl Processor for DeepFilter {
    fn process(&mut self, block: &mut [f32]) {
        for frame in block.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut() {
            let i = self.position;
            match self.mode {
                ChannelMode::Mono => {
                    self.input[0][i] = (frame[0] + frame[1]) * 0.5;
                    let v = self.output[0][i];
                    frame[0] = v;
                    frame[1] = v;
                }
                ChannelMode::Stereo => {
                    self.input[0][i] = frame[0];
                    self.input[1][i] = frame[1];
                    frame[0] = self.output[0][i];
                    frame[1] = self.output[1][i];
                }
            }
            self.position += 1;
            if self.position == FRAME_SIZE {
                self.position = 0;
                for ((side, input), output) in
                    self.sides.iter_mut().zip(&self.input).zip(&mut self.output)
                {
                    side.process(input, output);
                }
            }
        }
    }

    fn latency_frames(&self) -> usize {
        DEEP_FILTER_LATENCY
    }

    fn reset(&mut self) {
        self.restart();
    }
}
