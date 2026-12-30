# Spec: Software dust removal, software dust and scratch removal without IR (structure level)

**Status:** a behavioural specification down to the per-pixel rules of the RGB16 path.

**Coverage:**
- **Covered:** the pipeline structure, I/O contract, parameters and staging.
- **Covered (RGB16 path):** the pixel arithmetic of the pre-filter, detection, marking and
  component-size filter (§3.2).
- **Not established:** the final repair of the flagged pixels and the other bitmap-type templates
  (assumed to follow the RGB16 path).

Software dust removal matters for **B&W silver film and Kodachrome**, where the IR channel can't separate dust
from image. The app suggests switching to software dust removal when infrared dust removal is chosen for such material.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. Inputs and outputs [V]

| Slot | Content |
|---|---|
| input 0 | the image (RGB or grey) |
| output 0 | the corrected image |
| output 1 | the defect mask, 8-bit, 1 channel. Cleared to 0 over the work region before each run |
| output 2 | an RGB16 working image [I] |
| output 3 | the **error-weights** image, float32, 1 channel, same size as the input |

**Error weights:**
- If the user has painted with the defect **marker** brush (a "defect marker" mask exists),
  the weights come from that mask.
- Otherwise every weight is set to **128/255 ≈ 0.50196**, a neutral prior.
- A weights image of the wrong size is an error.

**Work region:**
- The whole image by default.
- With the "process only marked area" option, it is the bounding rectangle of the marker
  mask, clamped to the image. The run is skipped if the preview tile doesn't intersect it.

## 2. Settings [V]/[I]

The settings are defect type, detection, defect size, extension, marker radius and
intensity, eraser radius and mark color. The UI also has **dark defects** and **bright defects** check-boxes and a
correction-mode list.

Derived render parameters [V], with the setting identities marked [I]:
- detection threshold = `Detection / 20` (float);
- defect size n: an integer, used directly;
- extension window = `Extension · 3 + 1`;
- a row margin of min(max(m, 0), 20) for detection, where m is a configured overlap.

## 3. Pipeline [V]

The progress weights are 10 / 10 / 60 / 10 / 10 %.

1. **Prepare.** Allocate a temporary RGB16 image the size of the input.
2. **Pre-filter.** Run a filter pass from (first row − margin) into the temporary image.
   [I] This is a smoothed or median reference image.
3. **Detect (60 %).** Compare the input with the reference, weighted by the error-weights
   image, from the first row. This produces candidate defects of the chosen polarity
   (dark/bright) and size.
4. **Mark.** Turn the surviving candidates into mask code 2 in output 1, honouring
   protected pixels (§3.2 Stage C). (Earlier drafts called this "correct"; it only marks.)
5. **Small-component filter.** Discard connected defect regions of at most
   k = max(0, (2n+1) − trunc((2n+1)·0.8)) pixels (§3.2 Stage D). Then finalise (repair,
   §4).

### 3.1 Additional facts from the kernel dispatchers [V]

- **Structure:** each stage is a row-band-parallel map over
  (first row, last row) pairs, and each has per-bitmap-type templates for all 10 bitmap
  types.
- **The detection stage is a "contrast difference".** Its inputs are the source image, the
  RGB16 working image, two integers (row range), the float error-weights image, an integer
  window and a float threshold (`Detection/20`). The output is the per-pixel contrast
  difference against the pre-filtered reference.
- **Mask codes used by the correction stage** (per pixel, in the 8-bit defect mask):

  | Code | Meaning | Handling |
  |---|---|---|
  | 9 | protected (user "protect" brush) | never corrected; the working pixel is cleared |
  | 2 | defect | corrected |
  | 0 | clean | — |

  - A pixel whose reference value is 0 is never marked.
  - With "only marked areas", a pixel becomes a defect only if the detection marked it;
    otherwise every candidate counts.

### 3.2 Per-pixel rules (RGB16 path) [V]

The working image has three 16-bit channels per pixel, used as **L** (luminance),
**M** (local median of L) and **D** (defect strength).

