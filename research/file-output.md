# Spec: file output (TIFF, RAW + IR raw TIFF, Linear DNG)

**Status:** behavioural specification for the implementation.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 0. Key findings [V]

- **One writer for TIFF and DNG.** TIFF files are written through **libtiff** and Linear DNG
  is a subclass of the TIFF writer. The DNG variant overrides only a few hooks: thumbnail
  IFD, photometric, an image digest, and the DNG tags.
- **Metadata is written afterwards by Exiv2.** After the TIFF structure is closed, Exiv2
  re-opens the file and writes Exif, IPTC, XMP and the **ICC profile**. libtiff never writes
  tag 34675 itself.
- **Writes are atomic.** The image is written to a temporary file in the target directory
  first. Metadata is added to that file, which is then renamed onto the target.
- **No compression.** Every directory is written with Compression = 1 (none) and one row per
  strip, whatever the bit depth.
- **The "RAW + IR" raw format is an ordinary TIFF with an extra IFD** holding the 16-bit infrared
  plane, marked with NewSubfileType = 4.
- DNG output
  is implemented in the main executable.
- JPEG, JPEG 2000, PDF and PSD writers also exist. They
  are out of scope here (Q6).

## 1. File types and pixel formats [V]

The TIFF writer is instantiated for six bitmap types:

| Bitmap type | Samples × bits | Typical use |
|---|---|---|
| RGB, 16-bit | 3 × 16 | 48-bit color, HDR raw |
| RGBA-shaped, 16-bit | 4 × 16 | 64-bit: CMYK 16-bit |
| RGBA-shaped, 8-bit | 4 × 8 | CMYK 8-bit [I] |
| grey, 16-bit | 1 × 16 | 16-bit grey; the IR plane |
| grey, 8-bit | 1 × 8 | 8-bit grey |
| bilevel | 1 × 1 | line art |

**8-bit RGB is carried in the 4-channel 8-bit type [V].**
- The 4th byte is filler. When converting from RGB16 it is a copy of the blue sample.
- The TIFF writer stores the three color samples [I: the RGBA8 writer path is not established
  byte by byte].

### 1.1 Output bit depth: 48-bit or 24-bit [V]

- **Processing is 16-bit throughout.** Every stage works on RGB 16-bit (pipeline-order spec
  §1.3).
- **48-bit output:** the 16-bit result is written as is (RGB16 writer, §2).
- **24-bit output:** the 16-bit result is converted to 8-bit **after the whole chain**, by
  the general bitmap conversion. Per sample:

  ```
  out8 = trunc( v16 × 255 / 65535 )        computed in double precision, truncated toward zero
  ```

  - This is **truncation, not rounding**: only 65535 maps to 255, and 65534 maps to 254.
  - On average 8-bit output is half a level darker than rounding would give.
  - There is no dithering.
  - Grey-to-RGB conversion writes the same value to all three channels. For grey
    float/HDR sources the filler byte is 0.
- **Implementation:** offer both depths. For identical 24-bit output use the
  truncating formula above. Integer equivalent: `(v × 255) / 65535` with integer division,
  which matches the double-precision result for every 16-bit value.
- **Editions:** The reference software's color-depth menu varies by edition. That gating is licensing
  and out of scope. The conversion and writers themselves are ordinary code paths.

**Photometric interpretation** comes from the image's color mode. This also settles the
color-mode enum left open in the CMS spec (Q2 there):

| Color mode | Meaning | TIFF Photometric |
|---|---|---|
| 1 | grey | 1 (min-is-black) |
| 3, 7 | RGB (two variants) | 2 (RGB) |
| 4, 6 | CMYK (two variants) | 5 (separated) |
| 5 | CIELab | 8 (CIELab) |
| anything else | — | the save fails |

## 2. TIFF layout [V]

### 2.1 Opening

- Byte order: **little-endian**.
- **Classic TIFF by default.** A per-file "TIFF kind" field selects BigTIFF when it is 2. If
  it is 0 (unset), the writer sets it to 1 (classic). When the original picks BigTIFF is not established (Q2). Recommended: use BigTIFF automatically whenever the file could exceed 4 GiB.
- Two private tags are registered before any directory is written (§2.4).

### 2.2 Directory order

```
[IFD: thumbnail]      only when the format wants a thumbnail (DNG: yes; TIFF: no)
IFD: main image       NewSubfileType 0
[IFD: HiRePP]         reduced-resolution preview, only for large images when enabled (§2.5)
[IFD: infrared]       16-bit grey IR plane, only for RAW + IR (§2.6)
```

