// Typed wrappers around the commands in src-tauri/src/main.rs.
import { invoke as tauriInvoke, isTauri } from "@tauri-apps/api/core";
import { mockInvoke } from "./mock";
import type { EqSettings } from "./eq";

// Outside Tauri (a plain browser), use the stand-in backend so the UI can be previewed.
const invoke: typeof mockInvoke = isTauri() ? tauriInvoke : mockInvoke;

export const CHANNELS = ["game", "chat", "media", "aux", "mic"] as const;
export const MIXES = ["personal", "stream", "mic"] as const;
export type ChannelName = (typeof CHANNELS)[number];
export type MixName = (typeof MIXES)[number];

export interface Device {
  id: string;
  name: string;
  direction: "capture" | "render";
  is_default: boolean;
  cable: string | null;
}

export interface PresetInfo {
  name: string;
  path: string;
}

/** Mirrors mixey_session::SessionConfig. */
export interface SessionConfig {
  preset?: string | null;
  inputs: Record<string, string>;
  outputs: Record<string, string>;
  volume: Record<string, number>;
  eq: Record<string, string>;
  denoise: string[];
  balance?: number | null;
  muted: boolean;
}

export interface InputSummary {
  channel: ChannelName;
  device: string;
  device_id: string;
  loopback: boolean;
  /** Channels the device delivers (2, or 6/8 for surround). */
  source_channels: number;
  /** Opened in the device's own layout for surround. */
  native_layout: boolean;
  effects: string[];
  latency_ms: number;
}

export interface OutputSummary {
  mix: MixName;
  device: string;
  master: boolean;
  extra_latency_ms: number;
}

export interface SessionSummary {
  inputs: InputSummary[];
  outputs: OutputSummary[];
  warnings: string[];
}

export interface VoiceSettings {
  enabled: boolean;
  pitch_semitones: number;
  formant_semitones: number;
  preserve_formants: boolean;
  ring_hz: number;
  ring_mix: number;
  radio: boolean;
  drive: number;
  echo_ms: number;
  echo_feedback: number;
  echo_mix: number;
}

export interface VoiceStyleInfo {
  name: string;
  settings: VoiceSettings;
}

/** The style whose settings match `voice` (within rounding), `"custom"` for anything else. */
export function activeVoiceStyle(voice: VoiceSettings | null, styles: VoiceStyleInfo[]): string | null {
  if (!voice || !voice.enabled) return null;
  const same = (a: VoiceSettings, b: VoiceSettings) =>
    (Object.keys(a) as (keyof VoiceSettings)[]).every((k) =>
      typeof a[k] === "number" ? Math.abs((a[k] as number) - (b[k] as number)) < 1e-3 : a[k] === b[k],
    );
  return styles.find((s) => same(s.settings, voice))?.name ?? "custom";
}

export interface ChannelStatus {
  name: ChannelName;
  device: string | null;
  volume: number;
  muted: boolean;
  peak: number;
  correction_ppm: number | null;
  /** Effects that currently change the sound, in chain order. */
  effects: string[];
}

export interface GateSettings {
  enabled: boolean;
  threshold_db: number;
  hysteresis_db: number;
  attack_ms: number;
  hold_ms: number;
  release_ms: number;
  range_db: number;
}

export interface CompressorSettings {
  enabled: boolean;
  threshold_db: number;
  ratio: number;
  knee_db: number;
  attack_ms: number;
  release_ms: number;
  makeup_db: number;
}

/** A channel's editable effects, as running. */
export type DenoiseEngine = "off" | "rnnoise" | "deepfilternet";

export interface ChannelEffects {
  channel: ChannelName;
  denoise: DenoiseEngine;
  /** DeepFilterNet strength in dB (100 = no limit). */
  denoise_strength_db: number;
  eq: EqSettings;
  gate: GateSettings | null;
  compressor: CompressorSettings | null;
  limiter: boolean;
  /** Headphone surround; null on the mic. */
  spatial: SpatialSettings | null;
  /** Channels the device delivers: 2 stereo, 6 or 8 surround (0 before audio starts). */
  source_channels: number;
}

export interface SpatialSettings {
  enabled: boolean;
  /** Early reflections, 0..1. */
  room: number;
}

export interface AppRoute {
  id: string;
  name: string;
  channel: ChannelName | null;
  elsewhere: boolean;
}

export interface AppSettings {
  start_at_login: boolean;
  resume_on_launch: boolean;
  /** Global hotkey that switches the voice changer on and off, e.g. "Ctrl+Shift+KeyV". */
  shortcut_voice: string | null;
  /** Global hotkey that mutes and unmutes the mic. */
  shortcut_mute_mic: string | null;
}

