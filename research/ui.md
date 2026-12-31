# Spec: application UI and workflows (functional level)

**Status:** a functional specification of the user interface.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 2. Main workflow [V]/[I]

```
choose scanner ─► choose original ─► Prescan (preview) ─► frames ─► per-frame settings
       │                                 │                    │              │
       │                                 ▼                    ▼              ▼
 module list,                  preview cache (PSD+XML)   frame finding   filters, automatics,
 scanner mode R/T/W/S          zoom, rotate, flip         (holders)       densitometer, masks
                                                                               │
                                                     Scan / Batch scan ◄───────┘
                                                            │
                                                  file output, Job Manager
```

### 2.1 Original and scanner mode [V]

- **Originals (actions):**
  - Reflective; Reflective 3D;
  - Transparency; Transparency 35 mm film or slide;
  - medium format 6×4.5 / 6×6 / 6×7 / 6×8 / 6×9 / 6×12;
  - Wide Transparency;
  - File (open an image file as the source).
- **Scanner modes and their file suffixes:** R = reflective, T = transparency, W = wide
  transparency, S = slide. Each mode has its own preferences and preview cache.
- **Positive/negative:** `posnegPositive`, `posnegNegative`, `posnegKodachrome` (selects the
  Negative conversion and infrared dust removal behaviour).
- **Bit depth / color modes:**

  | Action | Meaning |
  |---|---|
  | Color1BW | line art |
  | Color8 | 8-bit grey |
  | Color16 | 16-bit grey |
  | Color24 | 24-bit color |
  | Color48 | 48-bit color |
  | Color16HDR, Color48HDR | raw, without image processing |
  | Color32, Color64 | raw + IR |

  HDR/RAW + IR modes lock out the image filters. See `file-output.md` §2.6.

### 2.2 Preview [V]