When a thumbnail is written, it comes **first** and the SubIFDs tag (count 1) is set on it.
libtiff then writes the next directory (the main image) as that thumbnail's SubIFD. This is
the standard DNG structure.

### 2.3 Tags written in every image directory

| Tag | Value |
|---|---|
| NewSubfileType (254) | 0 main; 1 thumbnail or HiRePP; 4 IR plane |
| ImageWidth (256) / ImageLength (257) | pixel size. For bilevel, the width is rounded down to a multiple of 8 [V] |
| BitsPerSample (258) | 16 for 16-bit types, 1 for bilevel. [I] 8 for 8-bit types (only the 16-bit instance was read) |
| SamplesPerPixel (277) | channel count (1, 3 or 4) |
| RowsPerStrip (278) | 1 |
| Compression (259) | 1 (none) |
| Photometric (262) | from §1 (DNG overrides it, §3) |
| PlanarConfiguration (284) | 1 (chunky) |
| XResolution / YResolution (282/283) | the image resolution in dpi (the same value for both) |
| ResolutionUnit (296) | 2 (inch) |

**Before the first directory only** (in the same IFD as the first image written):

| Tag | Value |
|---|---|
| Make (271), Model (272), Software (305), Copyright (33432) | text from the image's metadata store, each only if present |
| Orientation (274) | 1 |
| private tag 35243 | opaque byte blob from the metadata store, only if present (§2.4) |
| private tag 35244 "FILM" | opaque byte blob from the metadata store, only if present (§2.4) |
| SubIFDs (330) | 1 entry, only when a thumbnail is written |

### 2.4 Private tags [V]

| Tag | Name | Type | Notes |
|---|---|---|---|
| 35243 (0x89AB) | private | BYTE, counted, any length | scan parameters for raw files with infrared; not written by ScannerCraft |
| 35244 (0x89AC) | `TIFFTAG_FILM` | BYTE, counted, any length | film information |

- The contents are private and were not decoded (Q3).
- **Interoperability rule:** a re-implementation must ignore these tags when reading. It
  should not write them; it should use its own XMP namespace instead (§4).

### 2.5 HiRePP embedded preview [V]

"HiRePP" is a reduced-resolution copy embedded so that a viewer can open large files quickly.

- **Written when:** w·h > 10,000,000 pixels **and** the "Include HiRePP" preference is on
  [I: preference identity].
- **Size:** scale factor f = √(w·h / 1,500,000). The preview is round(w/f) × round(h/f), so
  about 1.5 MP with the same aspect ratio. Rounding is half away from zero.
- **Resampling:** the same downscale routine as previews. The filter is not established (Q4).
- **Directory:** NewSubfileType = 1, same pixel type as the main image, all §2.3 tags.

### 2.6 RAW + IR raw: the infrared plane [V]

- If an IR bitmap is supplied with the scan, it is written after the main image (and the
  HiRePP, if any) as a **16-bit, single-channel** directory.
- Its NewSubfileType is 4, the TIFF "transparency mask" bit, and its Photometric is 1. All
  other §2.3 tags apply.
- These are the formats the UI calls "48 Bit RAW + IR" (RGB 48 + IR 16) and its grey version
  (grey 16 + IR 16).
- **Reading:** the matching loader looks for this directory.

### 2.7 Sample encoding [V]

Pixels are written one row per strip, interleaved, in native little-endian order. Sample
values are transformed as follows:

| Photometric | Stored value |
|---|---|
| 5 (CMYK) | 65535 − v, a bitwise NOT. The internal CMYK is the inverse of TIFF's "0 = no ink" |
| 8 (CIELab) | channel 0 (L*) unchanged; channels 1 and 2 (a*, b*): (v + 0x7FFF) mod 65536 |
| all others | v unchanged |

[I] The Lab rule converts an internal unsigned a*/b* centred on 0x8000 into the
two's-complement signed encoding TIFF expects. It is off by one: 0x8000 becomes −1. A
re-implementation that wants identical files must copy this exactly.

**Bilevel rows:** pixels are packed MSB-first, 8 per byte. Any non-zero source sample sets
the bit.

### 2.8 Write sequence and error handling [V]

1. Reject any target that isn't a local file path.
2. Build a temporary path next to the target.
3. Prepare the metadata store from the bitmap: resolution, ICC profile, Exif fields.
4. Write the directories in the order of §2.2. If any row write fails, the save fails.
5. Close the TIFF.
6. Exiv2 pass (§4).
7. Rename the temporary file onto the target. If the rename fails, delete the target and
   report failure. [I] The temporary file is left behind in that case.

