//! The operating-system boundary.
//!
//! Only the `mixey-host-*` crates talk to the OS. They deliver and accept audio in one format
//! everywhere: interleaved stereo `f32` at the engine's sample rate. Captured audio travels to the
//! engine through lock-free ring buffers ([`rtrb`]), and [`Pump`] turns the engine's fixed-size
//! blocks into whatever buffer sizes the output device asks for.

pub mod cable;
pub mod drift;
pub mod pump;

pub use cable::CableKind;
pub use drift::{DriftReader, DriftStats};
pub use pump::{Pump, PumpInput, PumpOutput, PumpStats};
pub use rtrb;

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// A device we record from (a microphone, or the capture side of a virtual cable).
    Capture,
    /// A device we play to (a headset, or the playback side of a virtual cable).
    Render,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable OS identifier, used to open the device.
    pub id: String,
    pub name: String,
    pub direction: Direction,
    pub is_default: bool,
    /// Set when the device belongs to a known virtual audio cable.
    pub cable: Option<CableKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError(pub String);

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A running capture or playback stream. Dropping it stops the stream.
pub trait Stream: Send {
    /// The error that ended the stream, if it has stopped by itself.
    fn error(&self) -> Option<HostError>;

    /// The device buffer the OS actually granted, in milliseconds, if the host knows it. It can
    /// be larger than `StreamConfig::buffer_ms` asked for.
    fn buffer_ms(&self) -> Option<f32> {
        None
    }
}

/// An application that is playing (or has played) audio, for routing it to a Mixey channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioApp {
    /// Platform id used to route it (the process id on Windows).
    pub id: String,
    /// Display name, for example "Discord".
    pub name: String,
    /// The playback device this app is pinned to, or `None` when it follows the system default.
    pub device_id: Option<String>,
}

/// How a stream should be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamConfig {
    pub sample_rate: u32,
    /// Device buffer to ask for, in milliseconds. Smaller is lower latency and less tolerant of a
    /// busy system.
    pub buffer_ms: u32,
}

/// Where a captured channel's speaker sits, from the device's channel mask or positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelPosition {
    FrontLeft,
    FrontRight,
    FrontCenter,
    Lfe,
    BackLeft,
    BackRight,
    SideLeft,
    SideRight,
    BackCenter,
    /// Anything else (height speakers, unknown): mixed in without a direction.
    Other,
}

impl ChannelPosition {
    /// Positions for a WAVEFORMATEXTENSIBLE-style channel mask, in channel order. Channels beyond
    /// the mask's bits are `Other`.
    pub fn from_mask(mask: u32, channels: usize) -> Vec<ChannelPosition> {
        // Bit order of SPEAKER_FRONT_LEFT .. SPEAKER_SIDE_RIGHT.
        const BITS: [ChannelPosition; 11] = [
            ChannelPosition::FrontLeft,
            ChannelPosition::FrontRight,
            ChannelPosition::FrontCenter,
            ChannelPosition::Lfe,
            ChannelPosition::BackLeft,
            ChannelPosition::BackRight,
            ChannelPosition::Other, // front left of centre
            ChannelPosition::Other, // front right of centre
            ChannelPosition::BackCenter,
            ChannelPosition::SideLeft,
            ChannelPosition::SideRight,
        ];
        let mut out: Vec<ChannelPosition> = (0..32)
            .filter(|bit| mask & (1 << bit) != 0)
            .map(|bit| BITS.get(bit).copied().unwrap_or(ChannelPosition::Other))
            .take(channels)
            .collect();
        if out.is_empty() && channels == 2 {
            out = vec![ChannelPosition::FrontLeft, ChannelPosition::FrontRight];
        }
        out.resize(channels, ChannelPosition::Other);
        out
    }
}

