//! Headphone surround for Mixey.
//!
//! [`Spatializer`] takes a channel's capture in the device's own layout (stereo, 5.1 or 7.1)
//! and places each channel as a virtual speaker around the listener, through a parametric head
//! model ([`head`]) and a few early room reflections. It runs on the capture thread as a
//! [`Downmix`], before the audio reaches the engine, so the engine stays stereo.
//!
//! Switched off, it is a plain downmix: stereo passes through untouched, surround is folded with
//! the usual ITU gains. Switching is a short crossfade.

pub mod head;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mixey_core::param::{AtomicF32, Smoothed};
use mixey_host::{ChannelPosition, Downmix};

use head::{Ear, EarPath, MAX_DELAY, rear_lowpass_coeff};

/// Channels a capture may have; any beyond are ignored.
pub const MAX_CHANNELS: usize = 16;
/// Level of channels without a direction (LFE, unknown) in each ear.
const UNDIRECTED_GAIN: f32 = 0.5;
const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Early reflections of a small room: (delay ms, gain) per ear, unlike between ears so they
/// sound wide.
const ROOM_LEFT: [(f32, f32); 6] = [
    (7.1, 0.32),
    (11.3, -0.26),
    (16.9, 0.22),
    (23.7, 0.18),
    (29.3, -0.14),
    (37.1, 0.10),
];
const ROOM_RIGHT: [(f32, f32); 6] = [
    (8.3, 0.30),
    (12.9, 0.25),
    (17.7, -0.21),
    (21.1, 0.19),
    (31.7, 0.13),
    (35.3, -0.10),
];
/// Room delay line: longer than the latest reflection at 48 kHz.
const ROOM_LINE: usize = 2048;
const ROOM_LOWPASS_HZ: f32 = 5_000.0;

/// What the user sets.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
pub struct SpatialSettings {
    pub enabled: bool,
    /// Early reflections, 0 (dry, very close) to 1 (a room around you).
    pub room: f32,
}

impl Default for SpatialSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            room: 0.35,
        }
    }
}

/// Live control, shared with the capture thread.
#[derive(Debug, Clone)]
pub struct SpatialControl(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    enabled: AtomicBool,
    room: AtomicF32,
    /// Channels the device delivers (reported by the capture thread; 0 until it starts).
    source_channels: AtomicU32,
}

