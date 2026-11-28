//! Runs a session: opens every device, builds the engine, and takes live commands on stdin.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use mixey_core::{Engine, EngineConfig, EngineControl, FRAME_CHANNELS};
use mixey_dsp::EqSettings;
use mixey_host::{
    AudioHost, DriftReader, DriftStats, Pump, PumpInput, PumpOutput, Stream, rtrb::RingBuffer,
};
use mixey_presets::{ChannelPreset, DenoiseChoice, Preset, parse_apo};
use mixey_voice::{VoiceControl, VoiceSettings, VoiceStyle};

use crate::chain::build_chain;
use crate::session::{self, CHANNELS, MIXES, SessionConfig, channel_index, mix_index};

pub const SAMPLE_RATE: u32 = mixey_denoise::RNNOISE_SAMPLE_RATE;
/// Steady-state buffer between each input device and the engine: 20 ms, which covers one
/// device period of jitter on each side.
const INPUT_TARGET_FRAMES: usize = 960;
/// Same, between the engine and each secondary output device.
const OUTPUT_TARGET_FRAMES: usize = 960;
/// Playback buffer WASAPI is asked for (see `mixey-host-win`).
const DEVICE_BUFFER_MS: f32 = 20.0;

fn frames_ms(frames: usize) -> f32 {
    frames as f32 * 1000.0 / SAMPLE_RATE as f32
}

/// Reads an Equalizer APO / AutoEQ file, printing anything that could not be imported.
pub fn load_apo(path: &Path) -> Result<EqSettings> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let import = parse_apo(&text);
    for warning in &import.warnings {
        eprintln!("{}: {warning}", path.display());
    }
    Ok(import.settings)
}

/// The effects for one channel: the preset's section, then the session's overrides.
fn channel_settings(
    config: &SessionConfig,
    preset: Option<&Preset>,
    name: &str,
) -> Result<ChannelPreset> {
    let mut settings = preset
        .and_then(|p| p.channel(name))
        .cloned()
        .unwrap_or_default();
    if let Some(path) = config.eq.get(name) {
        settings.eq = Some(load_apo(path)?);
    }
    if config.denoise.iter().any(|c| c.eq_ignore_ascii_case(name)) {
        settings.denoise = DenoiseChoice::Rnnoise;
    }
    Ok(settings)
}

