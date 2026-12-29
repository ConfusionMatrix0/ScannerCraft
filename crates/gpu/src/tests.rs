use super::*;
use std::time::Instant;

fn sample_img(w: u32, h: u32) -> Arc<Image16> {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            data.push(((x * 1024 + 2000) % 65536) as u16);
            data.push(((y * 1365 + 4000) % 65536) as u16);
            data.push((((x + y) * 512 + 6000) % 65536) as u16);
        }
    }
    Arc::new(Image16::from_vec(w, h, 3, data).unwrap())
}

#[test]
fn gpu_tone_slidefilm_and_basic_matches_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = sample_img(w, h);
    let mut g = imgproc::tone::gradation::Gradation::default();
    g.channels[0].midtone = -0.25;
    let basic = imgproc::basic::BasicTone {
        exposure: 0.4,
        contrast: 20.0,
        highlights: -30.0,
        shadows: 40.0,
        whites: 15.0,
        blacks: -10.0,
    };
    let base = Chain {
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        ..Default::default()
    };
    let frame_chain = Chain {
        film_color: Some(pipeline::chain::FilmColor::from_profile(
            &imgproc::slidefilm::SlideProfile::generic_e6(),
            1.0,
        )),
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        gradation: Some(g.clone()),
        basic: Some(basic),
        ..Default::default()
    };
    let (cpu_out, _) = frame_chain.run(&raw, None).unwrap();

    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &frame_chain,
        Some(&g),
        &Rotation::default(),
        None,
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_out.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 2,
        "GPU SlideFilm + BasicTone (incl. Highlights/Shadows) differed by {max_diff}"
    );
}

#[test]
fn gpu_sharpen_and_grain_match_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = sample_img(w, h);
    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };
    let frame_chain = Chain {
        tone_input: ToneInput::None,
        sharpen: Some(imgproc::sharpen::Sharpen {
            power: 1.75,
            radius: 1.6,
            ..Default::default()
        }),
        grain: Some(imgproc::grain::GrainReduction {
            power: 0.25,
            ..Default::default()
        }),
        ..Default::default()
    };
    let (cpu_out, _) = frame_chain.run(&raw, None).unwrap();

    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &frame_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_out.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 1,
        "GPU Sharpen + Grain differed from CPU by {max_diff}"
    );
}

#[test]
fn gpu_c2g_gamma_and_saturation_match_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = sample_img(w, h);
    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };

    // 1. B&W Mix (ColorToGray with channel weights + sepia toning) + GammaCorrection
    let c2g_chain = Chain {
        tone_input: ToneInput::None,
        color_to_gray: Some(imgproc::color::ColorToGray {
            weights: [40.0, 20.0, -30.0, -15.0, -50.0, 10.0],
            grey: imgproc::color::REC601,
            tint_hue: 35.0,
            tint_strength: 60.0,
        }),
        gamma_correction: Some((1.0, 1.4)),
        ..Default::default()
    };
    assert!(supports_chain(&c2g_chain, false));
    let (cpu_c2g, _) = c2g_chain.run(&raw, None).unwrap();
    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &c2g_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_c2g.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 1,
        "GPU ColorToGray + GammaCorrection differed from CPU by {max_diff}"
    );

    // 2. General Saturation (boost > 1 with protect = true)
    let sat_chain = Chain {
        tone_input: ToneInput::None,
        saturation: Some(imgproc::color::Saturation {
            amount: 1.8,
            protect: true,
        }),
        ..Default::default()
    };
    assert!(supports_chain(&sat_chain, false));
    let (cpu_sat, _) = sat_chain.run(&raw, None).unwrap();
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &sat_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_sat.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 1,
        "GPU Saturation (protect=true) differed from CPU by {max_diff}"
    );
}

