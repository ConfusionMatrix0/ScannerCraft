# Handoff: opened-file mode (2026-11-29)

For the session that adapts the ScannerCraft UI to an **opened image file** rather than a
live scan. Read `CLAUDE.md` first for the project rules, then `HANDOFF.md` for the general
state. Delete this file once the work is done and recorded in `HANDOFF.md`.

## The user's request

When a file is opened instead of scanning, several scan controls make no sense. Everything
below assumes **a single image is loaded**.

| Item | Opened file (ordinary) | Opened full-bed scan (see below) |
|---|---|---|
| **Scan** button / menu item | becomes **Save** | becomes **Save** |
| **Batch Scan** | hidden | shown as **Batch Save** |
| **Exp. Merge** tool | hidden | hidden |
| **Transparency** (the Scanmode / holder choice) | hidden | hidden |
| **Frame** (toolbar button and menu) | hidden | kept |
| **Scan Dimensions** panel | renamed **Image Dimensions**; preset and resolution are a read-only display, not settings with sliders | same, limited and relabelled to suit cutting frames from the file |
| **Navigator** panel | hidden | kept |

**The full-bed case (the user's note).** A user may scan one frame covering the whole bed
and save it as RAW or RAW + IR, to cut and invert the frames later. On load, ScannerCraft
should recognise such a file as a full scanner image and keep the marked tools in a
limited, relabelled form: frames can be found and drawn on it, Navigator works, and Batch
Save writes each frame from the file.

## Where things are (as of `129b3ba`)

- `Source::from_scanner` (`crates/gui/src/state.rs`) already tells a prescan from an opened
  file. Many places test it; start from those.
- File open: `worker::load` → `Msg::Loaded` handler in `crates/gui/src/app.rs` (search
  "Opening a file"). It already resets the frame to full size and **turns RAW depths off**
  for opened files (`Depth::Raw48 | Depth::Raw48Ir` → `Bits48`). The full-bed case needs
  RAW output from a file to be allowed again, or the frames saved from it to keep RAW.
- Scan / Batch Scan: toolbar entries in `app.rs` (`Icon::Scan, "Scan"`, ~line 3455), File
  menu (`menu_item(ui, "Scan", …)`, ~3062), Batch Scan button in `app/panels.rs` (~658),
  status texts in `app.rs` (~2087, ~2128).
- Exp. Merge: tool list in `app.rs` (`Tool::MultiExposure`, ~3619).
- Transparency: `Holder` labels in `state.rs` (~190); the Scanmode control lives with Scan
  Dimensions in `app/panels.rs`.
- Frame: toolbar `Icon::Frame` in `app/panels.rs` (~465) and the Frame menu in `app.rs`
  (~3142).
- Scan Dimensions: `fn scan_dimensions` in `app/panels.rs` (~749), panel title at ~478 and
  ~399. Remember the GUI rule: no `egui::DragValue`; a read-only display needs no input.
- Navigator: `app/panels.rs` (~521).
- Export of frames from a file: `worker::export` with `from_scanner: false` already crops
  and resamples from the opened image (`Export.full`), and RAW export from a file works in
  the worker (the test `raw_negative_film_base_end_to_end` does it).

## Decisions to make with the user first

1. **How a full-bed file is recognised.** Recommended: when ScannerCraft saves a RAW scan
   of the whole bed, it writes a marker in its own XMP namespace (scan area = whole bed,
   holder, dpi), like the film base block (`fileout::film_base`, output spec §5f), and the
   loader reads it. A size heuristic (image size = bed size at the file's dpi) is the
   fallback for files saved before the marker existed, or by other programs.
2. Whether "Batch Save" writes into the same Output folder and naming as Batch Scan.
3. What Image Dimensions shows: pixel size, dpi, physical size, file name, bit depth?

## Spec work

- Write the behaviour into `research/ui.md` (the opened-file state and the full-bed state)
  and, for the marker, `research/file-output.md` next to §5f. Mark it "ours".
- Mirror the reference software's labels where it has an equivalent; "Save", "Batch Save" and
  "Image Dimensions" are our own short labels.

## Related, done on 2026-11-29

- RAW negatives carry their film base in an XMP block (`scfilm` namespace) and opening one
  sets the frame to Negative with that base ("From file"). User-checked on hardware. Output
  spec §5f; commits `ac5123d`, `129b3ba`.
