import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import IconButton from "@mui/material/IconButton";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Slider from "@mui/material/Slider";
import Stack from "@mui/material/Stack";
import Switch from "@mui/material/Switch";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import AddRounded from "@mui/icons-material/AddRounded";
import DeleteRounded from "@mui/icons-material/DeleteRounded";
import FileOpenRounded from "@mui/icons-material/FileOpenRounded";
import RestartAltRounded from "@mui/icons-material/RestartAltRounded";
import ViewWeekRounded from "@mui/icons-material/ViewWeekRounded";

import EqCurve from "./EqCurve";
import {
  api,
  errorText,
  type ChannelEffects,
  type DenoiseEngine,
  type ChannelName,
  type CompressorSettings,
  type GateSettings,
  type SpatialSettings,
} from "../api";
import {
  FILTER_LABELS,
  MAX_BANDS,
  formatHz,
  tenBandFlat,
  usesGain,
  type EqBand,
  type EqSettings,
  type FilterKind,
} from "../eq";

/** Calls `send` at most every `ms`, always with the latest value. */
function useThrottled<T>(send: (value: T) => void, ms = 40) {
  const latest = useRef<T | null>(null);
  const timer = useRef<number | null>(null);
  useEffect(() => () => {
    if (timer.current !== null) window.clearTimeout(timer.current);
  }, []);
  return useCallback(
    (value: T) => {
      latest.current = value;
      if (timer.current !== null) return;
      timer.current = window.setTimeout(() => {
        timer.current = null;
        if (latest.current !== null) send(latest.current);
      }, ms);
    },
    [send, ms],
  );
}

// Frequency sliders run on a log scale: 0..1000 maps to 20 Hz..20 kHz.
const toFreq = (v: number) => 20 * Math.pow(1000, v / 1000);
const fromFreq = (f: number) => (Math.log(f / 20) / Math.log(1000)) * 1000;

function Labeled({
  label,
  value,
  children,
}: {
  label: string;
  value: string;
  children: ReactNode;
}) {
  return (
    <Box sx={{ flex: 1, minWidth: 120 }}>
      <Stack direction="row" sx={{ justifyContent: "space-between" }}>
        <Typography variant="caption" color="text.secondary">
          {label}
        </Typography>
        <Typography variant="caption" sx={{ fontVariantNumeric: "tabular-nums" }}>
          {value}
        </Typography>
      </Stack>
      {children}
    </Box>
  );
}

function BandRow({
  index,
  band,
  onChange,
  onRemove,
}: {
  index: number;
  band: EqBand;
  onChange: (band: EqBand) => void;
  onRemove: () => void;
}) {
  const gain = usesGain(band.kind);
  return (
    <Card sx={{ p: 1.5, borderRadius: 2, opacity: band.enabled ? 1 : 0.6 }}>
      <Stack direction="row" spacing={2} sx={{ alignItems: "center", flexWrap: "wrap" }} useFlexGap>
        <Typography variant="subtitle2" sx={{ width: 20, textAlign: "center" }}>
          {index + 1}
        </Typography>
        <Select
          size="small"
          value={band.kind}
          onChange={(e) => onChange({ ...band, kind: e.target.value as FilterKind })}
          inputProps={{ "aria-label": `Band ${index + 1} type` }}
          sx={{ width: 130 }}
        >
          {(Object.keys(FILTER_LABELS) as FilterKind[]).map((k) => (
            <MenuItem key={k} value={k}>
              {FILTER_LABELS[k]}
            </MenuItem>
          ))}
        </Select>
        <Labeled label="Frequency" value={formatHz(band.freq_hz)}>
          <Slider
            size="small"
            min={0}
            max={1000}
            value={fromFreq(band.freq_hz)}
            aria-label={`Band ${index + 1} frequency`}
            getAriaValueText={(v) => formatHz(toFreq(v))}
            onChange={(_, v) => onChange({ ...band, freq_hz: Math.round(toFreq(v as number)) })}
          />
        </Labeled>
        <Labeled label="Gain" value={gain ? `${band.gain_db > 0 ? "+" : ""}${band.gain_db.toFixed(1)} dB` : "—"}>
          <Slider
            size="small"
            min={-15}
            max={15}
            step={0.5}
            value={band.gain_db}
            disabled={!gain}
            aria-label={`Band ${index + 1} gain`}
            getAriaValueText={(v) => `${v} dB`}
            onChange={(_, v) => onChange({ ...band, gain_db: v as number })}
          />
        </Labeled>
        <Labeled label="Q (width)" value={band.q.toFixed(2)}>
          <Slider
            size="small"
            min={0.1}
            max={10}
            step={0.01}
            value={band.q}
            aria-label={`Band ${index + 1} Q`}
            onChange={(_, v) => onChange({ ...band, q: v as number })}
          />
        </Labeled>
        <Switch
          checked={band.enabled}
          onChange={(e) => onChange({ ...band, enabled: e.target.checked })}
          slotProps={{ input: { "aria-label": `Band ${index + 1} on` } }}
        />
        <Tooltip title="Remove band">
          <IconButton aria-label={`Remove band ${index + 1}`} onClick={onRemove}>
            <DeleteRounded />
          </IconButton>
        </Tooltip>
      </Stack>
    </Card>
  );
}

