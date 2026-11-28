//! The Mixey desktop app: the audio engine runs here (through `mixey-session`), the web UI
//! controls it with the commands below, and closing the window keeps it running in the tray.
//!
//! Every change made in the UI is applied live and saved into the session file, so Mixey comes
//! back the same way next time. Preset files are never modified: edits are stored as the
//! session's own per-channel overrides.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mixey_denoise::DenoiseMode;
use mixey_dsp::{CompressorSettings, EqSettings, GateSettings};
use mixey_host::{AudioHost, Direction};
use mixey_presets::{DenoiseChoice, Preset};
use mixey_session::{
    CHANNELS, Latency, RunningSession, SessionConfig, SessionSummary, Status, channel_index,
    mix_index,
};
use mixey_spatial::SpatialSettings;
use mixey_voice::{VoiceSettings, VoiceSpec, VoiceStyle};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// Everything the commands share. Commands are `async`, so they run on worker threads and
/// never on the window's main thread (which COM has claimed for WebView2).
#[derive(Default)]
struct AppState {
    session: Mutex<Option<RunningSession>>,
    /// The configuration of the running (or last) session, kept in step with live edits.
    config: Mutex<SessionConfig>,
    /// Set when resuming the last session at launch failed (or a hotkey action failed).
    startup_error: Mutex<Option<String>>,
    /// The voice in use before the voice hotkey switched it off.
    last_voice: Mutex<Option<VoiceSettings>>,
    /// Set while a device has gone away and Mixey keeps retrying the session.
    recovering: Mutex<Option<String>>,
}

type CommandResult<T> = Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(windows)]
fn platform_host() -> CommandResult<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_win::WasapiHost::new()))
}

#[cfg(target_os = "linux")]
fn platform_host() -> CommandResult<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_pw::PipeWireHost::new().map_err(text)?))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_host() -> CommandResult<Box<dyn AudioHost>> {
    Err("Mixey supports Windows and Linux; this platform has no audio host yet".into())
}

fn config_path(app: &AppHandle) -> CommandResult<PathBuf> {
    let dir = app.path().app_config_dir().map_err(text)?;
    Ok(dir.join("session.toml"))
}

fn save_config(app: &AppHandle, config: &SessionConfig) -> CommandResult<()> {
    let path = config_path(app)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    std::fs::write(&path, toml::to_string(config).map_err(text)?).map_err(text)
}

/// Applies `edit` to the stored config and saves it.
fn remember(
    app: &AppHandle,
    state: &State<'_, AppState>,
    edit: impl FnOnce(&mut SessionConfig),
) -> CommandResult<()> {
    let mut config = state.config.lock().map_err(text)?;
    edit(&mut config);
    save_config(app, &config)
}

#[derive(Serialize)]
struct DeviceDto {
    id: String,
    name: String,
    /// "capture" or "render".
    direction: &'static str,
    is_default: bool,
    cable: Option<&'static str>,
}

#[tauri::command(async)]
fn devices() -> CommandResult<Vec<DeviceDto>> {
    let host = platform_host()?;
    Ok(host
        .devices()
        .map_err(text)?
        .into_iter()
        .map(|d| DeviceDto {
            direction: match d.direction {
                Direction::Capture => "capture",
                Direction::Render => "render",
            },
            cable: d.cable.map(|c| c.label()),
            id: d.id,
            name: d.name,
            is_default: d.is_default,
        })
        .collect())
}

#[derive(Serialize)]
struct PresetInfo {
    name: String,
    path: PathBuf,
}

fn presets_in(dir: &Path, out: &mut Vec<PresetInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "toml")
            && let Ok(preset) = Preset::load(&path)
        {
            let name = preset.name.unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            out.push(PresetInfo { name, path });
        }
    }
}

/// Presets shipped with the app, then the user's own (in the app's config folder).
#[tauri::command(async)]
fn presets(app: AppHandle) -> CommandResult<Vec<PresetInfo>> {
    let mut out = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        presets_in(&dir.join("presets"), &mut out);
    }
    if let Ok(dir) = app.path().app_config_dir() {
        presets_in(&dir.join("presets"), &mut out);
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    Ok(out)
}

/// The last session the user started, or an empty one.
#[tauri::command(async)]
fn load_config(app: AppHandle, state: State<'_, AppState>) -> CommandResult<SessionConfig> {
    let path = config_path(&app)?;
    let config = if path.exists() {
        SessionConfig::load(&path).map_err(|e| format!("{e:#}"))?
    } else {
        SessionConfig::default()
    };
    *state.config.lock().map_err(text)? = config.clone();
    Ok(config)
}

