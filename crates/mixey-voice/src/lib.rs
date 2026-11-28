//! Mixey's voice changer, a mic-channel effect:
//!
//! - **Pitch and formant shift** through Signalsmith Stretch. Formants are preserved by default,
//!   so a deeper or higher voice still sounds like a person; switching that off gives the
//!   "chipmunk" sound.
//! - **Robot:** ring modulation.
//! - **Radio:** telephone-band filter plus saturation.
//! - **Echo:** feedback delay.
//!
//! [`VoiceStyle`] names ready-made combinations; [`VoiceControl`] changes the effect while audio
//! runs (for example, `voice deep` in `mixey run`).

pub mod stretch;

use std::f32::consts::TAU;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mixey_core::param::AtomicF32;
use mixey_core::{FRAME_CHANNELS, Processor};
use mixey_dsp::{BiquadCoeffs, BiquadState, FilterKind};

use stretch::Stretch;

/// Analysis window of the pitch shifter: about 43 ms at 48 kHz, long enough for low voices.
const STRETCH_BLOCK: usize = 2048;
/// Hop between analysis windows.
const STRETCH_INTERVAL: usize = 512;
/// Longest echo delay.
const MAX_ECHO_MS: f32 = 1_000.0;
/// Frames processed per internal chunk (scratch buffers are this long).
const CHUNK: usize = 1024;

/// What the voice changer does. The neutral default changes nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VoiceSettings {
    pub enabled: bool,
    /// Pitch shift in semitones (-24 .. 24); 12 is one octave.
    pub pitch_semitones: f32,
    /// Extra formant shift in semitones (-12 .. 12): negative sounds bigger, positive smaller.
    pub formant_semitones: f32,
    /// Keep formants in place while the pitch moves (natural). Off gives the chipmunk sound.
    pub preserve_formants: bool,
    /// Ring-modulation carrier in Hz (0 = off). 30-100 Hz sounds robotic.
    pub ring_hz: f32,
    /// How much of the ring-modulated signal to use (0 .. 1).
    pub ring_mix: f32,
    /// Telephone-band filter (300 Hz - 3.4 kHz).
    pub radio: bool,
    /// Saturation (0 .. 1).
    pub drive: f32,
    /// Echo delay in ms (0 = off).
    pub echo_ms: f32,
    /// Echo feedback (0 .. 0.9).
    pub echo_feedback: f32,
    /// Echo level (0 .. 1).
    pub echo_mix: f32,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            pitch_semitones: 0.0,
            formant_semitones: 0.0,
            preserve_formants: true,
            ring_hz: 0.0,
            ring_mix: 0.0,
            radio: false,
            drive: 0.0,
            echo_ms: 0.0,
            echo_feedback: 0.0,
            echo_mix: 0.0,
        }
    }
}

impl VoiceSettings {
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Whether the pitch shifter is needed (it adds delay).
    pub fn shifts_pitch(&self) -> bool {
        self.pitch_semitones.abs() > 0.01
            || self.formant_semitones.abs() > 0.01
            || !self.preserve_formants
    }

    fn sanitized(mut self) -> Self {
        let clean = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
        self.pitch_semitones = clean(self.pitch_semitones, -24.0, 24.0);
        self.formant_semitones = clean(self.formant_semitones, -12.0, 12.0);
        self.ring_hz = clean(self.ring_hz, 0.0, 2_000.0);
        self.ring_mix = clean(self.ring_mix, 0.0, 1.0);
        self.drive = clean(self.drive, 0.0, 1.0);
        self.echo_ms = clean(self.echo_ms, 0.0, MAX_ECHO_MS);
        self.echo_feedback = clean(self.echo_feedback, 0.0, 0.9);
        self.echo_mix = clean(self.echo_mix, 0.0, 1.0);
        self
    }
}

/// Ready-made voices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum VoiceStyle {
    Deep,
    Higher,
    Chipmunk,
    Monster,
    Robot,
    Radio,
    Cave,
}

