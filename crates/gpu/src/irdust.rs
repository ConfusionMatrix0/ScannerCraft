//! GPU compute implementation of Infrared Dust Removal (`research/infrared-dust-removal.md`).
//!
//! Caches the uploaded IR plane and registration offset `(dx, dy)` (plus Kodachrome leak
//! correction when active) so dragging `Detection`, `Defect size`, `Mode` (`Correct` /
//! `Lighten only` / `Mark`), `Region`, or `Brush` runs 100% on GPU with zero CPU readback.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use imgproc::Image16;
use imgproc::dust::{FilmMode, Params, Repair, Settings};

use crate::{GpuContext, bgl_storage_ro, bgl_storage_tex, bgl_tex_u32, bgl_uniform, pack_lut3};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct IrParams {
    fx0: u32,
    fy0: u32,
    fw: u32,
    fh: u32,
    ir_x0: u32,
    ir_y0: u32,
    dx: i32,
    dy: i32,
    win: i32,
    min_ir: u32,
    tol: u32,
    cap_l: u32,
    inpaint_r: i32,
    ext_r: i32,
    repair_mode: u32,
    flags: u32,
    flat_var: f32,
    min_sigma_g: f32,
    max_gain: f32,
    _pad: f32,
}

type RegCacheKey = (
    usize,
    usize,
    (u32, u32, u32, u32),
    u32,
    i32,
    bool,
    Option<(i32, i32)>,
);

/// Compiled pipelines and cached textures/registration for GPU IR Dust.
pub struct GpuIrDust {
    ctx: GpuContext,
    prep_pl: wgpu::ComputePipeline,
    prep_bgl: wgpu::BindGroupLayout,
    box2_pl: wgpu::ComputePipeline,
    box2_bgl: wgpu::BindGroupLayout,
    detect_pl: wgpu::ComputePipeline,
    detect_bgl: wgpu::BindGroupLayout,
    classify_pl: wgpu::ComputePipeline,
    classify_bgl: wgpu::BindGroupLayout,
    grow_lr_pl: wgpu::ComputePipeline,
    grow_rl_pl: wgpu::ComputePipeline,
    grow_bgl: wgpu::BindGroupLayout,
    extend_pl: wgpu::ComputePipeline,
    extend_bgl: wgpu::BindGroupLayout,
    inpaint_pl: wgpu::ComputePipeline,
    inpaint_bgl: wgpu::BindGroupLayout,

    uni_buf: wgpu::Buffer,
    to_lin_buf: wgpu::Buffer,
    to_out_buf: wgpu::Buffer,
    ws_wl_buf: wgpu::Buffer,

    // Cached raw IR texture (full source)
    ir_key: Option<(usize, u32, u32)>,
    ir_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    // Cached registration offset + optional Kodachrome leak-corrected frame IR texture
    reg_key: Option<RegCacheKey>,
    reg_offset: (i32, i32),
    koda_ir_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    // Reusable frame-sized intermediate textures
    work_dims: Option<(u32, u32)>,
    ir_reg_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    lin_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    box2_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    det_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    cls_a: Option<(wgpu::Texture, wgpu::TextureView)>,
    cls_b: Option<(wgpu::Texture, wgpu::TextureView)>,
    allowed_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    // Scratch full-size RGB texture for onion-peel ping-pong
    peel_dims: Option<(u32, u32)>,
    peel_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
}

