# Spec: multi-exposure merge (ME-equivalent)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Purpose and data flow

Multi-exposure (ME) scans the frame twice:
- a **normal** exposure,
- a **long** exposure, `f` times more light.

It then merges them, which lowers noise in the dense (dark-in-raw) parts of the film and so
extends usable dynamic range. In the reference software the merge runs as the alignment filter's ME mode,
on raw linear scanner data. Its position before infrared dust removal and negative conversion is [I]: it is inferred from
the filter list order and the merge's use of raw 16-bit levels.

```
normal  N (u16, linear) ─┐
long    L (u16, linear) ─┼─► prepare L ─► find offset (dx,dy) ─► merge into N ─► rest of pipeline
factor  f, scanner id   ─┘
```

**Scan side:** the long pass uses a gain on the scanner's linear tables. See the protocol spec
§2 step 7, `gain` = f. The UI text says ME can extend scan time by up to 4× [V].

**Data types:** 16-bit only. There are code paths for RGB, RGBA and grey [V]. Other formats are
rejected.

## 1. Parameters [V]

Derived from the scanner, f, and the scan resolution and size:

| Name | Formula | Notes |
|---|---|---|
| `f` | per-scanner "MultiExposureFactor" from the scanner model table | [I] value for the GT-X980 not extracted (Q1) |
| `Ksat` | 30000 for one scanner family (id 0x3d1c22), 62000 for all others | raw level at which the long exposure is treated as clipped |
| `Tsat` | `trunc(65535 − (65535 − Ksat/f) · 0.5)` (if f > 0, else 0) | saturation threshold applied to **raw** long-exposure samples |
| search range (x, y) | `round(dpi / refDpi · maxOffset)`, each clamped to [2, maxOffset] | `maxOffset` is a user setting ("maximum possible offset between regular and high-exposure scan"); refDpi is an app constant [I: value not established] |

## 2. Prepare the long exposure [V]

Process the image row by row.

1. **Saturation marking, per channel.** Any sample with value ≥ `Tsat` is marked saturated.
   Some scanner families mark extra neighbours to cover CCD blooming:
   - ids 0x15109a and 0x15109b: also mark x+1 and x+2 in the same channel;
   - ids 0x3d1c22, 0x3d1d4e–0x3d1d50, and any id in 0x3d0000–0x3dffff: also mark x−1 and x−2;
   - all others (the Epson flatbeds included [I]): only the sample itself.

   Set every marked sample to 65535, the "saturated" sentinel.
2. **Scale to the normal exposure.** Every sample not equal to 65535 becomes
   `trunc(v / f)`, computed in double.

## 3. Find the offset between the passes [V]/[I]

This uses the same block-matching framework as infrared dust removal registration (infrared dust removal spec §1) with a ME
block-rating function. The result is one integer offset (dx, dy) of the long pass relative to
the normal pass.

- **Margin:** ignore 10% of the height (and of the width) at each edge. Only the central 80%
  is used.
- **Block size:**
  - base 60 px,
  - × 4 when 1100 ≤ dpi < 2400,
  - × 5 when dpi ≥ 2400,
  - clamped to [20, usable extent].
- **Strips:** split the usable rows into strips of whole blocks. Rate the blocks in parallel.
- **Minimum block activity:** the block-rating threshold is `7.5²` for 8-bit data and
  `(7.5·257)² = 1927.5²` for 16-bit data. Blocks below it are rejected [V constant; I usage].
- The search window comes from §1.
- [I] Per-block scoring and consensus are as in infrared dust removal §1, with uncentred NCC² and the edge
  rejection. Not re-verified for the ME rater (Q2).

If no offset is found (the range is all zero), the merge uses (0, 0) [I].

## 4. Merge [V]

The merge writes into the **normal** image in place.

1. **Usable ceiling U.**
   - For each channel c, `M_c` = the largest prepared long-exposure value that is < 65535 over
     the whole image.
   - `U = min_c M_c`.
   - If U is 0 or 65535, set `U = Tsat`.
