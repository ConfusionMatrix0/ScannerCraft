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
    `<stem>_ir.tiff`, `<stem>_ir.<ext>`, `<stem>-ir.<ext>`. The first that loads as a
    **single-channel** 16-bit image is used; a missing, unreadable or multi-channel
    candidate is skipped. It must also match the image's width and height, or no infrared
    is attached. Reason [HW, 2026-11-28]: in `testdata/hw-2026-11-27/` the file
    `e100_frame4_2400_ir.tif` is an RGB output saved with IR cleaning, while the infrared
    plane is `e100_frame4_2400-ir.tif`. Taking the RGB file as infrared marked almost the
    whole frame as dust.
  - The CLI looks only for `<stem>-ir`, or takes `--ir`, and the dust stage rejects an
    infrared image that is not single-channel and the same size (`dust::Error::Shape`).
    The GPU preview skips IR Dust in that case instead of reading the data.
  - **Image ▸ Load IR Channel…** is an explicit choice: a 3-channel file there is averaged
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

### 3.1 `TiffDecoder` (`builtin-tiff`) [V]
- Buffered reader (1 MiB `BufReader`) with `tiff::decoder::Limits::unlimited()` so large 16-bit
  scans (>256 MiB) and BigTIFF files open cleanly.
- Decodes 1-channel or 3-channel 16-bit/8-bit images, reads DPI (`XResolution` +
  `ResolutionUnit`), and scans subsequent IFDs for `NewSubfileType & 4 != 0` (1-channel 16-bit
  infrared plane).

### 3.2 `LinearDngDecoder` (`builtin-linear-dng`) [V]
- Parses classic TIFF little-endian and big-endian IFDs to locate `DNGVersion` (50706) and
  `SubIFDs` (330), selecting the full-resolution `LinearRaw` (`PhotometricInterpretation = 34892`,
  `NewSubfileType = 0`, `SamplesPerPixel` 1 or 3, `BitsPerSample = 16`) directory.
- Supports `Compression = 1` (Uncompressed, chunky 16-bit strips) directly in pure Rust.
- For `Compression = 7` (Lossless JPEG Linear DNG, as written by `fileout::dng::DngCompression::LosslessJpeg`),
  returns `ProbeConfidence::None` when not handled internally so `scannercraft-raw-decoder`
  (which includes a full lossless JPEG decoder) decodes it seamlessly, OR decodes uncompressed
  Linear DNGs directly with zero external process overhead.
- Reads DPI (`XResolution`/`ResolutionUnit`) and camera `Make`/`Model` from IFD0.

## 4. Zero-rebuild extensibility [I]

Future camera models and new RAW formats can be added without rebuilding ScannerCraft through two
complementary mechanisms, requiring zero `unsafe` code:

### 4.1 Out-of-process decoder plugin manifests (`decoders/*.ron`)
ScannerCraft scans decoder directories in order (later entries with the same `id` override earlier
ones):
1. Bundled app directory: `<exe_dir>/decoders/` and `<exe_dir>/../Resources/decoders/` (macOS `.app`)
2. Development workspace fallback: `./decoders/`
3. User config directory:
   - Windows: `%APPDATA%\ScannerCraft\decoders\`
   - macOS: `~/Library/Application Support/ScannerCraft/decoders/`
   - Linux: `$XDG_CONFIG_HOME/scannercraft/decoders/` or `~/.config/scannercraft/decoders/`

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

## Open questions

Decided by the user on 2026-11-28; each is to be implemented, then moved into the sections
above.

- **Q1 → decided: yes.** Linear DNG `Compression = 7` (Lossless JPEG) gets a pure-Rust decoder
  in `crates/filein/src/dng.rs`, so compressed Linear DNGs (including the ones `fileout`
  writes) open in-process without `scannercraft-raw-decoder`. Uncompressed Linear DNG
  already decodes in-process. *Not implemented yet.*
- **Q2 → decided: yes.** The camera RAW white-balance mode (`as-shot` or `unity`) becomes a
  setting in the GUI's Options dialog, passed to the companion decoder; the manifest value
  is the default. *Not implemented yet.*
- **Q3 → decided: yes.** An ICC profile embedded in an opened file is kept with the loaded
  image and offered as the input profile for color management, like the reference software's "use
  embedded profile" (CMS spec §4.1 step 1). Camera RAW color matrices are covered only if
  the companion decoder emits a profile. *Not implemented yet.*
