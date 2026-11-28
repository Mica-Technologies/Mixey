//! Starting a session and observing it while it runs.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use mixey_core::{Engine, EngineConfig, EngineControl, FRAME_CHANNELS};
use mixey_dsp::EqSettings;
use mixey_host::{
    AudioHost, CaptureSink, DeviceInfo, DriftReader, DriftStats, Pump, PumpInput, PumpOutput,
    PumpStats, Stream, StreamConfig, rtrb::RingBuffer,
};
use mixey_presets::{ChannelPreset, DenoiseChoice, Preset, parse_apo};
use mixey_spatial::Spatializer;
use mixey_voice::{VoiceControl, VoiceSettings};
use serde::Serialize;

use crate::chain::{ChannelControls, build_chain};
use crate::commands::{Reply, apply_command};
use crate::config::{self, CHANNELS, MIXES, SessionConfig, channel_index, mix_index};

pub const SAMPLE_RATE: u32 = mixey_denoise::RNNOISE_SAMPLE_RATE;

fn frames_ms(frames: usize) -> f32 {
    frames as f32 * 1000.0 / SAMPLE_RATE as f32
}

/// Reads an Equalizer APO / AutoEQ file. Returns the settings and anything that could not be
/// imported.
pub fn load_apo(path: &Path) -> Result<(EqSettings, Vec<String>)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let import = parse_apo(&text);
    let warnings = import
        .warnings
        .into_iter()
        .map(|w| format!("{}: {w}", path.display()))
        .collect();
    Ok((import.settings, warnings))
}

/// The effects for one channel: the preset's section, an EQ file if given, then the session's
/// own per-channel edits (which win, being the most recent).
fn channel_settings(
    config: &SessionConfig,
    preset: Option<&Preset>,
    name: &str,
    warnings: &mut Vec<String>,
) -> Result<ChannelPreset> {
    let mut settings = config.channel_effects(preset, name);
    let edited_eq = config.channels.get(name).is_some_and(|c| c.eq.is_some());
    if let Some(path) = config.eq.get(name)
        && !edited_eq
    {
        let (eq, eq_warnings) = load_apo(path)?;
        settings.eq = Some(eq);
        warnings.extend(eq_warnings);
    }
    if config.denoise.iter().any(|c| c.eq_ignore_ascii_case(name)) {
        settings.denoise = Some(DenoiseChoice::Rnnoise);
    }
    Ok(settings)
}

/// One channel as wired in a running session.
#[derive(Debug, Clone, Serialize)]
pub struct InputSummary {
    pub channel: String,
    pub device: String,
    /// The device's platform id (to match apps pinned to it).
    pub device_id: String,
    pub loopback: bool,
    /// Channels the device delivers to Mixey (2, or 6/8 for surround opened in its own layout).
    pub source_channels: u32,
    /// Whether the device was opened in its own layout for surround (instead of the OS folding
    /// it to stereo). Turning surround on for an input opened without it needs a restart.
    pub native_layout: bool,
    pub effects: Vec<String>,
    /// Estimated time from the input device to the master output.
    pub latency_ms: f32,
}

/// One output mix as wired in a running session.
#[derive(Debug, Clone, Serialize)]
pub struct OutputSummary {
    pub mix: String,
    pub device: String,
    /// The device's platform id.
    pub device_id: String,
    /// The output whose clock drives the engine.
    pub master: bool,
    /// The device buffer the OS granted, in milliseconds.
    pub buffer_ms: f32,
    /// Extra time on top of the input latency (secondary outputs only).
    pub extra_latency_ms: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub inputs: Vec<InputSummary>,
    pub outputs: Vec<OutputSummary>,
    /// Things that were set up but not exactly as written (for example, skipped EQ lines).
    pub warnings: Vec<String>,
}

/// A snapshot for meters and controls, taken once per UI refresh.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub channels: Vec<ChannelStatus>,
    pub mixes: Vec<MixStatus>,
    /// Game/chat balance in the personal mix (-1 .. 1).
    pub balance: f32,
    pub voice: Option<VoiceSettings>,
    pub underruns: u64,
    pub overflow: u64,
    /// Set when a device stopped; the session should then be restarted.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelStatus {
    pub name: String,
    /// Input device, when the session feeds this channel.
    pub device: Option<String>,
    pub volume: f32,
    pub muted: bool,
    /// Highest level since the previous snapshot (linear, after effects and fader).
    pub peak: f32,
    /// Clock correction on this input, in ppm.
    pub correction_ppm: Option<f32>,
    /// Effects that currently change the sound, in chain order.
    pub effects: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MixStatus {
    pub name: String,
    /// Output device, when the session plays this mix.
    pub device: Option<String>,
    pub volume: f32,
    pub muted: bool,
    /// Level of each channel in this mix, in channel order.
    pub sends: Vec<f32>,
    pub peak: f32,
}

