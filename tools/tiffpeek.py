"""Minimal reader for uncompressed, LZW or Deflate TIFFs (scanimage, ScannerCraft): header info,
per-channel stats, and a downscaled 8-bit PNG preview (auto-levelled, optional invert)."""
import struct, sys, zlib

path, out_png = sys.argv[1], sys.argv[2]
invert = len(sys.argv) > 3 and sys.argv[3] == 'invert'
f = open(path, 'rb')
bo = {b'II': '<', b'MM': '>'}[f.read(2)]
magic, ifd = struct.unpack(bo + 'HI', f.read(6))
f.seek(ifd)
n = struct.unpack(bo + 'H', f.read(2))[0]
TYPES = {1: ('B', 1), 3: ('H', 2), 4: ('I', 4), 5: ('II', 8)}
tags = {}
for _ in range(n):
    tag, typ, cnt, val = struct.unpack(bo + 'HHI4s', f.read(12))
    fmt, size = TYPES.get(typ, ('B', 1))
    if typ == 5:
        pos = struct.unpack(bo + 'I', val)[0]; here = f.tell(); f.seek(pos)
        vals = [struct.unpack(bo + 'II', f.read(8)) for _ in range(cnt)]; f.seek(here)
    elif size * cnt <= 4:
        vals = list(struct.unpack(bo + fmt * cnt, val[:size * cnt]))
    else:
        pos = struct.unpack(bo + 'I', val)[0]; here = f.tell(); f.seek(pos)
        vals = list(struct.unpack(bo + fmt * cnt, f.read(size * cnt))); f.seek(here)
    tags[tag] = vals
W, H = tags[256][0], tags[257][0]
bps = tags[258][0]; spp = tags.get(277, [1])[0]; comp = tags.get(259, [1])[0]
res = tags.get(282); unit = tags.get(296, [2])[0]
print(f"size {W} x {H} px, {spp} channel(s), {bps}-bit, compression={comp}")
if res:
    dpi = res[0][0] / res[0][1]
    print(f"resolution {dpi:g} dpi -> {W/dpi*25.4:.1f} x {H/dpi*25.4:.1f} mm")
assert comp in (1, 5, 8, 32946), f"unsupported compression {comp}"
predictor = tags.get(317, [1])[0]
print(f"predictor={predictor}")
offs, cnts = tags[273], tags[279]
bpp = spp * bps // 8
row = W * bpp


def lzw_decode(data):
    """TIFF LZW (MSB-first, early change)."""
    out = bytearray()
    table = [bytes([i]) for i in range(256)] + [b'', b'']
    bitpos, nbits, prev = 0, 9, None
    total = len(data) * 8
    while bitpos + nbits <= total:
        byte = bitpos >> 3
        chunk3 = int.from_bytes(data[byte:byte + 3].ljust(3, b'\0'), 'big')
        code = (chunk3 >> (24 - nbits - (bitpos & 7))) & ((1 << nbits) - 1)
        bitpos += nbits
        if code == 256:
            table = table[:258]; nbits = 9; prev = None; continue
        if code == 257:
            break
        if prev is None:
            entry = table[code]
        else:
            entry = table[code] if code < len(table) else prev + prev[:1]
            table.append(prev + entry[:1])
        out += entry
        prev = entry
        n = len(table)
        nbits = 12 if n >= 2047 else 11 if n >= 1023 else 10 if n >= 511 else 9
    return bytes(out)


strip_cache = {}
def strip_bytes(s):
    if s not in strip_cache:
        strip_cache.clear()
        f.seek(offs[s]); d = f.read(cnts[s])
        if comp == 5:
            d = lzw_decode(d)
        elif comp in (8, 32946):
            d = zlib.decompress(d)
        strip_cache[s] = d
    return strip_cache[s]
if len(sys.argv) > 3 and sys.argv[3] == 'crop':
    cx, cy, cw, chh = map(int, sys.argv[4:8])
    ifmt = bo + ('H' if bps == 16 else 'B') * (W * spp)
    rows_per_strip = tags.get(278, [H])[0]
    lines = []
    for y in range(cy, cy + chh):
        s, r = divmod(y, rows_per_strip)
        px = struct.unpack(ifmt, strip_bytes(s)[r * row:(r + 1) * row])
        lines.append(px[cx * spp:(cx + cw) * spp])
    flat = sorted(v for ln in lines for v in ln)
    lo, hi = flat[len(flat) // 200], flat[-len(flat) // 200 - 1]
    raw = bytearray()
    for ln in lines:
        raw.append(0)
        for i in range(0, len(ln), spp):
            for c in range(3):
                v = (ln[i + (c if spp == 3 else 0)] - lo) * 255 // max(1, hi - lo)
                raw.append(255 - (0 if v < 0 else 255 if v > 255 else v))
    def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    open(out_png, 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', cw, chh, 8, 2, 0, 0, 0))
                              + chunk(b'IDAT', zlib.compress(bytes(raw), 6)) + chunk(b'IEND', b''))
    print(f"crop {cw}x{chh} at ({cx},{cy}) written, levels {lo}..{hi}, inverted")
    sys.exit()

# Downsample: pick every k-th row/column so preview is ~1000 px on the long side.
k = max(1, max(W, H) // 1000)
pw, ph = (W + k - 1) // k, (H + k - 1) // k
ifmt = bo + ('H' if bps == 16 else 'B') * (W * spp)
maxv = 65535 if bps == 16 else 255
# Map row index -> file position via strips.
rows_per_strip = tags.get(278, [H])[0]
samples = [[] for _ in range(spp)]
prev_rows = []
for y in range(0, H, k):
    s, r = divmod(y, rows_per_strip)
    px = list(struct.unpack(ifmt, strip_bytes(s)[r * row:(r + 1) * row]))
    if predictor == 2:  # horizontal differencing, per channel
        m = 0xFFFF if bps == 16 else 0xFF
        for i in range(spp, len(px)):
            px[i] = (px[i] + px[i - spp]) & m
    line = [px[x * spp:(x + 1) * spp] for x in range(0, W, k)]
    prev_rows.append(line)
    for p in line:
        for c in range(spp):
            samples[c].append(p[c])
names = 'RGB' if spp == 3 else 'Y'
lo_hi = []
for c in range(spp):
    v = sorted(samples[c]); m = len(v)
    p = lambda q: v[min(m - 1, int(q * m))]
    lo_hi.append((p(0.005), p(0.995)))
    clip = sum(1 for x in v if x >= maxv) / m * 100
    zero = sum(1 for x in v if x == 0) / m * 100
    print(f"{names[c]}: min {v[0]}  p0.5 {p(0.005)}  median {p(0.5)}  p99.5 {p(0.995)}  max {v[-1]}"
          f"  clipped {clip:.2f}%  zero {zero:.2f}%")
# Write auto-levelled 8-bit RGB PNG.
raw = bytearray()
for line in prev_rows:
    raw.append(0)
    for p in line:
        for c in range(3):
            ch = p[c] if spp == 3 else p[0]
            lo, hi = lo_hi[c if spp == 3 else 0]
            v = (ch - lo) * 255 // max(1, hi - lo)
            v = 0 if v < 0 else 255 if v > 255 else v
            raw.append(255 - v if invert else v)
def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', pw, ph, 8, 2, 0, 0, 0)) \
      + chunk(b'IDAT', zlib.compress(bytes(raw), 6)) + chunk(b'IEND', b'')
open(out_png, 'wb').write(png)
print(f"preview {pw} x {ph} written (every {k}th pixel{', inverted' if invert else ''})")
