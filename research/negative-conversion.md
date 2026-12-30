# Spec: color-negative inversion (negative-conversion-equivalent)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

**Coverage:**
- The per-channel table construction (§5), auto mode (§5.4), spline (§5.5), in-memory profile
  structure (§3.1), catalogue/aliasing/custom-profile storage (§4), and CMS interaction (§0, §4)
  are established end to end. All original open questions (§6) are resolved.

## 0. Scope and conventions

**What it does:** turns a linear RGB scan of a color (or B&W) negative into a positive image.
It removes the orange mask and applies a film-specific tone response.

**Input:** linear scanner RGB, 16-bit, normalised here to [0, 1]. The scanner gamma tables are
linear (see the protocol spec §2 step 7).

**Output:** positive RGB, 16-bit.

**HDR RAW output [HW, user observation 2026-11-21]:** with a 48-bit (or 16-bit) HDR RAW
color depth, the reference software still shows the negative controls as active and inverts the
preview. The saved RAW file is not inverted, though: it holds the raw negative, like the
other un-rendered RAW data. Our rule: RAW output skips the negative inversion and the rest
of the filter chain. Inversion applies only to rendered output.

**Structural fact [V]:** The reference software passes the whole negative conversion result to its rendering pipeline
as a single lookup-table input. Every negative conversion control is therefore a **per-channel 1D transfer
function** with no cross-channel mixing [V]. The tables are built independently per channel
(§5). A Rust implementation can bake all settings into
three 65 536-entry tables, one per channel, and apply them per pixel.

**Infrared dust removal dependency:** Infrared dust removal alignment on negative film needs the **inverse** of these tables
(Infrared dust removal spec §1.2). The tables must therefore be invertible, i.e. monotonic.

## 1. Settings model [V]

Valid ranges are enforced on load. An invalid value resets to the default and logs a warning.

| Setting | Type | Default | Valid range | Notes |
|---|---|---|---|---|
| Source (scanner) | string | per install | must exist in the profile catalogue | selects the profile folder (§4) |
| Film vendor, film brand, film type | strings | first entry in catalogue | must exist | together they select one film profile |
| `CurveValue` | float | 0.5 | [0, 1] | position within the profile's curve family (§3.2); "exposure" in the UI [I] |
| `GammaOut` | float | app default (2.2 in shipped presets) | [0.2, 5.0] | output gamma; also the space in which curves are blended (§3.2) [V] |
| `Tolerance` | float | 0.16 × 0.001 = 0.00016 (0.016 %) | [0, 0.001] | histogram clip fraction per end for auto mode (§5.4) [V] |
| `IsAutoMode` | bool | true | | run auto detection (§5.4) when the image or region changes [V] |
| `IsNeutralizeMode` | bool | false | | enables auto-neutralise (§5.4) [V] |
| `NeutralizeFactor{R,G,B}` | float | 1.0 | > 0 | per-channel gain, ramped in (§5.3) [V] |
| `OrangeMaskBlack{R,G,B}` | float | 0.0 | [0, 1] | raw level of the densest negative; maps to TargetBlack [V] |
| `OrangeMaskWhite{R,G,B}` | float | 1.0 | [0, 1] | raw level of the clear film base; maps to TargetWhite [V] |
| `OrangeMaskShad{R,G,B}` | float | 0.0 | [0, 1] | auto-detected histogram level; not used by the table [V] |
| `OrangeMaskHigh{R,G,B}` | float | 1.0 | [0, 1] | auto-detected histogram level; not used by the table [V] |
| `TargetBlack{R,G,B}` | float | 1.0 | [0, 1] | output level for the densest negative point. The name is in negative terms, so the default 1.0 = positive white [V] |
| `TargetWhite{R,G,B}` | float | 0.0 | [0, 1] | output level for the film base; default 0.0 = positive black [V] |
| Working curve | list of points per channel | from profile | | user-editable (§3.3) |

**Preset scope [V]:** a stored preset may be flagged *film and exposure only*. Applying it then
changes only the film selection and `CurveValue`, leaving gamma, the orange mask, neutralisation
and targets as they are.

**Observation [V]:** in a shipped default preset, `OrangeMaskHigh` = (0.357, 0.115, 0.077) and
`OrangeMaskShad` = (0.019, 0.011, 0.009) for R, G, B, while Black/White stay at their defaults
(0 and 1). Red > green > blue at the high end is the color of an orange film base, which fits
§5.4's description of Shad/High as clipped histogram levels of the raw scan.

## 2. Basic inversion [V]

Per channel c, with raw linear value x_c:

```
p_c = clamp( (W_c − x_c) / (W_c − B_c), 0, 1 )     where W = OrangeMaskWhite, B = OrangeMaskBlack
p_c = 0   if W_c ≤ B_c
```

- **Film base:** clear film base (x = W) maps to 0, which is black in the positive.
- **Dense negative:** x = B maps to 1, which is white.
- **Display:** the UI shows these levels as markers at `1 − v^(1/2.2)`, i.e. in display space.
  [V]

[I] This normalisation is exactly where the orange mask is removed. Because W and B are set
**per channel**, the orange cast of the film base is subtracted channel by channel.

## 3. Tone curves

### 3.1 Profile curve family and in-memory structure [V]

A film profile contains **N tone curves**, N ≥ 1, ordered by exposure or density [I].

- **Metadata:** four strings — `(source, vendor, brand, type)`.
- **In-memory curve blob layout [V]:**
  - A 16-bit signed integer `num_curves` (`N ≥ 1`), followed immediately by `N` tightly packed
    variable-length curves.
  - Each curve begins with a 16-bit signed integer `num_points`, followed immediately by
    `num_points` × 12-byte records of six 16-bit signed integers:
    `(R_x, R_y, G_x, G_y, B_x, B_y)`.
  - There is **no color matrix, 3D LUT, or other cross-channel transform** inside a film
    profile — only the `N` per-channel 1D RGB curve sets [V].
- Each curve holds, per channel, an ordered list of integer points (x, y).
- The **last point gives the scale**: every point is normalised by the last point's x and y.
  Curves therefore map [0, 1] → [0, 1].
- All coordinates of that last point must be > 0, otherwise the curve is ignored.

### 3.2 `CurveValue` selects and blends [V]

