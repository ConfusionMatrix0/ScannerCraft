# Spec: IT8 scanner calibration (structure level)

**Status:** a behavioural specification at the structural level.

**Purpose:** build an ICC input profile for the scanner from a scan of an IT8.7 target and
the target's reference data. The Rust project needs its own GT-X980 profile (see the CMS
spec §3).

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. Automatic calibration pipeline [V]

The calibration runs these stages in order. Each stage either
continues or sets an error ("Error in Measurement", "Error in Patch Homogeneity",
"Error in CreateICC").

1. **Prescan** of the target (transparency or reflective IT8.7/1 or /2).
2. **Find frame:** locate the target in the prescan, using the general frame finder.
3. **Find IT8:** fit the target's patch grid inside the frame. The user can then move and
   resize the grid at its corners (`MoveIT8` / `ResizeIT8AtCorner`).
4. **Read barcode** printed on the target to identify its type and production batch [V].
5. **Get reference:** load the reference values for that batch (Lab and/or XYZ per patch)
   [I: from a bundled or online table, or a user-supplied file].
6. **Measure:** average every patch, then check homogeneity (§2).
7. **Create ICC:** fit the scanner profile from (measured RGB, reference Lab/XYZ) pairs.
8. **Average ΔE:** convert the measured patches through the new profile and report the mean
   and maximum color difference against the reference ("Measured maximum deviations").

**Debug output files:** `referenceDataXYZ.txt`, `referenceDataLab.txt`, `measuredData.txt`,
`deviationData.txt`, and `calibrationLog.txt`.

## 2. Patch measurement [V]/[I]

- Each patch is sampled over an inner window, away from the patch borders [I], and
  averaged per channel.
- **Homogeneity:**
  - For each patch, a normalised deviation over its window is computed.
  - If it exceeds **0.09**, the patch is reported as inhomogeneous (dust, scratches or a
    misplaced grid).
  - A mean-homogeneity check over all patches is also made.
- **Excluded patches:** depending on the target layout type (three layout variants were
  seen), some grid positions are skipped. These are barcode or label areas and
  vendor-specific extra columns.
  - [I] For a standard IT8.7 target, use the standard layout: rows A–L × 22 columns plus
    the 24-step grey scale row.

## 3. Profile model and ICC generation [V]

The ICC builder fits a dual-order weighted multivariate polynomial model from measured patch
RGB to reference CIE XYZ, refines grey balance with a Newton-Raphson pre-linearisation pass,
and emits a hybrid **33×33×33 16-bit 3D CLUT + matrix/TRC** ICC profile.

### 3.1 Weighted multivariate polynomial regression [V]

1. **Gamma adjustment:** measured patch RGB values are gamma-adjusted by the ratio
   `gamma_in / gamma_target` (implemented as raising to `1 / (gamma_target / gamma_in)`).
2. **Per-patch weighting:** each patch `k` with adjusted channels `(v_R, v_G, v_B)` receives a
   shadow-emphasising weight:

   ```
   w_k = ( sum_{c in R,G,B} (1 / max(0.001, v_c))^2 )^(1/4)
   ```

3. **Dual-order regression:** weighted least-squares fits two sets of three multivariate
   polynomials predicting CIE XYZ on a 0–100 scale:
   - a **cubic (degree 3)** model `F_3(r, g, b) → (X, Y, Z)`, and
   - a **quadratic (degree 2)** model `F_2(r, g, b) → (X, Y, Z)`.

### 3.2 Greyscale pre-linearisation pass [V]

After an initial degree-3 fit:
1. Iterate over the target's neutral greyscale patches according to the target layout:
   - Layout 1: row `Z`, columns `1..18`.
   - Layout 2: columns `31..34` (excluding rows past `S` on columns `31` and `34`).
   - Layout 3: rows `G..J`, columns `49..72`.
2. For each grey patch's reference XYZ, invert `F_3` by running up to **3 iterations of 3D
   Newton-Raphson** (using a finite-difference Jacobian with step `1e-6`) to find the ideal
   equal-channel input RGB corresponding to the neutral target XYZ.
3. Build per-channel 1D pre-linearisation curves from these pairs, anchored at `(0, 0)` and
   `(1, 1)`.
4. Apply the 1D pre-linearisation curves to the measured patch RGB values and **refit both
   the degree-3 (`F_3`) and degree-2 (`F_2`) polynomial models** on the pre-linearised data.

### 3.3 High-chroma cubic/quadratic safeguard blend [V]

To prevent cubic polynomials from oscillating wildly in saturated out-of-hull regions when
populating the 3D CLUT, evaluation at any pre-linearised RGB combines `F_3` and `F_2`:

1. Evaluate `XYZ_3 = F_3(rgb)` and `XYZ_2 = F_2(rgb)`.
2. Convert both `XYZ_3` and `XYZ_2` to D50 CIELab (`(L*_3, a*_3, b*_3)` and
   `(L*_2, a*_2, b*_2)`).
3. Compute the Euclidean color difference `ΔE = ||Lab_3 − Lab_2||` and cubic chroma
   `C* = sqrt(a*_3^2 + b*_3^2)`.
