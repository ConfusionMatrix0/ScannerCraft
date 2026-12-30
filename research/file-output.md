# Spec: file output (TIFF, RAW + IR TIFF, Linear DNG)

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
  it is 0 (unset), the writer sets it to 1 (classic). When the reference software picks BigTIFF is not established (Q2). Recommended: use BigTIFF automatically whenever the file could exceed 4 GiB.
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

### 2.6 RAW + IR: the infrared plane [V]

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
  the reference software, or LZW / Deflate as our option.
- **ICC:** written into the main image's directory at save time, as tag 34675 with type
  BYTE. libtiff and common readers accept BYTE in place of UNDEFINED.
- **RAW + IR:** the infrared plane is a 16-bit grey directory with NewSubfileType 4 after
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
- **Make and Model** (271/272 and `tiff:Make`/`tiff:Model`) name what made the picture [our
  design]:
  - a scan names the scanner used, e.g. Make "Epson", Model "GT-X980 / Perfection V800 /
    Perfection V850";
  - an opened file keeps the Make and Model it came with, or gets neither tag;
  - a model typed in the Metadata window replaces the name. For an opened file it also drops
    the maker, which may not belong to it.
  - A DNG needs a model name (UniqueCameraModel): the scanner's, else the opened file's, else
    "ScannerCraft file import".
- **Film** (`photoshop:Source`): the text typed in the Metadata window, else the film chosen for a
  negative ("Kodak Portra 400"). The generic films name none.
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
- A RAW negative embeds nothing, as in the reference software (CMS spec §4.4 rule 3); it is not a
  viewable image.
- A RAW DNG embeds no profile; DNG describes its data with its own tags.
- The separate infrared file (`_ir.tif` or `_ir.dng`) embeds nothing.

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
  output profile is chosen. [I] the reference software's default internal grey profile was not
  traced; gamma 2.2 matches how Picture Settings treats grey data (color adjust spec §3a).
- The desktop app and the CLI follow the same rule. The app has no output-profile choice,
  so it always uses the left column.
- RAW files follow §5d; DNG and the separate infrared file embed nothing.
- Before 2026-11-28 the app embedded nothing in processed grey files, and the CLI embedded
  sRGB (an RGB profile, invalid for one-channel data).

## 5f. Film base in RAW negative files (ours, 2026-11-29) [I]

**Problem.** A RAW negative is saved uninverted, for inversion later in ScannerCraft or
another program. The inversion needs the film base (the clear end, negative spec §5.4b).
When the frame is cropped inside the picture, the saved file holds no bare film, so the
base cannot be measured from the file again. ScannerCraft measures it from the overview
prescan, around the frame, at scan time. That reading must travel with the file.

**Is there a standard? No** (survey, 2026-11-29; sources below).
- **TIFF 6.0, Exif, IPTC:** no field for a film base, a mask color or a negative flag.
- **DNG (to 1.7):** no film-base or negative tag. DNG describes camera raw data. A negative
  in a Linear DNG is just LinearRaw data that happens to be inverted.
- **Other programs keep it in their own private settings, not in the image:**
  - RawTherapee's Film Negative tool keeps its reference values in its `.pp3` sidecar
    profile, so one profile can be pasted across a roll;
  - darktable keeps its negative module's settings (film base color among them) in its
    per-image `.xmp` sidecar, as an encoded parameter blob in its own namespace;
  - Negative Lab Pro keeps its conversion settings in the Lightroom catalog (third-party
    tools exist only to copy them to sidecars);
  - The reference software writes an XMP namespace of its own (§4) with a negative flag,
    film type and raw gamma. We have not seen a film base value in it.
- So every program uses **its own namespace or file**, and none reads another's. The
  common mechanism is XMP, which every TIFF and DNG tool carries through.

**Rule (ours).** When a **negative** frame is saved at a **RAW** depth (TIFF or DNG), the
writer puts a ScannerCraft XMP block with the frame's film base into the XMP packet (tag
700) of the file. In a DNG it goes in IFD0's packet, as DNG requires for XMP.
- It is written whether or not the user filled any metadata fields. It is processing data,
  not user metadata, and is not controlled by the metadata options.
- It is written for every film base state, including Not found, so a reader knows the
  search ran and failed.
- No film base block is written for a positive, a slide, a processed (non-RAW) file or the
  `_ir.tif` / `_ir.dng` sibling.
- **No sidecar file is written.** TIFF and DNG carry XMP inside the file, and photo
  managers (Lightroom, Capture One, darktable, digiKam) keep unknown XMP namespaces when
  they write their own metadata back. [I: to check that Lightroom keeps it when it writes
  metadata into a TIFF or DNG.]

