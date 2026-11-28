//! The live command language (`vol game 0.5`, `voice deep`, ...), shared by the terminal and
//! anything else that controls a running session.

use anyhow::{Result, anyhow, bail};
use mixey_core::EngineControl;
use mixey_voice::{VoiceControl, VoiceSettings, VoiceStyle};

use crate::config::{CHANNELS, MIXES, channel_index, mix_index};

#[derive(Debug, PartialEq)]
pub enum Reply {
    Text(String),
    Quit,
}

pub const HELP: &str = "\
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

/// One line describing the voice changer's state.
pub fn describe_voice(s: &VoiceSettings) -> String {
    if !s.enabled {
        return "voice off".to_owned();
    }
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

/// Handles `voice ...` against the mic's voice changer.
fn voice_command<'a>(
    mut words: impl Iterator<Item = &'a str>,
    voice: Option<&VoiceControl>,
) -> Result<String> {
    let voice =
        voice.ok_or_else(|| anyhow!("the voice changer needs a mic input in the session"))?;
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
    Ok(describe_voice(&voice.settings()))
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
            if let Some(v) = voice {
                lines.push(format!("  {}", describe_voice(&v.settings())));
            }
            lines.join("\n")
        }
        other => bail!("unknown command {other:?}; type `help`"),
    };
    Ok(Reply::Text(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SAMPLE_RATE;
    use mixey_core::{Engine, EngineConfig};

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