impl VoiceStyle {
    pub const ALL: [VoiceStyle; 7] = [
        Self::Deep,
        Self::Higher,
        Self::Chipmunk,
        Self::Monster,
        Self::Robot,
        Self::Radio,
        Self::Cave,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Deep => "deep",
            Self::Higher => "higher",
            Self::Chipmunk => "chipmunk",
            Self::Monster => "monster",
            Self::Robot => "robot",
            Self::Radio => "radio",
            Self::Cave => "cave",
        }
    }

    pub fn settings(self) -> VoiceSettings {
        let base = VoiceSettings::default();
        match self {
            Self::Deep => VoiceSettings {
                pitch_semitones: -5.0,
                formant_semitones: -2.0,
                ..base
            },
            Self::Higher => VoiceSettings {
                pitch_semitones: 4.0,
                formant_semitones: 2.0,
                ..base
            },
            Self::Chipmunk => VoiceSettings {
                pitch_semitones: 7.0,
                preserve_formants: false,
                ..base
            },
            Self::Monster => VoiceSettings {
                pitch_semitones: -9.0,
                formant_semitones: -4.0,
                drive: 0.35,
                ..base
            },
            Self::Robot => VoiceSettings {
                ring_hz: 55.0,
                ring_mix: 1.0,
                drive: 0.1,
                ..base
            },
            Self::Radio => VoiceSettings {
                radio: true,
                drive: 0.4,
                ..base
            },
            Self::Cave => VoiceSettings {
                echo_ms: 180.0,
                echo_feedback: 0.45,
                echo_mix: 0.35,
                ..base
            },
        }
    }
}

impl fmt::Display for VoiceStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for VoiceStyle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|style| style.name().eq_ignore_ascii_case(s))
            .ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|s| s.name()).collect();
                format!("unknown voice {s:?} (voices: {})", names.join(", "))
            })
    }
}

/// A voice as written in a preset: an optional style, with any field overriding it.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(deny_unknown_fields))]
pub struct VoiceSpec {
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub style: Option<VoiceStyle>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub enabled: Option<bool>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub pitch_semitones: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub formant_semitones: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub preserve_formants: Option<bool>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub ring_hz: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub ring_mix: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub radio: Option<bool>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub drive: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub echo_ms: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub echo_feedback: Option<f32>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub echo_mix: Option<f32>,
}

impl VoiceSpec {
    pub fn resolve(&self) -> VoiceSettings {
        let base = self.style.map(VoiceStyle::settings).unwrap_or_default();
        VoiceSettings {
            enabled: self.enabled.unwrap_or(base.enabled),
            pitch_semitones: self.pitch_semitones.unwrap_or(base.pitch_semitones),
            formant_semitones: self.formant_semitones.unwrap_or(base.formant_semitones),
            preserve_formants: self.preserve_formants.unwrap_or(base.preserve_formants),
            ring_hz: self.ring_hz.unwrap_or(base.ring_hz),
            ring_mix: self.ring_mix.unwrap_or(base.ring_mix),
            radio: self.radio.unwrap_or(base.radio),
            drive: self.drive.unwrap_or(base.drive),
            echo_ms: self.echo_ms.unwrap_or(base.echo_ms),
            echo_feedback: self.echo_feedback.unwrap_or(base.echo_feedback),
            echo_mix: self.echo_mix.unwrap_or(base.echo_mix),
        }
    }
}

#[derive(Default)]
struct Shared {
    enabled: AtomicBool,
    pitch: AtomicF32,
    formant: AtomicF32,
    preserve: AtomicBool,
    ring_hz: AtomicF32,
    ring_mix: AtomicF32,
    radio: AtomicBool,
    drive: AtomicF32,
    echo_ms: AtomicF32,
    echo_feedback: AtomicF32,
    echo_mix: AtomicF32,
    version: AtomicU64,
}

/// Thread-safe handle for changing the voice while audio runs. Cheap to clone.
#[derive(Clone)]
pub struct VoiceControl {
    shared: Arc<Shared>,
}

impl VoiceControl {
    pub fn apply(&self, settings: &VoiceSettings) {
        let s = settings.sanitized();
        let v = &self.shared;
        v.pitch.set(s.pitch_semitones);
        v.formant.set(s.formant_semitones);
        v.preserve.store(s.preserve_formants, Ordering::Relaxed);
        v.ring_hz.set(s.ring_hz);
        v.ring_mix.set(s.ring_mix);
        v.radio.store(s.radio, Ordering::Relaxed);
        v.drive.set(s.drive);
        v.echo_ms.set(s.echo_ms);
        v.echo_feedback.set(s.echo_feedback);
        v.echo_mix.set(s.echo_mix);
        v.enabled.store(s.enabled, Ordering::Relaxed);
        v.version.fetch_add(1, Ordering::Release);
    }

