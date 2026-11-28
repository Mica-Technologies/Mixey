//! Moves audio from capture ring buffers through the engine to an output device.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mixey_core::{Engine, FRAME_CHANNELS};
use rtrb::Consumer;

use crate::HostError;

/// Most channels and mixes a [`Pump`] handles (it keeps its slice tables on the stack).
pub const MAX_CHANNELS: usize = 16;
pub const MAX_MIXES: usize = 8;

/// Above this many blocks waiting in an input, the oldest audio is dropped (bounds latency).
const MAX_BUFFERED_BLOCKS: usize = 6;
/// How many blocks to keep after dropping.
const KEEP_BLOCKS: usize = 2;

/// Counters the control side can read while audio runs.
#[derive(Debug, Default)]
pub struct PumpStats {
    /// Blocks in which an input had too little audio and played silence.
    pub underruns: AtomicU64,
    /// Samples dropped because an input ran too far ahead.
    pub dropped_samples: AtomicU64,
    /// Blocks the engine has processed.
    pub blocks: AtomicU64,
}

impl PumpStats {
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn dropped_samples(&self) -> u64 {
        self.dropped_samples.load(Ordering::Relaxed)
    }

    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }
}

/// Runs the engine one block at a time and hands one of its mixes to an output device.
///
/// Inputs and output may run on different device clocks. Until adaptive resampling lands, drift
/// is absorbed crudely: a starved input plays a block of silence, and an input that runs ahead
/// has its oldest audio dropped.
pub struct Pump {
    engine: Engine,
    inputs: Vec<Option<Consumer<f32>>>,
    in_blocks: Vec<Vec<f32>>,
    out_blocks: Vec<Vec<f32>>,
    output_mix: usize,
    block_samples: usize,
    read_pos: usize,
    stats: Arc<PumpStats>,
}

impl Pump {
    /// `inputs` has one entry per engine channel; `None` means the channel is silent.
    pub fn new(
        engine: Engine,
        inputs: Vec<Option<Consumer<f32>>>,
        output_mix: usize,
    ) -> Result<Self, HostError> {
        if engine.channel_count() > MAX_CHANNELS || engine.mix_count() > MAX_MIXES {
            return Err(HostError::new("too many channels or mixes for the pump"));
        }
        if inputs.len() != engine.channel_count() {
            return Err(HostError::new(format!(
                "{} inputs given for {} channels",
                inputs.len(),
                engine.channel_count()
            )));
        }
        if output_mix >= engine.mix_count() {
            return Err(HostError::new("output mix does not exist"));
        }
        let block_samples = engine.max_block_frames() * FRAME_CHANNELS;
        Ok(Self {
            in_blocks: vec![vec![0.0; block_samples]; engine.channel_count()],
            out_blocks: vec![vec![0.0; block_samples]; engine.mix_count()],
            engine,
            inputs,
            output_mix,
            block_samples,
            read_pos: block_samples,
            stats: Arc::new(PumpStats::default()),
        })
    }

    pub fn stats(&self) -> Arc<PumpStats> {
        Arc::clone(&self.stats)
    }

    /// Fills `out` (interleaved stereo) with the output mix. Never allocates or blocks.
    pub fn fill(&mut self, out: &mut [f32]) {
        let mut written = 0;
        while written < out.len() {
            if self.read_pos == self.block_samples {
                self.run_block();
                self.read_pos = 0;
            }
            let mix = &self.out_blocks[self.output_mix];
            let n = (out.len() - written).min(self.block_samples - self.read_pos);
            out[written..written + n].copy_from_slice(&mix[self.read_pos..self.read_pos + n]);
            written += n;
            self.read_pos += n;
        }
    }

    fn run_block(&mut self) {
        let block = self.block_samples;
        for (input, buf) in self.inputs.iter_mut().zip(&mut self.in_blocks) {
            let Some(consumer) = input else {
                buf.fill(0.0);
                continue;
            };
            let available = consumer.slots();
            if available > MAX_BUFFERED_BLOCKS * block {
                let excess = available - KEEP_BLOCKS * block;
                let excess = excess - excess % FRAME_CHANNELS;
                if let Ok(chunk) = consumer.read_chunk(excess) {
                    chunk.commit_all();
                    self.stats
                        .dropped_samples
                        .fetch_add(excess as u64, Ordering::Relaxed);
                }
            }
            match consumer.read_chunk(block) {
                Ok(chunk) => {
                    let (a, b) = chunk.as_slices();
                    buf[..a.len()].copy_from_slice(a);
                    buf[a.len()..].copy_from_slice(b);
                    chunk.commit_all();
                }
                Err(_) => {
                    buf.fill(0.0);
                    self.stats.underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let ins: [&[f32]; MAX_CHANNELS] =
            std::array::from_fn(|i| self.in_blocks.get(i).map_or(&[][..], Vec::as_slice));
        let mut outs_iter = self.out_blocks.iter_mut();
        let mut outs: [&mut [f32]; MAX_MIXES] = std::array::from_fn(|_| {
            outs_iter
                .next()
                .map_or(&mut [][..], |v: &mut Vec<f32>| v.as_mut_slice())
        });
        self.engine.process(
            &ins[..self.engine.channel_count()],
            &mut outs[..self.engine.mix_count()],
        );
        self.stats.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_core::EngineConfig;

    fn pump_with_game_input() -> (Pump, rtrb::Producer<f32>) {
        let (engine, _control) = Engine::new(EngineConfig::sonar_layout(48_000)).unwrap();
        let (producer, consumer) = rtrb::RingBuffer::new(48_000 * FRAME_CHANNELS);
        let inputs = vec![Some(consumer), None, None, None, None];
        let pump = Pump::new(engine, inputs, EngineConfig::PERSONAL_MIX).unwrap();
        (pump, producer)
    }

    #[test]
    fn passes_audio_through_in_odd_sized_buffers() {
        let (mut pump, mut producer) = pump_with_game_input();
        // Six blocks: the reads below run past the fifth, so the sixth keeps them fed.
        let input: Vec<f32> = (0..5760).map(|i| (i % 960) as f32 / 1000.0).collect();
        producer.push_entire_slice(&input).unwrap();
        let mut out = Vec::new();
        let mut buf = vec![0.0; 446];
        while out.len() < 4800 {
            pump.fill(&mut buf);
            out.extend_from_slice(&buf);
        }
        assert_eq!(&out[..4800], &input[..4800]);
        assert_eq!(pump.stats().underruns(), 0);
    }

    #[test]
    fn starved_input_plays_silence_and_counts() {
        let (mut pump, _producer) = pump_with_game_input();
        let mut buf = vec![1.0; 960];
        pump.fill(&mut buf);
        assert!(buf.iter().all(|&s| s == 0.0));
        assert_eq!(pump.stats().underruns(), 1);
    }

    #[test]
    fn input_far_ahead_is_trimmed() {
        let (mut pump, mut producer) = pump_with_game_input();
        producer.push_entire_slice(&vec![0.25; 960 * 10]).unwrap();
        let mut buf = vec![0.0; 960];
        pump.fill(&mut buf);
        assert_eq!(pump.stats().dropped_samples(), 960 * 8);
        assert!(buf.iter().all(|&s| s == 0.25));
    }

    #[test]
    fn rejects_mismatched_inputs() {
        let (engine, _) = Engine::new(EngineConfig::sonar_layout(48_000)).unwrap();
        assert!(Pump::new(engine, vec![None], 0).is_err());
    }
}