/// Everything a session owns while it runs. Dropping it stops the audio.
pub struct RunningSession {
    // Declared first so the streams stop before anything they reference is dropped.
    streams: Vec<(String, Box<dyn Stream>)>,
    control: EngineControl,
    /// Live effect controls per wired channel (by channel index).
    channel_controls: Vec<(usize, ChannelControls)>,
    input_stats: Vec<(usize, Arc<DriftStats>)>,
    output_stats: Vec<(usize, Arc<DriftStats>)>,
    pump_stats: Arc<PumpStats>,
    summary: SessionSummary,
}

impl RunningSession {
    /// Opens every device and starts the audio.
    pub fn start(host: &dyn AudioHost, config: &SessionConfig) -> Result<Self> {
        let devices = host.devices().context("listing devices")?;
        let plan = config::plan(config, &devices)?;
        let preset = match &config.preset {
            Some(path) => {
                Some(Preset::load(path).with_context(|| format!("reading {}", path.display()))?)
            }
            None => None,
        };

        let (mut engine, control) = Engine::new(EngineConfig::sonar_layout(SAMPLE_RATE))?;
        let mut warnings = Vec::new();
        let mut channel_controls = Vec::new();
        let mut effect_lists = Vec::new();
        // Headphone surround per input (not the mic), handed to the capture stream below.
        let mut spatializers = Vec::new();
        for input in &plan.inputs {
            let name = CHANNELS[input.channel];
            let settings = channel_settings(config, preset.as_ref(), name, &mut warnings)?;
            let mut chain = build_chain(&settings, name == "mic", SAMPLE_RATE);
            let mut labels = chain.labels();
            if name == "mic" {
                spatializers.push(None);
            } else {
                let spatial = settings.spatial.unwrap_or_default();
                let (spatializer, spatial_control) = Spatializer::new(spatial, SAMPLE_RATE);
                if spatial.enabled {
                    labels.insert(0, "surround".to_owned());
                }
                chain.controls.spatial = Some(spatial_control);
                spatializers.push(Some((spatializer, spatial.enabled)));
            }
            channel_controls.push((input.channel, chain.controls.clone()));
            for stage in chain.stages {
                engine
                    .push_processor(input.channel, stage.processor)
                    .map_err(|_| anyhow!("bad channel"))?;
            }
            let effect_ms = frames_ms(engine.latency_frames(input.channel).unwrap_or(0));
            effect_lists.push((labels, effect_ms));
        }
        for (name, volume) in &config.volume {
            control
                .set_channel_gain(channel_index(name)?, *volume)
                .map_err(|_| anyhow!("bad channel"))?;
        }
        for (mix, levels) in &config.sends {
            for (channel, level) in levels {
                control
                    .set_send(mix_index(mix)?, channel_index(channel)?, *level)
                    .map_err(|_| anyhow!("bad send"))?;
            }
        }
        for (mix, volume) in &config.mix_volume {
            control
                .set_mix_gain(mix_index(mix)?, *volume)
                .map_err(|_| anyhow!("bad mix"))?;
        }
        for mix in &config.mute_mixes {
            control
                .set_mix_mute(mix_index(mix)?, true)
                .map_err(|_| anyhow!("bad mix"))?;
        }
        for channel in &config.mute {
            control
                .set_channel_mute(channel_index(channel)?, true)
                .map_err(|_| anyhow!("bad channel"))?;
        }
        if let Some(balance) = config.balance {
            control
                .set_balance(0, balance)
                .map_err(|_| anyhow!("no balance"))?;
        }
        if config.muted {
            for mix in 0..MIXES.len() {
                control
                    .set_mix_mute(mix, true)
                    .map_err(|_| anyhow!("bad mix"))?;
            }
        }

        let stream_config = StreamConfig {
            sample_rate: SAMPLE_RATE,
            buffer_ms: config.latency.buffer_ms(),
        };
        let target_frames = |device: &DeviceInfo| {
            (SAMPLE_RATE * config.latency.drift_ms(device.cable.is_some()) / 1000) as usize
        };
        let input_targets: Vec<usize> = plan
            .inputs
            .iter()
            .map(|i| target_frames(&i.device))
            .collect();

        // Inputs: device -> ring buffer -> drift reader inside the pump.
        let mut streams: Vec<(String, Box<dyn Stream>)> = Vec::new();
        let mut input_stats = Vec::new();
        let mut pump_inputs = Vec::new();
        let mut source_channels = Vec::new();
        let mut native_layouts = Vec::new();
        for ((input, &target), spatial) in plan.inputs.iter().zip(&input_targets).zip(spatializers)
        {
            let (tx, rx) = RingBuffer::new(SAMPLE_RATE as usize * FRAME_CHANNELS);
            let reader = DriftReader::new(rx, target, SAMPLE_RATE);
            input_stats.push((input.channel, reader.stats()));
            pump_inputs.push(PumpInput {
                channel: input.channel,
                reader,
            });
            // Surround opens the device in its own layout (7.1) only when it is on at start.
            native_layouts.push(spatial.as_ref().is_some_and(|(_, enabled)| *enabled));
            let (sink, spatial_control) = match spatial {
                Some((spatializer, enabled)) => {
                    let control = spatializer.control().clone();
                    let sink = CaptureSink {
                        producer: tx,
                        downmix: Some(Box::new(spatializer)),
                        native_layout: enabled,
                    };
                    (sink, Some(control))
                }
                None => (CaptureSink::stereo(tx), None),
            };
            let stream = host
                .start_capture(&input.device.id, stream_config, sink)
                .with_context(|| format!("opening {}", input.device.name))?;
            // Known once the stream has opened (the capture thread reports its layout).
            source_channels.push(spatial_control.map_or(2, |c| c.source_channels()));
            streams.push((input.device.name.clone(), stream));
        }

        // Secondary outputs: pump -> ring buffer -> drift reader on the device's own thread.
        let requested_ms = config.latency.buffer_ms() as f32;
        let mut output_stats = Vec::new();
        let mut pump_outputs = Vec::new();
        let mut secondary_buffers = Vec::new();
        for output in &plan.secondary {
            let (tx, rx) = RingBuffer::new(SAMPLE_RATE as usize * FRAME_CHANNELS);
            let target = target_frames(&output.device);
            let mut reader = DriftReader::new(rx, target, SAMPLE_RATE);
            output_stats.push((output.mix, reader.stats()));
            pump_outputs.push(PumpOutput {
                mix: output.mix,
                producer: tx,
            });
            let stream = host
                .start_render(
                    &output.device.id,
                    stream_config,
                    Box::new(move |buf| reader.read(buf)),
                )
                .with_context(|| format!("opening {}", output.device.name))?;
            secondary_buffers.push((
                frames_ms(target + DriftReader::FILTER_DELAY_FRAMES),
                stream.buffer_ms().unwrap_or(requested_ms),
            ));
            streams.push((output.device.name.clone(), stream));
        }

        let mut pump = Pump::new(engine, pump_inputs, plan.master.mix, pump_outputs)?;
        let pump_stats = pump.stats();
        let master = host
            .start_render(
                &plan.master.device.id,
                stream_config,
                Box::new(move |buf| pump.fill(buf)),
            )
            .with_context(|| format!("opening {}", plan.master.device.name))?;
        // The OS may grant a larger buffer than asked for; estimate with what it granted.
        let device_ms = master.buffer_ms().unwrap_or(requested_ms);
        streams.push((plan.master.device.name.clone(), master));

        // What is wired where, and roughly how long each path takes.
        let base_ms =
            frames_ms(EngineConfig::sonar_layout(SAMPLE_RATE).max_block_frames) + device_ms;
        let inputs = plan
            .inputs
            .iter()
            .zip(effect_lists)
            .zip(input_targets)
            .zip(source_channels.into_iter().zip(native_layouts))
            .map(
                |(((input, (effects, effect_ms)), target), (source_channels, native_layout))| {
                    InputSummary {
                        channel: CHANNELS[input.channel].to_owned(),
                        device: input.device.name.clone(),
                        device_id: input.device.id.clone(),
                        loopback: input.loopback,
                        source_channels,
                        native_layout,
                        effects,
                        latency_ms: frames_ms(target + DriftReader::FILTER_DELAY_FRAMES)
                            + base_ms
                            + effect_ms,
                    }
                },
            )
            .collect();
        let mut outputs = vec![OutputSummary {
            mix: MIXES[plan.master.mix].to_owned(),
            device: plan.master.device.name.clone(),
            device_id: plan.master.device.id.clone(),
            master: true,
            buffer_ms: device_ms,
            extra_latency_ms: 0.0,
        }];
        outputs.extend(plan.secondary.iter().zip(secondary_buffers).map(
            |(o, (drift_ms, buffer_ms))| OutputSummary {
                mix: MIXES[o.mix].to_owned(),
                device: o.device.name.clone(),
                device_id: o.device.id.clone(),
                master: false,
                buffer_ms,
                extra_latency_ms: drift_ms + buffer_ms,
            },
        ));

        Ok(Self {
            streams,
            control,
            channel_controls,
            input_stats,
            output_stats,
            pump_stats,
            summary: SessionSummary {
                inputs,
                outputs,
                warnings,
            },
        })
    }

