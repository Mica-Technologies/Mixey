//! Clock-drift correction between audio devices.
//!
//! Every audio device runs on its own clock, and two "48 kHz" clocks differ by up to a few hundred
//! parts per million. Left alone, a ring buffer between them slowly fills up or runs dry, which
//! ends in a click every few minutes. [`DriftReader`] sits on the reading side of a ring buffer
//! and resamples by a ratio very close to 1, steering it so the buffer stays at a target fill.
//!
//! The resampler is a 64-tap Kaiser-windowed sinc with 1024 interpolated phases. A short
//! polynomial interpolator is not good enough here: its treble loss depends on the fractional
//! position, and at a drift of 100 ppm that position sweeps about five times a second, which turns
//! into an audible tremolo on cymbals (about -1 dB at 12 kHz, -3 dB at 16 kHz). The windowed sinc
//! is flat to within 0.01 dB up to 18 kHz at every phase.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use mixey_core::FRAME_CHANNELS;
use mixey_core::param::AtomicF32;
use rtrb::Consumer;

/// Taps per output sample (32 on each side).
const TAPS: usize = 64;
const HALF: usize = TAPS / 2;
const PHASES: usize = 1024;
/// Filter cutoff as a fraction of Nyquist (22.08 kHz at 48 kHz).
const CUTOFF: f64 = 0.92;
const KAISER_BETA: f64 = 8.6;

/// Largest ratio correction the controller may apply: 2000 ppm.
const MAX_CORRECTION: f64 = 2e-3;
// PI controller on the fill error.
//
// The error is the time-weighted mean fill over half-second windows, then smoothed across
// windows with a 4 s time constant. Packet delivery and irregular pull sizes make the raw fill a
// sawtooth whose window means still beat by +-100 frames or more; feeding that straight into
// the proportional term wobbles the ratio by hundreds of ppm.
//
// Clock offsets are constant, so the loop can be slow. With fs = 48 kHz it is
//   s^2 + fs*KP*s + fs*KI = 0  ->  natural frequency 0.05 rad/s, damping 0.9,
// settling on a new offset in about a minute and a half. A 200 ppm offset moves the fill by under
// 10 frames per second, so the buffer never comes close to running out meanwhile.
/// Proportional gain per frame of smoothed fill error.
const KP: f64 = 1.9e-6;
/// Integral gain per frame of error, per second of audio.
const KI: f64 = 5.2e-8;
/// Length of a fill-measuring window, in seconds.
const WINDOW_SECONDS: f64 = 0.5;
/// Time constant of the smoothing across windows, in seconds.
const ERROR_SMOOTHING_SECONDS: f64 = 4.0;

struct SincTable {
    /// `(PHASES + 1) * TAPS` coefficients; phase `p` covers fractional offset `p / PHASES`.
    coeffs: Vec<f32>,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x / 2.0;
    for k in 1..50 {
        term *= (half / k as f64) * (half / k as f64);
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

fn sinc_table() -> &'static SincTable {
    static TABLE: OnceLock<SincTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut coeffs = vec![0.0f32; (PHASES + 1) * TAPS];
        let i0_beta = bessel_i0(KAISER_BETA);
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row = &mut coeffs[p * TAPS..(p + 1) * TAPS];
            let mut taps = [0.0f64; TAPS];
            for (k, tap) in taps.iter_mut().enumerate() {
                // Tap k reads input frame (i - HALF + 1 + k); its distance from the output point.
                let x = (k as f64 - (HALF as f64 - 1.0)) - frac;
                let sinc = if x.abs() < 1e-12 {
                    1.0
                } else {
                    let a = std::f64::consts::PI * CUTOFF * x;
                    a.sin() / a
                };
                let r = x / HALF as f64;
                let window = if r.abs() >= 1.0 {
                    0.0
                } else {
                    bessel_i0(KAISER_BETA * (1.0 - r * r).sqrt()) / i0_beta
                };
                *tap = CUTOFF * sinc * window;
            }
            let sum: f64 = taps.iter().sum();
            for (out, tap) in row.iter_mut().zip(taps) {
                *out = (tap / sum) as f32;
            }
        }
        SincTable { coeffs }
    })
}

