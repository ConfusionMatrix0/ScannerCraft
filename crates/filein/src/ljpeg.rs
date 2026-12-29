//! Lossless JPEG decoder (ITU-T T.81 Annex H, process 14: `SOF3`, Huffman coding), as used
//! by `Compression = 7` Linear DNGs (`research/file-input.md` §3.2a).
//!
//! Supported: sample precision 2–16 bits, 1–4 components with 1×1 sampling (interleaved),
//! predictors 1–7, up to four DC Huffman tables, restart intervals (`DRI` / `RSTn`) and the
//! point transform `Al`. Arithmetic is modulo 2^16 throughout (T.81 H.1.2.1), so the
//! difference category 16 (difference 32768, no extra bits) decodes exactly.

use crate::Error;

/// A decoded lossless JPEG frame: `width × height` pixels, `components` interleaved samples
/// per pixel, each already shifted left by the point transform.
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub components: usize,
    pub samples: Vec<u16>,
}

fn bad(msg: &str) -> Error {
    Error::Unsupported(format!("lossless JPEG: {msg}"))
}

/// Canonical Huffman table with a 16-bit lookup: `lut[peek16] = (symbol, code length)`,
/// length 0 marking a bit pattern no code starts with.
struct Huffman {
    lut: Vec<(u8, u8)>,
}

impl Huffman {
    fn new(bits: &[u8; 16], vals: &[u8]) -> Result<Self, Error> {
        let mut lut = vec![(0u8, 0u8); 1 << 16];
        let mut code: u32 = 0;
        let mut k = 0usize;
        for (i, &n) in bits.iter().enumerate() {
            let len = i as u32 + 1;
            for _ in 0..n {
                let sym = *vals
                    .get(k)
                    .ok_or_else(|| bad("DHT has fewer values than codes"))?;
                if sym > 16 {
                    return Err(bad("difference category above 16"));
                }
                if code >= (1 << len) {
                    return Err(bad("over-full Huffman table"));
                }
                let shift = 16 - len;
                let first = (code << shift) as usize;
                for e in &mut lut[first..first + (1usize << shift)] {
                    *e = (sym, len as u8);
                }
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Ok(Self { lut })
    }
}

/// MSB-first bit reader over entropy-coded data with `FF 00` stuffing. At a marker it
/// supplies zero bits and stops advancing, so a short or truncated scan cannot run past it.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    at_marker: bool,
    /// Zero bytes supplied past the end of the data or a marker.
    phantom: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            acc: 0,
            n: 0,
            at_marker: false,
            phantom: 0,
        }
    }

    fn fill(&mut self) {
        while self.n <= 56 {
            let mut byte = 0u8;
            if self.at_marker || self.pos >= self.data.len() {
                self.phantom += 1;
            } else {
                let b = self.data[self.pos];
                if b == 0xFF {
                    match self.data.get(self.pos + 1) {
                        Some(0x00) => {
                            byte = 0xFF;
                            self.pos += 2;
                        }
                        _ => self.at_marker = true,
                    }
                } else {
                    byte = b;
                    self.pos += 1;
                }
                if self.at_marker {
                    self.phantom += 1;
                }
            }
            self.acc |= u64::from(byte) << (56 - self.n);
            self.n += 8;
        }
    }

    fn peek16(&mut self) -> u32 {
        if self.n < 16 {
            self.fill();
        }
        (self.acc >> 48) as u32
    }

    fn consume(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }

    fn get(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        if self.n < k {
            self.fill();
        }
        let v = (self.acc >> (64 - k)) as u32;
        self.consume(k);
        v
    }

    fn decode(&mut self, h: &Huffman) -> Result<u8, Error> {
        // The reader looks at most 8 bytes ahead; more zero bytes than that means bits past
        // the end of the scan are being decoded.
        if self.phantom > 16 {
            return Err(bad("scan data ends early"));
        }
        let (sym, len) = h.lut[self.peek16() as usize];
        if len == 0 {
            return Err(bad("invalid Huffman code"));
        }
        self.consume(u32::from(len));
        Ok(sym)
    }

    /// Drop the buffered bits and step past a restart marker `FF D0`–`FF D7` (T.81 F.1.2.3).
    fn restart(&mut self) -> Result<(), Error> {
        self.acc = 0;
        self.n = 0;
        self.at_marker = false;
        self.phantom = 0;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return Ok(());
            }
            self.pos += 1;
        }
        Err(bad("missing restart marker"))
    }
}

