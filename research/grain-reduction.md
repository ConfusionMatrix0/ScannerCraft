# Spec: grain and noise reduction (grain-reduction-equivalent, classical variant)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Scope: two grain reduction implementations [V]

The reference software ships two grain filters under the grain reduction name:

| Variant | What it is | In this spec |
|---|---|---|
| **Grain reduction (current)** | A neural network run on the GPU (Vulkan) over image tiles, with a single strength setting, an optional auto-strength, and Light/Medium/Strong presets | Interface only, later (see README roadmap). No trained model is specified or included |
| **Legacy grain reduction** | A classical filter: luminance blur, then a thresholded pull of each pixel towards the blur | Fully specified below |

The rest of this document covers the legacy variant. It is cheap, deterministic and easy to
reproduce bit-exactly, which makes it a good baseline for the Rust `imgproc` crate. A better
classical denoiser can be added later as a separate filter.

## 1. Overview [V]

Legacy grain reduction is structurally the inverse of the USM filter (see `unsharp-mask.md`) and shares
its helper images:

1. Build a single-channel **grey** image G from the input (same conversion as USM).
2. Blur G with a small Gaussian to get U.
3. Per pixel, compute `d = U − G`. If the difference is **small** (below a threshold, so likely
   grain) and the local brightness U is **not above** a tone limit, add a scaled `d` to every
   channel. This moves the pixel's luminance towards the blurred value. Larger differences
   (real edges and detail) are left alone.

Because the same amount goes to every channel, hue is broadly preserved and only luminance
grain is reduced. Chroma noise is not treated.

**Formats:** the 16-bit RGBA path is verified; renderers for other formats exist (8-bit and
16-bit, grey/RGB/RGBA) [V: present; I: identical rule with S = 255 for 8-bit].

## 2. Settings [V]

The settings block has the same fields and persisted keys as USM. Only some of them affect
legacy grain reduction output.

| Setting | Default | Used? | Role |
|---|---|---|---|
| power `p` | 0.4 | yes | Strength. The filter is **off** when p = 0. Clamped to [0, 1] at render time |
| threshold `t` | 0.04 | yes | Grain amplitude limit. Render value `T = clamp(t/10, 0, 0.01)` |
| tone limit `D` | 1.0 | yes | Only pixels whose blur U ≤ D·S are changed. Clamped to [0, 1] |
| radius `r` | 1.0 | yes | Blur radius in px. No UI control in the legacy dialog [I], so in practice it stays at 1.0 |
| oversharpening limit `L` | 0.2 | no effect | When L < 1 a local min/max image is built, but the render does not read its values |
| highlight / shadow strength | 0.5 / 0.5 | no | Passed to the renderer but unused |
| dark-mode flag | false | no | Passed to the renderer but unused |
| preset index | 0 | no | Persisted only |

**UI:** the legacy dialog has three sliders: power, threshold and "dark limit" (the tone
limit). A non-linear slider codec exists for power (Q2).

**Validation:** settings are copied to the committed set without range checks. All clamping
happens when the render parameters are built (above).

## 3. Helper images [V]

S = 65535 for 16-bit (255 for 8-bit [I]).

- **G (grey):** single channel, same depth as the input. The same conversion as USM [V]:
  `(int)(0.299·R + 0.587·G + 0.114·B + 0.5)`, clamped (see `color-adjust.md`
  §1.4).
- **U (blur):** G convolved with a normalised Gaussian kernel:

  ```
  r_eff = r · s                       # s = preview scale; 1 at full resolution
                                      # (skipped when the "no scaling" flag is set)
  r_eff = min(r_eff, 23)
  R     = max(1, round_half_up(r_eff))            # integer radius
  n     = 2R + 1                                  # kernel is n × n
  K(i,j) = exp( −((i − R)² + (j − R)²) / (0.5·R²) ),   i,j = 0..2R
  K     /= ΣK                                     # normalised [I: normaliser not opened]
  ```

  - The kernel's σ is R/2.
  - With the default r = 1, R = 1: a 3×3 kernel with centre weight 1, edge weights e⁻² and
    corner weights e⁻⁴ before normalisation. Previews (s < 1) also give R = 1.
  - Kernel values are computed in double and stored as float32.
  - [I] Edge handling: the same convolution routine as USM; clamp-to-edge is recommended.
- **Min/max image:** built only when L < 1 (true at the default 0.2). The render requires it to
  exist but never reads it. A re-implementation should skip it.

## 4. Per-pixel rule [V]

Render parameters:

```
p  = clamp(power, 0, 1)
k  = 16·p                      # "P" in the renderer
T  = clamp(t / 10, 0, 0.01)
D  = clamp(toneLimit, 0, 1)
tT = (int)(T·S + 0.5)          # threshold in levels: 0..655 for 16-bit
tD = (int)(D·S + 0.5)          # tone limit in levels
```

If p = 0, the output is a copy of the input. Otherwise, for each pixel with grey g, blur u
(both integers) and channels c_i:

```
d = u − g                                   # signed integer
if |d| ≤ tT and u ≤ tD:
    delta = trunc_toward_zero( float(d) · k / 3 )      # float32 arithmetic
    for every channel c_i (alpha included in RGBA):
        c_i ← clamp(c_i + delta, 0, S)
else:
    leave the pixel unchanged
```

**Notes:**
- The pixel moves **towards** the blur. The luminance change is `delta ≈ (16p/3)·d`.
  - At p = 3/16 ≈ 0.19 the pixel's grey lands exactly on U, i.e. grain inside the threshold is
    fully removed.
  - At the default p = 0.4 the gain is ≈ 2.13, which overshoots: grain is inverted rather than
    removed. Whether this is intended, or whether typical stored powers are lower, is open
    (Q2).
- The tone limit keeps changes to pixels at or below D. With the default D = 1, all tones are
  affected. The UI tooltip describes the slider as excluding darker tones as its value rises,
  so the UI may store `1 − slider` (Q3).
- Alpha is changed along with the color channels in RGBA [V]. A Rust implementation should
  skip alpha.
- Processing is row-parallel with no cross-row dependency, so the output is deterministic.

## 5. Recommendations for the Rust implementation [I]

- Implement legacy grain reduction exactly as above as `grain_classic`, sharing the grey, blur and
  kernel code with USM.
- Expose the gain `k` directly, or clamp p to [0, 3/16] in the UI, to avoid the overshoot
  regime unless hardware tests show it looks better.
- For stronger grain reduction, add an independent classical denoiser (for example
  non-local means or a wavelet shrinkage filter on luminance) as a separate filter. That is a
  design choice of ours, not part of the reference software behaviour.
- The current ML grain reduction is replaced by a pluggable model stage (see README roadmap: "ML stage
  interfaces").

## 6. Open questions

- **Q1.** ~~Grey conversion weights.~~ Resolved: Rec. 601 (see USM §2).
- **Q2.** The power slider codec: how slider position maps to stored p, and so the typical
  working range of the gain k. **Ours decided:** the Grain Reduction slider (0–100) is
  `p = slider / 100`, so k = 16·p reaches 16 at full strength. *The original's codec: open for
  full coverage.*
- **Q3.** Whether the dialog stores the "dark limit" slider directly as D or as 1 − slider.
  **Ours decided:** no dark-limit control; D stays 1.0, so every tone is filtered. *Open for
  full coverage.*
- **Q4.** Which of the two filters is the default. *Not needed by ScannerCraft (ours has one
  classic filter); open for full coverage.*