/// Counters the control side can read while audio runs.
#[derive(Debug, Default)]
pub struct DriftStats {
    /// Times the reader ran dry while playing (a glitch, or a source that went idle).
    pub underruns: AtomicU64,
    /// Frames thrown away because the source ran far ahead.
    pub dropped_frames: AtomicU64,
    /// Current correction in parts per million (positive = reading faster than nominal).
    pub correction_ppm: AtomicF32,
    /// Frames waiting between the writer and the output point.
    pub fill_frames: AtomicF32,
}

impl DriftStats {
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    pub fn correction_ppm(&self) -> f32 {
        self.correction_ppm.get()
    }

    pub fn fill_frames(&self) -> f32 {
        self.fill_frames.get()
    }
}

/// Reads interleaved stereo from a ring buffer at whatever pace the caller needs, resampling
/// slightly to keep the buffer at `target_frames`.
///
/// It starts silent and *primes* until the target fill is reached, so start-up and an idle
/// source that resumes play cleanly. `read` never allocates.
pub struct DriftReader {
    consumer: Consumer<f32>,
    table: &'static SincTable,
    target: f64,
    /// Local copy of input frames; `frames[0]` is the oldest one still needed.
    buf: Vec<[f32; FRAME_CHANNELS]>,
    len: usize,
    /// Output point, in frames from `buf[0]` (integer part = tap centre, see the table).
    pos: f64,
    playing: bool,
    ratio: f64,
    integral: f64,
    window_fill: f64,
    window_frames: usize,
    smoothed_error: f64,
    sample_rate: f64,
    stats: Arc<DriftStats>,
}

impl DriftReader {
    /// `target_frames` is the steady-state fill. It must exceed the jitter of the writer and the
    /// reader (one device period of each, typically 10 ms = 480 frames).
    pub fn new(consumer: Consumer<f32>, target_frames: usize, sample_rate: u32) -> Self {
        let capacity = (target_frames * 8).max(4096) + TAPS * 2;
        Self {
            consumer,
            table: sinc_table(),
            target: target_frames as f64,
            buf: vec![[0.0; FRAME_CHANNELS]; capacity],
            len: 0,
            pos: 0.0,
            playing: false,
            ratio: 1.0,
            integral: 0.0,
            window_fill: 0.0,
            window_frames: 0,
            smoothed_error: 0.0,
            sample_rate: sample_rate as f64,
            stats: Arc::new(DriftStats::default()),
        }
    }

    pub fn stats(&self) -> Arc<DriftStats> {
        Arc::clone(&self.stats)
    }

    /// Delay of the filter itself, in frames (on top of the buffer fill).
    pub const FILTER_DELAY_FRAMES: usize = HALF;

    /// Frames queued between the writer and the output point.
    fn fill(&self) -> f64 {
        (self.len as f64 - self.pos) + (self.consumer.slots() / FRAME_CHANNELS) as f64
    }

    /// Moves everything the ring buffer holds into `buf`, as far as it fits.
    fn pull(&mut self) {
        // Keep only what the filter still needs to the left of the output point.
        let keep_from = (self.pos.floor() as usize).saturating_sub(HALF);
        if keep_from > 0 {
            self.buf.copy_within(keep_from..self.len, 0);
            self.len -= keep_from;
            self.pos -= keep_from as f64;
        }
        let room = self.buf.len() - self.len;
        let available = self.consumer.slots() / FRAME_CHANNELS;
        let frames = room.min(available);
        if frames == 0 {
            return;
        }
        if let Ok(chunk) = self.consumer.read_chunk(frames * FRAME_CHANNELS) {
            let (a, b) = chunk.as_slices();
            let mut samples = a.iter().chain(b);
            for frame in &mut self.buf[self.len..self.len + frames] {
                for s in frame.iter_mut() {
                    *s = *samples.next().unwrap_or(&0.0);
                }
            }
            chunk.commit_all();
            self.len += frames;
        }
    }

    /// Throws away audio if the writer ran far ahead (a stall on the reading side).
    fn trim_excess(&mut self) {
        let fill = self.fill();
        if fill <= self.target * 6.0 {
            return;
        }
        let excess = (fill - self.target) as usize;
        let from_ring = excess.min(self.consumer.slots() / FRAME_CHANNELS);
        if from_ring > 0
            && let Ok(chunk) = self.consumer.read_chunk(from_ring * FRAME_CHANNELS)
        {
            chunk.commit_all();
        }
        let from_local = (excess - from_ring).min((self.len as f64 - self.pos) as usize);
        self.pos += from_local as f64;
        self.stats
            .dropped_frames
            .fetch_add((from_ring + from_local) as u64, Ordering::Relaxed);
    }

