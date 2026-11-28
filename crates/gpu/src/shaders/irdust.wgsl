// GPU compute implementation of Infrared Dust Removal (`research/infrared-dust-removal.md` §4–§6).
//
// Stages:
// 1. `ir_prep`: shift IR by `(dx, dy)` and map `pre_dust_tex` to linear RGB via `to_lin_lut`.
// 2. `ir_box2`: 2×2 rounded box means of `ir_reg` and `lin.g`.
// 3. `ir_detect`: §4 stride-2 neighbourhood detection -> `det_tex`.
// 4. `ir_classify_gain`: §5 flat test, gain correction via `to_out_lut`, initial labels.
// 5. `ir_grow_lr` + `ir_grow_rl`: §5.3 horizontal scanline region growing.
// 6. `ir_extend_mask`: §5.5 disc dilation + §6.4 optional user region/brush mask.
// 7. `ir_inpaint_step`: §6 parallel onion-peel weighted inpainting (ping-ponged).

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
    // repair_mode: 0 = Inpaint, 1 = GainOnly, 2 = Mark
    repair_mode: u32,
    // flags: bit 0 = has_allowed_mask, bit 1 = ir_is_frame_local (Kodachrome pre-shifted)
    flags: u32,
    flat_var: f32,
    min_sigma_g: f32,
    max_gain: f32,
    _pad: f32,
}

const CLS_UNTOUCHED: u32 = 0u;
const CLS_OPAQUE: u32 = 1u;
const CLS_HANDLED: u32 = 2u;
const CLS_INPAINT: u32 = 3u;

const LBL_NONE: u32 = 0u;
const LBL_INPAINT: u32 = 4u;
const LBL_FLAT: u32 = 5u;
const LBL_CORRECTED: u32 = 24u;

@group(0) @binding(0) var<uniform> p: IrParams;
@group(0) @binding(1) var ir_raw_tex: texture_2d<u32>;
@group(0) @binding(2) var pre_dust_tex: texture_2d<u32>;
@group(0) @binding(3) var<storage, read> to_lin_lut: array<u32>;
@group(0) @binding(4) var<storage, read> to_out_lut: array<u32>;
@group(0) @binding(5) var<storage, read> ws_wl: array<f32>;
@group(0) @binding(6) var ir_reg_in: texture_2d<u32>;
@group(0) @binding(7) var ir_reg_out: texture_storage_2d<r32uint, write>;
@group(0) @binding(8) var lin_in: texture_2d<u32>;
@group(0) @binding(9) var lin_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(10) var box2_in: texture_2d<u32>;
@group(0) @binding(11) var box2_out: texture_storage_2d<rgba32uint, write>;
@group(0) @binding(12) var det_in: texture_2d<u32>;
@group(0) @binding(13) var det_out: texture_storage_2d<rgba32uint, write>;
@group(0) @binding(14) var cls_in: texture_2d<u32>;
@group(0) @binding(15) var cls_out: texture_storage_2d<r32uint, write>;
@group(0) @binding(16) var repaired_in: texture_2d<u32>;
@group(0) @binding(17) var repaired_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(18) var allowed_tex: texture_2d<u32>;

fn unpack_u16(word: u32, flat: u32) -> u32 {
    if ((flat & 1u) == 0u) {
        return word & 0xffffu;
    } else {
        return (word >> 16u) & 0xffffu;
    }
}

fn to_lin(ch: u32, idx: u32) -> u32 {
    let flat = ch * 65536u + min(idx, 65535u);
    return unpack_u16(to_lin_lut[flat >> 1u], flat);
}

fn to_out(ch: u32, idx: u32) -> u32 {
    let flat = ch * 65536u + min(idx, 65535u);
    return unpack_u16(to_out_lut[flat >> 1u], flat);
}

