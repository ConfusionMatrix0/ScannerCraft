# Spec: Epson ESC/I scan protocol for the GT-X980 (Perfection V800/V850)

**Status:** behavioural specification for the implementation of the scan path. It is cross-checked against the public SANE `epson2` backend.

**Confidence markers:**
- **[V]** verified. Where noted, it also matches SANE.
- **[I]** inferred.
- **[HW]** observed on the user's GT-X980 (through SANE).

## 0. Device and conventions

| | |
|---|---|
| Device | Epson GT-X980 = Perfection V800 / V850 Pro |
| USB ID | `04b8:0151` |
| Multi-byte integers | little-endian u32 |

**Byte names:**

| Name | Value |
|---|---|
| `ESC` | `0x1B` |
| `FS` | `0x1C` |
| `ACK` | `0x06` |
| `CAN` | `0x18` |

**Transport [V]/[I]:**
- On Windows, raw ESC/I bytes go through the OS's generic still-image USB device. No TWAIN or
  Epson Scan code is involved.
- For a cross-platform implementation, the transport is the scanner's USB bulk-out and bulk-in
  endpoints [I].
- The scanner is used exclusively for a whole scan.

**Command shapes [V]:**

| Shape | Exchange |
|---|---|
| Set 1 byte | send `ESC c` → expect `ACK` → send value byte → expect `ACK` |
| Set n bytes | send `ESC c` → expect `ACK` → send n bytes → expect `ACK` |
| Extended set | same as "set n bytes", with an `FS` prefix instead of `ESC` |
| Query | send the 2-byte command → read a fixed-length reply |

## 1. Capability discovery

| Command | Reply | Meaning |
|---|---|---|
| `FS F` (`1C 46`) | 16 bytes | Status [V]:<br>• byte 0 bit 0x02: lamp busy / warming<br>• byte 2 bit 7: film unit (TPU) present<br>• byte 9 bit 7: second film area (TPU2) present |
| `FS I` (`1C 49`) | 80 bytes | Identity [V]:<br>• bytes 4–7: base resolution<br>• scan-area width/height (u32 pairs): flatbed at 20/24, TPU at 36/40, TPU2 at 68/72<br>• byte 44 bit 0x02: infrared capable (matches SANE) |
| `ESC I` (`1B 49`) | variable | Resolution list (`'R'` entries) [V]. Reply framing [HW]: 4-byte header `02, status, len lo, len hi`, then `len` bytes. On the GT-X980 (106 bytes) the data is `'B' '8'`, then 33 entries `'R' u16le`, then `'A' u16le u16le` (27 200 × 37 440 = the flatbed at 3200 ppi). See §1.1 |
| `ESC D` (`1B 44`) + depth | ACK/NAK | Probe the maximum bit depth: try 16, 15, … 8 until one is acknowledged, then set it back to 8 [V] |

### 1.1 Resolutions on the GT-X980 [HW]

- **The list:** `ESC I` lists 50, 60, 72, 75, 80, 90, 100, 120, 133, 144, 150, 160, 175, 180,
  200, 216, 240, 266, 300, 320, 350, 360, 400, 480, 600, 720, 800, 900, 1200, 1600, 1800,
  2400 and 3200 ppi.
- **Unlisted resolutions are accepted:** 243, 1000, 4800 and 6400 ppi each produced exactly
  the requested pixel count in film mode.
  - So the scanner scales to any resolution.
  - The list is what the reference software offers on its resolution slider. A prescan target of 243.1
    ppi was requested as 266, the next listed value (frames/prescan spec §2.1).
- **No width rounding:** requested widths 97–105 px at 300 ppi came back exactly as
  requested. The "multiple of 8" rule in §3 does not apply to the GT-X980.

**Policy for the GT-X980 [V]:**
- In film modes, hide resolutions below 200 dpi, and offer 6400 dpi even though the scanner's
  own list omits it.
- Offer infrared on film area 1 (TPU) only, never on TPU2. SANE does the same.

## 2. Scan sequence (one pass)

A frame can need up to three passes: **normal**, **infrared**, and **multi-exposure** (a second
pass with a gain applied). Each pass runs the full sequence below.

1. **Lock** the device.
2. **Lamp wait [V].** Send `FS F` and read 16 bytes. While byte 0 bit 0x02 is set, sleep 500 ms
   and repeat.
3. **Ready poll [V].**
   1. Send `ESC f` (`1B 66`) and read a 4-byte header.
   2. Read 4 more bytes unless header byte 0 is `0x02`.
   3. Read 42 bytes of extended status.

   Results:
   - Bit 0x02 (busy): sleep 500 ms and repeat. Give up after 60 s with "warm-up failed".
   - Bit 0x80: fatal error.
