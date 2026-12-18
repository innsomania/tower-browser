#!/usr/bin/env bash
# Packages the already built Tower Browser.app for download: adds the license files,
# signs the bundle and writes a zip with its sha256 file. It does not build.
#
#   scripts/package-release.sh
#
# Input:  target/cef-app/Tower Browser.app (made by scripts/run-cef.sh --release --build-only).
#         The source bundle is never changed; the script works on a copy made with ditto.
# Output: target/release-package/Tower-Browser-<version>-macos-x86_64.zip   (+ .sha256)
#         target/release-package/Tower-Browser-<version>-macos-x86_64.dmg   (+ .sha256)
#         The dmg is the setup file: it holds Tower Browser.app and an Applications link
#         (open it, drag the app onto Applications). Volume name "Tower Browser",
#         read-only compressed image (UDZO, HFS+), made with hdiutil only. The work folder
#         and any attached volume are removed on every exit, also on failure.
#
# It refuses a source bundle in which any file contains the builder's home folder
# ("$HOME/", binary files included): rebuild with scripts/run-cef.sh --release --build-only,
# which remaps the personal folder paths out of the binaries.
#
# Added to Contents/Resources/Licenses/: LICENSE (Tower Browser), CEF-LICENSE.txt,
# CHROMIUM-CREDITS.html and THIRD-PARTY-RUST.txt (the Rust crates the ui-shell "cef"
# build links on macOS x86_64: normal dependencies, from Cargo.lock, offline).
#
# Two signing modes. Every Mach-O file in the bundle is found and signed inside out
# (libraries, then the framework, then the helper apps, then the main app); never --deep.
#   Default (no variables): ad hoc signature, no hardened runtime, not notarized. Works
#     without any certificate; macOS shows its block warning for a downloaded copy.
#     The dmg is made too, unsigned and not notarized.
#   TOWER_SIGN_IDENTITY="<codesign identity>": Developer ID signature with the hardened
#     runtime and a secure timestamp, plus the per-process entitlements in
#     crates/ui-shell/macos/. Use the certificate's full name or its SHA-1 hash.
#   TOWER_NOTARY_PROFILE="<notarytool keychain profile>" (needs TOWER_SIGN_IDENTITY, set
#     up once with `xcrun notarytool store-credentials`): submits the signed app to
#     Apple, waits, fails unless the status is Accepted, staples the ticket and only
#     then writes the final zip. The dmg is signed with the identity (--timestamp), then
#     notarized the same way, stapled and validated; its sha256 is written after that.
#     The script never reads or prints any credential.
# Entitlements (Developer ID mode only), the smallest set per process:
#   app.entitlements.plist       main app: camera, microphone, location
#   renderer.entitlements.plist  Helper (Renderer): allow-jit (V8)
#   gpu.entitlements.plist       Helper (GPU): allow-jit (SwiftShader)
#   helper-cdm.entitlements.plist  Helper (utility, loads the Widevine CDM that is
#                                  downloaded at runtime and signed by Google):
#                                  disable-library-validation
#   Helper (Alerts) and Helper (Plugin) get none. No get-task-allow, nothing that needs
#   a provisioning profile.
#
# CREDITS.html is read from the CEF folder of the version the bundle contains:
# TOWER_CEF_DIR if set, else CEF_PATH or crates/engine-cef/cef-sdk. macOS only.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

src_app="$root/target/cef-app/Tower Browser.app"
out="$root/target/release-package"
sdk_root="${CEF_PATH:-$root/crates/engine-cef/cef-sdk}"

die() { echo "package-release: $*" >&2; exit 1; }

[ "$(uname -s)" = Darwin ] || die "macOS only"
[ -d "$src_app" ] || die "missing $src_app. Build it first: scripts/run-cef.sh --release --build-only"
[ -x "$src_app/Contents/MacOS/Tower Browser" ] || die "$src_app has no executable Contents/MacOS/Tower Browser"
for tool in ditto codesign shasum python3 cargo plutil file; do
  command -v "$tool" >/dev/null || die "needed tool not found: $tool"
done

sign_identity="${TOWER_SIGN_IDENTITY:-}"
notary_profile="${TOWER_NOTARY_PROFILE:-}"
if [ -n "$notary_profile" ] && [ -z "$sign_identity" ]; then
  die "TOWER_NOTARY_PROFILE needs TOWER_SIGN_IDENTITY (only a Developer ID signed app can be notarized)"
fi
ent_dir="$root/crates/ui-shell/macos"
if [ -n "$sign_identity" ]; then
  command -v xcrun >/dev/null || die "needed tool not found: xcrun"
  for f in app renderer gpu helper-cdm; do
    [ -f "$ent_dir/$f.entitlements.plist" ] || die "missing $ent_dir/$f.entitlements.plist"
  done
fi

