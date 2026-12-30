# Holder focus tuning

A guided tool that finds the film holder height giving the sharpest scan, corner by corner.
It is **our own tool**: the reference software has no equivalent (its focus dialog drives
the scanner's focus command, which does nothing measurable on the GT-X980, see below).
Status markers: **[HW]** observed on hardware, **[V]** verified end to end, **[I]** inferred
or our own choice not yet confirmed on hardware.

## 1. Why the holder height is the only focus control

- The GT-X980's fixed and automatic focus commands (`ESC p`, protocol spec §4) had **no
  measurable effect** on sharpness at 2400 ppi: Laplacian variance stayed within ±0.6 %
  across focus values 0–254 and autofocus [HW 2026-11-18, protocol spec §6.3]. So focus
  depends only on where the film sits above the glass.
- The scanner's film holders have a **height adjuster at each of the four corners**. Each
  adjuster has a small number of notched positions (five on the holders this tool was
  written for) [user report]. Each corner can be set on its own, so a holder that is not
  level, or a scanner whose depth of field is tilted, may need different settings per
  corner.
- The tool therefore measures sharpness **near each corner** at **every position** and
  recommends a position per corner, plus the best single position if all corners are to
  match.

## 2. Terms

- **Position** `p`: a holder height setting, numbered `1 … N` from the **lowest** (film
  closest to the glass) to the **highest**. `N` defaults to 5; the user may set 2–9.
- **Spot**: a small square of film scanned at every position. Five spots: four **corner
  spots** (one per adjuster) and one **centre spot** (information only; no adjuster).
- **Score** `S(spot, p)`: the sharpness of a spot at a position (§5).

## 3. Procedure (state machine)

```
Setup ──Start──▶ Prompt(k=0) ──Scan──▶ Scanning(k) ──done──▶ Prompt(k+1) … ──▶ Results
                     ▲                    │ cancel/error
                     └──── Rescan ────────┘
```

1. **Setup.** Requirements, checked before Start is enabled:
   - the scan mode is *Transparency: Holder* (the glass and reflective modes have no
     height adjusters);
   - a prescan from the scanner is loaded (the spots are placed on it, §4);
   - no other scanner task is running.
   The setup text asks the user to load film near all four corners of the holder (a single
   strip in the middle gives four spots that all sit near the centre line). The user
   chooses:
   - **Holder** (a label for the report): 35 mm strip, 35 mm slide, Medium format,
     4×5 in, Other;
   - **Positions** `N` (default 5);
   - **Start at**: Lowest (position 1 first, then raise one notch per step) or Highest
     (position `N` first, then lower one notch per step). Default Lowest;
   - **Resolution**: 2400 ppi (default) or 3200 ppi [I: 2400 is the GT-X980's useful
     optical limit; 3200 is offered for comparison];
   - **where the spots go**: placed from all frames when the tool opens (§4); *Place spots:
     From All Frames / From Active Frame* places them again; any spot can be dragged
     (§4 step 7);
   - **Save spot scans**: off by default; when on, every spot scan is written as a 16-bit
     TIFF next to the report (§7) for later analysis.
2. **Prompt(k)**, `k = 0 … N−1`: the position to set is `p_k = k + 1` (Lowest first) or
   `p_k = N − k` (Highest first). The text tells the user to take the holder out, set
   **all four corners** to position `p_k` (for `k > 0`: "raise" or "lower" all four corners
   by one notch), put the holder back in the same place, and press **Scan**.
3. **Scanning(k)**: the five spots are scanned in one scanner session (§6). On success the
   five scores are stored under `p_k` and the tool advances to Prompt(k+1), or to Results
   after the last position. On cancel or error the tool returns to Prompt(k) with a message;
   nothing stored for `p_k` changes.
4. **Rescan**: from any later prompt or from Results the user may go back and rescan the
   previous position; its scores are replaced.
5. **Results** (§5.3, §5.4). Close discards the session; the report stays on disk.

## 4. Placing the spots [I]

All geometry is in source-normalised coordinates of the prescan (`0…1` across the holder
scan area in scanner orientation, frames-prescan spec), converted to inches with the scan
area size so that spots are square on the film.

Input: the frame rectangles `F_j = [x0, y0, x1, y1]` (ordered so `x0 < x1`, `y0 < y1`; the
fine rotation angle is ignored). With **From All Frames** this is every frame on the
prescan; with **From Active Frame** only the active one.

1. Frames whose shorter side is under **twice the spot side** (0.5 in) are left out, unless
   no frame is that large (a small hand-drawn frame would otherwise pull a corner spot
   into it). **Bounding box** `B` of the remaining `F_j`.
2. For each corner `c` of `B` (in source order: `(x0,y0)`, `(x1,y0)`, `(x0,y1)`, `(x1,y1)`)
   take the frame whose **same corner** lies nearest to `c` (Euclidean distance in inches;
   ties go to the lower index).
3. **Corner spot centre** = that frame corner moved **inward** along each axis by
   `d = max(0.25 × frame side, h + 1 mm)` where `h` is half the spot side, but never past the
   frame centre.
4. **Centre spot**: the frame containing the centre of `B`, else the frame whose centre is
   nearest to it; the spot sits at that frame's centre.
5. Each spot is a square of side **0.25 in** about its centre, clamped to the scan area.
6. The spots are **labelled for the user in display orientation** (after Rot/Flip): a corner
   spot is *top left*, *top right*, *bottom left* or *bottom right* by which side of the
   mean of the four corner spot centres its centre falls on as displayed. The preview draws
   each spot with its label while the tool is open, so the user can see which adjuster each
   one belongs to. Labels follow the spots as they are moved, and are fixed at Start.
7. **Moving spots.** While the tool is open the preview **hides the frames**, and they take
   no pointer input, so a spot inside a frame can be grabbed. During Setup the user can drag
   any spot anywhere on the scan area; it keeps its size and stays wholly on the area. From
   Start on the spots are fixed, so every position scans the same film. Closing the tool
   shows the frames again, unchanged.

Inset by a quarter of the frame keeps the spot on image content (not the unexposed gap or
the holder edge) even if the holder sits slightly differently after it is taken out and put
back, and keeps it close to the corner adjuster it measures.

## 5. Sharpness and analysis

### 5.1 Score of one spot [I]

Computed in **64-bit floating point** on the raw linear 16-bit scan (the `UserLinear` pass,
no inversion, no filters):

1. Take the **green** channel (index 1; the only channel of a 1-channel image).
2. Convert to log scale: `L = ln(max(v, 256))` for each 16-bit sample `v`. The log makes the
   score independent of exposure drift between passes (a gain change only shifts `L`), and
   the floor stops scanner noise in dense film areas dominating.
3. Over every pixel at least **2 pixels from the edge**, the Sobel gradients
   `gx = (L[x+1,y−1] + 2L[x+1,y] + L[x+1,y+1]) − (L[x−1,y−1] + 2L[x−1,y] + L[x−1,y+1])`,
   `gy` likewise along y.
4. **Score** `S = mean(gx² + gy²)` over those pixels. A patch smaller than 5×5 scores 0.

Film grain is present on every exposed area, so any spot on the image works; edges help but
are not needed.

### 5.2 One corner over all positions [I]

Scores `S_1 … S_N` by position (position order, not scan order). Positions not scanned are
left out of the analysis.

- **Relative scores** `r_p = S_p / max S` (percent of the best).
- **Best** `k = argmax S` (lowest position on a tie).
- **Between positions**: if `1 < k < N`, the parabola through `S_{k−1}, S_k, S_{k+1}` peaks at
  `k + δ`, `δ = (S_{k−1} − S_{k+1}) / (2 (S_{k−1} − 2 S_k + S_{k+1}))`, clamped to ±0.5. If
  `|δ| ≥ 0.25` the report says the best lies between `k` and `k ± 1`, nearer `k`.
- **Verdict** (thresholds are ours, set from the ±0.6 % scan-to-scan repeatability):
  - **Flat**: `(max S − min S) / max S < 3 %`. No position is clearly better; any will do.
  - **At the low end** / **At the high end**: `k = 1` or `k = N`. The sharpest focus may lie
    beyond the adjuster's range; the corner should stay at that end.
  - **Clear** otherwise.

### 5.3 All corners at one position

For each position `p`, the **combined score** `C_p` = mean over the four corner spots of
`r_p`. The **best common position** is `argmax C` (lowest on a tie). This is the advice for
users who keep all four corners equal.

### 5.4 Results view

- A table: one row per spot (Top left, Top right, Bottom left, Bottom right, Center), one
  column per position, each cell the relative score in percent; the best cell of each row is
  highlighted. Under each cell a small grey thumbnail of the spot's middle (128×128 scan
  pixels, 1:1) so the user can judge sharpness by eye.
