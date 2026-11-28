import { useCallback, useEffect, useState } from "react";
import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Stack from "@mui/material/Stack";
import Typography from "@mui/material/Typography";
import RefreshRounded from "@mui/icons-material/RefreshRounded";

import { api, errorText, type AppRoute, type InputSummary } from "../api";

const title = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

interface Props {
  open: boolean;
  onClose: () => void;
  /** The running session's inputs; only playback (loopback) inputs can receive apps. */
  inputs: InputSummary[];
}

/** Sends each app's sound to a Mixey channel. Windows remembers the choice per app. */
export default function AppsDialog({ open, onClose, inputs }: Props) {
  const [apps, setApps] = useState<AppRoute[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const targets = inputs.filter((i) => i.loopback);

  const refresh = useCallback(() => {
    setError(null);
    api
      .apps()
      .then(setApps)
      .catch((e) => setError(errorText(e)));
  }, []);

  useEffect(() => {
    if (open) refresh();
  }, [open, refresh]);

  const route = async (app: AppRoute, channel: string) => {
    setError(null);
    try {
      await api.routeApp(app.id, channel === "" ? null : channel);
      refresh();
    } catch (e) {
      setError(errorText(e));
    }
  };

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>Apps</DialogTitle>
      <DialogContent dividers>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
          Choose the channel for each app that is playing sound. Windows remembers it, the same as
          setting the app's output in the volume mixer. Apps that are not playing yet appear once
          they make a sound.
        </Typography>
        {targets.length === 0 && (
          <Alert severity="info" sx={{ mb: 2 }}>
            No channel listens to a playback device yet. In Devices, give a channel a playback
            device such as a virtual cable's "Input" side, then apps can be sent to it.
          </Alert>
        )}
        {error && (
          <Alert severity="error" sx={{ mb: 2 }}>
            {error}
          </Alert>
        )}
        <Stack spacing={1}>
          {apps?.length === 0 && (
            <Typography variant="body2" color="text.secondary">
              No apps are playing sound right now.
            </Typography>
          )}
          {apps?.map((app) => (
            <Card key={app.id} sx={{ px: 2, py: 1, borderRadius: 2 }}>
              <Stack direction="row" spacing={2} sx={{ alignItems: "center" }}>
                <Typography variant="subtitle2" sx={{ flexGrow: 1 }} noWrap>
                  {app.name}
                </Typography>
                {app.elsewhere && (
                  <Typography variant="caption" color="text.secondary">
                    set to another device
                  </Typography>
                )}
                <Select
                  size="small"
                  displayEmpty
                  value={app.channel ?? ""}
                  onChange={(e) => void route(app, e.target.value)}
                  inputProps={{ "aria-label": `Channel for ${app.name}` }}
                  sx={{ minWidth: 170 }}
                >
                  <MenuItem value="">System default</MenuItem>
                  {targets.map((t) => (
                    <MenuItem key={t.channel} value={t.channel}>
                      {title(t.channel)}
                    </MenuItem>
                  ))}
                </Select>
              </Stack>
            </Card>
          ))}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button startIcon={<RefreshRounded />} onClick={refresh}>
          Refresh
        </Button>
        <Button variant="contained" onClick={onClose}>
          Done
        </Button>
      </DialogActions>
    </Dialog>
  );
}
