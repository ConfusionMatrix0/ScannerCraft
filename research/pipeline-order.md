# Spec: processing order (the filter chain)

**Status:**
- The filter chain (§1) is read directly from the reference software's saved processing graphs, which
  The reference software wrote to the user's machine.
- The run-time additions (§1.1) and the canonical order (§1.2) are established.

The saved graphs come first: Each scan frame stores the whole chain as a list of process
items, each with named input and output images, so order and data flow are explicit.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. The chain [V]

Every frame has the same fixed sequence. The one variable stage is the tone input (step 3):
negative inversion for negatives, a plain gamma stage for positives.

| # | Stage | Inputs besides the previous stage's image | Spec |
|---|---|---|---|
| 0 | **Scaling** to the wanted pixel size (§1.1). Only when the scanner's pixel size differs from the wanted size | — | scale/rotate |
| 1 | Multi-exposure alignment and merge | the raw scan + the optional second (multi-exposure) pass | multi-exposure |
| 2 | Descreening | — | descreening |
| 2b | Slide film color from dye spectra (our addition; Positive frames with a film chosen in the Slide Film panel) | — | color adjust §3b |
| 3a | **Negative inversion** (negatives) | — ; outputs the image **and its lookup table** | negative |
| 3b | **Gamma** (positives, reflective) | — | tone/gamma |
| 4 | **Infrared dust removal** | the optional **infrared plane**; for negatives also the **inversion lookup table** | dust (infrared dust removal) |
| 5 | Software dust removal (software dust removal) | — ; also outputs an error mask | software dust removal |
| 6 | Color management: input profile → working space | — | CMS |
| 7 | AI dust removal (out of scope; interface only) | for negatives, the inversion lookup table | ML stages |
| 8 | AI grain reduction (out of scope; interface only) | — | ML stages |
| 8a | Color-to-grey: gradation-based and plain (only for grey output) [V: canonical order] | — | color adjust |
| 9 | **Gradation: one combined tone stage.** It holds the histogram (shadow/midtone/highlight levels), **Global CC**, the gradation curves, Picture settings (midtone/contrast), color-cast removal and the midtone pipettes [V: all their settings live in this stage's parameter set] | — | tone/gamma, color adjust |
| 10 | Gamma correction | — | tone/gamma |
| 11a | *Our addition:* **basic tone** (Exposure, Contrast, Highlights, Shadows, Whites, Blacks), which the app's Picture Settings drive instead of midtone / contrast / saturation | — | color adjust §3a |
| 11 | Adaptive contrast (shadow recovery). *The app no longer offers it; the Shadows control of 11a replaces it* | — | shadow recovery |
| 12 | Saturation | — | color adjust |
| 12a–d | **Selective color correction, up to four layers** (`Scc_1` … `Scc_4`). Each has its own 6- or 12-color matrix and its own **mask** id, so each layer can be limited to a masked region [V] | — | color adjust |
| 12e | *Our addition:* **Curves** (region curve, composite RGB and per-channel point curves, Refine Saturation) on display-encoded values | — | curves |
| 13 | Unsharp masking | — | USM |
| 14 | Classic grain reduction | — | grain reduction |
| 15 | Clone tool (retouch stamps) [V: canonical order] | — | — |
| 16 | **Output color management**: working space → output profile (§1.1) | — | CMS |
| 17 | **Final scaling** to a fixed output size (§1.1) | — | scale/rotate |
| 18 | **Rotation**: fine angle, quarter turns and flips (§1.1); produces the final output image | — | scale/rotate |
| — | **Bit-depth reduction** for 8-bit output: outside the chain, when the file is written (§1.3) | — | file output |

**Selective CC position:** the user switched the tools on and the film-mode chain was
re-read. It read, from Saturation onwards: Saturation → Scc_1 → Scc_2 → Scc_3 → Scc_4 →
USM → classic grain reduction [V].

**How the chain is written down:**
- Each stage reads the previous stage's output image ("…_OutputBitmap00").
- Extra inputs are named explicitly. The infrared plane and the multi-exposure pass are
  marked "optional, last in", and the inversion table is the inversion stage's second
  output.
- Seen identically in three saved chains: film negative (two modes) and reflective positive.

### 1.1 Stages added at run time [V]

The saved graph is only the frame's own filter chain. When a run is prepared for a frame, a
process-builder adds stages around it:

| Stage | Where | When | Parameters |
|---|---|---|---|
| Scaling | Inserted at the **front**, before multi-exposure alignment | Only if the size the scanner delivers differs from the wanted size | Wanted size in pixels; interpolation mode 4; a fixed flag set to true |
| Output color management | Appended after the chain | Color management mode 3, and not raw/HDR output | Working-space and output profiles; output color mode; intent |
| Final scaling | Appended after output color management | A fixed output size in pixels is set (both width and height non-zero) | Output size; interpolation mode 4; a fixed flag set to true |
| Rotation | Appended **last** | Always for normal output; an existing rotation stage is updated instead | The frame rectangle + fine angle (5 values); scale factors x and y (output pixels ÷ rectangle size); quarter-turn count; flip H and flip V |

**Implications:**
- **Fine rotation and the quarter turns and flips happen on the finished image**, after
  every filter.
  - So dust removal, sharpening and color work all run in scanner orientation.
  - The rotation stage also crops to the frame rectangle and scales by the given factors.
- **Two kinds of scaling exist.**
  - Scaling at the front adjusts the raw scan to the wanted pixel size, because a scanner
    cannot deliver every resolution exactly. Filters therefore see the image at its final
    pixel density.
  - Final scaling at the end resizes to a fixed output size.
- **Interpolation mode 4** is used in both cases (scale/rotate spec §1).
- [I] The quarter-turn and flip values come from the frame's own fields (RotationState,
  FlipH, FlipV). How the preview Rot/Flip relates to them is open (Q2).