/// Starts (or restarts) the audio with `config`, and remembers it for next time. Effect edits
/// and levels from the previous session carry over when the devices change.
#[tauri::command(async)]
fn start(
    app: AppHandle,
    state: State<'_, AppState>,
    mut config: SessionConfig,
) -> CommandResult<SessionSummary> {
    {
        let previous = state.config.lock().map_err(text)?;
        if config.channels.is_empty() {
            config.channels = previous.channels.clone();
        }
        if config.sends.is_empty() {
            config.sends = previous.sends.clone();
        }
        if config.volume.is_empty() {
            config.volume = previous.volume.clone();
        }
        if config.balance.is_none() {
            config.balance = previous.balance;
        }
        // Owned by the settings dialog, not the device setup.
        config.latency = previous.latency;
    }
    *state.recovering.lock().map_err(text)? = None;
    let mut slot = state.session.lock().map_err(text)?;
    // Release the devices before opening them again.
    *slot = None;
    let host = platform_host()?;
    let session = RunningSession::start(host.as_ref(), &config).map_err(|e| format!("{e:#}"))?;
    let summary = session.summary().clone();
    *slot = Some(session);
    drop(slot);
    save_config(&app, &config)?;
    *state.config.lock().map_err(text)? = config;
    Ok(summary)
}

#[tauri::command(async)]
fn low_latency(state: State<'_, AppState>) -> CommandResult<bool> {
    Ok(state.config.lock().map_err(text)?.latency == Latency::Low)
}

/// Switches between normal and low latency, restarting the audio if it is running (the device
/// buffers are chosen when the streams open).
#[tauri::command(async)]
fn set_low_latency(
    app: AppHandle,
    state: State<'_, AppState>,
    low: bool,
) -> CommandResult<Option<SessionSummary>> {
    let latency = if low { Latency::Low } else { Latency::Normal };
    let previous = state.config.lock().map_err(text)?.latency;
    remember(&app, &state, |c| c.latency = latency)?;
    let config = state.config.lock().map_err(text)?.clone();
    let mut slot = state.session.lock().map_err(text)?;
    if slot.is_none() {
        return Ok(None);
    }
    *slot = None;
    let host = platform_host()?;
    match RunningSession::start(host.as_ref(), &config) {
        Ok(session) => {
            let summary = session.summary().clone();
            *slot = Some(session);
            Ok(Some(summary))
        }
        Err(e) => {
            // Never leave the audio off because of a settings switch: go back to what worked.
            let failure = format!("Could not switch latency: {e:#}");
            let mut old = config;
            old.latency = previous;
            match RunningSession::start(host.as_ref(), &old) {
                Ok(session) => *slot = Some(session),
                Err(e) => {
                    *state.recovering.lock().map_err(text)? =
                        Some(format!("{failure}; restarting also failed: {e:#}"));
                }
            }
            drop(slot);
            remember(&app, &state, |c| c.latency = previous)?;
            Err(failure)
        }
    }
}

#[tauri::command(async)]
fn stop(state: State<'_, AppState>) -> CommandResult<()> {
    *state.recovering.lock().map_err(text)? = None;
    *state.session.lock().map_err(text)? = None;
    Ok(())
}

/// Why Mixey is waiting to reconnect, while it is.
#[tauri::command(async)]
fn recovery_status(state: State<'_, AppState>) -> CommandResult<Option<String>> {
    Ok(state.recovering.lock().map_err(text)?.clone())
}

fn with_session<T>(
    state: &State<'_, AppState>,
    f: impl FnOnce(&RunningSession) -> CommandResult<T>,
) -> CommandResult<T> {
    let slot = state.session.lock().map_err(text)?;
    let session = slot.as_ref().ok_or("Mixey is not running")?;
    f(session)
}

/// Meters and settings; `None` while stopped. The UI polls this.
#[tauri::command(async)]
fn status(state: State<'_, AppState>) -> CommandResult<Option<Status>> {
    let slot = state.session.lock().map_err(text)?;
    Ok(slot.as_ref().map(RunningSession::status))
}

#[tauri::command(async)]
fn summary(state: State<'_, AppState>) -> CommandResult<Option<SessionSummary>> {
    let slot = state.session.lock().map_err(text)?;
    Ok(slot.as_ref().map(|s| s.summary().clone()))
}

#[tauri::command(async)]
fn set_volume(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    volume: f32,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_channel_gain(index, volume).map_err(text)
    })?;
    remember(&app, &state, |c| {
        c.volume.insert(channel, volume);
    })
}

