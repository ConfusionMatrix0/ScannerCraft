# Spec: unsharp masking (USM-equivalent)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Overview [V]

This is a **luminance** unsharp mask.

1. Build a single-channel **grey** image G from the input.
2. Blur it with a Gaussian to get U, the "unsharp" image.
3. Per pixel, compute one detail value `d = U − G`, scale it, and subtract the same amount
   from **every** channel of the output, then clamp.

Because the same delta goes to every channel, hue is broadly preserved.

**Optional extras:**
- a threshold,
- separate strengths for light-side and dark-side edges,
- an "oversharpening" clamp against the local min/max,
- a dark-region mode.

**Formats:** 8-bit and 16-bit, grey/RGB/RGBA. The 16-bit path is identical to the 8-bit one,
with 65535 in place of 255; the helper images (G, U, min/max) have the same bit depth as the
input [V].

## 1. Settings [V]

The reference software validates these and resets invalid values to the defaults.

| Setting | Range | Default | Role |
|---|---|---|---|
| radius `r` | 0.1–4.0 (UI) | 1.0 | Gaussian σ in px (§2); scaled for preview (§5) |
| power `P` | 0–5 | 1.0 | overall amount |
| threshold `T` | 0–1 | 0 | minimum detail, as a fraction of the image's detail range |
| oversharpening limit `L` | 0–1 | 0.2 | below 1, enables the min/max clamp |
| highlight strength `kH` | 0–1 | 0.5 | factor for d < 0 (pixel brighter than its surroundings) |
| shadow strength `kS` | 0–1 | 0.5 | factor for d ≥ 0 (pixel darker than its surroundings) |
| dark limit `DL` | 0–1 | 1.0 | the render uses `D = 1 − DL`; pixels whose blur is below D are "dark" |
| dark mode flag | bool | false | changes how dark pixels are treated (§3 step 3) |
| auto preset | 0–4, or 5 = none | 2 | picks radius and power from the per-scanner preset table (§4) |

## 2. Helper images [V]

- **G (grey):**
  - Single channel, same depth as the input.
  - [V] Computed as `(int)(0.299·R + 0.587·G + 0.114·B + 0.5)` in float32, then clamped to
    [0, S]. These are the Rec. 601 weights of the shared saturation renderer; see
    `color-adjust.md` §1.4. This resolves Q1.
- **U (blur):** G convolved with a normalised Gaussian kernel K:

  ```
  n   = min(4·ceil(r) + 1, 21)                         # odd, at most 21×21
  K(i,j) = exp( −(x² + y²) / (2·r²) ),  x = j − n/2 + 0.5,  y = i − n/2 + 0.5   (i,j = 0..n−1)
  K  /= ΣK                                             # normalised [I: normaliser routine not opened]
  ```

  - r is the effective radius of §5, clamped to [0.1, 23].
  - Above r = 5 the kernel is truncated to 21×21.
  - The reference software's edge handling is not established [I]. **Ours:** clamp-to-edge. A tap
    outside the image reads the nearest edge pixel (`x` clamped to `[0, w − 1]`, `y` to
    `[0, h − 1]`). The 2-D kernel is applied as two 1-D passes (rows, then columns) with the
    same weights, which gives the same result because the Gaussian is separable. The row
    pass keeps float32 sums; the column pass rounds half up to 16 bits (`imgproc::local::blur`).
- **M (local min/max):**
  - Built only when L < 1.
  - Two channels per pixel: the minimum and maximum of G over a **square window of
    (2R + 1) × (2R + 1)** pixels centred on the pixel [V].
  - **R is the kernel size n** of the blur above, not the radius r [V]:
    `R = clamp(trunc(4·ceilf(r) + 1), 1, 21)`, with r the effective radius. So the default
    r = 1 gives R = 5, an 11 × 11 window.
  - Computed separably: the min/max along each row first, then the min/max of those along
    each column. The result is the same as the direct square window [V].
  - The window reads into the bitmap's border margin. What fills that margin in the
    original is not established [I]. **Ours:** clamp-to-edge, as for the blur, so the
    window at an edge pixel covers only real pixels (`imgproc::local::min_max`).
  - **Ours, GPU preview with several frames:** the frame edge counts as the image edge, so a
    frame is sharpened as if cropped first, as the CPU path does (`detail_filters.wgsl`).