**Other run types:**
- The same builder machinery serves derived runs. Each removes stages it does not need,
  then appends what it needs. Seen in the code:
  - one run removes scaling, all dust removal, output color management and rotation,
    then appends a gamma correction (output gamma) and a rotation;
  - another also removes sharpening and input color management;
  - one used to compute the original histogram disables most stages.
- These serve previews, thumbnails, histograms and raw/HDR output [I].
- They do not affect the normal output order above.

### 1.2 Canonical order [V]

New filters are inserted into a frame's chain by a fixed order list. A new filter goes
before the next listed filter already present. The list reads:

multi-exposure alignment → descreening → negative inversion → gamma → infrared dust removal
→ software dust removal → input color management → AI dust removal → AI grain reduction → gradation-based
color-to-grey → color-to-grey → gradation → saturation → Selective CC → USM → classic
grain reduction → clone tool.

Gamma correction and adaptive contrast sit between gradation and saturation, as the saved
graphs show. They are missing above only because they were not resolved in this pass.

### 1.3 Bit depth [V]

- **The working format is 16-bit RGB throughout.** The input color-management stage sets
  output pixel type 4 (RGB 16-bit) even for a frame set to 48 → 24.
- **Output color management does not convert to 8-bit.** Its supported conversions all end
  in 16-bit or float (CMS spec §2.1).
- **So 8-bit output is produced after the whole chain**, when the file is written. The TIFF
  writer has no plain 8-bit RGB type (file-output spec §1, Q5).
- **The 16 → 8 mapping is truncation [V]:** `trunc(v × 255 / 65535)`, with no dithering
  (file-output spec §1.1).

## 2. Consequences

- [V] For desktop file exports, use the effective output PPI including zoom for
  infrared registration, software dust detection and exposure alignment. These
  stages operate on the resampled image. The original file PPI determines the
  resampling ratio.

- **Dust removal runs after inversion [V].**
  - For negatives, the infrared dust remover works on the **inverted** image. It receives
    the inversion table so it can map values back to raw transmission (infrared dust removal spec §1 step 2,
    §3.1).
  - It runs **before** color management, tone curves, color corrections and sharpening.
    So sharpening never enhances dust that is then removed.
  - Our chain (`pipeline::chain`) follows this order: dust removal gets the inversion
    (or gamma) table and its inverse, and registers on the image mapped back to raw
    (Infrared dust removal spec §1 step 2, §10). The standalone `scannercraft-cli clean` still runs on the raw scan
    with identity curves.
- **Color management sits in the middle [V].** It runs after dust removal and before every
  creative adjustment, so gradation, color and sharpening work in the working space.
- **Sharpening comes last but one [V].** Only classic grain reduction follows it.
- **Positives skip inversion [V].** The gamma stage takes inversion's place. Dust removal
  then gets no table, and works directly in that stage's output space [I].

## 3. Not settled by these graphs

- **Q1.** *Resolved [V]* (user switched the tools on; chain re-read):
  - Histogram and Global CC are part of the Gradation stage (step 9), not separate stages.
  - Selective CC is up to four masked layers after Saturation (steps 12a–d).
  - Only stages that are in use appear in the saved graph. The four Selective CC layers
    appeared together once the tool was used. [I] Whether unused layers pass the image
    through unchanged is part of Q4.
- **Q2.** *Mostly resolved (§1.1).* Scaling is first; output color management, final
  scaling and rotation come last. Still open: whether the preview Rot/Flip reaches the
  rotation stage through the frame's own quarter-turn and flip fields.
- **Q3.** *Resolved (§1.3):* the reduction happens after the chain, by truncation.
- **Q4.** Whether a disabled stage is skipped, or passes the image through unchanged.
