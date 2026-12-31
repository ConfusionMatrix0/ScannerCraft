# Session handoff (2026-12-30, 0.1.1)

**State.** Everything is on `main` of the public repository `ScannerCraft`, created on
2026-12-29 with a cleaned history. Older private copies are frozen: do not push to them or merge
from them. The GitHub runs named below ran on the same code before the history was cleaned; the
commit hashes here are those of this repository.
Release steps: [packaging guide](packaging/README.md#release-checklist).

**0.1.0 is published** (2026-12-30, tag `v0.1.0`), with the Windows, Linux and macOS packages.
The Flatpak bundle was not built and is not in the notes.

**0.1.1 is prepared, not published:** version, `RELEASE-NOTES.md` and the Flatpak metadata are
set, with the date 2026-12-30; change the date in both if it is published on another day. No tag
exists. The packages to publish must all be built from one commit, after the last change.

- [V] **Custom film profiles** (negative spec §4.2 "Custom profiles"): a copy without changes
  converts like the original film, and changes saved under the generic film's name are used.
  Tested for every included film and the two generic ones.
- [V] **Make, Model and film tags** (file output spec): the scanner used, or what an opened file
  names. Tested on saved files. [I] Not yet seen in a file from a real scan.

- [V] **Names, film list and messages** (UI layout spec "One name for one thing", negative spec
  §4.2 "Choosing a film"): color and black-and-white films in one list, film and color depth
  follow each other and say so (`gui::films`), a Pick button for the film base, status panel
  without a progress bar while idle (`gui::scanner::Presence`). Checked in the running app;
  the status "Ready" with a GT-X980 connected, "No scanner" only simulated.
- [V] **Start screen and Zoom In button** (UI layout spec §4a): `gui::app::start`. Seen in the
  app with and without a scanner and in a narrow window. [I] The buttons were not clicked: one
  opens a file dialog, the other starts the scanner.
- [V] **Titles in the bar below the preview** (ui spec §5a): Position over the coordinates, and
  the icons grouped by black point, white point and film base. Each black and white point icon
  was pressed in the app.
- [V] **Clearer names** for Scan Source, Positive, B&W Mix, Software Dust, infrared and Exposure
  Merge, and tips on the color depths (UI layout spec §4a).
- Four pictures in `docs/images` still show the 0.1.0 names (Auto, Preset, Edit / Save Custom
  Profile) and the icons without titles. The user decided on
  2026-12-30 to leave them as they are.

**Waiting for the user:** code signing; the remaining
[pending hardware checks](research/README.md#pending-hardware-checks) and the points below.

## Release readiness (2026-12-29)

- [V] **Damaged files** no longer end the app (file input spec §3.0). Sizes are checked before
  memory is allocated. `fileout` now uses `filein`'s TIFF reader instead of its own copy.
- [V] **Errors and closing** (ui spec §7): log file, guarded worker threads, question before
  closing during work, start-up error box, visible error text, count of files a failed batch
  had saved, unreadable settings kept as `.bad`.
- [V] **GPU Software Dust on Linux:** uniform blocks were 48 bytes apart, which is invalid on
  drivers with a 32-byte offset alignment and stopped with a validation error. Now rounded up
  (`gpu::softdust::uniform_stride`). Found on Mesa's software driver (`lvp`). [I] Drivers of
  real cards that report 32 or less were affected too.
- [V] **No graphics driver on Windows:** Windows' software renderer (`d3d10warp.dll`) crashed
  the app as soon as GPU Software Dust ran. Images are now processed on the CPU there
  (`gpu::GpuContext::can_process`, soft-dust spec §4f point 9). Found by the first Windows
  build on GitHub, whose machines have no graphics card.
- [V] **GitHub builds of 2026-12-29 (`d93c84c`):** Linux and macOS (Apple Silicon) built and
  passed 368 tests each. Windows stopped at the crash above, before packaging. CI stopped in
  all three jobs at a Clippy rule new in Rust 1.101. Both are fixed: on `5a93324` CI passed on
  Linux (369 tests), macOS (369) and Windows (372), and the Windows release build made the zip
  and, for the first time, the installer. The
  installer of `5e7b7f8` was run by the user and works.
- [V] **First builds in the new repository (2026-12-29, `678d033`):** CI and the Windows, Linux
  and macOS release builds passed. The Windows zip and the Linux tarball were unpacked and
  opened real scans (Linux in WSL); the macOS image was only inspected. The Flatpak has not
  been built since its app ID changed.
- [V] **Infrared dust marks were saved into pictures.** Saving switched only Software Dust from
  Mark to Correct. IR Dust is now switched too (`FrameSettings::dust_marks_to_correct`,
  infrared dust removal spec §10). Found in `testdata/fullbed-scan/Image 12.dng`. Checked on
  saved files of two real scans, and by the user in the installed app.
- [HW] **Scanner test of the 0.1.0 build (`5e7b7f8`, installed; reported by the user):** passed
  with the GT-X980 and Event Manager running: prescan, scan with IR Dust in Correct and in Mark,
  batch, cancel, Keep Working, Stop and Quit, and prescan after a restart. The advice to close
  Event Manager first is now only a tip for scans that stop (protocol spec §6.4).
- **Packages to publish:** build them again from the last commit here. The ones tested above
  still hold some older texts and must not be published from this repository. The draft release
  is to be made again with the new packages; publishing it creates the tag.
- [V] **Decoder plug-ins** are not looked up in the working directory, above an installed copy
  or in drive-root folders on Windows (file input spec §4.1).
- [V] **Packages:** `THIRD-PARTY-LICENSES.txt` (`tools/third_party_licenses.py`), our own
  licenses, `ScannerCraft-Diagnostics` and the CLI in all of them; app icon and version details
  in the Windows exe.
- [V] RustSec/GitHub advisories: none for the 424 locked packages on 2026-12-29.
- [V] Formatting, Clippy and all tests pass on Windows (372 passed, 9 ignored); all tests
  pass on Linux (Freedesktop SDK 25.08 in WSL `Ubuntu`), and the packaged Linux app shows its
  preview there on the software GPU driver. 60 real scans from `testdata/` open with the changed TIFF reader.
- [V] The Windows zip, unpacked outside the repository with empty settings, opens a color
  scan, a black-and-white scan and a camera RAW file, and shows an error for a damaged one.
- **Linux check without a Linux Rust install:** unpack `git archive HEAD` into a folder on the
  WSL disk, copy `cache` and `index` from Windows' `.cargo/registry` into a `CARGO_HOME` there,
  then run `flatpak run --devel --device=dri --filesystem=home --command=bash
  org.freedesktop.Sdk//25.08 <script>` with `/usr/lib/sdk/rust-stable/bin` first on `PATH` and
  `cargo test --workspace --offline --locked`. Its Clippy (1.98) is older than ours and warns
  about three loops that 1.100 accepts.
- **Not checked:** the start-up error box; saving to an exFAT or network disk on Linux or macOS [I]; this
  version on macOS (an earlier build started, opened a large TIFF and scanned with the user's
  GT-X980 on an M4 MacBook Pro with macOS 26.6.2 in November).
- **Known limits:** a failed frame still stops the rest of a batch. On Linux the scanner lock
  file is in the shared temporary folder, so a second user of the same machine can be refused.

# Earlier handoff (2026-12-23, multi-scanner infrastructure)

**Next hardware task** [I] Start with an Epson GT-X830. Collect a passive device
report, confirm its USB identity and installed interface, then document a controlled
read-only status check before enabling acquisition. Keep unverified profiles disabled.
Follow with the Nikon LS-50 and Canon 9000F. For other work see the
[roadmap and pending hardware checks](research/README.md).

## What landed on main

- [V] `52e8940` adds the [scanner catalog and acquisition contract](research/multi-scanner.md).
  Opened-file mode is already on main through `69663a5`. No merge remains pending.
- [V] `crates/scanner-core` defines 14 profiles, aliases, families and capabilities.
  Only the GT-X980 profile enables acquisition. [HW] The GT-X980 is the only unit
  tested here. [I] V800 and V850 aliases still need independent verification.
- [V] Ten additional USB profiles allow passive recognition. They cover GT-X830,
  V600/GT-X820, V550, Expression 12000XL, Expression 13000XL/DS-G30000,
  CanoScan 9000F and Mark II, and Nikon LS-40, LS-50 and LS-5000.
  [I] Regional pairings are tentative. Confirm the requested “130000XL” spelling
  against the unit label. [V] Nikon LS-4000, LS-8000 and LS-9000 are catalog-only
  pending a FireWire transport.
- [V] `scan-usb` merges Windows imaging and native USB discovery. Automatic
  selection requires one ready match. Unsupported selections stop before commands.
  [I] Mixed driver bindings on identical units can hide a native USB device.
- [V] CLI and GUI jobs use the shared `scanners` request, events and Epson adapter.
  CLI info remains Epson-specific. Replay uses decoded images and optional IR
  for crop, progress and cancellation tests. It does not simulate wire traffic.
- [V] In the GUI use Image > Scanner > Refresh devices. Selection lasts for the
  session. Explicit selections bypass the holder-only prescan cache.
  [I] Test the menu interactively, detach/reconnect, identical devices and other
  operating systems. Key caches and ICC choices by device before expanding support.
- [V] Reviewed [nkscan](https://github.com/activexray/nkscan) documentation only.
  No dependency or driver changes. [I] Investigate Windows WinUSB binding conflicts
  before integration.

## Verification and reproduction

- [V] Formatting and workspace Clippy passed. Offline workspace tests passed 360
  with 9 ignored. Built release ScannerCraft.exe, scannercraft-cli.exe and
  ScannerCraft-Diagnostics.exe. The new GUI menu still needs interactive testing.
- [V] From `target/release`, run `.\scannercraft-cli.exe models` for the catalog
  or `.\scannercraft-cli.exe list` for passive discovery. Tested unsupported Canon
  and Nikon selections. `.\ScannerCraft-Diagnostics.exe --output devices.txt`
  requires a new file and excludes serials, raw paths and pixels.
  `info --device gt-x980` actively communicates with the scanner.
- [HW] Windows GT-X980 via the installed Epson usbscan driver. Before CLI
  consolidation, the opt-in test below reported a 1770 × 2910 area at 300 ppi,
  acquired a 120 × 96 16-bit patch and delivered 48 ordered preview rows.
  After consolidation, a physical CLI film scan at 300 ppi, 8-bit RGB,
  10.16 × 8.128 mm produced 34,560 raw bytes. Status returned to ready.

```powershell
cargo test --offline -p scanners --test acquisition gt_x980_selected_backend -- --ignored --exact --nocapture
```

## Earlier audit fixes and hardware evidence

- [V] `593b6c1` fixed five issues with eight tests. Plan primary, secondary and IR
  paths together with shared collision suffixes. Publish each file without clobbering
  via a same-directory temporary file. No batch rollback. Replace settings safely,
  skip unused RAW long exposures and propagate JPEG flush failures.
- [V] `0e2e47a` fixed eight issues with twelve tests. Validate depth and transfer
  totals, restrict Windows idle recovery to FS F status, use monotonic deadlines,
  stream bounded complete-row previews, filter asynchronously, correct zoomed
  straightening and resampled filter DPI, and skip mismatched IR siblings.
  [I] Synchronous I/O already in flight may exceed the deadline.
- [HW] `55db90e` added two tests after the GT-X980 returned 68 regular blocks
  plus one full final block of 47,616 bytes each at 1200 ppi. All 1,642,752
  samples matched for 744 × 736 RGB. [V] Larger tails remain invalid.
  See the [Epson protocol](research/epson-scan-protocol.md).
- [HW] Earlier 300 × 300 color, IR and reflective checks matched 630,000 samples.
  Cancellation after two blocks returned to ready. A 590 × 970 prescan delivered
  91 updates. A 3° crop at 200% gave 354 × 349 at 600 effective ppi and
  708 × 698 at 1200. Wrong-size IR fallback and 300 to 150 ppi resampling passed.
- [HW] Nearly white film triggered zero-offset fallback. One detached setup
  returned 0x02 for ESC Z. A monitored retry succeeded. [I] Cause unknown.
  Repeat alignment on detailed film. [V] No fault injection or memory benchmark.
- [V] Local evidence stays under `target/` in `physical-d276556-20261223-124709/`,
  `full-block-20261223-131705/` and `registry-check-20261223-133939/`.
  Keep scans, reports, binaries and vendor literature out of Git.
- [V] Updated the shared qwen-offload skill outside this repository after two
  discarded drafts. [I] Estimated loss was 6,853 tokens. Keep complex fixtures,
  race and failure tests, exact binary/image behavior and unsettled APIs local to
  the primary agent. [V] No offload for the multi-file scanner design.

## Local Flatpak build check (2026-11-29)

- **Builds and starts [local, WSL]:** `flatpak-builder` on Freedesktop 25.08 with
  `rust-stable`, from `69663a5`, in the WSL distro `Ubuntu` (26.04; `flatpak` 1.16.6,
  `flatpak-builder` 1.4.8, user installation). The first Flatpak build since `openjp2`,
  `wgpu` and the raw decoder were added. No errors and no Rust warnings; bundle 10 MB.
- Checked in the installed app: the three binaries, both `.filmdb` files,
  `decoders/rawler.ron`, notices, licenses and icon are present; `ldd` finds every
  library in the sandbox; `desktop-file-validate` passes; `scannercraft-cli --help` runs;
  the GUI ran 25 s on Wayland with no panic and registered the `rawler` decoder.
- Fixed: metainfo `project_license` was `LicenseRef-proprietary`, now `MIT OR Apache-2.0`
  (`appstreamcli validate` passes; one info: `developer-info-missing`).
- WSLg-only limits, not packaging faults: inside the sandbox wgpu falls back to `llvmpipe`
  (`/dev/dxg` is visible but WSL's `/usr/lib/wsl/lib` is not), and the clipboard does not
  start (WSLg lacks the Wayland data-control protocol; no X11 socket with Wayland present).
- Local recipe: export `HEAD` with `git archive`, run `cargo vendor --locked` (Windows
  cargo is fine), copy into `~/flatpak-test/src` on the WSL ext4 disk, then the commands
  in `packaging/README.md`. Run Windows-side `wsl.exe` calls with `MSYS_NO_PATHCONV=1`
  from Git Bash.
- **Still open:** the GUI by eye; a scan through the Flatpak (udev rule on the host); a
  native Linux desktop (Wayland and X11) with a real GPU; the CI Flatpak workflow run.

## Previous work — opened-file mode (2026-11-29)

- When a file is opened instead of scanned (ui spec §5g): Scan becomes **Save**; Batch
  Scan, Exp. Merge, the Transparency (holder) button and Image ▸ Scanmode, the Frame button
  and menu, and the Navigator are hidden; Scan Dimensions is titled **Image Dimensions**,
  with read-only Image / Resolution / Size / Output rows in place of Preset and Res., and
  no Expert Settings. Opening a file sets the output resolution to the file's, Zoom % 100.
- **Full-bed files** (one frame covering the whole scan area, saved to cut later) keep
  Frame and the Navigator, offer **Batch Save** (same Output folder and naming as Batch
  Scan), keep the RAW depths, set the holder, and find frames on load as after a prescan
  (on a 300 ppi working copy for large files).
- Recognised by a new XMP block in our own namespace
  (`http://confusionmatrix0.github.io/scannercraft/ns/scan/1.0/`, prefix `scscan`: area, ppi,
  area size, Rot/Flip at save), written into TIFF/DNG whenever a scanned frame covers the
  whole area (any depth); a marked file is turned back to the scanner's orientation and
  shown with the recorded Rot/Flip. Fallback: pixel size = a scan area at the file's ppi
  (±1 %), used as stored (output spec §5g).
- Decisions settled with the user: marker + size fallback; Batch Save = Batch Scan's
  folder and naming; Image Dimensions shows pixel size, ppi and physical size.
- Code: `fileout::scan_area`, `film_base::xmp_packet_blocks`, `SourceKind` in `app.rs`,
  `image_dimension_rows` in `app/panels.rs`, `worker::load` / `export`. Tests:
  `scan_area` unit tests, `filein` round trip, `gui` `full_bed_file_is_recognised_and_turned_back`.
- **User-checked 2026-11-29 in the app and on hardware**: a full-bed 48 Bit RAW + IR scan
  of the 35 mm holder at 2400 ppi saved, reopened with 12 frames found, zoom + IR Dust
  worked. Open questions: ui spec Q5, output spec Q12.
- Fixes from that check:
  - Opening the 14160 × 23280 px file crashed (GPU out of memory, 1:1 preview). Full-bed
    files are now previewed like a prescan (1400 px), other files over 50 MP on a 50 MP
    copy; zoom and Save read the full file (ui spec §5g).
  - The infrared check refused a real, nearly all-dark full-bed infrared pass (line
    medians 1.06 / 1.18 / 1.24 %). It now compares per-sample line ratios on samples
    whose brightest line is ≥ 5 % (protocol spec §6.4, `pipeline::check_infrared`).
  - Infrared beside a DNG is now `<name>_ir.dng` (one-channel Linear DNG), read back on
    open (output spec Q8, input spec §1).
  - Aspect As Shot on a full-bed file keeps the frame's own aspect, so Auto Fit no longer
    narrows frames (ui spec §5g).
  - Save / Batch Save have their own toolbar icons (a page with a down arrow; two pages).

## Previous: film base in RAW negatives (2026-11-29)

- A RAW negative (TIFF or DNG) cropped inside the picture holds no bare film, so the base
  measured around the frame on the prescan is written into the file: an XMP block in our
  own namespace (`http://confusionmatrix0.github.io/scannercraft/ns/film/1.0/`, prefix
  `scfilm`) in IFD0's packet. No industry standard exists for this (output spec §5f).
- On open, a valid block sets the frame to Negative with that base ("From file (Auto, N
  readings)"); a picked base overrides it, and Auto falls back to it when the search finds
  nothing. Film base controls now work on RAW negative frames.
- `fileout::film_base`, `filein::LoadedImage::xmp`, `build::film_base_xmp`. Tests include
  `raw_negative_film_base_end_to_end` (ignored; needs `SCANNERCRAFT_TESTDATA`).
- **User-checked on hardware (2026-11-29)**; on `main` and `origin/main`.

## Previous: Curves "Luminance only" (2026-11-29)

- On the user's request (curves spec Q3): a **Luminance only** checkbox in the Curves panel,
  above Refine Saturation, shown once a curve is shaped. The Region and RGB curves then
  change each pixel's luma and move R, G and B together, keeping hue and chroma; channels
  pushed out of range are pulled back towards the new luma. Red/Green/Blue curves still
  run per channel afterwards (curves spec §3f).
- `imgproc::curves` (`luminance_shift`, `CurveTables::luminance`), GPU post pass (flag
  bit 5, a fourth table in the curve buffer), `CurvesSettings::luminance` (saved with the
  frame). Tests: `luminance_mode_keeps_hue_and_chroma`,
  `luminance_mode_matches_normal_mode_on_grey_and_keeps_luma_when_clipping`, and
  `gpu_curves_match_cpu` now also covers the mode (within 1 level of 8 bits). 317 tests.
- Also fixed in the spec: the GPU uses the same 65 536-entry tables as the CPU (it said
  1024-entry `f32`).
- **User-checked in the app (2026-11-29)**; on `main` and `origin/main` as `14f1a1a`.

## Previous: open spec questions pass finished (2026-11-29)

- Every open question in `research/` now carries a verdict: **Ours decided** (written down
  from what the code does), *Needs hardware* (added to README "Pending hardware checks":
  Event Manager, position jump, the `02 12 01 00` packet, ME channel ratios, scanner channel
  responses), *a product decision for the user*, or *open for full coverage*
  (reference software internals only). README states the scheme above the spec table.
- No code changes, apart from the test folders moving: the user's Desktop "<Film> Test"
  folders now live in `testdata\` (git-ignored); the soft-dust sweep test default and
  doc references point there.

## Previous: negative Q9, the reference software's bluer look (2026-11-28)

- Measured on the Portra 400 frame with our chain run on the reference software's own raw
  (pixel-aligned with its output). It is a grey-axis tilt, not saturation: ours is
  6–8 b* yellower in shadows and lower mid-tones, because our red and green are lighter
  there (blue matches). Same tilt with our generic curve; not caused by the stock fitting
  or auto-neutralise. Details in negative spec Q9.
- **User decision: keep ours.** No pipeline change.
- `gui` test `color_raw_compare` now loads the workspace `profiles.filmdb` (a test binary
  did not find it, so Kodak Portra 400 was silently missing). New diagnostics in
  `crates/fileout/examples`: `color_compare` (Lab by hue and by L* band), `chan_map`
  (per-channel transfer), `side_by_side`.
- Still open in Q9: placing the frame's clearest level on the stock curve. A shift tried
  here removed the 3 L* lift of the lower mid-tones on this frame; the rebate film base
  (§5.4b) covers it in the app when bare film is visible.

For the next session working on ScannerCraft. Read `CLAUDE.md` and `AGENTS.md`
first; they hold the project rules. This file covers the current state and the next job.
Delete or update it when the work below is done.

## Previous milestone: Auto Fit on half-frames (`faa663a`, on `main` and `origin/main`, 2026-11-28)

- **Problem:** on the 35 mm half-frame holder, Auto Fit put the left/right edges on the
  dark holder edge instead of the picture edge, or dropped a side (3 edges found). The
  film-base strip between picture and holder is only ~10–15 px at zoom resolution, and the
  out-of-focus holder edge is a soft ramp that classifies as picture.
- **Fix (`imgproc::frames::find_profile_edge`, frames spec §3e step 4):** the
  start-in-surround test looks over a longer outer lead; the step direction is taken
  against the surround run directly outside the crossing only, and the step search does
  not go outward past that run. On 4 real dumps all edges now sit inside the picture.
  Test `fit_zoomed_frame_finds_half_frame_edges_inside_narrow_rebate` (fails on the old
  logic). Large-frame tests unchanged.
- **Debug aids:** `SCANNERCRAFT_AUTOFIT_DUMP=<dir>` makes the app save each zoomed image
  Auto Fit receives (16-bit TIFF) plus the fit result (`.txt`). The example
  `cargo run --release -p fileout --example autofit_probe -- neg <out_dir> <tif>...`
  re-runs the fit on dumps and draws it (`PROBE_FULL=1` adds 1:1 corner/edge tiles).
  Dumps of the 4 test frames are in `testdata\Half Frame Test\autofit`.
- **User-tested in the app [HW 2026-11-28]:** 3 more half-frames, 2 good, 1 borderline
  (accepted). The borderline fit sits within 1–2 px of the edge midpoints. The edges fade
  over ~8 px, the gate is slightly out of square (edge tilts 0.17–0.38°) and its corners
  are rounded. Possible follow-up: place edges at the picture-side end of the fade instead
  of its midpoint.

## Earlier: tester feedback round (`566e1f2`, on `main`, 2026-11-28)

From a list of bugs and tester feedback. Built; fmt, clippy and all 314 tests pass. **Not yet checked by
hand in the app or on the scanner.**
- **Fixed: a batch scan at 48 Bit RAW with IR Dust on saved no `_ir.tif`.** The `_ir.tif`
  was only written for "48 Bit RAW + IR". Now any RAW scan that has an infrared pass
  writes it (`worker::export`, file output spec §6 Q8; test
  `raw_ir_writes_sibling_ir_and_dng_writes`).
- **Fixed: a prescan started over an opened file was drawn stretched** to the file's shape
  (and kept its zoom). `canvas.rs` now sizes a streaming full prescan from the live
  texture (frames spec §2.5).
- **Loupe:** one 260 px window with a Measure / Magnify toggle in the header (Radius only
  in Measure; `prefs.ron` `loupe_magnify`). It can be **locked** with a padlock button,
  `L`, or a middle click on the preview. Detail tools switch it on in Magnify when their
  first panel opens and restore it when the last one closes. Its ✕ now closes it while a
  tool is open and does not collapse the tools (ui-layout spec, Loupe).
- **Weak text** is drawn at 0.85 alpha (was egui's 0.6): same grey, easier to read.
- **Job Manager:** a Frame Naming button (tag icon) next to Batch Scan opens the naming
  fields in a popup.
- **Tool strip:** Zoom In and Zoom Out buttons (magnifier + / −) replace the zoom toggle.
- **Options:** tabbed pages (Automatic, Frame Naming, Interface, File Input, File Output),
  rewritten labels and tips, Frame Sorting as pictures (`sort_order_button`, test
  `sort_pictures_follow_the_order_codes`), and Find Frames / Auto Fit insets from −20 to
  +20 % (negative is an outset; `imgproc::frames::fit_zoomed_frame` takes it too).
- **Input Histogram:** a "Show output" overlay (on by default) draws the processed
  preview's histogram as a line over the input bars, so it moves with Picture Settings.
- **User frame sizes:** Scan Dimensions ▸ Format ▸ **Add Frame Size…** (label, width ×
  height in mm) adds a size to the Format list (✕ removes it) and to Frame ▸ Find Frames;
  saved in `prefs.ron` `custom_formats`. Replaces the old Options ▸ Custom frame size
  (`find_custom_mm` is no longer read). Test
  `an_added_frame_size_is_matched_after_the_built_in_ones`.
- **Curves tool (new, built 2026-11-28 after LightCraft, the user's reference,
  github.com/storytold/lightcraft; spec `research/curves-tool.md`):**
  - `imgproc::curves`: monotone cubic point curves, the four-region curve, 65 536-entry
    tables composed Region → RGB → channel, Refine Saturation (our formula), presets.
  - `pipeline::chain` stage `curves` (order spec step 12e, after Picture Settings and
    selective color, before sharpening). GPU: post pass bit 4 + binding 5 curve table;
    parity test `gpu_curves_match_cpu` (≤ 1 level of 8 bits).
  - Panel `gui::app::curves`: channel row (Region, RGB, R, G, B; double-click resets),
    graph gestures (click/drag adds, drag moves, double-click removes, Alt = fine),
    region drag, presets with Save Point Curve… (`prefs.ron` `curve_presets`), Reset,
    Refine Saturation, and the targeted adjustment toggle
    (drag up/down on the preview; Esc stops). Top-toolbar button right of Histogram and Tools ▸ Filters entry. Only Refine Saturation as a slider, hidden until a curve is shaped; no footer Reset (the header icon resets); channel boxes as in the Input Histogram; both histograms now share one soft fill.
  - **Not checked by hand in the app yet**: the gestures, the targeted adjustment and the
    look of the panel. Open: a luminance-only mode (Q3).

## Previous milestone: Zoomed-frame Auto Fit, ±5% format tolerance, Find Frames Inset & macOS USB hardware fix (`zoom-frame-fit`, fast-forwarded to `main`)

- **Zoomed-in frame edge & angle detection (`imgproc::frames::fit_zoomed_frame`, `research/frame-finding.md` §3e):**
  - Detects all four picture boundaries (top, bottom, left, right) and solves for the shared optimum tilt angle ($\pm 10^\circ$, coarse-to-fine with step-normalized $\pm 1$ px directional log-luminance sharpness) on any zoomed-in view (scanner zoom prescan or zoomed-in opened file).
  - Applies configurable per-side **Auto Fit inset** (default `0.5 %`, persisted in `prefs.ron` under **Options ▸ Automatic**), clamps all rotated corners inside the zoomed crop when an edge is clipped, and respects active per-frame **Aspect** locks by inscribing the largest centered rectangle of the locked ratio inside the detected picture area.
  - Wired into the left tool strip (**Auto Fit**) and **Frame ▸ Fit & Straighten Frame**. User-tested on Windows.
- **±5 % film format tolerance (`crates/gui/src/app/panels.rs` `match_format_preset`):**
  - Replaced the fixed `±0.6 mm` check in **Scan Dimensions ▸ Format** with a ±5 % relative tolerance picking the closest standard preset (direct or bed-fitted) before falling back to `Custom`.
- **Find Frames: Inset (`crates/gui/src/state.rs`, `persist.rs`, `app.rs`):**
  - Switched **Options ▸ Automatic ▸ Find Frames: Outset** (integer) to **Find Frames: Inset** (float `0.0–20.0 %`, 1 decimal place) for consistency with **Auto Fit inset**.
- **macOS USB hardware fix [HW 2026-11-28] (`crates/scan-usb/src/lib.rs`):**
  - On macOS, IOKit leaves vendor-specific USB scanners unconfigured (`configuration == 0`), causing `active_configuration()` to fail with `"device is not configured"`. `UsbTransport::open_locked` now explicitly selects the first USB configuration via `device.set_configuration(val)` when unconfigured. Verified on real Apple Silicon macOS hardware with a connected Epson scanner.

## Previous milestone: code audit, Batches A–D (`65312f8`, `41075ff`, `cac720a`, `c84eb5b`, on `main` and `origin/main`)

Bug fixes and tidying across the workspace. None of it touched `research/`; the commits
have titles only. Reviewed afterwards: fmt, clippy (`-D warnings`) and all **283**
workspace tests pass (7 ignored); the GPU parity tests run on a real adapter.

- **Batch A (GPU / GUI / CLI):**
  - **GPU IR Dust moved the infrared plane the wrong way** (`irdust.wgsl` `ir_prep` read
    `x - dx`; the CPU `dust::register::shift` reads `x + dx`). Only visible with a
    non-zero offset, e.g. E100 at 2400 ppi `(+3, +1)`. New test
    `gpu_irdust_matches_cpu_with_nonzero_offset`. The registration cache key now includes
    the fixed offset.
  - Multi-frame GPU detail pass copies the input texture first, so pixels outside the
    frame stay valid; `pre_basic` no longer applies the base table twice on post-dust input.
  - GPU Software Dust readbacks return `None` instead of panicking.
  - Preview errors arrive as `Msg::PreviewError` and no longer clear the scanner `busy`
    state; full-cover detection ignores rotated (OBB) frames.
  - Mask / brush coordinates are right on rotated frames (`canvas.rs`, `loupe.rs`); black
    and white point clamps can no longer cross (`app.rs`, `panels.rs`).
  - CLI: a grey scan uses a gamma 2.2 grey working profile (`ProfileSource::GammaGray`)
    instead of sRGB, and RAW output embeds linear grey / linear sRGB.
- **Batch B (input checks):** overflow and bounds checks in `filein` (Linear DNG strips,
  64 MiB tag cap, PPM size, plugin magic offsets, non-ASCII hex), 64 MiB cap on a scanner
  data block (`scan-proto` session; spec keeps blocks ≤ 16 MB), `saturating_add` in
  `total_blocks`, `nusb` drain limited to 60 s and restoring the previous read timeout,
  `usbscan` passes null for empty IOCTL buffers and rejects a short device descriptor,
  PNG writer `finish()`, raw-decoder flush, CMS rejects channel counts other than 1/3 and
  supports grey proofing, and empty-image / zero-dpi / non-finite guards in `imgproc`
  (`frames`, `geometry`, `local`, `basic`, `multiexp`, `negative::base`, `dust`) and
  `pipeline`. The slide dye LUT cache is capped at 32 entries.
- **Batch C:** `Image16::id()` (a counter, new on every construction and clone) replaces
  `Arc` pointer addresses in every CPU and GPU cache key, so a reused address can no longer
  show a stale image. Settings files are written to `*.ron.tmp` and renamed. Export names
  replace characters Windows rejects and de-duplicate case-insensitively. Preset, frame set
  and metadata preset errors are shown. The cancel flag is reset when a task is sent, not
  when the worker picks it up. The Loupe "before" swatch runs on `ui_proxy`. Shifted
  variance in `irdust.wgsl` (`ir_detect`, `is_flat`) avoids f32 cancellation; detail
  filters clamp at the frame edge in multi-frame mode. File-size estimate uses
  `effective_ppi()`.
- **Batch D:** `crates/gpu/src/tests.rs` and `crates/gui/src/app/dialogs.rs` split out
  (checked: pure moves), unused detail-filter bindings 3 and 5 removed, the old Shadows
  tool panel body removed, `persist::list_ron_names` shared by the three list functions,
  `readback_display_rgba8` reuses `readback_display_patch`.

**Open from the audit:**
- **Hardware smoke test of the transport changes.**
  - ~~`usbscan` (Windows)~~ **Done [HW 2026-11-28]** with the release CLI on the GT-X980:
    `list` and `info` open the still-image driver (device-descriptor check and null IOCTL
    buffers pass; lamp not busy, both TPUs, 16-bit), and `scan --infrared` (film area 1,
    300 ppi, 1 inch) received both 540 000-byte passes in 23 s, the infrared pass passing
    the three-line check.
  - A prescan from the desktop app through `usbscan` worked (user-checked 2026-11-28).
  - ~~`nusb`~~ **Done [HW 2026-11-28, user-checked]:** under WSL `Ubuntu` with the
    Linux build of `76b73f3`, a prescan interrupted by closing the app mid-transfer was
    recovered on the next start, and the following prescan completed. Background:
    prescan and scan already worked on WSL2 Ubuntu over `usbipd` on 2026-11-27
    (see "Linux native x86_64 build" below), but that predates Batch B (`41075ff`), which
    changed only `UsbTransport::drain` (60 s limit, restores the previous read timeout).
    `drain` runs only in the recovery inside `scan_usb::open_scanner`, when the first
    status query fails because the scanner is still mid-transfer; a clean in-app cancel
    does not reach it. That path is what the check above exercised.
- ~~Re-check GPU IR Dust in the app~~ **Done (2026-11-28, user-checked):** on a frame with a non-zero offset (E100 2400 ppi
  `testdata/hw-2026-11-27/e100_frame4_2400.tif`): marks should now sit on the specks.
  - First try (2026-11-28) showed an almost solid red mask. Cause: the app took
    `e100_frame4_2400_ir.tif` (an RGB processed output) as the infrared plane instead of
    `-ir.tif`, and the GPU read the 3-channel data as one channel. Not an audit
    regression. **Fixed:** sibling lookup now takes only a single-channel file
    (`worker::sibling_ir`, file input spec §1), and the GPU preview skips IR Dust when the
    infrared is not one channel of the image's size. Headless, the GPU and CPU then mark
    about the same pixels (157 k vs 163 k of 7.8 M, offset (3, 1)). The user confirmed the mask looks right in the app.
- ~~Grey output profile differs between CLI and app.~~ **Done (2026-11-28):** both embed
  gamma 2.2 grey (D65) in processed grey files and sRGB in color ones, through
  `ProfileSource::working(grey)` (`colormgmt`), used by the CLI and `build::output_profile`.
  Rule in `research/file-output.md` §5e; test
  `processed_grey_embeds_the_same_grey_profile_as_the_cli`. Checked end to end through
  the app's export code (2026-11-28): 16 Bit and 16 → 8 Bit TIFF and 16 → 8 Bit JPEG
  carry the 348-byte gamma 2.2 grey profile; 48 Bit TIFF carries sRGB.
- ~~`geometry::Rotation::apply` 360° wrap~~ **Done (2026-11-28):** a wrapped angle of
  exactly `360.0` (from `rem_euclid` on a negative angle within ~3e-14 of zero) now maps
  to `0.0` and takes the exact copy path; test `tiny_negative_angle_wraps_to_zero_not_360`.
- ~~`multiexp::channel_factors` long-pass 0 samples~~ **Done (2026-11-28):** recorded as a
  sample rule in `research/multi-exposure.md` §4b (marked [I], not re-measured on hardware).
- ~~Loupe Radius mismatch~~ **Done (2026-11-28):** Radius counts "after" pixels, and the
  "before" window (on `ui_proxy`) covers the same picture area (`canvas.rs`
  `mean_in_box`, ui spec §4.2b "Radius window"). User-checked in the app 2026-11-28.

## Open spec questions pass (2026-11-28, in progress)

Triage of every spec's "Open questions": (A) ours already decides it, so write it down;
(B) product decisions for the user; (C) needs hardware (goes to the next scanner session);
(D) only the reference software's internals.
- **A, done:**
  - USM Q2 (own presets) and Q3 (clamp-to-edge for blur and min/max window).
  - Scale/rotate Q4 destination size: a turned frame is read as its bounding box and
    straightened into the frame's own size, in §2a. The 90° direction stays open.
  - Frames/prescan Q4: the bounding-box scan area.
  - Shadow recovery Q2: f = 1 at g = 0.
  - File output Q2 (BigTIFF above 0xF000_0000 uncompressed bytes) and Q8 (DNG never
    carries infrared; `_ir.tif` beside it).
- **Tone Q6 was a real bug, fixed:** the anchor remap's top breakpoint used `yw` while U is
  relative to `yb`. With the automatics' target black 0.02 and a neutral-pipette anchor,
  the upper half ignored the white target and stepped down at the last level. Ours now uses
  `yw − yb` (tone spec §2.5 "Ours"; test
  `anchors_keep_the_white_target_when_target_black_is_above_zero`). Not checked by hand
  in the app; neutral pipette plus Auto highlights now end at the 0.98 target.
- **D:** questions only about other vendors' SDKs, the plug-in DLL slots, Photoshop and
  JobMonitor, descreening, edition differences, settings and preview-cache import, the
  legacy IR layout and model ids are tagged "Not needed by ScannerCraft (…); open for full
  coverage", not closed.
- **B, file input (user decisions 2026-11-28):**
  - **Q1 done:** compressed Linear DNGs open in-process. `filein::ljpeg` is a general T.81
    lossless JPEG decoder (predictors 1–7, multiple tables, restarts, point transform), and
    `filein::dng` reads strips or tiles in parallel (file input spec §3.2a). Our own Lossless
    JPEG DNGs round-trip bit for bit. Camera-DNG tiles decode cleanly, but no reference
    comparison was made.
  - **Q2 done:** Options ▸ File Input ▸ Camera RAW white balance (As Shot / None (Unity)),
    `prefs.ron` `raw_white_balance`, sent with each open (§5). User-checked.
  - **Q3 done:** the user chose "the profile replaces gamma" and "on by default". An opened
    file's embedded RGB profile converts the file to linear sRGB exactly (LittleCMS, no
    optimisation, about 0.25 s for 27 MP) at the film color stage of Positive frames, then
    the usual positive gamma encodes it (file input spec §5a). Negatives and Slide Film
    ignore it, and our own linear-sRGB RAW profile counts as "nothing to convert".
    - The GPU continues from the CPU-converted cached image (`gpu::supports_chain` declines
      such a chain otherwise).
    - Status bar Input Profile menu, `prefs.ron` `use_embedded_profile`.
    - The Input Histogram now includes the film color stage, as auto levels do, which also
      fixes the same mismatch with Slide Film.
    - A table-on-GPU approach was measured first and dropped: up to 27 levels off on Adobe
      RGB.
    - User-checked in the app (2026-11-28), together with Q1 and Q2: all three work as
      described.
- **Tone Q8 compared (2026-11-28):** on the reference software's own E100 raw, our chain keeps deep
  blacks (luminance p1/p50/p99 21/50/229 against its 51/77/236) and is 13–15 L* darker,
  6–11 a* less red. The user already preferred ours, so nothing changes (tone spec Q8).
- **Embedded profile fix from that test:** The reference software's RAW files carry its scanner
  profile (class `scnr`, "EPSON GT-X980 - reflective"). Applied before the gamma, it ruined
  colors (red façade orange-brown). On the user's decision, scanner-class profiles now go
  after the positive gamma, as the reference software applies them; display and color-space profiles
  keep the before-gamma rule (file input spec §5a). Checked on the E100 raw: colors match
  the reference software's output again. User-checked in the app (2026-11-28).
- ~~Negative Q9~~ **Done 2026-11-28** (kept ours, see above). ~~The remaining A/C/D
  questions~~ **Done 2026-11-29** (see "Open spec questions pass finished").

## Earlier milestones (2026-11-27 – 2026-11-28)

- **External `slides.filmdb`, Slide Profile Editor, and rotated-frame OBB clipping (`48c1692`, on `main`):**
  - Replaced compiled-in `slidefilm_dyes.rs` with external `slides.filmdb` (`SLIDEDB 1` format) including Kodachrome 64, Ektachrome 100D, and Fujichrome profiles (Velvia, Provia, Astia, Sensia), plus an in-app **Slide Profile Editor** (`crates/imgproc/src/slidefilm.rs`, `crates/gui`, `crates/app`, `research/color-adjust.md`).
  - Added rotated-frame oriented bounding box (OBB) clipping on the GPU fast path (`crates/gpu/src/lib.rs`, shaders) and bundled `slides.filmdb` in Linux, macOS, and Flatpak packaging.
- **GT-X980 optical holder-ID hole detection, fiducial slot templates, and ME gain sweep (`a00de99`, `90cc1b6`, on `main`):**
  - Prescanned all four empty GT-X980 holders (35 mm strip, 35 mm slide, medium format, 4×5) and measured peg-hole play; implemented optical holder-ID hole detection and fiducial slot templates in `crates/imgproc/src/frames.rs` (`research/frame-finding.md` §3d) and wired into `gui` and `scannercraft-cli`.
  - Recorded GT-X980 multi-exposure gain sweep and 2×/4× multi-sampling measurements.
- **Spec clean-ups & Kodachrome local IR tolerance (branch `spec-cleanup-kodachrome-ir`):**
  - **Kodachrome IR dust local tolerance (`research/infrared-dust-removal.md` §2a, Q2):** `leak::correct_with_gain` now returns per-pixel Q8.8 noise-amplification gain (`max(g_eff, 1.0)`); both CPU (`imgproc::dust::detect`) and GPU (`crates/gpu/src/irdust.rs`, `irdust.wgsl`, packed into the unused upper 16 bits of `ir_reg_tex`) scale §4 detection tolerance locally. Measured on `testdata/slide-2026-11-22/KC_IR_Test_1.tif`: deep-shadow (`g_eff ≥ 1.4`) false noise marks drop by **82 %** at `s=10` (5 769 → 1 043) and **86 %** at `s=12` (15 057 → 2 110) while preserving opaque dust and clear-area detection.
  - **JPEG 2000 quality mapping (`research/file-output.md` §5b, `crates/fileout/src/jp2.rs`):** Empirically verified `20 + 0.3·q` dB on a real 2400 ppi processed slide (`KC_Test_1_SF`, 8-bit and 16-bit): exact PSNR tracking, strictly monotonic sizes, 12.0× (16-bit) / 9.4× (8-bit) at `q=100` (50 dB); added monotonicity unit test and documented Lossless recommendation for dark linear RAW scans.
  - **Slide red-channel quirk (`research/tone-gamma.md` Q9):** Closed as a vendor quirk we deliberately do not reproduce (uniform `0.02 / 0.98` targets across R, G, B keep highlights and shadows neutral).
  - **License (`MIT OR Apache-2.0`):** Added `LICENSE-MIT`, `LICENSE-APACHE`, updated workspace `Cargo.toml` (`license = "MIT OR Apache-2.0"`, keeping `crates/raw-decoder` at `LGPL-2.1-only` for `rawler`), updated `README.md` and `THIRD-PARTY-NOTICES.md` (`slides.filmdb`).
  - **Windows release packaging & installer:** Added `packaging/windows/package-zip.ps1` (portable `.zip`), `packaging/windows/ScannerCraft.iss` (per-user Inno Setup `.exe`), manual GitHub Actions workflow `.github/workflows/windows-release.yml`, and updated `packaging/README.md`.

## Previous milestone: Linux native x86_64 build, GPU storage-format fix, and first `nusb` hardware test

- **Done (user-tested on WSL2 Ubuntu with a live GT-X980 over `usbipd` + `nusb`):**
  - Added portable native Linux packaging (`packaging/linux/package-tarball.sh`) and manual GitHub Actions workflow `.github/workflows/linux-release.yml` (`ubuntu-22.04` / glibc 2.35 for broad distro compatibility, `LCMS2_STATIC=1`, `ldd` check, bundles `ScannerCraft`, `scannercraft-cli`, `scannercraft-raw-decoder`, `profiles.filmdb`, `decoders/`, `70-scannercraft-epson.rules`, `THIRD-PARTY-NOTICES.md`, `README-Linux.txt`) and updated `packaging/README.md`.
  - Fixed non-portable `wgpu` storage texture formats caught on first Linux launch: changed `detail_mm` (`crates/gpu/src/lib.rs`, `shaders/detail_filters.wgsl`) from `Rg32Float` → `Rgba32Float` and `ir_box2` (`crates/gpu/src/irdust.rs`, `shaders/irdust.wgsl`) from `Rg32Uint` → `Rgba32Uint` so all storage textures use formats universally supported across Vulkan, OpenGL/EGL, DX12, and Metal.
  - Verified end-to-end on Linux with a real GT-X980 over `nusb` (first hardware test of the `nusb` transport): prescan/scan, GPU shaders (USM, IR/Software Dust), `rawler` camera RAW plugin discovery, `profiles.filmdb`, and file dialogs all worked cleanly.
  - Silenced harmless `winit::platform_impl::linux::wayland::window::state` cursor-theme `WARN` spam in `crates/gui/src/main.rs` (default `env_logger` filter + `--debug` `RingLogger`).
  - Audited and updated Flatpak packaging (`packaging/flatpak/io.github.confusionmatrix0.ScannerCraft.yml` now sets `LCMS2_STATIC=1` and skips `testdata`; cleaned up `.desktop` keywords/MIME types).
- **Still open for Linux:**
  - Trigger manual **Actions ▸ Flatpak ▸ Run workflow** to verify the `.flatpak` bundle builds and runs cleanly after `openjp2`, `wgpu`, and `raw-decoder` additions.
  - Test on a real Linux desktop (Wayland & X11 outside WSLg — WSLg's Weston compositor crashes on Wayland window resize, avoided in WSL2 with `WAYLAND_DISPLAY= ./ScannerCraft`; also keep an eye on small Loupe pixel offset right after X11 resize, which happened once in WSLg and did not reproduce).

### Running the Linux build in WSL with the scanner (setup notes, 2026-11-28)

Second Linux run, for the post-audit `nusb` check. Build: **Actions ▸ Linux Release Build**
on `main` (`76b73f3`, run 46177961003, tests skipped), unpacked in the WSL distro
**`Ubuntu`** (26.04) at `~/ScannerCraft-5771ddd/ScannerCraft-0.1.0-linux-x86_64/`.
`Ubuntu-22.04` stays reserved for SANE (CLAUDE.md). Problems met, in order:

1. **X11 start-up panic** "Library libxkbcommon-x11.so could not be loaded": `Ubuntu` lacks
   `libxkbcommon-x11-0` (`Ubuntu-22.04` has it). The library is loaded at start-up, so the
   release workflow's `ldd` check misses it. Either `sudo apt install libxkbcommon-x11-0`,
   or run on Wayland (leave `WAYLAND_DISPLAY` set; don't resize the window under WSLg).
   README-Linux.txt section 4 now lists all such packages (`b0b208b`).
2. **`sudo ./ScannerCraft` falls back to X11**: `sudo` drops `WAYLAND_DISPLAY` /
   `XDG_RUNTIME_DIR`, so it hits problem 1. Don't use `sudo`; fix permissions (4) instead.
3. **`usbipd attach` failed**: "The VBoxUsbMon driver is not correctly installed". An
   uninstalled VirtualBox 7.2.22 had removed the `VBoxUsbMon` service but left its newer
   7.2.22 drivers (`oem98.inf` `vboxusb.inf`, `oem99.inf` `vboxusbmon.inf`,
   `System32\drivers\VBoxUSBMon.sys`); repairing usbipd-win 5.3.0 (ships 7.2.2) did not
   restore it. **Fixed by reinstalling VirtualBox**, then starting the `usbipd` service
   (elevated `Start-Service usbipd`, or reboot). Attach with
   `usbipd attach --wsl --busid 2-3`; `usbipd detach --busid 2-3` gives the scanner back
   to Windows.
4. **"USB: permission denied (errno 13)"**: the node (`/dev/bus/usb/001/002`) stayed
   `root:root 0664`. The udev rule's `TAG+="uaccess"` only grants access to a user at a
   local seat, and WSL sessions have none (`loginctl` shows no SEAT). The rule now also
   sets `GROUP="plugdev", MODE="0660"` (`e46a676`); the user is in `plugdev`. Install it
   with `sudo cp …/70-scannercraft-epson.rules /etc/udev/rules.d/`, reload and trigger,
   and re-attach if the node keeps its old mode.

With these, the scanner works from WSL `Ubuntu` over `nusb`, including recovery after an
interrupted prescan (both user-checked 2026-11-28; audit item above closed).

## Previous milestone: 35 mm half-frame support, Find Frames & zoom/aspect fixes, and Frame Naming (`half-frame-format`, fast-forwarded to `main`)

- **Done (user-tested on a live GT-X980 35 mm half-frame holder with 31 frames):**
  - Removed obsolete merged worktrees (`.claude/worktrees/*`) and eight merged local branches.
  - Added 35 mm half-frame (`18 × 24 mm`) support to `imgproc::frames` (`FRAME_LENGTHS_MM`, `research/frame-finding.md` §3a), `Frame ▸ Find Frames ▸ Filmstrip 35 mm Half-Frame`, and **Scan Dimensions** format presets.
  - Hardened `imgproc::frames` against real half-frame edge cases: excluded `±2 mm` around open-light borders from `NegModel::base`, tightened gap majority smoothing to `±0.25 mm`, dropped pitch-black light-struck film leader runs (`p90 ≤ 1.5 × lit_t`), capped `PosModel` dark-gap threshold at `3%` of open light so dense negative rows never vote as slides, and expanded short interior frames (shadow-edge bites) back toward the reference length into excess inter-frame gaps.
  - Switched GUI `find_frames` to run on full-res raw prescans (`src.full` at `src.dpi`) instead of the downscaled overview proxy (`src.preview`), fixed the `auto_grads` index bug + added `auto_grad_cache`, and added `App::select_active` for instant overview frame switching across 30+ frames.
  - Fixed `AspectLock::AsShot` / `Original` to respect portrait/landscape orientation (and lock to frame aspect on scanner prescans rather than the whole flatbed), clamped orientation flips / format changes inside `zoom_rect` when zoomed in, and fixed the zoom low-res backdrop on the GPU fast path via `gpu.readback_display_patch` + `live_scan_has_frame`.
  - Added configurable **Options ▸ Frame Naming** (`Prefix`, `Separator`, `Number padding` incl. `Auto`, `Start at`, `Suffix`, live `Preview`, and **Rename Current Frames**), persisted in `prefs.ron` and wired into Find Frames and newly created frames.
  - Format, clippy (`-D warnings`), and all **276** workspace tests pass (7 ignored diagnostics/benchmarks).

## Previous milestone: UI polish, aspect-ratio locks, and GPU pipette/brush fixes (`ui-polish`, fast-forwarded to `main`)

- **Done (user-tested on 45 MP `.nef` and 2400 ppi `.tif` files):**
  - Disabled **IR Dust** on the tool strip/menu when an opened file has no embedded or sibling IR channel, and added **Image ▸ Load IR Channel…** (plus a **Load IR…** button in the IR Dust panel) to attach a separate IR TIFF from any folder or filename.
  - Added active tool focus highlight (blue accent border/title) and **`Ctrl+T`** shortcut to toggle the focused tool's enable pill switch.
  - Disabled `48 Bit RAW` and `48 Bit RAW + IR` depth options when a file is already loaded (auto-switching to `48 Bit` on open).
  - Opening a file via **Image ▸ Open** now initializes the active frame to the full image (`[0, 0, 1, 1]`), resets **Slide Film** to `None`, resets **Picture Settings** to `0`, and disables **Input Histogram**.
  - Fixed frame edge/corner dragging (`Drag::Move` clamps delta so the frame never shrinks) and ensured `Drag::Move` / `Drag::Resize` / `Drag::Rotate` always mark `dirty = true` on Positive images.
  - Preserved cached Exposure Merge (`ME`) passes when toggling the tool off/on or clicking **Scan ME Preview** on an unchanged frame.
  - Added per-frame **Aspect** ratio locks in **Scan Dimensions** (`Free`, `As Shot`, `Original`, `Custom` with typed `W : H` boxes, `1:1`, `2:1`, `3:2`, `4:3`, `5:4`, `7:5`, `11:8.5`, `16:9`, `16:10`), enforced strictly even when resizing into edges/corners.
  - Added proportional mouse-wheel brush resizing on the preview canvas (`1.15^(scroll_y / 50.0)`) for Dust Brushes and Spot Retouch, deferred heavy Software/IR Dust passes during active frame drags and brush strokes (60+ fps painting/dragging, full repair on mouse release).
  - Fixed **Show Black/White Point** on the GPU fast path (`extreme_in_rgba8` readback), **Show Film Base** coordinate normalization (`src.ui_proxy`), and **Set Black/White Point** click responsiveness + auto-revealing Input Histogram.

## Previous milestone: Modular file input & camera RAW support (`file-expansion`, fast-forwarded to `main`)

- **Done (user-tested on 45 MP Nikon `.nef` files):**
  - Added spec `research/file-input.md` (and updated `research/README.md`).
  - Created `crates/filein` (`unsafe_code = "deny"`): unified `LoadedImage` / `InputDecoder` trait / `DecoderRegistry` with header probing, dynamic file-dialog filter generation, built-in `TiffDecoder` (with infrared, BigTIFF, DPI) and `LinearDngDecoder` (reads full-res `SubIFD[0]` uncompressed `LinearRaw`), and zero-rebuild `ExternalDecoder` (`decoders/*.ron` manifests, direct `Command` with `CREATE_NO_WINDOW` on Windows, `Tiff16File` / `Ppm16Stdout` handoff).
  - Created standalone companion binary crate `crates/raw-decoder` (`scannercraft-raw-decoder`, `rawler 0.7.2`, LGPL-2.1-only) + `decoders/rawler.ron` + `decoders/README.md` supporting 31 camera RAW extensions (`.nef`, `.cr3`, `.cr2`, `.arw`, `.raf`, `.orf`, `.rw2`, `.pef`, `.dng`, `.3fr`, `.iiq`, etc.) developed to linear 16-bit RGB TIFF at 300 ppi. Isolates LGPL-2.1 from `ScannerCraft` and allows upgrading/adding camera RAW decoders without rebuilding `ScannerCraft`.
  - Wired `filein::DecoderRegistry` into `crates/gui` (`app.rs`, `worker.rs`) and `crates/app` (`scannercraft-cli`), plus `packaging/macos/package-dmg.sh`, `.github/workflows/macos-release.yml`, and `THIRD-PARTY-NOTICES.md`.
  - Fixed two GUI/GPU issues surfaced during 45 MP `.nef` (`8256×5504`) testing:
    1. Requested `adapter.limits()` in `crates/gui/src/main.rs` (raising `max_texture_dimension_2d` from 8192 → 16384 on DX12/Vulkan/Metal) and added `clamp_color_image` before `ctx.load_texture` in `app.rs` so oversized images never panic `egui-wgpu`.
    2. Added sub-millisecond `GpuPreview::readback_display_patch` (`crates/gpu/src/lib.rs`) and wired it into `sample_densitometer` (`canvas.rs`) and `loupe_view_cells` / `preview_status_bar` (`loupe.rs`), restoring both Loupes, `X`/`Y`, R/G/B/K readings, and status-bar buttons on the GPU fast path.
  - Format, clippy (`-D warnings`), and all **271** workspace tests pass (7 ignored diagnostics/benchmarks).

## Previous milestone: macOS Apple Silicon `.dmg` build (done; awaiting friend's test notes)

- **Done (on `main`, pushed as `92b3e53`):**
  - Added manual (`workflow_dispatch`) GitHub Actions workflow `.github/workflows/macos-release.yml`
    running on `macos-latest` (`aarch64-apple-darwin`) plus `packaging/macos/Info.plist` and
    `packaging/macos/package-dmg.sh` (bundles `ScannerCraft.app`, `profiles.filmdb`,
    `THIRD-PARTY-NOTICES.md`, `ScannerCraft.icns` rendered from the project SVG, ad-hoc signs,
    verifies via `otool -L` that no Homebrew/non-system dylibs are linked, and creates
    `ScannerCraft-<version>-macos-arm64.dmg` with `Applications` symlink + `README-macOS.txt`).
  - Fixed two real-world macOS issues caught on the friend's M4 MacBook Pro (macOS Tahoe 26.6.2):
    1. Switched `lcms2` to static linking (`Cargo.toml`, `LCMS2_STATIC=1`) so the binary does not
       dynamically link Homebrew's `/opt/homebrew/.../liblcms2.2.dylib`.
    2. Lifted the `tiff` crate's default 256 MiB decoder buffer limit (`Limits::unlimited()` in
       `crates/fileout/src/lib.rs`) so large 16-bit TIFFs (`_MJF9086.tif`, >256 MiB) open cleanly.
    3. Ignored leading `-` LaunchServices flags (e.g. `-psn_0_...`) in `crates/gui/src/app.rs`.
  - Confirmed launching on Apple Silicon M4 / macOS Tahoe 26.6.2 (after `xattr -cr`) and
    successfully loading a >256 MiB 16-bit TIFF.
- **Still open for macOS:**
  - Awaiting the friend's test feedback on Metal GPU responsiveness (Picture Settings, Sharpening,
    Software Dust, Slide Film, Negative profiles, Loupe, exports, Finder reveal, persistence) and
    whether macOS `Image Capture` / `ICADeviceBrowser` interferes with `nusb` claiming an Epson
    GT-X980 / V800 / V850 over USB.
  - Optional later: wire Apple Developer ID signing + `xcrun notarytool` notarization into
    `.github/workflows/macos-release.yml` once a Developer ID certificate is available so macOS
    users don't need `xattr -cr`.

## Where things stand

- Everything is on `main` (synced with `origin/main` at `c84eb5b`, Audit Batch D, plus
  this handoff update). Push only when the user says. **CI is manual-only**: builds run locally, and pushing does not
  start a GitHub build. Start CI by hand (Actions ▸ CI ▸ Run workflow, or macOS Release Build)
  only when the user asks. Work in a branch from `main` and fast-forward `main` only when the
  user says so.
- Format, clippy (0 warnings) and all **302** workspace tests pass (7 ignored
  diagnostics/benchmarks), checked 2026-11-28 after the audit.
- Test data is git-ignored and copied to the main checkout's `testdata/`:
  `hw-2026-11-21/` (raw holder prescan and 2400 ppi scans, with a README),
  `spectral_film_lut/` (film source data for `tools/import_spectral_film_lut.py`, plus
  `src/spectral_film_lut/data/reversal_film/` for `tools/import_slide_dyes.py`),
  `slide-2026-11-22/` (Kodachrome 64 RAW, RAW + IR and the reference software's output), and
  `slide_raw-2026-11-26/` (`Test Image 1 RAW.tif` + `_ir.tif`, 5230×5188, 27.1 MP, 2400 ppi
  benchmark file).

### Completed in 2026-11-26 session (all fast-forwarded to `main`)

| Work | Where | Benchmarks (27.1 MP, 2400 ppi) / State |
|---|---|---|
| Detail tools gated off on zoomed-out scanner overviews (item 7a) | `gui/src/build.rs`, `app.rs`, `panels.rs`, `research/frames-prescan.md`, `ui-layout.md` | Done & user-tested |
| Software Dust CPU Tier 1–3 optimizations | `imgproc/src/softdust.rs` | `analyze` 1.5 s → 1.2 s; `repair` 3.4 s → 229 ms; `paint_marks` 1.3 s → 81 ms |
| `eframe` `wgpu` switch + `ui_proxy` UI-thread offload (Phase 0) | `gui/Cargo.toml`, `state.rs`, `app.rs`, `panels.rs` | Smooth 60 fps frame drag/resize |
| `crates/gpu`: fused tone/color, Slide Film 33³ LUT, Negative CMS, B&W Mix, Saturation, GammaCorrection, 1/4-res Highlights/Shadows blur, USM (incl. Threshold), Grain, Mark overlay, multi-frame preview (Phases 1–2+) | `crates/gpu/src/lib.rs`, `shaders/tone_color.wgsl`, `basic_blur.wgsl`, `detail_filters.wgsl`, `mark_overlay.wgsl` | Warm Shadows + USM drag: **9.9 ms** (>100 fps) |
| `crates/gpu`: Software Dust `analyze()` & `repair()` on GPU (Phase 3) | `crates/gpu/src/softdust.rs`, `shaders/softdust_analyze.wgsl`, `softdust_repair.wgsl` | Cold `analyze`: **334 ms**; `repair` + render: **93 ms** (17 ms prep + 75 ms GPU) |
| `crates/gpu`: Infrared Dust Removal on GPU (detect, gain, region grow, extend, onion-peel inpaint, Mark overlay) | `crates/gpu/src/irdust.rs`, `shaders/irdust.wgsl` | Cold: **115 ms** (8.3× vs 961 ms CPU); warm slider drag: **49.5 ms** (19.4×) |
| Exposure Merge cached GPU handoff | `gui/src/worker.rs`, `app.rs`, `gpu/src/lib.rs` | Downstream edits stay real-time on GPU |
| Parallel TIFF file loading + zero-copy `Arc::clone` in `Source::new` + 1 MB `BufReader` + parallel GPU upload packing | `fileout/src/lib.rs`, `gui/src/worker.rs`, `state.rs`, `gpu/src/lib.rs` | Eliminated 163 MB redundant DPI re-read & 380 MB deep clones |

- **Open, in rough order** (details further down):
  1. ~~**Try in real use** the 2026-11-24 changes~~: **Done [HW 2026-11-27]** on a live 645
     color-negative strip (`testdata/hw-2026-11-27/prescan_645.tif` + `frame1_645_1200.tif`
     + `-ir.tif`). Caught and fixed a 120-holder cross-strip green shading (~15 %) +
     holder-edge reflection bug in `NegModel` (`crates/imgproc/src/frames.rs`,
     `research/frame-finding.md` §3a): both auto and 6×4.5 modes now find 4/4 frames and
     4/4 film bases cleanly, and 1200 ppi RGB+IR succeeded with real infrared.
  2. ~~**Holder Focus Tuning**~~: **Done [HW 2026-11-27]** across three real sweeps (two
     35 mm at 2400 ppi, one medium format at 3200 ppi) with 25 saved spot TIFFs analyzed.
     All 5 open questions in `research/focus-tuning.md` are resolved (Sobel agrees 5/5 with
     DoG, 10.5–26.9 % corner spread validates 3 % flat threshold, holder repositioning shift
     0.1–0.9 mm, 0.5 mm/notch, ≤1 notch corner tilt / 99.3–100.0 % common setting).
  3. ~~**Film base Pick** (negative spec §5.4b)~~: **Done [HW 2026-11-27]**. User confirmed
     Pick / Show / Auto behave cleanly in the app; Q10 resolved on hardware (160 ppi prescan
     vs 1200 ppi final-scan raw levels match within 0.4–0.6 %, no scaling needed; 4/4 645
     frames found automatically).
  4. ~~**IR Dust on E100 above 1200 ppi**~~: **Done [HW 2026-11-27]** on a 2400 ppi E100
     scan (`testdata/hw-2026-11-27/e100_frame4_2400.tif` + `-ir.tif`). Confirmed `(0, 0)`
     missed small specks because the true physical IR offset at 2400 ppi was `(+3, +1)` px
     while §1 raw NCC hit the search edge `(-4, 1)` on IR-transparent E-6 dyes. Added
     `register_by_defects` high-pass dust-dip fallback in `crates/imgproc/src/dust/register.rs`
     (`research/infrared-dust-removal.md` §10), which automatically recovers `(+3, +1)` on
     E100 at 2400 ppi.
  5. ~~Lamp warm-up status~~: checked 2026-11-26 on an idle scanner; the lamp never reports
     busy (LED source), calibration took 5.4 s (protocol spec §5).
  6. **Touchscreen Mode:** Replaced the last 5 raw `.small_button()` calls in *Metadata*,
     *Negative Profile Editor*, *Presets*, and *Frame Sets* with `small_btn(touch, …)` and
     confirmed via code audit that `densito` / `densito_at` persist across `Ctrl+T` and tool
     scrollbar movement. Still open: testing on a real touchscreen device.
  7b. ~~**GPU Spot Retouch (`clone_stamps`)**~~: **Done (2026-11-27)** (`crates/gpu/src/shaders/clone_stamp.wgsl`,
     `crates/gpu/src/lib.rs`, GPU-vs-CPU parity test `gpu_matches_cpu_spot_retouch` passes for
     unrotated and rotated frames). The entire preview pipeline now runs on GPU.
  8. ~~Spec questions without hardware: slide red-channel quirk (tone Q9); our JPEG 2000
     quality mapping [I].~~ **Done (2026-11-28):** tone Q9 closed as a vendor quirk we do not
     reproduce; JP2 `20 + 0.3·q` dB empirically verified (`research/file-output.md` §5b,
     monotonicity test in `crates/fileout/src/jp2.rs`).
  9. Remaining (README status): reflective (flatbed) scanning, sheet film on glass, Linux
     native desktop & macOS hardware testing, Flatpak CI verification run, and other models.
     (Holder slot templates, Fujichrome slide stocks, MIT/Apache-2.0 license, and Windows
     release/installer workflow are done.)
  - Done since 2026-11-22: real color negative scan; slide automatics (ours kept, the reference software's judged worse); Exposure Merge per-channel gain; Touchscreen Mode built and
    reviewed; dust brush; infrared lock-up fixed (`FS S` / `ESC #` re-arm).
  - Removed from the list by the user (2026-11-22): the Event Manager / WIA decision and
    the scanner session test plan. Both sections below are kept for reference only.
- The **Flatpak** workflow is manual-only too (not even for `v*` tags); run it once before a
  Linux release (it last passed before `openjp2` was added; a local build from `69663a5`
  passed on 2026-11-29, see "Local Flatpak build check").

## This session (2026-11-22, evening): slides and Kodachrome

All merged to `main`. The user hand-tested the first two in the app.

| Work | Where | State |
|---|---|---|
| Find Frames ▸ Mounted slides 35 mm, and "All frames" switching to it on a slide holder; each mount's edges fitted on their own | frame-finding spec §3c, `imgproc::frames::find_slides`, `fit_mount_edges`, `prefer_slides` | Done; user confirmed 9 mounts found after the edge fit |
| Slide film color from dye spectra (Kodachrome 64, Ektachrome 100D): scanner RGB → dye amounts → viewed spectrum → linear sRGB, as a 33³ density table; scanner greys kept neutral | color adjust spec §3b, `imgproc::slidefilm`, generated `slidefilm_dyes.rs` (MIT data, THIRD-PARTY-NOTICES) | Done. Kodachrome sky matches the reference software's depth of blue (b* −30.8 vs −30.2) |
| Slide Film panel (Film, Strength) above Picture Settings; hidden for Negative frames and RAW output | `gui/src/app/panels.rs` `slide_film_panel`, `state.rs` `SlideFilm` | Done; the user prefers it to the old Kodachrome image type |
| Image Type menu is Positive (Ctrl+1) and Negative (Ctrl+3) only; Kodachrome is a film in the panel. Old frames saved as Kodachrome load as Positive with no film | ui-layout spec, `state.rs` `ImageType` | Done |
| Kodachrome infrared dust removal: per frame, infrared density fitted against color densities (clamped at 3.0) and the picture divided out before detection; registration and the fit use the scan before the color stage | infrared dust removal spec §2a, `imgproc::dust::leak`, `dust::remove_with_scan` | Done; checked with the CLI on `testdata/slide-2026-11-22`. **Not yet checked by the user in the app** |

**Still open from this work:**
- The user should visually inspect the dust marks in the app on a Kodachrome frame with
  Kodachrome 64 chosen (with the 2026-11-28 local tolerance scaling, deep-shadow noise
  scatter is reduced by 82–86 %; dust spec Q2 resolved for our implementation).
- The scanner channel width of the dye model (70 nm) is [I], chosen on one Kodachrome slide
  (color adjust Q4). Ektachrome 100D has not been compared on a real E-6 slide.
- ~~More stocks from the same dataset (Velvia 50, Provia 100F, …)~~: done in `48c1692`
  (`slides.filmdb` + Slide Profile Editor).
- ~~The CLI's `--film kodachrome`~~: removed 2026-11-26; use `--film slide --slide-film kodachrome64`.

## Hardware test on the GT-X980, 2026-11-21 (done, from the desktop app)

Run on "Oppenheimer" through Epson's `usbscan` driver, 35 mm holder with E100 (top row),
Kentmere 400 (middle) and Portra 400 (bottom). Details are in the specs, marked [HW]:

| Area | Result | Where |
|---|---|---|
| Prescan, live preview, cancel, re-prescan | Works; 160 ppi holder prescan ≈ 55 s | protocol §6.3 |
| Find Frames | Negatives fine; **slide strip missed** → fixed (below) | frame-finding §3a |
| IR Dust (Portra) | Works; **false marks along high-contrast edges** | infrared dust removal §10, Q10 |
| Software Dust (Kentmere) | Works at 8 / 6; **defaults 16 / 2 over-detect grain** and miss real specks | software dust removal §4a, Q4 |
| Exposure Merge (E100) | Long pass, "ME ready", factor 4.10 | multi-exposure §4a |
| Batch Scan TIFF / JPEG 2000 / PDF | All written and valid | protocol §6.3 |
| Cancel mid-scan, scan again | Works; no partial file | protocol §6.3 |
| Cancel during lamp warm-up / calibration | **Not reached** (lamp warm) | README pending list |

**Find Frames fix (`imgproc::frames`):** strips are detected by each column's 90th
percentile too, so dense slides count as film. Each strip picks its own polarity from
where its gap rows sit. Slides are found by chaining gaps one frame (gate) length
apart, with no fixed spacing between frames, because older cameras space frames
unevenly and dense picture rows look like gaps. An aspect-ratio check corrects frames
whose size across the strip is off (tolerance in Options, default 5 %). `find_frames_typed`
returns each frame's polarity, and the app sets that frame's image type. On the real
prescan this gives 18 of 18 frames (it found 12 before). `scannercraft-cli frames` now reads
the prescan's resolution from the TIFF, as its help text says.

**IR alignment fallback:** a 2400 ppi IR + Exposure Merge scan of an E100 frame failed at
90 % because the slide's infrared plane had nothing to align to. The pipeline now uses
offset (0, 0) instead and the finished message names the frame (infrared dust removal spec §10). Not yet
re-run on hardware.

**User preference:** after a prescan of the 35 mm strip holder the user rotates
counterclockwise once, so the strips read as on the holder (scale/rotate spec §2a). A
per-holder default orientation is a candidate follow-up; ask before making it a default.

## Scanner session test plan (removed from the list 2026-11-22; reference only)

One sitting at the GT-X980 on "Oppenheimer", roughly 2–3 hours. The order matters: steps
1–2 need a **cold** scanner, so do them first. Each step says what to record and where.
Mark results [HW] in the spec named and tick `research/README.md` ▸ "Pending hardware
checks".

### Before starting

- The scanner has been **off for at least 30 minutes** (lamp cold), and the 35 mm holder
  still holds E100 (top), Kentmere (middle) and Portra (bottom).
- Close the reference software and Epson Scan. Pull `main`, then run
  `cargo build --release -p gui -p app` and start `target\release\ScannerCraft.exe --debug`
  (the debug log shows the IR and Exposure Merge offsets).
- Have to hand, if possible: the **empty** 35 mm strip, 35 mm slide, medium-format and
  4×5 holders; a 4×5 or 8×10 sheet of film; a print for the flatbed. Steps 8–10 are
  skipped without them.
- Keep the raw files: copy anything useful into `testdata\hw-<date>\` (git-ignored),
  with a line in its README.

### 1. Cancel during lamp warm-up (cold scanner) — protocol spec §6.3, Q11

1. Switch the scanner on, start the app, press **Prescan**, and press **Cancel** about
   5 s later. The app does not show warm-up separately: it happens inside the first
   "Calibrating" at 0 %, which on a cold lamp lasts much longer than the few seconds it
   takes warm.
2. Record: seconds from Cancel to "Cancelled", how long "Calibrating" had lasted, and
   whether the debug log shows only status queries before the cancel (no scan commands).
3. Press Prescan again and let it finish. Record that it works, and the total time
   including warm-up.

### 2. Cancel during calibration — protocol spec Q11

1. With the lamp now warm, select one frame and press **Scan**; press **Cancel** within
   1–2 s, while the status says "Calibrating" and before the percentage moves. (On
   2026-11-21 a cancel 2 s in already landed after data had started; cancel sooner.)
2. Record: whether it stopped after the first data block (expected) or at once, and how
   long it took.
3. Scan the same frame again; record that it completes.

### 3. Carriage return after a cancel — protocol spec §6.1a

1. Scan the **last Portra frame** (the far end of the bed) at 2400 ppi and cancel at about
   80 %.
2. Watch the scanner: record when the carriage starts and stops moving back, relative to
   "Cancelled" in the app.
3. Press Scan again straight away; record whether it waits for the carriage or starts
   while it is still moving.

### 4. Frame 4 IR + Exposure Merge at 2400 ppi — infrared dust removal spec §10

1. Repeat the scan that failed: frame 4 (E100), 48 Bit, IR Dust on (Correct), Exposure
   Merge on, 2400 ppi, DNG (and the same as TIFF).
2. Record: it finishes; whether the finished message says the infrared plane could not be
   aligned; the log lines "dust: offset …" or "infrared alignment found no offset".
3. Scan the same frame once more with IR Dust **off**. Compare the two files at 100 %:
   is dust actually removed with the fallback, and is any detail wrongly filled in?
   (Claude can diff them: keep both files.)

### 5. IR Dust edge marks on color negative — infrared dust removal spec Q10

1. Portra frame 1 (the bridge and glass canopy), IR Dust in **Mark** mode.
2. Scan Infrared Preview at **1200 ppi**, then zoom to the canopy edge; then the same at
   **2400 ppi**. Record the "dust: offset" line for each.
3. Record: whether edges are still marked at 2400 ppi, and whether the marks sit on
   **one** side of each edge (points to registration) or **both** (points to dye
   crosstalk). Save a screenshot of each.

### 6. Software Dust defaults — software dust removal spec §4a, Q4

1. Kentmere frame 1 (16-bit grey) with Software Dust in **Mark** mode, at 1600 and at
   2400 ppi; then one E100 frame at 2400 ppi.
2. For each, find the lowest Detection and Defect size that mark the real specks but not
   the grain; record the pairs. Start from 8 / 6, the values that worked at 1600 ppi.

### 7. Exposure Merge: offset and noise — multi-exposure spec §4a

1. The densest E100 frame, 2400 ppi, 48-bit **TIFF**: once with Exposure Merge on, once
   off (the same frame and settings otherwise).
2. Record the log line "multi-exposure: factor …, long-pass offset …" (offset in pixels
   between the passes).
3. Keep both TIFFs; Claude measures the noise in a dark patch of each.

### 8. Turned frame and rotation direction — scale/rotate spec Q4, frames spec

1. Draw a frame over one Portra frame and turn it 3–5° by hand; scan at 1200 ppi. Record
   whether the output comes out straight, with no clipped corners.
2. Rotation direction: in the reference software, prescan the same holder and press its rotate
   **clockwise** once; in ScannerCraft, Rot/Flip ▸ Rotate clockwise once. Record whether
   both views end up the same way round. (Close the reference software before going back to
   ScannerCraft: two programs cannot share the scanner.)
3. While the reference software is open: time its prescan of the same holder, for comparison with our
   ≈ 55 s at 160 ppi (README pending check "prescan speed").

### 9. Holder slot layouts — frame-finding spec §2 "Not covered yet"

For each **empty** holder (35 mm strip, 35 mm slide, medium format, 4×5): put it in, press
Prescan, and copy `%APPDATA%\ScannerCraft\cache\prescan_film.tif` and `.ron` to
`testdata\hw-<date>\holder_<name>.tif` / `.ron`. Claude measures each slot's rectangle from
those files afterwards.

### 10. Sheet film on the glass and reflective — frames spec Q4, README pending checks

1. Sheet film: Scan Source "Film on glass", a 4×5 (or 8×10) sheet on the glass. Prescan,
   Find Frames ▸ Sheet film 4 × 5 inch; record whether it is found. Then scan at
   1200 ppi and compare sharpness with a holder scan; record whether the glass needs a
   different focus.
2. Reflective: "Reflective" mode, a print on the glass. Prescan and Scan at 600 ppi;
   record that both work and the colors look sensible.

### After the session

Give Claude the recorded values and the files in `testdata\hw-<date>\`. Claude then
updates the specs, measures the Exposure Merge noise, the slot rectangles and the IR
fallback comparison, and decides whether the Software Dust defaults change.

## User's list, 2026-11-21

### Bugs

- **IR Dust and Scratch Removal fails on frame 4 (E100) above 1200 ppi** ("could not
  align the infrared plane"). *Partly done:* the no-offset fallback stops the scan
  failing (unit test). Still to do: re-run the user's scan on hardware, check that the
  dust is still removed well with offset (0, 0), and decide whether slides need their
  own way to align the IR.
- *Done:* **"Opening scanner" timeout.** The still-image driver lets a second program
  open the scanner while a pass runs, and the two programs' commands corrupt each other
  [HW: the CLI's `info` during a GUI prescan made the prescan fail with "semaphore
  timeout", os error 121]. ScannerCraft processes now share a lock file and wait up to
  10 s for each other. A scanner that does not answer gives up after 30 s instead of
  120 s, and both cases show "the scanner is in use by another program or is not
  answering … Close Epson Scan, other scanning software or any other ScannerCraft window". Other
  programs cannot see the lock, so a ScannerCraft status query can still disturb their
  pass.
- *Done:* **Rot/Flip unavailable during a zoomed prescan**: the tool-strip button and
  the File menu entry are greyed out, and the shortcuts only show "Zoom out to rotate or
  flip the view" (checked in the app).
- *Done:* **JPEG Quality in Batch Export**: a Quality row (slider and box) appears when
  any queued frame is JPEG and sets all of them.
- *Done:* **Default JPEG quality is 95** (new frames; existing jobs keep their value).
- *Done:* **The CLI and the app overwrote each other's executable on Windows**
  (`scannercraft.exe` and `ScannerCraft.exe` are one file name on a case-insensitive file
  system). The CLI is now **`scannercraft-cli`** (crate `app`); docs, CLAUDE.md and the
  Flatpak manifest are updated.

- *Fixed 2026-11-24:* **infrared request ignored.** The scanner keeps answering infrared
  requests with visible color after an aborted pass until it gets the `FS S` / `ESC #`
  re-arm exchange (protocol spec §2.3). ScannerCraft now re-arms after any cancel and, when
  an infrared pass fails the three-line check, re-arms and retries once; verified on the
  scanner with `hwtest irreset2`.
- **Other programs interrupt scans; infrared request ignored** (found 2026-11-21; removed
  from the list by the user 2026-11-22, reference only).
  Symptoms: transport time-outs (os error 121) at 1600–2400 ppi, "block N ended with error
  flag 0xbe", and the infrared pass returning a copy of the color pass, so the IR Dust
  mask is solid red. The last cleared only after a scan in Epson Scan. With Epson Event
  Manager (`EEventManager.exe`) closed, three color + infrared passes at 2400 ppi in a row
  ran clean with real infrared. The likely cause is Event Manager polling the scanner
  through the WIA service mid-pass; a cancelled color + infrared pass without the
  post-cancel exchange is not ruled out. The reference software does not block Event Manager while it
  scans. When it cannot connect because of WIA, it asks permission, stops the WIA service
  (`sc.exe stop stisvc`, elevated) and restarts itself, and it never starts the service
  again (protocol spec §6.4). Options: the same "stop WIA with permission" step, a warning
  when Event Manager runs, and a check that the infrared pass really is infrared. Not
  decided yet; the test data and scripts are not in the repository.
- **B&W negatives: grain blown out in bright areas** (2026-11-21, K400 test). Two causes
  were found by comparing with the reference software on the same frame: (1) the generic negative
  profiles use a log curve over a fixed 1.9 D range (`t_min` 0.012 / 0.015), so on a thin
  negative (this frame spans 0.75 D) the bright end is about 5× too steep and the
  mid-tones too dark; (2) the white level comes from the prescan, where grain is averaged
  away, so at full resolution the sky's grain clips to white. *Cause 2 done* (all
  negatives): a smooth highlight shoulder into 3 % headroom; sky clipping 16.6 % → 1.9 %
  with the previewed tone kept (negative spec §5.4a). The sky still looks much grainier
  than the reference software's (grain 2.5×): that is cause 1. *Cause 1 done for B&W* (generic
  `<Monochrome>` profile only): the curve takes its range from the frame's measured levels,
  contrast exponent 1.5 (negative spec §5.2a). Sky grain 0.069 → 0.026 (the reference software 0.025),
  fence tone 0.677 (same as the reference software). The user's real scan with that build
  (`K400_Test_2_SC.tif`) still had a whiter sky (0.970 against 0.924): the automatic tone
  stage mapped the white point to 1.0. B&W negatives now use the reference software's saved automatics
  for this scanner: targets 0.02 / 0.98, thresholds 0 / 0.02, no automatic midtone (tone
  spec §2.8a); sky 0.935, 0 % clipped. The user approved the B&W result.
- **Color negatives: dark mid-tones, clipped sky** (2026-11-21, Portra 400 test; both
  programs' raws identical). *Generic profile done:* per-channel fitted range with an
  S-curve (a = 1.4), the reference software's automatics for all negatives, and auto-neutralise using
  the fitted curve (negative spec §5.2b). Concrete wall L* 55 → 75 (the reference software 75), sky
  clipping 61 % → 0 %, color within a few a*/b* of the reference software's Portra output. **Still to
  do:** the user checks a real color scan; the same automatics for slides, tested on E100
  (tone Q8). *Named stocks done (user chose "keep the stock's character"):* the importer
  now writes each layer's density span (`SPAN` line; source data re-downloaded to
  `testdata/spectral_film_lut`, commit a15043f), and stock profiles take each channel's
  frame density back through that layer's own curve (negative spec §5.2c). Portra 400:
  green shift gone, neutral wall within 1 a*/b* of the reference software's; about 3 L* light in the
  lower mid-tones on this overexposed frame. Next idea: measure the true film base on the
  rebate between frames (negative Q9). Test files: `testdata\Colour Test\
  P400_Test_1_*.tif`; diagnostic: the ignored `gui` test `color_raw_compare`
  (`SCANNERCRAFT_COL_RAW`, `SCANNERCRAFT_COL_OUT`, and `SCANNERCRAFT_FILMDB` pointing at
  `profiles.filmdb`, since tests otherwise load no film database).
- *Done:* **Second file dropdown shrinks the Name field.** The second format's dropdown
  now sits on the Second File row ("Also save as [JPEG]"), and Name keeps its full width.
- *Done:* **Can't cut, copy or paste between applications** (2026-11-21). The app was
  built without eframe's `clipboard` feature, so every text field had only an internal
  clipboard. It now uses the system clipboard (arboard on Windows and macOS; X11 and
  Wayland on Linux). Not yet checked by hand in the app.
- ~~Negative conversion on RAW files.~~ **Withdrawn (2026-11-21, user correction):**
  The reference software shows negative conversion as active with HDR RAW output, but the saved RAW file is not
  inverted. ScannerCraft's behaviour (no negative conversion on RAW output) is correct and
  stays. Negative spec §0.
- *Done:* **Show lamp warm-up in Scanner Status.** Each pass reports "Warming up lamp"
  while the lamp status says busy, then "Calibrating" until data arrives (protocol spec
  §5). The reference software itself shows only "Calibrating" for this model. Not yet seen on a cold
  scanner.

### Features and UI changes

- *Done (2026-11-21):* second output file, the six Picture Settings controls, the Shadows
  tool removed, a preliminary README. Details below; the specs are file output §5c,
  color adjust §3a and pipeline order step 11a.
- **Second output file.** In Scan Dimensions, a checkbox turns on a second file format;
  a second file-type dropdown appears next to the current one. The scan is not repeated:
  the same processed image is saved in both formats, at the same bit depth (no separate
  bit depth for the second file). Batch Scan supports it too, with an option to save the
  second format in its own subfolder. The user's use: high-quality TIFFs plus JPEGs in a
  subfolder. The Job Manager shows it as "(TIFF, JPG, 48 Bit)".
- **Picture Settings** (capitalise "Settings"): replace Midtone / Contrast / Saturation
  with **Exposure, Contrast, Highlights, Shadows, Whites, Blacks**, as in Lightroom,
  LightCraft and Photoshop.
- **Remove the Shadows tool** (tool strip). It works poorly and the new Shadows slider
  makes it redundant; put the effort into making the Shadows slider work well.
- **README.md for the GitHub root**, preliminary, in the style of the other *Craft
  projects (ArtCraft, LightCraft, CADCraft, SolidCraft).

- *Done (2026-11-22, user approved):* **Densitometer redistributed** (ui spec §4.2a,
  §5a; layout spec; code `gui/src/app/loupe.rs`). The panel is gone.
  - A status bar under the preview shows X, Y and Unit at the left, and Set and Show
    black / white point at the right. Show works while held (drag sense: egui drops a
    click-sense press after 0.8 s). Pressing any of the four centres the Loupe on the
    point.
  - The **Loupe** (button at the bottom of the tool strip) is embedded, not a window,
    flush in the lower-left corner of the preview, fixed size. Small: 144 px view, 11
    pixels across, R G B K before → after, swatches, Radius (1 Pixel each session, not
    saved), pin / clear. Its header has Expand and ×.
  - Enlarged (260 px, Loupe zoom × the preview as shown on screen): while Sharpening, IR
    Dust or Software Dust is expanded, or by Expand. Radius and pin are hidden. Header:
    the crosshair button goes back to the small Loupe (collapsing those tools), × closes
    it (collapsing them too).
  - The reference software's four buttons were established (show while held; set a point; disabled in 1:1
    preview). When Touchscreen Mode is done, its button goes below the Loupe.

### Questions to answer

- *Answered:* **Pipeline order.** Sharpening runs after both. Exposure Merge is step 1
  (raw passes); IR Dust is step 4 (aligned against the merged image after the tone
  input); sharpening is after gradation and gamma (step 13 of the spec), as in the
  original.

## User's list, 2026-11-22 (in working order; all done)

1. *Done:* **Sharpening** (USM spec §4a; `gui/src/app/panels.rs` Tool::Usm, `state.rs` USM_PRESETS,
   `imgproc/src/sharpen.rs`, USM spec §4).
   - Remove the Deconvolution method (method dropdown, its settings, the filter path).
   - Unsharp Mask presets (user's values, Power %, Radius): Very Light 100 / 0.9,
     Light 125 / 1.1, Normal 175 / 1.6, Strong 250 / 2.2, Very Strong 325 / 2.6.
     Replaces our Light / Medium / Strong.
   - Slider maxima: Power 400, Radius 3.5.
2. *Done (ui spec §5b):* **Input Histogram for grey depths** (16 Bit, 16→8 Bit, 16 Bit RAW): one combined
   grey histogram, not R / G / B and key tone.
3. *Done (ui spec §5c):* **Navigator**: clicking a frame in it makes that frame active and jumps to its zoomed
   view, as the reference software does (now a click only toggles zoom; `panels.rs` `navigator`).
4. *Done (ui spec §4.2b):* **Loupe left swatch**: ours shows the raw pixel; the reference software probably shows the pixel
   after negative inversion but before adjustments. Record it in ui spec §4.2a, then change `gui/src/app/loupe.rs`.

### User's bug list, 2026-11-24 (all fixed)

- Histogram switched off still applied the automatics and neutral points (`build::chain`).
- With a second file format, "Show the file" opened the second file's folder; the main
  file is now recorded first.
- Copy settings to all frames copied Positive / Negative but refreshed nothing until a
  frame was clicked; it now refreshes (each frame keeps its own film base).
- Zoom clicks during a prescan garbled the display; the zoom button, its shortcuts and
  Rot/Flip wait while a scan runs.
- The zoom button zoomed out after a frame was moved or resized (when the change came
  during the zoom prescan or from Scan Dimensions); it now compares the frame with the one
  zoomed to (ui spec §2.2).

### Dust brush (2026-11-22, ui spec §5f; user-tested)

IR Dust and Software Dust each have a dust brush with Clean here (green) / Ignore here
(red); nothing painted = whole frame as before. Replaces Software Dust's Ignore Brush.
Brush size is set in scan pixels (1 px to 8 % radius, linear slider); the Loupe shows
the painted mask and the brush outline while editing. IR Dust's shape mask row is now Region / Edit Region.

### Software Dust rebuilt for B&W silver film — SHELVED (2026-11-22, soft-dust spec §4c–4e)

**Shelved by the user** after testing: Detection and Defect size make it erratic
(non-monotonic, 19 % of the frame and 105 s at Detection 15) and the overview preview
finds almost nothing (spec §4e has the measurements, causes and a redesign plan). Do not
resume unless the user asks. Commit `65b7388` holds this version; it was not pushed when
shelved.


Prototype `tools/dust_proto.py` on the user's `testdata\BW Test\Dust` frames (Kentmere
400, 1600 ppi, with RAW versions), then ported to `imgproc::softdust`: detection on the
raw scan (dust blocks light), context rules per component, patch-copy fill that keeps real
grain. Defects gains Auto (default). Matches the prototype within 0.2 % of the pixels and
runs in ~0.5 s per frame. Known limits: some picture lines on texture (tile edges, wood
grain, fabric folds) are taken for hairs, and faint hairs along a dark edge are missed;
the dust brush covers those. Next step if needed: a learned per-component decision.

### Touchscreen mode (started 2026-11-22 on the user's go-ahead; ui spec §5e)

*Built:* renamed to Touchscreen Mode (old preference key still read); Touch button at the
bottom of the tool strip, below the Loupe, saved across restarts; the whole interface is
drawn at zoom 1.3 so every item below now scales, with slightly roomier controls.
*Reviewed in the app (2026-11-22, release build, maximized on the 3840 px monitor):* main
window, Scan Dimensions, Job Manager, tool panels, Input Histogram, Loupe, status bar,
Image / Edit / Tools menus, Options; the mode survives a restart and turns off cleanly.
The review found the fixed-size small controls (checkboxes, icon buttons, Job Manager
arrows and header buttons) still too small; they now get touch sizes (ui spec §5e).
*Not checked:* the dialogs not opened in the review (Info, Metadata, Custom Negative
Profile, Find Frames, Batch export), and a real touchscreen.

- Rename "Tablet mode" to **Touchscreen Mode**.
- Add an icon at the bottom of the left tool strip to turn it on and off without
  opening the settings. The setting persists across restarts.
- Not scaled in Touchscreen Mode: the Input Histogram tools; the Scan Dimensions fields
  (Name, file type, Path, …); checkboxes (need to be bigger); the Job Manager's up/down
  arrows and Batch Scan button; the Loupe and the preview status bar (the Densitometer's
  replacements).
- Do a full review of every UI element with Touchscreen Mode on.

## Notes for driving the app with computer use

- Request access with the executable name `ScannerCraft.exe`; the plain name is not
  recognised.
- **Never call `open_application` to bring the window forward**: it starts another
  instance, and two instances fight over the scanner. If focus is lost, take a screenshot
  and click the window instead.
- The Job Manager is locked while a zoom preview is shown; turn the zoom off first.
- A drawn frame copies the active frame's settings (image type, bit depth); set them
  again for a different film.

## Open items (not hardware)

- *Done (2026-11-22):* **JPEG 8-bit reduction** now rounds (file output spec §5a).
- **JPEG 2000 quality mapping** is our own (PSNR target 20 + 0.3·q dB) [I].
- **The original's UI placement of Info** is the tool strip; ours is the Scan Dimensions
  header, at the user's request.

## Testing aids

- `ScannerCraft <file.tif>` opens a raw scan at start-up.
- `SCANNERCRAFT_SCREENSHOT=<file.tif>` saves the window once and exits.
- `--debug` shows an in-app log.
- For screenshots without touching the user's settings, set `APPDATA` to a scratch folder
  holding `ScannerCraft\prefs.ron` (for example `(loupe_on: true)`) before starting the
  exe. Unset it again before running Python: user site-packages (Pillow) live under
  `APPDATA`.
- While the user has `ScannerCraft.exe` open, rename it to `ScannerCraft.prev.exe` before
  `cargo build --release -p gui`; Windows lets a running exe be renamed but not replaced.
- The last holder prescan is cached as a 16-bit TIFF in
  `%APPDATA%\ScannerCraft\cache\prescan_film.tif` (with a `.ron` sidecar);
  `scannercraft-cli frames <that file>` reruns Find Frames on it.
