#!/usr/bin/env bash
# Verify package and installer service generation without installing to a real
# HOME, running a compositor, invoking systemd, or building Atlantis.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
mkdir -p "$sandbox"/{src/atlantis/{target/release,bin,config,systemd},tools,pkg}
fixture="$sandbox/src/atlantis"
cp "$repo/install.sh" "$repo/PKGBUILD" "$fixture/"
cp "$repo"/systemd/*.service "$fixture/systemd/"
: > "$fixture/Cargo.toml"
printf '#!/bin/sh\nexit 0\n' > "$fixture/target/release/atlantis"
printf '#!/bin/sh\nexit 0\n' > "$fixture/bin/atlantis-ctl"
printf '{}\n' > "$fixture/config/config.json"

# Only explicitly allowed filesystem commands, and fake cargo/systemctl, are on PATH.
for tool in dirname basename mkdir install ln cp cat; do
    ln -s "$(command -v "$tool")" "$sandbox/tools/$tool"
done
cat > "$sandbox/tools/cargo" <<'STUB'
#!/bin/sh
if [ "$1" = --version ]; then
    echo 'cargo fixture'
elif [ "$1" = build ]; then
    printf 'cargo %s\n' "$*" >> "$CALLS"
else
    exit 1
fi
STUB
cat > "$sandbox/tools/systemctl" <<'STUB'
#!/bin/sh
printf 'systemctl %s\n' "$*" >> "$CALLS"
if [ "$2" = import-environment ]; then
    printf 'session-display=%s\n' "$WAYLAND_DISPLAY" >> "$CALLS"
fi
STUB
chmod +x "$sandbox/tools/"{cargo,systemctl}

passed=0
failed=0
run_test() {
    local label="$1" function="$2"
    if "$function"; then
        printf 'PASS %s\n' "$label"
        passed=$((passed+1))
    else
        printf 'FAIL %s\n' "$label"
        failed=$((failed+1))
    fi
}
unit_is_portable() {
    local unit="$1"
    [[ -f "$unit" ]] && grep -Fq 'ConditionEnvironment=WAYLAND_DISPLAY' "$unit" \
        && ! grep -Eq 'Environment=WAYLAND_DISPLAY=|/home/zius/' "$unit"
}
test_package() {
    # Call only package(), whose writes are contained in the staging root.
    (set -e; srcdir="$sandbox/src"; pkgdir="$sandbox/pkg"; source "$fixture/PKGBUILD"; package) || return 1
    local unit="$sandbox/pkg/usr/lib/systemd/user/atlantis.service"
    unit_is_portable "$unit" && grep -Fxq 'ExecStart=/usr/bin/atlantis' "$unit" \
        && [[ -x "$sandbox/pkg/usr/bin/atlantis" ]]
}
run_installer() {
    local home="$1" prefix="$2" display="$3" signature="$4"
    shift 4
    mkdir -p "$home"
    : > "$sandbox/calls"
    env -i HOME="$home" PREFIX="$prefix" PATH="$sandbox/tools" CALLS="$sandbox/calls" \
        WAYLAND_DISPLAY="$display" HYPRLAND_INSTANCE_SIGNATURE="$signature" \
        "$BASH" "$fixture/install.sh" "$@" > "$sandbox/output" 2>&1
}
test_wayland_session() {
    local home="$sandbox/home one" prefix="$sandbox/install path"
    run_installer "$home" "$prefix" 'wayland-7' 'fixture-compositor' || return 1
    local unit="$home/.config/systemd/user/atlantis.service"
    unit_is_portable "$unit" && grep -Fxq "ExecStart=\"$prefix/bin/atlantis\"" "$unit" \
        && [[ -x "$prefix/bin/atlantis" ]] \
        && grep -Fxq 'systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE' "$sandbox/calls" \
        && grep -Fxq 'systemctl --user enable --now atlantis.service' "$sandbox/calls" \
        && grep -Fxq 'session-display=wayland-7' "$sandbox/calls"
}
test_missing_session() {
    local home="$sandbox/headless" prefix="$sandbox/headless-prefix"
    run_installer "$home" "$prefix" '' '' || return 1
    unit_is_portable "$home/.config/systemd/user/atlantis.service" \
        && grep -Fxq 'systemctl --user enable atlantis.service' "$sandbox/calls" \
        && ! grep -Eq 'import-environment|enable --now' "$sandbox/calls"
}
test_session_without_hyprland() {
    local home="$sandbox/other-home" prefix="$sandbox/other-prefix"
    run_installer "$home" "$prefix" 'wayland-20' '' || return 1
    unit_is_portable "$home/.config/systemd/user/atlantis.service" \
        && grep -Fxq 'systemctl --user import-environment WAYLAND_DISPLAY' "$sandbox/calls" \
        && ! grep -q 'HYPRLAND_INSTANCE_SIGNATURE' "$sandbox/calls" \
        && grep -Fxq 'session-display=wayland-20' "$sandbox/calls"
}
test_percent_prefix() {
    local home="$sandbox/percent-home" prefix="$sandbox/100% local"
    run_installer "$home" "$prefix" '' '' || return 1
    grep -Fxq "ExecStart=\"$sandbox/100%% local/bin/atlantis\"" "$home/.config/systemd/user/atlantis.service" \
        && [[ -x "$prefix/bin/atlantis" ]]
}
test_invalid_prefix() {
    if run_installer "$sandbox/invalid-home" 'relative-prefix' '' ''; then return 1; fi
    [[ ! -s "$sandbox/calls" ]] && grep -Fq 'PREFIX must be absolute' "$sandbox/output"
}
test_newline_prefix() {
    if run_installer "$sandbox/newline-home" "$sandbox/"$'break\nline' '' ''; then return 1; fi
    [[ ! -s "$sandbox/calls" ]] && grep -Fq 'PREFIX cannot contain a line break' "$sandbox/output"
}
test_unsupported_prefix_chars() {
    local suffix
    for suffix in 'double"quote' "single'quote" 'back\slash' $'tab\tname'; do
        if run_installer "$sandbox/unsupported-home" "$sandbox/$suffix" '' ''; then return 1; fi
        [[ ! -s "$sandbox/calls" ]] && grep -Fq 'unsupported systemd executable path characters' "$sandbox/output" || return 1
    done
}
test_no_systemd() {
    local home="$sandbox/no-systemd-home"
    run_installer "$home" "$sandbox/no-systemd-prefix" 'wayland-8' '' --no-systemd || return 1
    [[ ! -d "$home/.config/systemd" ]] && ! grep -q '^systemctl ' "$sandbox/calls"
}

run_test 'staged Arch package installs its unit with the packaged binary path' test_package
run_test 'custom prefix with spaces and non-default Wayland display' test_wayland_session
run_test 'no session enables service without trying to start' test_missing_session
run_test 'non-Hyprland compositor imports only Wayland variable' test_session_without_hyprland
run_test 'literal percent escaped in systemd executable' test_percent_prefix
run_test 'relative prefix rejected before build' test_invalid_prefix
run_test 'line break in prefix rejected before build' test_newline_prefix
run_test 'unsupported quote, backslash, and control characters rejected' test_unsupported_prefix_chars
run_test 'no-systemd never touches service manager' test_no_systemd
printf '%s passed, %s failed\n' "$passed" "$failed"
[[ "$failed" -eq 0 ]]