**Namespace.**

| Item | Value |
|---|---|
| Namespace URI | `http://confusionmatrix0.github.io/scannercraft/ns/film/1.0/` |
| Preferred prefix | `scfilm` |

The URI follows the app's ID (`io.github.confusionmatrix0.ScannerCraft`). It need not resolve;
it only has to be unique. A new incompatible layout gets a new URI (`.../2.0/`). Readers match
on the part from `.github.io/scannercraft/` on, never on the prefix: the account name in front
of it changed before the first release, and files saved earlier carry another one.

**Properties** (all simple properties of the top-level `rdf:Description`):

| Property | XMP type | Meaning |
|---|---|---|
| `scfilm:Version` | Integer | layout version, `1` |
| `scfilm:Negative` | Boolean | `True` (the data is an uninverted negative) |
| `scfilm:FilmType` | Text | `Color` or `Grey` (B&W) |
| `scfilm:Channels` | Integer | `3` for RGB data, `1` for grey |
| `scfilm:Encoding` | Text | `Linear` (RAW data is linear scanner values, §5d) |
| `scfilm:FilmBase` | Seq of Real | the base, one item per channel in file order (R, G, B, or one grey) |
| `scfilm:FilmBaseState` | Text | `Auto`, `Picked`, `PickedSquare` or `NotFound` |
| `scfilm:FilmBaseReadings` | Integer | number of strips the median came from (0 for a 1 mm square or NotFound) |
| `scfilm:FilmBaseSides` | Integer | frame sides that contributed (0–4; 0 when picked or NotFound) |
| `scfilm:FilmBaseScale` | Real | exposure ratio applied from prescan to final scan (`1.0` when the same) |
| `scfilm:FilmBaseClearEnd` | Seq of Real | the in-frame clear end (§5.4 Auto), same units, as a fallback |
| `scfilm:FilmBaseDenseEnd` | Seq of Real | the in-frame dense end `OrangeMaskBlack`, same units |

- `FilmBase` is absent when the state is `NotFound`; `FilmBaseClearEnd` and
  `FilmBaseDenseEnd` are always present.
- **Units.** Each value is the channel's level divided by the file's full scale (65535 for
  16-bit data), the units of `OrangeMaskWhite` (negative spec §5.4b). It refers to the
  **stored sample values of this file**, after the exposure scale. A reader multiplies by
  its own full scale to compare with pixel values.
- **Number format.** Each Real is written with a `.` decimal point, no exponent, no
  grouping, and exactly 6 decimals (`0.306012`), whatever the system locale. 6 decimals is
  1/15 of one 16-bit step, so a round trip through the file does not change the 16-bit
  level. The writer rounds the exact binary value to the nearest 6-decimal number; the
  reader parses to `f64`.
- **Grey output.** A grey RAW file (16 Bit RAW) gets one level per item, made from the RGB
  base with the same Rec. 709 weights as the grey conversion of the pixels
  (0.2126 R + 0.7152 G + 0.0722 B).
- Booleans are `True` / `False` as XMP requires.

Example (RGB, Auto):

```xml
<rdf:Description rdf:about=""
    xmlns:scfilm="http://confusionmatrix0.github.io/scannercraft/ns/film/1.0/">
  <scfilm:Version>1</scfilm:Version>
  <scfilm:Negative>True</scfilm:Negative>
  <scfilm:FilmType>Color</scfilm:FilmType>
  <scfilm:Channels>3</scfilm:Channels>
  <scfilm:Encoding>Linear</scfilm:Encoding>
  <scfilm:FilmBase><rdf:Seq>
    <rdf:li>0.306012</rdf:li><rdf:li>0.114003</rdf:li><rdf:li>0.074001</rdf:li>
  </rdf:Seq></scfilm:FilmBase>
  <scfilm:FilmBaseState>Auto</scfilm:FilmBaseState>
  <scfilm:FilmBaseReadings>58</scfilm:FilmBaseReadings>
  <scfilm:FilmBaseSides>2</scfilm:FilmBaseSides>
  <scfilm:FilmBaseScale>1.000000</scfilm:FilmBaseScale>
  ...
</rdf:Description>
```

**Reading on load.** When ScannerCraft opens a TIFF or DNG, it looks for the namespace URI
in the XMP packet (tag 700 of IFD0). If it is not there, it looks for a sidecar written by
another tool: `<name>.xmp`, then `<name>.<ext>.xmp`.
- A valid block (`Version` ≥ 1, `Negative` = `True`, `Channels` equal to the file's channel
  count, every level finite and in `(0, 1]`, `FilmBase` present unless the state is
  `NotFound`) sets the frame to Negative. `FilmType` is recorded but does not change the
  film profile: the user chooses it, as for any opened file.