#[tauri::command(async)]
fn set_mute(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    muted: bool,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_channel_mute(index, muted).map_err(text)
    })?;
    remember(&app, &state, |c| {
        c.mute.retain(|m| m != &channel);
        if muted {
            c.mute.push(channel);
        }
    })
}

#[tauri::command(async)]
fn set_mix_mute(state: State<'_, AppState>, mix: String, muted: bool) -> CommandResult<()> {
    let index = mix_index(&mix).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_mix_mute(index, muted).map_err(text)
    })
}

#[tauri::command(async)]
fn set_mix_volume(state: State<'_, AppState>, mix: String, volume: f32) -> CommandResult<()> {
    let index = mix_index(&mix).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_mix_gain(index, volume).map_err(text)
    })
}

#[tauri::command(async)]
fn set_send(
    app: AppHandle,
    state: State<'_, AppState>,
    mix: String,
    channel: String,
    level: f32,
) -> CommandResult<()> {
    let m = mix_index(&mix).map_err(text)?;
    let c = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| s.control().set_send(m, c, level).map_err(text))?;
    remember(&app, &state, |config| {
        config.sends.entry(mix).or_default().insert(channel, level);
    })
}

#[tauri::command(async)]
fn set_balance(app: AppHandle, state: State<'_, AppState>, value: f32) -> CommandResult<()> {
    with_session(&state, |s| s.control().set_balance(0, value).map_err(text))?;
    remember(&app, &state, |c| c.balance = Some(value))
}

/// A voice as stored in the session file: every setting spelled out.
fn voice_spec(s: &VoiceSettings) -> VoiceSpec {
    VoiceSpec {
        style: None,
        enabled: Some(s.enabled),
        pitch_semitones: Some(s.pitch_semitones),
        formant_semitones: Some(s.formant_semitones),
        preserve_formants: Some(s.preserve_formants),
        ring_hz: Some(s.ring_hz),
        ring_mix: Some(s.ring_mix),
        radio: Some(s.radio),
        drive: Some(s.drive),
        echo_ms: Some(s.echo_ms),
        echo_feedback: Some(s.echo_feedback),
        echo_mix: Some(s.echo_mix),
    }
}

fn apply_voice(
    app: &AppHandle,
    state: &State<'_, AppState>,
    settings: &VoiceSettings,
) -> CommandResult<VoiceSettings> {
    let applied = with_session(state, |s| {
        let voice = s
            .voice()
            .ok_or("the voice changer needs a mic input in the session")?;
        voice.apply(settings);
        Ok(voice.settings())
    })?;
    remember(app, state, |c| {
        c.channels.entry("mic".into()).or_default().voice = Some(voice_spec(&applied));
    })?;
    Ok(applied)
}

/// `style`: one of the voice styles, or `None` for your normal voice.
#[tauri::command(async)]
fn set_voice(
    app: AppHandle,
    state: State<'_, AppState>,
    style: Option<String>,
) -> CommandResult<VoiceSettings> {
    let settings = match style {
        None => VoiceSettings::off(),
        Some(name) => name.parse::<VoiceStyle>()?.settings(),
    };
    apply_voice(&app, &state, &settings)
}

#[tauri::command(async)]
fn set_voice_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: VoiceSettings,
) -> CommandResult<VoiceSettings> {
    apply_voice(&app, &state, &settings)
}

#[derive(Serialize)]
struct VoiceStyleInfo {
    name: &'static str,
    settings: VoiceSettings,
}

/// Every voice style with its settings, so the UI can tell which one is active.
#[tauri::command]
fn voice_styles() -> Vec<VoiceStyleInfo> {
    VoiceStyle::ALL
        .iter()
        .map(|s| VoiceStyleInfo {
            name: s.name(),
            settings: s.settings(),
        })
        .collect()
}

/// A channel's editable effects, read from the running engine.
#[derive(Serialize)]
struct ChannelEffects {
    channel: String,
    /// "off", "rnnoise" or "deepfilternet".
    denoise: &'static str,
    /// DeepFilterNet strength in dB (100 = no limit).
    denoise_strength_db: f32,
    eq: EqSettings,
    /// `None` when the channel has no gate (only the mic always has one).
    gate: Option<GateSettings>,
    compressor: Option<CompressorSettings>,
    limiter: bool,
    /// Headphone surround (`None` on the mic).
    spatial: Option<SpatialSettings>,
    /// Channels the device delivers: 2 for a stereo source, 6 or 8 for real surround.
    source_channels: u32,
}

