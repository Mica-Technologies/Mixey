// A stand-in backend for previewing the UI in a plain browser (`pnpm dev` without Tauri).
// It never touches audio; it fakes devices, a session and moving meters.
import type {
  CompressorSettings,
  Device,
  GateSettings,
  SessionConfig,
  SessionSummary,
  SpatialSettings,
  Status,
  VoiceSettings,
} from "./api";
import { type EqSettings } from "./eq";

const devices: Device[] = [
  { id: "mic", name: "Microphone (USB Headset)", direction: "capture", is_default: true, cable: null },
  { id: "cable-out", name: "CABLE Output (VB-Audio Virtual Cable)", direction: "capture", is_default: false, cable: "VB-Cable" },
  { id: "phones", name: "Headphones (USB Headset)", direction: "render", is_default: true, cable: null },
  { id: "cable-in", name: "CABLE Input (VB-Audio Virtual Cable)", direction: "render", is_default: false, cable: "VB-Cable" },
  { id: "cable-a-in", name: "CABLE-A Input (VB-Audio Cable A)", direction: "render", is_default: false, cable: "VB-Cable" },
  { id: "cable-b-in", name: "CABLE-B Input (VB-Audio Cable B)", direction: "render", is_default: false, cable: "VB-Cable" },
];

const neutralVoice = (): VoiceSettings => ({
  enabled: false,
  pitch_semitones: 0,
  formant_semitones: 0,
  preserve_formants: true,
  ring_hz: 0,
  ring_mix: 0,
  radio: false,
  drive: 0,
  echo_ms: 0,
  echo_feedback: 0,
  echo_mix: 0,
});

const CH = ["game", "chat", "media", "aux", "mic"] as const;
const name = (id: string) => devices.find((d) => d.id === id)?.name ?? id;

let config: SessionConfig = {
  preset: "presets/clean-mic.toml",
  inputs: { game: "cable-in", chat: "cable-a-in", mic: "mic" },
  outputs: { personal: "phones", stream: "cable-b-in", mic: "cable-out" },
  volume: {},
  eq: {},
  denoise: [],
  balance: null,
  muted: false,
};
let summary: SessionSummary | null = null;
let mockLowLatency = false;
let mockSettings = {
  start_at_login: false,
  resume_on_launch: true,
  shortcut_voice: "Ctrl+Shift+KeyV" as string | null,
  shortcut_mute_mic: null as string | null,
};
const mockApps: { id: string; name: string; channel: "game" | "chat" | null; elsewhere: boolean }[] = [
  { id: "101,102", name: "Discord", channel: "chat", elsewhere: false },
  { id: "201", name: "Game", channel: "game", elsewhere: false },
  { id: "301", name: "Music player", channel: null, elsewhere: false },
];
// `?demo` in the URL starts the preview already running (for screenshots).
if (new URLSearchParams(window.location.search).has("demo")) {
  queueMicrotask(() => (summary = makeSummary(config)));
}
const state = {
  volume: [1, 1, 1, 1, 1],
  muted: [false, false, false, false, false],
  mixMuted: [false, false, false],
  mixVolume: [1, 1, 1],
  sends: [
    [1, 1, 1, 1, 0],
    [1, 1, 1, 1, 1],
    [0, 0, 0, 0, 1],
  ],
  balance: 0,
  voice: neutralVoice(),
  eq: CH.map((): EqSettings => ({ preamp_db: 0, bands: [] })),
  denoise: ["off", "off", "off", "off", "rnnoise"] as string[],
  denoiseStrength: [100, 100, 100, 100, 100],
  spatial: [
    { enabled: true, room: 0.35 },
    { enabled: false, room: 0.35 },
    { enabled: false, room: 0.35 },
    { enabled: false, room: 0.35 },
  ] as SpatialSettings[],
  gate: {
    enabled: true,
    threshold_db: -45,
    hysteresis_db: 6,
    attack_ms: 1,
    hold_ms: 120,
    release_ms: 150,
    range_db: -40,
  } as GateSettings,
  compressor: {
    enabled: true,
    threshold_db: -22,
    ratio: 3,
    knee_db: 6,
    attack_ms: 5,
    release_ms: 100,
    makeup_db: 4,
  } as CompressorSettings,
};
// The mic starts with the clean-mic preset's EQ.
state.eq[4] = {
  preamp_db: 0,
  bands: [
    { enabled: true, kind: "high_pass", freq_hz: 90, q: 0.71, gain_db: 0 },
    { enabled: true, kind: "peaking", freq_hz: 250, q: 1, gain_db: -2 },
    { enabled: true, kind: "peaking", freq_hz: 3500, q: 1, gain_db: 2.5 },
  ],
};

