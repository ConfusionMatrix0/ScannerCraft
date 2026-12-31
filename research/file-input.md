# File input: modular decoders and camera RAW support

Behavioral specification for ScannerCraft's modular image input layer (`crates/filein`) and its
companion camera RAW decoder (`crates/raw-decoder`).

Every statement is marked **[V]** (verified against real files or round-trip tests),
**[I]** (inferred / design choice), or **[HW]** (observed on scanner hardware).

## 1. Unified decoded image contract [I]

Every input decoder — built-in or external — produces a `LoadedImage`:

- **Pixel buffer (`Image16`)**: 16-bit unsigned linear samples (`0..=65535`), either 3-channel
  interleaved RGB or 1-channel greyscale.
  - 8-bit inputs (e.g. 8-bit TIFF) are widened by `v * 0x101` [V].
  - Camera RAW files are developed to **linear 16-bit sRGB** (gamma 1.0, no sRGB transfer curve)
    so ScannerCraft's negative inversion ($D = -\log_{10} T$), Slide Film dye LUTs, and tone/CMS
    stages operate identically on scanner raws and camera-digitized film [I].
- **Infrared plane (`Option<Image16>`)**: single-channel 16-bit plane if embedded in the file
  (e.g. RAW + IR TIFF directory with `NewSubfileType & 4 != 0`). Sibling `_ir.tif` / `-long.tif`
  files are still discovered and loaded in parallel by the caller (`gui::worker`, `app`) [V].
  - **Sibling infrared lookup (desktop app).** Names tried in order: `<stem>_ir.tif`,
    `<stem>_ir.tiff`, `<stem>_ir.dng`, `<stem>_ir.<ext>`, `<stem>-ir.<ext>`. A `.dng`
    candidate is read as a Linear DNG (its raw image, not the IFD0 thumbnail), any other
    as a TIFF. [V] Use a compatible embedded plane first. Otherwise select the first
    readable single-channel 16-bit image matching both main image dimensions.
    Continue past missing, unreadable, multi-channel or wrong-sized candidates. Reason [HW, 2026-11-28]: in `testdata/hw-2026-11-27/` the file
    `e100_frame4_2400_ir.tif` is an RGB output saved with IR cleaning, while the infrared
    plane is `e100_frame4_2400-ir.tif`. Taking the RGB file as infrared marked almost the
    whole frame as dust.
  - The CLI looks only for `<stem>-ir`, or takes `--ir`, and the dust stage rejects an
    infrared image that is not single-channel and the same size (`dust::Error::Shape`).
    The GPU preview skips IR Dust in that case instead of reading the data.
  - **Image ▸ Load Infrared Channel…** is an explicit choice: a 3-channel file there is averaged
    to one channel, `(R + G + B) / 3` with integer truncation.
- **Resolution (`Option<u32>`)**: horizontal DPI from TIFF `XResolution` / `ResolutionUnit`
  (cm converted via `× 2.54`), or `None` when not recorded [V].
- **Source metadata (`SourceInfo`)**: human-readable format name, decoder ID, and optional camera
  `Make` / `Model` strings.

## 2. Decoder module interface and registry [I]

All formats implement `InputDecoder`:

1. `id()` / `display_name()` / `category()` — identity and file-dialog grouping.
2. `extensions()` — lowercase extensions without leading dot, used to build OS file-dialog
   filters dynamically (zero GUI changes when new modules or plugins are added).
3. `probe(path, header)` — fast header inspection given the file path and up to the first
   4,096 bytes of the file. Returns `ProbeConfidence`:
   - `None (0)` — cannot decode.
   - `ExtensionOnly (10)` — extension matches, no header confirmation.
   - `MagicMatch (50)` — header magic bytes and/or extension match.
   - `ExactFormat (100)` — unambiguous format match (e.g., Linear DNG with `DNGVersion` and
     `PhotometricInterpretation = 34892`).
4. `decode(path, opts)` — decodes to `LoadedImage`.

`DecoderRegistry::load(path, opts)` reads the first 4,096 bytes once, probes every registered
decoder, and selects the decoder with the highest `(ProbeConfidence, priority)`.

### Disambiguation of TIFF-container formats [V]

