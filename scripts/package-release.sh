#!/usr/bin/env bash
# Packages the already built Tower Browser.app for download: adds the license files,
# signs the bundle ad hoc and writes a zip with its sha256 file. It does not build.
#
#   scripts/package-release.sh
#
# Input:  target/cef-app/Tower Browser.app (made by scripts/run-cef.sh --release --build-only).
#         The source bundle is never changed; the script works on a copy made with ditto.
# Output: target/release-package/Tower-Browser-<version>-macos-x86_64.zip
#         target/release-package/Tower-Browser-<version>-macos-x86_64.zip.sha256
#
# Added to Contents/Resources/Licenses/: LICENSE (Tower Browser), CEF-LICENSE.txt,
# CHROMIUM-CREDITS.html and THIRD-PARTY-RUST.txt (the Rust crates the ui-shell "cef"
# build links on macOS x86_64: normal dependencies, from Cargo.lock, offline).
#
# Signing is ad hoc (no Developer ID, no hardened runtime), so the app is not notarized.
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
for tool in ditto codesign shasum python3 cargo plutil; do
  command -v "$tool" >/dev/null || die "needed tool not found: $tool"
done

version="$(plutil -extract CFBundleShortVersionString raw "$src_app/Contents/Info.plist")"
[ -n "$version" ] || die "no CFBundleShortVersionString in Info.plist"
name="Tower-Browser-$version-macos-x86_64.zip"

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

rm -rf "$out"
mkdir -p "$out"
work="$out/work"
mkdir -p "$work"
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

# Sign the nested code inside out. Ad hoc, no hardened runtime, no --deep.
sign() { codesign --force --sign - --timestamp=none "$@"; }
fw="$app/Contents/Frameworks/Chromium Embedded Framework.framework"
pids=()
for lib in "$fw"/Libraries/*.dylib; do
  [ -e "$lib" ] || continue
  sign "$lib" & pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done
sign "$fw"
pids=()
for helper in "$app"/Contents/Frameworks/*.app; do
  sign "$helper" & pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done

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

sign "$app"
codesign --verify --deep --strict "$app"

cd "$work"
ditto -c -k --sequesterRsrc --keepParent "Tower Browser.app" "$out/$name"
cd "$out"
shasum -a 256 "$name" > "$name.sha256"
shasum -a 256 -c "$name.sha256"
rm -rf "$work"

echo "Done: $out/$name ($(du -h "$name" | cut -f1))"
