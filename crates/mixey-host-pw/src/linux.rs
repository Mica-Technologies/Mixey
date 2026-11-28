//! The PipeWire host itself (Linux only).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Once, OnceLock, mpsc};
use std::thread::{self, JoinHandle};

use mixey_core::FRAME_CHANNELS;
use mixey_host::{
    AudioApp, AudioHost, CaptureSink, ChannelPosition, DeviceInfo, HostError, RenderCallback,
    Stream, StreamConfig,
};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use spa::pod::Pod;

use crate::naming::{
    VIRTUAL_DEVICES, bytes_to_samples, default_devices, devices_from_node, group_streams,
    is_loopback, position_from_spa, samples_to_bytes, stream_ids, surround_layout, target_for,
};

/// Samples a stream can move per callback (a generous PipeWire quantum, stereo).
const SCRATCH_SAMPLES: usize = 16_384 * FRAME_CHANNELS;
/// Most channels a surround capture is opened with.
const MAX_CAPTURE_CHANNELS: usize = 16;

// The SPA channel ids in `naming::spa_channel` are plain numbers so they can be unit-tested on
// any platform; make sure they match libspa.
const _: () = {
    use crate::naming::spa_channel as ch;
    assert!(spa::sys::SPA_AUDIO_CHANNEL_MONO == ch::MONO);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_FL == ch::FL);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_FR == ch::FR);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_FC == ch::FC);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_LFE == ch::LFE);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_SL == ch::SL);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_SR == ch::SR);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_RC == ch::RC);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_RL == ch::RL);
    assert!(spa::sys::SPA_AUDIO_CHANNEL_RR == ch::RR);
    assert!(MAX_CAPTURE_CHANNELS <= spa::sys::SPA_AUDIO_MAX_CHANNELS as usize);
};

fn err(context: &str, e: impl std::fmt::Display) -> HostError {
    HostError::new(format!("{context}: {e}"))
}

fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(pw::init);
}

struct Connection {
    mainloop: pw::main_loop::MainLoopRc,
    // Kept alive for the core's sake.
    _context: pw::context::ContextRc,
    core: pw::core::CoreRc,
}

fn connect() -> Result<Connection, HostError> {
    init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| err("PipeWire loop", e))?;
    let context =
        pw::context::ContextRc::new(&mainloop, None).map_err(|e| err("PipeWire context", e))?;
    let core = context
        .connect_rc(None)
        .map_err(|e| err("connecting to PipeWire (is it running?)", e))?;
    Ok(Connection {
        mainloop,
        _context: context,
        core,
    })
}

/// Processes events until the server has handled everything sent so far.
fn roundtrip(c: &Connection) -> Result<(), HostError> {
    let done = Rc::new(Cell::new(false));
    let pending = c.core.sync(0).map_err(|e| err("PipeWire sync", e))?;
    let done_clone = Rc::clone(&done);
    let mainloop = c.mainloop.clone();
    let _listener = c
        .core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                done_clone.set(true);
                mainloop.quit();
            }
        })
        .register();
    while !done.get() {
        c.mainloop.run();
    }
    Ok(())
}

fn list_devices() -> Result<Vec<DeviceInfo>, HostError> {
    let c = connect()?;
    let registry = c
        .core
        .get_registry_rc()
        .map_err(|e| err("PipeWire registry", e))?;
    let found = Rc::new(RefCell::new(Vec::new()));
    let found_clone = Rc::clone(&found);
    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Node {
                return;
            }
            let Some(props) = global.props else {
                return;
            };
            found_clone.borrow_mut().extend(devices_from_node(
                props.get("media.class"),
                props.get("node.name"),
                props.get("node.description"),
                props.get("node.nick"),
            ));
        })
        .register();
    roundtrip(&c)?;
    let mut devices = default_devices().to_vec();
    devices.extend(found.borrow().iter().cloned());
    Ok(devices)
}

