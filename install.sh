#!/usr/bin/env bash
# Atlantis — Reversible Turnkey Installer
# Usage:
#   ./install.sh [OPTIONS]
#   ./uninstall.sh [--purge]
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
CONFIG_DIR="$HOME/.config/atlantis"
STATE_DIR="$HOME/.local/state"
CACHE_DIR="$HOME/.cache/atlantis"
AUTOSTART_DIR="$HOME/.config/autostart"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"
BACKUP_ROOT="$STATE_DIR/atlantis-backup"
BACKUP_INITIAL="$BACKUP_ROOT/initial"
BACKUP_DIR="$BACKUP_ROOT/latest"

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ -d "$REPO_DIR/.git" ] || [ -f "$REPO_DIR/Cargo.toml" ]; then
    cd "$REPO_DIR"
    LOCAL_BUILD=true
else
    LOCAL_BUILD=false
fi

DRY_RUN=false
CHECK_ONLY=false
SHOW_STATUS=false
INSTALL_SYSTEMD=true
INSTALL_AUTOSTART=false
DISABLE_CONFLICTS=false
DO_UNINSTALL=false
DO_PURGE=false
INSTALL_DEPS=false
BRANCH="${ATLANTIS_BRANCH:-design/glass-contrast}"

show_help() {
    cat << EOF
Atlantis — Liquid Glass Desktop Shell Installer (100% Reversible)

Usage: $(basename "$0") [OPTIONS]

Install Options:
  --deps               Install system dependencies via pacman/dnf/apt/xbps
  --check              Verify prerequisites without modifying the system
  --dry-run            Preview every planned action without touching any file
  --no-systemd         Skip installing/enabling atlantis.service
  --autostart          Install XDG autostart desktop entry (atlantis.desktop)
  --disable-conflicts  Stop & record conflicting bar/notif services so --uninstall restores them

Revert & Inspect Options:
  --status             Show install state and backup snapshot info
  --uninstall          Stop Atlantis, remove installed files, and restore pre-install snapshot
  --purge              With --uninstall, also remove ~/.config/atlantis, cache, and backups
  -h, --help           Show this help message

Environment Variables:
  PREFIX               Installation prefix (default: \$HOME/.local)
  ATLANTIS_BRANCH      Git branch for remote install (default: design/glass-contrast)
EOF
}

for arg in "$@"; do
    case "$arg" in
        --deps) INSTALL_DEPS=true ;;
        --check) CHECK_ONLY=true ;;
        --dry-run) DRY_RUN=true ;;
        --status) SHOW_STATUS=true ;;
        --no-systemd) INSTALL_SYSTEMD=false ;;
        --autostart) INSTALL_AUTOSTART=true ;;
        --disable-conflicts) DISABLE_CONFLICTS=true ;;
        --uninstall|uninstall) DO_UNINSTALL=true ;;
        --purge) DO_PURGE=true ;;
        -h|--help) show_help; exit 0 ;;
        *)
            echo "ERROR: Unknown option '$arg'" >&2
            echo "Run '$(basename "$0") --help' for usage." >&2
            exit 1
            ;;
    esac
done

show_status() {
    echo "==> Atlantis Installation Status"
    if [ -x "$BIN_DIR/atlantis" ]; then
        echo "  Binary:   $BIN_DIR/atlantis ($("$BIN_DIR/atlantis" --version 2>/dev/null || echo 'installed'))"
    else
        echo "  Binary:   not installed in $BIN_DIR"
    fi
    if systemctl --user is-active --quiet atlantis.service 2>/dev/null; then
        echo "  Service:  active (atlantis.service)"
    elif [ -f "$SYSTEMD_USER_DIR/atlantis.service" ]; then
        echo "  Service:  installed (inactive)"
    else
        echo "  Service:  not installed"
    fi
    local active_snap="$BACKUP_DIR"
    if [ -f "$BACKUP_INITIAL/manifest.txt" ]; then
        active_snap="$BACKUP_INITIAL"
    fi
    if [ -f "$active_snap/manifest.txt" ]; then
        echo "  Snapshot: $active_snap ($(cat "$active_snap/timestamp.txt" 2>/dev/null || echo 'saved'))"
        echo "  Revert:   ./uninstall.sh   (or ./install.sh --uninstall)"
    else
        echo "  Snapshot: none saved yet"
    fi
}

