<p align="center">
  <img src="packaging/ScannerCraft.png" alt="ScannerCraft app icon" width="128">
</p>

<h1 align="center">ScannerCraft</h1>

<p align="center">
  A film scanning app for negatives, slides and black and white.<br>
  Free and open source, for Windows, macOS and Linux.
</p>

ScannerCraft runs the scanner, finds the frames, converts negatives, removes dust and has the tools to
edit each picture. It currently supports the Epson GT-X980, Perfection V800 and Perfection V850. You
can also use it to edit existing scans and camera RAW files.

## Scan the whole holder

Start with a prescan and watch the picture fill in as the scanner moves. **Find Frames** then
outlines every picture in the holder, from half-frame 35 mm to 6 × 17 panoramas, mounted slides and
sheet film. Negatives and slides can share the same holder.

Each frame has its own crop, film type and adjustments. Zoom in on one, and **Auto Fit** finds the
edges of the picture and straightens it. When everything looks right, **Batch Scan** saves the
whole set.

You can save adjustments as presets, copy settings from one frame to all the others, reuse frame
layouts and have files named automatically.

![A prescan with slides, black and white film and color negatives in one holder, each frame outlined and listed in the Job Manager](docs/images/find-frames.jpg)

## Raw scans

A whole holder can be saved as one raw TIFF or DNG file, including the infrared channel. When you open
that file later, ScannerCraft finds the frames, and you can change the crops, film profiles and dust
removal without scanning again.

## Negatives

Choose your film from 27 built-in profiles, including Kodak Portra, Ektar, Gold and Vision3,
Fujifilm Superia and Pro 400H, and Agfa Vista. ScannerCraft measures the color of the bare film
around your picture and uses it to remove the orange mask. You can also pick that spot yourself.

If your film isn't listed, make a profile for it in the built-in editor.

![A color negative as scanned on the left, and converted with the Kodak Portra 400 profile on the right](docs/images/negative.jpg)

## Slides

Color profiles are included for six slide films: Kodak Kodachrome 64 and Ektachrome 100D, and Fujifilm
Velvia 50, Velvia 100, Provia 100F and Astia 100F. You can set how strongly a profile applies, or
create one for another film.

![A Kodachrome slide of parked cars in front of adobe buildings, with the Kodachrome 64 profile and Picture Settings](docs/images/slide-film.jpg)

## Black and white

Profiles for Kodak Tri-X and Kodak 5222 are included, with more profiles coming. Black and white scans
can be saved as true grayscale.

To turn a color picture into black and white, use **B&W Mix**. It has sliders for six colors,
presets modeled on red, orange, yellow, green and blue lens filters, and a tint for toned prints.

Here is the slide from above with the Red 25A filter preset:

![The same Kodachrome slide in black and white, with the B&W Mix color sliders](docs/images/black-and-white.jpg)

## Dust and scratches

**IR Dust** uses the scanner's infrared light to tell dust and scratches from the picture, then
fills them in. It works on color negatives and slides, and has a special mode for Kodachrome. It
can even clean a raw negative before it's converted, so you can keep a clean negative as your
master file.

**Software Dust** finds specks from the picture alone. Use it for black and white film, prints and
scans without an infrared channel.

With both tools, you can see what will be removed before you commit to it, and paint over areas to
clean or protect. For the last few spots, **Spot Retouch** lets you clone them away by hand.

![A patch of sky on a Kodachrome slide: with dust, with the dust marked in red, and cleaned](docs/images/dust-removal.jpg)

## Tone and color

- **Picture Settings** covers exposure, contrast, highlights, shadows, whites and blacks.
- **Histogram** sets levels for each color, by hand or automatically, and removes color casts. Click
  something that should be neutral gray to correct the whole picture.
- **Curves** shapes the whole picture or a single color. You can also drag up or down on the
  picture itself to brighten or darken that tone.

![The Eiffel Tower at dusk, with the Curves panel open](docs/images/curves.jpg)

A before/after split view shows your changes, and you can undo and redo them.

## Fine detail

- **Sharpening** has five presets, from Very Light to Very Strong, and full manual control.
- **Grain Reduction** softens film grain with a single slider.
- **Exposure Merge** scans a frame a second time with a longer exposure, then combines both scans to
  bring out detail in the darkest parts of the film.
- **Loupe** magnifies any spot, so you can judge dust, grain and sharpness up close. Lock it in
  place while you adjust the settings.

## PCs, laptops and tablets

ScannerCraft supports PCs, and tablets or laptops with a touchscreen. **Touchscreen Mode** makes the
buttons and text larger.

## Focus and color calibration

**Holder Focus Tuning** guides you through a few test scans and tells you which holder height is
sharpest at each corner.

**IT8 calibration** (Still in development) measures your scanner's color with an IT8 target and
creates an ICC profile for it.

## Saving your pictures

Save as **TIFF**, **DNG**, **JPEG**, **JPEG 2000**, **PNG**, **PSD** or **PDF**, in up to 16 bits per
channel. Add a second format to get two files from each scan, such as a TIFF for your archive and a
JPEG to share. TIFF, JPEG and PNG files can also carry your title, caption, keywords, copyright and
film stock.

## Learn more

- [Download ScannerCraft](https://github.com/ConfusionMatrix0/ScannerCraft/releases)
- [Release notes](RELEASE-NOTES.md)
- [Technical documentation](research/README.md)

ScannerCraft is available under the [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE) license, with
[credits for third-party work](THIRD-PARTY-NOTICES.md). It is an independent project, not affiliated
with or endorsed by Seiko Epson, Eastman Kodak, Fujifilm or any other company named here. Product
names belong to their owners.