#[test]
fn gpu_usm_threshold_and_multiframe_match_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = sample_img(w, h);
    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };

    // 1. USM with threshold > 0
    let usm_chain = Chain {
        tone_input: ToneInput::None,
        sharpen: Some(imgproc::sharpen::Sharpen {
            power: 2.0,
            radius: 1.5,
            threshold: 0.15,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(supports_chain(&usm_chain, false));
    let (cpu_usm, _) = usm_chain.run(&raw, None).unwrap();
    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &usm_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_usm.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 2,
        "GPU USM (threshold=0.15) differed from CPU by {max_diff}"
    );

    // 2. Multi-frame preview (2 distinct frames on one backdrop)
    let f1_rect = (4u32, 4u32, 24u32, 40u32);
    let f2_rect = (34u32, 6u32, 26u32, 36u32);
    let f1_chain = Chain {
        tone_input: ToneInput::None,
        basic: Some(imgproc::basic::BasicTone {
            exposure: 0.5,
            ..Default::default()
        }),
        ..Default::default()
    };
    let f2_chain = Chain {
        tone_input: ToneInput::None,
        color_to_gray: Some(imgproc::color::ColorToGray::default()),
        ..Default::default()
    };
    gpu.render_frames(
        &raw,
        &base,
        &[
            GpuFrame {
                rect: f1_rect,
                obb: None,
                chain: &f1_chain,
                auto_gradation: None,
            },
            GpuFrame {
                rect: f2_rect,
                obb: None,
                chain: &f2_chain,
                auto_gradation: None,
            },
        ],
        &Rotation::default(),
    );
    let (_, _, mf_rgba) = gpu.readback_display_rgba8().unwrap();
    let (cpu_f1, _) = f1_chain.run(&raw.crop(4, 4, 24, 40), None).unwrap();
    let (cpu_f2, _) = f2_chain.run(&raw.crop(34, 6, 26, 36), None).unwrap();
    // Check interior of frame 1, frame 2, and backdrop pixel (0, 0)
    for c in 0..3 {
        let b_cpu = (raw.data()[c] >> 8) as u8;
        assert_eq!(mf_rgba[c], b_cpu, "backdrop mismatch ch {c}");
        let i1 = ((10 * w + 10) * 4) as usize;
        let c1 = (cpu_f1.data()[(6 * 24 + 6) * 3 + c] >> 8) as u8;
        assert!(mf_rgba[i1 + c].abs_diff(c1) <= 1, "frame 1 mismatch ch {c}");
        let i2 = ((12 * w + 40) * 4) as usize;
        let c2 = (cpu_f2.data()[(6 * 26 + 6) * 3 + c] >> 8) as u8;
        assert!(mf_rgba[i2 + c].abs_diff(c2) <= 1, "frame 2 mismatch ch {c}");
    }
}

#[test]
fn gpu_mark_overlay_matches_cpu_paint_marks() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = Arc::new(Image16::from_vec(w, h, 3, vec![20_000u16; (w * h * 3) as usize]).unwrap());
    let mut mask = vec![0u8; (w * h) as usize];
    mask[(20 * w + 30) as usize] = 2;
    mask[(21 * w + 31) as usize] = 2;

    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };
    let mut cpu = (*raw).clone();
    imgproc::softdust::paint_marks(&mut cpu, &mask, 3, 2400);

    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &base,
        None,
        &Rotation::default(),
        Some((&mask, 3, 2400)),
        None,
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            assert_eq!(cpu8, gpu8, "mismatch at pixel {i} ch {c}");
        }
    }
}

#[test]
fn only_the_windows_software_renderer_is_refused() {
    use wgpu::{Backend, DeviceType};
    assert!(is_windows_software_renderer(Backend::Dx12, DeviceType::Cpu));
    assert!(!is_windows_software_renderer(
        Backend::Dx12,
        DeviceType::DiscreteGpu
    ));
    assert!(!is_windows_software_renderer(
        Backend::Dx12,
        DeviceType::IntegratedGpu
    ));
    // the Linux software renderer runs every shader
    assert!(!is_windows_software_renderer(
        Backend::Vulkan,
        DeviceType::Cpu
    ));
}