backup_before_write() {
    local target="$1"
    if [ -e "$target" ] || [ -L "$target" ]; then
        local rel="${target#/}"
        local dest="$BACKUP_DIR/files/$rel"
        mkdir -p "$(dirname "$dest")"
        cp -a "$target" "$dest"
        echo "RESTORE|$target" >> "$BACKUP_DIR/manifest.txt"
    else
        echo "REMOVE|$target" >> "$BACKUP_DIR/manifest.txt"
    fi
}

begin_snapshot() {
    if [ "$DRY_RUN" = true ]; then
        return 0
    fi
    local ts
    ts="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    local prev="$BACKUP_ROOT/snapshot-$ts"
    mkdir -p "$prev/files"
    rm -f "$BACKUP_ROOT/latest"
    ln -sfn "$prev" "$BACKUP_DIR"
    if [ ! -e "$BACKUP_INITIAL" ]; then
        ln -sfn "$prev" "$BACKUP_INITIAL"
    fi
    echo "$ts" > "$BACKUP_DIR/timestamp.txt"
    : > "$BACKUP_DIR/manifest.txt"
    : > "$BACKUP_DIR/disabled_services.txt"
    echo "==> Saving pre-install snapshot to $prev"
}

restore_snapshot() {
    local restored=0
    local removed=0
    local snap="$BACKUP_DIR"
    if [ -f "$BACKUP_INITIAL/manifest.txt" ]; then
        snap="$BACKUP_INITIAL"
    fi
    if [ -f "$snap/manifest.txt" ]; then
        echo "==> Restoring pre-install snapshot from $snap..."
        while IFS='|' read -r action target; do
            [ -n "$target" ] || continue
            if [ "$action" = "RESTORE" ]; then
                local rel="${target#/}"
                local src="$snap/files/$rel"
                if [ -e "$src" ] || [ -L "$src" ]; then
                    mkdir -p "$(dirname "$target")"
                    rm -rf "$target"
                    cp -a "$src" "$target"
                    restored=$((restored + 1))
                fi
            elif [ "$action" = "REMOVE" ]; then
                if [ -e "$target" ] || [ -L "$target" ]; then
                    rm -f "$target"
                    removed=$((removed + 1))
                fi
            fi
        done < "$snap/manifest.txt"
    else
        echo "==> No pre-install snapshot found; removing standard Atlantis paths..."
    fi

    # Always ensure known installed binaries/units are gone if no backup restored them
    for f in \
        "$SYSTEMD_USER_DIR/atlantis.service" \
        "$SYSTEMD_USER_DIR/liquid-shell.service" \
        "$BIN_DIR/atlantis" \
        "$BIN_DIR/liquid-shell" \
        "$BIN_DIR/atlantis-tray.py" \
        "$BIN_DIR/atlantis-ctl" \
        "$BIN_DIR/island-ctl" \
        "$AUTOSTART_DIR/atlantis.desktop" \
        "$AUTOSTART_DIR/liquid-shell.desktop"; do
        if [ -f "$snap/manifest.txt" ] && grep -q "^RESTORE|$f$" "$snap/manifest.txt"; then
            continue
        fi
        if [ -e "$f" ] || [ -L "$f" ]; then
            rm -f "$f"
            removed=$((removed + 1))
        fi
    done

    # Re-enable any conflicting services disabled during install
    if [ -f "$snap/disabled_services.txt" ]; then
        while read -r svc; do
            [ -n "$svc" ] || continue
            echo "  [RESTORE] re-enabling $svc"
            systemctl --user enable --now "$svc" 2>/dev/null || true
        done < "$snap/disabled_services.txt"
    fi

    # Drop empty config dir if uninstall removed a newly created default config
    rmdir "$CONFIG_DIR" 2>/dev/null || true

    echo "==> Restored $restored file(s), removed $removed file(s)."
}

if [ "$SHOW_STATUS" = true ]; then
    show_status
    exit 0
fi

if [ "$DO_UNINSTALL" = true ]; then
    echo "==> Reverting Atlantis installation..."
    if command -v systemctl &>/dev/null; then
        systemctl --user stop atlantis.service liquid-shell.service 2>/dev/null || true
        systemctl --user disable atlantis.service liquid-shell.service 2>/dev/null || true
    fi
    pkill -x atlantis 2>/dev/null || true
    pkill -x liquid-shell 2>/dev/null || true
    pkill -f "[a]tlantis-tray.py" 2>/dev/null || true

    restore_snapshot
    if command -v systemctl &>/dev/null; then
        systemctl --user daemon-reload 2>/dev/null || true
    fi

    if [ "$DO_PURGE" = true ]; then
        rm -rf "$CONFIG_DIR" "$CACHE_DIR" "$BACKUP_ROOT"
        rm -f "$STATE_DIR/atlantis_notifs.json" \
              "$STATE_DIR/atlantis_tray.json" \
              "$STATE_DIR/atlantis_weather.txt"
        echo "==> Purged config, cache, tray/notif/weather state, and backups."
        echo "==> Note: $STATE_DIR/todos.json was preserved."
    else
        echo "==> Snapshot reverted (any pre-existing config kept; pass --purge to also clear cache/state/backups)."
    fi
    echo "==> Done. System reverted cleanly."
    exit 0
