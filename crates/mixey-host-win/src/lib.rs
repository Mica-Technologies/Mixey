//! Mixey on Windows: WASAPI shared-mode capture and playback.
//!
//! Each stream runs on its own thread, opens its device there (COM objects stay on the thread
//! that made them) and asks Windows to convert to interleaved stereo `f32` at the engine's rate
//! (`AUTOCONVERTPCM`), so the engine never sees device formats.
//!
//! Capturing from a *playback* device records what apps play to it (WASAPI loopback). That is
//! how the playback side of a virtual cable, or any other playback device, becomes an input.

#![cfg(windows)]

pub mod apps;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mixey_core::FRAME_CHANNELS;
use mixey_host::{
    AudioApp, AudioHost, CableKind, DeviceInfo, Direction, HostError, RenderCallback, Stream, rtrb,
};
use wasapi::{DeviceEnumerator, SampleType, StreamMode, WaveFormat};

/// Shared-mode buffer we ask for: 20 ms gives the engine room for one block of jitter.
const BUFFER_HNS: i64 = 200_000;
/// How long a playback stream waits for its device before giving up.
const EVENT_TIMEOUT_MS: u32 = 2_000;
/// How often an idle capture stream wakes to check whether it should stop.
const CAPTURE_POLL_MS: u32 = 200;

fn err(context: &str, e: impl std::fmt::Display) -> HostError {
    HostError::new(format!("{context}: {e}"))
}

fn to_wasapi(direction: Direction) -> wasapi::Direction {
    match direction {
        Direction::Capture => wasapi::Direction::Capture,
        Direction::Render => wasapi::Direction::Render,
    }
}

/// While alive, the current thread is in the Multimedia Class Scheduler Service's "Pro Audio"
/// class: Windows schedules it ahead of ordinary work, so a game loading the CPU does not starve
/// the audio. If MMCSS is unavailable, audio still runs at normal priority.
struct ProAudioPriority(Option<windows::Win32::Foundation::HANDLE>);

impl ProAudioPriority {
    fn join() -> Self {
        use windows::Win32::System::Threading::{
            AVRT_PRIORITY_HIGH, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority,
        };
        let mut task_index = 0u32;
        // SAFETY: valid task name and out pointer; the handle is released in Drop.
        let handle = unsafe {
            AvSetMmThreadCharacteristicsW(windows_core::w!("Pro Audio"), &mut task_index)
        }
        .ok();
        if let Some(h) = handle {
            // SAFETY: `h` came from AvSetMmThreadCharacteristicsW.
            let _ = unsafe { AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH) };
        }
        Self(handle)
    }
}

impl Drop for ProAudioPriority {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            // SAFETY: handle from AvSetMmThreadCharacteristicsW, reverted once.
            let _ =
                unsafe { windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// Makes sure COM is initialised on the calling thread (multithreaded apartment).
fn init_com() {
    // Returns S_FALSE or RPC_E_CHANGED_MODE when already initialised; both are fine for us.
    let _ = wasapi::initialize_mta();
}

pub struct WasapiHost;

impl WasapiHost {
    pub fn new() -> Self {
        init_com();
        Self
    }
}

impl Default for WasapiHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioHost for WasapiHost {
    fn devices(&self) -> Result<Vec<DeviceInfo>, HostError> {
        init_com();
        let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
        let mut out = Vec::new();
        for direction in [Direction::Capture, Direction::Render] {
            let default_id = enumerator
                .get_default_device(to_wasapi(direction))
                .ok()
                .and_then(|d| d.get_id().ok());
            let collection = enumerator
                .get_device_collection(to_wasapi(direction))
                .map_err(|e| err("device list", e))?;
            for device in &collection {
                let device = device.map_err(|e| err("device", e))?;
                let id = device.get_id().map_err(|e| err("device id", e))?;
                let name = device
                    .get_friendlyname()
                    .unwrap_or_else(|_| "(unnamed device)".to_owned());
                out.push(DeviceInfo {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    cable: CableKind::detect(&name),
                    id,
                    name,
                    direction,
                });
            }
        }
        Ok(out)
    }

    fn start_capture(
        &self,
        device_id: &str,
        sample_rate: u32,
        mut sink: rtrb::Producer<f32>,
    ) -> Result<Box<dyn Stream>, HostError> {
        let id = device_id.to_owned();
        WasapiStream::spawn("mixey-capture", move |stop, ready| {
            capture_loop(&id, sample_rate, &mut sink, stop, ready)
        })
    }

    fn start_render(
        &self,
        device_id: &str,
        sample_rate: u32,
        mut source: RenderCallback,
    ) -> Result<Box<dyn Stream>, HostError> {
        let id = device_id.to_owned();
        WasapiStream::spawn("mixey-render", move |stop, ready| {
            render_loop(&id, sample_rate, &mut source, stop, ready)
        })
    }

    fn apps(&self) -> Result<Vec<AudioApp>, HostError> {
        init_com();
        apps::audio_apps()
    }

    fn route_app(&self, app_id: &str, device_id: Option<&str>) -> Result<(), HostError> {
        init_com();
        apps::route_app(app_id, device_id)
    }
}

type Ready = mpsc::SyncSender<Result<(), HostError>>;

struct WasapiStream {
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<HostError>>>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiStream {
    /// Starts `body` on a new thread and waits until it reports that the device opened.
    fn spawn<F>(name: &str, body: F) -> Result<Box<dyn Stream>, HostError>
    where
        F: FnOnce(&AtomicBool, &Ready) -> Result<(), HostError> + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = {
            let stop = Arc::clone(&stop);
            let error = Arc::clone(&error);
            thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || {
                    init_com();
                    let _priority = ProAudioPriority::join();
                    let result = body(&stop, &ready_tx);
                    if let Err(e) = result {
                        // Reaches the caller if we failed before reporting ready.
                        let _ = ready_tx.try_send(Err(e.clone()));
                        *error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
                    }
                })
                .map_err(|e| err("spawn audio thread", e))?
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(WasapiStream {
                stop,
                error,
                thread: Some(thread),
            })),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(HostError::new(
                    "audio thread exited before the device opened",
                ))
            }
        }
    }
}