    pub fn summary(&self) -> &SessionSummary {
        &self.summary
    }

    pub fn control(&self) -> &EngineControl {
        &self.control
    }

    /// The mic's voice changer, when the session has a mic input.
    pub fn voice(&self) -> Option<&VoiceControl> {
        self.controls(channel_index("mic").ok()?)?.voice.as_ref()
    }

    /// Live effect controls of a wired channel.
    pub fn controls(&self, channel: usize) -> Option<&ChannelControls> {
        self.channel_controls
            .iter()
            .find(|(c, _)| *c == channel)
            .map(|(_, controls)| controls)
    }

    /// Runs a live command (`vol game 0.5`, `voice deep`, ...).
    pub fn command(&self, line: &str) -> Result<Reply> {
        apply_command(line, &self.control, self.voice())
    }

    /// Whether config, resolved against the devices present now, would open different devices
    /// than this session has open (for example after the system default output changed).
    pub fn devices_changed(&self, config: &SessionConfig, devices: &[DeviceInfo]) -> bool {
        let Ok(plan) = config::plan(config, devices) else {
            // Cannot be resolved right now (a device is missing): not a reason to restart.
            return false;
        };
        let inputs_changed = plan.inputs.iter().any(|i| {
            !self
                .summary
                .inputs
                .iter()
                .any(|s| s.channel == CHANNELS[i.channel] && s.device_id == i.device.id)
        });
        let outputs = std::iter::once(&plan.master).chain(&plan.secondary);
        let outputs_changed = outputs.into_iter().any(|o| {
            !self
                .summary
                .outputs
                .iter()
                .any(|s| s.mix == MIXES[o.mix] && s.device_id == o.device.id)
        });
        inputs_changed || outputs_changed
    }