- **Detail range:**
  - Only when T > 0: `dmin` and `dmax` are the minimum and maximum of |U − G| over the image.
  - If T = 0, set both to 0.

## 3. Per-pixel rule [V]

S = 255 (8-bit) or 65535 (16-bit). For each pixel with grey g, blur u, and input channels c_k:

```
d = u − g
if |d| ≤ T·(dmax − dmin):            leave pixel unchanged          # threshold
elif u < round(D·S):                  # dark region
    if dark-mode flag:
        if g ≠ 0:  c_k ← clamp( round( c_k · (u/g + 1) · 0.5 ), 0, S )   for every channel
        else:      every channel ← S
    else:          leave pixel unchanged
else:
    k     = (d < 0) ? kH : kS
    delta = round( round(d · k) · P )
    if L < 1:                         # oversharpening clamp
        a     = (P / 5) · L
        upper = round( M.max · (1 − a) + a·S )
        lower = round( M.min · (1 − a) )
        if g − delta > upper:  delta = g − upper
        elif g − delta < lower: delta = g − lower
    c_k ← clamp( c_k − delta, 0, S )  for every channel (alpha included in RGBA)
```

**Notes:**
- `round(x)` is `(int)(x + 0.5)`, i.e. round half up for positive values and truncation toward
  zero after adding 0.5 for negative values.
- The arithmetic is float.
- The filter does nothing when P = 0 and the dark-mode flag is off.
- Alpha is sharpened along with the color channels in RGBA [V]. A Rust implementation should
  skip alpha.

## 4. Auto presets [V]/[I]

When the auto preset is 0–4:
- A per-scanner preset table, keyed by scanner family and resolution, supplies `r` and `P`.
  P is stored as a percentage and divided by 100.
- Every other setting is reset to its default:

  | Setting | Value |
  |---|---|
  | T | 0 |
  | L | 0.2 |
  | kH | 0.5 |
  | kS | 0.5 |
  | dark-mode flag | off |
  | DL | 1.0 |

- There are preset classes for many scanners, including the Perfection V700. [I] The GT-X980
  (V800/V850) most likely maps to the V700 table or to a generic default (Q2).
- Tune our own radius and power per
  dpi.

### 4a. ScannerCraft presets and ranges (our choice, 2026-11-22)

ScannerCraft offers one sharpening method, Unsharp Mask. The Richardson–Lucy deconvolution
alternative it had before was removed because its results looked worse.

The Presets list holds five entries. The user chose the values. Power is in percent (the
filter gets P = Power / 100), radius in pixels at full resolution. Every preset sets T = 0 and
leaves the expert settings at the defaults of §1.

| Preset | Power % | Radius px |
|---|---|---|
| Very Light | 100 | 0.9 |
| Light | 125 | 1.1 |
| Normal (default for a new frame) | 175 | 1.6 |
| Strong | 250 | 2.2 |
| Very Strong | 325 | 2.6 |

- The values are the same at every resolution; they are not keyed by scanner or dpi.
- Slider ranges: Power 0–400 %, Radius 0.1–3.5 px, Threshold 0–100 %.
- The list shows a preset's name while Power, Radius and Threshold hold exactly its values
  (Threshold 0), and "Custom" otherwise. Moving a slider therefore switches it to Custom.
- A saved setting outside these ranges (an older job with Power 500, say) is used as saved
  until a slider is moved.

## 5. Preview scaling [V]

When the filter runs on a downscaled preview (scale factor s = preview size / full size):
- radius_eff = r · s, clamped to [0.1, 23].
- P_eff = P / ((2/s + 1)/3)^0.7.

At full resolution, s = 1 and both are unchanged. This keeps the preview's look close to the
final scan.

## 6. Open questions

- **Q1.** ~~The grey conversion weights.~~ Resolved: Rec. 601 with round-half-up (§2).
- ~~**Q2.** The preset table values and which table the GT-X980 uses.~~ **Not needed
  (2026-11-28):** ScannerCraft uses its own presets (§4a). The reference software's values stay
  unknown.
- **Q3.** Mostly resolved: the min/max window is square, (2R + 1)², with R = the blur
  kernel size (§2) [V]. **Ours decided (2026-11-28):** clamp-to-edge for both the blur and
  the window (§2). Still open, for bit-exact output at the image edges only: what fills the
  original's border margin. *Not needed by ScannerCraft (ours clamps); open for full
  coverage.*
