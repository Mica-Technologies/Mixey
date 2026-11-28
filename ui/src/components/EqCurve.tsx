import { useMemo } from "react";
import Box from "@mui/material/Box";
import { useTheme } from "@mui/material/styles";
import { formatHz, response, type EqSettings } from "../eq";

const WIDTH = 640;
const HEIGHT = 220;
const DB_RANGE = 18; // the plot shows -18 .. +18 dB

const x = (f: number) => (Math.log(f / 20) / Math.log(1000)) * WIDTH;
const y = (db: number) => HEIGHT / 2 - (Math.max(-DB_RANGE, Math.min(DB_RANGE, db)) / DB_RANGE) * (HEIGHT / 2);

/** The EQ's combined frequency response, with a dot per band (number = band position). */
export default function EqCurve({ eq }: { eq: EqSettings }) {
  const theme = useTheme();
  const points = useMemo(() => response(eq), [eq]);
  const path = points.map(([f, db], i) => `${i ? "L" : "M"}${x(f).toFixed(1)},${y(db).toFixed(1)}`).join(" ");
  const fill = `${path} L${WIDTH},${HEIGHT / 2} L0,${HEIGHT / 2} Z`;
  const grid = theme.vars ? theme.vars.palette.divider : theme.palette.divider;
  const muted = theme.vars ? theme.vars.palette.text.secondary : theme.palette.text.secondary;
  const accent = theme.vars ? theme.vars.palette.primary.main : theme.palette.primary.main;

  const summary = eq.bands.length
    ? `EQ curve with ${eq.bands.filter((b) => b.enabled).length} active bands`
    : "Flat EQ curve";

  return (
    <Box
      component="svg"
      viewBox={`-36 -8 ${WIDTH + 44} ${HEIGHT + 28}`}
      role="img"
      aria-label={summary}
      sx={{ width: "100%", height: "auto", display: "block" }}
    >
      {[-12, -6, 0, 6, 12].map((db) => (
        <g key={db}>
          <line x1={0} x2={WIDTH} y1={y(db)} y2={y(db)} stroke={grid} strokeDasharray={db ? "3 4" : undefined} />
          <text x={-6} y={y(db) + 4} fontSize={11} textAnchor="end" fill={muted}>
            {db > 0 ? `+${db}` : db}
          </text>
        </g>
      ))}
      {[50, 100, 200, 500, 1000, 2000, 5000, 10000].map((f) => (
        <g key={f}>
          <line x1={x(f)} x2={x(f)} y1={0} y2={HEIGHT} stroke={grid} strokeDasharray="3 4" />
          <text x={x(f)} y={HEIGHT + 16} fontSize={11} textAnchor="middle" fill={muted}>
            {formatHz(f).replace(" ", "")}
          </text>
        </g>
      ))}
      <path d={fill} fill={accent} fillOpacity={0.15} />
      <path d={path} fill="none" stroke={accent} strokeWidth={2.5} />
      {eq.bands.map((b, i) =>
        b.enabled ? (
          <g key={i}>
            <circle cx={x(b.freq_hz)} cy={y(pointAt(points, b.freq_hz))} r={9} fill={accent} />
            <text
              x={x(b.freq_hz)}
              y={y(pointAt(points, b.freq_hz)) + 4}
              fontSize={10}
              textAnchor="middle"
              fill={theme.palette.primary.contrastText}
            >
              {i + 1}
            </text>
          </g>
        ) : null,
      )}
    </Box>
  );
}

/** The curve's level nearest to `freq`. */
function pointAt(points: [number, number][], freq: number): number {
  let best = points[0];
  for (const p of points) if (Math.abs(Math.log(p[0] / freq)) < Math.abs(Math.log(best[0] / freq))) best = p;
  return best[1];
}