Many camera RAW formats (`.dng`, `.nef`, `.cr2`, `.arw`, `.orf`, `.rw2`, `.pef`, `.erf`, `.dcr`,
`.kdc`, `.mef`, `.mos`, `.rwl`, `.srw`, `.3fr`, `.fff`, `.iiq`, `.srf`, `.sr2`) use a TIFF/IFD
header (`II*\0` or `MM\0*`).

- `TiffDecoder` returns `ProbeConfidence::None` for non-TIFF extensions so camera RAW files are
  never mis-decoded as their tiny embedded IFD0 thumbnail.
- `LinearDngDecoder` inspects IFD0 for `DNGVersion` (tag `50706`) and follows `SubIFDs` (tag
  `330`) to locate a `NewSubfileType = 0`, `PhotometricInterpretation = 34892` (`LinearRaw`)
  directory. If present, it returns `ProbeConfidence::ExactFormat` (priority 80). If the DNG is
  a CFA/Bayer camera DNG (`PhotometricInterpretation = 32803`), `LinearDngDecoder` returns
  `ProbeConfidence::None` so the camera RAW decoder handles demosaicing.

## 3. Built-in decoders

### 3.0 Damaged files [V]
A damaged or hostile file must give an error, never end the app. A size a file states is
checked before memory is asked for, because a Rust program ends when an ordinary allocation
fails and nothing can catch that:

| Data | Largest size accepted |
|---|---|
| Uncompressed TIFF image, Linear DNG image | the file's length |
| Compressed TIFF image | the memory that can be had now, tested with a trial allocation; an 8-bit image needs its own size plus the widened 16-bit copy |
| One TIFF strip or tile as stored | the file's length |
| All strips or tiles of a DNG together | the file's length |
| Lossless JPEG frame | one sample per bit of the stream, and 2^30 samples |
| Image made of Lossless JPEG segments | the samples actually decoded |
| TIFF tag values | the `tiff` crate's default (256 MiB) |

Found on 2026-12-29: four changed bytes in a 5 KB file asked for 137 GB and ended the
program. `filein/tests/corrupt_files.rs` damages valid files (TIFF uncompressed, LZW and
Deflate; DNG uncompressed and Lossless JPEG; 1 and 3 channels) from a fixed seed; 36,000
damaged files gave errors or images and no crash.

### 3.1 `TiffDecoder` (`builtin-tiff`) [V]
- Buffered reader (1 MiB `BufReader`). The image may be larger than the `tiff` crate's default
  limit of 256 MiB, within §3.0, so large 16-bit scans and BigTIFF files open.
- It is the only TIFF reader: the command line and `fileout`'s load functions use it too.
- Decodes 1-channel or 3-channel 16-bit/8-bit images, reads DPI (`XResolution` +
  `ResolutionUnit`), and scans subsequent IFDs for `NewSubfileType & 4 != 0` (1-channel 16-bit
  infrared plane).

### 3.2 `LinearDngDecoder` (`builtin-linear-dng`) [V]
- Parses classic TIFF little-endian and big-endian IFDs to locate `DNGVersion` (50706) and
  `SubIFDs` (330), selecting the full-resolution `LinearRaw` (`PhotometricInterpretation = 34892`,
  `NewSubfileType = 0`, `SamplesPerPixel` 1 or 3, `BitsPerSample = 16`) directory.
- Supports `Compression = 1` (Uncompressed, chunky 16-bit strips) and `Compression = 7`
  (Lossless JPEG, §3.2a) in pure Rust, in-process. Uncompressed data must be in strips;
  Lossless JPEG may be in strips or tiles.
- A DNG whose full-resolution image is not `LinearRaw` (a Bayer/CFA mosaic,
  `PhotometricInterpretation = 32803`) returns `ProbeConfidence::None`, so
  `scannercraft-raw-decoder` handles it. `LinearRaw` previews (`NewSubfileType ≠ 0`) are
  never taken for the image.
- Reads DPI (`XResolution`/`ResolutionUnit`) and camera `Make`/`Model` from IFD0.

### 3.2a Lossless JPEG in Linear DNG (`filein::ljpeg`) [V]

Added 2026-11-28 (user decision, Q1). Each strip or tile is one complete ITU-T T.81
lossless JPEG stream (process 14: `SOF3`, Huffman coding).