- `PrescanStart`, `PrescanCancel`, zoom in/out, rotate CW/CCW, horizontal/vertical flip.
- **Zoom behaviour:**
  - **The tool-strip zoom button toggles between two views** [V]:
    - *Overview:* the whole scan area fitted to the preview area.
    - *Frame:* the active frame fitted to the preview area, with a small margin so the
      frame border and some surrounding film are visible. Switching to it starts a new
      prescan of just that region at the resolution the display needs (a "zoom
      prescan").
  - **Click order:** on the overview, a click goes to the frame view. On the frame view, a
    click returns to the overview. If the frame is changed (e.g. made smaller) while zoomed,
    the next click re-fits and re-prescans the new frame, so the percentage goes up [V].
    - *Ours [I]:* "changed" is judged by comparing the active frame's position, size and
      angle with those it had when the zoom was made, so a change by dragging, by the Scan
      Dimensions fields or during the zoom prescan all count. While any prescan or scan runs,
      the Zoom button, its shortcuts and Rot/Flip wait (the status line says so), because
      the image arriving belongs to the current view and orientation. [Bugs 2026-11-24: a
      frame moved during the zoom prescan made the next click zoom out; zooming or
      Rot/Flip during a prescan garbled the display.]
  - **The displayed percentage is not a chosen level.** It is computed as
    `zoom % = 100 × (displayed size in screen pixels) / (frame size in output pixels at the current scan resolution)` [V by measurement]:
    - The 56.05 mm frame at 300 ppi is 662 output px. At 157% it shows ~1,035 screen px
      (expected 1,040). In the overview at 38% it shows ~248 px (expected 251).
    - Changing the Scan Dimensions resolution changes the percentage in inverse
      proportion, with the view unchanged. At 2400 ppi (8× of 300) the same views read 5%
      and 20% (38/8 = 4.75, 157/8 = 19.6). So it tells the user how the preview relates
      to the final file's pixels, i.e. "100%" means one screen pixel per output pixel.
  - **Rounding:** shown as an integer percent, rounded to nearest [I].
  - **Screen pixels:** whether it counts physical or logical (DPI-scaled) pixels is not
    yet known.
  - The small triangle beside the percentage is decorative and does nothing [V].
  - The View ▸ Zoom In/Out menu items (Ctrl++ / Ctrl+-) step the same view; Zoom Out is
    disabled at the overview [V].
- **Preview manager and cache:**
  - The last prescan per mode is cached as `Prev<mode>(<scanner>).psd` plus `.xml` in the
    user data folder.
  - A cache of downscaled preview bitmaps holds the processed
    stages.
- **Preview 1:1 / HQ**: a full-resolution scan of a small region.
  - It is needed by filters that only make sense at full resolution: Software dust removal, descreening,
    Grain reduction.
  - Some filters can ask for an automatic 1:1 prescan (`WantAutomaticPrescan100_<filter>`).
- **Mouse interaction** covers:
  - moving, resizing, rotating and flipping frames, and opening new ones;
  - drawing masks (freehand, polygon, path) and moving them;
  - clone-tool stamping;
  - marking and erasing defects for infrared dust removal, software dust removal and AI dust removal;
  - densitometer points (select, move, fix);
  - positioning and resizing the IT8 target;
  - zoom rectangles;
  - moving the 1:1 preview.

### 2.3 Frames [V]

- **Scan frames** hold the area, resolution, scale and all per-frame
  filter settings.
- **Actions:** new, duplicate, delete, delete all, reset all, maximise, move to centre, and
  "copy settings to all frames".
- **Frame sets** can be saved and loaded (`FrameSaveSet…`, `FrameNewSet…`), including into
  the Job Manager. They are stored as XML.
- **Frame finding** (automatic detection of film frames):
  - holder-based: filmstrip, single filmstrip, 110 filmstrip, slide, medium format
    6×4.5/6×6/6×7, 4×5 sheet;
  - free (holder-less) detection;
  - ADF and HDR-file variants;
  - an analysis window for tuning.

  The detection algorithm is specified in `frame-finding.md` (pitch fitting still open).

### 2.4 Focus [V]

- **Modes:** auto focus at the centre, at the optimal position, or at a user-defined
  position; fixed value; none.
- `NeutralFocus` resets it.
- A focus preview dialog shows the result.
- The protocol side is in the Epson protocol spec.

### 2.5 Automatics and quick tools [V]

- **Auto-adjust presets** (scene types; vendor tunings, names only): Standard, Landscape,
  Portrait, Night, Snow, Evening, Gold, Skin, Technic, Document, Newspaper, Passport.
  `AutoReset` returns to neutral.
- **Color cast tools:** `AutoCCR` (color-cast removal), `RedCCR`, and `AutoLcast` /
  `AutoScast` / `AutoLScast` (light, shadow and combined cast).
- **Manual pipettes:** black, mid and white point.
- The **densitometer** shows input→output values at up to N fixed points.
- **Histogram and gradation panels:** see the tone spec.

### 2.6 Scan and batch [V]

- `ScanStart` scans the active frame; `ScanStartBatch` scans all frames.
- `Eject` (for film scanners) and `LightOff`.
- Output naming and format come from the save dialog (`SaveFrameFormat`) and the file
  output spec.

## 4. Densitometer

### 4.2 Settings and points [V]/[I]

- **Settings:** `DensitometerRadius` (validated; out-of-range values reset to the default),
  `DensitometerColorMode`, `DensitometerUnit`, and `DensitometerVisualizeHistograms`.
- **Points:** in densitometer mode, a click in the preview sets or removes a point. Points
  can be moved and **fixed**. Fixed points are stored per scan frame
  (`FixedDensitometerList`) and can be deleted one at a time or all at once. The dialog shows
  the point count. Clicks can also set a point as the black point or the white point.
- **Display:** for each point, the mean over a window of the given radius, before and
  after the adjustments (input → output). Where the two values come from is in §4.2b. It is shown in the chosen color mode
  (RGB, CMYK, Lab, …) and unit (levels or percent), optionally with small histograms.
- **Neutral pipette ("MidPip"):** sets neutral points. Optionally, a fixed target
  brightness (`MidPipFixedDestination`) replaces the clicked pixel's brightness; without it,
  the original brightness is kept. These feed the Gradation neutral-point list (tone spec
  §2.5).

### 4.2a Extreme-point buttons: show and set black / white point

Two Show buttons mark the frame's darkest or lightest point while they are held; nothing
changes in the image or the settings. Two Set buttons act on the same points (§5a). The
points come from the rendered (after) image.

**Ours [design, 2026-11-21].**
- The two Show buttons move to the right end of a status bar under the preview. The
  Densitometer is removed; see §5a.
- The darkest and lightest points are the minimum and maximum of the processed preview's
  luminance inside the active frame. The same Radius average as the loupe is used so that
  single noise pixels do not win, and ties go to the first pixel in reading order. [our
  choice]
- While a Show button is held, the preview draws a marker there.

### 4.2b Densitometer readings: where "before" and "after" come from [V unless marked]


- **Two values per point.** Each densitometer point holds an input pixel and an output
  pixel, each 16 bits per channel. A flag marks the pair as valid. Both are sent together
  to the Densitometer widget and to the Input Histogram. The histogram can mark the input
  value on its curve ("Show Densitometer in Histograms").
- **Before (input).** This is read from the active frame's processed chain, at the output of
  the first stage found in this order:
  1. color-to-grey (only present for grey output);
  2. input color management (scanner profile → working space);
  3. gamma (positives);
  4. negative inversion;
  5. otherwise, a fallback stage (not identified).

  In the usual chains, input color management is present. So for a negative the "before"
  value is the inverted, dust-cleaned pixel in the working space, and for a positive it is
  the pixel after the input gamma. Both are taken **before** gradation, the histogram
  levels, curves, Picture settings, saturation, selective color and sharpening. It is
  never the raw scanner value.
- **After (output).** This is read from the rendered preview bitmap, which carries every
  adjustment.
- **Averaging.** Both values are the mean over a square window around the point. Its size
  comes from the Densitometer Radius setting. The two bitmaps are at different scales, so
  the point is mapped into each bitmap separately, with rounding half away from zero. [I:
  whether the window's upper edge is inclusive, which decides between 2r and 2r − 1 pixels
  across, was not settled.]
- **Same source as the Input Histogram.** The Input Histogram, the automatic levels and the
  frame's darkest and lightest points (§4.2a) are computed from the frame's
  "working-space" image. That image is the input color management output for positives;
  for negatives it is the negative inversion output. The black and white point
  densitometers store their input values from it.

**Ours.**
- The Loupe's "before" reading and its left swatch now come from the whole preview after
  the active frame's tone input. That is negative inversion for negatives, or gamma for
  positives. The user's tone, color and sharpening adjustments are not applied.
- Before 2026-11-22 they showed the raw scan pixel, which for a negative is the orange,
  unconverted value.
- [I] Two differences from the reference software remain. We do not apply input color management at
  this point, and we leave out dust removal so that hovering stays fast. Neither changes
  the reading except on a dust speck or with an input profile far from the working space.
- The "after" reading and the right swatch are unchanged: the processed preview.
- The image is cached per source and tone-input settings, like the Input Histogram.
- Since 2026-11-28 the "before" image is built from the downscaled UI copy of the preview,
  so hovering stays fast on large files (45 MP). Its pixels are larger than the "after"
  image's.
- **Radius window (ours).** Radius r counts pixels of the "after" image: its window is
  (2r + 1) × (2r + 1) of those pixels around the point. The "before" window covers the
  **same area of the picture**: the "after" window's corners are mapped into the "before"
  image (through the view's rotation and flips), and the "before" pixels whose centres
  fall inside are averaged. If none does, the "before" pixel under the point is used.
  Both readings therefore describe the same patch of film. [I] the reference software maps only
  the point into each bitmap; whether its window is the same pixel count in both (and so
  a different area) was not settled.

## 5. Rust UI plan [I]

- **Minimum viable app:** scanner selection, original/mode, prescan with zoom, one or more
  frames, film type (pos/neg/Kodachrome), the filter panels already specified, scan, and
  save. Plus a CLI that runs the same pipeline from a settings file.
- **Next:** frame finding, focus UI, densitometer, masks, batch/job queue, sessions.
- **Later or optional:** archive browser, IT8 calibration UI, printing and PDF, sharing.
- Guided mode can be rebuilt as data-driven "recipes".

### 5a. Densitometer redistributed: status bar and Loupe [design, user 2026-11-21]

**Removed (user, 2026-11-22):** the fixed measurement points (up to four pinned points,
and the Pin and Clear buttons) are not part of our application; Set black / white point
stays, with the new meaning given above. Neither are the Gradation, Global Color Correction and
Selective Color Correction tools: their panels, menu items, toolbar buttons and shortcuts
(Ctrl+G, Ctrl+B, Ctrl+E) are gone, and so is Info ▸ Show Curves. The tone filter itself
stays, because the Histogram levels, the Histogram midtone, the neutral pipette and the
automatics run through it (tone spec §2). Presets and frame sets saved with those tools
in their stack still load; the removed tools are dropped.

Our layout departs from the reference software here on the user's instruction. The Densitometer panel
is removed, and its functions move to two places:

- **Status bar** (new; under the preview, across its width):
  - left: the cursor position as **X, Y** (in that order; the reference software shows y then x), with
    the **Unit** selector beside it, under the title **Position** (approved by the user
    2026-12-30);
  - right: the icons for the **Black point** and the **White point**, each group under its
    title with a press-and-hold **Show** button (§4.2a) and then a **Set** button, followed by
    the **Film base** group (negative spec §5.4b). The grouping by point is ours, approved by
    the user 2026-12-30; Show came first for both points before. A title is dimmed when its
    buttons cannot be used. In our application the Set
    buttons do not place a measurement point. They are for overriding the automatic point
    when it is wrong (a scratch read as the lightest pixel, for example): a Set button
    arms the Histogram's Shadow (Highlight) pipette and turns the Loupe on; the next click
    on the preview sets the Shadow (Highlight) levels from the pixel clicked, exactly as
    that pipette does (automatics off, Histogram opened if needed). Clicking the armed
    button again, Esc or a right-click cancels [design, user 2026-11-22].
- **Loupe** (new tool):
  - its button sits at the bottom of the left tool strip, above the Touchscreen button;
  - it is embedded in the lower-left corner of the preview area, flush against the tool
    strip and the status bar, in the panel colors and with a fixed size. It is not a
    floating window, and it does not stretch across the window like a bar;
  - it shows the magnified loupe, and on its right the R, G, B and K readings (before →
    after, as the Densitometer had them; one fixed-width line per channel so the columns
    line up), the before / after swatches and the **Radius** selector. The Densitometer's
    Point selector (Mouse / Point n) is dropped: the readings always follow the cursor.
- **Sharpening** reuses the same Loupe, and so do IR Dust and Software Dust. While one of
    their panels is expanded, the Loupe is switched on (if it was off) and enlarged to
    260 px at the Loupe zoom (Preferences ▸ Loupe zoom). Sharpening no longer draws a
    loupe of its own.
  - The enlarged Loupe shows the readings and swatches but not Radius; it is for looking,
    not measuring.
  - Its header has two buttons. **×** collapses those tool panels and closes the Loupe.
    The **measuring-Loupe** button (a circle with a crosshair) collapses them and goes
    back to the normal Loupe.
  - The normal Loupe's header has an **Expand** button (two arrows pointing out to opposite
    corners) beside its **×**. It enlarges the Loupe in the same way without opening a
    tool; the measuring-Loupe button returns it to normal size. Closing the Loupe drops
    the enlargement.
- **Radius** starts at 1 Pixel each session; it is not saved.
- **Show black / white point** buttons sense a drag rather than a click, so they stay
    pressed for as long as they are held. With a click sense, egui releases a press after
    its click window (0.8 s), and the mark vanished after about a second.
- Pressing a **Show** or **Set** black / white point button centres the Loupe and its
    readings on that point (our addition). They stay there until the pointer next moves
    over the preview.

### 5b. Input Histogram for grey depths [user report, 2026-11-22; I]

For the grey depths (16 Bit, 16→8 Bit, 16 Bit RAW) the Input Histogram shows one grey
histogram and no channel buttons. The reference software shows a single histogram there; ours had shown
the color channel buttons. The shadow, midtone and highlight handles and the typed values
then set all three internal channels together, which hold the same grey values.

### 5c. Navigator: pick a frame [user report, 2026-11-22; I]

- The Navigator fills the panel's width, up to 320 px tall. It shows the whole preview
  with an outline for every frame (the active one in the selection blue) and the current
  zoomed view as a yellow rectangle.
- Clicking inside a frame makes it the active frame and shows its zoomed view, as
  the reference software does. Where frames overlap, the smallest one under the pointer is taken.
  Clicking the frame that is already shown zoomed does nothing.
- Clicking outside every frame zooms in or out, as the tool-strip Zoom button does.
- While a zoom prescan runs, a frame click only shows a status message.

### 5d. Input Histogram off for RAW scans [user report, 2026-11-22]

The reference software disables the Histogram entirely and hides it for RAW scans (user observation).
ScannerCraft does the same.
- **Which frames count as RAW:** the active frame is RAW when it has a RAW depth (48 Bit
  RAW, 48 Bit RAW + IR, 16 Bit RAW) and a file type that can hold RAW data. For these
  frames no image processing runs.
- **The panel:** the Input Histogram panel is hidden. It stays in the frame's tool list and
  comes back when the frame is no longer RAW.
- **Toolbar and menu:** the Histogram toolbar button is greyed out, icon and text, and
  cannot be clicked; its tooltip says it is not available for RAW scans. Edit ▸ Histogram
  is greyed out too.
- **Other ways in:** opening it any other way, such as a shortcut, only shows a status
  message.

### 5e. Touchscreen Mode [design, user 2026-11-21 / 2026-11-22; I]

Our addition (the reference software has no such mode). It was called Tablet Mode before.

- **Turning it on and off:** the **Touch** button at the very bottom of the left tool
  strip (the Loupe button sits above it), or Preferences ▸ Touchscreen Mode. The setting is
  saved with the preferences and survives a restart; preferences written under the old
  name keep their value.
- **What it does:** the whole interface is drawn at a zoom factor of **1.3** [our choice]:
  menus, toolbar, tool strip, panels, dialogs, the Loupe, the preview status bar, number
  boxes, checkboxes and arrows all grow by the same amount, so no fixed-size control is
  left small. On top of that, controls get a little more room: minimum control height
  22 points (18 otherwise), 5 points between rows (3), button padding 6 × 3 points
  (4 × 1). The Input Histogram's level triangles accept a touch up to 14 points from
  their tip (10 otherwise).
- **Small controls get a touch size on top of the zoom** (found in the review with the
  mode on): checkbox and radio boxes 18 points (14 otherwise, inner mark 11 / 8); the
  small icon buttons (Loupe header, panel headers) 24 points square (18); the icon
  toggles (status bar Show / Set / film base, Histogram pipettes, Portrait / Landscape)
  28 × 26 points (22 × 20); the Job Manager's up / down arrows at least 26 × 22 points. Compact text buttons (the Job
  Manager's All, None and Batch Scan, the Clear / Undo Last buttons of the retouch and
  dust tools, the profile editor buttons) are drawn at normal button height.
