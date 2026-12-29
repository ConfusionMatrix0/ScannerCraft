#!/usr/bin/env bash
set -euo pipefail

# Package a built ScannerCraft macOS binary into ScannerCraft.app and a compressed .dmg.
# Usage:
#   bash packaging/macos/package-dmg.sh [path-to-ScannerCraft-binary] [output-dmg-path]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_PATH="${1:-$ROOT_DIR/target/aarch64-apple-darwin/release/ScannerCraft}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-0.1.0}"
OUT_DMG="${2:-$ROOT_DIR/target/macos/ScannerCraft-${VERSION}-macos-arm64.dmg}"

if [[ ! -f "$BIN_PATH" ]]; then
  echo "error: binary not found at $BIN_PATH" >&2
  exit 1
fi

STAGE_ROOT="$ROOT_DIR/target/macos"
APP_DIR="$STAGE_ROOT/ScannerCraft.app"
DMG_STAGE="$STAGE_ROOT/dmg-stage"
ICONSET_DIR="$STAGE_ROOT/ScannerCraft.iconset"
SVG_ICON="$ROOT_DIR/packaging/flatpak/io.github.confusionmatrix0.ScannerCraft.svg"

rm -rf "$APP_DIR" "$DMG_STAGE" "$ICONSET_DIR" "$OUT_DMG"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$DMG_STAGE"

# Executable and bundle metadata
cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/ScannerCraft"
chmod +x "$APP_DIR/Contents/MacOS/ScannerCraft"

# Companion programs: command line, scanner diagnostics and camera RAW decoder. A package
# without one of them is broken, so a missing one stops here.
for extra in scannercraft-cli ScannerCraft-Diagnostics scannercraft-raw-decoder; do
  if [[ ! -f "$(dirname "$BIN_PATH")/$extra" ]]; then
    echo "error: $extra not found beside $BIN_PATH; build with:" >&2
    echo "  cargo build --release --locked --target aarch64-apple-darwin -p gui -p app -p raw-decoder" >&2
    exit 1
  fi
  cp "$(dirname "$BIN_PATH")/$extra" "$APP_DIR/Contents/MacOS/$extra"
  chmod +x "$APP_DIR/Contents/MacOS/$extra"
done

# Guard against accidental dynamic links to Homebrew / non-system dylibs
echo "Linked libraries:"
otool -L "$APP_DIR/Contents/MacOS/ScannerCraft"
BAD_DYLIBS="$(otool -L "$APP_DIR/Contents/MacOS/ScannerCraft" | tail -n +2 | awk '{print $1}' | grep -vE '^(/System/Library/|/usr/lib/|@rpath/|@executable_path/|@loader_path/)' || true)"
if [[ -n "$BAD_DYLIBS" ]]; then
  echo "error: ScannerCraft links against non-system dylib(s):" >&2
  echo "$BAD_DYLIBS" >&2
  exit 1
fi

sed "s|<string>0.1.0</string>|<string>${VERSION}</string>|g" \
  "$ROOT_DIR/packaging/macos/Info.plist" > "$APP_DIR/Contents/Info.plist"

# Runtime resources (gui/src/build.rs searches Contents/Resources/profiles.filmdb & slides.filmdb)
cp "$ROOT_DIR/profiles.filmdb" "$APP_DIR/Contents/Resources/profiles.filmdb"
cp "$ROOT_DIR/slides.filmdb" "$APP_DIR/Contents/Resources/slides.filmdb"
cp -R "$ROOT_DIR/decoders" "$APP_DIR/Contents/Resources/decoders"
# In the app, so they stay with it, and beside it on the disk image, where they can be read
LEGAL=(LICENSE-MIT LICENSE-APACHE THIRD-PARTY-NOTICES.md THIRD-PARTY-LICENSES.txt)
for doc in "${LEGAL[@]}"; do
  cp "$ROOT_DIR/$doc" "$APP_DIR/Contents/Resources/$doc"
done

# Generate ScannerCraft.icns from the project SVG icon
if [[ -f "$SVG_ICON" ]]; then
  mkdir -p "$ICONSET_DIR"
  BASE_PNG="$STAGE_ROOT/icon_1024.png"
  if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w 1024 -h 1024 "$SVG_ICON" -o "$BASE_PNG"
  elif command -v qlmanage >/dev/null 2>&1; then
    qlmanage -t -s 1024 -o "$STAGE_ROOT" "$SVG_ICON" >/dev/null 2>&1
    mv "$STAGE_ROOT/$(basename "$SVG_ICON").png" "$BASE_PNG"
  else
    echo "warning: neither rsvg-convert nor qlmanage found; skipping .icns generation" >&2
  fi

  if [[ -f "$BASE_PNG" ]]; then
    for sz in 16 32 128 256 512; do
      sips -z "$sz" "$sz" "$BASE_PNG" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null
      sz2=$((sz * 2))
      sips -z "$sz2" "$sz2" "$BASE_PNG" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONSET_DIR" -o "$APP_DIR/Contents/Resources/ScannerCraft.icns"
    rm -rf "$ICONSET_DIR" "$BASE_PNG"
  fi
fi

# Ad-hoc code sign (required on Apple Silicon so macOS allows execution)
codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

# Stage DMG contents: ScannerCraft.app, /Applications symlink, and first-run note
cp -R "$APP_DIR" "$DMG_STAGE/ScannerCraft.app"
ln -s /Applications "$DMG_STAGE/Applications"
mkdir "$DMG_STAGE/Licenses"
for doc in "${LEGAL[@]}"; do
  cp "$ROOT_DIR/$doc" "$DMG_STAGE/Licenses/$doc"
done

cat > "$DMG_STAGE/README-macOS.txt" <<'EOF'
ScannerCraft for macOS (Apple Silicon)
======================================

1. Drag ScannerCraft.app into the Applications folder.

2. First-run Gatekeeper note:
   This test build is ad-hoc signed (not Apple-notarized), so macOS will flag
   it when downloaded from the internet. To allow it to open, either:

   - Run this once in Terminal:
       xattr -cr /Applications/ScannerCraft.app

   - Or open ScannerCraft once, dismiss the warning, then go to:
       System Settings -> Privacy & Security -> Open Anyway.

3. USB scanner note:
   ScannerCraft talks to the Epson GT-X980 / V800 / V850 directly over USB
   (no vendor driver needed). If the scanner is not found or reports busy,
   close Epson Scan and macOS Image Capture first.

4. If something goes wrong:
   Help > About ScannerCraft > Show Log File shows the log. If the scanner is
   not found, run this in Terminal and attach what it writes to your report:
     /Applications/ScannerCraft.app/Contents/MacOS/ScannerCraft-Diagnostics

5. License:
   ScannerCraft is dual-licensed under MIT OR Apache-2.0. The Licenses folder
   has both, the third-party notices and all included license texts.
EOF

mkdir -p "$(dirname "$OUT_DMG")"
hdiutil create \
  -volname "ScannerCraft" \
  -srcfolder "$DMG_STAGE" \
  -ov \
  -format UDZO \
  "$OUT_DMG"

echo "Created $OUT_DMG"
