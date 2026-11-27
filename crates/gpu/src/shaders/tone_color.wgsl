// Fused per-pixel tone & color compute shader (Phase 1).
//
// Reads a raw 16-bit RGB texture (Rgba16Uint) and writes:
// - `working_out` (Rgba16Uint): 16-bit processed image in display orientation
// - `display_out` (Rgba8Unorm): 8-bit sRGB image for zero-copy egui display
//
// Inside the active frame rectangle `[fx0, fy0, fx1, fy1)` (in source pixels), applies:
//   frame tone_input LUT -> gradation LUT -> basic global tone (exposure, blacks, whites,
//   contrast) -> monochrome saturation (if enabled).
// Outside the frame rectangle, applies `base_lut` (tone_input alone), matching
// `frames-prescan.md` §2.5.

struct Params {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    // Orientation: turns (0..3 CW), flip_h (0/1), flip_v (0/1), flags
    // flags bit 0: has_frame_grad
    // flags bit 1: has_basic_global
    // flags bit 2: desaturate_mono
    // flags bit 3: base_only (for rendering the `before` texture)
    turns: u32,
    flip_h: u32,
    flip_v: u32,
    flags: u32,
    // BasicTone global controls (exposure EV, blacks/100, whites/100, contrast/100)
    exposure_gain: f32,
    blacks: f32,
    whites: f32,
    contrast: f32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
// Packed 16-bit LUTs: 2 u16 entries per u32 -> 32768 u32 per channel, 3 channels = 98304 u32.
@group(0) @binding(2) var<storage, read> base_lut: array<u32>;
@group(0) @binding(3) var<storage, read> frame_tone_lut: array<u32>;
@group(0) @binding(4) var<storage, read> frame_grad_lut: array<u32>;
@group(0) @binding(5) var working_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(6) var display_out: texture_storage_2d<rgba8unorm, write>;

fn unpack_u16(word: u32, flat: u32) -> u32 {
    if ((flat & 1u) == 0u) {
        return word & 0xffffu;
    } else {
        return (word >> 16u) & 0xffffu;
    }
}

fn base_lut_at(ch: u32, idx: u32) -> u32 {
    let flat = ch * 65536u + min(idx, 65535u);
    return unpack_u16(base_lut[flat >> 1u], flat);
}

fn tone_lut_at(ch: u32, idx: u32) -> u32 {
    let flat = ch * 65536u + min(idx, 65535u);
    return unpack_u16(frame_tone_lut[flat >> 1u], flat);
}

fn grad_lut_at(ch: u32, idx: u32) -> u32 {
    let flat = ch * 65536u + min(idx, 65535u);
    return unpack_u16(frame_grad_lut[flat >> 1u], flat);
}

fn apply_basic_channel(v: u32) -> u32 {
    let x = f32(v) / 65535.0;
    let lin = clamp(pow(x, 2.2) * params.exposure_gain, 0.0, 1.0);
    let enc = pow(lin, 1.0 / 2.2);
    let one_m = 1.0 - enc;
    var y = enc + 0.15 * params.blacks * one_m * one_m * one_m;
    let yc = clamp(y, 0.0, 1.0);
    y = y + 0.15 * params.whites * yc * yc * yc;
    let y2 = clamp(y, 0.0, 1.0);
    let out_f = clamp(y2 - 0.15 * params.contrast * sin(6.28318530718 * y2), 0.0, 1.0);
    return u32(round(out_f * 65535.0));
}

fn orient_coord(sx: u32, sy: u32) -> vec2<u32> {
    let w = params.src_w;
    let h = params.src_h;
    var dx: u32;
    var dy: u32;
    if (params.turns == 1u) {
        dx = h - 1u - sy;
        dy = sx;
    } else if (params.turns == 2u) {
        dx = w - 1u - sx;
        dy = h - 1u - sy;
    } else if (params.turns == 3u) {
        dx = sy;
        dy = w - 1u - sx;
    } else {
        dx = sx;
        dy = sy;
    }
    if (params.flip_h != 0u) {
        dx = params.dst_w - 1u - dx;
    }
    if (params.flip_v != 0u) {
        dy = params.dst_h - 1u - dy;
    }
    return vec2<u32>(dx, dy);
}

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = gid.x;
    let sy = gid.y;
    if (sx >= params.src_w || sy >= params.src_h) {
        return;
    }

    let raw = textureLoad(raw_tex, vec2<i32>(i32(sx), i32(sy)), 0);
    let base_only = (params.flags & 8u) != 0u;
    let in_frame = !base_only
        && sx >= params.fx0 && sx < params.fx1
        && sy >= params.fy0 && sy < params.fy1;

    var r: u32;
    var g: u32;
    var b: u32;

    if (!in_frame) {
        r = base_lut_at(0u, raw.r);
        g = base_lut_at(1u, raw.g);
        b = base_lut_at(2u, raw.b);
    } else {
        r = tone_lut_at(0u, raw.r);
        g = tone_lut_at(1u, raw.g);
        b = tone_lut_at(2u, raw.b);

        if ((params.flags & 1u) != 0u) {
            r = grad_lut_at(0u, r);
            g = grad_lut_at(1u, g);
            b = grad_lut_at(2u, b);
        }

        if ((params.flags & 2u) != 0u) {
            r = apply_basic_channel(r);
            g = apply_basic_channel(g);
            b = apply_basic_channel(b);
        }

        if ((params.flags & 4u) != 0u) {
            // Saturation amount = 0.0 (monochrome), Rec. 601 / imgproc::local::LUMA
            let y = u32(clamp(0.299 * f32(r) + 0.587 * f32(g) + 0.114 * f32(b), 0.0, 65535.0));
            r = y;
            g = y;
            b = y;
        }
    }

    let dst = orient_coord(sx, sy);
    let dst_i = vec2<i32>(i32(dst.x), i32(dst.y));
    textureStore(working_out, dst_i, vec4<u32>(r, g, b, 65535u));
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
