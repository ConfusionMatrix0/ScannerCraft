# ScannerCraft External Decoder Plugins

Drop `.ron` manifest files into this directory (or into your user config directory:
- Windows: `%APPDATA%\ScannerCraft\decoders\`
- macOS: `~/Library/Application Support/ScannerCraft/decoders/`
- Linux: `~/.config/scannercraft/decoders/`)

to add support for new camera RAW formats or alternative RAW converters **without rebuilding
ScannerCraft**.

## Example: LibRaw `dcraw_emu` (16-bit linear TIFF)

Save as `dcraw_emu.ron` in your `decoders/` folder (requires `dcraw_emu` on `PATH` or next to
the manifest):

```ron
(
    id: "libraw-dcraw-emu",
    name: "LibRaw (dcraw_emu)",
    category: "Camera RAW",
    extensions: ["nef", "cr3", "arw", "raf", "dng", "orf", "rw2", "pef", "3fr", "iiq"],
    magic: [],
    priority: 70,
    command: "dcraw_emu",
    args: ["-4", "-T", "-w", "-Z", "{output}", "{input}"],
    output_format: Tiff16File,
    timeout_secs: 120,
)
```

## Supported placeholders in `args`

- `{input}` — full path to the input image/RAW file
- `{output}` — temporary `.tif` path when `output_format: Tiff16File`
- `{wb}` — white balance mode (`as-shot` or `unity`)
- `{cameras_dir}` — path to `decoders/cameras/` if present (omitted with preceding `--cameras-dir` when absent)

## Supported `output_format` values

- `Tiff16File` — external tool writes a 16-bit linear RGB or greyscale TIFF to `{output}`
- `Ppm16Stdout` — external tool writes a 16-bit binary PPM (`P6`/`P5`, `maxval = 65535`) to stdout