function EqTab({ channel, initial }: { channel: ChannelName; initial: EqSettings }) {
  const [eq, setEq] = useState<EqSettings>(initial);
  const [notice, setNotice] = useState<{ severity: "error" | "warning" | "success"; text: string } | null>(null);
  const file = useRef<HTMLInputElement>(null);
  const send = useThrottled(
    useCallback(
      (value: EqSettings) => {
        api.setEq(channel, value).catch((e) => setNotice({ severity: "error", text: errorText(e) }));
      },
      [channel],
    ),
  );
  const update = (next: EqSettings) => {
    setEq(next);
    send(next);
  };
  const setBand = (i: number, band: EqBand) =>
    update({ ...eq, bands: eq.bands.map((b, j) => (j === i ? band : b)) });

  const importFile = async (f: File) => {
    try {
      const result = await api.importEqText(await f.text());
      update(result.eq);
      setNotice(
        result.warnings.length
          ? { severity: "warning", text: `Imported with changes: ${result.warnings.join("; ")}` }
          : { severity: "success", text: `Imported ${result.eq.bands.length} bands from ${f.name}.` },
      );
    } catch (e) {
      setNotice({ severity: "error", text: errorText(e) });
    }
  };

  return (
    <Stack spacing={2}>
      <Card sx={{ borderRadius: 4, p: 2 }}>
        <EqCurve eq={eq} />
      </Card>
      <Stack direction="row" spacing={1} useFlexGap sx={{ flexWrap: "wrap", alignItems: "center" }}>
        <Button
          startIcon={<AddRounded />}
          variant="outlined"
          disabled={eq.bands.length >= MAX_BANDS}
          onClick={() =>
            update({
              ...eq,
              bands: [...eq.bands, { enabled: true, kind: "peaking", freq_hz: 1000, q: 1, gain_db: 0 }],
            })
          }
        >
          Add band
        </Button>
        <Button startIcon={<ViewWeekRounded />} onClick={() => update(tenBandFlat())}>
          10-band layout
        </Button>
        <Button startIcon={<RestartAltRounded />} onClick={() => update({ preamp_db: 0, bands: [] })}>
          Flat
        </Button>
        <Button startIcon={<FileOpenRounded />} onClick={() => file.current?.click()}>
          Import AutoEQ / Equalizer APO…
        </Button>
        <input
          ref={file}
          type="file"
          accept=".txt,text/plain"
          hidden
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) void importFile(f);
            e.target.value = "";
          }}
        />
        <Box sx={{ flexGrow: 1 }} />
        <Box sx={{ width: 220 }}>
          <Labeled label="Preamp" value={`${eq.preamp_db > 0 ? "+" : ""}${eq.preamp_db.toFixed(1)} dB`}>
            <Slider
              size="small"
              min={-18}
              max={6}
              step={0.5}
              value={eq.preamp_db}
              aria-label="Preamp"
              onChange={(_, v) => update({ ...eq, preamp_db: v as number })}
            />
          </Labeled>
        </Box>
      </Stack>
      {notice && (
        <Alert severity={notice.severity} onClose={() => setNotice(null)}>
          {notice.text}
        </Alert>
      )}
      <Stack spacing={1}>
        {eq.bands.length === 0 && (
          <Typography variant="body2" color="text.secondary">
            No bands: this channel plays unchanged. Add a band, start from the 10-band layout, or
            import a headphone correction from AutoEQ.
          </Typography>
        )}
        {eq.bands.map((band, i) => (
          <BandRow
            key={i}
            index={i}
            band={band}
            onChange={(b) => setBand(i, b)}
            onRemove={() => update({ ...eq, bands: eq.bands.filter((_, j) => j !== i) })}
          />
        ))}
      </Stack>
    </Stack>
  );
}