- **The preview stays sharp:** prescans and zoom previews are requested at the
  resolution of the screen's physical pixels, which already includes the zoom factor
  (ui spec §2.2), so enlarging the interface does not soften the image. The preview area
  itself gets smaller by the space the larger controls take.
- **Keyboard zoom:** the interface zoom is fixed by the mode; Ctrl + / Ctrl − remain the
  preview zoom shortcuts.

### 5f. Dust brush for IR Dust and Software Dust [design, user 2026-11-22]

Each dust tool has one painted mask, the **dust brush**, with a mode. It replaces
Software Dust's earlier Ignore Brush (whose stamps are not carried over).

- **Modes:** **Clean here**: look for dust and scratches only in the painted areas;
  **Ignore here**: look everywhere except the painted areas. Defaults: Clean here for
  Software Dust, Ignore here for IR Dust. With nothing painted the tool works on the whole
  frame, as it did before the brush existed.
- **Panel row:** Brush (mode drop-down), **Edit Mask** (toggle), and **Clear** when
  something is painted. While Edit Mask is on: **Brush size** and **Erase** (toggle).
  Brush size is the brush diameter in pixels of the scan at the current output
  resolution, on a linear slider with a number box: from **1 px** up to 16 % of the
  frame's shorter side (radius 8 %). It is stored as the radius in percent of the frame's
  shorter side (default 4 %), so a painted mask stays in place at any resolution. IR Dust's earlier
  Rectangle / Ellipse mask row is now labelled **Region** with **Edit Region**, so Edit
  Mask always means the brush.