pub fn run_session(
    host: &dyn AudioHost,
    config: &SessionConfig,
    seconds: Option<u64>,
) -> Result<()> {
    let devices = host.devices().context("listing devices")?;
    let plan = session::plan(config, &devices)?;
    let preset = match &config.preset {
        Some(path) => {
            Some(Preset::load(path).with_context(|| format!("reading {}", path.display()))?)
        }
        None => None,
    };

    let (mut engine, control) = Engine::new(EngineConfig::sonar_layout(SAMPLE_RATE))?;
    let mut summaries = Vec::new();
    let mut mic_voice = None;
    for input in &plan.inputs {
        let name = CHANNELS[input.channel];
        let settings = channel_settings(config, preset.as_ref(), name)?;
        let chain = build_chain(&settings, name == "mic", SAMPLE_RATE);
        let labels = chain.labels();
        if name == "mic" {
            mic_voice = chain.voice.clone();
        }
        for stage in chain.stages {
            engine
                .push_processor(input.channel, stage.processor)
                .map_err(|_| anyhow!("bad channel"))?;
        }
        let effect_ms = frames_ms(engine.latency_frames(input.channel).unwrap_or(0));
        summaries.push((input.clone(), labels, effect_ms));
    }
    for (name, volume) in &config.volume {
        control
            .set_channel_gain(channel_index(name)?, *volume)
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

    // Inputs: device -> ring buffer -> drift reader inside the pump.
    let mut streams: Vec<(String, Box<dyn Stream>)> = Vec::new();
    let mut input_stats: Vec<(usize, Arc<DriftStats>)> = Vec::new();
    let mut pump_inputs = Vec::new();
    for input in &plan.inputs {
        let (tx, rx) = RingBuffer::new(SAMPLE_RATE as usize * FRAME_CHANNELS);
        let reader = DriftReader::new(rx, INPUT_TARGET_FRAMES, SAMPLE_RATE);
        input_stats.push((input.channel, reader.stats()));
        pump_inputs.push(PumpInput {
            channel: input.channel,
            reader,
        });
        let stream = host
            .start_capture(&input.device.id, SAMPLE_RATE, tx)
            .with_context(|| format!("opening {}", input.device.name))?;
        streams.push((input.device.name.clone(), stream));
    }

    // Secondary outputs: pump -> ring buffer -> drift reader on the device's own thread.
    let mut output_stats: Vec<(usize, Arc<DriftStats>)> = Vec::new();
    let mut pump_outputs = Vec::new();
    for output in &plan.secondary {
        let (tx, rx) = RingBuffer::new(SAMPLE_RATE as usize * FRAME_CHANNELS);
        let mut reader = DriftReader::new(rx, OUTPUT_TARGET_FRAMES, SAMPLE_RATE);
        output_stats.push((output.mix, reader.stats()));
        pump_outputs.push(PumpOutput {
            mix: output.mix,
            producer: tx,
        });
        let stream = host
            .start_render(
                &output.device.id,
                SAMPLE_RATE,
                Box::new(move |buf| reader.read(buf)),
            )
            .with_context(|| format!("opening {}", output.device.name))?;
        streams.push((output.device.name.clone(), stream));
    }

    let mut pump = Pump::new(engine, pump_inputs, plan.master.mix, pump_outputs)?;
    let pump_stats = pump.stats();
    let master = host
        .start_render(
            &plan.master.device.id,
            SAMPLE_RATE,
            Box::new(move |buf| pump.fill(buf)),
        )
        .with_context(|| format!("opening {}", plan.master.device.name))?;
    streams.push((plan.master.device.name.clone(), master));

    // What is wired where, and roughly how long each path takes.
    let base_ms = frames_ms(INPUT_TARGET_FRAMES + DriftReader::FILTER_DELAY_FRAMES)
        + frames_ms(EngineConfig::sonar_layout(SAMPLE_RATE).max_block_frames)
        + DEVICE_BUFFER_MS;
    let secondary_ms =
        frames_ms(OUTPUT_TARGET_FRAMES + DriftReader::FILTER_DELAY_FRAMES) + DEVICE_BUFFER_MS;
    println!("Inputs:");
    for (input, labels, effect_ms) in &summaries {
        let how = if input.loopback {
            "loopback"
        } else {
            "capture"
        };
        let effects = if labels.is_empty() {
            "no effects".to_owned()
        } else {
            labels.join(" -> ")
        };
        println!(
            "  {:<5} <- {} ({how}); {effects}; about {:.0} ms to the {} mix",
            CHANNELS[input.channel],
            input.device.name,
            base_ms + effect_ms,
            MIXES[plan.master.mix]
        );
    }
    println!("Outputs:");
    println!(
        "  {:<8} -> {} (clock master)",
        MIXES[plan.master.mix], plan.master.device.name
    );
    for output in &plan.secondary {
        println!(
            "  {:<8} -> {} (+{secondary_ms:.0} ms)",
            MIXES[output.mix], output.device.name
        );
    }
    if config.muted {
        println!("All mixes start muted (meters still show the inputs). Type `unmute-mix <mix>`.");
    }
    println!("Type `help` for live commands, Ctrl+C or `quit` to stop.");

    let running = Arc::new(AtomicBool::new(true));
    {
        let running = Arc::clone(&running);
        ctrlc::set_handler(move || running.store(false, Ordering::Relaxed))
            .context("installing Ctrl+C handler")?;
    }
    let commands = spawn_stdin_reader();
    let started = Instant::now();
    let mut last_status = Instant::now();
    while running.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        for (name, stream) in &streams {
            if let Some(e) = stream.error() {
                bail!("{name} stopped: {e}");
            }
        }
        while let Ok(line) = commands.try_recv() {
            match apply_command(&line, &control, mic_voice.as_ref()) {
                Ok(Reply::Quit) => running.store(false, Ordering::Relaxed),
                Ok(Reply::Text(text)) => {
                    if !text.is_empty() {
                        println!("{text}");
                    }
                }
                Err(e) => println!("error: {e}"),
            }
        }
        if last_status.elapsed() >= Duration::from_secs(1) {
            last_status = Instant::now();
            println!(
                "{}",
                status_line(
                    &control,
                    &input_stats,
                    &output_stats,
                    pump_stats.output_overflow()
                )
            );
            let _ = std::io::stdout().flush();
        }
        if seconds.is_some_and(|s| started.elapsed().as_secs() >= s) {
            break;
        }
    }
    drop(streams);
    Ok(())
}

/// Reads lines from stdin on a separate thread. End of input (as when run without a terminal)
/// only ends the reader, never the session.
fn spawn_stdin_reader() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn db(level: f32) -> String {
    if level < 1e-5 {
        "  -inf".to_owned()
    } else {
        format!("{:>6.1}", 20.0 * level.log10())
    }
}

