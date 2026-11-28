// Phase 2 detail filters on GPU: Unsharp Masking (USM) and Classic Grain Reduction.
//
// Operates in display orientation on `working_in` (Rgba16Uint) and writes `working_out`
// (Rgba16Uint) + `display_out` (Rgba8Unorm).

struct DetailParams {
    w: u32,
    h: u32,
    // Active frame rect in display orientation
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    kernel_len: u32,
    mm_radius: u32,
    // mode: 0 = USM, 1 = Grain
    mode: u32,
    // flags: bit 0 = frame_only (multi-frame: skip writes outside [fx0..fx1, fy0..fy1))
    //        bit 1 = has_threshold (USM: read dmin/dmax from range_ro)
    flags: u32,
    _pad1: u32,
    _pad2: u32,
    // USM: p0 = power, p1 = highlight, p2 = shadow, p3 = dark_lvl, p4 = threshold (0..1), p5 = a (power/5*limit), p6 = limit
    // Grain: p0 = k_over_3, p1 = t_lvl, p2 = d_lvl
    p0: f32,
    p1: f32,
    p2: f32,
    p3: f32,
    p4: f32,
    p5: f32,
    p6: f32,
    _pad4: f32,
    obb_c: vec4<f32>, // [cx, cy, hx, hy] in display pixels
    obb_r: vec4<f32>, // [cos_a, sin_a, has_obb, 0.0]
}

fn in_obb_detail(x: u32, y: u32, obb_c: vec4<f32>, obb_r: vec4<f32>) -> bool {
    if (obb_r.z < 0.5) {
        return true;
    }
    let dx = f32(x) + 0.5 - obb_c.x;
    let dy = f32(y) + 0.5 - obb_c.y;
    let u = dx * obb_r.x + dy * obb_r.y;
    let v = -dx * obb_r.y + dy * obb_r.x;
    return abs(u) <= obb_c.z && abs(v) <= obb_c.w;
}

@group(0) @binding(0) var<uniform> dp: DetailParams;
@group(0) @binding(1) var<storage, read> kernel: array<f32>;
@group(0) @binding(2) var img_in: texture_2d<u32>;
@group(0) @binding(3) var blur_tmp_in: texture_2d<f32>;
@group(0) @binding(4) var blur_out: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var mm_tmp_in: texture_2d<f32>;
@group(0) @binding(6) var mm_out: texture_storage_2d<rgba32float, write>;

fn luma_u16(px: vec4<u32>) -> f32 {
    let y = 0.299 * f32(px.r) + 0.587 * f32(px.g) + 0.114 * f32(px.b);
    return clamp(floor(y + 0.5), 0.0, 65535.0);
}

@compute @workgroup_size(16, 16, 1)
fn detail_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= dp.w || y >= dp.h) {
        return;
    }
    let r = i32(dp.kernel_len / 2u);
    let x_lo = select(0, i32(dp.fx0), (dp.flags & 1u) != 0u && dp.fx1 > dp.fx0);
    let x_hi = select(i32(dp.w) - 1, i32(dp.fx1) - 1, (dp.flags & 1u) != 0u && dp.fx1 > dp.fx0);
    var acc = 0.0;
    for (var i = 0u; i < dp.kernel_len; i = i + 1u) {
        let xx = clamp(i32(x) + i32(i) - r, x_lo, x_hi);
        acc = acc + kernel[i] * luma_u16(textureLoad(img_in, vec2<i32>(xx, i32(y)), 0));
    }
    textureStore(blur_out, vec2<i32>(i32(x), i32(y)), vec4<f32>(acc, 0.0, 0.0, 0.0));

    if (dp.mode == 0u && dp.mm_radius > 0u) {
        let mr = i32(dp.mm_radius);
        var mn = 65535.0;
        var mx = 0.0;
        for (var d = -mr; d <= mr; d = d + 1) {
            let xx = clamp(i32(x) + d, x_lo, x_hi);
            let v = luma_u16(textureLoad(img_in, vec2<i32>(xx, i32(y)), 0));
            mn = min(mn, v);
            mx = max(mx, v);
        }
        textureStore(mm_out, vec2<i32>(i32(x), i32(y)), vec4<f32>(mn, mx, 0.0, 0.0));
    }
}

@group(0) @binding(0) var<uniform> ap: DetailParams;
@group(0) @binding(1) var<storage, read> akernel: array<f32>;
@group(0) @binding(2) var aimg_in: texture_2d<u32>;
@group(0) @binding(3) var ablur_h: texture_2d<f32>;
@group(0) @binding(4) var amm_h: texture_2d<f32>;
@group(0) @binding(5) var aworking_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(6) var adisplay_out: texture_storage_2d<rgba8unorm, write>;

@group(0) @binding(7) var<storage, read_write> range_rw: array<atomic<u32>, 2>;
@group(0) @binding(8) var<storage, read> range_ro: array<u32, 2>;

var<workgroup> wg_dmin: array<u32, 256>;
var<workgroup> wg_dmax: array<u32, 256>;