**Stage A — pre-filter (median reference).** Parameters: radius r (the defect size n
[I]), a "sparse" flag and a polarity p.
1. L(x, y) = the plain mean of the first min(channels, 3) source channels, in double precision:
   Σ c/N.
2. Collect L over the window rows y−r…y+r and columns x−r…x+r. The step is 1, or r when the
   sparse flag is set (giving a 3×3 sample grid).
   - Rows outside the image are clamped to the nearest edge row, so edge rows are counted
     more than once.
   - **Quirk:** the column range is first cut at W−1 on the right (those columns are not
     counted), but columns left of 0 are clamped to column 0 (counted again).
3. Sort the samples. M = the middle sample for an odd count. For an even count,
   M = trunc((float(a[k−1]) + float(a[k]))·0.5), with k = count/2 and both values
   converted to 32-bit float first. M is an integer.
4. D = |M − L|, except:
   - p = 1 (dark defects): D = 0 unless M > L (the pixel is darker than its surroundings);
   - p = 2 (bright defects): D = 0 unless L > M;
   - any other value: both polarities.
5. Store L as trunc(L), M, and D as trunc(D). Truncate each to 16 bits.
6. The stage is skipped when the working image has fewer than 3 channels.

**Stage B — detection (contrast difference).** Parameters: window radius w, clamped to
0…20 [I: the "margin"/extension value], threshold t = Detection/20, and the error-weights
image E.
1. If D < 1028 (0x404), set D = 0 and stop.
2. Otherwise, over the window rows max(y−w, 0)…min(y+w, H−1) and columns
   max(x−w, 0)…min(x+w, W−1) (truncated at the borders, no replication), take a = L/2 and
   b = M/2. Accumulate the mean and the population variance of each with Welford's online
   update in double precision: varL and varM, divided by n.
3. c = 0.75 · (√varL − √varM)² / (varL + varM + 1) + 0.25 · D/65535.
4. Threshold from the weight e = E(x, y):
   - f = 2e − 1;
   - thr = t + f·(1 − t) if f ≥ 0, else thr = t + f·t.

   So e = 0.5 gives thr = t; e = 1 (painted "defect") gives thr = 1; e = 0 gives thr = 0.
5. If c ≤ 1 − thr, D = 0. Otherwise D = trunc(c·65535).

   Larger t, or a painted marker, makes detection more sensitive.

**Stage C — marking.** For each pixel of the work region, with the 8-bit mask m and the
output-1 pixel whose first channel is F:
- clear the second and third channels;
- m = 9 (protected): F = 0;
- else, D = 0: F = 0 and m = 0;
- else, if "only marked areas" is off, or F was already non-zero: F = 2 and m = 2;
- otherwise m = 0.

**Stage D — small-component filter** (the step listed as "grow mask" in §3).
Parameters: a size limit k = (2n+1) − trunc((2n+1)·0.8) (§3 step 5) and the "only
marked" flag.
1. **First pass, raster order:** label the defect pixels. A pixel is a defect when F = 2,
   or, with the flag, when m = 2. Protected pixels (m = 9) are skipped.
2. **Neighbours:** the three pixels in the previous row (x−1, x, x+1) and the left
   neighbour (x−1) in the current row — 8-connectivity. Rows above the band's first row are
   not examined [I: components are split at band boundaries if bands run separately].
   - No labelled neighbour: assign a new label (1, 2, 3, …) with count 1.
   - Otherwise: take the smallest neighbour label, add 1 to its count, and record that all
     the neighbour labels are equivalent (union of equivalence sets).
   - Labels are 32-bit, stored across the second and third channels: high half, then low
     half.
3. **Second pass:** for each defect pixel, the component size is the sum of the counts of
   every label equivalent to its label (the transitive closure).
   - If size ≤ k, remove it: m = 0.
   - Otherwise keep it (m = 2, when the flag is off).
4. Afterwards the second and third channels are cleared.
5. **Quirk:** both passes iterate rows first…last−1, so the band's last row is not
   processed.

