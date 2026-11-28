//! Per-app audio routing: which playback device each application uses.
//!
//! Windows lets the user pin an app to a device in Settings > System > Sound > Volume mixer, but
//! offers no public API for it. This uses the same private interface the Settings page uses,
//! `IAudioPolicyConfigFactory` from `Windows.Media.Internal.AudioPolicyConfig`, with the layout
//! that the open-source EarTrumpet mixer has relied on for years. Two interface ids exist: one for
//! Windows 10 21H2 and later (including Windows 11), one for earlier builds; both are tried.
//!
//! The choice is persisted by Windows per application, exactly as if the user had made it in
//! Settings, and survives restarts of the app and of Mixey.

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;

use mixey_host::{AudioApp, HostError};
use wasapi::{DeviceEnumerator, Direction as WasapiDirection};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;
// The macro needs an _Impl trait for the parent, which windows-core has for IUnknown but not
// IInspectable, so the interfaces derive from IUnknown and list IInspectable's methods by hand.
use windows_core::{HRESULT, HSTRING, IUnknown, IUnknown_Vtbl};

const ACTIVATION_CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";

/// `EDataFlow::eRender`.
const FLOW_RENDER: i32 = 0;
/// `ERole::eConsole` and `ERole::eMultimedia`: an app's choice is stored for both.
const ROLES: [i32; 2] = [0, 1];

const MMDEVAPI_PREFIX: &str = r"\\?\SWD#MMDEVAPI#";
const RENDER_INTERFACE_SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE_INTERFACE_SUFFIX: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";

/// Windows 10 21H2 and later.
#[windows_core::interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfigFactory: IUnknown {
    // IInspectable's three methods come first in the vtable.
    fn GetIids(&self) -> HRESULT;
    fn GetRuntimeClassName(&self) -> HRESULT;
    fn GetTrustLevel(&self) -> HRESULT;
    fn Reserved1(&self) -> HRESULT;
    fn Reserved2(&self) -> HRESULT;
    fn Reserved3(&self) -> HRESULT;
    fn Reserved4(&self) -> HRESULT;
    fn Reserved5(&self) -> HRESULT;
    fn Reserved6(&self) -> HRESULT;
    fn Reserved7(&self) -> HRESULT;
    fn Reserved8(&self) -> HRESULT;
    fn Reserved9(&self) -> HRESULT;
    fn Reserved10(&self) -> HRESULT;
    fn Reserved11(&self) -> HRESULT;
    fn Reserved12(&self) -> HRESULT;
    fn Reserved13(&self) -> HRESULT;
    fn Reserved14(&self) -> HRESULT;
    fn Reserved15(&self) -> HRESULT;
    fn Reserved16(&self) -> HRESULT;
    fn Reserved17(&self) -> HRESULT;
    fn Reserved18(&self) -> HRESULT;
    fn Reserved19(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(
        &self,
        process_id: u32,
        flow: i32,
        role: i32,
        device_id: *mut c_void,
    ) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(
        &self,
        process_id: u32,
        flow: i32,
        role: i32,
        device_id: *mut *mut c_void,
    ) -> HRESULT;
    fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
}

/// Before Windows 10 21H2: same layout, different id.
#[windows_core::interface("2a59116d-6c4f-45e0-a74f-707e3fef9258")]
unsafe trait IAudioPolicyConfigFactoryLegacy: IUnknown {
    // IInspectable's three methods come first in the vtable.
    fn GetIids(&self) -> HRESULT;
    fn GetRuntimeClassName(&self) -> HRESULT;
    fn GetTrustLevel(&self) -> HRESULT;
    fn Reserved1(&self) -> HRESULT;
    fn Reserved2(&self) -> HRESULT;
    fn Reserved3(&self) -> HRESULT;
    fn Reserved4(&self) -> HRESULT;
    fn Reserved5(&self) -> HRESULT;
    fn Reserved6(&self) -> HRESULT;
    fn Reserved7(&self) -> HRESULT;
    fn Reserved8(&self) -> HRESULT;
    fn Reserved9(&self) -> HRESULT;
    fn Reserved10(&self) -> HRESULT;
    fn Reserved11(&self) -> HRESULT;
    fn Reserved12(&self) -> HRESULT;
    fn Reserved13(&self) -> HRESULT;
    fn Reserved14(&self) -> HRESULT;
    fn Reserved15(&self) -> HRESULT;
    fn Reserved16(&self) -> HRESULT;
    fn Reserved17(&self) -> HRESULT;
    fn Reserved18(&self) -> HRESULT;
    fn Reserved19(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(
        &self,
        process_id: u32,
        flow: i32,
        role: i32,
        device_id: *mut c_void,
    ) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(
        &self,
        process_id: u32,
        flow: i32,
        role: i32,
        device_id: *mut *mut c_void,
    ) -> HRESULT;
    fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
}

/// Whichever version of the interface this Windows build has.
enum PolicyConfig {
    Current(IAudioPolicyConfigFactory),
    Legacy(IAudioPolicyConfigFactoryLegacy),
}

impl PolicyConfig {
    fn get() -> Result<Self, HostError> {
        let class = HSTRING::from(ACTIVATION_CLASS);
        // SAFETY: plain WinRT activation-factory lookup.
        if let Ok(f) = unsafe { RoGetActivationFactory::<IAudioPolicyConfigFactory>(&class) } {
            return Ok(Self::Current(f));
        }
        // SAFETY: as above.
        unsafe { RoGetActivationFactory::<IAudioPolicyConfigFactoryLegacy>(&class) }
            .map(Self::Legacy)
            .map_err(|e| {
                HostError::new(format!(
                    "this version of Windows does not offer per-app audio routing: {e}"
                ))
            })
    }