    pub fn settings(&self) -> VoiceSettings {
        let v = &self.shared;
        VoiceSettings {
            enabled: v.enabled.load(Ordering::Relaxed),
            pitch_semitones: v.pitch.get(),
            formant_semitones: v.formant.get(),
            preserve_formants: v.preserve.load(Ordering::Relaxed),
            ring_hz: v.ring_hz.get(),
            ring_mix: v.ring_mix.get(),
            radio: v.radio.load(Ordering::Relaxed),
            drive: v.drive.get(),
            echo_ms: v.echo_ms.get(),
            echo_feedback: v.echo_feedback.get(),
            echo_mix: v.echo_mix.get(),
        }
    }
}

/// The voice changer as a channel effect. Works on the mono downmix and writes it to both sides.
pub struct VoiceChanger {
    shared: Arc<Shared>,
    seen_version: u64,
    settings: VoiceSettings,
    sample_rate: f32,
    stretch: Stretch,
    stretch_active: bool,
    mono_in: Vec<f32>,
    mono_out: Vec<f32>,
    ring_phase: f32,
    radio_coeffs: [BiquadCoeffs; 4],
    radio_states: [BiquadState; 4],
    echo: Vec<f32>,
    echo_pos: usize,
}

impl VoiceChanger {
    /// Returns `None` if the pitch shifter could not be created.
    pub fn new(settings: &VoiceSettings, sample_rate: u32) -> Option<(Self, VoiceControl)> {
        let shared = Arc::new(Shared::default());
        let control = VoiceControl {
            shared: Arc::clone(&shared),
        };
        control.apply(settings);
        let sr = sample_rate as f32;
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let hp = BiquadCoeffs::design(FilterKind::HighPass, 300.0, q, 0.0, sr);
        let lp = BiquadCoeffs::design(FilterKind::LowPass, 3_400.0, q, 0.0, sr);
        let mut changer = Self {
            shared,
            seen_version: u64::MAX,
            settings: VoiceSettings::off(),
            sample_rate: sr,
            stretch: Stretch::new(STRETCH_BLOCK, STRETCH_INTERVAL)?,
            stretch_active: false,
            mono_in: vec![0.0; CHUNK],
            mono_out: vec![0.0; CHUNK],
            ring_phase: 0.0,
            // Two of each for a steeper (4th-order) telephone band.
            radio_coeffs: [hp, hp, lp, lp],
            radio_states: [BiquadState::default(); 4],
            echo: vec![0.0; (MAX_ECHO_MS * 0.001 * sr) as usize + 1],
            echo_pos: 0,
        };
        changer.refresh();
        Some((changer, control))
    }

    /// Delay the pitch shifter adds while it is in use, in frames.
    pub fn shifter_latency(&self) -> usize {
        self.stretch.latency()
    }

    fn refresh(&mut self) {
        let version = self.shared.version.load(Ordering::Acquire);
        if version == self.seen_version {
            return;
        }
        self.seen_version = version;
        let control = VoiceControl {
            shared: Arc::clone(&self.shared),
        };
        let settings = control.settings();
        let shifts = settings.enabled && settings.shifts_pitch();
        if shifts {
            self.stretch
                .set_transpose_semitones(settings.pitch_semitones, 0.0);
            self.stretch
                .set_formant_semitones(settings.formant_semitones, settings.preserve_formants);
        }
        if shifts && !self.stretch_active {
            self.stretch.reset();
        }
        self.stretch_active = shifts;
        if settings.echo_ms <= 0.0 {
            self.echo.fill(0.0);
        }
        self.settings = settings;
    }
}

