# Spec: automatic frame finding (structure level)

**Status:** a behavioural specification at the structural level, plus the constants of the
film-strip finder's first stages.

**Purpose:** after the prescan, locate each frame (picture area) inside every holder slot,
so that each frame can be scanned and processed on its own. The GT-X980 film holders give a
fixed slot geometry; the frame finder refines the frames within each slot.

**Confidence markers:**
- **[V]** verified.
- **[I]** inferred.

## 1. Architecture [V]

| Component | Role |
|---|---|
| frame-finding controllers | choose a finder for the current source: holder-based (flatbed film holders), free (any object on the glass), ADF, HDR/raw file import, import device |
| holder-based finders | one class per holder type: **film strip**, **single film strip**, **slide** (mounted 35 mm), **Dia6** (medium-format slides). Each also has an "analyse" variant used for diagnostics |
| setup thread | runs the finder in the background after a prescan |
| graphics view | shows the found frames; the user can move or resize them |

- **Holder geometry:** the holder template (from the scanner plugin's holder tables) gives
  each slot's rectangle in prescan pixels. The finder works on one slot at a time ("holder
  position N"). It logs "No image data for holder position N available!" when the slot lies
  outside the prescan.
- **Template-method structure:** every holder finder runs the same fixed sequence, and the
  steps are overridden per holder type:
  1. check the source data;
  2. clip the slot;
  3. prepare;
  4. empty-slot test;
  5. smoothing;
  6. build profiles;
  7. find gaps;
  8. fit frames;
  9. publish.

## 2. Film-strip finder, first stages [V]

**Input:** the prescan as **8-bit greyscale** (other depths are refused: "unsupported
color depth").

1. **Clip the slot.**
   - Copy the slot rectangle, intersected with the prescan, into a working buffer. Fill
     any area outside the prescan with the slot's corner pixel value.
   - Strip orientation: horizontal when slot width ≤ height, otherwise vertical (internally
     1 or 2). The buffer is transposed when needed, so the strip always runs along the
     "length" axis.
   - Some holders blank out a band of edge lines (a fixed holder-specific count, optionally
     plus (length + width)/400). That band is replaced by the band's mean value, so holder
     edges are not taken for frame edges.
   - Smoothing is disabled for slide holders and for slots smaller than 1000 px in either
     dimension.
2. **Empty-slot test.**
   - Take the mean of a central window: 25 % margins on each side along one axis. On the
     other axis the margins are 25 % in one mode and 10 % in the other (the mode is a
     holder/film flag [I: positive vs negative]).
   - If the mean is above **245** (or **250** in the second mode), the slot is treated as
     empty: unobstructed light through an empty holder slot.
3. **Smoothing:** when enabled, run a smoothing filter over the buffer a configured number
   of times [I: a small box blur].
4. **Profiles.** For each position along the strip:
   - **Edge-sample profile:** the maximum of three samples across the strip — near one edge
     (at a holder-specific inset), at the opposite inset, and at the centre line. If that
     maximum is ≥ **230** (0xE6), store −1, meaning "bright: film base or gap". Otherwise
     store the maximum.
   - **Darkness profile:** over the central **20 %–80 %** of the strip width, the mean of the
     pixels below an adaptive threshold t, divided by 255, together with their count. t is
     derived from the slot data [I: a histogram-based level].
5. **Gap search and frame fitting (partly established).**
   1. The profiles are binarised. Isolated flips are removed by a run-length clean-up (a
      minimum run of 2).
   2. A level of **0.95 × the maximum profile value** within the inner margin (or a fixed
      **0.25** in the second mode) separates frame from inter-frame gap.
   3. Runs of "frame" positions between gaps become candidate frames.
   4. Then come steps that are not established (Q1): fitting candidates to the expected frame
      pitch for the film format, splitting merged frames, and adding missing ones. The
      result is published to the UI.

## 3. Our design [I]

A design that matches the behaviour above and is robust for the GT-X980 holders:

1. Downsample the prescan to about 100–200 dpi, 8-bit luminance.
2. For each holder slot (geometry from our own holder tables, measured from the holders):
   - test for an empty slot with the central-window mean (> 245 → empty);
   - build the along-strip profile of the mean luminance over the central 20–80 % of the
     width;
   - choose the gap polarity from the film type, working on the raw (not inverted) scan.
     On a color or B&W **negative**, the unexposed base between frames is the **brightest**
     part of the strip. On **positive** (slide) film, the unexposed gaps are **dark**;
   - smooth the profile, threshold it at a fraction of its range, and take the runs;
   - fit a comb of N frames with the nominal pitch (35 mm: 38 mm pitch with 36 × 24 mm
     frames; 120: 56/60/70/90 mm formats). Fit by least squares on the gap centres, allowing
     ±3 % pitch tolerance. Fall back to the nominal pitch when gaps are missing (for
     example dense night frames).
3. Expose the found frames as editable rectangles. Let the user override the frame count
   and the format.

## 3a. Implementation (Rust `imgproc::frames`) and measurements

**Measured on the GT-X980 [HW]** (a 120 color-negative strip with three 6×6 frames in
the medium-format holder, raw 16-bit prescan at 300 ppi):

| Region | Mean luminance, relative to open light |
|---|---|
| Holder | ≈ 0 |
| Open light (holder opening with no film, strip ends) | 1.0 |
| Film base (between frames, leader) | ≈ 0.27 |
| Image content | 0.06 – 0.27 |

- Luminance alone cannot find the gaps: thin parts of a negative reach the base level
  (one frame's rows averaged 0.25–0.27).
- **The base color can.** With base = the per-channel 99.5th percentile of the film
  pixels (31536, 13982, 7083 here), a pixel is base-like when every channel is above 88 %
  of it. Gap rows are ≥ 99 % base-like; image rows stayed ≤ 0.9, even on a very thin
  frame.

**Measured on the GT-X980 [HW]** (35 mm strip holder with three strips side by side,
raw 16-bit prescan at 160 ppi, 2026-11-21): Kodak Portra 400 (color negative), Kentmere
400 (B&W negative) and Kodak Ektachrome E100 pushed two stops (slide). Luminance relative
to open light:

| Region | Value |
|---|---|
| Holder | 90th percentile ≈ 0.0005 |
| Portra strip | median 0.046; 10th percentile 0.014 |
| Kentmere strip | median 0.078; 10th percentile 0.024 |
| E100 strip | median 0.0038; 10th percentile 0.0011 |
| E100 gaps between frames (unexposed slide film) | 0.0011–0.0014, uniform across the strip |
| E100 dense picture rows | down to 0.0013 (as dark as the gaps) |
| E100 frame pitch | 37.6–38.1 mm (gap centres 237–240 px apart at 160 ppi) |

- With the earlier strip rule (lit in 40 % of rows), only 14–58 % of each E100 column was
  lit, so the slide strip was never searched in either polarity. The lowest 90th
  percentile of any E100 column was 0.023, 46 times the holder's.
- Gaps alone cannot find dense slides: rows of dark picture match the gaps, so a
  run-based search splits frames. The regular pitch is what identifies the gaps.

**Algorithm** (our design, following §3):
1. Box-average to about 100 ppi; luminance = mean of R, G, B.
2. Strips: runs of columns that are film, at least 15 mm wide. A column is film when it
   is lit (luminance > 1 % of the 99.9th percentile) in at least 40 % of rows, **or** its
   90th-percentile luminance is lit (dense slide film). If none, the same along rows
   (strips lying across the bed). Each strip's extent along its length: the first to the
   last row that is more than half lit (a slide strip's ends are open light).
3. Gap rows, two models per strip, each cleaned by a majority filter over about ±0.25 mm
   (keeps narrow 0.8–1.0 mm half-frame gaps intact):
   - negative: at least 97 % of the central 20–80 % of the strip width is base-like or
     open light (above 60 %); rows within ±2 mm of open-light rows or the strip's top and
     bottom ends are excluded when sampling the 99.5th-percentile film base so open-light
     transition borders and holder-edge reflections do not contaminate the orange mask
     [HW 2026-11-27: half-frame strip with open-light ends and light-struck leader; 645
     strip with 5 bright holder-edge rows at the bottom]. The film base is tracked per
     column across the central band (over a ±2 work-pixel window) rather than as a single
     strip-wide scalar, because cross-strip shading on wide 120 strips (56 mm) can shift
     the bare-film green channel by ~15 % from edge to centre [HW 2026-11-27: 645 strip
     found 4/4 frames of 56.5–56.8 × 41.9–42.5 mm in 16 ms in both auto and 6×4.5 modes];
   - positive: not open light, and at least 97 % of the central width is below
     `min(2.5 × dark floor, 3 % of open light)`, where the dark floor is the 5th
     percentile of the strip's central film pixels (open light excluded) [HW: E100 floor
     ≈ 0.12 % of open light; the 3 % cap stops dense negative picture rows from voting
     as slide gaps, HW 2026-11-27].

   3a. **Polarity per strip:** count gap runs (≥ 0.5 mm and at most 12 mm long, not the
   whole strip) in each model; the strip is searched as the polarity with more runs, and
   a tie keeps the polarity of the active frame. The 12 mm limit [I] keeps picture rows
   out of the vote: on a color negative whole picture rows can sit at the dark floor
   and read as long positive "gaps" [HW 2026-11-22: a 645 strip had 5 negative runs of
   1–9 mm against 7 positive runs, 6 of them 18–42 mm; without the limit it was searched
   as a positive and every frame landed off its picture]. [HW: Portra 5 negative / 0 positive runs; Kentmere
   4 / 3; E100 1 / 6.] The found frames carry their polarity, and the app gives a frame
   found as the other polarity the matching image type (Negative, or Positive).
4. Frames:
   - **negative:** runs of non-gap rows at least 10 mm long; runs whose 90th-percentile
     central luminance is at most 1.5 × the lit threshold (pitch-black light-struck film
     leader) are dropped before splitting [HW 2026-11-27: leader measured 0.1–0.9 % vs
     real frames ≥ 8 %]. A run whose length is
     k times the typical frame length (k ≥ 2, within 10 %) is split into k equal frames;
     runs under 40 % of the typical length are dropped. The typical length is the median
     run, or the chosen film format's nominal length (35 mm half-frame: 18; 35 mm: 36;
     6×4.5: 41.5; 6×6: 56; 6×7: 69.5 mm).
   - **positive (gate chain):** the camera's gate fixes the frame length, but the gap
     between frames varies (older cameras space frames unevenly, from about 0.5 to 5 mm),
     so **no fixed pitch is assumed**. The frame length L is the chosen format's nominal
     length, else each of 18, 36, 41.5, 56, 69.5, 76 and 84 mm is tried. The gate tolerance is
     the larger of 1.5 mm and 4 % of L [I]. Starting from each gap run in turn, build a
     chain:
     - forward: the next gap is the run whose start lies within the tolerance of
       (previous gap's end + L), the nearest if several. If there is none, a 1 mm
       "unseen" gap is placed at (previous end + L) [I: dense frames touching, or a gap
       thinner than the 100 ppi work grid]. Continue until past the strip's end.
     - backward: the same, with the previous gap's end within the tolerance of
       (gap start − L), until before the strip's start.
     - a found gap is a hit and an unseen gap on film rows (not open light or holder) a
       miss. Score = 2 × hits − misses; the best chain needs at least two hits.
     Frames lie between consecutive gaps of the best chain, clipped to the film rows. A
     frame shorter than 70 % of L is dropped. Dark picture rows that look like gaps are
     skipped because they do not lie a frame length from a real gap. With no chain, the
     negative run rules are used on the positive gaps.
5. Across the strip: the widest run of columns with image content in at least 20 % of
   the frame's rows (negative: lit, not base-like, not open light; positive: above
   3 × the dark floor and below open light), so 35 mm sprocket holes and the film rebate
   are left out. If that run is under half the strip width, the strip width is used.

   5a. **Aspect-ratio check** (our addition; tolerance in Options ▸ "Aspect ratio
   tolerance", default 5 % [I]). Frames on one strip share their size across it, which
   the film format sets: 24 mm for 35 mm and 35 mm half-frame (frame length < 40 mm),
   56 mm for 120 film, or the custom size's "across" value. The reference size across is:
   - the strip's median frame size across, when there are at least three frames and it
     agrees with the format's within 10 %, or when no format is chosen;
   - otherwise the format's size;
   - none (no check) with no format and fewer than three frames.

   A frame whose size across differs from the reference by more than the tolerance gets
   the reference size, centred on the median centre line of the strip's frames that are
   within the tolerance (all frames if none are), clipped to the strip. Only the size
   across is corrected here; the length along the strip is step 5b. [HW: in the app, the third E100 frame came out about 10 % short across, its
   lower edge lost in a dark picture; the check restores it.]

   5b. **Length check along the strip** (our addition; same tolerance; runs before
   5a). The reference length along the strip is the strip's median frame length when
   it has at least three frames and agrees with the format's length within 10 % (or no
   format is chosen), else the format's length; none with no format and fewer than
   three frames. The first or last frame of a strip that is **longer** than the
   reference by more than the tolerance has taken in unexposed or light-struck leader:
   it is cut to the reference length from its outer end, keeping the edge it shares
   with its neighbour (a strip's only frame: the end nearer the strip's end). A frame
   that is **shorter** than the reference by more than the tolerance because an
   underexposed shadow band at one edge read as film base is expanded back toward the
   reference length into any excess inter-frame gap, keeping the strip's median gap
   to each neighbour and never expanding past an outer end [HW 2026-11-27: half-frame
   30 came out 15.0 mm with a 3.8 mm gap beside it; restored to 17.6 mm]. [HW 2026-11-22:
   on a 645 strip with a fogged leader the first frame came out 51.3 mm long; with 5b
   it is 42.4 mm and starts at the picture's edge, with or without the 6 × 4.5 format
   chosen.]

**Result on the 120 test strip [HW]:** three frames of 56.6–56.9 × 56.1–56.4 mm, matching
the hand-measured gaps, in about 15 ms. The same strip scanned at a different origin gave
the same frame sizes.

**Result on the mixed 35 mm holder [HW]:** 18 frames, 6 per strip, each 23.8–25.4 ×
36.2–37.1 mm, apart from the first slide, which is 34.3 mm long because the film starts
there. Polarity was right for all three strips whichever polarity was requested, and the
same with the 35 mm format chosen. It took about 13 ms. The E100 frames measured
36.2–36.5 mm between gaps. A synthetic slide strip with gaps of 3.0, 0.6, 4.5, 1.2, 3.8
and 0.8 mm is followed to within 0.8 mm per frame, with or without a format chosen
(unit test). Before the change, the same
prescan gave 12 frames (no slides) in Negative mode and 2 frames (each negative strip as
one frame) in Positive mode.

**UI:** Frame ▸ Find Frames ▸ All frames (Ctrl+F) uses the median length; the format
entries supply the nominal length: 35 mm (36), 35 mm half-frame (18), 6×4.5 (41.5),
6×6 (56), 6×7 (69.5), 6×8 (76), 6×9 (84), 6×12 (112) and 6×17 (168 mm, one frame per
strip in the holder). A
frame size the user added under Scan Dimensions ▸ Format ▸ Add Frame Size… is listed in
the same menu by its label (our addition, 2026-11-28; it replaces the single custom size in
Options). It is searched for with its short side across the strip and its long side as the
nominal length along it; on the glass, as a sheet of that size. Frames are found automatically after a scanner prescan.
Each found frame takes the active frame's settings and its own negative levels; found
frames are then widened by the outset (same margin on every side, from the longer side,
reduced 1 % at a time until the frame fits) and numbered by the frame-sorting order
(frames/prescan spec §3.6a).

**Sheet film on the glass (our design, for frames spec Q4)** — scan mode "Transparency:
Glass" or the sheet entries (4×5 in: 102 × 127 mm; 8×10 in: 203 × 254 mm):
1. Film = pixels lit above 1 % but below 75 % of the open-light level.
2. 4-connected regions of film at about 100 ppi; keep those at least 25 mm on the short
   side that fill at least 60 % of their bounding box.
3. With a size given, keep regions within 25 % of it on both sides (in either
   orientation). The frame is the region's bounding box.
- Verified on a synthetic 4×5 sheet only (correct size within 2 mm; an 8×10 expectation
  rejects it).
- **Focus [I]:** film on the glass sits lower than film in a holder. Whether the scan
  needs a different focus position for the glass is open (pending hardware check; our
  earlier focus test in the holder showed no measurable effect).

**Not covered yet:** Dia6 (medium-format slides, Q3), holder templates of our own for the GT-X980
holders (which would allow the per-slot empty test of §2), and the small skew angle the
original's finder returns with each frame (found frames start at 0°; the user can turn
them).

## 3c. Mounted 35 mm slides in the slide holder (our finder) [HW, 2026-11-22]

**Problem.** The GT-X980's slide holder takes 12 mounted slides, 3 columns × 4 rows. On the
user's prescan (6 Kodachrome and 3 old Ektachrome slides, three slots empty) the strip
finder (§3a) returned 8 frames about 55 mm tall: each spanned a whole mount and its holder
tabs.

**What the prescan looks like.**
- Each slide's picture is a lit rectangle of about 23.5 × 34.3 mm (here upright, long side
  down the holder).
