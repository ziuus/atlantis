#!/usr/bin/env bash
# Atlantis — One-command clean uninstall & snapshot revert
# Usage: ./uninstall.sh [--purge]
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SCRIPT_DIR/install.sh" --uninstall "$@"