// ---- Pass 1: ir_prep ----
@compute @workgroup_size(16, 16, 1)
fn ir_prep(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    var ir_v: u32;
    if ((p.flags & 2u) != 0u) {
        ir_v = textureLoad(ir_raw_tex, vec2<i32>(x, y), 0).r;
    } else {
        let sx = clamp(x + p.dx, 0, i32(p.fw) - 1);
        let sy = clamp(y + p.dy, 0, i32(p.fh) - 1);
        ir_v = textureLoad(ir_raw_tex, vec2<i32>(i32(p.ir_x0) + sx, i32(p.ir_y0) + sy), 0).r;
    }
    textureStore(ir_reg_out, vec2<i32>(x, y), vec4<u32>(ir_v, 0u, 0u, 0u));

    let px = textureLoad(pre_dust_tex, vec2<i32>(i32(p.fx0) + x, i32(p.fy0) + y), 0);
    let lr = to_lin(0u, px.r);
    let lg = to_lin(1u, px.g);
    let lb = to_lin(2u, px.b);
    textureStore(lin_out, vec2<i32>(x, y), vec4<u32>(lr, lg, lb, 65535u));
}

// ---- Pass 2: ir_box2 ----
@compute @workgroup_size(16, 16, 1)
fn ir_box2(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let x1 = min(x + 1, i32(p.fw) - 1);
    let y1 = min(y + 1, i32(p.fh) - 1);

    let ir_s = (textureLoad(ir_reg_in, vec2<i32>(x, y), 0).r & 0xffffu)
        + (textureLoad(ir_reg_in, vec2<i32>(x1, y), 0).r & 0xffffu)
        + (textureLoad(ir_reg_in, vec2<i32>(x, y1), 0).r & 0xffffu)
        + (textureLoad(ir_reg_in, vec2<i32>(x1, y1), 0).r & 0xffffu);
    let g_s = textureLoad(lin_in, vec2<i32>(x, y), 0).g
        + textureLoad(lin_in, vec2<i32>(x1, y), 0).g
        + textureLoad(lin_in, vec2<i32>(x, y1), 0).g
        + textureLoad(lin_in, vec2<i32>(x1, y1), 0).g;

    textureStore(box2_out, vec2<i32>(x, y), vec4<u32>((ir_s + 2u) / 4u, (g_s + 2u) / 4u, 0u, 0u));
}

// ---- Pass 3: ir_detect (§4) ----
@compute @workgroup_size(16, 16, 1)
fn ir_detect(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let raw_ir = textureLoad(ir_reg_in, vec2<i32>(x, y), 0).r;
    let v = raw_ir & 0xffffu;
    let scale_q8 = raw_ir >> 16u;
    let local_tol = select(p.tol, (p.tol * scale_q8 + 128u) >> 8u, scale_q8 > 0u);
    let gl = textureLoad(lin_in, vec2<i32>(x, y), 0).g;

    if (v <= p.min_ir) {
        textureStore(det_out, vec2<i32>(x, y), vec4<u32>(v | (1u << 16u), gl, 0u, 0u));
        return;
    }

    var samples: u32 = 0u;
    var differ: u32 = 0u;
    var bright: u32 = 0u;
    var s_ir: f32 = 0.0;
    // Shifted variance around `g_ref` avoids f32 catastrophic cancellation on 16-bit values.
    let g_ref = f32(gl);
    var s_g: f32 = 0.0;
    var s_g2: f32 = 0.0;
    let fw_i = i32(p.fw);
    let fh_i = i32(p.fh);
    let win = p.win;

    for (var oy: i32 = -win; oy <= win; oy = oy + 2) {
        let sy = y + oy;
        if (sy >= 0 && sy < fh_i) {
            for (var ox: i32 = -win; ox <= win; ox = ox + 2) {
                let sx = x + ox;
                if (sx >= 0 && sx < fw_i) {
                    let b2 = textureLoad(box2_in, vec2<i32>(sx, sy), 0);
                    let n = b2.r;
                    samples += 1u;
                    let ad = select(v - n, n - v, n >= v);
                    if (ad >= local_tol) {
                        differ += 1u;
                        if (n > v) {
                            bright += 1u;
                            let g = f32(b2.g) - g_ref;
                            s_ir += f32(n);
                            s_g += g;
                            s_g2 += g * g;
                        }
                    }
                }
            }
        }
    }

    if (bright >= 1u && bright + differ > samples / 4u) {
        let nb = f32(bright);
        let ref_ir = u32(round(s_ir / nb));
        let mg_off = s_g / nb;
        let sd = sqrt(max(s_g2 / nb - mg_off * mg_off, 0.0));
        let ad = select(v - ref_ir, ref_ir - v, ref_ir >= v);
        let level = min(ad >> 8u, p.cap_l + 1u);
        let ref_g = u32(clamp(round(mg_off + g_ref), 0.0, 65535.0));
        let sigma_g = u32(min(round(sd), 65535.0));
        textureStore(
            det_out,
            vec2<i32>(x, y),
            vec4<u32>(ref_ir, ref_g | (level << 16u), sigma_g, 0u),
        );
    } else {
        textureStore(det_out, vec2<i32>(x, y), vec4<u32>(v, gl, 0u, 0u));
    }
}

