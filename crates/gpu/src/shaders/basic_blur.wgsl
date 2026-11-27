// Downsampled 1/4-res luma + 3-pass separable box blur for BasicTone Highlights/Shadows.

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

@group(0) @binding(0) var<uniform> bp: BlurParams;
@group(0) @binding(1) var pre_in: texture_2d<u32>;
@group(0) @binding(2) var luma_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16, 1)
fn luma_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bx = gid.x;
    let by = gid.y;
    if (bx >= bp.bw || by >= bp.bh) {
        return;
    }
    let sx0 = bp.fx0 + (bx * bp.fw) / bp.bw;
    let sy0 = bp.fy0 + (by * bp.fh) / bp.bh;
    let sx1 = min(bp.fx0 + ((bx + 1u) * bp.fw) / bp.bw, bp.fx0 + bp.fw);
    let sy1 = min(bp.fy0 + ((by + 1u) * bp.fh) / bp.bh, bp.fy0 + bp.fh);
    var sum = 0.0;
    var cnt = 0.0;
    for (var y = sy0; y < max(sy1, sy0 + 1u); y = y + 1u) {
        for (var x = sx0; x < max(sx1, sx0 + 1u); x = x + 1u) {
            let px = textureLoad(pre_in, vec2<i32>(i32(x), i32(y)), 0);
            sum = sum + (0.2126 * f32(px.r) + 0.7152 * f32(px.g) + 0.0722 * f32(px.b)) / 65535.0;
            cnt = cnt + 1.0;
        }
    }
    textureStore(luma_out, vec2<i32>(i32(bx), i32(by)), vec4<f32>(sum / max(cnt, 1.0), 0.0, 0.0, 0.0));
}

@group(0) @binding(0) var<uniform> sp: BlurParams;
@group(0) @binding(1) var src_f: texture_2d<f32>;
@group(0) @binding(2) var dst_f: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16, 1)
fn box_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= sp.bw || y >= sp.bh) {
        return;
    }
    let r = i32(sp.radius);
    let last = i32(sp.bw) - 1;
    var sum = 0.0;
    for (var d = -r; d <= r; d = d + 1) {
        let xx = clamp(i32(x) + d, 0, last);
        sum = sum + textureLoad(src_f, vec2<i32>(xx, i32(y)), 0).r;
    }
    textureStore(dst_f, vec2<i32>(i32(x), i32(y)), vec4<f32>(sum / f32(2 * r + 1), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn box_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= sp.bw || y >= sp.bh) {
        return;
    }
    let r = i32(sp.radius);
    let last = i32(sp.bh) - 1;
    var sum = 0.0;
    for (var d = -r; d <= r; d = d + 1) {
        let yy = clamp(i32(y) + d, 0, last);
        sum = sum + textureLoad(src_f, vec2<i32>(i32(x), yy), 0).r;
    }
    textureStore(dst_f, vec2<i32>(i32(x), i32(y)), vec4<f32>(sum / f32(2 * r + 1), 0.0, 0.0, 0.0));
}