    /// While not playing: discards the oldest audio so that `keep` frames remain, all in `buf`.
    fn keep_newest(&mut self, keep: usize) {
        let ring = self.consumer.slots() / FRAME_CHANNELS;
        let total = self.len + ring;
        if total > keep {
            let mut drop = total - keep;
            let from_local = drop.min(self.len);
            self.buf.copy_within(from_local..self.len, 0);
            self.len -= from_local;
            drop -= from_local;
            // Not counted as dropped: nothing has played yet, so nothing audible is lost.
            if drop > 0
                && let Ok(chunk) = self.consumer.read_chunk(drop * FRAME_CHANNELS)
            {
                chunk.commit_all();
            }
        }
        self.pos = 0.0;
        self.pull();
    }

    /// Fills `out` (interleaved stereo).
    pub fn read(&mut self, out: &mut [f32]) {
        self.pull();
        self.trim_excess();
        let frames = out.len() / FRAME_CHANNELS;

        if !self.playing {
            if self.fill() >= self.target + (frames + HALF) as f64 {
                // The writer usually starts before the first read, so far more than needed may
                // be waiting; that backlog would become extra latency the controller drains for
                // a minute at its maximum rate. Keep what the steady state holds: the target
                // after this read, plus this read, plus the filter's history.
                self.keep_newest(self.target as usize + frames + HALF);
                // Start with a full filter history to the left of the output point.
                self.playing = true;
                self.pos = (HALF - 1) as f64;
                // Keep the learned clock offset (the integral); restart the window.
                self.ratio = 1.0 + self.integral;
                self.window_fill = 0.0;
                self.window_frames = 0;
                self.smoothed_error = 0.0;
            } else {
                out.fill(0.0);
                return;
            }
        }

        for (n, frame) in out
            .as_chunks_mut::<FRAME_CHANNELS>()
            .0
            .iter_mut()
            .enumerate()
        {
            let i = self.pos.floor() as usize;
            if i + HALF >= self.len {
                self.pull();
            }
            let i = self.pos.floor() as usize;
            if i + HALF >= self.len {
                // Ran dry: silence for the rest, then prime again.
                for rest in &mut out[n * FRAME_CHANNELS..] {
                    *rest = 0.0;
                }
                self.playing = false;
                self.stats.underruns.fetch_add(1, Ordering::Relaxed);
                return;
            }
            let frac = self.pos - i as f64;
            let phase_pos = frac * PHASES as f64;
            let phase = phase_pos.floor() as usize;
            let mix = (phase_pos - phase as f64) as f32;
            let row_a = &self.table.coeffs[phase * TAPS..(phase + 1) * TAPS];
            let row_b = &self.table.coeffs[(phase + 1) * TAPS..(phase + 2) * TAPS];
            let first = i + 1 - HALF;
            let mut acc = [0.0f32; FRAME_CHANNELS];
            for k in 0..TAPS {
                let c = row_a[k] + (row_b[k] - row_a[k]) * mix;
                let input = &self.buf[first + k];
                for ch in 0..FRAME_CHANNELS {
                    acc[ch] += input[ch] * c;
                }
            }
            frame.copy_from_slice(&acc);
            self.pos += self.ratio;
        }

        self.steer(frames);
    }

