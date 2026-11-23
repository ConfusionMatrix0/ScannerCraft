#!/usr/bin/env python3
"""GT-X980 film stock calibration tool (`FILMDB 1` format).

Builds calibrated per-channel negative inversion curves directly from raw linear
16-bit TIFF scans (e.g. from `scannercraft-cli` or `ScannerCraft` in 48 Bit HDR RAW mode).
Zero third-party dependencies (Python stdlib only).

Two calibration workflows:
  1. Bracketed grey-card / step-wedge patches (most accurate):
     python tools/calibrate_film.py \\
       --vendor Kodak --brand Portra --iso 400 \\
       --base unexposed_base.tif \\
       --steps step1.tif step2.tif step3.tif step4.tif step5.tif \\
       --out ~/.scannercraft/profiles.filmdb --append

  2. Single raw negative frame (measures per-channel D_min / D_max density range):
     python tools/calibrate_film.py \\
       --vendor Kodak --brand Portra --iso 400 \\
       --frame raw_negative.tif \\
       --out ~/.scannercraft/profiles.filmdb --append
"""

from __future__ import annotations

import argparse
import math
import pathlib
import struct
import sys

GAMMA_REF = 2.2
STEPS = 20
EXP_GAMMAS = (1.85, 1.38, 1.0, 0.72, 0.50)


def read_tiff16_rgb(path: pathlib.Path) -> tuple[int, int, list[tuple[int, int, int]]]:
    """Read an uncompressed 16-bit RGB or grayscale TIFF (little or big endian)."""
    data = path.read_bytes()
    if len(data) < 8:
        raise ValueError(f"{path}: file too small to be a TIFF")
    if data[:2] == b"II":
        end = "<"
    elif data[:2] == b"MM":
        end = ">"
    else:
        raise ValueError(f"{path}: not a TIFF file")
    magic = struct.unpack_from(f"{end}H", data, 2)[0]
    if magic != 42:
        raise ValueError(f"{path}: unsupported TIFF magic {magic}")

    ifd_off = struct.unpack_from(f"{end}I", data, 4)[0]
    n_entries = struct.unpack_from(f"{end}H", data, ifd_off)[0]
    tags: dict[int, tuple[int, int, bytes]] = {}
    for i in range(n_entries):
        off = ifd_off + 2 + 12 * i
        tag, typ, count = struct.unpack_from(f"{end}HHI", data, off)
        val_bytes = data[off + 8 : off + 12]
        tags[tag] = (typ, count, val_bytes)

    type_sizes = {1: 1, 2: 1, 3: 2, 4: 4, 5: 8}
    type_fmts = {1: "B", 3: "H", 4: "I"}

    def get_vals(tag: int, default: list[int] | None = None) -> list[int]:
        if tag not in tags:
            return default if default is not None else []
        typ, count, vb = tags[tag]
        sz = type_sizes.get(typ, 1) * count
        fmt = type_fmts[typ]
        if sz <= 4:
            return list(struct.unpack_from(f"{end}{count}{fmt}", vb, 0))
        ptr = struct.unpack_from(f"{end}I", vb, 0)[0]
        return list(struct.unpack_from(f"{end}{count}{fmt}", data, ptr))

    w = get_vals(256)[0]
    h = get_vals(257)[0]
    bps = get_vals(258, [16])
    comp = get_vals(259, [1])[0]
    spp = get_vals(277, [len(bps)])[0]
    if comp != 1:
        raise ValueError(f"{path}: compressed TIFF (compression={comp}) is not supported")
    if bps[0] != 16:
        raise ValueError(f"{path}: expected 16-bit TIFF, got {bps[0]}-bit")
    if spp not in (1, 3):
        raise ValueError(f"{path}: expected 1 or 3 channels, got {spp}")

    strip_offsets = get_vals(273)
    strip_counts = get_vals(279)
    raw = bytearray()
    for so, sc in zip(strip_offsets, strip_counts):
        raw.extend(data[so : so + sc])
    total_samples = w * h * spp
    samples = struct.unpack_from(f"{end}{total_samples}H", raw, 0)

    # Subsample if huge so calibration runs in < 1 second
    step = max(1, int(math.sqrt((w * h) / 60_000)))
    pixels: list[tuple[int, int, int]] = []
    for y in range(0, h, step):
        row_off = y * w * spp
        for x in range(0, w, step):
            idx = row_off + x * spp
            if spp == 3:
                pixels.append((samples[idx], samples[idx + 1], samples[idx + 2]))
            else:
                v = samples[idx]
                pixels.append((v, v, v))
    return w, h, pixels


