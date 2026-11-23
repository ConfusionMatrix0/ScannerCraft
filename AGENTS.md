# Agent instructions (Antigravity CLI and other agents)

The project rules live in `CLAUDE.md`, which every agent follows, not only Claude:

@[project rules](CLAUDE.md)

## Where to start

- `research/README.md`: the spec index, the crate layout, the prioritised roadmap, the
  "Pending hardware checks" list and the features that go beyond the reference software.
- `research/component-inventory.md`: every component and its state.
- Each spec has an "Open questions" list. Work through the roadmap in order; don't stop
  to ask which subsystem is next.

## Scanner access

- The scanner is reached through SANE in the WSL distro **`Ubuntu-22.04`**. Don't modify
  it. SANE `epson2` does not return the infrared channel.
- On Windows the Rust app talks to the scanner through Epson's installed still-image
  driver (`usbscan`). Don't change system or driver settings.

## Writing specs (summary; `CLAUDE.md` governs)

- Describe behaviour: algorithms, formats, constants and edge cases.
- Mark every statement [V] (verified), [I] (inferred) or [HW] (observed on hardware).
- Out of scope: the update service and licensing, activation or copy protection.

## Code

- Rust workspace in `crates/`; code cites the spec section it implements.
- Before committing: `cargo fmt --all`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`. After GUI changes, also `cargo build --release -p gui` (the
  user runs `target\release\ScannerCraft.exe`).
- GUI:
  - No egui `DragValue` (drag-to-change) number fields; use a typed number box or a slider
    with a value box.
  - Panel Reset icons belong in the upper-right header (where `X` sits on closeable tools
    for non-closeable panels).
  - Tool enable/disable controls use a compact animated pill toggle switch matching the
    app's dark/blue palette.
- Commits use `ConfusionMatrix0 <27385487+ConfusionMatrix0@users.noreply.github.com>`, never a real
  email address. Don't push vendor literature (manuals, PDFs), scans or binaries.