1. `t = (N − 1) · clamp(CurveValue, 0, 1)`, `i = floor(t)`, `f = t − i`.
2. If f = 0, use curve i on its own.
3. Otherwise, blend curve i and curve i + 1. The reference software does this in two places, with
   different maths:
   - **Output table (§5.2), which is authoritative for the image:**
     - Each curve is rendered into its own table segment.
     - The two segments are blended **linearly**: `(1−f)·T_i + f·T_{i+1}`.
   - **Editable working curve (UI):**
     - Points are blended pairwise; the curves have equal point counts.
     - **x:** blend linearly.
     - **y:** blend in gamma-encoded space, then decode:
       `y = ((1−f)·y_i^(1/γ) + f·y_{i+1}^(1/γ))^γ`, where γ = `GammaOut`, or 1 if γ ≤ 0.

User curve edits modify the in-memory copy of the profile curves. The output table therefore
picks them up through §5.2 [V].

### 3.3 Working curve and editing [V]

The working curve is the §5.5 spline through its points, sampled to 256 entries per channel.
The user can drag on the image or the curve; the reference software's editing behaviour is below. It is
a reference only; parity of the editing feel is not required.

- **Drag mapping:** dragging maps a source level s to a target level d per channel.
  - Neighbouring control points move with a smooth falloff weight `1 − (1 − u)²`.
  - u is the point's distance from s, normalised by the distance to the curve end.
- **Spacing:** points stay at least 0.02 apart in x and 0.006 apart in y.
- **Target matching:** the move size is bisected for up to 12 iterations until the spline passes
  through d.
- **Recovery:** a monotonicity repair runs up to 5 times.
- **Undo:** every edit can be undone. "Reset channel" rebuilds that channel from the profile
  (§3.2).

## 4. Film profiles

### 4.1 Catalogue, scanner aliasing, and CMS color space [V]

- Profiles are grouped by **source** (scanner family), then vendor, brand and film type.
- **GT-X980 source mapping and aliasing [V]:**
  - Scanner model ID `0x00080320` (Epson Perfection V800 / V850 / GT-X980) selects default
    Negative conversion source `"EpsonV800"` (while `0x000802bc` selects `"EpsonV700"`).
  - The profile handler's source alias table maps `"EpsonV800"` to the **`"EpsonV700"`**
    profile folder, with UI display label `"Epson Perf. V800/V850 (GT-X980)"`.
- **Flat film name parsing [V]:** a built-in vendor → brand-prefix table (`Agfa`, `Boots`,
  `Ferrania`, `Fotolabo`, `Fuji`, `Ilford`, `Kodak`, `Konica`, `Lucky`, `Macophot`,
  `Mitsubishi`, `Perutz`, `Polaroid`, `Tudor`) splits flat profile names into
  `(Vendor, Brand, Type)`.
- Each family has about 110–180 films, plus `(Standard)` and `(Linear)` generic profiles.
- **Fallback:** if the selected profile is missing, the reference software falls back to:
  1. the same source with the default vendor, brand and type,
  2. then the default source.
- **User custom profiles ("Save Profile As") [V]:** edited curves can be saved as a new user
  profile (`"Film Name (Vendor Brand Type):"`). The handler checks uniqueness across
  `(source, vendor, brand, type)`, refuses to overwrite an existing file, and writes to
  the user's own profile store.
- **Interaction with CMS [V]:** Negative conversion runs *before* the input color-management stage (see
  `pipeline-order.md` and `color-management.md` §4.1). When Negative mode is active,
  the scanner's configured input ICC profile is ignored and disabled in the UI; instead,
  the input stage treats negative conversion's output as **Adobe RGB (1998)** and converts from
  Adobe RGB (1998) into the user's chosen `Internal` working space (e.g. sRGB).

### 4.2 Profile files

The Rust
implementation defines its **own open profile format** (e.g. JSON or TOML) with this content:
- name, source, vendor, brand, type;
- N curves, each with per-channel monotonic point lists in [0, 1];
- optional defaults for the orange-mask levels, `GammaOut` and `CurveValue`.

**Building profiles (design note, not from the reference software):** profiles can be generated by
calibration:
1. Scan unexposed film base to get W.
2. Scan a step wedge or bracketed grey exposures on the target stock.
3. Fit per-channel curves so that neutral patches come out neutral and tonal steps come out
   evenly spaced.
4. Bracketed exposures give the N curves of the family.

Ship a "Linear" profile (identity curve) and a "Standard" generic profile.

**Our format (`FILMDB 1`, `profiles.filmdb`) [our design].** A line-oriented, tab-separated
text file. Lines starting with `#` are comments.
- `FILMDB 1`: the magic first line.
- `ALIAS <source> <target>`: one scanner's profiles stand for another's.
- `PROFILE <source> <vendor> <brand> <type> <display name> [mono]`, then:
  - an optional `SPAN <r> <g> <b>`: each layer's density span. The curve's x = 1 sits at
    transmission 10^−span, and x is inverted transmission normalised to that span (§5.2c);
  - one or more `CURVE <n>` blocks of n lines `PT <xR> <yR> <xG> <yG> <xB> <yB>`, where y is
    linear output (display value ^ 2.2), five curves for the exposure family;
  - `END`.

**Choosing a film [our design, approved by the user 2026-12-30].**
- The Negative panel lists every film. The Type list has two groups, "Color films" and
  "B&W films". The built-in films `Other / Other / …` are shown as "Generic color film"
  (`<Standard>`), "Generic B&W film" (`<Monochrome>`) and "Linear (no film curve)" (`<Linear>`),
  with no speed to choose.
- Film and color depth belong together. A B&W film sets a gray depth: 48 Bit → 16 Bit,
  48 → 24 Bit → 16 → 8 Bit, RAW → 16 Bit RAW. A color film sets the color depth the same way
  back; an ordinary opened file gets 48 Bit instead of RAW.
- When the depth is changed instead, the film follows: the same vendor and type if they have a
  film of that kind, otherwise the generic film.
- Either change is announced in the status line.
- While B&W Mix is on, a color film stays with a gray depth: the filter mixes the film's colors.

**Custom profiles [our design].** The profile editor makes a new profile from an existing one:
- Without changes, the curves are copied point by point. With changes (gamma, contrast and
  offset per channel, applied to y), each point keeps its x, and the first and last points stay
  fixed. A curve with fewer than 17 points (Linear) is first sampled at 17 even steps.
- `SPAN` is copied, so the copy is fitted to the frame like the original (§5.2c).
- The generic profiles are fitted because of their name (§5.2a–b), which a copy does not keep.
  Their fixed range goes along as `SPAN` instead: 1.8239 (−log10 0.015) for the color profile,
  1.9208 (−log10 0.012) for the B&W one.
- A profile with exactly that span counts as a copy of the generic one. It is fitted as in
  §5.2c with two differences. Past its last point the curve goes on in a straight line, because
  the generic profiles fit any density. For B&W the tone is `v^(1.5/1.05)` and not the S-curve,
  which gives the result of §5.2a.
