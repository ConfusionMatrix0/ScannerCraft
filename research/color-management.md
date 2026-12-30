# Spec: color management (CMS)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Key finding [V]

The reference software's color management is a thin layer over **LittleCMS 2**:
- The profile wrapper and converter classes are built on it.
- Transforms are created with LittleCMS's standard multi-profile and proofing transform calls,
  using standard LittleCMS pixel-format and flag values.
- Color management runs in **three distinct stages** (§4):
  1. **Input → Internal** (pipeline filter),
  2. **Internal → Monitor** (preview rendering only), and
  3. **Internal → Output** (appended dynamically at export time when enabled).
- **Negative mode (negative conversion) interaction:** when scanning color negatives, the reference software ignores
  and disables the scanner's input ICC profile and instead treats negative conversion's output as
  **Adobe RGB (1998)** before converting into the user's `Internal` working space (§4.1).

A Rust implementation can therefore use the `lcms2` crate (bindings to the same library) with
the settings below, and should get matching output for the same profiles. The remaining
differences would come only from the LittleCMS minor version and from which profiles are used.

## 1. Settings [V]

### 1.1 Per-filter settings [V]

The reference software validates these and resets invalid values to the defaults:

| Setting | Range | Default | Notes |
|---|---|---|---|
| input profile | ICC profile | the configured default input profile; if that is invalid, `StdInputRGB` (or `Adobe1998` in negative mode) | "No valid input profile available, trying to use default RGB profile" |
| output profile | ICC profile | `StdOutputRGB` (working-space profile) | |
| target color mode | enum 0–7 | the output profile's color mode | `0` = Undefined/Any, `1` = Gray, `2` = Two-channel, `3` = RGB (3-ch), `4` = CMY, `5` = CIELab, `6` = CMYK (4-ch, min-is-white), `7` = RGBA / RGB+extra. Compatible pairs accepted without reset: `3 ↔ 7` and `4 ↔ 6`; `0` accepts anything [V] |
| output pixel type (`FilterNewPixelType`) | enum 0–9 (10 = invalid) | 4 (RGB16); reset to 4 if > 9 | `0` = RGBA8, `1` = Gray8, `3` = RGBA16/CMYK16, `4` = RGB16, `5` = Gray16, `6` = RGBAf32, `7` = Grayf32. Recomputed during `prepare` from the output profile's color mode and input bitmap bit depth (8 vs 16) [V] |
| rendering intent | 0–3 | 0 (perceptual) | 0 perceptual, 1 relative colorimetric, 2 saturation, 3 absolute colorimetric; passed through unchanged as the LittleCMS intent |
| rendering quality | 0–3 | 2 | Selects the LittleCMS precalculation resolution (§2): `2` = high-res (`HIGHRESPRECALC`, `0x0400`); any other value (`0`, `1`, `3`) = low-res (`LOWRESPRECALC`, `0x0800`) [V] |
| black-point compensation | bool | false | Key `BlackPoint` (also `BlackPointC`). Effective only when `quality == 2` or soft-proofing is active (§2) [V] |
| use embedded profile | bool | false | If true (or if the configured input profile is invalid) and the input bitmap carries a valid embedded profile, that embedded profile is used as the input profile [V] |

### 1.2 Global CMS preferences and profile slots [V]

Global CMS preferences define three stage switches and nine profile slots:

| Preference | Values | Default | Notes |
|---|---|---|---|
| CMS enabled | bool | true | Master toggle |
| `Input -> Internal` match | `0` = `<None>`, `1` = `LittleCMS` | `1` | Controls Stage 1 (the input stage) |
| `Internal -> Monitor` match | `0` = `<None>`, `1` = `LittleCMS` | `1` | Controls Stage 2 (preview display) |
| `Internal -> Output` match | `0` = `<RGB>`, `1` = `LittleCMS`, `2` = `CIE-Lab` | `0` | Controls Stage 3 (export transform) |
| Rendering intent | `0`–`3` | `0` (perceptual) | Global default intent |
| Embed ICC profile | bool | true | Controls ICC embedding in saved files (§4.4) |

**Five input profile slots** are maintained separately and selected by active film type and
scan source [V]:

