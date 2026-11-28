# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Purpose

Mixey is an open-source, vendor-neutral audio mixer in the spirit of SteelSeries Sonar: virtual
channels (Game, Chat, Media, Aux, Mic), a balance slider between channels, noise suppression,
parametric EQ, gate/compressor, streamer mixes. Rust engine, Windows first (WASAPI), Linux via
PipeWire planned, Tauri UI planned.

## Commands

```sh
# Build
cargo build --workspace
cargo build --release -p mixey-daemon        # target/release/mixey(.exe)

# Run all tests
cargo test --workspace

# Run a single test
cargo test -p mixey-core balance_fades_the_other_channel_only_in_its_mix

# Lint and format (CI runs both on Windows and Linux)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
# (A Linux cross-lint from Windows fails in mixey-voice's C++ build script: there is no Linux
# C++ compiler locally. CI's ubuntu job is the Linux check.)

# Voice changer CPU and latency figures (ignored test)
cargo test --release -p mixey-voice -- --ignored --nocapture

# Run locally
cargo run --release -p mixey-daemon -- devices
cargo run --release -p mixey-daemon -- check presets/clean-mic.toml
cargo run --release -p mixey-daemon -- route --channel mic --from default --to "CABLE Input" --preset presets/clean-mic.toml
cargo run --release -p mixey-daemon -- run --config sessions/my-session.toml --muted --seconds 15
```

## Architecture

- `mixey-core`: `Engine` (audio thread) + `EngineControl` (any thread, atomics). Channels →
  per-channel `Processor` chain → gain matrix (`sends[mix][channel]` × channel gain × mix gain ×
  balance) → output mixes. Interleaved stereo f32, 10 ms blocks at 48 kHz.
- `mixey-dsp`: `ParametricEq`, `Gate`, `Compressor`, `Limiter`, each a `Processor` with a
  cloneable `*Control` handle; the processor re-reads settings each block (EQ redesigns filters
  when a version counter moves).
- `mixey-denoise`: `Rnnoise` (nnnoiseless), constant 480-frame delay through an internal FIFO.
- `mixey-presets`: TOML `Preset` (per-channel `ChannelPreset`) and `parse_apo` for Equalizer
  APO / AutoEQ text.
- `mixey-voice`: `VoiceChanger` (mono, on the mic) = Signalsmith Stretch pitch/formant shift
  (2048/512 block/hop, about 43 ms) + ring mod + telephone band + tanh drive + echo.
  `VoiceStyle` presets, `VoiceSpec` (style plus overrides, as in TOML), `VoiceControl` for
  live changes. The C++ library is vendored under `vendor/` (MIT, see `VENDORED.md`) and reached
  through `shim/stretch_shim.cpp`, compiled by `cc`, with hand-written `extern "C"`
  declarations in `src/stretch.rs`. Do not switch to bindgen: it needs libclang, which this PC
  and some CI images lack. Every shim function is `noexcept` and catches C++ exceptions.
- `mixey-spatial`: `Spatializer` (headphone surround) = Brown-Duda parametric head (ITD, head
  shadow, pinna echoes) per virtual speaker + early reflections. It is a `mixey_host::Downmix`,
  run on the *capture thread* (via `CaptureSink`), so the engine, `DriftReader` and `Pump`
  stay stereo. Off = exact stereo passthrough / ITU fold. With `native_layout` the WASAPI host
  opens the device's own layout (7.1); otherwise Windows folds it. PipeWire asks for the node's
  `audio.position` layout and configures the downmix in `param_changed` (untested live).
- `mixey-host`: `AudioHost`/`Stream` traits, `CableKind::detect`, `DriftReader` and `Pump`.
  - `DriftReader` reads a ring buffer through a 64-tap Kaiser-windowed sinc (1024 phases) at a
    ratio steered by a slow PI loop on the mean buffer fill; it primes before playing and trims
    a start-up backlog. Do not swap in a short polynomial interpolator: its phase-dependent
    treble loss becomes an audible tremolo under drift (there is a test for this).
  - `Pump` runs on the master output's thread: inputs → `DriftReader` → engine; the master mix
    is returned, other mixes are pushed to ring buffers read by `DriftReader`s on their own
    devices' threads.
- `mixey-host-win`: WASAPI event-driven shared mode with `AUTOCONVERTPCM`; each stream owns a
  thread that opens its COM objects. Capturing a render endpoint is loopback; capture timeouts
  are non-fatal because idle loopback endpoints deliver nothing. Render streams prefill their
  buffer with silence before starting; without it the first event pulls several engine blocks
  at once and causes a start-up underrun.
