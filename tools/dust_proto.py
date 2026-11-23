"""Prototype: software dust, hair and scratch removal for B&W silver film (no infrared).

Detection runs on the RAW scan (the uninverted negative, linear 16-bit grey); repair runs
on the positive of the same frame, which has the same geometry. Only numpy and Pillow.

    python -I tools/dust_proto.py RAW.tif POSITIVE.tif OUT_DIR [--polarity dark|both]

Writes OUT_DIR/<name>_marks.png (positive with detections in red), <name>_fixed.png
(repaired positive), <name>_compare.png (crops: before | marks | after) and prints the
component statistics. Method notes: research/software-dust-removal.md (prototype section).

Method
1. L = log2(raw + 1): grain and dust contrast are roughly additive in density.
2. Grain level: high-pass residual of L (minus a 5 x 5 box mean); its robust spread
   (1.4826 x median absolute value) per 32 x 32 tile, smoothed: sigma(x, y).
3. Contrast: black top-hat (grey closing minus L) at two square sizes (7 and 21 px):
   dark-in-raw features narrower than the window. Dust, hairs and fibres block light, so
   they are dark on the negative (bright on the positive). Score = top-hat / sigma.
4. Hysteresis: seeds score >= T_HI, grown through score >= T_LO; 8-connected components.
5. Each component is kept or dropped on its features: area, peak score, length (hairs and
   scratches are long and thin), and flatness (an opaque speck hides the grain inside it).
6. Repair on the positive: each kept component (grown by 2 px) is replaced by the nearby
   patch whose surrounding ring matches best, shifted to the ring's mean, so the fill
   carries real grain. Long components are repaired in pieces along their length.
"""
import struct
import sys
import zlib
from collections import deque

import numpy as np
from numpy.lib.stride_tricks import sliding_window_view
from PIL import Image

import os
T_HI = float(os.environ.get('T_HI', 14.0))
T_LO = float(os.environ.get('T_LO', 6.0))
T_HOT = float(os.environ.get('T_HOT', 7.0))
BUSY = float(os.environ.get('BUSY', 0.06))
SURVIVE = float(os.environ.get('SURVIVE', 0.12))
CROWD = int(os.environ.get('CROWD', 8))            # other candidates within 120 px
OUTLIER = float(os.environ.get('OUTLIER', 2.0))    # peak / strongest structure around
SIDE = float(os.environ.get('SIDE', 0.2))          # log2 tone step across a long component
TAIL = float(os.environ.get('TAIL', 1.3))          # compact specks: x local grain extreme
EDGE = 24
MIN_AREA = 5
SCALES = (7, 21)


# ----------------------------------------------------------------------------- TIFF
def read_tiff(path):
    f = open(path, 'rb')
    bo = {b'II': '<', b'MM': '>'}[f.read(2)]
    _, ifd = struct.unpack(bo + 'HI', f.read(6))
    f.seek(ifd)
    n = struct.unpack(bo + 'H', f.read(2))[0]
    types = {1: ('B', 1), 3: ('H', 2), 4: ('I', 4), 5: ('II', 8)}
    tags = {}
    for _ in range(n):
        tag, typ, cnt, val = struct.unpack(bo + 'HHI4s', f.read(12))
        fmt, size = types.get(typ, ('B', 1))
        if typ == 5:
            continue
        if size * cnt <= 4:
            vals = list(struct.unpack(bo + fmt * cnt, val[:size * cnt]))
        else:
            pos = struct.unpack(bo + 'I', val)[0]
            here = f.tell()
            f.seek(pos)
            vals = list(struct.unpack(bo + fmt * cnt, f.read(size * cnt)))
            f.seek(here)
        tags[tag] = vals
    w, h = tags[256][0], tags[257][0]
    bps, spp, comp = tags[258][0], tags.get(277, [1])[0], tags.get(259, [1])[0]
    assert bps == 16 and spp == 1 and comp in (1, 8, 32946), (bps, spp, comp)
    data = bytearray()
    for off, cnt in zip(tags[273], tags[279]):
        f.seek(off)
        d = f.read(cnt)
        data += zlib.decompress(d) if comp != 1 else d
    a = np.frombuffer(bytes(data), dtype=bo + 'u2')[: w * h].reshape(h, w)
    if tags.get(317, [1])[0] == 2:
        a = np.cumsum(a.astype(np.uint32), axis=1).astype(np.uint16)
    return a.astype(np.float32)