| Condition | Input profile slot |
|---|---|
| Film type == Kodachrome (`2`) | `CMSInputKodachromeProfile` |
| Scan source == Reflective (`1`) | `CMSInputReflectiveProfile` |
| Scan source == Reflective 3D (`13`) | `CMSInputReflective3DProfile` |
| Scan source == Transmissive (`2`–`8`, `10`–`12`) | `CMSInputTransmissiveProfile` |
| Any other scan source (e.g. RAW + IR / File input) | `CMSInputFileProfile` |

In addition, global preferences store **Internal RGB** (`CMSInternalProfile`), **Internal
Gray** (`CMSGrayProfile`), and **Output / Printer** (`CMSOutputProfile`) profiles.

## 2. Transform construction [V]

The transform has a profile chain: input, then optionally intermediates, then output. An
optional proofing profile can be added.

**Flags (LittleCMS values):**

```
flags = LOWRESPRECALC (0x0800)
if quality-mode == 2:            flags = HIGHRESPRECALC (0x0400)    # replaces low-res
if proofing profile present and the chain has exactly 2 profiles:
                                 flags |= SOFTPROOFING (0x4000)
if BPC enabled and (quality-mode == 2 or soft-proofing):
                                 flags |= BLACKPOINTCOMPENSATION (0x2000)
```

- `quality-mode` is checked strictly for `== 2`; values `0`, `1` and `3` all fall into
  `LOWRESPRECALC (0x0800)` [V].
- Black-point compensation (`0x2000`) takes effect **only** together with `quality-mode == 2`
  or soft-proofing (`0x4000`) [V].
- `cmsFLAGS_COPY_ALPHA` is **never set** during transform construction, and the 4-channel
  16-bit matcher (`RGBA16 → RGBA16`) does not copy alpha manually [V].
- After transforming all scanlines, the bitmap matcher attaches the output profile to the
  destination bitmap and sets its color mode to the output profile's color mode — except that
  an input bitmap with color mode `7` (RGBA / RGB+extra) keeps mode `7` when the output
  profile is mode `3` (RGB) [V].

**Calls:**
- **Two profiles:** a proofing transform. Arguments: input profile and format, output profile
  and format, the proofing profile (or none), the user intent, proofing intent = relative
  colorimetric (1), flags.
- **More than two profiles:** a multi-profile transform over the whole chain with the user
  intent and the same flags.
- **Fewer than two profiles:** no transform (pass-through).

### 2.1 Pixel formats [V]

Bitmap types map to LittleCMS format words (standard bit layout: color space << 16,
float << 22, extra channels << 7, channels << 3, bytes per sample):

| Bitmap type (`FilterNewPixelType`) | Samples | Format |
|---|---|---|
| `0`: RGBA, 8-bit | 3 + 1 extra, 1 byte | RGB, extra 1, bytes 1 |
| `1`: grey, 8-bit | 1, 1 byte | grey, bytes 1 |
| `3`: RGBA / CMYK, 16-bit | 3 + 1 extra (or 4 for CMYK), 2 bytes | RGB extra 1 / CMYK 4-ch, bytes 2 |
| `4`: RGB, 16-bit | 3, 2 bytes | RGB, bytes 2 |
| `5`: grey, 16-bit | 1, 2 bytes | grey, bytes 2 |
| `6`: RGBA, float32 | 3 + 1 extra, float | RGB, extra 1, float, bytes 4 |
| `7`: grey, float32 | 1, float | grey, float, bytes 4 |

- Color space comes from the profile's `EsfColorMode`: `1` = grey (`PT_GRAY`, `0x30000`),
  `3`/`7`/default = RGB (`PT_RGB`, `0x40000`), `4` = CMY (`PT_CMY`, `0x50000`), `5` = Lab
  (`PT_Lab`, `0xa0000`), `6` = CMYK (`PT_CMYK | FLAVOR(1)`, `0x62000`).
- CMYK uses the "min-is-white" flavour with 4 channels and no extra channel.
- 16-bit samples are in native byte order (no `ENDIAN16` flag).
- Preview display (`toQImage`) converts directly to 32-bit RGB display buffers
  (`QImage::Format_RGB32`, LittleCMS format `0x44499` = BGRA/BGRx 8-bit), parallelised across
  scanline chunks [V].

Supported bitmap-to-bitmap conversions (from the template instances present) [V]:
- RGBA8 → RGBA8,
- RGBA16 → RGB16 or RGBA16,
- RGB16 → RGB16 or RGBA16,
- grey8 → grey8,
- grey16 → grey16.

## 3. Profile discovery, aliases and defaults [V]