- A profile saved under a generic name has a `SPAN` and counts as custom, so its changes are
  used.
- [V] Copies of all 27 shipped stocks and of the generic color profile give the curves of the
  originals within 0.001 of the display range, on thin, dense and very dense frames; a copy of
  the generic B&W profile is within 0.006.
- 0.1.0 left `SPAN` out and sampled at 17 even steps. Its copies are used as stored and look
  darker than the original; make them again from the original film.

The shipped stock profiles are generated by `tools/import_spectral_film_lut.py` from
digitised manufacturer characteristic curves (MIT-licensed `JanLohse/spectral_film_lut`,
commit `a15043f`). For each layer the importer:
- trims the toe floor (below 1.5 % of the density span) and the shoulder plateau (above
  99.5 %);
- writes 25 points evenly spaced in log exposure, x = `(1 − 10^−d) / (1 − 10^−span)` for the
  density `d` above the trimmed toe, y = `u^e`, stored ^2.2;
- records the span on the `SPAN` line.

## 5. The per-channel output table [V]

A table T_c of M float entries is built per channel c, so that output = T_c[raw] / (M − 1).
- M = 65 536 for 16-bit data and 256 for 8-bit; the table input and output have the same size.
- Tables are cached, keyed by:
  - the film names,
  - every numeric parameter rounded to 1/1000,
  - the channel.

### 5.1 Endpoints and clamping

```
a  = (M−1)·clamp(B_c, 0, 1)        b  = (M−1)·clamp(W_c, 0, 1)      # B = OrangeMaskBlack, W = OrangeMaskWhite
TB = (M−1)·TargetBlack_c           TW = (M−1)·TargetWhite_c
lo = ceil(a)                       hi = floor(b)
```

- **Degenerate case:** if hi ≤ lo, use the plain inversion `T[i] = M − 1 − i` and stop.
- **Below lo:** `T[i] = TB`, so everything denser than the black point clips to target black.
- **Above hi:** `T[i] = TW`, so everything clearer than the film base clips to target white.
- **Between lo and hi:** start with the linear ramp `T[i] = TB + (i − a)·(TW − TB)/(b − a)`.
  §5.2 then replaces it.

### 5.2 Film curve between the endpoints

For the selected curve (or the two neighbouring curves blended as in §3.2):

1. **Points.** Take the channel's points (x, y). For a single-channel image, use the rounded
   average of the R, G and B points. Normalise each point by the curve's last point:
   - `X = (hi − lo) · clamp(x/x_last, 0, 1)`,
   - `Y = clamp((y/y_last)^(1/γ), 0, 1)`, with γ = `GammaOut`.

   If a point's X effectively equals the previous point's X (relative difference < 1e-5), it
   replaces that point's Y instead of adding a new point.
2. **Spline.** With at least 3 points, run the spline of §5.5 through (X, Y) and take
   hi − lo + 1 evenly spaced samples, giving S[0..hi−lo].
3. **Fill:** for i = lo..hi,

   ```
   T[i] = TB + (TW − TB) · clamp(1 − S[hi − i], 0, 1)
   ```

   - Equivalently, `T = TW + (TB − TW)·C(p)`, where `p = (hi − i)/(hi − lo)` is the inverted,
     orange-mask-normalised raw value of §2 and C is the curve.
   - With the defaults (TB = M−1, TW = 0), the output is simply `C(p)`.
   - **The curve is defined in gamma-encoded output space:** y values are raised to 1/γ before
     fitting.
4. **Fewer than 3 points (analytic `(Linear)` fallback) [V]:** if a valid curve has fewer than
   3 points (as in the 2-point `(Linear)` profile), the cubic spline is bypassed completely and
   the table evaluates the exact analytic power curve for `i = lo..hi`:

   ```
   T[i] = TB + (TW − TB) · (1 − ((hi − i) / (hi − lo))^(1 / γ))
   ```

   With the default targets (`TB = M − 1`, `TW = 0`), this simplifies directly to
   `T[i] = (M − 1) · p^(1 / γ)`, where `p = (hi − i) / (hi − lo)`.
5. **No usable profile** (no profile loaded, or degenerate curve endpoints): keep the linear
   ramp of §5.1.

### 5.2a Generic monochrome curve fitted to the frame (our addition) [I]

Applies only to our generic `Other / Other / <Monochrome>` profile, and only once the frame's
levels are known. Named film profiles and color negatives are unchanged (color is planned
after a test on a color stock).

**Curve family.** Our generic profiles are log curves. For a range `R` (the transmission of
the densest level relative to the film base, 0 < R < 1) and a contrast exponent `k`, curve
point `u = 0..1` (21 steps) is:
- `x = (1 − R^u) / (1 − R)`,
- display value `y = u^(k · e)`, stored linear as `y^2.2`,

where `e` is the exposure exponent of each of the five curves (1.85, 1.38, 1.0, 0.72, 0.50,
neutral 1.0). `R` is clamped to [0.002, 0.9]. The table then maps the curve between the
measured levels as in §5.2.

**Fixed versus fitted.**
- Without levels, the profile uses `R = 0.012` (about 1.9 D) and `k = 1.05`.
- With levels, `R = mask_black / mask_white` (channel 0, both from the prescan auto levels of
  §5.4), and `k = 1.5`.

**Why.** With a fixed range, a thin negative uses only part of the log curve, stretched
across the measured levels. Near the densest level (the bright end of the positive) that is
several times steeper than a log curve over the frame's own range, so it enlarges grain in
skies and highlights. Fitting the range makes the curve a plain density mapping for the
frame. A fitted curve is flatter at the bright end and brighter in the mid-tones, so `k` was
raised from 1.05 to 1.5 to bring the mid-tones back.

**Result [HW, 2026-11-21]** on a Kentmere 400 frame (densest level 1 : 0.17 of the film
base, about 0.77 D), 2400 ppi, measured in the same regions on both programs' output:

| | Sky tone | Sky grain (std) | Sky clipped | Fence tone | Quantiles 5/25/50/75/95 % |
|---|---|---|---|---|---|
| Fixed range + shoulder (§5.4a) | 0.882 | 0.069 | 1.9 % | 0.503 | 0.075 0.153 0.219 0.303 0.828 |
| Fitted range, `k` 1.5 + shoulder | 0.956 | 0.026 | 1.8 % | 0.677 | 0.068 0.175 0.276 0.409 0.939 |
| The reference software | 0.923 | 0.025 | 0.2 % | 0.677 | 0.098 0.173 0.255 0.388 0.906 |

