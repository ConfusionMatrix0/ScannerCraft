# ScannerCraft

ScannerCraft is a desktop app and command-line tool for scanning film and prints.
It’s written in Rust and developed on Windows with an Epson GT-X980.

You can scan individual frames or save a whole film holder and come back to it
later. For example, we scanned a 35 mm holder at 2400 ppi using **48 Bit RAW + IR**.
When we reopened the file, ScannerCraft found all 12 frames. We could then adjust
the crops and try different dust removal settings without scanning again.

## Scanner support

**The Epson GT-X980 on Windows is our main tested setup.** On Linux we’ve only
scanned with it inside WSL 2. On macOS, initial testing on an M4 MacBook Pro
covered starting the app, opening scans and connecting to the scanner.
The Perfection V800 and V850 share its scanner profile, but we haven’t tested
either model separately.

On Windows, install Epson’s normal scanner driver. ScannerCraft uses its
still-image interface. Leave the USB driver in place and close any other
scanning software, including Epson Event Manager, before you start. Linux and
macOS use USB directly. On Linux, an installed SANE usually gives you access to
the scanner already. If ScannerCraft reports “USB: permission denied”, install the
[USB permissions rule](packaging/README.md#1-host-usb-permission-udev-rule-one-time-often-not-needed).

The [scanner catalog](research/multi-scanner.md) also covers other Epson
flatbeds, both Canon CanoScan 9000F models and six Nikon Coolscans.
ScannerCraft can recognize the listed USB models, but it can’t scan with them
yet. The FireWire Nikons appear in the catalog only.

## Getting started

With Git and a recent stable Rust toolchain installed, run these commands
to build and launch the desktop app.

```sh
git clone https://github.com/ConfusionMatrix0/ScannerCraft.git
cd epson-scanner-project
cargo run --release -p gui
```

On Windows you can launch `target\release\ScannerCraft.exe` directly after
the first build. See [Packaging](packaging/README.md) for portable builds
and installers, and the [release notes](RELEASE-NOTES.md) for features and known limits.

### Scanning a film holder

1. Choose the holder and run a **Prescan**. If you connected the scanner
   after starting the app, use **Image > Scanner > Refresh devices**.
2. Use **Find Frames** and check the crops. You can move the edges by hand
   and set the film type and adjustments separately for each frame.
3. Use **Scan** for one frame or **Batch Scan** for the set. If you want
   to keep the whole holder for later, draw one frame over the entire scan
   area and save it as a TIFF or DNG. Include the infrared channel if you
   plan to use **IR Dust** later.

### Working from a saved scan

You can open a TIFF or Linear DNG without connecting a scanner. To open a
file from the command line, replace `scan.tif` with its path.

```sh
cargo run --release -p gui -- scan.tif
```

For a single image, **Save** takes the place of **Scan**. When ScannerCraft
recognizes a full-bed scan, it looks for frames on opening and offers
**Batch Save**. Camera RAW files require the [optional decoder](decoders/README.md).

## Processing and export

- **Negatives.** Pick a film profile and let ScannerCraft estimate the film
  base, or sample it yourself. Black-and-white negatives can be saved as
  grayscale. Slides are processed as positives.
- **Dust.** IR Dust uses the infrared channel to locate defects on color
  film. It can clean a negative before inversion. Software Dust works from
  the visible image alone, including on prints and silver-based black-and-white film.
- **Exposure.** Exposure Merge combines two scans of the same frame, using
  a longer second exposure to recover detail in dense areas of film.
- **Editing.** Adjust levels, shadows, highlights and color, then check
  sharpening, grain reduction and spot retouching at high magnification.
  ScannerCraft supports ICC profiles and IT8 scanner calibration.

You can save TIFF, DNG, JPEG, JPEG 2000, PNG, PSD and PDF files. Choose a
second output format to write, for example, a 16-bit-per-channel TIFF and
a smaller JPEG from the same scan.

## Command line

From the repository root, `models` shows the full catalog and `list` shows
recognized USB scanners currently connected. Both leave the scanner idle.
The `info` command opens the selected device and queries its status.

```sh
cargo run --release -p app -- models
cargo run --release -p app -- list
cargo run --release -p app -- info --device gt-x980
cargo run --release -p app -- scan --help
```

To print frame positions in millimeters from a saved 16-bit RGB prescan, run
`cargo run --release -p app -- frames prescan.tif`. The CLI also has commands
for dust removal, negative inversion, image processing and IT8 calibration.

## If something goes wrong

ScannerCraft writes a log file. **Help > About ScannerCraft > Show Log File** opens its
folder. If the app doesn’t start, you’ll find `ScannerCraft.log` here:

- Windows: `%APPDATA%\ScannerCraft`
- macOS: `~/Library/Application Support/ScannerCraft`
- Linux: `~/.config/scannercraft`

The log of the run before is kept as `ScannerCraft.prev.log`. Logs can contain the names
and folders of files you opened, so read them before you share them.

If the scanner isn’t found, include your scanner model, operating system and the output of
the following command in your issue. The report omits device paths, serial numbers and
images. It won’t overwrite an existing file. The packaged builds contain the same program
as `ScannerCraft-Diagnostics`.

```sh
cargo run --release -p app --bin ScannerCraft-Diagnostics -- --output devices.txt
```

## Development

The [research index](research/README.md) links to the scanner protocol,
image processing specifications, roadmap and outstanding hardware checks.
Start with [scanner discovery and acquisition](research/multi-scanner.md)
if you’re working on support for another model.

Read [AGENTS.md](AGENTS.md) and [CLAUDE.md](CLAUDE.md) before contributing.
Keep specifications focused on observable behavior and distinguish hardware
results from assumptions. Leave proprietary artwork, profiles and presets
out of the repository.

Run the workspace checks locally before committing. CI runs on request.

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

Copyright © 2026 the ScannerCraft contributors.

ScannerCraft is available under the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.

The optional `scannercraft-raw-decoder` runs as a separate process, wraps
`rawler` and is licensed under `LGPL-2.1-only`. See
[third-party notices](THIRD-PARTY-NOTICES.md) for the film data and credits, and
[third-party licenses](THIRD-PARTY-LICENSES.txt) for the texts of every included package.

ScannerCraft is an independent project. It is not affiliated with, endorsed
by or sponsored by Seiko Epson Corporation. Product names and trademarks
belong to their respective owners.
