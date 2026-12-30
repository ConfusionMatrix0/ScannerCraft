# Spec: tone and gamma curves (Gamma, Gradation)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Overview

Two filters reshape tone with per-channel lookup tables (LUTs):

| Filter | Purpose | Section |
|---|---|---|
| **Gamma** (and a GammaCorrection variant) | Pure power-law re-encoding between two gamma values | §1 |
| **Gradation** | The main tone tool: curve, brightness, contrast, midtone, highlight, shadow, three-zone color correction, levels (black/white limits and targets), anchor remapping, black/white extreme pinning | §2 |

**Shared conventions [V]:**
- Table length `N = 2^bits` of the input image: 256 for 8-bit, 65536 for 16-bit. The output
  maximum is `N − 1`.
- A pixel value `v` indexes the table directly, clamped to `N − 1`. The same table applies to
  every channel, and alpha is included in RGBA. A Rust implementation should skip alpha.

## 1. Gamma filter [V]

### 1.1 Settings

| Setting | Persisted key | Default | Range |
|---|---|---|---|
| input gamma `Gin` | (7-character key, presumably "GammaIn") | 1.0 | 0.2–5.0 |
| output gamma `Gout` | `GammaOut` | the application's preferred gamma | 0.2–5.0 |
| "use image gamma" flag | (11-character key) | false | bool |

Out-of-range values are reset to their defaults. When the flag is set, `Gin` is replaced by the
gamma recorded in the input image's metadata. The GammaCorrection variant uses the
application's preferred gamma in that role instead [I: class identity].

### 1.2 Table

```
if |1 − Gin / Gout| ≤ 1e-4:  identity (input copied to output)
else:
    e = Gin / Gout
    for i in 0..N−1:
        T[i] = (int)( (N−1) · (i/(N−1))^e + 0.5 )       # double precision, round half up
```

- Example: linear scanner data (`Gin` = 1) encoded for `Gout` = 2.2 gives `T = x^(1/2.2)`,
  which brightens the image.
- The output image is tagged with gamma `Gout`, and later stages read it.
- A request for fewer output steps than input steps is accepted. More output steps than input
  steps is not supported, and the input step count is used instead.
- The power-function array is cached and reused while `e` and N are unchanged. This cache does
  not affect output.

## 2. Gradation filter

### 2.1 Settings per channel [V]

There are four channel slots (Q1). Validation ranges, with values outside them reset to 0:

| Setting | Range | Effect (§2.3) |
|---|---|---|
| brightness `B` | −1..1 | constant lift |
| contrast `C` | −1..1 | S-shaped cubic around 0.5 |
| midtone `M` | −1.5..1.5 | parabola, two shapes selected by a flag |
| highlight `H` | −1..1 | cubic on the upper half |
| shadow `S` | −1..1 | cubic on the lower half |
| curve points | 9 (x, y) pairs plus an endpoint-enable bitmask | user gradation curve |
| black / white limit | 0..1 | input levels |
| target black / white | 0..1 | output levels |
| black / white range | 0..1 | tail values outside the levels (Q2) |
| global color correction: shadow / mid / highlight | per channel | three-zone bells, scaled by one global strength |
| color-cast removal value, automatics type and subtype | — | auto modes (not established, Q3) |

When the endpoints of the curve's enable bitmask are switched off, validation switches them back
on [V].

Before the tables are built, pending "auto" offsets are added into brightness/contrast-type
fields and clamped to [−1, 1]. The offset fields are then cleared [V].

### 2.2 Feature gating [V]

Each table is built from a parameter vector. Groups of parameters are zeroed (set to identity)
when their enable flag is off:

| Flag | Group zeroed when off |
|---|---|
| F1 (tone, and also enables the user curve points) | brightness. Contrast is zeroed unless F5 is on. Highlight and shadow are always zeroed. Midtone is zeroed unless F2 or F5 is on |
| F2 (levels) | limits → (0, 1), targets → (0, 1), ranges → (0, 1) |
| F3 (color correction) | the three zone values |
| F4 (anchors) | all four anchor pairs |
| F5 | none of its own; it only keeps contrast and midtone alive when F1 is off |

When F1 is on, nothing in its group is zeroed. (Q4 covers the exact UI meaning of F1–F5.)

### 2.3 Control points and tone shaping [V]

Start from nine points, k = 0..8:
- With the user curve enabled and nine stored points, use them: `x_k, y_k`.
- Otherwise `x_k = y_k = k/8`.