@compute @workgroup_size(16, 16, 1)
fn detail_range(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let tid = lid.y * 16u + lid.x;
    let x = gid.x;
    let y = gid.y;
    var dmin = 65535u;
    var dmax = 0u;
    if (x >= ap.fx0 && x < ap.fx1 && y >= ap.fy0 && y < ap.fy1 && x < ap.w && y < ap.h
        && in_obb_detail(x, y, ap.obb_c, ap.obb_r)) {
        let kr = i32(ap.kernel_len / 2u);
        let y_lo = select(0, i32(ap.fy0), (ap.flags & 1u) != 0u && ap.fy1 > ap.fy0);
        let y_hi = select(i32(ap.h) - 1, i32(ap.fy1) - 1, (ap.flags & 1u) != 0u && ap.fy1 > ap.fy0);
        var acc = 0.0;
        for (var i = 0u; i < ap.kernel_len; i = i + 1u) {
            let yy = clamp(i32(y) + i32(i) - kr, y_lo, y_hi);
            acc = acc + akernel[i] * textureLoad(ablur_h, vec2<i32>(i32(x), yy), 0).r;
        }
        let uv = clamp(floor(acc + 0.5), 0.0, 65535.0);
        let gv = luma_u16(textureLoad(aimg_in, vec2<i32>(i32(x), i32(y)), 0));
        let d = u32(abs(uv - gv));
        dmin = d;
        dmax = d;
    }
    wg_dmin[tid] = dmin;
    wg_dmax[tid] = dmax;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s = s >> 1u) {
        if (tid < s) {
            wg_dmin[tid] = min(wg_dmin[tid], wg_dmin[tid + s]);
            wg_dmax[tid] = max(wg_dmax[tid], wg_dmax[tid + s]);
        }
        workgroupBarrier();
    }
    if (tid == 0u && wg_dmin[0] <= wg_dmax[0]) {
        atomicMin(&range_rw[0], wg_dmin[0]);
        atomicMax(&range_rw[1], wg_dmax[0]);
    }
}

@compute @workgroup_size(16, 16, 1)
fn detail_apply(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= ap.w || y >= ap.h) {
        return;
    }
    let in_frame = x >= ap.fx0 && x < ap.fx1
        && y >= ap.fy0 && y < ap.fy1
        && in_obb_detail(x, y, ap.obb_c, ap.obb_r);
    if ((ap.flags & 1u) != 0u && !in_frame) {
        return;
    }
    let pos = vec2<i32>(i32(x), i32(y));
    let px = textureLoad(aimg_in, pos, 0);
    var r = px.r;
    var g = px.g;
    var b = px.b;

    if (in_frame) {
        let kr = i32(ap.kernel_len / 2u);
        let y_lo = select(0, i32(ap.fy0), (ap.flags & 1u) != 0u && ap.fy1 > ap.fy0);
        let y_hi = select(i32(ap.h) - 1, i32(ap.fy1) - 1, (ap.flags & 1u) != 0u && ap.fy1 > ap.fy0);
        var acc = 0.0;
        for (var i = 0u; i < ap.kernel_len; i = i + 1u) {
            let yy = clamp(i32(y) + i32(i) - kr, y_lo, y_hi);
            acc = acc + akernel[i] * textureLoad(ablur_h, vec2<i32>(i32(x), yy), 0).r;
        }
        let uv = clamp(floor(acc + 0.5), 0.0, 65535.0);
        let gv = luma_u16(px);
        let d = uv - gv;

        if (ap.mode == 0u) {
            // USM (exact match to crates/imgproc/src/sharpen.rs)
            let power = ap.p0;
            let hi_w = ap.p1;
            let sh_w = ap.p2;
            let dark_lvl = ap.p3;
            var tlim = 0.0;
            if ((ap.flags & 2u) != 0u && range_ro[1] >= range_ro[0]) {
                tlim = ap.p4 * f32(range_ro[1] - range_ro[0]);
            }
            let a = ap.p5;
            let lim = ap.p6;
            if (abs(d) > tlim && uv >= dark_lvl) {
                let k = select(hi_w, sh_w, d >= 0.0);
                var delta = f32(i32(f32(i32(d * k + 0.5)) * power + 0.5));
                if (lim < 1.0 && ap.mm_radius > 0u) {
                    let mr = i32(ap.mm_radius);
                    var mn = 65535.0;
                    var mx = 0.0;
                    for (var o = -mr; o <= mr; o = o + 1) {
                        let yy = clamp(i32(y) + o, y_lo, y_hi);
                        let mm = textureLoad(amm_h, vec2<i32>(i32(x), yy), 0);
                        mn = min(mn, mm.x);
                        mx = max(mx, mm.y);
                    }
                    let upper = f32(i32(mx * (1.0 - a) + a * 65535.0 + 0.5));
                    let lower = f32(i32(mn * (1.0 - a) + 0.5));
                    if (gv - delta > upper) {
                        delta = gv - upper;
                    } else if (gv - delta < lower) {
                        delta = gv - lower;
                    }
                }
                r = u32(clamp(i32(r) - i32(delta), 0, 65535));
                g = u32(clamp(i32(g) - i32(delta), 0, 65535));
                b = u32(clamp(i32(b) - i32(delta), 0, 65535));
            }
        } else {
            // Classic Grain Reduction (matches crates/imgproc/src/grain.rs)
            let k_over_3 = ap.p0;
            let t_lvl = ap.p1;
            let d_lvl = ap.p2;
            if (abs(d) <= t_lvl && uv <= d_lvl) {
                let delta = trunc(d * k_over_3);
                r = u32(clamp(f32(r) + delta, 0.0, 65535.0));
                g = u32(clamp(f32(g) + delta, 0.0, 65535.0));
                b = u32(clamp(f32(b) + delta, 0.0, 65535.0));
            }
        }
    }

    textureStore(aworking_out, pos, vec4<u32>(r, g, b, 65535u));
    textureStore(
        adisplay_out,
        pos,
        vec4<f32>(
            f32(r >> 8u) / 255.0,
            f32(g >> 8u) / 255.0,
            f32(b >> 8u) / 255.0,
            1.0,
        ),
    );
}
