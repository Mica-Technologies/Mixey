import { useState } from "react";
import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import IconButton from "@mui/material/IconButton";
import Slider from "@mui/material/Slider";
import Stack from "@mui/material/Stack";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import HeadphonesRounded from "@mui/icons-material/HeadphonesRounded";
import MicExternalOnRounded from "@mui/icons-material/MicExternalOnRounded";
import PodcastsRounded from "@mui/icons-material/PodcastsRounded";
import VolumeOffRounded from "@mui/icons-material/VolumeOffRounded";
import VolumeUpRounded from "@mui/icons-material/VolumeUpRounded";

import { api, gainLabel, meterLevel, type MixName, type Status } from "../api";

const LABELS: Record<MixName, { title: string; help: string; icon: React.ReactNode }> = {
  personal: { title: "Personal", help: "What you hear", icon: <HeadphonesRounded /> },
  stream: { title: "Stream", help: "What your stream hears", icon: <PodcastsRounded /> },
  mic: { title: "Mic out", help: "What Discord hears", icon: <MicExternalOnRounded /> },
};

/** A horizontal level meter over -60..0 dBFS. */
function HMeter({ peak, label }: { peak: number; label: string }) {
  const level = meterLevel(peak);
  return (
    <Box
      role="meter"
      aria-label={label}
      aria-valuemin={-60}
      aria-valuemax={0}
      aria-valuenow={peak > 0 ? Math.max(-60, Math.round(20 * Math.log10(peak))) : -60}
      sx={{
        position: "relative",
        height: 6,
        borderRadius: 1,
        overflow: "hidden",
        background: "linear-gradient(to right, #2EB872 0%, #2EB872 70%, #F5B700 85%, #E5484D 100%)",
      }}
    >
      <Box
        sx={{
          position: "absolute",
          top: 0,
          bottom: 0,
          right: 0,
          width: `${(1 - level) * 100}%`,
          bgcolor: "background.paper",
          opacity: 0.85,
          transition: "width 100ms linear",
        }}
      />
    </Box>
  );
}

function Fader(props: {
  value: number;
  label: string;
  disabled?: boolean;
  onChange: (v: number) => void;
}) {
  const [drag, setDrag] = useState<number | null>(null);
  const shown = drag ?? props.value;
  return (
    <Stack direction="row" spacing={1.5} sx={{ alignItems: "center", flex: 1, minWidth: 160 }}>
      <Slider
        size="small"
        min={0}
        max={2}
        step={0.01}
        marks={[{ value: 1 }]}
        value={shown}
        disabled={props.disabled}
        aria-label={props.label}
        getAriaValueText={gainLabel}
        onChange={(_, v) => {
          setDrag(v as number);
          props.onChange(v as number);
        }}
        onChangeCommitted={() => setDrag(null)}
      />
      <Typography variant="caption" sx={{ width: 64, textAlign: "right", fontVariantNumeric: "tabular-nums" }}>
        {gainLabel(shown)}
      </Typography>
    </Stack>
  );
}

/** Master level, mute and meter of each output, plus how much of your own mic you hear. */
export default function OutputsCard({
  status,
  report,
}: {
  status: Status | null;
  report: (e: unknown) => void;
}) {
  const wired = status?.mixes.filter((m) => m.device) ?? [];
  if (!status || wired.length === 0) return null;
  const micIndex = 4;
  const personal = status.mixes[0];
  const micWired = !!status.channels[micIndex]?.device;

  return (
    <Card sx={{ borderRadius: 4, px: 3, py: 2 }}>
      <Typography variant="overline" color="text.secondary">
        Outputs
      </Typography>
      <Stack spacing={1.5}>
        {wired.map((mix) => {
          const info = LABELS[mix.name];
          return (
            <Box key={mix.name}>
              <Stack direction="row" spacing={2} sx={{ alignItems: "center", flexWrap: "wrap" }} useFlexGap>
                <Box sx={{ color: "primary.main", display: "flex" }}>{info.icon}</Box>
                <Box sx={{ width: 180, minWidth: 0 }}>
                  <Typography variant="subtitle2">{info.title}</Typography>
                  <Tooltip describeChild title={mix.device ?? ""}>
                    <Typography variant="caption" color="text.secondary" noWrap component="div">
                      {info.help} · {mix.device}
                    </Typography>
                  </Tooltip>
                </Box>
                <Fader
                  value={mix.volume}
                  label={`${info.title} output volume`}
                  onChange={(v) => api.setMixVolume(mix.name, v).catch(report)}
                />
                <Tooltip title={mix.muted ? `Unmute ${info.title}` : `Mute ${info.title}`}>
                  <IconButton
                    aria-label={mix.muted ? `Unmute ${info.title} output` : `Mute ${info.title} output`}
                    aria-pressed={mix.muted}
                    color={mix.muted ? "error" : "default"}
                    onClick={() => api.setMixMute(mix.name, !mix.muted).catch(report)}
                  >
                    {mix.muted ? <VolumeOffRounded /> : <VolumeUpRounded />}
                  </IconButton>
                </Tooltip>
              </Stack>
              <Box sx={{ pl: 5, pr: 7, mt: 0.5 }}>
                <HMeter peak={mix.muted ? 0 : mix.peak} label={`${info.title} output level`} />
              </Box>
            </Box>
          );
        })}
        {micWired && personal?.device && (
          <Stack direction="row" spacing={2} sx={{ alignItems: "center", pl: 5 }}>
            <Box sx={{ width: 180 }}>
              <Typography variant="subtitle2">Hear myself</Typography>
              <Typography variant="caption" color="text.secondary">
                Your mic in your own headset
              </Typography>
            </Box>
            <Fader
              value={personal.sends[micIndex] ?? 0}
              label="Hear myself level"
              onChange={(v) => api.setSend("personal", "mic", v).catch(report)}
            />
            <Box sx={{ width: 40 }} />
          </Stack>
        )}
      </Stack>
    </Card>
  );
}
