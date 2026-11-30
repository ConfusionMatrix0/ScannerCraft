<h1 align="center">ScannerCraft</h1>

<h3 align="center">Your film. Your scanner. Your pixels.</h3>

<p align="center">
  <b>Film and photo scanning for the Epson Perfection V800 / V850 (GT-X980); an open-source scanning app built in pure Rust.</b><br>
  Native on Windows, macOS and Linux. Talks to the scanner directly over USB, with no vendor scanning software in between.
</p>

<p align="center">
  <img alt="Pure Rust" src="https://img.shields.io/badge/pure-Rust-f2a516?style=flat-square&logo=rust&logoColor=white">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-1f4e79?style=flat-square">
  <img alt="Windows, macOS, Linux" src="https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-1f4e79?style=flat-square">
  <img alt="Scanner: Epson GT-X980 / Perfection V800 / V850" src="https://img.shields.io/badge/scanner-GT--X980%20%C2%B7%20V800%20%C2%B7%20V850-1f4e79?style=flat-square">
</p>

<p align="center">
  <a href="#scan-film-the-way-it-deserves">Scanning</a> ·
  <a href="#clean-without-cleaning">Dust removal</a> ·
  <a href="#negatives-slides-and-black--white">Film</a> ·
  <a href="#find-every-frame">Find Frames</a> ·
  <a href="#save-it-your-way">Output</a> ·
  <a href="#feature-status">Status</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#how-its-built">How it's built</a> ·
  <a href="#contributing">Contributing</a>
</p>

<br>

## Scan film the way it deserves

ScannerCraft is a complete film-scanning workstation in one native app. It drives the scanner itself: prescan, frame
detection, infrared and long-exposure passes, then a 16-bit processing chain from the raw scanner data to the file on
disk. The layout will feel familiar to anyone who has used a dedicated scanning app, with every icon drawn new.

<table>
<tr>
<td width="50%" valign="top">

### 🎞️ Prescan & frames
A live **prescan** that fills in as the carriage moves, **Find Frames** for whole holders, per-frame settings, a
**Job Manager** and **Batch Scan**. Zoom into any frame for a high-resolution preview.

### 🌗 Picture Settings
**Exposure, Contrast, Highlights, Shadows, Whites, Blacks.** Shadows and Highlights are local adjustments that keep
color and local contrast, so a dark doorway opens up without the sky going grey.

</td>
<td width="50%" valign="top">

### 📈 Tone & color
**Histogram** with automatic levels and color-cast removal, **B&W Mix**, input and output **color management**
(lcms2) and IT8 scanner calibration.

### 🔍 Detail
**Sharpening** (unsharp mask or deconvolution, with a loupe), **Grain** reduction and **Spot Retouch**.

</td>
</tr>
</table>

<br>

## Clean without cleaning

- **IR Dust** uses the scanner's infrared pass to find dust and scratches on color film, then fills them in. It can
  clean a raw negative *before* it is inverted, something the usual workflow can't do.
- **Software Dust** finds specks without infrared, for black-and-white silver film, slides and prints.
- **Exposure Merge** scans a frame twice, the second time with a longer exposure, and blends the two to pull clean
  detail out of dense slides and shadows.

## Negatives, slides and black & white

Color negatives are inverted with **film profiles** (Kodak, Fujifilm, Agfa and more, plus your own), with automatic
or manual base detection. Slides and Kodachrome scan as positives. Black-and-white negatives invert in a single
channel and save as true greyscale.

## Find every frame

**Find Frames** reads the prescan and boxes every frame in the holder, even a holder with color negatives, black and
white and slides side by side. It follows uneven frame spacing from older cameras, leaves out sprocket holes and film
edges, and corrects frames whose size doesn't match the film format (with an adjustable tolerance). Medium format,
sheet film on the glass and custom sizes are covered too.

## Save it your way

**TIFF** (8/16-bit, LZW or Deflate, with the infrared plane if you want it), **DNG**, **JPEG**, **JPEG 2000**, **PNG**,
**PSD** and **PDF**, with embedded color profiles and IPTC / XMP metadata. Turn on a **second file format** to save
every scan twice in one go, for example a 48-bit TIFF to archive and a JPEG to share in its own subfolder, without
scanning again.

<br>

## Feature status

ScannerCraft is **early and unreleased**. It is tested on one GT-X980 under Windows; the macOS and Linux builds pass
CI (run by hand) but have seen less time on hardware.

