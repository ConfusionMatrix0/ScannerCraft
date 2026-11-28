//! Cross-platform `wgpu` compute pipeline for ScannerCraft (Phases 1 + 2).
//!
//! Runs fused tone/color (Slide Film 33³ LUT, Negative/Gamma LUT, AdobeRGB→sRGB CMS,
//! Gradation LUT, all 6 Picture Settings including 1/4-res Highlights/Shadows blur),
//! Sharpening (USM), Classic Grain Reduction, and Software Dust Mark-mode overlay
//! directly on GPU, writing `Rgba8Unorm` output textures that `egui-wgpu` displays
//! with zero CPU readback.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use imgproc::Image16;
use imgproc::geometry::Rotation;
use pipeline::chain::{Chain, ToneInput};
use rayon::prelude::*;

mod irdust;
mod softdust;

/// Shared `wgpu` device and queue (either borrowed from `eframe` or created headless for tests).
#[derive(Clone)]
pub struct GpuContext {
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
}

impl GpuContext {
    pub fn from_shared(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) -> Self {
        Self { device, queue }
    }

    /// Create a standalone headless `wgpu` context for unit tests and CLI benchmarks.
    pub fn new_headless() -> Option<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()?;
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("scannercraft-gpu-headless"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            ..Default::default()
        }))
        .ok()?;
        Some(Self {
            device: Arc::new(device),
            queue: Arc::new(queue),
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PreParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    turns: u32,
    flip_h: u32,
    flip_v: u32,
    flags: u32,
    film_strength: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    c2g_w0: [f32; 4],
    c2g_w1: [f32; 4],
    c2g_t: [f32; 4],
    obb_c: [f32; 4],
    obb_r: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    blur_w: u32,
    blur_h: u32,
    turns: u32,
    flip_h: u32,
    flip_v: u32,
    flags: u32,
    exposure_gain: f32,
    blacks: f32,
    whites: f32,
    contrast: f32,
    shadows: f32,
    highlights: f32,
    sat_amount: f32,
    sat_protect: u32,
    _pad0: u32,
    _pad1: u32,
    obb_c: [f32; 4],
    obb_r: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurParams {
    fx0: u32,
    fy0: u32,
    fw: u32,
    fh: u32,
    bw: u32,
    bh: u32,
    radius: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DetailParams {
    w: u32,
    h: u32,
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    kernel_len: u32,
    mm_radius: u32,
    mode: u32,
    flags: u32,
    _pad1: u32,
    _pad2: u32,
    p0: f32,
    p1: f32,
    p2: f32,
    p3: f32,
    p4: f32,
    p5: f32,
    p6: f32,
    _pad4: f32,
    obb_c: [f32; 4],
    obb_r: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MarkParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fx0: u32,
    fy0: u32,
    fw: u32,
    fh: u32,
    grow: u32,
    turns: u32,
    flip_h: u32,
    flip_v: u32,
    obb_c: [f32; 4],
    obb_r: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CloneParams {
    fx0: i32,
    fy0: i32,
    fw: i32,
    fh: i32,
    sx: i32,
    sy: i32,
    dx: i32,
    dy: i32,
    r_i: i32,
    _pad0: i32,
    _pad1: i32,
    _pad2: i32,
    rad: f32,
    inner: f32,
    opacity: f32,
    _pad3: f32,
}

/// Returns true if `chain` can be executed by the GPU preview fast path.
///
/// When `has_post_dust_input` is true, `dust` (IR Dust) and `soft_dust` (Correct mode)
/// are already baked into the uploaded input texture, so all downstream stages (CMS,
/// gradation, Picture Settings, Sharpening, Grain, Spot Retouch) still run on GPU.
pub fn supports_chain(chain: &Chain, has_post_dust_input: bool) -> bool {
    if chain.scale_to.is_some()
        || chain.shadows.is_some()
        || !chain.selective.is_empty()
        || !chain.selective_regions.is_empty()
        || chain.cms_out.is_some()
        || chain.final_size.is_some()
    {
        return false;
    }
    if !has_post_dust_input && chain.multi_exposure.is_some() {
        return false;
    }
    if let Some(cms) = &chain.cms_in {
        use colormgmt::ProfileSource;
        if !(matches!(cms.input, ProfileSource::AdobeRgb1998)
            && matches!(cms.output, ProfileSource::Srgb))
        {
            return false;
        }
    }
    if let Some(sh) = &chain.sharpen
        && sh.dark_mode
    {
        return false;
    }
    true
}

/// Oriented bounding box of a (possibly rotated) frame in pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameObb {
    pub cx: f32,
    pub cy: f32,
    pub hx: f32,
    pub hy: f32,
    pub cos_a: f32,
    pub sin_a: f32,
}

impl FrameObb {
    /// True if pixel `(x, y)` (tested at its centre `x + 0.5, y + 0.5`) lies inside the OBB.
    #[inline]
    pub fn contains(self, x: u32, y: u32) -> bool {
        let dx = x as f32 + 0.5 - self.cx;
        let dy = y as f32 + 0.5 - self.cy;
        let u = dx * self.cos_a + dy * self.sin_a;
        let v = -dx * self.sin_a + dy * self.cos_a;
        u.abs() <= self.hx && v.abs() <= self.hy
    }

    /// Map this OBB from source pixel coordinates (`src_w × src_h`) into display orientation.
    pub fn to_display(self, src_w: u32, src_h: u32, rot: &Rotation) -> Self {
        let (w, h) = (src_w as f32, src_h as f32);
        let turns = rot.quarter_turns.rem_euclid(4) as u32;
        let (dst_w, dst_h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        let (mut cx, mut cy, hx, hy) = match turns {
            1 => (h - self.cy, self.cx, self.hy, self.hx),
            2 => (w - self.cx, h - self.cy, self.hx, self.hy),
            3 => (self.cy, w - self.cx, self.hy, self.hx),
            _ => (self.cx, self.cy, self.hx, self.hy),
        };
        if rot.flip_h {
            cx = dst_w - cx;
        }
        if rot.flip_v {
            cy = dst_h - cy;
        }
        let sin_a = if rot.flip_h ^ rot.flip_v {
            -self.sin_a
        } else {
            self.sin_a
        };
        Self {
            cx,
            cy,
            hx,
            hy,
            cos_a: self.cos_a,
            sin_a,
        }
    }

    fn uniforms(obb: Option<Self>) -> ([f32; 4], [f32; 4]) {
        match obb {
            Some(o) => ([o.cx, o.cy, o.hx, o.hy], [o.cos_a, o.sin_a, 1.0, 0.0]),
            None => ([0.0; 4], [1.0, 0.0, 0.0, 0.0]),
        }
    }
}

/// One frame in a multi-frame GPU preview (`GpuPreview::render_frames`).
pub struct GpuFrame<'a> {
    pub rect: (u32, u32, u32, u32),
    pub obb: Option<FrameObb>,
    pub chain: &'a Chain,
    pub auto_gradation: Option<&'a imgproc::tone::gradation::Gradation>,
}

/// Optional GPU Infrared Dust Removal input for `GpuPreview::render_frame`.
pub struct GpuIrDustInput<'a> {
    pub ir: &'a Arc<Image16>,
    pub settings: &'a imgproc::dust::Settings,
    /// Optional frame-local `fw × fh` allowed mask (`255` = allowed, `0` = protected).
    pub allowed_mask: Option<&'a [u8]>,
    /// Cache key capturing IR settings + region/brush mask.
    pub key: &'a str,
}

pub(crate) fn pack_lut3(tables: &[Vec<u16>; 3]) -> Vec<u32> {
    let mut out = Vec::with_capacity(3 * 32768);
    for t in tables {
        for pair in t.as_chunks::<2>().0 {
            out.push(u32::from(pair[0]) | (u32::from(pair[1]) << 16));
        }
    }
    out
}

fn identity_lut3() -> [Vec<u16>; 3] {
    let id: Vec<u16> = (0..=u16::MAX).collect();
    [id.clone(), id.clone(), id]
}

fn tone_input_lut3(ti: &ToneInput) -> [Vec<u16>; 3] {
    match ti {
        ToneInput::Negative { settings, profile } => {
            imgproc::negative::tables_for(3, settings, profile)
        }
        ToneInput::Gamma {
            gamma_in,
            gamma_out,
        } => match imgproc::tone::gamma_table(*gamma_in, *gamma_out) {
            Some(t) => [t.clone(), t.clone(), t],
            None => identity_lut3(),
        },
        ToneInput::None => identity_lut3(),
    }
}

fn gradation_lut3(g: &imgproc::tone::gradation::Gradation) -> [Vec<u16>; 3] {
    let ft = g.tables();
    std::array::from_fn(|c| {
        ft[c]
            .iter()
            .map(|&t| ((t + 0.5) as i32).clamp(0, 65535) as u16)
            .collect()
    })
}

fn grad_and_gamma_lut3(
    grad: Option<&imgproc::tone::gradation::Gradation>,
    gamma: Option<(f64, f64)>,
) -> Option<[Vec<u16>; 3]> {
    let gamma_t = gamma.and_then(|(gi, go)| imgproc::tone::gamma_table(gi, go));
    match (grad, gamma_t) {
        (Some(g), Some(gt)) => {
            let mut lut = gradation_lut3(g);
            for ch in &mut lut {
                for v in ch.iter_mut() {
                    *v = gt[usize::from(*v)];
                }
            }
            Some(lut)
        }
        (Some(g), None) => Some(gradation_lut3(g)),
        (None, Some(gt)) => Some([gt.clone(), gt.clone(), gt]),
        (None, None) => None,
    }
}

fn pack_c2g(c2g: Option<&imgproc::color::ColorToGray>) -> (u32, [f32; 4], [f32; 4], [f32; 4]) {
    let Some(c) = c2g else {
        return (0, [0.0; 4], [0.0; 4], [0.0; 4]);
    };
    let l: [f32; 6] = c
        .weights
        .map(|u| (-u.clamp(-100.0, 100.0)).round() as i16 as f32);
    let sum: f32 = c.grey.iter().sum();
    let [wr, wg, wb] = if (sum - 1.0).abs() <= 1e-5 {
        c.grey
    } else {
        imgproc::color::REC601
    };
    let tint_amt = (f64::from(c.tint_strength).clamp(0.0, 100.0) / 100.0) * 0.25;
    let (mut flags, tr, tg, tb) = (32u32, 0.0f32, 0.0f32, 0.0f32);
    let (tr, tg, tb) = if tint_amt > 0.0 {
        flags |= 64u32;
        let h = (f64::from(c.tint_hue).rem_euclid(360.0)) / 60.0;
        let x = 1.0 - (h % 2.0 - 1.0).abs();
        let (r, g, b) = match h as i32 {
            0 => (1.0, x, 0.0),
            1 => (x, 1.0, 0.0),
            2 => (0.0, 1.0, x),
            3 => (0.0, x, 1.0),
            4 => (x, 0.0, 1.0),
            _ => (1.0, 0.0, x),
        };
        let avg = (r + g + b) / 3.0;
        (
            ((r - avg) * tint_amt) as f32,
            ((g - avg) * tint_amt) as f32,
            ((b - avg) * tint_amt) as f32,
        )
    } else {
        (tr, tg, tb)
    };
    (
        flags,
        [l[0], l[1], l[2], l[3]],
        [l[4], l[5], wr, wg],
        [wb, tr, tg, tb],
    )
}

fn orient_dims(w: u32, h: u32, r: &Rotation) -> (u32, u32) {
    let turns = r.quarter_turns.rem_euclid(4) as u32;
    if turns % 2 == 1 { (h, w) } else { (w, h) }
}

fn orient_rect(
    (fx0, fy0, fw, fh): (u32, u32, u32, u32),
    src_w: u32,
    src_h: u32,
    r: &Rotation,
) -> (u32, u32, u32, u32) {
    let turns = r.quarter_turns.rem_euclid(4) as u32;
    let (dst_w, dst_h) = orient_dims(src_w, src_h, r);
    let map = |sx: u32, sy: u32| -> (u32, u32) {
        let (mut dx, mut dy) = match turns {
            1 => (src_h.saturating_sub(1 + sy), sx),
            2 => (src_w.saturating_sub(1 + sx), src_h.saturating_sub(1 + sy)),
            3 => (sy, src_w.saturating_sub(1 + sx)),
            _ => (sx, sy),
        };
        if r.flip_h {
            dx = dst_w.saturating_sub(1 + dx);
        }
        if r.flip_v {
            dy = dst_h.saturating_sub(1 + dy);
        }
        (dx, dy)
    };
    if fw == 0 || fh == 0 {
        return (0, 0, 0, 0);
    }
    let x1 = (fx0 + fw).min(src_w).saturating_sub(1);
    let y1 = (fy0 + fh).min(src_h).saturating_sub(1);
    let corners = [map(fx0, fy0), map(x1, fy0), map(fx0, y1), map(x1, y1)];
    let min_x = corners.iter().map(|c| c.0).min().unwrap_or(0);
    let min_y = corners.iter().map(|c| c.1).min().unwrap_or(0);
    let max_x = corners.iter().map(|c| c.0).max().unwrap_or(0);
    let max_y = corners.iter().map(|c| c.1).max().unwrap_or(0);
    (min_x, min_y, max_x + 1, max_y + 1)
}

/// GPU-accelerated preview renderer holding compiled WGSL pipelines and cached GPU textures.
pub struct GpuPreview {
    ctx: GpuContext,
    pre_pipeline: wgpu::ComputePipeline,
    pre_bgl: wgpu::BindGroupLayout,
    post_pipeline: wgpu::ComputePipeline,
    post_bgl: wgpu::BindGroupLayout,
    luma_down_pipeline: wgpu::ComputePipeline,
    luma_down_bgl: wgpu::BindGroupLayout,
    box_h_pipeline: wgpu::ComputePipeline,
    box_v_pipeline: wgpu::ComputePipeline,
    box_bgl: wgpu::BindGroupLayout,
    detail_h_pipeline: wgpu::ComputePipeline,
    detail_h_bgl: wgpu::BindGroupLayout,
    detail_range_pipeline: wgpu::ComputePipeline,
    detail_range_bgl: wgpu::BindGroupLayout,
    detail_apply_pipeline: wgpu::ComputePipeline,
    detail_apply_bgl: wgpu::BindGroupLayout,
    dilate_h_pipeline: wgpu::ComputePipeline,
    dilate_h_bgl: wgpu::BindGroupLayout,
    composite_v_pipeline: wgpu::ComputePipeline,
    composite_v_bgl: wgpu::BindGroupLayout,
    clone_pipeline: wgpu::ComputePipeline,
    clone_bgl: wgpu::BindGroupLayout,

    pre_uniform: wgpu::Buffer,
    post_uniform: wgpu::Buffer,
    blur_uniform: wgpu::Buffer,
    detail_uniform: wgpu::Buffer,
    mark_uniform: wgpu::Buffer,
    clone_uniform: wgpu::Buffer,
    base_lut_buf: wgpu::Buffer,
    frame_tone_lut_buf: wgpu::Buffer,
    frame_grad_lut_buf: wgpu::Buffer,
    film_lut_buf: wgpu::Buffer,
    kernel_buf: wgpu::Buffer,
    detail_range_buf: wgpu::Buffer,

    film_lut_key: Option<u64>,

    raw_key: Option<(u64, u32, u32)>,
    raw_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    src_dims: Option<(u32, u32)>,
    pre_basic_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    repair_dims: Option<(u32, u32)>,
    pre_dust_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    repaired_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    dst_dims: Option<(u32, u32)>,
    working_a: Option<(wgpu::Texture, wgpu::TextureView)>,
    working_b: Option<(wgpu::Texture, wgpu::TextureView)>,
    display_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    before_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    blur_dims: Option<(u32, u32)>,
    blur_a: Option<(wgpu::Texture, wgpu::TextureView)>,
    blur_b: Option<(wgpu::Texture, wgpu::TextureView)>,
    last_blur_key: Option<String>,

    detail_dims: Option<(u32, u32)>,
    detail_blur_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    detail_mm_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    mask_dims: Option<(u32, u32)>,
    mask_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    horiz_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    soft_dust: softdust::GpuSoftDust,
    ir_dust: irdust::GpuIrDust,

    last_pre_dust_key: Option<String>,
    last_repair_key: Option<String>,
    last_ir_key: Option<String>,
    frame_obb: Option<FrameObb>,
    ir_mark_active: bool,
    last_pre_key: Option<String>,
    last_post_key: Option<String>,
    last_before_key: Option<String>,
    /// Which working texture (`false` = `working_a`, `true` = `working_b`) holds the final
    /// pre-Mark image.
    working_is_b: bool,
}

impl GpuPreview {
    pub fn new(ctx: GpuContext) -> Self {
        let device = &ctx.device;

        let tone_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tone_color.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/tone_color.wgsl").into()),
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("basic_blur.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/basic_blur.wgsl").into()),
        });
        let detail_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("detail_filters.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/detail_filters.wgsl").into()),
        });
        let mark_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mark_overlay.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mark_overlay.wgsl").into()),
        });
        let clone_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("clone_stamp.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/clone_stamp.wgsl").into()),
        });

        let mk_cp = |label, bgl: &wgpu::BindGroupLayout, module, entry| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(bgl)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let pre_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pre_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_ro(2),
                bgl_storage_ro(3),
                bgl_storage_ro(4),
                bgl_storage_ro(5),
                bgl_storage_tex(6, wgpu::TextureFormat::Rgba16Uint),
                bgl_storage_tex(7, wgpu::TextureFormat::Rgba8Unorm),
            ],
        });
        let pre_pipeline = mk_cp("pre_basic", &pre_bgl, &tone_shader, "pre_basic");

        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_tex_f32_unfilt(2),
                bgl_storage_tex(3, wgpu::TextureFormat::Rgba16Uint),
                bgl_storage_tex(4, wgpu::TextureFormat::Rgba8Unorm),
            ],
        });
        let post_pipeline = mk_cp("post_basic", &post_bgl, &tone_shader, "post_basic");

        let luma_down_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("luma_down_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_tex(2, wgpu::TextureFormat::R32Float),
            ],
        });
        let luma_down_pipeline = mk_cp("luma_down", &luma_down_bgl, &blur_shader, "luma_down");

        let box_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("box_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_f32_unfilt(1),
                bgl_storage_tex(2, wgpu::TextureFormat::R32Float),
            ],
        });
        let box_h_pipeline = mk_cp("box_h", &box_bgl, &blur_shader, "box_h");
        let box_v_pipeline = mk_cp("box_v", &box_bgl, &blur_shader, "box_v");

        let detail_h_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("detail_h_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage_ro(1),
                bgl_tex_u32(2),
                bgl_tex_f32_unfilt(3),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
                bgl_tex_f32_unfilt(5),
                bgl_storage_tex(6, wgpu::TextureFormat::Rgba32Float),
            ],
        });
        let detail_h_pipeline = mk_cp("detail_h", &detail_h_bgl, &detail_shader, "detail_h");

        let detail_range_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("detail_range_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage_ro(1),
                bgl_tex_u32(2),
                bgl_tex_f32_unfilt(3),
                bgl_storage_rw(7),
            ],
        });
        let detail_range_pipeline = mk_cp(
            "detail_range",
            &detail_range_bgl,
            &detail_shader,
            "detail_range",
        );

        let detail_apply_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("detail_apply_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage_ro(1),
                bgl_tex_u32(2),
                bgl_tex_f32_unfilt(3),
                bgl_tex_f32_unfilt(4),
                bgl_storage_tex(5, wgpu::TextureFormat::Rgba16Uint),
                bgl_storage_tex(6, wgpu::TextureFormat::Rgba8Unorm),
                bgl_storage_ro(8),
            ],
        });
        let detail_apply_pipeline = mk_cp(
            "detail_apply",
            &detail_apply_bgl,
            &detail_shader,
            "detail_apply",
        );

        let dilate_h_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dilate_h_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_tex(2, wgpu::TextureFormat::R32Uint),
            ],
        });
        let dilate_h_pipeline = mk_cp("dilate_h", &dilate_h_bgl, &mark_shader, "dilate_h");

        let composite_v_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite_v_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_tex_u32(2),
                bgl_tex_u32(3),
                bgl_storage_tex(4, wgpu::TextureFormat::Rgba8Unorm),
            ],
        });
        let composite_v_pipeline =
            mk_cp("composite_v", &composite_v_bgl, &mark_shader, "composite_v");

        let clone_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("clone_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_tex(2, wgpu::TextureFormat::Rgba16Uint),
                bgl_storage_tex(3, wgpu::TextureFormat::Rgba8Unorm),
            ],
        });
        let clone_pipeline = mk_cp("clone_stamp", &clone_bgl, &clone_shader, "main");

        let mk_uni = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let mk_sto = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };

        let pre_uniform = mk_uni("pre_uniform", std::mem::size_of::<PreParams>());
        let post_uniform = mk_uni("post_uniform", std::mem::size_of::<PostParams>());
        let blur_uniform = mk_uni("blur_uniform", std::mem::size_of::<BlurParams>());
        let detail_uniform = mk_uni("detail_uniform", std::mem::size_of::<DetailParams>());
        let mark_uniform = mk_uni("mark_uniform", std::mem::size_of::<MarkParams>());
        let clone_uniform = mk_uni("clone_uniform", std::mem::size_of::<CloneParams>());
        let lut_bytes = 3 * 32768 * std::mem::size_of::<u32>();
        let base_lut_buf = mk_sto("base_lut", lut_bytes);
        let frame_tone_lut_buf = mk_sto("frame_tone_lut", lut_bytes);
        let frame_grad_lut_buf = mk_sto("frame_grad_lut", lut_bytes);
        let film_lut_buf = mk_sto("film_lut", 33 * 33 * 33 * 4 * std::mem::size_of::<f32>());
        let kernel_buf = mk_sto("detail_kernel", 64 * std::mem::size_of::<f32>());
        let detail_range_buf = mk_sto("detail_range", 2 * std::mem::size_of::<u32>());

        let soft_dust = softdust::GpuSoftDust::new(ctx.clone());
        let ir_dust = irdust::GpuIrDust::new(ctx.clone());

        Self {
            ctx,
            pre_pipeline,
            pre_bgl,
            post_pipeline,
            post_bgl,
            luma_down_pipeline,
            luma_down_bgl,
            box_h_pipeline,
            box_v_pipeline,
            box_bgl,
            detail_h_pipeline,
            detail_h_bgl,
            detail_range_pipeline,
            detail_range_bgl,
            detail_apply_pipeline,
            detail_apply_bgl,
            dilate_h_pipeline,
            dilate_h_bgl,
            composite_v_pipeline,
            composite_v_bgl,
            clone_pipeline,
            clone_bgl,
            pre_uniform,
            post_uniform,
            blur_uniform,
            detail_uniform,
            mark_uniform,
            clone_uniform,
            base_lut_buf,
            frame_tone_lut_buf,
            frame_grad_lut_buf,
            film_lut_buf,
            kernel_buf,
            detail_range_buf,
            film_lut_key: None,
            raw_key: None,
            raw_tex: None,
            src_dims: None,
            pre_basic_tex: None,
            repair_dims: None,
            pre_dust_tex: None,
            repaired_tex: None,
            dst_dims: None,
            working_a: None,
            working_b: None,
            display_tex: None,
            before_tex: None,
            blur_dims: None,
            blur_a: None,
            blur_b: None,
            last_blur_key: None,
            detail_dims: None,
            detail_blur_tex: None,
            detail_mm_tex: None,
            mask_dims: None,
            mask_tex: None,
            horiz_tex: None,
            soft_dust,
            ir_dust,
            last_pre_dust_key: None,
            last_repair_key: None,
            last_ir_key: None,
            frame_obb: None,
            ir_mark_active: false,
            last_pre_key: None,
            last_post_key: None,
            last_before_key: None,
            working_is_b: false,
        }
    }

    pub fn max_texture_dim(&self) -> u32 {
        self.ctx.device.limits().max_texture_dimension_2d
    }

    /// Run Software Dust `analyze()` on GPU for `frame_rect` inside `raw` (Phase 3a).
    pub fn analyze_soft_dust(
        &mut self,
        raw: &Arc<Image16>,
        frame_rect: (u32, u32, u32, u32),
        is_raw: bool,
        negative: bool,
        polarity: imgproc::softdust::Polarity,
        dpi: u32,
    ) -> imgproc::softdust::Candidates {
        self.ensure_raw(raw);
        let raw_view = &self.raw_tex.as_ref().unwrap().1;
        self.soft_dust
            .analyze(raw_view, frame_rect, is_raw, negative, polarity, dpi)
    }

    fn ensure_film_lut(&mut self, fc: &pipeline::chain::FilmColor) {
        let key = fc.cache_key();
        if self.film_lut_key == Some(key) {
            return;
        }
        let lut = imgproc::slidefilm::DyeLut::cached(&fc.dyes, fc.channel_fwhm_nm);
        let mut padded = Vec::with_capacity(lut.data().len() * 4);
        for &[r, g, b] in lut.data() {
            padded.extend_from_slice(&[r, g, b, 0.0]);
        }
        self.ctx
            .queue
            .write_buffer(&self.film_lut_buf, 0, bytemuck::cast_slice(&padded));
        self.film_lut_key = Some(key);
    }

    fn ensure_raw(&mut self, raw: &Arc<Image16>) {
        let key = (raw.id(), raw.width(), raw.height());
        if self.raw_key == Some(key) {
            return;
        }
        let (w, h) = (raw.width(), raw.height());
        let ch = raw.channels() as usize;
        let mut rgba = vec![0u16; (w * h * 4) as usize];
        let src = raw.data();
        if ch == 3 {
            rgba.par_chunks_exact_mut(4)
                .zip(src.par_chunks_exact(3))
                .for_each(|(dst, px)| {
                    dst[0] = px[0];
                    dst[1] = px[1];
                    dst[2] = px[2];
                    dst[3] = u16::MAX;
                });
        } else {
            rgba.par_chunks_exact_mut(4)
                .zip(src.par_iter())
                .for_each(|(dst, &v)| {
                    dst[0] = v;
                    dst[1] = v;
                    dst[2] = v;
                    dst[3] = u16::MAX;
                });
        }
        let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw_tex"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.ctx.queue.write_texture(
            tex.as_image_copy(),
            bytemuck::cast_slice(&rgba),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 8),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&Default::default());
        self.raw_tex = Some((tex, view));
        self.raw_key = Some(key);
        self.last_pre_dust_key = None;
        self.last_repair_key = None;
        self.last_ir_key = None;
        self.ir_mark_active = false;
        self.last_pre_key = None;
        self.last_post_key = None;
        self.last_before_key = None;
        self.last_blur_key = None;
    }

    fn ensure_repair_textures(&mut self, src_w: u32, src_h: u32) {
        if self.repair_dims == Some((src_w, src_h)) {
            return;
        }
        let mk = |label| {
            let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: src_w,
                    height: src_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        self.pre_dust_tex = Some(mk("pre_dust_tex"));
        self.repaired_tex = Some(mk("repaired_tex"));
        self.repair_dims = Some((src_w, src_h));
        self.last_pre_dust_key = None;
        self.last_repair_key = None;
    }

    fn ensure_src_textures(&mut self, src_w: u32, src_h: u32) {
        if self.src_dims == Some((src_w, src_h)) {
            return;
        }
        let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pre_basic_tex"),
            size: wgpu::Extent3d {
                width: src_w,
                height: src_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let v = t.create_view(&Default::default());
        self.pre_basic_tex = Some((t, v));
        self.src_dims = Some((src_w, src_h));
        self.last_pre_key = None;
        self.last_post_key = None;
    }

    fn ensure_outputs(&mut self, dst_w: u32, dst_h: u32) -> bool {
        if self.dst_dims == Some((dst_w, dst_h)) {
            return false;
        }
        let mk = |label, format, extra: wgpu::TextureUsages| {
            let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | extra,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        self.working_a = Some(mk(
            "working_a",
            wgpu::TextureFormat::Rgba16Uint,
            wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        ));
        self.working_b = Some(mk(
            "working_b",
            wgpu::TextureFormat::Rgba16Uint,
            wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        ));
        self.display_tex = Some(mk(
            "display_tex",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_SRC,
        ));
        self.before_tex = Some(mk(
            "before_tex",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_SRC,
        ));
        self.dst_dims = Some((dst_w, dst_h));
        self.last_post_key = None;
        self.last_before_key = None;
        true
    }

    fn ensure_blur_textures(&mut self, bw: u32, bh: u32) {
        if self.blur_dims == Some((bw, bh)) {
            return;
        }
        let mk = |label| {
            let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: bw,
                    height: bh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        self.blur_a = Some(mk("blur_a"));
        self.blur_b = Some(mk("blur_b"));
        self.blur_dims = Some((bw, bh));
        self.last_blur_key = None;
    }

    fn ensure_detail_textures(&mut self, dst_w: u32, dst_h: u32) {
        if self.detail_dims == Some((dst_w, dst_h)) {
            return;
        }
        let mk = |label, format| {
            let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        self.detail_blur_tex = Some(mk("detail_blur", wgpu::TextureFormat::R32Float));
        self.detail_mm_tex = Some(mk("detail_mm", wgpu::TextureFormat::Rgba32Float));
        self.detail_dims = Some((dst_w, dst_h));
    }

    fn ensure_mask_textures(&mut self, fw: u32, fh: u32) {
        if self.mask_dims == Some((fw, fh)) {
            return;
        }
        let mk = |label, format, usage| {
            let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: fw,
                    height: fh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        self.mask_tex = Some(mk(
            "soft_dust_mask",
            wgpu::TextureFormat::R8Uint,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        self.horiz_tex = Some(mk(
            "soft_dust_horiz",
            wgpu::TextureFormat::R32Uint,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        ));
        self.mask_dims = Some((fw, fh));
    }

    /// Set the oriented bounding box for the next [`Self::render_frame`] call so
    /// rotated frames clip all filters and overlays strictly to the rotated rectangle.
    pub fn set_frame_obb(&mut self, obb: Option<FrameObb>) {
        self.frame_obb = obb;
    }

    /// Render a single-frame preview on GPU.
    ///
    /// - When `input_is_post_dust` is true, `raw` is already post-`film_color`/post-`tone_input`/post-`dust`
    ///   inside `frame_rect` (so `pre_basic` skips `film_color` and `tone_input` inside the frame).
    /// - When `repair_plan` is `Some((prep, key))` (and `!input_is_post_dust`), Software Dust
    ///   `Mode::Correct` patch-copy repair runs directly on GPU between `tone_input` and `cms_in`/`gradation`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        raw: &Arc<Image16>,
        input_is_post_dust: bool,
        base: &Chain,
        frame_rect: (u32, u32, u32, u32),
        frame_chain: &Chain,
        auto_gradation: Option<&imgproc::tone::gradation::Gradation>,
        rotation: &Rotation,
        mark_mask: Option<(&[u8], u8, u32)>,
        repair_plan: Option<(&imgproc::softdust::PreparedRepair, &str)>,
        ir_dust: Option<GpuIrDustInput<'_>>,
    ) -> (bool, u32, u32) {
        let (src_w, src_h) = (raw.width(), raw.height());
        let (dst_w, dst_h) = orient_dims(src_w, src_h, rotation);
        let turns = rotation.quarter_turns.rem_euclid(4) as u32;
        let flip_h = u32::from(rotation.flip_h);
        let flip_v = u32::from(rotation.flip_v);

        self.ensure_raw(raw);
        self.ensure_src_textures(src_w, src_h);
        let recreated = self.ensure_outputs(dst_w, dst_h);

        let raw_ptr = raw.id();
        let (fx0, fy0, raw_fw, raw_fh) = frame_rect;
        let fx1 = fx0.saturating_add(raw_fw).min(src_w);
        let fy1 = fy0.saturating_add(raw_fh).min(src_h);
        let fw = fx1.saturating_sub(fx0);
        let fh = fy1.saturating_sub(fy0);

        // 1. Before texture (base tone_input alone)
        let before_key = format!(
            "{raw_ptr:x}|{input_is_post_dust}|{:?}|{:?}",
            base.tone_input, rotation
        );
        if self.last_before_key.as_deref() != Some(before_key.as_str()) {
            let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
            self.ctx
                .queue
                .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&base_lut));
            let bp = PreParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0: 0,
                fy0: 0,
                fx1: 0,
                fy1: 0,
                turns,
                flip_h,
                flip_v,
                flags: 8 | (u32::from(input_is_post_dust) << 4),
                film_strength: 0.0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                c2g_w0: [0.0; 4],
                c2g_w1: [0.0; 4],
                c2g_t: [0.0; 4],
                obb_c: [0.0; 4],
                obb_r: [1.0, 0.0, 0.0, 0.0],
            };
            self.ctx
                .queue
                .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&bp));
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("before_bg"),
                    layout: &self.pre_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.pre_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.raw_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.base_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: self.frame_tone_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.frame_grad_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.film_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pre_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.last_before_key = Some(before_key);
        }

        // 2. Stage A: pre_basic (film_color -> tone_input -> [GPU IR Dust / SoftDust repair] -> cms_in -> color_to_gray -> gradation -> gamma_correction)
        let grad_opt = auto_gradation.or(frame_chain.gradation.as_ref());
        let gamma_opt = frame_chain.gamma_correction;
        let c2g_opt = frame_chain.color_to_gray.as_ref();
        let has_cms = frame_chain.cms_in.is_some();
        let film_opt = if input_is_post_dust {
            None
        } else {
            frame_chain.film_color.as_ref()
        };
        let film_key = film_opt.map(|fc| (fc.cache_key(), fc.strength.to_bits()));
        let gpu_ir = if !input_is_post_dust && fw > 0 && fh > 0 {
            ir_dust
        } else {
            None
        };
        let gpu_repair = if !input_is_post_dust && gpu_ir.is_none() {
            repair_plan.filter(|(p, _)| !p.pieces.is_empty() && fw > 0 && fh > 0)
        } else {
            None
        };
        let (obb_c, obb_r) = FrameObb::uniforms(self.frame_obb);
        let (disp_obb_c, disp_obb_r) =
            FrameObb::uniforms(self.frame_obb.map(|o| o.to_display(src_w, src_h, rotation)));
        let ir_key_str = gpu_ir.as_ref().map(|g| g.key).unwrap_or("");
        let repair_key_str = gpu_repair.map(|(_, k)| k).unwrap_or("");
        let pre_key = format!(
            "{raw_ptr:x}|{input_is_post_dust}|{frame_rect:?}|{:?}|{:?}|{film_key:?}|{:?}|{:?}|{gamma_opt:?}|{c2g_opt:?}|{has_cms}|{ir_key_str}|{repair_key_str}",
            self.frame_obb, base.tone_input, frame_chain.tone_input, grad_opt
        );
        self.ir_mark_active = gpu_ir
            .as_ref()
            .is_some_and(|g| g.settings.repair == imgproc::dust::Repair::Mark);
        let pre_changed = self.last_pre_key.as_deref() != Some(pre_key.as_str());
        if pre_changed {
            let (c2g_flags, c2g_w0, c2g_w1, c2g_t) = pack_c2g(c2g_opt);
            if gpu_ir.is_some() || gpu_repair.is_some() {
                self.ensure_repair_textures(src_w, src_h);
                self.ensure_mask_textures(fw, fh);

                // Sub-stage A1: film_color + tone_input -> pre_dust_tex (cached across dust slider drags)
                let pre_dust_key = format!(
                    "{raw_ptr:x}|{frame_rect:?}|{:?}|{:?}|{film_key:?}|{:?}",
                    self.frame_obb, base.tone_input, frame_chain.tone_input
                );
                if self.last_pre_dust_key.as_deref() != Some(pre_dust_key.as_str()) {
                    let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
                    let ft_lut = pack_lut3(&tone_input_lut3(&frame_chain.tone_input));
                    self.ctx.queue.write_buffer(
                        &self.base_lut_buf,
                        0,
                        bytemuck::cast_slice(&base_lut),
                    );
                    self.ctx.queue.write_buffer(
                        &self.frame_tone_lut_buf,
                        0,
                        bytemuck::cast_slice(&ft_lut),
                    );
                    let mut flags = 0u32;
                    let film_strength = if let Some(fc) = &film_opt {
                        flags |= 2;
                        self.ensure_film_lut(fc);
                        fc.strength
                    } else {
                        0.0
                    };
                    let pp = PreParams {
                        src_w,
                        src_h,
                        dst_w,
                        dst_h,
                        fx0,
                        fy0,
                        fx1,
                        fy1,
                        turns,
                        flip_h,
                        flip_v,
                        flags,
                        film_strength,
                        _pad0: 0,
                        _pad1: 0,
                        _pad2: 0,
                        c2g_w0: [0.0; 4],
                        c2g_w1: [0.0; 4],
                        c2g_t: [0.0; 4],
                        obb_c,
                        obb_r,
                    };
                    self.ctx
                        .queue
                        .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&pp));
                    let bg = self
                        .ctx
                        .device
                        .create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("pre_dust_bg"),
                            layout: &self.pre_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: self.pre_uniform.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(
                                        &self.raw_tex.as_ref().unwrap().1,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: self.base_lut_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: self.frame_tone_lut_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 4,
                                    resource: self.frame_grad_lut_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 5,
                                    resource: self.film_lut_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 6,
                                    resource: wgpu::BindingResource::TextureView(
                                        &self.pre_dust_tex.as_ref().unwrap().1,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 7,
                                    resource: wgpu::BindingResource::TextureView(
                                        &self.before_tex.as_ref().unwrap().1,
                                    ),
                                },
                            ],
                        });
                    let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                    {
                        let mut pass = enc.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&self.pre_pipeline);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
                    }
                    self.ctx.queue.submit(Some(enc.finish()));
                    self.last_pre_dust_key = Some(pre_dust_key.clone());
                    self.last_repair_key = None;
                    self.last_ir_key = None;
                }

                // Sub-stage A2: GPU IR Dust OR GPU patch-copy repair (pre_dust_tex -> repaired_tex)
                if let Some(ir_in) = gpu_ir {
                    let full_ir_key = format!("{pre_dust_key}|{}", ir_in.key);
                    if self.last_ir_key.as_deref() != Some(full_ir_key.as_str()) {
                        let to_out = tone_input_lut3(&frame_chain.tone_input);
                        let to_lin = [
                            pipeline::chain::invert_monotone(&to_out[0]),
                            pipeline::chain::invert_monotone(&to_out[1]),
                            pipeline::chain::invert_monotone(&to_out[2]),
                        ];
                        let pre_t = self.pre_dust_tex.as_ref().unwrap();
                        let rep_t = self.repaired_tex.as_ref().unwrap();
                        self.ir_dust.run(
                            raw,
                            ir_in.ir,
                            pre_t,
                            rep_t,
                            frame_rect,
                            ir_in.settings,
                            &to_lin,
                            &to_out,
                            ir_in.allowed_mask,
                        );
                        self.last_ir_key = Some(full_ir_key);
                    }
                } else if let Some((prep, rkey)) = gpu_repair {
                    let full_repair_key = format!("{pre_dust_key}|{rkey}");
                    if self.last_repair_key.as_deref() != Some(full_repair_key.as_str()) {
                        let mtex = &self.mask_tex.as_ref().unwrap().0;
                        self.ctx.queue.write_texture(
                            mtex.as_image_copy(),
                            &prep.defect_mask,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(fw),
                                rows_per_image: Some(fh),
                            },
                            wgpu::Extent3d {
                                width: fw,
                                height: fh,
                                depth_or_array_layers: 1,
                            },
                        );
                        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                        enc.copy_texture_to_texture(
                            self.pre_dust_tex.as_ref().unwrap().0.as_image_copy(),
                            self.repaired_tex.as_ref().unwrap().0.as_image_copy(),
                            wgpu::Extent3d {
                                width: src_w,
                                height: src_h,
                                depth_or_array_layers: 1,
                            },
                        );
                        let src_view = &self.pre_dust_tex.as_ref().unwrap().1;
                        let dst_view = &self.repaired_tex.as_ref().unwrap().1;
                        let def_view = &self.mask_tex.as_ref().unwrap().1;
                        self.soft_dust.encode_repair(
                            &mut enc, src_view, dst_view, def_view, frame_rect, prep,
                        );
                        self.ctx.queue.submit(Some(enc.finish()));
                        self.last_repair_key = Some(full_repair_key);
                    }
                }

                // Sub-stage A3: cms_in + color_to_gray + gradation + gamma_correction (repaired_tex -> pre_basic_tex)
                let mut flags = (1u32 << 4) | c2g_flags;
                if let Some(lut) = grad_and_gamma_lut3(grad_opt, gamma_opt) {
                    flags |= 1;
                    let fg_lut = pack_lut3(&lut);
                    self.ctx.queue.write_buffer(
                        &self.frame_grad_lut_buf,
                        0,
                        bytemuck::cast_slice(&fg_lut),
                    );
                }
                if has_cms {
                    flags |= 4;
                }
                let pp = PreParams {
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                    fx0,
                    fy0,
                    fx1,
                    fy1,
                    turns,
                    flip_h,
                    flip_v,
                    flags,
                    film_strength: 0.0,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                    c2g_w0,
                    c2g_w1,
                    c2g_t,
                    obb_c,
                    obb_r,
                };
                self.ctx
                    .queue
                    .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&pp));
                let bg = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("post_repair_pre_bg"),
                        layout: &self.pre_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.pre_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.repaired_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: self.base_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: self.frame_tone_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: self.frame_grad_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: self.film_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 6,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.pre_basic_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 7,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.before_tex.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pre_pipeline);
                    pass.set_bind_group(0, &bg, &[]);
                    pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
                }
                self.ctx.queue.submit(Some(enc.finish()));
            } else {
                let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
                let ft_lut = pack_lut3(&tone_input_lut3(&frame_chain.tone_input));
                self.ctx
                    .queue
                    .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&base_lut));
                self.ctx.queue.write_buffer(
                    &self.frame_tone_lut_buf,
                    0,
                    bytemuck::cast_slice(&ft_lut),
                );
                let mut flags = (u32::from(input_is_post_dust) << 4) | c2g_flags;
                if let Some(lut) = grad_and_gamma_lut3(grad_opt, gamma_opt) {
                    flags |= 1;
                    let fg_lut = pack_lut3(&lut);
                    self.ctx.queue.write_buffer(
                        &self.frame_grad_lut_buf,
                        0,
                        bytemuck::cast_slice(&fg_lut),
                    );
                }
                let film_strength = if let Some(fc) = &film_opt {
                    flags |= 2;
                    self.ensure_film_lut(fc);
                    fc.strength
                } else {
                    0.0
                };
                if has_cms {
                    flags |= 4;
                }
                let pp = PreParams {
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                    fx0,
                    fy0,
                    fx1,
                    fy1,
                    turns,
                    flip_h,
                    flip_v,
                    flags,
                    film_strength,
                    _pad0: 0,
                    _pad1: 0,
                    _pad2: 0,
                    c2g_w0,
                    c2g_w1,
                    c2g_t,
                    obb_c,
                    obb_r,
                };
                self.ctx
                    .queue
                    .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&pp));
                let bg = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("pre_bg"),
                        layout: &self.pre_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.pre_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.raw_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: self.base_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: self.frame_tone_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: self.frame_grad_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: self.film_lut_buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 6,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.pre_basic_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 7,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.before_tex.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pre_pipeline);
                    pass.set_bind_group(0, &bg, &[]);
                    pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
                }
                self.ctx.queue.submit(Some(enc.finish()));
            }
            self.last_pre_key = Some(pre_key.clone());
            self.last_blur_key = None;
            self.last_post_key = None;
        }

        // 3. Stage B: optional 3-pass luma box blur for BasicTone Shadows/Highlights.
        // Only downsample when `full_r` is large (e.g. 104 px on 27 MP -> 4× down, r=26);
        // small images keep full resolution so the blur radius is exact.
        let basic_opt = frame_chain.basic.filter(|b| !b.is_identity());
        let need_local = basic_opt.is_some_and(|b| b.shadows != 0.0 || b.highlights != 0.0);
        let full_r = ((fw.min(fh) as f32 * 0.02).round() as u32).max(2);
        let down = (full_r / 8).clamp(1, 4);
        let (bw, bh) = if need_local && fw > 0 && fh > 0 {
            ((fw / down).max(1), (fh / down).max(1))
        } else {
            (1, 1)
        };
        self.ensure_blur_textures(bw, bh);
        if need_local && self.last_blur_key.as_deref() != Some(pre_key.as_str()) {
            let r = ((full_r as f32 * (bw as f32 / fw.max(1) as f32)).round() as u32).max(1);
            let bp = BlurParams {
                fx0,
                fy0,
                fw,
                fh,
                bw,
                bh,
                radius: r,
                _pad: 0,
            };
            self.ctx
                .queue
                .write_buffer(&self.blur_uniform, 0, bytemuck::bytes_of(&bp));
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            let ld_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("luma_down_bg"),
                    layout: &self.luma_down_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.blur_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let bg_ab = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("box_ab"),
                    layout: &self.box_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.blur_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_b.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let bg_ba = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("box_ba"),
                    layout: &self.box_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.blur_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_b.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let gx = bw.div_ceil(16);
            let gy = bh.div_ceil(16);
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.luma_down_pipeline);
                pass.set_bind_group(0, &ld_bg, &[]);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            for _ in 0..3 {
                let mut p1 = enc.begin_compute_pass(&Default::default());
                p1.set_pipeline(&self.box_h_pipeline);
                p1.set_bind_group(0, &bg_ab, &[]);
                p1.dispatch_workgroups(gx, gy, 1);
                drop(p1);
                let mut p2 = enc.begin_compute_pass(&Default::default());
                p2.set_pipeline(&self.box_v_pipeline);
                p2.set_bind_group(0, &bg_ba, &[]);
                p2.dispatch_workgroups(gx, gy, 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.last_blur_key = Some(pre_key.clone());
        }

        // 4. Stage C: post_basic + Phase 2 detail filters (Sharpening, Grain)
        let sat_opt = frame_chain.saturation.as_ref().and_then(|s| {
            let amt = if (0.0..=4.0).contains(&s.amount) {
                s.amount
            } else {
                1.0
            };
            (amt != 1.0).then_some((amt as f32, s.protect))
        });
        let post_key = format!(
            "{pre_key}|{basic_opt:?}|{sat_opt:?}|{:?}|{:?}|{:?}|{:?}",
            frame_chain.sharpen, frame_chain.grain, frame_chain.clone_stamps, rotation
        );
        let post_changed = self.last_post_key.as_deref() != Some(post_key.as_str());
        if post_changed {
            let mut flags = 0u32;
            let (exposure_gain, blacks, whites, contrast, shadows, highlights) =
                if let Some(b) = basic_opt {
                    flags |= 1;
                    if need_local {
                        flags |= 2;
                    }
                    (
                        2f32.powf(b.exposure.clamp(-5.0, 5.0)),
                        b.blacks / 100.0,
                        b.whites / 100.0,
                        b.contrast / 100.0,
                        b.shadows / 100.0,
                        b.highlights / 100.0,
                    )
                } else {
                    (1.0, 0.0, 0.0, 0.0, 0.0, 0.0)
                };
            let (sat_amount, sat_protect) = if let Some((amt, prot)) = sat_opt {
                flags |= 4;
                (amt, u32::from(prot))
            } else {
                (1.0, 0)
            };
            let qp = PostParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0,
                fy0,
                fx1,
                fy1,
                blur_w: bw,
                blur_h: bh,
                turns,
                flip_h,
                flip_v,
                flags,
                exposure_gain,
                blacks,
                whites,
                contrast,
                shadows,
                highlights,
                sat_amount,
                sat_protect,
                _pad0: 0,
                _pad1: 0,
                obb_c,
                obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.post_uniform, 0, bytemuck::bytes_of(&qp));
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("post_bg"),
                    layout: &self.post_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.post_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.post_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.working_is_b = false;

            let disp_rect = orient_rect(frame_rect, src_w, src_h, rotation);

            // Phase 2a: Sharpening (USM)
            if let Some(sh) = &frame_chain.sharpen
                && sh.power > 0.0
            {
                let k = imgproc::local::usm_kernel(sh.radius);
                let mm_r = if sh.limit < 1.0 {
                    imgproc::local::usm_window(sh.radius)
                } else {
                    0
                };
                let dark_lvl = ((1.0 - sh.dark_limit) * 65535.0 + 0.5).floor();
                let a = sh.power / 5.0 * sh.limit;
                let dp = DetailParams {
                    w: dst_w,
                    h: dst_h,
                    fx0: disp_rect.0,
                    fy0: disp_rect.1,
                    fx1: disp_rect.2,
                    fy1: disp_rect.3,
                    kernel_len: k.len() as u32,
                    mm_radius: mm_r,
                    mode: 0,
                    flags: if sh.threshold > 0.0 { 2 } else { 0 },
                    _pad1: 0,
                    _pad2: 0,
                    p0: sh.power,
                    p1: sh.highlight,
                    p2: sh.shadow,
                    p3: dark_lvl,
                    p4: sh.threshold,
                    p5: a,
                    p6: sh.limit,
                    _pad4: 0.0,
                    obb_c: disp_obb_c,
                    obb_r: disp_obb_r,
                };
                self.run_detail_pass(&k, dp);
            }

            // Phase 2b: Classic Grain Reduction
            if let Some(gr) = &frame_chain.grain
                && gr.power.clamp(0.0, 1.0) > 0.0
            {
                let p = gr.power.clamp(0.0, 1.0);
                let k = imgproc::local::grain_kernel(gr.radius);
                let t_lvl = ((gr.threshold / 10.0).clamp(0.0, 0.01) * 65535.0 + 0.5).floor();
                let d_lvl = (gr.tone_limit.clamp(0.0, 1.0) * 65535.0 + 0.5).floor();
                let dp = DetailParams {
                    w: dst_w,
                    h: dst_h,
                    fx0: disp_rect.0,
                    fy0: disp_rect.1,
                    fx1: disp_rect.2,
                    fy1: disp_rect.3,
                    kernel_len: k.len() as u32,
                    mm_radius: 0,
                    mode: 1,
                    flags: 0,
                    _pad1: 0,
                    _pad2: 0,
                    p0: 16.0 * p / 3.0,
                    p1: t_lvl,
                    p2: d_lvl,
                    p3: 0.0,
                    p4: 0.0,
                    p5: 0.0,
                    p6: 0.0,
                    _pad4: 0.0,
                    obb_c: disp_obb_c,
                    obb_r: disp_obb_r,
                };
                self.run_detail_pass(&k, dp);
            }

            // Phase 2c: Spot Retouch (clone stamps)
            if !frame_chain.clone_stamps.is_empty() {
                self.run_clone_stamps(&frame_chain.clone_stamps, disp_rect, rotation, dst_w, dst_h);
            }

            self.last_post_key = Some(post_key);
        }

        // 5. Mark-mode overlay
        if let Some((mask, extension, dpi)) = mark_mask
            && mask.len() == (fw * fh) as usize
            && fw > 0
            && fh > 0
        {
            self.ensure_mask_textures(fw, fh);
            let active_working_view = if self.working_is_b {
                &self.working_b.as_ref().unwrap().1
            } else {
                &self.working_a.as_ref().unwrap().1
            };
            let mtex = &self.mask_tex.as_ref().unwrap().0;
            self.ctx.queue.write_texture(
                mtex.as_image_copy(),
                mask,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(fw),
                    rows_per_image: Some(fh),
                },
                wgpu::Extent3d {
                    width: fw,
                    height: fh,
                    depth_or_array_layers: 1,
                },
            );
            let sc_s = (dpi.max(1) as f32 / 1600.0).max(1e-3);
            let grow = (f32::from(extension.min(10)) * sc_s).round() as u32;
            let mparams = MarkParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0,
                fy0,
                fw,
                fh,
                grow,
                turns,
                flip_h,
                flip_v,
                obb_c,
                obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.mark_uniform, 0, bytemuck::bytes_of(&mparams));
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            if grow > 0 {
                let hbg = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("dilate_h_bg"),
                        layout: &self.dilate_h_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.mark_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.mask_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.horiz_tex.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.dilate_h_pipeline);
                pass.set_bind_group(0, &hbg, &[]);
                pass.dispatch_workgroups(fw.div_ceil(16), fh.div_ceil(16), 1);
            }
            let cbg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("composite_v_bg"),
                    layout: &self.composite_v_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.mark_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.mask_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.horiz_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(active_working_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.composite_v_pipeline);
                pass.set_bind_group(0, &cbg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        } else if self.ir_mark_active && fw > 0 && fh > 0 && self.ir_dust.mark_view().is_some() {
            self.ensure_mask_textures(1, 1);
            let ir_mark_view = self.ir_dust.mark_view().unwrap();
            let active_working_view = if self.working_is_b {
                &self.working_b.as_ref().unwrap().1
            } else {
                &self.working_a.as_ref().unwrap().1
            };
            let mparams = MarkParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0,
                fy0,
                fw,
                fh,
                grow: 0,
                turns,
                flip_h,
                flip_v,
                obb_c,
                obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.mark_uniform, 0, bytemuck::bytes_of(&mparams));
            let cbg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("ir_mark_composite_bg"),
                    layout: &self.composite_v_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.mark_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(ir_mark_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.horiz_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(active_working_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.composite_v_pipeline);
                pass.set_bind_group(0, &cbg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        } else if !post_changed {
            // Re-composite clean working image when Mark mode is switched off.
            self.ensure_mask_textures(1, 1);
            let active_working_view = if self.working_is_b {
                &self.working_b.as_ref().unwrap().1
            } else {
                &self.working_a.as_ref().unwrap().1
            };
            let mparams = MarkParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0: 0,
                fy0: 0,
                fw: 0,
                fh: 0,
                grow: 0,
                turns,
                flip_h,
                flip_v,
                obb_c,
                obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.mark_uniform, 0, bytemuck::bytes_of(&mparams));
            let cbg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("clear_mark_bg"),
                    layout: &self.composite_v_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.mark_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.mask_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.horiz_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(active_working_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.composite_v_pipeline);
                pass.set_bind_group(0, &cbg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        }

        (recreated, dst_w, dst_h)
    }

    fn run_detail_pass(&mut self, kernel: &[f32], dp: DetailParams) {
        self.ensure_detail_textures(dp.w, dp.h);
        self.ctx
            .queue
            .write_buffer(&self.detail_uniform, 0, bytemuck::bytes_of(&dp));
        self.ctx
            .queue
            .write_buffer(&self.kernel_buf, 0, bytemuck::cast_slice(kernel));

        let (in_tex, in_view, out_tex, out_view) = if self.working_is_b {
            (
                &self.working_b.as_ref().unwrap().0,
                &self.working_b.as_ref().unwrap().1,
                &self.working_a.as_ref().unwrap().0,
                &self.working_a.as_ref().unwrap().1,
            )
        } else {
            (
                &self.working_a.as_ref().unwrap().0,
                &self.working_a.as_ref().unwrap().1,
                &self.working_b.as_ref().unwrap().0,
                &self.working_b.as_ref().unwrap().1,
            )
        };
        let blur_view = &self.detail_blur_tex.as_ref().unwrap().1;
        let mm_view = &self.detail_mm_tex.as_ref().unwrap().1;
        let dummy_f32 = &self.blur_a.as_ref().unwrap().1;

        let hbg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("detail_h_bg"),
                layout: &self.detail_h_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.detail_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.kernel_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(in_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(dummy_f32),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(blur_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(dummy_f32),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(mm_view),
                    },
                ],
            });
        let abg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("detail_apply_bg"),
                layout: &self.detail_apply_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.detail_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.kernel_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(in_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(blur_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(mm_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(out_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(
                            &self.display_tex.as_ref().unwrap().1,
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: self.detail_range_buf.as_entire_binding(),
                    },
                ],
            });
        let has_threshold = (dp.flags & 2) != 0;
        let rbg = has_threshold.then(|| {
            let init = [65535u32, 0u32];
            self.ctx
                .queue
                .write_buffer(&self.detail_range_buf, 0, bytemuck::cast_slice(&init));
            self.ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("detail_range_bg"),
                    layout: &self.detail_range_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.detail_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.kernel_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(in_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(blur_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: self.detail_range_buf.as_entire_binding(),
                        },
                    ],
                })
        });
        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
        // For `frame_only` passes (multi-frame preview), `detail_apply` writes only inside
        // the frame; copy `in_tex -> out_tex` first so pixels outside the frame remain valid
        // for subsequent detail or clone-stamp passes.
        if (dp.flags & 1) != 0 {
            enc.copy_texture_to_texture(
                in_tex.as_image_copy(),
                out_tex.as_image_copy(),
                wgpu::Extent3d {
                    width: dp.w,
                    height: dp.h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let gx = dp.w.div_ceil(16);
        let gy = dp.h.div_ceil(16);
        {
            let mut p1 = enc.begin_compute_pass(&Default::default());
            p1.set_pipeline(&self.detail_h_pipeline);
            p1.set_bind_group(0, &hbg, &[]);
            p1.dispatch_workgroups(gx, gy, 1);
        }
        if let Some(rbg) = &rbg {
            let mut pr = enc.begin_compute_pass(&Default::default());
            pr.set_pipeline(&self.detail_range_pipeline);
            pr.set_bind_group(0, rbg, &[]);
            pr.dispatch_workgroups(gx, gy, 1);
        }
        {
            let mut p2 = enc.begin_compute_pass(&Default::default());
            p2.set_pipeline(&self.detail_apply_pipeline);
            p2.set_bind_group(0, &abg, &[]);
            p2.dispatch_workgroups(gx, gy, 1);
        }
        self.ctx.queue.submit(Some(enc.finish()));
        self.working_is_b = !self.working_is_b;
    }

    fn run_clone_stamps(
        &mut self,
        stamps: &[imgproc::clone::CloneStamp],
        disp_rect: (u32, u32, u32, u32),
        rotation: &Rotation,
        dst_w: u32,
        dst_h: u32,
    ) {
        let fw = disp_rect.2.saturating_sub(disp_rect.0) as i32;
        let fh = disp_rect.3.saturating_sub(disp_rect.1) as i32;
        if stamps.is_empty() || fw <= 0 || fh <= 0 {
            return;
        }
        let turns = rotation.quarter_turns.rem_euclid(4);
        let flip_h = rotation.flip_h;
        let flip_v = rotation.flip_v;
        // Compute integer stamp centres in source-frame coordinates first, then apply the
        // exact same integer orientation mapping as `orient_coord` so `.5` rounding matches
        // CPU `apply_stamps` before rotation bit-for-bit.
        let (sfw, sfh) = if turns % 2 == 1 { (fh, fw) } else { (fw, fh) };
        let orient_px = |u: f32, v: f32| -> (i32, i32) {
            let x = (u * (sfw - 1) as f32).round() as i32;
            let y = (v * (sfh - 1) as f32).round() as i32;
            let (mut ox, mut oy) = match turns {
                1 => (sfh - 1 - y, x),
                2 => (sfw - 1 - x, sfh - 1 - y),
                3 => (y, sfw - 1 - x),
                _ => (x, y),
            };
            if flip_h {
                ox = fw - 1 - ox;
            }
            if flip_v {
                oy = fh - 1 - oy;
            }
            (ox, oy)
        };
        let short_side = fw.min(fh) as f32;
        for st in stamps {
            let opacity = st.opacity.clamp(0.0, 1.0);
            if opacity <= 0.0
                || !(0.0..=1.0).contains(&st.src[0])
                || !(0.0..=1.0).contains(&st.src[1])
            {
                continue;
            }
            let rad = (st.radius.max(0.0005) * short_side).max(1.0);
            let r_i = rad.ceil() as i32;
            let (sx, sy) = orient_px(st.src[0], st.src[1]);
            let (dx, dy) = orient_px(st.dst[0], st.dst[1]);
            if dx + r_i < 0 || dy + r_i < 0 || dx - r_i >= fw || dy - r_i >= fh {
                continue;
            }
            let feather = st.feather.clamp(0.0, 1.0);
            let inner = rad * (1.0 - feather);
            let cp = CloneParams {
                fx0: disp_rect.0 as i32,
                fy0: disp_rect.1 as i32,
                fw,
                fh,
                sx,
                sy,
                dx,
                dy,
                r_i,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                rad,
                inner,
                opacity,
                _pad3: 0.0,
            };
            self.ctx
                .queue
                .write_buffer(&self.clone_uniform, 0, bytemuck::bytes_of(&cp));
            let ((in_tex, in_view), (out_tex, out_view)) = if self.working_is_b {
                (
                    self.working_b.as_ref().unwrap(),
                    self.working_a.as_ref().unwrap(),
                )
            } else {
                (
                    self.working_a.as_ref().unwrap(),
                    self.working_b.as_ref().unwrap(),
                )
            };
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("clone_stamp_bg"),
                    layout: &self.clone_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.clone_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(in_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(out_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            enc.copy_texture_to_texture(
                in_tex.as_image_copy(),
                out_tex.as_image_copy(),
                wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
            );
            let side = (2 * r_i + 1) as u32;
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.clone_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(side.div_ceil(16), side.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.working_is_b = !self.working_is_b;
        }
    }

    /// Render a multi-frame preview on GPU (`frames.len() > 1`), compositing the base
    /// tone input outside all frames and each frame's chain inside its own rectangle.
    pub fn render_frames(
        &mut self,
        raw: &Arc<Image16>,
        base: &Chain,
        frames: &[GpuFrame<'_>],
        rotation: &Rotation,
    ) -> (bool, u32, u32) {
        let (src_w, src_h) = (raw.width(), raw.height());
        let (dst_w, dst_h) = orient_dims(src_w, src_h, rotation);
        let turns = rotation.quarter_turns.rem_euclid(4) as u32;
        let flip_h = u32::from(rotation.flip_h);
        let flip_v = u32::from(rotation.flip_v);

        self.ensure_raw(raw);
        self.ensure_src_textures(src_w, src_h);
        let recreated = self.ensure_outputs(dst_w, dst_h);
        self.ensure_blur_textures(1, 1);

        // 0. Render base backdrop (`before_tex` + `pre_basic_tex` + `working_a` + `display_tex`).
        let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
        self.ctx
            .queue
            .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&base_lut));
        let raw_ptr = raw.id();
        let before_key = format!("{raw_ptr:x}|false|{:?}|{:?}", base.tone_input, rotation);
        if self.last_before_key.as_deref() != Some(before_key.as_str()) {
            let bp = PreParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0: 0,
                fy0: 0,
                fx1: 0,
                fy1: 0,
                turns,
                flip_h,
                flip_v,
                flags: 8,
                film_strength: 0.0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                c2g_w0: [0.0; 4],
                c2g_w1: [0.0; 4],
                c2g_t: [0.0; 4],
                obb_c: [0.0; 4],
                obb_r: [1.0, 0.0, 0.0, 0.0],
            };
            self.ctx
                .queue
                .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&bp));
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mf_before_bg"),
                    layout: &self.pre_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.pre_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.raw_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.base_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: self.frame_tone_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.frame_grad_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.film_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pre_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.last_before_key = Some(before_key);
        }

        // Write base across full `pre_basic_tex`, then `working_a` + `display_tex`.
        {
            let pp = PreParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0: 0,
                fy0: 0,
                fx1: 0,
                fy1: 0,
                turns,
                flip_h,
                flip_v,
                flags: 0,
                film_strength: 0.0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                c2g_w0: [0.0; 4],
                c2g_w1: [0.0; 4],
                c2g_t: [0.0; 4],
                obb_c: [0.0; 4],
                obb_r: [1.0, 0.0, 0.0, 0.0],
            };
            self.ctx
                .queue
                .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&pp));
            let qp = PostParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0: 0,
                fy0: 0,
                fx1: 0,
                fy1: 0,
                blur_w: 1,
                blur_h: 1,
                turns,
                flip_h,
                flip_v,
                flags: 0,
                exposure_gain: 1.0,
                blacks: 0.0,
                whites: 0.0,
                contrast: 0.0,
                shadows: 0.0,
                highlights: 0.0,
                sat_amount: 1.0,
                sat_protect: 0,
                _pad0: 0,
                _pad1: 0,
                obb_c: [0.0; 4],
                obb_r: [1.0, 0.0, 0.0, 0.0],
            };
            self.ctx
                .queue
                .write_buffer(&self.post_uniform, 0, bytemuck::bytes_of(&qp));
            let pre_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mf_base_pre_bg"),
                    layout: &self.pre_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.pre_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.raw_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.base_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: self.frame_tone_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.frame_grad_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.film_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let post_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mf_base_post_bg"),
                    layout: &self.post_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.post_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut p1 = enc.begin_compute_pass(&Default::default());
                p1.set_pipeline(&self.pre_pipeline);
                p1.set_bind_group(0, &pre_bg, &[]);
                p1.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            {
                let mut p2 = enc.begin_compute_pass(&Default::default());
                p2.set_pipeline(&self.post_pipeline);
                p2.set_bind_group(0, &post_bg, &[]);
                p2.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        }

        // 1. Render each frame into its own rectangle (`frame_only` flags prevent clobbering).
        for f in frames {
            let (fx0, fy0, fw, fh) = f.rect;
            if fw == 0 || fh == 0 {
                continue;
            }
            let fx1 = (fx0 + fw).min(src_w);
            let fy1 = (fy0 + fh).min(src_h);
            let fc = f.chain;
            let grad_opt = f.auto_gradation.or(fc.gradation.as_ref());
            let (c2g_flags, c2g_w0, c2g_w1, c2g_t) = pack_c2g(fc.color_to_gray.as_ref());

            let ft_lut = pack_lut3(&tone_input_lut3(&fc.tone_input));
            self.ctx
                .queue
                .write_buffer(&self.frame_tone_lut_buf, 0, bytemuck::cast_slice(&ft_lut));
            let mut pre_flags = 128u32 | c2g_flags; // bit 7 = frame_only
            if let Some(lut) = grad_and_gamma_lut3(grad_opt, fc.gamma_correction) {
                pre_flags |= 1;
                let fg_lut = pack_lut3(&lut);
                self.ctx.queue.write_buffer(
                    &self.frame_grad_lut_buf,
                    0,
                    bytemuck::cast_slice(&fg_lut),
                );
            }
            let film_strength = if let Some(film) = &fc.film_color {
                pre_flags |= 2;
                self.ensure_film_lut(film);
                film.strength
            } else {
                0.0
            };
            if fc.cms_in.is_some() {
                pre_flags |= 4;
            }
            let (f_obb_c, f_obb_r) = FrameObb::uniforms(f.obb);
            let (f_disp_obb_c, f_disp_obb_r) =
                FrameObb::uniforms(f.obb.map(|o| o.to_display(src_w, src_h, rotation)));
            let pp = PreParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0,
                fy0,
                fx1,
                fy1,
                turns,
                flip_h,
                flip_v,
                flags: pre_flags,
                film_strength,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                c2g_w0,
                c2g_w1,
                c2g_t,
                obb_c: f_obb_c,
                obb_r: f_obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.pre_uniform, 0, bytemuck::bytes_of(&pp));
            let pre_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mf_pre_bg"),
                    layout: &self.pre_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.pre_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.raw_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.base_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: self.frame_tone_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.frame_grad_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.film_lut_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pre_pipeline);
                pass.set_bind_group(0, &pre_bg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));

            // Optional local blur for BasicTone Shadows/Highlights
            let basic_opt = fc.basic.filter(|b| !b.is_identity());
            let need_local = basic_opt.is_some_and(|b| b.shadows != 0.0 || b.highlights != 0.0);
            let full_r = ((fw.min(fh) as f32 * 0.02).round() as u32).max(2);
            let down = (full_r / 8).clamp(1, 4);
            let (bw, bh) = if need_local {
                ((fw / down).max(1), (fh / down).max(1))
            } else {
                (1, 1)
            };
            self.ensure_blur_textures(bw, bh);
            if need_local {
                let r = ((full_r as f32 * (bw as f32 / fw.max(1) as f32)).round() as u32).max(1);
                let bp = BlurParams {
                    fx0,
                    fy0,
                    fw,
                    fh,
                    bw,
                    bh,
                    radius: r,
                    _pad: 0,
                };
                self.ctx
                    .queue
                    .write_buffer(&self.blur_uniform, 0, bytemuck::bytes_of(&bp));
                let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                let ld_bg = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mf_ld_bg"),
                        layout: &self.luma_down_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.blur_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.pre_basic_tex.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.blur_a.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let bg_ab = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mf_ab"),
                        layout: &self.box_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.blur_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.blur_a.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.blur_b.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let bg_ba = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mf_ba"),
                        layout: &self.box_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.blur_uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.blur_b.as_ref().unwrap().1,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &self.blur_a.as_ref().unwrap().1,
                                ),
                            },
                        ],
                    });
                let gx = bw.div_ceil(16);
                let gy = bh.div_ceil(16);
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.luma_down_pipeline);
                    pass.set_bind_group(0, &ld_bg, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                for _ in 0..3 {
                    let mut p1 = enc.begin_compute_pass(&Default::default());
                    p1.set_pipeline(&self.box_h_pipeline);
                    p1.set_bind_group(0, &bg_ab, &[]);
                    p1.dispatch_workgroups(gx, gy, 1);
                    drop(p1);
                    let mut p2 = enc.begin_compute_pass(&Default::default());
                    p2.set_pipeline(&self.box_v_pipeline);
                    p2.set_bind_group(0, &bg_ba, &[]);
                    p2.dispatch_workgroups(gx, gy, 1);
                }
                self.ctx.queue.submit(Some(enc.finish()));
            }

            // post_basic (frame_only) -> working_a + display_tex
            let mut post_flags = 8u32; // bit 3 = frame_only
            let (exposure_gain, blacks, whites, contrast, shadows, highlights) =
                if let Some(b) = basic_opt {
                    post_flags |= 1;
                    if need_local {
                        post_flags |= 2;
                    }
                    (
                        2f32.powf(b.exposure.clamp(-5.0, 5.0)),
                        b.blacks / 100.0,
                        b.whites / 100.0,
                        b.contrast / 100.0,
                        b.shadows / 100.0,
                        b.highlights / 100.0,
                    )
                } else {
                    (1.0, 0.0, 0.0, 0.0, 0.0, 0.0)
                };
            let sat_opt = fc.saturation.as_ref().and_then(|s| {
                let amt = if (0.0..=4.0).contains(&s.amount) {
                    s.amount
                } else {
                    1.0
                };
                (amt != 1.0).then_some((amt as f32, s.protect))
            });
            let (sat_amount, sat_protect) = if let Some((amt, prot)) = sat_opt {
                post_flags |= 4;
                (amt, u32::from(prot))
            } else {
                (1.0, 0)
            };
            let qp = PostParams {
                src_w,
                src_h,
                dst_w,
                dst_h,
                fx0,
                fy0,
                fx1,
                fy1,
                blur_w: bw,
                blur_h: bh,
                turns,
                flip_h,
                flip_v,
                flags: post_flags,
                exposure_gain,
                blacks,
                whites,
                contrast,
                shadows,
                highlights,
                sat_amount,
                sat_protect,
                _pad0: 0,
                _pad1: 0,
                obb_c: f_obb_c,
                obb_r: f_obb_r,
            };
            self.ctx
                .queue
                .write_buffer(&self.post_uniform, 0, bytemuck::bytes_of(&qp));
            let post_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mf_post_bg"),
                    layout: &self.post_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.post_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pre_basic_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &self.blur_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_a.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut enc = self.ctx.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.post_pipeline);
                pass.set_bind_group(0, &post_bg, &[]);
                pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
            self.working_is_b = false;

            // Optional detail passes (USM / Grain) with `frame_only` (bit 0)
            let disp_rect = orient_rect(f.rect, src_w, src_h, rotation);
            if let Some(sh) = &fc.sharpen
                && sh.power > 0.0
            {
                let k = imgproc::local::usm_kernel(sh.radius);
                let mm_r = if sh.limit < 1.0 {
                    imgproc::local::usm_window(sh.radius)
                } else {
                    0
                };
                let dark_lvl = ((1.0 - sh.dark_limit) * 65535.0 + 0.5).floor();
                let a = sh.power / 5.0 * sh.limit;
                let dp = DetailParams {
                    w: dst_w,
                    h: dst_h,
                    fx0: disp_rect.0,
                    fy0: disp_rect.1,
                    fx1: disp_rect.2,
                    fy1: disp_rect.3,
                    kernel_len: k.len() as u32,
                    mm_radius: mm_r,
                    mode: 0,
                    flags: 1 | if sh.threshold > 0.0 { 2 } else { 0 },
                    _pad1: 0,
                    _pad2: 0,
                    p0: sh.power,
                    p1: sh.highlight,
                    p2: sh.shadow,
                    p3: dark_lvl,
                    p4: sh.threshold,
                    p5: a,
                    p6: sh.limit,
                    _pad4: 0.0,
                    obb_c: f_disp_obb_c,
                    obb_r: f_disp_obb_r,
                };
                self.run_detail_pass(&k, dp);
            }
            if let Some(gr) = &fc.grain
                && gr.power.clamp(0.0, 1.0) > 0.0
            {
                let p = gr.power.clamp(0.0, 1.0);
                let k = imgproc::local::grain_kernel(gr.radius);
                let t_lvl = ((gr.threshold / 10.0).clamp(0.0, 0.01) * 65535.0 + 0.5).floor();
                let d_lvl = (gr.tone_limit.clamp(0.0, 1.0) * 65535.0 + 0.5).floor();
                let dp = DetailParams {
                    w: dst_w,
                    h: dst_h,
                    fx0: disp_rect.0,
                    fy0: disp_rect.1,
                    fx1: disp_rect.2,
                    fy1: disp_rect.3,
                    kernel_len: k.len() as u32,
                    mm_radius: 0,
                    mode: 1,
                    flags: 1,
                    _pad1: 0,
                    _pad2: 0,
                    p0: 16.0 * p / 3.0,
                    p1: t_lvl,
                    p2: d_lvl,
                    p3: 0.0,
                    p4: 0.0,
                    p5: 0.0,
                    p6: 0.0,
                    _pad4: 0.0,
                    obb_c: f_disp_obb_c,
                    obb_r: f_disp_obb_r,
                };
                self.run_detail_pass(&k, dp);
            }
            if !fc.clone_stamps.is_empty() {
                self.run_clone_stamps(&fc.clone_stamps, disp_rect, rotation, dst_w, dst_h);
            }
            if self.working_is_b {
                // Copy updated frame pixels back to working_a so subsequent frames see a consistent texture.
                let mut enc = self.ctx.device.create_command_encoder(&Default::default());
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.working_b.as_ref().unwrap().0,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: disp_rect.0,
                            y: disp_rect.1,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.working_a.as_ref().unwrap().0,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: disp_rect.0,
                            y: disp_rect.1,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: disp_rect.2.saturating_sub(disp_rect.0),
                        height: disp_rect.3.saturating_sub(disp_rect.1),
                        depth_or_array_layers: 1,
                    },
                );
                self.ctx.queue.submit(Some(enc.finish()));
                self.working_is_b = false;
            }
        }

        // Invalidate single-frame cache keys so switching back to 1 frame re-renders cleanly.
        self.last_pre_key = None;
        self.last_post_key = None;
        self.last_blur_key = None;
        (recreated, dst_w, dst_h)
    }

    pub fn display_view(&self) -> Option<&wgpu::TextureView> {
        self.display_tex.as_ref().map(|(_, v)| v)
    }

    pub fn display_dims(&self) -> Option<(u32, u32)> {
        self.dst_dims
    }

    /// Synchronous readback of a small rectangular patch `(x0, y0, pw, ph)` from
    /// `display_tex` as RGBA8 bytes (for the Loupe and Densitometer without reading back
    /// the full texture). Clamps the requested rectangle to `display_tex` bounds.
    pub fn readback_display_patch(
        &self,
        x0: u32,
        y0: u32,
        pw: u32,
        ph: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h) = self.dst_dims?;
        if x0 >= w || y0 >= h || pw == 0 || ph == 0 {
            return None;
        }
        let cw = pw.min(w - x0);
        let ch = ph.min(h - y0);
        let tex = &self.display_tex.as_ref()?.0;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded = cw * 4;
        let padded = unpadded.div_ceil(align) * align;
        let buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback_display_patch"),
            size: u64::from(padded) * u64::from(ch),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(ch),
                },
            },
            wgpu::Extent3d {
                width: cw,
                height: ch,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.ctx.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((cw * ch * 4) as usize);
        for y in 0..ch as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + unpadded as usize]);
        }
        drop(data);
        buf.unmap();
        Some((cw, ch, out))
    }

    pub fn before_view(&self) -> Option<&wgpu::TextureView> {
        self.before_tex.as_ref().map(|(_, v)| v)
    }

    /// Synchronous readback of `display_tex` as RGBA8 bytes (for unit parity tests).
    pub fn readback_display_rgba8(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h) = self.dst_dims?;
        let tex = &self.display_tex.as_ref()?.0;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded = w * 4;
        let padded = unpadded.div_ceil(align) * align;
        let buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback_display"),
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.ctx.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + unpadded as usize]);
        }
        drop(data);
        buf.unmap();
        Some((w, h, out))
    }
}

pub(crate) fn bgl_uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

pub(crate) fn bgl_storage_ro(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

pub(crate) fn bgl_storage_rw(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

pub(crate) fn bgl_tex_u32(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Uint,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

pub(crate) fn bgl_tex_f32_unfilt(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

pub(crate) fn bgl_storage_tex(
    binding: u32,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

#[cfg(test)]
mod tests {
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
        let raw =
            Arc::new(Image16::from_vec(w, h, 3, vec![20_000u16; (w * h * 3) as usize]).unwrap());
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
    fn gpu_softdust_analyze_and_repair_match_cpu() {
        let Some(ctx) = GpuContext::new_headless() else {
            return;
        };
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
        let gpu_cands =
            gpu.analyze_soft_dust(&raw, (0, 0, w, h), true, false, set.polarity, set.dpi);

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
}