fn status_line(
    control: &EngineControl,
    inputs: &[(usize, Arc<DriftStats>)],
    outputs: &[(usize, Arc<DriftStats>)],
    overflow: u64,
) -> String {
    let mut parts = Vec::new();
    let mut underruns = 0;
    for (channel, stats) in inputs {
        let peak = control.take_channel_peak(*channel).unwrap_or(0.0);
        underruns += stats.underruns();
        parts.push(format!(
            "{} {} dB ({:+.0} ppm)",
            CHANNELS[*channel],
            db(peak),
            stats.correction_ppm()
        ));
    }
    for (mix, stats) in outputs {
        underruns += stats.underruns();
        parts.push(format!(
            "->{} ({:+.0} ppm)",
            MIXES[*mix],
            stats.correction_ppm()
        ));
    }
    parts.push(format!("underruns {underruns}"));
    if overflow > 0 {
        parts.push(format!("overflow {overflow}"));
    }
    parts.join(" | ")
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Text(String),
    Quit,
}

const HELP: &str = "\
Commands:
  vol <channel> <0-4>         channel volume (1 = unchanged)
  mute <channel>              unmute <channel>
  mute-mix <mix>              unmute-mix <mix>
  balance <-1..1>             game/chat balance in the personal mix (0 = both full)
  send <mix> <channel> <0-4>  how much of a channel goes into a mix
  voice <style>               change your voice: deep, higher, chipmunk, monster, robot,
                              radio, cave
  voice pitch <semitones>     pitch shift (-24..24); also `voice formant <semitones>`
  voice off                   your normal voice
  status                      show every setting
  quit
Channels: game, chat, media, aux, mic. Mixes: personal, stream, mic.";

/// Handles `voice ...` against the mic's voice changer.
fn voice_command<'a>(
    mut words: impl Iterator<Item = &'a str>,
    voice: Option<&VoiceControl>,
) -> Result<String> {
    let voice =
        voice.ok_or_else(|| anyhow!("the voice changer needs a mic input in the session"))?;
    let describe = |s: VoiceSettings| {
        if !s.enabled {
            "voice off".to_owned()
        } else {
            format!(
                "voice: pitch {:+.1} st, formant {:+.1} st{}{}{}{}",
                s.pitch_semitones,
                s.formant_semitones,
                if s.preserve_formants {
                    ""
                } else {
                    ", formants follow pitch"
                },
                if s.ring_hz > 0.0 { ", robot" } else { "" },
                if s.radio { ", radio" } else { "" },
                if s.echo_ms > 0.0 { ", echo" } else { "" },
            )
        }
    };
    match words.next() {
        None => {}
        Some("off") => voice.apply(&VoiceSettings::off()),
        Some(which @ ("pitch" | "formant")) => {
            let value = number(words.next(), "semitones")?;
            let mut s = voice.settings();
            s.enabled = true;
            if which == "pitch" {
                s.pitch_semitones = value;
            } else {
                s.formant_semitones = value;
            }
            voice.apply(&s);
        }
        Some(style) => {
            let style: VoiceStyle = style.parse().map_err(|e: String| anyhow!(e))?;
            voice.apply(&style.settings());
        }
    }
    Ok(describe(voice.settings()))
}

fn number(token: Option<&str>, what: &str) -> Result<f32> {
    let token = token.ok_or_else(|| anyhow!("missing {what}"))?;
    let value: f32 = token
        .parse()
        .map_err(|_| anyhow!("{token:?} is not a number"))?;
    if !value.is_finite() {
        bail!("{token:?} is not a number");
    }
    Ok(value)
}

