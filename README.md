<div align="center">

# 🔱 Atlantis

### Turnkey Physical Optical Glass Desktop Environment for Wayland

> **Cross-Platform Editions**: [Linux / Wayland (`atlantis`)](https://github.com/ziuus/atlantis) · [Windows 10/11 (`atlantis-win`)](https://github.com/ziuus/atlantis-win) · [Core Engine (`liquid-glass`)](https://github.com/ziuus/liquid-glass)

[![Wayland](https://img.shields.io/badge/Wayland-Layer--Shell-2B3A42?style=flat-square&logo=linux)](https://wayland.freedesktop.org)
[![Engine](https://img.shields.io/badge/Engine-Liquid--Glass-blue?style=flat-square)](https://github.com/ziuus/liquid-glass)
[![CI](https://img.shields.io/github/actions/workflow/status/ziuus/atlantis/ci-release.yml?style=flat-square&label=CI)](https://github.com/ziuus/atlantis/actions)
[![License](https://img.shields.io/badge/License-MIT-black?style=flat-square)](LICENSE)

<br />

<img src="assets/showcase-video.gif" alt="Atlantis Interactive Desktop Showcase" width="100%" />

<br />

*Complete physical optical glass desktop suite with Snell refraction, Cauchy chromatic dispersion, tactile spring kinetics, and dynamic ambient lighting.*

<br />

</div>

---

## 🔮 Components

1. **Left-Edge Dashboard & Tools Hub (`clock`)**:
   - Symmetrical left-edge partner to the right-edge Tasks & Agenda hub (`Anchor::LEFT`, vertically centered) — leaving the top-left corner clean and uncluttered.
   - Single-surface, zero-lag expanding 2-tab glass drawer (`Overview` | `Tools`):
     - **Overview**: greeting & uptime, 3-column floating CPU/RAM/BAT telemetry, real month calendar grid, and 4 quick-launch pills.
     - **Tools**: 2×2 utilities (`Screenshot`, `Record`, `Clipboard`, `Wallpaper`), segmented `Theme` & `Glass` selectors, `Eco Mode` / `Hover FX` toggles, and `Ripple` / `Session` actions.

3. **Liquid Dynamic Island (`island`)**:
   - Top-center capsule with fluid RK4 spring physics for **System Overview** (floating telemetry with live workspace switcher), **Notifications** (with Do Not Disturb sync), and **Interactive Media Player** (vinyl disc, scrub bar, playback controls, PipeWire sink switching).

4. **Top-Right Control Center (`right_cc`)**:
   - Minimal double-toggle + Wi-Fi pill expanding into standalone quick toggles, thin glass rail Volume & Brightness sliders, utilities (`Record`, `Shot`, `Clip`), and Power menu trigger.

5. **Right-Edge Tasks & Agenda Hub (`todo`)**:
   - Docked along the right screen edge expanding leftward with daily auto-resetting tasks, keyboard-focused inline editing, slide-to-delete, and ICS calendar sync.

6. **Standalone Session Menu (`power_menu`)**:
   - Centered Liquid Glass overlay for `Lock`, `Sleep`, `Logout`, `Reboot`, and `Power Off`.

7. **Floating OSD HUD (`osd`)**:
   - Click-through bottom capsule displaying smooth Volume, Mute, and Brightness feedback from Control Center or IPC.

8. **Center Hero Clock (`center_clock`)**:
   - Giant 3D Liquid Glass numerals rendered via pure physical Snell refraction with adaptive per-pixel optical contrast.

9. **Liquid Glass App Dock (`dock`)**:
   - Bottom-floating glass dock featuring pre-rendered **96×96 sculpted squircle icons** in three configurable styles: vibrant full-color (`color`, default), translucent Liquid Glass (`glass`), or original third-party XDG icons (`app`). Switch live via `atlantis dock-icons <color|glass|app|cycle>` or set `"dock": { "icon_style": "color" }` in `~/.config/atlantis/config.json`.

10. **Smart Launcher (`launcher`)**:
    - App search, calculator, inline **Clipboard History** (`>clip` via `cliphist`), and **Wallpaper Picker** (`>wall` via `awww`/`swww`/`hyprpaper`).

---

## 🚀 Turnkey Installation (100% Reversible)

Every file Atlantis overwrites is backed up to `~/.local/state/atlantis-backup/` (`initial` symlink preserved across upgrades) so you can revert byte-for-byte at any time.

### From Source (Recommended)

```bash
git clone -b design/glass-contrast https://github.com/ziuus/atlantis.git
cd atlantis
./install.sh --dry-run            # Preview every planned change
./install.sh --deps               # Install system deps + build + enable atlantis.service
./install.sh --disable-conflicts  # Optional: stop waybar/swaync/mako/dunst (restored on uninstall)
```

### Status & Exact Revert

```bash
./install.sh --status    # Check binary, systemd unit, and snapshot state
./uninstall.sh           # Stop Atlantis, restore snapshot & re-enable stopped services
./uninstall.sh --purge   # Same, plus remove config, cache, state, and backups (keeps todos.json)
```

### Preview and prerequisite checks (read-only)

```bash
./install.sh --check                 # Check required tools; no installs
./install.sh --dry-run --deps        # Preview, without installing packages
./install.sh --dry-run --autostart   # Include planned autostart entry
./install.sh --dry-run --uninstall   # Preview removal; no process/service/file changes
```

Use `--deps` without a read-only flag only when you intend to install system packages. `--uninstall` cannot be combined with `--deps` or `--check`.

### Arch Linux (PKGBUILD)

```bash
cd atlantis
makepkg -si
```

The package installs its user service at `/usr/lib/systemd/user/atlantis.service` with the executable at `/usr/bin/atlantis`. The source installer generates a service for the chosen absolute `PREFIX` instead. Spaces and percent characters are supported in that path; paths with quotes, backslashes, or control characters cannot be used for systemd installation.

Atlantis uses the compositor's current Wayland display, not a fixed socket name. The source installer imports `WAYLAND_DISPLAY` (and `HYPRLAND_INSTANCE_SIGNATURE` when set), then requests a service start only from a Wayland session. A headless installation enables the service without immediately starting it. If your compositor does not populate the systemd user manager's environment automatically, run from a terminal in the active Wayland session:

```bash
systemctl --user import-environment WAYLAND_DISPLAY
# On Hyprland only, if this variable is set:
systemctl --user import-environment HYPRLAND_INSTANCE_SIGNATURE
systemctl --user enable --now atlantis.service
```

Use `./install.sh --no-systemd` if your desktop starts Atlantis through its own compositor configuration. No universal compositor or GPU compatibility is implied by successful unit generation.

---

## 🎮 CLI Control (`atlantis-ctl`)

Control the desktop from your keyboard shortcuts, Hyprland binds, or terminal:

```bash
# Navigation & Modes
atlantis-ctl toggle           # Toggle island visibility
atlantis-ctl music            # Jump directly to Music player
atlantis-ctl system           # Jump to System Overview
atlantis-ctl apps             # Jump to Quick Access app drawer
atlantis-ctl power            # Jump to Power menu

# Hardware HUD & Audio
atlantis-ctl volume-up        # Increase volume & trigger glass HUD
atlantis-ctl volume-down      # Decrease volume & trigger glass HUD
atlantis-ctl volume 70        # Set volume to exact percentage
atlantis-ctl mute             # Toggle mute state
atlantis-ctl sink             # Switch audio output device
atlantis-ctl brightness-up    # Increase display brightness
atlantis-ctl brightness-down  # Decrease display brightness

# Utilities & OSD
atlantis clipboard            # Open Launcher directly in clipboard history (>clip)
atlantis wallpaper            # Open Launcher directly in wallpaper picker (>wall)
atlantis record               # Toggle screen recording (wf-recorder)
atlantis osd vol 70           # Trigger bottom glass OSD (vol | mute | bright <0..100>)
atlantis dock-icons cycle     # Switch Dock icons (color | glass | app | cycle)
atlantis edges toggle         # Move Left Hub & Tasks (middle | bottom | toggle)
atlantis settings             # Open in-shell Liquid Glass Settings panel
atlantis tray                 # Open live StatusNotifierItem tray apps (>tray)
atlantis notifs               # Open persistent Notification History (>notif)
atlantis windows              # Open live Window Switcher (>win) across workspaces

# Aesthetics & Theme
atlantis-ctl theme cycle      # Cycle Auto -> Dark -> Light
atlantis-ctl style cycle      # Cycle Liquid Glass -> Frost -> Solid
```

---

## 🗺️ Roadmap

- **System Settings App (Future)**: Full native OS settings suite (`Settings`) covering Displays, Network, Bluetooth, Audio, Input, Power, and Users — keeping **`Manage Atlantis`** dedicated to shell appearance and controls.
- **Depth-Based Hero Clock (Future)**: Foreground subject segmentation / depth-mask layering (iOS/macOS Lock Screen style) so mountains, trees, or wallpaper subjects cleanly overlap the giant Liquid Glass time.
- **Visual Workspace & Windows Overview (Future)**: Debian / GNOME Activities-style full-screen visual overview with live window thumbnails, workspace strip, and drag-to-workspace (lightweight keyboard `>win` switcher is already live).
- **Shipped Milestones**: Pure Liquid Glass optical engine, symmetrical Left Hub & Right Tasks (`middle`/`bottom`), standalone Control Center with live Wi-Fi/BT pickers, `PanelLayout` (`unified`/`fragmented`) & `SubGlassMode` (`flat`/`glass`), Settings Studio, inline top-right Liquid Glass System Tray strip, native `ext-session-lock-v1` PAM lock screen, async weather + synced MPRIS lyrics, and a 10-widget `atlantis-win` parity shell.

---

## ⚙️ Core Engine

Atlantis is built on the **Liquid Glass Physical Rendering Engine**:
- **Repository**: [https://github.com/ziuus/liquid-glass](https://github.com/ziuus/liquid-glass)
- Pure Rust, headless WGPU + WGSL physical optical rendering pipeline with RK4 spring physics.
