#!/usr/bin/env bash
# Test read-only installer combinations with an empty fake HOME and stub tools.
# No system package manager, service manager, or desktop process is invoked.
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
mkdir -p "$sandbox"/{home,prefix,tools,no-cargo}
cp "$repo/install.sh" "$sandbox/install.sh"

for bin in dirname basename; do
    ln -s "$(command -v "$bin")" "$sandbox/tools/$bin"
    ln -s "$(command -v "$bin")" "$sandbox/no-cargo/$bin"
done
for bin in sudo apt-get pacman dnf xbps-install killall systemctl rm mkdir install ln cp git mktemp; do
    cat > "$sandbox/tools/$bin" <<'STUB'
#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >> "$MUTATIONS"
STUB
    chmod +x "$sandbox/tools/$bin"
    ln -s "$sandbox/tools/$bin" "$sandbox/no-cargo/$bin"
done
# Simulated Rust installation; prevent any command other than version detection.
cat > "$sandbox/tools/cargo" <<'STUB'
#!/bin/sh
if [ "$1" = --version ]; then
    echo 'cargo fixture'
    exit 0
fi
printf 'cargo %s\n' "$*" >> "$MUTATIONS"
exit 1
STUB
chmod +x "$sandbox/tools/cargo"

passed=0
failed=0
run_case() {
    local label="$1" tools="$2" expected_status="$3" pattern="$4"
    shift 4
    local status=0 output
    : > "$sandbox/mutations"
    output=$(env -i HOME="$sandbox/home" PREFIX="$sandbox/prefix" PATH="$sandbox/$tools" \
        MUTATIONS="$sandbox/mutations" "$BASH" "$sandbox/install.sh" "$@" 2>&1) || status=$?
    if [[ "$status" == "$expected_status" ]] && grep -Fq -- "$pattern" <<< "$output" \
        && [[ ! -s "$sandbox/mutations" ]] \
        && [[ -z "$(find "$sandbox/home" "$sandbox/prefix" -mindepth 1 -print -quit)" ]]; then
        echo "PASS $label"
        passed=$((passed + 1))
    else
        echo "FAIL $label (exit $status, expected $expected_status)"
        printf '%s\n' "$output"
        cat "$sandbox/mutations"
        failed=$((failed + 1))
    fi
}

run_case 'plain dry-run' tools 0 'Planned installation targets' --dry-run
run_case 'dry-run + dependencies' tools 0 'dependency installation will not be performed' --dry-run --deps
run_case 'check + dependencies' tools 0 'dependency installation will not be performed' --check --deps
run_case 'dry-run uninstall' tools 0 'Planned Atlantis uninstall' --dry-run --uninstall
run_case 'check + uninstall rejected' tools 1 'cannot be combined' --check --uninstall
run_case 'deps + uninstall rejected' tools 1 'cannot be combined' --deps --uninstall
run_case 'missing cargo check' no-cargo 1 '[FAIL] cargo:' --check
run_case 'missing cargo dry-run shows plan' no-cargo 0 'Planned installation targets' --dry-run
run_case 'documented explicit systemd flag' tools 0 'Systemd unit:' --dry-run --systemd
run_case 'autostart plan' tools 0 'atlantis.desktop' --dry-run --autostart
run_case 'invalid option' tools 1 'Unknown option' --unknown
echo "$passed passed, $failed failed"
[[ "$failed" -eq 0 ]]
