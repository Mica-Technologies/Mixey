// A stand-in backend for previewing the UI in a plain browser (`pnpm dev` without Tauri).
// It never touches audio; it fakes devices, a session and moving meters.
import type { Device, SessionConfig, SessionSummary, Status, VoiceSettings } from "./api";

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
// `?demo` in the URL starts the preview already running (for screenshots).
if (new URLSearchParams(window.location.search).has("demo")) {
  queueMicrotask(() => (summary = makeSummary(config)));
}
const state = {
  volume: [1, 1, 1, 1, 1],
  muted: [false, false, false, false, false],
  mixMuted: [false, false, false],
  sends: [
    [1, 1, 1, 1, 0],
    [1, 1, 1, 1, 1],
    [0, 0, 0, 0, 1],
  ],
  balance: 0,
  voice: neutralVoice(),
};

function makeSummary(c: SessionConfig): SessionSummary {
  return {
    inputs: Object.entries(c.inputs).map(([channel, id]) => ({
      channel: channel as SessionSummary["inputs"][number]["channel"],
      device: name(id),
      loopback: devices.find((d) => d.id === id)?.direction === "render",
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
    })),
    mixes: (["personal", "stream", "mic"] as const).map((n, m) => ({
      name: n,
      device: null,
      volume: 1,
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
      case "voice_styles":
        return Object.entries(styles).map(([name, s]) => ({ name, settings: { ...neutralVoice(), enabled: true, ...s } }));
      default:
        throw new Error(`mock: unknown command ${cmd}`);
    }
  })();
  return result as T;
}
