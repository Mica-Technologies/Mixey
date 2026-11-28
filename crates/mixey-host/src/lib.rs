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

/// Fills an output buffer of interleaved stereo samples. Runs on the audio thread.
pub type RenderCallback = Box<dyn FnMut(&mut [f32]) + Send>;

pub trait AudioHost {
    fn devices(&self) -> Result<Vec<DeviceInfo>, HostError>;

    /// Records from `device_id`, pushing interleaved stereo samples into `sink`. Samples that do
    /// not fit are dropped. `device_id` may be a playback device: the stream then records what
    /// is played to it (loopback), and delivers nothing while it is idle.
    fn start_capture(
        &self,
        device_id: &str,
        config: StreamConfig,
        sink: rtrb::Producer<f32>,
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
