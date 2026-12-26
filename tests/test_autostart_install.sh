#!/usr/bin/env bash
# The only launched program is a synthetic executable in an isolated prefix.
# Cargo and systemctl are stubs; paths and config are disposable, not the real desktop.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
mkdir -p "$sandbox"/{src/{target/release,bin,config},tools}
src="$sandbox/src"
cp "$repo/install.sh" "$src/"
: > "$src/Cargo.toml"
printf '{}\n' > "$src/config/config.json"
cat > "$src/target/release/atlantis" <<'STUB'
#!/bin/sh
printf 'synthetic desktop entry launched\n' > "$MARKER"
STUB
printf '#!/bin/sh\nexit 0\n' > "$src/bin/atlantis-ctl"
for tool in dirname basename mkdir install ln cp cat; do
    ln -s "$(command -v "$tool")" "$sandbox/tools/$tool"
done
cat > "$sandbox/tools/cargo" <<'STUB'
#!/bin/sh
if [ "$1" = --version ]; then echo 'cargo fixture'; exit 0; fi
printf 'cargo %s\n' "$*" >> "$CALLS"
[ "$1" = build ]
STUB
cat > "$sandbox/tools/systemctl" <<'STUB'
#!/bin/sh
printf 'systemctl %s\n' "$*" >> "$CALLS"
STUB
chmod +x "$sandbox/tools/"{cargo,systemctl}

gio=$(command -v gio)
validator=$(command -v desktop-file-validate)

run_installer() {
    local home="$1" prefix="$2"; shift 2
    mkdir -p "$home"
    : > "$sandbox/calls"
    env -i HOME="$home" PREFIX="$prefix" PATH="$sandbox/tools" CALLS="$sandbox/calls" \
        "$BASH" "$src/install.sh" "$@" > "$sandbox/output" 2>&1
}

launch_fixture() {
    local home="$1" file="$2" marker="$sandbox/marker"
    rm -f -- "$marker"
    "$validator" "$file" >/dev/null 2>&1 || return 1
    # Prevent access to any real session bus and desktop config.
    env -i HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
        XDG_RUNTIME_DIR="$home/run" PATH=/usr/bin:/bin DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null \
        GIO_USE_VFS=local MARKER="$marker" "$gio" launch "$file" > "$sandbox/launch-output" 2>&1 || return 1
    for _ in {1..40}; do
        [[ -s "$marker" ]] && break
        sleep 0.05
    done
    [[ -f "$marker" ]] && grep -Fxq 'synthetic desktop entry launched' "$marker"
}

passed=0; failed=0
run_test() {
    local name="$1" body="$2"
    if "$body"; then echo "PASS $name"; passed=$((passed+1)); else echo "FAIL $name"; failed=$((failed+1)); fi
}
simple() {
    local home="$sandbox/simple-home"
    run_installer "$home" "$sandbox/simple-prefix" --no-systemd --autostart || return 1
    mkdir -p "$home/run"
    launch_fixture "$home" "$home/.config/autostart/atlantis.desktop"
}
space_and_percent() {
    local home="$sandbox/spaced-home"
    run_installer "$home" "$sandbox/install path 100%" --no-systemd --autostart || return 1
    mkdir -p "$home/run"
    launch_fixture "$home" "$home/.config/autostart/atlantis.desktop"
}
alternative() {
    local home="$sandbox/alternative-home"
    run_installer "$home" "$sandbox/alternative-prefix" --autostart || return 1
    [[ -f "$home/.config/autostart/atlantis.desktop" ]] && [[ ! -d "$home/.config/systemd" ]] && ! grep -q '^systemctl ' "$sandbox/calls"
}
conflict() {
    if run_installer "$sandbox/conflict-home" "$sandbox/conflict-prefix" --systemd --autostart; then return 1; fi
    [[ ! -s "$sandbox/calls" ]] && grep -q 'cannot be combined' "$sandbox/output"
}
relative() {
    if run_installer "$sandbox/relative-home" 'relative-fixture' --no-systemd --autostart; then return 1; fi
    [[ ! -s "$sandbox/calls" ]] && grep -q 'PREFIX must be absolute' "$sandbox/output"
}
unsupported() {
    for suffix in 'literal"quote' 'literal$variable' 'literal`command' 'literal\slash' $'literal\nline'; do
        if run_installer "$sandbox/unsupported-home" "$sandbox/$suffix" --no-systemd --autostart; then return 1; fi
        [[ ! -s "$sandbox/calls" ]] && grep -q 'unsupported autostart' "$sandbox/output" || return 1
    done
}
run_test 'simple desktop entry launches inert executable' simple
run_test 'spaced percent prefix launches inert executable' space_and_percent
run_test 'autostart alone does not also enable systemd' alternative
run_test 'explicit incompatible startup flags fail before build' conflict
run_test 'relative prefix fails before build' relative
run_test 'unsupported autostart quote/control/escape characters fail before build' unsupported
echo "$passed passed, $failed failed"
[[ "$failed" -eq 0 ]]
