# Epson Scanner Project

## Purpose

This project produces **ScannerCraft**, a film-scanning application for the Epson GT-X980,
and the **technical specification** behind it: a behavioural description of the scan path
and the image pipeline, detailed enough for an **implementation in Rust** that runs
on **Windows, macOS and Linux**. The reference software serves as a reference for
behaviour and for a familiar layout.

Every piece of work should end up as specification text in `research/` that an implementer
could work from on its own, and as code that cites it.

## Spelling

- Write **"color"**, never "colour", everywhere: docs, code, comments, identifiers, UI text
  and commit messages ("colorimetry", "colorize", "color-cast" likewise).

## Rules for the spec documents

- Describe **behaviour, not code**. Capture algorithms, data formats, wire protocols, constants,
  formulas, state machines and edge cases in prose, tables, maths or neutral pseudocode.
- Record facts, interfaces and numeric constants needed for interoperability or for identical
  output: protocol bytes, table values, thresholds. These are fine to include.
- Mark every statement as **verified** (observed on hardware or confirmed end to end) or
  **inferred**. Keep an "Open questions" list per document.
- Don't reproduce copyrighted assets: UI art, icons, images, sounds, vendor profiles, or vendor
  presets.
- **UI familiarity:** the Rust UI should mirror the reference software's layout, control placement,
  menu structure and wording as closely as possible. All icons and artwork are newly created.
  - Short functional labels may match exactly: menu items, button names, dialog titles and
    field labels.
  - Longer prose (tooltips, help text, explanations, warning messages) is rewritten in our own
    words, never copied verbatim.
  - Don't use the reference software's trademarked product or feature names anywhere. Use descriptive
    names, and refer to the reference software only as "the reference software".
- Out of scope: the reference software's update service and its named-pipe protocol, and licensing,
  activation or copy-protection mechanisms. Don't document them.

## Target implementation (for framing the spec)

- **Language:** Rust, with one portable core crate:
  - scan protocol
  - image pipeline (infrared dust removal, negative conversion, color, etc.)
  - file output
- **Platform layers:** thin, per OS. USB access through a cross-platform crate (e.g. `nusb` or
  `rusb`/libusb). No dependence on vendor drivers, TWAIN/WIA/ICA or SANE in the core.
- **Specs should state:**
  - bit depths
  - endianness
  - integer vs floating-point arithmetic
  - rounding behaviour
  - anything that affects bit-exact or perceptually equivalent output

## Layout

- `research/`: specification documents, one per subsystem.
  - `README.md`: the spec index, the proposed crate layout, and the prioritised subsystem
    roadmap. Update it when a spec is added or its state changes.
  - `epson-scan-protocol.md`: the ESC/I transport and scan sequence for the GT-X980.
  - `infrared-dust-removal.md`: infrared dust removal (alignment, detection, correction, inpainting).
- `crates/`: the Rust workspace (root `Cargo.toml`). Binary: `scannercraft-cli` (`crates/app`).
  - `scan-proto`: ESC/I commands, replies, settings block, scan sequence. Pure; drives a
    `Transport` trait and a `Delay` trait, tested against a scripted fake scanner.
  - `gui`: the desktop app `ScannerCraft` (egui/eframe), laid out like the reference software.
    - Don't use egui's drag-to-change number fields (`egui::DragValue`, e.g. the old
      Options ▸ Find Frames: Outset field); the user dislikes them. Use a typed number box,
      or a slider with a value box beside it, instead.
    - Panel Reset icons belong in the upper-right header (like closeable tool panels); on
      non-closeable panels, place the Reset icon in the upper-right corner where `X` sits on
      closeable tools.
    - Tool enable/disable controls use a compact animated pill toggle switch matching the
      app's dark/blue theme palette (not plain checkboxes).
  - `scan-usb`: the transport. On Windows it uses Epson's installed still-image driver
    (`usbscan.sys`, module `usbscan`) by default, so users never change drivers; WinUSB
    via `nusb` is only a development fallback. Linux and macOS use `nusb` directly.
  - `unsafe` is denied workspace-wide. The only exception is `scan-usb/src/usbscan.rs`
    (Win32 FFI), where every `unsafe` block carries a `SAFETY:` comment.
  - `imgproc`: `Image16` and the filters (`dust`: infrared dust removal, spec
    `infrared-dust-removal.md`; `slidefilm`: slide film color from dye spectra, spec
    `color-adjust.md` §3b; descriptive module names, never the reference software's).
    `pipeline`: raw-block unpacking, pass sequencing, filter order (`pipeline::chain` runs
    the stages in the order of `pipeline-order.md`). `colormgmt`: color management over the
    `lcms2` crate. `fileout`: TIFF output (DNG/RAW + IR later).
  - Code cites the spec section it implements (e.g. "protocol spec §2 step 11"). Anything
    the spec marks [I] stays marked [I] in a code comment.
  - Before committing: `cargo fmt --all`, `cargo clippy --workspace --all-targets`,
    `cargo test --workspace`. Builds run locally; GitHub CI (Linux, Windows, macOS) runs
    only when the user starts it by hand, so pushing does not build anything.
- `tools/`: small Python helpers for analysing scans (`tiffpeek.py`, `focus_analyze.py`,
  `strings.py`). Prototypes of algorithms may go here before the Rust implementation exists.

## Tooling notes

- **The scanner is reached through SANE in the WSL distro `Ubuntu-22.04`.** Don't modify that
  distro.
  - SANE `epson2` does not return the infrared channel.