    /// The first device that stopped, if any.
    pub fn error(&self) -> Option<String> {
        self.streams
            .iter()
            .find_map(|(name, stream)| stream.error().map(|e| format!("{name} stopped: {e}")))
    }

    pub fn input_stats(&self) -> &[(usize, Arc<DriftStats>)] {
        &self.input_stats
    }

    pub fn output_stats(&self) -> &[(usize, Arc<DriftStats>)] {
        &self.output_stats
    }

    pub fn output_overflow(&self) -> u64 {
        self.pump_stats.output_overflow()
    }

    /// Takes a snapshot. Peaks are "since the previous snapshot", so call this from one place.
    pub fn status(&self) -> Status {
        let c = &self.control;
        let input_device = |channel: &str| {
            self.summary
                .inputs
                .iter()
                .find(|i| i.channel == channel)
                .map(|i| i.device.clone())
        };
        let channels = CHANNELS
            .iter()
            .enumerate()
            .map(|(i, name)| ChannelStatus {
                name: (*name).to_owned(),
                device: input_device(name),
                volume: c.channel_gain(i).unwrap_or(0.0),
                muted: c.channel_muted(i).unwrap_or(false),
                peak: c.take_channel_peak(i).unwrap_or(0.0),
                correction_ppm: self
                    .input_stats
                    .iter()
                    .find(|(ch, _)| *ch == i)
                    .map(|(_, s)| s.correction_ppm()),
                effects: self
                    .controls(i)
                    .map(ChannelControls::active_effects)
                    .unwrap_or_default(),
            })
            .collect();
        let mixes = MIXES
            .iter()
            .enumerate()
            .map(|(m, name)| MixStatus {
                name: (*name).to_owned(),
                device: self
                    .summary
                    .outputs
                    .iter()
                    .find(|o| o.mix == *name)
                    .map(|o| o.device.clone()),
                volume: c.mix_gain(m).unwrap_or(0.0),
                muted: c.mix_muted(m).unwrap_or(false),
                sends: (0..CHANNELS.len())
                    .map(|ch| c.send(m, ch).unwrap_or(0.0))
                    .collect(),
                peak: c.take_mix_peak(m).unwrap_or(0.0),
            })
            .collect();
        let underruns = self
            .input_stats
            .iter()
            .chain(&self.output_stats)
            .map(|(_, s)| s.underruns())
            .sum();
        Status {
            channels,
            mixes,
            balance: c.balance(0).unwrap_or(0.0),
            voice: self.voice().map(VoiceControl::settings),
            underruns,
            overflow: self.output_overflow(),
            error: self.error(),
        }
    }
}

impl Drop for RunningSession {
    fn drop(&mut self) {
        // Stop the master (last) first, so the pump stops pulling before inputs close.
        while let Some((_, stream)) = self.streams.pop() {
            drop(stream);
        }
    }
}