- **Segments.** Tiles use `TileWidth` × `TileLength` (322/323) with `TileOffsets` /
  `TileByteCounts` (324/325), in row-major tile order. Strips are the image width ×
  `RowsPerStrip` (278; default: the image height). A segment's decoded samples fill its
  region **row by row**, `SamplesPerPixel` samples per pixel, regardless of the JPEG frame's
  own width and component count. DNG writers often code a 256 × 256 tile of a 1-channel
  mosaic as a 128 × 256 frame with 2 components; the sample stream is the same. Parts of
  edge tiles beyond the image are discarded. The last strip may hold fewer rows.
- **Stream.** `SOI`, then any order of `DHT` (class 0, tables 0–3), `DRI`, `APPn` / `COM`
  (skipped) and one `SOF3`, then `SOS`. Other frame types (`SOF0`–`SOF2`, `SOF5`–`SOF15`
  except `DHT`/`DAC`) are rejected. Precision 2–16 bits; 1–4 components, each 1 × 1
  sampling, all interleaved in one scan; each component may use its own table.
- **Decoding (T.81 H.1.2).** Per sample: decode the category `SSSS` (0–16) with the
  component's table; read `SSSS` extra bits `v` (none for 0 and 16); the difference is
  `v` if `v ≥ 2^(SSSS−1)`, else `v − (2^SSSS − 1)`; category 16 is 32768.
  `Rx = (Px + diff) mod 2^16`. Output = `Rx << Pt` (point transform, `Al` of `SOS`).
- **Prediction.** The first pixel of the scan, and of each restart interval: `2^(P − Pt − 1)`.
  The rest of that first line: `Ra` (left). The first pixel of every later line: `Rb`
  (above). Elsewhere the `SOS` predictor: 1 `Ra`, 2 `Rb`, 3 `Rc`, 4 `Ra + Rb − Rc`,
  5 `Ra + ((Rb − Rc) >> 1)`, 6 `Rb + ((Ra − Rc) >> 1)`, 7 `(Ra + Rb) >> 1`, in signed
  32-bit integers (`>>` arithmetic), result taken mod 2^16.
- **Restart intervals.** With `DRI` = n > 0, after every n pixels the reader drops the
  remaining bits of the current byte and steps over the next `RSTm` marker; prediction
  restarts as above.
- **Errors, not guesses.** A missing table, a code no table contains, a stream that runs
  out (more than 16 zero bytes supplied past its end or a marker), or a segment with fewer
  samples than its region gives an error, and the file does not open.
- **Bit reader.** `FF 00` in the entropy-coded data is a data byte `FF`; any other `FF xx`
  is a marker, where reading stops.
- **Verified:**
  - Every predictor, 1 and 3 components, precision 12 and 16, and restart intervals of 1, 5,
    one line and two lines round-trip through a test encoder.
  - ScannerCraft's own Lossless JPEG DNGs (256 × 256 tiles, padded edges), RGB and grey,
    decode bit for bit.
  - The Lossless JPEG tiles of a third-party camera DNG (14-bit mosaic, 128 × 256 × 2 per
    256 × 256 tile) decode without error to plausible sensor values. No reference decode
    was compared.

## 4. Zero-rebuild extensibility [I]

Future camera models and new RAW formats can be added without rebuilding ScannerCraft through two
complementary mechanisms, requiring zero `unsafe` code:

### 4.1 Out-of-process decoder plugin manifests (`decoders/*.ron`)
ScannerCraft scans decoder directories in order (later entries with the same `id` override earlier
ones):
1. Linux system locations: `/app/share/scannercraft/decoders` (Flatpak) and
   `/usr/share/scannercraft/decoders`
2. Development builds only: `decoders/` in the workspace root, when the executable is in Cargo's
   `target/<profile>/`