4. Compute blend weight `t` toward the quadratic model:
   - If `ΔE ≤ 6.0`: `t = 0.0` (100 % cubic).
   - Otherwise: `t_raw = (ΔE − 6.0) / 12.0`, attenuated by chroma:
     - `C* < 20.0` → `t = 0.0`
     - `20.0 ≤ C* < 40.0` → `t = t_raw · (C* − 20.0) / 20.0`
     - `C* ≥ 40.0` → `t = t_raw`
   - Clamp `t` to `[0.0, 1.0]`.
5. Output normalised XYZ:

   ```
   XYZ = max(0, ((1 − t) · XYZ_3 + t · XYZ_2) / 100.0)
   ```

### 3.4 Deep-shadow radial extrapolation [V]

Near black, polynomial fits can become unstable or non-monotonic. Evaluation uses a radial
threshold `R_0 = 0.3121875` on the Euclidean RGB norm `d = ||rgb||`:
- If `d == 0`: return `(0, 0, 0)`.
- If `d ≥ 0.3121875`: evaluate §3.3 directly at `rgb`.
- If `0 < d < 0.3121875`: scale `rgb` radially onto the sphere of radius `0.3121875`
  (`rgb' = rgb · (0.3121875 / d)`), evaluate §3.3 at `rgb'`, and scale the resulting XYZ by
  `(d / 0.3121875)^gamma_target`.

### 3.5 Emitted ICC profile structure [V]

The profile is assembled via LittleCMS with the following tags:
- **`cprt`:** copyright string.
- **`desc`:** profile description (`"Scanner profile"`).
- **`wtpt`:** media white point, evaluated at `(1, 1, 1)`.
- **`rXYZ`, `gXYZ`, `bXYZ`:** matrix colorants evaluated at unit basis vectors `(1, 0, 0)`,
  `(0, 1, 0)`, and `(0, 0, 1)`.
- **`rTRC`, `gTRC`, `bTRC`:** pure gamma tone curves with exponent `gamma_target`.
- **`A2B0`:** 16-bit 3D CLUT (`33 × 33 × 33` grid nodes), with:
  - **256-entry** 1D input tables storing the per-channel greyscale pre-linearisation curves
    from §3.2,
  - the `33 × 33 × 33` CLUT sampled via §3.4 + §3.3, and
  - identity 1D output tables.
- **`A2B1`, `A2B2`:** linked to `A2B0`.

## 4. Variants (UI actions) [V]

| Action | Meaning |
|---|---|
| `IT8Calibration` | standard one-shot calibration |
| `IT8AdvancedSingle` / `IT8AdvancedMulti` | advanced modes [I: single target vs several targets or exposures] |
| `IT8Test` | verify an existing profile against a target and show ΔE per patch |
| ICC profile editor wizard | adjust profile metadata |

## 5. Implementation [I]

- **Reference data:** use the CGATS/IT8 reference file supplied with the user's target. It
  is a standard text format with `SAMPLE_ID`, `XYZ_*` and `LAB_*` fields; the reference software's
  parser recognises these keywords.
- **Measurement:**
  - Average a centred window of each patch, for example the inner 50 %, using a robust
    mean (trim the 10 % extremes).
  - Flag patches whose normalised standard deviation exceeds 0.09.
- **Profile fitting:** either reproduce the §3 algorithm directly (weighted degree-3/degree-2
  regression + greyscale pre-linearisation + high-chroma safeguard + 33³ `A2B0` CLUT via
  `lcms2`) or invoke ArgyllCMS (`scanin` + `colprof`).
- **Verification:** ΔE00 per patch; report the mean and maximum.
- **Tone state:** calibrate in the same state the profile will be used in, for example
  linear raw from the scanner (gamma 1.0, no negative conversion).

## 6. Open questions

- **Q1.** Where the reference data comes from (bundled, downloaded or user file), and the
  barcode format. **Ours decided:** the user supplies the target's CGATS / IT8.7 reference
  file (`scannercraft-cli it8`, and the app's IT8 dialog); no barcode is read. *The
  original's source and barcode: open for full coverage.*
- ~~**Q2.** The profile model the reference software fits (matrix/TRC or LUT) and its fitting method.~~
  **Resolved [V]** (§3): weighted degree-3 + degree-2 polynomial regression, 3-iteration 3D
  Newton-Raphson greyscale pre-linearisation, ΔE/C* high-chroma safeguard blend, deep-shadow
  radial scaling below `||rgb|| = 0.3121875`, emitted as a 33×33×33 16-bit `A2B0` CLUT plus
  matrix/TRC fallback tags.
- **Q3.** The patch sampling window and the exact deviation measure behind the 0.09
  threshold. **Ours decided** (`colormgmt::it8`): the inner 50 % of each patch (25 % margin
  per side); per channel, a mean with the 10 % extremes trimmed at each end; the deviation
  is the largest per-channel standard deviation of that trimmed set, on a 0–1 scale, flagged
  above 0.09. *The reference software's measure: open for full coverage.*
