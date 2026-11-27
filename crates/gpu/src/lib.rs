//! Cross-platform `wgpu` compute pipeline for ScannerCraft (Phase 1).
//!
//! Runs fused tone/color and Software Dust Mark-mode overlay compute shaders directly on
//! uploaded 16-bit scan textures, writing `Rgba8Unorm` output textures that `egui-wgpu`
//! displays with zero CPU readback.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use imgproc::Image16;
use imgproc::geometry::Rotation;
use pipeline::chain::{Chain, ToneInput};

/// Shared `wgpu` device and queue (either borrowed from `eframe` or created headless for tests).
#[derive(Clone)]
pub struct GpuContext {
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
}

impl GpuContext {
    /// Wrap an existing `wgpu` device and queue (e.g. from `eframe::CreationContext::wgpu_render_state`).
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
struct ToneParams {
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
    exposure_gain: f32,
    blacks: f32,
    whites: f32,
    contrast: f32,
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
}

/// Returns true if `chain` can be executed by the Phase 1 GPU preview fast path.
pub fn supports_chain(chain: &Chain) -> bool {
    if chain.scale_to.is_some()
        || chain.multi_exposure.is_some()
        || chain.film_color.is_some()
        || chain.dust.is_some()
        || chain.cms_in.is_some()
        || chain.color_to_gray.is_some()
        || chain.gamma_correction.is_some()
        || chain.shadows.is_some()
        || !chain.selective.is_empty()
        || !chain.selective_regions.is_empty()
        || chain.sharpen.is_some()
        || chain.grain.is_some()
        || !chain.clone_stamps.is_empty()
        || chain.cms_out.is_some()
        || chain.final_size.is_some()
    {
        return false;
    }
    if let Some(sd) = &chain.soft_dust
        && sd.mode != imgproc::softdust::Mode::Mark
    {
        return false;
    }
    if let Some(b) = &chain.basic
        && (b.shadows != 0.0 || b.highlights != 0.0)
    {
        return false;
    }
    if let Some(sat) = &chain.saturation
        && sat.amount != 0.0
        && sat.amount != 1.0
    {
        return false;
    }
    true
}

/// Pack three 65536-entry `u16` LUTs into `98304` `u32` words (2 `u16` per `u32`).
fn pack_lut3(tables: &[Vec<u16>; 3]) -> Vec<u32> {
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

fn orient_dims(w: u32, h: u32, r: &Rotation) -> (u32, u32) {
    let turns = r.quarter_turns.rem_euclid(4) as u32;
    if turns % 2 == 1 { (h, w) } else { (w, h) }
}

/// GPU-accelerated preview renderer holding compiled WGSL pipelines and cached GPU textures.
pub struct GpuPreview {
    ctx: GpuContext,
    tone_pipeline: wgpu::ComputePipeline,
    tone_bgl: wgpu::BindGroupLayout,
    dilate_h_pipeline: wgpu::ComputePipeline,
    dilate_h_bgl: wgpu::BindGroupLayout,
    composite_v_pipeline: wgpu::ComputePipeline,
    composite_v_bgl: wgpu::BindGroupLayout,

    tone_uniform: wgpu::Buffer,
    mark_uniform: wgpu::Buffer,
    base_lut_buf: wgpu::Buffer,
    frame_tone_lut_buf: wgpu::Buffer,
    frame_grad_lut_buf: wgpu::Buffer,

    raw_key: Option<(usize, u32, u32)>,
    raw_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    dst_dims: Option<(u32, u32)>,
    working_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    display_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    before_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    before_working_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    mask_dims: Option<(u32, u32)>,
    mask_tex: Option<(wgpu::Texture, wgpu::TextureView)>,
    horiz_tex: Option<(wgpu::Texture, wgpu::TextureView)>,

    last_tone_key: Option<String>,
    last_before_key: Option<String>,
}

impl GpuPreview {
    pub fn new(ctx: GpuContext) -> Self {
        let device = &ctx.device;

        let tone_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tone_color.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/tone_color.wgsl").into()),
        });
        let mark_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mark_overlay.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mark_overlay.wgsl").into()),
        });

        let tone_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tone_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_ro(2),
                bgl_storage_ro(3),
                bgl_storage_ro(4),
                bgl_storage_tex(5, wgpu::TextureFormat::Rgba16Uint),
                bgl_storage_tex(6, wgpu::TextureFormat::Rgba8Unorm),
            ],
        });
        let tone_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tone_pl"),
            bind_group_layouts: &[Some(&tone_bgl)],
            immediate_size: 0,
        });
        let tone_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tone_color"),
            layout: Some(&tone_pl),
            module: &tone_shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let dilate_h_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dilate_h_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_tex_u32(1),
                bgl_storage_tex(2, wgpu::TextureFormat::R32Uint),
            ],
        });
        let dilate_h_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("dilate_h_pl"),
            bind_group_layouts: &[Some(&dilate_h_bgl)],
            immediate_size: 0,
        });
        let dilate_h_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("dilate_h"),
            layout: Some(&dilate_h_pl),
            module: &mark_shader,
            entry_point: Some("dilate_h"),
            compilation_options: Default::default(),
            cache: None,
        });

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
        let composite_v_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite_v_pl"),
            bind_group_layouts: &[Some(&composite_v_bgl)],
            immediate_size: 0,
        });
        let composite_v_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("composite_v"),
                layout: Some(&composite_v_pl),
                module: &mark_shader,
                entry_point: Some("composite_v"),
                compilation_options: Default::default(),
                cache: None,
            });

        let tone_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tone_uniform"),
            size: std::mem::size_of::<ToneParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mark_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mark_uniform"),
            size: std::mem::size_of::<MarkParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lut_bytes = (3 * 32768 * std::mem::size_of::<u32>()) as u64;
        let mk_lut = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: lut_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };

        let base_lut_buf = mk_lut("base_lut");
        let frame_tone_lut_buf = mk_lut("frame_tone_lut");
        let frame_grad_lut_buf = mk_lut("frame_grad_lut");

        Self {
            ctx,
            tone_pipeline,
            tone_bgl,
            dilate_h_pipeline,
            dilate_h_bgl,
            composite_v_pipeline,
            composite_v_bgl,
            tone_uniform,
            mark_uniform,
            base_lut_buf,
            frame_tone_lut_buf,
            frame_grad_lut_buf,
            raw_key: None,
            raw_tex: None,
            dst_dims: None,
            working_tex: None,
            display_tex: None,
            before_tex: None,
            before_working_tex: None,
            mask_dims: None,
            mask_tex: None,
            horiz_tex: None,
            last_tone_key: None,
            last_before_key: None,
        }
    }

    /// Maximum supported 2D texture dimension on this GPU device.
    pub fn max_texture_dim(&self) -> u32 {
        self.ctx.device.limits().max_texture_dimension_2d
    }

    /// Upload `raw` (3-channel or 1-channel `Image16`) to GPU `Rgba16Uint` if changed.
    fn ensure_raw(&mut self, raw: &Arc<Image16>) {
        let key = (Arc::as_ptr(raw) as usize, raw.width(), raw.height());
        if self.raw_key == Some(key) {
            return;
        }
        let (w, h) = (raw.width(), raw.height());
        let ch = raw.channels() as usize;
        let mut rgba = vec![0u16; (w * h * 4) as usize];
        let src = raw.data();
        if ch == 3 {
            for (dst, px) in rgba
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<3>().0)
            {
                dst[0] = px[0];
                dst[1] = px[1];
                dst[2] = px[2];
                dst[3] = u16::MAX;
            }
        } else {
            for (dst, &v) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(src.iter()) {
                dst[0] = v;
                dst[1] = v;
                dst[2] = v;
                dst[3] = u16::MAX;
            }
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
        self.last_tone_key = None;
        self.last_before_key = None;
    }

    /// Ensure output textures match `(dst_w, dst_h)`. Returns `true` if textures were recreated
    /// (caller must re-register `egui_wgpu` native textures).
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
        self.working_tex = Some(mk(
            "working_tex",
            wgpu::TextureFormat::Rgba16Uint,
            wgpu::TextureUsages::COPY_SRC,
        ));
        self.display_tex = Some(mk(
            "display_tex",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_SRC,
        ));
        self.before_working_tex = Some(mk(
            "before_working_tex",
            wgpu::TextureFormat::Rgba16Uint,
            wgpu::TextureUsages::empty(),
        ));
        self.before_tex = Some(mk(
            "before_tex",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_SRC,
        ));
        self.dst_dims = Some((dst_w, dst_h));
        self.last_tone_key = None;
        self.last_before_key = None;
        true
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

    /// Render a single-frame preview on GPU.
    ///
    /// Returns `(recreated_outputs, dst_w, dst_h)`:
    /// - `recreated_outputs`: true if `display_view()` / `before_view()` were reallocated.
    /// - `auto_gradation`: pre-folded gradation (with `auto_tone` already applied, e.g. from `ui_proxy`).
    /// - `mark_mask`: optional `(mask_bytes, extension, dpi)` for Software Dust Mark mode.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        raw: &Arc<Image16>,
        base: &Chain,
        frame_rect: (u32, u32, u32, u32),
        frame_chain: &Chain,
        auto_gradation: Option<&imgproc::tone::gradation::Gradation>,
        rotation: &Rotation,
        mark_mask: Option<(&[u8], u8, u32)>,
    ) -> (bool, u32, u32) {
        let (src_w, src_h) = (raw.width(), raw.height());
        let (dst_w, dst_h) = orient_dims(src_w, src_h, rotation);
        let turns = rotation.quarter_turns.rem_euclid(4) as u32;
        let flip_h = u32::from(rotation.flip_h);
        let flip_v = u32::from(rotation.flip_v);

        self.ensure_raw(raw);
        let recreated = self.ensure_outputs(dst_w, dst_h);

        let raw_ptr = Arc::as_ptr(raw) as usize;
        let before_key = format!("{raw_ptr:x}|{:?}|{:?}", base.tone_input, rotation);
        let need_before = self.last_before_key.as_deref() != Some(before_key.as_str());

        let (fx0, fy0, fw, fh) = frame_rect;
        let fx1 = (fx0 + fw).min(src_w);
        let fy1 = (fy0 + fh).min(src_h);

        let grad_opt = auto_gradation.or(frame_chain.gradation.as_ref());
        let basic_opt = frame_chain.basic.filter(|b| !b.is_identity());
        let desat = frame_chain
            .saturation
            .as_ref()
            .is_some_and(|s| s.amount == 0.0);

        let tone_key = format!(
            "{raw_ptr:x}|{frame_rect:?}|{:?}|{:?}|{:?}|{:?}|{desat}|{:?}",
            base.tone_input, frame_chain.tone_input, grad_opt, basic_opt, rotation
        );
        let need_tone = self.last_tone_key.as_deref() != Some(tone_key.as_str());

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gpu_preview"),
            });

        if need_before {
            let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
            self.ctx
                .queue
                .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&base_lut));
            let bparams = ToneParams {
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
                flags: 8, // base_only
                exposure_gain: 1.0,
                blacks: 0.0,
                whites: 0.0,
                contrast: 0.0,
            };
            self.ctx
                .queue
                .write_buffer(&self.tone_uniform, 0, bytemuck::bytes_of(&bparams));
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("before_bg"),
                    layout: &self.tone_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.tone_uniform.as_entire_binding(),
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
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_working_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.before_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.tone_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            drop(pass);
            // Submit `before` pass first so `tone_uniform` can be reused cleanly for main pass.
            self.ctx.queue.submit(Some(encoder.finish()));
            encoder = self
                .ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("gpu_preview_main"),
                });
            self.last_before_key = Some(before_key);
        }

        if need_tone {
            let base_lut = pack_lut3(&tone_input_lut3(&base.tone_input));
            let ft_lut = pack_lut3(&tone_input_lut3(&frame_chain.tone_input));
            self.ctx
                .queue
                .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&base_lut));
            self.ctx
                .queue
                .write_buffer(&self.frame_tone_lut_buf, 0, bytemuck::cast_slice(&ft_lut));

            let mut flags = 0u32;
            if let Some(g) = grad_opt {
                flags |= 1;
                let fg_lut = pack_lut3(&gradation_lut3(g));
                self.ctx.queue.write_buffer(
                    &self.frame_grad_lut_buf,
                    0,
                    bytemuck::cast_slice(&fg_lut),
                );
            }
            let (exposure_gain, blacks, whites, contrast) = if let Some(b) = basic_opt {
                flags |= 2;
                (
                    2f32.powf(b.exposure.clamp(-5.0, 5.0)),
                    b.blacks / 100.0,
                    b.whites / 100.0,
                    b.contrast / 100.0,
                )
            } else {
                (1.0, 0.0, 0.0, 0.0)
            };
            if desat {
                flags |= 4;
            }

            let tparams = ToneParams {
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
                exposure_gain,
                blacks,
                whites,
                contrast,
            };
            self.ctx
                .queue
                .write_buffer(&self.tone_uniform, 0, bytemuck::bytes_of(&tparams));

            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tone_bg"),
                    layout: &self.tone_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.tone_uniform.as_entire_binding(),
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
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_tex.as_ref().unwrap().1,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(
                                &self.display_tex.as_ref().unwrap().1,
                            ),
                        },
                    ],
                });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.tone_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
            drop(pass);
            self.last_tone_key = Some(tone_key);
        }

        if let Some((mask, extension, dpi)) = mark_mask
            && mask.len() == (fw * fh) as usize
            && fw > 0
            && fh > 0
        {
            self.ensure_mask_textures(fw, fh);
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
            };
            self.ctx
                .queue
                .write_buffer(&self.mark_uniform, 0, bytemuck::bytes_of(&mparams));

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
                let mut pass = encoder.begin_compute_pass(&Default::default());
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
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_tex.as_ref().unwrap().1,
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
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.composite_v_pipeline);
            pass.set_bind_group(0, &cbg, &[]);
            pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
        } else if !need_tone {
            // Mark mode was just turned off while tone didn't change: re-composite cleanly
            // from `working_tex` with no mask by running `composite_v` with empty frame rect.
            self.ensure_mask_textures(1, 1);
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
                            resource: wgpu::BindingResource::TextureView(
                                &self.working_tex.as_ref().unwrap().1,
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
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.composite_v_pipeline);
            pass.set_bind_group(0, &cbg, &[]);
            pass.dispatch_workgroups(src_w.div_ceil(16), src_h.div_ceil(16), 1);
        }

        self.ctx.queue.submit(Some(encoder.finish()));
        (recreated, dst_w, dst_h)
    }

    pub fn display_view(&self) -> Option<&wgpu::TextureView> {
        self.display_tex.as_ref().map(|(_, v)| v)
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
        let mut enc = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback_enc"),
            });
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

