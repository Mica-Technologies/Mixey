//! A session: which device feeds each channel, which device plays each mix, and the effects.
//!
//! ```toml
//! preset = "presets/clean-mic.toml"   # optional, relative to this file
//! balance = 0.0             # game/chat balance in the personal mix, -1 (game) .. 1 (chat)
//!
//! [inputs]                  # channel = device
//! game = "CABLE Input"      # a playback device: Mixey records what apps play to it
//! mic = "default"           # a microphone
//!
//! [outputs]                 # mix = device
//! personal = "Headphones"   # what you hear
//! mic = "CABLE-A Input"     # what Discord hears (set Discord's input to "CABLE-A Output")
//!
//! [volume]
//! game = 0.8
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use mixey_host::{DeviceInfo, Direction, find_device};
use mixey_presets::ChannelPreset;
use serde::{Deserialize, Serialize};

/// Channel names, in the order of `EngineConfig::sonar_layout`.
pub const CHANNELS: [&str; 5] = ["game", "chat", "media", "aux", "mic"];
/// Mix names, in the order of `EngineConfig::sonar_layout`.
pub const MIXES: [&str; 3] = ["personal", "stream", "mic"];

/// How much buffering sits between devices and the engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Latency {
    /// 20 ms device buffers and 20 ms drift buffers (about 50 ms in all): tolerant of a busy
    /// system.
    #[default]
    Normal,
    /// Render queues of 1.5 device periods (15 ms on most devices) and 15 ms drift buffers on
    /// hardware devices: about 40 ms in all. Virtual cables keep 20 ms drift buffers, because
    /// they deliver audio on an irregular software clock.
    Low,
}

impl Latency {
    pub fn is_normal(&self) -> bool {
        *self == Latency::Normal
    }

    /// Device buffer to ask the OS for.
    pub fn buffer_ms(self) -> u32 {
        match self {
            Latency::Normal => 20,
            Latency::Low => 10,
        }
    }

    /// Steady-state fill of the drift buffer for a device. It must cover a device period of
    /// jitter on each side; at 10 ms it underruns when device and engine periods slide past each
    /// other. Virtual cables deliver irregularly and always get 20 ms.
    pub fn drift_ms(self, virtual_cable: bool) -> u32 {
        match self {
            Latency::Low if !virtual_cable => 15,
            _ => 20,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionConfig {
    /// Mixey preset with per-channel effects.
    pub preset: Option<PathBuf>,
    /// Channel name -> device ("default", an id, part of a name, or "loopback:<name>").
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// Mix name -> playback device.
    #[serde(default)]
    pub outputs: BTreeMap<String, String>,
    /// Channel name -> volume (1.0 = unchanged, up to 4.0).
    #[serde(default)]
    pub volume: BTreeMap<String, f32>,
    /// Channel name -> Equalizer APO / AutoEQ file, replacing the preset's EQ.
    #[serde(default)]
    pub eq: BTreeMap<String, PathBuf>,
    /// Channels that get RNNoise even if the preset leaves it off.
    #[serde(default)]
    pub denoise: Vec<String>,
    /// Game/chat balance in the personal mix.
    pub balance: Option<f32>,
    /// Start with every mix muted (for testing: meters still show the inputs).
    #[serde(default)]
    pub muted: bool,
    /// Buffering: `normal` (the default, about 50 ms from input to output) or `low` (about
    /// 40 ms from a hardware mic; needs a system that keeps up, or audio crackles).
    #[serde(default, skip_serializing_if = "Latency::is_normal")]
    pub latency: Latency,
    /// Mix name -> channel name -> level of that channel in that mix (the routing matrix).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sends: BTreeMap<String, BTreeMap<String, f32>>,
    /// Channels that start muted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mute: Vec<String>,
    /// Mix name -> master volume of that output (1.0 = unchanged).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mix_volume: BTreeMap<String, f32>,
    /// Mixes that start muted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mute_mixes: Vec<String>,
    /// Channel name -> effect sections that replace the preset's (the app saves edits here, so
    /// preset files are never changed). Same format as a preset's `[channels.<name>]`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, ChannelPreset>,
}

impl SessionConfig {
    /// The effects for one channel: the preset's section, with any session overrides on top.
    pub fn channel_effects(
        &self,
        preset: Option<&mixey_presets::Preset>,
        name: &str,
    ) -> ChannelPreset {
        let mut settings = preset
            .and_then(|p| p.channel(name))
            .cloned()
            .unwrap_or_default();
        if let Some(over) = self.channels.get(name) {
            if over.denoise.is_some() {
                settings.denoise = over.denoise;
            }
            if over.denoise_strength_db.is_some() {
                settings.denoise_strength_db = over.denoise_strength_db;
            }
            if over.gate.is_some() {
                settings.gate = over.gate;
            }
            if over.voice.is_some() {
                settings.voice = over.voice.clone();
            }
            if over.eq.is_some() {
                settings.eq = over.eq.clone();
            }
            if over.compressor.is_some() {
                settings.compressor = over.compressor;
            }
            if over.limiter_ceiling_db.is_some() {
                settings.limiter_ceiling_db = over.limiter_ceiling_db;
            }
            if over.spatial.is_some() {
                settings.spatial = over.spatial;
            }
        }
        settings
    }
}

impl SessionConfig {
    /// Loads a session file. Relative paths inside it are taken relative to the file.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut config: SessionConfig =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        let resolve = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = base.join(&*p);
            }
        };
        if let Some(preset) = &mut config.preset {
            resolve(preset);
        }
        config.eq.values_mut().for_each(resolve);
        Ok(config)
    }
}