impl SpatialControl {
    pub fn set_enabled(&self, on: bool) {
        self.0.enabled.store(on, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.0.enabled.load(Ordering::Relaxed)
    }

    pub fn set_room(&self, room: f32) {
        self.0.room.set(room.clamp(0.0, 1.0));
    }

    pub fn room(&self) -> f32 {
        self.0.room.get()
    }

    pub fn settings(&self) -> SpatialSettings {
        SpatialSettings {
            enabled: self.enabled(),
            room: self.room(),
        }
    }

    pub fn set(&self, settings: SpatialSettings) {
        self.set_enabled(settings.enabled);
        self.set_room(settings.room);
    }

    /// How many channels the device delivers: 2 means the source is stereo (for example a
    /// cable still set to stereo in Windows), 6 or 8 means real surround. 0 until audio starts.
    pub fn source_channels(&self) -> u32 {
        self.0.source_channels.load(Ordering::Relaxed)
    }
}

/// One input channel placed as a virtual speaker.
#[derive(Clone, Copy)]
struct Speaker {
    /// Directed through the head model, or added straight to both ears.
    directed: bool,
    gain: f32,
    /// Gains into (left, right) when switched off.
    dry: (f32, f32),
    ears: [EarPath; 2],
    /// Filter state per ear: shadow (x1, y1), rear low-pass.
    shadow: [(f32, f32); 2],
    rear_lp: [f32; 2],
    line: [f32; MAX_DELAY * 2],
}

impl Default for Speaker {
    fn default() -> Self {
        Self {
            directed: false,
            gain: 0.0,
            dry: (0.0, 0.0),
            ears: [EarPath::default(); 2],
            shadow: [(0.0, 0.0); 2],
            rear_lp: [0.0; 2],
            line: [0.0; MAX_DELAY * 2],
        }
    }
}

/// Folds a capture into binaural stereo. Create it with [`Spatializer::new`], hand it to the
/// capture stream, and keep the [`SpatialControl`].
pub struct Spatializer {
    sample_rate: f32,
    control: SpatialControl,
    channels: usize,
    speakers: Box<[Speaker; MAX_CHANNELS]>,
    /// Write position shared by every speaker's delay line.
    pos: usize,
    room_line: Box<[f32; ROOM_LINE]>,
    room_pos: usize,
    room_taps: [[(usize, f32); 6]; 2],
    room_lp: [f32; 2],
    room_lp_coeff: f32,
    rear_coeff: f32,
    /// Level normalisation for the layout, so uncorrelated audio on every channel keeps about
    /// the level of one channel (surround on), and the fold does the same (surround off; stereo
    /// is left exactly as it is).
    wet_norm: f32,
    dry_norm: f32,
    mix: Smoothed,
    room_gain: Smoothed,
}

impl Spatializer {
    pub fn new(settings: SpatialSettings, sample_rate: u32) -> (Self, SpatialControl) {
        let control = SpatialControl(Arc::new(Shared {
            enabled: AtomicBool::new(settings.enabled),
            room: AtomicF32::new(settings.room.clamp(0.0, 1.0)),
            source_channels: AtomicU32::new(0),
        }));
        let sr = sample_rate as f32;
        let taps = |list: &[(f32, f32); 6]| {
            list.map(|(ms, g)| (((ms * 0.001 * sr) as usize).min(ROOM_LINE - 1), g))
        };
        let mut spatializer = Self {
            sample_rate: sr,
            control: control.clone(),
            channels: 0,
            speakers: Box::new([Speaker::default(); MAX_CHANNELS]),
            pos: 0,
            room_line: Box::new([0.0; ROOM_LINE]),
            room_pos: 0,
            room_taps: [taps(&ROOM_LEFT), taps(&ROOM_RIGHT)],
            room_lp: [0.0; 2],
            room_lp_coeff: (-2.0 * std::f32::consts::PI * ROOM_LOWPASS_HZ / sr).exp(),
            rear_coeff: rear_lowpass_coeff(sr),
            wet_norm: 1.0,
            dry_norm: 1.0,
            mix: Smoothed::new(if settings.enabled { 1.0 } else { 0.0 }, 20.0, sr),
            room_gain: Smoothed::new(settings.room.clamp(0.0, 1.0), 20.0, sr),
        };
        spatializer.configure(&[ChannelPosition::FrontLeft, ChannelPosition::FrontRight]);
        // Not known until the capture stream reports its layout.
        control.0.source_channels.store(0, Ordering::Relaxed);
        (spatializer, control)
    }

    pub fn control(&self) -> &SpatialControl {
        &self.control
    }

