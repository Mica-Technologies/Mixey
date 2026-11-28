# Windows test helpers

Small PowerShell scripts for checking the desktop app without a person at the mouse.

> These open a real window that takes focus. On a machine someone is using (for example while
> they play a game), ask before running them.

| Script | What it does |
|---|---|
| `capture-window.ps1 -ProcessId <pid> -OutFile <png>` | Screenshots a process's main window, including WebView2 content. |
| `click-button.ps1 -ProcessId <pid> -Name <label>` | Presses a button (or clickable chip) by its accessible name, through UI Automation. |
| `set-text.ps1 -ProcessId <pid> -Label <label> -Text <text>` | Types into a text field found by its label. |

Typical check of the app's real audio path, without making any sound:

```powershell
# 1. A session with every mix muted, in the app's config folder.
$cfg = "$env:APPDATA\com.micatechnologies.mixey"
New-Item -ItemType Directory -Force $cfg | Out-Null
Set-Content "$cfg\session.toml" @"
muted = true
[inputs]
mic = "default"
[outputs]
personal = "Headphones"
"@

# 2. Launch, press Start, look at it.
$p = Start-Process target\debug\mixey-app.exe -PassThru
Start-Sleep 7
tools\windows\click-button.ps1 -ProcessId $p.Id -Name Start
tools\windows\capture-window.ps1 -ProcessId $p.Id -OutFile app.png

# 3. Clean up: stop by PID (closing the window only hides it to the tray).
tools\windows\click-button.ps1 -ProcessId $p.Id -Name Stop
Stop-Process -Id $p.Id
Remove-Item "$cfg\session.toml"
```

Notes:

- The app reads `session.toml` from `%APPDATA%\com.micatechnologies.mixey`; do not leave a test
  session there on a machine someone uses.
- MUI prefixes icon buttons' accessible names with a zero-width space; `click-button.ps1`
  ignores it.
- For layout work without real audio, run `pnpm -C ui dev` and open
  `http://127.0.0.1:1420/?demo` in a browser: outside Tauri the UI uses a mock backend
  (`ui/src/mock.ts`).