/// A node's own channel layout (SPA ids) from its `audio.position`, if it has more than two
/// channels.
fn node_layout(node_name: &str) -> Result<Option<Vec<u32>>, HostError> {
    let c = connect()?;
    let registry = c
        .core
        .get_registry_rc()
        .map_err(|e| err("PipeWire registry", e))?;
    let found: Rc<RefCell<Option<Vec<u32>>>> = Rc::new(RefCell::new(None));
    let (found_clone, wanted) = (Rc::clone(&found), node_name.to_owned());
    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Node {
                return;
            }
            let Some(props) = global.props else {
                return;
            };
            if props.get("node.name") == Some(wanted.as_str()) {
                *found_clone.borrow_mut() = surround_layout(props.get("audio.position"));
            }
        })
        .register();
    roundtrip(&c)?;
    let layout = found.borrow().clone();
    Ok(layout)
}

/// Application output streams, grouped by app name (ids joined with commas).
fn list_app_streams() -> Result<Vec<AudioApp>, HostError> {
    let c = connect()?;
    let registry = c
        .core
        .get_registry_rc()
        .map_err(|e| err("PipeWire registry", e))?;
    let found: Rc<RefCell<Vec<(u32, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let found_clone = Rc::clone(&found);
    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Node {
                return;
            }
            let Some(props) = global.props else {
                return;
            };
            if props.get("media.class") != Some("Stream/Output/Audio") {
                return;
            }
            let name = props
                .get("application.name")
                .or_else(|| props.get("application.process.binary"))
                .or_else(|| props.get("node.name"))
                .unwrap_or("Unknown app");
            found_clone.borrow_mut().push((global.id, name.to_owned()));
        })
        .register();
    roundtrip(&c)?;
    let streams = found.borrow().clone();
    Ok(group_streams(streams))
}

/// Moves app streams (ids from `list_app_streams`) to a sink, or back to the default with
/// `None`, through the session manager's `default` metadata: the same thing pavucontrol does.
/// WirePlumber remembers the choice for the app.
fn route_streams(app_id: &str, sink_name: Option<&str>) -> Result<(), HostError> {
    let ids = stream_ids(app_id)?;
    let c = connect()?;
    let registry = c
        .core
        .get_registry_rc()
        .map_err(|e| err("PipeWire registry", e))?;
    let metadata: Rc<RefCell<Option<pw::metadata::Metadata>>> = Rc::new(RefCell::new(None));
    let serial: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let wanted = sink_name.map(str::to_owned);
    let (metadata_clone, serial_clone, registry_clone) =
        (Rc::clone(&metadata), Rc::clone(&serial), registry.clone());
    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else {
                return;
            };
            match global.type_ {
                pw::types::ObjectType::Metadata
                    if props.get("metadata.name") == Some("default") =>
                {
                    if let Ok(m) = registry_clone.bind::<pw::metadata::Metadata, _>(global) {
                        *metadata_clone.borrow_mut() = Some(m);
                    }
                }
                pw::types::ObjectType::Node
                    if wanted.is_some() && props.get("node.name") == wanted.as_deref() =>
                {
                    *serial_clone.borrow_mut() = props.get("object.serial").map(str::to_owned);
                }
                _ => {}
            }
        })
        .register();
    roundtrip(&c)?;
    let metadata = metadata.borrow();
    let metadata = metadata.as_ref().ok_or_else(|| {
        HostError::new("PipeWire has no 'default' metadata (is WirePlumber running?)")
    })?;
    let serial = serial.borrow().clone();
    if sink_name.is_some() && serial.is_none() {
        return Err(HostError::new(format!(
            "no playback device named {:?}",
            sink_name.unwrap_or_default()
        )));
    }
    for id in ids {
        match &serial {
            Some(serial) => {
                metadata.set_property(id, "target.object", Some("Spa:Id"), Some(serial))
            }
            None => metadata.set_property(id, "target.object", None, None),
        }
    }
    // Make sure the server has applied the changes before the connection closes.
    roundtrip(&c)
}

