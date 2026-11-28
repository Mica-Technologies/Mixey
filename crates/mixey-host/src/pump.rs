//! Moves audio from the inputs through the engine to the outputs.
//!
//! One output device is the *master*: its playback callback calls [`Pump::fill`], which runs the
//! engine one block at a time. Every input reaches the engine through a [`DriftReader`], which
//! corrects for the input device's clock. Other output mixes are pushed into ring buffers, and
//! each of their devices reads its ring through its own `DriftReader`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mixey_core::{Engine, FRAME_CHANNELS};
use rtrb::Producer;

use crate::HostError;
use crate::drift::DriftReader;

/// Most channels and mixes a [`Pump`] handles (it keeps its slice tables on the stack).
pub const MAX_CHANNELS: usize = 16;
pub const MAX_MIXES: usize = 8;

/// Counters the control side can read while audio runs.
#[derive(Debug, Default)]
pub struct PumpStats {
    /// Blocks the engine has processed.
    pub blocks: AtomicU64,
    /// Samples a secondary output could not take because its device fell behind.
    pub output_overflow: AtomicU64,
}

impl PumpStats {
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }

    pub fn output_overflow(&self) -> u64 {
        self.output_overflow.load(Ordering::Relaxed)
    }
}

/// An engine input: audio for `channel`, read through drift correction.
pub struct PumpInput {
    pub channel: usize,
    pub reader: DriftReader,
}

/// A secondary output: every block of `mix` is pushed into `producer`.
pub struct PumpOutput {
    pub mix: usize,
    pub producer: Producer<f32>,
}

pub struct Pump {
    engine: Engine,
    inputs: Vec<PumpInput>,
    outputs: Vec<PumpOutput>,
    in_blocks: Vec<Vec<f32>>,
    out_blocks: Vec<Vec<f32>>,
    master_mix: usize,
    block_samples: usize,
    read_pos: usize,
    stats: Arc<PumpStats>,
}

impl Pump {
    pub fn new(
        engine: Engine,
        inputs: Vec<PumpInput>,
        master_mix: usize,
        outputs: Vec<PumpOutput>,
    ) -> Result<Self, HostError> {
        let channels = engine.channel_count();
        let mixes = engine.mix_count();
        if channels > MAX_CHANNELS || mixes > MAX_MIXES {
            return Err(HostError::new("too many channels or mixes for the pump"));
        }
        if master_mix >= mixes || outputs.iter().any(|o| o.mix >= mixes) {
            return Err(HostError::new(
                "an output refers to a mix that does not exist",
            ));
        }
        let mut seen = [false; MAX_CHANNELS];
        for input in &inputs {
            if input.channel >= channels {
                return Err(HostError::new(
                    "an input refers to a channel that does not exist",
                ));
            }
            if std::mem::replace(&mut seen[input.channel], true) {
                return Err(HostError::new(format!(
                    "channel {} has more than one input",
                    input.channel
                )));
            }
        }
        let block_samples = engine.max_block_frames() * FRAME_CHANNELS;
        Ok(Self {
            in_blocks: vec![vec![0.0; block_samples]; channels],
            out_blocks: vec![vec![0.0; block_samples]; mixes],
            engine,
            inputs,
            outputs,
            master_mix,
            block_samples,
            read_pos: block_samples,
            stats: Arc::new(PumpStats::default()),
        })
    }

    pub fn stats(&self) -> Arc<PumpStats> {
        Arc::clone(&self.stats)
    }

    /// Fills `out` (interleaved stereo) with the master mix. Never allocates or blocks.
    pub fn fill(&mut self, out: &mut [f32]) {
        let mut written = 0;
        while written < out.len() {
            if self.read_pos == self.block_samples {
                self.run_block();
                self.read_pos = 0;
            }
            let mix = &self.out_blocks[self.master_mix];
            let n = (out.len() - written).min(self.block_samples - self.read_pos);
            out[written..written + n].copy_from_slice(&mix[self.read_pos..self.read_pos + n]);
            written += n;
            self.read_pos += n;
        }
    }

