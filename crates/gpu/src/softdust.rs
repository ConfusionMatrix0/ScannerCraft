//! GPU compute implementation of Software Dust `analyze()` and `repair()` (Phase 3).
//!
//! - `analyze`: computes `log_luma`, `ls`, `sig_grain`, 3× multi-scale `top_hat`,
//!   per-tile robust z-scores (`z`, `z25`), and `grad_z` on GPU in a single command
//!   submission, reads back `z`, runs CPU hysteresis segmentation, then performs a
//!   sparse GPU gather (~1% of pixels) for `z25/th7/th15/th25/grad_z/ls` before
//!   finishing scoring via `imgproc::softdust::finish_gpu_scoring`.
//! - `repair`: uploads the packed piece geometry (`PreparedRepair`) and runs
//!   `repair_search` + `repair_apply` directly on the GPU `Rgba16Uint` textures.

use bytemuck::{Pod, Zeroable};
use imgproc::softdust::{
    Candidates, GpuRepairPiece, Polarity, PreparedRepair, detection_polarity, finish_gpu_scoring,
    plan_gpu_scoring,
};

use crate::{
    GpuContext, bgl_storage_ro, bgl_storage_rw, bgl_storage_tex, bgl_tex_f32_unfilt, bgl_tex_u32,
    bgl_uniform,
};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AnalyzeParams {
    w: u32,
    h: u32,
    fx0: u32,
    fy0: u32,
    radius: u32,
    mode: u32,
    tile_step: u32,
    tile_half: u32,
    gw: u32,
    gh: u32,
    count: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RepairParams {
    fx0: u32,
    fy0: u32,
    fw: u32,
    fh: u32,
    num_pieces: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PieceDescPod {
    x0: u32,
    y0: u32,
    bw: u32,
    bh: u32,
    ring_off: u32,
    ring_len: u32,
    fill_off: u32,
    fill_len: u32,
    both_off: u32,
    both_len: u32,
    search_r: u32,
    step: u32,
}

impl From<&GpuRepairPiece> for PieceDescPod {
    fn from(p: &GpuRepairPiece) -> Self {
        Self {
            x0: p.x0,
            y0: p.y0,
            bw: p.bw,
            bh: p.bh,
            ring_off: p.ring_off,
            ring_len: p.ring_len,
            fill_off: p.fill_off,
            fill_len: p.fill_len,
            both_off: p.both_off,
            both_len: p.both_len,
            search_r: p.search_r,
            step: p.step,
        }
    }
}

fn bgl_uniform_dyn(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: None,
        },
        count: None,
    }
}

struct Scale {
    s: f32,
}

impl Scale {
    fn new(dpi: u32) -> Self {
        Self {
            s: (dpi.max(1) as f32 / 1600.0).max(1e-3),
        }
    }
    fn len(&self, n: f32) -> u32 {
        ((n * self.s).round() as u32).max(1)
    }
    fn len_min(&self, n: f32, min: u32) -> u32 {
        self.len(n).max(min)
    }
    fn odd(&self, n: f32) -> u32 {
        (self.len(n) | 1).max(3)
    }
}

/// Compiled pipelines and reusable buffers for GPU Software Dust `analyze` and `repair`.
pub struct GpuSoftDust {
    ctx: GpuContext,
    uni_stride: u32,
    uni_buf: wgpu::Buffer,

    // Analyze pipelines & layouts
    log_luma_pl: wgpu::ComputePipeline,
    log_luma_bgl: wgpu::BindGroupLayout,
    smooth_h_pl: wgpu::ComputePipeline,
    smooth_v_pl: wgpu::ComputePipeline,
    minmax_h_pl: wgpu::ComputePipeline,
    minmax_v_pl: wgpu::ComputePipeline,
    filter1_bgl: wgpu::BindGroupLayout,
    box_v_abs_diff_pl: wgpu::ComputePipeline,
    tophat_diff_pl: wgpu::ComputePipeline,
    tophat_max_both_pl: wgpu::ComputePipeline,
    grad_over_sigma_pl: wgpu::ComputePipeline,
    filter2_bgl: wgpu::BindGroupLayout,
    tile_stats_pl: wgpu::ComputePipeline,
    tile_stats_bgl: wgpu::BindGroupLayout,
    grain_interp_pl: wgpu::ComputePipeline,
    grain_interp_bgl: wgpu::BindGroupLayout,
    robust_z_pl: wgpu::ComputePipeline,
    robust_z_bgl: wgpu::BindGroupLayout,
    gather_comp_pl: wgpu::ComputePipeline,
    gather_comp_bgl: wgpu::BindGroupLayout,
    gather_scalar_pl: wgpu::ComputePipeline,
    gather_scalar_bgl: wgpu::BindGroupLayout,