- The opaque mount around it is far darker: below 0.3 % of open light.
- Empty slots and holder tabs are open light.

**Finder (`find_slides`).** On the work image (100 ppi):
1. Mark pixels brighter than **0.3 %** of open light (the 99.9th percentile). Mounts stay
   below; even dense slide film is above it.
2. Grow the marks by **1 mm**, so a picture's dark details join it, and label the
   connected areas.
3. Remove the growth and keep boxes that are **18–28 mm × 28–40 mm** (either way round),
   at least **half marked** and under **half open light** (more than 85 % of the top).
   Empty slots and tabs fail this.
4. Trim each box to the rows and columns that are at least **35 %** marked.
5. **Grid.**
   - **Picture size.** Every picture aperture in the holder has the same size: the median of
     the boxes.
   - **Grid lines.** Column lefts and row tops are clustered (within 4 mm) over all boxes.
     A cluster takes the median of its boxes that are within 8 % of the median size, or of
     all its boxes if none is.
   - **Cells that overlap a box** (by more than 30 % of the box) become a box of the median
     size there. This restores pictures that step 4 trimmed because of dark content at an
     edge.
   - **Cells with no box** count as a slide when at least 30 % is marked and under half is
     open light. That finds a slide missed in step 3.
   - **Boxes that fit no cell** are kept as found.
   - [I] One picture orientation per holder.