#[test]
fn gpu_softdust_analyze_and_repair_match_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    if !ctx.can_process() {
        eprintln!("skipped: the Windows software renderer crashes on these shaders");
        return;
    }
    let (w, h) = (160u32, 160u32);
    let mut im = Image16::new(w, h, 3);
    let mut s = 12345u32;
    for v in im.data_mut().chunks_mut(3) {
        s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let n = ((s >> 16) % 801) as i32 - 400;
        v.fill((40_000 + n) as u16);
    }
    // Plant 3 dark dust specks well away from the 12-px edge margin.
    for (sx, sy, sz) in [(45u32, 50u32, 3u32), (95, 70, 4), (60, 115, 2)] {
        for dy in 0..sz {
            for dx in 0..sz {
                let o = ((sx + dx) * 3) as usize;
                im.row_mut(sy + dy)[o..o + 3].fill(5_000);
            }
        }
    }
    let raw = Arc::new(im);
    let set = imgproc::softdust::Settings {
        polarity: imgproc::softdust::Polarity::Auto,
        mode: imgproc::softdust::Mode::Correct,
        dpi: 1600,
        ..Default::default()
    };

    let cpu_cands = imgproc::softdust::analyze(&raw, true, false, set.polarity, set.dpi);
    let mut gpu = GpuPreview::new(ctx);
    let gpu_cands = gpu.analyze_soft_dust(&raw, (0, 0, w, h), true, false, set.polarity, set.dpi);

    assert_eq!(
        gpu_cands.items().len(),
        cpu_cands.items().len(),
        "GPU candidate count {} != CPU {}",
        gpu_cands.items().len(),
        cpu_cands.items().len()
    );
    let (cpu_mask, cpu_def) = cpu_cands.mask(w as usize, h as usize, &set, None);
    let (gpu_mask, gpu_def) = gpu_cands.mask(w as usize, h as usize, &set, None);
    assert!(cpu_def > 0 && gpu_def > 0, "expected specks to be detected");
    let overlap = cpu_mask
        .iter()
        .zip(&gpu_mask)
        .filter(|&(&a, &b)| a == 2 && b == 2)
        .count();
    assert!(
        overlap * 10 >= cpu_def * 9,
        "GPU mask overlap {overlap}/{cpu_def} too low"
    );

    // Compare GPU repair vs CPU repair on the same candidates.
    let cpu_cleaned = cpu_cands.apply(&raw, &set, None);
    let prep = cpu_cands.prepare_repair(w as usize, h as usize, &set, None);
    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &base,
        None,
        &Rotation::default(),
        None,
        Some((&prep, "test_repair")),
        None,
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    // Verify all planted speck centers are repaired back near background (~40_000 >> 8 = 156).
    for (sx, sy) in [(46u32, 51u32), (96, 71), (60, 115)] {
        let idx = (sy * w + sx) as usize;
        let gpu_r = rgba[idx * 4];
        let cpu_r = (cpu_cleaned.image.data()[idx * 3] >> 8) as u8;
        assert!(
            gpu_r > 130,
            "speck at ({sx},{sy}) was not repaired on GPU (val={gpu_r}, cpu={cpu_r})"
        );
        assert!(
            gpu_r.abs_diff(cpu_r) <= 10,
            "GPU repair ({gpu_r}) diverged from CPU ({cpu_r}) at ({sx},{sy})"
        );
    }
}

#[test]
fn gpu_irdust_matches_cpu_with_nonzero_offset() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 64u32);
    let (off_x, off_y) = (3i32, -2i32);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    let mut ir_d = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let base = 20000 + x as u16 * 150 + y as u16 * 50;
            rgb.extend([base, base / 2, base / 3]);
            ir_d.push(45000);
        }
    }
    // Plant a 3×3 dust speck at (32, 32) in RGB, and at (32 + off_x, 32 + off_y) in IR
    // so `shift(ir, off_x, off_y)` aligns them identically on CPU and GPU.
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let rgb_i = ((32 + dy) * w as i32 + (32 + dx)) as usize;
            rgb[3 * rgb_i..3 * rgb_i + 3].fill(300);
            let ir_i = ((32 + off_y + dy) * w as i32 + (32 + off_x + dx)) as usize;
            ir_d[ir_i] = 5000;
        }
    }
    let raw = Arc::new(Image16::from_vec(w, h, 3, rgb).unwrap());
    let ir = Arc::new(Image16::from_vec(w, h, 1, ir_d).unwrap());
    let dset = imgproc::dust::Settings {
        dpi: 300,
        offset: Some((off_x, off_y)),
        mode: imgproc::dust::FilmMode::Slide,
        repair: imgproc::dust::Repair::Inpaint,
        ..Default::default()
    };
    let chain = Chain {
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        dust: Some(dset.clone()),
        ..Default::default()
    };
    let base = Chain {
        tone_input: chain.tone_input.clone(),
        ..Default::default()
    };
    let (cpu_out, _) = chain.run(&raw, Some(&ir)).unwrap();

    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &chain,
        None,
        &Rotation::default(),
        None,
        None,
        Some(GpuIrDustInput {
            ir: &ir,
            settings: &dset,
            allowed_mask: None,
            key: "test_ir_nonzero_offset",
        }),
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_out.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 2,
        "GPU IR Dust with non-zero offset ({off_x}, {off_y}) differed from CPU by {max_diff}"
    );
}

