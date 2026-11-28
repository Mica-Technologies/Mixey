// EQ types and the frequency response, for drawing the curve while sliders move.
// The formulas match mixey-dsp's biquad.rs (RBJ Audio EQ Cookbook); the audio itself is always
// processed by the Rust engine.

export type FilterKind =
  | "peaking"
  | "low_shelf"
  | "high_shelf"
  | "low_pass"
  | "high_pass"
  | "notch"
  | "band_pass";

export interface EqBand {
  enabled: boolean;
  kind: FilterKind;
  freq_hz: number;
  q: number;
  gain_db: number;
}

export interface EqSettings {
  preamp_db: number;
  bands: EqBand[];
}

export const FILTER_LABELS: Record<FilterKind, string> = {
  peaking: "Bell",
  low_shelf: "Low shelf",
  high_shelf: "High shelf",
  low_pass: "Low pass",
  high_pass: "High pass",
  notch: "Notch",
  band_pass: "Band pass",
};

export const usesGain = (kind: FilterKind) =>
  kind === "peaking" || kind === "low_shelf" || kind === "high_shelf";

export const MAX_BANDS = 16;
const SAMPLE_RATE = 48_000;

/** Sonar's ten-band layout, flat. */
export const tenBandFlat = (): EqSettings => ({
  preamp_db: 0,
  bands: [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000].map((f) => ({
    enabled: true,
    kind: "peaking" as const,
    freq_hz: f,
    q: 1.41,
    gain_db: 0,
  })),
});

interface Coeffs {
  b0: number;
  b1: number;
  b2: number;
  a1: number;
  a2: number;
}

function design(band: EqBand): Coeffs {
  const freq = Math.min(Math.max(band.freq_hz, 10), SAMPLE_RATE * 0.49);
  const q = Math.min(Math.max(band.q, 0.05), 50);
  const gain = Math.min(Math.max(band.gain_db, -30), 30);
  const A = Math.pow(10, gain / 40);
  const w0 = (2 * Math.PI * freq) / SAMPLE_RATE;
  const cos = Math.cos(w0);
  const alpha = Math.sin(w0) / (2 * q);
  const s = 2 * Math.sqrt(A) * alpha;
  let b0, b1, b2, a0, a1, a2;
  switch (band.kind) {
    case "peaking":
      [b0, b1, b2, a0, a1, a2] = [1 + alpha * A, -2 * cos, 1 - alpha * A, 1 + alpha / A, -2 * cos, 1 - alpha / A];
      break;
    case "low_shelf":
      [b0, b1, b2, a0, a1, a2] = [
        A * (A + 1 - (A - 1) * cos + s),
        2 * A * (A - 1 - (A + 1) * cos),
        A * (A + 1 - (A - 1) * cos - s),
        A + 1 + (A - 1) * cos + s,
        -2 * (A - 1 + (A + 1) * cos),
        A + 1 + (A - 1) * cos - s,
      ];
      break;
    case "high_shelf":
      [b0, b1, b2, a0, a1, a2] = [
        A * (A + 1 + (A - 1) * cos + s),
        -2 * A * (A - 1 + (A + 1) * cos),
        A * (A + 1 + (A - 1) * cos - s),
        A + 1 - (A - 1) * cos + s,
        2 * (A - 1 - (A + 1) * cos),
        A + 1 - (A - 1) * cos - s,
      ];
      break;
    case "low_pass":
      [b0, b1, b2, a0, a1, a2] = [(1 - cos) / 2, 1 - cos, (1 - cos) / 2, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    case "high_pass":
      [b0, b1, b2, a0, a1, a2] = [(1 + cos) / 2, -(1 + cos), (1 + cos) / 2, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    case "notch":
      [b0, b1, b2, a0, a1, a2] = [1, -2 * cos, 1, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    case "band_pass":
      [b0, b1, b2, a0, a1, a2] = [alpha, 0, -alpha, 1 + alpha, -2 * cos, 1 - alpha];
      break;
  }
  return { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
}

function magnitudeDb(c: Coeffs, freq: number): number {
  const w = (2 * Math.PI * freq) / SAMPLE_RATE;
  const [c1, s1, c2, s2] = [Math.cos(w), -Math.sin(w), Math.cos(2 * w), -Math.sin(2 * w)];
  const nr = c.b0 + c.b1 * c1 + c.b2 * c2;
  const ni = c.b1 * s1 + c.b2 * s2;
  const dr = 1 + c.a1 * c1 + c.a2 * c2;
  const di = c.a1 * s1 + c.a2 * s2;
  return 10 * Math.log10(Math.max((nr * nr + ni * ni) / (dr * dr + di * di), 1e-30));
}

/** Combined response at log-spaced points from 20 Hz to 20 kHz: [frequency, dB][]. */
export function response(eq: EqSettings, points = 200): [number, number][] {
  const active = eq.bands.filter((b) => b.enabled).map(design);
  const lo = Math.log(20);
  const hi = Math.log(20000);
  return Array.from({ length: points }, (_, i) => {
    const f = Math.exp(lo + ((hi - lo) * i) / (points - 1));
    return [f, eq.preamp_db + active.reduce((sum, c) => sum + magnitudeDb(c, f), 0)];
  });
}

export function formatHz(f: number): string {
  return f >= 1000 ? `${(f / 1000).toFixed(f >= 10000 ? 0 : 1)} kHz` : `${Math.round(f)} Hz`;
}