| Area | Status |
|---|---|
| Scanner protocol (ESC/I over USB): prescan, scan, infrared pass, long-exposure pass, cancel | ✅ |
| Windows through Epson's installed still-image driver (no driver change); WinUSB fallback | ✅ |
| Linux and macOS over direct USB (`nusb`) | 🚧 less tested on hardware |
| Transparency (film holders, film area 2, sheet film on the glass) | ✅ |
| Reflective (flatbed) scanning | 🚧 |
| Find Frames: 35 mm and 120 strips, mixed negative / slide holders, sheet film | ✅ · holder slot templates 🚧 |
| Negative inversion with film profiles, B&W negatives | ✅ |
| IR Dust, Exposure Merge | ✅ |
| Software Dust (without infrared) | 🚧 B&W detector being reworked |
| Picture Settings, Histogram, B&W Mix | ✅ |
| Sharpening, Grain, Spot Retouch | ✅ |
| Color management, IT8 calibration | ✅ |
| Output: TIFF, DNG, JPEG, JPEG 2000, PNG, PSD, PDF; second file format | ✅ |
| Undo / Redo, presets, frame sets | ✅ |
| Command-line tool (`scannercraft-cli`) | ✅ |
| Touchscreen layout | ✅ |
| Other scanner models | ⬜ |
| Installers and release builds | ⬜ · Flatpak bundle builds in CI |

<sub>✅ works today · 🚧 in progress · ⬜ not started</sub>

<br>

## Quick start

Requires a recent stable Rust toolchain.

```sh
git clone https://github.com/ConfusionMatrix0/ScannerCraft && cd epson-scanner-project
cargo run --release -p gui                       # the desktop app, ScannerCraft
cargo run --release -p gui -- scan.tif           # open a raw scan instead of the scanner
cargo run --release -p gui -- --debug            # with the in-app log
cargo run --release -p app -- info               # scannercraft-cli: find the scanner, print its details
cargo run --release -p app -- frames prescan.tif # scannercraft-cli: find the frames on a saved prescan
```

Before a commit, run these checks locally. The CI workflow (Linux, Windows and macOS) runs the same
checks, but only when started by hand from the Actions tab:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

**Scanner access.** On Windows, ScannerCraft uses the still-image driver that Epson's driver package installs, so
nothing needs changing. On Linux, an installed SANE usually already gives you access; otherwise install the udev rule once so the scanner can be opened without root; see
[packaging/README.md](packaging/README.md). Close other scanning software before scanning: two programs cannot share
the scanner.

<br>

## How it's built

A Cargo workspace of small, tested crates. `unsafe` is denied everywhere except the Windows still-image driver
binding.

| Crate | What it does |
|---|---|
| `scan-proto` | The scanner protocol: commands, replies, settings block, scan sequence. Pure, tested against a scripted fake scanner |
| `scan-usb` | USB transport: Windows still-image driver, or `nusb` on every platform |
| `imgproc` | The image filters: negative inversion, dust removal, frame finding, tone, color, sharpening, grain, geometry |
| `pipeline` | Runs the filters in a fixed order from raw scan to output |
| `colormgmt` | Color management over lcms2, IT8 calibration |
| `fileout` | TIFF, DNG, JPEG, JPEG 2000, PNG, PSD and PDF writers |
| `gui` | The desktop app (egui / eframe) |
| `app` | `scannercraft-cli`, the command-line tool |

The behaviour of every subsystem is written down first as a specification in [`research/`](research/README.md), and
the code cites the section it implements.

## Contributing

Read [AGENTS.md](AGENTS.md) and [CLAUDE.md](CLAUDE.md) first. The short version:

- The specifications describe behaviour, not code.
- **No proprietary assets.** No icons, artwork, profiles or presets from commercial products. All icons are original.
- **No vendor trademarks as names.** Tools get descriptive names ("IR Dust", "Exposure Merge").
- **Mark what you know.** Specification statements are marked verified (seen on hardware or confirmed end to end) or
  inferred, and each specification keeps a list of open questions.

<br>

## License and credits

Copyright (c) 2026 the ScannerCraft contributors.

ScannerCraft is dual-licensed under the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE),
at your option.

The optional standalone camera RAW decoder (`scannercraft-raw-decoder`, invoked out-of-process) wraps `rawler` and is
licensed under `LGPL-2.1-only`. Third-party code and data keep their own licenses; see
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

ScannerCraft is an independent project. It is not affiliated with, endorsed by or sponsored by Seiko Epson
Corporation. Epson, Perfection and the other names mentioned are trademarks of their owners,
used here only to say which hardware ScannerCraft works with.

The README's layout follows the style of the open-source *Craft apps
([storytold](https://github.com/storytold), [Tangency Labs](https://github.com/tangency-labs)).