Exponents tried: 1.05 (median 0.392, too bright), 1.30, 1.45, 1.60 (median 0.255 but deep
shadows 0.057). 1.5 is a compromise: the reference software's deepest shadows are lighter and its
brightest tones a little darker than ours, which no single exponent reproduces.

**Follow-up [HW, 2026-11-21].** A real scan with this build still showed a whiter sky than
the reference software's (sky 0.970 against 0.924). The grain matched. The rest of the gap came from the
automatic tone stage after the inversion, not from the curve: the reference software's automatics map
the white point to 0.98 and the black point to 0.02, and do not shift the midtone. With
those settings for B&W negatives (tone spec §2.8a), the frame measures sky 0.935, 0.0 %
clipped, and quantiles 0.080 0.174 0.264 0.386 0.916, within 0.02 of the reference software's except
the deepest 5 %.

### 5.2b Generic color curve fitted to the frame (our addition) [I]

Applies to our generic `Other / Other / <Standard>` profile once the frame's levels are
known. Named film profiles are unchanged for now (see below).

**Observed in the reference software [HW, 2026-11-21].** One Portra 400 frame was scanned at 2400 ppi
in both programs; the two raw scans hold the same data (correlation 0.996–0.999, levels
within 0.1 %). Each program's 8-bit sRGB output was mapped against the raw density above
the film base, per channel. Let `u = density / R_c`, the density as a fraction of that
channel's measured range (`R_c = log10(film base ÷ densest level)`: 0.91, 1.13 and 1.41 D on
this frame). Against `u`, the reference software's three channels lie on nearly one curve, with
both its generic profile and its Portra 400 profile:
- a symmetric S-shape: about 0.05 at u = 0.1, 0.5 at u = 0.5, and 0.9 at u = 0.85;
- ending at about 0.94–0.99 (the 0.98 automatics target, tone spec §2.8a), with no hard
  clip;
- blue compressed a little more at the top (0.93).

Our earlier output on the same raw was a convex curve. It was flat through the mid-tones
and then rose steeply over the last 0.2 D: red went 0.62 → 0.86 → 1.00. Mid-tones came out
about 17 L* darker (concrete wall 55 against 72–75), and 60 % of the sky clipped. The cause
is the one in §5.2a: a log curve over a fixed range, stretched across a thinner frame.

