#!/usr/bin/env bash
# Packages the extension, installs it into VS Code and runs the grammar test, on a virtual
# display. Runs in the container run-in-vm.sh starts; $WORK, $EXT and $REPO come from there.
set -euo pipefail

cd "$WORK"
if [ ! -x node_modules/.bin/vsce ] || [ ! -d node_modules/@vscode/test-electron ]; then
  [ -f package.json ] || npm init -y >/dev/null
  npm install --no-audit --no-fund @vscode/test-electron@2 @vscode/vsce@3
fi

out="$WORK/out"
rm -rf "$out"
mkdir -p "$out"

(cd "$EXT" && "$WORK/node_modules/.bin/vsce" package --no-dependencies \
  --allow-missing-repository --skip-license --out "$out/flowy.vsix")

Xvfb :99 -screen 0 1600x1000x24 >/dev/null 2>&1 &
xvfb=$!
trap 'kill "$xvfb" 2>/dev/null' EXIT
export DISPLAY=:99

# The screenshot, once suite.js shows the fixture.
(
  for _ in $(seq 1 600); do
    if [ -f "$out/ready" ]; then
      import -window root "$out/screenshot.png"
      exit 0
    fi
    sleep 0.5
  done
) &
screenshot=$!

WORK="$WORK" FLOWY_VSIX="$out/flowy.vsix" FLOWY_REPO="$REPO" FLOWY_OUT="$out" \
  NODE_PATH="$WORK/node_modules" node "$EXT/test/runTest.js"
wait "$screenshot"