    // Repair pipelines & layouts
    repair_search_pl: wgpu::ComputePipeline,
    repair_search_bgl: wgpu::BindGroupLayout,
    repair_apply_pl: wgpu::ComputePipeline,
    repair_apply_bgl: wgpu::BindGroupLayout,
    repair_uni_buf: wgpu::Buffer,
    pieces_buf: Option<(wgpu::Buffer, usize)>,
    ring_pts_buf: Option<(wgpu::Buffer, usize)>,
    fill_pts_buf: Option<(wgpu::Buffer, usize)>,
    both_pts_buf: Option<(wgpu::Buffer, usize)>,
    results_buf: Option<(wgpu::Buffer, usize)>,
}

const MAX_ANALYZE_SLOTS: u32 = 64;

/// Distance between the parameter blocks in the uniform buffer: a block's size rounded up to
/// a multiple of the device's offset alignment (256, 64 or 32, depending on the driver).
fn uniform_stride(alignment: u32) -> u32 {
    (std::mem::size_of::<AnalyzeParams>() as u32).next_multiple_of(alignment.max(1))
}

impl GpuSoftDust {
    pub fn new(ctx: GpuContext) -> Self {
        let device = &ctx.device;
        let uni_stride = uniform_stride(device.limits().min_uniform_buffer_offset_alignment);

        let analyze_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("softdust_analyze.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/softdust_analyze.wgsl").into()),
        });
        let repair_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("softdust_repair.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/softdust_repair.wgsl").into()),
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

        let log_luma_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_log_luma_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_u32(1),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
            ],
        });
        let log_luma_pl = mk_cp("sd_log_luma", &log_luma_bgl, &analyze_mod, "log_luma");

        let filter1_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_filter1_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_f32_unfilt(2),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
            ],
        });
        let smooth_h_pl = mk_cp("sd_smooth_h", &filter1_bgl, &analyze_mod, "smooth_h");
        let smooth_v_pl = mk_cp("sd_smooth_v", &filter1_bgl, &analyze_mod, "smooth_v");
        let minmax_h_pl = mk_cp("sd_minmax_h", &filter1_bgl, &analyze_mod, "minmax_h");
        let minmax_v_pl = mk_cp("sd_minmax_v", &filter1_bgl, &analyze_mod, "minmax_v");

        let filter2_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_filter2_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_f32_unfilt(2),
                bgl_tex_f32_unfilt(3),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
            ],
        });
        let box_v_abs_diff_pl = mk_cp(
            "sd_box_v_abs_diff",
            &filter2_bgl,
            &analyze_mod,
            "box_v_abs_diff",
        );
        let tophat_diff_pl = mk_cp("sd_tophat_diff", &filter2_bgl, &analyze_mod, "tophat_diff");
        let tophat_max_both_pl = mk_cp(
            "sd_tophat_max_both",
            &filter2_bgl,
            &analyze_mod,
            "tophat_max_both",
        );
        let grad_over_sigma_pl = mk_cp(
            "sd_grad_over_sigma",
            &filter2_bgl,
            &analyze_mod,
            "grad_over_sigma",
        );

        let tile_stats_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_tile_stats_bgl"),
            entries: &[bgl_uniform_dyn(0), bgl_tex_f32_unfilt(2), bgl_storage_rw(5)],
        });
        let tile_stats_pl = mk_cp("sd_tile_stats", &tile_stats_bgl, &analyze_mod, "tile_stats");

        let grain_interp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_grain_interp_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_storage_ro(6),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
            ],
        });
        let grain_interp_pl = mk_cp(
            "sd_grain_interp",
            &grain_interp_bgl,
            &analyze_mod,
            "grain_interp",
        );

        let robust_z_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_robust_z_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_f32_unfilt(2),
                bgl_tex_f32_unfilt(3),
                bgl_storage_tex(4, wgpu::TextureFormat::R32Float),
                bgl_storage_ro(6),
                bgl_tex_f32_unfilt(7),
                bgl_storage_tex(8, wgpu::TextureFormat::R32Float),
            ],
        });
        let robust_z_pl = mk_cp("sd_robust_z", &robust_z_bgl, &analyze_mod, "robust_z_pass");

        let gather_comp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_gather_comp_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_f32_unfilt(2),
                bgl_tex_f32_unfilt(3),
                bgl_tex_f32_unfilt(7),
                bgl_storage_ro(9),
                bgl_tex_f32_unfilt(10),
                bgl_storage_rw(11),
            ],
        });
        let gather_comp_pl = mk_cp(
            "sd_gather_comp",
            &gather_comp_bgl,
            &analyze_mod,
            "gather_comp",
        );

        let gather_scalar_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_gather_scalar_bgl"),
            entries: &[
                bgl_uniform_dyn(0),
                bgl_tex_f32_unfilt(2),
                bgl_storage_ro(9),
                bgl_storage_rw(12),
            ],
        });
        let gather_scalar_pl = mk_cp(
            "sd_gather_scalar",
            &gather_scalar_bgl,
            &analyze_mod,
            "gather_scalar",
        );

        let repair_search_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_repair_search_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_tex_u32(2),
                bgl_storage_ro(3),
                bgl_storage_ro(4),
                bgl_storage_ro(5),
                bgl_storage_rw(6),
            ],
        });
        let repair_search_pl = mk_cp(
            "sd_repair_search",
            &repair_search_bgl,
            &repair_mod,
            "repair_search",
        );

        let repair_apply_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sd_repair_apply_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_ro(3),
                bgl_storage_ro(7),
                bgl_storage_ro(8),
                bgl_storage_tex(9, wgpu::TextureFormat::Rgba16Uint),
            ],
        });
        let repair_apply_pl = mk_cp(
            "sd_repair_apply",
            &repair_apply_bgl,
            &repair_mod,
            "repair_apply",
        );

        let uni_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sd_analyze_uni"),
            size: u64::from(uni_stride) * u64::from(MAX_ANALYZE_SLOTS),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let repair_uni_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sd_repair_uni"),
            size: std::mem::size_of::<RepairParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            ctx,
            uni_stride,
            uni_buf,
            log_luma_pl,
            log_luma_bgl,
            smooth_h_pl,
            smooth_v_pl,
            minmax_h_pl,
            minmax_v_pl,
            filter1_bgl,
            box_v_abs_diff_pl,
            tophat_diff_pl,
            tophat_max_both_pl,
            grad_over_sigma_pl,
            filter2_bgl,
            tile_stats_pl,
            tile_stats_bgl,
            grain_interp_pl,
            grain_interp_bgl,
            robust_z_pl,
            robust_z_bgl,
            gather_comp_pl,
            gather_comp_bgl,
            gather_scalar_pl,
            gather_scalar_bgl,
            repair_search_pl,
            repair_search_bgl,
            repair_apply_pl,
            repair_apply_bgl,
            repair_uni_buf,
            pieces_buf: None,
            ring_pts_buf: None,
            fill_pts_buf: None,
            both_pts_buf: None,
            results_buf: None,
        }
    }

    fn mk_r32f(
        &self,
        label: &str,
        w: u32,
        h: u32,
        extra: wgpu::TextureUsages,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | extra,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        (tex, view)
    }

    /// Run Software Dust `analyze()` on GPU for `frame_rect` inside `raw_view`.
    pub fn analyze(
        &self,
        raw_view: &wgpu::TextureView,
        frame_rect: (u32, u32, u32, u32),
        is_raw: bool,
        negative: bool,
        polarity: Polarity,
        dpi: u32,
    ) -> Candidates {
        let (fx0, fy0, fw, fh) = frame_rect;
        if fw == 0 || fh == 0 {
            return finish_gpu_scoring(plan_gpu_scoring(&[], 0, 0, dpi), Vec::new(), &[], &[], &[]);
        }

        let sc = Scale::new(dpi);
        let (dark, bright) = detection_polarity(polarity, is_raw, negative);

        // Allocate temporary R32Float maps for the frame (released when analyze finishes).
        let (_t_tmp_a, v_tmp_a) = self.mk_r32f("sd_tmp_a", fw, fh, wgpu::TextureUsages::empty());
        let (_t_tmp_b, v_tmp_b) = self.mk_r32f("sd_tmp_b", fw, fh, wgpu::TextureUsages::empty());
        let (_t_ls, v_ls) = self.mk_r32f("sd_ls", fw, fh, wgpu::TextureUsages::empty());
        let (_t_sig, v_sig) = self.mk_r32f("sd_sig", fw, fh, wgpu::TextureUsages::empty());
        let (_t_th7, v_th7) = self.mk_r32f("sd_th7", fw, fh, wgpu::TextureUsages::empty());
        let (_t_th15, v_th15) = self.mk_r32f("sd_th15", fw, fh, wgpu::TextureUsages::empty());
        let (_t_th25, v_th25) = self.mk_r32f("sd_th25", fw, fh, wgpu::TextureUsages::empty());
        let (t_z_a, v_z_a) = self.mk_r32f("sd_z_a", fw, fh, wgpu::TextureUsages::COPY_SRC);
        let (_t_z_b, v_z_b) = self.mk_r32f("sd_z_b", fw, fh, wgpu::TextureUsages::empty());
        let (_t_z25, v_z25) = self.mk_r32f("sd_z25", fw, fh, wgpu::TextureUsages::empty());
        let (_t_grad, v_grad) = self.mk_r32f("sd_grad", fw, fh, wgpu::TextureUsages::empty());
        let both_tmp = if dark && bright {
            Some(self.mk_r32f("sd_th_dark", fw, fh, wgpu::TextureUsages::empty()))
        } else {
            None
        };

        // Tile grid sizes for grain_sigma and robust_z.
        let tile_g = sc.len_min(32.0, 8);
        let step_g = (tile_g / 2).max(4);
        let half_g = tile_g / 2;
        let gw_g = fw.div_ceil(step_g) + 1;
        let gh_g = fh.div_ceil(step_g) + 1;

        let tile_z = sc.len_min(48.0, 16);
        let step_z = (tile_z / 2).max(4);
        let half_z = tile_z / 2;
        let gw_z = fw.div_ceil(step_z) + 1;
        let gh_z = fh.div_ceil(step_z) + 1;

        let max_tiles = (gw_g * gh_g).max(gw_z * gh_z).max(1) as u64;
        let stats_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sd_tile_stats_buf"),
            size: max_tiles * 8, // vec2<f32>
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let uni_size = std::mem::size_of::<AnalyzeParams>();
        let mut uni_staging = vec![0u8; (self.uni_stride * MAX_ANALYZE_SLOTS) as usize];
        let mut slot: u32 = 0;
        let mut push_uni = |ap: AnalyzeParams| -> u32 {
            let off = slot * self.uni_stride;
            uni_staging[off as usize..off as usize + uni_size]
                .copy_from_slice(bytemuck::bytes_of(&ap));
            slot += 1;
            off
        };
        let uni_res = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.uni_buf,
            offset: 0,
            size: wgpu::BufferSize::new(uni_size as u64),
        });

        let base_ap = AnalyzeParams {
            w: fw,
            h: fh,
            fx0,
            fy0,
            radius: 0,
            mode: 0,
            tile_step: 0,
            tile_half: 0,
            gw: 0,
            gh: 0,
            count: 0,
            _pad: 0,
        };
        let gx = fw.div_ceil(16);
        let gy = fh.div_ceil(16);

        let mut enc = self.ctx.device.create_command_encoder(&Default::default());

        // Helper closures for recording passes
        let device = &self.ctx.device;

        // 1. log_luma: raw_view -> v_tmp_a
        {
            let off = push_uni(base_ap);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.log_luma_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(raw_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.log_luma_pl);
            pass.set_bind_group(0, &bg, &[off]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // 2. smooth: v_tmp_a -> v_tmp_b -> v_ls
        let ls_k = sc.odd(3.0);
        let ls_mode = u32::from(ls_k != 3);
        let ls_rad = ls_k / 2;
        {
            let off = push_uni(AnalyzeParams {
                radius: ls_rad,
                mode: ls_mode,
                ..base_ap
            });
            let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.filter1_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                    },
                ],
            });
            let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.filter1_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_ls),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.smooth_h_pl);
            pass.set_bind_group(0, &bg_h, &[off]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.smooth_v_pl);
            pass.set_bind_group(0, &bg_v, &[off]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // 3. grain_sigma: box_h(ls) -> v_tmp_a, box_v_abs_diff(v_tmp_a, ls) -> v_tmp_b,
        //    tile_stats(v_tmp_b) -> stats_buf, grain_interp(stats_buf) -> v_sig
        let hp_rad = sc.odd(5.0) / 2;
        {
            let off_b = push_uni(AnalyzeParams {
                radius: hp_rad,
                mode: 1,
                ..base_ap
            });
            let off_t = push_uni(AnalyzeParams {
                mode: 1,
                tile_step: step_g,
                tile_half: half_g,
                gw: gw_g,
                gh: gh_g,
                ..base_ap
            });
            let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.filter1_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_ls),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                    },
                ],
            });
            let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.filter2_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&v_ls),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                    },
                ],
            });
            let bg_ts = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.tile_stats_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: stats_buf.as_entire_binding(),
                    },
                ],
            });
            let bg_gi = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.grain_interp_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: stats_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_sig),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.smooth_h_pl);
            pass.set_bind_group(0, &bg_h, &[off_b]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.box_v_abs_diff_pl);
            pass.set_bind_group(0, &bg_v, &[off_b]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.tile_stats_pl);
            pass.set_bind_group(0, &bg_ts, &[off_t]);
            pass.dispatch_workgroups(gw_g, gh_g, 1);
            pass.set_pipeline(&self.grain_interp_pl);
            pass.set_bind_group(0, &bg_gi, &[off_t]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // 4. grad_over_sigma(ls, sig) -> v_grad
        {
            let off = push_uni(base_ap);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.filter2_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_ls),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&v_sig),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&v_grad),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.grad_over_sigma_pl);
            pass.set_bind_group(0, &bg, &[off]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // 5. Three multi-scale top-hats + robust_z
        // Scale 0 (k=7):  writes v_th7,  z -> v_z_a
        // Scale 1 (k=15): writes v_th15, z = max(v_z_a, z15) -> v_z_b
        // Scale 2 (k=25): writes v_th25, z = max(v_z_b, z25) -> v_z_a, z25 -> v_z25
        let scales = [
            (sc.odd(7.0) / 2, &v_th7, 0u32, &v_z_b, &v_z_a),
            (sc.odd(15.0) / 2, &v_th15, 1u32, &v_z_a, &v_z_b),
            (sc.odd(25.0) / 2, &v_th25, 2u32, &v_z_b, &v_z_a),
        ];
        for (rad, v_th_out, z_mode, v_z_prev, v_z_dst) in scales {
            let off_max = push_uni(AnalyzeParams {
                radius: rad,
                mode: 0,
                ..base_ap
            });
            let off_min = push_uni(AnalyzeParams {
                radius: rad,
                mode: 1,
                ..base_ap
            });

            // Helper to run closing (dark) or opening (bright) into `dst_view`.
            let run_morph = |enc: &mut wgpu::CommandEncoder,
                             is_dark: bool,
                             dst_view: &wgpu::TextureView,
                             off_diff: u32| {
                let (off_1, off_2) = if is_dark {
                    (off_max, off_min)
                } else {
                    (off_min, off_max)
                };
                let bg1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter1_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&v_ls),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                        },
                    ],
                });
                let bg2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter1_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                        },
                    ],
                });
                let bg3 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter1_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                        },
                    ],
                });
                let bg4 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter1_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                        },
                    ],
                });
                let bg5 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter2_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_b),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&v_ls),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(dst_view),
                        },
                    ],
                });
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.minmax_h_pl);
                pass.set_bind_group(0, &bg1, &[off_1]);
                pass.dispatch_workgroups(gx, gy, 1);
                pass.set_pipeline(&self.minmax_v_pl);
                pass.set_bind_group(0, &bg2, &[off_1]);
                pass.dispatch_workgroups(gx, gy, 1);
                pass.set_pipeline(&self.minmax_v_pl);
                pass.set_bind_group(0, &bg3, &[off_2]);
                pass.dispatch_workgroups(gx, gy, 1);
                pass.set_pipeline(&self.minmax_h_pl);
                pass.set_bind_group(0, &bg4, &[off_2]);
                pass.dispatch_workgroups(gx, gy, 1);
                pass.set_pipeline(&self.tophat_diff_pl);
                pass.set_bind_group(0, &bg5, &[off_diff]);
                pass.dispatch_workgroups(gx, gy, 1);
            };

            if dark && bright {
                let v_dark = &both_tmp.as_ref().unwrap().1;
                run_morph(&mut enc, true, v_dark, off_max);
                run_morph(&mut enc, false, &v_tmp_a, off_min);
                let bg_m = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.filter2_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uni_res.clone(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(v_dark),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&v_tmp_a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(v_th_out),
                        },
                    ],
                });
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.tophat_max_both_pl);
                pass.set_bind_group(0, &bg_m, &[off_max]);
                pass.dispatch_workgroups(gx, gy, 1);
            } else if dark {
                run_morph(&mut enc, true, v_th_out, off_max);
            } else {
                run_morph(&mut enc, false, v_th_out, off_min);
            }

            // tile_stats(v_th_out) -> stats_buf, robust_z_pass -> v_z_dst (+ v_z25)
            let off_ts = push_uni(AnalyzeParams {
                mode: 0,
                tile_step: step_z,
                tile_half: half_z,
                gw: gw_z,
                gh: gh_z,
                ..base_ap
            });
            let off_rz = push_uni(AnalyzeParams {
                mode: z_mode,
                tile_step: step_z,
                tile_half: half_z,
                gw: gw_z,
                gh: gh_z,
                ..base_ap
            });
            let bg_ts = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.tile_stats_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v_th_out),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: stats_buf.as_entire_binding(),
                    },
                ],
            });
            let bg_rz = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.robust_z_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v_th_out),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&v_sig),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(v_z_dst),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: stats_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(v_z_prev),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: wgpu::BindingResource::TextureView(&v_z25),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.tile_stats_pl);
            pass.set_bind_group(0, &bg_ts, &[off_ts]);
            pass.dispatch_workgroups(gw_z, gh_z, 1);
            pass.set_pipeline(&self.robust_z_pl);
            pass.set_bind_group(0, &bg_rz, &[off_rz]);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        // Copy final z (in t_z_a) to staging buffer for readback.
        let unpadded_row = fw * 4;
        let padded_row = unpadded_row.div_ceil(256) * 256;
        let z_readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sd_z_readback"),
            size: u64::from(padded_row) * u64::from(fh),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            t_z_a.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &z_readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(fh),
                },
            },
            wgpu::Extent3d {
                width: fw,
                height: fh,
                depth_or_array_layers: 1,
            },
        );

        // Write all uniform slots and submit the entire analyze front-end in one shot.
        self.ctx.queue.write_buffer(
            &self.uni_buf,
            0,
            &uni_staging[..(slot * self.uni_stride) as usize],
        );
        self.ctx.queue.submit(Some(enc.finish()));

        // Map and read back `z`.
        let Some(z) = read_r32f_buffer(&self.ctx.device, &z_readback, fw, fh, padded_row) else {
            log::warn!("GPU softdust z readback failed; returning empty candidates");
            let empty_z = vec![0.0f32; (fw * fh) as usize];
            let plan = plan_gpu_scoring(&empty_z, fw as usize, fh as usize, dpi);
            return finish_gpu_scoring(plan, empty_z, &[], &[], &[]);
        };

        // Run CPU hysteresis segmentation + geometry planning (~15 ms on 27 MP).
        let plan = plan_gpu_scoring(&z, fw as usize, fh as usize, dpi);
        if plan.comp_indices.is_empty() {
            return finish_gpu_scoring(plan, z, &[], &[], &[]);
        }

        // Sparse GPU gather for the ~1% of pixels needed by component scoring.
        let Some((comp_vals, ring_grad, side_ls)) = self.gather_samples(
            fw,
            fh,
            &v_z25,
            &v_th7,
            &v_th15,
            &v_th25,
            &v_grad,
            &v_ls,
            &plan.comp_indices,
            &plan.ring_indices,
            &plan.side_indices,
        ) else {
            log::warn!("GPU softdust gather readback failed; returning empty candidates");
            let empty_z = vec![0.0f32; (fw * fh) as usize];
            let empty_plan = plan_gpu_scoring(&empty_z, fw as usize, fh as usize, dpi);
            return finish_gpu_scoring(empty_plan, empty_z, &[], &[], &[]);
        };

        finish_gpu_scoring(plan, z, &comp_vals, &ring_grad, &side_ls)
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn gather_samples(
        &self,
        fw: u32,
        fh: u32,
        v_z25: &wgpu::TextureView,
        v_th7: &wgpu::TextureView,
        v_th15: &wgpu::TextureView,
        v_th25: &wgpu::TextureView,
        v_grad: &wgpu::TextureView,
        v_ls: &wgpu::TextureView,
        comp_idx: &[u32],
        ring_idx: &[u32],
        side_idx: &[u32],
    ) -> Option<(Vec<[f32; 4]>, Vec<f32>, Vec<f32>)> {
        let device = &self.ctx.device;
        let uni_size = std::mem::size_of::<AnalyzeParams>();
        let mut uni_staging = vec![0u8; (self.uni_stride * 4) as usize];
        let mut slot: u32 = 0;
        let mut push_uni = |count: u32| -> u32 {
            let ap = AnalyzeParams {
                w: fw,
                h: fh,
                fx0: 0,
                fy0: 0,
                radius: 0,
                mode: 0,
                tile_step: 0,
                tile_half: 0,
                gw: 0,
                gh: 0,
                count,
                _pad: 0,
            };
            let off = slot * self.uni_stride;
            uni_staging[off as usize..off as usize + uni_size]
                .copy_from_slice(bytemuck::bytes_of(&ap));
            slot += 1;
            off
        };
        let uni_res = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.uni_buf,
            offset: 0,
            size: wgpu::BufferSize::new(uni_size as u64),
        });

        let mk_idx_buf = |label, data: &[u32]| {
            let bytes = bytemuck::cast_slice(data);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (bytes.len().max(4)) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if !bytes.is_empty() {
                self.ctx.queue.write_buffer(&buf, 0, bytes);
            }
            buf
        };
        let mk_out_pair = |label, byte_len: usize| {
            let size = (byte_len.max(16)) as u64;
            let gpu = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            (gpu, read)
        };

        let c_idx_buf = mk_idx_buf("sd_g_cidx", comp_idx);
        let r_idx_buf = mk_idx_buf("sd_g_ridx", ring_idx);
        let s_idx_buf = mk_idx_buf("sd_g_sidx", side_idx);
        let (c_out, c_read) = mk_out_pair("sd_g_cout", comp_idx.len() * 16);
        let (r_out, r_read) = mk_out_pair("sd_g_rout", ring_idx.len() * 4);
        let (s_out, s_read) = mk_out_pair("sd_g_sout", side_idx.len() * 4);

        let mut enc = device.create_command_encoder(&Default::default());

        if !comp_idx.is_empty() {
            let off = push_uni(comp_idx.len() as u32);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.gather_comp_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v_z25),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(v_th7),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(v_th15),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: c_idx_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: wgpu::BindingResource::TextureView(v_th25),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: c_out.as_entire_binding(),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.gather_comp_pl);
            pass.set_bind_group(0, &bg, &[off]);
            pass.dispatch_workgroups((comp_idx.len() as u32).div_ceil(256), 1, 1);
            drop(pass);
            enc.copy_buffer_to_buffer(&c_out, 0, &c_read, 0, (comp_idx.len() * 16) as u64);
        }
        if !ring_idx.is_empty() {
            let off = push_uni(ring_idx.len() as u32);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.gather_scalar_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v_grad),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: r_idx_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 12,
                        resource: r_out.as_entire_binding(),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.gather_scalar_pl);
            pass.set_bind_group(0, &bg, &[off]);
            pass.dispatch_workgroups((ring_idx.len() as u32).div_ceil(256), 1, 1);
            drop(pass);
            enc.copy_buffer_to_buffer(&r_out, 0, &r_read, 0, (ring_idx.len() * 4) as u64);
        }
        if !side_idx.is_empty() {
            let off = push_uni(side_idx.len() as u32);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.gather_scalar_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uni_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(v_ls),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: s_idx_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 12,
                        resource: s_out.as_entire_binding(),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.gather_scalar_pl);
            pass.set_bind_group(0, &bg, &[off]);
            pass.dispatch_workgroups((side_idx.len() as u32).div_ceil(256), 1, 1);
            drop(pass);
            enc.copy_buffer_to_buffer(&s_out, 0, &s_read, 0, (side_idx.len() * 4) as u64);
        }

        if slot > 0 {
            self.ctx.queue.write_buffer(
                &self.uni_buf,
                0,
                &uni_staging[..(slot * self.uni_stride) as usize],
            );
        }
        self.ctx.queue.submit(Some(enc.finish()));

        let comp_vals = if comp_idx.is_empty() {
            Vec::new()
        } else {
            read_pod_buffer::<[f32; 4]>(device, &c_read, comp_idx.len())?
        };
        let ring_grad = if ring_idx.is_empty() {
            Vec::new()
        } else {
            read_pod_buffer::<f32>(device, &r_read, ring_idx.len())?
        };
        let side_ls = if side_idx.is_empty() {
            Vec::new()
        } else {
            read_pod_buffer::<f32>(device, &s_read, side_idx.len())?
        };
        Some((comp_vals, ring_grad, side_ls))
    }

    fn ensure_buf<'a>(
        device: &wgpu::Device,
        slot: &'a mut Option<(wgpu::Buffer, usize)>,
        label: &str,
        needed_bytes: usize,
        usage: wgpu::BufferUsages,
    ) -> &'a wgpu::Buffer {
        let need = needed_bytes.max(16);
        let realloc = match slot {
            Some((_, cap)) => *cap < need,
            None => true,
        };
        if realloc {
            let cap = need.next_power_of_two();
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: cap as u64,
                usage,
                mapped_at_creation: false,
            });
            *slot = Some((buf, cap));
        }
        &slot.as_ref().unwrap().0
    }

    /// Encode GPU patch-copy repair (`repair_search` + `repair_apply`) into `enc`.
    ///
    /// Caller must have already copied `src_tex` into `dst_tex` (so clean pixels are
    /// preserved) and uploaded `prep.defect_mask` into `defect_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_repair(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        defect_view: &wgpu::TextureView,
        frame_rect: (u32, u32, u32, u32),
        prep: &PreparedRepair,
    ) {
        if prep.pieces.is_empty() {
            return;
        }
        let (fx0, fy0, fw, fh) = frame_rect;
        let num_pieces = prep.pieces.len().min(65535) as u32;
        let pieces_pod: Vec<PieceDescPod> = prep.pieces[..num_pieces as usize]
            .iter()
            .map(PieceDescPod::from)
            .collect();

        let device = &self.ctx.device;
        let ro_usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;

        let p_bytes = bytemuck::cast_slice(&pieces_pod);
        let p_buf = Self::ensure_buf(
            device,
            &mut self.pieces_buf,
            "sd_pieces",
            p_bytes.len(),
            ro_usage,
        );
        self.ctx.queue.write_buffer(p_buf, 0, p_bytes);

        let r_bytes = bytemuck::cast_slice(&prep.ring_pts);
        let r_buf = Self::ensure_buf(
            device,
            &mut self.ring_pts_buf,
            "sd_ring_pts",
            r_bytes.len(),
            ro_usage,
        );
        if !r_bytes.is_empty() {
            self.ctx.queue.write_buffer(r_buf, 0, r_bytes);
        }

        let f_bytes = bytemuck::cast_slice(&prep.fill_pts);
        let f_buf = Self::ensure_buf(
            device,
            &mut self.fill_pts_buf,
            "sd_fill_pts",
            f_bytes.len(),
            ro_usage,
        );
        if !f_bytes.is_empty() {
            self.ctx.queue.write_buffer(f_buf, 0, f_bytes);
        }

        let b_bytes = bytemuck::cast_slice(&prep.both_pts);
        let b_buf = Self::ensure_buf(
            device,
            &mut self.both_pts_buf,
            "sd_both_pts",
            b_bytes.len(),
            ro_usage,
        );
        if !b_bytes.is_empty() {
            self.ctx.queue.write_buffer(b_buf, 0, b_bytes);
        }

        let res_bytes = (num_pieces as usize) * 32; // sizeof(PieceResult) = 32
        let res_buf = Self::ensure_buf(
            device,
            &mut self.results_buf,
            "sd_results",
            res_bytes,
            wgpu::BufferUsages::STORAGE,
        );

        let rp = RepairParams {
            fx0,
            fy0,
            fw,
            fh,
            num_pieces,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        self.ctx
            .queue
            .write_buffer(&self.repair_uni_buf, 0, bytemuck::bytes_of(&rp));

        let search_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sd_repair_search_bg"),
            layout: &self.repair_search_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.repair_uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(defect_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: p_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: r_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: b_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: res_buf.as_entire_binding(),
                },
            ],
        });
        let apply_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sd_repair_apply_bg"),
            layout: &self.repair_apply_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.repair_uni_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: p_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: f_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: res_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(dst_view),
                },
            ],
        });

        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.repair_search_pl);
        pass.set_bind_group(0, &search_bg, &[]);
        pass.dispatch_workgroups(num_pieces, 1, 1);
        pass.set_pipeline(&self.repair_apply_pl);
        pass.set_bind_group(0, &apply_bg, &[]);
        pass.dispatch_workgroups(num_pieces, 1, 1);
    }
}

