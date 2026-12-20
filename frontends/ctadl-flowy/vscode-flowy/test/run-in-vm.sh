#!/usr/bin/env bash
# Tests the Flowy grammar in a real VS Code, in a Linux container on a virtual display:
#
#   frontends/ctadl-flowy/vscode-flowy/test/run-in-vm.sh WORK
#
# WORK holds everything the run makes: node_modules, the VS Code download, and in WORK/out the
# packaged extension (flowy.vsix), every Flowy file's tokens (tokens.json), the text no rule
# scoped (unscoped.json) and a screenshot of the fixture. It and the repo must be visible at the
# same path inside the container. $PODMAN_CONNECTION names the podman connection to use.
set -euo pipefail

work=$(realpath "${1:?usage: run-in-vm.sh WORK}")
test_dir=$(cd "$(dirname "$0")" && pwd)
ext=$(dirname "$test_dir")
repo=$(cd "$ext/../../.." && pwd)
podman=(podman ${PODMAN_CONNECTION:+--connection "$PODMAN_CONNECTION"})

mkdir -p "$work"
"${podman[@]}" build -q -t flowy-vscode-test -f "$test_dir/Containerfile" "$test_dir" >/dev/null
"${podman[@]}" run --rm \
  -v "$repo:$repo:ro" -v "$work:$work" \
  -e WORK="$work" -e EXT="$ext" -e REPO="$repo" \
  flowy-vscode-test bash "$test_dir/in-container.sh"