- A grey file's single level is used for all three channels, as the grey pixels are
  shown as RGB.
- The film base then comes from, in order:
  1. a base the user picks on the opened file (it overrides everything, as on a scan);
  2. `FilmBase` from the block, shown as "From file (Auto, N readings)" or
     "From file (Picked)";
  3. the bare-film search on the file itself (negative spec §5.4b, Fallbacks);
  4. the in-frame clear end.
- Film base Auto on an opened file runs the search on the file. If the search finds
  nothing, it goes back to the value from the file instead of the in-frame clear end.
- A block that fails validation is ignored as a whole, with a note in the log. An unknown
  `Version` with the same URI is read only for the properties listed here.
- **Re-saving.** An ordinary opened file cannot be saved at a RAW depth (the RAW depths
  are for scans only), and a processed file gets no block, so the block is not written
  again. A **full-bed file** (§5g) can: each negative frame cut from it at a RAW depth
  gets its own block, built from the frame's film base as on a scan.
- **Implementation:** `fileout::film_base` (writer, reader, sidecar lookup); TIFF and DNG
  writers take it in their options; `filein` returns the IFD0 XMP packet as
  `LoadedImage::xmp`; the GUI builds the block in `build::film_base_xmp` and applies a read
  one as the frame's base ("From file").

**Not used: other places a base could go.**
- **DNG AsShotNeutral** set to the base would make other raw converters white-balance the
  mask out on open. It is not done: it changes the meaning of a standard tag and of the
  DNG's existing color rendering, and it holds only the base's ratios, not its level. It
  stays an option (Q9).
- **A private TIFF tag** would need a registered tag number, is dropped by most editors
  when they rewrite the file, and cannot be read by general tools.
- **ImageDescription or a text comment** is shown to users and overwritten by editors.
- **Keeping a strip of bare film in the file** (saving a margin outside the crop) works for
  any converter, but changes the image the user framed. It remains the user's choice of
  crop.

Sources: RawTherapee's Film Negative documentation and its forum thread on reference values
in `.pp3` profiles; the Negative Lab Pro catalog-sync tool `nlpx`; ExifTool's DNG tag
tables; the DNG 1.7 specification (no film-base tag).

## 5g. Full-bed marker (ours, 2026-11-29) [I]

**Problem.** A user may scan the whole scan area once (one frame covering all of it),
save it, usually at 48 Bit RAW or 48 Bit RAW + IR, and cut and invert the frames later.
When ScannerCraft opens such a file it should treat it as a prescan of that holder (ui
spec §5g). The file must say so; its pixel size alone is only a guess, and it does not
say which way the image was turned when saved.

**Rule (ours).** When a frame is scanned (not saved from an opened file) and covers the
holder's whole scan area, the TIFF or DNG file gets a ScannerCraft XMP block that marks it
as a full-bed scan. "Whole area": the scanned rectangle starts within 2 pixels of the
area's top-left corner and is within 4 pixels of its full width and height, and the frame
is not turned (angle 0).
- Written at **every depth** (not only RAW), in the main file and in a second file of
  TIFF or DNG format. Not written in JPEG, PNG, PSD, JPEG 2000 or PDF (they are found by
  size), nor in the `_ir.tif` / `_ir.dng` sibling.
- In the same XMP packet (tag 700; IFD0 of a DNG) as the user's metadata and the film base
  block (§5f), each in its own `rdf:Description`. Not controlled by the metadata options.
- No sidecar is written. A sidecar written by another tool is read (below).

**Namespace.**

| Item | Value |
|---|---|
| Namespace URI | `http://confusionmatrix0.github.io/scannercraft/ns/scan/1.0/` |
| Preferred prefix | `scscan` |

Same rules as §5f: readers match on the end of the URI, never on the prefix; a new
incompatible layout gets a new URI.

**Properties** (simple properties of the top-level `rdf:Description`):