pub fn channel_index(name: &str) -> Result<usize> {
    CHANNELS
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            anyhow!(
                "unknown channel {name:?} (channels: {})",
                CHANNELS.join(", ")
            )
        })
}

pub fn mix_index(name: &str) -> Result<usize> {
    MIXES
        .iter()
        .position(|m| m.eq_ignore_ascii_case(name))
        .ok_or_else(|| anyhow!("unknown mix {name:?} (mixes: {})", MIXES.join(", ")))
}

#[derive(Debug, Clone)]
pub struct PlannedInput {
    pub channel: usize,
    pub device: DeviceInfo,
    /// Recording what is played to a playback device.
    pub loopback: bool,
}

#[derive(Debug, Clone)]
pub struct PlannedOutput {
    pub mix: usize,
    pub device: DeviceInfo,
}

/// The devices a session will open, checked against each other.
#[derive(Debug, Clone)]
pub struct SessionPlan {
    pub inputs: Vec<PlannedInput>,
    /// Drives the engine's clock; the personal mix when it has a device.
    pub master: PlannedOutput,
    pub secondary: Vec<PlannedOutput>,
}

/// Finds an input device. Capture devices win; otherwise a playback device is recorded by
/// loopback. `loopback:<query>` forces a playback device.
fn resolve_input(devices: &[DeviceInfo], spec: &str) -> Result<(DeviceInfo, bool)> {
    if let Some(query) = spec.strip_prefix("loopback:") {
        let device = find_device(devices, Direction::Render, query.trim())
            .ok_or_else(|| anyhow!("no playback device matches {query:?} (see `mixey devices`)"))?;
        return Ok((device.clone(), true));
    }
    if let Some(device) = find_device(devices, Direction::Capture, spec) {
        return Ok((device.clone(), false));
    }
    if spec.eq_ignore_ascii_case("default") {
        bail!("there is no default capture device");
    }
    find_device(devices, Direction::Render, spec)
        .map(|d| (d.clone(), true))
        .ok_or_else(|| anyhow!("no device matches {spec:?} (see `mixey devices`)"))
}