4. **Initialise [V].** Send `ESC @` (`1B 40`) and expect `ACK`.
5. **Status [V].** Send `ESC F` (`1B 46`) and read 4 bytes. Require `(b1 & 0xC0) == 0` and
   `b1 & 0x02`.
6. **Choose the block size [V].**
   - Start with lines per block = `ceil(height/100)`, clamped to 32 … `255/planes`.
   - Decrease it one line at a time until `lines × planes × bytesPerSample × width ≤ 16 000 000`.
   - GT-X980 reflective modes use a 3× smaller byte limit.
7. **Gamma tables [V].** For each plane (mono `'m'`, or `'r'`, `'g'`, `'b'`):
   1. Send `ESC z` (`1B 7A`) and expect `ACK`.
   2. Send 257 bytes `[channel, t0 … t255]` and expect `ACK`.

   The table is linear with a gain, `t[i] = min(255, round(i × gain))`, where gain = 1.0 for
   normal passes. Multi-exposure passes are implemented through this gain.
8. **Focus** (normal pass with gain 1.0 only): see §4. [HW] It had no measurable effect on the GT-X980.
9. **Settings [V].** Send `FS W` (`1C 57`), expect `ACK`, send the 64-byte block (§3), expect
   `ACK`.
10. **Gamma mode [V].** Send `ESC Z` (`1B 5A`), expect `ACK`, send the same byte as settings
    offset 0x1D, expect `ACK`.
11. **Start [V].** Send `FS G` (`1C 47`) and read 14 bytes:
    - byte 1: status (bit 7 = not ready),
    - bytes 2–5: block byte count,
    - bytes 6–9: number of **full** blocks,
    - bytes 10–13: byte count of one **extra** block, which can be full-sized [HW].

    [HW] The scanner sends `count + 1` blocks when the last-block count is non-zero. A
    300 × 300 px 16-bit film scan reported 28 × 19 200 + 2 400 and delivered 29 blocks,
    540 000 bytes in all (= 300 × 300 × 3 × 2). Treating the 28th block as the short one
    misreads a data byte as the error flag. [I] A last-block count of 0 means no extra
    block.

    [HW 2026-12-23] A 744 × 736 px 16-bit RGB film scan at 1200 PPI reported
    68 × 47 616 + 47 616 bytes. All 69 blocks carry pixels, totaling 3 285 504
    bytes before flags. [V] When regular blocks are present, accept a final
    length equal to the regular length and reject a larger one.

    While "not ready", retry every 500 ms, for up to 120 s.
12. **Data loop [V].** For each block:
    1. Read `blockBytes + 1` bytes. The trailing byte is an error flag; non-zero means abort.
    2. De-interleave the data into the image.
    3. Send `ACK` to continue, or `CAN` to cancel. After `CAN`, expect `ACK`.

    The last block uses the last-block byte count.
13. **No infrared-enable step is needed.** An infrared pass is an ordinary pass (steps 1–12)
    with source byte 3 and byte 0x26 = 2 in the settings block (§3) [HW: works on the
    GT-X980 with no extra exchange]. See §2.2.
    - An earlier version of this spec called the `FS S` / `ESC #` exchange an "infrared
      enable". That was wrong; the reference software uses it only after a cancelled pass (§2.3).
14. **Unlock** the device.

**Older-model variant (not the GT-X980):** a classic `ESC G` start, with a 6-byte reply and a
6-byte header before each block after the first. Out of scope.

### ScannerCraft transfer checks [V]

- [V] Four consecutive Windows idle packets (`02 12 01 00`) in one 16-byte
  `FS F` status reply fail the probe and trigger the existing recovery path.
  The same bytes in pixel data pass through unchanged.
- [V] Lamp, ready and start polling count monotonic elapsed time including
  command I/O. The limits are 60, 60 and 120 seconds respectively. Cap each
  500 ms pause at the remaining time. A pending synchronous exchange can finish
  after the deadline. Reject a late ready reply and cancel an already started pass.
- [V] Calculate the expected payload using checked multiplication of width,
  height, sensor planes and requested bytes per sample. Require the full block
  count times the block length plus the extra block length to equal that
  payload before forwarding any pixels. Reject empty transfers, zero-length
  full blocks, invalid tails and blocks over 64 MiB including their flag.
- [V] For a rejected transfer with a bounded first block, discard that block and
  its flag before sending CAN and reading ACK. If the first length is unusable,
  attempt CAN without allocating the block. [I] Recovery after a malformed
  hardware reply still needs a device check.
- [V] Stop before appending excess bytes. A partial 16-bit pass cannot be
  decoded as an 8-bit pass even if its size matches an 8-bit image exactly.

### 2.1 Sample layout

