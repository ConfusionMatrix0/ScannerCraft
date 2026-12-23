# Spec: prescan, scan frames and frame geometry

**Status:** behavioural specification for the implementation. It is derived from:
- The reference software's own records on the user's machine: preferences, cached preview and session
  log, as written by the reference software while scanning a 6×6 negative strip on the GT-X980;
- the user-facing behaviour described in the vendor's quick-start guide.

The guide is used for behaviour only. It is not copied or stored in this repository.

**Confidence markers:**
- **[V]** verified.
- **[HW]** observed on the user's scanner.
- **[I]** inferred.

## 0. Concepts

| Term | Meaning |
|---|---|
| **Source area** | The scannable area of the current scan mode: flatbed, film area 1 (TPU) or film area 2. Its size comes from the scanner identity (protocol spec §1) |
| **Prescan** | A low-resolution scan of the whole source area, shown as the preview |
| **Scan frame** | A rectangle on the source area, plus a complete set of per-frame settings. One frame is **active** (drawn red); the rest are inactive |
| **Zoom prescan** | A prescan of just the active frame (plus a margin) at the resolution the display needs |
| **1:1 / HQ prescan** | A prescan of the active frame at the final scan resolution (UI spec, filter panels) |
| **Frame finding** | Automatic creation of frames from the prescan (frame-finding spec) |

## 1. Coordinate system [V][HW]

**Units and origin:**
- All frame geometry is stored in **inches**, as doubles, relative to the **source area's
  own origin**, in the scanner's native orientation.
- x runs across the scan line (the 5.9 in width of film area 1). y runs along the carriage
  travel (its 9.7 in length).
- This is the same coordinate system the scanner uses for the `FS W` left/top fields
  (protocol spec §3), scaled by the resolution.

**Display transforms are separate:**
- The preview's quarter turns and flips (Rot/Flip, §6) never change stored geometry [V].
- Example: with the preview rotated 180°, frame 2 is stored as x 1.85–4.04 in,
  y 4.01–6.21 in [V]. Our own driver's raw scan of film area 1 has the same frame at
  x ≈ 47–103 mm, y ≈ 102–158 mm, the same numbers [HW].

**Rectangle record:** a stored frame rectangle is five numbers [V]:

| # | Field | Example (frame 1) |
|---|---|---|
| 1 | top (y0) | 6.5957 |
| 2 | left (x0) | 1.8135 |
| 3 | bottom (y1) | 8.6956 |
| 4 | right (x1) | 4.0436 |
| 5 | fine-rotation angle (degrees [I]; small values such as −0.129, 0.055, 0.133) | −0.1286 |

The log prints the same rectangle as `x0/y0 x1/y1; angle`. Storage order is **y before x**.

**Angle:**
- The rectangle is the frame **before** rotation.
- The angle turns it about its centre [I], to straighten a crooked original.
- Fine rotation is unavailable in the raw HDR / RAW + IR formats (quick-start guide).
- The rotation itself is done image-side by the rotation renderer (scale/rotate spec).

## 2. Prescan

### 2.1 Area and resolution [V][HW]

- **Area:** the prescan always covers the **whole source area**, at offset 0/0.
  - Film area 1 example: 1569 × 2580 px at 266 ppi = 5.9 × 9.7 in.
  - Reflective: a fixed sub-area, 987 × 1323 px at offset 27/44 px at 120 ppi
    (8.23 × 11.03 in from 0.23/0.37 in). [I] This is the usable glass area minus the
    calibration strip.
- **Resolution requested from the scanner:** always a **whole number** of ppi. Seen: 120,
  266 and 720 (zoom prescan).
- **Resolution of the stored preview:** a computed, non-integer value. In the 266 ppi
  example the cached preview was 1434 × 2358 px at 243.113 / 243.112 ppi.
  - The stored record holds the area in inches (top, left, bottom, right, written as
    `0 0 9.7 5.9`), the exact pixel size, the valid pixel rectangle and gamma 1.0 (linear).
