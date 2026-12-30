# Spec: color adjustments (Saturation, Selective Color, color-to-grey)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

S = 65535 for 16-bit data (255 for 8-bit). Arithmetic is float32 unless stated.

## 1. Saturation [V]

### 1.1 Settings

| Setting | Range | Default |
|---|---|---|
| saturation `s` | 0–4 (outside → reset to 1); UI slider `v` in −50…+150 mapped by `s = (v + 50) / 50` [V] | 1.0 (`v = 0`) |
| protect saturated colors | bool; UI toggle button **A** (adaptive, true) / **C** (classic, false) [V] | true |
| luma weights (wR, wG, wB) | — | 0.299, 0.587, 0.114 (Rec. 601) |

### 1.2 Per-pixel rule (RGB)

- **Pass-through:** if s = 1 or the image has fewer than 2 channels, the output is a copy.
  Grey images are copied unchanged.
- Otherwise, for each pixel (R, G, B):

  ```
  Y   = wR·R + wG·G + wB·B                     # float32
  k   = Y · (1 − s)                            # in double
  c'  = c·s + k            for c in R, G, B
  if protect and s > 1:
      mx = max(R,G,B); mn = min(R,G,B)
      sat0 = (mx == 0) ? 0 : (mx − mn)/mx      # HSV saturation of the input, in double
      c'  = c'·(1 − sat0) + c·sat0             # already-saturated pixels are boosted less
  out_c = trunc( clamp(c', 0, S) )
  ```

  - s < 1 desaturates towards luma; s = 0 gives grey.
  - Protection applies only when boosting (s > 1).

### 1.3 CIELab images (color mode 5)

- L is unchanged.
- a* and b* are scaled about the neutral code 32768:
  `out = trunc(clamp(32768 − (32768 − v)·s, 0, S))`.

### 1.4 The shared grey conversion [V]

The saturation renderer also provides the **grey image** that USM and legacy grain reduction use. That
closes USM Q1 and grain reduction Q1:

```
G = (int)(wR·R + wG·G + wB·B + 0.5)        # float32 sum, then clamped to [0, 65535]
```

- The default weights are the Rec. 601 ones above.
- The grey image is allocated with the bitmap's border margin. Border pixels are converted
  the same way.
- Grey or Lab input: channel 0 is copied straight through.

## 2. Selective Color Correction (SCC) [V]

SCC works in **CMY** space: C = S − R, M = S − G, Y = S − B. Each pixel's amount of a
"source color" is measured, and scaled ink corrections are added to C, M and Y. There are
two modes: 6-color and 12-color (by hue sector).

### 2.1 Settings (validated ranges)

| Setting | Range |
|---|---|
| matrix type | 0 = 6-color, 1 = 12-color |
| 6-color matrix | 6 rows × 6 columns, int16, each in −200…200 (reset to 0 outside) |
| 12-color matrix | 6 rows × 12 columns, int16, each in −200…200 |
| HSL tables (6 and 12 colors) | per color: H −200…200, S −66…66, L −100…100 (Q1) |
| ACR | −50…50, default 0 (Q2) |
| current color index | 0–5 or 0–11 (UI state) |
| color locks | 6 or 12 booleans (UI state) |
| 6 per-color preset values (R, G, B, C, M, Y) | −200…200 |
| optional mask | 8-bit selection mask; pixels where it is 0 are left unchanged |

Matrix values are percentages: m = value / 100 (double). An all-zero matrix → the output is
a copy.

**Matrix rows** are the corrections applied (the same in both modes):

| Row | Adds to | Meaning |
|---|---|---|
| 0 | M and Y | more/less red |
| 1 | C and Y | green |
| 2 | C and M | blue |
| 3 | C | cyan |
| 4 | M | magenta |
| 5 | Y | yellow |

### 2.2 6-color mode

Columns are the source colors, measured on the **original** CMY of the pixel (integers):

| Column | Source color | Amount a |
|---|---|---|
| 0 | red | min(M, Y) − C |
| 1 | yellow | Y − max(C, M) |
| 2 | green | min(C, Y) − M |
| 3 | cyan | C − max(M, Y) |
| 4 | blue | min(C, M) − Y |
| 5 | magenta | M − max(C, Y) |