Observed on the user's GT-X980 over USB with our own implementation (WinUSB, 2026-11-17)
[HW]; this corrects the earlier reading of the reference software's film path.

- **Sample width follows the requested depth** [HW]: depth 8 → 1 byte per sample, depth 16 →
  2 bytes per sample, in both film and reflective modes. (Resolves Q2.)
- **16-bit samples are little-endian** [HW]: the high byte of a 16-bit scan equals the 8-bit
  scan of the same area (correlation 1.00).
- **Film color (`0x12`) is line-sequential** [HW]: each image row is sent as a full red
  line, then a full green line, then a full blue line (`width` samples each). The channel
  order R, G, B is confirmed by the orange mask of a color negative (mean R > G > B).
  - A block holds `lines per block` **color lines**, not rows: at 100 ppi, 590 px wide,
    8-bit, a block was 18 880 bytes = 32 × 590, i.e. 10⅔ rows. Blocks therefore do not end
    on row boundaries; concatenate before unpacking.
- **Reflective color (`0x13`) is pixel-interleaved** [HW]: `R G B` per pixel, 6 bytes per
  pixel at 16-bit; a block holds `lines per block` full rows (81 600 = 32 × 425 × 6).
- **Widening 8-bit data to the internal 16-bit format:** `value << 8` (the reference software's film path)
  [V]; `×0x101` is the general path [V].
- [V] the reference software's own film unpack reads one byte per sample; [I] it presumably requests
  8-bit film data, or its 16-bit path is elsewhere. Our implementation does not depend on it.

### 2.2 Infrared pass

**Sequence [V].** When infrared is requested, the reference software runs two passes over the same area,
in this order:
1. the normal color pass (source 1);
2. the infrared pass: identical settings except source byte 3 and byte 0x26 = 2.

Both use the same resolution, area, depth, color code `0x12` and gamma tables.

**Data [HW].**
- The block layout matches a film color pass: same block sizes and line-sequential rows of
  three lines.
- The three lines of each row are near-identical infrared readings: mean difference 0.6/255
  at 8-bit, about 0.5–1 % at 16-bit.
  - [I] These are the three color sensor rows reading under the infrared lamp.
  - Our implementation averages them into one 16-bit channel, rounded to nearest. Which
    plane the reference software keeps is open question Q8.
- The film base is close to transparent in infrared. Dust, fibres and scratches show as dark
  marks; the dye image shows only faintly.

**Registration [HW].**
- At 300 ppi the color and infrared passes of one session were aligned to the pixel:
  phase correlation found a (0, 0) shift, and the holder edges coincided.
- Sub-pixel alignment is still done image-side (infrared dust removal spec §1).

**Post-processing in the reference software [V].**
- On older models, the reference software pre-fills the IR line buffer with the mean of the line's 10 %,
  50 % and 90 % samples.
- It then applies a horizontal remap that corrects IR-lamp mis-registration.
- Neither step applies to the GT-X980.

### 2.3 Post-cancel exchange (`FS S` / `ESC #`) [V]

- **When it runs [V, rechecked 2026-11-24]:** only on the cancel path of a pass, and only
  when an infrared pass was to follow:
  - The transform has a single caller, the end of the driver's one-pass routine; nothing
    runs it at start-up, before a scan or before an infrared pass.
  - There it runs only when the user cancelled during the data loop (`CAN` sent and
    acknowledged) **and** the pass's "infrared follows" argument is set.
  - The scan routine sets that argument only for the **color pass of a color + infrared
    scan**. It passes it clear for the infrared pass itself, for a color-only scan and for
    the multi-exposure passes.
  - So a completed scan, a cancelled color-only scan, a cancelled infrared pass and a
    pass that failed without a cancel never send it.

  The steps:
  1. Send `CAN` and expect `ACK`.
  2. Send `FS S` (`1C 53`) and read a 64-byte reply.
  3. Transform the reply's first 32 bytes [V 2026-11-24]. With
     `K1 = C6 30 B8 53 9C` and `K2 = 81 79 F9 44 97 1A 5D 36` (hex), for `i = 0 … 31`:
     `b = ror3(reply[i] XOR K1[i mod 5]) XOR K2[i mod 8]`, `out[i] = rol3(b)`, where
     `ror3`/`rol3` rotate a byte by 3 bits. Equivalently,
     `out[i] = reply[i] XOR K1[i mod 5] XOR rol3(K2[i mod 8])`.
  4. Send the result with `ESC #` (`1B 23`) as a "set 32 bytes" command (`ACK` after the
     command, `ACK` after the data).
- **Example [HW 2026-11-24]:** reply `2C 01 00 00 2C 01 00 00 23 03 00 00 D0 05 00 00 76 00
  00 00 76 00 00 00 12 10 03 00 20 03 00 00 …` gives `E6 FA 77 71 0C 17 DA 09 7C 54 09 12
  D4 86 76 77 4A 73 9C BE 0C E0 52 E2 82 1D FC 9A CF 4F 2C 81`; the scanner acknowledged
  it.
- **Purpose [I]:** probably to put the scanner back in a defined state after an aborted
  color + infrared sequence.
- **`FS S` reads the settings block back [HW 2026-11-24].** Its 64-byte reply is the last
  `FS W` block as the scanner holds it (dpi 300/300, left 803, top 1488, 118 × 118 px,
  color 0x12, depth 16, source 3, lines per block 32, gamma mode 3, byte 0x26 = 2). Sent on
  its own, between two infrared passes, it changed nothing.
- **Infrared lock-up seen again [HW 2026-11-24]:** after Epson Scan hung and was ended
  from Task Manager, every infrared pass returned the visible color (line medians 34.7 /
  12.2 / 6.3 % on a color negative), although the scanner echoed source 3 in `FS S`.
  Restarting the application did not clear it. So the scanner accepts the infrared request
  but does not switch to infrared. The full `FS S` / `ESC #` exchange restored it (above).
- **It re-arms infrared [HW 2026-11-24].** With the scanner stuck returning visible color
  on infrared passes (line medians 34.7 / 12.2 / 6.3 %), `FS S` alone changed nothing;
  `FS S` + `ESC #` restored real infrared at once (79.1 / 79.6 / 79.4 %). Resolves Q9.
- **Harmless on a healthy scanner [HW 2026-11-24]:** color pass + infrared pass gave line
  medians 79.0 / 79.6 / 79.5 %; color pass + re-arm + infrared pass 79.1 / 79.6 / 79.4 %,
  the two infrared passes differing by 0.18 % of full scale on average (noise); two
  re-arms in a row, then infrared: 79.1 / 79.6 / 79.6 %.
- **Our implementation (goes beyond the original):** `Session::rearm_infrared` runs steps
  2–4. The application runs it **before every infrared pass**, so a scanner left without
  infrared by an aborted pass in any program is fixed without losing a pass, and also
  after any cancelled pass. An infrared pass that still fails the line check (§6.4) is
  re-armed and repeated once. A failed re-arm before a pass is only logged.

## 3. The 64-byte `FS W` settings block

| Off | Type | Value | Meaning |
|---|---|---|---|
| 0x00 | u32 | dpi | X resolution [V] |
| 0x04 | u32 | dpi | Y resolution [V] |
| 0x08 | u32 | px | Scan area left [V] |
| 0x0C | u32 | px | Scan area top [V] |
| 0x10 | u32 | px | Width; rounded to a multiple of 8 on some models [V] |
| 0x14 | u32 | lines | Height [V] |
| 0x18 | u8 | 0 / `0x12` / `0x13` | Color mode [V]:<br>• 0 = mono<br>• `0x12` = color<br>• `0x13` = color in GT-X980 reflective modes |
| 0x19 | u8 | 8 or 16 | Bit depth, ≤ the probed maximum [V] |
| 0x1A | u8 | 0 / 1 / 5 / 3 | Source [V] (matches SANE):<br>• 0 = flatbed<br>• 1 = TPU<br>• 5 = TPU2<br>• **3 = infrared on TPU** |
| 0x1B | u8 | user | Scan speed, normal or high [V] |
| 0x1C | u8 | n | Lines per block (§2 step 6) [V] |
| 0x1D | u8 | 3 or 4 | Gamma mode [V]:<br>• 3 = user table at gamma 1.0<br>• 4 = user table at gamma 1.8, only on devices whose maximum is 8 bits |
| 0x1E | u8 | 0 | Brightness [I] |
| 0x1F | u8 | 0 | Color correction [I] |
| 0x20 | u8 | 1 | Halftone [I] |
| 0x21 | u8 | `0x80` | Threshold [I] |
| 0x22–0x25 | — | 0 | Unused [V] |
| 0x26 | u8 | 0 or 2 | 2 on IR passes in the reference software. [HW] It has no measurable effect: infrared passes with 0 and 2 gave the same data (means within 0.2 %). The infrared lamp is selected by source byte 3 alone |
| 0x27–0x3F | — | 0 | Unused [V] |

[I] The field order matches the public ESC/I `FS W` layout as used by SANE `epson2`.

**Source selection for the GT-X980 [V]:**

| Mode | Source byte |
|---|---|
| Reflective | 0 |
| Film area 1 | 1 |
| Film area 2 | 5 |
| Infrared pass | 3 |

## 4. Focus

- **Fixed focus [V]:** `ESC p` (`1B 70`) followed by a value byte (0–254).
- **Autofocus [V]:**
  1. **Pre-scan a strip** around the chosen point, ±0.25 (inches [I]), at 600 or 2400 dpi:
     - send `FS W` with a strip-sized settings block,
     - send `FS G`,
     - read one block, with a 120 s limit.
     - In reflective modes, use color `0x13` and source 0.
     - Otherwise, use color `0x12` and source 1 (film area 1) or 5.
  2. Send `ESC p`, expect `ACK`, send `0xFF` (autofocus), expect `ACK`.
  3. Wait 2 s.
  4. Send `ESC q` (`1B 71`) and read a 4-byte header plus `[status, position]`. Status bit 0 means
     autofocus failed.
  5. Return the focus position, then restore the previous settings block.
- **Difference from SANE:** SANE does no strip pre-scan. It focuses on the centre of the scan
  area.
- [HW] On this unit, the SANE focus value had no visible effect in a focus sweep.

## 5. Model handling relevant to the GT-X980 [V]

- The GT-X980 shares a code path with one other model, the GT-X830.
- The status text reads "Calibrating" rather than "Warming up".
  - Ours differs on purpose [our choice, 2026-11-21]. A cold lamp can take up to a minute,
    and a status stuck at "Calibrating 0 %" looked hung. So the pass reports two phases
    before data: "Warming up lamp" while the lamp status (§2 step 2) reports busy, then
    "Calibrating" until the first block.
  - [HW 2026-11-26] On a scanner left idle for a long time, the lamp status never
    reported busy: not at idle, not before a film-area pass (100 ppi, 16-bit), not after.
    The pass went straight to "Calibrating", and the first block came 5.4 s later (7.3 s
    for the whole pass from opening). [I] The GT-X980's LED light source needs no
    warm-up, so "Warming up lamp" will rarely or never show on this model. The phase stays
    for scanners whose status does report it. Not checked: a reflective pass from cold.
- **Not found:** any per-model horizontal offset or lens correction for the GT-X980.

## 6. Hardware observations [HW]

These were observed through SANE `epson2` in WSL:
- Scanning works. SANE lists the GT-X980 with status "good".
- The focus value had no measurable effect (focus sweep).
- The horizontal position jumped by about 3.8 mm between scans. [I] The cause is unknown.
- Vertical striping was seen in test scans. [I] The cause is unknown.
- SANE's IR frame type is compiled out, so no IR data reaches applications. A native driver
  only needs source = 3 (§2.2; verified with our own driver).

### 6.1 Native USB observations (our implementation, WinUSB on Windows) [HW]

- Infrared passes (source 3, byte 0x26 = 2) work at 8 and 16 bits with no handshake. A normal
  color pass straight after an infrared pass is normal (§2.2).

- `FS F`: lamp not busy, TPU present, TPU2 present.
- `FS I`: base resolution **4800**; areas in base pixels: flatbed 40 800 × 56 160 (8.5 ×
  11.7 in), TPU 28 320 × 46 560 (5.9 × 9.7 in), TPU2 38 400 × 48 000 (8.0 × 10.0 in);
  infrared capable.
- Depth probe: 16 acknowledged first.
- Film scans at 100 and 300 ppi, reflective at 50 ppi, 8- and 16-bit, all complete.
- **Recovery after an aborted pass:** after a pass that was abandoned mid-transfer, the
  first command of the next session timed out (30 s per-transfer timeout); the session
  after that worked normally. [I] The scanner finishes or discards the old transfer first.
  A robust driver should drain or reset before starting (open question Q6).
- **Orientation:** a film scan arrives in the scanner's own orientation, and nothing in the
  protocol rotates it.
  - Where the frame content ends up depends on how the film was loaded in the holder; it
    can go in either way.
  - It also depends on the reference software's persistent Rot/Flip setting (UI layout spec §3a).
  - An earlier note here claimed a fixed 180° rotation between the scanner and
    The reference software's preview. That was wrong. The comparison screenshot was taken with the
    user's own Rot/Flip setting applied (user report), so it shows no fixed transform.
  - **For an implementation:** keep raw scans in scanner orientation, and apply the user's
    rotation and flip as a separate, saved setting.

### 6.1a Still-image driver transport (our implementation, Windows) [HW]

Observed 2026-11-18 with the scanner on Epson's normal driver installation (service
`usbscan`), no rebinding:

- **Discovery:** the image-device interface class lists the scanner with a path containing
  `vid_04b8&pid_0151`. `IOCTL_GET_DEVICE_DESCRIPTOR` (0x80002018) returns VID 0x04B8,
  PID 0x0151, bcdDevice 0x0100.
- **Exchange:** `WriteFile` to the device handle reaches the bulk-out pipe and `ReadFile`
  reads the bulk-in pipe. The status (FS F), identity (FS I) and depth (ESC D) exchanges
  give the same replies as over WinUSB. Ten consecutive sessions ran clean.
- **Time-outs:** `IOCTL_SET_TIMEOUT` (0x8000202C) takes read, write and event time-outs in
  whole seconds.
- **Unsolicited read:** a bulk-in read issued with no command pending returns the 4 bytes
  `02 12 01 00` (an STX-led header with count 1) instead of timing out. A transport must
  therefore not "flush just in case" before its first command; doing so manufactures this
  packet. Its meaning is not known (Q10).
- **One failed first session:** the very first session after switching from the vendor
  software got an STX byte where the ESC D acknowledgement was due. Not reproduced since
  (Q10).
- **Full scans [HW]:**
  - Film area 1 at 300 ppi: 1760 × 2906 px, 30 687 360 bytes, 74 s.
  - One frame at 600 ppi, color then infrared (source 3): 2 × 11 443 692 bytes, 47 s,
    saved as one RAW + IR file. Infrared dust removal on it found zero offset between the
    passes.
  - Data match the WinUSB path's layout exactly (same sizes and line-sequential order); a
    300 ppi rescan of the same frame matched the 600 ppi data to within 0.3 % per channel.
