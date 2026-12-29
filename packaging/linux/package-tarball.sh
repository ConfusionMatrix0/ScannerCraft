#!/usr/bin/env bash
set -euo pipefail

# Package built ScannerCraft Linux binaries into a portable .tar.gz archive.
# Usage:
#   bash packaging/linux/package-tarball.sh [path-to-ScannerCraft-binary] [output-tarball-path]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_PATH="${1:-$ROOT_DIR/target/release/ScannerCraft}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-0.1.0}"
ARCH="$(uname -m)"
BUNDLE_NAME="ScannerCraft-${VERSION}-linux-${ARCH}"
STAGE_ROOT="$ROOT_DIR/target/linux"
STAGE_DIR="$STAGE_ROOT/$BUNDLE_NAME"
OUT_TARBALL="${2:-$STAGE_ROOT/${BUNDLE_NAME}.tar.gz}"

if [[ ! -f "$BIN_PATH" ]]; then
  echo "error: binary not found at $BIN_PATH" >&2
  exit 1
fi

rm -rf "$STAGE_DIR" "$OUT_TARBALL"
mkdir -p "$STAGE_DIR"

BIN_DIR="$(dirname "$BIN_PATH")"

# Main GUI binary
cp "$BIN_PATH" "$STAGE_DIR/ScannerCraft"
chmod +x "$STAGE_DIR/ScannerCraft"

# Companion programs: command line, scanner diagnostics and camera RAW decoder. A package
# without one of them is broken, so a missing one stops here.
EXTRAS=(scannercraft-cli ScannerCraft-Diagnostics scannercraft-raw-decoder)
for extra in "${EXTRAS[@]}"; do
  if [[ ! -f "$BIN_DIR/$extra" ]]; then
    echo "error: $extra not found in $BIN_DIR; build with:" >&2
    echo "  cargo build --release --locked -p gui -p app -p raw-decoder" >&2
    exit 1
  fi
  cp "$BIN_DIR/$extra" "$STAGE_DIR/$extra"
  chmod +x "$STAGE_DIR/$extra"
done

# Strip debug symbols from staged copies to keep the portable archive compact
if command -v strip >/dev/null 2>&1; then
  for bin in ScannerCraft "${EXTRAS[@]}"; do
    if [[ -f "$STAGE_DIR/$bin" ]]; then
      strip --strip-unneeded "$STAGE_DIR/$bin" || true
    fi
  done
fi

# Verify dynamic library dependencies (guard against accidental liblcms2 or /usr/local links)
if command -v ldd >/dev/null 2>&1; then
  echo "Linked libraries (ScannerCraft):"
  LDD_OUT="$(ldd "$STAGE_DIR/ScannerCraft")"
  echo "$LDD_OUT"
  if echo "$LDD_OUT" | grep -q "not found"; then
    echo "error: unresolved shared library in ScannerCraft" >&2
    exit 1
  fi
  BAD_LIBS="$(echo "$LDD_OUT" | grep -E 'liblcms2|/usr/local/|/home/' || true)"
  if [[ -n "$BAD_LIBS" ]]; then
    echo "error: ScannerCraft links against unexpected non-system library:" >&2
    echo "$BAD_LIBS" >&2
    exit 1
  fi
fi

# Runtime resources (ScannerCraft searches <exe_dir>/profiles.filmdb, slides.filmdb, and decoders/)
cp "$ROOT_DIR/profiles.filmdb" "$STAGE_DIR/profiles.filmdb"
cp "$ROOT_DIR/slides.filmdb" "$STAGE_DIR/slides.filmdb"
cp -R "$ROOT_DIR/decoders" "$STAGE_DIR/decoders"
for doc in THIRD-PARTY-NOTICES.md THIRD-PARTY-LICENSES.txt LICENSE-MIT LICENSE-APACHE; do
  cp "$ROOT_DIR/$doc" "$STAGE_DIR/$doc"
