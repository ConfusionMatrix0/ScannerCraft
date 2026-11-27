// Two-stage tone & color compute shaders (Phase 1b):
//
// Pass 1 (`pre_basic`):
//   raw (or pre-cleaned) Rgba16Uint -> [film_color 33³ LUT] -> [tone_input LUT]
//   -> [cms_in AdobeRGB->sRGB] -> [gradation LUT] -> `pre_basic_out` (Rgba16Uint, source coords)
//   (also writes `before_out` when `base_only` flag is set).
//
// Pass 2 (`post_basic`):
//   reads `pre_basic_in` (source coords) + optional 1/4-res blurred luma (`blur_tex`),
//   applies BasicTone (Exposure, Shadows/Highlights, Blacks, Whites, Contrast) + monochrome
//   saturation, orients to display coords, and writes `working_out` (Rgba16Uint) and
//   `display_out` (Rgba8Unorm).

struct PreParams {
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
    // flags:
    // bit 0: has_frame_grad
    // bit 1: has_film_color
    // bit 2: has_cms_in (AdobeRGB -> sRGB)
    // bit 3: base_only (renders `before` directly in display orientation)
    // bit 4: input_is_post_dust (raw_tex already has film_color + tone_input + dust applied inside frame)
    flags: u32,
    film_strength: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var<uniform> p: PreParams;
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
@group(0) @binding(2) var<storage, read> base_lut: array<u32>;
@group(0) @binding(3) var<storage, read> frame_tone_lut: array<u32>;
@group(0) @binding(4) var<storage, read> frame_grad_lut: array<u32>;
// 33^3 * 4 floats (rgba, a unused) for Slide Film dye LUT
@group(0) @binding(5) var<storage, read> film_lut: array<vec4<f32>>;
@group(0) @binding(6) var pre_basic_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(7) var before_disp_out: texture_storage_2d<rgba8unorm, write>;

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

fn film_node(ri: u32, gi: u32, bi: u32) -> vec3<f32> {
    return film_lut[(ri * 33u + gi) * 33u + bi].xyz;
}

fn apply_film_color(rgb_u16: vec3<u32>, strength: f32) -> vec3<u32> {
    let t = vec3<f32>(f32(rgb_u16.x), f32(rgb_u16.y), f32(rgb_u16.z)) / 65535.0;
    // log10(x) = log2(x) * 0.30102999566
    let d = -log2(max(t, vec3<f32>(1e-6))) * 0.30102999566;
    let pos = clamp(d / 3.5, vec3<f32>(0.0), vec3<f32>(1.0)) * 32.0;
    let i0 = min(vec3<u32>(pos), vec3<u32>(31u));
    let i1 = i0 + vec3<u32>(1u);
    let f = pos - vec3<f32>(i0);

    let c000 = film_node(i0.x, i0.y, i0.z);
    let c001 = film_node(i0.x, i0.y, i1.z);
    let c010 = film_node(i0.x, i1.y, i0.z);
    let c011 = film_node(i0.x, i1.y, i1.z);
    let c100 = film_node(i1.x, i0.y, i0.z);
    let c101 = film_node(i1.x, i0.y, i1.z);
    let c110 = film_node(i1.x, i1.y, i0.z);
    let c111 = film_node(i1.x, i1.y, i1.z);

    let c00 = mix(c000, c001, f.z);
    let c01 = mix(c010, c011, f.z);
    let c10 = mix(c100, c101, f.z);
    let c11 = mix(c110, c111, f.z);
    let c0 = mix(c00, c01, f.y);
    let c1 = mix(c10, c11, f.y);
    let lut_v = mix(c0, c1, f.x);

    let mixed = clamp(mix(t, lut_v, strength), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec3<u32>(round(mixed * 65535.0));
}

fn srgb_encode_ch(v: f32) -> f32 {
    if (v <= 0.0031308) {
        return 12.92 * v;
    } else {
        return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
    }
}

fn apply_adobe_to_srgb(rgb_u16: vec3<u32>) -> vec3<u32> {
    let a = vec3<f32>(f32(rgb_u16.x), f32(rgb_u16.y), f32(rgb_u16.z)) / 65535.0;
    let lin = pow(clamp(a, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.19921875));
    let sr = clamp(1.3983556 * lin.x - 0.3983556 * lin.y, 0.0, 1.0);
    let sg = clamp(lin.y, 0.0, 1.0);
    let sb = clamp(-0.0429383 * lin.y + 1.0429383 * lin.z, 0.0, 1.0);
    let enc = vec3<f32>(srgb_encode_ch(sr), srgb_encode_ch(sg), srgb_encode_ch(sb));
    return vec3<u32>(round(clamp(enc, vec3<f32>(0.0), vec3<f32>(1.0)) * 65535.0));
}

fn orient_pre(sx: u32, sy: u32) -> vec2<u32> {
    let w = p.src_w;
    let h = p.src_h;
    var dx: u32;
    var dy: u32;
    if (p.turns == 1u) {
        dx = h - 1u - sy;
        dy = sx;
    } else if (p.turns == 2u) {
        dx = w - 1u - sx;
        dy = h - 1u - sy;
    } else if (p.turns == 3u) {
        dx = sy;
        dy = w - 1u - sx;
    } else {
        dx = sx;
        dy = sy;
    }
    if (p.flip_h != 0u) {
        dx = p.dst_w - 1u - dx;
    }
    if (p.flip_v != 0u) {
        dy = p.dst_h - 1u - dy;
    }
    return vec2<u32>(dx, dy);
}

@compute @workgroup_size(16, 16, 1)
fn pre_basic(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = gid.x;
    let sy = gid.y;
    if (sx >= p.src_w || sy >= p.src_h) {
        return;
    }

    let raw = textureLoad(raw_tex, vec2<i32>(i32(sx), i32(sy)), 0);
    let base_only = (p.flags & 8u) != 0u;
    let post_dust = (p.flags & 16u) != 0u;
    let in_frame = !base_only
        && sx >= p.fx0 && sx < p.fx1
        && sy >= p.fy0 && sy < p.fy1;

    var rgb = vec3<u32>(raw.r, raw.g, raw.b);

    if (!in_frame) {
        if (!post_dust || base_only) {
            rgb = vec3<u32>(
                base_lut_at(0u, rgb.x),
                base_lut_at(1u, rgb.y),
                base_lut_at(2u, rgb.z),
            );
        }
    } else {
        if (!post_dust) {
            if ((p.flags & 2u) != 0u) {
                rgb = apply_film_color(rgb, p.film_strength);
            }
            rgb = vec3<u32>(
                tone_lut_at(0u, rgb.x),
                tone_lut_at(1u, rgb.y),
                tone_lut_at(2u, rgb.z),
            );
        }
        if ((p.flags & 4u) != 0u) {
            rgb = apply_adobe_to_srgb(rgb);
        }
        if ((p.flags & 1u) != 0u) {
            rgb = vec3<u32>(
                grad_lut_at(0u, rgb.x),
                grad_lut_at(1u, rgb.y),
                grad_lut_at(2u, rgb.z),
            );
        }
    }

    if (base_only) {
        let dst = orient_pre(sx, sy);
        textureStore(
            before_disp_out,
            vec2<i32>(i32(dst.x), i32(dst.y)),
            vec4<f32>(
                f32(rgb.x >> 8u) / 255.0,
                f32(rgb.y >> 8u) / 255.0,
                f32(rgb.z >> 8u) / 255.0,
                1.0,
            ),
        );
    } else {
        textureStore(pre_basic_out, vec2<i32>(i32(sx), i32(sy)), vec4<u32>(rgb, 65535u));
    }
}

// --------------------------------------------------------------------------- Pass 2: post_basic

struct PostParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fx0: u32,
    fy0: u32,
    fx1: u32,
    fy1: u32,
    blur_w: u32,
    blur_h: u32,
    turns: u32,
    flip_h: u32,
    flip_v: u32,
    // bit 0: has_basic
    // bit 1: has_local (shadows != 0 || highlights != 0)
    // bit 2: desaturate_mono
    flags: u32,
    exposure_gain: f32,
    blacks: f32,
    whites: f32,
    contrast: f32,
    shadows: f32,
    highlights: f32,
}

@group(0) @binding(0) var<uniform> q: PostParams;
@group(0) @binding(1) var pre_basic_in: texture_2d<u32>;
@group(0) @binding(2) var blur_in: texture_2d<f32>;
@group(0) @binding(3) var working_out: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(4) var display_out: texture_storage_2d<rgba8unorm, write>;

fn sample_blur_bilinear(u: f32, v: f32) -> f32 {
    let bw = f32(q.blur_w);
    let bh = f32(q.blur_h);
    let fx = clamp(u * bw - 0.5, 0.0, bw - 1.0);
    let fy = clamp(v * bh - 0.5, 0.0, bh - 1.0);
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let x1 = min(x0 + 1, i32(q.blur_w) - 1);
    let y1 = min(y0 + 1, i32(q.blur_h) - 1);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let a = textureLoad(blur_in, vec2<i32>(x0, y0), 0).r;
    let b = textureLoad(blur_in, vec2<i32>(x1, y0), 0).r;
    let c = textureLoad(blur_in, vec2<i32>(x0, y1), 0).r;
    let d = textureLoad(blur_in, vec2<i32>(x1, y1), 0).r;
    return mix(mix(a, b, tx), mix(c, d, tx), ty);
}

fn apply_basic_ch(v: u32, local_gain: f32) -> u32 {
    let x = f32(v) / 65535.0;
    let lin = clamp(pow(x, 2.2) * q.exposure_gain * local_gain, 0.0, 1.0);
    let enc = pow(lin, 1.0 / 2.2);
    let one_m = 1.0 - enc;
    var y = enc + 0.15 * q.blacks * one_m * one_m * one_m;
    let yc = clamp(y, 0.0, 1.0);
    y = y + 0.15 * q.whites * yc * yc * yc;
    let y2 = clamp(y, 0.0, 1.0);
    let out_f = clamp(y2 - 0.15 * q.contrast * sin(6.28318530718 * y2), 0.0, 1.0);
    return u32(round(out_f * 65535.0));
}

fn orient_post(sx: u32, sy: u32) -> vec2<u32> {
    let w = q.src_w;
    let h = q.src_h;
    var dx: u32;
    var dy: u32;
    if (q.turns == 1u) {
        dx = h - 1u - sy;
        dy = sx;
    } else if (q.turns == 2u) {
        dx = w - 1u - sx;
        dy = h - 1u - sy;
    } else if (q.turns == 3u) {
        dx = sy;
        dy = w - 1u - sx;
    } else {
        dx = sx;
        dy = sy;
    }
    if (q.flip_h != 0u) {
        dx = q.dst_w - 1u - dx;
    }
    if (q.flip_v != 0u) {
        dy = q.dst_h - 1u - dy;
    }
    return vec2<u32>(dx, dy);
}

@compute @workgroup_size(16, 16, 1)
fn post_basic(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = gid.x;
    let sy = gid.y;
    if (sx >= q.src_w || sy >= q.src_h) {
        return;
    }

    let px = textureLoad(pre_basic_in, vec2<i32>(i32(sx), i32(sy)), 0);
    var r = px.r;
    var g = px.g;
    var b = px.b;

    let in_frame = sx >= q.fx0 && sx < q.fx1 && sy >= q.fy0 && sy < q.fy1;
    if (in_frame) {
        if ((q.flags & 1u) != 0u) {
            var local_gain = 1.0;
            if ((q.flags & 2u) != 0u) {
                let y = (0.2126 * f32(r) + 0.7152 * f32(g) + 0.0722 * f32(b)) / 65535.0;
                let u = (f32(sx - q.fx0) + 0.5) / max(f32(q.fx1 - q.fx0), 1.0);
                let v = (f32(sy - q.fy0) + 0.5) / max(f32(q.fy1 - q.fy0), 1.0);
                let b_y = sample_blur_bilinear(u, v);
                let l = clamp(0.6 * b_y + 0.4 * y, 0.0, 1.0);
                let om = 1.0 - l;
                let ev = 1.5 * (q.shadows * om * om * om + q.highlights * l * l * l);
                local_gain = pow(2.0, ev);
            }
            r = apply_basic_ch(r, local_gain);
            g = apply_basic_ch(g, local_gain);
            b = apply_basic_ch(b, local_gain);
        }
        if ((q.flags & 4u) != 0u) {
            let y = u32(clamp(0.299 * f32(r) + 0.587 * f32(g) + 0.114 * f32(b), 0.0, 65535.0));
            r = y;
            g = y;
            b = y;
        }
    }

    let dst = orient_post(sx, sy);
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