## 3. Linear DNG [V]

A DNG is written by the same writer with these overrides.

**Structure:**
- **IFD0** is a thumbnail:
  - NewSubfileType 1, RGB, photometric from §1.
  - Its longer side is scaled to 256 px: each side is multiplied by 256 / max(w, h) and
    truncated.
  - It carries SubIFDs = 1.
- **SubIFD** is the full image:
  - NewSubfileType 0, uncompressed, one row per strip, 16-bit.
  - **Photometric = 34892 (LinearRaw)**.

**DNG tags** (added through the metadata store and written by Exiv2):

| Tag | Value |
|---|---|
| DNGVersion (50706) | 1.4.0.0 |
| DNGBackwardVersion (50707) | 1.0.0.0 |
| UniqueCameraModel (50708) | an application-supplied model string [I: scanner name] |
| ColorMatrix1 (50721) | color images only: the standard XYZ(D65) → linear sRGB matrix, as rationals over 10⁷ (below) |
| AsShotWhiteXY (50729) | color images only: 0.3127, 0.3290 (D65) |
| MakerNoteSafety (50741) | written; value [I] 0 |
| NewRawImageDigest (51100) | MD5 (below) |

The ColorMatrix1 values are the published sRGB constants:

```
 3.2404542  −1.5371385  −0.4985314
−0.9692660   1.8760108   0.0415560
 0.0556434  −0.2040259   1.0572252
```

In other words, the reference software declares the DNG's linear data to be **linear sRGB primaries**. No
calibration illuminant is written.

**Digest:**
- MD5 over the main image's row buffers exactly as written (little-endian 16-bit, after the
  §2.7 transforms), row by row, top to bottom.
- [I] This differs from the DNG specification's definition of NewRawImageDigest, so
  validators may flag it. The reference software has its own DNG checksum validator for files it reads
  (Q1).

**Reading:** only lossless Linear DNG is accepted. Mosaic (CFA) raw DNG and lossy DNG are
rejected with a message.

## 4. Metadata pass (Exiv2) [V]

After the TIFF is closed, the file is re-opened with Exiv2, its existing metadata is read,
and then:

1. the Exif data is replaced with the store's Exif list;
2. the IPTC data is replaced;
3. the XMP data is replaced;
4. the **ICC profile** is set if the store holds one: tag 34675 in IFD0. With DNG that is
   the thumbnail IFD [I];
5. the metadata is written back.

**XMP:**
- A separate background saver can write XMP for already-saved files (a queue of paths, one
  Exiv2 pass each).
- Use our own XMP namespace and URI. It may record:
  negative or positive, film type, gamma of the raw data, scan resolution, and frame
  geometry.

## 5. Recommendations for the Rust `io` crate [I]

- Write TIFF directly. A small IFD writer is simpler than binding libtiff, and the layout
  above is fixed: uncompressed, one row per strip, little-endian, with BigTIFF when needed.
  The `tiff` crate's encoder is an alternative, but check its SubIFD and BigTIFF support.
- Write ICC (34675) and an XMP packet (700) **directly into IFD0** at write time instead of
  a second Exiv2 pass. The result is equivalent and avoids rewriting large files.
- **Offer LZW/Deflate with predictor 2 as an option** (our extension). Keep uncompressed as
  the default.
- **RAW + IR equivalent:** keep the IR plane as an IFD with NewSubfileType 4. Other readers
  ignore it and our own reader can find it.
- **DNG:** follow §3. Prefer computing NewRawImageDigest as the DNG specification defines
  it.
- Do the atomic temp-file write and rename on all three operating systems. Use a rename
  that replaces the target, since `std::fs::rename` replaces on Unix but not always on
  older Windows.

## 5b. Implementation notes (Rust `fileout`)

- **TIFF:** little-endian, chunky, RowsPerStrip 1, resolution in inches, Orientation 1 and
  Software in the first directory. 16-bit or 8-bit (§1.1 truncation). Uncompressed like
  the original, or LZW / Deflate as our option.
- **ICC:** written into the main image's directory at save time, as tag 34675 with type
  BYTE. libtiff and common readers accept BYTE in place of UNDEFINED.
- **RAW + IR raw:** the infrared plane is a 16-bit grey directory with NewSubfileType 4 after
  the main image. The reader looks for that bit. Processing an RAW + IR file gave a
  bit-identical result to processing the same color and infrared data from separate
  files.