function liveEffects(i: number): string[] {
  const out: string[] = [];
  if (i < 4 && state.spatial[i].enabled) out.push("surround");
  if (state.denoise[i] === "rnnoise") out.push("RNNoise");
  if (state.denoise[i] === "deepfilternet") out.push("DeepFilterNet");
  if (i === 4 && state.gate.enabled) out.push("gate");
  if (i === 4 && state.voice.enabled) out.push("voice");
  if (state.eq[i].bands.length || state.eq[i].preamp_db) out.push("EQ");
  if (i === 4 && state.compressor.enabled) out.push("compressor");
  if (i === 4) out.push("limiter");
  return out;
}

function makeSummary(c: SessionConfig): SessionSummary {
  return {
    inputs: Object.entries(c.inputs).map(([channel, id]) => ({
      channel: channel as SessionSummary["inputs"][number]["channel"],
      device: name(id),
      device_id: id,
      loopback: devices.find((d) => d.id === id)?.direction === "render",
      source_channels: channel === "game" ? 8 : 2,
      native_layout: channel === "game",
      effects: channel === "mic" ? ["RNNoise", "gate", "voice (off)", "EQ", "compressor", "limiter"] : [],
      latency_ms: channel === "mic" ? 61 : 51,
    })),
    outputs: Object.entries(c.outputs).map(([mix, id], i) => ({
      mix: mix as SessionSummary["outputs"][number]["mix"],
      device: name(id),
      master: i === 0,
      extra_latency_ms: i === 0 ? 0 : 41,
    })),
    warnings: [],
  };
}

function status(): Status {
  const t = performance.now() / 1000;
  const wave = (i: number) => Math.max(0, 0.35 + 0.3 * Math.sin(t * (1.3 + i) + i) + 0.1 * Math.random());
  return {
    channels: CH.map((n, i) => ({
      name: n,
      device: summary?.inputs.find((x) => x.channel === n)?.device ?? null,
      volume: state.volume[i],
      muted: state.muted[i],
      peak: summary?.inputs.some((x) => x.channel === n) ? wave(i) * state.volume[i] : 0,
      correction_ppm: 12,
      effects: summary?.inputs.some((x) => x.channel === n) ? liveEffects(i) : [],
    })),
    mixes: (["personal", "stream", "mic"] as const).map((n, m) => ({
      name: n,
      device: summary?.outputs.find((o) => o.mix === n)?.device ?? null,
      volume: state.mixVolume[m],
      muted: state.mixMuted[m],
      sends: state.sends[m],
      peak: 0.4,
    })),
    balance: state.balance,
    voice: state.voice,
    underruns: 0,
    overflow: 0,
    error: null,
  };
}

const styles: Record<string, Partial<VoiceSettings>> = {
  deep: { pitch_semitones: -5, formant_semitones: -2 },
  higher: { pitch_semitones: 4, formant_semitones: 2 },
  chipmunk: { pitch_semitones: 7, preserve_formants: false },
  monster: { pitch_semitones: -9, formant_semitones: -4, drive: 0.35 },
  robot: { ring_hz: 55, ring_mix: 1 },
  radio: { radio: true, drive: 0.4 },
  cave: { echo_ms: 180, echo_feedback: 0.45, echo_mix: 0.35 },
};

