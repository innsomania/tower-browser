#!/usr/bin/env bash
# Builds Tower Browser with the real CEF engine, wraps it in the macOS app bundle CEF
# needs (Tower Browser.app with the framework and helper apps) and launches it.
#
#   scripts/run-cef.sh [--release] [--build-only] [ui-shell options, e.g. --private]
#
# --release builds optimized binaries (target/release); without it the build is debug.
# A release build also remaps the home, cargo home and project folders to /home, /cargo and
# /tower in the binaries (--remap-path-prefix), so no personal folder path ships in the app.
#
# Where CEF comes from: TOWER_CEF_DIR if set (a folder that directly contains
# "Chromium Embedded Framework.framework"), else crates/engine-cef/cef-sdk
# (downloaded by the first build). The bundle gets its own copy of the framework.
# The result is target/cef-app/Tower Browser.app. macOS only.
# The app's Info.plist is rewritten in Apple's canonical XML form (plutil).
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

if [ "$profile" = release ]; then
  # Existing flags stay in front: CARGO_ENCODED_RUSTFLAGS (0x1f separated), else RUSTFLAGS
  # (space separated; cargo ignores it once the encoded variable is set). rustc uses the
  # last matching prefix, so the order goes from general (home) to specific (project).
  sep=$'\x1f'
  flags="${CARGO_ENCODED_RUSTFLAGS:-}"
  if [ -z "$flags" ] && [ -n "${RUSTFLAGS:-}" ]; then
    set -f
    for w in $RUSTFLAGS; do flags="${flags:+$flags$sep}$w"; done
    set +f
  fi
  home_dir="${HOME:-}"
  cargo_home="${CARGO_HOME:-$home_dir/.cargo}"
  for pair in "${home_dir%/}=/home" "${cargo_home%/}=/cargo" "$root=/tower"; do
    case "$pair" in =*) continue ;; esac
    flags="${flags:+$flags$sep}--remap-path-prefix=$pair"
  done
  export CARGO_ENCODED_RUSTFLAGS="$flags"
fi

cargo build ${release_flag[@]+"${release_flag[@]}"} -p ui-shell --features cef --bins

stage="$root/target/cef-app/stage"
rm -rf "$stage"
mkdir -p "$stage"
cp target/$profile/ui-shell "$stage/Tower Browser"
cp target/$profile/tower-helper "$stage/tower-helper"

rm -rf "$root/target/cef-app/Tower Browser.app"
target/$profile/tower-bundle "$stage" "$root/target/cef-app" >/dev/null
app="$root/target/cef-app/Tower Browser.app"
# Chromium compares the signed Info.plist with its canonical form; other bytes give -67030.
plutil -convert xml1 "$app/Contents/Info.plist"
echo "bundle: $app"

if [ "$build_only" = 1 ]; then
  exit 0
fi
# Run the program directly (not via `open`) so options and output reach the terminal.
exec "$app/Contents/MacOS/Tower Browser" "$@"
