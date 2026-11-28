// Two-pass separable dilation + Mark-mode overlay composite shader (Phase 1).
//
// Pass 1 (`dilate_h`): horizontally dilates `mask_tex` (R8Uint, 2 = defect) by `grow`
//   into `horiz_out` (R8Uint, 1 = horizontally dilated).
// Pass 2 (`composite_v`): vertically dilates `horiz_in` by `grow`, composites core
//   defects (red/magenta) and extension halo (amber) onto `working_in` (Rgba16Uint)
//   in display orientation, and writes directly to `display_out` (Rgba8Unorm).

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
    obb_c: vec4<f32>,
    obb_r: vec4<f32>,
}

fn in_obb_mark(x: u32, y: u32, obb_c: vec4<f32>, obb_r: vec4<f32>) -> bool {
    if (obb_r.z < 0.5) {
        return true;
    }
    let dx = f32(x) + 0.5 - obb_c.x;
    let dy = f32(y) + 0.5 - obb_c.y;
    let u = dx * obb_r.x + dy * obb_r.y;
    let v = -dx * obb_r.y + dy * obb_r.x;
    return abs(u) <= obb_c.z && abs(v) <= obb_c.w;
}

@group(0) @binding(0) var<uniform> params: MarkParams;
@group(0) @binding(1) var mask_tex: texture_2d<u32>;
@group(0) @binding(2) var horiz_out: texture_storage_2d<r32uint, write>;

@compute @workgroup_size(16, 16, 1)
fn dilate_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= params.fw || y >= params.fh) {
        return;
    }
    let g = i32(params.grow);
    let x0 = max(i32(x) - g, 0);
    let x1 = min(i32(x) + g, i32(params.fw) - 1);
    var hit: u32 = 0u;
    for (var xx: i32 = x0; xx <= x1; xx = xx + 1) {
        if (textureLoad(mask_tex, vec2<i32>(xx, i32(y)), 0).r == 2u) {
            hit = 1u;
            break;
        }
    }
    textureStore(horiz_out, vec2<i32>(i32(x), i32(y)), vec4<u32>(hit, 0u, 0u, 0u));
}

@group(0) @binding(0) var<uniform> cparams: MarkParams;
@group(0) @binding(1) var cmask_tex: texture_2d<u32>;
@group(0) @binding(2) var horiz_in: texture_2d<u32>;
@group(0) @binding(3) var working_in: texture_2d<u32>;
@group(0) @binding(4) var display_out: texture_storage_2d<rgba8unorm, write>;

fn orient_coord(sx: u32, sy: u32) -> vec2<u32> {
    let w = cparams.src_w;
    let h = cparams.src_h;
    var dx: u32;
    var dy: u32;
    if (cparams.turns == 1u) {
        dx = h - 1u - sy;
        dy = sx;
    } else if (cparams.turns == 2u) {
        dx = w - 1u - sx;
        dy = h - 1u - sy;
    } else if (cparams.turns == 3u) {
        dx = sy;
        dy = w - 1u - sx;
    } else {
        dx = sx;
        dy = sy;
    }
    if (cparams.flip_h != 0u) {
        dx = cparams.dst_w - 1u - dx;
    }
    if (cparams.flip_v != 0u) {
        dy = cparams.dst_h - 1u - dy;
    }
    return vec2<u32>(dx, dy);
}

@compute @workgroup_size(16, 16, 1)
fn composite_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = gid.x;
    let sy = gid.y;
    if (sx >= cparams.src_w || sy >= cparams.src_h) {
        return;
    }
    let dst = orient_coord(sx, sy);
    let dst_i = vec2<i32>(i32(dst.x), i32(dst.y));
    let wpx = textureLoad(working_in, dst_i, 0);

    var r = wpx.r;
    var g = wpx.g;
    var b = wpx.b;

    if (sx >= cparams.fx0 && sx < cparams.fx0 + cparams.fw
        && sy >= cparams.fy0 && sy < cparams.fy0 + cparams.fh
        && in_obb_mark(sx, sy, cparams.obb_c, cparams.obb_r))
    {
        let lx = i32(sx - cparams.fx0);
        let ly = i32(sy - cparams.fy0);
        if (textureLoad(cmask_tex, vec2<i32>(lx, ly), 0).r == 2u) {
            // Core defect: [65535, 0, 16384]
            r = 65535u;
            g = 0u;
            b = 16384u;
        } else if (cparams.grow > 0u) {
            let gr = i32(cparams.grow);
            let y0 = max(ly - gr, 0);
            let y1 = min(ly + gr, i32(cparams.fh) - 1);
            for (var yy: i32 = y0; yy <= y1; yy = yy + 1) {
                if (textureLoad(horiz_in, vec2<i32>(lx, yy), 0).r != 0u) {
                    // Extension halo: [65535, 42000, 0]
                    r = 65535u;
                    g = 42000u;
                    b = 0u;
                    break;
                }
            }
        }
    }

    textureStore(
        display_out,
        dst_i,
        vec4<f32>(
            f32(r >> 8u) / 255.0,
            f32(g >> 8u) / 255.0,
            f32(b >> 8u) / 255.0,
            1.0,
        ),
    );
}
