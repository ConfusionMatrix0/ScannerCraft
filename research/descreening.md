# Spec: Descreening (halftone removal for printed originals)

**Status:** a behavioural specification at the structural level.

Descreening matters only for scans of printed matter (newspapers, magazines, art prints),
not film. It is included for completeness.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. Settings [V]

| Key (persisted) | Meaning |
|---|---|
| `DescreeningFrequency` | screen ruling of the original print, in lines per inch (lpi) |
| `DescreeningFrequencyAuto`, `DescreeningAutoMode` | estimate the ruling automatically (Q2) |
| `DescreeningRaster` | preset raster class (newspaper / magazine / art print) |
| `DescreeningThreshold` | "Retain text" threshold, 0–100. Higher keeps more text sharp but descreens less (UI tooltip) |
| `DescreeningMulti` / `DescreeningTextSmoothness` | size of the smoothing window applied to the text map (clamped to 1…20) |
| `DescreeningSaturation` | [I] a color/saturation option of the descreened result (Q3) |
| `DescreeningHighRes` | high-resolution mode (Q3) |
| `DescreeningMaskID`, `DescreeningUseMaskID`, `Descreening_MaskOp` | restrict the filter to a user mask |

**Notes:**
- Built-in presets are "Newspaper", "Magazine" and "Fine art print". They use the
  conventional print screen rulings of 85, 133 and 175 lpi. These are industry-standard
  values.
- The filter warns if the scan resolution is too low relative to the ruling, and is only
  available in the 1:1 or HQ preview.

## 2. Algorithm [V]/[I]

The filter runs on all bitmap types (8/16-bit, grey/RGB/RGBA, float). For each image:

1. **Screen period.** p = (image dpi) / (screen lpi), as an integer, clamped to
   [1, bitmap border margin].
2. **Low-pass kernel.**
   - Build a p × p kernel and normalise it to sum 1. [I] This is a box over one halftone
     cell.
   - Then derive a smoother square kernel of odd size 2r+1 from it. [I] Probably by
     self-convolution, giving a tent/pyramid shape that removes the screen frequency and its
     harmonics.
3. **Descreened image D:** convolve the input with that kernel.
4. **Text/detail map T:**
   - Convolve with a second (detail) kernel, giving a float map.
   - Normalise it by its maximum, so T ∈ [0, 1].
   - If the smoothing setting m > 0: smooth T with an m×m box (m clamped to 1…20) and
     normalise again.
5. **Compose (hard switch):** per pixel, compare T with t = Threshold / 100.
   - One branch keeps the original pixel; the other takes D.
   - [I] Pixels with T ≥ t (strong edges, such as text) keep the original pixel, and the rest are
     descreened. The polarity needs checking (Q1).
   - The arithmetic is double with truncation to the output type.

## 3. Rust recommendation [I]

- Implement it as above. A two-pass box blur of width p repeated twice approximates the tent
  kernel.
- Use a Sobel-magnitude detail map, normalised and box-smoothed, for T.
- Use a soft blend (smoothstep around t) instead of a hard switch, to avoid halos. This is a
  deliberate improvement.

## 4. Open questions

- **Q1.** The polarity of the compose step, and the exact detail kernel. *Not needed by ScannerCraft (descreening is for printed originals and was skipped by roadmap decision); open for full coverage.*
- **Q2.** The auto-frequency estimation, probably from the spectrum or autocorrelation peak. *Not needed by ScannerCraft (descreening is for printed originals and was skipped by roadmap decision); open for full coverage.*
- **Q3.** The roles of `DescreeningSaturation` and `DescreeningHighRes`. *Not needed by ScannerCraft (descreening is for printed originals and was skipped by roadmap decision); open for full coverage.*