# ------------------------------------------------------------------------- filters
def box(a, k):
    """Mean over a k x k square (edges replicated)."""
    p = k // 2
    ap = np.pad(a, p, mode='edge').astype(np.float64)
    c = ap.cumsum(0).cumsum(1)
    c = np.pad(c, ((1, 0), (1, 0)))
    s = c[k:, k:] - c[:-k, k:] - c[k:, :-k] + c[:-k, :-k]
    return (s / (k * k)).astype(np.float32)


def _sep(a, k, fn):
    p = k // 2
    for ax in (0, 1):
        pad = [(p, p) if i == ax else (0, 0) for i in range(2)]
        a = fn(sliding_window_view(np.pad(a, pad, mode='edge'), k, axis=ax), axis=-1)
    return a


def closing(a, k):
    return _sep(_sep(a, k, np.max), k, np.min)


def grain_sigma(L, tile=32):
    hp = L - box(L, 5)
    h, w = L.shape
    th, tw = (h + tile - 1) // tile, (w + tile - 1) // tile
    hpp = np.pad(np.abs(hp), ((0, th * tile - h), (0, tw * tile - w)), mode='edge')
    t = hpp.reshape(th, tile, tw, tile).transpose(0, 2, 1, 3).reshape(th, tw, -1)
    s = 1.4826 * np.median(t, axis=-1)
    s = np.repeat(np.repeat(s, tile, 0), tile, 1)[:h, :w]
    return np.maximum(box(s, tile + 1), 1e-4), hp


def local_quantile(a, q, tile=48):
    """The q-quantile of `a` per tile, smoothed: how strong features usually are here."""
    h, w = a.shape
    th, tw = (h + tile - 1) // tile, (w + tile - 1) // tile
    ap = np.pad(a, ((0, th * tile - h), (0, tw * tile - w)), mode='edge')
    t = ap.reshape(th, tile, tw, tile).transpose(0, 2, 1, 3).reshape(th, tw, -1)
    v = np.quantile(t, q, axis=-1)
    # a tile's value also reflects its neighbours (3 x 3 tiles, maximum), so a defect
    # sitting in one tile cannot raise its own reference much
    v = np.maximum.reduce([np.roll(np.roll(np.pad(v, 1, mode='edge'), dy, 0), dx, 1)[1:-1, 1:-1]
                           for dy in (-1, 0, 1) for dx in (-1, 0, 1)])
    v = np.repeat(np.repeat(v, tile, 0), tile, 1)[:h, :w]
    return box(v, tile + 1)


def detect(L, both=False):
    """Grain-normalised dark-in-raw contrast (z score), on a lightly smoothed image."""
    Ls = box(L, 3)                       # tame single-grain extremes
    sigma, hp = grain_sigma(L)
    sig_s = grain_sigma(Ls)[0]
    th = np.maximum.reduce([closing(Ls, k) - Ls for k in SCALES])
    if both:
        th = np.maximum(th, np.maximum.reduce([Ls + closing(-Ls, k) for k in SCALES]))
    z = th / sig_s
    m = EDGE
    z[:m, :] = 0
    z[-m:, :] = 0
    z[:, :m] = 0
    z[:, -m:] = 0
    return z, sigma, hp