6. **Fit each box to its own mount.**
   - **Why.** Mounts differ: a picture window can sit a few millimetres higher or lower than
     its neighbours in the row, and its size varies slightly. On the test holder, two
     Ektachrome slides were 3 mm off after step 5 (the user saw them as "missed by a little
     bit").
   - **Edge search.** Each edge moves within **±3 mm** to where the step from the dark
     mount (outside) to the picture (inside) is largest. The step is in log luminance,
     averaged over two 0.5 mm bands along the middle 80 % of the edge.
   - **Two passes.** The boxes are fitted freely, then again against the **median fitted
     size**. If a pair of edges ends up more than **2 %** from that size, the edge with the
     clearer step is kept and the other is placed by the size. Otherwise a picture that is
     very dark along one edge pulls that edge inwards (it did so by 1 mm on one slide).

The thresholds are our choices [I], tuned on that one prescan.

**Result on that prescan:** 9 slides on their pictures, 23.1 × 34.0–34.3 mm (one 23.4 mm
wide); the three empty slots skipped. Before step 5, one slide was missed and two came out
undersized (18.8 mm wide; 26.4 × 29.7 mm); before step 6, two were 3 mm off.

**In the app.**
- **Find Frames ▸ Mounted slides 35 mm** runs this finder.
- **All frames** on a holder runs both finders and uses the slides when it looks like a
  slide holder:
  - at least three slides, in at least two columns and two rows;
  - fewer than half of the strip finder's frames slide-sized (within 15 % of the slides'
    median size).

  A strip holder of slide film keeps the strip result, whose frames are slide-sized, and so
  does a holder whose slides form one column. On the 2026-11-21 mixed strip holder, the
  slide finder finds nothing.
