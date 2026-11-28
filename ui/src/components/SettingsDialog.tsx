import { useEffect, useState } from "react";
import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import Stack from "@mui/material/Stack";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";

import { api, errorText, type AppSettings } from "../api";
import ShortcutField from "./ShortcutField";
import Divider from "@mui/material/Divider";

function Setting({
  checked,
  disabled,
  onChange,
  title,
  help,
}: {
  checked: boolean;
  disabled?: boolean;
  onChange: (v: boolean) => void;
  title: string;
  help: string;
}) {
  return (
    <div>
      <FormControlLabel
        control={
          <Switch checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
        }
        label={title}
      />
      <Typography variant="body2" color="text.secondary" sx={{ ml: 6 }}>
        {help}
      </Typography>
    </div>
  );
}

export default function SettingsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [lowLatency, setLowLatency] = useState(false);
  const [switching, setSwitching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setError(null);
    api.getSettings().then(setSettings).catch((e) => setError(errorText(e)));
    api.lowLatency().then(setLowLatency).catch(() => {});
  }, [open]);

  const change = async (patch: Partial<AppSettings>) => {
    if (!settings) return;
    const next = { ...settings, ...patch };
    setSettings(next);
    try {
      setSettings(await api.setSettings(next));
    } catch (e) {
      setError(errorText(e));
      setSettings(await api.getSettings().catch(() => settings));
    }
  };

  const changeLatency = async (low: boolean) => {
    setLowLatency(low);
    setSwitching(true);
    try {
      await api.setLowLatency(low);
    } catch (e) {
      setError(errorText(e));
      setLowLatency(await api.lowLatency().catch(() => !low));
    } finally {
      setSwitching(false);
    }
  };

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>Settings</DialogTitle>
      <DialogContent dividers>
        {settings && (
          <Stack spacing={3}>
            <Setting
              checked={settings.start_at_login}
              onChange={(v) => change({ start_at_login: v })}
              title="Start Mixey when I sign in"
              help="Mixey opens quietly in the system tray, so your mix is ready before you start a game."
            />
            <Setting
              checked={settings.resume_on_launch}
              onChange={(v) => change({ resume_on_launch: v })}
              title="Start audio when Mixey opens"
              help="Picks up your last setup automatically: devices, levels and effects."
            />
            <Setting
              checked={lowLatency}
              disabled={switching}
              onChange={changeLatency}
              title="Low latency"
              help="Cuts the delay from your mic to your headset from about 50 ms to about 40 ms, which helps when you hear yourself. Virtual cables keep their safer buffers. If you hear crackles, turn it off. Audio restarts briefly when you change it."
            />
            <Divider />
            <Typography variant="overline" color="text.secondary">
              Hotkeys (work while a game has focus)
            </Typography>
            <ShortcutField
              label="Voice changer on / off"
              value={settings.shortcut_voice}
              onChange={(v) => change({ shortcut_voice: v })}
            />
            <ShortcutField
              label="Mute mic"
              value={settings.shortcut_mute_mic}
              onChange={(v) => change({ shortcut_mute_mic: v })}
            />
          </Stack>
        )}
        {error && (
          <Alert severity="error" sx={{ mt: 2 }}>
            {error}
          </Alert>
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