/// Keeps Mixey's virtual devices alive for the rest of the process.
fn ensure_virtual_devices() -> Result<(), HostError> {
    static DEVICES: OnceLock<Result<pw::channel::Sender<()>, HostError>> = OnceLock::new();
    DEVICES
        .get_or_init(|| {
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let (stop_tx, stop_rx) = pw::channel::channel::<()>();
            thread::Builder::new()
                .name("mixey-virtual-devices".into())
                .spawn(move || {
                    let result = (|| -> Result<(Connection, Vec<pw::node::Node>), HostError> {
                        let c = connect()?;
                        let mut nodes = Vec::new();
                        for (name, description, mic) in VIRTUAL_DEVICES {
                            let class = if mic {
                                "Audio/Source/Virtual"
                            } else {
                                "Audio/Sink"
                            };
                            let node: pw::node::Node = c
                                .core
                                .create_object(
                                    "adapter",
                                    &properties! {
                                        "factory.name" => "support.null-audio-sink",
                                        "node.name" => name,
                                        "node.description" => description,
                                        "media.class" => class,
                                        "audio.position" => "FL,FR",
                                        "monitor.channel-volumes" => "true",
                                        // Gone as soon as Mixey disconnects.
                                        "object.linger" => "false",
                                    },
                                )
                                .map_err(|e| err("creating Mixey's virtual devices", e))?;
                            nodes.push(node);
                        }
                        roundtrip(&c)?;
                        Ok((c, nodes))
                    })();
                    match result {
                        Ok((c, _nodes)) => {
                            let _ = ready_tx.send(Ok(()));
                            let mainloop = c.mainloop.clone();
                            let _stop =
                                stop_rx.attach(c.mainloop.loop_(), move |()| mainloop.quit());
                            c.mainloop.run();
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                })
                .map_err(|e| err("starting the virtual-device thread", e))?;
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(stop_tx),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(HostError::new("virtual-device thread exited")),
            }
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

/// PipeWire as Mixey's audio host. Creating one also creates Mixey's virtual devices.
pub struct PipeWireHost;

impl PipeWireHost {
    /// Connects to PipeWire and makes sure Mixey's virtual devices exist.
    pub fn new() -> Result<Self, HostError> {
        ensure_virtual_devices()?;
        Ok(Self)
    }
}

type Ready = mpsc::SyncSender<Result<(), HostError>>;

struct PwStream {
    stop: pw::channel::Sender<()>,
    error: Arc<Mutex<Option<HostError>>>,
    thread: Option<JoinHandle<()>>,
}

impl PwStream {
    /// Runs `body` on its own thread; returns once it reports that the stream connected.
    fn spawn<F>(name: &str, body: F) -> Result<Box<dyn Stream>, HostError>
    where
        F: FnOnce(
                &Ready,
                pw::channel::Receiver<()>,
                Arc<Mutex<Option<HostError>>>,
            ) -> Result<(), HostError>
            + Send
            + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (stop_tx, stop_rx) = pw::channel::channel::<()>();
        let error = Arc::new(Mutex::new(None));
        let thread_error = Arc::clone(&error);
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                if let Err(e) = body(&ready_tx, stop_rx, Arc::clone(&thread_error)) {
                    let _ = ready_tx.try_send(Err(e.clone()));
                    *thread_error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
                }
            })
            .map_err(|e| err("spawn audio thread", e))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(PwStream {
                stop: stop_tx,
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
                    "audio thread exited before the stream connected",
                ))
            }
        }
    }
}

impl Stream for PwStream {
    fn error(&self) -> Option<HostError> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for PwStream {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `node.latency` (`frames/rate`) for the buffer we want.
fn node_latency(config: StreamConfig) -> String {
    crate::naming::node_latency(config.sample_rate, config.buffer_ms)
}

/// The format we ask PipeWire for: interleaved stereo f32 at the engine's rate.
/// `layout`: SPA channel ids for a surround capture in the device's own layout; stereo otherwise.
fn format_params(sample_rate: u32, layout: Option<&[u32]>) -> Result<Vec<u8>, HostError> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(sample_rate);
    match layout {
        Some(ids) if ids.len() <= MAX_CAPTURE_CHANNELS => {
            info.set_channels(ids.len() as u32);
            let mut position = [0u32; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
            position[..ids.len()].copy_from_slice(ids);
            info.set_position(position);
        }
        _ => info.set_channels(FRAME_CHANNELS as u32),
    }
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|e| err("audio format", format!("{e:?}")))?
    .0
    .into_inner())
}

fn record_failures<D>(
    error: Arc<Mutex<Option<HostError>>>,
) -> impl FnMut(&pw::stream::Stream, &mut D, pw::stream::StreamState, pw::stream::StreamState) {
    move |_, _, _, new| {
        if let pw::stream::StreamState::Error(message) = new {
            *error.lock().unwrap_or_else(|p| p.into_inner()) =
                Some(HostError::new(format!("PipeWire stream failed: {message}")));
        }
    }
}