- A recommendation per corner ("Top left: position 3", with the between-positions remark
  and the verdict), the best common position, and the centre spot's best position for
  information (a centre that wants a different height than the corners means the film
  bows).

## 6. Scanning the spots

- One scanner session per position: open, then one color pass per spot over that spot's
  rectangle at the chosen resolution, 16 bits, film area 1 (`Source::Tpu`), linear gamma,
  gain 1.0 — the same pass as a zoom prescan (frames-prescan spec §2.4). No infrared pass.
- Spot rectangle in pixels: `x = round(u × W)` etc. with `W × H` the scan area at the chosen
  resolution (protocol spec §1), at least 1 pixel wide and high.
- Progress shows "Focus tuning, position p: spot i of 5". Cancel stops at the next block.

## 7. Report

Written to `<config folder>/focus-tuning/<YYYY-MM-DD HHMMSS> <holder>.txt` (UTC time) when
the results are shown, in plain UTF-8 text: the holder, resolution, number of positions, the
date, the relative-score table, the per-corner recommendations and the best common
position. With **Save spot scans** on, the spot scans go in a folder of the same name, as
`p<position>-<spot>.tif` (16-bit RGB TIFF, the scan resolution in the header).

## 8. UI

- **Tools ▸ Scanner ▸ Holder Focus Tuning…** opens a non-modal window "Holder Focus Tuning",
  so the preview with the spot markers stays visible.