fi

install_dependencies() {
    echo "==> Detecting system package manager..."
    if command -v pacman &>/dev/null; then
        sudo pacman -S --needed --noconfirm \
            rust git curl ffmpeg wayland wayland-protocols libxkbcommon pam \
            vulkan-icd-loader playerctl wireplumber brightnessctl btop \
            wl-clipboard grim slurp cliphist python python-dbus python-gobject
    elif command -v dnf &>/dev/null; then
        sudo dnf install -y \
            rust cargo git curl ffmpeg wayland-devel wayland-protocols-devel \
            libxkbcommon-devel pam-devel vulkan-loader playerctl wireplumber \
            brightnessctl btop wl-clipboard grim slurp python3 python3-dbus python3-gobject
    elif command -v apt-get &>/dev/null; then
        sudo apt-get update
        sudo apt-get install -y \
            rustc cargo git curl ffmpeg libwayland-dev wayland-protocols \
            libxkbcommon-dev libpam0g-dev libvulkan1 playerctl wireplumber \
            brightnessctl btop wl-clipboard grim slurp python3 python3-dbus python3-gi
    elif command -v xbps-install &>/dev/null; then
        sudo xbps-install -Sy \
            rust cargo git curl ffmpeg wayland-devel wayland-protocols \
            libxkbcommon-devel pam-devel vulkan-loader playerctl wireplumber \
            brightnessctl btop wl-clipboard grim slurp python3 python3-dbus python3-gobject
    else
        echo "==> Package manager not recognized. Install manually:"
        echo "    rust/cargo, wayland, wayland-protocols, libxkbcommon, libpam-dev, playerctl, wireplumber, brightnessctl, python-dbus, python-gobject"
    fi
}

if [ "$INSTALL_DEPS" = true ]; then
    install_dependencies
fi

check_prerequisites() {
    local missing=0
    echo "==> Checking prerequisites..."
    if command -v cargo &>/dev/null; then
        echo "  [OK] cargo: $(cargo --version)"
    else
        echo "  [FAIL] cargo missing (install via https://rustup.rs)" >&2
        missing=$((missing + 1))
    fi
    if [ -f /usr/include/security/pam_appl.h ]; then
        echo "  [OK] libpam headers: present (native lock screen supported)"
    else
        echo "  [FAIL] libpam headers missing (install pam / libpam0g-dev / pam-devel)" >&2
        missing=$((missing + 1))
    fi
    for tool in wpctl playerctl brightnessctl wl-copy grim slurp python3; do
        if command -v "$tool" &>/dev/null; then
            echo "  [OK] $tool"
        else
            echo "  [WARN] $tool not found (optional feature degraded)" >&2
        fi
    done
    [ "$missing" -eq 0 ]
}

if [ "$CHECK_ONLY" = true ]; then
    check_prerequisites
    echo "==> All required prerequisites satisfied."
    exit 0
fi

if [ "$DRY_RUN" = true ]; then
    echo "==> [DRY-RUN] Simulating Atlantis installation (no files modified)..."
    check_prerequisites || true
    echo "  Snapshot:  $BACKUP_ROOT/snapshot-<timestamp> (tracks every overwritten/created file)"
    echo "  Binaries:  $BIN_DIR/{atlantis,liquid-shell,atlantis-tray.py,atlantis-ctl,island-ctl}"
    echo "  Config:    $CONFIG_DIR/config.json (created only if absent)"
    if [ "$INSTALL_SYSTEMD" = true ]; then
        echo "  Systemd:   $SYSTEMD_USER_DIR/atlantis.service (portable, inherits live WAYLAND_DISPLAY)"
    fi
    if [ "$DISABLE_CONFLICTS" = true ]; then
        echo "  Conflicts: will stop/disable active waybar/swaync/mako/dunst user units and record them"
    fi
    echo "  Revert:    ./uninstall.sh (restores every backed-up file and re-enables stopped services)"
    exit 0
fi

check_prerequisites