    fn set(&self, process_id: u32, role: i32, device: &HSTRING) -> HRESULT {
        // An empty HSTRING is a null handle, which means "back to the system default".
        let raw = if device.is_empty() {
            std::ptr::null_mut()
        } else {
            // SAFETY: HSTRING is a transparent handle; the callee only reads it while we keep
            // `device` alive.
            unsafe { std::mem::transmute_copy::<HSTRING, *mut c_void>(device) }
        };
        // SAFETY: vtable call with valid arguments.
        unsafe {
            match self {
                Self::Current(f) => {
                    f.SetPersistedDefaultAudioEndpoint(process_id, FLOW_RENDER, role, raw)
                }
                Self::Legacy(f) => {
                    f.SetPersistedDefaultAudioEndpoint(process_id, FLOW_RENDER, role, raw)
                }
            }
        }
    }

    fn get_for(&self, process_id: u32) -> Option<String> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: vtable call; on success `raw` is an HSTRING we now own.
        let hr = unsafe {
            match self {
                Self::Current(f) => {
                    f.GetPersistedDefaultAudioEndpoint(process_id, FLOW_RENDER, ROLES[1], &mut raw)
                }
                Self::Legacy(f) => {
                    f.GetPersistedDefaultAudioEndpoint(process_id, FLOW_RENDER, ROLES[1], &mut raw)
                }
            }
        };
        if hr.is_err() || raw.is_null() {
            return None;
        }
        // SAFETY: takes ownership of the returned HSTRING so it is released on drop.
        let value: HSTRING = unsafe { std::mem::transmute::<*mut c_void, HSTRING>(raw) };
        mmdevice_id_from_interface(&value.to_string_lossy())
    }
}

/// The device-interface path Windows expects for an MMDevice render endpoint id such as
/// `{0.0.0.00000000}.{guid}`.
pub fn interface_path_for(mmdevice_id: &str) -> String {
    format!("{MMDEVAPI_PREFIX}{mmdevice_id}{RENDER_INTERFACE_SUFFIX}")
}

/// The MMDevice id inside a device-interface path, or `None` if it is not one.
pub fn mmdevice_id_from_interface(path: &str) -> Option<String> {
    let rest = path.strip_prefix(MMDEVAPI_PREFIX)?;
    let id = rest
        .strip_suffix(RENDER_INTERFACE_SUFFIX)
        .or_else(|| rest.strip_suffix(CAPTURE_INTERFACE_SUFFIX))?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// A friendly name for a process: its executable's file name without ".exe".
pub fn app_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

fn process_image_path(process_id: u32) -> Option<String> {
    // SAFETY: query-only handle, closed below.
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }.ok()?;
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: buffer and length describe valid memory.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows_core::PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: handle came from OpenProcess.
    let _ = unsafe { CloseHandle(handle) };
    ok.ok()?;
    Some(String::from_utf16_lossy(&buffer[..len as usize]))
}

/// Processes that are part of Windows' audio plumbing rather than apps.
const NOT_APPS: [&str; 2] = ["audiodg", "svchost"];