- **How the preview resolution is chosen [I]:**
  1. Start from the resolution at which the source area's long side fills the preview
     pane: here about 1179 px for 9.7 in on a 1600 px-tall screen, ≈121.6 ppi.
  2. Multiply by the **high-resolution prescan factor** `previewRes`. It is
     2^(selected index): 1, 2, 4, … from a combo box in Preferences → General [V]. Here
     it was 2, giving ≈243.1 ppi.
  3. Ask the scanner for the **next resolution in its own list** at or above that. Here
     243.1 → 266, which is in the GT-X980's list (protocol spec §1.1) [HW for the list]. The
     scanner would accept 243 directly, so the jump to a listed value is the reference software's
     choice.
  4. Resample the result down to the target.
- **Our minimum (our addition) [HW reason]:** ScannerCraft never prescans below
  **300 ppi**. With a half-width window and the 35 mm holder turned a quarter, step 1
  gave 150–160 ppi, so a 35 mm frame was about 140 × 210 px. That is coarse for Find
  Frames, and it showed as blocks while a zoom prescan filled in, because that view starts
  from the overview's crop of the frame. The minimum takes the place of the reference software's
  low-resolution warning for this case. The overview crop shown under a running zoom
  prescan is also scaled bilinearly (it was nearest-neighbour).
- **Low-resolution warning [V]:** when the prescan resolution is very low, the app warns
  that frame positioning will be inaccurate, and suggests the high-resolution prescan
  setting.

### 2.2 Prescan options [V]

| Option | Effect |
|---|---|
| High resolution prescan (factor) | Multiplies the prescan resolution (§2.1). Frame finding and the automatics get more data. A later zoom can use the stored high-resolution data without rescanning |
| Prescan draft | Prescans at low resolution (faster) |
| Automatic prescan 100% | Opening a filter dialog that needs full-resolution data runs a 1:1 prescan automatically |
| Always IR prescan 100% | Every 1:1 prescan also runs an infrared pass (for the dust-removal preview) |
| Auto prescan images from overview | For film scanners with a feeder; not relevant to the GT-X980 |

### 2.3 Preview cache [V]

- The last prescan of each scan mode is cached as an image plus its record (area, pixel
  size, resolution, gamma); see the settings-formats spec §6.
- At start-up the preview is restored from the cache instead of rescanning.
- Our cache format is our own.

### 2.4 Zoom prescan [V][HW]

- **Area:** the active frame's bounding box, expanded by about **3 % of its size on each
  side**.
  - Example: a 2.23 × 2.20 in frame gave a scan of 2.369 × 2.331 in, with about 0.068 in
    added per side.
- **Resolution:** a whole number of ppi chosen to fill the preview pane (720 ppi in the
  example). The zoom percentage shown is relative to the frame's output pixels
  (UI spec §2.2).
  - **ScannerCraft:** the zoom prescan stays screen-fit (it does not scan at the full output
    ppi). Preview filter scaling (such as Unsharp Masking radius and power) uses
    `scale = zoom dpi / effective output ppi` (clamped to `1.0`) so zoomed sharpening matches
    the final scan.
- **When it is refused:** if the frame already covers the maximum area, zooming in is
  refused ("frame has the maximum size").

### 2.5 Live display and per-frame processing [V]

- [V] ScannerCraft samples completed rows incrementally. Use a pixel step of
  `ceil(max(width, height) / side)` from the origin in both directions, with
  side 1200 for the main preview or 160 for status. Round the preview dimensions
  down with a minimum of one pixel. Retain earlier rows and wait for all channels
  of a row even when a block ends inside a sample.
- [V] Offer a preview at most once every 400 ms. Display filtering runs separately
  from acquisition. Skip a submission when a preview is already queued and finish
  rendering before the pass returns.
- [V] Straighten tilted scanner frames using the actual full-area dimensions at
  the effective resolution including zoom. Apply no further zoom factor. For files,
  scale the frame dimensions by effective PPI divided by original PPI.

- **While a prescan runs**, each block written into the preview's input image raises
  "input block changed (rectangle)" for just that strip. The image fills in from the top
  as the carriage moves [V: user video].
- **Shape of the live image (ScannerCraft rule):** a full prescan is drawn at the shape
  of the bed area being scanned, from its first block on, and not at the shape of the
  picture shown before it (an opened file, or a prescan with another holder). Any zoom
  of the earlier picture is dropped while it streams. Bug fixed 2026-11-28: a prescan
  started over an opened file came out stretched to that file's proportions.
