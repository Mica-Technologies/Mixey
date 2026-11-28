//! Channels, output mixes and the gain matrix between them.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::FRAME_CHANNELS;
use crate::balance::{BalanceLaw, balance_gains};
use crate::param::{AtomicF32, Smoothed};

/// Highest gain a fader may set: +12 dB.
pub const MAX_GAIN: f32 = 3.981_072;

/// An effect in a channel's chain (EQ, denoiser, gate, ...).
///
/// `process` runs on the audio thread: it must not allocate, lock, block or log.
pub trait Processor: Send {
    /// Processes one block of interleaved stereo audio in place. The length is a multiple of
    /// [`FRAME_CHANNELS`] and never more than the engine's `max_block_frames` frames.
    fn process(&mut self, block: &mut [f32]);

    /// Delay this processor adds, in frames.
    fn latency_frames(&self) -> usize {
        0
    }

    /// Clears internal state (called when a stream restarts).
    fn reset(&mut self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    Game,
    Chat,
    Media,
    Aux,
    Mic,
    Custom,
}

#[derive(Debug, Clone)]
pub struct ChannelSpec {
    pub name: String,
    pub kind: ChannelKind,
}

/// An output mix and the initial gain ("send") of every channel into it.
#[derive(Debug, Clone)]
pub struct MixSpec {
    pub name: String,
    pub sends: Vec<f32>,
}

/// A balance slider between channels `a` and `b` inside one mix.
#[derive(Debug, Clone)]
pub struct BalanceSpec {
    pub mix: usize,
    pub a: usize,
    pub b: usize,
    pub law: BalanceLaw,
    pub position: f32,
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub sample_rate: u32,
    pub max_block_frames: usize,
    pub smoothing_ms: f32,
    pub channels: Vec<ChannelSpec>,
    pub mixes: Vec<MixSpec>,
    pub balances: Vec<BalanceSpec>,
}

impl EngineConfig {
    /// Index of the personal (headset) mix in [`EngineConfig::sonar_layout`].
    pub const PERSONAL_MIX: usize = 0;
    /// Index of the stream mix in [`EngineConfig::sonar_layout`].
    pub const STREAM_MIX: usize = 1;
    /// Index of the virtual-mic mix in [`EngineConfig::sonar_layout`].
    pub const MIC_MIX: usize = 2;

    /// Game, Chat, Media, Aux and Mic channels; Personal, Stream and Mic mixes; a Game/Chat
    /// balance on the personal mix. The mic is not sent to your own headset (no sidetone).
    pub fn sonar_layout(sample_rate: u32) -> Self {
        let channel = |name: &str, kind| ChannelSpec {
            name: name.to_owned(),
            kind,
        };
        let mix = |name: &str, sends: [f32; 5]| MixSpec {
            name: name.to_owned(),
            sends: sends.to_vec(),
        };
        Self {
            sample_rate,
            max_block_frames: (sample_rate / 100) as usize,
            smoothing_ms: 10.0,
            channels: vec![
                channel("Game", ChannelKind::Game),
                channel("Chat", ChannelKind::Chat),
                channel("Media", ChannelKind::Media),
                channel("Aux", ChannelKind::Aux),
                channel("Mic", ChannelKind::Mic),
            ],
            mixes: vec![
                mix("Personal", [1.0, 1.0, 1.0, 1.0, 0.0]),
                mix("Stream", [1.0, 1.0, 1.0, 1.0, 1.0]),
                mix("Mic", [0.0, 0.0, 0.0, 0.0, 1.0]),
            ],
            balances: vec![BalanceSpec {
                mix: Self::PERSONAL_MIX,
                a: 0,
                b: 1,
                law: BalanceLaw::Attenuate,
                position: 0.0,
            }],
        }
    }

