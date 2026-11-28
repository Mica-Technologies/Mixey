//! `mixey`: the engine process. For now a command-line proof of the audio path; the IPC server
//! the UI talks to comes later.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use mixey_core::{ChannelKind, Engine, EngineConfig, FRAME_CHANNELS};
use mixey_denoise::{ChannelMode, RNNOISE_SAMPLE_RATE, Rnnoise};
use mixey_host::{AudioHost, Direction, Pump, find_device, rtrb};

const SAMPLE_RATE: u32 = RNNOISE_SAMPLE_RATE;

#[derive(Parser)]
#[command(
    name = "mixey",
    version,
    about = "Open-source audio mixer and noise suppression"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List capture and playback devices, marking known virtual cables.
    Devices,
    /// Route one device through one Mixey channel to an output device.
    ///
    /// Examples:
    ///   mixey route --channel game --from "CABLE Output" --to "Headphones"
    ///   mixey route --channel mic --from default --to "CABLE Input" --denoise
    Route {
        /// Channel the input feeds.
        #[arg(long, value_enum, default_value_t = ChannelArg::Game)]
        channel: ChannelArg,
        /// Capture device: "default", an id, or part of its name.
        #[arg(long)]
        from: String,
        /// Playback device: "default", an id, or part of its name.
        #[arg(long)]
        to: String,
        /// Run RNNoise on the channel.
        #[arg(long)]
        denoise: bool,
        /// Channel volume, 0.0 to 4.0 (1.0 = unchanged).
        #[arg(long, default_value_t = 1.0)]
        volume: f32,
        /// Stop after this many seconds (runs until Ctrl+C when omitted).
        #[arg(long)]
        seconds: Option<u64>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ChannelArg {
    Game,
    Chat,
    Media,
    Aux,
    Mic,
}

impl ChannelArg {
    fn kind(self) -> ChannelKind {
        match self {
            Self::Game => ChannelKind::Game,
            Self::Chat => ChannelKind::Chat,
            Self::Media => ChannelKind::Media,
            Self::Aux => ChannelKind::Aux,
            Self::Mic => ChannelKind::Mic,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let host = platform_host()?;
    match cli.command {
        Command::Devices => list_devices(host.as_ref()),
        Command::Route {
            channel,
            from,
            to,
            denoise,
            volume,
            seconds,
        } => route(host.as_ref(), channel, &from, &to, denoise, volume, seconds),
    }
}

#[cfg(windows)]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_win::WasapiHost::new()))
}

#[cfg(not(windows))]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    bail!("this platform's audio host is not built yet (PipeWire support is planned)")
}

fn list_devices(host: &dyn AudioHost) -> Result<()> {
    let devices = host.devices().context("listing devices")?;
    for direction in [Direction::Capture, Direction::Render] {
        println!(
            "{}:",
            match direction {
                Direction::Capture => "Capture (inputs)",
                Direction::Render => "Playback (outputs)",
            }
        );
        for d in devices.iter().filter(|d| d.direction == direction) {
            let mut tags = Vec::new();
            if d.is_default {
                tags.push("default".to_owned());
            }
            if let Some(cable) = d.cable {
                tags.push(cable.label().to_owned());
            }
            let tags = if tags.is_empty() {
                String::new()
            } else {
                format!("  [{}]", tags.join(", "))
            };
            println!("  {}{tags}", d.name);
        }
    }
    if !devices.iter().any(|d| d.cable.is_some()) {
        println!(
            "\nNo virtual audio cable found. Install VB-Cable (or VAC / Voicemeeter) to give apps a \
             Mixey channel to play into."
        );
    }
    Ok(())
}

fn route(
    host: &dyn AudioHost,
    channel: ChannelArg,
    from: &str,
    to: &str,
    denoise: bool,
    volume: f32,
    seconds: Option<u64>,
) -> Result<()> {
    let devices = host.devices().context("listing devices")?;
    let input = find_device(&devices, Direction::Capture, from)
        .ok_or_else(|| anyhow!("no capture device matches {from:?} (see `mixey devices`)"))?;
    let output = find_device(&devices, Direction::Render, to)
        .ok_or_else(|| anyhow!("no playback device matches {to:?} (see `mixey devices`)"))?;

    let config = EngineConfig::sonar_layout(SAMPLE_RATE);
    let channel_index = config
        .channel_index(channel.kind())
        .context("channel missing from layout")?;
    // The mic goes out on the virtual-mic mix; everything else on the personal (headset) mix.
    let mix = if channel.kind() == ChannelKind::Mic {
        EngineConfig::MIC_MIX
    } else {
        EngineConfig::PERSONAL_MIX
    };
    let channel_count = config.channels.len();
    let (mut engine, control) = Engine::new(config)?;
    control
        .set_channel_gain(channel_index, volume)
        .map_err(|_| anyhow!("bad channel"))?;
    if denoise {
        let mode = if channel.kind() == ChannelKind::Mic {
            ChannelMode::Mono
        } else {
            ChannelMode::Stereo
        };
        engine
            .push_processor(channel_index, Box::new(Rnnoise::new(mode)))
            .map_err(|_| anyhow!("bad channel"))?;
    }
    let latency_ms =
        engine.latency_frames(channel_index).unwrap_or(0) as f32 * 1000.0 / SAMPLE_RATE as f32;

    // One second of buffer; the pump keeps it far emptier than that.
    let (producer, consumer) = rtrb::RingBuffer::new(SAMPLE_RATE as usize * FRAME_CHANNELS);
    let mut inputs: Vec<_> = (0..channel_count).map(|_| None).collect();
    inputs[channel_index] = Some(consumer);
    let mut pump = Pump::new(engine, inputs, mix)?;
    let stats = pump.stats();

    let capture = host
        .start_capture(&input.id, SAMPLE_RATE, producer)
        .with_context(|| format!("opening {}", input.name))?;
    let render = host
        .start_render(&output.id, SAMPLE_RATE, Box::new(move |buf| pump.fill(buf)))
        .with_context(|| format!("opening {}", output.name))?;

    println!(
        "{}  ->  {} channel  ->  {}",
        input.name,
        channel_name(channel),
        output.name
    );
    if denoise {
        println!("RNNoise on, adds {latency_ms:.0} ms");
    }
    println!("Ctrl+C to stop.");

    let running = Arc::new(AtomicBool::new(true));
    {
        let running = Arc::clone(&running);
        ctrlc::set_handler(move || running.store(false, Ordering::Relaxed))
            .context("installing Ctrl+C handler")?;
    }
    let started = std::time::Instant::now();
    while running.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        if let Some(e) = capture.error().or_else(|| render.error()) {
            bail!("stream stopped: {e}");
        }
        let level = control.take_channel_peak(channel_index).unwrap_or(0.0);
        print!(
            "\r{}  peak {:>6.1} dBFS  underruns {}  dropped {}   ",
            meter(level),
            20.0 * level.max(1e-6).log10(),
            stats.underruns(),
            stats.dropped_samples()
        );
        use std::io::Write;
        let _ = std::io::stdout().flush();
        if seconds.is_some_and(|s| started.elapsed().as_secs() >= s) {
            break;
        }
    }
    println!();
    drop(render);
    drop(capture);
    Ok(())
}

fn channel_name(channel: ChannelArg) -> &'static str {
    match channel {
        ChannelArg::Game => "Game",
        ChannelArg::Chat => "Chat",
        ChannelArg::Media => "Media",
        ChannelArg::Aux => "Aux",
        ChannelArg::Mic => "Mic",
    }
}

/// A 20-character level bar over -60..0 dBFS.
fn meter(peak: f32) -> String {
    let db = 20.0 * peak.max(1e-6).log10();
    let filled = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 20.0).round() as usize;
    format!("[{}{}]", "#".repeat(filled), "-".repeat(20 - filled))
}