- **Every frame owns its own processed preview** ("out bitmap"). When a frame is added,
  it is connected so that:
  1. an input-block change asks that frame to re-process **only the changed rectangle**
     with **its own** filter settings;
  2. when done, the frame reports "out bitmap changed (rectangle, frame)" and the preview
     repaints that rectangle.
- **So filters are per frame:** each frame's area shows that frame's processing; changing
  a tool on one frame does not change the others. Outside every frame the preview shows
  the prescan without per-frame processing (in negative mode, inverted generically: the
  user's screenshot shows the holder white and the film gaps black) [I: the exact
  outside-frame rendering is not established].
- **Detail tools on scanner overview (ScannerCraft rule):** on a zoomed-out scanner overview
  prescan, detail-sensitive tools (**IR Dust**, **Software Dust**, **Sharpening**, **Grain
  Reduction**, and **Exposure Merge**) do not run — the overview renders tone and color only.
  They run once zoomed in (at screen-fit zoom resolution), immediately on loaded
  full-resolution files (kept at `1.0` scale without downscaling), and on every final scan.
- **Scanner Status during a scan [HW: user video]:** thumbnail filling in from the top;
  a title line "<ppi> PPI → <file path>"; a counter "k/n"; a busy indicator (moving
  marquee) above a progress bar with a percentage; status text "Calibrating", "Scanning
  Image (p%)", "Finished" or "Cancelled"; a cancel button that becomes an "open file"
  button when the scan has finished.
- **The Prescan button becomes Cancel** while a prescan or scan runs [HW: user
  observation].

## 3. Scan frames

### 3.1 Contents [V]

Every frame carries a **complete, independent copy** of the scan settings. This is what
"copy settings to all frames" copies. A frame's record holds:

| Group | Fields |
|---|---|
| Geometry | rectangle + angle (§1); per-frame flip H / flip V and a rotation state (quarter turns, 0 here) |
| Resolution | output resolution (`OutResDPI`, e.g. 300) and **scale** (x, y, e.g. 8 × 8). Scan resolution = output resolution × scale (300 × 8 = 2400 ppi). Locks: keep x/y scale equal; lock output width; lock output height; print resolution |
| Units | display unit for frame dimensions (2 = mm here [I]: the UI showed mm) |
| Image mode | original material, scan mode (2 = film area 1, matching the driver's mode numbers), positive/negative mode (3 = negative; the image-type menu order is Positive 1, Kodachrome 2, Negative 3), color mode, bit depth, HDR flag, scanner model id (525088 = 0x80320, the GT-X980) |
| Scan options | with-IR flag, multi-exposure flag, focus type, fixed focus value, autofocus point (x, y in inches) |
| Output | name ("Image 1", …), directory, file format code, input file name (for file-based sources) |
| Filters | the ordered filter list, each with its full settings (dust removal, inversion, USM, …) and active state |
| Measurement | fixed densitometer points |

**Autofocus point:** defaults to, or sits near, the frame centre [V by data: frames 1 and 3
are exactly at their centres]. For frame 2 it was 0.26 in off-centre. [I] The point stays
where it was set and does not follow later frame edits.

### 3.2 The frame list [V]

- **Storage:** the preview area keeps an **ordered list** of frames and the index of the
  **active** ("front") frame. Every other frame is a "back" frame.
- **The list is never empty** (§3.4).
- **Order:** this list order drives Next/Previous and Batch Scan [I for batch].

### 3.3 Creating frames [V]

**The default frame:** New Frame and "reset to default frames" both build the frame the
same way:
- **Rectangle:** the source area **inset by 5 % of its width and height on each side**,
  i.e. the central 90 % x 90 %. On film area 1 that leaves margins of about 0.30 in at the
  sides and 0.49 in at the ends. [HW: the user confirmed the margin in the reference software after
  deleting all frames.]
  - A full-area variant (no inset) exists in the code but is disabled in this build.
- **Angle:** 0.
- **Name:** "Untitled". It becomes the current base name when the frame is added (§3.6).
- **Resolution:** output resolution = the scanner's **second-highest listed resolution,
  capped at 300 ppi**, so 300 in practice; 72 ppi if the list is empty.
  - A guided mode can supply its own value.
- **Scale:** 1.0, unless the guided mode supplies one.
- **Other settings:** taken from the current scan-mode defaults (the preview area's
  settings template). Then:
  - the output directory is set to the current one;
  - a default print resolution is applied if one is configured.

**Ways to add a frame:**

| Action | Behaviour |
|---|---|
| **New Frame** (Frame menu) | Builds a default frame, **appends** it to the end of the list and makes it **active** |
| **Draw** (dragging on the preview) | See below |
| **Duplicate** (Ctrl+D), Alt-drag copy | A copy carrying the same settings. Not established here; quick-start guide |
| **Frame finding** | One frame per detected original. Each new frame **inherits the active frame's settings** (quick-start guide; "creating scan frame N" in the log). It needs a prescan; without one, the app offers to run it |

**Drawing [V; HW for Draw Frame]:**
- **How it starts:**
  - **Frame > Draw Frame** arms a one-shot draw mode. The next press **anywhere on the
    prescanned image**, even over an existing frame, starts dragging out a new frame
    [HW: confirmed by the user in the reference software].
  - Without the menu: pressing **outside every frame, inside the prescanned image** (in the
    full or zoomed view) also starts a new-frame drag [V, HW: user-confirmed]. While the
    pointer is over such a spot it shows a **crosshair**, to signal that drawing is
    possible there.
- **The drag box:** spans from the press point to the pointer, as an axis-aligned
  rectangle limited to the source area.
- **When the frame becomes real:** the box must be
  - at least **2 % of the source area's width and height**, **and**
  - at least a minimum size in output pixels (width x scale and height x scale against a
    configured minimum; [I] value not established).

  Once it qualifies, the new frame is added to the list and made active.
- **On release:** a box still below the minimum is discarded. One that qualifies is
  finalised and becomes the active frame.
- **For our app:** keep both entry points (Draw Frame, and a drag on empty area). Show a
  crosshair cursor wherever a drag would start a new frame.

### 3.4 Deleting frames [V]

- **Delete (user command):** if fewer than 2 frames exist, the frame is **not deleted**.
  Instead the list is **reset to one default frame** (§3.3). This matches the user's report
  that deleting everything leaves one large frame: the central 90 %, with 5 % margins
  [HW, user-confirmed].
- **Which frame becomes active after a delete:** if the deleted frame came before the
  active one, or was the active one but not the first, the active index moves back by one.
  So deleting the active frame selects the **previous** frame, and deleting the first frame
  selects the new first frame.
- **Delete All:** removes every frame, then applies the same reset to one default frame [I].
- **What is cleaned up:** the deleted frame's densitometer points and preview resources are
  released, and the preview is repainted.

### 3.5 Editing frames [V]

**Mouse press dispatch.** Positions are tested in normalised view coordinates. Let `L` be
the shorter side of the visible area. Then, in order:
1. **Ctrl + drag** -> zoom to the dragged rectangle.
2. On the **active** frame, testing handles before the interior:
   - a **corner** within 2 % of `L` -> resize two edges;
   - otherwise a **rotation handle** (the semicircles at the side midpoints) -> fine
     rotation;
   - otherwise a **side** within 1 % of `L` -> resize one edge.
3. **Inside the active frame** -> move.
4. **Inside, or on the edge of, another frame** -> make that frame active.
5. **Anywhere else** -> start a new frame (§3.3).

Moving, resizing, rotating, drawing and activating are all **disabled while a 1:1 / HQ
region is active** (the frame is fixed in that view).

**Applying a new rectangle:**
- Every edit stores the five numbers (rectangle + angle) and recomputes the dimensions.
- If the new box now extends outside the region already covered by a 1:1 / HQ prescan, that
  high-resolution data is discarded.
- [I] Edits are clamped to the source area during the drag.

**Frame menu operations:**

| Operation | Behaviour |
|---|---|
| **Next / Previous frame** (Alt+Right / Alt+Left) | Active index +/- 1, **wrapping around** at the ends |
| **Maximise active frame** (Alt+A) | Sets the active frame's rectangle to the **whole source area** (not the 90 % default). An undo step is recorded |
| **Flip orientation** (Ctrl+R; portrait/landscape button) | Swaps the frame's width and height **about its centre**. Applied **only if** the swapped box still fits inside the source area; otherwise nothing changes. An undo step is recorded, and the old and new areas are repainted |
| **Delete Active / Delete All** | §3.4 |
| **Copy settings to all frames** | Copies the active frame's settings to every frame |
| **Reset Frame** (Ctrl+Shift+R) | Resets the frame. [I] Settings back to defaults; not established |

**Inversion and the frame:** the negative auto mode measures inside the frame (negative
spec §5.4). Leaving film border or holder inside the frame changes the result.

### 3.6 Names and numbering [V]

**Adding a frame:**
- A frame still called "Untitled" takes the current **base name**: the Name field in Scan
  Dimensions, e.g. "Image 3".
- If another frame already has that name, " (2)" is appended. While the name is still
  taken, a trailing " (n)" becomes " (n+1)".

**After frame finding:**
- Frames are named "Image N", where N follows the order on screen with the current Rot/Flip
  applied, not the order of detection.
- Example: three frames found at y = 7.06, 1.59 and 4.01 in, with the preview rotated 180
  degrees, were stored as Image 1 (y 7.06), Image 2 (y 4.01) and Image 3 (y 1.59)
  [V by data].
- **Names [V]:** after finding, frame k (1-based, in sorted order) is named
  "<base> k", where base is "Image" (translated) or, when a source file is open, that
  file's base name. With a single found frame the number is left off.

### 3.6a Frame sorting (numbering order) [V]

**Setting:** Options ▸ Automatic ▸ **Frame Sorting**: a row of eight exclusive icon
buttons; Options ▸ Special has a two-button version (TBLR, LRTB). The value is one integer
in the global options, written by the button's id. The button order (left to right) and
the ids are:

| id | Button | Order: groups first, then within each group |
|---|---|---|
| 0 | TBLR | columns left → right; top → bottom within a column |
| 1 | TBRL | columns right → left; top → bottom |
| 2 | LRTB | rows top → bottom; left → right within a row |
| 3 | LRBT | rows bottom → top; left → right |
| 4 | RLTB | rows top → bottom; right → left |
| 5 | RLBT | rows bottom → top; right → left |
| 6 | BTLR | columns left → right; bottom → top |
| 7 | BTRL | columns right → left; bottom → top |

(The letters name the order inside a group first, then the order of the groups.)

**Grouping [V]:**
1. Take each found frame's centre. For column orders the grouping coordinate is the
   centre x and the in-group key is the centre y; for row orders the other way round.
2. Tolerance t = 0.4 × the longer side of the **first** found frame.
3. Pass 1: walk the frames in detection order. A frame joins the first existing group
   whose key k satisfies k − t < c < k + t (strict); otherwise it starts a group with key
   c.
4. Pass 2: every group with more than one member gets key = the mean of its members'
   coordinates.
5. Pass 3: each single-member group is matched again against the refined keys (same
   strict test) and joins the first match, else stays alone.
6. Groups are taken in ascending key order (reversed for ids 1, 3, 5, 7), and the frames
   in a group are ordered by the in-group key, ascending for ids 0–3 and descending for
   4–7. The in-group comparison truncates both keys to integers before comparing [V];
   ties keep their relative order [I].

**Orientation [V]:** the stored id refers to the order **as displayed**. Before sorting,
it is mapped through the preview Rot/Flip (quarter turns and the two flips), so frames
are numbered in reading order on screen. An implementation can sort the centres
transformed into display coordinates with the stored id directly; that is equivalent.

**Default:** not present in the user's options file. [I] TBLR (id 0): the user's
The reference software data numbers found frames top to bottom on screen (§3.6 example).

**Related option:** **Find Frames: Outset** (`FoundFramesOutset`, 0 on the user's
machine) widens found frames before they are created; negative values narrow them.
- **Range [V]:** a whole number of percent from **−30 to +30**. On loading, a value
  outside that range is reset to 0 with "setFFOutset() has been called with a non-valid
  parameter. FindFramesOutset will be reset to 0." The value is read only when a feature
  flag (application setting 0x1ad) is on; otherwise it starts at 0 [V].
- **Formula [V]:** applied to each found frame (rectangle + angle) inside its search area
  (the holder slot or scan area), after the rectangle is put in order and moved to the
  area's origin. With f = outset / 100:
  1. d = max(frame width, frame height) × f × 0.5. The **same** d is used on all four
     sides, taken from the **longer** side (not a percentage of each axis).
  2. Move every side outwards by d (inwards when f < 0).
  3. Take the bounding box of the turned frame (its four corners rotated by the frame's
     angle) and check it lies inside the search area (each edge on or inside the area's
     edge).
  4. **Positive outset:** if it does not fit, restore the frame and retry with f − 0.01,
     repeatedly (double precision, so the steps accumulate rounding); when f ≤ 0 the
     frame keeps its found size. **Negative outset:** a single try; if it does not fit,
     the frame keeps its found size.
  5. If the first try did not fit (whether a smaller outset was used or none), the user is
     told: "Applying user specified "Find Frames: Outset" settings has led to an
     unusable scan frame. Therefore, the outset setting has been adjusted."
- [V] A negative outset larger than half the frame's shorter side would turn the
  rectangle inside out; the original does not check for it. [I] Ours keeps the frame as
  found in that case, and rounds d to whole pixels toward zero.

### 3.7 Frame finding actions [V]

The Find Frames menu items map to these actions. Each is logged as "Triggered frame
finding action: …".

| Menu item (GT-X980) | Action |
|---|---|
| Slide 35 x 23 mm holder | holder-based slide |
| Filmstrip 35 mm holder | holder-based film strip |
| Slide 4 x 5 inch holder | holder-based 4×5 |
| Medium Format holder | holder-based slide 6 cm |
| All frames | free search for all frames |
| Slide 35 mm | free search, slide 35×23 |
| Filmstrip 35 mm | free search, film strip |
| Medium Format 6 x 4.5 / 6 x 6 / 6 x 7 cm | free search, slide 6×4.5 / 6×6 / 6×7 |

- **Holder-based:** uses the holder's known slot layout.
- **Free search:** looks anywhere on the area for originals of the given size.
- **Other triggers:** "after prescan" (automatic finding when enabled) and "adf" (feeder).
- **Example result:** the 6×6 free search on the user's strip returned three rectangles,
  each with a small fine-rotation angle. The "after adjustment" step left them unchanged
  in this case.
- **Algorithm:** in the frame-finding spec.

## 4. From frame to scan request [V][HW]

For each frame to scan (one, or all for a batch):

1. **Resolution:** `dpi = OutResDPI × scale`, as a whole number of ppi requested from the
   scanner (logged "Resolution … 720/720").
2. **Area:** the frame's rectangle, as its axis-aligned bounding box when the angle is not
   0 [I]. It is converted to pixels at that resolution, measured from the source-area
   origin:
   - `left = x0 · dpi`, `top = y0 · dpi`, `width = (x1 − x0) · dpi`,
     `height = (y1 − y0) · dpi`.
   - These become the `FS W` fields (protocol spec §3).
   - The offset is stored as a double and **truncated** to an integer when read back [V].
     [HW] The scanner delivers exactly the requested width and height, with no rounding
     to multiples (protocol spec §1.1). [I] How the reference software rounds inches to pixels is still
     open (Q2).
3. **Passes:** the normal pass. Then:
   - the infrared pass if dust removal needs it (protocol spec §2.2);
   - a multi-exposure "high exposure" pass if enabled. The multi-exposure factor must be
     in 0…4 (logged and checked) [V].
4. **After scanning:** the frame's filter list runs on the result. Then come fine rotation,
   per-frame flip/rotation, the preview Rot/Flip (§6), scaling and output.
   - [I] The exact order of these output steps is part of the open filter-order question.

**Automatic archive run [V]:** a batch workflow runs these steps in order, as a resumable
state machine:
1. prescan, at the high-resolution factor;
2. wait for the high-resolution preview data to be saved;
3. start the chosen frame-finding action;
4. create the N frames;
5. scan each frame.

An interrupted run can be resumed ("Continuing last archive run").

## 5. Batch scan [V]

- **Batch Scan** scans every frame, active or not.
- It first opens the Export dialog (UI layout spec §3a). There, "Use Frame …" keeps each
  frame's own setting; any other choice overrides it for every frame.
- **Sequential naming:** finds the highest number already used for the base name in the
  target folder and continues from there (quick-start guide).

## 6. Preview orientation (Rot/Flip) [V]

- **Storage:** per scan mode, in the mode's preferences:
  - `PreviewFactor90` = quarter turns (2 = 180°);
  - `PreviewFlipH` / `PreviewFlipV`.

  It persists across sessions (user report; UI layout spec).
- **Scope:** it changes only how the source area is shown and how output is oriented.
  Stored frame geometry stays in scanner coordinates (§1).
- **The scanner's own orientation is arbitrary:** film can be loaded either way round
  (protocol spec §6.1).

## 7. Design for the Rust app [I]

- **Geometry type:** `Frame { rect_in: (top, left, bottom, right) in inches in source
  coordinates, angle_deg, settings: FrameSettings }`. Keep the inch-based, scanner-oriented
  geometry as the single source of truth. Derive pixel rectangles per resolution.
- **View transform:** one display transform per scan mode (quarter turns + flips), saved
  with our preferences. Apply it to the preview and the output, never to stored geometry.
- **Settings ownership:** each frame owns its settings by value. New and found frames clone
  the active frame's settings.
- **Prescan resolution:** derive from the preview pane size × the high-resolution factor.
  Request a whole-number ppi the scanner accepts, then resample.
- **Zoom prescan:** frame box + 3 % margin per side.
- **Our own file formats:** use our own formats (e.g. TOML or JSON) for frames and caches,
  not the reference software's.

## 8. Open questions

- **Q1.** *Mostly resolved (§3.3):* the default frame is the central 90 % (5 % margins), and
  the draw minimum is 2 % of the area. Still open: the minimum output-pixel size and
  whether edits are clamped. **Ours decided:** no output-pixel minimum beyond the 2 % draw
  minimum, which also applies while drawing. *The original's rule: open for full coverage.*
- **Q8.** *Resolved [HW]:* a drag outside all frames, inside the prescan, draws a new frame
  (crosshair cursor). Draw Frame then drag works anywhere, even over frames.
- **Q7.** *Resolved:* dust removal runs after inversion (pipeline-order spec).
- **Q2.** *Partly resolved [HW]:* the scanner applies no rounding. Still open: The reference software's
  own inch-to-pixel rounding. Rounding of the pixel width/height (and of the offset when written), and whether
  the scanner's width-multiple-of-8 rule applies (protocol spec §3). **Ours decided:** a
  frame's scan area is its bounding box floored at the start and ceiled at the end in whole
  pixels, clamped to the scan area (`Frame::bbox_pixels`); no multiple-of-8 rounding, which
  the GT-X980 does not need [HW] (protocol spec §2). *The original's rounding: open for full
  coverage.*
- **Q3.** The exact rule for the prescan resolution: the pane-fit target, and how the
  whole-number request is chosen (266 for a 243.1 target). **Ours decided:** the pane-fit
  target rounded up to the next resolution in our list (§2.1 step 3, `scanner::next_listed`).
  *The original's rule: open for full coverage.*
- **Q4.** How the original scans a fine-rotated frame: its bounding box, or a larger area
  for rotating afterwards. **Ours decided (2026-11-28):** the axis-aligned bounding box of
  the turned frame (`Frame::bbox_pixels`: the four corners turned about the frame's centre,
  floored and ceiled to whole pixels, clamped to the scan area), straightened afterwards
  into the frame's own size (scale/rotate spec §2a). RAW output scans and saves only the
  unturned rectangle.
- **Q5.** *Mostly resolved:* output color management, final scaling and rotation (fine angle,
  quarter turns, flips) run last, after all filters (pipeline-order spec §1.1).
- **Q6.** The reflective prescan sub-area (offset 27/44 px at 120 ppi): its source and
  exact limits. *Needs hardware (README "Reflective (flatbed) scanning"); open for full
  coverage.*