    /// Index of the first channel of `kind`.
    pub fn channel_index(&self, kind: ChannelKind) -> Option<usize> {
        self.channels.iter().position(|c| c.kind == kind)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.sample_rate == 0 {
            return Err(ConfigError::BadSampleRate);
        }
        if self.max_block_frames == 0 {
            return Err(ConfigError::ZeroBlock);
        }
        if self.channels.is_empty() {
            return Err(ConfigError::NoChannels);
        }
        if self.mixes.is_empty() {
            return Err(ConfigError::NoMixes);
        }
        for (mix, spec) in self.mixes.iter().enumerate() {
            if spec.sends.len() != self.channels.len() {
                return Err(ConfigError::SendCount {
                    mix,
                    expected: self.channels.len(),
                    found: spec.sends.len(),
                });
            }
        }
        for (index, b) in self.balances.iter().enumerate() {
            if b.mix >= self.mixes.len() || b.a >= self.channels.len() || b.b >= self.channels.len()
            {
                return Err(ConfigError::BalanceOutOfRange { index });
            }
            if b.a == b.b {
                return Err(ConfigError::BalanceSameChannel { index });
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    BadSampleRate,
    ZeroBlock,
    NoChannels,
    NoMixes,
    SendCount {
        mix: usize,
        expected: usize,
        found: usize,
    },
    BalanceOutOfRange {
        index: usize,
    },
    BalanceSameChannel {
        index: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadSampleRate => write!(f, "sample rate must be above zero"),
            Self::ZeroBlock => write!(f, "max_block_frames must be above zero"),
            Self::NoChannels => write!(f, "at least one channel is required"),
            Self::NoMixes => write!(f, "at least one output mix is required"),
            Self::SendCount {
                mix,
                expected,
                found,
            } => write!(f, "mix {mix} has {found} sends, expected {expected}"),
            Self::BalanceOutOfRange { index } => {
                write!(f, "balance {index} refers to a missing mix or channel")
            }
            Self::BalanceSameChannel { index } => {
                write!(f, "balance {index} uses the same channel on both sides")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// A control call named a channel, mix or balance that does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "index out of range")
    }
}

impl std::error::Error for OutOfRange {}

struct Shared {
    channel_count: usize,
    channel_gain: Box<[AtomicF32]>,
    channel_mute: Box<[AtomicBool]>,
    mix_gain: Box<[AtomicF32]>,
    mix_mute: Box<[AtomicBool]>,
    /// `mix * channel_count + channel`
    sends: Box<[AtomicF32]>,
    balance_position: Box<[AtomicF32]>,
    channel_peak: Box<[AtomicF32]>,
    mix_peak: Box<[AtomicF32]>,
}

fn atomics(values: impl IntoIterator<Item = f32>) -> Box<[AtomicF32]> {
    values.into_iter().map(AtomicF32::new).collect()
}

fn flags(count: usize) -> Box<[AtomicBool]> {
    (0..count).map(|_| AtomicBool::new(false)).collect()
}

fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_nan() {
        0.0
    } else {
        gain.clamp(0.0, MAX_GAIN)
    }
}

/// Thread-safe handle for changing the mix while audio runs. Cheap to clone.
#[derive(Clone)]
pub struct EngineControl {
    shared: Arc<Shared>,
    channels: Arc<[ChannelSpec]>,
    mixes: Arc<[String]>,
    balances: Arc<[BalanceSpec]>,
}

impl EngineControl {
    pub fn channels(&self) -> &[ChannelSpec] {
        &self.channels
    }

    pub fn mix_names(&self) -> &[String] {
        &self.mixes
    }

    pub fn balances(&self) -> &[BalanceSpec] {
        &self.balances
    }

    pub fn set_channel_gain(&self, channel: usize, gain: f32) -> Result<(), OutOfRange> {
        self.shared
            .channel_gain
            .get(channel)
            .ok_or(OutOfRange)?
            .set(sanitize_gain(gain));
        Ok(())
    }

    pub fn channel_gain(&self, channel: usize) -> Option<f32> {
        self.shared.channel_gain.get(channel).map(AtomicF32::get)
    }

    pub fn set_channel_mute(&self, channel: usize, muted: bool) -> Result<(), OutOfRange> {
        self.shared
            .channel_mute
            .get(channel)
            .ok_or(OutOfRange)?
            .store(muted, Ordering::Relaxed);
        Ok(())
    }

    pub fn channel_muted(&self, channel: usize) -> Option<bool> {
        self.shared
            .channel_mute
            .get(channel)
            .map(|m| m.load(Ordering::Relaxed))
    }

    pub fn set_mix_gain(&self, mix: usize, gain: f32) -> Result<(), OutOfRange> {
        self.shared
            .mix_gain
            .get(mix)
            .ok_or(OutOfRange)?
            .set(sanitize_gain(gain));
        Ok(())
    }

    pub fn mix_gain(&self, mix: usize) -> Option<f32> {
        self.shared.mix_gain.get(mix).map(AtomicF32::get)
    }

    pub fn set_mix_mute(&self, mix: usize, muted: bool) -> Result<(), OutOfRange> {
        self.shared
            .mix_mute
            .get(mix)
            .ok_or(OutOfRange)?
            .store(muted, Ordering::Relaxed);
        Ok(())
    }

    pub fn mix_muted(&self, mix: usize) -> Option<bool> {
        self.shared
            .mix_mute
            .get(mix)
            .map(|m| m.load(Ordering::Relaxed))
    }

    /// Gain of `channel` inside `mix` (the routing-matrix cell).
    pub fn set_send(&self, mix: usize, channel: usize, gain: f32) -> Result<(), OutOfRange> {
        self.send_cell(mix, channel)?.set(sanitize_gain(gain));
        Ok(())
    }

    pub fn send(&self, mix: usize, channel: usize) -> Option<f32> {
        self.send_cell(mix, channel).ok().map(AtomicF32::get)
    }

    fn send_cell(&self, mix: usize, channel: usize) -> Result<&AtomicF32, OutOfRange> {
        let n = self.shared.channel_count;
        if channel >= n {
            return Err(OutOfRange);
        }
        self.shared.sends.get(mix * n + channel).ok_or(OutOfRange)
    }

    /// Moves balance slider `index`: -1.0 = only channel A, 0.0 = centre, 1.0 = only channel B.
    pub fn set_balance(&self, index: usize, position: f32) -> Result<(), OutOfRange> {
        let position = if position.is_nan() {
            0.0
        } else {
            position.clamp(-1.0, 1.0)
        };
        self.shared
            .balance_position
            .get(index)
            .ok_or(OutOfRange)?
            .set(position);
        Ok(())
    }

    pub fn balance(&self, index: usize) -> Option<f32> {
        self.shared.balance_position.get(index).map(AtomicF32::get)
    }

    /// Highest absolute sample of `channel` (after its effects and fader) since the last call.
    pub fn take_channel_peak(&self, channel: usize) -> Option<f32> {
        self.shared.channel_peak.get(channel).map(|p| p.swap(0.0))
    }

    /// Highest absolute sample of `mix` since the last call.
    pub fn take_mix_peak(&self, mix: usize) -> Option<f32> {
        self.shared.mix_peak.get(mix).map(|p| p.swap(0.0))
    }
}

/// The audio-thread half of the engine.
pub struct Engine {
    shared: Arc<Shared>,
    channel_count: usize,
    mix_count: usize,
    max_block_frames: usize,
    balances: Box<[BalanceSpec]>,
    chains: Vec<Vec<Box<dyn Processor>>>,
    /// One `max_block_frames * FRAME_CHANNELS` region per channel.
    scratch: Vec<f32>,
    targets: Vec<f32>,
    smoothers: Vec<Smoothed>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Result<(Engine, EngineControl), ConfigError> {
        config.validate()?;
        let n = config.channels.len();
        let m = config.mixes.len();
        let shared = Arc::new(Shared {
            channel_count: n,
            channel_gain: atomics(std::iter::repeat_n(1.0, n)),
            channel_mute: flags(n),
            mix_gain: atomics(std::iter::repeat_n(1.0, m)),
            mix_mute: flags(m),
            sends: atomics(
                config
                    .mixes
                    .iter()
                    .flat_map(|mix| mix.sends.iter().copied().map(sanitize_gain)),
            ),
            balance_position: atomics(config.balances.iter().map(|b| b.position.clamp(-1.0, 1.0))),
            channel_peak: atomics(std::iter::repeat_n(0.0, n)),
            mix_peak: atomics(std::iter::repeat_n(0.0, m)),
        });

        let mut engine = Engine {
            shared: Arc::clone(&shared),
            channel_count: n,
            mix_count: m,
            max_block_frames: config.max_block_frames,
            balances: config.balances.clone().into_boxed_slice(),
            chains: (0..n).map(|_| Vec::new()).collect(),
            scratch: vec![0.0; n * config.max_block_frames * FRAME_CHANNELS],
            targets: vec![0.0; n * m],
            smoothers: Vec::with_capacity(n * m),
        };
        engine.compute_targets();
        let sample_rate = config.sample_rate as f32;
        engine.smoothers = engine
            .targets
            .iter()
            .map(|&t| Smoothed::new(t, config.smoothing_ms, sample_rate))
            .collect();

        let control = EngineControl {
            shared,
            channels: config.channels.into(),
            mixes: config.mixes.into_iter().map(|m| m.name).collect(),
            balances: config.balances.into(),
        };
        Ok((engine, control))
    }

    /// Appends an effect to a channel's chain. Call before audio starts: this allocates.
    pub fn push_processor(
        &mut self,
        channel: usize,
        processor: Box<dyn Processor>,
    ) -> Result<(), OutOfRange> {
        self.chains
            .get_mut(channel)
            .ok_or(OutOfRange)?
            .push(processor);
        Ok(())
    }

    /// Total delay of a channel's effect chain, in frames.
    pub fn latency_frames(&self, channel: usize) -> Option<usize> {
        self.chains
            .get(channel)
            .map(|chain| chain.iter().map(|p| p.latency_frames()).sum())
    }

    pub fn channel_count(&self) -> usize {
        self.channel_count
    }

    pub fn mix_count(&self) -> usize {
        self.mix_count
    }

    pub fn max_block_frames(&self) -> usize {
        self.max_block_frames
    }

    pub fn reset(&mut self) {
        for p in self.chains.iter_mut().flatten() {
            p.reset();
        }
    }

    fn compute_targets(&mut self) {
        let n = self.channel_count;
        let s = &self.shared;
        for m in 0..self.mix_count {
            let mix = if s.mix_mute[m].load(Ordering::Relaxed) {
                0.0
            } else {
                s.mix_gain[m].get()
            };
            for c in 0..n {
                let channel = if s.channel_mute[c].load(Ordering::Relaxed) {
                    0.0
                } else {
                    s.channel_gain[c].get()
                };
                self.targets[m * n + c] = s.sends[m * n + c].get() * channel * mix;
            }
        }
        for (i, b) in self.balances.iter().enumerate() {
            let (ga, gb) = balance_gains(s.balance_position[i].get(), b.law);
            self.targets[b.mix * n + b.a] *= ga;
            self.targets[b.mix * n + b.b] *= gb;
        }
    }

    /// Processes one block.
    ///
    /// `inputs` holds one interleaved stereo slice per channel and `outputs` one per mix. The
    /// block length is taken from the first output and capped at `max_block_frames`; missing or
    /// short inputs count as silence, and output samples past the block are zeroed.
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        let frames = outputs
            .first()
            .map_or(0, |o| o.len() / FRAME_CHANNELS)
            .min(self.max_block_frames);
        let samples = frames * FRAME_CHANNELS;
        let region = self.max_block_frames * FRAME_CHANNELS;
        let n = self.channel_count;

        self.compute_targets();

        for c in 0..n {
            let buf = &mut self.scratch[c * region..c * region + samples];
            match inputs.get(c) {
                Some(input) => {
                    let copied = input.len().min(samples);
                    buf[..copied].copy_from_slice(&input[..copied]);
                    buf[copied..].fill(0.0);
                }
                None => buf.fill(0.0),
            }
            for p in &mut self.chains[c] {
                p.process(buf);
            }
            let fader = if self.shared.channel_mute[c].load(Ordering::Relaxed) {
                0.0
            } else {
                self.shared.channel_gain[c].get()
            };
            self.shared.channel_peak[c].fetch_max(peak(buf) * fader);
        }

        for (m, out) in outputs.iter_mut().enumerate() {
            let len = out.len().min(samples);
            out.fill(0.0);
            if m >= self.mix_count {
                continue;
            }
            let out = &mut out[..len];
            for c in 0..n {
                let input = &self.scratch[c * region..c * region + len];
                let index = m * n + c;
                let target = self.targets[index];
                let smoother = &mut self.smoothers[index];
                if smoother.is_settled(target) {
                    if target != 0.0 {
                        for (o, i) in out.iter_mut().zip(input) {
                            *o += i * target;
                        }
                    }
                } else {
                    for (o, i) in out
                        .as_chunks_mut::<FRAME_CHANNELS>()
                        .0
                        .iter_mut()
                        .zip(input.as_chunks::<FRAME_CHANNELS>().0)
                    {
                        let g = smoother.next(target);
                        for (o, i) in o.iter_mut().zip(i) {
                            *o += i * g;
                        }
                    }
                }
            }
            self.shared.mix_peak[m].fetch_max(peak(out));
        }
    }
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0_f32, |m, &x| m.max(x.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: usize = 480;

    fn constant(value: f32) -> Vec<f32> {
        vec![value; FRAMES * FRAME_CHANNELS]
    }

    /// Runs enough blocks for every smoother to settle, returns the last block of each mix.
    fn run(engine: &mut Engine, inputs: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        let mut outs: Vec<Vec<f32>> = (0..engine.mix_count()).map(|_| constant(0.0)).collect();
        for _ in 0..50 {
            let mut out_refs: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
            engine.process(&refs, &mut out_refs);
        }
        outs
    }

    fn sonar() -> (Engine, EngineControl) {
        Engine::new(EngineConfig::sonar_layout(48_000)).unwrap()
    }

    /// Game 0.1, Chat 0.2, Media 0.4, Aux 0.8, Mic 1.6: each mix's sum shows which channels it has.
    fn tagged_inputs() -> Vec<Vec<f32>> {
        [0.1, 0.2, 0.4, 0.8, 1.6].map(constant).to_vec()
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn sonar_layout_routes_channels_to_mixes() {
        let (mut engine, _) = sonar();
        let outs = run(&mut engine, &tagged_inputs());
        assert!(approx(outs[EngineConfig::PERSONAL_MIX][0], 1.5));
        assert!(approx(outs[EngineConfig::STREAM_MIX][0], 3.1));
        assert!(approx(outs[EngineConfig::MIC_MIX][0], 1.6));
    }

    #[test]
    fn channel_gain_and_mute() {
        let (mut engine, control) = sonar();
        control.set_channel_gain(0, 0.5).unwrap();
        control.set_channel_mute(2, true).unwrap();
        let outs = run(&mut engine, &tagged_inputs());
        // 0.05 + 0.2 + 0 + 0.8
        assert!(approx(outs[0][0], 1.05));
    }

    #[test]
    fn balance_fades_the_other_channel_only_in_its_mix() {
        let (mut engine, control) = sonar();
        control.set_balance(0, -1.0).unwrap(); // all Game, no Chat
        let outs = run(&mut engine, &tagged_inputs());
        assert!(approx(outs[EngineConfig::PERSONAL_MIX][0], 1.3));
        assert!(approx(outs[EngineConfig::STREAM_MIX][0], 3.1));
    }

    #[test]
    fn sends_and_mix_mute() {
        let (mut engine, control) = sonar();
        control
            .set_send(EngineConfig::PERSONAL_MIX, 4, 1.0)
            .unwrap(); // sidetone on
        control
            .set_mix_mute(EngineConfig::STREAM_MIX, true)
            .unwrap();
        let outs = run(&mut engine, &tagged_inputs());
        assert!(approx(outs[EngineConfig::PERSONAL_MIX][0], 3.1));
        assert!(approx(outs[EngineConfig::STREAM_MIX][0], 0.0));
    }

    #[test]
    fn gain_changes_are_smoothed() {
        let (mut engine, control) = sonar();
        let inputs = tagged_inputs();
        run(&mut engine, &inputs);
        control.set_channel_mute(0, true).unwrap();
        let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        let mut outs: Vec<Vec<f32>> = (0..3).map(|_| constant(0.0)).collect();
        let mut out_refs: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
        engine.process(&refs, &mut out_refs);
        let first = outs[0][0];
        let last = outs[0][FRAMES * 2 - 1];
        assert!(first > 1.49, "first sample jumped to {first}");
        assert!(
            last < first && last > 1.4,
            "no gradual fade: {first} -> {last}"
        );
    }

    #[test]
    fn peaks_are_reported_and_reset() {
        let (mut engine, control) = sonar();
        run(&mut engine, &tagged_inputs());
        assert!(approx(control.take_channel_peak(3).unwrap(), 0.8));
        assert!(approx(control.take_mix_peak(0).unwrap(), 1.5));
        assert_eq!(control.take_mix_peak(0), Some(0.0));
    }

    #[test]
    fn short_and_missing_inputs_are_silence() {
        let (mut engine, _) = sonar();
        let game = constant(0.1);
        let short_chat = vec![0.2; 10];
        let refs: [&[f32]; 2] = [&game, &short_chat];
        let mut out = constant(9.0);
        let mut big = vec![9.0; FRAMES * 4];
        let mut tiny = vec![9.0; 4];
        engine.process(&refs, &mut [&mut out, &mut big, &mut tiny]);
        assert!(approx(out[0], 0.3));
        assert!(approx(out[FRAMES * 2 - 1], 0.1));
        assert!(approx(big[0], 0.3));
        assert!(big[FRAMES * 2..].iter().all(|&s| s == 0.0));
        // The Mic mix only carries the (missing) mic channel.
        assert_eq!(tiny, vec![0.0; 4]);
    }

    struct Double;
    impl Processor for Double {
        fn process(&mut self, block: &mut [f32]) {
            block.iter_mut().for_each(|s| *s *= 2.0);
        }
        fn latency_frames(&self) -> usize {
            7
        }
    }

    #[test]
    fn processors_run_in_their_channel() {
        let (mut engine, _) = sonar();
        engine.push_processor(1, Box::new(Double)).unwrap();
        engine.push_processor(1, Box::new(Double)).unwrap();
        assert_eq!(engine.latency_frames(1), Some(14));
        let outs = run(&mut engine, &tagged_inputs());
        // 0.1 + 0.8 + 0.4 + 0.8
        assert!(approx(outs[0][0], 2.1));
    }

    #[test]
    fn control_rejects_bad_indices_and_values() {
        let (_, control) = sonar();
        assert_eq!(control.set_channel_gain(99, 1.0), Err(OutOfRange));
        assert_eq!(control.set_send(0, 5, 1.0), Err(OutOfRange));
        assert_eq!(control.set_send(3, 0, 1.0), Err(OutOfRange));
        control.set_channel_gain(0, f32::NAN).unwrap();
        assert_eq!(control.channel_gain(0), Some(0.0));
        control.set_channel_gain(0, 100.0).unwrap();
        assert_eq!(control.channel_gain(0), Some(MAX_GAIN));
    }

    #[test]
    fn config_validation() {
        let mut config = EngineConfig::sonar_layout(48_000);
        config.mixes[1].sends.pop();
        assert!(matches!(
            Engine::new(config).err(),
            Some(ConfigError::SendCount { mix: 1, .. })
        ));
        let mut config = EngineConfig::sonar_layout(48_000);
        config.balances[0].b = 0;
        assert_eq!(
            Engine::new(config).err(),
            Some(ConfigError::BalanceSameChannel { index: 0 })
        );
    }
}
