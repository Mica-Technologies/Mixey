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
    AudioApp, AudioHost, CableKind, CaptureSink, ChannelPosition, DeviceInfo, Direction, HostError,
    RenderCallback, Stream, StreamConfig,
};
use wasapi::{DeviceEnumerator, SampleType, StreamMode, WaveFormat};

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
        config: StreamConfig,
        mut sink: CaptureSink,
    ) -> Result<Box<dyn Stream>, HostError> {
        let id = device_id.to_owned();
        WasapiStream::spawn("mixey-capture", move |stop, ready| {
            capture_loop(&id, config, &mut sink, stop, ready)
        })
    }

    fn start_render(
        &self,
        device_id: &str,
        config: StreamConfig,
        mut source: RenderCallback,
    ) -> Result<Box<dyn Stream>, HostError> {
        let id = device_id.to_owned();
        WasapiStream::spawn("mixey-render", move |stop, ready| {
            render_loop(&id, config, &mut source, stop, ready)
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

/// Reports that the device opened, with the granted buffer in milliseconds.
type Ready = mpsc::SyncSender<Result<f32, HostError>>;

struct WasapiStream {
    buffer_ms: f32,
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
            Ok(Ok(buffer_ms)) => Ok(Box::new(WasapiStream {
                buffer_ms,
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

    fn buffer_ms(&self) -> Option<f32> {
        Some(self.buffer_ms)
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

/// How many frames a render stream keeps queued: what was asked for, but at least one and a half
/// device periods (the engine takes a period at a time, and our thread needs slack to refill),
/// and never more than the buffer Windows granted.
fn queued_frames(buffer_frames: usize, period_hns: i64, config: StreamConfig) -> usize {
    let rate = u64::from(config.sample_rate);
    let period = (period_hns.max(0) as u64 * rate / 10_000_000) as usize;
    let requested = (u64::from(config.buffer_ms) * rate / 1000) as usize;
    requested.max(period + period / 2).min(buffer_frames)
}

fn frames_to_ms(frames: usize, config: StreamConfig) -> f32 {
    frames as f32 * 1000.0 / config.sample_rate as f32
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

/// An opened stream: client, event, and the channel layout it delivers.
struct Opened {
    client: wasapi::AudioClient,
    event: wasapi::Handle,
    channels: usize,
    mask: u32,
}

/// Opens `device_id` for `direction`, initialised in event-driven shared mode with conversion.
/// With `native`, a device whose own layout has more than two channels (a cable set to 7.1) is
/// opened in that layout instead of being folded to stereo by Windows.
fn open_client(
    device_id: &str,
    direction: Direction,
    config: StreamConfig,
    native: bool,
) -> Result<Opened, HostError> {
    let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
    let device = enumerator
        .get_device(device_id)
        .map_err(|e| err("open device", e))?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| err("audio client", e))?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        // WASAPI counts in 100 ns units.
        buffer_duration_hns: i64::from(config.buffer_ms) * 10_000,
    };
    let own = native
        .then(|| client.get_mixformat().ok())
        .flatten()
        .filter(|f| f.get_nchannels() > 2);
    let (format, channels, mask) = match own {
        Some(f) => {
            let channels = f.get_nchannels() as usize;
            let mask = f.get_dwchannelmask();
            let format = WaveFormat::new(
                32,
                32,
                SampleType::Float,
                config.sample_rate as usize,
                channels,
                Some(mask),
            );
            (format, channels, mask)
        }
        None => (engine_format(config.sample_rate), FRAME_CHANNELS, 0b11),
    };
    client
        .initialize_client(&format, to_wasapi(direction), mode, None)
        .map_err(|e| err("initialise stream", e))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| err("event handle", e))?;
    Ok(Opened {
        client,
        event,
        channels,
        mask,
    })
}

fn capture_loop(
    device_id: &str,
    config: StreamConfig,
    sink: &mut CaptureSink,
    stop: &AtomicBool,
    ready: &Ready,
) -> Result<(), HostError> {
    let native = sink.native_layout && sink.downmix.is_some();
    let Opened {
        client,
        event,
        channels,
        mask,
    } = open_client(device_id, Direction::Capture, config, native)?;
    if let Some(downmix) = sink.downmix.as_mut() {
        downmix.configure(&ChannelPosition::from_mask(mask, channels));
    }
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| err("capture client", e))?;
    let frames = client
        .get_buffer_size()
        .map_err(|e| err("buffer size", e))? as usize;
    let mut bytes = vec![0u8; frames * channels * 4];
    // Device-layout samples, and the stereo they fold to (used only with a downmix).
    let mut wide = vec![0.0f32; frames * channels];
    let mut stereo = vec![0.0f32; frames * FRAME_CHANNELS];
    client.start_stream().map_err(|e| err("start capture", e))?;
    let _ = ready.send(Ok(frames_to_ms(frames, config)));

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
            let got = (got as usize).min(frames);
            let samples: &[f32] = match sink.downmix.as_mut() {
                Some(downmix) => {
                    let wide = &mut wide[..got * channels];
                    for (dst, c) in wide.iter_mut().zip(bytes.as_chunks::<4>().0) {
                        *dst = f32::from_le_bytes(*c);
                    }
                    let out = &mut stereo[..got * FRAME_CHANNELS];
                    downmix.process(wide, out);
                    out
                }
                None => {
                    let out = &mut stereo[..got * FRAME_CHANNELS];
                    for (dst, c) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
                        *dst = f32::from_le_bytes(*c);
                    }
                    out
                }
            };
            let fit = samples.len().min(sink.producer.slots());
            let fit = fit - fit % FRAME_CHANNELS;
            if let Ok(mut chunk) = sink.producer.write_chunk(fit) {
                let (a, b) = chunk.as_mut_slices();
                a.copy_from_slice(&samples[..a.len()]);
                b.copy_from_slice(&samples[a.len()..a.len() + b.len()]);
                chunk.commit_all();
            }
        }
    }
    client.stop_stream().map_err(|e| err("stop capture", e))?;
    Ok(())
}
fn render_loop(
    device_id: &str,
    config: StreamConfig,
    source: &mut RenderCallback,
    stop: &AtomicBool,
    ready: &Ready,
) -> Result<(), HostError> {
    let Opened { client, event, .. } = open_client(device_id, Direction::Render, config, false)?;
    let render = client
        .get_audiorenderclient()
        .map_err(|e| err("render client", e))?;
    let frames = client
        .get_buffer_size()
        .map_err(|e| err("buffer size", e))? as usize;
    let (period_hns, _) = client
        .get_device_period()
        .map_err(|e| err("device period", e))?;
    let keep = queued_frames(frames, period_hns, config);
    let mut samples = vec![0.0f32; frames * FRAME_CHANNELS];
    let mut bytes = vec![0u8; frames * FRAME_CHANNELS * 4];
    // Prefill with silence before starting. Otherwise the first event asks for a whole buffer at
    // once, the source runs several engine blocks back to back, and outruns inputs that have
    // only just primed (one underrun at start-up).
    render
        .write_to_device(&bytes[..keep * FRAME_CHANNELS * 4], None)
        .map_err(|e| err("playback prefill", e))?;
    client
        .start_stream()
        .map_err(|e| err("start playback", e))?;
    let _ = ready.send(Ok(frames_to_ms(keep, config)));

    while !stop.load(Ordering::Relaxed) {
        if event.wait_for_event(EVENT_TIMEOUT_MS).is_err() {
            return Err(HostError::new("playback device stopped asking for audio"));
        }
        // Top the queue up to `keep`, not to the whole buffer: what is queued is latency.
        let padding = client
            .get_current_padding()
            .map_err(|e| err("playback padding", e))? as usize;
        let want = keep.saturating_sub(padding);
        if want == 0 {
            continue;
        }
        let n = want * FRAME_CHANNELS;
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
    use super::queued_frames;
    use mixey_host::StreamConfig;

    #[test]
    fn render_queue_covers_a_period_and_a_half() {
        let config = |buffer_ms| StreamConfig {
            sample_rate: 48_000,
            buffer_ms,
        };
        // 10 ms period (100 000 hns), 22 ms buffer granted.
        assert_eq!(queued_frames(1056, 100_000, config(20)), 960);
        assert_eq!(queued_frames(1056, 100_000, config(10)), 720);
        // A device with 3 ms periods can go lower.
        assert_eq!(queued_frames(1056, 30_000, config(10)), 480);
        // Never more than the buffer.
        assert_eq!(queued_frames(600, 100_000, config(20)), 600);
    }

    /// Prints each device's mix format and shared-mode engine periods. Read-only: no stream is
    /// started. `cargo test -p mixey-host-win -- --ignored --nocapture engine_periods`
    #[test]
    #[ignore]
    fn engine_periods() {
        super::init_com();
        let enumerator = wasapi::DeviceEnumerator::new().unwrap();
        for direction in [wasapi::Direction::Capture, wasapi::Direction::Render] {
            for device in &enumerator.get_device_collection(direction).unwrap() {
                let device = device.unwrap();
                let name = device.get_friendlyname().unwrap_or_default();
                let client = device.get_iaudioclient().unwrap();
                let format = client.get_mixformat().unwrap();
                let periods = client.get_shared_mode_engine_period(&format);
                println!(
                    "{direction:?} {name}: {} Hz, {} ch, {:?}; periods {periods:?}",
                    format.get_samplespersec(),
                    format.get_nchannels(),
                    format.get_subformat(),
                );
            }
        }
    }

    #[test]
    fn pro_audio_priority_can_be_joined_and_left() {
        // Harmless outside audio: it only changes this test thread's scheduling class.
        let guard = super::ProAudioPriority::join();
        assert!(guard.0.is_some(), "MMCSS refused the Pro Audio class");
        drop(guard);
    }
}
