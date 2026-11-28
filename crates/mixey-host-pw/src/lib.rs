//! Mixey on Linux through PipeWire.
//!
//! Unlike Windows, Linux needs no driver or cable: [`PipeWireHost`] creates Mixey's own virtual
//! devices the first time it is made, and they last as long as Mixey runs:
//!
//! - **Mixey Game / Chat / Media / Aux**: virtual speakers ("sinks"). Point an app at one in
//!   your sound settings; Mixey records it by loopback, like a cable's input side on Windows.
//! - **Mixey Mic**: a virtual microphone ("source"). Mixey plays its mic mix into it; pick it as
//!   the microphone in Discord or OBS.
//!
//! Every stream runs its own PipeWire loop on its own thread (PipeWire objects must stay on the
//! thread that made them) and asks PipeWire for interleaved stereo `f32` at the engine's rate,
//! so PipeWire does any format conversion.

pub mod naming;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::PipeWireHost;