impl Stream for WasapiStream {
    fn error(&self) -> Option<HostError> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for WasapiStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn engine_format(sample_rate: u32) -> WaveFormat {
    WaveFormat::new(
        32,
        32,
        SampleType::Float,
        sample_rate as usize,
        FRAME_CHANNELS,
        None,
    )
}

/// Opens `device_id` for `direction`, initialised in event-driven shared mode with conversion.
fn open_client(
    device_id: &str,
    direction: Direction,
    sample_rate: u32,
) -> Result<(wasapi::AudioClient, wasapi::Handle), HostError> {
    let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
    let device = enumerator
        .get_device(device_id)
        .map_err(|e| err("open device", e))?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| err("audio client", e))?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: BUFFER_HNS,
    };
    client
        .initialize_client(
            &engine_format(sample_rate),
            to_wasapi(direction),
            mode,
            None,
        )
        .map_err(|e| err("initialise stream", e))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| err("event handle", e))?;
    Ok((client, event))
}

fn capture_loop(
    device_id: &str,
    sample_rate: u32,
    sink: &mut rtrb::Producer<f32>,
    stop: &AtomicBool,
    ready: &Ready,
) -> Result<(), HostError> {
    let (client, event) = open_client(device_id, Direction::Capture, sample_rate)?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| err("capture client", e))?;
    let frames = client
        .get_buffer_size()
        .map_err(|e| err("buffer size", e))? as usize;
    let bytes_per_frame = FRAME_CHANNELS * 4;
    let mut bytes = vec![0u8; frames * bytes_per_frame];
    client.start_stream().map_err(|e| err("start capture", e))?;
    let _ = ready.send(Ok(()));

    while !stop.load(Ordering::Relaxed) {
        // A loopback endpoint delivers nothing while no app plays to it, so a timeout just means
        // silence. A device that really goes away fails in the packet calls below instead.
        if event.wait_for_event(CAPTURE_POLL_MS).is_err() {
            continue;
        }
        loop {
            match capture.get_next_packet_size() {
                Ok(Some(0)) | Ok(None) => break,
                Ok(Some(_)) => {}
                Err(e) => return Err(err("capture packet size", e)),
            }
            let (got, _info) = capture
                .read_from_device(&mut bytes)
                .map_err(|e| err("capture read", e))?;
            let samples = got as usize * FRAME_CHANNELS;
            let fit = samples.min(sink.slots());
            let fit = fit - fit % FRAME_CHANNELS;
            if let Ok(mut chunk) = sink.write_chunk(fit) {
                let (a, b) = chunk.as_mut_slices();
                let mut source = bytes[..fit * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                for slot in a.iter_mut().chain(b.iter_mut()) {
                    *slot = source.next().unwrap_or(0.0);
                }
                chunk.commit_all();
            }
        }
    }
    client.stop_stream().map_err(|e| err("stop capture", e))?;
    Ok(())
}

fn render_loop(
    device_id: &str,
    sample_rate: u32,
    source: &mut RenderCallback,
    stop: &AtomicBool,
    ready: &Ready,
) -> Result<(), HostError> {
    let (client, event) = open_client(device_id, Direction::Render, sample_rate)?;
    let render = client
        .get_audiorenderclient()
        .map_err(|e| err("render client", e))?;
    let frames = client
        .get_buffer_size()
        .map_err(|e| err("buffer size", e))? as usize;
    let mut samples = vec![0.0f32; frames * FRAME_CHANNELS];
    let mut bytes = vec![0u8; frames * FRAME_CHANNELS * 4];
    // Prefill the device buffer with silence before starting. Otherwise the first event asks
    // for the whole buffer at once, the source runs several engine blocks back to back, and
    // outruns inputs that have only just primed (one underrun at start-up).
    let space = client
        .get_available_space_in_frames()
        .map_err(|e| err("playback space", e))? as usize;
    render
        .write_to_device(&bytes[..space.min(frames) * FRAME_CHANNELS * 4], None)
        .map_err(|e| err("playback prefill", e))?;
    client
        .start_stream()
        .map_err(|e| err("start playback", e))?;
    let _ = ready.send(Ok(()));

    while !stop.load(Ordering::Relaxed) {
        if event.wait_for_event(EVENT_TIMEOUT_MS).is_err() {
            return Err(HostError::new("playback device stopped asking for audio"));
        }
        let space = client
            .get_available_space_in_frames()
            .map_err(|e| err("playback space", e))? as usize;
        if space == 0 {
            continue;
        }
        let n = space.min(frames) * FRAME_CHANNELS;
        source(&mut samples[..n]);
        for (dst, s) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&samples[..n]) {
            dst.copy_from_slice(&s.to_le_bytes());
        }
        render
            .write_to_device(&bytes[..n * 4], None)
            .map_err(|e| err("playback write", e))?;
    }
    client.stop_stream().map_err(|e| err("stop playback", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn pro_audio_priority_can_be_joined_and_left() {
        // Harmless outside audio: it only changes this test thread's scheduling class.
        let guard = super::ProAudioPriority::join();
        assert!(guard.0.is_some(), "MMCSS refused the Pro Audio class");
        drop(guard);
    }
}