impl GpuIrDust {
    pub fn new(ctx: GpuContext) -> Self {
        let device = &ctx.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("irdust.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/irdust.wgsl").into()),
        });

        let mk_cp = |label, bgl: &wgpu::BindGroupLayout, entry| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(bgl)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let prep_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_prep_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_tex_u32(2),
                bgl_storage_ro(3),
                bgl_storage_tex(7, wgpu::TextureFormat::R32Uint),
                bgl_storage_tex(9, wgpu::TextureFormat::Rgba16Uint),
            ],
        });
        let prep_pl = mk_cp("ir_prep", &prep_bgl, "ir_prep");

        let box2_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_box2_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(6),
                bgl_tex_u32(8),
                bgl_storage_tex(11, wgpu::TextureFormat::Rgba32Uint),
            ],
        });
        let box2_pl = mk_cp("ir_box2", &box2_bgl, "ir_box2");

        let detect_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_detect_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(6),
                bgl_tex_u32(8),
                bgl_tex_u32(10),
                bgl_storage_tex(13, wgpu::TextureFormat::Rgba32Uint),
            ],
        });
        let detect_pl = mk_cp("ir_detect", &detect_bgl, "ir_detect");

        let classify_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_classify_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(2),
                bgl_storage_ro(4),
                bgl_storage_ro(5),
                bgl_tex_u32(6),
                bgl_tex_u32(8),
                bgl_tex_u32(12),
                bgl_storage_tex(15, wgpu::TextureFormat::R32Uint),
                bgl_storage_tex(17, wgpu::TextureFormat::Rgba16Uint),
            ],
        });
        let classify_pl = mk_cp("ir_classify_gain", &classify_bgl, "ir_classify_gain");

        let grow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_grow_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(6),
                bgl_tex_u32(14),
                bgl_storage_tex(15, wgpu::TextureFormat::R32Uint),
            ],
        });
        let grow_lr_pl = mk_cp("ir_grow_lr", &grow_bgl, "ir_grow_lr");
        let grow_rl_pl = mk_cp("ir_grow_rl", &grow_bgl, "ir_grow_rl");

        let extend_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_extend_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(2),
                bgl_tex_u32(14),
                bgl_storage_tex(15, wgpu::TextureFormat::R32Uint),
                bgl_tex_u32(16),
                bgl_storage_tex(17, wgpu::TextureFormat::Rgba16Uint),
                bgl_tex_u32(18),
            ],
        });
        let extend_pl = mk_cp("ir_extend_mask", &extend_bgl, "ir_extend_mask");

        let inpaint_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ir_inpaint_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(14),
                bgl_storage_tex(15, wgpu::TextureFormat::R32Uint),
                bgl_tex_u32(16),
                bgl_storage_tex(17, wgpu::TextureFormat::Rgba16Uint),
            ],
        });
        let inpaint_pl = mk_cp("ir_inpaint_step", &inpaint_bgl, "ir_inpaint_step");

        let uni_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ir_uni"),
            size: std::mem::size_of::<IrParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lut_bytes = (3 * 32768 * std::mem::size_of::<u32>()) as u64;
        let to_lin_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ir_to_lin"),
            size: lut_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let to_out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ir_to_out"),
            size: lut_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ws_wl_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ir_ws_wl"),
            size: ((64 + 256) * std::mem::size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            ctx,
            prep_pl,
            prep_bgl,
            box2_pl,
            box2_bgl,
            detect_pl,
            detect_bgl,
            classify_pl,
            classify_bgl,
            grow_lr_pl,
            grow_rl_pl,
            grow_bgl,
            extend_pl,
            extend_bgl,
            inpaint_pl,
            inpaint_bgl,
            uni_buf,
            to_lin_buf,
            to_out_buf,
            ws_wl_buf,
            ir_key: None,
            ir_tex: None,
            reg_key: None,
            reg_offset: (0, 0),
            koda_ir_tex: None,
            work_dims: None,
            ir_reg_tex: None,
            lin_tex: None,
            box2_tex: None,
            det_tex: None,
            cls_a: None,
            cls_b: None,
            allowed_tex: None,
            peel_dims: None,
            peel_tex: None,
        }
    }

    fn ensure_ir_tex(&mut self, ir: &Arc<Image16>) {
        let key = (Arc::as_ptr(ir) as usize, ir.width(), ir.height());
        if self.ir_key == Some(key) {
            return;
        }
        let (w, h) = (ir.width(), ir.height());
        let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ir_raw_tex"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.ctx.queue.write_texture(
            tex.as_image_copy(),
            bytemuck::cast_slice(ir.data()),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 2),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&Default::default());
        self.ir_tex = Some((tex, view));
        self.ir_key = Some(key);
        self.reg_key = None;
    }

    fn ensure_work_textures(&mut self, fw: u32, fh: u32) {
        if self.work_dims == Some((fw, fh)) {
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
        let rw = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING;
        self.ir_reg_tex = Some(mk("ir_reg", wgpu::TextureFormat::R32Uint, rw));
        self.lin_tex = Some(mk("ir_lin", wgpu::TextureFormat::Rgba16Uint, rw));
        self.box2_tex = Some(mk("ir_box2", wgpu::TextureFormat::Rgba32Uint, rw));
        self.det_tex = Some(mk("ir_det", wgpu::TextureFormat::Rgba32Uint, rw));
        self.cls_a = Some(mk("ir_cls_a", wgpu::TextureFormat::R32Uint, rw));
        self.cls_b = Some(mk("ir_cls_b", wgpu::TextureFormat::R32Uint, rw));
        self.allowed_tex = Some(mk(
            "ir_allowed",
            wgpu::TextureFormat::R8Uint,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        self.work_dims = Some((fw, fh));
    }

    fn ensure_peel_tex(&mut self, src_w: u32, src_h: u32) {
        if self.peel_dims == Some((src_w, src_h)) {
            return;
        }
        let t = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ir_peel_tex"),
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
        self.peel_tex = Some((t, v));
        self.peel_dims = Some((src_w, src_h));
    }

    /// Ensure cached registration `(dx, dy)` (and Kodachrome leak-corrected IR texture if needed).
    fn ensure_registration(
        &mut self,
        raw: &Arc<Image16>,
        ir: &Arc<Image16>,
        frame_rect: (u32, u32, u32, u32),
        set: &Settings,
    ) {
        let kodachrome = set.mode == FilmMode::Kodachrome;
        let key: RegCacheKey = (
            Arc::as_ptr(raw) as usize,
            Arc::as_ptr(ir) as usize,
            frame_rect,
            set.dpi,
            set.search,
            kodachrome,
            set.offset,
        );
        if let Some(o) = set.offset
            && !kodachrome
        {
            self.reg_offset = o;
            self.koda_ir_tex = None;
            self.reg_key = None;
            return;
        }
        if self.reg_key == Some(key) {
            return;
        }

        let (fx0, fy0, fw, fh) = frame_rect;
        let is_full = (fx0, fy0, fw, fh) == (0, 0, raw.width(), raw.height());
        let raw_crop_owned;
        let ir_crop_owned;
        let raw_ref: &Image16 = if is_full {
            raw
        } else {
            raw_crop_owned = raw.crop(fx0, fy0, fw, fh);
            &raw_crop_owned
        };
        let ir_ref: &Image16 = if is_full {
            ir
        } else {
            ir_crop_owned = ir.crop(fx0, fy0, fw, fh);
            &ir_crop_owned
        };

        let offset = match set.offset {
            Some(o) => o,
            None => imgproc::dust::register::register(raw_ref, ir_ref, set.dpi, set.search)
                .map(|r| (r.dx, r.dy))
                .unwrap_or((0, 0)),
        };
        self.reg_offset = offset;

        if kodachrome {
            let ir_reg = imgproc::dust::register::shift(ir_ref, offset.0, offset.1);
            // Pack `(gain_q8 << 16) | ir_v` into R32Uint so `ir_detect` scales tolerance
            // locally by the Kodachrome noise-amplification gain (dust spec §2a, Q2).
            let packed: Vec<u32> = if let Some(fit) =
                imgproc::dust::leak::fit(raw_ref.data(), &ir_reg, fw as usize, fh as usize)
            {
                let (corr, gain_q8) =
                    imgproc::dust::leak::correct_with_gain(raw_ref.data(), &ir_reg, &fit);
                corr.into_iter()
                    .zip(gain_q8)
                    .map(|(v, g)| (u32::from(g) << 16) | u32::from(v))
                    .collect()
            } else {
                ir_reg.into_iter().map(u32::from).collect()
            };
            let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ir_koda_tex"),
                size: wgpu::Extent3d {
                    width: fw,
                    height: fh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.ctx.queue.write_texture(
                tex.as_image_copy(),
                bytemuck::cast_slice(&packed),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(fw * 4),
                    rows_per_image: Some(fh),
                },
                wgpu::Extent3d {
                    width: fw,
                    height: fh,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&Default::default());
            self.koda_ir_tex = Some((tex, view));
        } else {
            self.koda_ir_tex = None;
        }
        self.reg_key = Some(key);
    }

    /// Run GPU IR Dust on `pre_dust_tex` -> `repaired_tex`.
    ///
    /// Returns `Some(&TextureView)` of the `R32Uint` mark mask (`2u` = defect) when
    /// `set.repair == Repair::Mark` so the caller can composite red marks after desaturation.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        raw: &Arc<Image16>,
        ir: &Arc<Image16>,
        pre_dust_tex: &(wgpu::Texture, wgpu::TextureView),
        repaired_tex: &(wgpu::Texture, wgpu::TextureView),
        frame_rect: (u32, u32, u32, u32),
        set: &Settings,
        to_linear: &[Vec<u16>; 3],
        to_output: &[Vec<u16>; 3],
        allowed_mask: Option<&[u8]>,
    ) -> Option<&wgpu::TextureView> {
        let (fx0, fy0, fw, fh) = frame_rect;
        if fw == 0 || fh == 0 {
            return None;
        }
        let (src_w, src_h) = (raw.width(), raw.height());
        self.ensure_ir_tex(ir);
        self.ensure_work_textures(fw, fh);
        self.ensure_peel_tex(src_w, src_h);
        self.ensure_registration(raw, ir, frame_rect, set);

        let p = Params::derive(set);
        let ws = p.spatial_weights();
        let wl = p.level_weights();
        let mut ws_wl = vec![0.0f32; 64 + 256];
        for (i, &w) in ws.iter().take(64).enumerate() {
            ws_wl[i] = w as f32;
        }
        for (i, &w) in wl.iter().enumerate() {
            ws_wl[64 + i] = w as f32;
        }
        self.ctx
            .queue
            .write_buffer(&self.ws_wl_buf, 0, bytemuck::cast_slice(&ws_wl));

        let lin_packed = pack_lut3(to_linear);
        let out_packed = pack_lut3(to_output);
        self.ctx
            .queue
            .write_buffer(&self.to_lin_buf, 0, bytemuck::cast_slice(&lin_packed));
        self.ctx
            .queue
            .write_buffer(&self.to_out_buf, 0, bytemuck::cast_slice(&out_packed));

        let has_allowed = allowed_mask.is_some_and(|m| m.len() == (fw * fh) as usize);
        if let Some(m) = allowed_mask
            && has_allowed
        {
            self.ctx.queue.write_texture(
                self.allowed_tex.as_ref().unwrap().0.as_image_copy(),
                m,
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
        }

        let koda_local = self.koda_ir_tex.is_some();
        let repair_mode = match set.repair {
            Repair::Inpaint => 0u32,
            Repair::GainOnly => 1u32,
            Repair::Mark => 2u32,
        };
        let ip = IrParams {
            fx0,
            fy0,
            fw,
            fh,
            ir_x0: fx0,
            ir_y0: fy0,
            dx: self.reg_offset.0,
            dy: self.reg_offset.1,
            win: p.w.min(63),
            min_ir: u32::from(p.min_ir),
            tol: p.tol,
            cap_l: p.l,
            inpaint_r: p.inpaint_r,
            ext_r: set.extension as i32,
            repair_mode,
            flags: u32::from(has_allowed) | (u32::from(koda_local) << 1),
            flat_var: p.flat_var as f32,
            min_sigma_g: p.min_sigma_g as f32,
            max_gain: p.max_gain as f32,
            _pad: 0.0,
        };
        self.ctx
            .queue
            .write_buffer(&self.uni_buf, 0, bytemuck::bytes_of(&ip));

        let device = &self.ctx.device;
        let ir_src_view = self
            .koda_ir_tex
            .as_ref()
            .map(|(_, v)| v)
            .unwrap_or_else(|| &self.ir_tex.as_ref().unwrap().1);
        let ir_reg_v = &self.ir_reg_tex.as_ref().unwrap().1;
        let lin_v = &self.lin_tex.as_ref().unwrap().1;
        let box2_v = &self.box2_tex.as_ref().unwrap().1;
        let det_v = &self.det_tex.as_ref().unwrap().1;
        let cls_a_v = &self.cls_a.as_ref().unwrap().1;
        let cls_b_v = &self.cls_b.as_ref().unwrap().1;
        let allowed_v = &self.allowed_tex.as_ref().unwrap().1;
        let peel_v = &self.peel_tex.as_ref().unwrap().1;

        let mut enc = device.create_command_encoder(&Default::default());
        // Preserve pixels outside frame_rect in both `peel_tex` and `repaired_tex`.
        let full_ext = wgpu::Extent3d {
            width: src_w,
            height: src_h,
            depth_or_array_layers: 1,
        };
        enc.copy_texture_to_texture(
            pre_dust_tex.0.as_image_copy(),
            repaired_tex.0.as_image_copy(),
            full_ext,
        );
        enc.copy_texture_to_texture(
            pre_dust_tex.0.as_image_copy(),
            self.peel_tex.as_ref().unwrap().0.as_image_copy(),
            full_ext,
        );

        let gx = fw.div_ceil(16);
        let gy = fh.div_ceil(16);

        // 1. ir_prep
        let bg_prep = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.prep_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(ir_src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&pre_dust_tex.1),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.to_lin_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(lin_v),
                },
            ],
        });
        // 2. ir_box2
        let bg_box2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.box2_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::TextureView(lin_v),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::TextureView(box2_v),
                },
            ],
        });
        // 3. ir_detect
        let bg_det = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.detect_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::TextureView(lin_v),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::TextureView(box2_v),
                },
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: wgpu::BindingResource::TextureView(det_v),
                },
            ],
        });
        // 4. ir_classify_gain -> cls_a, peel_tex
        let bg_cls = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.classify_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&pre_dust_tex.1),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.to_out_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.ws_wl_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::TextureView(lin_v),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: wgpu::BindingResource::TextureView(det_v),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: wgpu::BindingResource::TextureView(cls_a_v),
                },
                wgpu::BindGroupEntry {
                    binding: 17,
                    resource: wgpu::BindingResource::TextureView(peel_v),
                },
            ],
        });
        // 5a. ir_grow_lr: cls_a -> cls_b
        let bg_glr = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.grow_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: wgpu::BindingResource::TextureView(cls_a_v),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: wgpu::BindingResource::TextureView(cls_b_v),
                },
            ],
        });
        // 5b. ir_grow_rl: cls_b -> cls_a
        let bg_grl = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.grow_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(ir_reg_v),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: wgpu::BindingResource::TextureView(cls_b_v),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: wgpu::BindingResource::TextureView(cls_a_v),
                },
            ],
        });
        // 6. ir_extend_mask: cls_a -> cls_b, peel_tex -> repaired_tex
        let bg_ext = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.extend_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&pre_dust_tex.1),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: wgpu::BindingResource::TextureView(cls_a_v),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: wgpu::BindingResource::TextureView(cls_b_v),
                },
                wgpu::BindGroupEntry {
                    binding: 16,
                    resource: wgpu::BindingResource::TextureView(peel_v),
                },
                wgpu::BindGroupEntry {
                    binding: 17,
                    resource: wgpu::BindingResource::TextureView(&repaired_tex.1),
                },
                wgpu::BindGroupEntry {
                    binding: 18,
                    resource: wgpu::BindingResource::TextureView(allowed_v),
                },
            ],
        });

        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.prep_pl);
            pass.set_bind_group(0, &bg_prep, &[]);
            pass.dispatch_workgroups(gx, gy, 1);

            pass.set_pipeline(&self.box2_pl);
            pass.set_bind_group(0, &bg_box2, &[]);
            pass.dispatch_workgroups(gx, gy, 1);

            pass.set_pipeline(&self.detect_pl);
            pass.set_bind_group(0, &bg_det, &[]);
            pass.dispatch_workgroups(gx, gy, 1);

            pass.set_pipeline(&self.classify_pl);
            pass.set_bind_group(0, &bg_cls, &[]);
            pass.dispatch_workgroups(gx, gy, 1);

            pass.set_pipeline(&self.grow_lr_pl);
            pass.set_bind_group(0, &bg_glr, &[]);
            pass.dispatch_workgroups(fh.div_ceil(64), 1, 1);

            pass.set_pipeline(&self.grow_rl_pl);
            pass.set_bind_group(0, &bg_grl, &[]);
            pass.dispatch_workgroups(fh.div_ceil(64), 1, 1);

            pass.set_pipeline(&self.extend_pl);
            pass.set_bind_group(0, &bg_ext, &[]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // 7. Parallel onion-peel inpainting (10 rounds = up to 60 px across, lands in `repaired_tex`).
        if set.repair == Repair::Inpaint {
            let bg_ba = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.inpaint_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uni_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: wgpu::BindingResource::TextureView(cls_b_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 15,
                        resource: wgpu::BindingResource::TextureView(cls_a_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 16,
                        resource: wgpu::BindingResource::TextureView(&repaired_tex.1),
                    },
                    wgpu::BindGroupEntry {
                        binding: 17,
                        resource: wgpu::BindingResource::TextureView(peel_v),
                    },
                ],
            });
            let bg_ab = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.inpaint_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uni_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: wgpu::BindingResource::TextureView(cls_a_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 15,
                        resource: wgpu::BindingResource::TextureView(cls_b_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 16,
                        resource: wgpu::BindingResource::TextureView(peel_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 17,
                        resource: wgpu::BindingResource::TextureView(&repaired_tex.1),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.inpaint_pl);
            for _ in 0..5 {
                pass.set_bind_group(0, &bg_ba, &[]);
                pass.dispatch_workgroups(gx, gy, 1);
                pass.set_bind_group(0, &bg_ab, &[]);
                pass.dispatch_workgroups(gx, gy, 1);
            }
        }

        self.ctx.queue.submit(Some(enc.finish()));

        if set.repair == Repair::Mark {
            Some(&self.cls_b.as_ref().unwrap().1)
        } else {
            None
        }
    }

    pub fn mark_view(&self) -> Option<&wgpu::TextureView> {
        self.cls_b.as_ref().map(|(_, v)| v)
    }
}