version="$(plutil -extract CFBundleShortVersionString raw "$src_app/Contents/Info.plist")"
[ -n "$version" ] || die "no CFBundleShortVersionString in Info.plist"
name="Tower-Browser-$version-macos-x86_64.zip"
dmg_name="Tower-Browser-$version-macos-x86_64.dmg"

# The CEF version the bundle really contains, e.g. 156.0.31.0 -> 156.0.31.
fw_plist="$src_app/Contents/Frameworks/Chromium Embedded Framework.framework/Resources/Info.plist"
[ -f "$fw_plist" ] || die "missing $fw_plist"
cef_version="$(plutil -extract CFBundleShortVersionString raw "$fw_plist" | cut -d. -f1-3)"

cef_dir=""
for cand in ${TOWER_CEF_DIR:+"$TOWER_CEF_DIR"} "$sdk_root/$cef_version/cef_macos_x86_64"; do
  if [ -f "$cand/CREDITS.html" ]; then cef_dir="$cand"; break; fi
done
[ -n "$cef_dir" ] || die "no CREDITS.html for CEF $cef_version (looked in TOWER_CEF_DIR and $sdk_root/$cef_version/cef_macos_x86_64)"
cef_header="$cef_dir/include/cef_version.h"
[ -f "$cef_header" ] || die "missing $cef_header (holds the CEF license text)"

# No personal folder path may ship: fixed-string search of every file (binary included).
# grep exit 1 = no match (good), 0 = match (stop), above 1 = grep error (stop too).
[ -n "${HOME:-}" ] && [ "${HOME%/}" != "" ] || die "HOME is empty, cannot check the bundle for personal paths"
hit_rc=0
home_hits="$(grep -rlF -- "${HOME%/}/" "$src_app")" || hit_rc=$?
[ "$hit_rc" -le 1 ] || die "could not search $src_app for personal paths (grep exit $hit_rc)"
if [ "$hit_rc" = 0 ]; then
  echo "package-release: these files contain the builder's home path (${HOME%/}/):" >&2
  printf '%s\n' "$home_hits" | sed -n '1,5p' | sed 's/^/  /' >&2
  die "rebuild with scripts/run-cef.sh --release --build-only, then package again"
fi

rm -rf "$out"
mkdir -p "$out"
work="$out/work"
mkdir -p "$work"