def context(pts, z, L, near=4, far=16):
    """Around a component (a ring 4..16 px out, itself excluded): the share of strong
    structure (busyness), the 99th percentile of the score (the strongest picture
    structure nearby), and the tone step between its two sides (a picture edge it runs
    along), measured 6 px out along its minor axis."""
    h, w = z.shape
    y0, y1 = max(pts[:, 0].min() - far, 0), min(pts[:, 0].max() + far + 1, h)
    x0, x1 = max(pts[:, 1].min() - far, 0), min(pts[:, 1].max() + far + 1, w)
    m = np.zeros((y1 - y0, x1 - x0), bool)
    m[pts[:, 0] - y0, pts[:, 1] - x0] = True
    grown = dilate(m, near)
    ring = dilate(m, far) & ~grown
    zr = z[y0:y1, x0:x1][ring]
    busy = float((zr >= T_HOT).mean()) if zr.size else 0.0
    ring99 = float(np.percentile(zr, 99)) if zr.size else 0.0
    ys, xs = pts[:, 0].astype(float), pts[:, 1].astype(float)
    if len(pts) > 2:
        ev, vec = np.linalg.eigh(np.cov(np.vstack([xs, ys])))
        nx, ny = vec[:, 0]                          # minor axis = normal of a line
    else:
        nx, ny = 1.0, 0.0
    a = L[np.clip((ys + 6 * ny).astype(int), 0, h - 1), np.clip((xs + 6 * nx).astype(int), 0, w - 1)]
    b = L[np.clip((ys - 6 * ny).astype(int), 0, h - 1), np.clip((xs - 6 * nx).astype(int), 0, w - 1)]
    side = float(abs(np.median(a - b)))
    return busy, ring99, side


def busyness(pts, hot, near=4, far=16):
    """Share of strong-structure pixels in a ring 4..16 px around a component: high in
    textured picture areas (hair, fabric, foliage), low around dust on smooth areas."""
    h, w = hot.shape
    y0, y1 = max(pts[:, 0].min() - far, 0), min(pts[:, 0].max() + far + 1, h)
    x0, x1 = max(pts[:, 1].min() - far, 0), min(pts[:, 1].max() + far + 1, w)
    m = np.zeros((y1 - y0, x1 - x0), bool)
    m[pts[:, 0] - y0, pts[:, 1] - x0] = True
    ring = dilate(m, far) & ~dilate(m, near)
    sub = hot[y0:y1, x0:x1] & ~dilate(m, near)
    return float(sub[ring].mean()) if ring.any() else 0.0


# ---------------------------------------------------------------------- components
def components(strong, weak):
    """8-connected components of `weak` that contain a `strong` pixel."""
    h, w = weak.shape
    seen = np.zeros_like(weak, dtype=bool)
    comps = []
    for y0, x0 in zip(*np.nonzero(strong)):
        if seen[y0, x0]:
            continue
        q = deque([(y0, x0)])
        seen[y0, x0] = True
        pts = []
        while q:
            y, x = q.popleft()
            pts.append((y, x))
            for dy in (-1, 0, 1):
                for dx in (-1, 0, 1):
                    yy, xx = y + dy, x + dx
                    if 0 <= yy < h and 0 <= xx < w and weak[yy, xx] and not seen[yy, xx]:
                        seen[yy, xx] = True
                        q.append((yy, xx))
        comps.append(np.array(pts))
    return comps


def features(pts, score, hp, sigma):
    ys, xs = pts[:, 0], pts[:, 1]
    area = len(pts)
    peak = float(score[ys, xs].max())
    cov = np.cov(np.vstack([xs, ys])) if area > 2 else np.eye(2)
    ev = np.sort(np.linalg.eigvalsh(cov))[::-1]
    length = 4 * np.sqrt(max(ev[0], 0))
    width = area / max(length, 1)
    # flatness: grain texture inside the speck relative to the local grain
    inner = hp[ys, xs] / sigma[ys, xs]
    flat = float(np.std(inner - inner.mean())) if area >= 12 else 1.0
    # thinness: share of the component that survives shrinking by 3 px on every side;
    # hairs, fibres and scratches (up to ~6 px wide) vanish, broad picture edges survive
    y0, x0 = ys.min() - 4, xs.min() - 4
    m = np.zeros((ys.max() - y0 + 5, xs.max() - x0 + 5), bool)
    m[ys - y0, xs - x0] = True
    survive = float(_sep(m.astype(np.uint8), 7, np.min).sum()) / area
    return dict(area=area, peak=peak, length=float(length), width=float(width), flat=flat,
                survive=survive,
                y0=int(ys.min()), y1=int(ys.max()), x0=int(xs.min()), x1=int(xs.max()))