A point k is kept if k is 0 or 8, or its bit in the endpoint-enable mask is set.

For each kept point, compute a new y from `x = x_k` and the starting `y = y_k`. All arithmetic is
float32:

```
# three-zone color correction (shadow s, mid m, highlight h; each already × global strength)
w(v) = (|v|·0.75 + 0.5) · v · 0.63
if s ≈ m ≈ h  (pairwise relative difference ≤ 1e-5, which includes all zero):
    if 0 < x < 1:  y += w(h) · (0.25 − (x − 0.5)²)
else:
    if s ≠ 0 and 0    < x < 0.5:  y += (0.25 − |x − 0.25|) · w(s)
    if m ≠ 0 and 0.25 < x < 0.75: y += (0.25 − |x − 0.5|)  · w(m)
    if h ≠ 0 and 0.5  < x < 1:    y += (0.25 − |x − 0.75|) · w(h)

if B ≠ 0:                     y += B · 0.39215687            # = 100/255
if C ≠ 0 and 0 < x < 1:       y += (x − 0.5)·x·(1 − x) · 2.2 · C
if M ≠ 0 and 0 < x < 1:
    if midtone flag off:       y −= x·(1 − x) · 0.75 · M
    else:                      y −= (2 − x)·x·(1 − x) · 0.45 · M
if H ≠ 0 and 0.5 < x < 1:     y += (x − 0.5)·x·(1 − x) · 2.2 · H
if S ≠ 0 and 0 < x < 0.5:     y += (x − 0.5)·x·(1 − x) · 2.2 · S
y = clamp(y, 0, 1)
```

Every point keeps its x. Only y changes.

### 2.4 Table construction [V]

Let `L = N − 1` (float), black/white limits `bl, wl`, targets `tb, tw` and ranges `rb, rw`.

**Case A: no levels.** Use this case when:
- the limits, targets and ranges are all (0, 1) and no anchor pair is active, or
- any pair is invalid (`lo < 0`, `hi ≤ lo` or `hi > 1`).

Then:

```
T = spline(points, scale = L, count = N)
```

**Case B: levels.**

```
lo  = round(L·bl),  hi = round(L·wl)                   # (int)(x + 0.5)
yb  = L·tb,         yw = L·tw
U   = spline(points, scale = yw − yb, count = hi − lo + 1)
U   = anchor_remap(U)                                  # §2.5, only if anchors are active
T[lo + j] = yb + U[j]                for j = 0..hi−lo
descending = (last point y < first point y)
a = descending ? rw : rb;   b = descending ? rb : rw
for i in 0..lo−1:     t = i/lo;                    T[i] = t·T[lo] + (1 − t)·L·a
for i in hi+1..N−1:   t = (N−1−i)/(N−1−hi);       T[i] = t·T[hi] + (1 − t)·L·b
```

**Spline:** the same cubic "moment-form" spline as negative conversion (see `negative-conversion.md` §5.5):
phantom end points, Thomas sweep, uniform sampling over `count` entries, y in [0, 1] times
`scale`, float32 [V].

**Extreme pinning (after either case):**
- If a black-extreme position `pb > −1` is given: `T[round(L·pb)] = yb`.
- If a white-extreme position `pw > −1` is given: `T[round(L·pw)] = yw`.
- These come from the auto-levels analysis (the darkest and brightest pixel) and guarantee that
  those exact input levels map to the targets. Each pinning is logged.

**Storage:** each table holds float values. Rendering rounds them to the output depth (§2.7).

### 2.5 Anchor remapping [V]

There are up to four anchor pairs `(x_a, v_a)`. A pair is active if `x_a ≠ 0`, `v_a ≠ 0` and
`bl ≤ x_a − 0.01` and `x_a + 0.01 ≤ wl`. Active pairs are sorted by `x_a`, and duplicate x
values are dropped.

Build breakpoints over the levels segment, in index space relative to `lo`:

```
P_0     = (0,       0)
P_a     = (round(L·x_a) − lo,  interp(U, v_a·L − lo))  for each active anchor, in x order
P_last  = (hi − lo, yw)
interp(U, p) = U[0] if p ≤ 0; U[last] if p ≥ last; else linear between floor and floor+1 (double)
```

Then, for each consecutive pair of breakpoints `(i0, w0)` and `(i1, w1)` with `i0 < i1`, remap
the samples strictly between them with a linear map from U's own values:

```
g = (w1 − w0) / (U[i1] − U[i0])
U[i] = clamp( g·U[i] + (w0 − g·U[i0]), 0, yw )
```

The breakpoint samples themselves are not rewritten. In effect, the tone at input level `v_a`
is moved to input position `x_a`, a "set this point to that brightness" operation.

**Note [V]:** The reference software's last breakpoint uses the value `yw`, and clamps to `[0, yw]`,
while U holds values relative to `yb`. That is consistent only when `tb = 0` (Q6).

**Ours (2026-11-28):** the last breakpoint and the clamp use `yw − yb`, the top of U in its
own terms: `P_last = (hi − lo, yw − yb)`, `U[i] = clamp(…, 0, yw − yb)`. With `tb = 0` this is
identical to the reference software. With `tb > 0`, the reference software's form is visibly wrong, and
`tb = 0.02` is the normal case: the automatics' target black (§2.8a), together with the
neutral pipette's anchors.
- Example: targets 0.02 / 0.98 and a do-nothing anchor (0.5 → 0.5). With `yw`, the upper
  half ignores the white target (input 65000 → 65000 instead of 63711), then steps down
  from 65534 to 64224 at the last level.
- With `yw − yb`, the table is the same as without the anchor (test
  `anchors_keep_the_white_target_when_target_black_is_above_zero`). Ours is therefore not
  bit-exact with the reference software whenever anchors are active and `tb > 0`.

### 2.6 Caching [V]

Finished tables are kept in an LRU cache. The key is every parameter quantised as
`(int)(value·1000 + 0.5)`, plus hashes of the curve arrays (also ×1000). Cache hits return
identical tables, so this is an optimisation only. A re-implementation may cache on exact
parameter equality instead.

### 2.7 Channel tables and rendering [V]

- Four tables are built, one per channel slot.
- The RGB renderer receives only slots 0, 1 and 2, as the R, G and B tables. Slot 3 is passed
  as "none".
- Each slot's table is built only from that slot's own settings. Master adjustments therefore
  have to be folded into the per-channel settings before the build [I: done by the UI or
  interface layer; Q1].
- **Rendering [V]:** each sample v is replaced by `trunc(T[v] + 0.5)`, the sum in float32,
  limited to the maximum level (65535 or 255). That is round half up. The same rule is
  used for RGB16, RGBA16 (alpha untouched) and grey images.
- If the filter is inactive the input is copied unchanged.

### 2.8 Automatics (auto-adjust)

The automatics compute Gradation settings from image statistics. They do not change the table
construction above. Established so far:

- **Inputs [V]:**
  - The prepare step computes four histograms (R, G, B and grey) of the analysis region.
  - It hands them, with the automatics type, to the filter's interface object, which runs the
    computation outside the filter. That is UI or controller code, reached through Qt signals.
  - The analysis region is optionally full-resolution data ("Load Full Resolution Data for
    Automatic") and can be restricted to the frame inset.
- **Outputs (persisted keys) [V]:**

  | Output | Keys | Feeds |
  |---|---|---|
  | extreme black/white input positions per channel | `ExtremeBlack{Red,Green,Blue,Gray}`, `ExtremeWhite{…}` | extreme pinning, §2.4 |
  | neutral points | `neutralPoints` (list of source and destination values) | anchor pairs, §2.5 [I] |
  | color-cast removal degree, as a percentage | `ColorCastRemoval`, `…IsActive`; default from `AutoColorCastRemoval` | scales the neutral-point correction [I] |
  | midtone extension factors | `AutoMidtoneFactorToLight` / `…ToShadow` ("Auto Adjust Brighter/Darker", by midtone curve) | midtone `M` [I] |
  | black/white point offset in percent, plus "clip to black/white within threshold" | options UI | limits `bl`/`wl` and extremes [I] |

- **Automatics types [V]:** none, standard, with color-cast removal, and scene presets
  (Landscape, Portrait, Snow, Evening, Gold, Night, Skin, Technic, Newspaper,
  Highlight/Shadow-cast, strong red cast). **Do not copy these tunings**;
  define our own.
- **Option ranges [V]**:

  | Option | Range | Default |
  |---|---|---|
  | `AutoThresholdBlack` / `AutoThresholdWhite` | fractions in [0, 1] | a scanner-dependent default (out of range → default) |
  | `AutoThresholdBlackUseLevels` / `AutoThresholdWhiteUseLevels` | bool | — |
  | `AutoColorCastRemoval` | degree in [0, 1] | out of range → 1.0 |
  | `AutoMidtoneFactorToLight` / `AutoMidtoneFactorToShadow` | slider integers | — |

  Each setter ignores changes smaller than 10⁻⁵ relative.
- **Execution path [V]:**
  1. An image-automatics worker thread renders the current frame through the filter chain
     up to Gradation, at the configured analysis resolution.
  2. It hands the rendered bitmap, the automatics type and the analysis region to the
     Gradation interface as a "from bitmap" action request.
  3. The interface builds one histogram per channel (N bins, N = 256 or 65536; P = the
     pixel count) and runs the steps below.

  Request kinds:
  - 1 = auto (holding Shift switches to a variant [I]);
  - 2 = auto without the stored cast setting [I];
  - 3 = auto using the stored cast-removal degree;
  - 4, 10, 21 = other auto actions (not established).

- **Step 1 — black and white bins per channel [V].** The thresholds are tb =
  `AutoThresholdBlack` and tw = `AutoThresholdWhite`; the two `…UseLevels` flags choose the
  mode.
  - **Pixel-count mode** (flag off):
    - Black: walk up from bin 0, adding h[bin], while bin < N−1 and the running total is
      ≤ trunc((P−1)·tb/20). Black = the last bin reached, minus 1 (not below 0).
    - White: walk down from bin N−1 in the same way with trunc((P−1)·tw/20). Then
      white = the bin reached + 1, if that is below N−1.
    - So the slider value 1.0 means 5 % of the pixels are clipped.
  - **Level mode** (flag on):
    - Black = the first non-empty bin + trunc((N−1)·tb), capped at N−1.
    - White = the last non-empty bin − trunc((N−1)·tw), not below 0.
  - Some scene types override tb and tw with fixed values and force level mode. One type
    (internal id 13) places the white point by histogram shape instead:
    1. Coarsen to 256 bins and find the highest peak.
    2. Walk down from the peak to the first coarse bin whose count is at most 12 % of the
       peak and differs by less than 25 from the next lower bin.
    3. Use that bin, scaled back to N bins.
- **Step 2 — normalise [V]:** b_c = black_c/(N−1) and w_c = white_c/(N−1), in float.
- **Step 3 — color-cast coupling [V].** Let k be the cast-removal degree (0…1;
  `ColorCastRemoval`/100, stored as a rounded percent). With lo = min_c b_c and
  hi = max_c w_c:
  - b_c ← lo + (b_c − lo)·k
  - w_c ← hi − (hi − w_c)·k

  So k = 1 stretches each channel independently (full neutralisation of a cast), and
  k = 0 uses one common black and white for all channels (keeps the cast).
  - Some types link only the blacks (all b_c = lo) or only the whites (all w_c = hi).
  - The "cast removal off" state links both.
  - Snap: |b_c| < 0.001 → 0; |w_c − 1| < 0.001 → 1.
- **Step 4 — midtone [V].** For each channel:
  1. Find the median bin m (walk up until the running total ≥ P/2).
  2. Let r = trunc((white − black)/2) and d = (m − black − r)/r. d is the median's offset
     from the middle of the black–white range, in −1…1.
  3. The midtone value is clamp(d · F/3, −1, 1), where F is `AutoMidtoneFactorToLight`
     for d ≥ 0 and −`AutoMidtoneFactorToShadow` for d < 0 (signs as observed [I]).
  4. Average the per-channel values over the channels and use the mean for all of them.
     One scene type keeps the per-channel values.
- **Step 5 — accept [V]:** succeed only if w_c − b_c ≥ 0.01 for every channel. On success
  the values become the black/white points (`ExtremeBlack*`/`ExtremeWhite*` and the
  levels) and the midtone (`M`) of the Gradation settings, and the tables are rebuilt.
- **Scene types [V]:** each sets small per-type adjustments (fixed brightness or midtone
  offsets, threshold overrides, linking). These are **not
  recorded**. Define our own presets.
- **Recommended design [I]:**
  - Black and white limits from histogram percentiles (for example 0.05% and 99.95%, plus a
    user offset).
  - Neutral point from the mean chroma of near-neutral highlight and shadow pixels, scaled by
    the cast-removal degree.
  - Midtone `M` chosen so the median maps to a target grey.
  - All of this feeds the deterministic table builder above, so only the statistics stage is
    ours.

### 2.8a Saved automatics options on the GT-X980 [V] and our B&W-negative use

**Observed [V, 2026-11-21]:** these values were read from the reference software's options
file for this scanner. The reference software lists the GT-X980 as the Perfection V800/V850. The options
had not knowingly been changed, so they are probably the defaults, but that is [I].

| Option | Value | Meaning |
|---|---|---|
| `AutoTargetBlack` / `AutoTargetWhite` | 0.02 / 0.98 | output levels the auto black and white points map to (UI: "Shadow Offset" / "Highlight Offset"); the same values appear as the frame's gradation `TargetBlack*` / `TargetWhite*` |
| `AutoThresholdBlack` / `AutoThresholdWhite` | 0 / 0.02 | pixel-count mode: no shadow clip, 0.1 % highlight clip (step 1) |
| `AutoThreshold…UseLevels` | false / false | pixel-count mode |
| `AutoMidtoneFactorToLight` / `…ToShadow` | 0 / 0 | the automatics do not move the midtone (step 4) |
| `AutoColorCastRemoval` | 1.0, active | full cast removal (step 3) |
| `AutoRangeBlack` / `AutoRangeWhite` | 0 / 1 | full tail ranges |

The output targets are why the reference software's bright skies stop short of white (0.98 at the white
point) and its deepest shadows sit slightly above black.