# On any exit (also a failure or Ctrl-C): detach a volume of our dmg if one is still
# attached, then remove the work folder. Only paths under $out are touched; the exit
# code of the script is kept.
cleanup() {
  local rc=$?
  trap - EXIT
  set +e
  if command -v hdiutil >/dev/null; then
    hdiutil info 2>/dev/null | awk -v w="$work/" '
      /^================================================/ { dev=""; hit=0 }
      /^image-path/ { p=$0; sub(/^image-path *: */, "", p); hit = (index(p, w) == 1) }
      /^\/dev\/disk/ && hit { print $1 }' | sort -u | while read -r d; do
        hdiutil detach "$d" -force >/dev/null 2>&1
      done
  fi
  [ -d "$work" ] && rm -rf "$work"
  exit $rc
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
app="$work/Tower Browser.app"
licenses="$app/Contents/Resources/Licenses"

echo "Packaging Tower Browser $version (CEF $cef_version)"

# Copy the bundle and build THIRD-PARTY-RUST.txt at the same time.
rust_txt="$work/THIRD-PARTY-RUST.txt"
(
  cargo tree --locked --offline -p ui-shell -F cef --target x86_64-apple-darwin \
    -e normal --prefix none --format '{p}' > "$work/tree.txt"
  cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-apple-darwin \
    -F cef --manifest-path "$root/crates/ui-shell/Cargo.toml" > "$work/metadata.json"
  python3 -I - "$work/tree.txt" "$work/metadata.json" "$rust_txt" <<'PY'
import hashlib, json, os, re, sys

tree_file, meta_file, out_file = sys.argv[1:4]
meta = json.load(open(meta_file))
by_key = {(p["name"], p["version"]): p for p in meta["packages"]}

used, own = set(), set()
for line in open(tree_file):
    m = re.match(r"(\S+) v(\S+)(?: \((.*?)\))?", line.strip())
    if not m:
        continue
    name, ver, src = m.groups()
    if src and src.startswith("/"):
        own.add(name)  # a crate of this repository, covered by LICENSE
    else:
        used.add((name, ver))

pat = re.compile(r"^(licen[cs]e|copying|unlicense|notice)", re.I)
texts = {}   # digest -> [text, [crate ids]]
rows = []
for key in sorted(used):
    p = by_key.get(key)
    if p is None:
        rows.append((key, "?", "?", [], "not in cargo metadata"))
        continue
    base = os.path.dirname(p["manifest_path"])
    files = []
    for d in (base, os.path.join(base, "LICENSES"), os.path.join(base, "licenses")):
        if os.path.isdir(d):
            for f in sorted(os.listdir(d)):
                fp = os.path.join(d, f)
                if os.path.isfile(fp) and (d != base or pat.match(f)):
                    files.append(fp)
    ids = []
    for fp in files:
        t = open(fp, encoding="utf-8", errors="replace").read().strip()
        if not t:
            continue
        dg = hashlib.sha256(" ".join(t.split()).encode()).hexdigest()
        ent = texts.setdefault(dg, [t, []])
        ent[1].append("%s %s" % key)
        ids.append(dg)
    rows.append((key, p.get("license") or p.get("license_file") or "unknown",
                 p.get("repository") or "-", ids, None))

order = {dg: i + 1 for i, dg in enumerate(texts)}
missing = [r for r in rows if not r[3]]
with open(out_file, "w", encoding="utf-8") as o:
    o.write("Third-party Rust crates linked into Tower Browser (macOS x86_64, CEF build)\n")
    o.write("===========================================================================\n\n")
    o.write("Normal dependencies of the ui-shell crate with the cef feature, from Cargo.lock.\n")
    o.write("Crates of this repository (%s) are covered by the Tower Browser LICENSE.\n" % ", ".join(sorted(own)))
    o.write("Identical license texts are printed once, in the section after the list.\n")
    o.write("Chromium and CEF are covered by CHROMIUM-CREDITS.html and CEF-LICENSE.txt.\n\n")
    o.write("%d crates, %d without a license text in the crate source.\n\n" % (len(rows), len(missing)))
    o.write("Crates\n------\n\n")
    for (n, v), lic, repo, ids, note in rows:
        o.write("%s %s\n  license: %s\n  repository: %s\n" % (n, v, lic, repo))
        if ids:
            o.write("  texts: %s\n\n" % ", ".join("[%d]" % order[i] for i in dict.fromkeys(ids)))
        else:
            o.write("  texts: NO LICENSE TEXT FOUND in the crate source%s\n\n" % (" (%s)" % note if note else ""))
    o.write("License texts\n-------------\n")
    for dg, (t, crates) in texts.items():
        o.write("\n[%d] used by: %s\n%s\n%s\n" % (order[dg], ", ".join(crates), "-" * 60, t))
print("rust crates: %d, without license text: %d" % (len(rows), len(missing)))
for (n, v), *_ in missing:
    print("  no license text: %s %s" % (n, v))
PY
) > "$work/rust.log" 2>&1 &
rust_pid=$!

ditto "$src_app" "$app"

# Every Mach-O file of the bundle: the main executable of an .app and the framework
# binary are sealed by signing their bundle, every other one (dylibs, tools) is signed
# on its own first. Found by magic number, not by folder.
macho_list="$work/macho.txt"
: > "$macho_list"
fw="$app/Contents/Frameworks/Chromium Embedded Framework.framework"
while IFS= read -r -d '' f; do
  case "$(head -c4 "$f" | od -An -tx1 | tr -d ' \n')" in
    cffaedfe|cefaedfe|feedface|feedfacf|cafebabe)
      file -b "$f" | grep -q 'Mach-O' && printf '%s\n' "$f" >> "$macho_list" ;;
  esac
done < <(find "$app" -type f -print0)
[ -s "$macho_list" ] || die "no Mach-O files found in $app"

# Ad hoc by default; Developer ID with the hardened runtime and a timestamp when
# TOWER_SIGN_IDENTITY is set. Optional first argument --entitlements <plist>.
sign() {
  if [ -n "$sign_identity" ]; then
    codesign --force --sign "$sign_identity" --options runtime --timestamp "$@"
  else
    codesign --force --sign - --timestamp=none "$@"
  fi
}
# Entitlements per helper app (Developer ID mode only); the rest get none.
helper_ent() {
  case "$1" in
    *"Helper (Renderer).app") echo "$ent_dir/renderer.entitlements.plist" ;;
    *"Helper (GPU).app") echo "$ent_dir/gpu.entitlements.plist" ;;
    *"Helper.app") echo "$ent_dir/helper-cdm.entitlements.plist" ;;
  esac
}