    /// Where each position sits, in degrees (negative is left), given the whole layout: 7.1 has
    /// side and back pairs, 5.1 has one surround pair (marked side or back).
    fn azimuth(position: ChannelPosition, has_side: bool, has_back: bool) -> Option<f32> {
        let both = has_side && has_back;
        let deg = match position {
            ChannelPosition::FrontLeft => -30.0,
            ChannelPosition::FrontRight => 30.0,
            ChannelPosition::FrontCenter => 0.0,
            ChannelPosition::SideLeft if both => -90.0,
            ChannelPosition::SideRight if both => 90.0,
            ChannelPosition::BackLeft if both => -145.0,
            ChannelPosition::BackRight if both => 145.0,
            ChannelPosition::SideLeft | ChannelPosition::BackLeft => -110.0,
            ChannelPosition::SideRight | ChannelPosition::BackRight => 110.0,
            ChannelPosition::BackCenter => 180.0,
            ChannelPosition::Lfe | ChannelPosition::Other => return None,
        };
        Some(f32::to_radians(deg))
    }
}

impl Downmix for Spatializer {
    fn configure(&mut self, positions: &[ChannelPosition]) {
        use ChannelPosition::*;
        let positions = &positions[..positions.len().min(MAX_CHANNELS)];
        let has_side = positions.iter().any(|p| matches!(p, SideLeft | SideRight));
        let has_back = positions.iter().any(|p| matches!(p, BackLeft | BackRight));
        self.channels = positions.len();
        self.control
            .0
            .source_channels
            .store(positions.len() as u32, Ordering::Relaxed);
        for (speaker, &position) in self.speakers.iter_mut().zip(positions) {
            *speaker = Speaker::default();
            speaker.dry = match position {
                FrontLeft => (1.0, 0.0),
                FrontRight => (0.0, 1.0),
                FrontCenter => (SQRT_HALF, SQRT_HALF),
                SideLeft | BackLeft => (SQRT_HALF, 0.0),
                SideRight | BackRight => (0.0, SQRT_HALF),
                BackCenter | Other => (0.5, 0.5),
                Lfe => (0.0, 0.0),
            };
            match Self::azimuth(position, has_side, has_back) {
                Some(az) => {
                    speaker.directed = true;
                    speaker.gain = match position {
                        FrontLeft | FrontRight => 1.0,
                        _ => SQRT_HALF,
                    };
                    speaker.ears = [
                        EarPath::new(az, Ear::Left, self.sample_rate),
                        EarPath::new(az, Ear::Right, self.sample_rate),
                    ];
                }
                None => speaker.gain = UNDIRECTED_GAIN,
            }
        }
        self.room_line.fill(0.0);
        self.room_lp = [0.0; 2];

        let mut wet = [0.0f32; 2];
        let mut dry = [0.0f32; 2];
        for speaker in &self.speakers[..self.channels] {
            dry[0] += speaker.dry.0 * speaker.dry.0;
            dry[1] += speaker.dry.1 * speaker.dry.1;
            let g2 = speaker.gain * speaker.gain;
            if speaker.directed {
                for (ear, w) in wet.iter_mut().enumerate() {
                    *w += g2 * speaker.ears[ear].energy(self.rear_coeff);
                }
            } else {
                wet[0] += g2;
                wet[1] += g2;
            }
        }
        let norm = |e: [f32; 2]| {
            let e = e[0].max(e[1]);
            if e > 0.0 { e.sqrt().recip() } else { 1.0 }
        };
        self.wet_norm = norm(wet);
        self.dry_norm = if self.channels > 2 { norm(dry) } else { 1.0 };
    }