```
C', M', Y' = C, M, Y
for row j in 0..5, column i in 0..5 with m[j][i] ≠ 0:
    if a_i > 0:
        d = round_half_away_from_zero(a_i · m[j][i])        # double → int
        add d to the inks of row j (table above)
R = S − clamp(C', 0, S), etc.   (C' ≤ 0 → R = S; C' ≥ S → R = 0)
```

Note the column order (R, Y, G, C, B, M) differs from the row order (R, G, B, C, M, Y).

### 2.3 12-color mode

1. **Hue of the CMY triple.**
   - mx and mn are the indices of the maximum and minimum of (C, M, Y).
     - Ties: max = M if C < M, else C, then Y if Y > that. Min = M if M < C, else C, then
       Y if Y < that.
   - Δ = max − min. If |Δ| ≤ 10⁻¹², h = 0. Otherwise:

     | max | min | h |
     |---|---|---|
     | C | Y | 4 − (C − M)/Δ |
     | C | M | 2 + (C − Y)/Δ |
     | M | C | 6 − (M − Y)/Δ |
     | M | Y | 4 + (M − C)/Δ |
     | Y | M | 2 − (Y − C)/Δ |
     | Y | C | (Y − M)/Δ |

2. **Starting sector.**
   - t = 2h + 0.5 if h > 0, else 2h − 0.5.
   - k = (int)t − 1, plus 12 if negative.
   - The pixel is corrected by the **three** sectors k, k+1, k+2 (mod 12).
3. **Amount for sector i** (c, m, y = the original CMY):

   | i | a_i |
   |---|---|
   | 0 | m < y ? 2m − c − y : 2y − c − m |
   | 1 | 2·min(min(m,y) − c, y − max(c,m)) |
   | 2 | c < m ? y − 2m + c : y − 2c + m |
   | 3 | 2·min(min(c,y) − m, y − max(c,m)) |
   | 4 | y ≤ c ? 2y − c − m : 2c − m − y |
   | 5 | 2·min(min(c,y) − m, c − max(m,y)) |
   | 6 | m < y ? m − 2y + c : y − 2m + c |
   | 7 | 2·min(min(c,m) − y, c − max(m,y)) |
   | 8 | c < m ? 2c − m − y : 2m − c − y |
   | 9 | 2·min(min(c,m) − y, m − max(c,y)) |
   | 10 | c < y ? c − 2y + m : y − 2c + m |
   | 11 | 2·min(min(m,y) − c, m − max(c,y)) |

4. **Noise threshold:** T = 15 (8-bit) or 0x0F00 = 3840 (16-bit). If a_i − T > 0, let
   d = a_i − T. Then for each of the six rows,
   v_j = round_half_away_from_zero(d · m[j][i]), added to the row's inks as in §2.1.
5. **Output** as in 6-color mode.

### 2.4 Rust note

- Implement both modes exactly; the integer CMY arithmetic and rounding are fully determined.
- Our own presets.

## 3. Selective color to grey (SC2G) [V]

Converts color to a single grey channel with per-color brightness control. This is like a
B&W mixer.

| Setting | Range | Default |
|---|---|---|
| enabled | bool | — (off → output is a copy) |
| 6 luminance values (R, Y, G, C, B, M order of the 6-color columns) | −100…100 | 0 |
| grey weights (wR, wG, wB) | must sum to 1 within 10⁻⁵ relative, else reset | 0.299, 0.587, 0.114 |
| target color mode | forced to 1 (grey) when grey output is selected | |
| output pixel type | 0–9; reset to RGB16 (4) if > 9 | |

**Process:**
1. The output bitmap must be grey (color mode 1), otherwise the filter fails.
2. If any luminance value ≠ 0: build a 6-color SCC matrix where **every row** of column i
   is the luminance value L_i, and run it (§2.2) on a temporary RGB copy.
   - The net effect: a pixel's amount of color i adds 3·a_i·L_i/100 to C, M and Y equally.
   - Positive values darken that color, negative values lighten it [I: the UI sign may be
     flipped].
3. Grey = (int)(wR·R + wG·G + wB·B), using float32, **truncated** (no +0.5, unlike §1.4),
   then clamped to [0, S].

### 3.1 Rust note (`imgproc::color::ColorToGray`)

- Steps 2–3 are implemented exactly: the 6-color renderer of §2.2 with every row of column
  i set to L_i, then the truncated float32 weighted sum with the §3 weight reset.
