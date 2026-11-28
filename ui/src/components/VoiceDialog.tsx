import { useCallback, useEffect, useRef, useState } from "react";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import Slider from "@mui/material/Slider";
import Stack from "@mui/material/Stack";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";

import { api, errorText, type VoiceSettings } from "../api";

const NEUTRAL: VoiceSettings = {
  enabled: true,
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
};

function Row(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  format: (v: number) => string;
  help?: string;
  onChange: (v: number) => void;
}) {
  return (
    <Box>
      <Stack direction="row" sx={{ justifyContent: "space-between" }}>
        <Typography variant="subtitle2">{props.label}</Typography>
        <Typography variant="body2" sx={{ fontVariantNumeric: "tabular-nums" }}>
          {props.format(props.value)}
        </Typography>
      </Stack>
      <Slider
        size="small"
        min={props.min}
        max={props.max}
        step={props.step}
        marks={props.min < 0 ? [{ value: 0 }] : undefined}
        value={props.value}
        aria-label={props.label}
        getAriaValueText={props.format}
        onChange={(_, v) => props.onChange(v as number)}
      />
      {props.help && (
        <Typography variant="caption" color="text.secondary">
          {props.help}
        </Typography>
      )}
    </Box>
  );
}

const semis = (v: number) => (v === 0 ? "unchanged" : `${v > 0 ? "+" : ""}${v} semitones`);
const percent = (v: number) => (v === 0 ? "off" : `${Math.round(v * 100)}%`);

interface Props {
  open: boolean;
  onClose: () => void;
  /** The voice as running now (null: no mic in the session). */
  current: VoiceSettings | null;
}

/** Build your own voice; every change is heard immediately and saved with the session. */
export default function VoiceDialog({ open, onClose, current }: Props) {
  const [voice, setVoice] = useState<VoiceSettings>(NEUTRAL);
  const [error, setError] = useState<string | null>(null);
  const timer = useRef<number | null>(null);
  const latest = useRef<VoiceSettings>(NEUTRAL);

  useEffect(() => {
    if (!open) return;
    setError(null);
    const start = current && current.enabled ? current : NEUTRAL;
    setVoice(start);
    latest.current = start;
    // Only when the dialog opens: later status polls must not overwrite what is being edited.
  }, [open]);

  const send = useCallback(() => {
    timer.current = null;
    api.setVoiceSettings(latest.current).catch((e) => setError(errorText(e)));
  }, []);

  const change = (patch: Partial<VoiceSettings>) => {
    const next = { ...voice, ...patch, enabled: true };
    setVoice(next);
    latest.current = next;
    if (timer.current === null) timer.current = window.setTimeout(send, 40);
  };

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>Custom voice</DialogTitle>
      <DialogContent dividers>
        <Stack spacing={2.5}>
          <Typography variant="body2" color="text.secondary">
            Changes are live: talk while you adjust. Pitch shifting adds about 40 ms of delay.
          </Typography>
          <Row
            label="Pitch"
            value={voice.pitch_semitones}
            min={-12}
            max={12}
            step={1}
            format={semis}
            help="Lower or higher; 12 semitones is one octave."
            onChange={(v) => change({ pitch_semitones: v })}
          />
          <Row
            label="Formant (voice size)"
            value={voice.formant_semitones}
            min={-6}
            max={6}
            step={0.5}
            format={semis}
            help="Negative sounds bigger, positive smaller, without changing the pitch."
            onChange={(v) => change({ formant_semitones: v })}
          />
          <FormControlLabel
            control={
              <Switch
                checked={voice.preserve_formants}
                onChange={(e) => change({ preserve_formants: e.target.checked })}
              />
            }
            label="Keep it sounding natural (off gives the chipmunk effect)"
          />
          <Row
            label="Robot"
            value={voice.ring_mix}
            min={0}
            max={1}
            step={0.05}
            format={percent}
            onChange={(v) => change({ ring_mix: v, ring_hz: v > 0 ? voice.ring_hz || 55 : 0 })}
          />
          <FormControlLabel
            control={<Switch checked={voice.radio} onChange={(e) => change({ radio: e.target.checked })} />}
            label="Radio (walkie-talkie band)"
          />
          <Row
            label="Grit"
            value={voice.drive}
            min={0}
            max={1}
            step={0.05}
            format={percent}
            onChange={(v) => change({ drive: v })}
          />
          <Row
            label="Echo"
            value={voice.echo_mix}
            min={0}
            max={0.8}
            step={0.05}
            format={percent}
            onChange={(v) =>
              change({
                echo_mix: v,
                echo_ms: v > 0 ? voice.echo_ms || 180 : 0,
                echo_feedback: v > 0 ? voice.echo_feedback || 0.4 : 0,
              })
            }
          />
          {voice.echo_mix > 0 && (
            <Row
              label="Echo delay"
              value={voice.echo_ms}
              min={40}
              max={600}
              step={10}
              format={(v) => `${v} ms`}
              onChange={(v) => change({ echo_ms: v })}
            />
          )}
          {error && <Alert severity="error">{error}</Alert>}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button
          onClick={() => {
            setVoice(NEUTRAL);
            latest.current = NEUTRAL;
            send();
          }}
        >
          Reset
        </Button>
        <Button variant="contained" onClick={onClose}>
          Done
        </Button>
      </DialogActions>
    </Dialog>
  );
}