- **Painting:** click or drag on the active frame. Along a drag, stamps are laid on the
  straight line between successive pointer positions, 0.35 × the brush radius apart (on
  screen), so a fast stroke stays continuous; points off the frame are skipped. Erase, or Alt held while dragging, removes paint. Esc or a
  right-click ends editing; so does turning the tool off.
- **Overlay:** only while Edit Mask is on. The painted area is drawn as one merged shape
  (no darker overlaps) at 25 % opacity: **green** for Clean here, **red** for Ignore here.
  The brush outline follows the pointer (white while erasing). While editing, the
  **Loupe** shows the painted mask too, drawn the same way at the Loupe's magnification,
  and the brush outline at the pointer whenever the whole brush fits inside the view.
- **Storage:** per frame, in presets and frame sets: mode, size and the stamps in order
  (frame-local centre, radius as a fraction of the shorter side, erase flag).

### 5g. Opened-file mode [design, user 2026-11-29; ours]

When an image file is opened (Image ▸ Open…) instead of prescanned, the scan controls that
need the scanner make no sense. The app tells three states apart:

- **Scanner** (a prescan, or nothing loaded yet): every control as described above.
- **File**: an ordinary opened image.
- **Full-bed file**: an opened file that holds the whole scan area of a holder, saved to
  cut the frames from later (usually at 48 Bit RAW or 48 Bit RAW + IR). It is recognised
  on load by its full-bed marker, or failing that by its size (output spec §5g).