**Our rule.**
- Per channel, a log curve over that channel's own range `R_c = mask_black_c /
  mask_white_c` (clamped to [0.002, 0.9]).
- Display tone `S(v) = v^a / (v^a + (1 − v)^a)` with `v = u^e` and `a = 1.4`. Here `e` is
  the exposure exponent of the five-curve family (§5.2a; 1.0 for the neutral curve).
  `a = 1.4` was chosen from 1.2, 1.4 and 1.6 by matching the reference software's curves.
- Values are stored linear (display^2.2), as for every parametric profile.
- Auto-neutralise (§5.4 step 4) uses this fitted curve. With the unfitted curve, the gains
  were computed for a different tone and turned the image yellow.
- The automatics use the values of tone spec §2.8a for all negatives.

**Result** on that frame, against the reference software's Portra 400 output (L* / a* / b*):

| Region | Original (Portra 400) | Ours before | Ours now |
|---|---|---|---|
| Concrete wall | 74.7 / +0.4 / +3.7 | 54.7 / −3.0 / −3.6 | 75.0 / −1.2 / +3.3 |
| Road | 53.9 / +3.5 / −6.5 | 38.0 / −1.2 / −5.2 | 55.3 / −1.0 / −0.5 |
| Sky | 96.4 / −0.7 / +5.2, 2.3 % clipped | 94.0 / −2.6 / −3.0, 61 % clipped | 96.6 / −0.2 / +0.7, 0 % clipped |
| Whole image | median L* 61.9, mean a* −0.4, b* +2.4 | 43.0, −3.0, −1.2 | 62.4, −2.4, +4.5 |

Remaining differences:
- a slight green shift (mean a* −2.4 against −0.4);
- yellows more saturated and blues less (trees b* +19 against +12; blue car −7.4 against
  −12.2);
- no cream tint in the sky.

The reference software's generic profile output has a strong magenta cast (mean a* +7.5), so it was
not used as the color target.

Named stock profiles are fitted differently (§5.2c).

### 5.2c Stock profiles fitted to the frame (our addition) [I]

Applies to stock profiles that carry a `SPAN` line (§4.2), once the frame's levels are
known. Without fitting, these profiles showed the same convex shape and dark mid-tones as
the generic one. Their curves assume each layer's full datasheet span (Portra 400: 1.70,
1.72 and 2.08 D), but the Portra frame spans only 0.91, 1.13 and 1.41 D.

**Rule.** For each channel `c`:
1. The frame spans `D_c = log10(mask_white_c / mask_black_c)`. For a mono stock, channel 0's
   span is used for all three.
2. From the stock's neutral curve (the middle of the five), take each point's density above
   the toe, `d = −log10(1 − x·(1 − 10^−span_c))`, and its exposure position
   `u = y^(1/2.2)`. This gives the layer's characteristic curve, `u_c(d)`, read by linear
   interpolation and clamped at its ends.
3. For each point of the frame's log curve (as in §5.2a, `d = f · D_c`, f = 0..1), the
   exposure position is normalised over the frame:
   `v = (u_c(f·D_c) − u_c(0)) / (u_c(D_c) − u_c(0))`.
4. The display tone is the S-curve of §5.2b, `S(v^e)` with `a = 1.4`.

Assumption [I]: the frame's clearest level (the film-base level of §5.4, measured inside
the frame) sits at the start of the stock's curve, its trimmed toe. On a well-exposed frame
that is the deepest shadow. On an overexposed frame the deepest shadow sits higher up the
curve, so the toe correction lifts it too much (see the result below).

**What it keeps.** A layer whose curve is a straight line in density gives exactly the
generic result of §5.2b (unit test). The stock's character lies in how each layer's toe and
shoulder bend, which differs per layer. It sets the color balance through the mid-tones
while black and white stay neutral.

**Result [HW, 2026-11-21]** on the Portra 400 frame, against the reference software's Portra 400 output
(L* / a* / b*):

| Region | Original | Our generic (§5.2b) | Our Portra 400, fitted |
|---|---|---|---|
| Whole image (median L*, mean a*, b*) | 61.9, −0.4, +2.4 | 62.4, −2.4, +4.5 | 65.0, −1.0, +4.5 |
| Concrete wall | 74.7 / +0.4 / +3.7 | 75.0 / −1.2 / +3.3 | 76.6 / 0.0 / +3.1 |
| Road | 53.9 / +3.5 / −6.5 | 55.3 / −1.0 / −0.5 | 58.3 / +0.9 / −0.3 |
| Blue car | 34.7 / +3.7 / −12.2 | 35.2 / +1.3 / −7.4 | 38.4 / +2.6 / −6.7 |

- The fitted stock removes the green shift of the generic curve, and the neutral wall
  matches within 1 a*/b*.
- The lower mid-tones are about 3 L* brighter (5 % quantile L* 26 against 21.6). That
  matches the toe assumption on a frame exposed about a stop over.
- Blues are still weaker than the reference software's.

### 5.3 Neutralise gain

If `NeutralizeFactor_c` = n ≠ 1, then for every lo < i < hi:

```
u = (i − lo)/(hi − lo)                     # 0 at the dense end, 1 at the film-base end
w = 1 − (1 − u)^4
T[i] = clamp(T[i] · (1 + (n − 1)·w), 0, M−1)
```

The gain is therefore full strength across most of the range and fades to nothing at the
densest point.

### 5.4 Auto mode [V]

Auto mode runs when `IsAutoMode` is set, the image has more than one pixel, and the image or
region has changed.

1. **Region.**
   - Use the user's polygon if one is set; otherwise the whole frame.
   - Shrink it towards its centroid by the factor `(1 − margin)`. The margin comes from the
     application preference `AutoFrameInset` (default **`0.10`**, active by default via
     `AutoFrameInsetIsActive = true`), clamped to **`[0.0, 0.8]`**; when inactive, `margin = 0.0` [V].
2. **Histograms.**
   - Build a histogram of the raw values inside the region for each channel (one channel for
     mono / greyscale bitmaps, where B&W negatives collapse to the single-channel path [V]).
   - With `T` = total count and `clip = Tolerance · (T − 1)` (where `Tolerance ∈ [0, 0.001]`,
     default `0.00016` = 0.016 % [V]), for each channel:
     - `low_c` = the first bin where the cumulative count from the bottom exceeds `clip`,
     - `high_c` = the same from the top.
   - Normalise both to [0, 1] by `(bins − 1)`.
   - These become `OrangeMaskShad` and `OrangeMaskHigh`.
3. **Extreme pixels.**
   - Scan the pixels inside the region. For each, compute `t_c = (v_c − low_c)/(high_c − low_c)`.
   - Keep only pixels with every `t_c` in `[0, 1]`.
   - The pixel with the lowest mean `t` supplies `OrangeMaskBlack` (its raw RGB).
   - The pixel with the highest mean `t` supplies `OrangeMaskWhite`.
   - [I] The assignment of the four arrays to Shad/High and Black/White is read from the order
     of the update loops.
4. **Auto-neutralise** (`IsNeutralizeMode`, color only — skipped for single-channel / B&W
   negatives [V]):
   1. Build the tables with the new endpoints.
   2. Convert the region to a positive.
   3. Measure the per-channel neutral statistic `v_c`: the **exact unweighted per-channel
      arithmetic mean** of the converted positive pixels normalised to `[0, 1]`,
      `v_c = (1 / (N · 65535)) · Σ pixel_c` (for 16-bit RGB) [V].
   4. Set `NeutralizeFactor_c = median(v) / v_c`. The median channel keeps a factor of 1.

   When neutralise mode is off, all three `NeutralizeFactor` values are reset to `1.0` [V].
5. **Update.** A value is written only when it differs by a relative amount > 1e-5. The filter
   marks itself changed and the tables are rebuilt.

### 5.4a Highlight shoulder and headroom (our addition) [I]

**Problem [HW, 2026-11-21].** The densest level is measured on the prescan (§5.4), where
downscaling averages the grain away. At scan resolution the same area's grain reaches past
that level. On a Kentmere 400 frame at 2400 ppi:
- the densest level was 0.0207 from a 160 ppi prescan, but 0.0187–0.0192 at full resolution;
- the sky sat only about 1.7 grain standard deviations above the level;
- 16.6 % of the sky came out pure white (22 % in the user's scan), as flat white patches.

The raw data matched the reference software's raw scan of the same frame (levels within 2 %, grain
correlation 0.83), so the difference is in processing.

**Our rule.** For negatives:
- the densest level maps to `target_black = 1 − 0.03`;
- raw values denser than it no longer all map to that value. They approach full white
  smoothly: `out = tb + (1 − tb) · (1 − exp(−(a − r)/k))` for raw `r` below `a`, with
  `k = 0.03 · (b − a)`;
- everything between the levels is unchanged.

The levels themselves are not widened: measuring them on the full scan stops the clipping
too (1.2 %), but it darkened the sky (0.889 → 0.818), and the scan would no longer match
the preview.

**Result on that frame:** sky clipped 16.6 % → 1.9 %, sky tone 0.889 → 0.882. The automatic
tone stage after the inversion re-stretches the top, so the headroom alone has no visible
effect; it gives the shoulder room.

**Not solved by this:** the grain amplitude in the sky stays about 2.5× the reference software's (std
0.069 against 0.027). That comes from the curve shape of the generic profiles: a log curve
over a fixed 1 : 0.012 range, which is far steeper near the densest level than a curve
fitted to the frame's actual range. §5.2a fixes this for the generic monochrome profile
(sky grain 0.026).

### 5.4b Film base from the bare film around the frame (our addition) [I, design 2026-11-22]

**Why.** Auto mode (§5.4) takes the film base, the clear end `OrangeMaskWhite`, from the
clearest pixel inside the frame. That is right only when the frame contains film that is
almost bare. Several cases break it:
- **Overexposed frames** (the Portra 400 test) have no area near bare film. The clear end
  is placed too dense, which misplaces the stock curve (§5.2c) and the shadows.
- **A dark area in one dye** (deep foliage, say) shifts the per-channel balance.
- **Frames are estimated separately,** so frames of one roll can drift apart.

The unexposed film outside the picture is bare film, so it gives the true base for any
stock. That covers orange-masked color film, clear or lightly tinted bases (B&W, Harman
Phoenix and other weak-mask films) and grey bases alike. Nothing assumes an orange mask.
[I] A weak-mask film still needs a color correction for its dye crosstalk; the base only
fixes the black point and the neutral balance.

**Where it is measured.**
- The raw, uninverted **overview prescan**, which covers the whole holder or bed, gaps
  and margins included.
- It is not measured in the frame or the zoomed view. So a frame cropped inside the
  picture still gets its base.
- Units are those of `OrangeMaskWhite`: the raw 16-bit value ÷ 65535, per channel. A grey
  negative uses one channel.
- [I, to check on hardware] The prescan and the final scan must use the same exposure for
  their raw levels to match. If they differ, the base is scaled by the exposure ratio.

**Ownership.**
- Each frame has its own film base.
- There is no strip model, because a strip can hold frames of different films. Frames can
  also be cut and mixed, held in a holder that covers the gaps, or laid loose on the glass
  at any angle.
- Find Frames' strip and gap results are only a hint for where to look.
- A pick applies to that frame only. There is no sharing between frames (user decision,
  2026-11-22).

**Automatic search (one frame).**

The sizes are in mm at the prescan's resolution. All thresholds are our choices [I], to be
tuned on real scans.

1. **Band.** A band along the frame's rectangle on all four sides, following the frame's
   rotation. It runs from 2 mm **inside** the edge to 4 mm outside it (6 mm wide).
   - Frames from Find Frames touch their neighbours, so the gap between two frames lies
     inside the rectangles' edges.
   - A frame drawn inside the picture reads only picture on the inner part. That is
     rejected (step 5) unless it is as clear as the frame's own clearest level, in which
     case the result is no different from the in-frame estimate.
2. **Own half only.** A patch is dropped if it lies inside another frame's rectangle, or
   nearer to another frame than to this one. In a gap between two frames, each frame reads
   only its own half.
3. **Strips.** The band is sampled with thin strips laid along the edge:
   - 2 mm long and 0.3 mm thick (at least 3 pixels), stepped half a strip's length along
     the edge and one pixel across it;
   - the gap between 35 mm frames on the GT-X980's holder prescan is only about 3 pixels
     (0.5 mm) at 160 ppi, too narrow for a square of any useful size [HW, 2026-11-22];
   - for each strip, the per-channel mean `m_c` and the relative spread
     `s_c = std_c / m_c` are taken.
4. **Open light `O_c`.** The 99.9th percentile of each channel over the whole prescan: the
   level of open glass, holder gaps and sprocket holes. If the prescan has no open area,
   `O_c = 1`.
5. **Reject a patch** when:
   - **no film:** every channel has `m_c ≥ 0.95 · O_c` (gap, hole or glass);
   - **uneven:** any channel has `s_c > 0.05` (edge print, dust, a film edge or a cut;
     prescan noise alone on a dense orange base's blue channel reaches 1–2 %);
   - **image or fog:** any channel has `m_c < 0.97 · W_c`, where `W_c` is the clear end Auto
     mode found inside the frame (§5.4). The base can be no denser than the clearest part
     of the picture. A denser patch is picture, fogged rebate (a light leak or a roll end)
     or overlapping film.
6. **Clearest cluster.** Of the accepted patches, keep those within 3 % (per channel) of
   the clearest one, the one with the highest `Σ m_c / O_c`. Picture that leaks into the
   band is denser, so it falls out here.
7. **Per side and agreement.**
   - Each side's kept patches give a per-channel median.
   - Sides agree when their medians differ by at most 3 % in every channel.
   - Sides that don't agree with the side holding the most patches are dropped.
8. **Result.**

   | State | When | Base used |
   |---|---|---|
   | **Found** | two or more sides agree | median of the kept patches |
   | **Found, one side** | only one side has kept patches | median of that side |
   | **Not found** | no patch accepted, or the sides disagree with no majority | none: the in-frame clear end (§5.4) stays |

   - Every kept strip is recorded for Show, with their count for the readout. The base is
     the median of all of them, not an average of two points. On the holder prescan a
     35 mm frame typically has 40–70 kept strips.
   - The Not found state is shown in amber, so the user knows to check or pick.

**How it is used.**
- It replaces `OrangeMaskWhite` (the clear end) for that frame only.
- The dense end `OrangeMaskBlack` still comes from inside the frame.
- Auto-neutralise (§5.4 step 4), the fitted curves (§5.2a–c, whose range is dense ÷ clear)
  and the shoulder (§5.4a) all use the measured base.
- With Auto off the stored levels stay as they are, and a picked base still replaces the
  clear end.

**User controls.**

| Where | Control | Behaviour |
|---|---|---|
| Status bar under the preview, right end, beside the black and white point buttons | **Show film base** | while held, fills **every strip the base was read from** (or the picked square) in the film-base color with a dark edge, so it shows on both sides that contributed and, zoomed in, the strips inside the frame edge are in view (like Show black / white point, ui spec §4.2a) |
| same | **Pick film base** | a pipette. While it is active the Loupe shows its film-base view (below); a click on the preview reads the bare film around the point the way Auto does (below), from the prescan, for that frame only |
| same | **Film base: Auto** | discards a picked or copied base and searches again |
| Negative panel | readout | the base swatch (raw color), raw R, G, B in percent of full scale, and the source: "Auto (N readings, S sides)" (the number of strips the median was taken from and the sides they lie on), "Picked" or "measured from the picture" when no bare film was found. A **Pick** button does the same as Pick film base below the preview |
| Preview | active frame outline | **dashed** instead of solid while Auto found no base for the active frame, so a failed search shows without opening the Negative panel |

- **Availability.** The status-bar buttons are greyed out unless the active frame is a
  negative. A negative saved as RAW keeps them (design 2026-11-29): its base is not used
  in the saved data, but it is written into the file for later inversion (file-output
  spec §5f).
- **When Auto runs:**
  - for each negative frame found by Find Frames (every found frame starts on Auto,
    even if the frame it was made from had a picked base);
  - when a frame is switched to Negative from Positive or Kodachrome;
  - when Auto is pressed;
  - whenever the frame's levels are measured again (frame moved or resized);
  - for every negative frame when a prescan (including the cached one at start-up) or a
    saved frame set is loaded, so no frame keeps a base measured by an earlier version;
  - a new prescan starts its frame on Auto.
- The strips used are saved with the frame, so Show works after a restart, for a picked
  base too.
- A frame with a picked base keeps it until Auto is pressed.

**Loupe film-base view (while Pick is active).**
- **View:** the **raw, uninverted** film around the pointer, magnified and lifted with a
  2.2 gamma so dense film is visible, with the 1 mm sampling square drawn on it.
- **Readings:** the square's mean raw R, G, B, a swatch of that raw color, and its flatness
  (`max s_c` in percent).
- **Verdict** from the rules in step 5, one line so the Loupe keeps its size: "Bare
  film", "No film", "Uneven" or "Picture or fog". The meaning shows on hover.
**Pick reads an area, like Auto (2026-11-22).**
- **Strips around the click.** Auto's thin strips (2 mm × 0.3 mm), in both orientations,
  are laid with their centres within **2 mm** of the click: a quarter strip's length apart
  along each strip and one pixel apart across it.
- **Which count.** Strips that pass the bare-film tests of step 5 are kept. The clearest
  of them and those agreeing with it within 3 % give the **median**, as in step 6.
- **Fallback.** When no strip qualifies, the plain mean of the **1 mm square** under the
  pointer is used. The square's verdict is then shown, and the readout says
  "Picked (1 mm square)".
- **Why.** A 1 mm square alone is wider than the gap between 35 mm frames on the holder
  prescan (about 0.5 mm). It reads "Uneven" there, and a speck in it moves the result.
  The strips fit the gap and the median ignores outliers.
- **Measured [HW data].** On the holder prescan, a click in the 3-pixel gap below the
  first Portra frame gave 7 strips and 29.6 / 11.1 / 7.1 %, against Auto's
  30.6 / 11.4 / 7.4 % for that frame. The square alone there read "Uneven".
- **Loupe.** It draws the 2 mm search circle and the 1 mm square. The readings show the
  picked base, how many strips it comes from (or, without strips, the square's
  flatness), a swatch and the verdict.
- **Readout.** "Picked (N readings)", or "Picked (1 mm square)".
- **Clicking always accepts the square, even with a warning showing.** The user has the
  final say.

**Test on the real holder prescan [HW data, 2026-11-22].** This used the 160 ppi raw
prescan of the 35 mm holder (`hw-2026-11-21`), with the app's frames from its sidecar.
- **All 12 negative frames found a base.** Six found it on one side, six on two.
- **Portra 400:** 28.4–30.7 % R, 10.6–11.7 % G and 6.8–7.4 % B. Frames towards the ends
  of the strip read a little lower, which fits the lamp falling off along the bed; a
  per-frame base follows that.
- **Kentmere 400:** 35.3–36.2 % R, 34.9–35.6 % G and 41.0–42.7 % B.
- **On the overexposed Portra frames the base is far clearer than the in-frame estimate,**
  for example 30.6 / 11.4 / 7.4 % against 24.9 / 8.3 / 4.2 %. That is the case this
  feature is for.
- **An earlier version did worse.** With 1 mm squares and the band only outside the frame,
  2 of the 12 found a base, because the gaps lie inside the frames' edges and are narrower
  than a square.

**Fallbacks.**
- A file opened from disk has no surroundings beyond the frame, unless it was saved with
  them. A RAW negative saved by ScannerCraft carries the base measured at scan time in its
  XMP (file-output spec §5f), and that value is used. Otherwise the search runs on what
  there is, and then the in-frame clear end is used.
- With a slide or a positive, the film base does not apply. With RAW output of a negative
  it does not change the saved data, but it is measured and embedded in the file
  (file-output spec §5f).

### 5.5 Curve spline [V]

The same algorithm is used for the output table (§5.2) and for the editable curve (§3.3, 256
samples). All arithmetic is 32-bit float; the curve-editor variant stores its results as
doubles.

It is an **interpolating cubic spline in second-derivative (moment) form**, solved with a
tridiagonal (Thomas) sweep. Its boundary handling is non-standard and is specified exactly
below; reproduce it literally for parity. It is **not monotonicity-preserving**. Monotonicity
comes only from the input points (the editor enforces x spacing ≥ 0.02 and y spacing ≥ 0.006).

**Inputs:**
- n ≥ 1 points (x_i, y_i), i = 1..n, ordered by increasing x,
- a sample count S ≥ 2,
- a scale k (1.0 in all observed uses).

**1. Phantom end points**

```
(x_0, y_0)         = 2·(x_1, y_1) − (x_2, y_2)
(x_{n+1}, y_{n+1}) = 2·(x_n, y_n) − (x_{n−1}, y_{n−1})
```

**2. System, rows i = 1..n**

```
h_i = x_{i+1} − x_i
d_i = 2·(x_{i+1} − x_{i−1})
r_i = 6·[ (y_{i+1} − y_i)/h_i − (y_i − y_{i−1})/(x_i − x_{i−1}) ]
```

Then override:

```
d_0 = d_2,  h_0 = h_1,  r_0 = 0,  r_n = 0
```

(These are taken as-is. d_0 really does copy row 2.)

**3. Forward sweep, k = 0..n−1**

```
m = h_k / d_k
r_{k+1} −= m·r_k
d_{k+1} −= m·h_k
```

**4. Back substitution**

```
M_{n+1} = r_n / d_n
for k = n down to 0:  M_k = (r_k − h_k·M_{k+1}) / d_k
```

**5. Sampling.** For s = 0..S−1:

```
x = x_1 + s·(x_n − x_1)/(S − 1)
```

- **Endpoints:** if x ≥ x_n, y = y_n. If x ≤ x_0, y = the near end value.
- **Otherwise:**
  - Let j be the largest index in 1..n−1 with x_j ≤ x.
  - Let h = x_{j+1} − x_j and Δ = x − x_j.
  - Evaluate:

    ```
    y = y_j + Δ·( (y_{j+1} − y_j)/h − h·(2·M_j + M_{j+1})/6
                  + Δ·( M_j/2 + Δ·(M_{j+1} − M_j)/(6·h) ) )
    ```

**6. Output.** `S[s] = k · clamp(y, 0, 1)`.

**Rust note:** implement this as a standalone function with golden tests. The infrared dust removal inverse
table (infrared dust removal spec §1.2) also needs the output to be monotonic. Clamp the table to be
non-decreasing (running max) only when building the inverse, never in the forward table.

### 5.6 Implementation status and choices (Rust `imgproc::negative`)

**Status [HW].** The table construction (§5.1–§5.3), the spline (§5.5) and auto mode
(§5.4) are implemented. They were run on a real 600 ppi color negative from our driver,
after infrared dust removal.
- Auto mode found the film base (white) at (0.453, 0.186, 0.100) and the densest point
  (black) at (0.085, 0.019, 0.006). This orange base fits the shipped preset noted in §1.
- With the Linear profile and γ 2.2, the positive had natural colors. Contrast was a
  little flat, as expected without a film curve.
- Auto-neutralise gains were (1.00, 0.94, 1.02).

**Implementation status (`crates/imgproc/src/negative`):**

| Topic | Rust implementation vs verified spec |
|---|---|
| Profiles / `(Linear)` | Separate database (`negative::db::FilmProfileDb`, open `FILMDB 1` format) with scanner-source aliasing (`EpsonV800` → `EpsonV700`) and uniqueness-checked custom saves. Built-in `(Linear)` is a 2-point profile that bypasses the spline and evaluates the exact analytic power curve `p^(1/γ)` (§5.2 step 4) [V]. |
| `Tolerance` scale (Q3) | Aligned: max `0.001`, default `0.00016` (0.016 % per end; UI `16` ÷ 100 000) [V]. |
| Region margin (Q3) | Aligned: `DEFAULT_MARGIN = 0.10`, clamped to `[0.0, 0.8]` [V]. |
| Neutral statistic (Q3) | Aligned: unweighted grey-world arithmetic mean of the converted positive [V]. |
| Table storage | Float values rounded to nearest 16-bit |
| Single-channel input | Implemented: one table from the averaged R, G, B curve points (our points are floats, so the plain mean stands in for the reference software's integer `(R+G+B+1)/3`) with the channel-0 levels, single-channel auto levels, and no auto-neutralise (§5.2, §5.4) [V]. Curves whose channels have different point counts (possible only in our format) use the green points [I]. Used by the chain's tone input and `scannercraft-cli invert`. |

## 6. Open questions

- ~~**Q1.** The spline type.~~ **Resolved [V]** (§5.5): a cubic spline in moment form with
  phantom end points and a quirky boundary row. The "1.0" parameter is an output scale.
- ~~**Q2.**~~ **Resolved [V]**: Shad/High are auto-detected histogram levels and are not used
  by the table.
- ~~**Q3.** Auto-mode constants.~~ **Resolved [V]** (§1, §5.4):
  - region margin: `AutoFrameInset` default `0.10` (active by default), clamped to `[0.0, 0.8]`;
  - `Tolerance` maximum: `0.001`, so default is `0.16 × 0.001 = 0.00016` (0.016 %);
  - neutral statistic: exact unweighted per-channel arithmetic mean of the converted positive
    normalised to `[0, 1]`.
- ~~**Q4.**~~ **Resolved [V]**: the neutralise factors are gains with a quartic ramp (§5.3).
- ~~**Q5.**~~ **Resolved [V]**: the target values are output levels for the dense and film-base
  endpoints (§5.1).
- ~~**Q6.** GT-X980 profile family and `(Linear)` profile.~~ **Resolved [V]** (§4.1, §5.2):
  scanner ID `0x00080320` selects `"EpsonV800"`, which aliases to the `"EpsonV700"` profile
  folder; `< 3`-point curves (such as the 2-point `(Linear)` profile) bypass the spline and
  evaluate the exact analytic power curve `p^(1/γ)`.
- ~~**Q7.** The B&W negative path.~~ **Resolved [V]** (§5.2, §5.4): same model collapsed to one
  channel, averaging profile curve points as `(R + G + B + 1) / 3`, running single-channel
  histogram/extreme-pixel analysis, and skipping auto-neutralise.
- **Q8.** Our generic `<Standard>` and `<Monochrome>` profiles are log curves over a fixed
  1 : 0.015 / 1 : 0.012 range, scaled linearly between the measured levels. On a thin negative
  (a K400 frame spanning 0.75 D) the bright end comes out about 5× steeper than a log curve
  fitted to the frame's own range, which enlarges grain (2.5× the reference software's in the sky) and
  darkens the mid-tones (0.50 against 0.68) (§5.4a). **Partly resolved [I]** (§5.2a): the
  generic monochrome curve now takes its range from the measured levels with a contrast
  exponent of 1.5, which matches the reference software's sky grain and mid-tones on that frame. Still
  open: how the reference software's own profile curves behave on such a frame; the reference software's lighter
  deep shadows. The color version is done for the generic profile (§5.2b, per-channel
  ranges, S-curve). *The reference software's own curves: not needed by ScannerCraft (ours fits its
  own, and the user keeps our look, Q9); open for full coverage.*
- **Q9.** *Resolved except the toe placement (§5.2c):* stock profiles store each layer's density span. Each
  channel's frame density is taken back through that layer's curve. Still open:
  - where the frame's clearest level sits on the stock's curve. Measuring the true film
    base on the unexposed rebate between frames would place an overexposed frame correctly
    (design in §5.4b);
  - why the reference software's blues are more saturated. **Measured 2026-11-28** on the Portra 400
    frame: our chain was run on the reference software's own raw of that frame, so the output is
    pixel-aligned with its Portra 400 output (`gui` test `color_raw_compare`, compared with
    the `fileout` example `color_compare`):
    - **It is a grey-axis tilt, not a saturation difference.** Ours is 6–8 b* yellower than
      the reference software in shadows and lower mid-tones (L* 10–60) and 3–4 b* less yellow in the
      highlights (L* 80–100), with black and white neutral in both. The yellow cancels
      blues: blue hues (240–330°) reach only 0.3–0.5× the reference software's chroma, while greens
      are 1.3× stronger in ours.
    - **Per channel:** through the mid-tones our blue matches the reference software (ours 100 →
      101 of 255), but our red and green are lighter (100 → 83 and 89). At the top, the
      original's blue is darker (ours 244 → 234), which makes its highlights warmer.
    - **Not the stock fitting.** Our generic `<Standard>` curve shows the same tilt (b* +5 to
      +15 in L* 10–50). Placing the frame's clearest level higher up the stock curve (the
      toe question above) removes the 3 L* lift of the lower mid-tones but leaves the tilt
      unchanged.
    - **Not auto-neutralise.** Both use the grey-world gain of §5.3–5.4; it equalises the
      frame mean, which the bright sky dominates, so the mid-tones keep their tilt.
    - The reference software's own generic curve leans magenta-blue on this frame (a* +6 to +12,
      b* down to −7), so its Portra 400 curves set the mid-tone balance per stock.
    - **Decision (user, 2026-11-28): keep ours.** No mid-tone neutralisation is added; the
      original's cooler mid-tones are a difference of look, not a defect to copy. A user
      who wants them cooler uses the neutral pipette or Picture Settings.

- **Q10.** *Mostly resolved [HW, 2026-11-27]:*
  - **Prescan vs final-scan raw levels:** verified on the GT-X980 (645 color negative, same
    linear gamma / gain 1.0 settings): on the bare film rebate (`x = 55–95 mm, y = 35–39 mm`),
    160 ppi prescan mean RGB `[0.3730, 0.1446, 0.0826]` vs 1200 ppi scan `[0.3734, 0.1449,
    0.0829]` (ratios `1.0012, 1.0024, 1.0042` — within 0.4 %); on a picture patch, ratios
    `1.0004, 1.0024, 1.0063` (within 0.6 %). Exposure does not change with resolution, so
    no scaling between prescan and final scan is needed.
  - **Search thresholds on real holders:** verified on the 35 mm holder (12/12 negative
    frames), 35 mm half-frame holder (31/31 frames), and 120 medium-format holder (4/4 645
    frames: 38.0–38.6 / 16.0–16.7 / 8.8–9.0 %, 3 two-sided + 1 one-sided). Still open:
    4×5 holder and loose sheets on glass. *Needs hardware (README "Sheet film on the
    glass").*
