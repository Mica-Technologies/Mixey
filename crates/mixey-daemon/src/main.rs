//! `mixey`: the command-line front end. Audio runs through `mixey-session`; this file only
//! parses arguments, prints, and reads live commands from the terminal.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use mixey_dsp::EqSettings;
use mixey_host::{AudioHost, Direction};
use mixey_presets::Preset;
use mixey_session::{CHANNELS, MIXES, Reply, RunningSession, SAMPLE_RATE, SessionConfig, load_apo};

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
        /// Use smaller buffers (overrides the session's `latency`).
        #[arg(long)]
        low_latency: bool,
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
    /// List the apps that are playing sound and the device each one is pinned to.
    Apps,
    /// Send an app's sound to a playback device (Windows remembers it for that app).
    ///
    /// Examples:
    ///   mixey route-app discord --to "CABLE-A Input"
    ///   mixey route-app discord --to default
    RouteApp {
        /// The app: part of its name, or its id from `mixey apps`.
        app: String,
        /// Playback device ("default" puts the app back on the system default).
        #[arg(long)]
        to: String,
    },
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
            low_latency,
            seconds,
        } => {
            let mut session = SessionConfig::load(&config)?;
            session.muted |= muted;
            if low_latency {
                session.latency = mixey_session::Latency::Low;
            }
            run(platform_host()?.as_ref(), &session, seconds)
        }
        Command::Route(args) => run(platform_host()?.as_ref(), &args.to_session(), args.seconds),
        Command::Apps => list_apps(platform_host()?.as_ref()),
        Command::RouteApp { app, to } => route_app(platform_host()?.as_ref(), &app, &to),
        Command::Check { file } => check(&file),
    }
}

/// Runs a session in the terminal: prints the wiring, a status line every second, and applies
/// commands typed on stdin.
fn run(host: &dyn AudioHost, config: &SessionConfig, seconds: Option<u64>) -> Result<()> {
    let session = RunningSession::start(host, config)?;
    let summary = session.summary();
    for warning in &summary.warnings {
        eprintln!("{warning}");
    }
    let master = summary.outputs.iter().find(|o| o.master);
    println!("Inputs:");
    for input in &summary.inputs {
        let how = if input.loopback {
            "loopback"
        } else {
            "capture"
        };
        let effects = if input.effects.is_empty() {
            "no effects".to_owned()
        } else {
            input.effects.join(" -> ")
        };
        let how = if input.source_channels > 2 {
            format!("{how}, {} channels", input.source_channels)
        } else {
            how.to_string()
        };
        println!(
            "  {:<5} <- {} ({how}); {effects}; about {:.0} ms to the {} mix",
            input.channel,
            input.device,
            input.latency_ms,
            master.map_or("master", |m| m.mix.as_str())
        );
    }
    println!("Outputs:");
    for output in &summary.outputs {
        if output.master {
            println!(
                "  {:<8} -> {} (clock master, {:.1} ms device buffer)",
                output.mix, output.device, output.buffer_ms
            );
        } else {
            println!(
                "  {:<8} -> {} (+{:.0} ms, {:.1} ms device buffer)",
                output.mix, output.device, output.extra_latency_ms, output.buffer_ms
            );
        }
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
        if let Some(e) = session.error() {
            bail!("{e}");
        }
        while let Ok(line) = commands.try_recv() {
            match session.command(&line) {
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
            println!("{}", status_line(&session));
            let _ = std::io::stdout().flush();
        }
        if seconds.is_some_and(|s| started.elapsed().as_secs() >= s) {
            break;
        }
    }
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

fn status_line(session: &RunningSession) -> String {
    let control = session.control();
    let mut parts = Vec::new();
    let mut underruns = 0;
    for (channel, stats) in session.input_stats() {
        let peak = control.take_channel_peak(*channel).unwrap_or(0.0);
        underruns += stats.underruns();
        parts.push(format!(
            "{} {} dB ({:+.0} ppm)",
            CHANNELS[*channel],
            db(peak),
            stats.correction_ppm()
        ));
    }
    for (mix, stats) in session.output_stats() {
        underruns += stats.underruns();
        parts.push(format!(
            "->{} ({:+.0} ppm)",
            MIXES[*mix],
            stats.correction_ppm()
        ));
    }
    parts.push(format!("underruns {underruns}"));
    let overflow = session.output_overflow();
    if overflow > 0 {
        parts.push(format!("overflow {overflow}"));
    }
    parts.join(" | ")
}

fn list_apps(host: &dyn AudioHost) -> Result<()> {
    let devices = host.devices().context("listing devices")?;
    let apps = host.apps()?;
    if apps.is_empty() {
        println!("No apps are playing sound right now.");
    }
    for app in apps {
        let device = match &app.device_id {
            None => "system default".to_owned(),
            Some(id) => devices
                .iter()
                .find(|d| &d.id == id)
                .map_or_else(|| id.clone(), |d| d.name.clone()),
        };
        println!("  {:<28} {:<14} -> {device}", app.name, app.id);
    }
    Ok(())
}

fn route_app(host: &dyn AudioHost, app: &str, to: &str) -> Result<()> {
    let apps = host.apps()?;
    let wanted = app.to_lowercase();
    let found = apps
        .iter()
        .find(|a| a.id == app)
        .or_else(|| {
            apps.iter()
                .find(|a| a.name.to_lowercase().contains(&wanted))
        })
        .with_context(|| format!("no app playing sound matches {app:?} (see `mixey apps`)"))?;
    let device = if to.eq_ignore_ascii_case("default") {
        None
    } else {
        let devices = host.devices().context("listing devices")?;
        Some(
            mixey_host::find_device(&devices, Direction::Render, to)
                .with_context(|| format!("no playback device matches {to:?}"))?
                .clone(),
        )
    };
    host.route_app(&found.id, device.as_ref().map(|d| d.id.as_str()))?;
    println!(
        "{} -> {}",
        found.name,
        device.map_or("system default".to_owned(), |d| d.name)
    );
    Ok(())
}

fn is_apo_file(path: &Path) -> bool {
    !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

fn check(path: &Path) -> Result<()> {
    if is_apo_file(path) {
        let (eq, warnings) = load_apo(path)?;
        for warning in warnings {
            eprintln!("{warning}");
        }
        println!(
            "Equalizer APO / AutoEQ file: preamp {:+.1} dB",
            eq.preamp_db
        );
        print_eq(&eq);
    } else {
        let preset = Preset::load(path).with_context(|| format!("reading {}", path.display()))?;
        println!("Preset {:?}", preset.name.as_deref().unwrap_or("(unnamed)"));
        for (name, channel) in &preset.channels {
            let stages =
                mixey_session::chain::build_chain(channel, name == "mic", SAMPLE_RATE).labels();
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

#[cfg(target_os = "linux")]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    Ok(Box::new(mixey_host_pw::PipeWireHost::new()?))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_host() -> Result<Box<dyn AudioHost>> {
    bail!("Mixey supports Windows and Linux; this platform has no audio host yet")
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