#[tauri::command(async)]
fn channel_effects(state: State<'_, AppState>, channel: String) -> CommandResult<ChannelEffects> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        let c = s
            .controls(index)
            .ok_or_else(|| format!("{channel} has no input in this session"))?;
        Ok(ChannelEffects {
            channel: CHANNELS[index].to_owned(),
            denoise: denoise_name(c.denoise.mode()),
            denoise_strength_db: c.denoise.strength_db(),
            eq: c.eq.settings(),
            gate: c.gate.as_ref().map(|g| g.settings()),
            compressor: c.compressor.as_ref().map(|g| g.settings()),
            limiter: c.limiter,
            spatial: c.spatial.as_ref().map(|sp| sp.settings()),
            source_channels: c.spatial.as_ref().map_or(2, |sp| sp.source_channels()),
        })
    })
}

#[tauri::command(async)]
fn set_eq(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    eq: EqSettings,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        let c = s.controls(index).ok_or("that channel has no input")?;
        c.eq.apply(&eq);
        Ok(())
    })?;
    remember(&app, &state, |c| {
        c.channels.entry(channel).or_default().eq = Some(eq);
    })
}

/// Turns headphone surround on or off (and sets its room) for a channel. If the input was
/// opened without surround, the audio restarts so the device can be opened in its own layout
/// (7.1); the new summary is returned then.
#[tauri::command(async)]
fn set_spatial(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    spatial: SpatialSettings,
) -> CommandResult<Option<SessionSummary>> {
    let index = channel_index(&channel).map_err(text)?;
    let reopen = with_session(&state, |s| {
        let c = s.controls(index).ok_or("that channel has no input")?;
        let control = c
            .spatial
            .as_ref()
            .ok_or("surround is not available on the mic")?;
        control.set(spatial);
        let opened_native = s
            .summary()
            .inputs
            .iter()
            .any(|i| i.channel == CHANNELS[index] && i.native_layout);
        Ok(spatial.enabled && !opened_native)
    })?;
    remember(&app, &state, |c| {
        c.channels.entry(channel).or_default().spatial = Some(spatial);
    })?;
    if !reopen {
        return Ok(None);
    }
    let config = state.config.lock().map_err(text)?.clone();
    let mut slot = state.session.lock().map_err(text)?;
    *slot = None;
    let host = platform_host()?;
    match RunningSession::start(host.as_ref(), &config) {
        Ok(session) => {
            let summary = session.summary().clone();
            *slot = Some(session);
            Ok(Some(summary))
        }
        Err(e) => {
            let message = format!("Could not restart the audio for surround: {e:#}");
            *state.recovering.lock().map_err(text)? = Some(message.clone());
            Err(message)
        }
    }
}

fn denoise_name(mode: DenoiseMode) -> &'static str {
    match mode {
        DenoiseMode::Off => "off",
        DenoiseMode::Rnnoise => "rnnoise",
        DenoiseMode::DeepFilter => "deepfilternet",
    }
}

fn denoise_choice(name: &str) -> CommandResult<(DenoiseMode, DenoiseChoice)> {
    match name {
        "off" => Ok((DenoiseMode::Off, DenoiseChoice::Off)),
        "rnnoise" => Ok((DenoiseMode::Rnnoise, DenoiseChoice::Rnnoise)),
        "deepfilternet" => Ok((DenoiseMode::DeepFilter, DenoiseChoice::DeepFilterNet)),
        other => Err(format!("unknown noise suppression {other:?}")),
    }
}

/// Sets a channel's noise suppression: `mode` is "off", "rnnoise" or "deepfilternet", and
/// `strength_db` (DeepFilterNet only) how far noise may be pushed down. An explicit "off" is
/// saved too, so it overrides a preset that turns suppression on.
#[tauri::command(async)]
fn set_denoise(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    mode: String,
    strength_db: Option<f32>,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    let (engine, choice) = denoise_choice(&mode)?;
    with_session(&state, |s| {
        let c = s.controls(index).ok_or("that channel has no input")?;
        if let Some(db) = strength_db {
            c.denoise.set_strength_db(db);
        }
        c.denoise.set_mode(engine);
        Ok(())
    })?;
    remember(&app, &state, |c| {
        let section = c.channels.entry(channel).or_default();
        section.denoise = Some(choice);
        if strength_db.is_some() {
            section.denoise_strength_db = strength_db;
        }
    })
}
#[tauri::command(async)]
fn set_gate(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    gate: GateSettings,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        let g = s
            .controls(index)
            .and_then(|c| c.gate.as_ref())
            .ok_or("that channel has no gate")?;
        g.apply(&gate);
        Ok(())
    })?;
    remember(&app, &state, |c| {
        c.channels.entry(channel).or_default().gate = Some(gate);
    })
}