function SliderField(props: {
  label: string;
  unit: string;
  value: number;
  min: number;
  max: number;
  step: number;
  disabled?: boolean;
  onChange: (v: number) => void;
}) {
  const { label, unit, value, min, max, step, disabled, onChange } = props;
  return (
    <Labeled label={label} value={`${Number.isInteger(step) ? value.toFixed(0) : value.toFixed(1)} ${unit}`}>
      <Slider
        size="small"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-label={label}
        getAriaValueText={(v) => `${v} ${unit}`}
        onChange={(_, v) => onChange(v as number)}
      />
    </Labeled>
  );
}

function DynamicsTab({
  channel,
  gate: initialGate,
  compressor: initialCompressor,
}: {
  channel: ChannelName;
  gate: GateSettings | null;
  compressor: CompressorSettings | null;
}) {
  const [gate, setGate] = useState(initialGate);
  const [comp, setComp] = useState(initialCompressor);
  const [error, setError] = useState<string | null>(null);
  const sendGate = useThrottled(
    useCallback((g: GateSettings) => api.setGate(channel, g).catch((e) => setError(errorText(e))), [channel]),
  );
  const sendComp = useThrottled(
    useCallback(
      (c: CompressorSettings) => api.setCompressor(channel, c).catch((e) => setError(errorText(e))),
      [channel],
    ),
  );
  const g = (patch: Partial<GateSettings>) => {
    if (!gate) return;
    const next = { ...gate, ...patch };
    setGate(next);
    sendGate(next);
  };
  const c = (patch: Partial<CompressorSettings>) => {
    if (!comp) return;
    const next = { ...comp, ...patch };
    setComp(next);
    sendComp(next);
  };

  return (
    <Stack spacing={2}>
      {error && <Alert severity="error">{error}</Alert>}
      {gate && (
        <Card sx={{ borderRadius: 4, p: 2 }}>
          <FormControlLabel
            control={<Switch checked={gate.enabled} onChange={(e) => g({ enabled: e.target.checked })} />}
            label={<Typography variant="h6">Noise gate</Typography>}
          />
          <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
            Turns the room down between your words. Raise the threshold until background noise stops
            opening the gate.
          </Typography>
          <Stack direction="row" spacing={3} useFlexGap sx={{ flexWrap: "wrap" }}>
            <SliderField label="Threshold" unit="dB" min={-80} max={-10} step={1} value={gate.threshold_db} disabled={!gate.enabled} onChange={(v) => g({ threshold_db: v })} />
            <SliderField label="Closed level" unit="dB" min={-80} max={0} step={1} value={gate.range_db} disabled={!gate.enabled} onChange={(v) => g({ range_db: v })} />
            <SliderField label="Hold" unit="ms" min={0} max={500} step={10} value={gate.hold_ms} disabled={!gate.enabled} onChange={(v) => g({ hold_ms: v })} />
            <SliderField label="Release" unit="ms" min={20} max={1000} step={10} value={gate.release_ms} disabled={!gate.enabled} onChange={(v) => g({ release_ms: v })} />
          </Stack>
        </Card>
      )}
      {comp && (
        <Card sx={{ borderRadius: 4, p: 2 }}>
          <FormControlLabel
            control={<Switch checked={comp.enabled} onChange={(e) => c({ enabled: e.target.checked })} />}
            label={<Typography variant="h6">Compressor</Typography>}
          />
          <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
            Evens out loud and quiet speech, so you can be heard without shouting.
          </Typography>
          <Stack direction="row" spacing={3} useFlexGap sx={{ flexWrap: "wrap" }}>
            <SliderField label="Threshold" unit="dB" min={-50} max={0} step={1} value={comp.threshold_db} disabled={!comp.enabled} onChange={(v) => c({ threshold_db: v })} />
            <SliderField label="Ratio" unit=": 1" min={1} max={12} step={0.5} value={comp.ratio} disabled={!comp.enabled} onChange={(v) => c({ ratio: v })} />
            <SliderField label="Attack" unit="ms" min={1} max={100} step={1} value={comp.attack_ms} disabled={!comp.enabled} onChange={(v) => c({ attack_ms: v })} />
            <SliderField label="Release" unit="ms" min={20} max={500} step={10} value={comp.release_ms} disabled={!comp.enabled} onChange={(v) => c({ release_ms: v })} />
            <SliderField label="Makeup gain" unit="dB" min={0} max={18} step={0.5} value={comp.makeup_db} disabled={!comp.enabled} onChange={(v) => c({ makeup_db: v })} />
          </Stack>
        </Card>
      )}
      {!gate && !comp && (
        <Typography variant="body2" color="text.secondary">
          This channel has no gate or compressor. They are on the mic channel, or can be added to any
          channel in a preset.
        </Typography>
      )}
    </Stack>
  );
}

