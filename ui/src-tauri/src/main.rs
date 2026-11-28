//! The Mixey desktop app: the audio engine runs here (through `mixey-session`), the web UI
//! controls it with the commands below, and closing the window keeps it running in the tray.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mixey_host::{AudioHost, Direction};
use mixey_presets::Preset;
use mixey_session::{
    RunningSession, SessionConfig, SessionSummary, Status, channel_index, mix_index,
};
use mixey_voice::{VoiceSettings, VoiceStyle};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};

/// Everything the commands share. Commands are `async`, so they run on worker threads and
/// never on the window's main thread (which COM has claimed for WebView2).
#[derive(Default)]
struct AppState {
    session: Mutex<Option<RunningSession>>,
}

type CommandResult<T> = Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(windows)]
fn platform_host() -> CommandResult<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_win::WasapiHost::new()))
}

#[cfg(not(windows))]
fn platform_host() -> CommandResult<Box<dyn AudioHost>> {
    Err("this platform's audio support is not built yet (PipeWire is planned)".into())
}

fn config_path(app: &AppHandle) -> CommandResult<PathBuf> {
    let dir = app.path().app_config_dir().map_err(text)?;
    Ok(dir.join("session.toml"))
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
fn load_config(app: AppHandle) -> CommandResult<SessionConfig> {
    let path = config_path(&app)?;
    if !path.exists() {
        return Ok(SessionConfig::default());
    }
    SessionConfig::load(&path).map_err(|e| format!("{e:#}"))
}

/// Starts (or restarts) the audio with `config`, and remembers it for next time.
#[tauri::command(async)]
fn start(
    app: AppHandle,
    state: State<'_, AppState>,
    config: SessionConfig,
) -> CommandResult<SessionSummary> {
    let mut slot = state.session.lock().map_err(text)?;
    // Release the devices before opening them again.
    *slot = None;
    let host = platform_host()?;
    let session = RunningSession::start(host.as_ref(), &config).map_err(|e| format!("{e:#}"))?;
    let summary = session.summary().clone();
    *slot = Some(session);

    let path = config_path(&app)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    std::fs::write(&path, toml::to_string(&config).map_err(text)?).map_err(text)?;
    Ok(summary)
}

#[tauri::command(async)]
fn stop(state: State<'_, AppState>) -> CommandResult<()> {
    *state.session.lock().map_err(text)? = None;
    Ok(())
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
fn set_volume(state: State<'_, AppState>, channel: String, volume: f32) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_channel_gain(index, volume).map_err(text)
    })
}

#[tauri::command(async)]
fn set_mute(state: State<'_, AppState>, channel: String, muted: bool) -> CommandResult<()> {
    let index = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| {
        s.control().set_channel_mute(index, muted).map_err(text)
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
    state: State<'_, AppState>,
    mix: String,
    channel: String,
    level: f32,
) -> CommandResult<()> {
    let m = mix_index(&mix).map_err(text)?;
    let c = channel_index(&channel).map_err(text)?;
    with_session(&state, |s| s.control().set_send(m, c, level).map_err(text))
}

#[tauri::command(async)]
fn set_balance(state: State<'_, AppState>, value: f32) -> CommandResult<()> {
    with_session(&state, |s| s.control().set_balance(0, value).map_err(text))
}

/// `style`: one of the voice styles, or `None` for your normal voice.
#[tauri::command(async)]
fn set_voice(state: State<'_, AppState>, style: Option<String>) -> CommandResult<VoiceSettings> {
    let settings = match style {
        None => VoiceSettings::off(),
        Some(name) => name.parse::<VoiceStyle>()?.settings(),
    };
    with_session(&state, |s| {
        let voice = s
            .voice()
            .ok_or("the voice changer needs a mic input in the session")?;
        voice.apply(&settings);
        Ok(voice.settings())
    })
}

#[tauri::command(async)]
fn set_voice_settings(
    state: State<'_, AppState>,
    settings: VoiceSettings,
) -> CommandResult<VoiceSettings> {
    with_session(&state, |s| {
        let voice = s
            .voice()
            .ok_or("the voice changer needs a mic input in the session")?;
        voice.apply(&settings);
        Ok(voice.settings())
    })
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

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        .manage(AppState::default())
        .setup(|app| {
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Mixey");
}
