# Packaging ScannerCraft (Linux Flatpak & macOS)

## Linux (Flatpak — distro-agnostic)

ScannerCraft packages for Linux as a **Flatpak** (`io.github.confusionmatrix0.ScannerCraft`) on
`org.freedesktop.Platform` 25.08, matching LightCraft / SolidCraft conventions (Wayland +
X11 fallback, DRI GPU acceleration, XDG Desktop Portals, no network access, plus USB device
access for the scanner).

### 1. Host USB permission (`udev` rule, one-time)

ScannerCraft talks to the scanner over USB without root, both as a Flatpak and as a native
build, so install the `udev` rule on the host so `nusb` can open the Epson GT-X980 / V800 /
V850 (`04b8:0151`). The rule gives access to the user logged in at the machine (logind
`uaccess`); it does not make the device writable by everyone. Keep the `70-` prefix: the
rule only works if it sorts before `73-seat-late.rules`.

```bash
sudo cp packaging/linux/70-scannercraft-epson.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Unplug and replug the scanner (or power-cycle it) once after installing the rule.

### 2. Building the Flatpak bundle locally

CI builds the bundle only when started by hand (GitHub Actions ▸ Flatpak ▸ Run workflow);
pushes and tags do not start it. It takes about 15 minutes. To try the app on Linux while developing,
a plain native build is much quicker and needs no Flatpak:

```bash
cargo build --release -p gui      # then run target/release/ScannerCraft
```

On Windows this works inside WSL 2 (WSLg shows the window). Use a WSL distro other than
`Ubuntu-22.04`, which is kept for SANE scanner access.

To build the actual Flatpak bundle locally (Linux, or WSL 2 with `flatpak` and
`flatpak-builder` installed), run the following from the repository root. The first run
downloads the runtime and SDK (about 1–2 GB); later runs reuse them.

```bash
# Install runtime + Rust SDK extension once:
flatpak install flathub org.freedesktop.Platform//25.08 org.freedesktop.Sdk//25.08 \
    org.freedesktop.Sdk.Extension.rust-stable//25.08

# Vendor crates for offline Flatpak build:
mkdir -p .cargo
cargo vendor --locked vendor > .cargo/config.toml

# Build & export single-file .flatpak bundle:
flatpak-builder --force-clean --repo=repo build-dir \
    packaging/flatpak/io.github.confusionmatrix0.ScannerCraft.yml
flatpak build-bundle repo ScannerCraft.flatpak io.github.confusionmatrix0.ScannerCraft

# Install & run:
flatpak install --user ScannerCraft.flatpak
flatpak run io.github.confusionmatrix0.ScannerCraft
```

## macOS (Apple Silicon `.dmg`)

### 1. Building via GitHub Actions (without a local Mac)

The workflow `.github/workflows/macos-release.yml` is manual-only (**Actions ▸ macOS Release Build ▸ Run workflow**). It runs on `macos-latest`, runs `cargo test --workspace` (optional toggle), builds `ScannerCraft` for `aarch64-apple-darwin`, bundles `ScannerCraft.app` (with `Info.plist`, `profiles.filmdb`, `THIRD-PARTY-NOTICES.md`, and `ScannerCraft.icns`), ad-hoc signs it, and uploads `ScannerCraft-<version>-macos-arm64.dmg` as a workflow artifact.

### 2. Building locally on macOS

```bash
cargo build --release --target aarch64-apple-darwin -p gui
bash packaging/macos/package-dmg.sh target/aarch64-apple-darwin/release/ScannerCraft
```

The script writes `target/macos/ScannerCraft-<version>-macos-arm64.dmg`. `ScannerCraft` automatically searches `../Resources/profiles.filmdb` relative to the executable inside `ScannerCraft.app/Contents/MacOS/ScannerCraft`.

### 3. First-run Gatekeeper note

Test builds are ad-hoc signed (not Apple-notarized), so macOS quarantine will block a downloaded `.app` until cleared once:

```bash
xattr -cr /Applications/ScannerCraft.app
```

(Alternatively: open the app once, dismiss the warning, then click **Open Anyway** in **System Settings ▸ Privacy & Security**.)