- Found slides are positives. A frame made from a negative template becomes Positive; a
  Positive or Kodachrome template keeps its type.
- The CLI's `scannercraft-cli frames --slides` runs the finder; `frames` alone says when the
  app would treat the prescan as a slide holder.

## 3d. GT-X980 holder slot layouts and mechanical play [HW 2026-11-27]

Measured from 160 ppi empty-holder prescans in Film Area 1 (`5.90 × 9.70 in` /
`149.86 × 246.38 mm`, scanner orientation; `testdata/hw-2026-11-27/holder_*.tif`):

| Holder | Slots | Slot origin `(x, y)` in inches (mm) | Slot size `W × H` in inches (mm) |
|---|---|---|---|
| **35 mm strip** | 3 | `(0.094, 0.694)`, `(2.450, 0.694)`, `(4.806, 0.694)` in (`2.4 / 62.2 / 122.1, 17.6` mm; X pitch `2.356 in` / `59.8 mm`) | `0.975–0.988 × 8.906 in` (`24.8–25.1 × 226.2 mm`) |
| **35 mm mounted slide** | 12 (3 × 4) | X: `0.116`, `2.219`, `4.323 in` (`2.9`, `56.4`, `109.8 mm`, pitch `53.45 mm`); Y: `1.288`, `3.571`, `5.938`, `8.219 in` (`32.7`, `90.7`, `150.8`, `208.8 mm`) | `1.430 × 1.418 in` (`36.3 × 36.0 mm`) |
| **Medium format (120)** | 1 | `(1.794, 1.312)` in (`45.6, 33.3` mm) | `2.256 × 7.850 in` (`57.3 × 199.4 mm`) |
| **4×5 sheet film** | 1 | `(1.100, 1.913)` in (`27.9, 48.6` mm) | `3.700 × 4.662 in` (`94.0 × 118.4 mm`) |