- **BigTIFF (our rule; Q2):** chosen automatically when the **uncompressed** pixel data
  would pass 0xF000_0000 bytes (3.75 GiB): color samples × bytes per sample (2 for 16-bit,
  1 for 8-bit), plus 2 bytes per infrared sample for RAW + IR. The margin below 4 GiB leaves
  room for the directories, tags, ICC profile and preview. The uncompressed size is used
  even when LZW or Deflate is on, so a compressed file may be BigTIFF without needing it.
  This is safe and decided before any data is written (`fileout::estimated_size`).
- **Linear DNG (§3):** written by a small TIFF writer of our own, because the DNG needs
  IFD0 = thumbnail with a SubIFD for the full image.
  - IFD0 is an 8-bit **sRGB-encoded** thumbnail [I: the spec does not say how it is
    encoded].
  - The SubIFD is LinearRaw 16-bit RGB, with ColorMatrix1, AsShotNeutral (DNG 1.4 allows
    only one of AsShotNeutral and AsShotWhiteXY), DNGVersion 1.4, DNGBackwardVersion 1.0,
    UniqueCameraModel and MakerNoteSafety 0. Its data is uncompressed or, by default,
    lossless JPEG (ITU-T T.81 SOF3, predictor 1) in 256 × 256 tiles; verified bit-exact
    with two independent decoders.
  - **NewRawImageDigest is omitted** [I]: it is optional, and the reference software's definition
    differs from the DNG specification's (Q1).
- **Metadata:** IPTC/XMP fields are embedded in TIFF (tag 700), PNG and JPEG.
- **8-bit output in every format** except JPEG uses the §1.1 truncation
  `trunc(v·255/65535)`; JPEG rounds, as §5a says [I]: `round(v·255/65535)`, computed as
  `(v·255 + 32767) div 65535` in integers (no exact ties, since 65535 is odd).
- **JPEG 2000 (§5a):** `fileout::jp2`, over the `openjp2` crate (a Rust port of OpenJPEG,
  BSD-2-Clause) through its safe API. Lossless = reversible 5/3; lossy = irreversible 9/7
  by ratio, by target size (ratio = raw bytes / target), or by quality q as a PSNR target of
  `20 + 0.3·q` dB [I: our mapping; the reference software's is not established]. RGB uses the codec's color
  transform; ICC profiles go in the JP2 color box; 1024 × 1024 tiles. Lossless output
  decodes bit-exact with the C OpenJPEG library at 8 and 16 bits.
  - **Empirical check (2026-11-28, 1024 × 1024 crop of processed 2400 ppi Kodachrome slide):**
    `20 + 0.3·q` dB tracks the target PSNR within ~0.3 dB at 16-bit (and ~0.5–2.5 dB at 8-bit)
    with strictly monotonic file sizes. At the default `q = 100` (50.0 dB target), 16-bit achieves
    50.27 dB at 12.0× compression (510 KB vs 3769 KB lossless) and 8-bit achieves 47.48 dB at
    9.4× (327 KB vs 1156 KB lossless); `q = 90` (47.0 dB) gives 21.1× (16-bit) / 15.3× (8-bit);
    `q = 75` (42.5 dB) gives 75.7× / 44.1×. On very dark linear-raw scans, 50 dB relative to
    65535 is coarser in the shadows, so archival linear RAW exports should use Lossless (the
    default).
- **PDF (§5a):** `fileout::pdf`, our own writer (PDF 1.5 for 16 bits per component): one
  page per image sized by its resolution, Flate-compressed samples, `/ICCBased` color
  space when a profile is given, multi-page capable. Checked with qpdf and rendered by
  poppler.
- **Not written:** the private tags 35243/35244 and the HiRePP preview.

## 5c. Second file format (our addition)

Each frame can be saved in a second file format as well (Scan Dimensions ▸ "Second File", where the checkbox reads "Also save as" and the second format's dropdown sits on that row, leaving the Name field its full width;
Batch Export ▸ "Second Format"). The scan and the processing run once; the same
processed image is written twice. Rules:
- the second format must differ from the first. With an HDR RAW depth, only TIFF and DNG
  are offered;
- both files use the frame's bit depth, except JPEG, which is always 8-bit (the usual
  16 → 8 reduction of the JPEG writer);
- file name: the same stem, with the second format's extension;
- folder: the output folder, or a subfolder of it when "Second Format Subfolder" is on
  (default on). The subfolder's name is the one set, or else the format's name (e.g.
  `JPEG`). This applies to Scan and Batch Scan alike;
