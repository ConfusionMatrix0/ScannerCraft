// GPU front-end for Software Dust `analyze()` (soft-dust spec §4f).
//
// Computes `log_luma`, `ls`, `sig_grain`, multi-scale `top_hat` (k = 7, 15, 25 at 1600 ppi),
// per-tile robust z-scores (`z`, `z25`), `grad_z`, and sparse gathers for component scoring.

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

@group(0) @binding(0) var<uniform> p: AnalyzeParams;
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
@group(0) @binding(2) var src_f32: texture_2d<f32>;
@group(0) @binding(3) var src2_f32: texture_2d<f32>;
@group(0) @binding(4) var dst_f32: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var<storage, read_write> stats_rw: array<vec2<f32>>;
@group(0) @binding(6) var<storage, read> stats_ro: array<vec2<f32>>;
@group(0) @binding(7) var prev_z_tex: texture_2d<f32>;
@group(0) @binding(8) var dst_z25_tex: texture_storage_2d<r32float, write>;
@group(0) @binding(9) var<storage, read> gather_idx: array<u32>;
@group(0) @binding(10) var g_tex3: texture_2d<f32>;
@group(0) @binding(11) var<storage, read_write> out_vec4: array<vec4<f32>>;
@group(0) @binding(12) var<storage, read_write> out_scalar: array<f32>;

@compute @workgroup_size(16, 16, 1)
fn log_luma(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let rgb = textureLoad(raw_tex, vec2<i32>(i32(p.fx0 + gid.x), i32(p.fy0 + gid.y)), 0);
    let y = (f32(rgb.r) + f32(rgb.g) + f32(rgb.b)) * (1.0 / 3.0);
    textureStore(dst_f32, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(log2(y + 1.0), 0.0, 0.0, 0.0));
}

// ---- 1D separable filters (smooth_h/v, minmax_h/v) ----