- **Abandoned transfer and recovery [HW]:**
  - A scan killed mid-transfer leaves the scanner refusing new commands: the next write
    blocks until the write time-out. So the connection probe must use a short **write**
    time-out as well as a short read time-out (3 s each), not just a short read.
  - Recovery as in §2.3: read and discard the rest of the interrupted block, send CAN,
    read the reply (one byte 0x15 was seen), then the status query succeeds. Total 7 s.
  - **Discard loop stop condition:** because an idle read returns `02 12 01 00` at once
    instead of timing out, a "read until quiet" loop never ends on this driver. Stop
    when a read returns exactly that packet (and cap the loop in time).
- **Head position at the cancel [HW]:** a cancel sends the carriage home, and how long
  that takes depends on how far down the bed it was. Tested with the head near the
  bottom of film area 1 (a 600 ppi pass at 185–245 mm, abandoned after 18 s):
  - after `CAN`, the status query answered at once and the extended status did not
    report busy (recovery 3.9 s, all of it the two discard reads);
  - a new pass started straight away: its start command (`FS G`) answered after 6 s,
    the same as in an undisturbed session, where `FS G` also takes about 6 s because the
    scanner first moves the head to the start of the area;
  - the image landed where it should (channel means within 0.2 % of an undisturbed scan).

  So either the return finishes within that time or the scanner absorbs it before
  answering `FS G`; the data cannot tell which [I]. **Implementation rule:** never assume
  the scanner is ready right after a cancel. After `CAN`, keep asking for status with
  normal time-outs (we allow 2 minutes), then wait until the extended status is not
  busy; the start step's "not ready" retries (§2 step 11, 120 s) cover any remaining
  movement.