def decide(ft):
    """Keep a component as dust, a hair or a scratch?"""
    if ft['area'] < MIN_AREA:
        return False
    # a compact speck far stronger than any picture structure around it: dust, even on a
    # textured area (large structures look quiet around themselves, so compact only)
    if (ft['length'] < 25 and ft['area'] <= 300 and ft['peak'] >= 25
            and ft['peak'] >= OUTLIER * ft['ring99']):
        return True
    if ft['busy'] > BUSY:                          # textured picture area
        return False
    if ft['crowd'] > CROWD:                        # one of many: picture texture
        return False
    if ft['length'] >= 25 and ft['side'] > SIDE:   # runs along a picture edge
        return False
    # a compact speck must also beat the strongest grain of its area (sparse silver
    # clumps in thin negative areas look like tiny dust)
    if ft['length'] < 25 and ft['peak'] < TAIL * ft['tail']:
        return False
    return keep(ft)


def keep(ft):
    if ft['area'] < MIN_AREA:
        return False
    if ft['length'] >= 25:                         # long: hair, fibre or scratch?
        return ft['survive'] <= SURVIVE            # only if thin; broad = picture edge
    return ft['peak'] >= T_HI


# --------------------------------------------------------------------------- repair
def dilate(mask, r):
    return _sep(mask.astype(np.uint8), 2 * r + 1, np.max).astype(bool)


def repair(pos, defects, comps):
    """Patch-copy fill on the positive, piece by piece."""
    out = pos.copy()
    h, w = pos.shape
    pieces = []
    for pts in comps:
        # split long components into pieces of at most ~24 px along their bounding box
        ys, xs = pts[:, 0], pts[:, 1]
        span = max(np.ptp(ys), np.ptp(xs)) + 1
        if span <= 24:
            pieces.append(pts)
            continue
        axis = 0 if np.ptp(ys) >= np.ptp(xs) else 1
        key = pts[:, axis]
        for start in range(int(key.min()), int(key.max()) + 1, 20):
            sel = pts[(key >= start) & (key < start + 20)]
            if len(sel):
                pieces.append(sel)
    for pts in pieces:
        m = np.zeros((h, w), bool)
        m[pts[:, 0], pts[:, 1]] = True
        y0, y1 = max(pts[:, 0].min() - 8, 0), min(pts[:, 0].max() + 9, h)
        x0, x1 = max(pts[:, 1].min() - 8, 0), min(pts[:, 1].max() + 9, w)
        sub = dilate(m[y0:y1, x0:x1], 2)
        ring = dilate(sub, 3) & ~sub
        tgt = out[y0:y1, x0:x1]
        bh, bw = sub.shape
        best = None
        R = max(12, int(1.5 * max(bh, bw)))
        for dy in range(-R, R + 1, 2):
            for dx in range(-R, R + 1, 2):
                if abs(dy) < bh // 2 and abs(dx) < bw // 2:
                    continue
                sy, sx = y0 + dy, x0 + dx
                if sy < 0 or sx < 0 or sy + bh > h or sx + bw > w:
                    continue
                if (defects[sy:sy + bh, sx:sx + bw] & (sub | ring)).any():
                    continue
                src = out[sy:sy + bh, sx:sx + bw]
                d = (src[ring] - src[ring].mean()) - (tgt[ring] - tgt[ring].mean())
                cost = float((d * d).mean())
                if best is None or cost < best[0]:
                    best = (cost, sy, sx)
        if best is None:
            continue
        _, sy, sx = best
        src = out[sy:sy + bh, sx:sx + bw]
        shift = tgt[ring].mean() - src[ring].mean()
        tgt[sub] = src[sub] + shift
    return out