- The UI value is "+ brightens that color", so L_i = −(UI value) [I: sign of the reference software
  UI unconfirmed]. Each unit moves a pixel's grey by 3 % of its amount of that color.
- Our additions: the stage also runs for color output (the grey is written to all three
  channels), and optional toning is applied after the grey conversion. It runs at chain
  step 8a (pipeline order spec §1).

## 3a. Basic tone (our addition; Rust `imgproc::basic`)

**Our addition** [I: our design]. In the app's Picture Settings panel, six
controls replace the reference software's midtone / contrast / saturation sliders. (the reference software's
Shadow Recovery tool is no longer offered; the Shadows control covers it.) The stage runs
after gamma correction and before shadow recovery and saturation (order spec §1, step 11a).
All six at 0 leave the image unchanged, and the stage is skipped.

Input: 16-bit RGB or grey in the output encoding left by gradation, treated as gamma 2.2
for the light-linear steps [I]. Arithmetic in f32; results rounded to nearest 16-bit.

| Control | Range | Effect |
|---|---|---|
| Exposure e | −5..+5 EV | linear light × 2^e, per channel |
| Highlights h, Shadows s | −100..+100 | local gain in linear light, the same for R, G, B: EV = 1.5 · (s/100 · (1 − L)³ + h/100 · L³) |
| Blacks b | −100..+100 | x + 0.15 · b/100 · (1 − x)³ |
| Whites w | −100..+100 | x + 0.15 · w/100 · x³ |
| Contrast c | −100..+100 | x − 0.15 · c/100 · sin(2πx): an S-curve about 0.5, monotonic for \|c\| ≤ 100 |

- L, the neighbourhood brightness, is 0.6 · blur(Y) + 0.4 · Y. Y is the encoded luma with
  Rec. 709 weights (the value itself for grey), and blur is three passes of a box blur
  with radius max(2, round(0.02 × the shorter image side)) px, edges clamped. Because the
  radius is relative to the image, a preview and the full scan behave alike.
- Order per pixel: exposure, then the local gain (both in linear light), then re-encode,
  then the curve: blacks, then whites, then contrast, clamped to 0..1. The curve is
  sampled at 4096 + 1 points and interpolated linearly.
- [HW, 2026-11-21] On a dense E100 slide (zoom preview, 1600 ppi), Shadows +60 opened up
  the carved stone in the shadowed tympanum and doorway. The bright arch stayed put, and
  no halos were visible at the light–dark edges.
- [I] An edge-aware base (for example a guided filter on log luminance) would cut halos
  further at very strong edges; not done yet.
## 3b. Slide film color from dye spectra (our addition; Rust `imgproc::slidefilm`)

**Our addition** [I: our design]. A scanner sees a slide through
three fairly broad color channels, while the eye sees the full spectrum the slide passes.
Scanner RGB therefore renders slide colors flatter than a viewer sees them on a light
table. Kodachrome shows this most: its dyes differ from E-6 dyes, and a plain scan of it
looks muted. When the film's three dye spectra are known, this stage rebuilds the viewed
color.

**Where it runs.** On the linear raw data (65535 = clear film), after multi-exposure and
descreening and before the tone input (order spec step 2b). It runs only for Positive and
frames whose Slide Film panel names a film, and only when the strength is
above 0. Grey (1-channel) data passes unchanged. RAW output skips it.

**Films & external storage (`slides.filmdb`, `SLIDEDB 1`).** Like negative profiles
(`profiles.filmdb`), slide film profiles are stored outside the application binary in a
plain-text, tab-separated `SLIDEDB 1` database (`slides.filmdb`), keyed by
`(Vendor, Type, ISO/ASA)`. Each record holds `SLIDE <vendor> <type> <iso>`, `IR_MODE`
(`kodachrome` or `slide`), `FWHM <nm>` (default `70.0`), and three 71-sample rows
(`CYAN`, `MAGENTA`, `YELLOW`) over 400..750 nm in 5 nm steps. User-created or edited
profiles are saved to `slides.filmdb` in the ScannerCraft config folder and merged on top
of the shipped database, keeping shipped base profiles protected and revertible.

Shipped stocks:
- **Kodak:** Kodachrome 64 (`IR_MODE kodachrome`) and Ektachrome 100D (derived from the
  MIT-licensed `spectral_film_lut` data; see `THIRD-PARTY-NOTICES.md`).
