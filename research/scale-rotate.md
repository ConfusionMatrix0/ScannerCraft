# Spec: scaling and rotation

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. Scale (and FinalScale) [V]

A separable two-pass resampler with precomputed per-row and per-column weight lists. It has
the classic "filtered zoom" structure. FinalScale is the same filter used as the last stage
of the output chain [I].

### 1.1 Settings

| Setting | Range | Default |
|---|---|---|
| target size (w, h) | > 0 | 1024 × 768 (reset if either ≤ 0) |
| interpolation type | 0–12 (outside → 2) | 2 (Bell) |
| a boolean option passed to weight generation | — | — (Q2) |

### 1.2 Interpolation kernels

Kernel index → name and support radius (in source pixels at scale 1):

| # | Kernel | Support |
|---|---|---|
| 0 | nearest (box) | 0.5 |
| 1 | triangle (linear) | 1.0 |
| 2 | Bell (quadratic B-spline) | 1.5 |
| 3 | cubic B-spline | 2.0 |
| 4 | Lanczos-3 | 3.0 |
| 5 | Hermite | 1.0 |
| 6 | Hamming-windowed | 1.0 |
| 7 | Hanning-windowed | 1.0 |
| 8 | Gaussian | 1.0 |
| 9 | Blackman-windowed sinc | 3.0 |
| 10 | Blackman-windowed Bessel (jinc) | ≈ 3.2383 |
| 11 | Catmull-Rom | 2.0 |
| 12 | Mitchell–Netravali | 2.0 |

- [I] The kernel functions are the standard published definitions (Mitchell with
  B = C = 1/3). The exact window and Gaussian σ were not opened (Q1).
- These are textbook filters, so implement them from their published
  formulas.

### 1.3 Process

1. Build the horizontal weight list (source width → target width) and the vertical list
   (source height → target height).
   - [I] When downscaling, the kernel is stretched by 1/scale and its support grows to
     match. This is the standard filtered-zoom behaviour.