# --------------------------------------------------------------------------- output
def to8(a, lo, hi):
    return np.clip((a - lo) * 255.0 / max(hi - lo, 1), 0, 255).astype(np.uint8)


def main():
    raw_path, pos_path, out_dir = sys.argv[1:4]
    both = '--polarity' in sys.argv and sys.argv[sys.argv.index('--polarity') + 1] == 'both'
    name = pos_path.replace('\\', '/').split('/')[-1].rsplit('.', 1)[0].replace(' ', '_')
    raw = read_tiff(raw_path)
    pos = read_tiff(pos_path)
    assert raw.shape == pos.shape, (raw.shape, pos.shape)
    L = np.log2(raw + 1.0)
    score, sigma, hp = detect(L, both)
    comps = components(score >= T_HI, score >= T_LO)
    kept, dropped = [], 0
    Ls = box(L, 3)
    tail = local_quantile(score, 0.999, tile=64)
    # crowding: candidates of a picture texture (tiles, foliage, fabric) come in crowds;
    # dust on a smooth area has few neighbours. Count candidate centres within 120 px.
    cen = np.array([p.mean(0) for p in comps]) if comps else np.zeros((0, 2))
    for i, pts in enumerate(comps):
        ft = features(pts, score, hp, sigma)
        d2 = ((cen - cen[i]) ** 2).sum(1)
        ft['crowd'] = int((d2 < 120 ** 2).sum()) - 1
        ft['tail'] = float(np.median(tail[pts[:, 0], pts[:, 1]]))
        ft['busy'], ft['ring99'], ft['side'] = context(pts, score, Ls)
        if decide(ft):
            kept.append((pts, ft))
        else:
            dropped += 1
    defects = np.zeros(raw.shape, bool)
    for pts, _ in kept:
        defects[pts[:, 0], pts[:, 1]] = True
    hairs = sum(1 for _, f in kept if f['length'] >= 25)
    print(f'{name}: {len(comps)} candidates, kept {len(kept)} ({hairs} long), dropped {dropped}, '
          f'{int(defects.sum())} px ({defects.mean() * 100:.3f} %)')
    lo, hi = np.percentile(pos, [0.5, 99.5])
    base = to8(pos, lo, hi)
    marks = np.stack([base] * 3, -1)
    marks[defects] = (255, 40, 40)
    Image.fromarray(marks).save(f'{out_dir}/{name}_marks.png')
    np.save(f'{out_dir}/{name}_defects.npy', defects)
    if '--no-fix' in sys.argv:
        return
    fixed = repair(pos, defects, [p for p, _ in kept])
    Image.fromarray(to8(fixed, lo, hi)).save(f'{out_dir}/{name}_fixed.png')
    # crops around the biggest components: before | marks | after
    order = sorted(kept, key=lambda k: -k[1]['area'])[:8]
    tiles = []
    for pts, ft in order:
        cy, cx = (ft['y0'] + ft['y1']) // 2, (ft['x0'] + ft['x1']) // 2
        s = max(80, ft['y1'] - ft['y0'] + 30, ft['x1'] - ft['x0'] + 30)
        y0, x0 = max(cy - s // 2, 0), max(cx - s // 2, 0)
        sl = (slice(y0, y0 + s), slice(x0, x0 + s))
        row = [np.stack([base[sl]] * 3, -1), marks[sl], np.stack([to8(fixed[sl], lo, hi)] * 3, -1)]
        img = Image.fromarray(np.concatenate(row, 1)).resize((600, 200))
        tiles.append(np.asarray(img))
    if tiles:
        Image.fromarray(np.concatenate(tiles, 0)).save(f'{out_dir}/{name}_compare.png')


if __name__ == '__main__':
    main()