| Control | File | Full-bed file |
|---|---|---|
| **Scan** (toolbar, Image menu, Ctrl+S) | labelled **Save**; saves the active frame from the file | **Save** |
| **Batch Scan** (toolbar, Image menu, Job Manager, Ctrl+Alt+S) | hidden; the shortcut only shows a status message | labelled **Batch Save**; saves each queued frame from the file |
| **Exp. Merge** (tool strip, Tools ▸ Scanner) | hidden; the tool does not apply | hidden |
| **Transparency** (the Scanmode drop-down button, Image ▸ Scanmode) | hidden | hidden; the holder is set from the file |
| **Frame** (drop-down button, Frame menu) | hidden | kept |
| **Scan Dimensions** panel | titled **Image Dimensions**; see below | the same |
| **Navigator** panel | hidden | kept |

The four drop-down buttons above the panels share the row's width among those shown.

On a file, the toolbar's **Save** and **Batch Save** buttons get their own icons instead of
the play-arrow Scan icons: a page with a folded top-right corner, cut away at the lower
right where an arrow points down onto a short tray line; for Batch Save, a second page
shows behind, up and to the left. Both are our own drawings, in the spirit of a common
"save file" symbol (`icons.rs`, `Icon::Save` / `Icon::BatchSave`). [user 2026-11-29]