def channel_percentile(pixels: list[tuple[int, int, int]], pct: float) -> tuple[float, float, float]:
    out = []
    for c in range(3):
        vals = sorted(p[c] for p in pixels)
        i = min(max(int(round((len(vals) - 1) * pct)), 0), len(vals) - 1)
        out.append(vals[i] / 65535.0)
    return (out[0], out[1], out[2])


def fit_from_steps(
    base_rgb: tuple[float, float, float],
    step_rgbs: list[tuple[float, float, float]],
) -> list[list[list[tuple[float, float]]]]:
    """Build 5 exposure curves from measured clear film base + ordered step patches."""
    # Sort patches from brightest raw (lowest density, shadow) to darkest raw (densest, highlight)
    ordered = sorted(step_rgbs, key=lambda p: sum(p), reverse=True)
    # Prepend film base as step 0 (u = 0)
    all_pts = [base_rgb] + ordered
    n_steps = len(all_pts) - 1

    curves = []
    for exp_g in EXP_GAMMAS:
        ch_curves = []
        for c in range(3):
            w_c = max(base_rgb[c], 1e-5)
            b_c = min(p[c] for p in all_pts)
            span = max(w_c - b_c, 1e-5)
            raw_xy: list[tuple[float, float]] = []
            for k, rgb in enumerate(all_pts):
                u = k / n_steps
                x = min(max((w_c - rgb[c]) / span, 0.0), 1.0)
                y_disp = min(max(u**exp_g, 0.0), 1.0)
                raw_xy.append((x, y_disp**GAMMA_REF))
            # Ensure strictly increasing x
            raw_xy.sort(key=lambda t: t[0])
            clean: list[tuple[float, float]] = [(0.0, 0.0)]
            for x, y in raw_xy[1:-1]:
                if x > clean[-1][0] + 1e-4 and x < 1.0 - 1e-4:
                    clean.append((x, max(y, clean[-1][1])))
            clean.append((1.0, 1.0))
            ch_curves.append(clean)
        # Resample all 3 channels to equal point counts for FILMDB 1
        resampled = [resample_linear(ch, STEPS + 1) for ch in ch_curves]
        curves.append(resampled)
    return curves


def resample_linear(pts: list[tuple[float, float]], n: int) -> list[tuple[float, float]]:
    out: list[tuple[float, float]] = []
    for k in range(n):
        t = k / (n - 1)
        idx = t * (len(pts) - 1)
        i0 = int(math.floor(idx))
        i1 = min(i0 + 1, len(pts) - 1)
        f = idx - i0
        x = pts[i0][0] * (1.0 - f) + pts[i1][0] * f
        y = pts[i0][1] * (1.0 - f) + pts[i1][1] * f
        out.append((x, y))
    return out


def fit_from_frame(
    pixels: list[tuple[int, int, int]],
) -> list[list[list[tuple[float, float]]]]:
    """Measure per-channel D_min / D_max from a single raw negative frame and build 5 curves."""
    w_rgb = channel_percentile(pixels, 0.995)
    b_rgb = channel_percentile(pixels, 0.005)
    t_mins = [min(max(b_rgb[c] / max(w_rgb[c], 1e-5), 0.003), 0.25) for c in range(3)]
    print(
        f"Measured film base W=({w_rgb[0]:.4f}, {w_rgb[1]:.4f}, {w_rgb[2]:.4f}), "
        f"densest B=({b_rgb[0]:.4f}, {b_rgb[1]:.4f}, {b_rgb[2]:.4f}), "
        f"T_min=({t_mins[0]:.4f}, {t_mins[1]:.4f}, {t_mins[2]:.4f})"
    )
    curves = []
    for exp_g in EXP_GAMMAS:
        ch_curves = []
        for c in range(3):
            tm = t_mins[c]
            pts = []
            for k in range(STEPS + 1):
                u = k / STEPS
                t_rel = tm**u
                x = (1.0 - t_rel) / (1.0 - tm)
                y_lin = (u**exp_g) ** GAMMA_REF
                pts.append((x, y_lin))
            ch_curves.append(pts)
        curves.append(ch_curves)
    return curves