/// Applies one typed command to the running engine (and the mic's voice changer, if any).
pub fn apply_command(
    line: &str,
    control: &EngineControl,
    voice: Option<&VoiceControl>,
) -> Result<Reply> {
    let mut words = line.split_whitespace();
    let Some(command) = words.next() else {
        return Ok(Reply::Text(String::new()));
    };
    let bad = |_| anyhow!("out of range");
    let reply = match command.to_ascii_lowercase().as_str() {
        "help" | "?" => HELP.to_owned(),
        "quit" | "exit" => return Ok(Reply::Quit),
        "vol" | "volume" => {
            let channel = channel_index(words.next().ok_or_else(|| anyhow!("missing channel"))?)?;
            let value = number(words.next(), "volume")?;
            control.set_channel_gain(channel, value).map_err(bad)?;
            format!(
                "{} volume {:.2}",
                CHANNELS[channel],
                control.channel_gain(channel).unwrap_or(0.0)
            )
        }
        verb @ ("mute" | "unmute") => {
            let channel = channel_index(words.next().ok_or_else(|| anyhow!("missing channel"))?)?;
            control
                .set_channel_mute(channel, verb == "mute")
                .map_err(bad)?;
            format!("{} {verb}d", CHANNELS[channel])
        }
        verb @ ("mute-mix" | "unmute-mix") => {
            let mix = mix_index(words.next().ok_or_else(|| anyhow!("missing mix"))?)?;
            let mute = verb == "mute-mix";
            control.set_mix_mute(mix, mute).map_err(bad)?;
            format!(
                "{} mix {}",
                MIXES[mix],
                if mute { "muted" } else { "unmuted" }
            )
        }
        "balance" => {
            let value = number(words.next(), "balance")?;
            control.set_balance(0, value).map_err(bad)?;
            format!("balance {:+.2}", control.balance(0).unwrap_or(0.0))
        }
        "send" => {
            let mix = mix_index(words.next().ok_or_else(|| anyhow!("missing mix"))?)?;
            let channel = channel_index(words.next().ok_or_else(|| anyhow!("missing channel"))?)?;
            let value = number(words.next(), "level")?;
            control.set_send(mix, channel, value).map_err(bad)?;
            format!(
                "{} -> {} mix at {:.2}",
                CHANNELS[channel],
                MIXES[mix],
                control.send(mix, channel).unwrap_or(0.0)
            )
        }
        "voice" => voice_command(words, voice)?,
        "status" => {
            let mut lines = Vec::new();
            for (c, name) in CHANNELS.iter().enumerate() {
                lines.push(format!(
                    "  {name:<6} volume {:.2}{}",
                    control.channel_gain(c).unwrap_or(0.0),
                    if control.channel_muted(c) == Some(true) {
                        " (muted)"
                    } else {
                        ""
                    }
                ));
            }
            for (m, name) in MIXES.iter().enumerate() {
                let sends: Vec<String> = CHANNELS
                    .iter()
                    .enumerate()
                    .map(|(c, ch)| format!("{ch} {:.2}", control.send(m, c).unwrap_or(0.0)))
                    .collect();
                lines.push(format!("  {name} mix: {}", sends.join(", ")));
            }
            lines.push(format!(
                "  balance {:+.2}",
                control.balance(0).unwrap_or(0.0)
            ));
            lines.join("\n")
        }
        other => bail!("unknown command {other:?}; type `help`"),
    };
    Ok(Reply::Text(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control() -> EngineControl {
        Engine::new(EngineConfig::sonar_layout(SAMPLE_RATE))
            .unwrap()
            .1
    }

    #[test]
    fn commands_change_the_engine() {
        let c = control();
        apply_command("vol game 0.5", &c, None).unwrap();
        assert_eq!(c.channel_gain(0), Some(0.5));
        apply_command("mute chat", &c, None).unwrap();
        assert_eq!(c.channel_muted(1), Some(true));
        apply_command("unmute chat", &c, None).unwrap();
        assert_eq!(c.channel_muted(1), Some(false));
        apply_command("balance -0.25", &c, None).unwrap();
        assert_eq!(c.balance(0), Some(-0.25));
        apply_command("send personal mic 0.3", &c, None).unwrap();
        assert_eq!(c.send(0, 4), Some(0.3));
        apply_command("mute-mix stream", &c, None).unwrap();
        assert!(
            matches!(apply_command("status", &c, None), Ok(Reply::Text(t)) if t.contains("balance -0.25"))
        );
        assert_eq!(apply_command("quit", &c, None).unwrap(), Reply::Quit);
        assert_eq!(
            apply_command("   ", &c, None).unwrap(),
            Reply::Text(String::new())
        );
    }

    #[test]
    fn bad_commands_are_errors_not_panics() {
        let c = control();
        for line in [
            "vol",
            "vol drums 1",
            "vol game loud",
            "vol game NaN",
            "send personal",
            "dance",
        ] {
            assert!(apply_command(line, &c, None).is_err(), "{line}");
        }
    }

    #[test]
    fn voice_commands_drive_the_voice_changer() {
        let c = control();
        let (_, voice) =
            mixey_voice::VoiceChanger::new(&VoiceSettings::off(), SAMPLE_RATE).unwrap();
        apply_command("voice deep", &c, Some(&voice)).unwrap();
        assert_eq!(voice.settings(), VoiceStyle::Deep.settings());
        apply_command("voice pitch 3", &c, Some(&voice)).unwrap();
        assert_eq!(voice.settings().pitch_semitones, 3.0);
        apply_command("voice off", &c, Some(&voice)).unwrap();
        assert!(!voice.settings().enabled);
        assert!(apply_command("voice opera", &c, Some(&voice)).is_err());
        assert!(apply_command("voice deep", &c, None).is_err());
    }
}
