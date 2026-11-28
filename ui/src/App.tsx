import { useCallback, useEffect, useRef, useState } from "react";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import Chip from "@mui/material/Chip";
import CircularProgress from "@mui/material/CircularProgress";
import Container from "@mui/material/Container";
import IconButton from "@mui/material/IconButton";
import Slider from "@mui/material/Slider";
import Snackbar from "@mui/material/Snackbar";
import Stack from "@mui/material/Stack";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useColorScheme } from "@mui/material/styles";
import DarkModeRounded from "@mui/icons-material/DarkModeRounded";
import ExtensionRounded from "@mui/icons-material/ExtensionRounded";
import ForumRounded from "@mui/icons-material/ForumRounded";
import LightModeRounded from "@mui/icons-material/LightModeRounded";
import MicRounded from "@mui/icons-material/MicRounded";
import MusicNoteRounded from "@mui/icons-material/MusicNoteRounded";
import PlayArrowRounded from "@mui/icons-material/PlayArrowRounded";
import RecordVoiceOverRounded from "@mui/icons-material/RecordVoiceOverRounded";
import SettingsInputComponentRounded from "@mui/icons-material/SettingsInputComponentRounded";
import SportsEsportsRounded from "@mui/icons-material/SportsEsportsRounded";
import StopRounded from "@mui/icons-material/StopRounded";

import ChannelStrip from "./components/ChannelStrip";
import SetupDialog from "./components/SetupDialog";
import EffectsDialog from "./components/EffectsDialog";
import SavePresetDialog from "./components/SavePresetDialog";
import SettingsDialog from "./components/SettingsDialog";
import AppsDialog from "./components/AppsDialog";
import OutputsCard from "./components/OutputsCard";
import VoiceDialog from "./components/VoiceDialog";
import TuneRounded from "@mui/icons-material/TuneRounded";
import AppsRounded from "@mui/icons-material/AppsRounded";
import SettingsRounded from "@mui/icons-material/SettingsRounded";
import BookmarkAddRounded from "@mui/icons-material/BookmarkAddRounded";
import {
  api,
  CHANNELS,
  emptyConfig,
  errorText,
  type ChannelName,
  type SessionConfig,
  type SessionSummary,
  type Status,
  type VoiceStyleInfo,
  activeVoiceStyle,
} from "./api";

const ICONS: Record<ChannelName, React.ReactNode> = {
  game: <SportsEsportsRounded />,
  chat: <ForumRounded />,
  media: <MusicNoteRounded />,
  aux: <ExtensionRounded />,
  mic: <MicRounded />,
};

const TITLES: Record<ChannelName, string> = {
  game: "Game",
  chat: "Chat",
  media: "Media",
  aux: "Aux",
  mic: "Mic",
};

const POLL_MS = 66;

function ThemeToggle() {
  const { mode, systemMode, setMode } = useColorScheme();
  const effective = mode === "system" ? systemMode : mode;
  const dark = effective === "dark";
  return (
    <Tooltip title={dark ? "Light theme" : "Dark theme"}>
      <IconButton
        aria-label={dark ? "Switch to the light theme" : "Switch to the dark theme"}
        onClick={() => setMode(dark ? "light" : "dark")}
      >
        {dark ? <LightModeRounded /> : <DarkModeRounded />}
      </IconButton>
    </Tooltip>
  );
}