Net effect: small isolated detections of at most k pixels are discarded as noise. Larger
connected defects remain in the mask.

## 4. Repair, and notes [I]

- **Repair [V]/[I]:** the software dust removal filter itself repairs no pixels. Its main routine runs the
  four kernels and then one more step: when a user mask shape is active, every working
  pixel outside that shape is set to a fixed value, so detection is confined to the
  shape [V]. No inpainting routine is called from the software dust removal filter [V]. The flagged pixels
  (mask code 2) are therefore repaired by a later stage that consumes the defect mask [I:
  the shared defect-correction/inpainting path used by infrared dust removal]. Use the infrared dust removal inpainting
  (`infrared-dust-removal.md` §6) for it.
- **Bit-exactness:** the median, Welford variance and thresholds above are deterministic
  given the stated order. Parallel bands only change the component split noted in Stage D.
  Process the whole image as one band for clean results.
- **Grey and 8-bit images:** apply the same rules with the type's own maximum in place of
  65535 [I].

## 4a. Hardware observation (Rust `imgproc::softdust`), 2026-11-21 [HW]

Kentmere 400 (B&W silver negative), zoom preview at 1600 ppi, "Software Dust Removal",
Bright defects:

| Detection / Defect size | Result |
|---|---|
| 16 / 2 (our defaults) | Hundreds of grain-sized points marked all over the frame; the real dust (white specks of 3–6 px and a short fibre) **not** marked |
| 16 / 6 | Real specks and the fibre marked; grain and bright tile-edge highlights still marked heavily |
| 8 / 6 | Real specks and the fibre marked, little grain. A few false marks along the brightest highlight line. Correct removed the defects and kept grain and texture intact |

So the defaults suit neither B&W grain at 1600 ppi nor specks of this size [I: the reference software's
own defaults are not recorded in this spec]. Open question Q4 covers the defaults.

## 4b. Dust brush (our application) [design, user 2026-11-22; I]

Our addition, replacing the earlier ignore brush, which only excluded areas and was
ineffective on its own. The user paints a mask on the frame (shared rules: ui spec §5f,
`imgproc::brush`):

- **Mode Clean here** (green overlay; default for this tool): after detection, every
  detection outside the painted area is cleared (mask code 0), so only the painted areas
  are marked or repaired.
- **Mode Focus here** (cyan overlay; added 2026-11-26): normal global detections are kept
  everywhere, and inside the painted area a local high-sensitivity pass runs on the
  per-scale robust z-map (`focus_seed = clamp(2.8 − 0.06·(Detection − 10), 2.0, 3.6)`,
  `focus_grow = 1.8`), relaxing scene-edge, crowding, and ring-texture penalties so faint
  1-px wisps and lint straddling high-contrast edges are traced and repaired cleanly.
- **Mode Ignore here** (red overlay): every detection inside the painted area is cleared.
- **Nothing painted on the frame:** no restriction; the filter runs on the whole frame
  exactly as before. "Nothing painted" is judged on the whole frame, not on the part being
  processed, so a zoomed preview of an unpainted corner of a Clean mask changes nothing.
- **Rasterisation:** stamps in painting order; a stamp covers pixel `(x, y)` when
  `(x + ½, y + ½)` lies within `radius × min(width, height)` (at least ½ px) of its centre
  `(u × width, v × height)`, and the pixel containing that centre is always covered, so a
  one-pixel brush paints exactly one pixel; a paint stamp sets the pixel painted, an
  erase stamp clears it.
  Overlaps do not accumulate.

## 4c. Prototype for B&W silver film, 2026-11-22 [HW] / [I]