fn is_flat(x: i32, y: i32) -> bool {
    let fw_i = i32(p.fw);
    let fh_i = i32(p.fh);
    let win = p.win;
    let cpx = textureLoad(lin_in, vec2<i32>(x, y), 0);
    let r_ref = f32(cpx.r);
    let g_ref = f32(cpx.g);
    let b_ref = f32(cpx.b);
    var sw: f32 = 0.0;
    var sr: f32 = 0.0;
    var sg: f32 = 0.0;
    var sb: f32 = 0.0;
    var sr2: f32 = 0.0;
    var sg2: f32 = 0.0;
    var sb2: f32 = 0.0;
    for (var oy: i32 = -win; oy <= win; oy = oy + 1) {
        let sy = y + oy;
        if (sy < 0 || sy >= fh_i) {
            continue;
        }
        let wy = ws_wl[u32(abs(oy))];
        for (var ox: i32 = -win; ox <= win; ox = ox + 1) {
            let sx = x + ox;
            if (sx < 0 || sx >= fw_i) {
                continue;
            }
            let d = textureLoad(det_in, vec2<i32>(sx, sy), 0);
            let lvl = min(d.g >> 16u, 255u);
            let wt = wy * ws_wl[u32(abs(ox))] * ws_wl[64u + lvl];
            if (wt == 0.0) {
                continue;
            }
            sw += wt;
            let lpx = textureLoad(lin_in, vec2<i32>(sx, sy), 0);
            let vr = f32(lpx.r) - r_ref;
            let vg = f32(lpx.g) - g_ref;
            let vb = f32(lpx.b) - b_ref;
            sr += wt * vr;
            sg += wt * vg;
            sb += wt * vb;
            sr2 += wt * vr * vr;
            sg2 += wt * vg * vg;
            sb2 += wt * vb * vb;
        }
    }
    if (sw == 0.0) {
        return false;
    }
    let mr = sr / sw;
    let mg = sg / sw;
    let mb = sb / sw;
    return (sr2 / sw - mr * mr < p.flat_var)
        && (sg2 / sw - mg * mg < p.flat_var)
        && (sb2 / sw - mb * mb < p.flat_var);
}

