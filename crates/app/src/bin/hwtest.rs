//! `hwtest`: hardware diagnostics for open protocol questions. Not part of the product.
//!
//! Usage: hwtest <output-dir>
//! Writes `report.txt` plus raw pass data (`*.raw`, exactly as received) to the directory.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use scan_proto::block::lines_per_block;
use scan_proto::bytes::{ACK, CAN, CMD_FOCUS, CMD_FOCUS_RESULT, CMD_SETTINGS, ESC, FOCUS_AUTO};
use scan_proto::settings::GammaMode;
use scan_proto::{
    BlockFlow, ColorMode, ScanSettings, Session, Source, StartReply, StdDelay, Transport,
};
use scan_usb::UsbTransport;

type S = Session<UsbTransport, StdDelay>;

fn open() -> Result<S> {
    Ok(Session::new(UsbTransport::open_first()?, StdDelay))
}

fn px(mm: f64, dpi: u32) -> u32 {
    (mm / 25.4 * f64::from(dpi)).round() as u32
}

/// A settings block for a film-area patch given in mm.
fn patch(source: Source, dpi: u32, x: f64, y: f64, w: f64, h: f64, depth: u8) -> ScanSettings {
    let mut s = ScanSettings {
        x_dpi: dpi,
        y_dpi: dpi,
        left: px(x, dpi),
        top: px(y, dpi),
        width: px(w, dpi),
        height: px(h, dpi),
        color: ColorMode::color_for(source),
        depth,
        source,
        speed: 0,
        lines_per_block: 0,
        gamma: GammaMode::UserLinear,
    };
    s.lines_per_block = lines_per_block(
        s.width,
        s.height,
        s.color.planes(),
        s.bytes_per_sample(),
        s.color == ColorMode::ColorReflective,
    );
    s
}

struct PassOut {
    start: StartReply,
    data: Vec<u8>,
    completed: bool,
    secs: f64,
}

/// One pass built from primitives so tests can patch settings bytes, set focus, apply a
/// gamma gain, or stop after `stop_after` blocks (`cancel` = send CAN; otherwise the
/// caller abandons the transfer by dropping the session).
fn pass(
    s: &mut S,
    st: &ScanSettings,
    gain: f64,
    focus: Option<u8>,
    patches: &[(usize, u8)],
    stop_after: Option<u32>,
) -> Result<PassOut> {
    let t = Instant::now();
    s.wait_lamp()?;
    s.wait_ready()?;
    s.initialize()?;
    s.send_gamma_tables(st.color, gain)?;
    if let Some(f) = focus {
        s.set_focus(f)?;
    }
    let mut block = st.encode();
    for &(off, v) in patches {
        block[off] = v;
    }
    s.set(CMD_SETTINGS, &block)?;
    s.set_gamma_mode(st)?;
    let start = s.start()?;
    let mut data = Vec::new();
    let completed = match stop_after {
        None => s.read_blocks(&start, st.payload_bytes()?, |_, d| {
            data.extend_from_slice(d);
            BlockFlow::Continue
        })?,
        Some(n) => s.read_blocks(&start, st.payload_bytes()?, |i, d| {
            data.extend_from_slice(d);
            if i + 1 >= n {
                BlockFlow::Cancel
            } else {
                BlockFlow::Continue
            }
        })?,
    };
    Ok(PassOut {
        start,
        data,
        completed,
        secs: t.elapsed().as_secs_f64(),
    })
}

fn save(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    let p = dir.join(format!("{name}.raw"));
    std::fs::write(&p, data)?;
    Ok(p)
}

fn describe(st: &ScanSettings, o: &PassOut) -> String {
    let row = st.width as usize * 3 * st.bytes_per_sample() as usize;
    let rows = o.data.len() as f64 / (row as f64);
    format!(
        "dpi {} area {}x{} px @ {},{} | start: block {} x {} + last {} | received {} bytes = {:.3} rows of {} B (expected {} rows) | {:.1} s{}",
        st.x_dpi,
        st.width,
        st.height,
        st.left,
        st.top,
        o.start.block_bytes,
        o.start.block_count,
        o.start.last_block_bytes,
        o.data.len(),
        rows,
        row,
        st.height,
        o.secs,
        if o.completed { "" } else { " (stopped early)" }
    )
}

