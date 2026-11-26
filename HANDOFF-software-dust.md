# Handoff: Software Dust for B&W film (2026-11-26)

For an agent picking up **Software Dust Removal** (dust, hair and scratch removal without
infrared) in ScannerCraft. Read `CLAUDE.md` first for the project rules. This file covers
what the tool must do, what was tried, exactly how it failed, and how to avoid the same
failures. The detailed method records are in `research/software-dust-removal.md` ("the
spec" below; §4a–4e matter most).

## 1. The job

- **Goal:** a Software Dust filter that finds and repairs dust, hairs, fibres and
  scratches on **B&W silver negatives** (the user's test film is Kentmere 400). Infrared
  dust removal can't help on silver film: the silver blocks infrared just like dust, so
  the infrared plane shows the picture too. Kodachrome and reflective prints are
  secondary uses.
- **What the user judged as failure before:** (a) the reference software-style detector marks
  grain all over the frame and misses real dust; (b) our own rebuild found dust well at
  one setting, but the Detection and Defect size sliders made it behave erratically, and
  the overview preview showed almost nothing.
- **What success looks like to the user:**
  1. Real specks, hairs and fibres on smooth areas (sky, walls) are found and replaced
     with grain that looks like the film, with no smears or visible patches.
  2. Grain and picture texture are not marked.
  3. **The sliders behave predictably:** raising Detection only ever adds detections;
     Defect size only changes which sizes count. No jumps, no collapse, no runaway time.
  4. What the preview shows matches what the final scan does.
  5. The dust brush (Clean here / Ignore here) covers the cases the detector gets wrong.
- **Status:** the code is back on the reference software-style detector (commit `da4818d`,
  2026-11-26). Our rebuild is in history at `87ddf35`. **The user decides when this work
  resumes**; it is shelved until they hand it to you.

## 2. Where everything is

| What | Where |
|---|---|
| Spec (the reference software's detector §1–4, brush §4b, prototype §4c, our method §4d, failure analysis §4e, open questions §5) | `research/software-dust-removal.md` |
| Current filter (reference software-style detector + onion-peel repair) | `crates/imgproc/src/softdust.rs` (578 lines) |
| Shelved rebuild (raw-scan detector + patch-copy fill), Rust | `git show 87ddf35:crates/imgproc/src/softdust.rs` (about 1000 lines) |
| Its wiring at that commit (raw scan passed in, Auto polarity, `dpi` scaling) | `git show 87ddf35 -- crates/pipeline/src/chain.rs crates/gui/src/build.rs crates/gui/src/state.rs crates/app/src/process.rs` |
| The revert, showing exactly what was undone | `git show da4818d` |
| Python prototype of the rebuild (numpy + Pillow) | `tools/dust_proto.py`; thresholds can be overridden by environment variables (`T_HI`, `T_LO`, `T_HOT`, `BUSY`, `SURVIVE`) |
| Dust brush (shared with IR Dust) | `crates/imgproc/src/brush.rs`; ui spec §5f (`research/ui.md`) |
| Onion-peel inpainting used by the current filter | `crates/imgproc/src/dust/inpaint.rs` (`onion_peel`) |
| Pipeline position | `crates/pipeline/src/chain.rs`, "step 5: software dust removal"; order spec `research/pipeline-order.md` |
| GUI settings → filter settings | `crates/gui/src/build.rs` (`soft_dust = s.active(Tool::SoftDust)…`) |
| Panel (sliders, Defects, Mode, brush) | `crates/gui/src/app/panels.rs` (search "Defect size") |
| Command line | `scannercraft-cli process --soft-dust --soft-dust-detection N --soft-dust-size N --soft-dust-extension N` (`crates/app/src/process.rs`) |

**Test images** (on the user's machine; not in git):

| File | What |
|---|---|
| `%USERPROFILE%\Desktop\BW Test\Dust\Test Image 1_RAW.tif`, `Test Image 1.tif` | Kentmere 400, 1600 ppi, the RAW (uninverted, linear 16-bit grey) and the processed positive. Has real dust, hairs and scratches on smooth areas and textured areas (tiles, wood, shirt folds, a door frame). §4e's measurements use this frame |
| `...\Dust\Test Image 2_RAW.tif`, `Test Image 2.tif` | A second Kentmere 400 frame, same kind |
| `%USERPROFILE%\Desktop\BW Test\K400_Test_1_SC_RAW.tif`, `K400_Test_1_SF_RAW.tif`, `K400_Test_1_SC.tif`, `K400_Test_1_SF.tif` | Earlier Kentmere frame: RAW and processed, from ScannerCraft (SC) and from the reference software (SF) |
| `C:\dev\epson-scanner-project\testdata\hw-2026-11-21\scan_kentmere_frame1_2400ppi_16bit.jp2` | Kentmere frame 1 at 2400 ppi (JPEG 2000, 16-bit grey) |

File naming: `SF` = the reference software, `SC` = ScannerCraft, `RAW` = no inversion
or adjustments. Copy anything you need into the scratchpad; don't modify the user's
Desktop files.

## 3. How the filter sits in the app

- **Pipeline position (step 5):** after the tone input (negative inversion or gamma, step
  3) and infrared dust removal (step 4), before input color management (step 6). So by
  default it sees the **inverted, tone-mapped positive**, where dust on a negative shows
  as **bright**. The raw scan of the same area is available in `Chain::run_with_long` as
  `scan_raw`; the rebuild passed it in (see `git show 87ddf35 -- crates/pipeline`).
- **Resolutions it runs at:**
  - *Overview preview:* the whole holder prescan, scaled to the screen. For one 35 mm
    frame this is often **¼ of the scan resolution or less**. Hairs are under a pixel
    wide here.
  - *Zoom preview:* a zoom prescan of the frame at a resolution near the output's.
  - *Final scan:* the output resolution (the user scans B&W at 1600–2400 ppi).
  - `Target.scale` (gui `build.rs`) is preview pixels ÷ output pixels; `Target.dpi` is
    the resolution the chain runs at. The current filter scales Defect size by `scale`;
    the rebuild scaled every length by `dpi / 1600`.
- **Controls (panel, per frame):** Detection 1–20 (default 10), Defect size 1–10
  (default 3), Extension 0–10 (default 2), Defects Dark / Bright / Both (default Both;
  the rebuild added Auto), Mode Correct / Mark, and the dust brush. A preference flips
  Mark to Correct automatically for the scan.
- **Mark mode** paints detections in a solid color so the user can tune; the user tunes
  on the zoom preview with Mark on, then scans.
- **Output:** the user also wants dust removal on a **raw negative without inverting it**
  (a cleaned negative they can invert elsewhere). IR Dust already does this
  (`scannercraft-cli clean`, `process --keep-raw --dust`). A Software Dust that detects on
  the raw scan fits that well; keep it possible.

## 4. Attempt 1: the reference software-style detector (current code)

**Method (spec §3.2):** luminance `L`; local median `M` over a (2n+1)² window
(n = Defect size); `D = |M − L|` gated by polarity; `D < 1028` → 0; then a "contrast
difference" `c = 0.75·(σL − σM)²/(σL² + σM² + 1) + 0.25·D/65535` over a window from
Extension, compared with `1 − Detection/20`; then components of at most
`(2n+1) − trunc(0.8(2n+1))` pixels are dropped; repair by onion-peel inpainting.

**How it failed [HW, spec §4a]** (Kentmere 400, zoom preview at 1600 ppi, Bright):

| Detection / Defect size | Result |
|---|---|
| 16 / 2 | Hundreds of grain-sized points marked all over; real 3–6 px specks and a fibre **not** marked |
| 16 / 6 | Real specks and the fibre found; grain and bright tile-edge highlights still marked heavily |
| 8 / 6 | Specks and the fibre found, little grain, a few false marks on the brightest highlight line; Correct kept grain intact |

**Why [I]:**
- A median difference measures "differs from its neighbourhood", which is also exactly
  what film grain does. The threshold is absolute (`D ≥ 1028` in 16-bit units, plus a
  fixed `Detection/20`), so it doesn't adapt to the local grain level. Dense highlights
  (thin negative areas) have different grain amplitude from shadows.
- The window is tied to Defect size, so a small size can't see specks larger than the
  window, and a large one smooths grain into the reference.
- Onion-peel inpainting fills with a smooth gradient; on grainy B&W a filled hair leaves a
  smooth line. It is acceptable for specks, poor for hairs.
- It runs on the processed positive, so it depends on the user's tone settings.

## 5. Attempt 2: our rebuild (prototype → Rust port, `87ddf35`)

### 5.1 Method (spec §4c prototype, §4d Rust)

1. **Detect on the raw scan**, in `log2(raw + 1)`, lightly smoothed (3×3 mean). Dust,
   hairs and fibres block light, so on a transmission scan they are always **darker**
   than their surroundings in the raw data, whatever the film. In log space, grain and
   dust contrast are roughly additive in density.
2. **Grain level σ:** robust spread (1.4826 × median |high-pass|) per 32×32 tile,
   smoothed. Every score is divided by σ, so it is a signal-to-grain ratio.
3. **Contrast:** black top-hat (grey closing − L) at 7 px and 7 × Defect size (21) px;
   the larger counts. `z = tophat / σ`. 24 px border ignored (film edges).
4. **Components:** hysteresis, seeds `z ≥ T_hi`, grown through `z ≥ T_lo`, with
   `T_hi = 14 × 2^((10 − Detection)/5)` and `T_lo = T_hi × 6/14`.
5. **Per-component decision**, a chain of hard rules: area < 5 → drop; compact outlier
   (length < 25, area ≤ 300, peak ≥ 25 and ≥ 2 × ring 99th percentile) → keep; ring
   busyness > 6 % → drop; more than 8 neighbours within 120 px → drop; long and running
   along a picture edge (tone step > 0.2) → drop; long and thin (≤ 12 % survives a 7×7
   erosion) → keep; compact but under 1.3 × the local 99.9th percentile → drop; else keep
   if peak ≥ T_hi.
6. **Repair:** patch copy. Each defect (grown by Extension px; long ones cut into 20 px
   pieces) is replaced by the nearby same-shaped window (within 1.5 × its size) whose
   3 px surrounding ring best matches after removing the mean, shifted to the ring's
   mean per channel. The fill carries real grain.

The Rust port matched the prototype within 0.2 % of pixels.

### 5.2 What worked (keep these)

- **The patch-copy fill is excellent** [HW]: hairs, loops, chunks and specks became grain
  with no visible patch or smear. Reuse it as is (`repair` / `fill_piece` in `87ddf35`).
- **Detecting on the raw scan, in log space, scored against the local grain level** is
  the right footing: on smooth areas it found nearly all dust, hairs and scratches,
  about 70 defects per frame at 0.4–0.5 % of pixels, where the reference software-style detector
  found 17 pixels on a comparable frame.
- **The dust brush** (Clean here / Ignore here) is the right escape hatch for texture.

### 5.3 How it failed [HW, spec §4e]

Measured on Test Image 1 (1600 ppi, RAW), `scannercraft-cli process --keep-raw
--soft-dust`, build `87ddf35`:

| Detection (size 3) | 1 | 5 | 8 | 10 | 12 | **15** | 18 | 20 |
|---|---|---|---|---|---|---|---|---|
| Defect pixels | 987 | 3 882 | 6 393 | 16 251 | 38 694 | **631 686 (19 % of the frame)** | 350 | 369 |
| Time | 0.16 s | 0.21 s | 0.36 s | 0.55 s | 0.91 s | **104.8 s** | 0.39 s | 0.38 s |

| Defect size (Detection 10) | 1 | 2 | 3 | 4 | 6 | 8 | 10 |
|---|---|---|---|---|---|---|---|
| Defect pixels | 5 856 | 12 170 | 16 251 | 10 646 | 18 354 | 13 685 | 8 736 |

At reduced resolution (Detection 10): ½ (800 ppi) → 3 161 px (≈ 12 600 at full size);
¼ (400 ppi) → 47 px (≈ 750 at full size).

Also: in textured areas some picture lines (tile-edge highlights, wood grain, shirt
folds, a door-frame edge) were taken for hairs, and faint hairs along dark edges were
missed. **Thresholds that fixed one test frame broke the other.**

### 5.4 Root causes [I, from the measurements]

1. **The growth threshold followed Detection.** `T_lo = T_hi × 6/14`, so a higher
   Detection lowered `T_lo` towards the grain level. Around Detection 12–15 grain regions
   joined across the frame (percolation): one component covered 19 % of the frame, and
   the per-component work (dilations, ring statistics, patch search) became quadratic,
   hence 105 s. Past that, a few giant components were rejected by the rules, and the
   count collapsed to 350.
2. **The decision was a chain of hard cut-offs on features that depend on the
   segmentation.** Crowding counted candidates, and a higher Detection made more
   candidates, so more real dust looked "crowded" and was dropped. Busyness used `z ≥ 7`,
   fixed while everything else moved. Every rule was a cliff, so counts were not
   monotonic in either slider.
3. **Defect size changed the detection window** (the top-hat size), which changes every
   score in the image, instead of only admitting or excluding sizes.
4. **Resolution.** Tuned on 1600 ppi full frames only. At preview resolution hairs are
   sub-pixel and the top-hat sees nothing; the overview showed almost no detections, so
   the user pushed the sliders into the unstable range. Lengths were scaled by
   `dpi/1600`, but at ¼ resolution the signal itself is gone; scaling can't restore it.
5. **Tuned on two frames, at one setting.** No sweep tests, no timing bound, no ground
   truth. The rules were fitted to what the developer saw, and they were brittle.

## 6. How to succeed this time

The redesign plan in spec §4e, expanded. Treat these as requirements unless the user
says otherwise.

### 6.1 Build the measuring tools first

- **A sweep harness** (CLI subcommand or ignored test) that runs the filter over the test
  frames for every Detection 1–20 and every Defect size 1–10, recording defect pixels,
  component count, largest component and time. Make it fail if counts are not monotonic
  in Detection, if time exceeds a bound (say 2 s for a 1600 ppi 35 mm frame in release),
  or if the largest component exceeds a cap.
- **Ground truth.** Two options, ideally both:
  - *Hand-labelled masks* for the two test frames: ask the user to paint "this is dust"
    with the dust brush at full resolution (they test brush tools themselves; ask, don't
    drive the app), or label from a Mark-mode render plus their review. Then report
    precision/recall per frame, and separately for smooth and textured areas.
  - *Synthetic dust:* take clean regions of real frames and composite real defects
    (cut from the test frames with their masks) or drawn specks and hairs (dark in raw,
    random widths 1–6 px, lengths 5–300 px, soft edges, varying opacity). This gives
    unlimited labelled data and lets you measure recall exactly.
- **A comparison render** (as `tools/dust_proto.py` does): before | marks | after crops,
  so a person can judge quickly. Keep the Python prototype in step with the Rust code, or
  drop it and prototype in Rust directly; don't let them drift.

### 6.2 Detection

- **Keep:** raw scan, `log2`, local grain σ, top-hat style contrast `z`, the 24 px border
  rule (better: exclude the frame edge from the frame rectangle, not a fixed 24 px).
- **Fixed segmentation, independent of every slider:** candidate regions from a fixed
  seed level and a **growth floor well above grain** (e.g. `z ≥ 5`, never lower), with a
  hard cap on component area and extent. Nothing may percolate, so time is bounded.
  Compute the candidates once per image; the sliders then only filter.
- **One continuous score per component** instead of chained cut-offs: combine contrast
  over grain, thinness/elongation, edge alignment (tone step across it), ring busyness
  and crowding as soft terms (a weighted sum or a logistic model). Fit the weights on the
  labelled and synthetic data, not by hand on one frame.
- **Detection = one threshold on that score.** A higher Detection keeps everything a
  lower one kept, plus more. Monotonic by construction; the sweep test checks it.
- **Defect size = the largest defect kept** (an upper bound on component size or
  length), not the filter window. Use top-hat windows that cover all expected sizes
  regardless of the setting (multi-scale, take the max).
- **Polarity:** on the raw scan dust is dark. Keep Dark / Bright / Both for positives and
  prints if no raw scan is available, and define them as the defect appears in the
  finished picture (the rebuild's table in spec §4d step 2 is a good reference). Old
  saved settings may contain `Auto`; it currently loads as Both (`state.rs`, a serde
  alias). If you bring Auto back, keep that alias working.
- **Crowding and busyness must not depend on the slider.** Compute them against the
  fixed candidate set or against the raw texture (e.g. local gradient energy), not
  against what survived the current threshold.
- **Learned decision (likely necessary):** the prototype showed that hand rules hit a
  limit in texture. A small classifier on per-component features (gradient-boosted trees
  or logistic regression; no heavy dependency needed, the model can be a table of
  weights in Rust) trained on synthetic + labelled components is the obvious next step.
  A small segmentation network is the step after that. Spec `research/ml-stages.md`
  covers how ML stages fit the app; don't use any vendor model.

### 6.3 Resolution: preview must not lie

- **Detect only on data of at least half the scan resolution.** On the overview preview,
  don't pretend: either show a notice in the panel ("zoom in to preview Software Dust")
  or map detections made earlier at full resolution. The zoom preview and the final scan
  use real data, and must give the same result over the same area (test it: run the
  filter on a crop and on the full frame, then compare the crop's detections).
- Express every length in **physical units** (µm on film, or at a reference ppi) and
  convert with the actual dpi, as the rebuild did. But treat this as tuning, not a
  substitute for having enough resolution.
- Watch tile-based statistics (σ, tail) at crop borders: a zoom crop must give the same
  σ as the full frame over the same pixels, so use tiles anchored to the frame, or
  padding that matches.

### 6.4 Repair

- Reuse the patch-copy fill from `87ddf35`. Notes: candidate windows step by 2 px within
  `R = max(12, 1.5 × box side)`; skip windows overlapping other defects; long defects
  are cut into 20 px pieces; later pieces see earlier repairs (order matters for
  determinism). Bound its cost: with capped components it stays fast.
- The fill runs on the image being output (positive, or the raw negative when the user
  keeps the raw), using the mask found on the raw scan: same geometry, so masks transfer
  directly.

### 6.5 Engineering gotchas seen in this code base

- **Determinism:** component order (raster order of first seed), tie-breaking in the
  patch search, and rayon parallelism must not change results between runs or between
  preview and scan.
- **Performance budget:** the preview reruns the chain on every slider change. Keep the
  candidate computation cacheable per image (the GUI's preview worker already reuses
  unchanged frames; see `worker.rs` `compose`), and make slider changes cheap.
- **Image types:** grey (1 channel) for B&W, RGB for color film and prints; 16-bit
  throughout (`imgproc::Image16`). State bit depths, float vs integer and rounding in the
  spec, as `CLAUDE.md` requires.
- **The brush** works in frame-local normalised coordinates and must keep working
  unchanged (Clean here restricts detections to the painted area, Ignore here removes
  them there; nothing painted = no restriction).

## 7. Working rules for this project (from `CLAUDE.md` and the user)

- Write the method into `research/software-dust-removal.md` as you go (behaviour, not
  code; every statement marked verified [V]/[HW] or inferred [I]; keep the open
  questions list), and cite the spec section in the code. Update `research/README.md`
  and `HANDOFF.md` when the state changes.
- Spell "color", never "colour". Never use the reference software's product or feature names;
  call it "the reference software". Don't copy its help text.
- No egui `DragValue` fields; sliders with a typed value box. Tool on/off controls are the
  pill toggle switch.
- Before committing: `cargo fmt --all`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`. Work on a branch; merge to `main` and push only when the user
  says. CI runs only when the user starts it.
- **The user tests painting and preview behaviour themselves** with their real workflow
  (pick a frame, zoom, wait for the zoom prescan, Mark mode, adjust, brush). Build, run
  the checks and the sweep harness, then tell them what to try and wait for their report.
  Don't drive the app with computer use for this.
- The reference software is not the bar when its result is worse; the user's judgement
  of the image is.
- Give the user launch and build commands as one-line PowerShell blocks.

## 8. Suggested order of work

1. Read spec §3–4e and `git show 87ddf35` (filter and wiring); run `tools/dust_proto.py`
   on Test Image 1 and 2 to see the old results.
2. Build the sweep harness and run it on the current filter and on `87ddf35` to
   reproduce §5.3's tables.
3. Make the synthetic dust set; ask the user whether they will paint ground-truth masks
   on the two test frames.
4. Implement fixed segmentation + continuous score + monotonic Detection + Defect size as
   a size limit; restore the raw-scan wiring and the patch-copy fill from `87ddf35`.
5. Pass the sweep (monotonic, bounded time, capped components) and report
   precision/recall, smooth vs textured.
6. Fix the preview path (resolution rule, crop vs full-frame consistency).
7. Only if texture errors stay high: fit a learned per-component classifier.
8. Hand over to the user for testing in the app, with exact steps.

## 9. Open questions to settle with the user

- Should the overview preview show nothing (with a notice) or detections from a
  full-resolution pass?
- Is Auto (dust is dark in the raw scan) the default for negatives again?
- Will they label ground truth on the two test frames, and are more B&W test frames
  available (other stocks, other resolutions, Kodachrome, prints)?
- Acceptable time for a full-resolution frame at scan time?
