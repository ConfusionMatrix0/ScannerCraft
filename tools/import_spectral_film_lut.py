#!/usr/bin/env python3
"""Convert MIT-licensed `JanLohse/spectral_film_lut` H&D characteristic curves into
a `FILMDB 1` film profile database for `ScannerCraft`.

Source data attribution:
  JanLohse/spectral_film_lut (MIT License, Copyright (c) 2026 Jan Lohse)
  https://github.com/JanLohse/spectral_film_lut

Physics:
  Each stock's datasheet H&D curve maps log10(exposure) -> Status M density D_c.
  Subtracting D_min gives relative transmission T_rel = 10^-(D - D_min) in [T_min, 1].
  Our FILMDB 1 x-axis is normalised inverted transmission x = (1 - T_rel) / (1 - T_min),
  with T_min = 10^-span; each profile's SPAN line records span per channel (density units),
  and our y-axis is linear-light target output (u^exp_gamma)^2.2 where u in [0, 1] is
  normalised log10(exposure) across the stock's usable latitude.

Usage:
  python tools/import_spectral_film_lut.py <path-to-spectral_film_lut> [out.filmdb]
"""

from __future__ import annotations

import ast
import math
import pathlib
import sys
from typing import Any

GAMMA_REF = 2.2
STEPS = 24
EXP_GAMMAS = (1.85, 1.38, 1.0, 0.72, 0.50)
SCANNER_SRC = "EpsonV700"


def _eval_node(node: ast.AST, env: dict[str, Any]) -> Any:
    """Safely evaluate literal expressions and simple module-level dict/list references."""
    if isinstance(node, ast.Name) and node.id in env:
        return env[node.id]
    if isinstance(node, ast.Subscript):
        val = _eval_node(node.value, env)
        idx = _eval_node(node.slice, env)
        return val[idx]
    if isinstance(node, ast.List):
        return [_eval_node(e, env) for e in node.elts]
    if isinstance(node, ast.Tuple):
        return tuple(_eval_node(e, env) for e in node.elts)
    if isinstance(node, ast.Dict):
        return {
            _eval_node(k, env): _eval_node(v, env)
            for k, v in zip(node.keys, node.values)
            if k is not None
        }
    return ast.literal_eval(node)


def parse_film_module(path: pathlib.Path) -> dict[str, Any] | None:
    """Extract FilmData(...) keyword arguments safely via AST (no code execution)."""
    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    env: dict[str, Any] = {}
    for node in tree.body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            target_name = node.targets[0].id
            if isinstance(node.value, ast.Call):
                fn = node.value.func
                fn_name = fn.id if isinstance(fn, ast.Name) else getattr(fn, "attr", "")
                if fn_name == "FilmData":
                    kwargs: dict[str, Any] = {}
                    for kw in node.value.keywords:
                        if kw.arg is None:
                            continue
                        try:
                            kwargs[kw.arg] = _eval_node(kw.value, env)
                        except (ValueError, SyntaxError, KeyError, TypeError, IndexError):
                            pass
                    return kwargs
            else:
                try:
                    env[target_name] = _eval_node(node.value, env)
                except (ValueError, SyntaxError, KeyError, TypeError, IndexError):
                    pass
    return None


def split_brand_iso(name: str, manufacturer: str, iso: Any) -> tuple[str, str, str]:
    """Split display name like 'Kodak Portra 400' into (vendor, brand, iso_str)."""
    vendor = manufacturer or "Other"
    if vendor.lower() == "fuji":
        vendor = "Fujifilm"
    rest = name.strip()
    for prefix in (vendor, manufacturer, "Fuji", "Fujifilm", "Kodak", "Agfa", "Ilford"):
        if prefix and rest.lower().startswith(prefix.lower() + " "):
            rest = rest[len(prefix) :].strip()
            break
    iso_str = str(int(iso)) if isinstance(iso, (int, float)) and iso > 0 else "<Standard>"
    # Strip trailing ISO token from brand if it duplicates iso_str (e.g. 'Portra 400' -> 'Portra')
    parts = rest.split()
    if len(parts) >= 2 and parts[-1] == iso_str:
        brand = " ".join(parts[:-1])
    else:
        brand = rest or "Other"
    return vendor, brand, iso_str


def resample_hd_channel(hd: dict[float, float], exp_gamma: float) -> list[tuple[float, float]]:
    """Convert one channel's H&D curve {logE: density} into a monotonic FILMDB 1 curve."""
    return resample_hd_channel_span(hd, exp_gamma)[0]