### 6.2 Hardware test batch, 2026-11-18 [HW]

All tests used our own driver (WinUSB) on the user's GT-X980, with a 6×6 color-negative
strip in film area 1. The tool is `crates/app/src/bin/hwtest.rs`.

| Test | Result |
|---|---|
| Resolution list | §1.1. 33 listed values from 50 to 3200 ppi. Any value is accepted, including 4800 and 6400 |
| Width rounding | None: every requested width is delivered exactly |
| Cancel with `CAN` mid-pass | `CAN` → `ACK`. The next pass in the same session started at once |
| Abandoned pass (closed without `CAN`) | The scanner then refuses commands: the next write timed out after 30 s, because it is still waiting to hand over the next block. **Recovery:** read and discard the pending block (one full block arrived), send `CAN`, read its `ACK`. After that, commands and scans work normally |
| Fixed focus 0 / 64 / 128 / 192 / 254, no focus command, autofocus | **No measurable effect** on sharpness at 2400 ppi: Laplacian variance within ±0.6 % across all runs, which is noise. Autofocus (strip prescan, `ESC p 0xFF`, `ESC q`) returned `02 12 02 00 00 40`: success, position 0x40 = 64 |
| Gamma-table gain 1 / 2 / 4 (multi-exposure mechanism) | 16-bit data scaled by **2.02 and 4.07** in dark areas. Gain 4 saturated 13 % of the patch. **Pass time grew** (18.8 → 21.8 → 28.4 s), so the gain is applied as a **longer exposure** in the scanner, not as a digital multiply |
| Film area 2 (source 5) | Works; a 100 ppi patch returned normal data |
| Infrared lamp byte 0x26 = 0 vs 2 | Identical (see §3) |

**Recovery rule for an implementation:** on opening the device, poll status with a short
timeout. If that fails:
1. drain any pending data;
2. send `CAN`;
3. drain again, which returns the `ACK`.