- the Job Manager shows both formats, e.g. "(TIFF, JPEG, 48 Bit)".
## 5d. Color profile in RAW files (ours, 2026-11-22)

**Problem [HW, 2026-11-22].** The user scanned an E100 slide as 48 Bit RAW in both
programs (`E100_Test_1_RAW_SC.tif` / `_RAW_SF.tif`). The ScannerCraft file looked much
darker, but the pixel data matched the reference software's to within a few levels: channel medians
677 / 253 / 282 against 675 / 252 / 281. The difference was the embedded profile.
- The reference software embedded its scanner input profile (a large lookup-table profile describing
  the scanner as an input device). The description read "reflective", even though this
  was a film scan.
- ScannerCraft embedded none. Viewers then read the linear raw values as sRGB, so mid-tones
  show far too dark.

**Rule (ours).** With "Embed color profile" on, a color RAW file of a positive (slide,
reflective) embeds a linear-light RGB profile:
- sRGB primaries, D65 white, gamma 1.0 (built by LittleCMS);
- raw scanner RGB is linear (CMS spec §3.4), so viewers then show the true brightness;
- [I] the scanner's own primaries differ a little, so colors are approximate. An IT8
  profile of the scanner would be exact (CMS spec §3.4).

Other cases:
- A grey RAW file (16 Bit RAW) of a positive embeds a linear grey profile (D65 white,
  gamma 1.0).
- A color RAW file of a positive made from an opened file whose own embedded profile is in
  use (file input spec §5a) embeds that profile instead, since its data is unchanged.
- A RAW negative embeds nothing, as in the original (CMS spec §4.4 rule 3); it is not a
  viewable image.
- A RAW DNG embeds no profile; DNG describes its data with its own tags.
- The separate infrared file (`_ir.tif`) embeds nothing.

**Preview.** The preview was dark for the same reason. It showed a RAW frame's linear
values directly, as sRGB. It now shows a positive RAW frame as the saved file will look
in a viewer that reads the embedded profile: linear sRGB is converted to sRGB for the
screen. This is for display only; the saved data is unchanged. A RAW negative is still
shown as its raw values. On the E100 frame, the preview's median brightness rose from
level 2 to 14 (of 255), and shadow detail in the buildings shows.

**Compared with the reference software's profile [HW, 2026-11-22].** We read grey values through
the profile the reference software embedded and converted them to sRGB. Its profile shows the same
raw values darker than our linear profile does:

| Raw value (of 255) | 8 | 32 | 64 | 128 | 192 |
|---|---|---|---|---|---|
| The reference software's profile → sRGB | 21 | 47 | 89 | 152 | 205 |
| Linear sRGB → sRGB (ours) | 50 | 99 | 137 | 188 | 225 |

So a ScannerCraft RAW positive now looks brighter than the reference software's in a viewer that honours
profiles. Ours follows the data being linear (CMS spec §3.4). The reference software's profile treats
it as partly gamma-encoded, and it is a reflective-mode profile used for film. [I] Which
looks right is the user's call (open).

## 5e. Color profile in processed files (ours, 2026-11-28)

**Original [V].** A processed grey file embeds the output profile when an output
conversion runs, otherwise its internal (working) grey profile (CMS spec §4.4 rule 2). A
processed color file embeds the internal RGB profile in the common case (rule 4).

**Rule (ours).** With "Embed color profile" on, a processed (not RAW) file embeds:

| Output | No output profile chosen | Output profile chosen (CLI `--output-profile`) |
|---|---|---|
| Color (48 Bit, 48 → 24 Bit) | sRGB (IEC 61966-2-1, built by LittleCMS) | that profile |
| Grey (16 Bit, 16 → 8 Bit) | grey, D65 white, pure gamma 2.2 (built by LittleCMS) | that profile (must be grey) |

- The grey profile is our working grey space: the same one the CLI converts from when an
  output profile is chosen. [I] The original's default internal grey profile was not
  traced; gamma 2.2 matches how Picture Settings treats grey data (color adjust spec §3a).
- The desktop app and the CLI follow the same rule. The app has no output-profile choice,
  so it always uses the left column.
- RAW files follow §5d; DNG and the separate infrared file embed nothing.
- Before 2026-11-28 the app embedded nothing in processed grey files, and the CLI embedded
  sRGB (an RGB profile, invalid for one-channel data).

## 5a. Other output formats [V]

