#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$ROOT/dist"
STAGE="$DIST/atlantis-linux-x86_64"
BIN="$ROOT/target/release/atlantis"

if [[ ! -x "$BIN" ]]; then
  echo "error: missing release binary at $BIN (run: cargo build --release --bin atlantis)" >&2
  exit 1
fi

rm -rf "$DIST"
mkdir -p "$STAGE/packs" "$STAGE/scripts"

cp "$BIN" "$STAGE/atlantis"
cp "$ROOT/scripts/atlantis-tray.py" "$STAGE/scripts/"
cp "$ROOT/install.sh" "$ROOT/LICENSE" "$ROOT/README.md" "$STAGE/"
cp -r "$ROOT/packs/"* "$STAGE/packs/"

(
  cd "$DIST"
  tar -czf atlantis-linux-x86_64.tar.gz atlantis-linux-x86_64
  if command -v zip >/dev/null 2>&1; then
    (cd "$STAGE" && zip -qr "$DIST/atlantis-packs.zip" packs)
  else
    STAGE="$STAGE" DIST="$DIST" python3 -c '
import os, zipfile
stage = os.path.join(os.environ["STAGE"], "packs")
out = os.path.join(os.environ["DIST"], "atlantis-packs.zip")
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zf:
    for root, _, files in os.walk(stage):
        for f in sorted(files):
            p = os.path.join(root, f)
            zf.write(p, os.path.relpath(p, os.environ["STAGE"]))
'
  fi
  sha256sum atlantis-linux-x86_64.tar.gz atlantis-packs.zip > SHA256SUMS.txt
)

rm -rf "$STAGE"
ls -lh "$DIST"