### 3.1 Profile catalogue and loading [V]

On startup, the profile handler scans two directory roots recursively for ICC files:
1. The application's user profile folder: `<AppData>/<application>/Profiles`
   (Windows: `CSIDL_APPDATA`).
2. The operating system color directory (Windows: `MSCMS.DLL::GetColorDirectoryW`, typically
   `C:\Windows\System32\spool\drivers\color`).

Discovery rules [V]:
- Files whose names contain `cdmp`, `.pdf`, `.rtf`, `.gmmp`, or `.camp` are skipped.
- Profiles are opened via LittleCMS either from disk (stripping an internal `"file:"` URI
  prefix) or from an in-memory ICC byte buffer.
- Profiles are deduplicated by their ICC description string. (Cross-platform macOS logic gives
  precedence to profiles under `/System/Library/ColorSync` when an alias already exists.)
- A preferences blacklist (`NotAllowedProfile<N>`) excludes disallowed profile names.

### 3.2 Built-in aliases and default role slots [V]

The profile handler maintains an internal alias table mapping standard ICC description strings
to short internal keys:

| ICC description | Internal key |
|---|---|
| `Adobe RGB (1998)` | `Adobe1998` |
| `sRGB IEC61966-2.1` | `sRGB` |
| `eciRGB v2` | `eciRGBv2` |
| `Wide Gamut RGB` | `WideGamut` |

Eight default role slots are populated as profiles are registered, matching each profile's
description against configured default names (defaulting to `sRGB IEC61966-2.1` for RGB) and
filtering by compatible color mode:
- `StdInputRGB` / `StdOutputRGB` (modes `0`, `3`, `7`)
- `StdInputLab` / `StdOutputLab` (modes `0`, `5`)
- `StdInputGrey` / `StdOutputGrey` (modes `0`, `1`)
- `StdInputCMYK` / `StdOutputCMYK` (modes `0`, `4`, `6`)

### 3.3 OS monitor profile [V]

On Windows, the monitor ICC profile path is retrieved via `GetDC(NULL)` → `GetICMProfileW` →
`ReleaseDC(NULL, hdc)`. If the returned profile cannot be opened or is invalid, the handler
falls back to the catalogued `"sRGB"` profile [V].

### 3.4 Scanner profiles for the GT-X980 [V]/[I]

- The reference software ships scanner input profiles and creates custom ones through IT8 calibration (see
  `it8-calibration.md` §3 for the exact regression/CLUT model it generates).
- Do not reuse profiles supplied with other software. Either build our own GT-X980
  profile from an IT8 target (e.g. with ArgyllCMS or our own IT8 implementation) or use
  published standard spaces.
- Raw scanner RGB is linear (see the Gamma section of the tone spec). An input profile must
  match the tone state of the data it is applied to: linear, or after Gamma/negative conversion.

## 4. Pipeline stages, negative conversion interaction and ICC embedding [V]

### 4.1 Stage 1: `Input -> Internal` (the input stage) [V]

Runs in the main filter chain after inversion (`negative conversion`) and infrared dust removal (see
`pipeline-order.md`). It is skipped when `Input -> Internal == <None>` (`0`) or in
raw/HDR scan modes.

**Input profile resolution order [V]:**
1. If the input bitmap already has a valid embedded ICC profile (and either "use embedded" is
   enabled or the configured input profile is invalid), use the bitmap's embedded profile.
