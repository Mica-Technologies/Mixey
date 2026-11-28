import { useState } from "react";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import ClearRounded from "@mui/icons-material/ClearRounded";

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "ShiftLeft",
  "ShiftRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
]);

/** "Ctrl+Shift+KeyV" -> "Ctrl+Shift+V", for display. */
export function prettyShortcut(s: string | null): string {
  if (!s) return "";
  return s
    .split("+")
    .map((part) => part.replace(/^Key(?=[A-Z]$)/, "").replace(/^Digit(?=\d$)/, ""))
    .join(" + ");
}

/** Turns a key press into a shortcut string the backend understands, or null if incomplete. */
export function shortcutFromEvent(e: {
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}): string | null {
  if (MODIFIER_CODES.has(e.code)) return null;
  const mods = [
    e.ctrlKey && "Ctrl",
    e.altKey && "Alt",
    e.shiftKey && "Shift",
    e.metaKey && "Super",
  ].filter(Boolean) as string[];
  const isFunctionKey = /^F([1-9]|1\d|2[0-4])$/.test(e.code);
  // Plain keys would fire while typing or playing; require a modifier unless it is an F-key.
  if (mods.length === 0 && !isFunctionKey) return null;
  return [...mods, e.code].join("+");
}

interface Props {
  label: string;
  value: string | null;
  onChange: (value: string | null) => void;
  helperText?: string;
}

/** Click, then press a key combination. Backspace clears it; Escape cancels. */
export default function ShortcutField({ label, value, onChange, helperText }: Props) {
  const [recording, setRecording] = useState(false);
  return (
    <TextField
      fullWidth
      size="small"
      label={label}
      value={recording ? "Press a key combination…" : prettyShortcut(value) || "Not set"}
      helperText={helperText ?? "Click, then press keys, for example Ctrl + Shift + V or F8."}
      onFocus={() => setRecording(true)}
      onBlur={() => setRecording(false)}
      onKeyDown={(e) => {
        if (e.key === "Tab") return;
        e.preventDefault();
        if (e.key === "Escape") {
          (e.target as HTMLElement).blur();
          return;
        }
        if (e.key === "Backspace" || e.key === "Delete") {
          onChange(null);
          (e.target as HTMLElement).blur();
          return;
        }
        const shortcut = shortcutFromEvent(e);
        if (shortcut) {
          onChange(shortcut);
          (e.target as HTMLElement).blur();
        }
      }}
      slotProps={{
        input: {
          readOnly: true,
          endAdornment: value ? (
            <InputAdornment position="end">
              <Tooltip title={`Clear ${label}`}>
                <IconButton aria-label={`Clear ${label}`} size="small" onClick={() => onChange(null)}>
                  <ClearRounded fontSize="small" />
                </IconButton>
              </Tooltip>
            </InputAdornment>
          ) : undefined,
        },
      }}
    />
  );
}
