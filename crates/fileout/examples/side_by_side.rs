//! Diagnostic: two same-size images side by side, downscaled by an integer factor.
//! `cargo run --release -p fileout --example side_by_side -- <a.tif> <b.tif> <scale> <out.png> [x0 y0 w h]`
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let l = fileout::load_tiff16(std::path::Path::new(&a[0])).unwrap();
    let r = fileout::load_tiff16(std::path::Path::new(&a[1])).unwrap();
    let s: usize = a[2].parse().unwrap();
    let (x0, y0, cw, ch) = if a.len() >= 8 {
        let v: Vec<usize> = a[4..8].iter().map(|t| t.parse().unwrap()).collect();
        (v[0], v[1], v[2], v[3])
    } else {
        (
            0,
            0,
            l.width().min(r.width()) as usize,
            l.height().min(r.height()) as usize,
        )
    };
    let (ow, oh) = (cw / s, ch / s);
    let mut out = vec![0u16; ow * 2 * oh * 3];
    for (k, im) in [&l, &r].into_iter().enumerate() {
        for y in 0..oh {
            for x in 0..ow {
                let mut acc = [0u32; 3];
                for dy in 0..s {
                    let row = im.row((y0 + y * s + dy) as u32);
                    for dx in 0..s {
                        for c in 0..3 {
                            acc[c] += u32::from(row[(x0 + x * s + dx) * 3 + c]);
                        }
                    }
                }
                let o = (y * ow * 2 + k * ow + x) * 3;
                for c in 0..3 {
                    out[o + c] = (acc[c] / (s * s) as u32) as u16;
                }
            }
        }
    }
    let im = imgproc::Image16::from_vec((ow * 2) as u32, oh as u32, 3, out).unwrap();
    fileout::formats::save_png(
        std::path::Path::new(&a[3]),
        &im,
        fileout::OutputDepth::Bits8,
        96,
        None,
    )
    .unwrap();
}