- Buttons: Start (Setup), Scan / Rescan Previous / Cancel (prompts), Copy Report /
  Open Folder / Start Over / Close (Results).

## Open questions (all resolved on hardware, 2026-11-27)

1. **Score metric [HW 2026-11-27]:** Tested on a full 5-position 2400 ppi 35 mm strip sweep
   (`2026-11-27 191152`, 25 saved spot TIFFs). Log-green Sobel gradient energy and a
   band-pass DoG (σ = 1, 3 px) agreed on the best position for **5/5 spots** (Sobel spread
   12.3–19.2 %, mean 16.0 %; DoG spread 13.5–21.4 %, mean 18.0 %, slightly smoother on one
   spot). Raw Laplacian variance was noise-sensitive (picked the wrong end on one spot with
   6.0 % spread). Sobel stays as the implemented metric.
2. **Thresholds [HW 2026-11-27]:** Across three real sweeps (two 35 mm at 2400 ppi, one
   medium-format at 3200 ppi), corner spreads were **10.5–26.9 %** (centre 4.0–19.2 %), well
   above the ±0.6 % scan-to-scan repeatability. The **3 % flat threshold** and **¼-position
   "between" remark** behaved cleanly on all three sweeps and are kept.
3. **Holder repositioning [HW 2026-11-27]:** Measured by FFT cross-correlation across
   positions 1–5 on `191152`: the holder shifts by **0.1–0.9 mm** (10–84 px at 2400 ppi)
   when removed, adjusted and replaced. Because each spot is 6.35 mm square and inset by
   `max(25 % of frame, h + 1 mm)`, a ≤ 0.9 mm shift stays well inside image content and does
   not disturb the curves.
4. **Physical step per notch:** The GT-X980 / V800 / V850 holder height adjusters move in
   **0.5 mm** steps across 5 positions (roughly 2.5–4.5 mm above the glass).
5. **Corner-to-corner bed tilt [HW 2026-11-27]:** On the 35 mm strip holder, corners
   differed by at most 1 notch (three corners at pos 3 and bottom-right at pos 4 in
   `191152`, common pos 3 averaging **99.3 %**; three corners at pos 4 and top-right at
   pos 3 in `170441`, common pos 4 averaging **99.6 %**). On the medium-format holder
   (`023257`, 3200 ppi), all four corners peaked at position 5 (**100.0 %** common) while
   the centre peaked at position 4 (slight film bow). A single common setting reaches
   99.3–100.0 % of per-corner peak sharpness on this unit.
