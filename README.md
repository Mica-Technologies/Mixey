# Mixey

An open-source audio mixer for gaming and streaming, in the spirit of SteelSeries Sonar, but
without the account, the launcher or the tie to one brand of headset.

> **Status: early development.** The engine core, RNNoise noise suppression and a Windows
> command-line proof of the audio path work. There is no UI yet.

## What it will do

- **Channels:** Game, Chat, Media, Aux and Mic, each with its own volume, mute and effects.
- **Mix slider:** balance any two channels against each other (Sonar's ChatMix, for any pair
  and any headset).
- **Noise suppression:** on your mic and on incoming chat (RNNoise now, DeepFilterNet planned).
- **Parametric EQ** on every channel, with Equalizer APO / AutoEQ preset import.
- **Gate and compressor** on the mic.
- **Streamer mode:** one mix in your headset and a different one for your stream.
- **Windows and Linux.** Linux uses PipeWire virtual devices, so it needs no driver.

## How it works on Windows today

Windows apps can only send audio to an audio device, so each Mixey channel needs a virtual
device for apps to play into. Until Mixey ships its own driver, it uses ones you already have:
[VB-Cable](https://vb-audio.com/Cable/), Virtual Audio Cable or Voicemeeter. Point an app at
"CABLE Input" in Windows' *App volume and device preferences*, and Mixey captures it, mixes it and
plays the result on your headset.

## Try it

Requires Rust 1.85 or newer.

```sh
cargo run --release -p mixey-daemon -- devices
# Game audio from a VB-Cable to your headphones:
cargo run --release -p mixey-daemon -- route --channel game --from "CABLE Output" --to "Headphones"
# Your mic, denoised, into a virtual cable that Discord can use as its microphone:
cargo run --release -p mixey-daemon -- route --channel mic --from default --to "CABLE Input" --denoise
```

Device arguments take `default`, a device id, or part of the device name.

## Layout

| Crate | Purpose |
|---|---|
| `mixey-core` | Engine: channels, routing matrix, balance, lock-free controls, meters |
| `mixey-dsp` | EQ, gate, compressor, limiter (planned) |
| `mixey-denoise` | Noise suppression |
| `mixey-presets` | Preset files and EQ import (planned) |
| `mixey-host` | OS boundary: device and stream traits, block pump, cable detection |
| `mixey-host-win` | WASAPI capture and playback |
| `mixey-host-pw` | PipeWire on Linux (planned) |
| `mixey-daemon` | The `mixey` engine process |

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

Mixey is not affiliated with SteelSeries. "Sonar" and "ChatMix" are SteelSeries trademarks and are
named here only to describe compatibility of purpose.