// ---- Pass 4: ir_classify_gain (§5) ----
@compute @workgroup_size(16, 16, 1)
fn ir_classify_gain(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let d = textureLoad(det_in, vec2<i32>(x, y), 0);
    let opaque = (d.r >> 16u) != 0u;
    let ref_ir = d.r & 0xffffu;
    let ref_g = d.g & 0xffffu;
    let level = d.g >> 16u;
    let sigma_g = d.b;

    let dst_pos = vec2<i32>(i32(p.fx0) + x, i32(p.fy0) + y);
    let orig = textureLoad(pre_dust_tex, dst_pos, 0);
    var out_rgb = vec3<u32>(orig.r, orig.g, orig.b);
    var cls = CLS_UNTOUCHED;
    var lbl = LBL_NONE;

    if (opaque) {
        cls = CLS_OPAQUE;
        lbl = LBL_INPAINT;
    } else {
        if (level > p.cap_l && is_flat(x, y)) {
            cls = CLS_HANDLED;
            lbl = LBL_FLAT;
        }
        let v = textureLoad(ir_reg_in, vec2<i32>(x, y), 0).r & 0xffffu;
        if (ref_ir > v) {
            if (f32(sigma_g) >= p.min_sigma_g) {
                let g_ir = f32(ref_ir) / f32(max(v, 1u));
                let lpx = textureLoad(lin_in, vec2<i32>(x, y), 0);
                let gl = lpx.g;
                var g = g_ir;
                if (gl > 0u) {
                    let g_vis = f32(ref_g) / f32(gl);
                    let rho = (g_vis - 1.0) / (g_ir - 1.0);
                    if (rho > 0.3 && rho < 2.0) {
                        g = g_vis;
                    }
                }
                if (g > p.max_gain) {
                    cls = CLS_INPAINT;
                    lbl = LBL_INPAINT;
                } else {
                    let l0r = u32(min(round(f32(lpx.r) * g), 65535.0));
                    let l0g = u32(min(round(f32(lpx.g) * g), 65535.0));
                    let l0b = u32(min(round(f32(lpx.b) * g), 65535.0));
                    let nr = to_out(0u, l0r);
                    let ng = to_out(1u, l0g);
                    let nb = to_out(2u, l0b);
                    let dr = abs(f32(nr) - f32(orig.r)) >= 0.05 * f32(max(orig.r, 1u));
                    let dg = abs(f32(ng) - f32(orig.g)) >= 0.05 * f32(max(orig.g, 1u));
                    let db = abs(f32(nb) - f32(orig.b)) >= 0.05 * f32(max(orig.b, 1u));
                    if (p.repair_mode != 2u) {
                        out_rgb = vec3<u32>(nr, ng, nb);
                    }
                    cls = CLS_HANDLED;
                    lbl = select(LBL_NONE, LBL_CORRECTED, dr || dg || db);
                }
            } else {
                cls = CLS_INPAINT;
                lbl = LBL_INPAINT;
            }
        }
    }

    textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(cls | (lbl << 8u), 0u, 0u, 0u));
    textureStore(repaired_out, dst_pos, vec4<u32>(out_rgb, 65535u));
}

// ---- Pass 5a & 5b: ir_grow_lr / ir_grow_rl (§5.3 horizontal scanline region growing) ----
@compute @workgroup_size(64, 1, 1)
fn ir_grow_lr(@builtin(global_invocation_id) gid: vec3<u32>) {
    let y = i32(gid.x);
    if (gid.x >= p.fh) {
        return;
    }
    var prev_c = CLS_UNTOUCHED;
    var prev_ir: u32 = 0u;
    for (var x: i32 = 0; x < i32(p.fw); x = x + 1) {
        let pack = textureLoad(cls_in, vec2<i32>(x, y), 0).r;
        var c = pack & 0xffu;
        var l = pack >> 8u;
        let cur_ir = textureLoad(ir_reg_in, vec2<i32>(x, y), 0).r & 0xffffu;
        if (x > 0 && c == CLS_HANDLED && (prev_c == CLS_INPAINT || prev_c == CLS_OPAQUE) && cur_ir <= prev_ir) {
            c = CLS_INPAINT;
            l = LBL_INPAINT;
        }
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(c | (l << 8u), 0u, 0u, 0u));
        prev_c = c;
        prev_ir = cur_ir;
    }
}

@compute @workgroup_size(64, 1, 1)
fn ir_grow_rl(@builtin(global_invocation_id) gid: vec3<u32>) {
    let y = i32(gid.x);
    if (gid.x >= p.fh) {
        return;
    }
    var next_c = CLS_UNTOUCHED;
    var next_ir: u32 = 0u;
    let last_x = i32(p.fw) - 1;
    for (var x: i32 = last_x; x >= 0; x = x - 1) {
        let pack = textureLoad(cls_in, vec2<i32>(x, y), 0).r;
        var c = pack & 0xffu;
        var l = pack >> 8u;
        let cur_ir = textureLoad(ir_reg_in, vec2<i32>(x, y), 0).r & 0xffffu;
        if (x < last_x && c == CLS_HANDLED && (next_c == CLS_INPAINT || next_c == CLS_OPAQUE) && cur_ir <= next_ir) {
            c = CLS_INPAINT;
            l = LBL_INPAINT;
        }
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(l, 0u, 0u, 0u));
        next_c = c;
        next_ir = cur_ir;
    }
}