**Image Dimensions.** Name, file type, Second File, Quality, Path, Format and Aspect stay
as in Scan Dimensions (Save needs them, and Format / Aspect size the frame). The
resolution **Preset** and **Res.** rows are replaced by read-only text, and Expert
Settings is not shown (an opened file is saved at its own resolution, Zoom % 100):

| Row | Shows |
|---|---|
| Image | the image's pixel size as displayed (after Rot/Flip), `W × H px` |
| Resolution | the file's resolution, in ppi (or ppcm when that unit was chosen) |
| Size | the physical size at that resolution, in the panel's unit (mm, cm or inch; mm when the unit is pixel) |
| Output | the active frame as it will be saved, `W × H px` and its file size (estimated when compressed), as the Res. row shows it for a scan |

The panel's Reset leaves the resolution alone on an opened file.

**On opening any file** (in addition to §2 and output spec §5f): the output resolution is
set to the file's and Zoom % to 100.

**On opening a full-bed file**, it stands in for a prescan of its holder:
- The holder (Scanmode) is set to the area the file covers. With the marker, Rot/Flip is
  set to the turn recorded in it, and the image is turned back into the scanner's
  orientation first, so the screen shows it as it was saved and frames are found as on a
  prescan. Without the marker (recognised by size) the image is used as stored and Rot/Flip
  is left as it was.
- The frames are found straight away, as after a prescan (frames spec §1). A large file
  is searched on a working copy at 300 ppi (at most 4096 px on the long side); the frames
  found are mapped back onto the file.
- 48 Bit RAW and 48 Bit RAW + IR stay available, so the frames cut from the file can be
  saved uninverted (the infrared plane comes from the file's `_ir.tif` sibling or its own
  infrared directory). On an ordinary file they are greyed out, as before.
