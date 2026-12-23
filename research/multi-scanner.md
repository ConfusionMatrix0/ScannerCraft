# Scanner discovery and acquisition

## 1. Catalog

[V] Each profile has a unique key, display name, aliases, connection, protocol family
and optional acquisition capabilities. Only the GT-X980 profile enables scanning.
USB candidates are recognizable by ID. FireWire entries are catalog records only.
[I] Regional pairings and identifiers below require confirmation on each physical unit.

| Scanner or regional group | Connection | Acquisition status and evidence |
|---|---|---|
| Epson GT-X980, V800, V850 | 04b8:0151 | [HW] GT-X980 tested via Windows imaging. [I] Regional variants need independent checks. |
| Epson GT-X830 | 04b8:0153 | [I] First ESC/I candidate. [Device record](https://www.hamrick.com/vuescan/epson_gt_x830.html) and [protocol §5](epson-scan-protocol.md) |
| Epson Perfection V600, GT-X820 | 04b8:013a | [I] Investigate installed driver interface. [Device record](https://www.vuescan.com/vuescan/epson_perfection_v600.html) |
| Epson Perfection V550 | 04b8:013b | [I] Investigate installed driver interface. [Device record](https://www.vuescan.com/vuescan/epson_perfection_v550.html) |
| Epson Expression 12000XL | 04b8:015b | [I] ESC/I candidate. [Device record](https://www.hamrick.com/vuescan/epson_expression_12000xl.html) |
| Epson Expression 13000XL, DS-G30000 | 04b8:018e | [I] Variant and protocol require confirmation. [Device record](https://www.hamrick.com/vuescan/epson_expression_13000xl.html) and [optional transparency unit](https://www.epson.jp/products/scanner/dsg30000/) |
| Canon CanoScan 9000F, 9000F Mark II | 04a9:1908, 04a9:190d | [I] Separate Canon family. The [SANE catalog](https://www.sane-project.org/lists/sane-mfgs-cvs.html) lists film and infrared operation for both. |
| Nikon Coolscan IV ED, V ED, Super Coolscan 5000 ED | 04b0:4000, 04b0:4001, 04b0:4002 | [I] USB models LS-40, LS-50 and LS-5000. [USB records](https://www.sane-project.org/lists/sane-backends-cvs.html) and [LS-50 descriptor](https://www.sane-project.org/unsupported/nikon-ls50-ed.html) |
| Nikon Super Coolscan 4000, 8000 and 9000 ED | IEEE 1394 | [I] LS-4000, LS-8000 and LS-9000 require a separate transport. [SANE overview](https://manpages.debian.org/testing/libsane-common/sane-coolscan3.5.en.html) and [device records](https://www.sane-project.org/lists/sane-mfgs-cvs.html) |

## 2. Discovery and selection

- [V] `scannercraft-cli models` lists the entire catalog. `list` reports attached
  matches only. `info --device gt-x980` and `scan --device gt-x980` accept a model
  key, name or alias with ASCII case and punctuation ignored.
- [V] On Windows, parse USB vendor and product IDs from the imaging interface's
  hardware component. Prefer imaging paths over native USB entries of the same
  model. Retain distinct imaging paths. [I] Mixed driver bindings on two identical
  units can hide the native USB unit and need a separate per-device pairing check.
- [V] Enumeration does not issue scanner commands. Do not send an identifying
  command, calibration, reset or recovery to an unimplemented model. Explicitly
  selected devices cannot fall back to a different model. Automatic selection
  requires one scan-ready match. The desktop Image > Scanner menu offers
  session-only selection and manual refresh. Explicit selections skip the legacy
  holder-only prescan cache.
- [V] `ScannerCraft-Diagnostics --output report.txt` writes a new local report.
  Omit the option to print it. Include OS, architecture, app version, recognized
  models, connection, support level and profile limits. Exclude raw device paths,
  serial numbers and image data.

## 3. Acquisition

- [V] Each job carries its own selection. The backend accepts a source, resolution,
  depth, pixel rectangle, infrared choice, gain and optional preview size. Validate
  the request against the source and profile before starting a pass. Unsupported
  depth, infrared, resolution, gain and invalid rectangles return errors.
- [V] Report warm-up, calibration, progress and optional preview rows. Offer wire
  bytes to diagnostic consumers before unpacking. Return linear RGB or a single
  infrared plane in a 16-bit container. The Epson implementation uses the
  [existing transfer and cancellation rules](epson-scan-protocol.md).
- [HW] On 2026-12-23 the selected GT-X980 reported a 1770 × 2910 film area at
  300 PPI. A 120 × 96 RGB patch delivered 48 ordered preview rows at half scale.
  [HW] An 8-bit CLI film scan of the same size delivered 34 560 raw bytes.
  [V] Run the opt-in test with `cargo test -p scanners --test acquisition gt_x980_selected_backend -- --ignored --exact --nocapture`.

## 4. Replay and future drivers

- [V] In-memory replay takes a decoded RGB recording, optional same-sized infrared,
  native PPI, source and rows per progress event. Reject out-of-bounds crops and
  mismatched recordings. Honor cancellation. Replay does not enable a device or
  reproduce protocol timing, wire errors or motor behavior.
- [I] For a new driver first verify passive identity, then status queries and source
  dimensions on a loan unit. Record known-good command replies, bit packing,
  final block boundaries, coordinate transforms and cancellation behavior. Gate
  physical acquisition separately from the catalog entry. Test a small color patch
  before adding film transport, focus or infrared operations.
- [I] Evaluate [nkscan](https://github.com/activexray/nkscan) as a Rust Nikon
  protocol provider. Its [published notes](https://pypi.org/project/nkscan/) describe
  differing adapter coverage and WinUSB on Windows. Establish whether the protocol
  can use the installed transport without rebinding drivers. No dependency added.

## Open questions

- [I] Which GT-X830 replies, infrared sequence and scan limits differ from the GT-X980?
- [I] Which Expression models expose ESC/I-2, and how are fitted film units reported?
- [I] Can both Canon models expose native 16-bit RGB and IR on the existing Windows driver?
- [I] How should per-unit calibration, ICC profiles, film holders and prescan caches
  be keyed across reconnects without including identifiers in support reports?
- [I] Which host and adapter combinations support Nikon USB and FireWire acquisition?