fn bgl_uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

fn bgl_storage_ro(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

fn bgl_tex_u32(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

fn bgl_storage_tex(binding: u32, format: wgpu::TextureFormat) -> wgpu::BindGroupLayoutEntry {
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

    #[test]
    fn gpu_tone_and_gradation_matches_cpu() {
        let Some(ctx) = GpuContext::new_headless() else {
            return;
        };
        let (w, h) = (64u32, 48u32);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.push(((x * 1024) % 65536) as u16);
                data.push(((y * 1365) % 65536) as u16);
                data.push((((x + y) * 512) % 65536) as u16);
            }
        }
        let raw = Arc::new(Image16::from_vec(w, h, 3, data).unwrap());
        let mut g = imgproc::tone::gradation::Gradation::default();
        g.channels[0].midtone = -0.25;
        g.channels[1].black_limit = 0.05;
        g.channels[2].white_limit = 0.92;
        let basic = imgproc::basic::BasicTone {
            exposure: 0.4,
            contrast: 20.0,
            whites: 15.0,
            blacks: -10.0,
            ..Default::default()
        };
        let base = Chain {
            tone_input: ToneInput::Gamma {
                gamma_in: 1.0,
                gamma_out: 2.2,
            },
            ..Default::default()
        };
        let frame_chain = Chain {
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
            &base,
            (0, 0, w, h),
            &frame_chain,
            Some(&g),
            &Rotation::default(),
            None,
        );
        let (gw, gh, rgba) = gpu.readback_display_rgba8().unwrap();
        assert_eq!((gw, gh), (w, h));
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
            "GPU tone/color differed from CPU by {max_diff} (8-bit)"
        );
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
            &base,
            (0, 0, w, h),
            &base,
            None,
            &Rotation::default(),
            Some((&mask, 3, 2400)),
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
        let mut frame_chain = base.clone();
        frame_chain.basic = Some(imgproc::basic::BasicTone {
            exposure: 0.3,
            contrast: 15.0,
            ..Default::default()
        });

        let t0 = Instant::now();
        gpu.render_frame(
            &raw,
            &base,
            (0, 0, w, h),
            &frame_chain,
            None,
            &Rotation::default(),
            None,
        );
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        println!(
            "[GPU] Cold upload + tone_color (27.1 MP): {:.1?}",
            t0.elapsed()
        );

        // Warm slider drag (Exposure 0.3 -> 0.6)
        frame_chain.basic.as_mut().unwrap().exposure = 0.6;
        let t1 = Instant::now();
        gpu.render_frame(
            &raw,
            &base,
            (0, 0, w, h),
            &frame_chain,
            None,
            &Rotation::default(),
            None,
        );
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        println!(
            "[GPU] Warm tone_color slider drag (27.1 MP): {:.1?}",
            t1.elapsed()
        );

        // Warm Mark-mode overlay (Extension 6 @ 2400 ppi -> grow=9)
        let mut mask = vec![0u8; (w * h) as usize];
        for i in (0..mask.len()).step_by(300) {
            mask[i] = 2;
        }
        let t2 = Instant::now();
        gpu.render_frame(
            &raw,
            &base,
            (0, 0, w, h),
            &frame_chain,
            None,
            &Rotation::default(),
            Some((&mask, 6, 2400)),
        );
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        println!(
            "[GPU] Warm Mark overlay ext=6 (27.1 MP): {:.1?}",
            t2.elapsed()
        );
    }
}