export interface EqImport {
  eq: EqSettings;
  warnings: string[];
}

export interface MixStatus {
  name: MixName;
  device: string | null;
  volume: number;
  muted: boolean;
  sends: number[];
  peak: number;
}

export interface Status {
  channels: ChannelStatus[];
  mixes: MixStatus[];
  balance: number;
  voice: VoiceSettings | null;
  underruns: number;
  overflow: number;
  error: string | null;
}

export const emptyConfig = (): SessionConfig => ({
  preset: null,
  inputs: {},
  outputs: {},
  volume: {},
  eq: {},
  denoise: [],
  balance: null,
  muted: false,
});

export const api = {
  devices: () => invoke<Device[]>("devices"),
  presets: () => invoke<PresetInfo[]>("presets"),
  loadConfig: () => invoke<SessionConfig>("load_config"),
  start: (config: SessionConfig) => invoke<SessionSummary>("start", { config }),
  stop: () => invoke<void>("stop"),
  lowLatency: () => invoke<boolean>("low_latency"),
  setLowLatency: (low: boolean) => invoke<SessionSummary | null>("set_low_latency", { low }),
  status: () => invoke<Status | null>("status"),
  summary: () => invoke<SessionSummary | null>("summary"),
  setVolume: (channel: ChannelName, volume: number) =>
    invoke<void>("set_volume", { channel, volume }),
  setMute: (channel: ChannelName, muted: boolean) => invoke<void>("set_mute", { channel, muted }),
  setMixMute: (mix: MixName, muted: boolean) => invoke<void>("set_mix_mute", { mix, muted }),
  setMixVolume: (mix: MixName, volume: number) => invoke<void>("set_mix_volume", { mix, volume }),
  setSend: (mix: MixName, channel: ChannelName, level: number) =>
    invoke<void>("set_send", { mix, channel, level }),
  setBalance: (value: number) => invoke<void>("set_balance", { value }),
  setVoice: (style: string | null) => invoke<VoiceSettings>("set_voice", { style }),
  setVoiceSettings: (settings: VoiceSettings) =>
    invoke<VoiceSettings>("set_voice_settings", { settings }),
  voiceStyles: () => invoke<VoiceStyleInfo[]>("voice_styles"),
  channelEffects: (channel: ChannelName) => invoke<ChannelEffects>("channel_effects", { channel }),
  setEq: (channel: ChannelName, eq: EqSettings) => invoke<void>("set_eq", { channel, eq }),
  setDenoise: (channel: ChannelName, mode: DenoiseEngine, strengthDb?: number) =>
    invoke<void>("set_denoise", { channel, mode, strengthDb: strengthDb ?? null }),
  setGate: (channel: ChannelName, gate: GateSettings) => invoke<void>("set_gate", { channel, gate }),
  setCompressor: (channel: ChannelName, compressor: CompressorSettings) =>
    invoke<void>("set_compressor", { channel, compressor }),
  /** Returns the new summary when the audio restarted to open the device in 7.1. */
  setSpatial: (channel: ChannelName, spatial: SpatialSettings) =>
    invoke<SessionSummary | null>("set_spatial", { channel, spatial }),
  importEqText: (text: string) => invoke<EqImport>("import_eq_text", { text }),
  savePreset: (name: string) => invoke<PresetInfo>("save_preset", { name }),
  getSettings: () => invoke<AppSettings>("get_settings"),
  setSettings: (settings: AppSettings) => invoke<AppSettings>("set_settings", { settings }),
  takeStartupError: () => invoke<string | null>("take_startup_error"),
  recoveryStatus: () => invoke<string | null>("recovery_status"),
  apps: () => invoke<AppRoute[]>("apps"),
  routeApp: (appId: string, channel: string | null) => invoke<void>("route_app", { appId, channel }),
};

/** Linear gain to dB text. */
export function gainLabel(gain: number): string {
  if (gain <= 0.0001) return "-∞ dB";
  const db = 20 * Math.log10(gain);
  return `${db >= 0 ? "+" : ""}${db.toFixed(1)} dB`;
}

/** Peak (linear) to a 0..1 meter position over -60..0 dBFS. */
export function meterLevel(peak: number): number {
  if (peak <= 0) return 0;
  const db = 20 * Math.log10(peak);
  return Math.min(1, Math.max(0, (db + 60) / 60));
}

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