2. **Blend band:** `hi = trunc(0.9·U)`, `lo = trunc(0.5·hi)`.
3. **Per sample.** For every pixel (x, y) where (x + dx, y + dy) lies inside the long image,
   and every channel, let `h` = the prepared long value at (x + dx, y + dy) and `n` = the
   normal value at (x, y):

   ```
   if h < lo:          out = h                                   # dense region: take the long pass
   elif h < hi:        out = trunc( (h·(hi − h) + n·(h − lo)) / (hi − lo) )   # linear crossfade
   else:               out = n                                   # bright/saturated: keep normal
   ```

   The crossfade weight on the long pass falls linearly from 1 at `lo` to 0 at `hi`. Saturated
   samples (65535) always fall into the last case.
4. **Outside the overlap:** pixels keep their normal value.

**Notes:**
- Because the long pass is divided by f in §2, both passes are on the same scale. A correct f
  is therefore essential: a wrong f shows as a tonal step at `lo`..`hi`.
- [I] Real lamp and sensor response may not be exactly linear in exposure. The reference software uses
  the nominal factor only, with no measured gain or offset calibration. An auto-gain setting
  exists ("MultiExposureAutoGain") but is not established (Q3).

## 4a. Implementation notes (Rust `imgproc::multiexp`)

- §1, §2 and §4 are implemented as specified, with Ksat = 62000 and no neighbour marking
  (the GT-X980 is not in the blooming families).
- **Offset (§3):** found with the infrared-registration block matcher on the two raw passes.
  Normalised correlation ignores the exposure scale. The ME-specific block size and
  activity threshold are not applied yet [I].
- **Factor:** a setting, or **measured from the passes** (our addition): the median of
  long ÷ normal over every 7th sample where normal ≥ 1024 and long < 60000. A synthetic
  ×4 pass measured 4.000 and merged back to the normal pass bit for bit.
- **Scanning:** `scannercraft-cli scan --multi-exposure G` makes the second color pass with gain G
  on the linear tables and saves it as "<name>-long.tif". Not yet run on the scanner.
- **On the scanner, desktop app, 2026-11-21 [HW]:** "Scan Exposure Merge Preview" (then
  called "Scan ME Preview") on a dense frame of
  Ektachrome E100 pushed two stops (1600 ppi zoom preview, gain 4). The normal pass, then
  the long pass, arrived (≈ 105 s together); "ME ready" showed with a **measured factor of
  4.10**, consistent with protocol spec §6.2 (4.07). The merged preview showed shadow
  detail in the dark tower. Turning the tool off and on made no visible difference at
  61 % on an 8-bit display, so the noise reduction in dense areas is still unmeasured. A
  2400 ppi Batch Scan of the same frame with the tool on ran both passes and wrote the
  PDF.
- **Q1 search:** the per-scanner factor is not in the reference software's preference, option or log
  files on the user's machine. The key name exists only inside the application, so the
  value is in its internal scanner tables.

## 4b. A factor per channel (our addition, 2026-11-22)

**Observation [HW, 2026-11-22].** The user scanned an E100 slide with Exposure Merge in both
programs (`testdata\Slide Test\E100_ME_Test_1_SC.tif` / `_SF.tif`).
- Ours looked better overall, but the darkest area, a building in deep shadow on the left,
  had a green-teal tint that looked like a light leak. The reference software's had none.
- Aligned pixel by pixel against the reference software's file, our green-to-red ratio was higher in
  the deep shadows than in the sky: +0.25–0.30 in log ratio against about +0.06. So the tint
  follows tone, not position.
- The deep shadows are exactly the samples taken from the long pass (§4.3).

**Likely cause [I].**
- Until now the long pass was divided by **one** factor for all three channels: the median
  of long ÷ normal over the whole image (§4a), or the reference software's nominal factor.
- If the scanner's long pass raises green a little more than red and blue, everything taken
  from the long pass comes out greener, while the rest of the image is unaffected.
- The raw passes of that scan were not kept, so this is not measured yet (Q5).

**Rule.**
- After the offset is found (§3), each channel's factor is measured on the **aligned**
  passes. It is the median of long ÷ normal over samples where:
  - the normal pass is at least 1024, above the noise floor;
  - the long pass is below the saturation threshold `T_sat`;
  - the long pass is above 0 (added 2026-11-28). With the normal pass at 1024 or more, a
    long-pass 0 cannot be a real reading, since the long pass is about 4× brighter, and a
    ratio of 0 would pull the median down. [I] Such samples have not been seen on
    hardware, so the measured factors above are expected to stay the same; not
    re-measured.
- Every third sample is used on a scan; every sample on a small image.
- Each channel of the long pass is divided by its own factor in §2. The saturation
  threshold still comes from the nominal factor.
