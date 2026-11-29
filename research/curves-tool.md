# Spec: Curves tool (point and region curves, as in general photo editors)

Status: **implemented** (2026-11-28): `imgproc::curves` (maths, tables, Refine Saturation),
`pipeline::chain` stage `curves`, the GPU post pass (`tone_color.wgsl` bit 4, binding 5;
parity test `gpu_curves_match_cpu`), and the panel `gui::app::curves`. Not yet checked by
hand in the app. Written after a tester asked for "curves
like the ones in every other photo editor". The reference software has no such tool (its
Gradation tool is not offered in ScannerCraft; ui-layout spec "Implemented"), so this is our
addition.

**Reference chosen by the user:** the tone curve of LightCraft, an open-source photo editor
in Rust with egui (github.com/storytold/lightcraft, Apache-2.0). We follow its behaviour
(below) and write our own code; constants taken from it are marked **[LC]**. Other editors'
common conventions (§1) are marked **[D]** (their manuals; not tested by us). Our own
choices are **[O]**, choices still to confirm **[P]**.

## 1. Conventions other editors share [D]

Photoshop, Lightroom, GIMP and darktable all have:
- a square graph, input on x and output on y, 0 → 1, starting as the diagonal, over a
  grid and the histogram;
- composite RGB plus Red, Green and Blue curves;
- click on the curve to add a point, drag to move, remove by dragging off, Delete or a
  double-click; end points movable;
- a smooth interpolating curve through the points;
- an on-image mode: drag up or down on the picture to bend the curve at that tone;
- presets (Linear, Medium Contrast, Strong Contrast) and a reset.

Lightroom also has a "parametric" curve: four region sliders (Shadows, Darks, Lights,
Highlights) with three movable split points. LightCraft has both kinds.

## 2. Panel [LC behaviour, our layout]