fn read_r32f_buffer(
    device: &wgpu::Device,
    buf: &wgpu::Buffer,
    w: u32,
    h: u32,
    padded_row: u32,
) -> Option<Vec<f32>> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    match rx.recv() {
        Ok(Ok(())) => {}
        _ => return None,
    }
    let Ok(data) = slice.get_mapped_range() else {
        buf.unmap();
        return None;
    };
    let mut out = vec![0f32; (w * h) as usize];
    let row_bytes = (w * 4) as usize;
    for y in 0..h as usize {
        let src = &data[y * padded_row as usize..y * padded_row as usize + row_bytes];
        let dst = bytemuck::cast_slice_mut(&mut out[y * w as usize..(y + 1) * w as usize]);
        dst.copy_from_slice(src);
    }
    drop(data);
    buf.unmap();
    Some(out)
}

fn read_pod_buffer<T: Pod>(
    device: &wgpu::Device,
    buf: &wgpu::Buffer,
    len: usize,
) -> Option<Vec<T>> {
    let byte_len = len * std::mem::size_of::<T>();
    let slice = buf.slice(..byte_len as u64);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    match rx.recv() {
        Ok(Ok(())) => {}
        _ => return None,
    }
    let Ok(data) = slice.get_mapped_range() else {
        buf.unmap();
        return None;
    };
    let out: Vec<T> = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    buf.unmap();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_offsets_respect_every_device_alignment() {
        for alignment in [16, 32, 64, 128, 256] {
            let stride = uniform_stride(alignment);
            assert_eq!(stride % alignment, 0, "alignment {alignment}");
            assert!(stride as usize >= std::mem::size_of::<AnalyzeParams>());
        }
    }
}