### 6.3 Desktop app on the still-image driver, 2026-11-21 [HW]

ScannerCraft (release build) on Windows, through Epson's installed `usbscan` driver, with
the 35 mm strip holder loaded with three strips (Portra 400, Kentmere 400, Ektachrome
E100). Times are from pressing the button to "Finished", read off the app, so ±3 s.

| Pass | Time |
|---|---|
| Prescan, whole holder, 160 ppi (automatic resolution) | ≈ 55 s, live preview filling top to bottom |
| Zoom prescan, one 35 mm frame, 1600 ppi | ≈ 40 s |
| HQ preview with infrared, one frame, 1200 ppi (color pass + IR pass) | ≈ 60 s |
| Exposure-merge preview, one frame, 1600 ppi (normal pass + long pass) | ≈ 105 s; measured factor 4.10 for gain 4 |
| Scan 2400 ppi, 48-bit + infrared, one frame | ≈ 100 s |
| Batch Scan, 3 frames at 2400 ppi (TIFF 48-bit + IR; JPEG 2000 16-bit grey; PDF 48-bit + long pass) | ≈ 4 min 45 s in all |

| Cancel test | Result |
|---|---|
| Prescan cancelled at 46 % | Stopped within 3 s ("Cancelled"); the next prescan ran normally to the end |
| Zoom prescan cancelled 2 s after start | Stopped within 1 s at 8 %. The pass had already left calibration (data had started), so this did **not** exercise the calibration-phase path of Q11 |
| Scan (2400 ppi + IR) cancelled at 27 % | Stopped within 2 s; no file was written, so the earlier output file of the same name stayed intact. The next Scan of the same frame completed and saved |
| Cancel during lamp warm-up | Not tested: the lamp was already warm |

Carriage return after a cancel was not observed (nobody watched the scanner itself).

**Two programs at once [HW].** The still-image driver does **not** give one program
exclusive use: with ScannerCraft prescanning, a second process opened the same device
path and sent a command. It got `0x00` instead of `ACK` (a byte of the prescan's data),
and the prescan then failed with a transport time-out (Windows error 121). The next
pass recovered through the status-probe / drain / `CAN` rule (§6.2). An implementation
must serialise access itself; ours takes a per-user lock file
(`<temp>/scannercraft-gt-x980.lock`) for as long as the device is open. A second
ScannerCraft process waits up to 10 s, then reports the scanner as in use. A scanner
that does not answer status after the recovery `CAN` is given up on after 30 s.
[I: how Epson Scan and the reference software keep off each other, presumably the still-image
service's device lock, is not established; our lock does not cover them.]

### 6.4 Other programs on the same scanner, 2026-11-21 [HW] / [V]

**Observed [HW].** With Epson Event Manager running (the vendor tool that watches the
scanner's buttons through the Windows still-image (WIA) service), passes failed
intermittently:
- transport time-outs (Windows error 121) at 1600 and 2400 ppi;
- a data block whose trailing flag byte was 0xBE;
- the infrared pass (source 3) returning the visible color pass instead of infrared.
  The three sensor lines carried the slide's colors (medians 220 / 114 / 127, the same
  as the color pass) instead of near-equal infrared levels. A power cycle did not clear
  this; a scan in Epson Scan with its infrared cleaning did. Afterwards the infrared lines
  agreed within 1 %, at about 76 % of full scale on E-6 film.

With Event Manager closed, three color + infrared passes at 2400 ppi in a row ran clean
with real infrared. [I] Event Manager polling the scanner mid-pass is the likely cause. An
aborted color + infrared pass without the post-cancel exchange (§2.3, Q9) is not ruled
out for the infrared lock-up.

**Retested with Event Manager running (2026-12-29) [HW, reported by the user].** The 0.1.0
build passed a session of prescan, color + infrared scans at 2400 ppi, a batch of two frames,
cancel and closing during a scan. No time-out or false infrared pass appeared. The infrared
fault is explained by the missing re-arm (§2.3), which now precedes every infrared pass. The
time-outs and the 0xBE block were intermittent and their cause was never found, so one clean
session does not rule them out.

**What the original does [V].** It does not lock the scanner or close Event Manager while
scanning. When it cannot connect because of the WIA service, it:
1. asks the user for permission to disable the WIA service temporarily;
2. runs the service-control tool with administrator rights to **stop** the service
   `stisvc`, and waits for it;
3. queries the service state, tells the user the application will restart, and restarts.

It contains the matching "start" command but never issues it, so the service stays
stopped until Windows starts it again. A developer environment switch simulates the WIA
conflict.

**For an implementation [I].** Serialise access in-process (our lock file, §6.3), and on
Windows offer the same permission-based "stop the WIA service" step, or at least warn when
Event Manager is running. Check that an infrared pass really is infrared: the three lines
agree within a few percent. If they don't, report it rather than using the data.

**Implemented (2026-11-24) [I].** `pipeline::RawPass` refuses an infrared pass whose three
sensor lines' medians (every 7th sample) differ by more than 10 % (passes darker than 1 %
of full scale are not judged), with an error that says another program was probably using
the scanner and how to clear it. [HW 2026-11-24: recurred with another vendor's scanning
application and Epson Scan open beside ScannerCraft; IR Dust then marked the whole frame
red, as the false pass made everything look like dust.]

**Revised (2026-11-29) [I].** Comparing the lines' plain medians refused a real infrared
pass over the whole 35 mm holder area at 2400 ppi [HW 2026-11-29]: that area is nearly all
dark in infrared, so the medians (1.06 / 1.18 / 1.24 %) sat just above the 1 % floor and
differed by the lines' black offsets alone. The check now works per sample: on every 7th
sample of each row whose brightest line reaches 5 % of full scale, it takes the ratios of
lines 2 and 3 to line 1 ((v + 1) / (v₁ + 1)). The median of each ratio, together with 1,
must lie within 10 % (highest ≤ lowest × 1.10). A pass with fewer than max(8, 1 % of the
samples taken) bright samples is not judged. Both recorded false passes still fail: lines
220 / 114 / 127 give ratios 0.52 / 0.58, and 34.7 / 12.2 / 6.3 % give 0.35 / 0.18.

## 7. Open questions

- **Q12.** Which of Event Manager's requests break a running pass, and whether stopping
  only Event Manager (not the WIA service) is enough; whether an aborted color +
  infrared pass alone causes the infrared lock-up (§6.4). *Needs hardware (README
  "Pending hardware checks"). Ours meanwhile serialises access in-process and checks every
  infrared pass's three lines (§6.4), so a lock-up is reported, not saved.*
- **Q1.** The mapping of the reference software's internal model ids to model names, beyond those listed in
  the appendix. *Not needed by ScannerCraft (ScannerCraft identifies scanners by USB id); open for full coverage.*
- **Q2.** *Resolved [HW]:* 16-bit film scans arrive as 16-bit little-endian samples,
  line-sequential (§2.1).
- **Q3.** The meaning of settings offsets 0x1E–0x21 and 0x26. **Ours decided:** always
  send the reference software's fixed values from the §3 table (0, 0, 1, `0x80`; 0x26 = 2 on
  infrared passes, 0 otherwise). Byte 0x26 has no measurable effect [HW], and nothing
  ScannerCraft does needs the other four. *Their meaning: open for full coverage.*