#[tauri::command(async)]
fn set_compressor(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    compressor: CompressorSettings,
) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        let k = s
            .controls(index)
            .and_then(|c| c.compressor.as_ref())
            .ok_or("that channel has no compressor")?;
        k.apply(&compressor);
        Ok(())
    })?;
    remember(&app, &state, |c| {
        c.channels.entry(channel).or_default().compressor = Some(compressor);
    })
}

/// An app that plays audio, and the Mixey channel it is routed to (if any).
#[derive(Serialize)]
struct AppRoute {
    id: String,
    name: String,
    /// The channel whose playback device the app is pinned to.
    channel: Option<String>,
    /// Pinned to some device that is not a Mixey channel.
    elsewhere: bool,
}

/// Apps playing audio, matched against the running session's channels.
#[tauri::command(async)]
fn apps(state: State<'_, AppState>) -> CommandResult<Vec<AppRoute>> {
    let host = platform_host()?;
    let apps = host.apps().map_err(text)?;
    let inputs = {
        let slot = state.session.lock().map_err(text)?;
        slot.as_ref()
            .map(|s| s.summary().inputs.clone())
            .unwrap_or_default()
    };
    Ok(apps
        .into_iter()
        .map(|app| {
            let channel = app.device_id.as_ref().and_then(|dev| {
                inputs
                    .iter()
                    .find(|i| i.loopback && &i.device_id == dev)
                    .map(|i| i.channel.clone())
            });
            AppRoute {
                elsewhere: app.device_id.is_some() && channel.is_none(),
                id: app.id,
                name: app.name,
                channel,
            }
        })
        .collect())
}

/// Sends an app to a channel (to the playback device that feeds it), or back to the system
/// default with `None`. Windows remembers the choice for that app.
#[tauri::command(async)]
fn route_app(
    state: State<'_, AppState>,
    app_id: String,
    channel: Option<String>,
) -> CommandResult<()> {
    let device_id = match &channel {
        None => None,
        Some(name) => {
            let slot = state.session.lock().map_err(text)?;
            let session = slot.as_ref().ok_or("start Mixey before routing apps")?;
            let input = session
                .summary()
                .inputs
                .iter()
                .find(|i| &i.channel == name)
                .ok_or_else(|| format!("the {name} channel has no input"))?;
            if !input.loopback {
                return Err(format!(
                    "the {name} channel listens to a recording device ({}); apps can only be sent to a \
                     channel that listens to a playback device, such as a virtual cable's Input side",
                    input.device
                ));
            }
            Some(input.device_id.clone())
        }
    };
    platform_host()?
        .route_app(&app_id, device_id.as_deref())
        .map_err(text)
}

/// A file name for a preset: lowercase letters, digits and dashes.
fn preset_file_name(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "preset.toml".to_owned()
    } else {
        format!("{slug}.toml")
    }
}

/// Saves the effects running on every channel as a preset in the user's presets folder.
#[tauri::command(async)]
fn save_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> CommandResult<PresetInfo> {
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err("give the preset a name".into());
    }
    let preset = with_session(&state, |s| {
        let mut preset = Preset {
            name: Some(name.clone()),
            ..Preset::default()
        };
        for (index, channel) in CHANNELS.iter().enumerate() {
            let Some(c) = s.controls(index) else { continue };
            let eq = c.eq.settings();
            let section = mixey_presets::ChannelPreset {
                denoise: match c.denoise.mode() {
                    DenoiseMode::Off => None,
                    DenoiseMode::Rnnoise => Some(DenoiseChoice::Rnnoise),
                    DenoiseMode::DeepFilter => Some(DenoiseChoice::DeepFilterNet),
                },
                denoise_strength_db: (c.denoise.mode() == DenoiseMode::DeepFilter)
                    .then(|| c.denoise.strength_db()),
                gate: c.gate.as_ref().map(|g| g.settings()).filter(|g| g.enabled),
                voice: c
                    .voice
                    .as_ref()
                    .map(|v| v.settings())
                    .filter(|v| v.enabled)
                    .map(|v| voice_spec(&v)),
                eq: (!eq.bands.is_empty() || eq.preamp_db != 0.0).then_some(eq),
                compressor: c
                    .compressor
                    .as_ref()
                    .map(|k| k.settings())
                    .filter(|k| k.enabled),
                limiter_ceiling_db: c.limiter.then_some(-1.0),
                spatial: c
                    .spatial
                    .as_ref()
                    .map(|s| s.settings())
                    .filter(|s| s.enabled),
            };
            if section != mixey_presets::ChannelPreset::default() {
                preset.channels.insert((*channel).to_owned(), section);
            }
        }
        Ok(preset)
    })?;
    let dir = app.path().app_config_dir().map_err(text)?.join("presets");
    std::fs::create_dir_all(&dir).map_err(text)?;
    let path = dir.join(preset_file_name(&name));
    preset.save(&path).map_err(text)?;
    Ok(PresetInfo { name, path })
}