export async function mockInvoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const ch = (x: unknown) => CH.indexOf(x as (typeof CH)[number]);
  const mix = (x: unknown) => ["personal", "stream", "mic"].indexOf(x as string);
  const result = ((): unknown => {
    switch (cmd) {
      case "devices":
        return devices;
      case "presets":
        return [
          { name: "Clean mic", path: "presets/clean-mic.toml" },
          { name: "Deep voice", path: "presets/deep-voice.toml" },
          { name: "Footsteps", path: "presets/footsteps.toml" },
        ];
      case "load_config":
        return config;
      case "start":
        config = args.config as SessionConfig;
        summary = makeSummary(config);
        return summary;
      case "stop":
        summary = null;
        return null;
      case "status":
        return summary ? status() : null;
      case "summary":
        return summary;
      case "set_volume":
        state.volume[ch(args.channel)] = args.volume as number;
        return null;
      case "set_mute":
        state.muted[ch(args.channel)] = args.muted as boolean;
        return null;
      case "set_mix_mute":
        state.mixMuted[mix(args.mix)] = args.muted as boolean;
        return null;
      case "set_mix_volume":
        state.mixVolume[mix(args.mix)] = args.volume as number;
        return null;
      case "set_send":
        state.sends[mix(args.mix)][ch(args.channel)] = args.level as number;
        return null;
      case "set_balance":
        state.balance = args.value as number;
        return null;
      case "set_voice":
        state.voice = args.style
          ? { ...neutralVoice(), enabled: true, ...styles[args.style as string] }
          : neutralVoice();
        return state.voice;
      case "channel_effects": {
        const i = ch(args.channel);
        return {
          channel: args.channel,
          denoise: state.denoise[i],
          denoise_strength_db: state.denoiseStrength[i],
          eq: state.eq[i],
          gate: i === 4 ? state.gate : null,
          compressor: i === 4 ? state.compressor : null,
          limiter: i === 4,
          spatial: i === 4 ? null : state.spatial[i],
          source_channels: i === 0 ? 8 : 2,
        };
      }
      case "set_spatial":
        state.spatial[ch(args.channel)] = args.spatial as SpatialSettings;
        return null;
      case "set_denoise":
        state.denoise[ch(args.channel)] = args.mode as string;
        if (typeof args.strengthDb === "number") state.denoiseStrength[ch(args.channel)] = args.strengthDb;
        return null;
      case "set_eq":
        state.eq[ch(args.channel)] = args.eq as EqSettings;
        return null;
      case "set_gate":
        state.gate = args.gate as GateSettings;
        return null;
      case "set_compressor":
        state.compressor = args.compressor as CompressorSettings;
        return null;
      case "import_eq_text":
        return { eq: { preamp_db: -3, bands: [{ enabled: true, kind: "low_shelf", freq_hz: 105, q: 0.7, gain_db: 4 }] }, warnings: ["(preview: file contents not parsed)"] };
      case "apps":
        return mockApps;
      case "route_app": {
        const app = mockApps.find((a) => a.id === args.appId);
        if (app) app.channel = (args.channel as typeof app.channel) ?? null;
        return null;
      }
      case "low_latency":
        return mockLowLatency;
      case "set_low_latency":
        mockLowLatency = args.low as boolean;
        return null;
      case "get_settings":
        return mockSettings;
      case "set_settings":
        mockSettings = args.settings as typeof mockSettings;
        return mockSettings;
      case "recovery_status":
        return new URLSearchParams(window.location.search).has("recovering") && !summary
          ? "Headphones (USB Headset) stopped: device was removed. Retrying: no playback device matches"
          : null;
      case "take_startup_error":
        return null;
      case "save_preset":
        return { name: args.name, path: `user/${String(args.name).toLowerCase()}.toml` };
      case "set_voice_settings":
        state.voice = args.settings as VoiceSettings;
        return state.voice;
      case "voice_styles":
        return Object.entries(styles).map(([name, s]) => ({ name, settings: { ...neutralVoice(), enabled: true, ...s } }));
      default:
        throw new Error(`mock: unknown command ${cmd}`);
    }
  })();
  return result as T;
}
