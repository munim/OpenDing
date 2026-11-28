# Desktop Global Hotkeys, Wayland Portals & Quick Entry CLI

OpenDing Desktop provides a pre-warmed floating **Quick Entry HUD** that can be summoned from anywhere in under 50 ms via native global shortcuts, Wayland `xdg-desktop-portal` GlobalShortcuts, or the local `opending capture` IPC CLI (`<10 ms` Unix domain socket / Windows Named Pipe).

---

## Default Global Shortcuts

Shortcut bindings are stored atomically with `0600` permissions in `hotkeys.json` alongside `window-state.json` and can be customized in **Settings -> Keyboard**.

| Action | macOS Default | Windows / Linux Default | Portal Shortcut ID |
| --- | --- | --- | --- |
| Quick Entry | `Ctrl+Space` | `Ctrl+Space` | `opending-quick-entry` |
| Quick Entry with Context | `Ctrl+Alt+Space` (`Ctrl+Option+Space`) | `Ctrl+Alt+Shift+Space` | `opending-quick-entry-context` |

OpenDing validates new bindings against reserved OS and internal combinations and never crashes if a shortcut is already claimed or a Wayland portal is unavailable.

---

## Platform Setup

### macOS

- Native global shortcuts register directly through `tauri-plugin-global-shortcut` with zero external daemon.
- If `Ctrl+Space` conflicts with macOS Input Source switching, disable or rebind **Select the previous input source** in **System Settings -> Keyboard -> Keyboard Shortcuts -> Input Sources**, or pick another combo in OpenDing Settings.
- Grant **Accessibility** permission if you use Quick Entry with Context autofill from active browser/editor windows.

### Windows

- Native global shortcuts register via `tauri-plugin-global-shortcut`.
- Local CLI IPC uses a user-scoped Windows Named Pipe (overridable via `OPENDING_IPC_SOCKET`).

### Linux X11

- Native global shortcuts register directly over X11 via `tauri-plugin-global-shortcut`.
- On tiling X11 window managers such as **i3**, you can alternatively bind `opending capture` directly in your WM config (see below).

### Linux Wayland (`xdg-desktop-portal` GlobalShortcuts)

Wayland intentionally isolates applications from sniffing global keystrokes. OpenDing Desktop handles Wayland cleanly in two ways:

1. **Native Portal Registration**: On Wayland sessions running a portal backend that implements `org.freedesktop.portal.GlobalShortcuts` (KDE Plasma 5.27+/6, GNOME 48+, Hyprland `xdg-desktop-portal-hyprland`), OpenDing requests bindings for `opending-quick-entry` (`<Control>space`) and `opending-quick-entry-context` (`<Control><Alt><Shift>space`). Manage or rebind them in your desktop environment's Global Shortcuts settings.
2. **Compositor Keybinding + `opending capture`**: On compositors without `GlobalShortcuts` support (e.g., Sway, older GNOME, wlroots compositors), bind a compositor shortcut directly to `opending capture --autostart`. The CLI writes a single newline-delimited JSON command to the owner-only (`0600`) Unix socket at `$XDG_RUNTIME_DIR/opending.sock` (or `OPENDING_IPC_SOCKET`).

### Flatpak Portals

The Flatpak manifest (`deploy/flatpak/io.github.munim.OpenDing.yml`) requests only minimal sandbox permissions:

- `--socket=wayland` and `--socket=fallback-x11`
- `--share=network`, `--share=ipc`, `--device=dri`
- `--talk-name=org.freedesktop.portal.Desktop` (Wayland GlobalShortcuts & file dialogs)
- `--talk-name=org.freedesktop.Notifications`
- `--talk-name=org.freedesktop.secrets` (OS Secret Service credential storage)

Both `opending-desktop` and the `opending` CLI are bundled inside the Flatpak. When binding a host compositor shortcut to the Flatpak build, invoke:

```bash
flatpak run --command=opending io.github.munim.OpenDing capture --autostart
```

---

## Compositor & Window Manager Recipes

### GNOME (Settings -> Keyboard -> Custom Shortcuts)

1. Open **Settings -> Keyboard -> View and Customize Shortcuts -> Custom Shortcuts**.
2. Add a new shortcut:
   - **Name**: `OpenDing Quick Entry`
   - **Command**: `opending capture --autostart`
   - **Shortcut**: `Ctrl+Space` (or your preferred combo)

