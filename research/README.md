# Specification: index and roadmap

These documents specify what is needed to re-implement reference software-equivalent film scanning for
the Epson GT-X980 in Rust, on Windows, macOS and Linux. The rules for writing specs are in
`../CLAUDE.md`.

## Spec documents

**Open questions (triaged 2026-11-29):** every open question left in a spec is marked
**Ours decided** (what ScannerCraft does), *Needs hardware* (listed under "Pending hardware
checks" below), *a product decision for the user*, or *open for full coverage* (only the reference software's internals; ScannerCraft does not need the answer).

| Document | Subsystem | State |
|---|---|---|
| [multi-scanner.md](multi-scanner.md) | Device catalog, passive discovery, capabilities and backend contract | [V] GT-X980 acquisition and image replay. [I] Additional Epson, Canon and Nikon profiles await hardware validation. |
| [epson-scan-protocol.md](epson-scan-protocol.md) | USB / ESC/I scan protocol, settings block, focus, IR pass | Color and infrared passes verified on hardware with our own driver (block count, sample layout, endianness corrected; IR needs no handshake); open questions triaged. ScannerCraft transfer guards and elapsed-time deadlines tested with simulated replies |
| [infrared-dust-removal.md](infrared-dust-removal.md) | Infrared dust and scratch removal | All stages specified and implemented (`imgproc::dust`); verified on real GT-X980 RGB+IR scans; Kodachrome: our per-frame fit removes the picture from the infrared (§2a); open questions triaged |
| [multi-exposure.md](multi-exposure.md) | Multi-exposure merge | Preparation, saturation threshold and crossfade merge specified; implemented (`imgproc::multiexp`) with a measured factor; the reference software's GT-X980 factor is open |
| [unsharp-mask.md](unsharp-mask.md) | Unsharp masking | Kernel, per-pixel rule, clamps, min/max window (square, radius = kernel size) and preview scaling specified; implemented (`imgproc::sharpen`); preset values and edge fill open |
| [negative-conversion.md](negative-conversion.md) | Color-negative inversion | Table construction, spline, auto mode, in-memory curve-blob format, `<3`-point analytic fallback, GT-X980 `EpsonV800`→`EpsonV700` alias, custom user profile storage, B&W path and CMS Adobe RGB (1998) interaction all specified (no open questions); implemented & aligned (`imgproc::negative`, separate `FilmProfileDb`); film profiles of our own still needed |
| [tone-gamma.md](tone-gamma.md) | Gamma and Gradation tone tables | Gamma, Gradation curve, tone formulas, levels, anchors, extreme pinning, rendering (round half up) and the automatics specified; implemented (`imgproc::tone`); channel composition and the auto-midtone sign open |
| [curves-tool.md](curves-tool.md) | Curves tool (point and region curves, as in general photo editors; our addition) | Designed after LightCraft (user's reference) and implemented (`imgproc::curves`, chain stage, GPU post pass, `gui::app::curves`): panel, gestures, targeted adjustment, monotone cubic point curves, four-region curve, composition order, presets; not yet checked in the app |
| [color-management.md](color-management.md) | Color management | the reference software wraps LittleCMS 2 across three stages (`Input→Internal`, `Internal→Monitor`, `Internal→Output`), 5 input slots, profile catalogue/aliases, OS monitor profile, negative conversion Adobe RGB (1998) input override, and ICC embedding rules; Q1–Q4 resolved (only LittleCMS minor version open); implemented & aligned over `lcms2` (`colormgmt`, `SOFT_PROOFING` + `AdobeRgb1998`); own GT-X980 profile needed |
| [grain-reduction.md](grain-reduction.md) | Grain reduction (legacy classical grain reduction) | Kernel, per-pixel rule and defaults specified; implemented (`imgproc::grain`); power slider mapping open |
| [ml-stages.md](ml-stages.md) | ML stage interfaces (grain reduction AI, AI dust removal) | Vulkan tile loop, grain reduction strength/presets/auto-strength reduction, AI dust removal I/O contract within infrared dust removal specified; tile overlap and AI dust removal second I/O are open; no vendor models |
| [color-adjust.md](color-adjust.md) | Saturation, selective color (6/12-color), color-to-grey | Per-pixel rules, CMY matrix maths, hue sectors, shared Rec. 601 grey conversion specified; saturation, both selective-color modes and color-to-grey (SC2G) implemented (`imgproc::color`); our slide film color from dye spectra (§3b, Kodachrome 64 and Ektachrome 100D) implemented (`imgproc::slidefilm`); HSL tables and ACR are open |
| [shadow-recovery.md](shadow-recovery.md) | Auto adaptive contrast (shadow recovery) | Gamma lift, fade weight, local stretch, desaturation and min/max radius (2^size) specified; implemented (`imgproc::shadows`); γ formula inferred |
| [scale-rotate.md](scale-rotate.md) | Scaling and rotation | 13 interpolation kernels and supports; rotation dispatch (lossless 90° steps + flips) and the fixed-point bilinear fine-angle renderer specified; implemented (`imgproc::geometry`) with a bicubic alternative; some kernel window details and the 90° direction open |
| [software-dust-removal.md](software-dust-removal.md) | Software dust removal without IR (software dust removal) | The original's detector recorded (§1–4); redesigned B&W detector and grain-preserving patch-copy fill implemented (`imgproc::softdust`, `Tool::SoftDust`, §4f) with per-scale robust top-hat, fixed segmentation, monotonic `Detection`/`Defect size` sliders, `Auto` raw-scan polarity, low-res overview gating, and the dust brush (§4b) |
| [component-inventory.md](component-inventory.md) | Every installed component, scope decision, expanded roadmap A–L | Inventory complete |
| [descreening.md](descreening.md) | Descreening (printed originals) | Structure, kernel size from lpi/dpi, text-retain switch; polarity and auto-frequency open |
| [vendor-sdks.md](vendor-sdks.md) | Third-party scanner SDKs (Plustek ScanApi, Microtek Msmgr/SM/MSSTI, AFL ScannerDeviceIO) | APIs, layering and usbscan USB transport specified; chip register maps and AFL command meanings open |
| [ui-layout.md](ui-layout.md) + [ui-forms.md](ui-forms.md) | Menu tree and 90 dialog/panel layouts (for the familiar UI) | Menu bar, every menu's items/order/conditions, main toolbar objects; generated form catalogue with grid positions and short labels; main-window arrangement, panel stack and every menu and submenu with keyboard shortcuts confirmed from screenshots and a screen recording; zoom behaviour measured (toggle view, percentage relative to output ppi); edition differences open |
| [ui.md](ui.md) | Application UI and workflows (functional) | Architecture, workflow, guided mode tasks, tool inventory, sessions, densitometer, SAC batch centre, HotFolders/ColorServer; opened-file mode (Save, Image Dimensions, full-bed files, §5g) implemented; errors, crashes, closing during work and the log file (§7) implemented; frame finding in its own spec |
| [file-output.md](file-output.md) | File output: TIFF, RAW + IR raw (TIFF with IR IFD), Linear DNG | Directory layout, tags, sample encoding, HiRePP preview, DNG tags and digest, Exiv2 metadata/ICC pass specified; JPEG/JP2 options (§5a) specified; TIFF (8/16-bit, ICC, RAW + IR), Linear DNG, PNG, JPEG, JPEG 2000, PDF and PSD implemented (`fileout`); BigTIFF trigger and private tag blobs are open; film base embedded in RAW negatives as our own XMP namespace and read on load (§5f) implemented; full-bed marker (§5g) and collision-safe desktop export (§5h) implemented |
| [file-input.md](file-input.md) | Modular file input: TIFF/RAW + IR, Linear DNG, Camera RAW & runtime decoder plugins | Unified `LoadedImage` contract, `InputDecoder` trait, `DecoderRegistry` probing/priority, built-in TIFF and Linear DNG decoders, out-of-process `decoders/*.ron` plugin manifests, external `decoders/cameras/*.toml` overrides, and companion `scannercraft-raw-decoder` (`rawler`) |
| [it8-calibration.md](it8-calibration.md) | IT8 scanner calibration | Auto pipeline stages, homogeneity threshold, and full profile fitting model specified (weighted degree-3/degree-2 regression, 3D Newton-Raphson greyscale pre-linearisation, ΔE/C* high-chroma blend, deep-shadow radial scaling, 33×33×33 `A2B0` CLUT + matrix/TRC ICC); implemented (`colormgmt::it8`, `scannercraft-cli it8`, Tools ▸ Scanner ▸ IT8 Calibration) |
| [integrations.md](integrations.md) | Photoshop plug-in, launcher, Dropbox/Flickr, JobMonitor | Behaviour level, no credentials; Photoshop socket framing and payload specified; header fields and JobMonitor protocol open |
| [pipeline-order.md](pipeline-order.md) | Processing order (filter chain) | Full chain read from the reference software's saved processing graphs: alignment, descreening, inversion/gamma, IR dust removal (after inversion, with its table), software dust removal, CMS, AI stages, gradation (which includes histogram and Global CC), gamma, shadow recovery, saturation, up to 4 masked Selective CC layers, USM, classic grain reduction; plus run-time stages (scaling first; output CMS, final scaling, rotation last) established; 8-bit reduction at file writing, formula to measure |
| [frames-prescan.md](frames-prescan.md) | Prescan, scan frames, frame geometry, frame → scan request | Coordinate system (inches, scanner orientation, y-first storage), per-frame settings, prescan/zoom-prescan resolution and area, numbering, frame-finding actions, batch and archive run; from the reference software's own data files, logs and code; 6 open questions |
| [frame-finding.md](frame-finding.md) | Automatic frame finding in holder slots | Finder architecture, film-strip clipping, empty-slot test, profiles and gap thresholds specified; pitch fitting open; our design implemented (`imgproc::frames`, `scannercraft-cli frames`, Frame ▸ Find Frames) and verified on a real 6×6 strip and on a mixed 35 mm holder (color negative, B&W negative and slide strips; per-strip polarity, pitch fit for slides); mounted 35 mm slides in a slide holder (§3c, per-mount edge fit) found on a 9-slide holder |
| [focus-tuning.md](focus-tuning.md) | Holder focus tuning (our own tool): spots near each corner scanned at every holder height position, sharpness score, per-corner and common recommendation | Specified, implemented (`imgproc::focus`, Tools ▸ Scanner ▸ Holder Focus Tuning), and verified on hardware (35 mm and medium-format sweeps); all 5 open questions resolved |

## Rust layout (`crates/`, started 2026-11-17)

| Crate | Contents | Depends on | State |
|---|---|---|---|
| `scanner-core` | Catalog, aliases, connection types and capabilities | none | [V] 14 profiles, one scan-enabled |
| `scanners` | Shared GUI and CLI acquisition, Epson driver and in-memory replay | `scanner-core`, `scan-usb`, `scan-proto`, `pipeline`, `imgproc` | [HW] GT-X980 USB scan and preview |
| `scan-proto` | ESC/I commands, settings block, block reader | none (pure; takes a byte transport trait) | §1–§4 including the infrared pass; tested against a fake scanner and verified on the GT-X980 |
| `scan-usb` | Transport: Windows still-image driver (`usbscan`, default) or `nusb` (Linux, macOS, Windows+WinUSB); passive discovery for registered USB models | `scan-proto`, `scanner-core` | Windows: still-image path (default) and WinUSB path both verified for full scans, infrared and recovery; Linux (`nusb`, under WSL 2 over `usbipd`) verified for prescan, scan and recovery from an interrupted transfer (2026-11-27/28); macOS: a scan with the GT-X980 completed on an M4 MacBook Pro (November 2026, reported by the user; settings not recorded) |
| `imgproc` | 16-bit RGB/IR image type and the processing filters below | none | image type; infrared dust removal (`dust`); software dust removal without IR (`softdust`); negative inversion with the film database, RGB and B&W (`negative`); gamma and gradation with automatics (`tone`); sharpening, USM (`sharpen`); classic grain reduction (`grain`); shadow recovery (`shadows`); saturation, selective color and color-to-grey (`color`); spot retouch (`clone`); scaling and rotation (`geometry`); multi-exposure merge (`multiexp`); frame finding (`frames`); holder focus tuning analysis (`focus`); shared grey/blur/min-max helpers (`local`) |
| `pipeline` | Pass orchestration (normal, IR, multi-exposure), filter ordering, stage caching | the above | raw-block unpacking (film line-sequential, reflective pixel-interleaved, IR averaged to one channel); the filter chain in the reference software's order (`chain`), with dust removal after inversion through the inverse table |
| `colormgmt` | Color management over LittleCMS 2 | `imgproc`, `lcms2` | ICC files and built-in sRGB / Adobe RGB / linear / gamma profiles; the reference software's intent and flag rules; IT8 calibration and ICC profiling (`it8`) |
| `fileout` | File output with ICC profiles | `imgproc`, `filein` (its TIFF reader) | TIFF at 16 or 8 bits (8-bit by the reference software's truncating reduction), optional LZW/Deflate, embedded ICC, RAW + IR infrared directory, automatic BigTIFF; Linear DNG, uncompressed or lossless JPEG (`dng`); PNG, JPEG, PSD (`formats`); JPEG 2000 (`jp2`); PDF (`pdf`); IPTC/XMP metadata (`meta`) |
| `filein` | Modular file input & plugin registry | `imgproc`, `tiff`, `ron` | `InputDecoder` trait, `DecoderRegistry` (header sniffing, dynamic file-dialog filters), built-in `TiffDecoder` (RAW + IR+IR, DPI; the only TIFF reader), size checks against damaged files (file input spec §3.0) and `LinearDngDecoder` (`SubIFD[0]` `LinearRaw`), and zero-rebuild `ExternalDecoder` (`decoders/*.ron` manifests) |
| `raw-decoder` (`scannercraft-raw-decoder`) | Standalone companion camera RAW decoder | `rawler`, `tiff` | Decodes camera RAW files (NEF, CR3, CR2, ARW, RAF, ORF, RW2, PEF, CFA DNG, etc.) to linear 16-bit RGB TIFF for `filein`; supports `decoders/cameras/*.toml` overrides; isolates LGPL-2.1 from `ScannerCraft` |
| `gpu` | Cross-platform `wgpu` compute preview pipeline (WGSL shaders, zero-copy `egui-wgpu` display) | `imgproc`, `pipeline`, `colormgmt`, `wgpu` | Fused tone/color (Slide Film 33³ LUT, Negative/Gamma LUT, AdobeRGB→sRGB CMS, B&W Mix + toning, Gradation + GammaCorrection LUT, all 6 Picture Settings incl. Highlights/Shadows blur, general Saturation), Sharpening (USM incl. Threshold), Classic Grain Reduction, multi-frame GPU preview, Software Dust (`analyze`, Mark overlay, Correct patch-copy `repair`), and Infrared Dust Removal (detect, gain, region grow, extend, onion-peel inpaint, Mark overlay) on GPU with CPU parity tests |
| `gui` (`ScannerCraft`) | Desktop window with the familiar layout (egui/eframe on `wgpu`): menus and shortcuts, toolbar, four drop-down buttons, docked panel stack, tool strip, preview with frames, status bar | everything | Opens raw scans (with parallel infrared/long-exposure loading), live prescans from the scanner, per-frame tools with real-time GPU preview (automatic CPU fallback), frame draw/move/resize/rotate, Find Frames, Before/After compare, pipettes, presets and frame sets, Job Manager, IT8 calibration, custom film profiles, Undo/Redo; Scan and Batch Scan to TIFF (24/48-bit, RAW + IR), PNG, JPEG, JPEG 2000, PDF, PSD, or Linear DNG |
| `app` (`scannercraft-cli`) | Command line | everything | `list`, `info`, `scan` (`--infrared`, `--raw-ir`, `--multi-exposure`), `clean`, `invert`, `process` (whole chain on RGB or grey scans, `--keep-raw`, `--raw-ir`, `--dng`, `--embed-profile`, geometry, multi-exposure); `--bits 16\|8` output |

**Platform notes:**
- **Windows** (decided; implemented in `scan-usb`):
  - **Default: the still-image USB driver (`usbscan.sys`)** that Epson's driver package
    binds to the scanner. The app finds the device through the image-device interface
    class, opens it, and uses plain ReadFile/WriteFile. The reference software does the equivalent
    through the still-image raw read/write calls. No driver change, so our app, the reference software
    and Epson Scan can share the scanner (one at a time). Verified on the GT-X980
    (2026-11-18): queries, full color scans, the infrared pass, RAW + IR output, and recovery
    from an abandoned scan (protocol spec §6.1a).
  - **Fallback: WinUSB through `nusb`,** used automatically if the device has been rebound
    (as during development). Not needed by end users.
- **macOS and Linux** need no driver; `nusb` works directly.
  - On Linux, a udev rule grants access without root: the `uaccess` tag for a user at a
    local seat, plus group `plugdev` (mode 0660) for sessions without one, such as WSL 2
    (`packaging/linux/70-scannercraft-epson.rules`).
  - [I] Where SANE's library is installed, the rule is redundant at a local seat: its udev
    hardware database marks `04b8:0151` `libsane_matched=yes` (seen in Debian/Ubuntu
    `libsane1` 1.1.1), and systemd's `70-uaccess.rules` tags such devices `uaccess`. Not
    yet tried with the scanner attached on a host without our rule.
  - [I] On macOS, check that Image Capture doesn't claim the device.

## Subsystem roadmap

The reference software's filters. The priority reflects the
goal of high-quality film scans from the GT-X980.

| Priority | Subsystem | the reference software name | Notes | Spec |
|---|---|---|---|---|
| P0 | Scan protocol and IR pass | (driver) | Prerequisite for everything | done (open questions) |
| P0 | IR/RGB alignment | Alignment (infrared dust removal) | | done |
| P0 | Infrared dust removal | infrared dust removal | | done; implemented |
| P0 | Negative inversion and orange-mask removal | negative conversion | Needed for color negatives; also the inverse curve used by infrared dust removal alignment. Vendor film profiles are encrypted and not used; we need our own profile format plus calibration | done; implemented (Linear profile) |
| P0 | Tone and gamma curves | Gamma, GammaCorrection, LUT, Gradation | Linearisation LUTs used by infrared dust removal | done (Q1: master/channel composition; Q3: pipette actions) |
| P1 | Multi-exposure (two passes, merged) | ME (in the scan driver) | Protocol side (gain on gamma tables) and merge are specified | done (Q1: factor for GT-X980) |
| P1 | Color management | CMS | Confirmed: The reference software itself uses LittleCMS 2, so `lcms2` with the same flags matches; needs our own GT-X980 profile | done (Q1–Q4 resolved; Q5: LittleCMS minor version) |
| P1 | Unsharp masking | USM | | done (Q1: grey weights) |
| P1 | Grain and noise reduction | Legacy grain reduction (current grain reduction is ML) | Classic variant specified; the ML variant is covered by the interface row below | done (Q2: power range) |
| P1 | File output | TIF, LinearDNG (TIF subclass), JPG, JPG2000, PDF, PSD | TIFF and Linear DNG specified; RAW + IR = TIFF + 16-bit IR IFD (NewSubfileType 4) | done (Q1: DNG digest; Q2: BigTIFF trigger) |
| P2 | ML stage interfaces | grain reduction (Vulkan model), AI dust removal | Interface only: input format, tiling and overlap, strength/auto-strength, blending, pipeline position. Lets the Rust design plug in its own model (e.g. ONNX via `ort`). No vendor models | done (Q1: tile overlap) |
| P2 | Saturation, selective color | Saturation, SCC, SC2G | Also resolves the USM/grain reduction grey weights | done (Q1: HSL tables; Q2: ACR) |
| P2 | Auto adaptive contrast | shadow recovery | | done (Q3: γ formula to confirm) |
| P2 | Scaling, rotation | Scale, FinalScale, Rotation | Standard resampling; low priority | done (Q1: kernel details; Q4: rotation destination sizing) |
| P3 | Descreening | Descreening | Prints only; not relevant to film scanning | skipped (by roadmap decision) |
| P3 | Software dust removal without IR | software dust removal (software dust removal) | For B&W silver film, where IR doesn't work | done (Q1: repair step, settings mapping) |
| — | ML models themselves | AI dust removal, grain reduction AI | Out of scope: the behaviour lives in trained vendor weights, which can't be specified and must not be copied | — |
| — | Clone tool, preview cache | CloneTool, Preview100 | UI features; design these independently | — |

## Pending hardware checks

Things that need the scanner and someone watching it. Add to this list; strike items
when done and record the result in the relevant spec.

- [ ] **Carriage return after a cancel** (protocol spec §6.1a, "Head position at the
  cancel"): cancel a pass with the head far down the bed and watch when the carriage
  actually returns, relative to the scanner answering status and to the next pass's
  start. Our data cannot tell whether the return finishes before the scanner answers.
- [x] **Live prescan and cancel in the desktop app:** watch the preview fill in and the
  progress bar; press Cancel mid-prescan and mid-scan; check the next prescan works.
  *Done 2026-11-21:* fills in live; cancels within 1–3 s; next pass fine (protocol spec §6.3).
- [ ] **Prescan speed vs the original** at the new automatic resolution.
- [ ] **Multi-exposure on real film:** `scannercraft-cli scan --multi-exposure 4`, then
  `process --multi-exposure`; check the measured factor, the offset between the passes,
  and whether noise drops in dense areas. *Partly done 2026-11-21:* from the desktop app
  on pushed E100 the factor measured 4.10 (multi-exposure spec §4a). Still open: the
  offset between the passes, and the noise drop measured on the saved files.
- [x] **Desktop app with the scanner:** Prescan, draw a frame, Scan and Batch Scan from
  `ScannerCraft`. *Done 2026-11-21:* all work; TIFF 48-bit + IR, JPEG 2000 16-bit grey and
  PDF written and valid (protocol spec §6.3).
- [x] **A second scan after a cancel inside one session** on the still-image driver.
  *Done 2026-11-21:* works (protocol spec §6.3).
- [x] **Find Frames on other film:** a 35 mm negative strip (sprocket holes, 36 mm
  frames) and a strip of slide film (dark gaps; positive mode is unmeasured).
  *Done 2026-11-21:* negatives fine; the slide strip was missed entirely. Fixed with
  per-strip polarity and a pitch fit for slides; 18 of 18 frames found on a mixed holder
  (frame-finding spec §3a).
- [ ] **Sheet film on the glass:** a 4×5 and an 8×10 sheet in "Transparency: Glass"
  mode: does Find Frames get them, and does the glass need a different focus than the
  holder?
- [ ] **Turned frames on hardware:** scan a frame turned a few degrees from the scanner
  and check that it comes out straight.
- [ ] **Rotation direction:** confirm that Rot/Flip's clockwise matches the reference software's
  (scale/rotate spec Q4). *2026-11-21:* ours turns the right way, and the 35 mm strip
  holder needs one counterclockwise turn to read as on the holder (scale/rotate spec
  §2a). Comparing with the reference software is still open.
- [ ] **Reflective (flatbed) scanning from the desktop app:** Prescan and Scan in
  "Reflective" mode (source 0, color `0x13`). Only film areas 1 and 2 have been scanned on
  hardware so far.
- [x] **Holder slot layouts for the GT-X980 holders** (35 mm strip, 35 mm slide, medium
  format, 4×5): prescan each empty holder in film area 1 and record every slot's rectangle
  in inches. *Done 2026-11-27:* all four empty holders prescanned at 160 ppi plus 4-corner
  peg-hole play measured at 300 ppi (`0.34 mm` X, `0.93 mm` Y); recorded in
  [frame-finding.md](frame-finding.md) §3d.
- [ ] **Cancel during warm-up and calibration in the desktop app:** press Cancel while the
  lamp warms up (should stop at once) and right after Scan starts (calibration: the pass
  should stop after the first block, protocol spec Q11). Check the next pass works.
  *2026-11-21:* not reached. The lamp was warm, and the earliest cancel landed after data
  had started (protocol spec §6.3). Needs a cold start.
- [ ] **IR Dust edge marks on color negative** (infrared dust removal spec Q10): high-contrast edges are
  marked at 1200 ppi. Check at 2400 ppi and on which side of the edges the marks sit.
- [ ] **Software Dust defaults on B&W film** (software dust removal spec Q4): 16 / 2 over-detect on
  Kentmere grain at 1600 ppi; 8 / 6 worked. Try other films and resolutions before
  changing the defaults.
- [ ] **Epson Event Manager during a pass** (protocol spec Q12). *2026-12-29:* a session with
  it running, with color + infrared at 2400 ppi, had no faults (protocol spec §6.4). Only
  worth repeating if time-outs return: with Event Manager running,
  run color + infrared passes at 2400 ppi; then stop only Event Manager (not the WIA
  service) and repeat. Also abort a color + infrared pass without the post-cancel exchange
  and check whether the next infrared pass returns visible color.
- [ ] **Position jump and striping** (protocol spec Q5): reproduce with someone watching and
  note the settings and the carriage behaviour.
- [ ] **The unsolicited `02 12 01 00` packet** (protocol spec Q10): log a first session on
  the still-image driver and check whether the packet comes before the out-of-step start.
- [ ] **Multi-exposure channel ratios** (multi-exposure spec Q5): measure the per-channel
  long-pass factors at 1200 and 2400 ppi and on a second film. Ours measures them per scan,
  so this only fills in the spec.
- [ ] **Scanner channel responses** (color adjust spec Q4): scan an IT8 slide target (or
  measure with a monochromator) to replace the modelled channel widths.

## Beyond the reference software (our additions)

Features the original lacks, which the Rust implementation offers on purpose:

- **Dust and scratch removal on the raw negative without inverting it.** Save a cleaned
  negative (`scannercraft-cli clean`, or `process --keep-raw --dust`, optionally `--raw-ir` to keep the
  infrared). The reference software only runs infrared dust removal inside its chain, after inversion.
- **Measured multi-exposure factor** instead of a fixed per-scanner value.
- **High-quality fine rotation** (true 16-bit bicubic) next to the original-compatible
  renderer.
- **Automatic BigTIFF** for very large files.
- **Film stock database from published characteristic curves** (`profiles.filmdb`,
  derived from MIT-licensed data, see `THIRD-PARTY-NOTICES.md`) instead of vendor profiles.
- **LZW / Deflate TIFF compression** (the original writes TIFF uncompressed, file output
  spec §1).

## Cross-cutting facts already established

- Image data is 16-bit RGB internally. 8-bit scanner data is widened, and the IR plane is 16-bit
  single-channel.
- The filters run as a fixed chain whose order is now known (`pipeline-order.md`). Each filter caches its finished stages so that
  slider changes re-run only what changed (see the infrared dust removal spec, §0).
- Row-parallel processing is used throughout. The specs give a deterministic serial order
  wherever the reference software's parallel order affects output.
