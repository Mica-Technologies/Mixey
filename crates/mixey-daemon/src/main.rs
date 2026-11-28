//! `mixey`: the engine process. For now a command-line tool; the background service and the IPC
//! the desktop app talks to come later.

mod chain;
mod runner;
mod session;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use mixey_dsp::EqSettings;
use mixey_host::{AudioHost, Direction};
use mixey_presets::Preset;

use runner::{SAMPLE_RATE, load_apo, run_session};
use session::SessionConfig;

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
    /// Run a session: every channel, mix and device from a session file.
    ///
    /// Example: mixey run --config sessions/my-session.toml
    Run {
        /// Session file (see sessions/example.toml).
        #[arg(long)]
        config: PathBuf,
        /// Start with every mix muted (meters still show the inputs).
        #[arg(long)]
        muted: bool,
        /// Stop after this many seconds (runs until Ctrl+C or `quit` when omitted).
        #[arg(long)]
        seconds: Option<u64>,
    },
    /// Route one device through one Mixey channel to an output device.
    ///
    /// Examples:
    ///   mixey route --channel game --from "CABLE Input" --to "Headphones"
    ///   mixey route --channel mic --from default --to "CABLE Input" --preset presets/clean-mic.toml
    ///   mixey route --channel game --from "CABLE Input" --to "Headphones" --eq ParametricEQ.txt
    Route(RouteArgs),
    /// Check a preset or an Equalizer APO / AutoEQ file and show what Mixey would use.
    Check {
        /// A Mixey preset (.toml) or an Equalizer APO / AutoEQ text file (.txt).
        file: PathBuf,
    },
}

#[derive(Args)]
struct RouteArgs {
    /// Channel the input feeds.
    #[arg(long, value_enum, default_value_t = ChannelArg::Game)]
    channel: ChannelArg,
    /// Input: a capture device, or a playback device to record by loopback ("default", an id,
    /// part of a name, or "loopback:<name>").
    #[arg(long)]
    from: String,
    /// Playback device: "default", an id, or part of its name.
    #[arg(long)]
    to: String,
    /// Mixey preset (.toml); its section for this channel sets the effects.
    #[arg(long)]
    preset: Option<PathBuf>,
    /// Equalizer APO / AutoEQ file; replaces the preset's EQ for this channel.
    #[arg(long)]
    eq: Option<PathBuf>,
    /// Run RNNoise on the channel (also turns it on when the preset leaves it off).
    #[arg(long)]
    denoise: bool,
    /// Channel volume, 0.0 to 4.0 (1.0 = unchanged).
    #[arg(long, default_value_t = 1.0)]
    volume: f32,
    /// Start with the output muted (the meter still shows the input).
    #[arg(long)]
    muted: bool,
    /// Stop after this many seconds (runs until Ctrl+C or `quit` when omitted).
    #[arg(long)]
    seconds: Option<u64>,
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
    fn name(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Chat => "chat",
            Self::Media => "media",
            Self::Aux => "aux",
            Self::Mic => "mic",
        }
    }
}

impl RouteArgs {
    /// A one-channel session: the mic plays its own mix, any other channel the personal mix.
    fn to_session(&self) -> SessionConfig {
        let channel = self.channel.name().to_owned();
        let mix = if matches!(self.channel, ChannelArg::Mic) {
            "mic"
        } else {
            "personal"
        };
        let mut config = SessionConfig {
            preset: self.preset.clone(),
            muted: self.muted,
            ..SessionConfig::default()
        };
        config.inputs.insert(channel.clone(), self.from.clone());
        config.outputs.insert(mix.to_owned(), self.to.clone());
        config.volume.insert(channel.clone(), self.volume);
        if let Some(eq) = &self.eq {
            config.eq.insert(channel.clone(), eq.clone());
        }
        if self.denoise {
            config.denoise.push(channel);
        }
        config
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Devices => list_devices(platform_host()?.as_ref()),
        Command::Run {
            config,
            muted,
            seconds,
        } => {
            let mut session = SessionConfig::load(&config)?;
            session.muted |= muted;
            run_session(platform_host()?.as_ref(), &session, seconds)
        }
        Command::Route(args) => {
            run_session(platform_host()?.as_ref(), &args.to_session(), args.seconds)
        }
        Command::Check { file } => check(&file),
    }
}

fn is_apo_file(path: &Path) -> bool {
    !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

fn check(path: &Path) -> Result<()> {
    if is_apo_file(path) {
        let eq = load_apo(path)?;
        println!(
            "Equalizer APO / AutoEQ file: preamp {:+.1} dB",
            eq.preamp_db
        );
        print_eq(&eq);
    } else {
        let preset = Preset::load(path).with_context(|| format!("reading {}", path.display()))?;
        println!("Preset {:?}", preset.name.as_deref().unwrap_or("(unnamed)"));
        for (name, channel) in &preset.channels {
            let stages: Vec<_> = chain::build_chain(channel, name == "mic", SAMPLE_RATE)
                .iter()
                .map(|s| s.label)
                .collect();
            println!("  {name}: {}", stages.join(" -> "));
            if let Some(eq) = &channel.eq {
                print_eq(eq);
            }
        }
    }
    Ok(())
}

fn print_eq(eq: &EqSettings) {
    for band in &eq.bands {
        println!(
            "    {:?} {:.0} Hz  Q {:.2}  {:+.1} dB",
            band.kind, band.freq_hz, band.q, band.gain_db
        );
    }
    let points = [31.0, 63.0, 125.0, 250.0, 500.0, 1e3, 2e3, 4e3, 8e3, 16e3];
    let curve: Vec<String> = points
        .iter()
        .map(|&f| format!("{:+.1}", eq.response_db(f, SAMPLE_RATE as f32)))
        .collect();
    println!("    response at 31 Hz .. 16 kHz (dB): {}", curve.join(" "));
}

#[cfg(windows)]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_win::WasapiHost::new()))
}

#[cfg(not(windows))]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    anyhow::bail!("this platform's audio host is not built yet (PipeWire support is planned)")
}

fn list_devices(host: &dyn AudioHost) -> Result<()> {
    let devices = host.devices().context("listing devices")?;
    for direction in [Direction::Capture, Direction::Render] {
        println!(
            "{}:",
            match direction {
                Direction::Capture => "Capture (inputs)",
                Direction::Render => "Playback (outputs; usable as inputs by loopback)",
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