    /// Accumulates the fill after `frames` output frames; at the end of each window, updates
    /// the ratio from the window's mean fill error.
    fn steer(&mut self, frames: usize) {
        let fill = self.fill();
        self.window_fill += fill * frames as f64;
        self.window_frames += frames;
        self.stats.fill_frames.set(fill as f32);
        let window = (WINDOW_SECONDS * self.sample_rate) as usize;
        if self.window_frames < window {
            return;
        }
        let raw_error = self.window_fill / self.window_frames as f64 - self.target;
        let seconds = self.window_frames as f64 / self.sample_rate;
        let alpha = (seconds / ERROR_SMOOTHING_SECONDS).min(1.0);
        self.smoothed_error += (raw_error - self.smoothed_error) * alpha;
        let error = self.smoothed_error;
        self.window_fill = 0.0;
        self.window_frames = 0;
        self.integral =
            (self.integral + KI * error * seconds).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let correction = (KP * error + self.integral).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.ratio = 1.0 + correction;
        self.stats.correction_ppm.set((correction * 1e6) as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    const SR: u32 = 48_000;

    struct Run {
        out: Vec<f32>,
        reader: DriftReader,
        /// Lowest and highest correction seen in the last half of the run, in ppm.
        correction_range: (f32, f32),
    }

    /// Simulates a writer on a clock `ppm` faster than the reader, delivering whole packets,
    /// while the reader pulls irregular buffer sizes.
    fn simulate(ppm: f64, seconds: f64, freq: f64, packet: usize, pulls: &[usize]) -> Run {
        simulate_with_target(960, ppm, seconds, freq, packet, pulls)
    }

    fn simulate_with_target(
        target: usize,
        ppm: f64,
        seconds: f64,
        freq: f64,
        packet: usize,
        pulls: &[usize],
    ) -> Run {
        let (mut producer, consumer) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        let mut reader = DriftReader::new(consumer, target, SR);
        let writer_rate = SR as f64 * (1.0 + ppm * 1e-6);
        let mut written = 0usize;
        let mut read = 0usize;
        let mut out = Vec::new();
        let mut pull_index = 0;
        let mut range = (f32::MAX, f32::MIN);
        let total = (seconds * SR as f64) as usize;
        let mut buf = vec![0.0f32; 4096 * FRAME_CHANNELS];
        while read < total {
            // Writer catches up to "now" (the reader's frame count, on the writer's clock),
            // one whole packet at a time.
            let now_on_writer = (read as f64 * writer_rate / SR as f64) as usize;
            while written + packet <= now_on_writer + packet {
                let packet_samples: Vec<f32> = (written..written + packet)
                    .flat_map(|n| {
                        let t = n as f64 / writer_rate;
                        let v = (2.0 * std::f64::consts::PI * freq * t).sin() as f32 * 0.5;
                        [v, v]
                    })
                    .collect();
                producer.push_entire_slice(&packet_samples).unwrap();
                written += packet;
            }
            let n = pulls[pull_index % pulls.len()];
            pull_index += 1;
            let slice = &mut buf[..n * FRAME_CHANNELS];
            reader.read(slice);
            out.extend_from_slice(slice);
            read += n;
            if read > total * 2 / 3 {
                let c = reader.stats().correction_ppm();
                range = (range.0.min(c), range.1.max(c));
            }
        }
        Run {
            out,
            reader,
            correction_range: range,
        }
    }

    /// RMS level in dB of each 20 ms window of the left channel. (RMS, not peak: a 12 kHz sine
    /// has only four samples per cycle, so its sample peak swings 3 dB with phase.)
    fn window_rms_db(signal: &[f32]) -> Vec<f32> {
        signal
            .as_chunks::<{ 960 * FRAME_CHANNELS }>()
            .0
            .iter()
            .map(|w| {
                let power = w.iter().step_by(2).map(|s| s * s).sum::<f32>() / 960.0;
                10.0 * power.max(1e-18).log10()
            })
            .collect()
    }

    #[test]
    fn treble_has_no_tremolo_under_drift() {
        for freq in [12_000.0, 16_000.0] {
            for ppm in [100.0, -100.0] {
                let run = simulate(ppm, 20.0, freq, 480, &[441, 480, 512, 333]);
                // Skip priming.
                let levels = window_rms_db(&run.out[2 * SR as usize * FRAME_CHANNELS..]);
                let max = levels.iter().cloned().fold(f32::MIN, f32::max);
                let min = levels.iter().cloned().fold(f32::MAX, f32::min);
                assert!(
                    max - min < 0.2,
                    "{freq} Hz at {ppm} ppm: envelope ripple {:.3} dB",
                    max - min
                );
                // A 0.5-amplitude sine has an RMS of -9.03 dBFS.
                assert!((max + 9.03).abs() < 0.2, "{freq} Hz: level {max}");
                assert_eq!(run.reader.stats().underruns(), 0);
            }
        }
    }

    #[test]
    fn bursty_delivery_at_200_ppm_stays_locked() {
        for ppm in [200.0, -200.0] {
            let run = simulate(ppm, 300.0, 1_000.0, 480, &[441, 480, 512, 333, 1024, 96]);
            let stats = run.reader.stats();
            assert_eq!(stats.underruns(), 0, "{ppm} ppm");
            assert_eq!(stats.dropped_frames(), 0, "{ppm} ppm");
            let fill = stats.fill_frames();
            assert!((400.0..2_000.0).contains(&fill), "{ppm} ppm: fill {fill}");
            // Over the last 100 s the correction must sit on the clock offset, in a narrow band
            // (wide swings would be audible as pitch wobble).
            let (low, high) = run.correction_range;
            println!("{ppm} ppm: correction {low:.1} .. {high:.1} ppm, fill {fill:.0}");
            assert!(
                low > ppm as f32 - 60.0 && high < ppm as f32 + 60.0,
                "{ppm} ppm: correction ranged {low:.1} .. {high:.1}"
            );
        }
    }

    #[test]
    fn low_latency_target_holds_with_10_ms_packets() {
        // Low-latency mode: a 15 ms target, 10 ms device packets, and the pump pulling 10 ms
        // engine blocks (or a device's own odd sizes). A 10 ms target underruns here when the
        // packet and pull phases slide past each other.
        for pulls in [&[480][..], &[441, 480, 512]] {
            for ppm in [150.0, -150.0] {
                let run = simulate_with_target(720, ppm, 120.0, 1_000.0, 480, pulls);
                let stats = run.reader.stats();
                assert_eq!(stats.underruns(), 0, "{ppm} ppm, pulls {pulls:?}");
                assert_eq!(stats.dropped_frames(), 0, "{ppm} ppm, pulls {pulls:?}");
                let fill = stats.fill_frames();
                assert!(fill < 1_500.0, "{ppm} ppm: fill {fill} (latency crept up)");
            }
        }
    }

    #[test]
    fn primes_before_playing_and_recovers_after_starving() {
        let (mut producer, consumer) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        let mut reader = DriftReader::new(consumer, 960, SR);
        let mut out = vec![1.0f32; 480 * FRAME_CHANNELS];
        reader.read(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(reader.stats().underruns(), 0, "priming is not an underrun");

        producer
            .push_entire_slice(&vec![0.25; 2_000 * FRAME_CHANNELS])
            .unwrap();
        reader.read(&mut out);
        let tail = &out[200 * FRAME_CHANNELS..];
        assert!(
            tail.iter().all(|&s| (s - 0.25).abs() < 1e-3),
            "plays once primed"
        );

        // Starve it: reads drain the buffer, then it goes silent and counts one underrun.
        for _ in 0..10 {
            reader.read(&mut out);
        }
        assert_eq!(reader.stats().underruns(), 1);
        assert!(out.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn backlog_before_the_first_read_is_not_kept_as_latency() {
        let (mut producer, consumer) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        let mut reader = DriftReader::new(consumer, 960, SR);
        // The capture device ran for 80 ms before playback asked for anything.
        producer
            .push_entire_slice(&vec![0.1; 3_840 * FRAME_CHANNELS])
            .unwrap();
        let packet = vec![0.1f32; 480 * FRAME_CHANNELS];
        let mut out = vec![0.0f32; 480 * FRAME_CHANNELS];
        reader.read(&mut out);
        let start_fill = reader.stats().fill_frames();
        assert!(start_fill < 1_100.0, "started with fill {start_fill}");
        // Then both run at the same rate for 20 s: no correction needed.
        for _ in 0..2_000 {
            producer.push_entire_slice(&packet).unwrap();
            reader.read(&mut out);
        }
        let correction = reader.stats().correction_ppm();
        assert!(correction.abs() < 100.0, "correction {correction} ppm");
        assert_eq!(reader.stats().underruns(), 0);
        assert_eq!(reader.stats().dropped_frames(), 0);
    }

    #[test]
    fn far_ahead_writer_is_trimmed() {
        let (mut producer, consumer) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
        let mut reader = DriftReader::new(consumer, 480, SR);
        producer
            .push_entire_slice(&vec![0.1; 20_000 * FRAME_CHANNELS])
            .unwrap();
        let mut out = vec![0.0f32; 480 * FRAME_CHANNELS];
        reader.read(&mut out);
        assert!(reader.stats().dropped_frames() > 10_000);
        assert!(reader.stats().fill_frames() < 3_000.0);
    }

    #[test]
    fn sinc_phases_have_unity_dc_gain() {
        let table = sinc_table();
        for p in [0, 1, PHASES / 2, PHASES] {
            let sum: f32 = table.coeffs[p * TAPS..(p + 1) * TAPS].iter().sum();
            assert!((sum - 1.0).abs() < 1e-5);
        }
    }
}
