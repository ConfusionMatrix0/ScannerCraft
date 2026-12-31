# Release notes

## ScannerCraft 0.1.1 (2026-12-30)

A small update that fixes custom film profiles and the information written into saved files.

- **Film profiles:** a profile you make from an included film now looks like that film until you
  change something. Before, it came out darker. Changes saved under the name of the generic film
  are now used too.
- **File information:** saved files name the scanner that was used. Pictures from a camera or
  another scanner keep their own name and are no longer marked as Epson scans. Negatives without
  a chosen film no longer get the film name `Other Other <Standard>`.
- **Color depth menu:** the 16-bit options say "(B&W)", and a tip explains each option.
- **Start screen:** two large buttons, **Open Picture** and **Prescan**, explain how to begin.
- **Zoom In button:** Sharpening, Grain Reduction and Software Dust can only be seen when you
  zoom in. Their panels now have a button for it.
- **Choosing a film:** the Negative panel now lists color and black-and-white films together.
  If the film and the color depth don't match, ScannerCraft changes the other one and tells you.
  "Other / Other / `<Standard>`" is now called "Generic color film".
- **Film base:** a **Pick** button in the Negative panel lets you click bare film to set it.
- **The bar below the preview** now has titles: Position over the coordinates, and Black point,
  White point and Film base over the icons. In each group of icons the first one shows the point
  and the next one sets it.
- **Expert Settings:** Output in pixels is right when Zoom % is not 100.
- **Scanner Status** says "No scanner" when none is connected, and shows a progress bar only while
  something is running.
- **Clearer names:**

  | New | Before |
  |---|---|
  | Auto Levels (top bar) | Auto |
  | Remove color cast | CCR |
  | Film Exposure (Negative panel) | Exposure |
  | Negative Profile Editor, Slide Profile Editor | Edit / Save Custom Profile |
  | Resolution | Preset and Res. |
  | Auto Fit (Frame menu) | Fit & Straighten Frame |
  | Preferences (window) | Options |
  | Scan Source | Scanmode |
  | Prints and paper | Reflective |
  | Film in holder, Film on glass | Transparency: Holder, Transparency: Glass |
  | Positive (slides, prints) | Positive |
  | B&W Mix (panel and menu) | Color to Gray |
  | Software Dust (panel and menu) | Software Dust Removal |
  | Scan Infrared Preview | Scan IR Preview |
  | Scan Exposure Merge Preview | Scan ME Preview |

- **Help ▸ Shortcuts** explains each shortcut in plain words.
- More tips, and clearer wording in several messages.

### Updating

- **Windows installer:** run it; it replaces the old version.
- **Other packages:** use the new files in place of the old ones.

Your settings and film profiles are stored separately and are kept.

### Downloads

| System | File |
|---|---|
| Windows, installer | `ScannerCraft-0.1.1-windows-x86_64-setup.exe` |
| Windows, no installation | `ScannerCraft-0.1.1-windows-x86_64.zip` |
| Linux (x86-64, glibc 2.35 or newer) | `ScannerCraft-0.1.1-linux-x86_64.tar.gz` |
| macOS 12 or newer (Apple Silicon) | `ScannerCraft-0.1.1-macos-arm64.dmg` |

The programs don’t have a publisher’s certificate, so your system may warn you the first time:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** open the app once and dismiss the warning, then click **Open Anyway** in
  **System Settings > Privacy & Security**. If it still won’t open, run
  `xattr -cr /Applications/ScannerCraft.app` in Terminal.

For scanner setup, tested systems and known limits, see the notes for 0.1.0.

## ScannerCraft 0.1.0 (2026-12-30)

The first release of ScannerCraft, a desktop app and command-line tool for scanning film with
the Epson GT-X980. You can scan single frames or a whole film holder, or work on a saved scan
without the scanner.

### What you can do

- **Scan.** Prescan a holder, let ScannerCraft find the frames, then scan one frame or all of
  them. Scans can include the infrared channel.
- **Keep the raw scan.** Save the whole holder as one TIFF or DNG and open it again later.
  ScannerCraft finds the frames in it, so you can try other settings without scanning again.
- **Convert negatives.** Choose from 27 film profiles (25 color, 2 black-and-white) or make
  your own. The film base is estimated for you, or you can sample it yourself.
- **Scan slides.** Color settings are included for Kodachrome 64, Ektachrome 100D, Velvia 50
  and 100, Provia 100F and Astia 100F.
- **Remove dust.** IR Dust uses the infrared channel and can clean a negative without
  inverting it. Software Dust works without infrared, for example on silver-based
  black-and-white film. Both can mark the dust in the preview; when you save, the dust is
  removed instead.
- **Edit.** Levels, curves, highlights and shadows, black-and-white mix, sharpening, grain
  reduction and spot retouching, with undo and presets.
- **Merge exposures.** Exposure Merge adds a second, longer exposure to recover detail in
  dense film.
- **Manage color.** ICC profiles, and scanner calibration with an IT8 target (Still in development).
- **Save** as TIFF, DNG, JPEG, JPEG 2000, PNG, PSD or PDF, in two formats at once if you like.
- **Open other files.** TIFF, Linear DNG and many camera RAW formats.

### Downloads

| System | File |
|---|---|
| Windows, installer | `ScannerCraft-0.1.0-windows-x86_64-setup.exe` |
| Windows, no installation | `ScannerCraft-0.1.0-windows-x86_64.zip` |
| Linux (x86-64, glibc 2.35 or newer) | `ScannerCraft-0.1.0-linux-x86_64.tar.gz` |
| macOS 12 or newer (Apple Silicon) | `ScannerCraft-0.1.0-macos-arm64.dmg` |

The programs don’t have a publisher’s certificate, so your system may warn you the first time:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** open the app once and dismiss the warning, then click **Open Anyway** in
  **System Settings > Privacy & Security**. If it still won’t open, run
  `xattr -cr /Applications/ScannerCraft.app` in Terminal.

### Before you scan

- **Windows:** install Epson’s normal scanner driver. Don’t replace the USB driver.
- **Linux:** if you see “USB: permission denied”, follow section 2 of `README-Linux.txt`.
- **If a scan stops partway,** close other scanning software, such as **Epson Event Manager**,
  and try again.

### What has been tested

- **Scanner:** the Epson GT-X980. The Perfection V800 and V850 use the same settings, but
  we haven’t tried either. Other listed scanners are recognized but can’t scan yet.
- **Windows:** prescan, scan, batch scan, infrared, Exposure Merge and cancel all work with
  the scanner.
- **Linux:** we have only scanned inside WSL 2, not on a normal Linux installation.
- **macOS:** initial testing on an M4 MacBook Pro with macOS 26.6.2, including a scan with the
  GT-X980 and opening large files.

### Known limits

- Scanning prints (Reflective) and sheet film on the glass from the desktop app hasn’t been
  tested with the scanner.
- If one frame in a batch fails, the batch stops there. The message says how many files were
  saved.
- On Windows without a graphics driver, previews can be slower because the processor does the
  work.
- On Linux, a second user of the same computer may be told that the scanner is in use.

### If something goes wrong

**Help > About ScannerCraft > Show Log File** opens the log folder. If the scanner isn’t found,
run `ScannerCraft-Diagnostics` and add its output to your report. Logs can contain the names
and folders of your files, so read them before you share them.

ScannerCraft is an independent project, not affiliated with or endorsed by Seiko Epson
Corporation.