- **Batch Save** writes into the same Output folder, with the same naming, numbering,
  subfolder option and second format as Batch Scan (Batch Export dialog unchanged).
- Status texts say "Save" / "Batch save" instead of "Scan" / "Batch scan".
- Aspect **As Shot** keeps each frame's own aspect, as on a prescan (Format/Aspect,
  frame resizing and Auto Fit alike). On an ordinary file As Shot is the image's own
  aspect. [verified 2026-11-29: using the whole bed's aspect made Auto Fit narrow a 35 mm
  frame to the holder's tall shape.]

**Preview size of an opened file.** An opened file is previewed 1:1 up to 50 million
pixels (a 45 MP camera RAW still is). A full-bed file is previewed like a prescan of its
holder, on a copy with the long side at 1400 px; any other larger file on a copy of
50 million pixels. Zooming a frame crops from the full file, and Save and Batch Save
read the full file. On a reduced preview the detail tools (dust removal, sharpening,
grain reduction) run only in the zoomed view, as on a prescan. [verified 2026-11-29:
a 1:1 preview of a 14160 × 23280 px full-bed file at 2400 ppi asked the GPU for several
2.6 GB textures and stopped the app with an out-of-memory error; the 50 MP cap is ours.]

**Implementation:** `SourceKind` in `app.rs` (`source_kind`, `scan_label`, `batch_label`,
`batch_offered`); the panels in `app/panels.rs` (`left_column`, `image_dimension_rows`);
the load handling in the `Msg::Loaded` handler; recognition in `worker::load`.

## 6. Open questions

- **Q1.** Moved to `frame-finding.md` (Q1–Q4 there).
- **Q3.** Partly resolved (§4.2): the densitometer settings and per-frame point list are
  known. Still open: any maximum point count, and the exact averaging window for a given
  radius. **Ours decided:** one reading at a time (no point list); the Radius r averages a
  (2r + 1)² square of "after" pixels, clipped at the image edge (§4.2b). *The reference software's
  limits: open for full coverage.*
- **Q5.** Opened-file mode (§5g): a full-bed file recognised by size alone whose width and
  height are swapped was saved turned, but the direction is unknown, so it is used as
  stored and frame finding may not recognise the holder. Should the user be asked which
  way it was turned? *Ours, open.*

## 7. Errors, crashes and closing (ours, 2026-12-29)

The user must never lose work or see the app stop without a reason.

- **Errors [V].** A failed prescan, scan, save or preview ends in the status line as
  "Error: …", drawn in a red text color (255, 138, 128) and not as weak text, and in the log.
  Each cause is named once. The app stays usable. A Batch Scan or Batch Save stops at the first frame that fails; its error starts
  with how many files were saved before it and where. Those files stay.
- **Program faults [V].** Each task and each preview runs guarded: a panic becomes the same
  kind of error, the preview cache is emptied, and the next task runs normally. Only a fault
  in the window code itself, or running out of memory, ends the app. Sizes read from files
  are therefore checked before memory is asked for (file input spec §3.0).
- **Start-up failure [V].** When the window or the graphics device cannot be created, a
  message box says so and names the log file. [I] Seen in code only; no machine here fails.
- **Closing during work [V].** Closing the window while a prescan, scan or save runs asks:
  "ScannerCraft is still working", with **Keep Working** and **Stop and Quit**. Stop and Quit
  cancels the task as Cancel does and closes when it has ended; closing the window again
  after that quits at once, so a scanner that no longer answers cannot hold it open. Opening
  a file is not asked about: nothing is lost.
- **Log file [V].** `ScannerCraft.log` in the settings folder, at most 8 MiB
  a run; the previous run's file is kept as `ScannerCraft.prev.log`. It holds the version and
  system, our own messages, warnings from the graphics libraries, and every panic with its
  backtrace. It can contain names of
  files the user opened and is never sent anywhere. Help ▸ About ▸ **Show Log File** selects
  it in the system's file manager. `--debug` also shows the log in the app, as before.
- **Unreadable user files [V].** Preferences and the custom film and slide profile databases
  that cannot be read are copied to `<name>.bad` before defaults are used, so the next save
  does not destroy them.