pids=()
while IFS= read -r f; do
  case "$f" in
    */Contents/MacOS/*|"$fw/Chromium Embedded Framework") continue ;;
  esac
  sign "$f" & pids+=($!)
done < "$macho_list"
if [ ${#pids[@]} -gt 0 ]; then for p in "${pids[@]}"; do wait "$p"; done; fi
sign "$fw"
pids=()
for helper in "$app"/Contents/Frameworks/*.app; do
  [ -e "$helper" ] || continue
  ent=""
  [ -n "$sign_identity" ] && ent="$(helper_ent "$helper")"
  if [ -n "$ent" ]; then sign --entitlements "$ent" "$helper" & pids+=($!)
  else sign "$helper" & pids+=($!); fi
done
if [ ${#pids[@]} -gt 0 ]; then for p in "${pids[@]}"; do wait "$p"; done; fi

# The license files go in before the main app is signed, so its seal covers them.
wait "$rust_pid" || { cat "$work/rust.log" >&2; die "could not list the Rust crates"; }
cat "$work/rust.log"
mkdir -p "$licenses"
cp "$root/LICENSE" "$licenses/LICENSE"
cp "$cef_dir/CREDITS.html" "$licenses/CHROMIUM-CREDITS.html"
cp "$rust_txt" "$licenses/THIRD-PARTY-RUST.txt"
# The BSD text of CEF is the comment at the top of the CEF headers.
sed -n '1,/^\/\/ ------/p' "$cef_header" | sed '$d' | sed 's|^// \{0,1\}||' > "$licenses/CEF-LICENSE.txt"
grep -q "Redistribution and use" "$licenses/CEF-LICENSE.txt" || die "could not read the CEF license from $cef_header"

if [ -n "$sign_identity" ]; then
  sign --entitlements "$ent_dir/app.entitlements.plist" "$app"
  codesign --verify --deep --strict --verbose=2 "$app"
  # Every signed code object must carry the hardened runtime flag. (The output goes
  # to a variable first: grep -q would end the pipe early and trip pipefail.)
  has_runtime() { local info; info="$(codesign -d --verbose=2 "$1" 2>&1)"; [[ "$info" == *flags=*runtime* ]]; }
  while IFS= read -r f; do
    case "$f" in */Contents/MacOS/*|"$fw/Chromium Embedded Framework") continue ;; esac
    has_runtime "$f" || die "no hardened runtime: $f"
  done < "$macho_list"
  for item in "$app" "$fw" "$app"/Contents/Frameworks/*.app; do
    has_runtime "$item" || die "no hardened runtime: $item"
  done
else
  sign "$app"
  codesign --verify --deep --strict "$app"
fi

# Submits one file (a zip of the app, or the dmg) to Apple, waits, and fails unless the
# status is Accepted. Needs TOWER_NOTARY_PROFILE.
notarize() {
  local file="$1" label="$2" nid nstatus
  echo "Notarizing $label (this waits for Apple)"
  notary_out="$work/notary.json"
  xcrun notarytool submit "$file" --wait --keychain-profile "$notary_profile" \
    --output-format json > "$notary_out" || true
  nid="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get("id",""))' "$notary_out" 2>/dev/null || true)"
  nstatus="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get("status",""))' "$notary_out" 2>/dev/null || true)"
  echo "Notary submission ${nid:-?} ($label): ${nstatus:-no status}"
  if [ "$nstatus" != "Accepted" ]; then
    if [ -n "$nid" ]; then
      xcrun notarytool log "$nid" --keychain-profile "$notary_profile" >&2 || true
    else
      cat "$notary_out" >&2
    fi
    die "notarization of $label was not accepted"
  fi
}

if [ -n "$notary_profile" ]; then
  ditto -c -k --sequesterRsrc --keepParent "$app" "$work/notarize.zip"
  notarize "$work/notarize.zip" "the app"
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
fi

cd "$work"
ditto -c -k --sequesterRsrc --keepParent "Tower Browser.app" "$out/$name"
cd "$out"
shasum -a 256 "$name" > "$name.sha256"
shasum -a 256 -c "$name.sha256"

# The setup image: the app (ditto keeps the signatures and the ticket) and a link to
# /Applications to drag it onto. Read-only, compressed (UDZO, HFS+: opens on macOS 11).
# Built in the work folder and moved to the output folder only when it is complete.
command -v hdiutil >/dev/null || die "needed tool not found: hdiutil"
dmg_root="$work/dmg-root"
mkdir -p "$dmg_root"
ditto "$app" "$dmg_root/Tower Browser.app"
ln -s /Applications "$dmg_root/Applications"
dmg="$work/$dmg_name"
hdiutil create -quiet -volname "Tower Browser" -srcfolder "$dmg_root" -fs HFS+ -format UDZO -ov "$dmg"
hdiutil verify -quiet "$dmg"
if [ -n "$sign_identity" ]; then
  codesign --force --sign "$sign_identity" --timestamp "$dmg"
  codesign --verify --verbose=2 "$dmg"
  if [ -n "$notary_profile" ]; then
    notarize "$dmg" "the dmg"
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
  fi
fi
mv "$dmg" "$out/$dmg_name"
cd "$out"
shasum -a 256 "$dmg_name" > "$dmg_name.sha256"
shasum -a 256 -c "$dmg_name.sha256"

echo "Done: $out/$name ($(du -h "$name" | cut -f1))"
echo "Done: $out/$dmg_name ($(du -h "$dmg_name" | cut -f1))"