3. Bundled app directory: `<exe_dir>/../Resources/decoders/` (macOS `.app`) and `<exe_dir>/decoders/`
4. User config directory:
   - Windows: `%APPDATA%\ScannerCraft\decoders\`
   - macOS: `~/Library/Application Support/ScannerCraft/decoders/`
   - Linux: `$XDG_CONFIG_HOME/scannercraft/decoders/` or `~/.config/scannercraft/decoders/`

A manifest names a program to run, so the working directory and folders above an installed copy
are never searched: another person's files could be there. [V]

Each `.ron` manifest defines:
```ron
(
    id: "rawler",
    name: "Camera RAW (rawler)",
    category: "Camera RAW",
    extensions: ["nef", "nrw", "cr3", "cr2", "crw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "dng", "3fr", "fff", "iiq", "mef", "mos", "mrw", "srw", "dcr", "kdc", "k25", "dcs", "erf", "x3f", "rwl", "ari", "bay", "raw"],
    magic: [
        (offset: 4, hex: "6674797063727820"), // ISO BMFF 'ftypcrx ' (Canon CR3)
    ],
    priority: 60,
    command: "scannercraft-raw-decoder",
    args: ["--input", "{input}", "--output", "{output}", "--wb", "{wb}"],
    output_format: Tiff16File,
    timeout_secs: 120,
)
```

- **Executable resolution**: relative to the manifest's directory → next to the `ScannerCraft`
  executable → system `PATH` (`.exe` appended automatically on Windows). If the executable is not
  found, the manifest is skipped with a debug log entry.
- **No shell invocation**: arguments are passed directly via `std::process::Command::args`,
  substituting `{input}`, `{output}`, `{wb}`, and `{cameras_dir}`.
- **Output formats**:
  - `Tiff16File`: external binary writes a 16-bit linear uncompressed RGB/Grey TIFF to `{output}`,
    which `filein` reads and removes.
  - `Ppm16Stdout`: external binary writes a 16-bit big-endian binary PPM (`P6`, `maxval = 65535`)
    directly to stdout (compatible with `dcraw_emu -4 -T` / `dcraw -4 -c`).

### 4.2 External camera profile overrides (`decoders/cameras/*.toml`)
New camera models that use an existing RAW container format can be added by dropping a camera
definition `.toml` file into `decoders/cameras/`, passed via `{cameras_dir}` to the companion
decoder.

## 5. Companion camera RAW decoder (`scannercraft-raw-decoder`) [I]

- Standalone binary crate (`crates/raw-decoder`) wrapping the pure-Rust `rawler` crate (LGPL-2.1).
- Kept as a separate executable so LGPL-2.1 is not statically linked into `ScannerCraft`, and
  upgrading `rawler` or adding cameras requires replacing only the companion binary.
- Development steps:
  1. Decode raw sensor data and metadata via `rawler::decode_file`.
  2. Rescale (black/white level normalization) → Demosaic → Active-area crop → Orientation.
  3. White balance: `as-shot` (default) or `unity` (unmodified sensor multipliers).
  4. Color calibration matrix (`Cam -> XYZ -> Linear sRGB`), **without** sRGB gamma encoding.
  5. Quantize linear `[0.0, 1.0]` floats to `u16` (`(v.clamp(0.0, 1.0) * 65535.0).round() as u16`)
     and write a 16-bit uncompressed RGB TIFF (preserving `Make` and `Model` tags).
- **White balance choice (desktop app, 2026-11-28, Q2).** Preferences ▸ File Input ▸ **Camera RAW
  white balance**: *As Shot* (default) or *None (Unity)*. Stored in `prefs.ron` as
  `raw_white_balance` (missing key: As Shot). The value goes with each open request to the
  decoder registry and reaches a plugin manifest's `{wb}` argument as `as-shot` / `unity`.
  It applies to files opened after it is changed; an open image is not re-developed. Built-in
  TIFF and Linear DNG decoding ignore it. The CLI passes As Shot.

## 5a. Embedded input profile (ours, 2026-11-28, Q3)

User decisions: the embedded profile replaces the positive gamma's role, and it is used by
default.

- **Reading.** The TIFF decoder reads tag 34675 (`IccProfile`) of the main image. The
  Linear DNG decoder reads tag 34675 from IFD0. Camera RAW files developed by the
  companion decoder carry none. `LoadedImage.icc` holds the bytes.
- **Accepted** only for a 3-channel image, and only if LittleCMS opens it as an RGB profile
  and can build a transform from it to linear sRGB. Grey, CMYK and damaged profiles are
  ignored, as is any profile on a 1-channel file (grey files are expanded to RGB on
  opening).
- **ScannerCraft's own linear sRGB profile** (what our RAW positives embed, file output
  spec §5d) is recognised byte for byte and treated as "nothing to convert". The file is
  then processed exactly as before.
- **Where it acts.** It takes the film color stage's place (order: after multi-exposure
  merge, before tone input). The file's RGB, as 16-bit values, is converted to **linear
  sRGB** (D65, gamma 1.0), relative colorimetric, by LittleCMS without its 16-bit
  optimisation (`NO_OPTIMIZE`), so the result is the profile's own pipeline rounded to
  16 bits. The positive's usual gamma tone input (1.0 → 2.2) then encodes it, as it does
  for linear scanner data.
  - The profile thus does the work the gamma alone did before: a linear RAW file and a
    gamma-encoded file both come out right. An sRGB file at mid-grey (0.5) stays at
    0.4964 instead of being lifted to 0.73.
- **Scanner-class profiles (ICC device class `scnr`, user decision 2026-11-28)** go *after*
  the positive gamma instead, because that is where the reference software applies its scanner input
  profile (CMS spec §4.1). The film color stage first applies the same gamma table
  (1.0 → 2.2, tone spec §1.2), then converts through the profile to linear sRGB; the tone
  input gamma then encodes as usual. The result equals gamma → profile → working space.
  - Display (`mntr`) and color-space (`spac`) profiles, such as sRGB, Adobe RGB and ours,
    keep the rule above: they describe the file's own encoding.
  - Why [HW, 2026-11-28]: the reference software's RAW files carry its scanner profile ("EPSON
    GT-X980 - reflective", class `scnr`, even on film scans). Applied to the linear data,
    it turned the E100 test frame's red façade orange-brown, cream yellow and the sky cyan.
    After the gamma, the colors match the reference software's own output, apart from our deeper
    blacks (tone spec Q8). The deep shadows lean slightly blue with that profile.
- **When it is used:**
  - only for **Positive** frames;
  - not when a **Slide Film** profile is chosen, because the dye model converts scanner
    RGB itself and needs the unconverted data;
  - only while the preference is on.
- **Status bar ▸ Input Profile.** With a usable profile, the box becomes a menu:
  "Embedded: ⟨description⟩" or "Scanner RGB (ignore embedded)". The choice is stored as
  `use_embedded_profile` in `prefs.ron` (default on) and applies to every file. Otherwise
  the box shows the read-only text as before.
- **Everything before gradation sees the same data:** the preview, auto levels, the
  pipettes and the Input Histogram all include the conversion. The Loupe's "before"
  reading (ui spec §4.2b) does not; it leaves out the film color stage, as it does for
  Slide Film.
- **GPU preview.** The conversion runs on the CPU once per image and is cached with the
  dust-cleaned intermediate image; the GPU continues from it in real time. Several frames
  at once use the CPU preview. 27.1 MP converts in about 0.25 s (release build).
- **RAW output** of such a file embeds the file's own profile, because the data is
  unchanged. The RAW preview converts through it to sRGB for display.
- **Info** lists the profile with "used", "not used" or "linear sRGB, nothing to convert".
- [I] Gamma 2.2 rather than the sRGB curve after the conversion is ScannerCraft's
  positive working encoding, unchanged by this feature.

## Open questions

Decided by the user on 2026-11-28; each is to be implemented, then moved into the sections
above.

- **Q1 → decided: yes.** Linear DNG `Compression = 7` (Lossless JPEG) gets a pure-Rust decoder
  in `crates/filein/src/dng.rs`, so compressed Linear DNGs (including the ones `fileout`
  writes) open in-process without `scannercraft-raw-decoder`. **Implemented 2026-11-28**
  (§3.2a).
- **Q2 → decided: yes.** The camera RAW white-balance mode (`as-shot` or `unity`) is a setting
  in the GUI's Preferences window, passed to the companion decoder. **Implemented 2026-11-28**
  (§5 "White balance choice").
- **Q3 → decided: yes.** An ICC profile embedded in an opened file is kept with the loaded
  image and offered as the input profile for color management, like the reference software's "use
  embedded profile" (CMS spec §4.1 step 1). Camera RAW color matrices are covered only if
  the companion decoder emits a profile. **Implemented 2026-11-28** (§5a).