def format_profile(
    source: str,
    vendor: str,
    brand: str,
    iso: str,
    curves: list[list[list[tuple[float, float]]]],
    mono: bool,
) -> str:
    name = f"{vendor} {brand} {iso}"
    m = "\tmono" if mono else ""
    lines = [f"PROFILE\t{source}\t{vendor}\t{brand}\t{iso}\t{name}{m}"]
    for ch_curves in curves:
        n = len(ch_curves[0])
        lines.append(f"CURVE\t{n}")
        for i in range(n):
            rx, ry = ch_curves[0][i]
            gx, gy = ch_curves[1][i]
            bx, by = ch_curves[2][i]
            lines.append(f"PT\t{rx:.6f}\t{ry:.6f}\t{gx:.6f}\t{gy:.6f}\t{bx:.6f}\t{by:.6f}")
    lines.append("END")
    return "\n".join(lines) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description="Calibrate a FILMDB 1 film profile from raw GT-X980 TIFF scans.")
    ap.add_argument("--source", default="EpsonV700", help="Scanner profile source (default: EpsonV700)")
    ap.add_argument("--vendor", required=True, help="Film vendor (e.g. Kodak, Fujifilm, Ilford)")
    ap.add_argument("--brand", required=True, help="Film brand/type (e.g. Portra, Gold, HP5 Plus)")
    ap.add_argument("--iso", required=True, help="ISO/ASA label (e.g. 400, 200, <Standard>)")
    ap.add_argument("--mono", action="store_true", help="Mark profile as B&W monochrome")
    ap.add_argument("--base", type=pathlib.Path, help="Raw 16-bit TIFF of clear unexposed film base")
    ap.add_argument("--steps", type=pathlib.Path, nargs="+", help="Raw 16-bit TIFFs of bracketed/step-wedge patches")
    ap.add_argument("--frame", type=pathlib.Path, help="Single raw 16-bit negative scan (alternative to --base/--steps)")
    ap.add_argument("--out", type=pathlib.Path, required=True, help="Output .filmdb file path")
    ap.add_argument("--append", action="store_true", help="Append profile to an existing .filmdb file")
    args = ap.parse_args()

    if args.base and args.steps:
        _, _, base_px = read_tiff16_rgb(args.base)
        base_rgb = channel_percentile(base_px, 0.5)
        step_rgbs = [channel_percentile(read_tiff16_rgb(p)[2], 0.5) for p in args.steps]
        curves = fit_from_steps(base_rgb, step_rgbs)
    elif args.frame:
        _, _, px = read_tiff16_rgb(args.frame)
        curves = fit_from_frame(px)
    else:
        ap.error("Provide either (--base and --steps) or --frame")

    block = format_profile(args.source, args.vendor, args.brand, args.iso, curves, args.mono)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    if args.append and args.out.exists():
        existing = args.out.read_text(encoding="utf-8")
        if not existing.endswith("\n"):
            existing += "\n"
        args.out.write_text(existing + block, encoding="utf-8", newline="\n")
    else:
        header = "FILMDB 1\n# Calibrated on GT-X980 with tools/calibrate_film.py\nALIAS\tEpsonV800\tEpsonV700\n"
        args.out.write_text(header + block, encoding="utf-8", newline="\n")
    print(f"Wrote calibrated profile '{args.vendor} {args.brand} {args.iso}' to {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