- **Fujifilm:** Velvia 50 (`AF3-0221E2`), Velvia 100 (`AF3-202E`), Provia 100F (RDP III;
  Provia 400F shares the same dye curves), and Astia 100F (RAP 100F, from the Fujifilm
  Professional Film Data Guide), digitized from Fujifilm's published Spectral Dye Density
  Curves.

**Model.** All in f64 while building the table. Index i runs over the 71 wavelengths λ_i.

| Item | Definition |
|---|---|
| Dye amounts | c = (c_C, c_M, c_Y) ≥ 0, at most 5 |
| Film transmittance | T(λ) = 10^−(c_C·E_C(λ) + c_M·E_M(λ) + c_Y·E_Y(λ)), with E the dye densities |
| Scanner channels | Gaussians centred at 610, 540 and 455 nm (R, G, B), full width at half maximum w = 70 nm, each normalised to sum 1 over the samples [I: the scanner's responses are not published; see below] |
| Scanner density | d_k(c) = −log10 Σ_i S_k(λ_i)·T(λ_i), floored at 10^−12 inside the log |
| Viewing light | a black body at 6500 K (Planck's law, c1 = 3.741771852e−16, c2 = 1.438776877e−2) |
| Observer | CIE 1931 2° color matching functions, multi-lobe Gaussian fit of Wyman, Sloan & Shirley (2013) |
| Viewed color | XYZ = Σ_i P(λ_i)·cmf(λ_i)·T(λ_i), scaled so clear film (c = 0) has Y = 1 |
| To output | Bradford adaptation from the clear-film white to D65 (0.95047, 1, 1.08883), then the XYZ→linear-sRGB matrix (3.2404542 −1.5371385 −0.4985314 / −0.9692660 1.8760108 0.0415560 / 0.0556434 −0.2040259 1.0572252) |

**Inverting the scan.** For scanner densities D = (D_R, D_G, D_B), find c with d(c) = D by
damped Gauss–Newton:
1. Start from c = D (or from the previous solution along a path).
2. Up to 40 times: residual r = d(c) − D; stop when every |r_k| < 10⁻⁷. Jacobian J by
   forward differences (step 10⁻⁵). Step s = (JᵀJ + 10⁻⁹·I)⁻¹ Jᵀr. Each step component is
   clamped to ±0.5, and c to 0..5 after the step.
3. Then output rgb = M · XYZ(c).

**Grey balance** [I: our choice]. Without it, scanner-neutral input renders slightly yellow
in the shadows (Kodachrome 64 at w = 70 nm: blue/green ratio 0.90 at transmittance 0.1,
0.82 at 0.01). Along the grey axis D = (d, d, d), d = 3.5·k/256 for k = 0..256 (solved in
order, each starting from the last), the output o(d) is measured. The gains are
g_k(d) = Y(d)/o_k(d), with Y = 0.2126·o_R + 0.7152·o_G + 0.0722·o_B and gain 1 where
o_k ≤ 10⁻⁹. Every table node is multiplied per channel by g at its mean density (linear
interpolation between the 257 samples). Scanner-neutral input therefore stays neutral and
keeps its luminance.

**Table.** 33 nodes per axis over density 0..3.5 (transmittance 1..10^−3.5), red axis
slowest. A node's value is the grey-balanced linear sRGB, stored as f32. The table is built
once per (film, w) and kept for the session; building it takes about 0.3 s on 8 cores.

**Per pixel** (f32). For each channel v (0..65535), D = −log10(max(v, 0.5)/65535). The grid
position is clamp(D/3.5, 0, 1)·32. A 65536-entry table of positions serves images with more
than 4096 pixels. Then:
- out = trilinear(table) · 65535;
- result = v + s·(out − v), with s = strength/100;
- round to nearest, clamp 0..65535.

| Control | Range | Default |
|---|---|---|
| Vendor (Slide Film panel) | `None` or any vendor in `slides.filmdb` (`Fujifilm`, `Kodak`, custom…) | `None` |
| Type | Film types under the selected vendor (`Velvia`, `Provia`, `Astia`, `Kodachrome`, `Ektachrome`, …) | — |
| ISO/ASA | ISO/ASA entries under `(Vendor, Type)` (`50`, `100`, `100F`, `64`, `100D`, …) | — |
| Strength | 0..100 % | 100 % |
| Edit / Save Custom Profile… | Opens the Slide Profile Editor (`slides.filmdb` in config dir) to inspect, tune (per-dye shift/width/density, FWHM, IR mode), paste/import curves, save, delete, or revert custom profiles | — |

- Our Image Type menu has only Positive and Negative; slide stocks are chosen here by
  Vendor / Type / ISO. Profiles marked `IR_MODE kodachrome` (Kodachrome 64) automatically
  switch infrared dust removal to its Kodachrome mode (infrared dust removal spec). The
  panel is hidden for Negative frames and RAW output; its Reset restores `None` and 100 %.
- CLI: `--slide-film <name>` accepts any stock in `slides.filmdb` by slug (`kodachrome64`,
  `ektachrome100d`, `velvia50`, `velvia100`, `provia100f`, `astia100f`, …) or
  `Vendor/Type/ISO` (`Fujifilm/Velvia/50`); `--film-strength` (percent) and optional
  `--channel-width` (w in nm, 10..200). Profiles with `IR_MODE kodachrome` automatically
  select the Kodachrome infrared dust mode (`process` and `clean`).

**Choosing w** [I]. The scanner's channel responses are unknown, and they control how much
color the model adds. On a Kodachrome 64 test slide (Taos street scene, per-channel
auto levels afterwards) the measured mean CIELab chroma and sky color (L*, a*, b*) were:

| Rendering | Mean chroma | Sky |
|---|---|---|
| No film color | 9.3 | 35.3, 1.5, −25.1 |
| w = 40 nm | 10.5 | 35.3, −3.5, −25.4 |
| w = 70 nm | 11.5 | 33.9, 2.6, −31.0 |
| w = 100 nm | 15.1 | 32.0, 12.4, −39.2 (purple) |
| The reference software, Kodachrome-profiled | 12.8 | 35.8, −2.6, −30.2 |

With Status A densitometer responses in place of the Gaussians, the model barely changes
the image (chroma 9.3 → 9.4). w = 70 nm matches the reference sky and keeps the road
neutral. [HW, 2026-11-22] Through the full CLI pipeline (`--auto`, 8-bit), Kodachrome 64
gave chroma 11.6, sky 38.0, 2.6, −30.8 and road 49.3, 0.4, −2.8. Without film color the
same scan gave chroma 8.5 and sky 38.0, −0.4, −22.1.

## 4. Open questions

- **Q1.** How the per-color HSL tables (H, S, L) are applied. The renderer path is not established; they are probably converted to matrix entries by the UI. **Ours decided:** ScannerCraft has no per-color HSL tables; selective color is the CMY ink matrix of §2 only. *The reference software's path: open for full coverage.*
- **Q2.** What "ACR" (−50…50) does. Likely "adaptive color restoration"; not established. **Ours decided:** not implemented (no ACR control). *Open for full coverage.*
- **Q3.** Whether SCC also supports Lab or grey input (only RGB8/RGB16 instances seen). **Ours decided:** RGB only. Our working images are RGB, and a grey output is made after selective color by color-to-grey (§3). *Open for full coverage.*
- **Q4.** (§3b) The scanner's true channel responses. A measured set (for example from an IT8 slide target, or a monochromator) would replace the Gaussian model and its width w; with it, the Kodachrome and E-6 renderings could be checked against spectrophotometer readings of the same slides. *Needs hardware or a measurement: an IT8 slide target scan, or monochromator readings.*
- **Q5.** (§3b) Whether grey balance should follow the film's own neutral scale instead of scanner-neutral. [HW, 2026-11-27] Velvia 50 (RVP 50) tested on four 2400 ppi 645 raw scans (`testdata/rvp50-2026-11-27/Image_01..04_rvp.tif`): with w = 70 nm, mean CIELab chroma rises from 19.8 / 16.9 / 10.1 / 10.6 (no film) to 28.9 / 24.7 / 14.5 / 15.4 while keeping whites and skin tones neutral. Velvia 50, Velvia 100, Provia 100F, and Astia 100F added from Fujifilm's published Spectral Dye Density Curves. **Ours decided:** scanner-neutral grey balance (§3b), which keeps whites and skin tones neutral in that test. The film's own neutral scale stays a possible option, not the default.