def resample_hd_channel_span(
    hd: dict[float, float], exp_gamma: float
) -> tuple[list[tuple[float, float]], float]:
    """As `resample_hd_channel`, plus the curve's density span d_hi - d_lo (the x-axis scale:
    x = 1 sits at transmission 10^-span)."""
    pts = sorted((float(k), float(v)) for k, v in hd.items())
    if len(pts) < 2:
        return [(0.0, 0.0), (1.0, 1.0)], 0.0

    # Trim flat unexposed fog floor and saturated shoulder plateau (1%..99% of d_span)
    d_min = min(v for _, v in pts)
    d_max = max(v for _, v in pts)
    d_span = max(d_max - d_min, 0.05)

    # Enforce monotone non-decreasing density along logE
    mono: list[tuple[float, float]] = []
    running_d = d_min
    for log_e, d in pts:
        running_d = max(running_d, d)
        mono.append((log_e, running_d))

    # Find usable logE bounds where density rises above D_min + 0.02 * span
    lo_e = mono[0][0]
    for log_e, d in mono:
        if d >= d_min + 0.015 * d_span:
            lo_e = log_e
            break
    hi_e = mono[-1][0]
    for log_e, d in reversed(mono):
        if d <= d_max - 0.005 * d_span:
            hi_e = log_e
            break
    if hi_e <= lo_e:
        lo_e, hi_e = mono[0][0], mono[-1][0]

    def interp_d(le: float) -> float:
        if le <= mono[0][0]:
            return mono[0][1]
        if le >= mono[-1][0]:
            return mono[-1][1]
        for i in range(len(mono) - 1):
            x0, y0 = mono[i]
            x1, y1 = mono[i + 1]
            if x0 <= le <= x1:
                t = (le - x0) / max(x1 - x0, 1e-9)
                return y0 + t * (y1 - y0)
        return mono[-1][1]

    d_lo = interp_d(lo_e)
    d_hi = max(interp_d(hi_e), d_lo + 0.1)
    t_min = 10.0 ** (-(d_hi - d_lo))
    denom = max(1.0 - t_min, 1e-9)

    out: list[tuple[float, float]] = []
    prev_x = -1.0
    for k in range(STEPS + 1):
        u = k / STEPS
        le = lo_e + u * (hi_e - lo_e)
        dd = max(interp_d(le) - d_lo, 0.0)
        t_rel = max(10.0 ** (-dd), t_min)
        x = min(max((1.0 - t_rel) / denom, 0.0), 1.0)
        if k == 0:
            x = 0.0
        elif k == STEPS:
            x = 1.0
        elif x <= prev_x + 1e-4:
            x = min(prev_x + 1e-4, 1.0 - 1e-4 * (STEPS - k))
        prev_x = x
        y_disp = min(max(u**exp_gamma, 0.0), 1.0)
        y_lin = y_disp**GAMMA_REF
        out.append((x, y_lin))
    return out, d_hi - d_lo


def convert_repo(repo_dir: pathlib.Path) -> tuple[str, int]:
    pkg = repo_dir / "src" / "spectral_film_lut"
    lines = [
        "FILMDB 1",
        "# Sensitometric film stock database for ScannerCraft (FILMDB 1 format).",
        "# Derived from digitized manufacturer H&D characteristic curves in:",
        "#   JanLohse/spectral_film_lut (MIT License, Copyright (c) 2026 Jan Lohse)",
        "#   https://github.com/JanLohse/spectral_film_lut",
        "ALIAS\tEpsonV800\tEpsonV700",
    ]
    count = 0
    for sub, is_mono in (("negative_film", False), ("bw_negative_film", True)):
        folder = pkg / sub
        if not folder.is_dir():
            continue
        for py in sorted(folder.glob("*.py")):
            if py.name == "__init__.py":
                continue
            data = parse_film_module(py)
            if not data:
                continue
            dc = data.get("sensiometric_curve") or data.get("density_curve")
            if not dc:
                continue
            if isinstance(dc, dict):
                ch_hds = [dc, dc, dc]
            elif isinstance(dc, list) and len(dc) == 3:
                ch_hds = dc
            elif isinstance(dc, list) and len(dc) == 1:
                ch_hds = [dc[0], dc[0], dc[0]]
            else:
                continue
            name = str(data.get("name", py.stem))
            vendor, brand, iso_str = split_brand_iso(
                name, str(data.get("manufacturer", "Other")), data.get("iso")
            )
            mono_tag = "\tmono" if is_mono else ""
            lines.append(
                f"PROFILE\t{SCANNER_SRC}\t{vendor}\t{brand}\t{iso_str}\t{name}{mono_tag}"
            )
            # each channel's density span (x = 1 sits at transmission 10^-span)
            spans = [resample_hd_channel_span(hd, 1.0)[1] for hd in ch_hds]
            lines.append("SPAN\t" + "\t".join(f"{s:.6f}" for s in spans))
            for exp_g in EXP_GAMMAS:
                ch_curves = [resample_hd_channel(hd, exp_g) for hd in ch_hds]
                n = len(ch_curves[0])
                lines.append(f"CURVE\t{n}")
                for i in range(n):
                    rx, ry = ch_curves[0][i]
                    gx, gy = ch_curves[1][i]
                    bx, by = ch_curves[2][i]
                    lines.append(
                        f"PT\t{rx:.6f}\t{ry:.6f}\t{gx:.6f}\t{gy:.6f}\t{bx:.6f}\t{by:.6f}"
                    )
            lines.append("END")
            count += 1
    return "\n".join(lines) + "\n", count


def main() -> int:
    if len(sys.argv) < 2:
        print(
            "Usage: python tools/import_spectral_film_lut.py <spectral_film_lut_dir> [out.filmdb]",
            file=sys.stderr,
        )
        return 2
    repo_dir = pathlib.Path(sys.argv[1])
    out_path = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else pathlib.Path("profiles.filmdb")
    text, count = convert_repo(repo_dir)
    out_path.write_text(text, encoding="utf-8", newline="\n")
    print(f"Wrote {out_path} ({count} sensitometric film stock profiles)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