**Peg-hole mechanical play [HW 2026-11-27]:** measured at 300 ppi (`0.085 mm/px`) by crowding
the empty 35 mm strip holder into all four corners (`testdata/hw-2026-11-27/holder_play/`):
- **X play:** `0.34 mm` (`±0.17 mm`, `x_left` `2.54–2.88 mm`, slot width repeated at `24.47 mm`);
- **Y play:** `0.93 mm` (`±0.47 mm`, `y_top` `16.77–17.70 mm`).
- **Template tolerance:** use **±1.0 mm** (`±0.04 in`) around nominal slot rectangles (or
  snap to the prescan's actual lit edges).

**Optical holder-ID holes [HW 2026-11-27]:** every GT-X980 holder has a cluster of
`1.1 mm` round through-holes at top centre (`x ≈ 70–79 mm, y ≈ 4.1–6.4 mm`, `2.0 mm` grid),
above all film slots (`testdata/hw-2026-11-27/holder_id_holes.png`). Every holder shares two
top-row anchor holes at `Δ = (0, 0)` and `(+4.0, 0) mm` (which also serve as a fiducial to
measure and cancel the peg-hole play), plus holder-specific ID holes:

| Holder | Anchor holes `(x, y)` mm | ID holes relative to left anchor `(Δx, Δy)` mm |
|---|---|---|
| **35 mm strip** | `(70.8, 4.9)`, `(74.8, 4.9)` | `(+8.0, 0.0)` |
| **35 mm mounted slide** | `(70.3, 4.1)`, `(74.3, 4.1)` | `(+6.0, +2.0)` |
| **Medium format (120)** | `(70.1, 4.4)`, `(74.1, 4.3)` | `(+2.0, +2.0)` |
| **4×5 sheet film** | `(70.8, 4.4)`, `(74.7, 4.4)` | `(+6.0, +2.0)`, `(+8.0, 0.0)` |

## 3e. Zoomed-in frame edge & angle fitting (`fit_zoomed_frame`) [I]

**Purpose:** once a zoomed-in prescan (or zoomed-in crop of an opened file) is available,
locate the four straight picture boundaries (top, bottom, left, right) and solve for the
shared tilt angle and frame rectangle, applied on demand via **Auto Fit** (tool strip) or
**Frame ▸ Fit & Straighten Frame**.

**Algorithm (`imgproc::frames::fit_zoomed_frame`):**
1. Box-average the zoomed crop to at most **480 px** on its long side; compute per-pixel
   linear luminance $L$ and log-luminance $G = \ln(\max(L, 10^{-4}))$.
2. Classify **picture** vs. **surround** pixels according to the active frame's polarity:
   - **Negative:** estimate the per-channel bare film base from the 95th percentile of lit,
     non-open-light pixels in the outer 12 % ring. A pixel is surround if it is base-like
     (every channel $\ge 88\%$ of base), opaque holder ($\le \min(1.5\%$ of base, $0.5\%$ of
     $p_{99.5})$), or open light ($\ge 1.5 \times$ ring base when open light is present).
   - **Positive:** estimate the dark mount/gap floor from the 20th percentile of the outer
     6 % ring (capped at $15\%$ of $p_{99.5}$). A pixel is surround if its luminance is
     below $\text{clamp}(2.5 \times \text{floor}, 0.3\%\,p_{99.5}, 12\%\,p_{99.5})$ or if it
     lies in an open-light outer border.
3. Find the rough picture extent at $0^\circ$ and restrict each axis's sampling band to the
   central **70 %** of the orthogonal extent (excluding corners and sprocket holes).
4. **Coarse-to-fine coupled angle search** ($\pm 10^\circ$ in $0.5^\circ$ coarse steps, then
   $\pm 0.6^\circ$ in $0.05^\circ$ fine steps with 3-point parabolic sub-step refinement):
   - For each candidate angle $\theta$, project 1D profiles of mean $G$ and picture fraction
     along the rotated axes $\vec{e}_u = (\cos\theta, \sin\theta)$ and
     $\vec{e}_v = (-\sin\theta, \cos\theta)$.
   - On each of the four sides, scan inward from the outer surround to the first sustained
     crossing into picture ($\ge 50\%$ picture fraction, within the outer 42 % of the span),
     then locate the sub-pixel peak of the narrow ($\pm 1$ px) directional log-luminance
     step in a small window around that crossing.
   - A side counts as starting in surround when at least 2 of its outer
     $4 + \lfloor n/40 \rfloor$ valid samples ($n$ = valid profile length) are below 35 %
     picture. The lead tolerates a short picture-like run in front of the surround: an
     out-of-focus holder edge is a soft ramp between holder black and film base whose
     mid-tones classify as picture.
   - The step direction compares the picture just inside the crossing with the
     **surround run directly outside it** only (up to the band width, stopping at the first
     sample $\ge 50\%$ picture), and the step search does not extend outward past that run.
     On half-frames [HW 2026-11-28, GT-X980 35 mm half-frame holder] the film-base strip
     between picture and holder is only ~10–15 px at zoom resolution (2–4 working pixels).
     A wider outside band reached into the holder, flipped the expected step sign and
     locked the side onto the much stronger holder→base step instead of base→picture.
   - Sum the step-normalized edge sharpness across all detected sides; angles within
     $\pm 0.05^\circ$ of zero snap to $0^\circ$.
5. Re-evaluate the four sides at the optimum angle $\theta^*$ using the updated central 70 %
   bands, apply the configurable per-side **Auto Fit inset** (Options ▸ Automatic ▸
   *Auto Fit: Inset*, default **0.5 %** per side, −20 to +20 %; a negative value is an
   outset), clamp any rotated corner to stay inside
   the zoomed crop, and map the resulting oriented rectangle back to full-source normalized
   coordinates and `Frame.angle`. If a per-frame **Aspect** lock (other than *Free*) is
   active, the largest centered rectangle matching the locked aspect ratio is inscribed
   inside the detected picture area (limiting whichever axis is tighter and centering the
   other).

## 4. Open questions

- **Q1.** The pitch fitting and split/merge rules (the helpers called after the gap
  search), and how the film format is chosen. **Ours decided:** our own finder (§3a–3b): a
  comb of the format's nominal pitch fitted to the gap runs with ±3 % tolerance, frames
  split or added by that comb, and the format chosen by the user (Frame ▸ Find Frames) or the
  holder. *The reference software's helpers: open for full coverage.*
- **Q2.** The adaptive threshold t of the darkness profile. **Ours decided:** our profiles
  are thresholded at a fraction of their own range (§3a), tuned on real holders [HW]. *The
  original's t: open for full coverage.*
- **Q3.** The reference software's mounted-slide and Dia6 finders: the same structure is assumed,
  with mount-edge detection instead of gap detection. Our mounted-slide finder (§3c) is
  built; the Dia6 (medium-format slide) holder is not covered yet. *Not needed for the
  GT-X980's four holders (§3d); open for full coverage.*
- **Q4.** The free (glass) frame finder, used for reflective originals: probably
  threshold, connected components and minimum-area rectangles. **Ours decided:** sheet film
  on the glass uses our own sheet finder (§3, "Sheet film on the glass"). *Its check on real
  sheets needs hardware (README "Sheet film on the glass"); the reference software's free finder: open
  for full coverage.*
