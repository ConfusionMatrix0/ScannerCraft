# Spec: infrared dust and scratch removal (infrared-dust-removal-equivalent)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred: an interpretation, or not fully confirmed.
- **[HW]** checked against real GT-X980 RGB+IR scans with our implementation (§10).

## 0. Scope and conventions

**Input:**
- An RGB film scan and a separately captured infrared (IR) plane of the same frame, both
  16-bit unsigned per channel.
- 8-bit input is widened to 16-bit before processing.
- Inputs at other bit depths `bits` scale the constants as shown below.

**Output:** the cleaned RGB image. Optionally, a per-pixel defect classification map for display.

**Arithmetic:**
- Detection runs on integer 16-bit IR values.
- Gains, variances and Gaussian weights are double precision.
- Rounding is stated wherever it matters.

**Coordinates:** x is the column and y is the row. The IR plane is addressed in RGB
coordinates after applying the registration offset (dx, dy) from §1.

**Processing stages, in order:**

| # | Stage | Section | Status |
|---|---|---|---|
| 1 | Register IR to RGB (one integer offset per frame) | §1 | [V] |
| 2 | Check preconditions | §2 | [V] |
| 3 | Derive parameters from user settings | §3 | [V] |
| 4 | Detection pass (every pixel, rows independent) | §4 | [V] |
| 5 | Correction and classification pass (every pixel, rows independent) | §5 | [V] |
| 6 | Grow the inpaint regions | §5.3 | [V] |
| 7 | Build the inpainting mask (extension dilation, manual edits) | §5.5 | [V] |
| 8 | Inpaint the remaining defects (if the correction method asks for it) | §6 | [V] |
| 9 | Restore pixels outside the user's region mask | §6.4 | [V] |

Stage 5 needs stage 4 to have finished for the whole image. Within a stage, rows can be
processed in parallel.

**Stage caching [V]:** The reference software records which stages have finished. When a later setting
changes (e.g. extension or correction method), only the affected stages run again. A Rust
implementation should do the same so that slider changes give an interactive preview:
- detection and correction depend on s, z, the film mode and the inputs;
- the mask depends on the stage 4–6 result and the extension setting;
- inpainting depends on the mask.

## 1. Registration: aligning the IR plane to RGB

**Why:** the IR plane comes from a separate lamp pass, so it is offset from RGB by a few pixels.
A single global integer offset (dx, dy) is estimated for each frame.

1. **Manual override [V].** If the user has set a manual column or row offset, use it.
   Otherwise:
   - clamp the computed offset to ±`maxOffset` (a user setting),
   - negate it.

   A sentinel value means "not computed yet". The filter must not run until an offset exists.
2. **Negative film [V].** Before matching, map the RGB image back to raw transmission by
   applying the inverse of the negative-inversion tone curve. If no such curve is available,
   use the RGB image as it is.
3. **Greyscale [V].** Grey = `(R+G+B)/3`; a single-channel image is used directly. The IR
   plane is single-channel. Both become 16-bit single-channel buffers.
4. **Block size [V].** Blocks are 150 px square, or 120 px (150 × 0.8) at ≤ 600 dpi.
   - The search range ±N px comes from the alignment configuration.
   - [I] The default N has not been recovered. A few pixels is the expected order of magnitude.
5. **Block texture score [V].** For each candidate block:
   - Sample a 10 px grid. At each sample, take `|∂x| + |∂y|` (each half-weighted) for both
     images.
   - The score is the sum of the two images' mean gradients.
   - If one image's variance over the samples is ≤ 1e-12, the score is 0.
6. **Block selection [V].**
   - Accept blocks with a score > 10.0. If too few pass, relax the threshold to > 5.0, then to > 0.
   - Sort by score and keep the top `min(5, max(n/2, min(5, n)))`, which is at most 5.
   - An alternative high-effort mode keeps up to 40 blocks. [I] What selects that mode is
     unknown.
   - If fewer than 5 blocks qualify, emit a warning.
