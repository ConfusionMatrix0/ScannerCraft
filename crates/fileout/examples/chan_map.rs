//! Diagnostic: per-channel transfer from ours to the reference (pixel-aligned 8-bit TIFFs).
//! `cargo run --release -p fileout --example chan_map -- <reference.tif> <ours.tif> <dx>`
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = fileout::load_tiff16(std::path::Path::new(&a[0])).unwrap();
    let o = fileout::load_tiff16(std::path::Path::new(&a[1])).unwrap();
    let dx: usize = a[2].parse().unwrap();
    let (w, h) = (r.width() as usize - 8, r.height() as usize);
    let mut acc = vec![[(0f64, 0usize); 3]; 32];
    for y in 0..h {
        let (rr, oo) = (r.row(y as u32), o.row(y as u32));
        for x in 4..w {
            for c in 0..3 {
                let ov = oo[(x + dx) * 3 + c] / 2048;
                let e = &mut acc[ov as usize][c];
                e.0 += f64::from(rr[x * 3 + c]) / 257.0;
                e.1 += 1;
            }
        }
    }
    println!("ours(8bit)  ->  reference mean R G B");
    for (k, v) in acc.iter().enumerate() {
        let m = v.map(|(s, n)| if n > 200 { s / n as f64 } else { f64::NAN });
        println!("{:4} {:7.1} {:7.1} {:7.1}", k * 8 + 4, m[0], m[1], m[2]);
    }
}
