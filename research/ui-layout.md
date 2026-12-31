# Spec: menus, panels and dialog layouts

**Status:** the layout the `gui` crate follows. §4a lists what is implemented and where our
layout differs.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 2. Main window menu bar [V]

**Menu bar order:** **Image · Edit · View · Frame · Tools · Window · Help**.
- "Frame" is the frame tool-button's menu, inserted into the menu bar before Tools.
- On macOS the usual application-menu roles are switched off (`menuRole = NoRole`), so the
  same order applies on every platform.

Below, ⟂ marks a separator and *(…)* marks a conditional item. Item order and separators are [V]; the meaning of each condition is [I] unless stated.

### Image
- Prescan
- Scan
- Batch Scan *(conditional [I]: when the scanner supports batch scanning)*
- ⟂
- Job Manager *(conditional on a preference)*, ⟂
- Cancel
- ⟂
- Share
- ⟂
- Print
- ⟂
- **Scanmode ▸**: Reflective / Transparency / Reflective 3D / … (the scan-mode button's
  list). In HDR (file) mode this is replaced by **Recent ▸**, the last 5 files, followed by ⟂.
- **Image Type ▸**: Positive (Ctrl+1) / Kodachrome (Ctrl+2) / Negative (Ctrl+3) (the
  image-type button's list; order and shortcuts observed, §3a)
- **Color Depth ▸**: 48 Bit, 48→24 Bit, 16 Bit, 16→8 Bit, 16→1 Bit, 48 Bit HDR, 16 Bit HDR,
  64 Bit RAW + IR, 32 Bit RAW + IR (the color-mode button's list; entries depend on the scanner)
- **Rot/Flip ▸**: Rotate counterclockwise, Rotate clockwise, Flip horizontally, Flip
  vertically
- ⟂
- Quit

### Edit
- Undo, Redo (shortcuts: the platform Undo/Redo keys)
- ⟂
- **Auto Adjust ▸**: the automatics types (Auto, Auto CCR, Landscape, Portrait, Snow,
  Evening, Gold, Night, Skin, Technic, Newspaper, Highlight Cast, Shadow Cast, Highlight and
  Shadow Cast, …)
- **Pipette ▸**: White Point, Neutral Point, Black Point, Reset Auto
- ⟂
- Histogram
- Gradation
- Global CC
- Selective CC
- ⟂
- Preferences

### View
- **Zoom ▸** (zoom levels; filled at run time)
- ⟂
- SoftProof *(if color management with soft proof is enabled; checkable)*
- Show Masks

### Frame
The frame tool-button menu. It holds frame-set actions:
- Frame set ▸ (Load / Delete / Save set of frames)
- Jobs ▸ (Load / Delete job; Delete all jobs)
- Frame format ▸ (Load / Delete; sizes shown as `W'' x H''`, `W cm x H cm`, `mm`, `pp`,
  `pt` or `px`)
- frame operations (New Frame, Duplicate, Delete Active, Delete All, Find Frames, Copy
  settings to all frames, …)

### Tools
- **Filters ▸**:
  - Shadow recovery *(conditional on a preference)*
  - Grain reduction (one of two variants, by build/licence)
  - Clone *(conditional [I]: HDR (file) mode with a specific image type)*
  - USM
  - Descreen
- **Scanner ▸**:
  - Infrared dust removal
  - Software dust removal
  - AI.Software dust removal *(if AI support is available)*
  - ME (multi-exposure) *(if supported)*
  - ⟂
  - IT8 calibration *(if the scanner supports it)*: Standard Calibration / Advanced
    Calibration / Advanced 3-Slide Calibration
  - Printer calibration *(if available; disabled with an explanatory tooltip unless in
    reflective mode)*
- In HDR (file) mode, the Filters and Scanner submenus collapse into one flat list.
- Calibrate lamp *(for certain scanner models; relabelled "Calibrate CCD..." for some)*
- ⟂
- Manage IPTC Presets
- AI Support *(not in HDR mode)*

### Window
- All Windows Visible
- All Windows To Dock
- Expand Floating Windows
- Collapse Floating Windows
- Expand Dock Windows
- Collapse Dock Windows
- Collect Floating Windows

### Help
- About
- Documentation
- Shortcuts
- Movies
- ⟂
- Support (website link)
- Request online support
- Website
- Upgrade
- Check for updates
- ⟂
- Info

## 3a. Main window [V]

### Main window regions (left to right)
| Region | Width (at 2077 px window) | Contents |
|---|---|---|
| Left tool column | ~370 px | Top: Guided mode logo button + product name. Then a row of four large icon buttons with drop-down menus: **Holder**, **Negative** (image type), **48 → 24 Bit** (color depth), **Frame**; each button's caption shows the current choice. Below: a vertically scrolling stack of collapsible panels. Pinned at the bottom (outside the scroll area): **Scanner Status** (thumbnail + progress bar + percent) |
| Narrow vertical tool strip | ~50 px | Icon-over-label buttons, top to bottom: **Info**, zoom (shows "38%" with a small drop-down triangle), **Rot/Flip**, **Pipette**, ⟂, **USM**, **infrared dust removal**, **software dust removal**, **shadow recovery**, **grain reduction**, **ME**, ⟂, **PDF**, **Print** |
| Top toolbar (above preview) | full width | Icon-over-label buttons: **Prescan**, **Auto**, **Histogram**, **Gradation**, **Global CC**, **Selective CC**, **Scan**, **Batch Scan**; far right: **Share** |
| Preview area | remainder | Dark grey canvas; the prescan shown on a white page; frames drawn as rectangles (active frame red, others white) with a frame number in the lower-left corner |
| Status bar | full width | zoom percent, "Input Profile:" with the profile name in a read-only field, and an info icon |

- Menu bar observed: **Image · Edit · View · Frame · Tools · Window · Help** (matches §2).
- Window title: product name + scanner model ("… Epson Perfection V800/V850 / GT-X980").

- **Tool-strip context menu [V]:** right-clicking any tool-strip button, or the empty area
  below them, opens: Normal icon size · Medium icon size · Small icon size · ⟂ · Text is
  visible · Text is not visible. The two groups are each exclusive (check marks). Defaults:
  Normal icon size, Text is visible. The choice persists across restarts [V]; the storage key
  is not yet identified [I: the preferences file]. The top toolbar has no context menu:
  right-clicking it does nothing [V].
- **Storage of the tool-strip choice [V]:** the options file keys
  `FilterToolbarGraphicsItemSize` (0 = normal) and `FilterToolbarTextVisibility`
  (TRUE/FALSE).
- **Zoom button triangle [V]:** the small triangle beside the zoom percentage is decorative;
  clicking it does nothing.

### Panel stack (the docked tool panels)
- Each panel has a header row: ▼/▶ collapse triangle, panel icon, title, and at the right a
  "pop out to floating window" button (⇥). Filter panels that can be switched on/off also
  carry an **enable checkbox** (☑) and a **reset/close** (⊗) button left of ⇥.
- Default order observed: **Scan Dimensions**, **Densitometer**, **Navigator**, **negative conversion**
  (negative conversion; only in Negative mode), **Picture settings**, then the panels opened
  from the tool strip (e.g. **Unsharp Masking**, **infrared dust removal - Dust and Scratch Removal**,
  **Input Histogram**), appended in the order opened.
- Open-from-strip panels get a highlighted (mauve) header when collapsed and active.
- Most panels end with a bottom-right row of three round buttons: **?** (help), **▶**
  (tutorial movie), **↻** (reset). Scan Dimensions also has a **•••** button at bottom-left.
- When all panels are collapsed, they stack as header rows at the top; Scanner Status stays
  at the bottom.

### Panel contents observed
- **Scan Dimensions:** Name [text] [file type combo "TIFF"] [Opt. button]; Path [text]
  [folder button]; Format [combo "Custom"] [portrait] [landscape] buttons; Preset [combo
  "Photo Quality (300 ppi)"] [value 300] [unit combo "ppi"]; **Res.** slider with value
  ("300ppi") and file size ("1 MB"); a collapsible **Expert Settings** divider; grid with
  columns Input / Zoom / Output and rows Width / Height, plus a unit combo ("mm").
- **Densitometer:** R, G, B rows each "before → after" (0–256 scale shown), a K row in
  percent, a before/after color swatch row; two sample-size toggle buttons and a pick
  button at right; a magnified loupe box with four small buttons to its left and the cursor
  coordinates (y, x) below; **Unit** (inch), **Radius** (1 Pixel), **Point** (Mouse) combos.
- **Negative conversion:** Vendor, Type, ISO/ASA combos; **CCR** and **Auto** checkboxes on one row;
  **Exposure** slider (0.0) and **Tolerance** slider (16), each with a value box.
- **Picture settings:** Midtone [**N** / **L** toggle: normal or logarithmic midtone curve] slider, Contrast slider, Saturation [**A** / **C** toggle: adaptive or classic saturation, slider −50…+150]
  slider, each with a value box (0). [V]
- **Unsharp Masking / infrared dust removal:** a three-way preview toggle (full view / **1:1** / **HQ**) with
  a settings button at right, an info line telling the user to choose 1:1 or HQ to preview.
  USM: **Presets** combo ("Auto Sharpness"), **Power** (105), **Radius** (1.5),
  **Threshold** (0) sliders. Infrared dust removal: **Mode** combo ("Correct"), **Automatic** checkbox,
  **Detection** slider (12), a **Mask** section with two tool buttons and a delete button,
  and a mask list area.
- **Input Histogram:** two tool buttons top-left, channel selector buttons (grey = all, R, G,
  B), a vertical slider at left, the histogram plot, a gradient bar with three triangular
  handles (shadow, midtone, highlight), fields **Shadow** (0), midtone with an **N** button,
  **Highlight** (255), a **Color Cast Removal** checkbox with slider (100), an automatic
  button bottom-left.

### Code-built menus observed (resolves part of Q1)
- **Holder (scan mode) menu** on the GT-X980: Reflective, Reflective 3D, Transparency:
  Holder, Transparency: Glass.
- **Image type menu:** Positive **Ctrl+1**, Kodachrome **Ctrl+2**, Negative **Ctrl+3**
  (this is the actual order; §2 listed it loosely). **Ours:** Positive Ctrl+1 and Negative
  Ctrl+3 only. Kodachrome is a film in our Slide Film panel (color adjust spec §3b), which
  also picks the Kodachrome infrared dust mode; Ctrl+2 is unused.
- **Color depth menu** (GT-X980): 48 → 24 Bit, 16 → 8 Bit, 16 → 1 Bit, ⟂, 48 Bit
  HDR RAW, 16 Bit HDR RAW, 64 Bit RAW + IR, 32 Bit RAW + IR, ⟂, Tutorial ▸. The "48 Bit" and
  "16 Bit" straight entries are absent in this edition, so the list depends on edition as
  well as scanner. **Ours:** the three gray depths end in "(B&W)" in the menus: 16 → 8 Bit
  (B&W), 16 Bit (B&W), 16 Bit RAW (B&W). The depth button and the status bar keep the short
  names.
- **Frame menu** (exact order):
  | Item | Shortcut |
  |---|---|
  | New Frame | |
  | Draw Frame | |
  | ⟂ | |
  | Duplicate | Ctrl+D |
  | Find Frames ▸ | |
  | Select next frame | Alt+Right |
  | Select previous frame | Alt+Left |
  | ⟂ | |
  | Delete Active | Ctrl+Backspace |
  | Delete All | Ctrl+Shift+Backspace |
  | Copy settings to all frames | |
  | Reset Frame | Ctrl+Shift+R |
  | Maximise active frame | Alt+A |
  | Flip orientation | Ctrl+R |

  The frame-set / job / frame-format submenus in §2 did not appear in this edition [I: they
  are edition- or preference-dependent].
- **Rot/Flip menu:** Rotate counterclockwise **Ctrl+7**, Rotate clockwise **Ctrl+9**, Flip
  horizontally **Ctrl+Shift+8**, Flip vertically **Ctrl+8**.
  - **Behaviour [HW, user report]:** the rotation and flip state is persistent; it stays
    set across scans and sessions.
  - It applies to the preview and the output.
  - It is the only thing that sets displayed orientation. The scanner itself delivers frames
    in whatever direction the film was loaded.
  - **Storage [V]:** per scan mode, as `PreviewFactor90` (quarter turns) plus
    `PreviewFlipH/V`. Frames also carry their own flip and rotation fields. See the
    frames/prescan spec §6.

### Full menu bar as observed, with shortcuts [V]

On macOS,
Ctrl is expected to map to ⌘ (Qt's standard behaviour) [I].

**Image:** Prescan Ctrl+Shift+S · Scan Ctrl+S · Batch Scan Ctrl+Alt+S · ⟂ · Cancel Ctrl+X ·
⟂ · Share · ⟂ · Print Ctrl+P · ⟂ · Scanmode ▸ · Image Type ▸ · Color Depth ▸ · Rot/Flip ▸ ·
⟂ · Quit Ctrl+Q, Alt+F4. (Job Manager is absent: preference off.)

**Edit:** Undo Ctrl+Z · Redo Ctrl+Y (both greyed when nothing to undo) · ⟂ · Auto Adjust ▸ ·
Pipette ▸ · ⟂ · Histogram Ctrl+Shift+H · Gradation Ctrl+G · Global CC Ctrl+B · Selective CC
Ctrl+E · ⟂ · Preferences Ctrl+,
- **Auto Adjust ▸** (each with a small icon): Auto Shift+A · Auto CCR Ctrl+Shift+A · Red
  CCR · Landscape · Portrait · Snow · Night · Evening · Gold · Technic · Skin · Document ·
  Newspaper · Highlight and Shadow Cast · Highlight Cast · Shadow Cast · Reset Auto
  Ctrl+Alt+A. (No separators.)
- **Pipette ▸:** White Point · Neutral Point Ctrl+N · Black Point · Reset Auto Ctrl+Alt+A.

**View:** Zoom ▸ · Show Masks Ctrl+M (checkable; checked by default). SoftProof absent
(color management soft proof off).
- **Zoom ▸:** Zoom In Ctrl++ · Zoom Out Ctrl+- (greyed at the minimum). There are no fixed
  zoom levels anywhere. The tool-strip zoom button toggles between the whole scan area and
  the active frame, with a zoom prescan, and its percentage is computed against the output
  resolution. See `ui.md` §2.2 [V].

**Frame:** as in the table above.
- **Find Frames ▸:** Slide 35 x 23 mm holder Ctrl+Shift+F · Filmstrip 35 mm holder
  Ctrl+Alt+F · Slide 4 x 5 inch holder · Medium Format holder · ⟂ · All frames Ctrl+F ·
  Slide 35 mm · Filmstrip 35 mm · Medium Format 6 x 4.5 cm · Medium Format 6 x 6 cm · Medium
  Format 6 x 7 cm. The first group finds frames using the scanner's holder templates; the
  second searches free-placed originals of that size [I]. The holder entries depend on the
  scanner model.

**Tools:** Filters ▸ · Scanner ▸ · ⟂ · Manage IPTC Presets. (No lamp calibration, IT8 or AI
Support entries in this edition/scanner.)
- **Filters ▸:** Shadow recovery · grain reduction · USM Ctrl+U.
- **Scanner ▸:** Infrared dust removal · software dust removal · ME.

**Window:** All Windows Visible · All Windows To Dock · Expand Floating Windows · Collapse
Floating Windows · Expand Dock Windows · Collapse Dock Windows · Collect Floating Windows
(no shortcuts, no separators).

**Help:** About … · Documentation · Shortcuts · Movies ▸ · ⟂ · (vendor) Support · Request
online support · (vendor) Website · (vendor) Upgrade · ⟂ · Info Ctrl+I. "Check for updates"
is absent here. Our app: About, Documentation, Shortcuts, ⟂, Info; the vendor-service
entries are replaced or dropped.

**Shortcut summary** (all keys seen; no conflicts except that Reset Auto appears in both
Auto Adjust and Pipette with the same key, i.e. it is one action):

| Key | Action | Key | Action |
|---|---|---|---|
| Ctrl+Shift+S | Prescan | Ctrl+S | Scan |
| Ctrl+Alt+S | Batch Scan | Ctrl+X | Cancel |
| Ctrl+P | Print | Ctrl+Q / Alt+F4 | Quit |
| Ctrl+Z / Ctrl+Y | Undo / Redo | Ctrl+, | Preferences |
| Shift+A | Auto | Ctrl+Shift+A | Auto CCR |
| Ctrl+Alt+A | Reset Auto | Ctrl+N | Neutral Point pipette |
| Ctrl+Shift+H | Histogram | Ctrl+G | Gradation |
| Ctrl+B | Global CC | Ctrl+E | Selective CC |
| Ctrl+M | Show Masks | Ctrl++ / Ctrl+- | Zoom In / Out |
| Ctrl+1 / 2 / 3 | Positive / Kodachrome / Negative | Ctrl+7 / Ctrl+9 | Rotate CCW / CW |
| Ctrl+8 / Ctrl+Shift+8 | Flip vertically / horizontally | Ctrl+D | Duplicate frame |
| Alt+Right / Alt+Left | Next / previous frame | Ctrl+Backspace | Delete active frame |
| Ctrl+Shift+Backspace | Delete all frames | Ctrl+Shift+R | Reset frame |
| Alt+A | Maximise active frame | Ctrl+R | Flip frame orientation |
| Ctrl+F | Find all frames | Ctrl+Shift+F / Ctrl+Alt+F | Find frames: slide / filmstrip holder |
| Ctrl+U | USM | Ctrl+I | Info |

Note: Ctrl+X is Cancel (not Cut) and Ctrl+N is the neutral pipette (not New); keep these for
familiarity.

### Export dialog: full option lists [V]

From the dialog's layout:
- **File Format:** TIFF, JPEG, JPEG 2000, PSD, PDF, PDF Multi Page, HDR (shown as "HDR
  RAW" in one mode), RAW + IR (or "RAW + IR"), **Use Frame Format**.
- **Extra File fields** shown for some formats: **Size** (Original, Small (640 px), Medium
  (1280 px), Large (2560 px), Huge (5120 px), Custom with Longest Edge / Shortest Edge /
  Width / Height and "Max:"), **Quality** (Low … High, Lossless), **Bit Depth**,
  **Compression**.
- **IPTC:** None, Use Frame IPTC, Customized.
- **File Name:** Use File Name (only when the source is a file), Use Frame Name,
  Sequential, Sequential Advanced. Sequential shows a name field ("Untitled"), **Start
  Index**, an **Example** ("Untitled_1"); Sequential Advanced adds **Date Information**
  and a **Separator**. PDF Multi Page has no numbering.
- **Export To:** Pictures, Home, Desktop, Custom (with the folder button), and
  **Use Frame Path**; **Path** shows the result; **Put in Subfolder** is free text.

### Info window [V]

Info (tool strip, Ctrl+I) opens a text report of **every setting of the active frame**,
in sections: General (name, path, file format, scanner, scan resolution, width, height,
depth, color mode, HDR mode), Negative (vendor, type, exposure, CCR, Kodachrome mode),
Histogram (min/max/limits per channel, color cast removal), Gradation (base points per
channel, brightness, contrast, midtone, highlight, shadow per channel), Picture settings,
Selective color (layers 1–4, 6/12-color matrices), sharpening (power, radius,
threshold, oversharp, dark limit, sharp bright/dark), dust removal (infrared dust removal/software dust removal layers 1–4,
detection, defect size and type, correction mode), multi-exposure, descreening (raster,
auto-detected raster), color management (profiles input → internal → output/monitor,
rendering intent, embed profile, LittleCMS). Buttons: **Show Curves** (shows the
gradation curves beside the text), **Show CMY / Show RGB**, **Save** (the text),
**Close**; with curves shown, **Save Image** saves the curve picture.

### Export dialog (opened from Batch Scan)
Window title "… Export". Four titled group boxes, each a right-aligned label + combo:
**File** (File Format: "Use Frame Format"), **Info** (IPTC: "Use Frame IPTC"), **File
Naming** (File Name: "Use Frame Name"), **Export Location** (Export To: "Custom" + folder
button; Path: read-only; Put in Subfolder: text). Bottom row: tutorial ▶ button at left,
**Cancel** and **Export** at right.

**Ours [I]:** files always take their frame's Name (the reference software's "Use Frame Name"), so
File Name is read-only: it shows the queued frames' names (one, two, or "first … last
(count)", all of them on hover). A frame with an empty Name falls back to the app-wide
output name. [Bug 2026-11-22: the row was an editable box holding that fallback ("Image
1") while the frames were named Image 5–8, though the files were named correctly.]

## 4a. Implementation status (Rust `gui` crate) [I]

- **Toolkit:** egui/eframe 0.37 (pure Rust, the same code on Windows, macOS and Linux).
- **Implemented as in §3a:**
  - Menu bar Image · Edit · View · Frame · Tools · Window · Help with the observed order,
    labels and shortcuts. Our additions: Image ▸ Open… (Ctrl+O) for raw files.
  - Toolbar: Prescan, Auto, Histogram, Curves (our addition), Scan, Batch Scan. Gradation, Global CC and
    Selective CC are not offered (removed on the user's instruction, 2026-11-22; ui spec
    §5a), nor their menu items and shortcuts.
  - Left column: the four drop-down buttons (scan mode, image type, color depth, frame);
    the panel stack (Scan Dimensions, Navigator, Negative, Picture settings,
    then tool panels in the order opened, each with an enable checkbox and a close
    button); Scanner Status pinned at the bottom.
  - Tool strip: **Zoom In** and **Zoom Out** (two buttons, magnifiers with + and −; they
    replace the single zoom-percent toggle after user feedback, 2026-11-28; the percent is
    in their tooltips and the status bar). Zoom In fits the active frame and is greyed
    while the preview already shows that frame as it is; Zoom Out returns to the whole
    scan area and is greyed there. Then Rot/Flip, Compare, Auto Fit, then
    the tools; the **Loupe** button at the bottom (ui spec §5a). A tool button is highlighted while its panel is open; clicking it again
    turns the tool off and closes the panel (as the top toolbar does). A newly opened
    panel is expanded and scrolled into view. Its context menu has the icon-size and
    text-visible choices, which persist.
  - **Info** is a button in the Scan Dimensions header (our layout choice; the reference software
    has it at the top of the tool strip), next to the frame-set button (a film-strip icon)
    and Reset.
  - **B&W Mix** (color-to-grey) switches the frame's output to grey while it is on (16 Bit;
    16 → 8 Bit for JPEG), because the reference software's filter requires grey output (color spec
    §3), and restores the previous color depth when it is turned off. A color depth
    picked by hand while it is on is kept.
  - **Exposure Merge** has "Scan Exposure Merge Preview" (a long-exposure pass of the active
    frame's zoom area) and a "Ready" / "Not scanned yet" status, like IR Dust's "Scan Infrared
    Preview" with "Infrared ready" / "No infrared yet".
  - **Loupe** (replaces the Densitometer panel and the Sharpening panel's own loupe; ui spec
    §5a): embedded flush in the lower-left corner of the preview (fixed size, panel
    colors, separator lines on the sides facing the preview), with the magnified view on
    the left and R, G, B, K (before → after), the swatches and Radius on the right (no
    pinned measurement points; ui spec §5a). **One window, two views (2026-11-28):** the
    view is always 260 px; header buttons switch between **Measure** (11 magnified pixel
    cells across, Radius shown) and **Magnify** (smooth, at the Loupe zoom, Radius
    hidden). The choice persists (`prefs.ron` `loupe_magnify`).
    - **Lock:** a padlock button in the header, the `L` key (when no text box has focus),
      or a middle click on the preview locks the Loupe on its point; it then stops
      following the pointer and keeps measuring that point as settings change. `L` or the
      button releases it; closing the Loupe releases it too. Pointing at the header button
      would move an unlocked Loupe off the point, hence the key and the middle click.
    - **Detail tools:** when the first of Sharpening, IR Dust or Software Dust panels
      opens, the Loupe switches on in the Magnify view; when the last one closes, the Loupe
      goes back to how it was. Its ✕ closes it even then, without collapsing the tools,
      and it stays closed until those panels have all closed (user feedback 2026-11-28:
      the Loupe kept popping up). The Loupe zoom is Preferences ▸ Loupe zoom, 2–8×,
      default 3×. It magnifies the
    live preview relative to its size on screen, so zooming the preview zooms the Loupe
    at once (soft until the zoomed prescan arrives, then sharp at the same size). The
    preview is processed at preview resolution (USM spec §5), so zoom into a
    frame for the truest view.
  - **Preview status bar** under the preview: X and Y of the cursor or the selected point,
    with the Unit, under the title **Position**; at the right three groups of icons under small titles: **Black point**
    (Show, Set), **White point** (Show, Set) and **Film base** (Show, Pick, Auto). Show is
    pressed and held (ui spec §4.2a, §5a; negative spec §5.4b).
  - Job Manager rows, ↑/↓ and Next/Previous Frame are locked while a zoom prescan runs.
  - **Curves (our addition, 2026-11-28):** a top-toolbar button right of Histogram and
    Tools ▸ Filters ▸ Curves open the Curves panel; its layout and gestures are in the curves spec
    (`curves-tool.md` §2).
  - **Job Manager header:** a **Frame Naming** button (a tag icon) right of Batch Scan
    opens the Frame Naming fields of Preferences in a popup (our addition, 2026-11-28).
  - **Histogram look (2026-11-28):** the Input Histogram's plot and the Curves graph share
    one soft fill: each of 256 bins the mean of its five neighbours, over the largest,
    square-rooted (times the Input Histogram's height scale), as one filled area at 27 %
    opacity in grey 130 (all channels) or the channel's color, on grey 25. It replaced the
    per-level bars, at the user's choice after a mock-up.
  - **Input Histogram output overlay (§5b, our addition 2026-11-28):** a "Show output"
    check box (on by default) draws the histogram of the finished preview inside the
    active frame, after every tool, as a light line over the soft input fill. The Shadow / Midtone / Highlight handles still work on the
    input. Read from the CPU preview, or from the GPU display texture inside the frame's
    bounding box, every 2nd … n-th pixel (about 250 k samples), at most every 120 ms
    while the preview changes. Testers expected the histogram to move with Picture
    Settings.
  - **Secondary text contrast:** "weak" text (hints, the line under Scanner Status) is
    drawn at 85 % of the normal text color's alpha instead of egui's 60 % (same grey,
    more contrast; user feedback 2026-11-28).
  - Preview: dark canvas, image on a white page, active frame red and others white,
    numbered at the lower left. Drag outside a frame draws a new one (crosshair), drag
    inside moves it, edges and corners resize it.
  - Frame menu behaviour as verified: Reset Frame gives the 5 % margin; deleting the last
    frame leaves one covering the whole area.
  - Status bar: zoom percent (relative to the output resolution), Input Profile field.
- **Per-frame tools (frames/prescan spec §2.5):** each frame has its own tool stack and
  settings. A tool applies to a frame only while its panel is in that frame's stack and
  its checkbox is on; closing the panel removes it from the active frame only. The panel
  header has, from left to right at the right edge: reset to defaults (our icon: two
  arrows on a circle pointing at each other), the enable checkbox, close. The preview
  shows each frame's area processed with that frame's settings and the rest with the
  inversion alone; unchanged frames are reused, not reprocessed. On a zoomed-out scanner
  overview, the five detail tools (IR Dust, Software Dust, Sharpening, Grain Reduction,
  Exposure Merge) are skipped so the overview shows tone and color only (loaded files
  and final scans are unaffected). The panels of Software Dust, Sharpening and Grain Reduction
  then show a **Zoom In** button, which does the same as the one in the tool strip, followed by
  "to see the effect. Scans always include it." IR Dust and Exposure Merge show a notice
  instead, because they have a scan button of their own that zooms in too.
- **Start screen (our addition, approved by the user 2026-12-30).** Without a picture the preview
  shows two large buttons, **Open Picture** and **Prescan**, each with an icon, a short
  explanation and its shortcut.
  - They stand side by side, at most 290 points wide, and one above the other where a button
    would be narrower than 210 points.
  - Prescan is gray and gives the reason when no scanner is found, or only one that cannot scan
    yet. Before the first look for scanners has finished it can be used.
  - While a file is loading or the scanner warms up, the preview shows the progress text only.
- **Prescan:** resolution = what fills the preview pane × the display scale, snapped up to
  the scanner list (frames/prescan spec §2.1); no infrared pass (the reference software's prescan
  has none). The image fills in as data arrives (a quick inversion for negatives), with a
  per-block progress bar. While the scanner works the Prescan button reads **Cancel**;
  cancelling stops at the next data block.
- **Scanner Status:** thumbnail, "<ppi> PPI → <file>", k/n counter, moving busy bar,
  progress bar with percent, status text (Calibrating, Scanning Image (p%), Processing,
  Finished, Cancelled), a cancel button that becomes "show the file" when done. Before anything
  has run there is no progress bar, only "Ready", "No scanner" or "Scanner not supported yet".
  The app looks at the system's device list every 4 s for this, not while a scan runs, and sends
  nothing to a scanner. For an opened file the panel is called "Status" and says none of these.
- **No scanner:** a scan without one ends with "No supported scanner found. Check the cable and
  power. Then use Image ▸ Scanner ▸ Refresh devices." Scanners we only recognize are listed as
  "Recognized, scanning not supported yet".
- **Scan Dimensions ▸ Resolution:** one setting on two lines. First the list of common
  resolutions, a typed box and the unit; below it a slider over 150 … 6400 ppi (22 steps) with
  the file size beside it, in binary MB at the output depth (3 bytes per pixel for 48 → 24).
- **Scan Dimensions ▸ Expert Settings:** Output is Input × Zoom %, both measured at the chosen
  resolution, also in pixels. Input, Zoom % and Output have tips.
- **Panels as in §3a "Panel contents observed":** the Densitometer's contents are in the
  Loupe and the preview status bar instead (ui spec §5a); Negative (Vendor, Type, ISO/ASA;
  Remove color cast and Auto; Film Exposure, Tolerance; Film base with a Pick button);
  Picture settings with N buttons; Input Histogram (grey/R/G/B buttons, filled plot,
  Shadow / Highlight, Color Cast Removal, Auto); Unsharp Masking (Full / 1:1 / HQ,
  Presets of our own, Power, Radius, Threshold); IR dust removal (Full / 1:1 / HQ, Mode,
  Automatic, Detection, Defect size). 1:1 and HQ zoom to the active frame; a separate
  high-quality zoom prescan is not done yet.
- **Info window:** a text report of the active frame's settings, Save, Close (Show CMY
  not yet; Show Curves removed with the Gradation tool).
- **Frame button** reads "Frame" and opens the full Frame menu, Find Frames included.
  A new frame is drawn only after 8 px of travel, never while zoomed in, and never when
  the press is within reach of the active frame's edges.
- **Descriptive names** replace trademarks: Negative (negative conversion), IR Dust and Scratch
  Removal (infrared dust removal), Software Dust (software dust removal), Shadow Recovery (shadow recovery), Grain Reduction
  (Grain reduction), Exposure Merge (Multi-Exposure), USM kept as the generic term.
- **Scan Source, Image Type and Color Depth (approved by the user, 2026-12-30).** These differ
  from the observed names in §3a:
  - Image ▸ **Scan Source ▸** and its button list **Prints and paper**, **Film in holder** and
    **Film on glass** (observed: Scanmode with Reflective, Transparency: Holder and
    Transparency: Glass). The button shows the full name where it fits, otherwise "Prints" or
    "Film".
  - The Image Type menus say **Positive (slides, prints)**. The button and the status bar keep
    "Positive".
  - Every option in the Color Depth menus has a tip that says what it saves.
  - "IR" and "ME" are written out as "infrared" and "Exposure Merge" on buttons and in messages.
    The tool name IR Dust and the depth name 48 Bit RAW + IR stay.
  - The panels and menu items are called **B&W Mix** and **Software Dust**, like their buttons.
    The tool strip is too narrow for "Software Dust": the button there says "Dust (SW)", and its
    tip gives the full name.
- **One name for one thing (approved by the user, 2026-12-30).** Where the observed layout in §3a
  uses other words, these are ours:
  | Ours | Instead of |
  |---|---|
  | Auto Levels, Auto Levels and Color Cast, Reset Auto Levels | Auto, Auto CCR, Reset Auto (top bar, Edit ▸ Auto Adjust, shortcuts); "Auto" in the Negative panel keeps its name |
  | Remove color cast | CCR |
  | Film Exposure | Exposure in the Negative panel |
  | Negative Profile Editor, Slide Profile Editor | Custom … Profile, Edit / Save Custom Profile |
  | Auto Fit | Fit & Straighten Frame |
  | Preferences | Options |
  | Job Manager | Job Queue |
  | Resolution | Preset and Res. |
  | Midtones (S and H have tips) | the unnamed field under the Input Histogram |
- **Tips that explain:** New Frame and Draw Frame have tips. The Presets and Frame Sets submenus
  begin with a line that says what they hold (one frame's settings; all frames with their
  positions), because a submenu opens before a tip can show. Delete All says that Undo brings the frames back. The IT8
  window says that the profile is not used for scans yet.
- **Icons:** our own vector drawings (`gui::icons`).
- **Find Frames:** Frame ▸ Find Frames ▸ All frames (Ctrl+F), the film-format entries
  (35 mm, 6×4.5 to 6×17), sheet film 4×5 and 8×10 inch, and a custom size; runs
  automatically after a scanner prescan. Scan Source adds **Film on glass** (sheets
  on the glass).
- **Frame rotation:** the active frame has four rotation handles (semicircles at the
  side midpoints, frames spec §3.5); dragging one turns the frame about its centre and
  shows the angle. Corners resize two edges and sides one, also on a turned frame. The
  scan reads the turned frame's bounding box and straightens it to the frame's own size.
- **Preferences (Edit ▸ Preferences, Ctrl+,), reorganised 2026-11-28:** a fixed-width window
  (520 px) with a tab row (Automatic · Frame Naming · Interface · File Input · File
  Output), one line saying what the page is for, and a two-column grid (labels at least
  150 px wide). **Automatic:** **Frame Sorting** as eight picture buttons (six small frames,
  3 × 2, and the path through them from a dot to an arrowhead; tooltip with the order in
  words and its letter code; the chosen order in words below); **Find Frames: Inset** and
  **Auto Fit: Inset**, −20 to +20 % with one decimal, where a negative value is an outset
  (the frame grows past the found edges); Format tolerance. All persist. (The single custom
  frame size that used to be here is now the Format list's Add Frame Size…, below.)
- **Scan Dimensions ▸ Format, user frame sizes (our addition, 2026-11-28):** the Format
  drop-down lists Custom, the built-in formats, then a separator and the sizes the user
  added, each shown as "<label> (<width> × <height> mm)" with a ✕ beside it that removes
  it. Last comes **Add Frame Size…**, which opens the **Add Frame Size** dialog: Label (text),
  Size (width × height in mm, typed boxes, 5–300 mm, one decimal), a note that either way
  round is fine, Add and Cancel. It opens with the active frame's size, to the nearest
  0.5 mm. Add is greyed while the label is empty, a size is out of range, or another
  added size has the same label (ignoring case). Added sizes are kept in `prefs.ron`
  (`custom_formats`), match the active frame like the built-ins (±5 %, short and long side,
  Portrait / Landscape turn them), and appear in Frame ▸ Find Frames.
- **Undo / Redo (Edit menu, Ctrl+Z / Ctrl+Y):** our own design (`gui::history`). A step is
  the frames with their settings, the active frame and Rot/Flip, recorded once an edit has
  settled: one slider drag, frame drag or typed value is one step; changes the app makes by
  itself (e.g. automatic negative levels) move the baseline without adding a step; a new
  image starts a new history; up to 100 steps. Both items are greyed when there is nothing
  to undo or redo. A focused text box keeps Ctrl+Z / Ctrl+Y for its own editing.
- **Not yet:** the launcher window, floating (popped-out) panels, the holder-template Find
  Frames entries, and the panels' help/tutorial buttons.
- **Testing aid:** `SCANNERCRAFT_SCREENSHOT=<file.tif>` makes the app save its own window
  once the preview is up, then exit.

## 5. Open questions

- **Q1.** *Resolved by §3a* for every menu bar menu and its shortcuts. Still
  open (zoom levels resolved: there are none, see `ui.md` §2.2): the Help ▸ Movies and color-depth
  Tutorial submenus, and whether Help ▸ Shortcuts lists any keys not in a menu (e.g.
  preview-area keys). *Not needed by ScannerCraft (its Help menu holds its own content and
  its shortcuts are listed in §3a); open for full coverage.*
- **Q2.** *Resolved by §3a* for the default arrangement. Still open: the floating-window
  behaviour and saved-layout persistence; the lighter (non-dark) theme, if any. **Ours
  decided:** one dark theme and the §3a arrangement; tool panels open and close but are not
  rearranged. *The reference software's floating windows and themes: open for full coverage.*