#[test]
fn gpu_irdust_matches_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 64u32);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    let mut ir_d = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let base = 20000 + x as u16 * 150 + y as u16 * 50;
            rgb.extend([base, base / 2, base / 3]);
            ir_d.push(45000);
        }
    }
    // Plant a 3×3 opaque dust speck at (32, 32)
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let i = ((32 + dy) * w as i32 + (32 + dx)) as usize;
            ir_d[i] = 5000;
            rgb[3 * i..3 * i + 3].fill(300);
        }
    }
    let raw = Arc::new(Image16::from_vec(w, h, 3, rgb).unwrap());
    let ir = Arc::new(Image16::from_vec(w, h, 1, ir_d).unwrap());
    let dset = imgproc::dust::Settings {
        dpi: 300,
        offset: Some((0, 0)),
        mode: imgproc::dust::FilmMode::Slide,
        repair: imgproc::dust::Repair::Inpaint,
        ..Default::default()
    };
    let chain = Chain {
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        dust: Some(dset.clone()),
        ..Default::default()
    };
    let base = Chain {
        tone_input: chain.tone_input.clone(),
        ..Default::default()
    };
    let (cpu_out, _) = chain.run(&raw, Some(&ir)).unwrap();

    let mut gpu = GpuPreview::new(ctx);
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &chain,
        None,
        &Rotation::default(),
        None,
        None,
        Some(GpuIrDustInput {
            ir: &ir,
            settings: &dset,
            allowed_mask: None,
            key: "test_ir_inpaint",
        }),
    );
    let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
    let mut max_diff = 0u8;
    for i in 0..(w * h) as usize {
        for c in 0..3 {
            let cpu8 = (cpu_out.data()[i * 3 + c] >> 8) as u8;
            let gpu8 = rgba[i * 4 + c];
            max_diff = max_diff.max(cpu8.abs_diff(gpu8));
        }
    }
    assert!(
        max_diff <= 2,
        "GPU IR Dust (Inpaint) differed from CPU by {max_diff}"
    );

    // Verify Mark mode highlights the speck in red/magenta
    let mark_set = imgproc::dust::Settings {
        repair: imgproc::dust::Repair::Mark,
        ..dset
    };
    let mark_chain = Chain {
        dust: Some(mark_set.clone()),
        ..chain
    };
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &mark_chain,
        None,
        &Rotation::default(),
        None,
        None,
        Some(GpuIrDustInput {
            ir: &ir,
            settings: &mark_set,
            allowed_mask: None,
            key: "test_ir_mark",
        }),
    );
    let (_, _, mrgba) = gpu.readback_display_rgba8().unwrap();
    let ci = ((32 * w + 32) * 4) as usize;
    assert_eq!(mrgba[ci], 255, "IR Mark center should be red");
    assert_eq!(mrgba[ci + 1], 0, "IR Mark center green should be 0");
}