/// Folds a multichannel capture into the engine's stereo on the capture thread (for example a
/// headphone surround virtualizer). Must not allocate, lock or block in `process`.
pub trait Downmix: Send {
    /// Called on the stream thread once the device's layout is known, before any audio.
    fn configure(&mut self, positions: &[ChannelPosition]);
    /// `input` holds interleaved frames of the configured channel count; `out` receives the
    /// same number of frames as interleaved stereo.
    fn process(&mut self, input: &[f32], out: &mut [f32]);
}

/// Where a capture stream delivers its audio.
pub struct CaptureSink {
    /// Interleaved stereo samples; samples that do not fit are dropped.
    pub producer: rtrb::Producer<f32>,
    /// Applied to every packet before it reaches `producer`.
    pub downmix: Option<Box<dyn Downmix>>,
    /// Open the device in its own channel layout (for example 7.1) and let `downmix` fold it,
    /// instead of letting the OS fold it to stereo. Ignored without a `downmix`.
    pub native_layout: bool,
}

impl CaptureSink {
    /// A plain stereo capture, as before downmixing existed.
    pub fn stereo(producer: rtrb::Producer<f32>) -> Self {
        Self {
            producer,
            downmix: None,
            native_layout: false,
        }
    }
}

/// Fills an output buffer of interleaved stereo samples. Runs on the audio thread.
pub type RenderCallback = Box<dyn FnMut(&mut [f32]) + Send>;

pub trait AudioHost {
    fn devices(&self) -> Result<Vec<DeviceInfo>, HostError>;

    /// Records from `device_id` into `sink` as interleaved stereo. `device_id` may be a
    /// playback device: the stream then records what is played to it (loopback), and delivers
    /// nothing while it is idle.
    fn start_capture(
        &self,
        device_id: &str,
        config: StreamConfig,
        sink: CaptureSink,
    ) -> Result<Box<dyn Stream>, HostError>;

    /// Plays to `device_id`, asking `source` for each buffer.
    fn start_render(
        &self,
        device_id: &str,
        config: StreamConfig,
        source: RenderCallback,
    ) -> Result<Box<dyn Stream>, HostError>;

    /// Applications that play audio, with the device each one is pinned to.
    fn apps(&self) -> Result<Vec<AudioApp>, HostError> {
        Err(HostError::new("this platform cannot list apps yet"))
    }

    /// Sends an app's audio to `device_id` (a playback device), or back to the system default
    /// with `None`. The choice is remembered by the operating system for that app.
    fn route_app(&self, _app_id: &str, _device_id: Option<&str>) -> Result<(), HostError> {
        Err(HostError::new("this platform cannot route apps yet"))
    }
}

/// Finds a device by exact id, then by case-insensitive name substring.
pub fn find_device<'a>(
    devices: &'a [DeviceInfo],
    direction: Direction,
    query: &str,
) -> Option<&'a DeviceInfo> {
    let candidates = || devices.iter().filter(|d| d.direction == direction);
    if query.eq_ignore_ascii_case("default") {
        return candidates().find(|d| d.is_default);
    }
    let query_lower = query.to_lowercase();
    candidates()
        .find(|d| d.id == query)
        .or_else(|| candidates().find(|d| d.name.to_lowercase().contains(&query_lower)))
}

#[cfg(test)]
mod tests {
    use super::ChannelPosition::*;
    use super::*;

    #[test]
    fn masks_map_to_positions() {
        // KSAUDIO_SPEAKER_7POINT1_SURROUND
        assert_eq!(
            ChannelPosition::from_mask(0x63F, 8),
            vec![
                FrontLeft,
                FrontRight,
                FrontCenter,
                Lfe,
                BackLeft,
                BackRight,
                SideLeft,
                SideRight
            ]
        );
        // 5.1 (side variant)
        assert_eq!(
            ChannelPosition::from_mask(0x60F, 6),
            vec![FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight]
        );
        assert_eq!(
            ChannelPosition::from_mask(0, 2),
            vec![FrontLeft, FrontRight]
        );
        assert_eq!(
            ChannelPosition::from_mask(0x3, 3),
            vec![FrontLeft, FrontRight, Other]
        );
    }
}
