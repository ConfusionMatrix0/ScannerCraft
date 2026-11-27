// Manual spot-retouch / clone-stamp compute shader (matches crates/imgproc/src/clone.rs).
//
// Dispatched over the stamp's bounding box `(2 * r_i + 1) × (2 * r_i + 1)` after copying
// `working_in` to `working_out`. Reads source and destination pixels from `working_in`
// (snapshot semantics so overlapping src/dst never smears itself) and writes blended
// pixels to both `working_out` (Rgba16Uint) and `display_out` (Rgba8Unorm).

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

@group(0) @binding(0) var<uniform> cp: CloneParams;
@group(0) @binding(1) var working_in: texture_2d<u32>;
@group(0) @binding(2) var working_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(3) var display_out: texture_storage_2d<rgba8unorm, write>;

const PI: f32 = 3.14159265358979323846;

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let side = 2 * cp.r_i + 1;
    let ix = i32(gid.x);
    let iy = i32(gid.y);
    if (ix >= side || iy >= side) {
        return;
    }
    let ox = ix - cp.r_i;
    let oy = iy - cp.r_i;
    let tx = cp.dx + ox;
    let ty = cp.dy + oy;
    if (tx < 0 || tx >= cp.fw || ty < 0 || ty >= cp.fh) {
        return;
    }
    let dist = sqrt(f32(ox * ox + oy * oy));
    if (dist > cp.rad) {
        return;
    }
    var falloff: f32 = 1.0;
    if (dist > cp.inner && cp.rad > cp.inner + 1e-5) {
        let t = clamp((dist - cp.inner) / (cp.rad - cp.inner), 0.0, 1.0);
        falloff = 0.5 * (1.0 + cos(t * PI));
    }
    let alpha = falloff * cp.opacity;

    let px = clamp(cp.sx + ox, 0, cp.fw - 1);
    let py = clamp(cp.sy + oy, 0, cp.fh - 1);
    let src_pos = vec2<i32>(cp.fx0 + px, cp.fy0 + py);
    let dst_pos = vec2<i32>(cp.fx0 + tx, cp.fy0 + ty);

    let sv = textureLoad(working_in, src_pos, 0);
    let dv = textureLoad(working_in, dst_pos, 0);

    let r = u32(clamp(f32(dv.r) + (f32(sv.r) - f32(dv.r)) * alpha + 0.5, 0.0, 65535.0));
    let g = u32(clamp(f32(dv.g) + (f32(sv.g) - f32(dv.g)) * alpha + 0.5, 0.0, 65535.0));
    let b = u32(clamp(f32(dv.b) + (f32(sv.b) - f32(dv.b)) * alpha + 0.5, 0.0, 65535.0));

    textureStore(working_out, dst_pos, vec4<u32>(r, g, b, 65535u));
    textureStore(
        display_out,
        dst_pos,
        vec4<f32>(
            f32(r >> 8u) / 255.0,
            f32(g >> 8u) / 255.0,
            f32(b >> 8u) / 255.0,
            1.0,
        ),
    );
}