struct Component {
    id: u8,
    table: usize,
}

/// Decode one complete lossless JPEG stream (`SOI` … `EOI`).
pub fn decode(data: &[u8]) -> Result<Frame, Error> {
    if data.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err(bad("no SOI marker"));
    }
    let mut pos = 2;
    let mut tables: [Option<Huffman>; 4] = [None, None, None, None];
    let mut frame: Option<(usize, usize, u32, Vec<u8>)> = None; // (w, h, precision, ids)
    let mut restart_interval = 0usize;

    loop {
        // find the next marker
        while pos < data.len() && data[pos] != 0xFF {
            pos += 1;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        let Some(&marker) = data.get(pos) else {
            return Err(bad("no SOS segment"));
        };
        pos += 1;
        if marker == 0xD9 {
            return Err(bad("EOI before SOS"));
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue; // standalone markers carry no length
        }
        let len = data
            .get(pos..pos + 2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .filter(|&l| l >= 2)
            .ok_or_else(|| bad("truncated segment"))?;
        let seg = data
            .get(pos + 2..pos + len)
            .ok_or_else(|| bad("truncated segment"))?;
        match marker {
            0xC3 => {
                if seg.len() < 6 {
                    return Err(bad("short SOF3"));
                }
                let precision = u32::from(seg[0]);
                let h = usize::from(u16::from_be_bytes([seg[1], seg[2]]));
                let w = usize::from(u16::from_be_bytes([seg[3], seg[4]]));
                let nc = usize::from(seg[5]);
                if !(2..=16).contains(&precision) {
                    return Err(bad("sample precision outside 2–16"));
                }
                if w == 0 || h == 0 || !(1..=4).contains(&nc) || seg.len() < 6 + 3 * nc {
                    return Err(bad("bad frame header"));
                }
                let mut ids = Vec::with_capacity(nc);
                for c in 0..nc {
                    let s = &seg[6 + 3 * c..9 + 3 * c];
                    if s[1] != 0x11 {
                        return Err(bad("only 1×1 sampling is supported"));
                    }
                    ids.push(s[0]);
                }
                frame = Some((w, h, precision, ids));
            }
            0xC0..=0xCF if !matches!(marker, 0xC3 | 0xC4 | 0xC8 | 0xCC) => {
                return Err(bad("not a lossless (SOF3) stream"));
            }
            0xC4 => {
                let mut p = 0;
                while p < seg.len() {
                    let class_id = seg[p];
                    let th = usize::from(class_id & 0x0F);
                    if class_id >> 4 != 0 || th > 3 {
                        return Err(bad("unsupported Huffman table class or id"));
                    }
                    let bits: [u8; 16] = seg
                        .get(p + 1..p + 17)
                        .and_then(|b| b.try_into().ok())
                        .ok_or_else(|| bad("short DHT"))?;
                    let n: usize = bits.iter().map(|&b| usize::from(b)).sum();
                    let vals = seg
                        .get(p + 17..p + 17 + n)
                        .ok_or_else(|| bad("short DHT"))?;
                    tables[th] = Some(Huffman::new(&bits, vals)?);
                    p += 17 + n;
                }
            }
            0xDD => {
                if seg.len() < 2 {
                    return Err(bad("short DRI"));
                }
                restart_interval = usize::from(u16::from_be_bytes([seg[0], seg[1]]));
            }
            0xDA => {
                let (w, h, precision, ids) = frame.take().ok_or_else(|| bad("SOS before SOF3"))?;
                let ns = usize::from(*seg.first().ok_or_else(|| bad("short SOS"))?);
                if ns != ids.len() || seg.len() < 1 + 2 * ns + 3 {
                    return Err(bad("scan must cover every component once"));
                }
                let mut comps = Vec::with_capacity(ns);
                for c in 0..ns {
                    let id = seg[1 + 2 * c];
                    let td = usize::from(seg[2 + 2 * c] >> 4);
                    if td > 3 || tables[td].is_none() {
                        return Err(bad("scan uses a missing Huffman table"));
                    }
                    comps.push(Component { id, table: td });
                }
                // Order the scan's components as in the frame header.
                let mut order = Vec::with_capacity(ns);
                for id in &ids {
                    let i = comps
                        .iter()
                        .position(|c| c.id == *id)
                        .ok_or_else(|| bad("scan component not in frame"))?;
                    order.push(comps[i].table);
                }
                let predictor = seg[1 + 2 * ns];
                let pt = u32::from(seg[3 + 2 * ns] & 0x0F);
                if !(1..=7).contains(&predictor) {
                    return Err(bad("predictor outside 1–7"));
                }
                if pt >= precision {
                    return Err(bad("point transform not below the precision"));
                }
                let tabs: Vec<&Huffman> =
                    order.iter().map(|&t| tables[t].as_ref().unwrap()).collect();
                return scan(
                    data,
                    pos + len,
                    w,
                    h,
                    precision,
                    pt,
                    predictor,
                    restart_interval,
                    &tabs,
                );
            }
            _ => {} // APPn, COM, DNL, …: skipped
        }
        pos += len;
    }
}

#[allow(clippy::too_many_arguments)]
fn scan(
    data: &[u8],
    start: usize,
    w: usize,
    h: usize,
    precision: u32,
    pt: u32,
    predictor: u8,
    restart_interval: usize,
    tabs: &[&Huffman],
) -> Result<Frame, Error> {
    let nc = tabs.len();
    let total = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(nc))
        .filter(|&n| n <= 1 << 30)
        .ok_or_else(|| bad("frame too large"))?;
    // Every sample takes at least one bit.
    if total > data.len().saturating_mul(8) {
        return Err(bad("the stream is too short for its frame"));
    }
    // Reconstructed values Rx are kept unshifted (P − Pt bits); the point transform is
    // applied when the samples are returned.
    let mut out = vec![0u16; total];
    let mut bits = Bits::new(data, start);
    let initial = 1u16 << (precision - pt - 1);
    let row = w * nc;
    let mut mcus_left = restart_interval;
    // `fresh` marks the first pixel after the start or a restart; `first_line` the rest of
    // the line it is on, which predict from the left only (T.81 H.1.2.1).
    let mut fresh = true;
    let mut first_line = true;
    for y in 0..h {
        if y > 0 && !fresh {
            first_line = false;
        }
        for x in 0..w {
            if restart_interval > 0 {
                if mcus_left == 0 {
                    bits.restart()?;
                    mcus_left = restart_interval;
                    fresh = true;
                    first_line = true;
                }
                mcus_left -= 1;
            }
            let i = y * row + x * nc;
            for (c, tab) in tabs.iter().enumerate() {
                let pred = if fresh {
                    initial
                } else if first_line {
                    if x == 0 {
                        // a restart started on an earlier line of this interval
                        out[i - row + c]
                    } else {
                        out[i - nc + c]
                    }
                } else if x == 0 {
                    out[i - row + c]
                } else {
                    let ra = i32::from(out[i - nc + c]);
                    let rb = i32::from(out[i - row + c]);
                    let rc = i32::from(out[i - row - nc + c]);
                    (match predictor {
                        1 => ra,
                        2 => rb,
                        3 => rc,
                        4 => ra + rb - rc,
                        5 => ra + ((rb - rc) >> 1),
                        6 => rb + ((ra - rc) >> 1),
                        _ => (ra + rb) >> 1,
                    }) as u16
                };
                let ssss = bits.decode(tab)?;
                let diff: u16 = match ssss {
                    0 => 0,
                    16 => 32768,
                    s => {
                        let s = u32::from(s);
                        let v = bits.get(s);
                        if v < (1 << (s - 1)) {
                            (v as i32 - ((1 << s) - 1)) as u16
                        } else {
                            v as u16
                        }
                    }
                };
                out[i + c] = pred.wrapping_add(diff);
            }
            fresh = false;
        }
        if first_line && y == 0 {
            first_line = false;
        }
    }
    if pt > 0 {
        for v in &mut out {
            *v <<= pt;
        }
    }
    Ok(Frame {
        width: w,
        height: h,
        components: nc,
        samples: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small lossless JPEG encoder for the tests: any predictor, precision and restart
    /// interval, one Huffman table per component (so multi-table streams are covered).
    fn encode(
        img: &[u16],
        w: usize,
        h: usize,
        nc: usize,
        precision: u8,
        predictor: u8,
        restart: usize,
    ) -> Vec<u8> {
        // All 17 categories get codes: 1 of length 2, 5 of 3, 1 each of 4..=14.
        const BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0];
        let vals: Vec<u8> = (0..=16).collect();
        let mut code = [0u32; 17];
        let mut len = [0u32; 17];
        let (mut cv, mut k) = (0u32, 0usize);
        for (i, &n) in BITS.iter().enumerate() {
            for _ in 0..n {
                code[usize::from(vals[k])] = cv;
                len[usize::from(vals[k])] = i as u32 + 1;
                cv += 1;
                k += 1;
            }
            cv <<= 1;
        }
        let mut ecs: Vec<u8> = Vec::new();
        let (mut acc, mut nb) = (0u64, 0u32);
        let flush = |ecs: &mut Vec<u8>, acc: &mut u64, nb: &mut u32| {
            if *nb > 0 {
                let pad = 8 - *nb;
                *acc = (*acc << pad) | ((1 << pad) - 1);
                *nb += pad;
            }
            while *nb >= 8 {
                *nb -= 8;
                let b = (*acc >> *nb) as u8;
                ecs.push(b);
                if b == 0xFF {
                    ecs.push(0);
                }
            }
        };
        let put = |ecs: &mut Vec<u8>, acc: &mut u64, nb: &mut u32, v: u32, n: u32| {
            *acc = (*acc << n) | u64::from(v & ((1u64 << n) - 1) as u32);
            *nb += n;
            while *nb >= 8 {
                *nb -= 8;
                let b = (*acc >> *nb) as u8;
                ecs.push(b);
                if b == 0xFF {
                    ecs.push(0);
                }
            }
        };
        let initial = 1u16 << (precision - 1);
        let row = w * nc;
        let mut fresh = true;
        let mut first_line = true;
        let mut left = restart;
        let mut rst = 0u8;
        for y in 0..h {
            if y > 0 && !fresh {
                first_line = false;
            }
            for x in 0..w {
                if restart > 0 {
                    if left == 0 {
                        flush(&mut ecs, &mut acc, &mut nb);
                        ecs.extend_from_slice(&[0xFF, 0xD0 + rst]);
                        rst = (rst + 1) & 7;
                        left = restart;
                        fresh = true;
                        first_line = true;
                    }
                    left -= 1;
                }
                let i = y * row + x * nc;
                for c in 0..nc {
                    let pred = if fresh {
                        initial
                    } else if first_line || x == 0 {
                        if x == 0 {
                            img[i - row + c]
                        } else {
                            img[i - nc + c]
                        }
                    } else {
                        let ra = i32::from(img[i - nc + c]);
                        let rb = i32::from(img[i - row + c]);
                        let rc = i32::from(img[i - row - nc + c]);
                        (match predictor {
                            1 => ra,
                            2 => rb,
                            3 => rc,
                            4 => ra + rb - rc,
                            5 => ra + ((rb - rc) >> 1),
                            6 => rb + ((ra - rc) >> 1),
                            _ => (ra + rb) >> 1,
                        }) as u16
                    };
                    let diff = img[i + c].wrapping_sub(pred) as i16;
                    let (cat, extra) = if diff == 0 {
                        (0u32, 0u32)
                    } else if diff == i16::MIN {
                        (16, 0)
                    } else {
                        let a = diff.unsigned_abs();
                        let cat = 16 - a.leading_zeros();
                        let e = if diff > 0 {
                            diff as u32
                        } else {
                            (i32::from(diff) + (1 << cat) - 1) as u32
                        };
                        (cat, e)
                    };
                    put(
                        &mut ecs,
                        &mut acc,
                        &mut nb,
                        code[cat as usize],
                        len[cat as usize],
                    );
                    if (1..=15).contains(&cat) {
                        put(&mut ecs, &mut acc, &mut nb, extra, cat);
                    }
                }
                fresh = false;
            }
            if y == 0 {
                first_line = false;
            }
        }
        flush(&mut ecs, &mut acc, &mut nb);

        let mut o = vec![0xFF, 0xD8];
        o.extend_from_slice(&[0xFF, 0xC3]);
        o.extend_from_slice(&(8 + 3 * nc as u16).to_be_bytes());
        o.push(precision);
        o.extend_from_slice(&(h as u16).to_be_bytes());
        o.extend_from_slice(&(w as u16).to_be_bytes());
        o.push(nc as u8);
        for c in 0..nc {
            o.extend_from_slice(&[c as u8 + 1, 0x11, 0]);
        }
        for t in 0..nc {
            o.extend_from_slice(&[0xFF, 0xC4]);
            o.extend_from_slice(&(2 + 17 + 17u16).to_be_bytes());
            o.push(t as u8);
            o.extend_from_slice(&BITS);
            o.extend_from_slice(&vals);
        }
        if restart > 0 {
            o.extend_from_slice(&[0xFF, 0xDD, 0, 4]);
            o.extend_from_slice(&(restart as u16).to_be_bytes());
        }
        o.extend_from_slice(&[0xFF, 0xDA]);
        o.extend_from_slice(&(6 + 2 * nc as u16).to_be_bytes());
        o.push(nc as u8);
        for c in 0..nc {
            o.extend_from_slice(&[c as u8 + 1, (c as u8) << 4]);
        }
        o.extend_from_slice(&[predictor, 0, 0]);
        o.extend_from_slice(&ecs);
        o.extend_from_slice(&[0xFF, 0xD9]);
        o
    }

    fn pattern(w: usize, h: usize, nc: usize, bits: u32) -> Vec<u16> {
        let mask = ((1u32 << bits) - 1) as u16;
        let mut s = 12345u32;
        (0..w * h * nc)
            .map(|i| {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                // smooth ramp plus noise, with an occasional full-range jump (category 16)
                let base = (i as u32 * 37) as u16;
                let v = if i % 97 == 0 {
                    base ^ 0x8000
                } else {
                    base.wrapping_add((s >> 20) as u16)
                };
                v & mask
            })
            .collect()
    }

    #[test]
    fn every_predictor_round_trips() {
        let (w, h) = (23, 17);
        for nc in [1, 3] {
            let img = pattern(w, h, nc, 16);
            for p in 1..=7 {
                let f = decode(&encode(&img, w, h, nc, 16, p, 0)).unwrap();
                assert_eq!((f.width, f.height, f.components), (w, h, nc));
                assert_eq!(f.samples, img, "predictor {p}, {nc} components");
            }
        }
    }

    #[test]
    fn restart_intervals_and_low_precision_round_trip() {
        let (w, h) = (19, 11);
        let img = pattern(w, h, 3, 12);
        for restart in [1, 5, 19, 38] {
            for p in [1, 4, 7] {
                let f = decode(&encode(&img, w, h, 3, 12, p, restart)).unwrap();
                assert_eq!(f.samples, img, "restart {restart}, predictor {p}");
            }
        }
    }

    #[test]
    fn rejects_baseline_and_truncated_streams() {
        assert!(decode(&[0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0, 1, 0, 1, 1, 1, 0x11, 0]).is_err());
        let img = pattern(8, 8, 1, 16);
        let full = encode(&img, 8, 8, 1, 16, 1, 0);
        assert!(decode(&full[..20]).is_err());
        // scan data cut short (no EOI): an error, not a quietly wrong image
        let big = pattern(64, 64, 1, 16);
        let enc = encode(&big, 64, 64, 1, 16, 1, 0);
        assert!(decode(&enc[..enc.len() / 2]).is_err());
        assert!(decode(b"not a jpeg").is_err());
    }
}
