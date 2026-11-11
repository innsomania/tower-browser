#!/usr/bin/env bash
# Builds Oxira with the real CEF engine, wraps it in the macOS app bundle CEF
# needs (Oxira.app with the framework and helper apps) and launches it.
#
#   scripts/run-cef.sh [--build-only] [ui-shell options, e.g. --private]
#
# Where CEF comes from: OXIRA_CEF_DIR if set (a folder that directly contains
# "Chromium Embedded Framework.framework"), else crates/engine-cef/cef-sdk
# (downloaded by the first build). The bundle gets its own copy of the framework.
# The result is target/cef-app/Oxira.app. macOS only.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

export CEF_PATH="${CEF_PATH:-$root/crates/engine-cef/cef-sdk}"

cargo build -p ui-shell --features cef --bins

stage="$root/target/cef-app/stage"
rm -rf "$stage"
mkdir -p "$stage"
cp target/debug/ui-shell "$stage/Oxira"
cp target/debug/oxira-helper "$stage/oxira-helper"

rm -rf "$root/target/cef-app/Oxira.app"
target/debug/oxira-bundle "$stage" "$root/target/cef-app" >/dev/null
app="$root/target/cef-app/Oxira.app"
echo "bundle: $app"

if [ "${1:-}" = "--build-only" ]; then
  exit 0
fi
# Run the program directly (not via `open`) so options and output reach the terminal.
exec "$app/Contents/MacOS/Oxira" "$@"