/// Median of each of the three lines of a line-sequential 16-bit pass, in percent of
/// full scale (infrared: nearly equal; a color pass sent as infrared: the film's colors).
fn line_medians(st: &ScanSettings, data: &[u8]) -> [f64; 3] {
    let w = st.width as usize;
    let mut lines: [Vec<u16>; 3] = Default::default();
    for row in data.chunks_exact(w * 3 * 2) {
        for (k, line) in lines.iter_mut().enumerate() {
            line.extend(
                row[k * w * 2..(k + 1) * w * 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c)),
            );
        }
    }
    lines.map(|mut v| {
        if v.is_empty() {
            return 0.0;
        }
        let m = v.len() / 2;
        f64::from(*v.select_nth_unstable(m).1) / 655.35
    })
}

macro_rules! test {
    ($rep:expr, $name:expr, $body:expr) => {{
        let t = Instant::now();
        writeln!($rep, "\n=== {} ===", $name).ok();
        println!("=== {} ===", $name);
        let r: Result<()> = (|| $body)();
        if let Err(e) = r {
            writeln!($rep, "ERROR: {e:#}").ok();
            println!("ERROR: {e:#}");
        }
        writeln!($rep, "({:.1} s)", t.elapsed().as_secs_f64()).ok();
    }};
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .context("usage: hwtest <output-dir>")?,
    );
    std::fs::create_dir_all(&dir)?;
    let mut rep = String::new();
    let only: Option<String> = std::env::args().nth(2);
    let want = |k: &str| only.as_deref().is_none_or(|o| o.split(',').any(|x| x == k));

    // Detail patch in frame 2 of the loaded strip (film area 1, scanner coordinates, mm).
    let (fx, fy) = (68.0, 126.0);

    if want("irreset") {
        test!(
            rep,
            "IR reset: infrared pass, FS S (read only), infrared pass",
            {
                // 10 x 10 mm in the middle of the loaded film, 300 ppi, 16-bit
                let st = patch(Source::TpuInfrared, 300, fx, fy, 10.0, 10.0, 16);
                let mut s = open()?;
                let o = pass(&mut s, &st, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "before: {} | line medians % {:.1?}",
                    describe(&st, &o),
                    line_medians(&st, &o.data)
                )?;
                save(&dir, "ir_before", &o.data)?;
                let reply = s.query([0x1C, b'S'], 64)?;
                writeln!(rep, "FS S reply ({} bytes): {reply:02X?}", reply.len())?;
                let o = pass(&mut s, &st, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "after FS S: {} | line medians % {:.1?}",
                    describe(&st, &o),
                    line_medians(&st, &o.data)
                )?;
                save(&dir, "ir_after", &o.data)?;
                Ok(())
            }
        );
    }

    if want("irreset2") {
        test!(
            rep,
            "IR reset 2: infrared pass, FS S + ESC # (scrambled), infrared pass",
            {
                let st = patch(Source::TpuInfrared, 300, fx, fy, 10.0, 10.0, 16);
                let mut s = open()?;
                let o = pass(&mut s, &st, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "before: line medians % {:.1?}",
                    line_medians(&st, &o.data)
                )?;
                let reply = s.query([0x1C, b'S'], 64)?;
                writeln!(rep, "FS S reply: {reply:02X?}")?;
                // the post-cancel transform (protocol spec 2.3)
                const K1: [u8; 5] = [0xC6, 0x30, 0xB8, 0x53, 0x9C];
                const K2: [u8; 8] = [0x81, 0x79, 0xF9, 0x44, 0x97, 0x1A, 0x5D, 0x36];
                let out: Vec<u8> = (0..32)
                    .map(|i| {
                        let b = (reply[i] ^ K1[i % 5]).rotate_right(3) ^ K2[i % 8];
                        b.rotate_left(3)
                    })
                    .collect();
                writeln!(rep, "ESC # payload: {out:02X?}")?;
                s.set([ESC, b'#'], &out)?;
                writeln!(rep, "ESC # acknowledged")?;
                let o = pass(&mut s, &st, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "after: line medians % {:.1?}",
                    line_medians(&st, &o.data)
                )?;
                let mut s = open()?;
                let o = pass(&mut s, &st, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "new session: line medians % {:.1?}",
                    line_medians(&st, &o.data)
                )?;
                Ok(())
            }
        );
    }

    if want("irprearm") {
        test!(
            rep,
            "IR pre-arm: color + IR, then color + re-arm + IR (healthy scanner)",
            {
                let color = patch(Source::Tpu, 300, fx, fy, 10.0, 10.0, 16);
                let ir = patch(Source::TpuInfrared, 300, fx, fy, 10.0, 10.0, 16);
                let mut s = open()?;
                pass(&mut s, &color, 1.0, None, &[], None)?;
                let a = pass(&mut s, &ir, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "IR without re-arm: line medians % {:.1?}",
                    line_medians(&ir, &a.data)
                )?;
                pass(&mut s, &color, 1.0, None, &[], None)?;
                s.rearm_infrared()?;
                writeln!(rep, "re-arm acknowledged")?;
                let b = pass(&mut s, &ir, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "IR after re-arm:   line medians % {:.1?}",
                    line_medians(&ir, &b.data)
                )?;
                // the two infrared passes sample for sample: mean absolute difference
                let diff: f64 = a
                    .data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(b.data.as_chunks::<2>().0)
                    .map(|(x, y)| {
                        (f64::from(u16::from_le_bytes(*x)) - f64::from(u16::from_le_bytes(*y)))
                            .abs()
                    })
                    .sum::<f64>()
                    / (a.data.len() / 2).max(1) as f64;
                writeln!(
                    rep,
                    "mean |difference| between the two IR passes: {:.3} % of full scale",
                    diff / 655.35
                )?;
                // re-arm twice in a row, then IR again
                s.rearm_infrared()?;
                s.rearm_infrared()?;
                let c = pass(&mut s, &ir, 1.0, None, &[(0x26, 2)], None)?;
                writeln!(
                    rep,
                    "IR after two re-arms: line medians % {:.1?}",
                    line_medians(&ir, &c.data)
                )?;
                Ok(())
            }
        );
    }

    if want("t1") {
        test!(rep, "T1 resolution list (ESC I)", {
            let mut s = open()?;
            let (status, data) = s.query_variable([ESC, b'I'])?;
            writeln!(rep, "status {status:#04x}, {} data bytes", data.len())?;
            writeln!(rep, "raw: {data:02X?}")?;
            let mut res = Vec::new();
            let mut i = 0;
            while i < data.len() {
                match data[i] {
                    b'R' if i + 2 < data.len() => {
                        res.push(u16::from_le_bytes([data[i + 1], data[i + 2]]));
                        i += 3;
                    }
                    b'A' if i + 4 < data.len() => {
                        let a = u16::from_le_bytes([data[i + 1], data[i + 2]]);
                        let b = u16::from_le_bytes([data[i + 3], data[i + 4]]);
                        writeln!(rep, "area entry: {a} x {b}")?;
                        i += 5;
                    }
                    _ => i += 1,
                }
            }
            writeln!(rep, "resolutions: {res:?}")?;
            Ok(())
        });
    }

    if want("t1b") {
        test!(rep, "T1b odd resolutions (film, 5 x 5 mm, 16-bit)", {
            for dpi in [243u32, 266, 1000, 4800, 6400] {
                let mut s = open()?;
                let st = patch(Source::Tpu, dpi, fx, fy, 5.0, 5.0, 16);
                match pass(&mut s, &st, 1.0, None, &[], None) {
                    Ok(o) => {
                        writeln!(rep, "{}", describe(&st, &o))?;
                        save(&dir, &format!("res{dpi}"), &o.data)?;
                    }
                    Err(e) => writeln!(rep, "dpi {dpi}: ERROR {e:#}")?,
                }
            }
            Ok(())
        });
    }

    if want("t2") {
        test!(rep, "T2 width rounding (300 dpi, height 40 px)", {
            for w in 97u32..=105 {
                let mut s = open()?;
                let mut st = patch(Source::Tpu, 300, fx, fy, 10.0, 10.0, 16);
                st.width = w;
                st.height = 40;
                let o = pass(&mut s, &st, 1.0, None, &[], None)?;
                let per_row = o.data.len() / 40;
                writeln!(
                    rep,
                    "requested width {w}: {} bytes, {} B/row = {:.2} px of 6 B; start block {} x{} + {}",
                    o.data.len(),
                    per_row,
                    per_row as f64 / 6.0,
                    o.start.block_bytes,
                    o.start.block_count,
                    o.start.last_block_bytes
                )?;
            }
            Ok(())
        });
    }

    if want("t3") {
        test!(rep, "T3a cancel mid-pass with CAN, then scan again", {
            let mut s = open()?;
            let st = patch(Source::Tpu, 1200, 50.0, 110.0, 40.0, 40.0, 16);
            let o = pass(&mut s, &st, 1.0, None, &[], Some(2))?;
            writeln!(rep, "aborted: {}", describe(&st, &o))?;
            let t = Instant::now();
            let small = patch(Source::Tpu, 300, fx, fy, 5.0, 5.0, 16);
            let o2 = pass(&mut s, &small, 1.0, None, &[], None)?;
            writeln!(
                rep,
                "next pass in same session: ok after {:.1} s: {}",
                t.elapsed().as_secs_f64(),
                describe(&small, &o2)
            )?;
            Ok(())
        });
        test!(rep, "T3b abandon mid-pass (no CAN, close), then recover", {
            {
                let mut s = open()?;
                let st = patch(Source::Tpu, 1200, 50.0, 110.0, 40.0, 40.0, 16);
                s.wait_lamp()?;
                s.wait_ready()?;
                s.initialize()?;
                s.send_gamma_tables(st.color, 1.0)?;
                s.send_settings(&st)?;
                s.set_gamma_mode(&st)?;
                let start = s.start()?;
                let mut buf = vec![0u8; start.block_bytes as usize + 1];
                for _ in 0..2 {
                    s.transport_mut().read_exact(&mut buf)?;
                    s.transport_mut().write_all(&[ACK])?;
                }
                writeln!(
                    rep,
                    "read 2 of {} blocks, then closed without CAN",
                    start.total_blocks()
                )?;
            }
            let mut s = open()?;
            s.transport_mut().set_read_timeout(Duration::from_secs(3));
            let t = Instant::now();
            match s.device_status() {
                Ok(st) => writeln!(
                    rep,
                    "status straight after reopen: OK in {:.1} s ({st:?})",
                    t.elapsed().as_secs_f64()
                )?,
                Err(e) => {
                    writeln!(
                        rep,
                        "status straight after reopen: {e} after {:.1} s",
                        t.elapsed().as_secs_f64()
                    )?;
                    let n = s.transport_mut().drain(Duration::from_millis(1500));
                    writeln!(rep, "drained {n} bytes")?;
                    match s.device_status() {
                        Ok(_) => writeln!(rep, "status after drain: OK")?,
                        Err(e) => {
                            writeln!(rep, "status after drain: {e}")?;
                            s.transport_mut().write_all(&[CAN])?;
                            let n2 = s.transport_mut().drain(Duration::from_millis(1500));
                            writeln!(rep, "sent CAN, drained {n2} bytes")?;
                            match s.device_status() {
                                Ok(_) => writeln!(rep, "status after CAN + drain: OK")?,
                                Err(e) => writeln!(rep, "status after CAN + drain: {e}")?,
                            }
                        }
                    }
                }
            }
            s.transport_mut().set_read_timeout(Duration::from_secs(30));
            let small = patch(Source::Tpu, 300, fx, fy, 5.0, 5.0, 16);
            let o = pass(&mut s, &small, 1.0, None, &[], None)?;
            writeln!(rep, "follow-up pass: {}", describe(&small, &o))?;
            Ok(())
        });
    }

    if want("t4") {
        test!(rep, "T4 fixed focus sweep (2400 dpi, 8 x 8 mm)", {
            for f in [0u8, 64, 128, 192, 254] {
                let mut s = open()?;
                let st = patch(Source::Tpu, 2400, fx, fy, 8.0, 8.0, 16);
                let o = pass(&mut s, &st, 1.0, Some(f), &[], None)?;
                writeln!(rep, "focus {f}: {}", describe(&st, &o))?;
                save(&dir, &format!("focus{f}"), &o.data)?;
            }
            writeln!(rep, "(no ESC p at all: see me_gain1)")?;
            Ok(())
        });
        test!(rep, "T4b autofocus (strip prescan, ESC p 0xFF, ESC q)", {
            let mut s = open()?;
            let cx = fx + 4.0;
            let cy = fy + 4.0;
            let strip = patch(Source::Tpu, 600, cx - 6.35, cy - 6.35, 12.7, 12.7, 16);
            let o = pass(&mut s, &strip, 1.0, None, &[], Some(1))?;
            writeln!(rep, "strip: {}", describe(&strip, &o))?;
            s.set(CMD_FOCUS, &[FOCUS_AUTO])?;
            std::thread::sleep(Duration::from_secs(2));
            let r = s.query(CMD_FOCUS_RESULT, 6)?;
            writeln!(
                rep,
                "ESC q reply: {r:02X?} (status bit0 = fail, position = last byte)"
            )?;
            if r[4] & 1 == 0 {
                let st = patch(Source::Tpu, 2400, fx, fy, 8.0, 8.0, 16);
                let o = pass(&mut s, &st, 1.0, Some(r[5]), &[], None)?;
                writeln!(
                    rep,
                    "patch at autofocus position {}: {}",
                    r[5],
                    describe(&st, &o)
                )?;
                save(&dir, "focus_auto", &o.data)?;
            }
            Ok(())
        });
    }

    if want("t5") {
        test!(
            rep,
            "T5 multi-exposure gain via gamma tables (2400 dpi, 8 x 8 mm)",
            {
                for (g, name) in [(1.0, "me_gain1"), (2.0, "me_gain2"), (4.0, "me_gain4")] {
                    let mut s = open()?;
                    let st = patch(Source::Tpu, 2400, fx, fy, 8.0, 8.0, 16);
                    let o = pass(&mut s, &st, g, None, &[], None)?;
                    writeln!(rep, "gain {g}: {}", describe(&st, &o))?;
                    save(&dir, name, &o.data)?;
                }
                Ok(())
            }
        );
    }

    if want("t6") {
        test!(rep, "T6 film area 2 (TPU2), 100 dpi, 20 x 20 mm", {
            let mut s = open()?;
            let st = patch(Source::Tpu2, 100, 20.0, 20.0, 20.0, 20.0, 16);
            let o = pass(&mut s, &st, 1.0, None, &[], None)?;
            writeln!(rep, "{}", describe(&st, &o))?;
            save(&dir, "tpu2", &o.data)?;
            Ok(())
        });
    }

    if want("t7") {
        test!(
            rep,
            "T7 infrared with lamp byte 0x26 = 2 vs 0 (300 dpi, 10 x 10 mm)",
            {
                for (v, name) in [(2u8, "ir_lamp2"), (0u8, "ir_lamp0")] {
                    let mut s = open()?;
                    let st = patch(Source::TpuInfrared, 300, fx, fy, 10.0, 10.0, 16);
                    let o = pass(&mut s, &st, 1.0, None, &[(0x26, v)], None)?;
                    writeln!(rep, "lamp byte {v}: {}", describe(&st, &o))?;
                    save(&dir, name, &o.data)?;
                }
                let mut s = open()?;
                let st = patch(Source::Tpu, 300, fx, fy, 10.0, 10.0, 16);
                let o = pass(&mut s, &st, 1.0, None, &[], None)?;
                writeln!(rep, "color reference: {}", describe(&st, &o))?;
                save(&dir, "ir_color_ref", &o.data)?;
                Ok(())
            }
        );
    }

    std::fs::write(dir.join("report.txt"), &rep)?;
    println!("\nreport: {}", dir.join("report.txt").display());
    if rep.contains("ERROR") {
        bail!("some tests failed (see report)");
    }
    Ok(())
}