if [ "$LOCAL_BUILD" = false ]; then
    BUILD_TEMP="$(mktemp -d)"
    trap 'rm -rf "$BUILD_TEMP"' EXIT
    echo "==> Cloning Atlantis ($BRANCH)..."
    git clone --depth 1 -b "$BRANCH" https://github.com/ziuus/atlantis.git "$BUILD_TEMP"
    cd "$BUILD_TEMP"
fi

echo "==> Building Atlantis (release profile)..."
cargo build --release --bin atlantis

begin_snapshot

# Optionally stop & record conflicting bar/notification user units
if [ "$DISABLE_CONFLICTS" = true ] && command -v systemctl &>/dev/null; then
    for svc in waybar.service swaync.service mako.service dunst.service; do
        if systemctl --user is-active --quiet "$svc" 2>/dev/null || systemctl --user is-enabled --quiet "$svc" 2>/dev/null; then
            echo "==> Disabling conflicting service: $svc (recorded for --uninstall restore)"
            echo "$svc" >> "$BACKUP_DIR/disabled_services.txt"
            systemctl --user stop "$svc" 2>/dev/null || true
            systemctl --user disable "$svc" 2>/dev/null || true
        fi
    done
fi

echo "==> Installing binaries to $BIN_DIR..."
mkdir -p "$BIN_DIR"
for dest in \
    "$BIN_DIR/atlantis" \
    "$BIN_DIR/liquid-shell" \
    "$BIN_DIR/atlantis-tray.py" \
    "$BIN_DIR/atlantis-ctl" \
    "$BIN_DIR/island-ctl"; do
    backup_before_write "$dest"
done

install -Dm755 "target/release/atlantis" "$BIN_DIR/atlantis"
ln -sf atlantis "$BIN_DIR/liquid-shell"
if [ -f "scripts/atlantis-tray.py" ]; then
    install -Dm755 "scripts/atlantis-tray.py" "$BIN_DIR/atlantis-tray.py"
fi
if [ -f "bin/atlantis-ctl" ]; then
    install -Dm755 "bin/atlantis-ctl" "$BIN_DIR/atlantis-ctl"
    ln -sf atlantis-ctl "$BIN_DIR/island-ctl"
fi

echo "==> Ensuring configuration at $CONFIG_DIR..."
mkdir -p "$CONFIG_DIR"
if [ ! -f "$CONFIG_DIR/config.json" ]; then
    backup_before_write "$CONFIG_DIR/config.json"
    if [ -f "$HOME/.config/liquid-glass/config.json" ]; then
        cp "$HOME/.config/liquid-glass/config.json" "$CONFIG_DIR/config.json"
        echo "==> Migrated existing config from ~/.config/liquid-glass/config.json"
    elif [ -f "config/config.json" ]; then
        cp "config/config.json" "$CONFIG_DIR/config.json"
        echo "==> Created default config at $CONFIG_DIR/config.json"
    fi
fi

if [ "$INSTALL_SYSTEMD" = true ]; then
    echo "==> Installing portable systemd user service..."
    mkdir -p "$SYSTEMD_USER_DIR"
    backup_before_write "$SYSTEMD_USER_DIR/atlantis.service"
    backup_before_write "$SYSTEMD_USER_DIR/liquid-shell.service"
    cat << EOF > "$SYSTEMD_USER_DIR/atlantis.service"
[Unit]
Description=Atlantis — Liquid Glass Wayland Desktop Shell
PartOf=graphical-session.target
After=graphical-session.target

[Service]
Type=simple
KillMode=process
ExecStart=$BIN_DIR/atlantis
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
EOF
    ln -sf atlantis.service "$SYSTEMD_USER_DIR/liquid-shell.service"
    systemctl --user daemon-reload
    systemctl --user enable --now atlantis.service
    echo "==> Active: atlantis.service"
fi

if [ "$INSTALL_AUTOSTART" = true ]; then
    mkdir -p "$AUTOSTART_DIR"
    backup_before_write "$AUTOSTART_DIR/atlantis.desktop"
    cat << EOF > "$AUTOSTART_DIR/atlantis.desktop"
[Desktop Entry]
Type=Application
Name=Atlantis
Comment=Liquid Glass desktop shell for Wayland
Exec=$BIN_DIR/atlantis
Terminal=false
Categories=Utility;System;
EOF
fi

echo ""
echo "==> Atlantis installed cleanly!"
echo "    Open Settings: click the gear in Control Center (or run: atlantis settings)"
echo "    Check status:  ./install.sh --status"
echo "    Revert 100%:   ./uninstall.sh   (add --purge to remove config/cache too)"
