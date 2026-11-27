// GPU patch-copy repair for Software Dust `Mode::Correct` (soft-dust spec §4d step 9).
//
// Pass 1 (`repair_search`): 1 workgroup (64 threads) per piece evaluates all candidate
// `(dx, dy)` donor offsets in parallel, checks `defect_tex` on `both_pts`, computes
// mean-subtracted luminance SSE over `ring_pts`, reduces to best `(sx, sy)`, and
// computes per-channel RGB shift `(shift_r, shift_g, shift_b)`.
//
// Pass 2 (`repair_apply`): 1 workgroup (64 threads) per piece copies donor pixels + shift
// directly into `dst_tex` for `fill_pts` only.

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

struct PieceDesc {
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

struct PieceResult {
    sx: u32,
    sy: u32,
    valid: u32,
    _pad: u32,
    shift_r: f32,
    shift_g: f32,
    shift_b: f32,
    _pad2: f32,
}

@group(0) @binding(0) var<uniform> rp: RepairParams;
@group(0) @binding(1) var src_tex: texture_2d<u32>;
@group(0) @binding(2) var defect_tex: texture_2d<u32>;
@group(0) @binding(3) var<storage, read> pieces: array<PieceDesc>;
@group(0) @binding(4) var<storage, read> ring_pts: array<u32>;
@group(0) @binding(5) var<storage, read> both_pts: array<u32>;
@group(0) @binding(6) var<storage, read_write> results: array<PieceResult>;

var<workgroup> s_f0: array<f32, 64>;
var<workgroup> s_f1: array<f32, 64>;
var<workgroup> s_f2: array<f32, 64>;
var<workgroup> s_err: array<f32, 64>;
var<workgroup> s_idx: array<u32, 64>;
var<workgroup> s_sx: array<u32, 64>;
var<workgroup> s_sy: array<u32, 64>;

fn load_luma(x: i32, y: i32) -> f32 {
    let px = textureLoad(src_tex, vec2<i32>(i32(rp.fx0) + x, i32(rp.fy0) + y), 0);
    return (f32(px.r) + f32(px.g) + f32(px.b)) * (1.0 / 3.0);
}

@compute @workgroup_size(64, 1, 1)
fn repair_search(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let pid = wid.x;
    if (pid >= rp.num_pieces) {
        return;
    }
    let tid = lid.x;
    let pc = pieces[pid];
    let ring_len = pc.ring_len;
    if (ring_len == 0u || pc.fill_len == 0u) {
        if (tid == 0u) {
            results[pid] = PieceResult(0u, 0u, 0u, 0u, 0.0, 0.0, 0.0, 0.0);
        }
        return;
    }

    // 1. Collaboratively compute target ring mean luminance `tmean`.
    var tsum: f32 = 0.0;
    for (var i: u32 = tid; i < ring_len; i = i + 64u) {
        let pt = ring_pts[pc.ring_off + i];
        let rx = i32(pt & 0xFFFFu);
        let ry = i32(pt >> 16u);
        tsum += load_luma(i32(pc.x0) + rx, i32(pc.y0) + ry);
    }
    s_f0[tid] = tsum;
    workgroupBarrier();
    for (var s: u32 = 32u; s > 0u; s = s >> 1u) {
        if (tid < s) {
            s_f0[tid] += s_f0[tid + s];
        }
        workgroupBarrier();
    }
    let inv_ring = 1.0 / f32(ring_len);
    let tmean = s_f0[0] * inv_ring;

    // 2. Evaluate all candidate (dx, dy) offsets in parallel across the 64 threads.
    let r = i32(pc.search_r);
    let step = max(i32(pc.step), 1);
    let n_axis = u32((2 * r) / step + 1);
    let total_cands = n_axis * n_axis;
    let half_bw = i32(pc.bw / 2u);
    let half_bh = i32(pc.bh / 2u);
    let max_sx = i32(rp.fw) - i32(pc.bw);
    let max_sy = i32(rp.fh) - i32(pc.bh);

    var best_err: f32 = 1e30;
    var best_idx: u32 = 0xFFFFFFFFu;
    var best_sx: u32 = 0u;
    var best_sy: u32 = 0u;

    for (var c: u32 = tid; c < total_cands; c = c + 64u) {
        let iy = c / n_axis;
        let ix = c % n_axis;
        let dy = -r + i32(iy) * step;
        let dx = -r + i32(ix) * step;
        if (abs(dy) < half_bh && abs(dx) < half_bw) {
            continue;
        }
        let sx = i32(pc.x0) + dx;
        let sy = i32(pc.y0) + dy;
        if (sx < 0 || sy < 0 || sx > max_sx || sy > max_sy) {
            continue;
        }

        // Check `both` pixels against defect_tex (early exit on first defect).
        var clean: bool = true;
        for (var b: u32 = 0u; b < pc.both_len; b = b + 1u) {
            let pt = both_pts[pc.both_off + b];
            let bx = i32(pt & 0xFFFFu);
            let by = i32(pt >> 16u);
            if (textureLoad(defect_tex, vec2<i32>(sx + bx, sy + by), 0).r != 0u) {
                clean = false;
                break;
            }
        }
        if (!clean) {
            continue;
        }

        // Compute donor ring mean luminance.
        var ssum: f32 = 0.0;
        for (var i: u32 = 0u; i < ring_len; i = i + 1u) {
            let pt = ring_pts[pc.ring_off + i];
            let rx = i32(pt & 0xFFFFu);
            let ry = i32(pt >> 16u);
            ssum += load_luma(sx + rx, sy + ry);
        }
        let smean = ssum * inv_ring;

        // Compute mean-subtracted ring SSE with early exit.
        var err: f32 = 0.0;
        for (var i: u32 = 0u; i < ring_len; i = i + 1u) {
            let pt = ring_pts[pc.ring_off + i];
            let rx = i32(pt & 0xFFFFu);
            let ry = i32(pt >> 16u);
            let sv = load_luma(sx + rx, sy + ry) - smean;
            let tv = load_luma(i32(pc.x0) + rx, i32(pc.y0) + ry) - tmean;
            let d = sv - tv;
            err += d * d;
            if (err >= best_err) {
                break;
            }
        }
        if (err < best_err) {
            best_err = err;
            best_idx = c;
            best_sx = u32(sx);
            best_sy = u32(sy);
        }
    }

    s_err[tid] = best_err;
    s_idx[tid] = best_idx;
    s_sx[tid] = best_sx;
    s_sy[tid] = best_sy;
    workgroupBarrier();

    // 3. Parallel min-reduction across the 64 threads (deterministic tie-break by `c`).
    for (var s: u32 = 32u; s > 0u; s = s >> 1u) {
        if (tid < s) {
            let ea = s_err[tid];
            let eb = s_err[tid + s];
            let ia = s_idx[tid];
            let ib = s_idx[tid + s];
            if (eb < ea || (eb == ea && ib < ia)) {
                s_err[tid] = eb;
                s_idx[tid] = ib;
                s_sx[tid] = s_sx[tid + s];
                s_sy[tid] = s_sy[tid + s];
            }
        }
        workgroupBarrier();
    }

    if (s_idx[0] == 0xFFFFFFFFu) {
        if (tid == 0u) {
            results[pid] = PieceResult(0u, 0u, 0u, 0u, 0.0, 0.0, 0.0, 0.0);
        }
        return;
    }

    let win_sx = i32(s_sx[0]);
    let win_sy = i32(s_sy[0]);

    // 4. Collaboratively compute per-channel RGB mean shift over ring.
    var dr: f32 = 0.0;
    var dg: f32 = 0.0;
    var db: f32 = 0.0;
    for (var i: u32 = tid; i < ring_len; i = i + 64u) {
        let pt = ring_pts[pc.ring_off + i];
        let rx = i32(pt & 0xFFFFu);
        let ry = i32(pt >> 16u);
        let tp = textureLoad(src_tex, vec2<i32>(i32(rp.fx0) + i32(pc.x0) + rx, i32(rp.fy0) + i32(pc.y0) + ry), 0);
        let sp = textureLoad(src_tex, vec2<i32>(i32(rp.fx0) + win_sx + rx, i32(rp.fy0) + win_sy + ry), 0);
        dr += f32(tp.r) - f32(sp.r);
        dg += f32(tp.g) - f32(sp.g);
        db += f32(tp.b) - f32(sp.b);
    }
    s_f0[tid] = dr;
    s_f1[tid] = dg;
    s_f2[tid] = db;
    workgroupBarrier();
    for (var s: u32 = 32u; s > 0u; s = s >> 1u) {
        if (tid < s) {
            s_f0[tid] += s_f0[tid + s];
            s_f1[tid] += s_f1[tid + s];
            s_f2[tid] += s_f2[tid + s];
        }
        workgroupBarrier();
    }

    if (tid == 0u) {
        results[pid] = PieceResult(
            u32(win_sx),
            u32(win_sy),
            1u,
            0u,
            s_f0[0] * inv_ring,
            s_f1[0] * inv_ring,
            s_f2[0] * inv_ring,
            0.0,
        );
    }
}

// ---- Pass 2: sparse apply into dst_tex ----
@group(0) @binding(7) var<storage, read> fill_pts: array<u32>;
@group(0) @binding(8) var<storage, read> apply_results: array<PieceResult>;
@group(0) @binding(9) var dst_tex: texture_storage_2d<rgba16uint, write>;

@compute @workgroup_size(64, 1, 1)
fn repair_apply(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let pid = wid.x;
    if (pid >= rp.num_pieces) {
        return;
    }
    let res = apply_results[pid];
    if (res.valid == 0u) {
        return;
    }
    let pc = pieces[pid];
    let tid = lid.x;
    for (var i: u32 = tid; i < pc.fill_len; i = i + 64u) {
        let pt = fill_pts[pc.fill_off + i];
        let fx = i32(pt & 0xFFFFu);
        let fy = i32(pt >> 16u);
        let sp = textureLoad(src_tex, vec2<i32>(i32(rp.fx0) + i32(res.sx) + fx, i32(rp.fy0) + i32(res.sy) + fy), 0);
        let r = u32(clamp(round(f32(sp.r) + res.shift_r), 0.0, 65535.0));
        let g = u32(clamp(round(f32(sp.g) + res.shift_g), 0.0, 65535.0));
        let b = u32(clamp(round(f32(sp.b) + res.shift_b), 0.0, 65535.0));
        textureStore(
            dst_tex,
            vec2<i32>(i32(rp.fx0) + i32(pc.x0) + fx, i32(rp.fy0) + i32(pc.y0) + fy),
            vec4<u32>(r, g, b, 65535u),
        );
    }
}
