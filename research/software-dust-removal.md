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

- **Renderer class:** the module. Each stage is a row-band-parallel map over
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

So the defaults suit neither B&W grain at 1600 ppi nor specks of this size [I: The reference software's
own defaults are not recorded in this spec]. Open question Q4 covers the defaults.

## 4b. Dust brush (our application) [design, user 2026-11-22; I]

Our addition, replacing the earlier ignore brush, which only excluded areas and was
ineffective on its own. The user paints a mask on the frame (shared rules: ui spec §5f,
`imgproc::brush`):

- **Mode Clean here** (the default for this tool): after Stage D, every detection outside
  the painted area is cleared (mask code 0), so only the painted areas are marked or
  repaired.
- **Mode Ignore here:** every detection inside the painted area is cleared instead.
- **Nothing painted on the frame:** no restriction; the filter runs on the whole frame
  exactly as before. "Nothing painted" is judged on the whole frame, not on the part being
  processed, so a zoomed preview of an unpainted corner of a Clean mask changes nothing.
- **Rasterisation:** stamps in painting order; a stamp covers pixel `(x, y)` when
  `(x + ½, y + ½)` lies within `radius × min(width, height)` (at least ½ px) of its centre
  `(u × width, v × height)`, and the pixel containing that centre is always covered, so a
  one-pixel brush paints exactly one pixel; a paint stamp sets the pixel painted, an
  erase stamp clears it.
  Overlaps do not accumulate.

## 5. Open questions

- **Q4.** The original's default Detection and Defect size, and whether the defect size
  is meant to scale with the scan resolution. Ours (16 / 2) over-detect on B&W grain at
  1600 ppi (§4a).
- **Q1.** Mostly resolved (§3.2). Still open: which settings feed r, w and the polarity;
  which downstream stage repairs the flagged pixels (the software dust removal filter only marks them, §4);
  and whether the non-RGB16 templates differ.
- **Q2.** The exact mapping from settings to the render fields.
- **Q3.** "Adaptive defect detection" and "show etchings" behaviour.