/// Release GPU benchmark on 27.1 MP 2400 ppi file:
/// `cargo test --release -p gpu bench_gpu_2400 -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_gpu_2400() {
    let ctx = GpuContext::new_headless().expect("GPU adapter");
    let path = std::path::Path::new("../../testdata/slide_raw-2026-11-26/Test Image 1 RAW.tif");
    let raw = Arc::new(fileout::load_tiff16(path).expect("load bench raw"));
    let (w, h) = (raw.width(), raw.height());
    let mut gpu = GpuPreview::new(ctx.clone());
    let base = Chain {
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        ..Default::default()
    };
    let mut frame_chain = Chain {
        film_color: Some(pipeline::chain::FilmColor::from_profile(
            &imgproc::slidefilm::SlideProfile::generic_e6(),
            1.0,
        )),
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 2.2,
        },
        basic: Some(imgproc::basic::BasicTone {
            exposure: 0.3,
            contrast: 15.0,
            highlights: -25.0,
            shadows: 35.0,
            ..Default::default()
        }),
        sharpen: Some(imgproc::sharpen::Sharpen {
            power: 1.75,
            radius: 1.6,
            ..Default::default()
        }),
        ..Default::default()
    };

    let t0 = Instant::now();
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &frame_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    println!(
        "[GPU] Cold upload + SlideFilm + BasicTone(H/S) + USM (27.1 MP): {:.1?}",
        t0.elapsed()
    );

    // Warm Shadows/Highlights drag (reuses pre_basic AND blur_a!)
    frame_chain.basic.as_mut().unwrap().shadows = 50.0;
    let t1 = Instant::now();
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &frame_chain,
        None,
        &Rotation::default(),
        None,
        None,
        None,
    );
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    println!(
        "[GPU] Warm Shadows slider drag + USM (27.1 MP): {:.1?}",
        t1.elapsed()
    );

    // Phase 3a: GPU softdust analyze (27.1 MP)
    let sd = imgproc::softdust::Settings {
        dpi: 2400,
        mode: imgproc::softdust::Mode::Correct,
        ..Default::default()
    };
    let t2 = Instant::now();
    let cands = gpu.analyze_soft_dust(&raw, (0, 0, w, h), true, false, sd.polarity, sd.dpi);
    println!(
        "[GPU] softdust::analyze (27.1 MP, {} candidates): {:.1?}",
        cands.items().len(),
        t2.elapsed()
    );

    // Phase 3b: GPU softdust repair (27.1 MP)
    let t3 = Instant::now();
    let prep = cands.prepare_repair(w as usize, h as usize, &sd, None);
    let prep_ms = t3.elapsed();
    let t4 = Instant::now();
    gpu.render_frame(
        &raw,
        false,
        &base,
        (0, 0, w, h),
        &frame_chain,
        None,
        &Rotation::default(),
        None,
        Some((&prep, "bench_repair_1")),
        None,
    );
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    println!(
        "[GPU] softdust::repair (27.1 MP, {} pieces): prep {:.1?}, GPU render {:.1?}",
        prep.pieces.len(),
        prep_ms,
        t4.elapsed()
    );

    // CPU vs GPU IR Dust benchmark on 27.1 MP (if sibling _ir.tif exists)
    let ir_path =
        std::path::Path::new("../../testdata/slide_raw-2026-11-26/Test Image 1 RAW_ir.tif");
    if ir_path.exists() {
        let ir = Arc::new(fileout::load_tiff16(ir_path).expect("load bench ir"));
        let mut dset = imgproc::dust::Settings {
            dpi: 2400,
            mode: imgproc::dust::FilmMode::Slide,
            ..Default::default()
        };
        let ir_chain = Chain {
            tone_input: ToneInput::Gamma {
                gamma_in: 1.0,
                gamma_out: 2.2,
            },
            dust: Some(dset.clone()),
            ..Default::default()
        };
        let t5 = Instant::now();
        let (_, rep) = ir_chain.run(&raw, Some(&ir)).expect("cpu ir dust");
        println!(
            "[CPU] IR Dust (27.1 MP, {:?}): total {:.1?}, stages {:?}",
            rep.dust,
            t5.elapsed(),
            rep.stages
        );

        // Cold GPU IR Dust (IR upload + registration + detect + inpaint)
        let t6 = Instant::now();
        gpu.render_frame(
            &raw,
            false,
            &base,
            (0, 0, w, h),
            &ir_chain,
            None,
            &Rotation::default(),
            None,
            None,
            Some(GpuIrDustInput {
                ir: &ir,
                settings: &dset,
                allowed_mask: None,
                key: "bench_ir_cold",
            }),
        );
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        println!(
            "[GPU] Cold IR Dust (27.1 MP, upload+reg+detect+inpaint): {:.1?}",
            t6.elapsed()
        );

        // Warm GPU IR Dust slider drag (Detection 10 -> 12, reuses IR upload + registration!)
        dset.strength = 12;
        let t7 = Instant::now();
        gpu.render_frame(
            &raw,
            false,
            &base,
            (0, 0, w, h),
            &ir_chain,
            None,
            &Rotation::default(),
            None,
            None,
            Some(GpuIrDustInput {
                ir: &ir,
                settings: &dset,
                allowed_mask: None,
                key: "bench_ir_warm",
            }),
        );
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        println!(
            "[GPU] Warm IR Dust slider drag (27.1 MP, detect+inpaint): {:.1?}",
            t7.elapsed()
        );
    }
}