**Slides use the same values [V, 2026-11-22, saved data].**
- The automatics options are stored once per scanner, in the scanner's options file. There
  is no separate set per original type (slide, negative) or per scan mode.
- The transparency session file holds the user's last frames. The four positive frames
  (slides) on which Auto had been run carry gradation output targets 0.02 / 0.98. The
  untouched positive frames carry 0 / 1.
- So the reference software applies the same targets, thresholds and midtone factors to slides as to
  negatives.
- In three of the four Auto slide frames, the red channel kept 0 / 1 while green and blue
  took 0.02 / 0.98; the fourth has 0.02 / 0.98 in all three. The reason is open (Q9).

**Our use [I]:** every frame uses these values: targets 0.02 / 0.98, thresholds
0 / 0.02, and midtone factors 0. This covers slides and other positives since 2026-11-22,
B&W negatives since the K400 test and color negatives since the Portra 400 test
(negative spec §5.2b).
On the Kentmere 400 test frame (negative spec §5.2a) this changes our output as follows:
- sky tone 0.956 → 0.935 (the reference software 0.923);
- sky clipping 1.8 % → 0.0 %;
- quantiles 5/25/50/75/95 % 0.068 0.175 0.276 0.409 0.939 → 0.080 0.174 0.264 0.386 0.916
  (the reference software 0.098 0.173 0.255 0.388 0.906).

Positives used our own defaults until 2026-11-22: targets 0 / 1, thresholds 0.01 / 0.01,
and midtone factors 1. On the 160 ppi E100 holder prescan (pushed two stops) the change
is small: the darkest 2 % of the strip lift from level 1 to 6 (of 255), and the mid-tones
stay the same. No automatic midtone shift brightens the dense frames any more. A
side-by-side comparison with the reference software on the same E100 frame has not been made yet.

## 3. Pipeline notes [I]

- Gamma is where linear scanner data gets its encoding gamma. The infrared dust removal linearisation tables
  (Infrared dust removal spec) are the inverse operation.
- Gradation runs after negative conversion in the color-negative path. Its tables are composed and applied
  per channel.

## 3a. Implementation notes (Rust `imgproc::tone`)

- The Gamma table, the Gradation builder (§2.3–§2.5), the renderer (§2.7) and the
  automatics (§2.8 steps 1–5) are implemented as specified.
- **Feature gating:** our settings use four switches (tone, levels, three-zone color
  correction, anchors). They zero the same groups as F1–F4 in §2.2. F5 is not modelled.
- **Automatic midtone sign [I]:** we use the light factor for d ≥ 0 and the shadow factor
  for d < 0, both positive. A bright median then gives a positive (darkening) midtone and a
  dark median a negative (brightening) one. The sign observed in the reference software (§2.8 step 4)
  would darken both, so this needs checking against the reference software's output.
- **Our defaults** : thresholds 0.01 in pixel-count mode (0.05 % of the
  pixels clipped per end), cast removal 1.0, midtone factors 1.0, a 2 % frame inset.
- **Anchors:** a segment whose end samples are equal would divide by zero; we leave it
  unchanged [I].

## 4. Open questions