### KDE Plasma

- **Via Portal (recommended on Plasma 6)**: Approve the `opending-quick-entry` shortcut in **System Settings -> Keyboard -> Shortcuts -> OpenDing**.
- **Via Custom Command**: Add a new Command shortcut in **System Settings -> Keyboard -> Shortcuts -> Add New -> Command or Script** running `opending capture --autostart`.

### Hyprland (`~/.config/hypr/hyprland.conf`)

```ini
# Summon Quick Entry HUD (auto-launches desktop daemon in background if closed)
bind = CTRL, SPACE, exec, opending capture --autostart

# Optional: focus main OpenDing window
bind = CTRL SHIFT, O, exec, opending focus --autostart
```

### Sway (`~/.config/sway/config`)

```sway
bindsym Ctrl+space exec opending capture --autostart
bindsym Ctrl+Shift+o exec opending focus --autostart
```

### i3 (`~/.config/i3/config`)

```i3config
bindsym Ctrl+space exec --no-startup-id opending capture --autostart
bindsym Ctrl+Shift+o exec --no-startup-id opending focus --autostart
```

---

## Launcher Integrations (Raycast & Alfred)

### Raycast Script Command (macOS)

Save as `opending-quick-capture.sh` (`chmod +x`) and add its directory to **Raycast -> Extensions -> Script Commands**:

```bash
#!/bin/bash
# Required parameters:
# @raycast.schemaVersion 1
# @raycast.title OpenDing Quick Capture
# @raycast.mode compact
# @raycast.argument1 { "type": "text", "placeholder": "Task (supports #tag ~15m tomorrow)" }

opending capture --quick "$1" --autostart
```

To summon the interactive HUD instead of committing immediately, run `opending capture --autostart`.

### Alfred Workflow (macOS)

1. Create a **Keyword** trigger (e.g., `od`, argument required).
2. Connect it to a **Run Script** (`/bin/zsh`, with input as `argv`):
   ```zsh
   /usr/local/bin/opending capture --quick "$1" --autostart
   ```

---

## `opending capture` & `opending focus` CLI Reference

### Summon Interactive HUD or Focus Main Window

```bash
# Open pre-warmed Quick Entry HUD (auto-starts opending-desktop --background if closed)
opending capture --autostart

# Open HUD prefilled with title, notes, and source URL
opending capture --title "Review RFC 9110" --notes "Check section 15" --url "https://www.rfc-editor.org/rfc/rfc9110"

# Bring main desktop window to the foreground
opending focus --autostart
```

### Headless Direct Commit (`--quick`) with Remote HTTP Fallback

`--quick` commits directly to the local desktop daemon over IPC (offline-first). If the desktop daemon is not running and `--autostart` is not used, it automatically falls back to `POST /api/v1/inbox/capture` whenever `OPENDING_SERVER_URL` and `OPENDING_TOKEN` (or `--server-url` / `--token`) are provided:

```bash
opending capture --quick "Buy coffee beans #errands ~15m tomorrow"
opending capture --quick "Read paper" --url "https://arxiv.org/abs/2401.00001" --stay-in-inbox
```

### Flags & Environment Variables

| Flag / Env Var | Purpose |
| --- | --- |
| `--quick <TEXT>` | Commit task directly without opening HUD (supports shorthand tokens) |
| `--title <TITLE>` | Prefill HUD title (or override title in `--quick` mode) |
| `--notes <NOTES>` | Attach initial Markdown notes |
| `--url <URL>` | Attach validated `http://` or `https://` source URL (max 2,048 bytes) |
| `--stay-in-inbox` | Keep task in Inbox during `--quick` even if dates or `@project` appear |
| `--focus` | Focus and show the main desktop window instead of Quick Entry |
| `--autostart` | Launch `opending-desktop --background` and wait up to 3 s for IPC socket readiness |
| `--desktop-bin <BIN>` / `OPENDING_DESKTOP_BIN` | Override desktop binary spawned by `--autostart` |
| `--socket <PATH>` / `OPENDING_IPC_SOCKET` | Override local Unix socket or Windows Named Pipe path |
| `--server-url <URL>` / `OPENDING_SERVER_URL` | Remote server URL for `--quick` HTTP fallback |
| `--token <PAT>` / `OPENDING_TOKEN` | Personal Access Token (`capture_inbox` or `write_tasks`) for HTTP fallback |