/// Reads an Equalizer APO / AutoEQ file chosen by the user. Returns the EQ and what was skipped.
#[derive(Serialize)]
struct EqImport {
    eq: EqSettings,
    warnings: Vec<String>,
}

#[tauri::command(async)]
fn import_eq_text(text: String) -> EqImport {
    let import = mixey_presets::parse_apo(&text);
    EqImport {
        eq: import.settings,
        warnings: import.warnings,
    }
}

/// App preferences, in `settings.toml` next to the session. Starting at sign-in is not stored
/// here: the operating system's own autostart entry is the single source of truth for it.
#[derive(Clone, Serialize, serde::Deserialize)]
#[serde(default)]
struct AppSettings {
    /// Start the last session as soon as Mixey opens.
    resume_on_launch: bool,
    /// Global hotkey that switches the voice changer on and off, e.g. "Ctrl+Shift+V".
    shortcut_voice: Option<String>,
    /// Global hotkey that mutes and unmutes the mic.
    shortcut_mute_mic: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            resume_on_launch: true,
            shortcut_voice: None,
            shortcut_mute_mic: None,
        }
    }
}

fn settings_path(app: &AppHandle) -> CommandResult<PathBuf> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(text)?
        .join("settings.toml"))
}

fn load_settings(app: &AppHandle) -> AppSettings {
    settings_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

#[derive(Serialize, serde::Deserialize)]
struct SettingsDto {
    start_at_login: bool,
    resume_on_launch: bool,
    shortcut_voice: Option<String>,
    shortcut_mute_mic: Option<String>,
}

#[tauri::command(async)]
fn get_settings(app: AppHandle) -> SettingsDto {
    let stored = load_settings(&app);
    SettingsDto {
        start_at_login: app.autolaunch().is_enabled().unwrap_or(false),
        resume_on_launch: stored.resume_on_launch,
        shortcut_voice: stored.shortcut_voice,
        shortcut_mute_mic: stored.shortcut_mute_mic,
    }
}

#[tauri::command(async)]
fn set_settings(app: AppHandle, settings: SettingsDto) -> CommandResult<SettingsDto> {
    let autolaunch = app.autolaunch();
    if settings.start_at_login {
        autolaunch.enable().map_err(text)?;
    } else if autolaunch.is_enabled().unwrap_or(false) {
        autolaunch.disable().map_err(text)?;
    }
    let path = settings_path(&app)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    let clean = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let stored = AppSettings {
        resume_on_launch: settings.resume_on_launch,
        shortcut_voice: clean(settings.shortcut_voice),
        shortcut_mute_mic: clean(settings.shortcut_mute_mic),
    };
    // Register first: an invalid or taken shortcut is reported and nothing is saved.
    apply_shortcuts(&app, &stored)?;
    std::fs::write(&path, toml::to_string(&stored).map_err(text)?).map_err(text)?;
    Ok(get_settings(app))
}

fn parse_shortcut(text: &str) -> CommandResult<Shortcut> {
    text.parse::<Shortcut>()
        .map_err(|e| format!("{text:?} is not a valid shortcut: {e}"))
}

/// Replaces the registered global hotkeys with the ones in `settings`.
fn apply_shortcuts(app: &AppHandle, settings: &AppSettings) -> CommandResult<()> {
    let shortcuts = app.global_shortcut();
    shortcuts.unregister_all().map_err(text)?;
    let wanted = [&settings.shortcut_voice, &settings.shortcut_mute_mic];
    let parsed: Vec<Shortcut> = wanted
        .iter()
        .filter_map(|s| s.as_deref())
        .map(parse_shortcut)
        .collect::<CommandResult<_>>()?;
    if parsed.len() == 2 && parsed[0] == parsed[1] {
        return Err("the two shortcuts must be different".into());
    }
    for shortcut in parsed {
        shortcuts.register(shortcut).map_err(|e| {
            format!(
                "could not use {}: {e} (another app may already use it)",
                shortcut.into_string()
            )
        })?;
    }
    Ok(())
}

/// Runs when a registered hotkey is pressed (also while a game has focus).
fn on_shortcut(app: &AppHandle, shortcut: &Shortcut) {
    let settings = load_settings(app);
    let matches = |s: &Option<String>| {
        s.as_deref()
            .and_then(|s| s.parse::<Shortcut>().ok())
            .is_some_and(|s| &s == shortcut)
    };
    let state = app.state::<AppState>();
    let result = if matches(&settings.shortcut_voice) {
        toggle_voice(app, &state)
    } else if matches(&settings.shortcut_mute_mic) {
        toggle_mic_mute(app, &state)
    } else {
        Ok(())
    };
    if let Err(e) = result
        && let Ok(mut slot) = state.startup_error.lock()
    {
        *slot = Some(e);
    }
}

/// Voice changer on/off: off remembers the current voice, on brings it back (Deep the first time).
fn toggle_voice(app: &AppHandle, state: &State<'_, AppState>) -> CommandResult<()> {
    let current = with_session(state, |s| {
        Ok(s.voice()
            .ok_or("the voice changer needs a mic input in the session")?
            .settings())
    })?;
    let next = if current.enabled {
        *state.last_voice.lock().map_err(text)? = Some(current);
        VoiceSettings::off()
    } else {
        state
            .last_voice
            .lock()
            .map_err(text)?
            .unwrap_or_else(|| VoiceStyle::Deep.settings())
    };
    apply_voice(app, state, &next).map(|_| ())
}

fn toggle_mic_mute(app: &AppHandle, state: &State<'_, AppState>) -> CommandResult<()> {
    let index = channel_index("mic").map_err(text)?;
    let muted = with_session(state, |s| {
        let now = !s.control().channel_muted(index).unwrap_or(false);
        s.control().set_channel_mute(index, now).map_err(text)?;
        Ok(now)
    })?;
    remember(app, state, |c| {
        c.mute.retain(|m| m != "mic");
        if muted {
            c.mute.push("mic".into());
        }
    })
}

/// Why the session could not be resumed at launch, once; the UI shows it.
#[tauri::command(async)]
fn take_startup_error(state: State<'_, AppState>) -> CommandResult<Option<String>> {
    Ok(state.startup_error.lock().map_err(text)?.take())
}

/// Starts the saved session in the background, so the window opens without waiting for devices.
fn resume_last_session(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let result = (|| -> CommandResult<()> {
            let path = config_path(&app)?;
            if !path.exists() {
                return Ok(());
            }
            let config = SessionConfig::load(&path).map_err(|e| format!("{e:#}"))?;
            if config.inputs.is_empty() || config.outputs.is_empty() {
                return Ok(());
            }
            let host = platform_host()?;
            let session =
                RunningSession::start(host.as_ref(), &config).map_err(|e| format!("{e:#}"))?;
            *state.session.lock().map_err(text)? = Some(session);
            *state.config.lock().map_err(text)? = config;
            Ok(())
        })();
        // A device that is not there yet (headset still off): keep retrying in the background.
        if let Err(e) = result
            && let Ok(mut recovering) = state.recovering.lock()
        {
            *recovering = Some(format!("Could not start your last session: {e}"));
        }
    });
}

