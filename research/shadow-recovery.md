# Spec: Auto Adaptive Contrast Optimisation (shadow recovery)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Overview [V]

Shadow recovery is a **shadow-recovery** filter. Pixels whose grey value is in the shadow range get
three treatments:
- a gamma lift;
- a small local contrast stretch, using the neighbourhood min/max;
- optionally, partial desaturation of the lifted color.

The result is blended back into the original with a weight that falls smoothly to zero at
the top of the shadow range. Midtones and highlights are unchanged.

It uses the same helper images as USM and legacy grain reduction:
- **G:** the grey image (Rec. 601, see `color-adjust.md` §1.4);
- **MM:** a two-channel local min/max image of G.

## 1. Settings [V]

| Setting | Range | Default |
|---|---|---|
| matrix size | 1–4 (outside → 3) | 3. The min/max window radius is 2^size: 2, 4, 8 or 16 [V] |
| strength `st` | 0–100 (outside → 50) | 50 |
| shadow width `w` | 0–100 (outside → 25) | 25. The size of the shadow range in % of full scale |
| saturation `sa` | 0–100 (outside → 25) | 25 |

## 2. Tables [V]

The arithmetic is double precision unless noted. S = 65535.

```
W   = w · 65535 / 100                     # shadow range, double
Ws  = trunc(W + 0.5)                      # integer
γ   = 1 + 1.2 · st / 100                  # [I: inferred from table continuity, see note]
K   = trunc( W / (w/100)^(1/γ) + 1 + 0.5 ) − 1

L[v] = (int)( K · (v/65535)^(1/γ) + 0.5 )     for v ≤ Ws     # gamma lift (Gamma-filter LUT routine)
L[v] = v                                      for v > Ws

Wt[v] = (max(0, 1 − v²/W²))²   for v ≤ Ws (only if w > 0)   # smooth fade weight
Wt[v] = 0                      for v > Ws
```

**Note on γ:**
- The LUT routine is the Gamma filter's (`tone-gamma.md` §1). Its output scale is
  K.
- With the γ above, L(Ws) = W, so the lifted curve meets the identity exactly at the top of
  the shadow range. That is the evidence for the γ formula: the exponent argument is not
  directly visible in the call.

## 3. Per-pixel rule (RGB, 3 channels) [V]

Inputs: the pixel (c₀, c₁, c₂), its grey g = G(x, y), and its local min/max (mn, mx) from MM.

```
lo = max(0, mn − 2570);  hi = min(65535, mx + 2570)          # 2570 = 1/25.5 of full scale
k  = 65535 / (hi − lo)
c1_i = clamp( c_i + 0.1·((c_i − lo)·k − c_i), 0, 65535 )     # 10 % towards a local stretch (float32 store)

f    = L[min(g, 65535)] / g                                  # float32 gain from the grey lift
c2_i = c1_i · f
Y2   = 0.299·c2₀ + 0.587·c2₁ + 0.114·c2₂                     # double
c3_i = clamp( c2_i + (Y2 − c2_i)·(100 − sa)/100, 0, 65535 )  # the saturation slider keeps sa % of color
out_i = (int)( (c3_i − c_i)·Wt[g] + c_i + 0.5 )
```

**Grey images (1 channel):** the lift is applied directly:
`out = (int)((L[c1] − c)·Wt[c] + c + 0.5)`, where c1 is the stretched value.

**Notes:**
- Outside the shadow range (g > Ws) the weight is 0 and the pixel is unchanged.
- g = 0 gives a division by zero in the reference software (f = ∞, so c3 is clamped to 65535 or NaN).
  Wt[0] = 1, so this matters. **Ours:** f = 1 when g = 0 (no gain; the 10 % local stretch
  and the desaturation still apply), `imgproc::shadows` [I]. Only pure-black grey pixels
  are affected; any g ≥ 1 uses the formula above.
- With sa = 0, the lifted shadows become fully grey before blending; sa = 100 keeps the
  full color.

## 4. Open questions

- **Q1.** *Resolved [V]:* the min/max cell size is `trunc(pow(2, matrix size))`, so
  sizes 1–4 give cell size 2, 4, 8, 16 and the default 3 gives 8. Verified in the min/max
  builder: the grey image is partitioned into coarse `R × R` cells to collect per-cell
  `(min, max)`, upscaled back to full image size, and **Gaussian-blurred** so local
  contrast stretching stays smooth without hard square blocks.
- **Q2.** The reference software's behaviour at g = 0 (see the note above). **Ours decided:** f = 1
  (§3 notes). The reference software's result there (65535 or NaN) is a defect we do not reproduce.
- **Q3.** Confirm the γ formula of §2 on hardware. *Needs a comparison: the same raw through
  both programs with shadow recovery at a few strengths (as for tone Q8).*