7. **Per-block match [V].** For each candidate (dx, dy) in [−N, N]², sum over the block:
   - `Sxx = Σ ir²`, `Syy = Σ c²`, `Sxy = Σ ir·c`. Here c is the grey value at (x, y) and ir
     is the IR value at (x+dx, y+dy).
   - Score = `Sxy² / (Sxx·Syy)`. This is **uncentred** NCC, squared; the means are not
     subtracted.
   - Skip the candidate if Sxx or Syy is ≤ 1e-12.
   - Each block keeps its best-scoring (dx, dy).
8. **Consensus [V].**
   - Cluster the per-block dx and dy values and drop outlier blocks.
   - The result is the rounded mean of the agreeing blocks.
   - If no blocks agree, fall back to a median-style pick.
   - [I] The exact clustering tolerance is not documented here.
9. **Validity [V].** If the result lies exactly on the edge of the search window, reject it
   and report "no match".

A sub-pixel method (e.g. phase correlation on the same blocks) is an acceptable substitute
if bit-exact parity is not required.

## 2. Preconditions

Run the filter only if all of the following hold [V]:
- An IR offset is available (§1).
- The IR statistics `irMin` and `irMax` (the darkest and brightest IR values of the frame)
  are known and ≥ 0.
- **Kodachrome:** IR-versus-RGB regression coefficients are available. Kodachrome dyes absorb
  IR, so the image content leaks into the IR plane.
  - [I] How the coefficients are estimated and applied is not established (open question Q2).
    Our own method fits them per frame (§2a).
- **Negative film:** the negative-inversion curve is available.
- The strength setting is > 0. A strength of 0 makes the filter a no-op.

Silver-based black-and-white film is opaque to IR. The software detects it and disables or
changes IR detection (the B&W mode in §3). [I] The detection heuristic is not established.

**User settings that influence the result:**
- detection strength `s` (1–20),
- defect size `z` (1–10),
- extension `e` (integer ≥ 0): disc dilation radius for the inpainting mask (§5.5) [V],
- correction method [V]:

  | Value | Inpainting step |
  |---|---|
  | 2 | onion-peel inpainting (§6), the reference for this spec |
  | 3 | ML/GPU inpainting; out of scope |
  | any other | none; only the gain correction of §5 is applied |

  [I] How these values map to UI labels is unknown.
- an optional user region mask, with an invert option, that limits where the filter's result
  is kept (§6.4) [V].

## 2a. Kodachrome: removing the picture from the infrared (our method)

[I: our design; the reference software uses IR-versus-RGB regression coefficients
whose estimation is open (Q2).] Kodachrome's dyes absorb some infrared, the cyan dye most.
The picture therefore shows in the infrared plane, and every dark edge in it reads as a
defect. In Kodachrome mode, after registration (§1) and before detection (§4), the picture
is divided out of the registered infrared:

1. **Inputs.** Linear raw RGB (65535 = clear film). It is the scan before any color stage
   when the pipeline has one (our slide film color, color adjust spec §3b); otherwise it is
   the image mapped back through the to-linear tables. Registration uses the same RGB and the
   infrared as scanned, because the picture it matches on is gone afterwards.
2. **Densities.** D_c = −log10(max(v_c, 16)/65535) per color channel, clamped at 3.0
   (below that the color channels are mostly dark noise). D_ir = −log10(max(ir, 16)/ir_ref),
   where ir_ref is the 99.5th percentile of the registered infrared (16-bit histogram:
   the smallest value whose cumulative count reaches ⌈0.995·n⌉).
3. **Fit.** Samples: every 2nd pixel in x and y, leaving out a border of 5 % of each side.
   Least squares for D_ir ≈ a·D_R + b·D_G + c·D_B + k (normal equations, 4 × 4, Gaussian
   elimination with partial pivoting; f64). Then 5 rounds: residuals r, σ = 1.4826 ·
   median |r| over the kept samples, keep the samples with |r| < 3σ, and refit. Dust and
   scratches fall out as outliers. Fewer than 100 samples or a singular system: no
   correction, and the infrared is used as scanned.