/// How often the watchdog checks the session and retries a lost device.
const WATCHDOG_PERIOD: std::time::Duration = std::time::Duration::from_secs(2);

/// Restarts the session when the saved setup now resolves to different devices: for example
/// the Windows default output changed (headset plugged in) and the session uses "default".
fn follow_device_changes(state: &State<'_, AppState>) {
    if state.recovering.lock().map(|r| r.is_some()).unwrap_or(true) {
        return;
    }
    let config = match state.config.lock() {
        Ok(c) => c.clone(),
        Err(_) => return,
    };
    let Ok(host) = platform_host() else { return };
    let Ok(devices) = host.devices() else { return };
    let Ok(mut slot) = state.session.lock() else {
        return;
    };
    if !slot
        .as_ref()
        .is_some_and(|s| s.devices_changed(&config, &devices))
    {
        return;
    }
    // Release the old devices first, then open the new ones.
    *slot = None;
    match RunningSession::start(host.as_ref(), &config) {
        Ok(session) => *slot = Some(session),
        Err(e) => {
            if let Ok(mut recovering) = state.recovering.lock() {
                *recovering = Some(format!(
                    "Your devices changed and Mixey could not switch: {e:#}"
                ));
            }
        }
    }
}

/// Keeps audio going when a device disappears (a wireless headset sleeping, a USB unplug): the
/// session is released and retried until its devices are back. Stop cancels the retrying.
fn spawn_watchdog(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut tick: u32 = 0;
        loop {
            std::thread::sleep(WATCHDOG_PERIOD);
            tick = tick.wrapping_add(1);
            let state = app.state::<AppState>();
            if tick.is_multiple_of(3) {
                follow_device_changes(&state);
            }
            // A stopped device ends the session; remember why and release the rest.
            let lost = state.session.lock().ok().and_then(|mut slot| {
                let error = slot.as_ref().and_then(RunningSession::error)?;
                *slot = None;
                Some(error)
            });
            if let Some(error) = lost
                && let Ok(mut recovering) = state.recovering.lock()
            {
                *recovering = Some(error);
            }
            let Some(reason) = state.recovering.lock().ok().and_then(|r| r.clone()) else {
                continue;
            };
            let config = match state.config.lock() {
                Ok(c) => c.clone(),
                Err(_) => continue,
            };
            let attempt = platform_host().and_then(|host| {
                RunningSession::start(host.as_ref(), &config).map_err(|e| format!("{e:#}"))
            });
            let Ok(mut recovering) = state.recovering.lock() else {
                continue;
            };
            // Stop (or a manual Start) may have happened meanwhile: then leave it alone.
            if recovering.is_none() {
                continue;
            }
            match attempt {
                Ok(session) => {
                    if let Ok(mut slot) = state.session.lock()
                        && slot.is_none()
                    {
                        *slot = Some(session);
                    }
                    *recovering = None;
                }
                Err(e) => {
                    let first = reason
                        .split(" Retrying")
                        .next()
                        .unwrap_or(&reason)
                        .to_owned();
                    *recovering = Some(format!("{first} Retrying: {e}"));
                }
            }
        }
    });
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        // Must come first: a second launch shows this instance instead of starting another
        // engine that would fight over the same devices.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            // Started at sign-in: open hidden in the tray.
            Some(vec!["--minimized"]),
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        on_shortcut(app, shortcut);
                    }
                })
                .build(),
        )
        .manage(AppState::default())
        .setup(|app| {
            // The window is created hidden (tauri.conf.json) so a sign-in start never flashes it.
            if !std::env::args().any(|a| a == "--minimized") {
                show_main_window(app.handle());
            }
            let settings = load_settings(app.handle());
            if let Err(e) = apply_shortcuts(app.handle(), &settings) {
                let state = app.state::<AppState>();
                if let Ok(mut slot) = state.startup_error.lock() {
                    *slot = Some(format!("Hotkeys: {e}"));
                }
            }
            if settings.resume_on_launch {
                resume_last_session(app.handle());
            }
            spawn_watchdog(app.handle());
            let open = MenuItem::with_id(app, "open", "Open Mixey", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Mixey", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let mut tray = TrayIconBuilder::with_id("mixey")
                .tooltip("Mixey")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main_window(app),
                    "quit" => {
                        // Stop the audio cleanly before exiting.
                        if let Some(state) = app.try_state::<AppState>()
                            && let Ok(mut slot) = state.session.lock()
                        {
                            *slot = None;
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it; audio keeps running until "Quit Mixey" in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            devices,
            presets,
            load_config,
            set_spatial,
            low_latency,
            set_low_latency,
            start,
            stop,
            status,
            summary,
            set_volume,
            set_mute,
            set_mix_mute,
            set_mix_volume,
            set_send,
            set_balance,
            set_voice,
            set_voice_settings,
            voice_styles,
            channel_effects,
            set_eq,
            set_gate,
            set_compressor,
            import_eq_text,
            save_preset,
            get_settings,
            set_settings,
            take_startup_error,
            apps,
            route_app,
            set_denoise,
            recovery_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Mixey");
}

#[cfg(test)]
mod tests {
    use super::{parse_shortcut, preset_file_name};

    #[test]
    fn shortcuts_parse_from_recorded_keys() {
        assert!(parse_shortcut("Ctrl+Shift+V").is_ok());
        assert!(parse_shortcut("Alt+F8").is_ok());
        assert!(parse_shortcut("Ctrl+Alt+Digit1").is_ok());
        assert_eq!(
            parse_shortcut("Ctrl+Shift+KeyV").unwrap(),
            parse_shortcut("Ctrl+Shift+V").unwrap()
        );
        let err = parse_shortcut("Ctrl+Banana").unwrap_err();
        assert!(err.contains("not a valid shortcut"), "{err}");
    }

    #[test]
    fn preset_names_become_safe_file_names() {
        assert_eq!(preset_file_name("My Mic: Night!"), "my-mic-night.toml");
        assert_eq!(preset_file_name("  ../../evil  "), "evil.toml");
        assert_eq!(preset_file_name("???"), "preset.toml");
    }
}