- If a channel has fewer than 100 qualifying samples, the single factor is used for all
  three.
- A grey image repeats its one factor.
- When the channels' gains are equal this gives the same result as before. When they
  differ, the long pass now matches the normal pass in color.
- The debug log line reads: `multi-exposure: factor F (per channel R G B), long-pass offset
  …, blend band …`.

**Measured [HW, 2026-11-22].** The same frame was rescanned with the passes kept
(`E100_ME_Test_2_SC*.tif`, 2400 ppi). The long pass's gain per channel is **R 4.000, G 4.095,
B 4.176**: median long ÷ normal; a straight-line fit gives 4.016 / 4.104 / 4.175, with
offsets under 100 levels. Each channel's ratio stays within about ±1.5 % from normal level
1024 to 9800. The single factor (4.08) therefore left red 2 % low and blue 2.4 % high in
every sample taken from the long pass.
- **Result.** The left building (deep shadow) came out R 20.4 / G 22.9 / B 25.8 (8-bit)
  with one factor, and R 29.0 / G 24.8 / B 25.2 with a factor per channel. The reference software gave
  29.9 / 24.7 / 25.9.
- The brighter tones are unchanged (mean of levels 120–255: 162 / 173 / 198 before,
  166 / 174 / 198 now). The green-teal tint is gone.

**Keeping the passes.** With the environment variable `SCANNERCRAFT_KEEP_PASSES` set to a
folder, the app saves the raw normal and long passes of each Exposure Merge scan there as
16-bit TIFFs (`<name>_normal.tif`, `<name>_long.tif`), so the per-channel ratios can be
measured.

## 5. Open questions

- **Q1.** *Hardware optimum verified [HW 2026-11-27]:* a 1200 ppi gain sweep (`gain = 1, 2,
  4, 6, 8, 12, 16`) on a dense E100 shadow+highlight patch (`testdata/hw-2026-11-27/me_sweep/`,
  dark G mean 101.2 / D ≈ 3.0) established that **the GT-X980's analog exposure extension
  caps at `gain = 4.0`**:
  - `1× → 2× → 4×`: pass time grows and input-referred dark shadow noise drops sharply
    (`19.77 → 14.08 → 9.45`, a **2.09× noise reduction** / **+0.32 D** usable Dmax);
  - `6× → 8× → 12× → 16×`: pass time stops growing (~36 s total across `4×–16×`), raw values
    continue scaling (`5.96×, 7.96×, 11.93×, 16.02×` in G) via post-integration gain, and
    input-referred shadow noise actually **worsens** (`10.07 → 10.79 → 11.42 → 11.88`) while
    highlight saturation rises (`5.2 % → 12.5 %`).
  - Therefore **`1.0` and `4.0` are the hardware-optimal 2-pass exposure pair** for the
    GT-X980. Still open: the exact factor stored in the reference software's internal scanner table,
    and the app constant `refDpi`. *Not needed by ScannerCraft (ours requests gain 4 and
    measures the factor from the passes, §4a); open for full coverage.*
- **Q2.** Whether the ME block rater uses the same NCC² scoring as infrared dust removal.
  **Ours decided:** yes; the passes are registered with the infrared dust removal's block
  registration (`dust::register`) on the raw passes, where NCC ignores the exposure scale.
  *The reference software's rater: open for full coverage.*
- **Q3.** "MultiExposureAutoGain" and "MultiExposureShots" (more than 2 shots?): whether either
  changes the merge. **Ours decided:** two passes only (normal and long); the factor is
  the setting or, by default, measured from the passes (§4a), per channel. *The reference software's
  settings: open for full coverage.*
- **Q4.** How the scanner's long pass relates to f for 16-bit scans. The protocol applies the
  gain via 8-bit-indexed tables; confirm on hardware that a 16-bit long pass really is ×f.
  **Answered [HW]** (§4a, §4b): 16-bit long passes measured 4.00–4.18 per channel at gain 4.

- ~~**Q5.**~~ **Answered [HW]** (§4b): the GT-X980's long-pass gains differ per channel, at
  about 4.00 / 4.09 / 4.18 for R / G / B on an E100 frame at 2400 ppi. Still open: whether the
  ratios depend on resolution or on the film. *Needs hardware; ours measures them on every
  scan, so the answer changes no code.*