done
if [[ -f "$ROOT_DIR/packaging/linux/70-scannercraft-epson.rules" ]]; then
  cp "$ROOT_DIR/packaging/linux/70-scannercraft-epson.rules" "$STAGE_DIR/70-scannercraft-epson.rules"
fi

cat > "$STAGE_DIR/README-Linux.txt" <<'EOF'
ScannerCraft for Linux (Portable Native Build)
==============================================

1. Running ScannerCraft:
   Extract this archive anywhere and run:
     ./ScannerCraft

   Keep profiles.filmdb, slides.filmdb, decoders/, and
   scannercraft-raw-decoder in the same folder as ScannerCraft so film
   profiles and camera RAW decoding work out of the box. Pass --debug to open
   the in-app diagnostic log.

   The command-line tool is also included:
     ./scannercraft-cli --help

   If something goes wrong, Help > About ScannerCraft > Show Log File shows
   the log. If the scanner is not found, run ./ScannerCraft-Diagnostics and
   attach what it writes to your report.

2. USB scanner permissions (one-time, for Epson GT-X980 / V800 / V850):
   ScannerCraft talks directly to the scanner over USB without root.

   Try the scanner first: if SANE is installed (libsane1 / sane-backends, on
   most desktops), the system already gives the logged-in user access to this
   scanner. Only if ScannerCraft reports "USB: permission denied", install the
   included udev rule:

     sudo cp 70-scannercraft-epson.rules /etc/udev/rules.d/
     sudo udevadm control --reload-rules && sudo udevadm trigger

   Unplug and replug (or power-cycle) the scanner once after installing the
   rule. Without a local seat (e.g. WSL 2), also join the plugdev group:
     sudo usermod -aG plugdev $USER

   Close any other scanning software (e.g. SANE front ends) before scanning.

3. Graphics / display notes:
   ScannerCraft supports both Wayland and X11 and uses Vulkan via wgpu when
   available. If you hit a GPU driver issue, you can force OpenGL/EGL with:
     WGPU_BACKEND=gl ./ScannerCraft

4. System packages:
   The window, keyboard and GPU libraries below are loaded when ScannerCraft
   starts, so "ldd ./ScannerCraft" does not list them. A missing one stops
   the app at start-up with "Library ... could not be loaded". Most desktop
   installs already have them; minimal installs and WSL often do not.

   Debian / Ubuntu:
     sudo apt install libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 \
       libwayland-cursor0 libx11-6 libx11-xcb1 libxcursor1 libxi6 libxcb1 \
       libvulkan1 mesa-vulkan-drivers libegl1

   Fedora:
     sudo dnf install libxkbcommon libxkbcommon-x11 libwayland-client \
       libwayland-cursor libX11 libX11-xcb libXcursor libXi libxcb \
       vulkan-loader mesa-vulkan-drivers mesa-libEGL

   X11 sessions need the X11 and libxkbcommon-x11 libraries; Wayland
   sessions need the Wayland ones and libxkbcommon. Open and Save dialogs
   use the desktop's file chooser portal (xdg-desktop-portal with a GTK or
   KDE backend) and fall back to zenity when no portal is running.

   WSL 2 (WSLg): starting with WAYLAND_DISPLAY= set to empty runs on X11,
   which avoids a WSLg crash when the window is resized but needs
   libxkbcommon-x11-0.

5. License:
   ScannerCraft is dual-licensed under MIT OR Apache-2.0 (see LICENSE-MIT and
   LICENSE-APACHE). Third-party notices and the standalone camera RAW decoder
   (LGPL-2.1-only) are documented in THIRD-PARTY-NOTICES.md; the license
   texts of all included software are in THIRD-PARTY-LICENSES.txt.
EOF

mkdir -p "$(dirname "$OUT_TARBALL")"
tar -C "$STAGE_ROOT" -czf "$OUT_TARBALL" "$BUNDLE_NAME"

echo "Created $OUT_TARBALL ($(du -h "$OUT_TARBALL" | cut -f1))"