impl Processor for VoiceChanger {
    fn process(&mut self, block: &mut [f32]) {
        self.refresh();
        let s = self.settings;
        if !s.enabled {
            return;
        }
        let ring_step = TAU * s.ring_hz / self.sample_rate;
        let drive = 1.0 + s.drive * 9.0;
        let drive_norm = drive.tanh();
        let echo_len = ((s.echo_ms * 0.001 * self.sample_rate) as usize).min(self.echo.len() - 1);

        for chunk in block.chunks_mut(CHUNK * FRAME_CHANNELS) {
            let frames = chunk.len() / FRAME_CHANNELS;
            for (m, frame) in self
                .mono_in
                .iter_mut()
                .zip(chunk.as_chunks::<FRAME_CHANNELS>().0.iter())
            {
                *m = (frame[0] + frame[1]) * 0.5;
            }
            if self.stretch_active {
                self.stretch
                    .process(&self.mono_in[..frames], &mut self.mono_out[..frames]);
            } else {
                self.mono_out[..frames].copy_from_slice(&self.mono_in[..frames]);
            }

            for (x, frame) in self.mono_out[..frames]
                .iter_mut()
                .zip(chunk.as_chunks_mut::<FRAME_CHANNELS>().0.iter_mut())
            {
                let mut y = *x;
                if s.ring_hz > 0.0 && s.ring_mix > 0.0 {
                    let carrier = self.ring_phase.sin();
                    self.ring_phase = (self.ring_phase + ring_step) % TAU;
                    y = y * (1.0 - s.ring_mix) + y * carrier * s.ring_mix;
                }
                if s.radio {
                    for (state, coeffs) in self.radio_states.iter_mut().zip(&self.radio_coeffs) {
                        y = state.process(coeffs, y);
                    }
                }
                if s.drive > 0.0 {
                    y = (y * drive).tanh() / drive_norm;
                }
                if echo_len > 0 {
                    let len = self.echo.len();
                    let read = (self.echo_pos + len - echo_len) % len;
                    let delayed = self.echo[read];
                    self.echo[self.echo_pos] = y + delayed * s.echo_feedback;
                    self.echo_pos = (self.echo_pos + 1) % len;
                    y += delayed * s.echo_mix;
                }
                frame[0] = y;
                frame[1] = y;
            }
        }
    }

    fn latency_frames(&self) -> usize {
        if self.stretch_active {
            self.stretch.latency()
        } else {
            0
        }
    }