| Property | XMP type | Meaning |
|---|---|---|
| `scscan:Version` | Integer | layout version, `1` |
| `scscan:FullBed` | Boolean | `True` |
| `scscan:Area` | Text | `FilmHolder` (film area, TPU), `FilmGlass` (film area for film on the glass, TPU2) or `Reflective` (flatbed) |
| `scscan:Resolution` | Integer | scan resolution in ppi (the file's own resolution) |
| `scscan:AreaWidth` | Integer | the scanned width in pixels, in the scanner's orientation |
| `scscan:AreaHeight` | Integer | the scanned height in pixels, in the scanner's orientation |
| `scscan:Turns` | Integer | Rot/Flip at save time: quarter turns clockwise, `0`–`3` |
| `scscan:FlipH` | Boolean | then mirrored left-right |
| `scscan:FlipV` | Boolean | then mirrored top-bottom |

- **Orientation.** The stored image is the scanner-orientation image turned `Turns`
  quarter turns clockwise, then mirrored left-right if `FlipH`, then top-bottom if
  `FlipV` (the order of Rot/Flip, ui-layout spec). A quarter turn clockwise maps the
  scanner image's top-left corner to the stored image's top-right corner. With an odd
  `Turns` the stored width is `AreaHeight` and the stored height `AreaWidth`.

Example (35 mm holder at 2400 ppi, turned once counterclockwise):

```xml
<rdf:Description rdf:about=""
    xmlns:scscan="http://confusionmatrix0.github.io/scannercraft/ns/scan/1.0/">
  <scscan:Version>1</scscan:Version>
  <scscan:FullBed>True</scscan:FullBed>
  <scscan:Area>FilmHolder</scscan:Area>
  <scscan:Resolution>2400</scscan:Resolution>
  <scscan:AreaWidth>14160</scscan:AreaWidth>
  <scscan:AreaHeight>23280</scscan:AreaHeight>
  <scscan:Turns>3</scscan:Turns>
  <scscan:FlipH>False</scscan:FlipH>
  <scscan:FlipV>False</scscan:FlipV>
</rdf:Description>
```

**Scan areas** (GT-X980, protocol spec §6.1, verified on hardware), in pixels at the
base resolution 4800 ppi, scanner orientation:

| Area | Width × height (base pixels) | At `dpi` |
|---|---|---|
| Reflective (flatbed) | 40 800 × 56 160 | `⌊40 800 × dpi / 4800⌋ × ⌊56 160 × dpi / 4800⌋` |
| FilmHolder (TPU) | 28 320 × 46 560 | likewise (2400 ppi: 14 160 × 23 280) |
| FilmGlass (TPU2) | 38 400 × 48 000 | likewise |

All integer arithmetic, rounded down, as the scanner reports its area (protocol spec §1).

**Reading on load.** When ScannerCraft opens any file, it decides whether it is a
full-bed scan, in this order:
1. **The block** in the file's embedded XMP packet (TIFF tag 700, DNG IFD0), else in a
   sidecar (`<name>.xmp`, then `<name>.<ext>.xmp`, as §5f). It is valid when `Version` ≥ 1,
   `FullBed` = `True`, `Area` is one of the three values, `Resolution`, `AreaWidth` and
   `AreaHeight` are positive integers, `Turns` is `0`–`3` (absent = 0; absent flips =
   `False`), and the stored pixel size equals `AreaWidth × AreaHeight` (swapped for an odd
   `Turns`). A block that fails any check is ignored with a note in the log, and the file
   opens as an ordinary image: the size fallback is **not** tried, because the file was
   evidently cropped or resized after saving.
2. **Its size**, when there is no block and the file states a resolution: the file is a
   full-bed scan when its width and height are each within 1 % (at least 2 pixels) of a
   scan area's at that resolution, either way round. The film areas are tried first
   (FilmHolder, then FilmGlass), then Reflective. A file without a resolution is never
   taken by size.

A marked file is turned back into the scanner's orientation (the inverse of the recorded
turn, exact pixel moves, no resampling), and its sibling infrared and long-exposure
planes with it; the app then shows it with the recorded Rot/Flip (ui spec §5g). A file
found by size is used as stored.

**Implementation:** `fileout::scan_area` (block writer and reader, area table, size
match, `recognise`); TIFF and DNG writers take it in their options (`scan_area`); the GUI
writes it from `worker::export` when the scanned rectangle covers the area, and reads it
in `worker::load`.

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

## 5h. Desktop export and save failures

- [V] Before scanning, reserve the primary, optional second format and any RAW infrared
  sibling together. If a path exists or matches an earlier reservation ignoring case,
  retry the whole frame with a common suffix starting at `_02`, then `_03` and so on.
  Put the suffix before `_ir`. Check second formats in their actual output folder.
- [V] Encode each file in its destination directory under a temporary name. A completed
  file may take its final name only if that name is still free. Report a conflict or
  encoding error and leave previously completed files in place. JPEG completion includes
  flushing the buffered writer and reporting any flush error.
- [V] On Linux and macOS a saved file gets the permissions the user's umask gives any new
  file (0666 less the umask), not the private 0600 of a temporary file.
