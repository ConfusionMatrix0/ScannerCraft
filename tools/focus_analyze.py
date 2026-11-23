"""Score a focus sweep of TIFF scans: sharpness, shift vs a reference, banding.
Pure Python (no numpy). Usage: focus_analyze.py <dir> <ref_name> <outdir>"""
import os, struct, sys, zlib, math

def read_tiff(path):
    f = open(path, 'rb'); data = f.read(); f.close()
    bo = {b'II': '<', b'MM': '>'}[data[:2]]
    ifd = struct.unpack(bo + 'I', data[4:8])[0]
    n = struct.unpack(bo + 'H', data[ifd:ifd + 2])[0]
    T = {1: ('B', 1), 3: ('H', 2), 4: ('I', 4)}
    tags = {}
    for i in range(n):
        e = ifd + 2 + 12 * i
        tag, typ, cnt = struct.unpack(bo + 'HHI', data[e:e + 8])
        if typ not in T: continue
        fmt, sz = T[typ]
        p = e + 8 if sz * cnt <= 4 else struct.unpack(bo + 'I', data[e + 8:e + 12])[0]
        tags[tag] = list(struct.unpack(bo + fmt * cnt, data[p:p + sz * cnt]))
    W, H, bps, spp = tags[256][0], tags[257][0], tags[258][0], tags.get(277, [1])[0]
    comp = tags.get(259, [1])[0]
    strips = []
    for o, c in zip(tags[273], tags[279]):
        s = data[o:o + c]
        strips.append(lzw(s) if comp == 5 else s)
    raw = b''.join(strips)
    vals = struct.unpack(bo + ('H' if bps == 16 else 'B') * (W * H * spp), raw[:W * H * spp * bps // 8])
    return W, H, spp, vals

def lzw(d):
    out = bytearray(); table = [bytes([i]) for i in range(256)] + [b'', b'']
    bp, nb, prev, tot = 0, 9, None, len(d) * 8
    while bp + nb <= tot:
        b = bp >> 3
        code = (int.from_bytes(d[b:b + 3].ljust(3, b'\0'), 'big') >> (24 - nb - (bp & 7))) & ((1 << nb) - 1)
        bp += nb
        if code == 256: table = table[:258]; nb = 9; prev = None; continue
        if code == 257: break
        if prev is None: ent = table[code]
        else:
            ent = table[code] if code < len(table) else prev + prev[:1]
            table.append(prev + ent[:1])
        out += ent; prev = ent; k = len(table)
        nb = 12 if k >= 2047 else 11 if k >= 1023 else 10 if k >= 511 else 9
    return bytes(out)

def green(W, H, spp, v):
    c = 1 if spp >= 3 else 0
    return [v[(y * W) * spp + c::spp][:W] for y in range(H)]

def sharpness(img, W, H):
    # Tenengrad-like: mean squared gradient, and 99th percentile gradient (edge crispness).
    tot, n, grads = 0, 0, []
    for y in range(1, H - 1, 2):
        r, ru, rd = img[y], img[y - 1], img[y + 1]
        for x in range(1, W - 1, 2):
            gx = r[x + 1] - r[x - 1]; gy = rd[x] - ru[x]
            g = gx * gx + gy * gy
            tot += g; n += 1; grads.append(g)
    grads.sort()
    return tot / n, math.sqrt(grads[int(0.99 * len(grads))])

def profiles(img, W, H):
    rows = [sum(r) / W for r in img]
    cols = [sum(img[y][x] for y in range(0, H, 2)) / ((H + 1) // 2) for x in range(W)]
    return rows, cols

def best_shift(a, b, maxs):
    """Shift s (in samples) such that b[i+s] best matches a[i] (normalized cross-correlation)."""
    def ncc(s):
        pa = a[max(0, -s):len(a) - max(0, s)]; pb = b[max(0, s):len(b) - max(0, -s)]
        m = min(len(pa), len(pb)); pa, pb = pa[:m], pb[:m]
        ma, mb = sum(pa) / m, sum(pb) / m
        num = sum((x - ma) * (y - mb) for x, y in zip(pa, pb))
        den = math.sqrt(sum((x - ma) ** 2 for x in pa) * sum((y - mb) ** 2 for y in pb)) or 1
        return num / den
    return max(range(-maxs, maxs + 1), key=ncc)

def banding(rows):
    # Detrend row means with a 41-row moving average, report residual RMS (in 16-bit units).
    k = 20; res = []
    for i in range(k, len(rows) - k):
        res.append(rows[i] - sum(rows[i - k:i + k + 1]) / (2 * k + 1))
    rms = math.sqrt(sum(r * r for r in res) / len(res))
    return rms, res

d, ref, outdir = sys.argv[1], sys.argv[2], sys.argv[3]
files = sorted((f for f in os.listdir(d) if f.endswith('.tif')), key=lambda s: int(s.split('_')[1].split('.')[0]))
cache = {}
for fn in files:
    W, H, spp, v = read_tiff(os.path.join(d, fn))
    g = green(W, H, spp, v)
    cache[fn] = (W, H, g)
rW, rH, rg = cache[ref]
rrows, rcols = profiles(rg, rW, rH)
print(f"{'file':14} {'size':>11} {'meanGrad2':>10} {'p99grad':>8} {'dx':>5} {'dy':>5} {'bandRMS':>8} {'mean':>7}")
for fn in files:
    W, H, g = cache[fn]
    s, p99 = sharpness(g, W, H)
    rows, cols = profiles(g, W, H)
    dx = best_shift(rcols, cols, 300); dy = best_shift(rrows, rows, 300)
    brms, res = banding(rows)
    mean = sum(rows) / len(rows)
    print(f"{fn:14} {W}x{H:<6} {s:10.0f} {p99:8.0f} {dx:5d} {dy:5d} {brms:8.1f} {mean:7.0f}")
    # Save an inverted, auto-levelled grayscale PNG of the green channel at half size.
    flat = sorted(px for r in g[::4] for px in r[::4])
    lo, hi = flat[len(flat) // 200], flat[-len(flat) // 200 - 1]
    raw = bytearray()
    for y in range(0, H, 2):
        raw.append(0)
        for x in range(0, W, 2):
            t = (g[y][x] - lo) * 255 // max(1, hi - lo)
            raw.append(255 - (0 if t < 0 else 255 if t > 255 else t))
    pw, ph = (W + 1) // 2, (H + 1) // 2
    ch = lambda t, dd: struct.pack('>I', len(dd)) + t + dd + struct.pack('>I', zlib.crc32(t + dd) & 0xffffffff)
    open(os.path.join(outdir, fn.replace('.tif', '.png')), 'wb').write(
        b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', pw, ph, 8, 0, 0, 0, 0))
        + ch(b'IDAT', zlib.compress(bytes(raw), 6)) + ch(b'IEND', b''))