interface Props {
  channel: ChannelName | null;
  title: string;
  onClose: () => void;
}

/** Effects for one channel. Every change applies live and is saved with the session. */
/** Noise suppression engine and strength for a channel, applied live. */
function DenoisePicker({
  channel,
  initial,
  initialStrength,
}: {
  channel: ChannelName;
  initial: DenoiseEngine;
  initialStrength: number;
}) {
  const [engine, setEngine] = useState<DenoiseEngine>(initial);
  const [strength, setStrength] = useState(initialStrength);
  const [error, setError] = useState<string | null>(null);
  const send = useThrottled(
    useCallback(
      (value: { engine: DenoiseEngine; strength: number }) =>
        api
          .setDenoise(channel, value.engine, value.strength)
          .catch((e) => setError(errorText(e))),
      [channel],
    ),
  );
  const change = (next: { engine: DenoiseEngine; strength: number }) => {
    setEngine(next.engine);
    setStrength(next.strength);
    setError(null);
    send(next);
  };
  const help: Record<DenoiseEngine, string> = {
    off: "No noise suppression on this channel.",
    rnnoise: "Very light on the CPU; good on fans, hum and steady background noise. Adds 10 ms.",
    deepfilternet:
      "Stronger: also removes hiss, keyboard clicks and voices in the background. Adds 40 ms and a little more CPU.",
  };
  return (
    <Card sx={{ borderRadius: 4, px: 2, py: 1.5, mb: 2 }}>
      <Stack direction="row" spacing={2} sx={{ alignItems: "center", flexWrap: "wrap" }} useFlexGap>
        <Typography variant="subtitle1" sx={{ flexGrow: 1 }}>
          Noise suppression
        </Typography>
        <ToggleButtonGroup
          size="small"
          exclusive
          value={engine}
          onChange={(_, v) => v && change({ engine: v, strength })}
          aria-label="Noise suppression"
        >
          <ToggleButton value="off">Off</ToggleButton>
          <ToggleButton value="rnnoise">Light</ToggleButton>
          <ToggleButton value="deepfilternet">Strong</ToggleButton>
        </ToggleButtonGroup>
      </Stack>
      <Typography variant="body2" color="text.secondary" sx={{ mt: 1 }}>
        {help[engine]}
        {channel !== "mic" && engine !== "off" && " Useful on Chat for a friend's noisy mic."}
      </Typography>
      {engine === "deepfilternet" && (
        <Box sx={{ mt: 1, maxWidth: 360 }}>
          <Labeled label="Strength" value={strength >= 100 ? "Maximum" : `${strength.toFixed(0)} dB`}>
            <Slider
              size="small"
              min={6}
              max={100}
              step={1}
              value={strength}
              aria-label="Noise suppression strength"
              getAriaValueText={(v) => (v >= 100 ? "maximum" : `${v} decibels`)}
              onChange={(_, v) => change({ engine, strength: v as number })}
            />
          </Labeled>
        </Box>
      )}
      {error && (
        <Alert severity="error" sx={{ mt: 1 }}>
          {error}
        </Alert>
      )}
    </Card>
  );
}
/** Headphone surround for a channel (not the mic): virtual speakers around you. */
function SurroundCard({
  channel,
  initial,
  sourceChannels,
  onReopened,
}: {
  channel: ChannelName;
  initial: SpatialSettings;
  sourceChannels: number;
  onReopened: () => void;
}) {
  const [spatial, setSpatial] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const sendRoom = useThrottled(
    useCallback(
      (value: SpatialSettings) =>
        api.setSpatial(channel, value).catch((e) => setError(errorText(e))),
      [channel],
    ),
  );
  const toggle = async (enabled: boolean) => {
    const next = { ...spatial, enabled };
    setSpatial(next);
    setError(null);
    setBusy(true);
    try {
      // Turning it on may restart the audio to open the device in its own (7.1) layout.
      if (await api.setSpatial(channel, next)) onReopened();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const layout = sourceChannels === 8 ? "7.1" : sourceChannels === 6 ? "5.1" : `${sourceChannels}-channel`;
  return (
    <Card sx={{ borderRadius: 4, px: 2, py: 1.5, mb: 2 }}>
      <Stack direction="row" spacing={2} sx={{ alignItems: "center" }}>
        <Typography variant="subtitle1" sx={{ flexGrow: 1 }}>
          Headphone surround
        </Typography>
        <Switch
          checked={spatial.enabled}
          disabled={busy}
          onChange={(e) => toggle(e.target.checked)}
          slotProps={{ input: { "aria-label": "Headphone surround" } }}
        />
      </Stack>
      <Typography variant="body2" color="text.secondary">
        Places each channel on a virtual speaker around you, to help you hear where sounds come from.
      </Typography>
      {spatial.enabled && (
        <>
          {sourceChannels > 2 ? (
            <Alert severity="success" sx={{ mt: 1 }}>
              Receiving {layout} sound: each channel has its own place around you.
            </Alert>
          ) : sourceChannels === 2 ? (
            <Alert severity="info" sx={{ mt: 1 }}>
              This source is stereo, so you hear its left and right as two speakers in front of you.
              {navigator.userAgent.includes("Windows")
                ? " For real 7.1, set the cable to 7.1 in Windows (Sound settings, More sound settings, Playback, the cable, Configure, 7.1 Surround), and pick 7.1 in the game."
                : " For real 7.1 on Linux, pick a 7.1 sink by name for this channel (not the default device): Mixey records it in its own layout."}
            </Alert>
          ) : null}
          <Box sx={{ mt: 1, maxWidth: 360 }}>
            <Labeled label="Room" value={spatial.room === 0 ? "Off" : `${Math.round(spatial.room * 100)}%`}>
              <Slider
                size="small"
                min={0}
                max={1}
                step={0.05}
                value={spatial.room}
                aria-label="Room"
                getAriaValueText={(v) => `${Math.round(v * 100)} percent`}
                onChange={(_, v) => {
                  const next = { ...spatial, room: v as number };
                  setSpatial(next);
                  sendRoom(next);
                }}
              />
            </Labeled>
          </Box>
        </>
      )}
      {error && (
        <Alert severity="error" sx={{ mt: 1 }}>
          {error}
        </Alert>
      )}
    </Card>
  );
}

export default function EffectsDialog({ channel, title, onClose }: Props) {
  const [effects, setEffects] = useState<ChannelEffects | null>(null);
  const [tab, setTab] = useState(0);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!channel) return;
    setEffects(null);
    setError(null);
    setTab(Number(new URLSearchParams(window.location.search).get("tab") ?? 0));
    api.channelEffects(channel).then(setEffects).catch((e) => setError(errorText(e)));
  }, [channel]);

  const hasDynamics = !!effects && (effects.gate !== null || effects.compressor !== null);

  return (
    <Dialog open={channel !== null} onClose={onClose} maxWidth="md" fullWidth>
      <DialogTitle>{title} effects</DialogTitle>
      <Tabs value={tab} onChange={(_, v) => setTab(v)} sx={{ px: 3 }} aria-label="Effect pages">
        <Tab label="EQ" />
        {hasDynamics && <Tab label={channel === "mic" ? "Mic processing" : "Dynamics"} />}
      </Tabs>
      <DialogContent dividers sx={{ minHeight: 420 }}>
        {error && <Alert severity="error">{error}</Alert>}
        {effects && channel && (
          <DenoisePicker
            channel={channel}
            initial={effects.denoise}
            initialStrength={effects.denoise_strength_db}
          />
        )}
        {effects && channel && effects.spatial && (
          <SurroundCard
            channel={channel}
            initial={effects.spatial}
            sourceChannels={effects.source_channels}
            onReopened={() => api.channelEffects(channel).then(setEffects).catch(() => {})}
          />
        )}
        {effects && channel && tab === 0 && <EqTab channel={channel} initial={effects.eq} />}
        {effects && channel && tab === 1 && (
          <DynamicsTab channel={channel} gate={effects.gate} compressor={effects.compressor} />
        )}
        {effects && (
          <Typography variant="caption" color="text.secondary" sx={{ display: "block", mt: 2 }}>
            {effects.limiter ? "A limiter keeps peaks below clipping. " : ""}
            Changes are saved with your session; preset files are not modified.
          </Typography>
        )}
      </DialogContent>
      <DialogActions>
        <Button variant="contained" onClick={onClose}>
          Done
        </Button>
      </DialogActions>
    </Dialog>
  );
}
