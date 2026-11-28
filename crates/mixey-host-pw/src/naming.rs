//! Platform-independent pieces of the PipeWire host, so they are tested everywhere.

use std::collections::BTreeMap;

use mixey_host::{AudioApp, CableKind, ChannelPosition, DeviceInfo, Direction, HostError};

/// Device id meaning "whatever PipeWire's default input is" (no target set on the stream).
pub const DEFAULT_SOURCE_ID: &str = "default-source";
/// Device id meaning "whatever PipeWire's default output is".
pub const DEFAULT_SINK_ID: &str = "default-sink";

/// A virtual device Mixey creates: (`node.name`, description, is it a microphone).
pub const VIRTUAL_DEVICES: [(&str, &str, bool); 5] = [
    ("mixey_game", "Mixey Game", false),
    ("mixey_chat", "Mixey Chat", false),
    ("mixey_media", "Mixey Media", false),
    ("mixey_aux", "Mixey Aux", false),
    ("mixey_mic", "Mixey Mic", true),
];

/// Turns a PipeWire node into the devices Mixey lists for it: none for anything that is not an
/// audio device (application streams, video, MIDI), one for a sink or a source, and two for a
/// virtual source such as Mixey Mic, which is both recorded by apps and played into by Mixey.
pub fn devices_from_node(
    media_class: Option<&str>,
    node_name: Option<&str>,
    description: Option<&str>,
    nick: Option<&str>,
) -> Vec<DeviceInfo> {
    let Some(device) = device_from_node(media_class, node_name, description, nick) else {
        return Vec::new();
    };
    if media_class == Some("Audio/Source/Virtual") {
        let playable = DeviceInfo {
            direction: Direction::Render,
            ..device.clone()
        };
        vec![device, playable]
    } else {
        vec![device]
    }
}

/// Whether capturing `device_id` means recording a sink's monitor (loopback): true for a
/// playback-only device, false for anything that can be recorded directly.
pub fn is_loopback(devices: &[DeviceInfo], device_id: &str) -> bool {
    let same = || devices.iter().filter(|d| d.id == device_id);
    same().any(|d| d.direction == Direction::Render)
        && !same().any(|d| d.direction == Direction::Capture)
}

/// Turns a PipeWire node's properties into a device, or `None` for anything that is not an
/// audio device (application streams, video, MIDI).
///
/// The id is `node.name`, which stays the same across restarts; the visible name prefers the
/// human description.
pub fn device_from_node(
    media_class: Option<&str>,
    node_name: Option<&str>,
    description: Option<&str>,
    nick: Option<&str>,
) -> Option<DeviceInfo> {
    let direction = match media_class? {
        // A virtual microphone is a source too (Mixey Mic among them).
        "Audio/Source" | "Audio/Source/Virtual" | "Audio/Duplex" => Direction::Capture,
        "Audio/Sink" => Direction::Render,
        _ => return None,
    };
    let id = node_name?.to_owned();
    let name = description
        .or(nick)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_owned();
    Some(DeviceInfo {
        cable: CableKind::detect(&name),
        id,
        name,
        direction,
        is_default: false,
    })
}

/// The two "system default" entries listed before the real devices.
pub fn default_devices() -> [DeviceInfo; 2] {
    [
        DeviceInfo {
            id: DEFAULT_SOURCE_ID.to_owned(),
            name: "System default input".to_owned(),
            direction: Direction::Capture,
            is_default: true,
            cable: None,
        },
        DeviceInfo {
            id: DEFAULT_SINK_ID.to_owned(),
            name: "System default output".to_owned(),
            direction: Direction::Render,
            is_default: true,
            cable: None,
        },
    ]
}

/// The `target.object` for a device id, or `None` to let PipeWire choose the default.
pub fn target_for(device_id: &str) -> Option<&str> {
    match device_id {
        DEFAULT_SOURCE_ID | DEFAULT_SINK_ID | "" => None,
        id => Some(id),
    }
}

/// SPA channel ids (`enum spa_audio_channel` in spa/param/audio/raw.h). `linux.rs` checks them
/// against libspa at compile time.
pub mod spa_channel {
    pub const MONO: u32 = 2;
    pub const FL: u32 = 3;
    pub const FR: u32 = 4;
    pub const FC: u32 = 5;
    pub const LFE: u32 = 6;
    pub const SL: u32 = 7;
    pub const SR: u32 = 8;
    pub const RC: u32 = 11;
    pub const RL: u32 = 12;
    pub const RR: u32 = 13;
}