export default function App() {
  const [config, setConfig] = useState<SessionConfig>(emptyConfig());
  const [summary, setSummary] = useState<SessionSummary | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [setupOpen, setSetupOpen] = useState(false);
  const [saveOpen, setSaveOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(() =>
    new URLSearchParams(window.location.search).has("settings"),
  );
  const [voiceOpen, setVoiceOpen] = useState(() => new URLSearchParams(window.location.search).has("voice"));
  const [appsOpen, setAppsOpen] = useState(() => new URLSearchParams(window.location.search).has("apps"));
  const [notice, setNotice] = useState<string | null>(null);
  // `?effects=<channel>` opens a channel's effects at start (used for preview screenshots).
  const [effectsFor, setEffectsFor] = useState<ChannelName | null>(
    () => (new URLSearchParams(window.location.search).get("effects") as ChannelName | null) ?? null,
  );
  const [error, setError] = useState<string | null>(null);
  const [recovering, setRecovering] = useState<string | null>(null);
  const [view, setView] = useState<"personal" | "stream">("personal");
  const [styles, setStyles] = useState<VoiceStyleInfo[]>([]);
  const [balanceDrag, setBalanceDrag] = useState<number | null>(null);
  const polling = useRef(false);

  const report = useCallback((e: unknown) => setError(errorText(e)), []);

  useEffect(() => {
    api.loadConfig().then(setConfig).catch(report);
    api.summary().then(setSummary).catch(report);
    api.voiceStyles().then(setStyles).catch(report);
    api.takeStartupError().then((e) => e && setError(e)).catch(report);
  }, [report]);

  // Mixey may resume the last session in the background at launch; pick it up when it does.
  useEffect(() => {
    if (summary) return;
    const timer = window.setInterval(() => {
      api.summary().then((s) => s && setSummary(s)).catch(() => {});
      api.takeStartupError().then((e) => e && setError(e)).catch(() => {});
      api.recoveryStatus().then(setRecovering).catch(() => {});
    }, 1000);
    return () => window.clearInterval(timer);
  }, [summary]);

  // Poll meters and settings while running.
  useEffect(() => {
    if (!summary) {
      setStatus(null);
      return;
    }
    const timer = window.setInterval(() => {
      if (polling.current) return;
      polling.current = true;
      api
        .status()
        .then((s) => {
          setStatus(s);
          if (s?.error) setError(s.error);
        })
        .catch(report)
        .finally(() => (polling.current = false));
    }, POLL_MS);
    return () => window.clearInterval(timer);
  }, [summary, report]);

  const start = async (cfg: SessionConfig) => {
    try {
      setSummary(await api.start(cfg));
      setConfig(cfg);
    } catch (e) {
      report(e);
      setSetupOpen(true);
    }
  };

  const stop = async () => {
    await api.stop().catch(report);
    setSummary(null);
    setRecovering(null);
  };

  const running = summary !== null;
  const hasStartableConfig =
    Object.keys(config.inputs).length > 0 && Object.keys(config.outputs).length > 0;
  const inputFor = (ch: ChannelName) => summary?.inputs.find((i) => i.channel === ch) ?? null;
  const mixIndex = view === "personal" ? 0 : 1;
  const streamWired = summary?.outputs.some((o) => o.mix === "stream") ?? false;
  const micWired = inputFor("mic") !== null;
  const balance = balanceDrag ?? status?.balance ?? 0;
  const activeVoice = activeVoiceStyle(status?.voice ?? null, styles);

  return (
    <Box sx={{ minHeight: "100vh", bgcolor: "background.default", py: 3 }}>
      <Container maxWidth="lg">
        <Stack spacing={2}>
          {/* Header */}
          <Card sx={{ borderRadius: 4, px: 3, py: 2 }}>
            <Stack direction="row" spacing={2} sx={{ alignItems: "center", flexWrap: "wrap" }}>
              <Box
                component="img"
                src="/logo.svg"
                alt=""
                sx={{ width: 36, height: 36 }}
              />
              <Typography variant="h5" component="h1" sx={{ fontWeight: 700 }}>
                Mixey
              </Typography>
              <Chip
                size="small"
                color={running ? "success" : recovering ? "warning" : "default"}
                variant={running || recovering ? "filled" : "outlined"}
                label={
                  running
                    ? status && status.underruns > 0
                      ? `Running · ${status.underruns} dropouts`
                      : "Running"
                    : recovering
                      ? "Reconnecting"
                      : "Stopped"
                }
              />

              <Box sx={{ flexGrow: 1 }} />
              {running && streamWired && (
                <ToggleButtonGroup
                  size="small"
                  exclusive
                  value={view}
                  onChange={(_, v) => v && setView(v)}
                  aria-label="Mix to edit"
                >
                  <ToggleButton value="personal">Personal mix</ToggleButton>
                  <ToggleButton value="stream">Stream mix</ToggleButton>
                </ToggleButtonGroup>
              )}
              <Button
                variant="outlined"
                startIcon={<SettingsInputComponentRounded />}
                onClick={() => setSetupOpen(true)}
              >
                Devices
              </Button>
              {running && (
                <Button variant="outlined" startIcon={<AppsRounded />} onClick={() => setAppsOpen(true)}>
                  Apps
                </Button>
              )}
              {running && (
                <Tooltip title="Save the effects on every channel as a preset">
                  <IconButton aria-label="Save preset" onClick={() => setSaveOpen(true)}>
                    <BookmarkAddRounded />
                  </IconButton>
                </Tooltip>
              )}
              {running ? (
                <Button variant="contained" color="inherit" startIcon={<StopRounded />} onClick={stop}>
                  Stop
                </Button>
              ) : (
                <Button
                  variant="contained"
                  startIcon={<PlayArrowRounded />}
                  disabled={!hasStartableConfig}
                  onClick={() => start(config)}
                >
                  Start
                </Button>
              )}
              <Tooltip title="Settings">
                <IconButton aria-label="Settings" onClick={() => setSettingsOpen(true)}>
                  <SettingsRounded />
                </IconButton>
              </Tooltip>
              <ThemeToggle />
            </Stack>
          </Card>

          {!running && recovering && (
            <Alert
              severity="info"
              icon={<CircularProgress size={20} />}
              action={
                <Button color="inherit" size="small" onClick={stop}>
                  Stop trying
                </Button>
              }
            >
              <strong>Reconnecting…</strong> Mixey will start again as soon as your devices are back.
              <Typography variant="caption" component="div" color="text.secondary">
                {recovering}
              </Typography>
            </Alert>
          )}

          {!running && (
            <Card sx={{ borderRadius: 4, p: 6, textAlign: "center" }}>
              <Typography variant="h5" gutterBottom>
                {hasStartableConfig ? "Mixey is stopped" : "Welcome to Mixey"}
              </Typography>
              <Typography variant="body1" color="text.secondary" sx={{ mb: 3, maxWidth: 560, mx: "auto" }}>
                {hasStartableConfig
                  ? "Start to pick up where you left off, or change which devices feed each channel."
                  : "Choose which device feeds each channel and where each mix plays. You can use virtual cables such as VB-Cable as channels."}
              </Typography>
              <Stack direction="row" spacing={2} sx={{ justifyContent: "center" }}>
                <Button
                  variant={hasStartableConfig ? "outlined" : "contained"}
                  startIcon={<SettingsInputComponentRounded />}
                  onClick={() => setSetupOpen(true)}
                >
                  Set up devices
                </Button>
                {hasStartableConfig && (
                  <Button variant="contained" startIcon={<PlayArrowRounded />} onClick={() => start(config)}>
                    Start
                  </Button>
                )}
              </Stack>
            </Card>
          )}

          {running && (
            <>
              <Stack direction={{ xs: "column", md: "row" }} spacing={2}>
                {/* Game/chat balance (personal mix only) */}
                <Card sx={{ borderRadius: 4, px: 3, py: 2, flex: 1 }}>
                  <Typography variant="overline" color="text.secondary">
                    Mix · game and chat
                  </Typography>
                  <Stack direction="row" spacing={2} sx={{ alignItems: "center" }}>
                    <SportsEsportsRounded color="primary" />
                    <Slider
                      min={-1}
                      max={1}
                      step={0.01}
                      track={false}
                      marks={[{ value: 0 }]}
                      value={balance}
                      disabled={view !== "personal"}
                      aria-label="Game and chat balance"
                      getAriaValueText={(v) =>
                        v === 0 ? "both full" : v < 0 ? `chat at ${Math.round((1 + v) * 100)}%` : `game at ${Math.round((1 - v) * 100)}%`
                      }
                      onChange={(_, v) => {
                        setBalanceDrag(v as number);
                        api.setBalance(v as number).catch(report);
                      }}
                      onChangeCommitted={() => setBalanceDrag(null)}
                    />
                    <ForumRounded color="primary" />
                  </Stack>
                  <Typography variant="caption" color="text.secondary">
                    {view === "personal"
                      ? "Slide toward one side to turn the other down in your headset."
                      : "The balance applies to your personal mix."}
                  </Typography>
                </Card>

                {/* Voice changer */}
                <Card sx={{ borderRadius: 4, px: 3, py: 2, flex: 1, opacity: micWired ? 1 : 0.55 }}>
                  <Stack direction="row" spacing={1} sx={{ alignItems: "center" }}>
                    <RecordVoiceOverRounded color="primary" fontSize="small" />
                    <Typography variant="overline" color="text.secondary" sx={{ flexGrow: 1 }}>
                      Voice
                    </Typography>
                    <Button
                      size="small"
                      startIcon={<TuneRounded />}
                      disabled={!micWired}
                      onClick={() => setVoiceOpen(true)}
                    >
                      Adjust
                    </Button>
                  </Stack>
                  <Stack direction="row" useFlexGap sx={{ flexWrap: "wrap", gap: 1, mt: 0.5 }}>
                    {[null, ...styles.map((s) => s.name)].map((style) => {
                      const selected = style === activeVoice;
                      return (
                        <Chip
                          key={style ?? "off"}
                          label={style === null ? "Normal" : style.charAt(0).toUpperCase() + style.slice(1)}
                          color={selected ? "primary" : "default"}
                          variant={selected ? "filled" : "outlined"}
                          disabled={!micWired}
                          onClick={() => api.setVoice(style).catch(report)}
                        />
                      );
                    })}
                    {activeVoice === "custom" && (
                      <Tooltip describeChild title="Set by your preset; pick a style to replace it">
                        <Chip label="Custom" color="primary" />
                      </Tooltip>
                    )}
                  </Stack>
                </Card>
              </Stack>

              {/* Channel strips */}
              <Stack direction="row" spacing={2} sx={{ overflowX: "auto", pb: 1 }}>
                {CHANNELS.map((ch, i) => {
                  const channel = status?.channels[i];
                  const input = inputFor(ch);
                  const isMic = ch === "mic";
                  const value = isMic
                    ? (channel?.volume ?? 1)
                    : (status?.mixes[mixIndex]?.sends[i] ?? 1);
                  return (
                    <ChannelStrip
                      key={ch}
                      title={TITLES[ch]}
                      icon={ICONS[ch]}
                      device={input?.device ?? null}
                      value={value}
                      faderLabel={isMic ? "mic level" : `level in the ${view} mix`}
                      onChange={(v) =>
                        (isMic ? api.setVolume(ch, v) : api.setSend(view, ch, v)).catch(report)
                      }
                      muted={channel?.muted ?? false}
                      onMute={(m) => api.setMute(ch, m).catch(report)}
                      peak={channel?.peak ?? 0}
                      effects={channel?.effects ?? input?.effects ?? []}
                      onEffects={() => setEffectsFor(ch)}
                    />
                  );
                })}
              </Stack>

              <OutputsCard status={status} report={report} />

              {summary.warnings.length > 0 && (
                <Alert severity="warning">{summary.warnings.join(" · ")}</Alert>
              )}
            </>
          )}
        </Stack>
      </Container>

      <SetupDialog
        open={setupOpen}
        initial={config}
        onClose={() => setSetupOpen(false)}
        onStarted={async (cfg) => {
          setSetupOpen(false);
          setConfig(cfg);
          setSummary(await api.summary().catch(() => null));
        }}
      />

      <EffectsDialog
        channel={effectsFor}
        title={effectsFor ? TITLES[effectsFor] : ""}
        onClose={() => setEffectsFor(null)}
      />

      <SettingsDialog
        open={settingsOpen}
        onClose={() => {
          setSettingsOpen(false);
          // The latency setting restarts the audio; show the new figures.
          api.summary().then((s) => s && setSummary(s)).catch(() => {});
        }}
      />

      <VoiceDialog open={voiceOpen} onClose={() => setVoiceOpen(false)} current={status?.voice ?? null} />

      <AppsDialog open={appsOpen} onClose={() => setAppsOpen(false)} inputs={summary?.inputs ?? []} />

      <SavePresetDialog
        open={saveOpen}
        onClose={() => setSaveOpen(false)}
        onSaved={(p) => {
          setSaveOpen(false);
          setNotice(`Saved preset "${p.name}". Pick it in Devices.`);
        }}
      />

      <Snackbar
        open={notice !== null}
        autoHideDuration={5000}
        onClose={() => setNotice(null)}
        anchorOrigin={{ vertical: "bottom", horizontal: "center" }}
      >
        <Alert severity="success" variant="filled" onClose={() => setNotice(null)}>
          {notice}
        </Alert>
      </Snackbar>

      <Snackbar
        open={error !== null}
        autoHideDuration={6000}
        onClose={() => setError(null)}
        anchorOrigin={{ vertical: "bottom", horizontal: "center" }}
      >
        <Alert severity="error" variant="filled" onClose={() => setError(null)} sx={{ maxWidth: 640 }}>
          {error}
        </Alert>
      </Snackbar>
    </Box>
  );
}