    fn run_block(&mut self) {
        for input in &mut self.inputs {
            input.reader.read(&mut self.in_blocks[input.channel]);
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

        for output in &mut self.outputs {
            let block = &self.out_blocks[output.mix];
            let fit = output.producer.slots().min(block.len());
            let fit = fit - fit % FRAME_CHANNELS;
            if let Ok(mut chunk) = output.producer.write_chunk(fit) {
                let (a, b) = chunk.as_mut_slices();
                let split = a.len();
                a.copy_from_slice(&block[..split]);
                b.copy_from_slice(&block[split..fit]);
                chunk.commit_all();
            }
            if fit < block.len() {
                self.stats
                    .output_overflow
                    .fetch_add((block.len() - fit) as u64, Ordering::Relaxed);
            }
        }
        self.stats.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixey_core::EngineConfig;
    use rtrb::RingBuffer;

    const SR: u32 = 48_000;

    fn engine() -> Engine {
        Engine::new(EngineConfig::sonar_layout(SR)).unwrap().0
    }

    fn input(channel: usize) -> (PumpInput, Producer<f32>) {
        let (producer, consumer) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        (
            PumpInput {
                channel,
                reader: DriftReader::new(consumer, 480, SR),
            },
            producer,
        )
    }

    /// Pulls `seconds` of the master mix in odd-sized buffers while feeding the inputs a
    /// constant level at the same pace.
    fn run(pump: &mut Pump, feeds: &mut [(&mut Producer<f32>, f32)], seconds: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut buf = vec![0.0; 446];
        let total = SR as usize * FRAME_CHANNELS * seconds;
        let mut fed = 0;
        while out.len() < total {
            while fed <= out.len() + 960 {
                for (producer, level) in feeds.iter_mut() {
                    producer.push_entire_slice(&[*level; 960]).unwrap();
                }
                fed += 960;
            }
            pump.fill(&mut buf);
            out.extend_from_slice(&buf);
        }
        out
    }

    #[test]
    fn mixes_several_inputs_after_priming() {
        let (game, mut game_tx) = input(0);
        let (chat, mut chat_tx) = input(1);
        let mut pump = Pump::new(
            engine(),
            vec![game, chat],
            EngineConfig::PERSONAL_MIX,
            vec![],
        )
        .unwrap();
        let out = run(
            &mut pump,
            &mut [(&mut game_tx, 0.1), (&mut chat_tx, 0.2)],
            2,
        );
        let tail = &out[out.len() - 9_600..];
        assert!(tail.iter().all(|&s| (s - 0.3).abs() < 1e-3), "{}", tail[0]);
    }

    #[test]
    fn secondary_outputs_receive_their_mix() {
        let (mic, mut mic_tx) = input(4);
        let (mic_out_tx, mut mic_out_rx) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        let mut pump = Pump::new(
            engine(),
            vec![mic],
            EngineConfig::PERSONAL_MIX,
            vec![PumpOutput {
                mix: EngineConfig::MIC_MIX,
                producer: mic_out_tx,
            }],
        )
        .unwrap();
        let personal = run(&mut pump, &mut [(&mut mic_tx, 0.4)], 1);
        // No sidetone: the personal mix stays silent, the mic mix carries the mic.
        assert!(personal.iter().all(|&s| s == 0.0));
        let mut got = vec![0.0; mic_out_rx.slots()];
        mic_out_rx.pop_entire_slice(&mut got).unwrap();
        assert!((got[got.len() - 1] - 0.4).abs() < 1e-3);
    }

    #[test]
    fn full_secondary_output_counts_overflow() {
        let (out_tx, _out_rx) = RingBuffer::new(100);
        let mut pump = Pump::new(
            engine(),
            vec![],
            EngineConfig::PERSONAL_MIX,
            vec![PumpOutput {
                mix: EngineConfig::STREAM_MIX,
                producer: out_tx,
            }],
        )
        .unwrap();
        let mut buf = vec![0.0; 960 * 3];
        pump.fill(&mut buf);
        assert!(pump.stats().output_overflow() > 0);
    }

    #[test]
    fn rejects_bad_wiring() {
        let (a, _) = input(0);
        let (b, _) = input(0);
        assert!(Pump::new(engine(), vec![a, b], 0, vec![]).is_err());
        let (c, _) = input(9);
        assert!(Pump::new(engine(), vec![c], 0, vec![]).is_err());
        assert!(Pump::new(engine(), vec![], 7, vec![]).is_err());
    }
}