| Option (persisted key) | Range | Default | Notes |
|---|---|---|---|
| `JPEGFormat` | 0 Baseline (standard), 1 Baseline (optimised Huffman), 2 Progressive | 0 | out of range → 0 |
| `JPEGQuality` | 0–100 | 80 | out of range → 80; libjpeg 9 quality scale |
| `JPEG2000IsLossless` | bool | — | reversible 5/3 wavelet when true [I] |
| `JPEG2000LossyOption` | 0 by quality, 1 by compression ratio, 2 by target file size | 0 | |
| `JPEG2000LossyQuality` | 5–100 | 100 | |
| `JPEG2000LossyRatio` | 1–1000 (ratio 1:n) | 10 | |
| `JPEG2000LossySize` | 50–100000 [I: KB] | 3000 | |

- JPEG is 8-bit only; 16-bit data is reduced with rounding [I].
- **PDF:** each page holds one image at 8-bit (RGBA8 → RGB) or 16-bit [I]. A PDF maker
  assembles multi-page documents.
- **PSD:** used for the preview cache and as an export format. [I] It writes a flat image
  without layers.
- **Import:** camera raw files are opened through LibRaw (`open_file`, `unpack`,
  `dcraw_process`). "Raw DNG images and linear DNG images with lossy compression are not
  supported" for DNG import.
- **Rust:** `jpeg-encoder` (supports progressive), `openjpeg-sys` or `jpeg2k`, `printpdf` or
  `lopdf`, and a minimal PSD writer if needed.

## 6. Open questions

- **Q1.** The DNG digest: check against a real reference software DNG to see whether it matches the
  DNG specification's NewRawImageDigest. **Ours decided:** ScannerCraft writes no
  NewRawImageDigest. The tag is optional, and the reference software's MD5 follows its own definition,
  not the DNG specification's (`fileout::dng`). *The original's exact definition: open for
  full coverage.*
- **Q2.** When the original selects BigTIFF: user option, size threshold, or never.
  **Ours decided:** automatically above 0xF000_0000 uncompressed pixel bytes (§5b). The
  original's rule only matters for matching its file layout byte for byte.
- **Q3.** The layout of the private `RAW + IR` and `FILM` tag blobs. *Not needed by ScannerCraft
  (it writes neither and does not import the reference software's settings); open for full coverage.*
- **Q4.** The HiRePP downscale filter. **Ours decided:** ScannerCraft does not write the
  HiRePP preview directory (§2.5); current viewers open large TIFFs directly. If it is added,
  it uses our preview downscale kernel. *The original's filter: open for full coverage.*
- **Q5.** *Mostly resolved (§1, §1.1):* 8-bit RGB uses the 4-channel 8-bit type, converted by truncation. Still open: whether the writer stores 3 or 4 samples per pixel. The bit depth and channel handling for 8-bit RGB and RGBA-with-alpha: whether
  ExtraSamples is written. **Ours decided:** 8-bit RGB is written as 3 samples per pixel
  with no ExtraSamples tag, which every TIFF reader opens. *The original's sample count:
  open for full coverage.*
- **Q6.** The JPEG and JPEG 2000 writer settings: quality, ratio and size modes exist. PDF
  and PSD are out of scope. **Ours decided:** the ranges and defaults of the §5a settings
  table (JPEG quality 0–100, our default 95 where the reference software's is 80; JPEG 2000 lossless, or lossy by quality 5–100,
  ratio 1:1–1:1000 or target size 50–100 000 KB), encoded by `jpeg-encoder` and
  `fileout::jp2`. Byte-identical files are not a goal.
- **Q7.** The legacy "SF6" IR layout used by the loader. *Not needed by ScannerCraft (only for opening the reference software's older RAW + IR files); open for full coverage.*
- **Q8.** Whether the reference software's DNG writer also emits the IR plane. **Ours decided:** never.
  A DNG holds the color image only. With "48 Bit RAW + IR" and DNG chosen, the infrared
  is saved beside it as `<name>_ir.tif`, a 16-bit single-channel TIFF, as for TIFF output
  (test `raw_ir_writes_sibling_ir_and_dng_writes`). The same sibling is written for
  "48 Bit RAW" (or any RAW depth) when IR Dust is on: the scan then carries an infrared
  pass, the RAW file is unfiltered, and dropping the plane would lose the only record of
  the dust. Fixed 2026-11-28 after a batch scan saved no `_ir.tif` in that case.
  *Ours decided; not observed on the reference software.*