    fn reset(&mut self) {
        self.stretch.reset();
        self.radio_states = [BiquadState::default(); 4];
        self.echo.fill(0.0);
        self.ring_phase = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine(freq: f32, seconds: f32) -> Vec<f32> {
        let frames = (seconds * SR as f32) as usize;
        (0..frames)
            .flat_map(|n| {
                let x = (TAU * freq * n as f32 / SR as f32).sin() * 0.3;
                [x, x]
            })
            .collect()
    }

    fn run(voice: &mut VoiceChanger, signal: &mut [f32]) {
        for block in signal.chunks_mut(480 * FRAME_CHANNELS) {
            voice.process(block);
        }
    }

    /// Power of the left channel at `freq` (Goertzel).
    fn power_at(signal: &[f32], freq: f32) -> f32 {
        let w = TAU * freq / SR as f32;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for x in signal.iter().step_by(2) {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        s1 * s1 + s2 * s2 - coeff * s1 * s2
    }

    fn rms(signal: &[f32]) -> f32 {
        (signal.iter().map(|s| s * s).sum::<f32>() / signal.len() as f32).sqrt()
    }

    #[test]
    fn neutral_and_disabled_voices_change_nothing() {
        for settings in [VoiceSettings::default(), VoiceSettings::off()] {
            let (mut voice, _) = VoiceChanger::new(&settings, SR).unwrap();
            let original = sine(440.0, 0.2);
            let mut signal = original.clone();
            run(&mut voice, &mut signal);
            assert_eq!(signal, original);
            assert_eq!(voice.latency_frames(), 0);
        }
    }

    #[test]
    fn octave_shifts_move_the_pitch() {
        for (semitones, expect) in [(12.0, 440.0), (-12.0, 110.0)] {
            let settings = VoiceSettings {
                pitch_semitones: semitones,
                ..VoiceSettings::default()
            };
            let (mut voice, _) = VoiceChanger::new(&settings, SR).unwrap();
            assert!(voice.latency_frames() > 0);
            let mut signal = sine(220.0, 1.5);
            run(&mut voice, &mut signal);
            let tail = &signal[SR as usize * FRAME_CHANNELS / 2..];
            let target = power_at(tail, expect);
            let original = power_at(tail, 220.0);
            assert!(
                target > original * 20.0,
                "{semitones:+} st: power at {expect} Hz {target:.1}, at 220 Hz {original:.1}"
            );
        }
    }

    #[test]
    fn styles_can_be_switched_live() {
        let (mut voice, control) = VoiceChanger::new(&VoiceSettings::off(), SR).unwrap();
        control.apply(&VoiceStyle::Robot.settings());
        let mut signal = sine(1_000.0, 0.5);
        run(&mut voice, &mut signal);
        // Ring modulation at 55 Hz moves 1 kHz to 945 and 1055 Hz.
        let side = power_at(&signal, 945.0) + power_at(&signal, 1_055.0);
        let centre = power_at(&signal, 1_000.0);
        assert!(side > centre * 50.0, "side {side} centre {centre}");
        control.apply(&VoiceSettings::off());
        let original = sine(1_000.0, 0.1);
        let mut again = original.clone();
        run(&mut voice, &mut again);
        assert_eq!(again, original);
    }

    #[test]
    fn radio_keeps_the_telephone_band() {
        let mut radio = VoiceStyle::Radio.settings();
        radio.drive = 0.0;
        let level = |freq: f32| {
            let (mut voice, _) = VoiceChanger::new(&radio, SR).unwrap();
            let mut signal = sine(freq, 0.5);
            run(&mut voice, &mut signal);
            20.0 * (rms(&signal[SR as usize / 2..]) / rms(&sine(freq, 0.25))).log10()
        };
        assert!(level(1_000.0).abs() < 1.0, "1 kHz {:.1} dB", level(1_000.0));
        assert!(level(80.0) < -20.0, "80 Hz {:.1} dB", level(80.0));
        assert!(level(10_000.0) < -20.0, "10 kHz {:.1} dB", level(10_000.0));
    }

    #[test]
    fn echo_repeats_after_its_delay() {
        let settings = VoiceSettings {
            echo_ms: 100.0,
            echo_feedback: 0.0,
            echo_mix: 0.5,
            ..VoiceSettings::default()
        };
        let (mut voice, _) = VoiceChanger::new(&settings, SR).unwrap();
        let mut signal = vec![0.0f32; SR as usize * FRAME_CHANNELS / 2];
        signal[0] = 1.0;
        signal[1] = 1.0;
        run(&mut voice, &mut signal);
        // Mono downmix of the impulse is 1.0; its echo lands 4800 frames later at half level.
        assert!((signal[0] - 1.0).abs() < 1e-6);
        assert!((signal[4_800 * FRAME_CHANNELS] - 0.5).abs() < 1e-6);
        assert!(signal[4_801 * FRAME_CHANNELS].abs() < 1e-6);
    }

    #[test]
    fn specs_layer_overrides_on_styles() {
        let spec = VoiceSpec {
            style: Some(VoiceStyle::Deep),
            pitch_semitones: Some(-3.0),
            ..VoiceSpec::default()
        };
        let settings = spec.resolve();
        assert_eq!(settings.pitch_semitones, -3.0);
        assert_eq!(
            settings.formant_semitones,
            VoiceStyle::Deep.settings().formant_semitones
        );
        assert_eq!(VoiceSpec::default().resolve(), VoiceSettings::default());
        assert_eq!("Monster".parse::<VoiceStyle>(), Ok(VoiceStyle::Monster));
        assert!("opera".parse::<VoiceStyle>().is_err());
    }

    #[test]
    fn bad_values_are_clamped() {
        let (_, control) = VoiceChanger::new(&VoiceSettings::default(), SR).unwrap();
        control.apply(&VoiceSettings {
            pitch_semitones: 99.0,
            echo_feedback: 5.0,
            drive: f32::NAN,
            ..VoiceSettings::default()
        });
        let s = control.settings();
        assert_eq!(s.pitch_semitones, 24.0);
        assert_eq!(s.echo_feedback, 0.9);
        assert_eq!(s.drive, 0.0);
    }

    /// Speed relative to real time, for the README. Run with
    /// `cargo test --release -p mixey-voice -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure_cpu() {
        for style in [VoiceStyle::Deep, VoiceStyle::Robot, VoiceStyle::Cave] {
            let (mut voice, _) = VoiceChanger::new(&style.settings(), SR).unwrap();
            let mut signal = sine(220.0, 20.0);
            let start = std::time::Instant::now();
            run(&mut voice, &mut signal);
            let used = start.elapsed().as_secs_f64() / 20.0;
            println!(
                "{style}: {:.2}% of one core, latency {} frames",
                used * 100.0,
                voice.latency_frames()
            );
        }
    }
}