/// Apps with an audio session on any playback device. Several processes of one app (Discord,
/// browsers) become one entry whose id lists every process id, comma-separated.
pub fn audio_apps() -> Result<Vec<AudioApp>, HostError> {
    let err = |what: &str, e: wasapi::WasapiError| HostError::new(format!("{what}: {e}"));
    let enumerator = DeviceEnumerator::new().map_err(|e| err("device enumerator", e))?;
    let devices = enumerator
        .get_device_collection(WasapiDirection::Render)
        .map_err(|e| err("device list", e))?;
    let policy = PolicyConfig::get().ok();
    let mut apps: BTreeMap<u32, AudioApp> = BTreeMap::new();
    for device in &devices {
        let Ok(device) = device else { continue };
        let Ok(manager) = device.get_iaudiosessionmanager() else {
            continue;
        };
        let Ok(sessions) = manager.get_audiosessionenumerator() else {
            continue;
        };
        let count = sessions.get_count().unwrap_or(0);
        for i in 0..count {
            let Ok(session) = sessions.get_session(i) else {
                continue;
            };
            let Ok(pid) = session.get_process_id() else {
                continue;
            };
            // Process 0 is "System Sounds"; Mixey's own streams are not apps to route.
            if pid == 0 || pid == std::process::id() || apps.contains_key(&pid) {
                continue;
            }
            let display = session.get_display_name().unwrap_or_default();
            let name = if !display.is_empty() && !display.starts_with('@') {
                display
            } else if let Some(path) = process_image_path(pid) {
                app_name_from_path(&path)
            } else {
                format!("Process {pid}")
            };
            apps.insert(
                pid,
                AudioApp {
                    id: pid.to_string(),
                    name,
                    device_id: policy.as_ref().and_then(|p| p.get_for(pid)),
                },
            );
        }
    }
    Ok(group_by_name(apps.into_values()))
}

/// Merges per-process entries into one per app name (ids joined with commas), drops Windows'
/// own audio processes, and sorts by name.
pub fn group_by_name(processes: impl IntoIterator<Item = AudioApp>) -> Vec<AudioApp> {
    let mut by_name: BTreeMap<String, AudioApp> = BTreeMap::new();
    for app in processes {
        if NOT_APPS.iter().any(|n| app.name.eq_ignore_ascii_case(n)) {
            continue;
        }
        by_name
            .entry(app.name.to_lowercase())
            .and_modify(|existing| {
                existing.id = format!("{},{}", existing.id, app.id);
                if existing.device_id.is_none() {
                    existing.device_id = app.device_id.clone();
                }
            })
            .or_insert(app);
    }
    by_name.into_values().collect()
}

/// The process ids in an app id ("1234" or "1234,5678").
pub fn process_ids(app_id: &str) -> Result<Vec<u32>, HostError> {
    let ids: Result<Vec<u32>, _> = app_id.split(',').map(|s| s.trim().parse::<u32>()).collect();
    match ids {
        Ok(ids) if !ids.is_empty() => Ok(ids),
        _ => Err(HostError::new(format!("not an app id: {app_id}"))),
    }
}

/// Pins an app (every one of its processes) to a playback device, or back to the system
/// default with `None`, for every role.
pub fn route_app(app_id: &str, device_id: Option<&str>) -> Result<(), HostError> {
    let pids = process_ids(app_id)?;
    let policy = PolicyConfig::get()?;
    let target = match device_id {
        Some(id) => HSTRING::from(interface_path_for(id)),
        None => HSTRING::new(),
    };
    for (pid, role) in pids.iter().flat_map(|&p| ROLES.map(|r| (p, r))) {
        let hr = policy.set(pid, role, &target);
        if hr.is_err() {
            return Err(HostError::new(format!(
                "Windows refused to move the app: {}",
                windows_core::Error::from(hr).message()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_paths_round_trip() {
        let id = "{0.0.0.00000000}.{8f2a1c3e-1111-2222-3333-444455556666}";
        let path = interface_path_for(id);
        assert!(path.starts_with(r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}."));
        assert!(path.ends_with("#{e6327cad-dcec-4949-ae8a-991e976a79d2}"));
        assert_eq!(mmdevice_id_from_interface(&path).as_deref(), Some(id));
        let capture = format!(r"\\?\SWD#MMDEVAPI#{id}#{{2eef81be-33fa-4800-9670-1cd474972c3f}}");
        assert_eq!(mmdevice_id_from_interface(&capture).as_deref(), Some(id));
        assert_eq!(mmdevice_id_from_interface("not a path"), None);
        assert_eq!(mmdevice_id_from_interface(&interface_path_for("")), None);
    }

    #[test]
    fn app_names_come_from_the_executable() {
        assert_eq!(
            app_name_from_path(r"C:\Apps\Discord\Discord.exe"),
            "Discord"
        );
        assert_eq!(app_name_from_path("weird"), "weird");
    }

    #[test]
    fn bad_app_ids_are_rejected_before_touching_windows() {
        assert!(route_app("discord", None).is_err());
        assert!(route_app("", None).is_err());
        assert_eq!(process_ids("12, 34").unwrap(), vec![12, 34]);
    }

    #[test]
    fn processes_of_one_app_are_grouped() {
        let app = |id: &str, name: &str, device: Option<&str>| AudioApp {
            id: id.into(),
            name: name.into(),
            device_id: device.map(Into::into),
        };
        let grouped = group_by_name([
            app("1", "Discord", None),
            app("2", "discord", Some("{dev}")),
            app("3", "audiodg", None),
            app("4", "Game", None),
        ]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].id, "1,2");
        assert_eq!(grouped[0].device_id.as_deref(), Some("{dev}"));
        assert_eq!(grouped[1].name, "Game");
    }
}