// ---- Pass 6: ir_extend_mask (§5.5 disc dilation + §6.4 allowed mask) ----
@compute @workgroup_size(16, 16, 1)
fn ir_extend_mask(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let dst_pos = vec2<i32>(i32(p.fx0) + x, i32(p.fy0) + y);

    var lbl = textureLoad(cls_in, vec2<i32>(x, y), 0).r;
    if (p.ext_r > 0 && lbl != LBL_INPAINT) {
        let e = p.ext_r;
        let e2 = e * e;
        let fw_i = i32(p.fw);
        let fh_i = i32(p.fh);
        var hit = false;
        for (var dy: i32 = -e; dy <= e && !hit; dy = dy + 1) {
            let ny = y + dy;
            if (ny < 0 || ny >= fh_i) {
                continue;
            }
            for (var dx: i32 = -e; dx <= e; dx = dx + 1) {
                if (dx * dx + dy * dy > e2) {
                    continue;
                }
                let nx = x + dx;
                if (nx >= 0 && nx < fw_i) {
                    if (textureLoad(cls_in, vec2<i32>(nx, ny), 0).r == LBL_INPAINT) {
                        hit = true;
                        break;
                    }
                }
            }
        }
        if (hit) {
            lbl = LBL_INPAINT;
        }
    }

    var allowed = true;
    if ((p.flags & 1u) != 0u) {
        allowed = textureLoad(allowed_tex, vec2<i32>(x, y), 0).r != 0u;
    }
    if (!allowed) {
        lbl = LBL_NONE;
        let orig = textureLoad(pre_dust_tex, dst_pos, 0);
        textureStore(repaired_out, dst_pos, orig);
    } else {
        let cur = textureLoad(repaired_in, dst_pos, 0);
        textureStore(repaired_out, dst_pos, cur);
    }

    if (p.repair_mode == 2u) {
        // Mark mode: output 2u for defect pixels (matching `mark_overlay.wgsl::composite_v`)
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(select(0u, 2u, lbl == LBL_INPAINT), 0u, 0u, 0u));
    } else {
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(lbl, 0u, 0u, 0u));
    }
}

// ---- Pass 7: ir_inpaint_step (§6 parallel onion-peel step) ----
@compute @workgroup_size(16, 16, 1)
fn ir_inpaint_step(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.fw || gid.y >= p.fh) {
        return;
    }
    let x = i32(gid.x);
    let y = i32(gid.y);
    let dst_pos = vec2<i32>(i32(p.fx0) + x, i32(p.fy0) + y);
    let lbl = textureLoad(cls_in, vec2<i32>(x, y), 0).r;
    if (lbl != LBL_INPAINT) {
        let cur = textureLoad(repaired_in, dst_pos, 0);
        textureStore(repaired_out, dst_pos, cur);
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(lbl, 0u, 0u, 0u));
        return;
    }

    let r = p.inpaint_r;
    let fw_i = i32(p.fw);
    let fh_i = i32(p.fh);
    var sr: u32 = 0u;
    var sg: u32 = 0u;
    var sb: u32 = 0u;
    var wt: u32 = 0u;
    for (var oy: i32 = -r; oy <= r; oy = oy + 1) {
        let ny = y + oy;
        if (ny < 0 || ny >= fh_i) {
            continue;
        }
        for (var ox: i32 = -r; ox <= r; ox = ox + 1) {
            if (ox == 0 && oy == 0) {
                continue;
            }
            let nx = x + ox;
            if (nx < 0 || nx >= fw_i) {
                continue;
            }
            let nl = textureLoad(cls_in, vec2<i32>(nx, ny), 0).r;
            if (nl == LBL_INPAINT) {
                continue;
            }
            let d = max(abs(ox), abs(oy));
            let k = u32((r + 1 - d) * (r + 1 - d));
            let px = textureLoad(repaired_in, vec2<i32>(i32(p.fx0) + nx, i32(p.fy0) + ny), 0);
            sr += k * px.r;
            sg += k * px.g;
            sb += k * px.b;
            wt += k;
        }
    }

    if (wt > 0u) {
        textureStore(repaired_out, dst_pos, vec4<u32>(sr / wt, sg / wt, sb / wt, 65535u));
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(LBL_NONE, 0u, 0u, 0u));
    } else {
        let cur = textureLoad(repaired_in, dst_pos, 0);
        textureStore(repaired_out, dst_pos, cur);
        textureStore(cls_out, vec2<i32>(x, y), vec4<u32>(lbl, 0u, 0u, 0u));
    }
}