- **Q1.** Slots 0–2 are rendered as R, G, B and slot 3 is not passed to the RGB renderer (§2.7).
  Still open: whether slot 3 is the grey-image table, and where the UI folds master edits into
  the per-channel settings. **Ours decided:** ScannerCraft builds only the three RGB slots.
  The Histogram panel writes a master edit straight into all three channels' settings
  (levels and midtone) before the build, and a grey image uses channel 0's table.
  *The reference software's slot 3: open for full coverage.*
- **Q2.** Whether the "black/white range" settings are the tail values `rb`/`rw` of §2.4, and
  their defaults. **Ours decided:** the tails stay at `rb = 0`, `rw = 1` (no setting in the
  UI), so values outside the levels run linearly to black and white. *The reference software's UI
  link: open for full coverage.*
- **Q3.** Mostly resolved (§2.8): thresholds, cast coupling, midtone and acceptance are
  specified. Still open: the extra pass run when the "adjust" preference flag is set, the
  neutral-point (pipette) actions 6/7/9, and the exact mapping of the midtone value onto
  `M`. **Ours decided:** no extra "adjust" pass; the neutral pipette sets up to four anchor
  pairs (§2.5), one per click; the Histogram midtone slider v (−100..100, positive brightens)
  maps to `M = −v / 100`. *The reference software's actions and mapping: open for full coverage.*
- **Q4.** UI meaning of the gating flags F1–F5 and the midtone-shape flag. **Ours decided:**
  four switches (tone, levels, three-zone color correction, anchors) zero the
  groups of F1–F4, set by which of our tools is active (§3a); F5 is not modelled. The midtone shape is the
  Histogram panel's log/parabola choice (`midtone_log`). *The reference software's UI wiring: open for
  full coverage.*
- **Q5.** *Resolved (§2.7):* round half up in float32, `trunc(T[v] + 0.5)`, limited to the
  maximum level.
- **Q6.** The anchor endpoint value when the target black is above 0. **Resolved for ours
  (2026-11-28):** The reference software's `yw` endpoint is a defect when `tb > 0`. Ours uses
  `yw − yb` (§2.5 "Ours"), which matches the reference software at `tb = 0`. Whether the reference software
  really shows the step was not checked against its output.
- **Q7.** The application's default gamma preference (1.8 or 2.2?) and the 11-character key
  name. **Ours decided:** 2.2 (the CLI's `--gamma` default and the app's working gamma).
  *The reference software's key name: open for full coverage.*
- **Q8.** Mostly answered: the §2.8a values apply to slides as well (saved frames, §2.8a).
  **Compared [2026-11-28]:** our chain (Positive, Auto, no detail tools) on the reference software's
  own raw of the E100 frame (`testdata\Slide Test\Archive\E100_Test_1_RAW_SF.tif`,
  3363 × 2211), measured against its processed output (`E100_Test_1_SF.tif`, same pixels):
  - Ours keeps deep blacks: luminance at the 1st / 50th / 99th percentile is 21 / 50 / 229
    (8-bit), against the reference software's 51 / 77 / 236. Its shadows and mid-tones are lifted
    (its darkest 1 % sits at 20 % grey).
  - Per fifth of the reference software's tonal range, ours is 12.6–15.2 L* darker and 6–11 a* less
    red (CIELab, sRGB D65). b* is within 1 in the upper two fifths and up to 6.4 lower in
    the shadows.
  - Neither clips (0 %). Our auto white levels were about 0.49 / 0.45 / 0.46, black about 0.
  - The user had already judged our slide automatics better than the reference software's
    (2026-11-22), so this records the difference and changes nothing.
  - Still open: whether the §2.8a values are the reference software's factory defaults for this
    scanner. *Not needed by ScannerCraft (ours ships the §2.8a values as its defaults); open
    for full coverage.*
- **Q9.** *Closed as a non-goal (2026-11-28):* in three of the user's four Auto slide frames,
  the reference software's saved session had red targets at `0 / 1` while green and blue took
  `0.02 / 0.98` (§2.8a). Applying asymmetric per-channel output targets introduces a red cast
  in highlights (`1.00 / 0.98 / 0.98`) and a cyan cast in shadows (`0.00 / 0.02 / 0.02`),
  likely a quirk when a channel's limits snap to `0 / 1` [I]. ScannerCraft deliberately
  applies `AutoTargetBlack` / `AutoTargetWhite` uniformly to R, G and B (`imgproc::tone::auto`)
  so neutral black and white remain neutral.