/// What the capture callbacks share: PipeWire calls them one at a time with this data.
struct CaptureData {
    sink: CaptureSink,
    /// Channels per frame as negotiated (2 unless a surround layout was asked for and granted).
    channels: usize,
    scratch: Vec<f32>,
    folded: Vec<f32>,
}

impl CaptureData {
    /// The negotiated format arrived: tell the downmix where each channel sits.
    fn format_changed(&mut self, param: &Pod) {
        let mut info = spa::param::audio::AudioInfoRaw::new();
        if info.parse(param).is_err() {
            return;
        }
        let channels = (info.channels() as usize).clamp(1, MAX_CAPTURE_CHANNELS);
        let raw = info.position();
        let mut positions = [ChannelPosition::Other; MAX_CAPTURE_CHANNELS];
        for (slot, &id) in positions.iter_mut().zip(raw.iter()).take(channels) {
            *slot = position_from_spa(id);
        }
        if channels == 2 && raw[0] == 0 {
            // Unpositioned stereo.
            positions[0] = ChannelPosition::FrontLeft;
            positions[1] = ChannelPosition::FrontRight;
        }
        self.channels = channels;
        if let Some(downmix) = self.sink.downmix.as_mut() {
            downmix.configure(&positions[..channels]);
        }
    }

    fn process(&mut self, stream: &pw::stream::Stream) {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let datas = buffer.datas_mut();
        let Some(data) = datas.first_mut() else {
            return;
        };
        let size = data.chunk().size() as usize;
        let Some(bytes) = data.data() else {
            return;
        };
        let channels = self.channels.max(1);
        let n = bytes_to_samples(&bytes[..size.min(bytes.len())], &mut self.scratch);
        let frames = (n / channels).min(self.folded.len() / FRAME_CHANNELS);
        let stereo = frames * FRAME_CHANNELS;
        let samples: &[f32] = match self.sink.downmix.as_mut() {
            Some(downmix) => {
                downmix.process(
                    &self.scratch[..frames * channels],
                    &mut self.folded[..stereo],
                );
                &self.folded[..stereo]
            }
            // Without a downmix the stream is always stereo.
            None => &self.scratch[..stereo],
        };
        let fit = stereo.min(self.sink.producer.slots());
        let fit = fit - fit % FRAME_CHANNELS;
        if let Ok(mut chunk) = self.sink.producer.write_chunk(fit) {
            let (a, b) = chunk.as_mut_slices();
            let split = a.len();
            a.copy_from_slice(&samples[..split]);
            b.copy_from_slice(&samples[split..fit]);
            chunk.commit_all();
        }
    }
}