2. Same source and target size: a flag marks the run as a copy.
3. **Effective filter radius:** the largest of the horizontal and vertical radii when
   downscaling.
   - Radius ≥ 24: multithreading is turned off and the weights are rebuilt with an
     alternative option (log "Cannot use multithreading, because filter radius needed
     is …").
   - [I] This is a numerical or memory guard. A re-implementation can always run row-parallel
     with a deterministic result.
4. Apply horizontally, then vertically [I: order], into an intermediate buffer, rounding to
   the output depth at the end.

## 2. Rotation [V]

### 2.1 Settings

| Setting | Range | Default | Notes |
|---|---|---|---|
| fine rotation angle | −2000…2000 (validator bounds) | 0 | **degrees** [V]: added directly to orientation·90° (§2.2). The validator only bounds it; the UI offers a much smaller range [I] |
| target area | normalised rectangle (x0, y0, x1, y1) in [0, 1] | — | reset if empty |
| target resolution (x, y) | ≥ 1 | 72, 72 | reset to 72 if below 1 |
| orientation | −3…3 | 0 | [I] multiples of 90°, with the sign giving the direction or a mirror. Odd values swap width and height |
| target image size | derived | — | recomputed and checked: w = round(Δx·res_x), h = round(Δy·res_y), swapped for odd orientations |

### 2.2 Rendering

**Dispatch [V].**
1. Total angle A = orientation·90 + fine angle (degrees). Wrap A into [0, 360) by repeatedly
   adding or subtracting 360.
2. Choose by A:

   | A | Operation |
   |---|---|
   | exactly 0 | copy |
   | exactly 90 | lossless 90° rotation (one direction) |
   | exactly 180 | copy, then toggle both the horizontal and the vertical flip flag |
   | exactly 270 | lossless 90° rotation (the other direction) |
   | anything else | arbitrary-angle renderer (below) |

3. Afterwards apply the frame's mirror flags: bit 0 → horizontal flip, bit 1 → vertical
   flip. (So 180° is implemented as "flip both".)
4. A renderer failure aborts the filter with "Rotation renderer failed!".

[I] Which 90° direction is clockwise was not pinned to the image axes. Check it against a
scan of an asymmetric target.

**Arbitrary-angle renderer [V].** It supports RGBA8, grey8, RGBA16, RGB16 and grey16. It
refuses other types and any angle outside (−360, 360). The RGB16 path (the film-scan
case) is:

- **Inputs:** source of size Ws×Hs, destination of size Wd×Hd (allocated by the caller, Q4).
  θ = A·π/180, with π taken as 3.14159265358979, computed in double precision.
- **Offsets:** offX = trunc((Ws − Wd)/2), offY = trunc((Hs − Hd)/2) (integer division
  toward zero). Centre terms: cx = trunc(Wd/2), cy = trunc(Hd/2).
- **Mapping:** for each destination pixel (xd, yd), with dx = xd − cx and dy = yd − cy:
  - sx16 = trunc(16·(dx·cosθ − dy·sinθ) + 0.5)
  - sy16 = trunc(16·(dx·sinθ + dy·cosθ) + 0.5)

  These are 1/16-pixel fixed-point offsets. trunc rounds toward zero, so the "+0.5" rounds
  half-up for positive values only. Evaluate each product in double as
  (dy·sinθ)·16 and so on; the order matters only in the last bit.
- **Split:** fx = sx16 & 15 and fy = sy16 & 15 (two's-complement low bits, so negative
  offsets still give a fraction in 0…15). ix = (sx16 >> 4) + cx + offX and
  iy = (sy16 >> 4) + cy + offY (arithmetic shift).
- **Edges:** clamp ix to [0, Ws − 2] and iy to [0, Hs − 2], keeping fx and fy. Out-of-range
  pixels therefore smear the border pixels; there is no background fill.
- **Weights (sum 256):** w00 = (16−fx)(16−fy), w10 = fx(16−fy), w01 = (16−fx)fy,
  w11 = fx·fy, for pixels (ix,iy), (ix+1,iy), (ix,iy+1), (ix+1,iy+1).
- **Value, when the bitmap's declared depth is not 16 bits:**
  out = (Σ w·p + 128) >> 8, in 32-bit unsigned arithmetic.
- **Value, when the declared depth is 16 bits (the normal 16-bit case) — a quirk to
  reproduce for bit-exact output:** the high and low bytes of each sample are interpolated
  **separately**.
  - hi = (Σ w·(p >> 8) + 128) & 0xFF00
  - lo = (Σ w·(p & 0xFF) + 128) >> 8
  - out = hi | lo

  Compared with true 16-bit bilinear, this rounds the high byte independently, so output
  can step by up to ±128 where neighbours straddle a high-byte boundary. A
  perceptually-equivalent implementation may use true 16-bit bilinear instead.
- Rows are processed top to bottom, pixels left to right. No alpha special-casing was seen
  in the RGB16 path.

**Recommendation:** reproduce the dispatch and the lossless 90° steps exactly.
For fine angles, offer a "compatible" mode (the fixed-point bilinear above) and a "quality"
mode (Catmull-Rom or Lanczos-3 with true 16-bit arithmetic). Offer an optional crop to the
largest inscribed rectangle.

## 2a. Implementation notes (Rust `imgproc::geometry`)

- **Scaling:** all 13 kernels from their published formulas (Q1 still applies to the
  windowed ones). Downscaling stretches the kernel by 1/scale; weights are normalised per
  output pixel; edge samples are clamped. Horizontal pass into float32, vertical pass,
  then rounding to nearest. The run-time stages use mode 4 (Lanczos-3), as the
  pipeline-order spec §1.1 records.
- **Rotation dispatch:** as §2.2. Orientation +1 is taken as 90° clockwise [I: Q4].
- **Prescan orientation of the 35 mm strip holder [HW, 2026-11-21]:** in scanner
  orientation the three strips run top to bottom as columns, with the pictures on their
  sides. The holder's top row is the rightmost column. One **Rotate counterclockwise**
  (Ctrl+7) gives the view the user expects without thinking about it: the strips as rows
  in the order seen on the holder, pictures upright. Our counterclockwise turns the view
  the right way, and the frames turn with it. The user's own rotation is kept with the
  cached prescan. Whether the reference software's "+1" is the same direction is still Q4. [I] A
  per-holder default orientation (counterclockwise for the 35 mm strip holder) would
  save that step.
- **Fine angles:** two renderers.
  - *Compatible* reproduces §2.2 exactly, including the separate high/low byte
    interpolation and the truncated π.
  - *Quality* (our addition) is true 16-bit Catmull-Rom about the image centre.
- **Destination size (ours, 2026-11-28):** The reference software's sizing is not established
  [I: Q4]. Ours:
  - **Straightening a turned frame** (export, `gui::worker`): the source is the frame's
    axis-aligned bounding box (frames spec §4 step 2). It is turned by −angle about its
    centre into a destination of the **frame's own size**: its unturned width × height
    in source pixels, times output ppi ÷ source ppi, each rounded to nearest, minimum 1.
    For an odd number of quarter turns the two are swapped. The output is the frame's
    content upright, with nothing of the bounding box's surplus.
  - **No frame size given** (CLI `process --angle`): the same size as the
    source. §2.1 derives the target size from the frame rectangle and resolution, not
    from the rotated bounding box, which points the same way.
  - In both, destination pixels whose source falls outside the input take the clamped
    border pixels, as in the reference software.
  - RAW output (48 Bit RAW, 16 Bit RAW, + IR) has no fine rotation: the frame's
    rectangle is saved as it is.

## 3. Open questions

- **Q1.** The exact kernel formulas for Hamming, Hanning, Gaussian and the Blackman variants
  (window widths, σ). **Ours decided** (`imgproc::geometry::Kernel`, with a = |x|): Hamming
  `sinc(a)·(0.54 + 0.46·cos πa)` and Hanning `sinc(a)·(0.5 + 0.5·cos πa)`, support 1;
  Gaussian `exp(−2a²)`, support 1; Blackman-sinc `sinc(a)·B(a/3)`, support 3; Blackman-Bessel
  `jinc(a)·B(a/3.2383)`, support 3.2383; with `B(x) = 0.42 + 0.5·cos πx + 0.08·cos 2πx`.
  *The reference software's exact formulas: open for full coverage.*
- **Q2.** The meaning of the boolean option passed to weight generation. *Not needed by
  ScannerCraft (ours has no such option); open for full coverage.*
- **Q3.** Resolved: the rotation renderer is 1/16-pixel fixed-point bilinear with border
  clamping (§2.2). The 8-bit and grey paths were assumed to match the RGB16 path, not
  checked individually.
- **Q4.** How the reference software sizes the destination for a fine angle: the same size as the
  source, or the rotated bounding box. **Ours decided (2026-11-28, §2a "Destination
  size").** Still open: which 90° direction corresponds to the reference software's orientation +1
  (a side-by-side check in both programs, README "Pending hardware checks").
