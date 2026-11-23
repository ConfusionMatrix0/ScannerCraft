//! PDF output, file output spec §5a: each page holds one image at 8 or 16 bits per
//! sample [I: spec §5a]; several images make a multi-page document.
//!
//! Our own minimal writer (PDF 1.5, which allows 16 bits per component):
//! - one page per image, sized to the image at its resolution (1 px = 72/dpi pt);
//! - the image as a Flate-compressed XObject, samples big-endian, rows top to bottom;
//! - colour space `/ICCBased` when an ICC profile is given, else `/DeviceRGB` or
//!   `/DeviceGray`;
//! - 8-bit output uses the 24-bit reduction `trunc(v·255/65535)` (§1.1).

use std::io::Write;
use std::path::Path;

use imgproc::Image16;

use crate::{Error, OutputDepth};

/// One page: the image and its resolution in pixels per inch.
pub struct Page<'a> {
    pub image: &'a Image16,
    pub dpi: u32,
}

fn deflate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
}

fn samples(image: &Image16, depth: OutputDepth) -> Vec<u8> {
    match depth {
        OutputDepth::Bits8 => image.to_8bit(),
        OutputDepth::Bits16 => image.data().iter().flat_map(|v| v.to_be_bytes()).collect(),
    }
}

/// Write `pages` as a PDF document in memory.
pub fn encode_pdf(
    pages: &[Page<'_>],
    depth: OutputDepth,
    icc: Option<&[u8]>,
    producer: &str,
) -> Result<Vec<u8>, Error> {
    if pages.is_empty() {
        return Err(Error::Unsupported("a PDF needs at least one page"));
    }
    for p in pages {
        let ch = p.image.channels();
        if ch != 1 && ch != 3 {
            return Err(Error::Unsupported("PDF pages need 1- or 3-channel data"));
        }
        if p.image.width() == 0 || p.image.height() == 0 {
            return Err(Error::Unsupported("empty image"));
        }
    }
    // An ICC profile describes one colour space, so it is used only when every page has
    // the matching channel count.
    let channels = pages[0].image.channels();
    let icc = icc.filter(|_| pages.iter().all(|p| p.image.channels() == channels));

    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new(); // byte offset of object k+1
    out.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");

    // object numbers: 1 catalog, 2 pages, 3 info, 4 ICC (if any), then per page 3 objects
    let icc_obj = icc.map(|_| 4);
    let first_page_obj = if icc.is_some() { 5 } else { 4 };
    let page_obj = |i: usize| first_page_obj + 3 * i;

    let begin = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, n: usize| {
        debug_assert_eq!(offsets.len() + 1, n);
        offsets.push(out.len());
        writeln!(out, "{n} 0 obj").expect("write to Vec");
    };

    begin(&mut out, &mut offsets, 1);
    out.extend_from_slice(b"<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    begin(&mut out, &mut offsets, 2);
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", page_obj(i)))
        .collect();
    write!(
        out,
        "<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        pages.len()
    )
    .expect("write to Vec");

    begin(&mut out, &mut offsets, 3);
    let producer_esc = producer
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    write!(out, "<< /Producer ({producer_esc}) >>\nendobj\n").expect("write to Vec");

    if let (Some(n), Some(icc)) = (icc_obj, icc) {
        begin(&mut out, &mut offsets, n);
        let z = deflate(icc);
        let alt = if channels == 3 {
            "/DeviceRGB"
        } else {
            "/DeviceGray"
        };
        write!(
            out,
            "<< /N {channels} /Alternate {alt} /Filter /FlateDecode /Length {} >>\nstream\n",
            z.len()
        )
        .expect("write to Vec");
        out.extend_from_slice(&z);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    for (i, p) in pages.iter().enumerate() {
        let (w, h) = (p.image.width(), p.image.height());
        let dpi = f64::from(p.dpi.max(1));
        let (pw, ph) = (f64::from(w) * 72.0 / dpi, f64::from(h) * 72.0 / dpi);
        let (pobj, cobj, iobj) = (page_obj(i), page_obj(i) + 1, page_obj(i) + 2);

        begin(&mut out, &mut offsets, pobj);
        write!(
            out,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.4} {ph:.4}] \
             /Resources << /XObject << /Im0 {iobj} 0 R >> >> /Contents {cobj} 0 R >>\nendobj\n"
        )
        .expect("write to Vec");

        begin(&mut out, &mut offsets, cobj);
        let content = format!("q {pw:.4} 0 0 {ph:.4} 0 0 cm /Im0 Do Q");
        write!(
            out,
            "<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            content.len()
        )
        .expect("write to Vec");

        begin(&mut out, &mut offsets, iobj);
        let cs = match (icc_obj, p.image.channels()) {
            (Some(n), _) => format!("[/ICCBased {n} 0 R]"),
            (None, 3) => "/DeviceRGB".into(),
            (None, _) => "/DeviceGray".into(),
        };
        let bpc = match depth {
            OutputDepth::Bits8 => 8,
            OutputDepth::Bits16 => 16,
        };
        let z = deflate(&samples(p.image, depth));
        write!(
            out,
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} \
             /BitsPerComponent {bpc} /Filter /FlateDecode /Length {} >>\nstream\n",
            z.len()
        )
        .expect("write to Vec");
        out.extend_from_slice(&z);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let xref = out.len();
    let n = offsets.len() + 1;
    write!(out, "xref\n0 {n}\n0000000000 65535 f \n").expect("write to Vec");
    for o in &offsets {
        writeln!(out, "{o:010} 00000 n ").expect("write to Vec");
    }
    write!(
        out,
        "trailer\n<< /Size {n} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .expect("write to Vec");
    Ok(out)
}

/// Write `pages` as a PDF file; see [`encode_pdf`].
pub fn save_pdf(
    path: &Path,
    pages: &[Page<'_>],
    depth: OutputDepth,
    icc: Option<&[u8]>,
) -> Result<(), Error> {
    let producer = concat!("ScannerCraft ", env!("CARGO_PKG_VERSION"));
    std::fs::write(path, encode_pdf(pages, depth, icc, producer)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// The image stream of page `k` (0-based), inflated.
    fn image_stream(pdf: &[u8], k: usize) -> Vec<u8> {
        let mut at = 0;
        for _ in 0..=k {
            at += find(&pdf[at..], b"/Subtype /Image").unwrap() + 1;
        }
        let head = &pdf[at..];
        let len_at = find(head, b"/Length ").unwrap() + 8;
        let digits: Vec<u8> = head[len_at..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .copied()
            .collect();
        let len: usize = String::from_utf8(digits).unwrap().parse().unwrap();
        let s = find(head, b"stream\n").unwrap() + 7;
        miniz_oxide::inflate::decompress_to_vec_zlib(&head[s..s + len]).unwrap()
    }

    #[test]
    fn single_page_16bit_rgb_with_icc() {
        let im = Image16::from_vec(3, 2, 3, (0..18).map(|v| v * 3000 + 7).collect()).unwrap();
        let icc = vec![1u8; 300];
        let pdf = encode_pdf(
            &[Page {
                image: &im,
                dpi: 300,
            }],
            OutputDepth::Bits16,
            Some(&icc),
            "t",
        )
        .unwrap();
        assert!(pdf.starts_with(b"%PDF-1.5"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        assert!(find(&pdf, b"/ColorSpace [/ICCBased 4 0 R]").is_some());
        assert!(find(&pdf, b"/BitsPerComponent 16").is_some());
        // 3 px at 300 ppi = 0.72 pt
        assert!(find(&pdf, b"/MediaBox [0 0 0.7200 0.4800]").is_some());
        let want: Vec<u8> = im.data().iter().flat_map(|v| v.to_be_bytes()).collect();
        assert_eq!(image_stream(&pdf, 0), want);
    }

    #[test]
    fn multi_page_8bit_grey_and_xref_offsets() {
        let a = Image16::from_vec(2, 2, 1, vec![0, 257, 65534, 65535]).unwrap();
        let b = Image16::from_vec(1, 1, 1, vec![30000]).unwrap();
        let pdf = encode_pdf(
            &[Page { image: &a, dpi: 72 }, Page { image: &b, dpi: 72 }],
            OutputDepth::Bits8,
            None,
            "t",
        )
        .unwrap();
        assert!(find(&pdf, b"/Count 2").is_some());
        assert_eq!(image_stream(&pdf, 0), vec![0, 1, 254, 255]);
        assert_eq!(image_stream(&pdf, 1), b.to_8bit());
        // every xref entry points at "N 0 obj"
        let x = find(&pdf, b"xref\n").unwrap();
        let table = std::str::from_utf8(&pdf[x..]).unwrap();
        for (k, line) in table.lines().skip(3).take(9).enumerate() {
            let off: usize = line[..10].parse().unwrap();
            let want = format!("{} 0 obj", k + 1);
            assert!(pdf[off..].starts_with(want.as_bytes()), "object {}", k + 1);
        }
    }
}