/// Where an SPA channel id sits, for the surround downmix.
pub fn position_from_spa(id: u32) -> ChannelPosition {
    use spa_channel::*;
    match id {
        FL => ChannelPosition::FrontLeft,
        FR => ChannelPosition::FrontRight,
        FC | MONO => ChannelPosition::FrontCenter,
        LFE => ChannelPosition::Lfe,
        SL => ChannelPosition::SideLeft,
        SR => ChannelPosition::SideRight,
        RL => ChannelPosition::BackLeft,
        RR => ChannelPosition::BackRight,
        RC => ChannelPosition::BackCenter,
        _ => ChannelPosition::Other,
    }
}

/// A node's own channel layout as SPA ids, from its `audio.position` property ("FL,FR,FC,LFE,
/// RL,RR,SL,SR"), when it has more than two channels. Unknown names keep their slot as 0.
pub fn surround_layout(position: Option<&str>) -> Option<Vec<u32>> {
    use spa_channel::*;
    let ids: Vec<u32> = position?
        .trim_matches(|c| c == '[' || c == ']')
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|name| match name.trim().to_ascii_uppercase().as_str() {
            "MONO" => MONO,
            "FL" => FL,
            "FR" => FR,
            "FC" => FC,
            "LFE" => LFE,
            "SL" => SL,
            "SR" => SR,
            "RC" => RC,
            "RL" => RL,
            "RR" => RR,
            _ => 0,
        })
        .collect();
    (ids.len() > 2 && ids.len() <= 64).then_some(ids)
}

/// PipeWire's `node.latency` value (`frames/rate`) for a buffer of `buffer_ms`.
pub fn node_latency(sample_rate: u32, buffer_ms: u32) -> String {
    let frames = (u64::from(sample_rate) * u64::from(buffer_ms) / 1000).max(32);
    format!("{frames}/{sample_rate}")
}

/// Groups `(stream node id, app name)` pairs into one app per name, ids joined with commas.
pub fn group_streams(streams: impl IntoIterator<Item = (u32, String)>) -> Vec<AudioApp> {
    let mut by_name: BTreeMap<String, AudioApp> = BTreeMap::new();
    for (id, name) in streams {
        by_name
            .entry(name.to_lowercase())
            .and_modify(|app| app.id = format!("{},{id}", app.id))
            .or_insert(AudioApp {
                id: id.to_string(),
                name,
                device_id: None,
            });
    }
    by_name.into_values().collect()
}

/// The stream node ids in an app id ("41" or "41,57").
pub fn stream_ids(app_id: &str) -> Result<Vec<u32>, HostError> {
    let ids: Result<Vec<u32>, _> = app_id.split(',').map(|s| s.trim().parse()).collect();
    match ids {
        Ok(ids) if !ids.is_empty() => Ok(ids),
        _ => Err(HostError::new(format!("not an app id: {app_id}"))),
    }
}