@compute @workgroup_size(16, 16, 1)
fn smooth_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let mx = i32(p.w) - 1;
    var out: f32;
    if (p.mode == 0u) {
        let l = textureLoad(src_f32, vec2<i32>(max(x - 1, 0), y), 0).r;
        let c = textureLoad(src_f32, vec2<i32>(x, y), 0).r;
        let r = textureLoad(src_f32, vec2<i32>(min(x + 1, mx), y), 0).r;
        out = 0.25 * l + 0.5 * c + 0.25 * r;
    } else {
        let rad = i32(p.radius);
        var acc: f32 = 0.0;
        for (var d: i32 = -rad; d <= rad; d = d + 1) {
            acc += textureLoad(src_f32, vec2<i32>(clamp(x + d, 0, mx), y), 0).r;
        }
        out = acc / f32(2 * rad + 1);
    }
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(out, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn smooth_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let my = i32(p.h) - 1;
    var out: f32;
    if (p.mode == 0u) {
        let u = textureLoad(src_f32, vec2<i32>(x, max(y - 1, 0)), 0).r;
        let c = textureLoad(src_f32, vec2<i32>(x, y), 0).r;
        let d = textureLoad(src_f32, vec2<i32>(x, min(y + 1, my)), 0).r;
        out = 0.25 * u + 0.5 * c + 0.25 * d;
    } else {
        let rad = i32(p.radius);
        var acc: f32 = 0.0;
        for (var d: i32 = -rad; d <= rad; d = d + 1) {
            acc += textureLoad(src_f32, vec2<i32>(x, clamp(y + d, 0, my)), 0).r;
        }
        out = acc / f32(2 * rad + 1);
    }
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(out, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn minmax_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let mx = i32(p.w) - 1;
    let rad = i32(p.radius);
    var v = textureLoad(src_f32, vec2<i32>(clamp(x - rad, 0, mx), y), 0).r;
    if (p.mode == 0u) {
        for (var d: i32 = -rad + 1; d <= rad; d = d + 1) {
            v = max(v, textureLoad(src_f32, vec2<i32>(clamp(x + d, 0, mx), y), 0).r);
        }
    } else {
        for (var d: i32 = -rad + 1; d <= rad; d = d + 1) {
            v = min(v, textureLoad(src_f32, vec2<i32>(clamp(x + d, 0, mx), y), 0).r);
        }
    }
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(v, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn minmax_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let my = i32(p.h) - 1;
    let rad = i32(p.radius);
    var v = textureLoad(src_f32, vec2<i32>(x, clamp(y - rad, 0, my)), 0).r;
    if (p.mode == 0u) {
        for (var d: i32 = -rad + 1; d <= rad; d = d + 1) {
            v = max(v, textureLoad(src_f32, vec2<i32>(x, clamp(y + d, 0, my)), 0).r);
        }
    } else {
        for (var d: i32 = -rad + 1; d <= rad; d = d + 1) {
            v = min(v, textureLoad(src_f32, vec2<i32>(x, clamp(y + d, 0, my)), 0).r);
        }
    }
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(v, 0.0, 0.0, 0.0));
}

// ---- 2-input passes: box_v_abs_diff, tophat_diff, tophat_max_both, grad_over_sigma ----

@compute @workgroup_size(16, 16, 1)
fn box_v_abs_diff(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let my = i32(p.h) - 1;
    let rad = i32(p.radius);
    var acc: f32 = 0.0;
    for (var d: i32 = -rad; d <= rad; d = d + 1) {
        acc += textureLoad(src_f32, vec2<i32>(x, clamp(y + d, 0, my)), 0).r;
    }
    let mean = acc / f32(2 * rad + 1);
    let ls = textureLoad(src2_f32, vec2<i32>(x, y), 0).r;
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(abs(ls - mean), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn tophat_diff(@builtin(global_invocation_id) gid: vec3<u32>) {
    // src_f32 = closing (mode 0) or opening (mode 1), src2_f32 = ls
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let xy = vec2<i32>(i32(gid.x), i32(gid.y));
    let m = textureLoad(src_f32, xy, 0).r;
    let ls = textureLoad(src2_f32, xy, 0).r;
    var diff: f32;
    if (p.mode == 0u) {
        diff = max(0.0, m - ls);
    } else {
        diff = max(0.0, ls - m);
    }
    textureStore(dst_f32, xy, vec4<f32>(diff, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn tophat_max_both(@builtin(global_invocation_id) gid: vec3<u32>) {
    // src_f32 = th_dark, src2_f32 = th_bright -> dst_f32 = max(dark, bright)
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let xy = vec2<i32>(i32(gid.x), i32(gid.y));
    let a = textureLoad(src_f32, xy, 0).r;
    let b = textureLoad(src2_f32, xy, 0).r;
    textureStore(dst_f32, xy, vec4<f32>(max(a, b), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn grad_over_sigma(@builtin(global_invocation_id) gid: vec3<u32>) {
    // src_f32 = ls, src2_f32 = sig_grain
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let c = textureLoad(src_f32, vec2<i32>(x, y), 0).r;
    let lx = textureLoad(src_f32, vec2<i32>(max(x - 1, 0), y), 0).r;
    let uy = textureLoad(src_f32, vec2<i32>(x, max(y - 1, 0)), 0).r;
    let gx = c - lx;
    let gy = c - uy;
    let sig = textureLoad(src2_f32, vec2<i32>(x, y), 0).r;
    let gz = sqrt(gx * gx + gy * gy) / sig;
    textureStore(dst_f32, vec2<i32>(x, y), vec4<f32>(gz, 0.0, 0.0, 0.0));
}

// ---- Per-tile log-warped 1024-bin histogram quantile (med, p84) ----

var<workgroup> hist: array<atomic<u32>, 1024>;
var<workgroup> s_min: array<f32, 256>;
var<workgroup> s_max: array<f32, 256>;

fn warp_u(v: f32) -> f32 {
    return log2(1.0 + max(v, 0.0) * 2048.0);
}

fn unwarp_u(u: f32) -> f32 {
    return (exp2(u) - 1.0) * (1.0 / 2048.0);
}

@compute @workgroup_size(256, 1, 1)
fn tile_stats(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let gx = wid.x;
    let gy = wid.y;
    if (gx >= p.gw || gy >= p.gh) {
        return;
    }
    let tid = lid.x;

    let cx = i32(gx * p.tile_step);
    let cy = i32(gy * p.tile_step);
    let half = i32(p.tile_half);
    let x0 = max(cx - half, 0);
    let x1 = min(cx + half, i32(p.w));
    let y0 = max(cy - half, 0);
    let y1 = min(cy + half, i32(p.h));
    let tw = max(x1 - x0, 0);
    let th = max(y1 - y0, 0);
    let n = u32(tw * th);

    // Clear 1024-bin histogram (4 bins per thread).
    atomicStore(&hist[tid], 0u);
    atomicStore(&hist[tid + 256u], 0u);
    atomicStore(&hist[tid + 512u], 0u);
    atomicStore(&hist[tid + 768u], 0u);

    if (n == 0u) {
        workgroupBarrier();
        if (tid == 0u) {
            if (p.mode == 1u) {
                stats_rw[gy * p.gw + gx] = vec2<f32>(1e-4, 0.0);
            } else {
                stats_rw[gy * p.gw + gx] = vec2<f32>(0.0, 0.0);
            }
        }
        return;
    }

    // Pass 1: find tile [u_min, u_max] in log-warped space.
    var lmin: f32 = 1e30;
    var lmax: f32 = 0.0;
    let tw_u = u32(tw);
    for (var idx: u32 = tid; idx < n; idx = idx + 256u) {
        let lx = i32(idx % tw_u);
        let ly = i32(idx / tw_u);
        let u = warp_u(textureLoad(src_f32, vec2<i32>(x0 + lx, y0 + ly), 0).r);
        lmin = min(lmin, u);
        lmax = max(lmax, u);
    }
    s_min[tid] = lmin;
    s_max[tid] = lmax;
    workgroupBarrier();

    for (var s: u32 = 128u; s > 0u; s = s >> 1u) {
        if (tid < s) {
            s_min[tid] = min(s_min[tid], s_min[tid + s]);
            s_max[tid] = max(s_max[tid], s_max[tid + s]);
        }
        workgroupBarrier();
    }

    let umin = s_min[0];
    let umax = s_max[0];
    let span = umax - umin;
    if (span <= 1e-7) {
        if (tid == 0u) {
            let v = unwarp_u(umin);
            if (p.mode == 1u) {
                stats_rw[gy * p.gw + gx] = vec2<f32>(max(1.4826 * v, 1e-4), 0.0);
            } else {
                stats_rw[gy * p.gw + gx] = vec2<f32>(v, v);
            }
        }
        return;
    }

    // Pass 2: bin into 1024 bins.
    let inv_span = 1023.0 / span;
    for (var idx: u32 = tid; idx < n; idx = idx + 256u) {
        let lx = i32(idx % tw_u);
        let ly = i32(idx / tw_u);
        let u = warp_u(textureLoad(src_f32, vec2<i32>(x0 + lx, y0 + ly), 0).r);
        let b = min(u32((u - umin) * inv_span), 1023u);
        atomicAdd(&hist[b], 1u);
    }
    workgroupBarrier();

    // Thread 0 extracts k50 and k84 with sub-bin interpolation.
    if (tid == 0u) {
        let k50 = u32(round(f32(n - 1u) * 0.5));
        let k84 = u32(round(f32(n - 1u) * 0.84));
        var acc: u32 = 0u;
        var u50: f32 = umin;
        var u84: f32 = umax;
        var got50: bool = false;
        var got84: bool = false;
        let bin_w = span * (1.0 / 1023.0);
        for (var b: u32 = 0u; b < 1024u; b = b + 1u) {
            let c = atomicLoad(&hist[b]);
            let next_acc = acc + c;
            if (!got50 && next_acc > k50) {
                let frac = select(0.5, (f32(k50 - acc) + 0.5) / f32(c), c > 0u);
                u50 = umin + (f32(b) + frac - 0.5) * bin_w;
                got50 = true;
            }
            if (!got84 && next_acc > k84) {
                let frac = select(0.5, (f32(k84 - acc) + 0.5) / f32(c), c > 0u);
                u84 = umin + (f32(b) + frac - 0.5) * bin_w;
                got84 = true;
                break;
            }
            acc = next_acc;
        }
        let v50 = unwarp_u(clamp(u50, umin, umax));
        let v84 = unwarp_u(clamp(u84, umin, umax));
        if (p.mode == 1u) {
            stats_rw[gy * p.gw + gx] = vec2<f32>(max(1.4826 * v50, 1e-4), 0.0);
        } else {
            stats_rw[gy * p.gw + gx] = vec2<f32>(v50, max(v84, v50));
        }
    }
}

// ---- Bilinear interpolation of grain sigma ----

fn sample_stats(x: u32, y: u32) -> vec2<f32> {
    let step = p.tile_step;
    let gx = min(x / step, p.gw - 2u);
    let gy = min(y / step, p.gh - 2u);
    let fx = clamp(f32(x - gx * step) / f32(step), 0.0, 1.0);
    let fy = clamp(f32(y - gy * step) / f32(step), 0.0, 1.0);
    let fx0 = 1.0 - fx;
    let fy0 = 1.0 - fy;
    let r0 = gy * p.gw;
    let r1 = (gy + 1u) * p.gw;
    let s00 = stats_ro[r0 + gx];
    let s10 = stats_ro[r0 + gx + 1u];
    let s01 = stats_ro[r1 + gx];
    let s11 = stats_ro[r1 + gx + 1u];
    return fy0 * (fx0 * s00 + fx * s10) + fy * (fx0 * s01 + fx * s11);
}

@compute @workgroup_size(16, 16, 1)
fn grain_interp(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let s = max(sample_stats(gid.x, gid.y).x, 1e-4);
    textureStore(dst_f32, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(s, 0.0, 0.0, 0.0));
}

// ---- robust_z_pass (src_f32 = th, src2_f32 = sig_grain, prev_z_tex, dst_f32 = z, dst_z25_tex = z25) ----

@compute @workgroup_size(16, 16, 1)
fn robust_z_pass(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.w || gid.y >= p.h) {
        return;
    }
    let xy = vec2<i32>(i32(gid.x), i32(gid.y));
    let st = sample_stats(gid.x, gid.y);
    let med = st.x;
    let p84 = st.y;
    let th = textureLoad(src_f32, xy, 0).r;
    let sf = textureLoad(src2_f32, xy, 0).r;
    let spread = max(p84 - med, sf);
    let zc = max((th - med) / spread, 0.0);
    var zm = zc;
    if (p.mode != 0u) {
        zm = max(zm, textureLoad(prev_z_tex, xy, 0).r);
    }
    textureStore(dst_f32, xy, vec4<f32>(zm, 0.0, 0.0, 0.0));
    if (p.mode == 2u) {
        textureStore(dst_z25_tex, xy, vec4<f32>(zc, 0.0, 0.0, 0.0));
    }
}

// ---- Sparse gather shaders for component scoring ----
// gather_comp: src_f32 = z25, src2_f32 = th7, prev_z_tex = th15, g_tex3 = th25
@compute @workgroup_size(256, 1, 1)
fn gather_comp(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= p.count) {
        return;
    }
    let lin = gather_idx[i];
    let xy = vec2<i32>(i32(lin % p.w), i32(lin / p.w));
    let v0 = textureLoad(src_f32, xy, 0).r;
    let v1 = textureLoad(src2_f32, xy, 0).r;
    let v2 = textureLoad(prev_z_tex, xy, 0).r;
    let v3 = textureLoad(g_tex3, xy, 0).r;
    out_vec4[i] = vec4<f32>(v0, v1, v2, v3);
}

@compute @workgroup_size(256, 1, 1)
fn gather_scalar(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= p.count) {
        return;
    }
    let lin = gather_idx[i];
    let xy = vec2<i32>(i32(lin % p.w), i32(lin / p.w));
    out_scalar[i] = textureLoad(src_f32, xy, 0).r;
}