- **Name and place:** **Curves**, a button in the top toolbar right of **Histogram** (the
  user's placement, 2026-11-28), and Tools ▸ Filters ▸ Curves. Like Histogram, it is
  greyed out for RAW output. A docked panel with the pill enable switch and the Reset icon
  at the upper right (CLAUDE.md panel rules).
- **Channel row, in the Input Histogram's style [O, 2026-11-28]:** 22 × 18 boxes, each a
  filled swatch with a 1.5 px blue (90, 160, 255) outline when chosen: **Region** (a curve
  icon on grey), **RGB** (grey), **Red**, **Green**, **Blue** (the histogram's channel
  colors). A grey frame (grey depth, or Color to Gray on) shows only Region and RGB, and
  its channel curves are not applied [O]. At the right of the row, a **targeted
  adjustment** toggle (§2c). A double-click on a box resets that curve (as LightCraft does, and as
  the Input Histogram's handles reset); the graph's right-click menu also resets a channel.
  (LightCraft's colored rings were dropped to match the Input Histogram.)
- **Graph:** square, as wide as the panel less margins; background grey 25 as the Input
  Histogram's plot; the soft histogram behind it, full height (§2d); a 4 × 4 grid in
  grey 52; the diagonal in grey 70; the curve 2 px wide, sampled at 96
  segments, in the channel's color (light grey for RGB and Region).
- **Footer row:** "Point Curve" with a presets drop-down (built-ins, a separator, the
  user's own) and **Save Point Curve…**. No separate Reset button: the panel header's
  Reset icon resets everything (user's call, 2026-11-28), and a right click on the graph
  offers Reset <channel> and Reset All Curves.
- **One slider:** **Refine Saturation** under the footer, 0–100, default 100 (§3d), as a
  slider with a typed value box (never a drag-to-change number field). It is hidden until
  a curve is shaped (any point curve or region amount off the identity; user's choice,
  2026-11-28); its value is kept meanwhile.
- **Luminance only** (checkbox, off by default, §3f) sits just above Refine Saturation and,
  like it, shows once a curve is shaped (added on the user's request, 2026-11-29). The
  Region curve
  has no sliders of its own: its four amounts (Shadows, Darks, Lights, Highlights,
  −100 … +100) are set by dragging the curve, the value shows at the graph's upper left,
  and the splits stay at 25 %, 50 %, 75 % (user feedback 2026-11-28: too many sliders).

### 2a. Point editing [LC]

| Gesture | Result |
|---|---|
| Press within 10 pt of a point and drag | moves that point, both axes |
| Press away from every point and drag | adds a point there and drags it |
| Click away from every point | adds a point there |
| Double-click a point | removes it (the two end points cannot be removed) |
| Alt held while dragging | fine: the point moves a tenth of the pointer's motion, from where it is |

- A dragged interior point stays at least **0.01** (in x) from each neighbour. The first
  point can move right only up to its neighbour less 0.01, the last left only down to its
  neighbour plus 0.01. If the neighbours are closer than 0.02, the point stays midway.
- While dragging, "in / out" is shown at the graph's upper left in 0–255 (rounded).
- The hovered or dragged point is drawn 5.5 pt with a canvas-colored ring; others 4 pt.
- The cursor is a grab hand over a point and a closed hand while dragging.
- One drag is one Undo step, closed when the drag stops or when the button comes up
  anywhere (even outside the window).
- Points read from a file or preset are sorted by x and non-finite ones dropped; fewer
  than two points means the identity.

### 2b. Region curve editing [LC]

- In the Region view the graph shows only the region curve. A press within **14 pt** of
  the curve and a vertical drag changes the amount of the region under the press; the
  matching slider moves in the same frame. Alt gives a tenth of the motion.
- The region's name and amount are shown at the upper left while hovering or dragging.
- The amount change is the pointer's vertical travel (as a fraction of the graph height)
  divided by `level_per_unit` (§3b), rounded, clamped to −100 … +100.

### 2c. Targeted adjustment [LC behaviour; details O]

While the toggle is on (and the frame's Curves tool is on), a vertical drag on the preview
bends the curve of the chosen channel at the tone under the press. Esc or the toggle turns
it off; a status message says so when it turns on. Frames are not dragged meanwhile; only
the active frame's outline is drawn, and the cursor is a vertical-resize arrow.
- **The tone:** the preview's value at the press after all processing (luma, Rec. 601, for
  RGB and Region; the channel for R, G, B), mapped back through the shown curve by
  bisection (40 halvings) to the curve's input `x`.
- **Point view:** a point within 0.02 of `x` is taken, else one is added on the curve at
  `x` (not when the curve already has 16). The drag moves its y by the pointer's vertical
  travel over the preview height (up = brighter).
- **Region view:** the region at `x` changes by that travel divided by `level_per_unit`
  (§3b), as on the graph.
- **Showing what a drag will change (after user testing, 2026-11-28):** while the pointer is
  over the picture, a tag beside the cursor names the target, "<channel> <input 0–255> ↕"
  for a point curve or "<region> <amount> ↕" in the Region view. On the graph, a thin
  accent vertical line and a ring mark that input on the curve, and in the Region view the
  region's window is shaded. During a drag, the tag and marker stay on the pressed tone and a
  ring marks the pressed point on the picture.
- **The Loupe** keeps following the pointer (unless it is locked) and, during a drag, stays
  on the pressed point so its readings show the change live.
- **Turning off:** besides Esc and the toggle, the mode ends when another tool panel or
  tool button takes focus, when a non-tool panel is clicked, when another picture mode
  starts (pipettes, Draw Frame, Set black / white point …), and when Curves is closed or
  switched off. User report fixed: the mode stayed on after picking another tool, and the
  Loupe froze while it was on.

### 2d. Histogram behind the graph [LC]

256 bins of the picture as shown, inside the active frame: the Input Histogram's output
histogram (ui-layout spec, "Input Histogram output overlay"). LightCraft draws luma for
RGB and its channel for R, G, B, each bin the mean of its 5 neighbours
(`j − 2 … j + 2`), divided by the largest, then square root, drawn as a filled area at
27 % opacity. **Ours (user's choice after a mock-up, 2026-11-28):** the same soft fill over
the full graph height, luma as the Rec. 601 weighted sum `0.299 R + 0.587 G + 0.114 B` of
the channel bins for RGB and Region, the channel for R, G, B; grey 130 for luma, else the
channel's color. The Input Histogram now draws its own plot the same way (ui-layout spec,
"Histogram look"). A one-day bar-style version was dropped as too heavy behind the
curve.

## 3. Maths

All on display-encoded values 0..1 (the values the histogram shows), in `f64` for building
tables and `f32` for the tables themselves.

### 3a. Point curves: monotone cubic Hermite [LC]

For sorted points `(x_k, y_k)`, k = 0 … n−1 (duplicates within 1e−9 merged):
- secants `d_k = (y_{k+1} − y_k) / (x_{k+1} − x_k)`;
- tangents `m_0 = d_0`, `m_{n−1} = d_{n−2}`; interior `m_k = (d_{k−1} + d_k) / 2`, or 0 when
  `d_{k−1} · d_k ≤ 0`;
- Fritsch–Carlson limiter per segment: if `d_k = 0`, both its tangents are 0; else with
  `a = m_k / d_k`, `b = m_{k+1} / d_k`, `s = a² + b²`, if `s > 9`, scale both by `3 / √s`;
- evaluation: below `x_0` the value is `y_0`, above `x_{n−1}` it is `y_{n−1}`; at a knot its
  `y`; between, with `h = x_{k+1} − x_k`, `t = (x − x_k) / h`, the cubic Hermite basis:
  `(2t³ − 3t² + 1) y_k + (t³ − 2t² + t) h m_k + (−2t³ + 3t²) y_{k+1} + (t³ − t²) h m_{k+1}`.

No overshoot: rising points give a rising curve, and the output stays within the points'
range. The curve is clamped to 0..1 when drawn and applied.

### 3b. Region curve [LC]

Splits `s0 ≤ s1 ≤ s2` (percent / 100, defaults 0.25, 0.5, 0.75; each clamped to at least
the one before), amounts `A0 … A3` (Shadows, Darks, Lights, Highlights; −100 … 100).
Regions are `[0, s0]`, `[s0, s1]`, `[s1, s2]`, `[s2, 1]`. For region `j` on `[a, b]`:
centre `c = (a + b) / 2`, half-width `w = 0.75 (b − a) + 0.05`.

For each of 1024 table entries `x = i / 1023`:
```
t_j   = clamp((x − c_j) / w_j, −1, 1)
d     = Σ_j (A_j / 100) · 0.22 · (0.5 + 0.5 cos(π t_j))      (regions with A_j = 0 skipped)
y     = clamp(x + d · 4 x (1 − x), 0, 1)
entry = max(previous entry, y)                                 (forced monotone; first previous = 0)
```
Reading it at any `x` interpolates linearly between entries. For dragging:
`level_per_unit(j, x) = 0.0022 · (0.5 + 0.5 cos(π t_j)) · 4 x (1 − x)`. The region at `x`
is the first `j` whose window contains it (`x ≤ s0` → 0, `≤ s1` → 1, `≤ s2` → 2, else 3).

### 3c. Composition and tables [LC order; our table size]

For each channel `c` of R, G, B:

    out_c = Channel_c( RGB( Region(in_c) ) )

The region curve first, then the composite RGB point curve, then the channel's own point
curve; a curve at identity is skipped. LightCraft samples each composed curve into a
1024-entry table. **Ours [O]:** 65 536-entry `u16` tables for the 16-bit CPU path, entry
`i = round_half_up(65535 · f(i / 65535))` (rounding as tone spec §2.7), the same tables on
the GPU (two 16-bit entries per 32-bit word); parity test within 1 level of 8 bits
(`gpu_curves_match_cpu`). A grey image uses the RGB and Region curves only. In luminance
mode (§3f) the Region and RGB part goes to luma instead, and the channel tables hold the
channel curves alone.

### 3d. Refine Saturation [O; behaviour as LC]

Strong contrast curves also raise saturation. Refine Saturation `r` (0..1, slider / 100)
blends it back: with `L` the Rec. 601 luma of the pixel after the curves, each channel
becomes `L + (out_c − L) · (r + (1 − r) · k)`, where `k` is the pixel's chroma before the
curves divided by its chroma after (chroma = max − min of R, G, B; `k = 1` when the latter
is 0), clamped to 0..1. At `r = 1` nothing changes; at `r = 0` the pixel keeps its
pre-curve chroma at the new lightness. [I: LightCraft's own formula was not read; this one
is ours.]

### 3e. Presets [LC values]

| Preset | RGB points |
|---|---|
| Linear | (identity) |
| Medium Contrast | (0, 0), (0.25, 0.20), (0.5, 0.5), (0.75, 0.80), (1, 1) |
| Strong Contrast | (0, 0), (0.25, 0.14), (0.5, 0.5), (0.75, 0.86), (1, 1) |

A preset holds the four point curves; applying one replaces all four (a built-in clears
the channel curves). User presets are saved by name in `prefs.ron` (`curve_presets`) [O];
the same name (ignoring case) replaces the earlier one, and built-in names are refused.
Right-click deletes a user preset. The drop-down shows the matching preset's name, or
"Custom". The footer's Reset clears every curve but keeps Refine Saturation; the panel
header's Reset icon restores all Curves settings.

### 3f. Luminance only [O, 2026-11-29]

An option (Q3) that applies the Region and composite RGB curves to brightness only, so a
contrast curve does not raise saturation or shift hues. Per pixel, in `f32` on 16-bit
levels:

1. `y0 = 0.299·R + 0.587·G + 0.114·B` (Rec. 601, as Refine Saturation).
2. `y1 = L[round_half_up(y0)]`, where `L` is the composed Region-then-RGB table of §3c
   (the grey table).
3. Every channel moves by the same amount: `c' = c + (y1 − y0)`. Channel differences, and so
   hue and chroma (max − min), are kept.
4. Out of range, pulled back towards `y1`, which keeps the new luma:
   - if `min < 0` (and `y1 > min`): `c' = y1 + (c' − y1) · y1 / (y1 − min)`;
   - then, with the new maximum, if `max > 65535` (and `max > y1`):
     `c' = y1 + (c' − y1) · (65535 − y1) / (max − y1)`.
5. Round half up, clamp to 0..65535.
6. The Red, Green and Blue curves then run per channel on that result, and Refine Saturation
   (§3d) compares the pixel before step 1 with the final result.

A grey pixel comes out the same as in normal mode (within rounding); grey images ignore the
option. On the GPU the luma table is the fourth table of the post pass's curve buffer and
post flag bit 5 selects the mode.

## 4. Pipeline position [O, 2026-11-28]

After the Picture Settings (basic tone, shadow recovery, saturation) and selective color,
before sharpening, grain reduction, spot retouch and the output color conversion
(pipeline-order spec), on display-encoded values, so the graph's histogram and the result
are in the values the user sees. Per frame, like every tool, saved in presets and frame
sets.

## 5. Open questions

- **Q1.** *Decided 2026-11-28 (defaults taken when the user asked to build it):* after the
  Picture Settings (§4).
- **Q2.** *Decided:* the Region view is offered from the start.
- **Q3.** *Decided and built (user, 2026-11-29):* a **Luminance only** option (§3f).
  Not yet checked by hand in the app.
- **Q4.** Refine Saturation's formula (§3d) is ours; compare with LightCraft's output on the
  same picture if the look differs. *Only if the user finds the look off.*

## Sources

- LightCraft (user's reference): https://github.com/storytold/lightcraft — files
  `crates/ui-egui/src/panels/edit/curve.rs` (panel and gestures), `crates/color/src/spline.rs`
  (monotone curve), `crates/pipeline/src/finish.rs` (`curve_luts`, order), the
  `craft-libs` crate `develop/src/curve.rs` (region curve), `engine/src/cmd/curves.rs`
  (presets).
- Photoshop curves: https://helpx.adobe.com/mena_en/photoshop/using/curves-adjustment.html
- GIMP Curves: https://docs.gimp.org/de/gimp-tool-curves.html
- darktable curves: https://docs.darktable.org/usermanual/4.6/en/darkroom/processing-modules/curves
- Lightroom tone curves: https://www.adobe.com/learn/lightroom-cc/web/adjust-brightness-contrast-color-curves
