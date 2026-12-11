#!/usr/bin/env bash
# Builds Tower Browser with the real CEF engine, wraps it in the macOS app bundle CEF
# needs (Tower Browser.app with the framework and helper apps) and launches it.
#
#   scripts/run-cef.sh [--release] [--build-only] [ui-shell options, e.g. --private]
#
# --release builds optimized binaries (target/release); without it the build is debug.
#
# Where CEF comes from: TOWER_CEF_DIR if set (a folder that directly contains
# "Chromium Embedded Framework.framework"), else crates/engine-cef/cef-sdk
# (downloaded by the first build). The bundle gets its own copy of the framework.
# The result is target/cef-app/Tower Browser.app. macOS only.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

export CEF_PATH="${CEF_PATH:-$root/crates/engine-cef/cef-sdk}"

profile=debug
release_flag=()
build_only=0
while [ $# -gt 0 ]; do
  case "$1" in
    --release) profile=release; release_flag=(--release); shift ;;
    --build-only) build_only=1; shift ;;
    *) break ;;
  esac
done

cargo build ${release_flag[@]+"${release_flag[@]}"} -p ui-shell --features cef --bins

stage="$root/target/cef-app/stage"
rm -rf "$stage"
mkdir -p "$stage"
cp target/$profile/ui-shell "$stage/Tower Browser"
cp target/$profile/tower-helper "$stage/tower-helper"

rm -rf "$root/target/cef-app/Tower Browser.app"
target/$profile/tower-bundle "$stage" "$root/target/cef-app" >/dev/null
app="$root/target/cef-app/Tower Browser.app"
echo "bundle: $app"

if [ "$build_only" = 1 ]; then
  exit 0
fi
# Run the program directly (not via `open`) so options and output reach the terminal.
exec "$app/Contents/MacOS/Tower Browser" "$@"