#[test]
fn gpu_matches_cpu_spot_retouch() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (96u32, 80u32);
    let mut data = vec![0u16; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 3) as usize;
            data[o] = ((x * 500 + y * 120) % 60000) as u16;
            data[o + 1] = ((x * 200 + y * 450) % 60000) as u16;
            data[o + 2] = ((x * 350 + y * 250) % 60000) as u16;
        }
    }
    let raw = Arc::new(Image16::from_vec(w, h, 3, data).unwrap());
    let stamps = vec![
        imgproc::clone::CloneStamp {
            src: [0.25, 0.30],
            dst: [0.55, 0.50],
            radius: 0.14,
            feather: 0.5,
            opacity: 1.0,
        },
        imgproc::clone::CloneStamp {
            src: [0.50, 0.45],
            dst: [0.58, 0.52],
            radius: 0.10,
            feather: 0.3,
            opacity: 0.75,
        },
    ];
    let base = Chain {
        tone_input: ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: 1.0,
        },
        ..Default::default()
    };
    let mut frame_chain = base.clone();
    frame_chain.clone_stamps = stamps.clone();
    assert!(supports_chain(&frame_chain, false));

    for turns in [0i8, 1] {
        let rot = Rotation {
            quarter_turns: turns,
            ..Default::default()
        };
        let mut gpu = GpuPreview::new(ctx.clone());
        let (_, dw, dh) = gpu.render_frame(
            &raw,
            false,
            &base,
            (0, 0, w, h),
            &frame_chain,
            None,
            &rot,
            None,
            None,
            None,
        );
        let (_, _, gpu_px) = gpu.readback_display_rgba8().unwrap();

        let mut cpu_chain = frame_chain.clone();
        cpu_chain.rotation = Some(rot);
        let (cpu_img, _) = cpu_chain.run(&raw, None).unwrap();
        assert_eq!((cpu_img.width(), cpu_img.height()), (dw, dh));

        let mut max_diff = 0i32;
        for y in 0..dh {
            let row = cpu_img.row(y);
            for x in 0..dw {
                let gi = ((y * dw + x) * 4) as usize;
                let ci = (x * 3) as usize;
                for c in 0..3 {
                    let g8 = i32::from(gpu_px[gi + c]);
                    let c8 = i32::from(row[ci + c] >> 8);
                    max_diff = max_diff.max((g8 - c8).abs());
                }
            }
        }
        assert!(
            max_diff <= 1,
            "turns={turns}: GPU vs CPU Spot Retouch max diff {max_diff} > 1"
        );
    }
}

#[test]
fn gpu_curves_match_cpu() {
    let Some(ctx) = GpuContext::new_headless() else {
        return;
    };
    let (w, h) = (64u32, 48u32);
    let raw = sample_img(w, h);
    let base = Chain {
        tone_input: ToneInput::None,
        ..Default::default()
    };
    let mut gpu = GpuPreview::new(ctx);
    // region + composite + one channel curve, with and without Refine Saturation, in normal
    // and luminance mode (curves spec §3f)
    for (refine, luminance) in [(1.0, false), (0.3, false), (1.0, true), (0.3, true)] {
        let frame_chain = Chain {
            tone_input: ToneInput::None,
            saturation: Some(imgproc::color::Saturation {
                amount: 1.3,
                protect: false,
            }),
            curves: Some(imgproc::curves::Curves {
                region_amounts: [20.0, -10.0, 30.0, -40.0],
                rgb: vec![(0.0, 0.05), (0.3, 0.2), (0.7, 0.85), (1.0, 0.95)],
                red: vec![(0.0, 0.0), (0.5, 0.6), (1.0, 1.0)],
                refine_saturation: refine,
                luminance,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(supports_chain(&frame_chain, false));
        let (cpu_out, _) = frame_chain.run(&raw, None).unwrap();
        gpu.render_frame(
            &raw,
            false,
            &base,
            (0, 0, w, h),
            &frame_chain,
            None,
            &Rotation::default(),
            None,
            None,
            None,
        );
        let (_, _, rgba) = gpu.readback_display_rgba8().unwrap();
        let mut max_diff = 0u8;
        for i in 0..(w * h) as usize {
            for c in 0..3 {
                let cpu8 = (cpu_out.data()[i * 3 + c] >> 8) as u8;
                max_diff = max_diff.max(cpu8.abs_diff(rgba[i * 4 + c]));
            }
        }
        assert!(
            max_diff <= 1,
            "GPU Curves (refine {refine}, luminance {luminance}) differed from CPU by {max_diff}"
        );
    }
}
