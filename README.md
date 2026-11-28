# Mixey

**An open-source audio mixer for gaming, voice chat and streaming.** Split your sound into
channels, balance game against chat with one slider, clean up your mic with AI noise suppression,
and EQ every channel, on any headset, with no account and no launcher.

Mixey is inspired by SteelSeries Sonar, but it is not tied to any brand of hardware and never
asks you to sign in.

> **Status: early development.** The audio engine, noise suppression, EQ, gate, compressor,
> voice changer, multi-device sessions, a first version of the desktop app and a command-line
> tool work on Windows; Linux support is written and awaits testing. Installers are not published
> yet (build one with `cargo tauri build`). See the [Roadmap](#roadmap).

---

## Contents

- [Why Mixey](#why-mixey)
- [Features](#features)
- [How it works](#how-it-works)
- [Getting started (Windows)](#getting-started-windows)
- [Command-line reference](#command-line-reference)
- [Presets](#presets)
- [Importing headphone EQ from AutoEQ](#importing-headphone-eq-from-autoeq)
- [Headphone surround](#headphone-surround)
- [Linux](#linux)
- [Latency and CPU](#latency-and-cpu)
- [Roadmap](#roadmap)
- [FAQ](#faq)
- [Building from source](#building-from-source)
- [Contributing](#contributing)
- [License](#license)

---

## Why Mixey

Mixers like Sonar are genuinely useful: separate volumes for game, chat and music, a quick
game/chat balance, a cleaner mic. But they usually come bundled with a vendor's launcher, need an
account, and work best (or only) with that vendor's hardware.

Mixey aims to give you the same everyday tools:

- **Open source** (GPL-3.0): you can read, change and build every line.
- **Works with any headset, speakers or mic.**
- **No account, no telemetry, no launcher.** It is a small background process plus a mixer window.
- **Windows and Linux.**

## Features

| Feature | What it does | Status |
|---|---|---|
| Channels | Game, Chat, Media, Aux and Mic, each with its own volume and mute | Engine done |
| Mix slider | Balance any two channels against each other (like ChatMix, on any headset) | Engine done |
| Routing matrix | Every channel can go to every output mix at its own level | Engine done |
| Mic noise suppression | Removes fans, hum and background noise from your mic (RNNoise) | Done |
| Chat noise suppression | The same, applied to your friends' voices | Done (switch on any channel, live) |
| Parametric EQ | Up to 16 bands per channel: peaking, shelves, high/low pass, notch, band pass | Done |
| Headphone EQ import | Load Equalizer APO / AutoEQ `ParametricEQ.txt` files | Done |
| Noise gate | Silences the room between your words, with hysteresis, hold and range | Done |
| Compressor and limiter | Evens out loud and quiet speech; stops clipping | Done |
| Presets | Save and share per-channel settings as small TOML files | Done |
| Several devices at once | Every channel from its own device, every mix to its own device, clocks kept in sync | Done (`mixey run`) |
| Loopback inputs | Any playback device (such as a cable's input side) can feed a channel | Done; awaiting a live signal check with a cable |
| Per-app routing | Send Discord to Chat or a game to Game from inside Mixey | Done on Windows (app and CLI); written for Linux, untested |
| Streamer mode | A separate mix for your stream, independent of what you hear | Done (Personal/Stream switch in the app) |
| Desktop app | Mixer window: channel strips, meters, mix slider, voice picker, EQ editor, mic gate/compressor, device setup; remembers everything; keeps running in the tray | Done (no installer yet) |
| Voice changer | Deeper or higher voice that still sounds human, chipmunk, monster, robot, radio, echo; switch live | Done (command line) |
| Stronger noise suppression | DeepFilterNet3, for hiss, keyboard clicks and voices in the background; strength adjustable | Done |
| Linux (PipeWire) | Mixey's own virtual devices with no driver needed | Built; awaiting testing on a real desktop |
| Headphone surround | Virtual 7.1 for headphones, on Game, Chat, Media or Aux | Done on Windows; written for Linux, untested |
| Mixey's own Windows driver | Named "Mixey" devices without a third-party cable | Planned (separate track) |

## How it works

```
  apps                     Mixey channels                 output mixes
 ──────                    ──────────────                 ────────────
 game      ─▶ virtual ─▶  Game  ─[EQ]──────────────┐
 Discord   ─▶ devices ─▶  Chat  ─[denoise, EQ]─────┤      ┌▶ Personal ─▶ your headset
 Spotify   ─▶         ─▶  Media ─[EQ]──────────────┼─ ▶ ──┼▶ Stream   ─▶ OBS / streaming
 other     ─▶         ─▶  Aux   ─[EQ]──────────────┤      └▶ Mic      ─▶ virtual mic for Discord
 your mic  ──────────────▶ Mic   ─[denoise, gate, EQ, compressor, limiter]
```

1. **Apps play into virtual audio devices**, one per channel. Windows lets you choose the output
   device per app in *Settings → System → Sound → Volume mixer* (or *App volume and device
   preferences* on Windows 10).
2. **Mixey captures each virtual device**, runs that channel's effects, and sums the channels into
   output mixes through a gain matrix. The mix slider is simply two linked cells of that matrix.
3. **Mixey plays each mix to a real device**: the personal mix to your headset, the mic mix to a
   virtual cable that Discord or Teams uses as its microphone, and later the stream mix to OBS.

### Where the virtual devices come from

Windows apps can only play to audio devices, and creating new audio devices on Windows needs a
kernel driver. Drivers must be signed by Microsoft, which costs money and paperwork, so Mixey
works in two stages:

- **Today:** Mixey uses virtual cables you install yourself:
  [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (donationware; extra cables come as
  separate packs), [Virtual Audio Cable](https://vac.muzychenko.net/en/) (commercial), or the
  virtual inputs of
  [Voicemeeter](https://vb-audio.com/Voicemeeter/). `mixey devices` marks the ones it recognises.
- **Later:** Mixey's own driver, based on Microsoft's open SysVAD sample, creating "Mixey Game",
  "Mixey Chat" and so on. Until it can be signed it will only install on PCs in Windows
  test-signing mode, so the cable route stays supported.

On Linux none of this is needed: PipeWire lets a normal program create virtual devices.

## The desktop app

![The Mixey mixer window](docs/images/mixer.png)

The app shows one strip per channel (fader, level meter, mute, active effects), the game/chat
mix slider, the voice changer, and an **Outputs** panel with each output's master level, meter and
mute, plus **Hear myself** to put your own mic in your headset. **Devices** picks which device feeds each channel, where each
mix plays, and a preset; Mixey remembers the setup for next time. With a stream output set up,
**Personal mix / Stream mix** switches which mix the faders edit, so your stream can hear a
different balance than you do. Closing the window keeps Mixey running in the system tray;
**Quit Mixey** in the tray menu stops it.

The **effects** button on each strip opens that channel's **noise suppression** switch (useful on Chat for a friend's noisy mic) and its EQ: a live response curve, up to 16
bands (bell, shelves, high/low pass, notch, band pass), the Sonar-style 10-band layout, and
**Import AutoEQ / Equalizer APO** for headphone corrections. The mic also has **Mic processing**:
noise gate and compressor. Everything you change (levels, mutes, balance, voice, EQ, gate,
compressor) applies immediately and is saved with your session; preset files are never
modified. **Save preset** stores the effects on every channel as a preset of your own, which then
appears in the Devices dialog.

**Apps** lists the apps that are playing sound and lets you send each one to a channel (for example Discord to Chat). Windows remembers the choice for that app, exactly as if you had set its output in the volume mixer. An app can only go to a channel that listens to a playback device, such as a virtual cable's Input side.

**Settings** can start Mixey when you sign in (it opens quietly in the tray), start your last
setup automatically when Mixey opens, and set **hotkeys** that work while a game has focus: one
switches the voice changer on and off (back to the last voice you used), one mutes your mic.
Both are unset until you choose them, so they never clash with game bindings.

If a device goes away while Mixey runs (a wireless headset going to sleep, a USB device
unplugged) or is not there yet when Mixey starts, Mixey shows **Reconnecting** and starts again by
itself once the device is back. On Windows, Mixey's audio threads run in the system's "Pro Audio"
scheduling class, so a game loading the CPU does not cause dropouts. Only one Mixey runs at a time: opening it again shows the
window of the one already running.

![Editing the mic's EQ](docs/images/eq.png)

Run it from source (needs [Node.js](https://nodejs.org) 24 and [pnpm](https://pnpm.io) as well
as Rust):

```powershell
cargo install tauri-cli --version "^2"   # once
cd ui
pnpm install
cargo tauri dev                          # run from source
cargo tauri build --bundles nsis         # Windows installer in target/release/bundle/nsis/
```

## Getting started from the command line (Windows)

> There is no installer yet. You need [Rust](https://rustup.rs) to build Mixey (see
> [Building from source](#building-from-source)). Commands below assume you are in the repository
> folder and have run `cargo build --release`; the program is `target\release\mixey.exe`.

### 1. See your devices

```powershell
target\release\mixey.exe devices
```

```
Capture (inputs):
  Microphone (USB Headset)  [default]
  CABLE Output (VB-Audio Virtual Cable)  [VB-Cable]
Playback (outputs):
  Headphones (USB Headset)  [default]
  CABLE Input (VB-Audio Virtual Cable)  [VB-Cable]
```

### 2. Clean up your mic for Discord

Install VB-Cable, then run your mic through Mixey's mic chain into the cable:

```powershell
target\release\mixey.exe route --channel mic --from "Microphone (USB" --to "CABLE Input" --preset presets\clean-mic.toml
```

In Discord, set **Input Device** to **CABLE Output (VB-Audio Virtual Cable)**. Your friends now
hear your mic after noise suppression, gate, EQ and compression.

### 3. Or EQ your game audio

Send the game to the cable (Windows *Volume mixer* → the game → *Output device* → *CABLE Input*),
then:

```powershell
target\release\mixey.exe route --channel game --from "CABLE Input" --to "Headphones" --preset presets\footsteps.toml
```

`--from "CABLE Input"` names the cable's *playback* side: Mixey records what the game plays to
it (WASAPI loopback). Any playback device works as an input this way, so one cable per channel
is enough. Press **Ctrl+C** to stop.

### 4. Run everything at once with a session file

A session file says which device feeds each channel and which device plays each mix. Copy
[`sessions/example.toml`](sessions/example.toml) to `sessions/my-session.toml` (git ignores
it, since it names your devices), edit the device names, and run:

```powershell
target\release\mixey.exe run --config sessions\my-session.toml
```

```toml
preset = "../presets/clean-mic.toml"
balance = 0.0                 # game/chat balance in the personal mix

[inputs]                      # channel = device
game = "CABLE Input"          # playback device: recorded by loopback
chat = "CABLE-A Input"
mic = "default"

[outputs]                     # mix = device
personal = "Headphones"       # what you hear
mic = "CABLE-B Input"         # your processed mic; Discord's input is "CABLE-B Output"

[volume]
game = 0.8
```

While it runs, type commands and press Enter:

| Command | Effect |
|---|---|
| `vol game 0.5` | Channel volume (1 = unchanged, up to 4) |
| `mute chat` / `unmute chat` | Mute a channel |
| `mute-mix stream` / `unmute-mix stream` | Mute a whole mix |
| `balance -0.5` | Game/chat balance: -1 only game, 0 both full, 1 only chat |
| `send personal mic 0.3` | How much of a channel goes into a mix (here: hear yourself) |
| `voice deep` / `voice off` | Change your voice (see [Voice changer](#voice-changer)) |
| `status` | Show every setting |
| `quit` | Stop |

Once a second Mixey prints each channel's level, the clock correction it applies to each
device (see [Latency and CPU](#latency-and-cpu)) and a running count of underruns.

## Command-line reference

### `mixey devices`

Lists capture and playback devices, marks the defaults and any recognised virtual cables
(VB-Cable, Voicemeeter, Virtual Audio Cable).

### `mixey run`

Runs a session file: all its channels, mixes and devices at once, with live commands (see
[step 4](#4-run-everything-at-once-with-a-session-file)).

| Option | Meaning |
|---|---|
| `--config <file.toml>` | The session file. Paths inside it are relative to the file. |
| `--muted` | Start with every mix muted. Meters still show the inputs, so this is a silent way to test a setup. |
| `--seconds <n>` | Stop after *n* seconds instead of waiting for Ctrl+C or `quit`. |

Mixey refuses a session that would feed back into itself (a playback device used both as a
loopback input and as an output), and one that sends two mixes to the same device.

### `mixey route`

Routes one device through one Mixey channel to one playback device: a one-channel session.

| Option | Meaning |
|---|---|
| `--channel <game\|chat\|media\|aux\|mic>` | Channel the input feeds (default `game`). The mic channel plays its *mic mix*; others play the *personal mix*. |
| `--from <device>` | Input: `default`, a device id, or any part of its name (case-insensitive). Capture devices are matched first; a playback device is recorded by loopback. `loopback:<name>` forces a playback device. |
| `--to <device>` | Playback device, matched the same way. |
| `--preset <file.toml>` | Mixey preset; its section for this channel sets the effects. |
| `--eq <file.txt>` | Equalizer APO / AutoEQ file; replaces the preset's EQ for this channel. |
| `--denoise` | Turn on RNNoise for this channel even if the preset does not. |
| `--volume <0.0-4.0>` | Channel volume; 1.0 is unchanged, 4.0 is +12 dB. |
| `--muted` | Start with the output muted (the meter still shows the input). |
| `--seconds <n>` | Stop after *n* seconds instead of waiting for Ctrl+C. |

### `mixey apps` and `mixey route-app`

`mixey apps` lists the apps playing sound and the device each is pinned to. `mixey route-app
discord --to "CABLE-A Input"` sends an app to a playback device; `--to default` puts it back.
Windows only; it uses the same mechanism as the volume mixer's per-app output setting.

### `mixey check <file>`

Validates a preset (`.toml`) or an Equalizer APO / AutoEQ file (anything else) without touching
audio, and prints the effect chain, every EQ band and the combined EQ response at the octave
centres. Use it to see exactly what an imported file will do.

## Presets

A preset is a small [TOML](https://toml.io) file with one section per channel (`game`, `chat`,
`media`, `aux`, `mic`). Every section and every setting is optional; anything left out uses its
default. Two examples ship in [`presets/`](presets/):

- [`clean-mic.toml`](presets/clean-mic.toml): noise suppression, gate, EQ and compression for
  voice chat.
- [`footsteps.toml`](presets/footsteps.toml): a competitive-shooter game EQ, plus denoise on chat.

```toml
name = "Clean mic"

[channels.mic]
denoise = "rnnoise"          # "off", "rnnoise" (light) or "deepfilternet" (strong)
# denoise_strength_db = 30    # deepfilternet only: how far noise is pushed down (100 = no limit)
limiter_ceiling_db = -1.0    # final peak limiter (optional)

[channels.mic.gate]
threshold_db = -45.0         # opens above this level
hysteresis_db = 6.0          # closes 6 dB below it, so it does not chatter
hold_ms = 120.0
release_ms = 150.0
range_db = -40.0             # how far it turns the room down when closed

[channels.mic.eq]
preamp_db = 0.0
bands = [
  { kind = "high_pass", freq_hz = 90.0 },
  { kind = "peaking",   freq_hz = 3500.0, q = 1.0, gain_db = 2.5 },
]

[channels.mic.compressor]
threshold_db = -22.0
ratio = 3.0
knee_db = 6.0
attack_ms = 5.0
release_ms = 100.0
makeup_db = 4.0
```

**Effect order** is always: denoise → gate → voice → EQ → compressor → limiter. (See
[Voice changer](#voice-changer) for the `voice` section.)

**EQ band kinds:** `peaking`, `low_shelf`, `high_shelf`, `low_pass`, `high_pass`, `notch`,
`band_pass`. Each band has `freq_hz`, `q` (default 0.707) and `gain_db` (used by peaking and
shelves), and can be switched off with `enabled = false`.

## Headphone surround

Turn on **Headphone surround** in a channel's effects (Game is the usual one). Each channel of
the source becomes a virtual speaker around you: front left and right, centre, sides and backs,
in any headset.

**For real 7.1 from a game** the cable it plays to must carry 7.1:

1. Windows Sound settings, **More sound settings**, **Playback** tab.
2. Select the cable (for example **CABLE Input**), **Configure**, choose **7.1 Surround**, finish.
3. In the game, pick 7.1 (or "home theater") output.

Mixey then opens the cable in 7.1 instead of letting Windows fold it to stereo; the effects dialog
says "Receiving 7.1 sound". With a stereo source, you hear its left and right as two speakers in
front of you.

How it works: a parametric head model after Brown and Duda's structural model (a spherical head
for timing and level between the ears, head shadow, and pinna reflections that differ front to
back, with the constants commonly reproduced from their paper), a gentle
treble cut behind you, and a few early room reflections (the **Room** slider). It uses no
measured data, adds no delay, and costs about 1.3% of one core for full 7.1. Levels are
normalised for the layout, so switching it on or off keeps the loudness about the same. A
parametric head is a compromise: front/back placement is weaker than with measured responses,
which may come later as an option. On Linux, Mixey
asks PipeWire for the device's own layout when the channel's device is a sink whose
`audio.position` lists more than two channels (pick it by name, not `default`); Mixey's own
virtual sinks stay stereo. The Linux path is written but not yet tested on a real desktop.

In a session file:

```toml
[channels.game]
spatial = { enabled = true, room = 0.35 }
```

## Voice changer

Mixey can change your voice live, on the mic channel, before Discord or your stream hears it.

| Style | Sounds like |
|---|---|
| `deep` | A lower voice that still sounds natural (pitch down, formants kept in place) |
| `higher` | A higher voice that still sounds natural |
| `chipmunk` | Sped-up cartoon voice (formants move with the pitch) |
| `monster` | Very low and gritty |
| `robot` | Metallic, ring-modulated |
| `radio` | Walkie-talkie: telephone band and a little distortion |
| `cave` | Echo |

The pitch shifter keeps the *formants* (the resonances that make a voice sound like a particular
person, rather than its pitch) where they were, so `deep` sounds like a deeper voice rather
than a slowed-down recording. It is built on
[Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch).

**In the app:** pick a style on the Voice card, or **Adjust** to build your own (pitch, voice size,
robot, radio, grit, echo) while you talk.

**Live:** in `mixey run` or `mixey route --channel mic`, type `voice deep`, `voice robot`,
`voice pitch -3`, `voice formant 2` or `voice off`. The mic channel always has a voice changer
ready, switched off until you use it.

**In a preset:** add a `voice` section to the mic channel. Pick a style and override any
setting:

```toml
[channels.mic.voice]
style = "deep"
pitch_semitones = -4.0       # -24 .. 24 (12 = one octave)
formant_semitones = -2.0     # -12 .. 12: negative sounds bigger, positive smaller
preserve_formants = true     # false gives the chipmunk sound
ring_hz = 0.0                # robot: ring-modulation frequency (0 = off), with ring_mix 0 .. 1
radio = false                # telephone-band filter
drive = 0.0                  # saturation 0 .. 1
echo_ms = 0.0                # echo delay (0 = off), with echo_feedback 0 .. 0.9 and echo_mix 0 .. 1
```

[`presets/deep-voice.toml`](presets/deep-voice.toml) is the clean-mic chain plus a deep voice.
The voice changer runs after noise suppression and the gate, so the gate still reacts to your
real voice.

**Cost:** pitch shifting adds about 43 ms of delay and used under 1% of one CPU core in our
measurement. Robot, radio and echo add no delay and almost no CPU.

## Importing headphone EQ from AutoEQ

[AutoEQ](https://github.com/jaakkopasanen/AutoEq) publishes correction EQ for thousands of
headphones. Download the `ParametricEQ.txt` for your model and use it directly:

```powershell
target\release\mixey.exe check "Sennheiser HD 650 ParametricEQ.txt"
target\release\mixey.exe route --channel game --from "CABLE Output" --to "Headphones" --eq "Sennheiser HD 650 ParametricEQ.txt"
```

Any Equalizer APO configuration works too. Mixey imports `Preamp:` and `Filter:` lines (types
PK, LS/LSC, HS/HSC, LP/LPQ, HP/HPQ, NO, BP, with `Q` or `BW Oct`). Anything it cannot reproduce
exactly (per-channel sections, `GraphicEQ:`, includes, all-pass filters) is skipped and listed, so
you always know when the result differs.

## Linux

> **Early:** the Linux host is written and builds in CI, but has not yet been tried on a real
> Linux desktop. Reports welcome.

On Linux Mixey needs no driver and no virtual cable. While it runs, PipeWire shows Mixey's own
devices:

| Device | What it is |
|---|---|
| Mixey Game, Mixey Chat, Mixey Media, Mixey Aux | Virtual speakers. Send an app to one in your sound settings (or `pavucontrol`) and it lands on that channel. |
| Mixey Mic | A virtual microphone carrying your processed mic. Pick it as the input in Discord or OBS. |

A session on Linux therefore looks like this:

```toml
[inputs]
game = "Mixey Game"
chat = "Mixey Chat"
mic = "default"          # your real microphone

[outputs]
personal = "default"     # your headset
mic = "Mixey Mic"
```

Requirements: PipeWire 0.3.49 or newer (Ubuntu 24.04, Debian 12, Fedora and newer). Building needs the PipeWire
development headers and clang, for example `sudo apt install libpipewire-0.3-dev libspa-0.2-dev
clang`, plus the desktop app's WebKitGTK packages (see the CI workflow).

## Latency and CPU

- The engine works in 10 ms blocks at 48 kHz.
- Every device runs on its own clock, and two "48 kHz" devices really differ by tens to hundreds
  of parts per million. Mixey keeps a 20 ms buffer per input and per extra output, and resamples
  each by a tiny, continuously adjusted ratio (a 64-tap windowed-sinc filter) so the buffers never
  run dry or overflow. The correction is far too small to hear as a pitch change, and the filter
  is flat across the audible range.
- Input to the headset takes roughly 50 ms (buffer, engine block, device buffer); `mixey run`
  prints the estimate for each path. Extra outputs such as the virtual mic add about 40 ms.
- **Low latency** (Settings, or `latency = "low"` in a session file) keeps only one and a half
  device periods queued for playback (15 ms instead of 20 ms on most devices) and a 15 ms drift
  buffer on hardware inputs: measured about 41 ms from a USB headset mic to the headset instead of
  51 ms. Virtual cables keep 20 ms drift buffers, because they deliver audio on an irregular
  software clock and underran at 15 ms. Windows shared mode works in 10 ms periods on most
  devices, which sets the floor. If you hear crackles, switch back.
- RNNoise adds a constant 10 ms on any channel that uses it. The gate, EQ, compressor and limiter
  add no delay.
- Noise suppression, per channel, measured on one core of a desktop CPU: RNNoise (**Light**)
  about 0.5%; DeepFilterNet (**Strong**) about 0.7% on typical audio and 1.6% with every stage
  running. RNNoise adds 10 ms of delay, DeepFilterNet 40 ms.
- RNNoise is excellent on fans, hum and steady background noise but barely touches broadband hiss;
  DeepFilterNet removes that too, along with keyboard clicks and background voices.

## Roadmap

1. **Effects and presets:** done (EQ, gate, compressor, limiter, presets, AutoEQ import).
2. **Noise suppression:** done (RNNoise and DeepFilterNet, on any channel, switchable live).
3. **Everyday Windows use:** done: several channels and outputs at once, loopback inputs,
   clock-drift correction, session files, live commands, per-app routing, a low-latency mode.
4. **Desktop app:** done (Tauri, Material design: strips, meters, mix slider, voice picker, EQ
   editor, noise suppression, gate and compressor, device setup, per-app routing, tray,
   everything remembered, your own presets, start at sign-in, Windows installer build). Next:
   signed installers and automatic updates.
5. **Voice changer:** done (pitch and formant shift, robot, radio, echo; switch live in the app,
   from the command line, or with a global hotkey).
6. **Streamer mode:** done (Personal / Stream mix switch; the stream mix plays to its own device
   for OBS).
7. **Linux** through PipeWire: written, with Mixey's own virtual devices; needs testing on a real
   desktop.
8. **Mixey's own Windows driver** (separate track).
9. **Headphone surround:** done on Windows (7.1, 5.1 or stereo sources, parametric head model,
   room); Linux 7.1 input written, untested. Next: measured head responses as an option.
## FAQ

**Do I need SteelSeries hardware or software?** No. Mixey works with any audio device and does
not use or need any SteelSeries software.

**Can I run it next to Sonar?** Yes, but don't stack two mixers on the same audio: if a channel
goes through both, effects and volume changes apply twice. Pick one for each app.

**Is VB-Cable required?** On Windows, some virtual device is needed until Mixey has its own
driver. VB-Cable is the easiest free option; Virtual Audio Cable and Voicemeeter work too.

**Why GPL?** So that Mixey and any improvements to it stay open.

**Does it phone home?** No. Mixey makes no network connections.

## Building from source

Requirements: [Rust](https://rustup.rs) 1.88 or newer, and a C++14 compiler for the voice
changer: on Windows the MSVC build tools that `rustup` offers to install, on Linux `g++` or
`clang++`.

```sh
git clone https://github.com/Mica-Technologies/Mixey.git
cd Mixey
cargo build --release          # builds target/release/mixey(.exe)
cargo test --workspace         # runs the test suite
```

### Releases

Pushing a version tag (`v0.1.0`) runs the Release workflow, which builds the Windows installers
(.exe and .msi) and Linux packages (.deb and .AppImage) and attaches them to a **draft** GitHub
release. Nothing is published until the draft is reviewed and published by hand.

### Repository layout

| Path | Purpose |
|---|---|
| `crates/mixey-core` | The engine: channels, routing matrix, balance, lock-free controls, meters |
| `crates/mixey-dsp` | Parametric EQ (RBJ biquads), noise gate, compressor, limiter |
| `crates/mixey-denoise` | Noise suppression (RNNoise via the pure-Rust `nnnoiseless`, and DeepFilterNet) |
| `crates/mixey-presets` | Preset files (TOML) and Equalizer APO / AutoEQ import |
| `crates/mixey-voice` | Voice changer; vendors Signalsmith Stretch (MIT) behind a small C++ shim |
| `crates/mixey-spatial` | Headphone surround: virtual speakers through a parametric head model |
| `crates/mixey-host` | Operating-system boundary: device and stream traits, cable detection, block pump |
| `crates/mixey-host-win` | Windows audio (WASAPI shared mode, event-driven) |
| `crates/mixey-host-pw` | Linux audio through PipeWire (written; untested on a real desktop) |
| `crates/mixey-session` | Sessions as a library: device wiring, effect chains, a controllable running engine |
| `crates/mixey-daemon` | The `mixey` command-line program |
| `ui/` | The desktop app: React + MUI front end (`src/`) and the Tauri shell that runs the engine (`src-tauri/`) |
| `tools/windows/` | Scripts for screenshotting and clicking through the app in tests |
| `presets/` | Example presets |
| `sessions/` | Example session file (your own sessions here are ignored by git) |

## Contributing

Bug reports, ideas and pull requests are welcome. Please open an issue first for anything large,
so we can agree on the approach.

A few rules keep the audio glitch-free:

- **Nothing on the audio thread may allocate, lock, block, log or do I/O.** That covers
  `Engine::process`, every `Processor::process`, and the host callbacks. `mixey-core` has a test
  that fails if `Engine::process` allocates.
- **Controls go through atomics.** The UI side changes settings through a control handle; the
  audio side reads them once per block.
- **Only `mixey-host-*` crates talk to the operating system.**
- Run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` before sending a pull request. CI runs all three on Windows and Linux.

## License

Mixey is free software under the [GNU General Public License v3.0 or later](LICENSE).

Noise suppression uses [nnnoiseless](https://github.com/jneem/nnnoiseless) (RNNoise, BSD-3-Clause)
and [dfn3_rs](https://github.com/TanixLu/dfn3_rs), an implementation of
[DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) whose code and model weights are MIT OR
Apache-2.0.

It includes [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch) and
[Signalsmith Linear](https://github.com/Signalsmith-Audio/linear), both MIT licensed, in
[`crates/mixey-voice/vendor`](crates/mixey-voice/vendor) with their licence files.

Mixey is an independent project, not affiliated with or endorsed by SteelSeries, VB-Audio or
anyone else named here. Product names are trademarks of their owners and are mentioned only to
describe compatibility.