`tools/dust_proto.py` (numpy only) tries a different detector and fill on two Kentmere
400 frames at 1600 ppi with real dust, hairs and scratches (user's test set). Detection
runs on the RAW scan (uninverted negative, linear 16-bit grey), where dust, hairs and
fibres block light and are darker than their surroundings; repair runs on the positive.

**Detector [I: our design, tuned on two frames]:**

1. `L = log2(raw + 1)`, lightly smoothed (3 × 3 mean) to tame single-grain extremes.
2. Grain level σ: robust spread (1.4826 × median |high-pass|) per 32 × 32 tile, smoothed.
3. Contrast: grey closing minus `L` at 7 and 21 px (the larger), divided by σ → z.
4. Components: seeds z ≥ 14, grown through z ≥ 6 (8-connected); film edges (24 px)
   ignored.
5. Each component is judged on its context, not only its contrast:
   - **compact outlier:** length < 25, area ≤ 300, peak ≥ 25 and ≥ 2 × the 99th
     percentile of z in a ring 4–16 px around it → dust, even on texture;
   - **busyness:** share of z ≥ 7 in that ring > 6 % → picture texture (hair, skin,
     fabric);
   - **crowding:** more than 8 other candidates within 120 px → picture texture
     (tiles, foliage);
   - **long components** (≥ 25 px): kept only if thin (≤ 12 % survives a 3 px erosion)
     and not running along a picture edge (tone step across them ≤ 0.2 in log2, 6 px
     out on each side);
   - **compact components** must reach 1.3 × the local 99.9th percentile of z (sparse
     silver clumps in thin negative areas look like tiny dust).

**Fill [I]:** each defect (grown by 2 px, long ones in 20 px pieces) is replaced by the
nearby patch, within 1.5 × its size, whose surrounding 3 px ring matches best after
removing the mean, shifted to the ring's mean. The fill carries real grain.

**Results [HW, two frames]:** the fill is excellent: hairs, loops, chunks and specks are
replaced by grain with no visible patch or smear. Detection finds nearly all dust,
hairs and scratches on smooth areas (walls, ceiling, door, sky-like areas), about 70
defects per frame at 0.4–0.5 % of the pixels, where today's software dust removal found
17 pixels on a comparable frame. The remaining errors are in textured areas: some
picture lines (tile-edge highlights, wood grain, shirt folds, a door-frame edge) are
taken for hairs or scratches, and a few faint hairs lying along a dark frame or a door
edge are missed. Thresholds that fix one frame tend to break the other, which marks the
limit of hand-set rules.

**Conclusion [I]:** use this detector and fill for Software Dust on B&W film, with the
dust brush (ui spec §5f) covering the textured cases: Clean here to restrict it to
smooth areas or to a hair it missed, Ignore here to protect texture. A learned
classifier for the per-component decision (trained on these features, or a small
segmentation network on synthetic dust) is the way past the rule limit.



## 4d. Our detector and fill (Rust `imgproc::softdust`), 2026-11-22 [I]

> **Not in the code since 2026-11-26:** shelved (§4e) and reverted to the earlier
> detector. Kept here as the starting point of the redesign.

Our application replaces the reference software's detector (§3) and the onion-peel repair (§4)
with the method prototyped in §4c. §1–4 remain the record of the reference software's behaviour.
All lengths below are given at **1600 ppi** and scale with the image's resolution
(`s = dpi / 1600`; a length `n` becomes `max(1, round(n × s))`, with odd window sides
rounded up to the next odd number; an area `a` becomes `a × s²`). Arithmetic is 32-bit
floating point unless stated.

**Inputs.** The image being processed (after the tone input, pipeline step 5) and, when
the pipeline has it, the raw scan of the same frame at the same size, plus whether the
tone input inverts a negative. Detection uses the raw scan if given, else the image.

**1. Detection domain.** `L = log2(Y + 1)`, `Y` = the sample (grey) or the mean of the
three samples (color); `Ls` = 3 × 3 box mean of `L` (edges replicated).

**2. Which features.** "Dark" = darker than the surroundings in `Ls`. Dust, hairs and
fibres block light, so on a raw transmission scan they are always dark.

| Defects setting | Raw scan given | No raw scan, negative | No raw scan, positive |
|---|---|---|---|
| Auto (default) | dark | bright | dark |
| Bright | dark if negative, bright if positive | bright | bright |
| Dark | bright if negative, dark if positive | dark | dark |
| Both | both | both | both |

(Bright and Dark name the defect as it appears in the finished picture.)

**3. Grain level σ.** `hp = Ls − box5(Ls)`; per 32 × 32 tile (tiles from the top-left,
the last ones padded by replication) `1.4826 × median |hp|`; spread to the tile's pixels
and smoothed with a box of side tile + 1; floor `1e-4`.

**4. Contrast score.** For "dark": `th = closing(Ls, k) − Ls` (closing = square maximum,
then square minimum, side `k`); for "bright": `th = Ls − opening(Ls, k)`. `k` takes two
sizes, 7 and `7 × Defect size` (default 3 → 21), and the larger response counts; with
both polarities, the larger of the two. `z = th / σ`, and `z = 0` within 24 px of the
image border (film edges).

**5. Components.** Seeds `z ≥ T_hi`, grown 8-connected through `z ≥ T_lo`, with
`T_hi = 14 × 2^((10 − Detection) / 5)` (Detection 1–20, default 10 → 14) and
`T_lo = T_hi × 6 / 14`. Components are taken in raster order of their first seed.

**6. Features per component.** Area; peak `z`; length `4 × √λ₁` (λ₁ = the larger
eigenvalue of the covariance of its pixel coordinates); survive = the share of its pixels
left after eroding its mask with a 7 × 7 square. In a ring from 4 to 16 px around it
(square dilations of its mask; itself excluded): busy = the share of `z ≥ 7`, ring99 = the
99th percentile of `z`. Side = |median over its pixels of `Ls(p + 6n) − Ls(p − 6n)`|, `n`
the unit minor axis (rounded to whole pixels, clamped to the image). Tail = the median over
its pixels of the local 99.9th percentile of `z` (per 64 × 64 tile, then the maximum over
the 3 × 3 neighbouring tiles, spread and box-smoothed like σ). Crowd = the number of other
components whose centre lies within 120 px of its centre.

**7. Decision**, in this order: drop if area < 5; keep a compact outlier (length < 25,
area ≤ 300, peak ≥ 25 and peak ≥ 2 × ring99); drop if busy > 0.06; drop if crowd > 8;
drop a long one (length ≥ 25) if side > 0.2; keep a long one if survive ≤ 0.12, else
drop it; drop a compact one if peak < 1.3 × tail; otherwise keep if peak ≥ `T_hi`.

**8. Dust brush.** Kept pixels outside what the brush allows are cleared (§4b).

**9. Repair (Correct).** Kept components, in order; one whose bounding box is longer
than 24 px is cut into pieces of 20 px along the longer side of the box. Each piece is
grown by `Extension` px (default 2; square dilation) into its fill area, and its ring is
the next 3 px. Candidate sources are the same-shaped windows offset by `(dy, dx)` in
steps of 2 within `R = max(12, 1.5 × the larger box side)`, skipping offsets smaller
than half the box in both axes, windows outside the image, and windows whose fill area
or ring covers a kept defect. Cost = the mean over the ring of
`((Ysrc − mean Ysrc) − (Ytgt − mean Ytgt))²` on the current output's luminance; the lowest
cost wins (the first found on ties, `dy` then `dx` ascending). Each channel of the fill
area becomes the source plus the difference of the two rings' means in that channel,
rounded and clamped to 0–65535. Later pieces see earlier repairs.

**10. Mark.** Kept pixels are painted (grey 65535; color 65535, 0, 16384).

## 4e. Stability findings, 2026-11-22 [HW] — work shelved

The user found that moving Detection or Defect size makes the §4d filter behave
erratically. Measured on Test Image 1 (Kentmere 400, 1600 ppi, RAW, `scannercraft-cli
process --keep-raw --soft-dust`), the build of commit `65b7388`:

| Detection (size 3) | Defect pixels | Time |
|---|---|---|
| 1 | 987 | 0.16 s |
| 5 | 3 882 | 0.21 s |
| 8 | 6 393 | 0.36 s |
| 10 | 16 251 | 0.55 s |
| 12 | 38 694 | 0.91 s |
| 15 | 631 686 (19 % of the frame) | 104.8 s |
| 18 | 350 | 0.39 s |
| 20 | 369 | 0.38 s |

| Defect size (Detection 10) | 1 | 2 | 3 | 4 | 6 | 8 | 10 |
|---|---|---|---|---|---|---|---|
| Defect pixels | 5 856 | 12 170 | 16 251 | 10 646 | 18 354 | 13 685 | 8 736 |

At reduced resolution (the raw scan box-averaged, `dpi` set to match), Detection 10:

| Resolution | Defect pixels | Scaled to full resolution |
|---|---|---|
| 1/2 (800 ppi) | 3 161 | ≈ 12 600 |
| 1/4 (400 ppi) | 47 | ≈ 750 |

**Causes [I, from the measurements and the method]:**

1. **Detection moves the growth threshold** (`T_lo = T_hi × 6 / 14`). From about
   Detection 12, `T_lo` nears the grain level and grain regions join across the frame
   (percolation): 19 % of the frame and 105 s at 15. Beyond that, a few giant components
   remain, the rules reject them, and the count collapses (350 at 18).
2. **The decision is a chain of hard cut-offs on features that depend on the
   segmentation.** Crowding counts candidates; a higher Detection makes more candidates,
   so more components look crowded and are dropped. Counts are not monotonic.
3. **Defect size changes the top-hat window**, which changes every score, instead of
   only admitting larger defects.
4. **Preview resolution.** The overview preview runs at 1/4 of the scan resolution or
   less, where hairs are under a pixel wide and almost nothing is found. The preview
   suggests the tool does nothing, which invites pushing the sliders into the unstable
   range.

The prototype (§4c) had been tuned at one setting on full-resolution frames; the slider
range and the preview path were not tested.

**Redesign plan (not started; shelved by the user, 2026-11-22):**

- **Fixed segmentation:** candidate regions independent of every slider; growth never
  below a fixed multiple of the grain level well above it (e.g. 5σ); region area and
  length capped, so nothing can percolate and the time is bounded.
- **One continuous dust score per component** (combining contrast over grain,
  thinness, edge alignment, busyness and crowding as soft terms) instead of chained
  cut-offs; **Detection** = a single threshold on that score, so a higher setting can
  only add detections.
- **Defect size** = the largest defect kept (a filter on component size), not the
  detection window.
- **Resolution:** detect only on data of at least half the scan resolution; the overview
  says to zoom in, while the zoom preview and the final scan use real data.
- **Tests:** sweep both sliders over their range on real frames and require monotonic
  counts and bounded time.
- **Later, if rules stay brittle:** a learned per-component decision on these features,
  or a small segmentation network trained on synthetic dust over clean frames.

**State of the code:** commit `65b7388` contains the §4d filter and its wiring (raw-scan
detection, Auto polarity, `dpi` scaling). The patch-copy fill (step 9) worked well and is
worth keeping in any redesign.

**Reverted, 2026-11-26 (user's decision):** `imgproc::softdust` was temporarily
reverted to §3–4 (`d72d474`) while the redesign below (§4f) was built.

## 4f. Redesigned detector and fill (Rust `imgproc::softdust`), 2026-11-26 [I] / [HW]

Replaces §4d with fixed-segmentation candidate extraction, per-scale robust top-hat
normalization, and a single continuous dust score per component so that both `Detection`
and `Defect size` are strictly monotonic by construction and runtime is bounded `O(W·H)`.
All physical lengths are defined at **1600 ppi** and scale with `s = dpi / 1600` (odd
windows rounded up to the next odd integer ≥ 3; areas scaled by `s²`). Arithmetic is
32-bit floating point (`f64` for box-mean prefix sums); output pixels are rounded and
clamped to 16-bit unsigned (`0..=65535`).

1. **Detection domain & polarity.** Same as §4d steps 1–2 (`L = log2(Y + 1)` on the raw
   scan when available, else on the processed image; `Auto` is the default and looks for
   dark light-blocking defects on the raw scan). `Ls` is a separable 3×3 binomial filter
   (`[1, 2, 1]/4`, edges replicated) when `odd(3·s) == 3` (preserves 50 % more amplitude on
   1-px hairs than a flat 3×3 box mean while taming grain), or a DPI-scaled `odd(3·s)` box
   mean above that.
2. **Grain floor σ.** `hp = |Ls − box(Ls, odd(5·s))|`; `1.4826 × median(hp)` evaluated on
   overlapping half-stride tiles (`tile = max(8, round(32·s))`, stride `tile/2`) and
   bilinearly interpolated between tile centres, floored at `1e-4`.
3. **Per-scale robust top-hat `z` (independent of `Defect size`).** Fixed multi-scale
   top-hats at `k ∈ {7, 15, 25}` (scaled to `odd(k·s)`): `closing(Ls, k) − Ls` (dark),
   `Ls − opening(Ls, k)` (bright), or the maximum of both. Each scale `th_k` is
   standardized using overlapping half-stride tiles (`tile = max(16, round(48·s))`, stride
   `tile/2`), bilinearly interpolated for shift-invariance across arbitrary zoom crops:
   `z_k = max(0, (th_k − med_k) / max(p84_k − med_k, σ))`. Combined score
   `z = max(z_7, z_15, z_25)`. Automatic global segmentation excludes a narrow
   `min(round(12·s), W/4, H/4)` px film-edge border, while `z` retains its true edge
   values so `BrushMode::Focus` works all the way to the image border. This keeps the
   clean background scale- and DPI-invariant (`p50 ≈ 0.2`, `p95 ≈ 2.0` across both 1600
   and 2400 ppi) and automatically damps busy textures.
4. **Fixed candidate segmentation (independent of every slider).** 8-connected hysteresis
   BFS in raster order of first seed with fixed `SEED_Z = 4.2` and `GROW_Z = 2.4`.
   Components smaller than `max(3, round(4·s²))` px or exceeding `round(4000·s²)` px in
   area or `round(500·s)` px in bounding-box extent are discarded (oversized regions still
   mark visited pixels so percolation and quadratic blowup cannot occur). Candidate
   extraction is cached per source image (`analyze_cached`), so dragging `Detection`,
   `Defect size`, `Extension`, or `Mode` skips re-analysis.
5. **Continuous per-component dust score [I].** Using slider-independent features (coarse
   strength `peak_z25`, core strength `p75_z`, fine-to-coarse sharpness `th_7 / th_25` on
   the core — or `max(sharp7, 0.85·sharp15)` for thickness > 5 px — coarse isolation
   `min(1, peak_z25 / peak_z)`, 4..16 px ring isolation `peak_z / (ring99 + 1)`, ring
   busyness `z ≥ 3`, 90th-percentile grain-normalized gradient `ring_grad90`, cross-axis
   tone step `side_step` and `side_ratio`, crowding among fixed candidates with
   `peak_z ≥ 5.5` within `120·s` px, and a sharpness-gated thin-filament elongation bonus
   `s_filament = 1.2 · max(0, eff_sharp − 0.65) · ln(1 + max(0, elong − 2))` when
   `side_ratio < 0.35` and `coarse_ratio > 0.75`):

   ```text
   score = 0.65·ln(1 + peak_z25) + 0.55·ln(1 + p75_z)
         + 2.2·(eff_sharp − 0.65) + 1.6·(coarse_ratio − 0.75)
         + 0.35·min(ring_ratio, 4) − 4.5·busy3 − 0.25·max(0, ring_grad90 − 2.5)
         − 1.4·min(side_ratio, 2) − 1.5·side_step
         − 0.35·ln(1 + max(0, crowd − 2))
         + s_filament
   ```

   Component thickness is `area / max(4√λ₁, 1) / s` (in 1600-ppi pixels).
6. **Monotonic slider filtering & brush.** A candidate is kept iff
   `score ≥ 5.5 − (Detection − 1) · (5.2 / 19)` (`Detection` 1–20, default 10 → 3.04) and
   `thickness ≤ 3 · Defect size` (`Defect size` 1–10, default 3 → 9 px). The dust brush
   (§4b) then restricts kept pixels.
7. **Repair & Mark.** In Correct mode, kept defects (including any `Focus here` brush
   components) are repaired via the §4d step 9 grain-preserving patch-copy fill. In Mark
   mode, core defect pixels are painted bright red/magenta (`[65535, 0, 16384]` RGB;
   `65535` grey) and the `Extension` dilation halo (`round(extension·s)` px around the
   core) is painted warm amber (`[65535, 42000, 0]` RGB; `52000` grey) so the `Extension`
   slider gives live visual feedback. Mark is switched to Correct before a frame is scanned
   or saved (infrared dust removal spec §10).
8. **Preview resolution rule.** On downscaled previews (`scale < 0.85`), the GUI skips
   Software Dust and shows a panel notice ("Zoom in to 1:1 to preview Software Dust (runs
   on the final scan)."). 1:1 zoom previews and final scans run the full filter.
9. **GPU preview and the Windows software renderer [V].** Where no graphics driver is
   installed, Windows offers "Microsoft Basic Render Driver" (DirectX 12, device type CPU).
   Its `d3d10warp.dll` 10.0.26100.10248 ends the process with an access violation while it
   runs the tile-statistics shader, and also in the later min/max and top-hat step. The app
   therefore processes images on the CPU whenever the device is DirectX 12 with type CPU.
   Linux software rendering (Mesa) runs all shaders.

**Measured sweeps (release build, `cargo test --release -p app soft_dust_sweep -- --ignored --nocapture`) [HW]:**

| Frame | Analyze | Patch fill (10 / 3) | Total | Max comp | Detection 1 → 20 (Size 3) | Size 1 → 10 (Det 10) | Crop-vs-full IoU |
|---|---|---|---|---|---|---|---|
| Test Image 1 (1600 ppi) | 0.24 s | 0.11 s | 0.35 s | 1 260 px | 937 → 16 858 px (monotonic) | 1 771 → 6 130 px (monotonic) | 73.5 % |
| Test Image 2 (1600 ppi) | 0.16 s | 0.14 s | 0.30 s | 638 px | 1 699 → 40 509 px (monotonic) | 1 618 → 6 991 px (monotonic) | 85.0 % (tile wall) |
| K400 Test 1 (2400 ppi) | 0.33 s | 0.16 s | 0.49 s | 1 884 px | 269 → 67 230 px (monotonic) | 2 516 → 8 353 px (monotonic) | — |

## 5. Open questions

- **Q5. (implemented 2026-11-26, §4f; awaiting user hand-test & hand-labeled evaluation)**
  Verify §4f on real zoom previews and scans, and test whether any film stocks or dense
  textures need a learned per-component classifier on top of the §4f features.
  *Shelved by the user (2026-11-22; code back on the earlier detector 2026-11-26). Resume
  only on request.*
- **Q4.** The reference software's default Detection and Defect size, and whether the defect size
  is meant to scale with the scan resolution. Ours (16 / 2) over-detect on B&W grain at
  1600 ppi (§4a). **Ours decided:** the app's defaults are now Detection 10, Defect size 3
  and Extension 2, and the sizes scale with the scan resolution (`softdust::Scale`). *The
  original's defaults: open for full coverage.*
- **Q1.** Mostly resolved (§3.2). Still open: which settings feed r, w and the polarity;
  which downstream stage repairs the flagged pixels (the software dust removal filter only marks them, §4);
  and whether the non-RGB16 templates differ. **Ours decided:** the filter repairs its own
  defects by patch-copy fill (§4d step 9); our settings map to the thresholds in §4.
  *The reference software's wiring and other templates: open for full coverage.*
- **Q2.** The exact mapping from settings to the render fields. *Not needed by ScannerCraft
  (ours maps its own settings, §4); open for full coverage.*
- **Q3.** "Adaptive defect detection" and "show etchings" behaviour. **Ours decided:**
  neither is offered; ours has a Mark mode that highlights the defects for tuning. *Open for
  full coverage.*