- `mixey-daemon`: the `mixey` CLI (`devices`, `run`, `route`, `check`).
  - `session.rs`: session TOML and `plan()`, which resolves devices and rejects feedback loops
    and shared outputs. Pure, unit-tested against fake device lists.
  - `runner.rs`: opens the streams, builds the engine, prints status, and applies live stdin
    commands (`apply_command`). `route` is just a one-channel session.
  - `chain.rs`: builds effect chains in the fixed order denoise → gate → voice → EQ →
    compressor → limiter. The mic always gets a (switched-off) voice stage, so `voice <style>`
    works live.

## Desktop app (`ui/`)

- Tauri 2 shell in `ui/src-tauri` (crate `mixey-app`, a workspace member) runs the engine
  in-process through `mixey-session`: `AppState { session: Mutex<Option<RunningSession>> }`,
  typed commands (`start`, `status`, `set_volume`, `set_send`, `set_voice`, ...). Commands are
  `#[tauri::command(async)]` so they run on worker threads: the main thread is WebView2's STA
  and must never call `CoInitializeEx(MTA)`.
- Closing the window hides it to the tray; the tray menu's "Quit Mixey" stops audio and exits.
  The last started session is saved to `%APPDATA%\com.micatechnologies.mixey\session.toml`.
- Front end: React 19 + MUI 9 + Vite 8 + TypeScript 7 in `ui/src`. Typed wrappers in `api.ts`;
  outside Tauri, `mock.ts` stands in (open `http://127.0.0.1:1420/?demo` after `pnpm -C ui dev`
  to see a running session). Theme in `theme.ts` follows the Mica design guidelines with
  Mixey's own violet/teal palette.
- Every channel's chain always has an EQ (empty = no-op); the mic always has a gate, voice
  changer and compressor (off until enabled). `ChannelControls` (from `build_chain`) holds the
  live handles; `RunningSession::controls(channel)` exposes them and `Status` reports
  `active_effects()` per channel.
- Every UI edit is applied live and saved into the session file: volumes, sends, mutes,
  balance, and per-channel effect overrides under `[channels.<name>]` (same format as a preset
  section, layered over the preset by `SessionConfig::channel_effects`). Preset files are never
  written.
- The EQ curve is drawn by `ui/src/eq.ts`, a TypeScript copy of the RBJ formulas in
  `mixey-dsp/src/biquad.rs`; keep them in step. `?effects=<channel>&tab=<n>` opens the effects
  dialog at start, for preview screenshots.
- Fader semantics: game/chat/media/aux faders edit the channel's send in the mix being viewed
  (Personal or Stream); the mic fader edits the mic channel's own level.
- `cargo build -p mixey-app` needs `ui/dist` (run `pnpm -C ui build` first); CI does this and
  installs WebKitGTK and appindicator on Linux.
- **Do not launch the app (or any visible window) on the dev PC without asking first**: the
  person often has a game open and the window steals focus. Default to unit tests, `cargo
  clippy`, `pnpm -C ui typecheck`, and headless Edge screenshots of the mock preview.
- `@tauri-apps/api` (npm) and the `tauri` crate must share major.minor (`cargo tauri build`
  refuses otherwise); both are pinned to 2.11.
- With permission, test the real app without sound using `tools/windows/` (UI Automation click + window capture)
  and a session with `muted = true`; see `tools/windows/README.md`. README screenshots must come
  from the mock preview, never the real app (it shows the machine's device names).

## Conventions & gotchas

- **Real-time rules:** nothing reached from `Engine::process`, `Processor::process` or a host
  callback may allocate, lock, block, log or do I/O. `crates/mixey-core/tests/no_alloc.rs`
  enforces this for the engine; keep new processors allocation-free after construction.
- Only `mixey-host-*` crates may call OS APIs.
- `f32` one-pole smoothers stall short of their target; `param::Smoothed` snaps when the step
  vanishes. Reuse it rather than writing new smoothing.
- RNNoise barely touches broadband white noise (it scores it as speech); test denoise with
  brown/fan-like noise.
- **Smoke-testing on a dev PC:** a person may be wearing the headset. Use `--muted` (mixes
  muted, channel meters still live) and short `--seconds`; never change Windows default
  devices. `--volume 0` hides the signal, because channel meters are post-fader. Keep personal
  session files in `sessions/` (gitignored) or outside the repo: they name real devices.
- The live command reader treats stdin EOF as "no more commands", not "quit", so runs from a
  non-interactive shell keep going until `--seconds`.
- Agent working plans live in `docs/agent-plans/` (gitignored, never committed).