4. **Correct.** ir' = ir · 10^(a·D_R + b·D_G + c·D_B) (the constant k is not applied), then
   scaled by ir_ref / P99.5(ir'), so the clear level is unchanged. Rounded, clamped to
   0..65535. P99.5(ir') comes from a 16-bit histogram of ir' scaled so its maximum is
   65535.
5. **Local tolerance scaling [I / HW 2026-11-28].** Because step 4 multiplies each pixel's
   infrared value by the effective gain `g_eff = k · 10^(a·D_R + b·D_G + c·D_B)`, dark
   Kodachrome shadows have their IR sensor noise amplified by up to ~1.8×. Each pixel
   records `gain_q8 = round(max(g_eff, 1.0) · 256)` (clamped to `256..=65535`), and
   detection (§4) uses `tol_local = (tol · gain_q8 + 128) >> 8` in place of `tol`. Bright
   areas (`g_eff ≤ 1.0`) keep the exact base tolerance; deep shadows raise it
   proportionally to their amplified IR noise.
6. Detection (§4 onwards) runs on ir' with the Kodachrome thresholds of §3–§4 and
   `tol_local`.

**Choices that were tested** [HW, 2026-11-22 & 2026-11-28; Kodachrome 64 test slide, 2400 ppi, strength
10, size 5]:

| Variant | Marked pixels: total | buildings and cars | dark shadow band |
|---|---|---|---|
| Infrared as scanned, Kodachrome thresholds | 360 427 | most outlines | — |
| Fit as above, no density clamp | 25 107 | 2 213 | 2 716 |
| Fit, clamp 3.0, uniform tolerance | 24 451 | 2 254 | 1 650 |
| Fit, clamp 3.0 + local tolerance (`tol · max(g_eff, 1)`) (chosen) | 9 362 candidates | — | −82 % in `g_eff ≥ 1.4` shadows (5 769 → 1 043) |
| Fit, clamp 2.5 | 22 693 | 2 723 | 1 511 |
| Fit, RGB blurred first (r = 2) | 90 969 | many outlines return | 6 148 |
| Corrected infrared, slide thresholds | 404 580 | noisy | dense band |

- Fitted on that slide: a = 0.1335, b = −0.0320, c = 0.0039, k = −0.0498 (`k_scale = 0.8445`,
  `max g_eff = 1.78`). The residual σ dropped from 0.040 (raw infrared) to 0.0044 density. As
  expected, the red (cyan dye) term dominates.
- The infrared is as sharp as the color, so blurring the color before the fit brings
  edge marks back.
- Local tolerance scaling (`tol_local`) cuts deep-shadow (`g_eff ≥ 1.4`) false noise marks by
  82 % at strength 10 (5 769 → 1 043) and 86 % at strength 12 (15 057 → 2 110), while leaving
  opaque dust specks and clear-area detection intact. Implemented identically on CPU
  (`imgproc::dust::detect`) and GPU (`crates/gpu/src/irdust.rs`, `irdust.wgsl`).

## 3. Parameters

**Inputs:**
- `s` = detection slider, clamped to 1..20.
- `z` = defect-size slider, clamped to 1..10.
- `dpi` = scan resolution.
- `bits` = channel bit depth.
- `mode`: color slide, negative [I], Kodachrome, or B&W.

**Derived parameters [V]:**

| Name | Formula | Role |
|---|---|---|
| `minIR` | `80 << (bits−8)` (20480 at 16-bit) | IR at or below this value means the pixel is opaque |
| `T` | `round(38.25 − 1.75·(s−1))` (38 at s=1, 5 at s=20) | detection tolerance on an 8-bit scale |
| `L` | `floor(38.25 − 1.75·(s−1) + 2)` | cap on the "strong defect" level |
| `r` | `base(dpi) · sizeFactor[z]`, × 0.875 for Kodachrome at ≤ 4000 dpi | defect radius in px; also the Gaussian σ |
| `W` | `round(2r)` | window half-size; the window is (2W+1)² |
| `flatVar` | `v² · 2^(bits−8)` for most modes, `(2v)² · 2^(bits−8)` for negative | RGB variance below which an area is "flat" |
| `minSigmaG` | 3.0 for negative, otherwise 6.0 | minimum neighbour green σ required for gain correction |
| `maxGain` | piecewise linear in s (below) | largest gain correction allowed |
| `inpaintR` | 3 | inpainting radius |

**`base(dpi)`:**

| dpi | base |
|---|---|
| ≤ 500 | 1.0 |
| ≤ 1000 | 2.0 |
| ≤ 2000 | 3.4 |
| ≤ 4000 | 5.0 |
| ≤ 10000 | 10.0 |
| above 10000 | 15.0 |

**`sizeFactor[z]`**, for z = 1..10: `0.5, 0.7, 0.85, 0.925, 1.0, 1.075, 1.15, 1.3, 1.5, 1.75`.

**`v`** = `((B − 2.01)/17)·(min(s,18) − 1) + 2.01`:
- B = 10.
- Except outside Kodachrome mode, B = 12.5 at s = 19 and 17.5 at s = 20.

**`maxGain`:**
- Normal: 1.75 at s=1, 1.25 at s=12, 1.05 at s=20, linear between those points.
- Kodachrome: 1.75 at s=1, 1.5 at s=16, 1.4 at s=20, linear between those points.

Example: at 2400 dpi with defect size 5, r = 5.0 px, W = 10, and the window is 21×21.

A per-scanner constant in the range 0.07–0.25 (default 0.12) is also configured. [I] Its role is
unknown; it is not used in §4–§5.

### 3.1 Tone curves

There are two per-channel 65 536-entry lookup tables:
- **to-linear** maps output-encoded 16-bit values to linear light,
- **to-output** is its inverse.

They come from the active color pipeline, or from a plain gamma curve when that is not
available [V]. All gain maths in §5 is done in linear space. The green channel's to-linear
table also produces the `G_lin` values used in §4.

### 3.2 Weight tables [V]

- **Spatial:** `w_s[i] = exp(−i² / (2r²))` for i = 0..W.
- **Level:** `w_l[l]` for l = 0..255:
  - 1 when l < T,
  - `exp(−(l−T)² / 2)` when T ≤ l ≤ L,
  - 0 when l > L.

## 4. Detection pass

**Per-pixel inputs:**
- `ir` = the registered 16-bit IR value.
- `tol = T · 256 / d`, where d = 1.0 in Kodachrome mode and 2.5 otherwise.
  - Example: at s=10, tol ≈ 2355, about 3.6 % of full scale.
  - [I] An engine option can also force d = 1.0; its trigger is unknown.

**For each pixel [V]:**
1. **Opaque check.** If `ir ≤ minIR`, classify the pixel as **opaque**; it will be inpainted.
   - [I] Some scanner families first scale `minIR` by `(1 − (ir−irMin)/(irMax−irMin)) / k`,
     where k = 1.0, or 1.5 for one family in Kodachrome mode. Whether this applies to the
     GT-X980 is open question Q3.
2. **Sample the neighbourhood.**
   - Visit the (2W+1)² window with a step of 2 px in x and y.
   - At each sample, take `n` = the mean IR of the 2×2 block there.
   - The sample **differs** when `|n − ir| ≥ tol`.
   - A differing sample with `n > ir` is **brighter**. Over the brighter samples, accumulate:
     - the mean IR → `refIR`,
     - the mean linear green → `refG`,
     - the standard deviation of linear green → `σG`.
3. **Classify.**
   - The pixel is a **candidate** when `#brighter ≥ 1` and `#brighter + #differing > samples/4`.
     Informally, the pixel is darker in IR than a substantial part of its surroundings.
     Store refIR, refG and σG (16-bit) and `level = min((|refIR − ir|) >> 8, L+1)` (8-bit).
   - Otherwise, store refIR = ir, refG = the pixel's own G_lin, σG = 0 and level = 0.

**Per-pixel output:** class (untouched / opaque), refIR, refG, σG and level.

## 5. Correction and classification pass

**Pixel classes:**
- untouched,
- opaque (from §4),
- handled (decided, with no inpainting),
- inpaint.

**For each pixel that is not yet opaque [V]:**
1. **Strong-level flat test.** If `level > L`:
   - Compute the weighted variance of linear R, G and B over the (2W+1)² window. Each neighbour
     at offset (ddx, ddy) has weight `w_s[|ddy|] · w_s[|ddx|] · w_l[level of neighbour]`, so
     other strong-defect pixels contribute nothing.
   - If all three variances are < `flatVar`, mark the pixel **handled** with overlay category
     *flat*.
2. **Gain correction.** If `refIR > ir`:
   - **If `σG ≥ minSigmaG`** (textured neighbourhood):
     1. `g_ir = refIR / ir` (the IR attenuation).
     2. `g_vis = refG / G_lin` (the visible attenuation).
     3. Let ρ = `(g_vis − 1)/(g_ir − 1)`. Use g = `g_vis` when 0.3 < ρ < 2, otherwise g = `g_ir`.
     4. If g > `maxGain`, mark the pixel **inpaint**.
     5. Otherwise, multiply each linear channel by g and map back through to-output.
        - Mark the pixel **handled**.
        - Its overlay category is *corrected* if any channel changed by ≥ 5 %, else *none*.
   - **If `σG < minSigmaG`** (smooth neighbourhood): mark the pixel **inpaint**. Interpolation
     is safe there.

### 5.3 Region growing [V]

Scan each row left to right, then right to left. A **handled** pixel next to an **inpaint**
pixel becomes **inpaint** if its IR is ≤ that neighbour's IR. This extends inpaint regions
down the IR slope to the true edge of the defect.

### 5.4 Label map

Stages 4–5 also write a per-pixel 8-bit **label map**. It serves both as the UI overlay and as
the input to mask building [V]:

| Label | Meaning | Role in §6 |
|---|---|---|
| 0 | none (untouched, or corrected by less than 5 %) | clean source pixel |
| 4 | inpaint (opaque or inpaint class) | **defect** |
| 5 | flat | source pixel; not counted as clean |
| 0x18 | corrected (by ≥ 5 %) | source pixel; not counted as clean |

The inpainting stage also accepts these labels [V]:
- defect labels 2 and 0x14–0x17,
- clean label 8.

[I] These most likely come from manual retouch edits (§5.5); their exact meanings are unknown.

### 5.5 Inpainting mask [V]

1. **Extension.**
   - If `e ≤ 0`, the mask is a copy of the label map.
   - Otherwise, apply a **binary dilation of label 4** using a disc structuring element. The
     element is (2e+1)² with offsets (dx, dy) where `dx² + dy² ≤ e²`. Every pixel within the
     disc of any label-4 pixel becomes label 4.
   - [I] Assumed: other pixels keep their label.
2. **Manual edits.** If the user has made manual mask edits (add or remove defects), apply
   them on top of the extended mask.
   - [I] The edit format is not established (open question Q8).
   - When there are no edits, the mask is just the result of step 1.

The mask feeds §6 directly. There is no separate 0/255 conversion; §6 interprets the labels.

## 6. Inpainting (onion-peel)

### 6.1 Inputs

- the 16-bit RGB image (after the §5 gain correction),
- the label mask from §5.5,
- R = `inpaintR` = 3,
- a processing rectangle: the region of interest expanded by R, clipped to the image.

### 6.2 Kernel [V]

- (2R+1)² weights, with weight `(R+1−d)²` at Chebyshev distance d from the centre.
- The **centre weight is 0**.
- For R = 3, the rows are:

  ```
  1 1 1 1 1 1 1
  1 4 4 4 4 4 1
  1 4 9 9 9 4 1
  1 4 9 0 9 4 1
  1 4 9 9 9 4 1
  1 4 4 4 4 4 1
  1 1 1 1 1 1 1
  ```

- R = 1 and R = 2 use the same rule (all 1; and 1/4).

### 6.3 Algorithm [V]

The algorithm keeps a **work map** with one byte per pixel:
- 255 = valid source,
- 152–200 = a pending defect, where lower values are filled first.

**Round setup (statistics pass).** For each pixel in the processing rectangle:
- **Not a defect label:** set work = 255 and count it as *good*.
- **Defect label (4, 2, 0x14–0x17):** count `c` = the number of pixels in its (2R+1)² window
  whose label is **clean** (0 or 8). The centre is included in the window, but it is a defect,
  so it never counts.
  - **First round:**
    - work = `200 − c`, which ranges from 152 to 200.
    - Count the pixel as *boundary* if c > 0, otherwise as *interior*.
  - **Later rounds:**
    - If c > 0: work = 199 and count it as *boundary*.
    - Otherwise: work = 200 and count it as *interior*.

**Peel passes.**
- In the first round, run (2R+1)² − 1 = 48 passes with target values v = 152, 153, …, 199.
  Pixels with the most clean neighbours are filled first.
- In later rounds, run one pass with v = 199.

In a pass, for each pixel whose work value equals v:
- `S_c = Σ w·I_c(n)` and `Wt = Σ w`, over the window neighbours n with work = 255. The sums are
  integers.
- If Wt > 0:
  - `I_c = trunc(S_c / Wt)` for each of R, G and B (integer division),
  - work = 255,
  - label = 0 (now clean).
- If Wt = 0, leave the pixel for later.

**Updates are in place [V].**
- A pixel filled earlier in the same pass, including one earlier in the same row, is
  immediately a valid source for later pixels.
- The reference software runs rows in parallel, so its exact output is not deterministic across runs.
- A Rust implementation should process rows in a fixed top-to-bottom, left-to-right order. It
  then matches within the reference software's own run-to-run variation.

**Termination.** After each round, recompute the statistics. Stop when any of these holds:
- the interior count from the round setup was 0, so that round filled all reachable pixels;
- the good count is 0;
- from the second round on, the boundary and interior counts are unchanged from the previous
  statistics (no progress).

**Notes:**
- Flat (5) and corrected (0x18) pixels serve as sources (work = 255), but they don't count as
  "clean" when ordering the fill.
- Pixels that are never reached keep their original values.

The ML/GPU inpainting option (correction method 3) is out of scope; the onion-peel method above
is the reference.

### 6.4 User region mask [V]

If a user region mask is active, then after inpainting, every pixel outside the mask is
restored to its original input value. "Outside" swaps meaning when the mask is inverted. The
result is that the filter's changes are kept only inside the region.

### 6.5 Dust brush (our application) [design, user 2026-11-22; I]

Our addition. Besides the region mask (§6.4), the tool has a painted dust brush (ui spec
§5f; rasterisation as in software dust spec §4b), by default in mode **Ignore here**:
painted areas keep their original pixels, which protects detail the infrared pass
misreads as dust. In mode **Clean here** only the painted areas keep the filter's changes.
The brush works like the region mask, after inpainting: a pixel keeps the filter's result
only if both the region mask and the brush allow it. Nothing painted on the frame means
no restriction.

## 7. Reference pseudocode (neutral)

```
ir   = register(IR, dx, dy)
lin  = to_linear(RGB)
for each pixel p:
    if ir[p] <= minIR:            cls[p] = OPAQUE; continue
    S = samples of 2x2-mean IR on a step-2 grid in the (2W+1)^2 window
    D = {n in S : |n - ir[p]| >= tol};  B = {n in D : n > ir[p]}
    if |B| >= 1 and |B| + |D| > |S|/4:
        refIR, refG, sigG = mean IR, mean G_lin, std G_lin over B
        level = min(|refIR - ir[p]| >> 8, L+1)
for each pixel p not OPAQUE:
    if level > L and weighted_var(lin RGB) < flatVar on all channels: cls = HANDLED
    if refIR > ir[p]:
        if sigG >= minSigmaG:
            g = choose(refIR/ir, refG/G_lin)
            if g > maxGain: cls = INPAINT
            else:           RGB[p] = to_output(lin[p] * g); cls = HANDLED
        else: cls = INPAINT
grow INPAINT along rows (both directions) where IR <= neighbour IR
label = overlay labels (4 = OPAQUE|INPAINT, 5 flat, 0x18 corrected, 0 none)
mask  = dilate_value(label, 4, disc(e)) if e > 0 else label;  apply manual edits
if method == 2: onion_peel(RGB, mask, R = 3)       # §6.3
if user_region: RGB[outside region] = RGB_original[outside region]
```

## 8. Open questions

- ~~**Q1.** How the inpainting mask is built.~~ Resolved (§5.4–5.5): label map, then disc
  dilation of label 4.
- **Q2.** *Resolved for our implementation (§2a, 2026-11-28):* we fit our own per-frame
  regression and scale §4 detection tolerance locally by `max(g_eff, 1.0)` (cutting
  deep-shadow noise scatter by 82–86 % on the Kodachrome 64 test slide, on both CPU and
  GPU). The reference software's exact regression estimation remains unestablished.
- **Q3.** Whether the scanner-family-dependent `minIR` scaling applies to the GT-X980.
  **Ours decided:** no scaling; the opaque test uses `minIR` as given (§3), which works on
  the GT-X980 test frames. *The reference software's family rule: open for full coverage.*
- **Q4.** The default search range N, and the consensus clustering tolerance (§1).
  **Ours decided:** N = ±4 px, and the consensus is the most common block offset, then the
  rounded mean of all blocks within ±1 px of it; an offset on the search edge falls back to
  defect matching (`dust::register`). *The reference software's values: open for full coverage.*
- **Q5.** The role of the per-scanner constant (0.07–0.25). The correction-method setting is
  now resolved (§2); its UI labels are not. **Ours decided:** the constant is not used, and
  our panel names the methods in its own words. *Its role in the reference software: open for full
  coverage.*
- **Q6.** How B&W (silver) film is detected. **Ours decided:** no detection. The user picks
  the tool: Software Dust is offered for B&W silver film, and IR Dust on a silver negative is
  the user's choice. *The reference software's heuristic: open for full coverage.*
- ~~**Q7.** Whether inpainting is in-place or double-buffered.~~ Resolved: in place (§6.3).
- **Q8.** The format of manual mask edits, and the meaning of labels 2, 8 and 0x14–0x17.
  **Ours decided:** manual edits are our dust brush (§6.5), applied after inpainting rather
  than as label edits; ours produces no labels 2, 8 or 0x14–0x17. *Their meaning in the
  original: open for full coverage.*
- **Q9.** Whether the dilation in §5.5 overwrites non-zero labels (5, 0x18) inside the disc.
  **Ours decided:** it does; every pixel inside the disc becomes label 4
  (`dust::detect::extend_mask`). *The reference software's behaviour: open for full coverage.*
- **Q10.** Why high-contrast edges are marked on a color negative (§10, 2026-11-21):
  sub-pixel IR registration, which §1 does not cover, or dye crosstalk in the IR channel.
  Test: compare the registration offset at 1200 and 2400 ppi, and whether the marked
  band sits on one side of every edge (registration) or on both (crosstalk). *Needs
  hardware: a 1200 and a 2400 ppi color + infrared scan of the same negative frame.*

## 9. Hardware dependency (GT-X980)

Running this on the GT-X980 needs an IR plane, which comes from a scan with source = IR (see
`epson-scan-protocol.md`, §5 and §6).
- Today, SANE `epson2` does not deliver the IR plane to applications. Its IR frame type is
  compiled out.
- A native Rust driver has to implement the IR pass itself.

## 10. Implementation status and choices (Rust `imgproc::dust`)

**Status [HW].** Implemented in `crates/imgproc/src/dust/` and run on a real color negative:
- input: 2400 ppi, 16-bit, with the infrared pass from our own driver;
- registration found a (0, +1) px offset;
- dust specks, a large particle and hair-like fibres were removed, and image detail was
  untouched;
- strength 10, size 5, extension 1: 0.07 % of pixels filled, 1.2 % gain-corrected;
- run time: 0.11 s for 3.6 Mpx on 32 threads.

**Desktop app, 2026-11-21 [HW].** Portra 400 frame in the 35 mm holder, HQ preview with
infrared at 1200 ppi, default settings (Mark, Automatic, Detection 12):
- small specks in the sky were marked, consistent with real dust, and Correct removed
  them cleanly at preview scale;
- **false marks along high-contrast edges:** the bright side of dark-to-sky edges
  (canopy frame, building outlines, bridge) was outlined. This looks like the IR plane
  being out of register by about a pixel at 1200 ppi, or the cyan dye's IR crosstalk at
  edges [I: cause not yet measured]. At preview scale Correct showed no visible damage
  along those edges; at 2400 ppi it is unchecked. See open question Q10.
- **Registration failure on slide film:** a 2400 ppi scan of a pushed E100 frame with
  IR Dust and Exposure Merge stopped at 90 % with "could not align the infrared plane".
  E-6 dyes are nearly transparent to infrared, so the IR plane holds little but dust and
  §1 finds no offset (step 9).

**Dust-speck registration fallback for E-6 slides (our addition) [I / HW 2026-11-27].**
On a 2400 ppi GT-X980 scan of pushed Ektachrome E100 (`testdata/hw-2026-11-27/e100_frame4_2400.tif`),
§1's raw-intensity block NCC hit the search edge `(-4, 1)` because E-6 dyes are nearly
transparent to infrared. However, measuring individual dust specks and full-frame high-pass
dip correlation showed the true physical IR offset at 2400 ppi was **(+3, +1) px** (matching
the ~2× scale of the (+1, 0) px offset measured on 1200 ppi 645 film); the `(0, 0)` fallback
missed several small specks completely. When §1 block NCC returns `None`, `register_by_defects`
now correlates local dark IR dips (`dip > 8 %`, interior margin) against visible greyscale
dips over `-N..=N`, accepting an interior peak `≥ 1.15 × median`. On the E100 2400 ppi scan
it recovers **(+3, +1)** cleanly; only if both NCC and dust-speck correlation fail (e.g. a
spotless slide) does the pipeline fall back to `(0, 0)`.

**Marks are not saved (our choice) [V].** Mark paints the detected defects red to help with
tuning. Just before a frame is scanned or saved, the app switches Mark to Correct, for IR Dust
and Software Dust alike, in the saved frame and in the panel. Correct and Lighten only are left
as they are. The user can turn this off in Options, and the marks are then saved. (Until
2026-12-29 only Software Dust was switched, and infrared marks ended up in saved files.) RAW files
are saved unprocessed and never contain marks.

**No-offset fallback (our choice) [I].** The reference software does not run the filter until an
offset exists (§1 step 1). Ours does not fail the scan either. When both §1 and the dust-speck
fallback find no offset, the pipeline runs dust removal with offset (0, 0), records the
fallback in its report, and the app adds a note to the scan's finished message naming the
frames. A manual offset, when set, is still used as it is.

**Choices where this spec is silent [I].** Each one may change bit-exact output; revisit
them if the reference software parity is ever measured.

| Topic | Choice |
|---|---|
| Working space | Two ways to run it. **As in the reference software** (`pipeline::chain`): after negative inversion or gamma, with to-output = that stage's table and to-linear = its inverse (nearest input level for each output level). Registration then matches on the image mapped back through to-linear (§1 step 2). **Standalone** (`scannercraft-cli clean`): on the raw scan before inversion, with identity curves. On a real 1200 ppi negative frame both found the same defects within 3 % (132 809 vs 128 902 pixels), and registration differed by one pixel ((1, 0) vs (0, 0)) |
| 2×2 IR mean (§4) | Top-left anchored, clamped at the right/bottom edge, rounded to nearest |
| `refG` sampling (§4) | 2×2 mean of linear green at each sample, like the IR |
| Window samples off the image (§4) | Skipped. `samples` counts only in-image samples; `samples/4` uses integer division |
| `ref*`, `σG` storage | Rounded to nearest 16-bit |
| Gain application (§5) | `round(lin × g)`, clamped to 65 535. "Changed by ≥ 5 %" is measured in output values. If `G_lin` = 0, `g = g_ir` |
| Region growing (§5.3) | Opaque pixels count as inpaint neighbours. Rows grow left→right, then right→left, in place |
| Mask dilation (§5.5, Q9) | Overwrites any label inside the disc |
| Registration search N (Q4) | 4 px. Blocks are tiled without overlap inside an N-px margin |
| Consensus (Q4) | Most common per-block offset, then the rounded mean of the blocks within ±1 px of it |
| Registered IR | `ir(x+dx, y+dy)`, coordinates clamped at the image edge |
| IR plane | Mean of the scanner's three near-identical infrared lines (protocol spec §2.2, Q8) |
| Kodachrome (Q2) | Kodachrome thresholds, plus the per-frame fit that divides the picture out of the infrared (§2a, `dust::leak`) |