- [I] Some file systems (exFAT, some network shares) have no rename that refuses to replace.
  When that rename fails for another reason than an existing file, check that the name is
  free and rename normally. Taken from the library's source; not yet tried on such a disk.
- [V] When a frame of a batch fails, the error says how many files were saved before it.
- [V] RAW TIFF and DNG exports skip the long exposure even with Exposure Merge enabled.
  These outputs retain the normal exposure. Infrared acquisition is independent.
- [V] Saved settings use a separate temporary file for each write. Sync the contents
  before replacing the previous settings. A failed replacement must preserve the old file.

## 6. Open questions

- **Q1.** The DNG digest: check against a real reference software DNG to see whether it matches the
  DNG specification's NewRawImageDigest. **Ours decided:** ScannerCraft writes no
  NewRawImageDigest. The tag is optional, and the reference software's MD5 follows its own definition,
  not the DNG specification's (`fileout::dng`). *The reference software's exact definition: open for
  full coverage.*
- **Q2.** When the reference software selects BigTIFF: user option, size threshold, or never.
  **Ours decided:** automatically above 0xF000_0000 uncompressed pixel bytes (§5b). The
  original's rule only matters for matching its file layout byte for byte.
- **Q3.** The layout of the private `RAW + IR` and `FILM` tag blobs. *Not needed by ScannerCraft
  (it writes neither and does not import the reference software's settings); open for full coverage.*
- **Q4.** The HiRePP downscale filter. **Ours decided:** ScannerCraft does not write the
  HiRePP preview directory (§2.5); current viewers open large TIFFs directly. If it is added,
  it uses our preview downscale kernel. *The reference software's filter: open for full coverage.*
- **Q5.** *Mostly resolved (§1, §1.1):* 8-bit RGB uses the 4-channel 8-bit type, converted by truncation. Still open: whether the writer stores 3 or 4 samples per pixel. The bit depth and channel handling for 8-bit RGB and RGBA-with-alpha: whether
  ExtraSamples is written. **Ours decided:** 8-bit RGB is written as 3 samples per pixel
  with no ExtraSamples tag, which every TIFF reader opens. *The reference software's sample count:
  open for full coverage.*
- **Q6.** The JPEG and JPEG 2000 writer settings: quality, ratio and size modes exist. PDF
  and PSD are out of scope. **Ours decided:** the ranges and defaults of the §5a settings
  table (JPEG quality 0–100, our default 95 where the reference software's is 80; JPEG 2000 lossless, or lossy by quality 5–100,
  ratio 1:1–1:1000 or target size 50–100 000 KB), encoded by `jpeg-encoder` and
  `fileout::jp2`. Byte-identical files are not a goal.

- **Q8.** Whether the reference software's DNG writer also emits the IR plane. **Ours decided:** never
  inside the DNG; a DNG holds the color image only. The infrared is saved beside the main
  file as a 16-bit single-channel file **in the main file's RAW format**: `<name>_ir.dng`
  (a one-channel Linear DNG, `Photometric = 34892`, `SamplesPerPixel = 1`, the main file's
  DNG compression, no ICC profile, no XMP blocks) beside a DNG, and `<name>_ir.tif` beside
  a TIFF (test `raw_ir_writes_sibling_ir_and_dng_writes`, which also opens the DNG and
  checks that its `_ir.dng` is found as the infrared plane). Until 2026-11-29 a DNG got an
  `_ir.tif`; changed at the user's request. The same sibling is written for
  "48 Bit RAW" (or any RAW depth) when IR Dust is on: the scan then carries an infrared
  pass, the RAW file is unfiltered, and dropping the plane would lose the only record of
  the dust. Fixed 2026-11-28 after a batch scan saved no `_ir.tif` in that case.
  *Ours decided; not observed on the reference software.*
- **Q9.** Whether a RAW negative DNG should also set AsShotNeutral to the film base's
  ratios, so other converters neutralise the mask on open (§5f). *Open; ours does not.*
- **Q10.** Whether Lightroom, Capture One and darktable keep the `scfilm` XMP block when they
  write metadata back into a TIFF or DNG (§5f). *Open; to test on each.*
- **Q11.** A RAW file edited in another program (levels changed, resampled to 8-bit) keeps
  a block whose values no longer match its pixels. The block holds no check for that.
  *Open; ours trusts the block and lets the user pick or run Auto.*
- **Q12.** Full-bed marker (§5g): a frame drawn by hand to cover the whole area may miss
  the 2- and 4-pixel tolerances; whether to widen them, or to mark any frame whose
  rectangle is the area's (`[0, 0, 1, 1]`) regardless of pixel rounding. *Ours, open.*
