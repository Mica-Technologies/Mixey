import { useEffect, useState } from "react";
import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import Divider from "@mui/material/Divider";
import FormControl from "@mui/material/FormControl";
import InputLabel from "@mui/material/InputLabel";
import ListSubheader from "@mui/material/ListSubheader";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Stack from "@mui/material/Stack";
import Typography from "@mui/material/Typography";
import PlayArrowRounded from "@mui/icons-material/PlayArrowRounded";

import {
  api,
  CHANNELS,
  errorText,
  MIXES,
  type Device,
  type PresetInfo,
  type SessionConfig,
} from "../api";

const CHANNEL_HELP: Record<string, string> = {
  game: "Point your game at this device in Windows' volume mixer.",
  chat: "Point Discord or Teams' output here.",
  media: "Music and videos.",
  aux: "Anything else.",
  mic: "Your microphone.",
};

const MIX_HELP: Record<string, string> = {
  personal: "What you hear: your headset.",
  stream: "What your stream hears (optional).",
  mic: "Your processed mic. Pick a virtual cable and use its other side as the mic in Discord.",
};

function title(name: string) {
  return name.charAt(0).toUpperCase() + name.slice(1);
}

function deviceLabel(d: Device) {
  const tags = [d.is_default ? "default" : null, d.cable].filter(Boolean).join(", ");
  return tags ? `${d.name} (${tags})` : d.name;
}

interface Props {
  open: boolean;
  initial: SessionConfig;
  onClose: () => void;
  onStarted: (config: SessionConfig) => void;
}

export default function SetupDialog({ open, initial, onClose, onStarted }: Props) {
  const [devices, setDevices] = useState<Device[]>([]);
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [config, setConfig] = useState<SessionConfig>(initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setConfig(initial);
    setError(null);
    api.devices().then(setDevices).catch((e) => setError(errorText(e)));
    api.presets().then(setPresets).catch(() => setPresets([]));
  }, [open, initial]);

  const capture = devices.filter((d) => d.direction === "capture");
  const render = devices.filter((d) => d.direction === "render");

  const setInput = (channel: string, id: string) =>
    setConfig((c) => {
      const inputs = { ...c.inputs };
      if (id) inputs[channel] = id;
      else delete inputs[channel];
      return { ...c, inputs };
    });
  const setOutput = (mix: string, id: string) =>
    setConfig((c) => {
      const outputs = { ...c.outputs };
      if (id) outputs[mix] = id;
      else delete outputs[mix];
      return { ...c, outputs };
    });

  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.start(config);
      onStarted(config);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const canStart = Object.keys(config.inputs).length > 0 && Object.keys(config.outputs).length > 0;

  return (
    <Dialog open={open} onClose={onClose} maxWidth="md" fullWidth>
      <DialogTitle>Devices</DialogTitle>
      <DialogContent dividers>
        <Stack spacing={3}>
          <Typography variant="body2" color="text.secondary">
            Each channel listens to one device. A playback device (such as a virtual cable's
            "Input" side) is recorded by loopback: Mixey hears whatever apps play to it.
          </Typography>

          <Typography variant="overline" color="text.secondary">
            Channels
          </Typography>
          {CHANNELS.map((channel) => (
            <FormControl key={channel} fullWidth size="small">
              <InputLabel id={`in-${channel}`}>{title(channel)}</InputLabel>
              <Select
                labelId={`in-${channel}`}
                label={title(channel)}
                value={config.inputs[channel] ?? ""}
                onChange={(e) => setInput(channel, e.target.value)}
              >
                <MenuItem value="">
                  <em>Not used</em>
                </MenuItem>
                <ListSubheader>Recording devices</ListSubheader>
                {capture.map((d) => (
                  <MenuItem key={d.id} value={d.id}>
                    {deviceLabel(d)}
                  </MenuItem>
                ))}
                <ListSubheader>Playback devices (loopback)</ListSubheader>
                {render.map((d) => (
                  <MenuItem key={d.id} value={d.id}>
                    {deviceLabel(d)}
                  </MenuItem>
                ))}
              </Select>
              <Typography variant="caption" color="text.secondary" sx={{ mt: 0.5 }}>
                {CHANNEL_HELP[channel]}
              </Typography>
            </FormControl>
          ))}

          <Divider />
          <Typography variant="overline" color="text.secondary">
            Outputs
          </Typography>
          {MIXES.map((mix) => (
            <FormControl key={mix} fullWidth size="small">
              <InputLabel id={`out-${mix}`}>{`${title(mix)} mix`}</InputLabel>
              <Select
                labelId={`out-${mix}`}
                label={`${title(mix)} mix`}
                value={config.outputs[mix] ?? ""}
                onChange={(e) => setOutput(mix, e.target.value)}
              >
                <MenuItem value="">
                  <em>Not used</em>
                </MenuItem>
                {render.map((d) => (
                  <MenuItem key={d.id} value={d.id}>
                    {deviceLabel(d)}
                  </MenuItem>
                ))}
              </Select>
              <Typography variant="caption" color="text.secondary" sx={{ mt: 0.5 }}>
                {MIX_HELP[mix]}
              </Typography>
            </FormControl>
          ))}

          <Divider />
          <FormControl fullWidth size="small">
            <InputLabel id="preset">Preset</InputLabel>
            <Select
              labelId="preset"
              label="Preset"
              value={config.preset ?? ""}
              onChange={(e) => setConfig((c) => ({ ...c, preset: e.target.value || null }))}
            >
              <MenuItem value="">
                <em>No effects</em>
              </MenuItem>
              {presets.map((p) => (
                <MenuItem key={p.path} value={p.path}>
                  {p.name}
                </MenuItem>
              ))}
            </Select>
            <Typography variant="caption" color="text.secondary" sx={{ mt: 0.5 }}>
              Noise suppression, EQ, gate, compressor and voice for each channel.
            </Typography>
          </FormControl>

          {error && <Alert severity="error">{error}</Alert>}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <Button
          variant="contained"
          startIcon={<PlayArrowRounded />}
          disabled={!canStart || busy}
          onClick={start}
        >
          Start
        </Button>
      </DialogActions>
    </Dialog>
  );
}
