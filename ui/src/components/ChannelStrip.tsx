import { useState, type ReactNode } from "react";
import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Slider from "@mui/material/Slider";
import Stack from "@mui/material/Stack";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import VolumeOffRounded from "@mui/icons-material/VolumeOffRounded";
import VolumeUpRounded from "@mui/icons-material/VolumeUpRounded";
import TuneRounded from "@mui/icons-material/TuneRounded";

import Meter from "./Meter";
import { gainLabel } from "../api";

export interface ChannelStripProps {
  title: string;
  icon: ReactNode;
  /** Device feeding the channel; `null` when nothing is wired to it. */
  device: string | null;
  /** Fader value as linear gain (1 = unchanged). */
  value: number;
  /** What the fader controls, for screen readers and the tooltip. */
  faderLabel: string;
  onChange: (value: number) => void;
  muted: boolean;
  onMute: (muted: boolean) => void;
  peak: number;
  effects: string[];
  /** Opens this channel's effects (EQ, gate, compressor). */
  onEffects: () => void;
}

const MAX_GAIN = 2; // +6 dB at the top of the fader

export default function ChannelStrip(props: ChannelStripProps) {
  const { title, icon, device, value, faderLabel, onChange, muted, onMute, peak, effects, onEffects } =
    props;
  // While dragging, show the local value instead of the (slightly delayed) polled one.
  const [dragValue, setDragValue] = useState<number | null>(null);
  const shown = dragValue ?? value;
  const connected = device !== null;

  return (
    <Card
      sx={{
        borderRadius: 4,
        p: 2,
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        gap: 1.5,
        minWidth: 148,
        flex: "1 1 0",
        opacity: connected ? 1 : 0.55,
      }}
    >
      <Stack direction="row" spacing={1} sx={{ alignItems: "center", alignSelf: "stretch" }}>
        <Box sx={{ color: "primary.main", display: "flex" }}>{icon}</Box>
        <Typography variant="subtitle1" sx={{ fontWeight: 700, flexGrow: 1 }}>
          {title}
        </Typography>
      </Stack>
      <Tooltip describeChild title={device ?? "No device; set one up in Devices"}>
        <Typography
          variant="caption"
          color="text.secondary"
          noWrap
          sx={{ alignSelf: "stretch", minHeight: 20 }}
        >
          {device ?? "Not connected"}
        </Typography>
      </Tooltip>

      <Stack direction="row" spacing={2} sx={{ height: 210, py: 1 }}>
        <Slider
          orientation="vertical"
          min={0}
          max={MAX_GAIN}
          step={0.01}
          marks={[{ value: 1 }]}
          value={shown}
          disabled={!connected}
          aria-label={`${title} ${faderLabel}`}
          getAriaValueText={gainLabel}
          valueLabelDisplay="auto"
          valueLabelFormat={gainLabel}
          onChange={(_, v) => {
            const next = v as number;
            setDragValue(next);
            onChange(next);
          }}
          onChangeCommitted={() => setDragValue(null)}
          sx={{ "& .MuiSlider-thumb": { borderRadius: 1, width: 28, height: 14 } }}
        />
        <Meter peak={connected && !muted ? peak : 0} label={`${title} level`} />
      </Stack>

      <Typography variant="body2" sx={{ fontVariantNumeric: "tabular-nums" }}>
        {gainLabel(shown)}
      </Typography>

      <Stack direction="row" spacing={1}>
        <Tooltip title={muted ? `Unmute ${title}` : `Mute ${title}`}>
          <span>
            <IconButton
              aria-label={muted ? `Unmute ${title}` : `Mute ${title}`}
              aria-pressed={muted}
              color={muted ? "error" : "default"}
              disabled={!connected}
              onClick={() => onMute(!muted)}
            >
              {muted ? <VolumeOffRounded /> : <VolumeUpRounded />}
            </IconButton>
          </span>
        </Tooltip>
        <Tooltip title={`${title} effects: EQ${title === "Mic" ? ", gate, compressor" : ""}`}>
          <span>
            <IconButton aria-label={`${title} effects`} disabled={!connected} onClick={onEffects}>
              <TuneRounded />
            </IconButton>
          </span>
        </Tooltip>
      </Stack>
      <Stack
        direction="row"
        useFlexGap
        sx={{ flexWrap: "wrap", gap: 0.5, justifyContent: "center", minHeight: 24 }}
      >
        {effects.map((e) => (
            <Chip key={e} label={e} size="small" variant="outlined" color="primary" />
          ))}
      </Stack>
    </Card>
  );
}
