# Packaging ScannerCraft (Windows, Linux & macOS)

## Release checklist

1. Set the version in the root `Cargo.toml` (packages, About box, exe details and `Info.plist`
   take it from there), and the version and date of `<release>` in
   `packaging/flatpak/io.github.confusionmatrix0.ScannerCraft.metainfo.xml` and in
   `RELEASE-NOTES.md`. The date is the day of publishing.
2. `python tools/third_party_licenses.py` writes `THIRD-PARTY-LICENSES.txt`. Run it after any
   change to `Cargo.lock` and commit the result; `--check` tells whether it is up to date.
3. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace`; for a longer run on damaged files set `CORRUPT_ROUNDS=600`.
4. Start the CI workflow and the three release workflows by hand on the commit to be released
   and download their artifacts. All packages of a release come from the same commit.
5. Unpack each package in a new folder and start it there, outside this repository, so it
   cannot find files of the source tree. Check Help ▸ About, open a TIFF and a camera RAW file.
6. The camera RAW decoder contains `rawler` (LGPL-2.1), so whoever gets a package must be able
   to get its source: publish packages only while this repository is public, or add the source.
7. Tag that commit `v<version>`, create the GitHub release with the text from
   `RELEASE-NOTES.md`, and attach the four packages.

Every package holds the four programs (`ScannerCraft`, `scannercraft-cli`,
`ScannerCraft-Diagnostics`, `scannercraft-raw-decoder`), the film databases, `decoders/` and the
license files. The scripts stop when a program is missing.

The Windows programs are not code-signed, so SmartScreen warns about a downloaded copy
(**More info ▸ Run anyway**).

## Windows (Portable `.zip` & Inno Setup Installer)

### 1. Building via GitHub Actions

The workflow `.github/workflows/windows-release.yml` is manual-only (**Actions ▸ Windows Release Build ▸ Run workflow**). It runs on `windows-latest`, optionally runs `cargo test --workspace`, builds the four programs, packages a portable `.zip` via `packaging/windows/package-zip.ps1` and an Inno Setup installer (`ScannerCraft-<version>-windows-x86_64-setup.exe`) via `packaging/windows/ScannerCraft.iss`, and uploads both as workflow artifacts.

### 2. Building locally on Windows

```powershell
cargo build --release --locked -p gui -p app -p raw-decoder
pwsh -File packaging/windows/package-zip.ps1
```

The script stages `target\windows\ScannerCraft-<version>-windows-x86_64\` and creates `target\windows\ScannerCraft-<version>-windows-x86_64.zip` containing the programs, `profiles.filmdb`, `slides.filmdb`, `decoders\`, the license files and `README-Windows.txt`.

If [Inno Setup](https://jrsoftware.org/isinfo.php) (`iscc`) is installed, build the per-user installer from the staged folder:

```powershell
iscc /DAppVersion=0.1.0 /DStageDir=target\windows\ScannerCraft-0.1.0-windows-x86_64 packaging\windows\ScannerCraft.iss
```

## Linux (Portable native `.tar.gz`)

### 1. Building via GitHub Actions (without a local Linux machine)

The workflow `.github/workflows/linux-release.yml` is manual-only (**Actions ▸ Linux Release Build ▸ Run workflow**). It runs on `ubuntu-22.04` (glibc 2.35 for broad distro compatibility), optionally runs `cargo test --workspace`, builds the four programs, checks dynamic library links with `ldd`, and uploads `ScannerCraft-<version>-linux-x86_64.tar.gz` as a workflow artifact.

### 2. Building locally on Linux

```bash
cargo build --release --locked -p gui -p app -p raw-decoder
bash packaging/linux/package-tarball.sh target/release/ScannerCraft
```

The script writes `target/linux/ScannerCraft-<version>-linux-<arch>.tar.gz` containing the programs, `profiles.filmdb`, `slides.filmdb`, `decoders/`, `70-scannercraft-epson.rules`, the license files and `README-Linux.txt`. Extract anywhere and run `./ScannerCraft`.

The release workflow's `ldd` check covers only libraries linked into the binary. The window,
keyboard and GPU libraries (`libxkbcommon`, `libxkbcommon-x11`, `libwayland-client`, the X11
libraries, Vulkan, EGL) are loaded at start-up and are not checked; `README-Linux.txt`
section 4 lists the packages. Found on 2026-11-28: WSL `Ubuntu` (26.04) lacked
`libxkbcommon-x11-0`, so the app stopped at start-up when run on X11.

## Linux (Flatpak — distro-agnostic)

ScannerCraft packages for Linux as a **Flatpak** (`io.github.confusionmatrix0.ScannerCraft`) on
`org.freedesktop.Platform` 25.08, matching LightCraft / SolidCraft conventions (Wayland +
X11 fallback, DRI GPU acceleration, XDG Desktop Portals, no network access, plus USB device
access for the scanner).

### 1. Host USB permission (`udev` rule, one-time, often not needed)

ScannerCraft talks to the scanner over USB without root, both as a Flatpak and as a native
build, so the logged-in user needs access to the Epson GT-X980 / V800 / V850 (`04b8:0151`).

**Check first: SANE may already give you access.** The SANE library package (`libsane1` on
Debian/Ubuntu, `sane-backends` elsewhere) lists `04b8:0151` in its udev hardware database,
and systemd's standard `70-uaccess.rules` gives every scanner on that list to the user
logged in at the machine. Most desktop installs have SANE, so try the scanner first; install
the rule below only if ScannerCraft reports "USB: permission denied".

Our `udev` rule does the same for systems without SANE. It gives access to the user logged
in at the machine (logind `uaccess`), and to group `plugdev` (mode 0660) for sessions with no
local seat, such as WSL 2; it does not make the device writable by everyone. Keep the `70-`
prefix: the rule only works if it sorts before `73-seat-late.rules`.

```bash
sudo cp packaging/linux/70-scannercraft-epson.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Unplug and replug the scanner (or power-cycle it) once after installing the rule.

In WSL 2 (or any session without a local seat) the SANE route does not apply, because
`uaccess` needs a seat. Either install the rule above and join `plugdev`, or, with SANE
installed, join the `scanner` group, which SANE's own rule grants read-write access
(`sudo usermod -aG scanner $USER`, then start a new session).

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

The workflow `.github/workflows/macos-release.yml` is manual-only (**Actions ▸ macOS Release Build ▸ Run workflow**). It runs on `macos-latest`, runs `cargo test --workspace` (optional toggle), builds the four programs for `aarch64-apple-darwin`, bundles `ScannerCraft.app` (with `Info.plist`, the film databases, `decoders/`, the license files and `ScannerCraft.icns`), ad-hoc signs it, and uploads `ScannerCraft-<version>-macos-arm64.dmg` as a workflow artifact.

### 2. Building locally on macOS

```bash
cargo build --release --locked --target aarch64-apple-darwin -p gui -p app -p raw-decoder
bash packaging/macos/package-dmg.sh target/aarch64-apple-darwin/release/ScannerCraft
```

The script writes `target/macos/ScannerCraft-<version>-macos-arm64.dmg`. `ScannerCraft` automatically searches `../Resources/profiles.filmdb` relative to the executable inside `ScannerCraft.app/Contents/MacOS/ScannerCraft`.

### 3. First-run Gatekeeper note

Test builds are ad-hoc signed (not Apple-notarized), so macOS quarantine will block a downloaded `.app` until cleared once:

```bash
xattr -cr /Applications/ScannerCraft.app
```

(Alternatively: open the app once, dismiss the warning, then click **Open Anyway** in **System Settings ▸ Privacy & Security**.)