/// `layout`: SPA channel ids to ask for (the device's own surround layout), or `None` for stereo.
#[allow(clippy::too_many_arguments)]
fn run_capture(
    target: Option<String>,
    loopback: bool,
    config: StreamConfig,
    layout: Option<Vec<u32>>,
    sink: CaptureSink,
    ready: &Ready,
    stop: pw::channel::Receiver<()>,
    error: Arc<Mutex<Option<HostError>>>,
) -> Result<(), HostError> {
    let c = connect()?;
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Production",
        *pw::keys::NODE_NAME => "mixey-input",
        *pw::keys::NODE_LATENCY => node_latency(config),
    };
    if let Some(target) = &target {
        props.insert(*pw::keys::TARGET_OBJECT, target.as_str());
    }
    if loopback {
        // Record what is played to a sink (its monitor), like WASAPI loopback.
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
    }
    let stream = pw::stream::StreamBox::new(&c.core, "mixey-input", props)
        .map_err(|e| err("creating the input stream", e))?;
    let mut data = CaptureData {
        sink,
        channels: FRAME_CHANNELS,
        scratch: vec![0.0f32; SCRATCH_SAMPLES * MAX_CAPTURE_CHANNELS / FRAME_CHANNELS],
        folded: vec![0.0f32; SCRATCH_SAMPLES],
    };
    // Until PipeWire reports the format, assume plain stereo.
    if let Some(downmix) = data.sink.downmix.as_mut() {
        downmix.configure(&[ChannelPosition::FrontLeft, ChannelPosition::FrontRight]);
    }
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(record_failures(Arc::clone(&error)))
        .param_changed(|_, data, id, param| {
            if id == spa::param::ParamType::Format.as_raw()
                && let Some(param) = param
            {
                data.format_changed(param);
            }
        })
        .process(|stream, data| data.process(stream))
        .register()
        .map_err(|e| err("input stream listener", e))?;

    let format = format_params(config.sample_rate, layout.as_deref())?;
    let mut params = [Pod::from_bytes(&format).ok_or_else(|| HostError::new("bad audio format"))?];
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(|e| err("connecting the input stream", e))?;
    let _ = ready.send(Ok(()));
    let mainloop = c.mainloop.clone();
    let _stop = stop.attach(c.mainloop.loop_(), move |()| mainloop.quit());
    c.mainloop.run();
    Ok(())
}
fn run_render(
    target: Option<String>,
    config: StreamConfig,
    mut source: RenderCallback,
    ready: &Ready,
    stop: pw::channel::Receiver<()>,
    error: Arc<Mutex<Option<HostError>>>,
) -> Result<(), HostError> {
    let c = connect()?;
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Production",
        *pw::keys::NODE_NAME => "mixey-output",
        *pw::keys::NODE_LATENCY => node_latency(config),
    };
    if let Some(target) = &target {
        props.insert(*pw::keys::TARGET_OBJECT, target.as_str());
    }
    let stream = pw::stream::StreamBox::new(&c.core, "mixey-output", props)
        .map_err(|e| err("creating the output stream", e))?;
    let mut scratch = vec![0.0f32; SCRATCH_SAMPLES];
    let stride = FRAME_CHANNELS * std::mem::size_of::<f32>();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(record_failures(Arc::clone(&error)))
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buffer.requested() as usize;
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let frames = if let Some(bytes) = data.data() {
                let capacity = (bytes.len() / stride).min(scratch.len() / FRAME_CHANNELS);
                // Fill only what PipeWire asked for, to keep latency at one quantum.
                let frames = if requested > 0 {
                    requested.min(capacity)
                } else {
                    capacity
                };
                let samples = &mut scratch[..frames * FRAME_CHANNELS];
                source(samples);
                samples_to_bytes(samples, bytes);
                frames
            } else {
                0
            };
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = (stride * frames) as _;
        })
        .register()
        .map_err(|e| err("output stream listener", e))?;

    let format = format_params(config.sample_rate, None)?;
    let mut params = [Pod::from_bytes(&format).ok_or_else(|| HostError::new("bad audio format"))?];
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(|e| err("connecting the output stream", e))?;
    let _ = ready.send(Ok(()));
    let mainloop = c.mainloop.clone();
    let _stop = stop.attach(c.mainloop.loop_(), move |()| mainloop.quit());
    c.mainloop.run();
    Ok(())
}

impl AudioHost for PipeWireHost {
    fn devices(&self) -> Result<Vec<DeviceInfo>, HostError> {
        list_devices()
    }

    fn apps(&self) -> Result<Vec<AudioApp>, HostError> {
        list_app_streams()
    }

    fn route_app(&self, app_id: &str, device_id: Option<&str>) -> Result<(), HostError> {
        route_streams(app_id, device_id.and_then(target_for))
    }

    fn start_capture(
        &self,
        device_id: &str,
        config: StreamConfig,
        sink: CaptureSink,
    ) -> Result<Box<dyn Stream>, HostError> {
        // A playback device (sink) is recorded through its monitor.
        let loopback = is_loopback(&list_devices()?, device_id);
        let target = target_for(device_id).map(str::to_owned);
        // Surround: ask for the device's own layout (7.1) instead of stereo, when it has one.
        let layout = match (&target, sink.native_layout && sink.downmix.is_some()) {
            (Some(node), true) => node_layout(node)?,
            _ => None,
        };
        PwStream::spawn("mixey-capture", move |ready, stop, error| {
            run_capture(target, loopback, config, layout, sink, ready, stop, error)
        })
    }

    fn start_render(
        &self,
        device_id: &str,
        config: StreamConfig,
        source: RenderCallback,
    ) -> Result<Box<dyn Stream>, HostError> {
        let target = target_for(device_id).map(str::to_owned);
        PwStream::spawn("mixey-render", move |ready, stop, error| {
            run_render(target, config, source, ready, stop, error)
        })
    }
}