/// Converts little-endian `f32` bytes into samples, as many as fit in `out`. Returns the count.
pub fn bytes_to_samples(bytes: &[u8], out: &mut [f32]) -> usize {
    let n = (bytes.len() / 4).min(out.len());
    for (sample, chunk) in out[..n].iter_mut().zip(bytes.as_chunks::<4>().0.iter()) {
        *sample = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    n
}

/// Writes samples as little-endian `f32` bytes. Returns the number of bytes written.
pub fn samples_to_bytes(samples: &[f32], out: &mut [u8]) -> usize {
    let n = samples.len().min(out.len() / 4);
    for (chunk, sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(&samples[..n]) {
        chunk.copy_from_slice(&sample.to_le_bytes());
    }
    n * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_become_devices() {
        let mic = device_from_node(
            Some("Audio/Source"),
            Some("alsa_input.usb-headset"),
            Some("USB Headset Microphone"),
            None,
        )
        .unwrap();
        assert_eq!(mic.direction, Direction::Capture);
        assert_eq!(mic.id, "alsa_input.usb-headset");
        assert_eq!(mic.name, "USB Headset Microphone");

        let virtual_mic = device_from_node(
            Some("Audio/Source/Virtual"),
            Some("mixey_mic"),
            Some("Mixey Mic"),
            None,
        )
        .unwrap();
        assert_eq!(virtual_mic.direction, Direction::Capture);

        let sink = device_from_node(
            Some("Audio/Sink"),
            Some("alsa_output.hdmi"),
            None,
            Some("HDMI"),
        )
        .unwrap();
        assert_eq!(
            (sink.direction, sink.name.as_str()),
            (Direction::Render, "HDMI")
        );

        let unnamed =
            device_from_node(Some("Audio/Sink"), Some("raw_name"), Some(""), None).unwrap();
        assert_eq!(unnamed.name, "raw_name");

        assert!(
            device_from_node(Some("Stream/Output/Audio"), Some("firefox"), None, None).is_none()
        );
        assert!(device_from_node(Some("Video/Source"), Some("cam"), None, None).is_none());
        assert!(device_from_node(Some("Audio/Sink"), None, Some("x"), None).is_none());
    }

    #[test]
    fn virtual_sources_are_playable_and_not_loopback() {
        let mut devices = devices_from_node(
            Some("Audio/Source/Virtual"),
            Some("mixey_mic"),
            Some("Mixey Mic"),
            None,
        );
        assert_eq!(devices.len(), 2);
        assert!(devices.iter().any(|d| d.direction == Direction::Render));
        devices.extend(devices_from_node(
            Some("Audio/Sink"),
            Some("mixey_game"),
            Some("Mixey Game"),
            None,
        ));
        assert!(
            !is_loopback(&devices, "mixey_mic"),
            "a source is recorded directly"
        );
        assert!(
            is_loopback(&devices, "mixey_game"),
            "a sink is recorded through its monitor"
        );
        assert!(!is_loopback(&devices, "nothing"));
        assert!(devices_from_node(Some("Stream/Output/Audio"), Some("app"), None, None).is_empty());
    }

    #[test]
    fn streams_group_by_app() {
        let apps = group_streams([
            (41, "Firefox".into()),
            (57, "firefox".into()),
            (60, "Discord".into()),
        ]);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Discord");
        assert_eq!(apps[1].id, "41,57");
        assert_eq!(stream_ids("41,57").unwrap(), vec![41, 57]);
        assert!(stream_ids("firefox").is_err());
    }

    #[test]
    fn surround_layouts_come_from_audio_position() {
        use spa_channel::*;
        assert_eq!(
            surround_layout(Some("FL,FR,FC,LFE,RL,RR,SL,SR")),
            Some(vec![FL, FR, FC, LFE, RL, RR, SL, SR])
        );
        assert_eq!(surround_layout(Some("[ FL FR ]")), None);
        assert_eq!(surround_layout(None), None);
        assert_eq!(surround_layout(Some("FL,FR,AUX0")), Some(vec![FL, FR, 0]));
        assert_eq!(position_from_spa(RL), ChannelPosition::BackLeft);
        assert_eq!(position_from_spa(SL), ChannelPosition::SideLeft);
        assert_eq!(position_from_spa(99), ChannelPosition::Other);
    }

    #[test]
    fn latency_is_frames_over_rate() {
        assert_eq!(node_latency(48_000, 10), "480/48000");
        assert_eq!(node_latency(48_000, 20), "960/48000");
        assert_eq!(node_latency(48_000, 0), "32/48000");
    }

    #[test]
    fn defaults_have_no_target() {
        assert_eq!(target_for(DEFAULT_SOURCE_ID), None);
        assert_eq!(target_for(DEFAULT_SINK_ID), None);
        assert_eq!(target_for("mixey_game"), Some("mixey_game"));
        assert!(default_devices().iter().all(|d| d.is_default));
    }

    #[test]
    fn sample_conversion_round_trips() {
        let samples = [0.0f32, 0.5, -1.0, 0.25];
        let mut bytes = [0u8; 16];
        assert_eq!(samples_to_bytes(&samples, &mut bytes), 16);
        let mut back = [9.0f32; 6];
        assert_eq!(bytes_to_samples(&bytes, &mut back), 4);
        assert_eq!(&back[..4], &samples);
        assert_eq!(back[4], 9.0, "untouched past the data");
        // Output shorter than input: only what fits.
        let mut short = [0u8; 6];
        assert_eq!(samples_to_bytes(&samples, &mut short), 4);
    }

    #[test]
    fn virtual_device_names_are_unique_and_mic_is_last() {
        let mut names: Vec<_> = VIRTUAL_DEVICES.iter().map(|d| d.0).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), VIRTUAL_DEVICES.len());
        assert!(VIRTUAL_DEVICES.iter().filter(|d| d.2).count() == 1);
    }
}