2. **If Negative mode (negative conversion) is active:** the scanner's configured input profile is
   **ignored** (and disabled in the CMS UI with the tooltip *"Previously chosen input profile
   is ignored because of negative conversion"*). Instead, the filter looks up **`Adobe1998`**
   (`Adobe RGB (1998)`) from the profile handler as the input profile. Because negative conversion runs
   *before* the input stage, negative conversion's built-in film curves produce positive colors calibrated
   to Adobe RGB (1998), and the input stage converts from Adobe RGB (1998) to the user's
   selected `Internal` working space (e.g. sRGB).
3. **Otherwise (Positive, Kodachrome, File):** use the active scan-mode input profile slot
   (§1.2).
4. **Fallback:** if still invalid and the bitmap is RGB/RGBA (`3` or `7`), fall back to
   `StdInputRGB`.

**Output profile:** `Internal RGB` (for RGB/RGBA) or `Internal Gray` (for Gray).

**Ours (2026-11-28):** rule 1 (the bitmap's embedded profile) is followed for opened files,
for Positive frames only, at the film color stage, converting to linear sRGB (file input
spec §5a). A scanner-class (`scnr`) profile is applied after the positive gamma, where the
original applies its scanner profile; display and color-space profiles replace the gamma's
role. Rules 2–4 are as before.

### 4.2 Stage 2: `Internal -> Monitor` (preview only) [V]

When `Internal -> Monitor == LittleCMS` (`1`) and both the `Internal` profile and the OS
monitor profile are valid, preview rendering converts from `Internal RGB` (or `Internal Gray`)
to the OS monitor profile (fallback `"sRGB"`). Does not affect saved file output.

### 4.3 Stage 3: `Internal -> Output` (export time) [V]

Appended dynamically at the end of the pipeline when exporting a non-raw RGB image (`mode == 3`,
not raw/HDR) and `Internal -> Output == LittleCMS` (`1`):
- Converts from `Internal RGB` to `Output / Printer` (`CMSOutputProfile`).
- If the output profile's color mode is CIELab (`5`), the rendering intent is forced to
  **Relative Colorimetric (`1`)** [V].

### 4.4 ICC profile embedding in saved files [V]

When `Embed ICC profile` is enabled, the embedded profile is selected by color mode, bit
depth, raw/HDR flag, film type and active CMS stages:

1. **Bit depth < 8** (1-bit line art): embed nothing.
2. **Gray (`mode == 1`):**
   - If non-raw and `Internal -> Output == LittleCMS` (with valid Internal Gray & Output
     profiles): embed **Output profile**, *unless* Output is CIELab (`mode == 5`), in which
     case embed nothing.
   - Otherwise: embed **Internal Gray** profile if valid.
3. **RGB / RGBA (`mode == 3` or `7`), HDR / raw mode:**
   - If **Negative mode**: embed **nothing** (raw un-inverted negative sensor data).
   - Otherwise: embed the active **Input profile** if valid (so RAW + IR scans carry the
     scanner's input profile for later processing); else **Internal RGB** if valid.
4. **RGB / RGBA, normal (non-raw) mode:**
   - If `Internal -> Output == LittleCMS` (with valid Internal RGB & Output profiles): embed
     **Output profile**, *unless* Output is CIELab (`mode == 5`), in which case embed nothing.
   - Else if **Negative mode**: embed **Internal RGB** profile if valid.
   - Else if `Input -> Internal == LittleCMS` (with valid Input & Internal RGB profiles): embed
     **Internal RGB** profile.
   - Else if the active **Input profile** is valid: embed **Input profile** (data was not
     converted to Internal, so it remains in scanner space).
   - Else: embed **Internal RGB** profile if valid.
5. **Any other color mode:** embed nothing.

**Ours:** rule 3 is followed with our own profile as the input profile.
A positive color RAW file embeds linear sRGB (gamma 1.0); a negative embeds nothing (file
output spec §5d).

## 5. Open questions

- ~~**Q1.** How the 0–3 "rendering quality" setting maps to the internal precalculation
  mode.~~ **Resolved [V]** (§1.1, §2): `2` → `HIGHRESPRECALC` (`0x0400`) with BPC permitted;
  `0`, `1` and `3` → `LOWRESPRECALC` (`0x0800`) with BPC suppressed unless soft-proofing.
- ~~**Q2.** The color-mode enum values.~~ **Resolved [V]** (§1.1, §2.1): `0` = Undefined/Any,
  `1` = Gray, `2` = Two-channel, `3` = RGB (3-ch), `4` = CMY, `5` = CIELab, `6` = CMYK
  (4-ch min-is-white), `7` = RGBA / RGB+extra.
- ~~**Q3.** The meaning of the 0–9 setting (default 4).~~ **Resolved [V]** (§1.1, §2.1):
  `FilterNewPixelType`, the output bitmap pixel format enum (`4` = RGB16).
- ~~**Q4.** Whether the copy-alpha flag is used.~~ **Resolved [V]** (§2): never set; alpha is
  not copied by LittleCMS or by the 4-channel bitmap matcher.
- **Q5.** The exact LittleCMS 2.x minor version linked (confirmed LittleCMS 2 from `cmsio0.c`
  error strings, minor version number not pinned). *Not needed by ScannerCraft (it links
  LittleCMS 2 through the `lcms2` crate at the version in `Cargo.lock`); open for full
  coverage.*