    fn process(&mut self, input: &[f32], out: &mut [f32]) {
        let channels = self.channels.max(1);
        let enabled = if self.control.enabled() { 1.0 } else { 0.0 };
        let room = self.control.room();
        const LINE: usize = MAX_DELAY * 2;
        for (frame, o) in input
            .chunks_exact(channels)
            .zip(out.as_chunks_mut::<2>().0.iter_mut())
        {
            let mix = self.mix.next(enabled);
            let room_gain = self.room_gain.next(room);
            let pos = self.pos;
            let mut dry = [0.0f32; 2];
            let mut wet = [0.0f32; 2];
            let mut room_in = 0.0f32;
            for (speaker, &x) in self.speakers.iter_mut().zip(frame) {
                dry[0] += x * speaker.dry.0;
                dry[1] += x * speaker.dry.1;
                if !speaker.directed {
                    wet[0] += x * speaker.gain;
                    wet[1] += x * speaker.gain;
                    continue;
                }
                speaker.line[pos] = x;
                room_in += x * speaker.gain;
                for ear in 0..2 {
                    let path = &speaker.ears[ear];
                    let read = |delay: f32| {
                        let back = delay.max(0.0);
                        let whole = back as usize;
                        let frac = back - whole as f32;
                        let i0 = (pos + LINE - whole) % LINE;
                        let i1 = (i0 + LINE - 1) % LINE;
                        speaker.line[i0] * (1.0 - frac) + speaker.line[i1] * frac
                    };
                    let mut s = read(path.delay);
                    for &(extra, gain) in &path.echoes {
                        s += gain * read(path.delay + extra);
                    }
                    let (x1, y1) = speaker.shadow[ear];
                    let y = path.b0 * s + path.b1 * x1 - path.a1 * y1;
                    speaker.shadow[ear] = (s, y);
                    let lp = &mut speaker.rear_lp[ear];
                    *lp = y + (*lp - y) * self.rear_coeff;
                    let shaped = y - path.rear_cut * (y - *lp);
                    wet[ear] += shaped * speaker.gain;
                }
            }
            self.pos = (pos + 1) % LINE;

            // Early reflections from the directed speakers' sum.
            self.room_line[self.room_pos] = room_in;
            for (ear, w) in wet.iter_mut().enumerate() {
                let mut r = 0.0;
                for &(delay, gain) in &self.room_taps[ear] {
                    r += gain * self.room_line[(self.room_pos + ROOM_LINE - delay) % ROOM_LINE];
                }
                let lp = &mut self.room_lp[ear];
                *lp = r + (*lp - r) * self.room_lp_coeff;
                *w += *lp * room_gain;
            }
            self.room_pos = (self.room_pos + 1) % ROOM_LINE;

            let (wn, dn) = (self.wet_norm, self.dry_norm);
            o[0] = dry[0] * dn + (wet[0] * wn - dry[0] * dn) * mix;
            o[1] = dry[1] * dn + (wet[1] * wn - dry[1] * dn) * mix;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChannelPosition::*;

    const SR: u32 = 48_000;
    const SURROUND_71: [ChannelPosition; 8] = [
        FrontLeft,
        FrontRight,
        FrontCenter,
        Lfe,
        BackLeft,
        BackRight,
        SideLeft,
        SideRight,
    ];

    /// Runs an impulse on `channel` of `layout` and returns (left, right) responses.
    fn impulse(layout: &[ChannelPosition], channel: usize, room: f32) -> (Vec<f32>, Vec<f32>) {
        let (mut s, _) = Spatializer::new(
            SpatialSettings {
                enabled: true,
                room,
            },
            SR,
        );
        s.configure(layout);
        let frames = 4096;
        let mut input = vec![0.0; frames * layout.len()];
        input[channel] = 1.0;
        let mut out = vec![0.0; frames * 2];
        s.process(&input, &mut out);
        let left = out.iter().step_by(2).copied().collect();
        let right = out.iter().skip(1).step_by(2).copied().collect();
        (left, right)
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum()
    }

    fn onset(x: &[f32]) -> usize {
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        x.iter().position(|v| v.abs() > peak * 0.1).unwrap()
    }

    #[test]
    fn a_left_speaker_reaches_the_left_ear_first_and_louder() {
        let (l, r) = impulse(&SURROUND_71, 6, 0.0); // side left
        assert!(
            onset(&l) + 20 < onset(&r),
            "onsets {} {}",
            onset(&l),
            onset(&r)
        );
        let ild_db = 10.0 * (energy(&l) / energy(&r)).log10();
        assert!(ild_db > 3.0, "ILD {ild_db} dB");
    }

    #[test]
    fn mirrored_speakers_give_mirrored_ears() {
        for (left_ch, right_ch) in [(0, 1), (4, 5), (6, 7)] {
            let (ll, lr) = impulse(&SURROUND_71, left_ch, 0.0);
            let (rl, rr) = impulse(&SURROUND_71, right_ch, 0.0);
            for (a, b) in ll.iter().zip(&rr).chain(lr.iter().zip(&rl)) {
                assert!((a - b).abs() < 1e-5, "channels {left_ch}/{right_ch}");
            }
        }
    }

    #[test]
    fn front_and_back_sound_different() {
        let (front, _) = impulse(&SURROUND_71, 0, 0.0);
        let (back, _) = impulse(&SURROUND_71, 4, 0.0);
        let diff: f32 = front.iter().zip(&back).map(|(a, b)| (a - b).powi(2)).sum();
        assert!(
            diff > 0.1 * energy(&front),
            "front and back responses nearly identical"
        );
    }

    #[test]
    fn switched_off_stereo_passes_through_exactly() {
        let (mut s, _) = Spatializer::new(SpatialSettings::default(), SR);
        let input: Vec<f32> = (0..960)
            .map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5)
            .collect();
        let mut out = vec![0.0; 960];
        s.process(&input, &mut out);
        assert_eq!(input, out);
    }

    #[test]
    fn switched_off_surround_folds_with_itu_gains() {
        let (mut s, _) = Spatializer::new(SpatialSettings::default(), SR);
        s.configure(&SURROUND_71);
        let frame = [1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
        let mut out = [0.0; 2];
        s.process(&frame, &mut out);
        // ITU gains, scaled so each ear's gains have unit power (1 + 3 x 0.5 = 2.5).
        let norm = 2.5f32.sqrt().recip();
        assert!((out[0] - (1.0 + 2.0 * SQRT_HALF) * norm).abs() < 1e-6);
        assert!((out[1] - SQRT_HALF * norm).abs() < 1e-6);
    }

    /// Level of `layout`-channel noise through the spatializer, relative to one channel, in dB
    /// (loudest ear). `correlated`: the same noise on every channel.
    fn surround_level_db(enabled: bool, correlated: bool) -> f32 {
        let frames = 48_000;
        let n = SURROUND_71.len();
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        };
        let mut input = vec![0.0; frames * n];
        for frame in input.chunks_exact_mut(n) {
            let shared = noise();
            for x in frame {
                *x = if correlated { shared } else { noise() };
            }
        }
        let (mut s, _) = Spatializer::new(SpatialSettings { enabled, room: 0.0 }, SR);
        s.configure(&SURROUND_71);
        let mut out = vec![0.0; frames * 2];
        s.process(&input, &mut out);
        let one: f32 = input.iter().step_by(n).skip(4800).map(|v| v * v).sum();
        let ear = |e: usize| -> f32 {
            out.iter()
                .skip(e)
                .step_by(2)
                .skip(4800)
                .map(|v| v * v)
                .sum()
        };
        10.0 * (ear(0).max(ear(1)) / one).log10()
    }

    #[test]
    fn surround_keeps_its_level_on_and_off() {
        for enabled in [false, true] {
            let spread = surround_level_db(enabled, false);
            assert!(
                spread.abs() < 2.0,
                "enabled {enabled}: uncorrelated {spread:.1} dB"
            );
            // The worst case, every channel identical, still stays well short of +10 dB.
            let same = surround_level_db(enabled, true);
            assert!(same < 7.0, "enabled {enabled}: correlated {same:.1} dB");
            println!("enabled {enabled}: uncorrelated {spread:.1} dB, correlated {same:.1} dB");
        }
    }

    #[test]
    fn room_adds_late_energy_only_when_asked() {
        let (dry, _) = impulse(&SURROUND_71, 2, 0.0);
        let (roomy, _) = impulse(&SURROUND_71, 2, 1.0);
        let late = |x: &[f32]| energy(&x[300..2000]);
        assert!(late(&dry) < 1e-8);
        assert!(late(&roomy) > 0.02 * energy(&roomy));
    }

    #[test]
    fn reports_source_channels() {
        let (mut s, control) = Spatializer::new(SpatialSettings::default(), SR);
        assert_eq!(control.source_channels(), 0);
        s.configure(&SURROUND_71);
        assert_eq!(control.source_channels(), 8);
    }

    #[test]
    fn stereo_music_keeps_roughly_its_level() {
        // Uncorrelated noise on both channels, like wide stereo music.
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        };
        let input: Vec<f32> = (0..48_000 * 2).map(|_| noise()).collect();
        let (mut s, _) = Spatializer::new(
            SpatialSettings {
                enabled: true,
                room: 0.35,
            },
            SR,
        );
        let mut out = vec![0.0; input.len()];
        s.process(&input, &mut out);
        let db = 10.0 * (energy(&out[4800..]) / energy(&input[4800..])).log10();
        assert!(db.abs() < 3.0, "level change {db:.1} dB");
    }

    #[test]
    #[ignore]
    fn measure_cpu() {
        let (mut s, _) = Spatializer::new(
            SpatialSettings {
                enabled: true,
                room: 0.5,
            },
            SR,
        );
        s.configure(&SURROUND_71);
        let input: Vec<f32> = (0..480 * 8).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut out = vec![0.0; 960];
        let blocks = 2000; // 20 s of audio
        let start = std::time::Instant::now();
        for _ in 0..blocks {
            s.process(&input, &mut out);
        }
        let used = start.elapsed().as_secs_f64() / (blocks as f64 * 0.01);
        println!("7.1 spatializer: {:.2}% of one core", used * 100.0);
    }
}