- **Q4.** A color-correction matrix for the GT-X980. SANE has one only for the GT-X970.
  **Ours decided:** no fixed matrix. Film scans stay raw and color comes from the
  negative/slide conversion and the optional input profile, which the IT8 calibration
  (`it8-calibration.md`) builds per scanner. *A vendor matrix: open for full coverage.*
- **Q5.** The causes of the [HW] position jump and striping. *Needs hardware: reproduce
  with the scanner and someone watching.*
- **Q6.** *Resolved [HW] (§6.2).* How to recover cleanly after an aborted pass (drain the remaining blocks, send
  `CAN`, or a USB reset), §6.1.
- **Q8.** Which of the three near-identical infrared lines per row the reference software keeps (one,
  or a mean), §2.2. **Ours decided:** the mean of the three, rounded to nearest (§2.2),
  which also lowers noise. *The reference software's choice: open for full coverage.*
- **Q9.** *Resolved 2026-11-24:* the post-cancel `FS S` / `ESC #` exchange re-arms
  infrared after an aborted pass, so a re-implementation sends it after cancelling a
  color + infrared scan (§2.3).
- **Q7.** *Resolved:* there is no fixed scanner-to-preview transform. Orientation comes
  from how the film is loaded plus the user's persistent Rot/Flip setting (§6.1).

- **Q10.** The `02 12 01 00` packet returned by an unsolicited bulk-in read (§6.1a), and
  whether it explains the single out-of-step first session seen on the still-image
  driver. *Needs hardware.*
- **Q11.** Whether a pass can be cancelled while `FS G` still reports "not ready"
  (calibration), and how. No such exchange is known or tested; the only defined cancel is
  `CAN` after a data block (§2 step 12). [I] The Rust implementation therefore stops
  immediately only during the lamp and ready waits (status queries only, nothing started)
  and otherwise keeps polling `FS G` until ready, then cancels after the first block.
  **Ours decided** as just described. *Whether an earlier cancel exists: needs hardware
  (README "Cancel during warm-up and calibration").*