pub fn plan(config: &SessionConfig, devices: &[DeviceInfo]) -> Result<SessionPlan> {
    if config.inputs.is_empty() {
        bail!("the session has no inputs");
    }
    if config.outputs.is_empty() {
        bail!("the session has no outputs");
    }
    for name in config
        .volume
        .keys()
        .chain(config.eq.keys())
        .chain(config.channels.keys())
        .chain(config.denoise.iter())
        .chain(config.mute.iter())
        .chain(config.sends.values().flat_map(|m| m.keys()))
    {
        channel_index(name)?;
    }
    for mix in config
        .sends
        .keys()
        .chain(config.mix_volume.keys())
        .chain(config.mute_mixes.iter())
    {
        mix_index(mix)?;
    }

    let mut inputs = Vec::new();
    for (name, spec) in &config.inputs {
        let channel = channel_index(name)?;
        let (device, loopback) =
            resolve_input(devices, spec).with_context(|| format!("input for {name}"))?;
        inputs.push(PlannedInput {
            channel,
            device,
            loopback,
        });
    }

    let mut outputs = Vec::new();
    for (name, spec) in &config.outputs {
        let mix = mix_index(name)?;
        let device = find_device(devices, Direction::Render, spec)
            .ok_or_else(|| anyhow!("output for {name}: no playback device matches {spec:?}"))?;
        if let Some(other) = outputs
            .iter()
            .find(|o: &&PlannedOutput| o.device.id == device.id)
        {
            bail!(
                "mixes {} and {name} both go to {}; give each mix its own device",
                MIXES[other.mix],
                device.name
            );
        }
        outputs.push(PlannedOutput {
            mix,
            device: device.clone(),
        });
    }

    // Recording a playback device that Mixey also plays to would feed Mixey's output back
    // into itself, growing louder until it howls.
    for input in inputs.iter().filter(|i| i.loopback) {
        if let Some(output) = outputs.iter().find(|o| o.device.id == input.device.id) {
            bail!(
                "feedback loop: {} records {} by loopback, and the {} mix plays to the same device",
                CHANNELS[input.channel],
                input.device.name,
                MIXES[output.mix]
            );
        }
    }

    let master_index = outputs.iter().position(|o| o.mix == 0).unwrap_or_default();
    let master = outputs.remove(master_index);
    Ok(SessionPlan {
        inputs,
        master,
        secondary: outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, direction: Direction, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: name.into(),
            direction,
            is_default,
            cable: None,
        }
    }

    fn devices() -> Vec<DeviceInfo> {
        vec![
            device("mic", "Microphone (USB Headset)", Direction::Capture, true),
            device(
                "cable-out",
                "CABLE Output (VB-Audio Virtual Cable)",
                Direction::Capture,
                false,
            ),
            device(
                "phones",
                "Headphones (USB Headset)",
                Direction::Render,
                true,
            ),
            device(
                "cable-in",
                "CABLE Input (VB-Audio Virtual Cable)",
                Direction::Render,
                false,
            ),
            device(
                "cable-a-in",
                "CABLE-A Input (VB-Audio Cable A)",
                Direction::Render,
                false,
            ),
        ]
    }

    fn config(inputs: &[(&str, &str)], outputs: &[(&str, &str)]) -> SessionConfig {
        SessionConfig {
            inputs: inputs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            outputs: outputs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..SessionConfig::default()
        }
    }

    #[test]
    fn latency_defaults_to_normal_and_is_only_written_when_low() {
        let c: SessionConfig = toml::from_str("").unwrap();
        assert_eq!(c.latency, Latency::Normal);
        assert!(!toml::to_string(&c).unwrap().contains("latency"));
        let low: SessionConfig = toml::from_str("latency = \"low\"").unwrap();
        assert_eq!(low.latency, Latency::Low);
        let back: SessionConfig = toml::from_str(&toml::to_string(&low).unwrap()).unwrap();
        assert_eq!(back.latency, Latency::Low);
        assert!(Latency::Low.drift_ms(false) > Latency::Low.buffer_ms());
        assert_eq!(Latency::Low.drift_ms(true), Latency::Normal.drift_ms(false));
    }

    #[test]
    fn plans_a_typical_session() {
        let plan = plan(
            &config(
                &[("game", "CABLE Input"), ("mic", "default")],
                &[("mic", "CABLE-A Input"), ("personal", "Headphones")],
            ),
            &devices(),
        )
        .unwrap();
        assert_eq!(plan.master.mix, 0);
        assert_eq!(plan.master.device.id, "phones");
        assert_eq!(plan.secondary.len(), 1);
        assert_eq!(plan.secondary[0].device.id, "cable-a-in");
        let game = plan.inputs.iter().find(|i| i.channel == 0).unwrap();
        assert!(game.loopback, "a playback device is recorded by loopback");
        assert_eq!(game.device.id, "cable-in");
        let mic = plan.inputs.iter().find(|i| i.channel == 4).unwrap();
        assert!(!mic.loopback);
        assert_eq!(mic.device.id, "mic");
    }

    #[test]
    fn capture_devices_win_and_loopback_can_be_forced() {
        let devs = devices();
        // "CABLE" matches the capture side first.
        let (d, loopback) = resolve_input(&devs, "CABLE").unwrap();
        assert_eq!((d.id.as_str(), loopback), ("cable-out", false));
        let (d, loopback) = resolve_input(&devs, "loopback:Headphones").unwrap();
        assert_eq!((d.id.as_str(), loopback), ("phones", true));
    }

    #[test]
    fn rejects_feedback_loops() {
        let err = plan(
            &config(
                &[("game", "loopback:Headphones")],
                &[("personal", "Headphones")],
            ),
            &devices(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("feedback loop"), "{err}");
    }

    #[test]
    fn rejects_bad_names_and_shared_outputs() {
        let devs = devices();
        assert!(
            plan(
                &config(&[("music", "default")], &[("personal", "Headphones")]),
                &devs
            )
            .is_err()
        );
        assert!(
            plan(
                &config(&[("game", "default")], &[("monitor", "Headphones")]),
                &devs
            )
            .is_err()
        );
        assert!(
            plan(
                &config(
                    &[("mic", "default")],
                    &[("personal", "Headphones"), ("stream", "Headphones")]
                ),
                &devs
            )
            .is_err()
        );
        assert!(plan(&config(&[], &[("personal", "Headphones")]), &devs).is_err());
        let mut c = config(&[("game", "default")], &[("personal", "Headphones")]);
        c.volume.insert("drums".into(), 1.0);
        assert!(plan(&c, &devs).is_err());
    }

    #[test]
    fn without_a_personal_output_the_first_output_is_master() {
        let plan = plan(
            &config(&[("mic", "default")], &[("mic", "CABLE Input")]),
            &devices(),
        )
        .unwrap();
        assert_eq!(plan.master.mix, 2);
        assert!(plan.secondary.is_empty());
    }

    #[test]
    fn saves_and_reloads() {
        let mut c = config(
            &[("game", "CABLE Input"), ("mic", "default")],
            &[("personal", "Headphones")],
        );
        c.preset = Some(PathBuf::from("presets/clean-mic.toml"));
        c.volume.insert("game".into(), 0.8);
        c.denoise.push("chat".into());
        c.balance = Some(-0.25);
        let text = toml::to_string(&c).unwrap();
        let back: SessionConfig = toml::from_str(&text).unwrap();
        assert_eq!(back, c, "{text}");
    }

    #[test]
    fn edits_override_the_preset_and_survive_a_reload() {
        let preset = mixey_presets::Preset::from_toml(
            "[channels.mic]\ndenoise = \"rnnoise\"\n[channels.mic.gate]\nthreshold_db = -50.0\n[channels.mic.eq]\npreamp_db = -3.0",
        )
        .unwrap();
        let mut c = config(&[("mic", "default")], &[("personal", "Headphones")]);
        let edited_gate = mixey_dsp::GateSettings {
            threshold_db: -35.0,
            ..mixey_dsp::GateSettings::default()
        };
        c.channels.insert(
            "mic".into(),
            ChannelPreset {
                gate: Some(edited_gate),
                ..ChannelPreset::default()
            },
        );
        c.sends
            .entry("stream".into())
            .or_default()
            .insert("game".into(), 0.5);
        c.mute.push("chat".into());
        c.mix_volume.insert("stream".into(), 0.7);
        c.mute_mixes.push("mic".into());

        let effects = c.channel_effects(Some(&preset), "mic");
        assert_eq!(effects.gate, Some(edited_gate), "the edit wins");
        assert_eq!(
            effects.eq.as_ref().unwrap().preamp_db,
            -3.0,
            "untouched sections come from the preset"
        );
        assert!(effects.denoise_on());

        let back: SessionConfig = toml::from_str(&toml::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        assert!(plan(&c, &devices()).is_ok());
        c.sends.entry("monitor".into()).or_default();
        assert!(
            plan(&c, &devices()).is_err(),
            "unknown mix names are rejected"
        );
    }

    #[test]
    fn shipped_sample_session_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sessions/example.toml");
        let config = SessionConfig::load(&path).unwrap();
        assert!(!config.inputs.is_empty() && !config.outputs.is_empty());
        assert!(
            config.preset.unwrap().exists(),
            "preset path resolves relative to the file"
        );
    }
}
