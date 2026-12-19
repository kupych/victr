// ViCTR — Physically based CRT television simulator (WGSL / wgpu)
//
// Signal textures are one NTSC field: 910 samples/line (4x subcarrier,
// 14.318 MHz) by 263 lines, including horizontal/vertical blanking and sync.

const SW: f32 = 910.0;
const NL: f32 = 263.0;
const SW_I: i32 = 910;
const NL_I: i32 = 263;
const ACT0: f32 = 134.0;
const ACT1: f32 = 887.0;
const VACT0: f32 = 21.0;
const VLINES: f32 = 240.0;
const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

// Packed 16-byte-aligned uniform block shared across all CRT pipeline passes.
struct Uniforms {
    // 0: time, field_phase, img_aspect, burn_rate_eff
    p0: vec4<f32>,
    // 1: frame, pattern, src_w, src_h
    u0: vec4<u32>,
    // 2: field, interlaced, vcr, has_img
    i0: vec4<i32>,
    // 3: input, comb, mask, bezel
    i1: vec4<i32>,
    // 4: flat.rgb, reset_trails (0 or 1)
    flat_reset: vec4<f32>,
    // 5: luma_sigma, i_sigma, q_sigma, chroma_delay
    bb0: vec4<f32>,
    // 6: vcr_sharp, tape_noise, chroma_noise, dropout
    bb1: vec4<f32>,
    // 7: snow, noise, ghost_amp, ghost_delay
    ch0: vec4<f32>,
    // 8: interf_amp, interf_freq, hum, impulse
    ch1: vec4<f32>,
    // 9: fine_tune, contrast, brightness, color
    dec0: vec4<f32>,
    // 10: tint, sharp, killer, rx_chroma_sigma
    dec1: vec4<f32>,
    // 11: view.xyz, curv
    view_curv: vec4<f32>,
    // 12: view_px.xy, corner, hsize
    vp0: vec4<f32>,
    // 13: vsize, hpos, vpos, pin
    geom0: vec4<f32>,
    // 14: breath, vphase, field_shift, overscan
    geom1: vec4<f32>,
    // 15: ripple, conv_dyn, spot, spot_h
    geom2: vec4<f32>,
    // 16: conv_r.xy, conv_b.xy
    conv: vec4<f32>,
    // 17: bloom, gamma, pitch, bm
    tube0: vec4<f32>,
    // 18: mask_strength, anti_moire, wire, purity
    tube1: vec4<f32>,
    // 19: purity_seed.xy, burn_amt, sat
    tube2: vec4<f32>,
    // 20: degauss.xyz, abl
    degauss_abl: vec4<f32>,
    // 21: focus.rgb, _pad
    focus: vec4<f32>,
    // 22: emission.rgb, _pad
    emission: vec4<f32>,
    // 23: cutoff.rgb, _pad
    cutoff: vec4<f32>,
    // 24: imax.rgb, _pad
    imax: vec4<f32>,
    // 25: collapse.xyzw
    collapse: vec4<f32>,
    // 26: decay.rgb, eye_k
    pers0: vec4<f32>,
    // 27: frac.rgb, tail_gain
    pers1: vec4<f32>,
    // 28: tau_fast.rgb, scan_phase
    scan0: vec4<f32>,
    // 29: tau_slow.rgb, scan_w
    scan1: vec4<f32>,
    // 30: scan_a, eye_k_eff, scan_mode (0/1), _pad
    scan2: vec4<f32>,
    // 31..33: phosphor matrix columns
    phos0: vec4<f32>,
    phos1: vec4<f32>,
    phos2: vec4<f32>,
    // 34: diffuse, halation, ambient, reflect
    glass0: vec4<f32>,
    // 35: vignette, exposure, blur_sigma_h, blur_sigma_w
    glass1: vec4<f32>,
    // 36: glass.rgb, badge_on (1.0 when pre-broadcast network bug t1 is active)
    glass2: vec4<f32>,
    // 37: present_mode (0=SDR unorm, 1=SDR srgb, 2=scRGB nits, 3=Metal EDR, 4=HDR10 PQ), paper_white, peak_nits, ui_white
    hdr0: vec4<f32>,
    // 38: crt_rect_px (x0, y0, w, h) inside full window for PRESENT
    crt_rect: vec4<f32>,
    // 39: blur_dir.xy, blur_px.xy
    blur_p: vec4<f32>,
};

@group(0) @binding(0) var<uniform> U: Uniforms;
@group(0) @binding(1) var s_linear: sampler;
@group(0) @binding(2) var s_nearest: sampler;
@group(0) @binding(3) var s_repeat_x: sampler;
@group(0) @binding(4) var t_lines: texture_2d<f32>;
@group(0) @binding(5) var t_osd: texture_2d<f32>;
@group(1) @binding(0) var t0: texture_2d<f32>;
@group(1) @binding(1) var t1: texture_2d<f32>;
@group(1) @binding(2) var t2: texture_2d<f32>;
@group(1) @binding(3) var t3: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

// ---------------------------------------------------------------- helpers
fn gl_mod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

fn wrap_i(x: i32, n: i32) -> i32 {
    return ((x % n) + n) % n;
}

fn hashu(x_in: u32) -> u32 {
    var x = x_in;
    x = x ^ (x >> 16u); x = x * 0x7feb352du;
    x = x ^ (x >> 15u); x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

fn rnd3(a: u32, b: u32, c: u32) -> f32 {
    return f32(hashu(a ^ hashu((b + 0x9e3779b9u) ^ hashu(c + 0x85ebca6bu)))) * (1.0 / 4294967296.0);
}

fn gauss3(a: u32, b: u32, c: u32) -> f32 {
    let u1 = max(rnd3(a, b, c), 1e-7);
    let u2 = rnd3(a + 7919u, b, c + 104729u);
    return sqrt(-2.0 * log(u1)) * cos(TAU * u2);
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += vec3<f32>(dot(p3, vec3<f32>(p3.y, p3.z, p3.x) + vec3<f32>(33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash12(i);
    let b = hash12(i + vec2<f32>(1.0, 0.0));
    let c = hash12(i + vec2<f32>(0.0, 1.0));
    let d = hash12(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn rgb2yiq(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(c, vec3<f32>(0.299, 0.587, 0.114)),
        dot(c, vec3<f32>(0.5959, -0.2746, -0.3213)),
        dot(c, vec3<f32>(0.2115, -0.5227, 0.3112)),
    );
}

fn yiq2rgb(y: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        y.x + 0.9563 * y.y + 0.6210 * y.z,
        y.x - 0.2721 * y.y - 0.6474 * y.z,
        y.x - 1.1070 * y.y + 1.7046 * y.z,
    );
}

// Top-down pixel coord -> faceplate position (units: half the picture height, -1=top, +1=bottom).
fn faceFromPixel(fragxy: vec2<f32>, vpx: vec2<f32>, view: vec3<f32>, curv: f32) -> vec2<f32> {
    let ndc = fragxy / vpx * 2.0 - 1.0;
    let p = vec2<f32>(ndc.x * vpx.x / vpx.y, ndc.y) * view.z + view.xy;
    let r2 = dot(p, p);
    return p * (1.0 + curv * r2);
}

fn tubeSDF(f: vec2<f32>, corner: f32) -> f32 {
    let b = vec2<f32>(4.0 / 3.0, 1.0);
    let q = abs(f) - b + vec2<f32>(corner);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - corner;
}

// ---------------------------------------------------------------- 1. SOURCE
fn pat_bars(uv: vec2<f32>) -> vec3<f32> {
    let idx = i32(clamp(floor(uv.x * 7.0), 0.0, 6.0));
    var top = array<vec3<f32>, 7>(
        vec3<f32>(0.75), vec3<f32>(0.75, 0.75, 0.0), vec3<f32>(0.0, 0.75, 0.75), vec3<f32>(0.0, 0.75, 0.0),
        vec3<f32>(0.75, 0.0, 0.75), vec3<f32>(0.75, 0.0, 0.0), vec3<f32>(0.0, 0.0, 0.75),
    );
    var mid = array<vec3<f32>, 7>(
        vec3<f32>(0.0, 0.0, 0.75), vec3<f32>(0.0), vec3<f32>(0.75, 0.0, 0.75), vec3<f32>(0.0),
        vec3<f32>(0.0, 0.75, 0.75), vec3<f32>(0.0), vec3<f32>(0.75),
    );
    if uv.y < 0.67 { return top[idx]; }
    if uv.y < 0.75 { return mid[idx]; }
    let x = uv.x * 28.0;
    if x < 5.0 { return vec3<f32>(0.0, 0.16, 0.30); }
    if x < 10.0 { return vec3<f32>(1.0); }
    if x < 15.0 { return vec3<f32>(0.20, 0.0, 0.42); }
    if x < 20.0 { return vec3<f32>(0.0); }
    if x < 21.33 { return vec3<f32>(-0.04); }
    if x < 22.67 { return vec3<f32>(0.0); }
    if x < 24.0 { return vec3<f32>(0.04); }
    return vec3<f32>(0.0);
}

fn pat_crosshatch(uv: vec2<f32>, sz: vec2<f32>) -> vec3<f32> {
    let px = floor(uv * sz);
    let cell = sz / vec2<f32>(16.0, 12.0);
    let m = vec2<f32>(gl_mod(px.x, cell.x), gl_mod(px.y, cell.y));
    var c = vec3<f32>(0.0);
    if m.x < 1.0 || m.y < 1.0 || px.x >= sz.x - 1.0 || px.y >= sz.y - 1.0 { c = vec3<f32>(1.0); }
    let cc = abs(m - cell * 0.5);
    if cc.x < 1.0 && cc.y < 1.0 { c = vec3<f32>(1.0); }
    let p = (uv - 0.5) * vec2<f32>(4.0 / 3.0, 1.0);
    let r = length(p);
    let pxs = 1.0 / sz.y;
    if abs(r - 0.42) < pxs * 0.8 { c = vec3<f32>(1.0); }
    return c;
}

fn pat_chart(uv: vec2<f32>) -> vec3<f32> {
    let p = (uv - 0.5) * vec2<f32>(4.0 / 3.0, 1.0);
    let g = abs(fract(p * 8.0 + 0.5) - 0.5);
    var c = vec3<f32>(0.42);
    if min(g.x, g.y) < 0.035 { c = vec3<f32>(0.85); }
    if abs(p.x) > 0.5 && abs(p.y) > 0.3 {
        if p.x < 0.0 && p.y < 0.0 { c = vec3<f32>(0.8, 0.05, 0.05); }
        if p.x > 0.0 && p.y < 0.0 { c = vec3<f32>(0.05, 0.8, 0.05); }
        if p.x < 0.0 && p.y > 0.0 { c = vec3<f32>(0.05, 0.05, 0.8); }
        if p.x > 0.0 && p.y > 0.0 { c = vec3<f32>(0.9); }
    }
    let r = length(p);
    if r < 0.46 {
        let y = p.y;
        let x = (p.x + 0.46) / 0.92;
        if y < -0.30 {
            let idx = i32(clamp(floor(x * 6.0), 0.0, 5.0));
            var hues = array<vec3<f32>, 6>(
                vec3<f32>(0.75, 0.75, 0.0), vec3<f32>(0.0, 0.75, 0.75), vec3<f32>(0.0, 0.75, 0.0),
                vec3<f32>(0.75, 0.0, 0.75), vec3<f32>(0.75, 0.0, 0.0), vec3<f32>(0.0, 0.0, 0.75),
            );
            c = hues[idx];
        } else if y < -0.15 {
            c = vec3<f32>(floor(x * 8.0) / 7.0);
        } else if y < 0.15 {
            let idx = i32(clamp(floor(x * 6.0), 0.0, 5.0));
            var mhz = array<f32, 6>(0.5, 1.0, 2.0, 3.0, 3.58, 4.2);
            let u = p.x * 0.75 + 0.5;
            c = vec3<f32>(0.5 + 0.4 * sin(TAU * u * mhz[idx] * 52.6));
        } else if y < 0.30 {
            c = vec3<f32>(0.0);
            if abs(p.x) < 0.06 { c = vec3<f32>(1.0); }
            if abs(p.x - 0.25) < 0.004 || abs(p.x + 0.25) < 0.004 { c = vec3<f32>(1.0); }
        } else {
            c = mix(vec3<f32>(0.85, 0.55, 0.42), vec3<f32>(0.35, 0.18, 0.12), x);
        }
        if abs(r - 0.455) < 0.006 { c = vec3<f32>(1.0); }
    }
    return c;
}

fn pat_demo(uv: vec2<f32>, sz: vec2<f32>, t: f32) -> vec3<f32> {
    let p = (uv - 0.5) * vec2<f32>(4.0 / 3.0, 1.0);
    let hz = 0.12;
    var c: vec3<f32>;
    if p.y < hz {
        let k = clamp((p.y + 0.5) / (hz + 0.5), 0.0, 1.0);
        c = mix(vec3<f32>(0.05, 0.02, 0.18), vec3<f32>(0.95, 0.35, 0.45), k * k);
        let st = floor(uv * sz * 0.5);
        let s = hash12(st);
        if s > 0.992 && k < 0.6 { c += vec3<f32>(0.8) * (0.6 + 0.4 * sin(t * 3.0 + s * 100.0)); }
        let sc = p - vec2<f32>(0.0, -0.02);
        if length(sc) < 0.2 {
            let sun = mix(vec3<f32>(1.0, 0.92, 0.3), vec3<f32>(1.0, 0.25, 0.55), clamp((sc.y + 0.2) / 0.4, 0.0, 1.0));
            let gap = sc.y > 0.0 && fract(sc.y * 22.0 - t * 0.6) < (sc.y * 3.0);
            if !gap { c = sun; }
        }
        let h = 0.05 + 0.035 * sin(p.x * 7.0 + 1.0) + 0.02 * sin(p.x * 19.0 + 2.3);
        if p.y > hz - h { c = vec3<f32>(0.16, 0.04, 0.28); }
    } else {
        let dz = p.y - hz;
        let z = 0.18 / max(dz, 1e-3);
        let gx = p.x * z;
        let gz = z + t * 2.0;
        let lw = 0.04 * z;
        let lx = abs(fract(gx * 1.5) - 0.5);
        let lz = abs(fract(gz * 0.75) - 0.5);
        c = vec3<f32>(0.03, 0.0, 0.10);
        let glow = smoothstep(0.08 + lw * 0.1, 0.0, min(lx, lz));
        c = mix(c, vec3<f32>(1.0, 0.2, 0.85), glow);
    }
    let bc = vec2<f32>(0.45 * sin(t * 0.9), 0.30 - abs(sin(t * 2.1)) * 0.42);
    let d = p - bc;
    let br = 0.075;
    if length(d) < br {
        let q = d / br;
        let zz = sqrt(max(1.0 - dot(q, q), 0.0));
        let tex = vec2<f32>(atan2(q.x, zz) + t * 2.0, asin(clamp(q.y, -1.0, 1.0)));
        let ch = gl_mod(floor(tex.x * 2.5) + floor(tex.y * 2.5), 2.0) < 1.0;
        let bcol = select(vec3<f32>(0.9, 0.05, 0.1), vec3<f32>(1.0), ch);
        let lit = 0.35 + 0.65 * clamp(dot(vec3<f32>(q, zz), normalize(vec3<f32>(-0.5, -0.6, 0.7))), 0.0, 1.0);
        c = bcol * lit;
    }
    let sx = fract(t * 0.35) * 1.8 - 0.9;
    let sp = abs(p - vec2<f32>(sx, -0.40));
    if max(sp.x, sp.y) < 0.03 { c = vec3<f32>(0.2, 1.0, 0.9); }
    return c;
}

fn pat_motion(uv: vec2<f32>, t: f32) -> vec3<f32> {
    let p = (uv - 0.5) * vec2<f32>(4.0 / 3.0, 1.0);
    var c = vec3<f32>(0.0);
    let bx = sin(t * 2.0) * 0.6;
    if abs(p.x - bx) < 0.02 && p.y < -0.1 { c = vec3<f32>(1.0); }
    let a = t * 1.3;
    let dir = vec2<f32>(cos(a), sin(a));
    let along = dot(p - vec2<f32>(0.0, 0.18), dir);
    let across = abs(dot(p - vec2<f32>(0.0, 0.18), vec2<f32>(-dir.y, dir.x)));
    if along > 0.0 && along < 0.25 && across < 0.006 { c = vec3<f32>(1.0); }
    for (var i: i32 = 0; i < 3; i += 1) {
        let fi = f32(i);
        let x = fract(t * (0.2 + 0.15 * fi)) * 2.4 - 1.2;
        var col = vec3<f32>(0.0, 0.0, 1.0);
        if i == 0 { col = vec3<f32>(1.0, 0.0, 0.0); }
        else if i == 1 { col = vec3<f32>(0.0, 1.0, 0.0); }
        if abs(p.y - (-0.05 + 0.1 * fi)) < 0.035 && abs(p.x - x) < 0.035 { c = col; }
    }
    return c;
}

fn pat_ramp(uv: vec2<f32>) -> vec3<f32> {
    if uv.y < 0.4 { return vec3<f32>(uv.x); }
    if uv.y < 0.6 {
        let x = uv.x * 10.0;
        if x > 3.0 && x < 4.0 { return vec3<f32>(-0.04); }
        if x > 4.5 && x < 5.5 { return vec3<f32>(0.04); }
        if x > 6.0 && x < 7.0 { return vec3<f32>(0.08); }
        return vec3<f32>(0.0);
    }
    return vec3<f32>(floor(uv.x * 11.0) / 10.0);
}

fn pat_image(uv: vec2<f32>) -> vec3<f32> {
    if U.i0.w == 0 { return vec3<f32>(0.1); }
    let ta = 4.0 / 3.0;
    let raw_aspect = U.p0.z;
    let crop_fill = raw_aspect < 0.0;
    let img_aspect = abs(raw_aspect);
    var q = uv;
    if crop_fill {
        // Pan-and-scan crop to fill the 4:3 CRT screen without letterbox/pillarbox bars
        if img_aspect > ta {
            let w = ta / img_aspect;
            q.x = (uv.x - 0.5) * w + 0.5;
        } else {
            let h = img_aspect / ta;
            q.y = (uv.y - 0.5) * h + 0.5;
        }
    } else if img_aspect > ta {
        let h = ta / img_aspect;
        q.y = (uv.y - 0.5) / h + 0.5;
    } else {
        let w = img_aspect / ta;
        q.x = (uv.x - 0.5) / w + 0.5;
    }
    if q.x < 0.0 || q.x > 1.0 || q.y < 0.0 || q.y > 1.0 { return vec3<f32>(0.0); }
    return textureSampleLevel(t0, s_linear, q, 0.0).rgb;
}

@fragment
fn fs_source(in: VsOut) -> @location(0) vec4<f32> {
    let sz = vec2<f32>(f32(U.u0.z), f32(U.u0.w));
    let uv = in.pos.xy / sz;
    let pat = U.u0.y;
    var c: vec3<f32>;
    if pat == 0u { c = pat_bars(uv); }
    else if pat == 1u { c = pat_crosshatch(uv, sz); }
    else if pat == 2u { c = pat_chart(uv); }
    else if pat == 3u { c = pat_demo(uv, sz, U.p0.x); }
    else if pat == 4u { c = pat_motion(uv, U.p0.x); }
    else if pat == 5u { c = pat_ramp(uv); }
    else if pat == 6u { c = U.flat_reset.rgb; }
    else { c = pat_image(uv); }
    // Pre-broadcast TV station network bug ("DOG"): composited before NTSC/RF encoding
    // so it inherits authentic composite chroma bleed, RF snow, ghosting, scanlines & bloom.
    if U.glass2.w > 0.5 {
        let bug = textureSampleLevel(t1, s_linear, uv, 0.0);
        c = c * (1.0 - bug.a) + bug.rgb;
    }
    return vec4<f32>(c, 1.0);
}

// ---------------------------------------------------------------- 2. BASEBAND
// t0 = src, t1 = lines
fn srcAt(n: f32, l: f32) -> vec3<f32> {
    if n < ACT0 || n >= ACT1 { return vec3<f32>(0.0); }
    let lv = l - VACT0;
    if lv < 0.0 || lv >= VLINES { return vec3<f32>(0.0); }
    let sz = vec2<f32>(f32(U.u0.z), f32(U.u0.w));
    let u = (n - ACT0) / (ACT1 - ACT0);
    let foff = select(0.0, f32(U.i0.x) * 0.5, U.i0.y == 1);
    let row = floor((lv + foff) * sz.y / VLINES);
    let px = vec2<i32>(
        i32(clamp(floor(u * sz.x), 0.0, sz.x - 1.0)),
        i32(clamp(row, 0.0, sz.y - 1.0)),
    );
    let yiq = rgb2yiq(textureLoad(t0, px, 0).rgb);
    return vec3<f32>(0.075 + 0.925 * yiq.x, 0.925 * yiq.y, 0.925 * yiq.z);
}

@fragment
fn fs_baseband(in: VsOut) -> @location(0) vec4<f32> {
    let n = floor(in.pos.x);
    let l = floor(in.pos.y);
    let ys = max(U.bb0.x, 0.05);
    let is_ = max(U.bb0.y, 0.05);
    let qs = max(U.bb0.z, 0.05);
    let chroma_delay = U.bb0.w;
    var wy = 0.0; var wi = 0.0; var wq = 0.0; var ww = 0.0;
    var y = 0.0; var yw = 0.0; var ci = 0.0; var cq = 0.0;
    for (var j: i32 = -14; j <= 14; j += 1) {
        let fj = f32(j);
        let s = srcAt(n + fj, l);
        let ky = exp(-0.5 * fj * fj / (ys * ys));
        let kw = exp(-0.5 * fj * fj / 6.25);
        y += s.x * ky; wy += ky;
        yw += s.x * kw; ww += kw;
        let sc = srcAt(n + fj - chroma_delay, l);
        let ki = exp(-0.5 * fj * fj / (is_ * is_));
        let kq = exp(-0.5 * fj * fj / (qs * qs));
        ci += sc.y * ki; wi += ki;
        cq += sc.z * kq; wq += kq;
    }
    y /= wy; yw /= ww; ci /= wi; cq /= wq;
    let is_active = n >= ACT0 && n < ACT1 && l >= VACT0 && l < VACT0 + VLINES;
    if U.i0.z == 1 && is_active {
        let li = clamp(i32(l), 0, NL_I - 1);
        let L0 = textureLoad(t_lines, vec2<i32>(li, 0), 0);
        let L1 = textureLoad(t_lines, vec2<i32>(li, 1), 0);
        let tn = L0.y;
        y += U.bb1.x * (y - yw);
        let un = u32(max(n, 0.0));
        let ul = u32(max(l, 0.0));
        let fr = U.u0.x;
        let g = 0.65 * gauss3(un, ul, fr) + 0.35 * gauss3(un + 1u, ul, fr);
        y += U.bb1.y * (1.0 + L1.y) * g * 0.08;
        let cn1 = vnoise(vec2<f32>(n / 22.0, l * 3.1 + f32(fr) * 17.0)) - 0.5;
        let cn2 = vnoise(vec2<f32>(n / 22.0 + 50.0, l * 3.1 + f32(fr) * 17.0)) - 0.5;
        ci += U.bb1.z * cn1 * 0.25;
        cq += U.bb1.z * cn2 * 0.25;
        if tn > 0.001 {
            let streak = gauss3(un / 3u, ul, fr + 31u);
            let bright = step(0.55, rnd3(un / 40u, ul, fr + 3u));
            let noisy = 0.45 + 0.35 * streak + 0.5 * bright;
            y = mix(y, noisy, clamp(tn, 0.0, 1.0) * 0.85);
            ci *= 1.0 - tn;
            cq *= 1.0 - tn;
        }
        let pr = U.bb1.w * 0.02 * (1.0 + 12.0 * tn);
        if rnd3(ul, fr, 77u) < pr {
            let st = rnd3(ul, fr, 78u) * SW;
            let ln = 6.0 + rnd3(ul, fr, 79u) * 90.0;
            if n > st && n < st + ln {
                y = 0.85 + 0.15 * rnd3(un, ul, fr);
                ci = 0.0;
                cq = 0.0;
            }
        }
    }
    return vec4<f32>(y, ci, cq, select(0.0, 1.0, is_active));
}

// ---------------------------------------------------------------- 3. CHANNEL
// t0 = base
fn linePhase(l: f32) -> f32 {
    return fract(0.5 * l + U.p0.y);
}

fn syncAt(n: f32, l: f32) -> f32 {
    let half_line = SW * 0.5;
    if l < 3.0 || (l >= 6.0 && l < 9.0) {
        return select(0.0, 1.0, gl_mod(n, half_line) < 33.0);
    }
    if l < 6.0 {
        return select(0.0, 1.0, gl_mod(n, half_line) < half_line - 67.0);
    }
    return select(0.0, 1.0, n < 67.0);
}

fn yc_at(n_in: f32, l_in: f32) -> vec2<f32> {
    var n = n_in;
    var l = l_in;
    if n < 0.0 { n += SW; l -= 1.0; }
    if n >= SW { n -= SW; l += 1.0; }
    l = gl_mod(l, NL);
    let b = textureLoad(t0, vec2<i32>(wrap_i(i32(n), SW_I), wrap_i(i32(l), NL_I)), 0);
    if syncAt(n, l) > 0.5 { return vec2<f32>(-0.4, 0.0); }
    let ph = TAU * (n * 0.25 + linePhase(l));
    var c = b.y * cos(ph) + b.z * sin(ph);
    if n >= 76.0 && n < 112.0 && l >= 9.0 { c = 0.2 * cos(ph + PI); }
    return vec2<f32>(b.x, c);
}

fn composite_at(n: f32, l: f32) -> f32 {
    let s = yc_at(n, l);
    var y = s.x;
    var c = s.y;
    if abs(U.dec0.x) > 0.0001 {
        let ft = U.dec0.x;
        c *= clamp(1.0 - ft * 1.3, 0.0, 1.6);
        if ft > 0.0 { y += ft * 0.9 * (s.x - yc_at(n - 3.0, l).x); }
        if ft < 0.0 { c += -ft * 0.12 * sin(TAU * (n + l * SW) * (0.92 / 14.318) + U.p0.x * 9.0); }
    }
    return y + c;
}

fn raw_comp_at(n_in: f32, l_in: f32) -> f32 {
    var n = n_in;
    var l = l_in;
    if n < 0.0 { n += SW; l -= 1.0; }
    if n >= SW { n -= SW; l += 1.0; }
    l = gl_mod(l, NL);
    let s = textureLoad(t0, vec2<i32>(wrap_i(i32(n), SW_I), wrap_i(i32(l), NL_I)), 0).r;
    if abs(U.dec0.x) > 0.0001 {
        let ft = U.dec0.x;
        let prev = textureLoad(t0, vec2<i32>(wrap_i(i32(n - 3.0), SW_I), wrap_i(i32(l), NL_I)), 0).r;
        var out_s = s;
        if ft > 0.0 { out_s += ft * 0.65 * (s - prev); }
        if ft < 0.0 { out_s += -0.12 * sin(TAU * (n + l * SW) * (0.92 / 14.318) + U.p0.x * 9.0); }
        return out_s;
    }
    return s;
}

@fragment
fn fs_channel(in: VsOut) -> @location(0) vec4<f32> {
    let n = floor(in.pos.x);
    let l = floor(in.pos.y);
    let un = u32(max(n, 0.0));
    let ul = u32(max(l, 0.0));
    let fr = U.u0.x;
    let noise = U.ch0.y * gauss3(un, ul, fr * 3u + 1u);
    let inp = U.i1.x;
    let is_raw = U.emission.w > 0.5;
    var outv: vec4<f32>;
    if is_raw || inp <= 1 {
        var s = select(composite_at(n, l), raw_comp_at(n, l), is_raw);
        if inp == 0 {
            if abs(U.ch0.z) > 0.0005 {
                let ghost = select(composite_at(n - U.ch0.w, l), raw_comp_at(n - U.ch0.w, l), is_raw);
                s += U.ch0.z * ghost;
            }
            s += U.ch1.x * sin(TAU * (U.ch1.y * (n + l * SW + 0.37 * SW * NL * f32(fr & 1023u))));
            let hb = sin(TAU * (l / NL + U.p0.x * 0.06));
            s = s * (1.0 + U.ch1.z * 0.22 * hb) + U.ch1.z * 0.05 * hb;
            if rnd3(ul, fr, 5u) < U.ch1.w * 0.06 {
                let c0 = rnd3(ul, fr, 6u) * SW;
                let w0 = 15.0 + rnd3(ul, fr, 7u) * 160.0;
                if abs(n - c0) < w0 {
                    s += select(-0.6, 1.2, rnd3(un, ul, fr) > 0.5) * rnd3(un + 3u, ul, fr);
                }
            }
            let snow = U.ch0.x;
            let g = 1.0 / (1.0 + snow * 1.2);
            s = s * g + snow * g * gauss3(un, ul, fr * 3u) + (1.0 - g) * 0.30;
        }
        outv = vec4<f32>(s + noise, 0.0, 0.0, 0.0);
    } else if inp == 2 {
        let v = yc_at(n, l);
        let n2 = U.ch0.y * gauss3(un, ul, fr * 3u + 2u);
        outv = vec4<f32>(v.x + noise, v.y + n2, 0.0, 0.0);
    } else {
        let b = textureLoad(t0, vec2<i32>(wrap_i(i32(n), SW_I), wrap_i(i32(l), NL_I)), 0);
        let yv = select(b.x, -0.4, syncAt(n, l) > 0.5);
        let n2 = U.ch0.y * gauss3(un, ul, fr * 3u + 2u);
        let n3 = U.ch0.y * gauss3(un, ul, fr * 3u + 4u);
        outv = vec4<f32>(yv + noise, b.y + n2, b.z + n3, 0.0);
    }
    return outv;
}

// ---------------------------------------------------------------- 4. DECODE
// t0 = chan, t1 = lines
fn chanC(n: f32, l: f32) -> f32 {
    let ni = wrap_i(i32(floor(n)), SW_I);
    let li = clamp(i32(floor(l)), 0, NL_I - 1);
    return textureLoad(t0, vec2<i32>(ni, li), 0).r;
}

// 1H (63.555 us = 227.5 subcarrier cycles) glass delay line tap from previous scanline.
// On standard 227.5-cycle NTSC, this lands at (n, l-1). On a 227.333-cycle NES 2C02 line
// (raw composite mode), 227.5 cycles lands at (n - 2/3, l-1); this 3-tap FIR has exact
// DC gain = 1.0 and f_sc gain = -1.0 (180 deg) so 2D comb preserves true 2C02 hues!
fn chanC_1h(n: f32, l: f32) -> f32 {
    if U.emission.w > 0.5 {
        return -0.1830127 * chanC(n - 2.0, l - 1.0)
             +  0.8660254 * chanC(n - 1.0, l - 1.0)
             +  0.3169873 * chanC(n,       l - 1.0);
    }
    return chanC(n, l - 1.0);
}

fn lumaAt(n: f32, l: f32) -> f32 {
    if U.i1.y == 1 { return 0.5 * (chanC(n, l) + chanC_1h(n, l)); }
    return (chanC(n - 4.0, l) + 4.0 * chanC(n - 2.0, l) + 6.0 * chanC(n, l) + 4.0 * chanC(n + 2.0, l) + chanC(n + 4.0, l)) / 16.0;
}

fn chromaAt(n: f32, l: f32) -> f32 {
    if U.i1.y == 1 { return 0.5 * (chanC(n, l) - chanC_1h(n, l)); }
    return chanC(n, l) - lumaAt(n, l);
}

@fragment
fn fs_decode(in: VsOut) -> @location(0) vec4<f32> {
    let n = floor(in.pos.x);
    let l = floor(in.pos.y);
    let li = clamp(i32(l), 0, NL_I - 1);
    let L1 = textureLoad(t_lines, vec2<i32>(li, 1), 0);
    var y = 0.0;
    var ci = 0.0;
    var cq = 0.0;
    let inp = select(U.i1.x, 1, U.emission.w > 0.5);
    if inp == 3 {
        let v = textureLoad(t0, vec2<i32>(wrap_i(i32(n), SW_I), li), 0);
        y = v.x; ci = v.y; cq = v.z;
    } else {
        let sig = max(U.dec1.w, 0.5);
        var wsum = 0.0;
        let phn = L1.x + U.dec1.x;
        for (var j: i32 = -9; j <= 9; j += 1) {
            let fj = f32(j);
            let w = exp(-0.5 * fj * fj / (sig * sig));
            var ch: f32;
            if inp == 2 {
                ch = textureLoad(t0, vec2<i32>(wrap_i(i32(n + fj), SW_I), li), 0).g;
            } else {
                ch = chromaAt(n + fj, l);
            }
            let ph = TAU * ((n + fj) * 0.25 + linePhase(l)) + phn;
            ci += w * 2.0 * ch * cos(ph);
            cq += w * 2.0 * ch * sin(ph);
            wsum += w;
        }
        ci /= wsum;
        cq /= wsum;
        if inp == 2 {
            let a = chanC(n, l);
            let b = 0.5 * (chanC(n - 3.0, l) + chanC(n + 3.0, l));
            y = a + U.dec1.y * (a - b);
        } else {
            let a = lumaAt(n, l);
            let b = 0.5 * (lumaAt(n - 3.0, l) + lumaAt(n + 3.0, l));
            y = a + U.dec1.y * (a - b);
        }
    }
    let yv = (y - 0.075) / 0.925;
    var iq = vec2<f32>(ci, cq) / 0.925 * U.dec0.w * (1.0 - U.dec1.z);
    if inp == 3 {
        let cs = cos(U.dec1.x);
        let sn = sin(U.dec1.x);
        iq = vec2<f32>(cs * iq.x - sn * iq.y, sn * iq.x + cs * iq.y);
    }
    var rgb = yiq2rgb(vec3<f32>(yv, iq.x, iq.y));
    // Color-keyed Red & Hot-Magenta Anomaly Resonance + Creepy-Crawly Pixel Writhing
    // (driven by `/victr/anomaly_glow` in U.imax.w; 0.0 for normal TV; strictly excludes P3 Amber/Green/White/Cyan!)
    let anom = U.imax.w;
    if anom > 0.001 {
        // Strict green-suppression ensures P3 Amber (`g ≈ 0.62*r`) and warning yellow never trigger
        let dom_r = rgb.r - max(rgb.g * 1.55, rgb.b);
        let dom_m = min(rgb.r, rgb.b) - rgb.g * 1.55;
        // Subtle mask covering both glowing crimson/magenta glyphs and their dark cell backgrounds (`#2b060d` / `#2a0526`)
        let bg_anom = smoothstep(0.065, 0.16, max(dom_r, dom_m));
        if bg_anom > 0.001 {
            let t = U.p0.x;
            let cell_x = floor(n / 8.0);
            let cell_y = floor(l / 8.0);
            let cluster = floor(l / 7.0) * 13.0 + floor(n / 48.0) * 31.0;
            let h1 = fract(sin(cluster * 12.9898 + floor(t * 17.0) * 78.233) * 43758.5453);
            let h2 = fract(sin(cluster * 39.346 + floor(t * 7.0) * 11.135) * 24634.6345);
            let surge = select(0.0, 0.95, h1 > 0.84) + select(0.0, 0.45, h2 > 0.62);
            let pulse = 0.5 + 0.5 * sin(t * 11.0 + l * 0.17 + cluster);

            // Creepy-crawly 2-scanline horizontal & vertical sub-glyph insectile writhing (60fps GPU!)
            let slice_id = floor(l / 2.0) * 19.31 + cell_x * 7.13;
            let step_t = floor(t * 21.0);
            let hs_x = fract(sin(slice_id * 12.9898 + step_t * 43.17) * 43758.5453);
            let hs_y = fract(sin((cell_x * 31.7 + cell_y * 17.3) + floor(t * 15.0) * 29.11) * 24634.6345);
            let crawl_x = (sin(l * 1.15 + t * 39.0 + cell_x * 2.3) * 1.55 + (hs_x - 0.5) * 3.8)
                * bg_anom * anom * (1.0 + surge * 1.4);
            let crawl_y = (sin(cell_x * 3.7 + t * 27.0 + cell_y * 5.1) * 0.95 + (hs_y - 0.5) * 2.4)
                * bg_anom * anom * (0.85 + surge * 0.8);

            if inp == 3 && (abs(crawl_x) > 0.25 || abs(crawl_y) > 0.25) {
                let nx = wrap_i(i32(round(n + crawl_x)), SW_I);
                let ny = clamp(li + i32(round(crawl_y)), 0, NL_I - 1);
                let vt = textureLoad(t0, vec2<i32>(nx, ny), 0);
                let yt = (vt.x - 0.075) / 0.925;
                let iqt = vec2<f32>(vt.y, vt.z) / 0.925 * U.dec0.w * (1.0 - U.dec1.z);
                let rgbt = yiq2rgb(vec3<f32>(yt, iqt.x, iqt.y));
                let rt_anom = smoothstep(
                    0.065,
                    0.22,
                    max(rgbt.r - max(rgbt.g * 1.55, rgbt.b), min(rgbt.r, rgbt.b) - rgbt.g * 1.55),
                );
                rgb = mix(rgb, rgbt, rt_anom * 0.92);
            }

            // Recompute strict masks on displaced pixel so mites & bloom track the writhing strokes!
            let dr2 = rgb.r - max(rgb.g * 1.55, rgb.b);
            let dm2 = min(rgb.r, rgb.b) - rgb.g * 1.55;
            let red2 = smoothstep(0.14, 0.46, dr2);
            let mag2 = smoothstep(0.14, 0.44, dm2);
            let anom2 = max(red2, mag2);

            // Skittering 2x2 pixel-mites crawling across static cells + pixel-rot micro-dropouts
            let px2 = floor(n / 2.0);
            let py2 = floor(l);
            let dir_x = select(-1.0, 1.0, (i32(cell_y) & 1) == 0);
            let mite_coord = vec2<f32>(px2 + dir_x * floor(t * 18.0), py2 - floor(t * 11.0));
            let mite_h = fract(sin(dot(mite_coord, vec2<f32>(127.1, 311.7)) + floor(t * 9.0) * 19.7) * 43758.5453);
            let rot_h = fract(sin(dot(vec2<f32>(px2, py2), vec2<f32>(269.5, 183.3)) + floor(t * 23.0) * 37.3) * 24634.6345);
            // Tiny crawling bright sparks inside the static wall cells
            let mite_spark = select(0.0, 1.0, mite_h > 0.915) * bg_anom * anom;
            let is_mag_cell = smoothstep(0.04, 0.14, dom_m - dom_r * 0.5);
            let mite_col = mix(vec3<f32>(1.15, 0.12, 0.22), vec3<f32>(1.10, 0.14, 1.05), is_mag_cell);
            rgb += mite_col * mite_spark * (0.55 + 0.45 * surge);
            // Tiny flickering pixel-rot bites eaten out of the glowing strokes so glyphs feel diseased
            let pixel_bite = select(1.0, 0.28, rot_h < 0.14 && anom2 > 0.25);
            rgb *= mix(1.0, pixel_bite, clamp(anom, 0.0, 1.0));

            // Overdrive Red (and Blue for hot magenta) electron guns -> genuine CRT spot bloom & halation
            let boost_r = red2 * anom * (0.45 + 0.55 * pulse + surge);
            let boost_m = mag2 * anom * (0.45 + 0.55 * pulse + surge);
            let boost = max(boost_r, boost_m);
            rgb.r *= 1.0 + max(boost_r * 1.45, boost_m * 1.30);
            rgb.b *= 1.0 + boost_m * 1.45;
            rgb.g += boost * surge * 0.18;
            rgb.b += boost_r * surge * 0.12;
        }
    }
    let drive = rgb * U.dec0.y + vec3<f32>(U.dec0.z);
    return vec4<f32>(drive, 1.0);
}

// ---------------------------------------------------------------- 4b. APL (Average Picture Level)
// 1x1 average of active drive area (samples 16x16 grid cleanly in one pass)
@fragment
fn fs_apl(in: VsOut) -> @location(0) vec4<f32> {
    var acc = vec3<f32>(0.0);
    for (var j: i32 = 0; j < 16; j += 1) {
        let v = (VACT0 + (f32(j) + 0.5) * (VLINES / 16.0)) / NL;
        for (var i: i32 = 0; i < 16; i += 1) {
            let u = (ACT0 + (f32(i) + 0.5) * ((ACT1 - ACT0) / 16.0)) / SW;
            acc += max(textureSampleLevel(t0, s_linear, vec2<f32>(u, v), 0.0).rgb, vec3<f32>(0.0));
        }
    }
    return vec4<f32>(acc / 256.0, 1.0);
}

// ---------------------------------------------------------------- 5. BURN-IN
// t0 = prev_burn, t1 = drive
@fragment
fn fs_burn(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.pos.xy / vec2<f32>(512.0, 384.0);
    let prev = textureLoad(t0, vec2<i32>(in.pos.xy), 0).rgb;
    let f = (uv * 2.0 - 1.0) * vec2<f32>(4.0 / 3.0, 1.0);
    let overscan = U.geom1.w;
    let s = 0.5 * (ACT0 + ACT1) + f.x / (4.0 / 3.0) * 0.5 * (ACT1 - ACT0) * (1.0 - overscan);
    let lf = VACT0 + 0.5 * VLINES + f.y * 0.5 * VLINES * (1.0 - overscan);
    let d = textureSampleLevel(t1, s_repeat_x, vec2<f32>(s / SW, lf / NL), 0.0).rgb;
    let e = pow(clamp(d, vec3<f32>(0.0), vec3<f32>(2.0)), vec3<f32>(U.tube0.y));
    let nb = prev + U.p0.w * e * (vec3<f32>(1.0) - prev);
    return vec4<f32>(clamp(nb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// ---------------------------------------------------------------- 6. BEAM + MASK
// t0 = drive, t1 = lines, t2 = burn, t3 = apl (1x1)
fn rasterPos(f: vec2<f32>, g_breath: f32) -> vec2<f32> {
    var q = f;
    let pin = U.geom0.w;
    q.x *= 1.0 - pin * 0.08 * q.y * q.y;
    q.y *= 1.0 - pin * 0.05 * q.x * q.x;
    q -= vec2<f32>(U.geom0.y, U.geom0.z);
    let ripple = U.geom2.x;
    let rr = sin(TAU * (q.y * 0.5 + U.p0.x * 0.06));
    q.x += ripple * 0.006 * rr;
    let rx = q.x / (4.0 / 3.0 * U.vp0.w * g_breath * U.collapse.x * (1.0 + ripple * 0.004 * rr));
    let ry = q.y / (U.geom0.x * g_breath * U.collapse.y);
    let overscan = U.geom1.w;
    let s = 0.5 * (ACT0 + ACT1) + rx * 0.5 * (ACT1 - ACT0) * (1.0 - overscan);
    let lf = VACT0 + 0.5 * VLINES + ry * 0.5 * VLINES * (1.0 - overscan) + U.geom1.y;
    return vec2<f32>(s, lf);
}

fn gun_current(drive: f32, g: i32, g_abl: f32) -> f32 {
    var cut = U.cutoff.z;
    var em = U.emission.z;
    var im = U.imax.z;
    if g == 0 { cut = U.cutoff.x; em = U.emission.x; im = U.imax.x; }
    else if g == 1 { cut = U.cutoff.y; em = U.emission.y; im = U.imax.y; }
    let v = max(drive * g_abl - cut, 0.0);
    let raw = pow(v, U.tube0.y) * em;
    return im * (1.0 - exp(-raw / im));
}

fn sample_drive_ch(s: f32, ty: f32, g: i32) -> f32 {
    let v = textureSampleLevel(t0, s_repeat_x, vec2<f32>(s / SW, ty), 0.0);
    if g == 0 { return v.r; }
    if g == 1 { return v.g; }
    return v.b;
}

fn gunEnergy(g: i32, f: vec2<f32>, g_abl: f32, g_breath: f32, g_scan_floor: f32) -> f32 {
    let rp = rasterPos(f, g_breath);
    let lf = rp.y - U.geom1.z;
    let k0 = floor(lf - 0.5);
    var foc = U.focus.z;
    if g == 0 { foc = U.focus.x; }
    else if g == 1 { foc = U.focus.y; }
    let sig0 = U.geom2.z * foc;
    let sh = max(U.geom2.w * foc, 0.3);
    let vphase = U.geom1.y;

    // Post-decoder TV Jungle IC RGB Fast-Blanking OSD injection:
    // immune to RF snow & NTSC chroma bleed, yet passes through electron guns,
    // scanlines, convergence, shadow mask, persistence, glass bloom, and HDR.
    var osd_a = 0.0;
    var osd_ch = 0.0;
    if U.scan2.w > 0.5 {
        let ouv = (f / vec2<f32>(4.0 / 3.0, 1.0)) * 0.5 + 0.5;
        if ouv.x >= 0.0 && ouv.x <= 1.0 && ouv.y >= 0.0 && ouv.y <= 1.0 {
            let ov = textureSampleLevel(t_osd, s_linear, ouv, 0.0);
            osd_a = ov.a;
            if g == 0 { osd_ch = ov.r; }
            else if g == 1 { osd_ch = ov.g; }
            else { osd_ch = ov.b; }
            osd_ch *= 1.05;
        }
    }

    var e = 0.0;
    let fast_beam = U.focus.w > 0.5;
    let i_lo = select(-2, -1, fast_beam);
    let i_hi = select(3, 2, fast_beam);
    for (var i: i32 = i_lo; i <= i_hi; i += 1) {
        let k = k0 + f32(i);
        if abs(vphase) < 2.0 && (k < 0.0 || k >= NL) { continue; }
        let dy = lf - (k + 0.5);
        let kk = gl_mod(k, NL);
        let hoff = textureLoad(t_lines, vec2<i32>(clamp(i32(kk), 0, NL_I - 1), 0), 0).x;
        let s = rp.x + hoff;
        let ty = (kk + 0.5) / NL;
        var cur = 0.0;
        let d1 = mix(sample_drive_ch(s - sh, ty, g), osd_ch, osd_a);
        let d2 = mix(sample_drive_ch(s, ty, g), osd_ch, osd_a);
        let d3 = mix(sample_drive_ch(s + sh, ty, g), osd_ch, osd_a);
        if fast_beam {
            cur += 0.2442 * gun_current(d1, g, g_abl);
            cur += 0.5116 * gun_current(d2, g, g_abl);
            cur += 0.2442 * gun_current(d3, g, g_abl);
        } else {
            let d0 = mix(sample_drive_ch(s - 2.0 * sh, ty, g), osd_ch, osd_a);
            let d4 = mix(sample_drive_ch(s + 2.0 * sh, ty, g), osd_ch, osd_a);
            cur += 0.0545 * gun_current(d0, g, g_abl);
            cur += 0.2442 * gun_current(d1, g, g_abl);
            cur += 0.4026 * gun_current(d2, g, g_abl);
            cur += 0.2442 * gun_current(d3, g, g_abl);
            cur += 0.0545 * gun_current(d4, g, g_abl);
        }
        var sg = sig0 * (1.0 + U.tube0.x * sqrt(max(cur, 0.0)));
        sg = sqrt(sg * sg + g_scan_floor * g_scan_floor);
        e += cur * exp(-0.5 * dy * dy / (sg * sg)) / (sg * 2.5066283);
    }
    return e;
}

fn boxI(x: f32, duty: f32) -> f32 {
    return floor(x) * duty + min(fract(x), duty);
}

fn stripe(x: f32, start: f32, duty: f32, w_in: f32) -> f32 {
    let w = max(w_in, 1e-3);
    let a = x - start;
    return (boxI(a + 0.5 * w, duty) - boxI(a - 0.5 * w, duty)) / w;
}

struct MaskOut {
    cov: vec3<f32>,
    avg: vec3<f32>,
};

fn maskCoverage(f: vec2<f32>, tube_y: f32, w: f32, flat_k: f32) -> MaskOut {
    let P = U.tube0.z;
    let bm = U.tube0.w;
    let mask_id = U.i1.z;
    if mask_id == 3 {
        // Maskless continuous-phosphor CRT (monochrome / Penetron / field-sequential VT terminal)
        return MaskOut(vec3<f32>(1.0), vec3<f32>(1.0));
    }
    if mask_id == 0 || mask_id == 1 {
        let u = f.x / P;
        let duty = (1.0 - bm) / 3.0;
        var cx = vec3<f32>(
            stripe(u, bm / 6.0, duty, w / P),
            stripe(u, 1.0 / 3.0 + bm / 6.0, duty, w / P),
            stripe(u, 2.0 / 3.0 + bm / 6.0, duty, w / P),
        );
        var avg = vec3<f32>(duty);
        if mask_id == 1 {
            let hs_raw = P * 2.2;
            let hs_even_px = max(floor(hs_raw / (2.0 * max(w, 1e-5)) + 0.5) * 2.0, 4.0);
            let hs = mix(hs_raw, hs_even_px * w, flat_k);
            let col = floor(u);
            let v = f.y / hs + 0.5 * gl_mod(col, 2.0);
            let bridge = 0.12 + 0.3 * bm;
            let cy = stripe(v, bridge * 0.5, 1.0 - bridge, w / hs);
            cx *= cy;
            avg *= (1.0 - bridge);
        } else {
            let wt = U.tube1.z;
            let d1 = abs(tube_y - 1.0 / 3.0);
            let d2 = abs(tube_y + 1.0 / 3.0);
            let cov = clamp((min(d1, d2) - 0.5 * wt) / max(w, 1e-4) + 0.5, 0.0, 1.0);
            cx *= mix(1.0, cov, 0.85);
        }
        return MaskOut(cx, avg);
    }
    let d = P / 1.7320508;
    let rs = d * 0.8660254;
    let rad = 0.5 * d * (1.0 - 0.55 * bm);
    let fr = PI * rad * rad / (d * rs);
    let avg = vec3<f32>(fr / 3.0);
    var cov = vec3<f32>(0.0);
    let row0 = floor(f.y / rs + 0.5);
    for (var jr: i32 = -1; jr <= 1; jr += 1) {
        let row = row0 + f32(jr);
        let off = gl_mod(row, 2.0) * 0.5;
        let col0 = floor(f.x / d - off + 0.5);
        for (var ic: i32 = -1; ic <= 1; ic += 1) {
            let col = col0 + f32(ic);
            let c = vec2<f32>((col + off) * d, row * rs);
            let dist = length(f - c);
            let a = clamp((rad - dist) / max(w, 1e-5) + 0.5, 0.0, 1.0);
            let q = col - (row - gl_mod(row, 2.0)) * 0.5;
            let ci = i32(gl_mod(q - row, 3.0) + 0.5);
            if ci == 0 { cov.r += a; }
            else if ci == 1 { cov.g += a; }
            else { cov.b += a; }
        }
    }
    let fade = smoothstep(0.35, 0.9, w / d);
    return MaskOut(mix(cov, avg, fade), avg);
}

@fragment
fn fs_beam(in: VsOut) -> @location(0) vec4<f32> {
    let vpx = U.vp0.xy;
    let view = U.view_curv.xyz;
    let curv = U.view_curv.w;
    let f = faceFromPixel(in.pos.xy, vpx, view, curv);
    let pxw_flat = 2.0 * view.z / vpx.y;
    let pxw = pxw_flat * (1.0 + 3.0 * curv * dot(f, f));
    let sdf = tubeSDF(f, U.vp0.z);
    if sdf > pxw { return vec4<f32>(0.0); }

    let apl3 = max(textureLoad(t3, vec2<i32>(0, 0), 0).rgb, vec3<f32>(0.0));
    let apl = dot(apl3, vec3<f32>(0.3, 0.59, 0.11));
    let g_abl = 1.0 / (1.0 + U.degauss_abl.w * 3.0 * max(apl - 0.3, 0.0));
    let g_breath = 1.0 + U.geom1.x * 0.06 * apl;
    let lines_per_px = pxw * 0.5 * VLINES * (1.0 - U.geom1.w) / max(U.geom0.x * g_breath, 0.2);
    let g_scan_floor = U.tube1.y * 0.42 * lines_per_px;

    let fn_pos = f / vec2<f32>(4.0 / 3.0, 1.0);
    let r2_fn = dot(fn_pos, fn_pos);
    let dg_amp = U.degauss_abl.x;
    let dg_t = U.degauss_abl.y;
    let dg_ph = U.degauss_abl.z;
    var dg_disp = vec2<f32>(0.0);
    var dg_conv = vec2<f32>(0.0);
    if dg_amp > 1e-4 {
        let edge = 0.22 + 0.78 * clamp(r2_fn, 0.0, 1.6);
        let ac_y = f.y * 3.6 + dg_t * 34.0 + dg_ph;
        let ac_x = f.x * 2.1 - dg_t * 27.0 + dg_ph * 0.7;
        let w1 = sin(ac_y) + 0.28 * sin(ac_y * 2.0 - dg_t * 15.0);
        let w2 = cos(ac_y * 0.9 + 0.6) + 0.22 * sin(ac_x);
        let radial = f * (0.14 * edge * w1 + 0.045 * sin(dg_t * 19.0 + dg_ph));
        let swirl = vec2<f32>(-f.y, f.x) * (0.11 * edge * w2);
        let swave = vec2<f32>(
            (0.060 + 0.050 * fn_pos.x * fn_pos.x) * sin(ac_y + fn_pos.x * 0.8),
            (0.036 + 0.032 * fn_pos.y * fn_pos.y) * cos(ac_y * 1.15 - fn_pos.x * 0.7),
        );
        dg_disp = dg_amp * (radial + swirl + swave);
        dg_conv = dg_amp * (0.35 + 0.65 * edge) * vec2<f32>(
            0.028 * sin(ac_y + 0.5) + 0.012 * fn_pos.x * w2,
            0.016 * cos(ac_y - 0.4) + 0.010 * fn_pos.y * w1,
        );
    }

    var E: vec3<f32>;
    if U.collapse.w > 0.5 {
        let hx = 4.0 / 3.0 * U.vp0.w * U.collapse.x;
        let hy = U.geom0.x * U.collapse.y;
        let sp = 0.006;
        let bx = smoothstep(hx + sp, hx - sp, abs(f.x));
        let by = smoothstep(hy + sp, hy - sp, abs(f.y));
        let conc = min(1.0 / max(U.collapse.x * U.collapse.y, 1e-4), 400.0);
        E = vec3<f32>(U.collapse.z * bx * by * min(conc, 60.0));
    } else {
        let fc = f + dg_disp;
        let dyn = f * abs(f) * U.geom2.y * 0.004;
        let fr = fc + U.conv.xy * 0.004 + dyn + dg_conv;
        let fb = fc + U.conv.zw * 0.004 - dyn - dg_conv;
        E = vec3<f32>(
            gunEnergy(0, fr, g_abl, g_breath, g_scan_floor),
            gunEnergy(1, fc, g_abl, g_breath, g_scan_floor),
            gunEnergy(2, fb, g_abl, g_breath, g_scan_floor),
        );
    }

    // Purity: continuous cyclic landing shift across the 3-phosphor triad
    var P = array<f32, 3>(0.0, 0.0, 0.0);
    var Eval = array<f32, 3>(E.x, E.y, E.z);
    var dg_field = 0.0;
    if dg_amp > 1e-4 {
        let edge_p = 0.25 + 0.75 * clamp(r2_fn, 0.0, 1.5);
        let r = sqrt(r2_fn);
        let ac_p = f.y * 3.2 + dg_t * 32.0 + dg_ph;
        dg_field = dg_amp * edge_p * (
            1.35 * sin(r * 4.2 - dg_t * 14.0 + ac_p * 0.65)
            + 0.75 * cos(fn_pos.x * 2.8 + fn_pos.y * 2.2 - dg_t * 24.0 + dg_ph)
        );
    }
    let purity = U.tube1.w;
    let pseed = U.tube2.xy;
    for (var g: i32 = 0; g < 3; g += 1) {
        let fg = f32(g);
        var mag = 0.0;
        if purity > 1e-4 {
            let b1 = vnoise(f * 1.2 + pseed) - 0.5;
            let b2 = vnoise(f * 0.9 + pseed + vec2<f32>(19.0, 31.0) * (fg + 1.0)) - 0.5;
            mag = (b1 * 1.6 + b2 * 1.4) * purity * 2.2;
        }
        let shift = mag + dg_field * (1.0 + 0.22 * (fg - 1.0));
        let u = gl_mod(shift, 3.0);
        let i0 = i32(floor(u)) % 3;
        let i1 = (i0 + 1) % 3;
        let w = smoothstep(0.0, 1.0, fract(u));
        let e = Eval[g];
        P[(g + i0) % 3] += e * (1.0 - w);
        P[(g + i1) % 3] += e * w;
    }
    var Pvec = vec3<f32>(P[0], P[1], P[2]);

    // Phosphor burn-in
    let buv = (f / vec2<f32>(4.0 / 3.0, 1.0)) * 0.5 + 0.5;
    let burn = textureSampleLevel(t2, s_linear, buv, 0.0).rgb;
    Pvec *= vec3<f32>(1.0) - U.tube2.z * burn * 0.85;

    // Anti-moire screen-aligned mask around 1x zoom, blending back to curved on zoom-in
    let low_zoom = 1.0 - smoothstep(5.5, 10.0, U.tube0.z / pxw_flat);
    let flat_k = U.tube1.y * low_zoom;
    let p_grid = vec2<f32>(in.pos.x - 0.5 * vpx.x, in.pos.y - 0.5 * vpx.y) * pxw_flat;
    let f_mask = mix(f, p_grid, flat_k);
    let pxw_mask = mix(pxw, pxw_flat, flat_k);
    let px_per_triad = U.tube0.z / pxw_mask;
    let filter_w = pxw_mask * mix(1.5, 1.0, smoothstep(2.2, 2.95, px_per_triad));
    let mo = maskCoverage(f_mask, f.y, filter_w, flat_k);
    let resolvable = smoothstep(2.0, 2.95, px_per_triad);
    let cov = mix(mo.avg, mo.cov, resolvable);
    let T = mix(vec3<f32>(1.0), cov / max(mo.avg, vec3<f32>(1e-5)), U.tube1.x);
    var out_e = Pvec * T;
    let sat = U.tube2.w;
    out_e = out_e / (vec3<f32>(1.0) + sat * out_e) * (1.0 + sat);
    let edge = smoothstep(pxw, -pxw, sdf);

    let rpg = rasterPos(f, g_breath);
    let lt = gl_mod(floor(rpg.y - U.geom1.z), NL);
    let tp = fract((lt + clamp(rpg.x, 0.0, SW) / SW) / NL);
    return vec4<f32>(max(out_e * edge, vec3<f32>(0.0)), tp);
}

// ---------------------------------------------------------------- 7. TAIL / SCAN / EYE
// fs_tail: t0 = e, t1 = prev_tail
// Unscaled exponential multi-frame phosphor charge (`tail_steady == e`), shared by both
// per-field (`fs_eye`) and rolling-beam (`fs_scan`) persistence paths.
@fragment
fn fs_tail(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let e = textureLoad(t0, p, 0).rgb;
    let t = textureLoad(t1, p, 0).rgb * (1.0 - U.flat_reset.w);
    let dec = U.pers0.rgb;
    return vec4<f32>(t * dec + e * (vec3<f32>(1.0) - dec), 1.0);
}

// fs_scan: t0 = cur_e, t1 = prev_e, t2 = prev_tail (multi-frame slow phosphor accumulator)
fn term0(a: f32, w: f32, tau: f32) -> f32 {
    if a <= w { return 1.0 - exp(-a / tau); }
    return exp(-(a - w) / tau) - exp(-a / tau);
}

fn term1(a1: f32, w: f32, tau: f32) -> f32 {
    return exp(-(a1 - w) / tau) * (1.0 - exp(-w / tau)) / max(1.0 - exp(-1.0 / tau), 1e-6);
}

@fragment
fn fs_scan(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let c = textureLoad(t0, p, 0);
    let pe = textureLoad(t1, p, 0).rgb;
    let prev_tail = textureLoad(t2, p, 0).rgb * (1.0 - U.flat_reset.w);
    let dec = U.pers0.rgb;
    let tp = c.a;
    let phase = U.scan0.w;
    var a0: f32;
    var E0: vec3<f32>;
    var hist: vec3<f32>;
    if tp <= phase {
        a0 = phase - tp;
        E0 = c.rgb;
        hist = prev_tail;
    } else {
        a0 = 1.0 + phase - tp;
        E0 = pe;
        // Reconstruct prior fields (n-2, n-3, ...) seamlessly across the rolling beam front
        hist = max((prev_tail - pe * (vec3<f32>(1.0) - dec)) / max(dec, vec3<f32>(0.02)), vec3<f32>(0.0));
    }
    let a1 = a0 + 1.0;
    let w = clamp(U.scan1.w, 1e-5, 1.0);
    let tf = max(U.scan0.rgb, vec3<f32>(1e-6));
    let ts = max(U.scan1.rgb, vec3<f32>(1e-6));
    let fr = U.pers1.rgb;
    let r_fast = E0.r * term0(a0, w, tf.r) + pe.r * term1(a1, w, tf.r);
    let r_slow = E0.r * term0(a0, w, ts.r) + hist.r * term1(a1, w, ts.r);
    let g_fast = E0.g * term0(a0, w, tf.g) + pe.g * term1(a1, w, tf.g);
    let g_slow = E0.g * term0(a0, w, ts.g) + hist.g * term1(a1, w, ts.g);
    let b_fast = E0.b * term0(a0, w, tf.b) + pe.b * term1(a1, w, tf.b);
    let b_slow = E0.b * term0(a0, w, ts.b) + hist.b * term1(a1, w, ts.b);
    let o = vec3<f32>(
        mix(r_fast, r_slow, fr.r),
        mix(g_fast, g_slow, fr.g),
        mix(b_fast, b_slow, fr.b),
    );
    return vec4<f32>(max(o * (U.scan2.x / w), vec3<f32>(0.0)), 1.0);
}

// fs_eye: t0 = e_or_sc, t1 = tail, t2 = prev_eye
@fragment
fn fs_eye(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let e = textureLoad(t0, p, 0).rgb;
    let t = textureLoad(t1, p, 0).rgb;
    let prev = textureLoad(t2, p, 0).rgb;
    let use_tail = U.pers1.w;
    let fr = U.pers1.rgb * use_tail;
    let L = (vec3<f32>(1.0) - fr) * e + fr * t;
    return vec4<f32>(mix(prev, L, U.scan2.y), 1.0);
}

// ---------------------------------------------------------------- 8. GLASS BLUR
// fs_down: t0 = eye
@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let c = in.pos.xy * 4.0;
    let ip = vec2<f32>(1.0) / U.vp0.xy;
    let s = textureSampleLevel(t0, s_linear, (c + vec2<f32>(-1.0, -1.0)) * ip, 0.0).rgb
          + textureSampleLevel(t0, s_linear, (c + vec2<f32>(1.0, -1.0)) * ip, 0.0).rgb
          + textureSampleLevel(t0, s_linear, (c + vec2<f32>(-1.0, 1.0)) * ip, 0.0).rgb
          + textureSampleLevel(t0, s_linear, (c + vec2<f32>(1.0, 1.0)) * ip, 0.0).rgb;
    return vec4<f32>(s * 0.25, 1.0);
}

// fs_blur: t0 = src_q
@fragment
fn fs_blur(in: VsOut) -> @location(0) vec4<f32> {
    let px = U.blur_p.zw;
    let dir = U.blur_p.xy;
    let sigma = U.glass1.z;
    let uv = in.pos.xy / px;
    let st = max(sigma / 3.0, 1.0);
    var acc = vec3<f32>(0.0);
    var ws = 0.0;
    for (var i: i32 = -9; i <= 9; i += 1) {
        let x = f32(i) * st;
        let w = exp(-0.5 * x * x / (sigma * sigma + 0.01));
        acc += w * textureSampleLevel(t0, s_linear, uv + dir * x / px, 0.0).rgb;
        ws += w;
    }
    return vec4<f32>(acc / ws, 1.0);
}

fn boxSDF(p: vec2<f32>, half_sz: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half_sz + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Resolution-independent wide Sony slab-serif analytical SDF typography for the "SORRY" bezel wordmark.
fn sd_seg(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

fn sd_box2(p: vec2<f32>, h: vec2<f32>) -> f32 {
    let d = abs(p) - h;
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
}

fn sd_ellipse(p: vec2<f32>, r: vec2<f32>) -> f32 {
    let k0 = length(p / r);
    if k0 < 1e-4 {
        return -min(r.x, r.y);
    }
    let k1 = length(p / (r * r));
    return k0 * (k0 - 1.0) / max(k1, 1e-5);
}

fn smin_sdf(a: f32, b: f32, k: f32) -> f32 {
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

fn sd_sorry_s(q: vec2<f32>) -> f32 {
    // Exact C1-tangent dual modulated ellipse Sony-style 'S' (thin top/bottom arches, bold spine & swells)
    let u1_out = sd_ellipse(q + vec2<f32>(0.0, 0.210), vec2<f32>(0.470, 0.290));
    let u1_in = sd_ellipse(q + vec2<f32>(-0.015, 0.251), vec2<f32>(0.295, 0.171));
    var d1 = max(u1_out, -u1_in);
    d1 = max(d1, min(q.x - 0.012, q.y + 0.215));

    let u2_out = sd_ellipse(q + vec2<f32>(0.0, -0.210), vec2<f32>(0.490, 0.290));
    let u2_in = sd_ellipse(q + vec2<f32>(0.015, -0.251), vec2<f32>(0.305, 0.171));
    var d2 = max(u2_out, -u2_in);
    d2 = max(d2, min(-q.x - 0.012, 0.215 - q.y));

    var d = min(d1, d2);
    // Crisp vertical Sony slab serifs at upper-right & lower-left terminals
    let d_ser_top = sd_box2(q - vec2<f32>(0.422, -0.355), vec2<f32>(0.036, 0.145));
    let d_ser_bot = sd_box2(q - vec2<f32>(-0.440, 0.355), vec2<f32>(0.036, 0.145));
    d = smin_sdf(d, d_ser_top, 0.032);
    d = smin_sdf(d, d_ser_bot, 0.032);
    if q.y < -0.15 {
        d = max(d, q.x - 0.458);
    }
    if q.y > 0.15 {
        d = max(d, -0.476 - q.x);
    }
    return max(d, abs(q.y) - 0.50);
}

fn sd_sorry_o(q: vec2<f32>) -> f32 {
    // Wide extended Sony 'O' with pronounced thick vertical / thin horizontal contrast
    return max(sd_ellipse(q, vec2<f32>(0.56, 0.50)), -sd_ellipse(q, vec2<f32>(0.365, 0.415)));
}

fn sd_sorry_r(q: vec2<f32>) -> f32 {
    let d_stem = sd_box2(q + vec2<f32>(0.34, 0.0), vec2<f32>(0.095, 0.46));
    let d_ser_tl = sd_box2(q + vec2<f32>(0.36, 0.462), vec2<f32>(0.21, 0.038));
    let d_ser_bl = sd_box2(q + vec2<f32>(0.34, -0.462), vec2<f32>(0.22, 0.038));
    let d_top = sd_box2(q + vec2<f32>(0.08, 0.460), vec2<f32>(0.26, 0.040));
    let d_mid = sd_box2(q + vec2<f32>(0.05, -0.035), vec2<f32>(0.29, 0.040));

    let bc = vec2<f32>(0.08, -0.212);
    let d_bowl_ring = max(
        sd_ellipse(q - bc, vec2<f32>(0.43, 0.288)),
        -sd_ellipse(q - bc, vec2<f32>(0.245, 0.208)),
    );
    let d_bowl = max(d_bowl_ring, bc.x - q.x);
    let d_leg = max(sd_seg(q, vec2<f32>(0.09, 0.04), vec2<f32>(0.47, 0.47)) - 0.092, 0.005 - q.y);
    let d_ser_br = sd_box2(q - vec2<f32>(0.49, 0.462), vec2<f32>(0.165, 0.038));

    var d = smin_sdf(d_stem, d_ser_tl, 0.05);
    d = smin_sdf(d, d_ser_bl, 0.05);
    d = min(d, d_top);
    d = min(d, d_mid);
    d = min(d, d_bowl);
    d = min(d, d_leg);
    d = smin_sdf(d, d_ser_br, 0.05);
    return max(d, abs(q.y) - 0.50);
}

fn sd_sorry_y(q: vec2<f32>) -> f32 {
    // Classic Sony 'Y': thick left arm, thinner right arm, bold center stem, wide horizontal serifs
    let d_left = sd_seg(q, vec2<f32>(-0.45, -0.49), vec2<f32>(0.0, 0.06)) - 0.096;
    let d_right = sd_seg(q, vec2<f32>(0.46, -0.49), vec2<f32>(0.0, 0.06)) - 0.052;
    let d_stem = sd_box2(q - vec2<f32>(0.0, 0.25), vec2<f32>(0.096, 0.24));
    let d_ser_tl = sd_box2(q + vec2<f32>(0.44, 0.462), vec2<f32>(0.21, 0.038));
    let d_ser_tr = sd_box2(q - vec2<f32>(0.45, -0.462), vec2<f32>(0.19, 0.038));
    let d_ser_bot = sd_box2(q - vec2<f32>(0.0, 0.462), vec2<f32>(0.24, 0.038));

    var d = min(min(d_left, d_right), d_stem);
    d = smin_sdf(d, d_ser_tl, 0.045);
    d = smin_sdf(d, d_ser_tr, 0.045);
    d = smin_sdf(d, d_ser_bot, 0.05);
    return max(d, abs(q.y) - 0.50);
}

fn sample_sorry_wordmark(p: vec2<f32>, pxw: f32) -> f32 {
    // Cap height = 0.044 in face coordinates, centered on the lower chin
    let scale = 0.044;
    if abs(p.x) > 3.7 * scale || abs(p.y) > 0.65 * scale {
        return 0.0;
    }
    let q = p / scale;
    var d = sd_sorry_s(q - vec2<f32>(-2.82, 0.0));
    d = min(d, sd_sorry_o(q - vec2<f32>(-1.40, 0.0)));
    d = min(d, sd_sorry_r(q - vec2<f32>(0.02, 0.0)));
    d = min(d, sd_sorry_r(q - vec2<f32>(1.44, 0.0)));
    d = min(d, sd_sorry_y(q - vec2<f32>(2.78, 0.0)));
    let aa = max(pxw / scale * 0.72, 0.012);
    return 1.0 - smoothstep(-aa, aa, d);
}

fn sd_rbox2(p: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
    return sd_box2(p, h - vec2<f32>(r)) - r;
}

// 1970s Zenith-inspired bold geometric uppercase "ZEROTH" wordmark
fn sample_zeroth_wordmark(p: vec2<f32>, pxw: f32) -> f32 {
    let scale = 0.036;
    if abs(p.x) > 3.6 * scale || abs(p.y) > 0.65 * scale {
        return 0.0;
    }
    let q = p / scale;

    // Z
    let qz = q + vec2<f32>(2.85, 0.0);
    let dz = max(
        min(
            min(sd_box2(qz + vec2<f32>(0.0, 0.415), vec2<f32>(0.40, 0.085)),
                sd_box2(qz - vec2<f32>(0.0, 0.415), vec2<f32>(0.40, 0.085))),
            sd_seg(qz, vec2<f32>(0.275, -0.385), vec2<f32>(-0.275, 0.385)) - 0.088,
        ),
        max(abs(qz.y) - 0.50, abs(qz.x) - 0.40),
    );

    // E
    let qe = q + vec2<f32>(1.72, 0.0);
    let de = min(
        min(sd_box2(qe + vec2<f32>(0.28, 0.0), vec2<f32>(0.09, 0.50)),
            sd_box2(qe + vec2<f32>(0.02, 0.415), vec2<f32>(0.35, 0.085))),
        min(sd_box2(qe + vec2<f32>(0.06, 0.01), vec2<f32>(0.29, 0.080)),
            sd_box2(qe + vec2<f32>(0.02, -0.415), vec2<f32>(0.35, 0.085))),
    );

    // R
    let qr = q + vec2<f32>(0.60, 0.0);
    let bc = vec2<f32>(0.08, -0.198);
    let dr_bowl = max(
        max(sd_ellipse(qr - bc, vec2<f32>(0.31, 0.302)), -sd_ellipse(qr - bc, vec2<f32>(0.145, 0.135))),
        bc.x - qr.x,
    );
    let dr_leg = max(sd_seg(qr, vec2<f32>(0.08, 0.02), vec2<f32>(0.36, 0.52)) - 0.088, -0.02 - qr.y);
    let dr = max(
        min(
            min(sd_box2(qr + vec2<f32>(0.30, 0.0), vec2<f32>(0.09, 0.50)),
                min(sd_box2(qr + vec2<f32>(0.09, 0.415), vec2<f32>(0.26, 0.085)),
                    sd_box2(qr + vec2<f32>(0.09, -0.02), vec2<f32>(0.26, 0.085)))),
            min(dr_bowl, dr_leg),
        ),
        abs(qr.y) - 0.50,
    );

    // O
    let qo = q - vec2<f32>(0.56, 0.0);
    let do_ = max(sd_ellipse(qo, vec2<f32>(0.46, 0.50)), -sd_ellipse(qo, vec2<f32>(0.275, 0.33)));

    // T
    let qt = q - vec2<f32>(1.66, 0.0);
    let dt = min(
        sd_box2(qt + vec2<f32>(0.0, 0.415), vec2<f32>(0.41, 0.085)),
        sd_box2(qt, vec2<f32>(0.092, 0.50)),
    );

    // H
    let qh = q - vec2<f32>(2.78, 0.0);
    let dh = min(
        min(sd_box2(qh + vec2<f32>(0.31, 0.0), vec2<f32>(0.09, 0.50)),
            sd_box2(qh - vec2<f32>(0.31, 0.0), vec2<f32>(0.09, 0.50))),
        sd_box2(qh, vec2<f32>(0.31, 0.082)),
    );

    let d = min(min(dz, de), min(min(dr, do_), min(dt, dh)));
    let aa = max(pxw / scale * 0.72, 0.012);
    return 1.0 - smoothstep(-aa, aa, d);
}

// 2000s Panasonic-inspired heavy Helvetica Black mixed-case "Panic" wordmark
fn sample_panic_wordmark(p: vec2<f32>, pxw: f32) -> f32 {
    let scale = 0.044;
    if abs(p.x) > 2.4 * scale || abs(p.y) > 0.65 * scale {
        return 0.0;
    }
    let q = vec2<f32>(p.x / (scale * 1.12), p.y / scale);

    // P
    let qp = q + vec2<f32>(1.56, 0.0);
    let pbc = vec2<f32>(0.06, -0.175);
    let dp_bowl = max(
        max(sd_ellipse(qp - pbc, vec2<f32>(0.38, 0.325)), -sd_ellipse(qp - pbc, vec2<f32>(0.145, 0.115))),
        pbc.x - qp.x,
    );
    let dp = min(
        min(sd_box2(qp + vec2<f32>(0.26, 0.0), vec2<f32>(0.145, 0.50)),
            sd_box2(qp + vec2<f32>(0.09, 0.382), vec2<f32>(0.24, 0.118))),
        min(sd_box2(qp + vec2<f32>(0.09, -0.032), vec2<f32>(0.24, 0.118)), dp_bowl),
    );

    // a (overlapped stem & arch to keep zero hairline seam)
    let qa = q + vec2<f32>(0.72, 0.0);
    let da_stem = sd_box2(qa - vec2<f32>(0.225, 0.255), vec2<f32>(0.130, 0.245));
    var da_arch = max(sd_ellipse(qa - vec2<f32>(0.0, 0.04), vec2<f32>(0.355, 0.245)), -sd_ellipse(qa - vec2<f32>(0.0, 0.04), vec2<f32>(0.115, 0.105)));
    da_arch = max(da_arch, max(qa.y - 0.055, min(-qa.x - 0.06, qa.y + 0.015)));
    let da_belly = max(
        max(sd_ellipse(qa + vec2<f32>(0.03, -0.275), vec2<f32>(0.365, 0.225)), -sd_ellipse(qa + vec2<f32>(0.04, -0.275), vec2<f32>(0.125, 0.082))),
        qa.x - 0.24,
    );
    let da = max(min(min(da_stem, da_arch), da_belly), qa.y - 0.50);

    // n
    let qn = q - vec2<f32>(0.12, 0.0);
    let dn_l = sd_box2(qn + vec2<f32>(0.225, -0.15), vec2<f32>(0.130, 0.35));
    let dn_r = sd_box2(qn - vec2<f32>(0.225, 0.27), vec2<f32>(0.130, 0.23));
    let dn_arch = max(
        max(sd_ellipse(qn - vec2<f32>(0.0, 0.07), vec2<f32>(0.355, 0.275)), -sd_ellipse(qn - vec2<f32>(0.0, 0.07), vec2<f32>(0.095, 0.115))),
        qn.y - 0.085,
    );
    let dn = max(min(min(dn_l, dn_r), dn_arch), qn.y - 0.50);

    // i
    let qi = q - vec2<f32>(0.74, 0.0);
    let di = min(
        sd_box2(qi - vec2<f32>(0.0, 0.15), vec2<f32>(0.132, 0.35)),
        sd_box2(qi + vec2<f32>(0.0, 0.395), vec2<f32>(0.132, 0.105)),
    );

    // c
    let qc = q - vec2<f32>(1.36, 0.0);
    let dc = max(
        max(sd_ellipse(qc - vec2<f32>(0.0, 0.15), vec2<f32>(0.370, 0.355)), -sd_ellipse(qc + vec2<f32>(0.01, -0.15), vec2<f32>(0.140, 0.160))),
        -sd_box2(qc - vec2<f32>(0.32, 0.15), vec2<f32>(0.30, 0.105)),
    );

    let d = min(min(dp, da), min(dn, min(di, dc)));
    let aa = max(pxw / scale * 0.72, 0.012);
    return 1.0 - smoothstep(-aa, aa, d);
}

// 1968-90s RCA-inspired chunky geometric block "R U OK" wordmark for Atomic '98
fn sample_ruok_wordmark(p: vec2<f32>, pxw: f32) -> f32 {
    let scale = 0.042;
    if abs(p.x) > 3.0 * scale || abs(p.y) > 0.65 * scale {
        return 0.0;
    }
    let q = p / scale;

    // R
    let qr = q + vec2<f32>(2.22, 0.0);
    let dr_body = min(sd_rbox2(qr, vec2<f32>(0.45, 0.50), 0.12), sd_box2(qr + vec2<f32>(0.22, 0.0), vec2<f32>(0.23, 0.50)));
    let dr = max(
        max(dr_body, -sd_rbox2(qr + vec2<f32>(-0.01, 0.16), vec2<f32>(0.16, 0.11), 0.05)),
        max(
            max(-sd_box2(qr + vec2<f32>(0.02, -0.34), vec2<f32>(0.14, 0.22)),
                -sd_box2(qr - vec2<f32>(0.40, 0.06), vec2<f32>(0.15, 0.065))),
            abs(qr.y) - 0.50,
        ),
    );

    // U
    let qu = q + vec2<f32>(0.98, 0.0);
    let du = max(
        min(sd_rbox2(qu, vec2<f32>(0.44, 0.50), 0.20), sd_box2(qu + vec2<f32>(0.0, 0.22), vec2<f32>(0.44, 0.28))),
        max(-sd_rbox2(qu + vec2<f32>(0.0, 0.14), vec2<f32>(0.16, 0.40), 0.08), abs(qu.y) - 0.50),
    );

    // O
    let qo = q - vec2<f32>(0.58, 0.0);
    let do_ = max(sd_rbox2(qo, vec2<f32>(0.45, 0.50), 0.22), -sd_rbox2(qo, vec2<f32>(0.17, 0.24), 0.09));

    // K
    let qk = q - vec2<f32>(1.66, 0.0);
    let dk = max(
        min(
            sd_box2(qk + vec2<f32>(0.28, 0.0), vec2<f32>(0.15, 0.50)),
            min(
                max(sd_seg(qk, vec2<f32>(-0.15, 0.06), vec2<f32>(0.33, -0.52)) - 0.135, qk.y - 0.06),
                max(sd_seg(qk, vec2<f32>(-0.06, -0.06), vec2<f32>(0.35, 0.52)) - 0.135, -0.06 - qk.y),
            ),
        ),
        max(abs(qk.y) - 0.50, abs(qk.x) - 0.45),
    );

    let d = min(min(dr, du), min(do_, dk));
    let aa = max(pxw / scale * 0.72, 0.012);
    return 1.0 - smoothstep(-aa, aa, d);
}

// Resolution-independent 1980s "SITRON" hardware brand emblem (half-circle lemon slice with radiating wedges)
// and geometric Eurostile wordmark for the Sitron RI200c bezel chin strip.
// Returns vec3(lemon_stroke_mask, lemon_fill_mask, sitron_wordmark_mask).
fn sample_sitron_brand(f: vec2<f32>, pxw: f32) -> vec3<f32> {
    // 1. 45-degree tilted half-circle lemon slice emblem "(\SITRON" (flat cut facing up-right toward SITRON)
    var lem_stroke = 0.0;
    var lem_fill = 0.0;
    let r_lem = 0.0225;
    let p_lem = f - vec2<f32>(-1.236, 1.1887);
    if abs(p_lem.x) <= r_lem * 1.18 && abs(p_lem.y) <= r_lem * 1.18 {
        let u0 = p_lem / r_lem;
        // Rotate 45 deg clockwise: local +x runs down-right along flat cut '\', local +y runs down-left into curved belly '('
        let k45 = 0.70710678;
        let u = vec2<f32>((u0.x + u0.y) * k45, (-u0.x + u0.y) * k45);
        let aa_l = max(pxw / r_lem * 0.72, 0.015);
        let d_disc = max(length(u) - 0.96, -u.y);
        lem_fill = 1.0 - smoothstep(-aa_l, aa_l, d_disc);
        let d_arc = max(abs(length(u) - 0.895) - 0.105, -u.y);
        let d_top = sd_seg(u, vec2<f32>(-0.90, 0.095), vec2<f32>(0.90, 0.095)) - 0.095;
        let d_sp0 = sd_seg(u, vec2<f32>(0.0, 0.095), vec2<f32>(0.0, 0.88)) - 0.068;
        let d_sp1 = sd_seg(u, vec2<f32>(0.0, 0.095), vec2<f32>(-0.59, 0.68)) - 0.066;
        let d_sp2 = sd_seg(u, vec2<f32>(0.0, 0.095), vec2<f32>(0.59, 0.68)) - 0.066;
        let d_lem = max(
            min(min(d_arc, d_top), min(d_sp0, min(d_sp1, d_sp2))),
            max(length(u) - 1.0, -u.y),
        );
        lem_stroke = 1.0 - smoothstep(-aa_l, aa_l, d_lem);
    }

    // 2. Crisp geometric "SITRON" wordmark beside the lemon emblem
    var text_m = 0.0;
    let scale = 0.027;
    let p_txt = f - vec2<f32>(-1.125, 1.192);
    if abs(p_txt.x) <= 0.10 && abs(p_txt.y) <= 0.024 {
        let q = p_txt / scale;

        // S (symmetric geometric Eurostile S)
        let qs = q - vec2<f32>(-2.38, 0.0);
        let ds_top_ring = max(
            sd_rbox2(qs - vec2<f32>(0.0, -0.205), vec2<f32>(0.36, 0.295), 0.15),
            -sd_rbox2(qs - vec2<f32>(0.0, -0.205), vec2<f32>(0.16, 0.115), 0.05),
        );
        let ds_top = max(ds_top_ring, -sd_box2(qs - vec2<f32>(0.24, -0.205), vec2<f32>(0.20, 0.115)));
        let qsb = -qs;
        let ds_bot_ring = max(
            sd_rbox2(qsb - vec2<f32>(0.0, -0.205), vec2<f32>(0.36, 0.295), 0.15),
            -sd_rbox2(qsb - vec2<f32>(0.0, -0.205), vec2<f32>(0.16, 0.115), 0.05),
        );
        let ds_bot = max(ds_bot_ring, -sd_box2(qsb - vec2<f32>(0.24, -0.205), vec2<f32>(0.20, 0.115)));
        let ds = min(ds_top, ds_bot);

        // I
        let qi = q - vec2<f32>(-1.58, 0.0);
        let di = min(
            sd_box2(qi, vec2<f32>(0.105, 0.50)),
            min(
                sd_box2(qi - vec2<f32>(0.0, -0.42), vec2<f32>(0.21, 0.08)),
                sd_box2(qi - vec2<f32>(0.0, 0.42), vec2<f32>(0.21, 0.08)),
            ),
        );

        // T
        let qt = q - vec2<f32>(-0.82, 0.0);
        let dt = min(
            sd_box2(qt, vec2<f32>(0.105, 0.50)),
            sd_box2(qt - vec2<f32>(0.0, -0.41), vec2<f32>(0.38, 0.09)),
        );

        // R
        let qr = q - vec2<f32>(0.16, 0.0);
        let dr_stem = sd_box2(qr + vec2<f32>(0.27, 0.0), vec2<f32>(0.11, 0.50));
        let dr_bowl = max(
            sd_rbox2(qr - vec2<f32>(0.02, -0.22), vec2<f32>(0.37, 0.28), 0.14),
            -sd_rbox2(qr - vec2<f32>(0.01, -0.22), vec2<f32>(0.16, 0.11), 0.05),
        );
        let dr_leg = max(
            sd_seg(qr, vec2<f32>(0.02, 0.03), vec2<f32>(0.33, 0.45)) - 0.105,
            max(0.0 - qr.y, qr.y - 0.50),
        );
        let dr = max(min(min(dr_stem, dr_bowl), dr_leg), abs(qr.y) - 0.50);

        // O
        let qo = q - vec2<f32>(1.16, 0.0);
        let do_ = max(
            sd_rbox2(qo, vec2<f32>(0.38, 0.50), 0.21),
            -sd_rbox2(qo, vec2<f32>(0.17, 0.31), 0.09),
        );

        // N
        let qn = q - vec2<f32>(2.16, 0.0);
        let dn_l = sd_box2(qn + vec2<f32>(0.27, 0.0), vec2<f32>(0.105, 0.50));
        let dn_r = sd_box2(qn - vec2<f32>(0.27, 0.0), vec2<f32>(0.105, 0.50));
        let dn_diag = sd_seg(qn, vec2<f32>(-0.24, -0.41), vec2<f32>(0.24, 0.41)) - 0.098;
        let dn = max(min(min(dn_l, dn_r), dn_diag), max(abs(qn.y) - 0.50, abs(qn.x) - 0.375));

        let d = min(min(min(ds, di), dt), min(min(dr, do_), dn));
        let aa_t = max(pxw / scale * 0.72, 0.012);
        text_m = 1.0 - smoothstep(-aa_t, aa_t, d);
    }

    return vec3<f32>(lem_stroke, lem_fill, text_m);
}

// Resolution-independent 1980s DEC Eurostile-style analytical SDF wordmark for the "RI200c" VT terminal bezel.
// Returns vec4(ri200_mask, c_sticker_mask, c_sticker_shadow, c_italic_mask) so the lowercase italic 'c'
// can be rendered like an aftermarket/color-revision enamel decal pasted onto the original RI200 nameplate.
fn sample_ri200_wordmark(p: vec2<f32>, pxw: f32) -> vec4<f32> {
    let scale = 0.036;
    if abs(p.x) > 0.24 || abs(p.y) > 0.040 {
        return vec4<f32>(0.0);
    }
    let q = p / scale;

    // R
    let qr = q + vec2<f32>(2.12, 0.0);
    let dr_stem = sd_box2(qr + vec2<f32>(0.27, 0.0), vec2<f32>(0.11, 0.50));
    let dr_bowl = max(
        sd_rbox2(qr - vec2<f32>(0.02, -0.22), vec2<f32>(0.37, 0.28), 0.14),
        -sd_rbox2(qr - vec2<f32>(0.01, -0.22), vec2<f32>(0.16, 0.11), 0.05),
    );
    let dr_leg = max(
        sd_seg(qr, vec2<f32>(0.02, 0.03), vec2<f32>(0.33, 0.45)) - 0.105,
        max(0.0 - qr.y, qr.y - 0.50),
    );
    let dr = max(min(min(dr_stem, dr_bowl), dr_leg), abs(qr.y) - 0.50);

    // I (bold industrial stem with crisp horizontal micro-bars)
    let qi = q + vec2<f32>(1.26, 0.0);
    let di_stem = sd_box2(qi, vec2<f32>(0.11, 0.50));
    let di_top = sd_box2(qi - vec2<f32>(0.0, -0.42), vec2<f32>(0.24, 0.08));
    let di_bot = sd_box2(qi - vec2<f32>(0.0, 0.42), vec2<f32>(0.24, 0.08));
    let di = min(di_stem, min(di_top, di_bot));

    // 2 (crisp geometric DEC Eurostile '2')
    let q2 = q + vec2<f32>(0.24, 0.0);
    let d2_top_ring = max(
        sd_rbox2(q2 - vec2<f32>(0.0, -0.22), vec2<f32>(0.38, 0.28), 0.16),
        -sd_rbox2(q2 - vec2<f32>(0.0, -0.21), vec2<f32>(0.18, 0.12), 0.06),
    );
    // Open lower-left quadrant of top arch so it sweeps into the diagonal cleanly
    let d2_arch = max(d2_top_ring, -sd_box2(q2 - vec2<f32>(-0.22, 0.04), vec2<f32>(0.26, 0.22)));
    let d2_diag = max(
        sd_seg(q2, vec2<f32>(0.24, -0.06), vec2<f32>(-0.27, 0.39)) - 0.102,
        max(-0.12 - q2.y, q2.y - 0.48),
    );
    let d2_bot = sd_box2(q2 - vec2<f32>(0.0, 0.405), vec2<f32>(0.38, 0.095));
    let d2 = max(min(min(d2_arch, d2_diag), d2_bot), max(abs(q2.y) - 0.50, abs(q2.x) - 0.39));

    // 0 (first squircle zero)
    let q0a = q - vec2<f32>(0.78, 0.0);
    let d0a = max(
        sd_rbox2(q0a, vec2<f32>(0.38, 0.50), 0.21),
        -sd_rbox2(q0a, vec2<f32>(0.17, 0.31), 0.09),
    );

    // 0 (second squircle zero)
    let q0b = q - vec2<f32>(1.78, 0.0);
    let d0b = max(
        sd_rbox2(q0b, vec2<f32>(0.38, 0.50), 0.21),
        -sd_rbox2(q0b, vec2<f32>(0.17, 0.31), 0.09),
    );

    // Pasted-on color-model revision decal: subtly tilted (~-2.4 deg) enamel tag with italic lowercase 'c'
    let qb0 = q - vec2<f32>(2.86, 0.03);
    let ca = 0.99912;
    let sa = -0.042;
    let qb = vec2<f32>(qb0.x * ca - qb0.y * sa, qb0.x * sa + qb0.y * ca);
    let d_tag = sd_rbox2(qb, vec2<f32>(0.48, 0.56), 0.11);
    let d_tag_sh = sd_rbox2(qb - vec2<f32>(0.055, 0.065), vec2<f32>(0.48, 0.56), 0.11);

    // Italic lowercase 'c' (baseline-aligned to RI200, sheared ~18 deg right-leaning)
    let qc0 = qb - vec2<f32>(0.0, 0.06);
    let qc = vec2<f32>(qc0.x + qc0.y * 0.32, qc0.y);
    let dc_ring = max(
        sd_rbox2(qc, vec2<f32>(0.29, 0.36), 0.19),
        -sd_rbox2(qc, vec2<f32>(0.13, 0.20), 0.09),
    );
    let dc = max(dc_ring, -sd_box2(qc - vec2<f32>(0.24, 0.0), vec2<f32>(0.22, 0.14)));

    let d = min(min(min(dr, di), d2), min(d0a, d0b));
    let aa = max(pxw / scale * 0.72, 0.012);
    let ri_m = 1.0 - smoothstep(-aa, aa, d);
    let tag_m = 1.0 - smoothstep(-aa, aa, d_tag);
    let sh_m = 1.0 - smoothstep(-aa * 2.2, aa * 2.2, d_tag_sh);
    let c_m = (1.0 - smoothstep(-aa, aa, dc)) * tag_m;
    return vec4<f32>(ri_m, tag_m, sh_m, c_m);
}

// ---------------------------------------------------------------- 9. COMPOSITE (Linear HDR CRT)
// t0 = eye, t1 = diffuse_q, t2 = halation_q
// Outputs pure linear scene-referred HDR light (1.0 = nominal paper white; phosphors peak 3-5x+).
@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4<f32> {
    let loc = in.pos.xy;
    let vpx = U.vp0.xy;
    let uv = loc / vpx;
    let view = U.view_curv.xyz;
    let curv = U.view_curv.w;
    let f = faceFromPixel(loc, vpx, view, curv);
    let pxw = 2.0 * view.z / vpx.y;
    let sdf = tubeSDF(f, U.vp0.z);

    let phos = textureSampleLevel(t0, s_linear, uv, 0.0).rgb
             + U.glass0.x * textureSampleLevel(t1, s_linear, uv, 0.0).rgb
             + U.glass0.y * textureSampleLevel(t2, s_linear, uv, 0.0).rgb;
    let m_phos = mat3x3<f32>(U.phos0.xyz, U.phos1.xyz, U.phos2.xyz);
    var lin = max(m_phos * phos, vec3<f32>(0.0));
    lin *= U.glass2.rgb;
    let fn_pos = f / vec2<f32>(4.0 / 3.0, 1.0);
    let r2 = dot(fn_pos, fn_pos);
    lin *= 1.0 - U.glass1.x * 0.25 * r2;

    let amb = U.glass0.z;
    let glassArea = smoothstep(0.07 + pxw, 0.07 - pxw, sdf);
    let screenGrey = vec3<f32>(0.30, 0.31, 0.30) * 0.05 * amb * smoothstep(pxw, -pxw, sdf);
    let hl = f - vec2<f32>(-0.75, -0.62);
    let spec = exp(-dot(hl, hl) / 0.18) * 0.06 + exp(-pow(abs(f.y + 0.85), 2.0) / 0.01) * 0.015;
    let refl = vec3<f32>(0.9, 0.95, 1.0) * spec * U.glass0.w * amb * glassArea;
    let ambFloor = min(amb * 2.0, 1.0);
    lin = lin * glassArea + screenGrey + refl + vec3<f32>(0.002, 0.0022, 0.0025) * ambFloor * glassArea;
    var scene_lin = lin * U.glass1.y;
    let room = vec3<f32>(0.0);

    let transparent_bg = U.cutoff.w > 0.5;
    var tv_alpha = 1.0;

    let btheme = U.i1.w;
    if btheme > 0 && sdf > 0.07 - pxw {
        let d = sdf - 0.07;
        let e = 0.002;
        let grad = vec2<f32>(
            tubeSDF(f + vec2<f32>(e, 0.0), U.vp0.z) - tubeSDF(f - vec2<f32>(e, 0.0), U.vp0.z),
            tubeSDF(f + vec2<f32>(0.0, e), U.vp0.z) - tubeSDF(f - vec2<f32>(0.0, e), U.vp0.z),
        );
        let n2 = normalize(grad + vec2<f32>(1e-6));
        let up_in = dot(n2, vec2<f32>(0.0, -1.0));

        // Uniform outer cabinet footprint across themes (only corner softness & subtle chin offset vary)
        var cab_half = vec2<f32>(1.55, 1.245);
        var cab_cy = 0.025;
        var cab_r = 0.032;
        var outer_bevel_w = 0.034;
        if btheme == 2 {
            // Sorry '90s: sleek boxy Sony Trinitron with slightly deeper chin & subtle organic corner softening
            cab_cy = 0.032;
            cab_r = 0.044;
            outer_bevel_w = 0.048;
        } else if btheme == 3 {
            // 2000s Silver Panic: clean flat-front metallic rectangle with gentle corner radius
            cab_cy = 0.028;
            cab_r = 0.052;
            outer_bevel_w = 0.040;
        } else if btheme == 4 {
            // Studio PVM: crisp boxy broadcast rack monitor
            cab_cy = 0.028;
            cab_r = 0.018;
            outer_bevel_w = 0.026;
        } else if btheme == 5 {
            // Atomic '98: organic late-90s rounded translucent polycarbonate shell
            cab_cy = 0.025;
            cab_r = 0.110;
            outer_bevel_w = 0.050;
        } else if btheme == 6 {
            // VT RI200: 1980s DEC VT100/VT220 sculpted beige industrial terminal shell
            cab_cy = 0.032;
            cab_r = 0.046;
            outer_bevel_w = 0.046;
        }

        let cf = f - vec2<f32>(0.0, cab_cy);
        let cab_sdf = boxSDF(cf, cab_half, cab_r);
        let cgrad = vec2<f32>(
            boxSDF(cf + vec2<f32>(e, 0.0), cab_half, cab_r) - boxSDF(cf - vec2<f32>(e, 0.0), cab_half, cab_r),
            boxSDF(cf + vec2<f32>(0.0, e), cab_half, cab_r) - boxSDF(cf - vec2<f32>(0.0, e), cab_half, cab_r),
        );
        let cn2 = normalize(cgrad + vec2<f32>(1e-6));
        let up_out = dot(cn2, vec2<f32>(0.0, -1.0));

        let bevel = 1.0 - smoothstep(0.0, 0.048, d);
        let outer = smoothstep(-outer_bevel_w, 0.0, cab_sdf);
        let lightBevel = 0.5 - 0.5 * up_in;
        let lightOuter = 0.5 + 0.5 * up_out;
        var shade = mix(0.58, 1.0 + 0.85 * lightBevel, bevel);
        shade = mix(shade, 0.35 + 1.05 * lightOuter, outer);

        // Real CRT phosphor screen spill (independent of Room light):
        let duv_scale = vec2<f32>(vpx.y / vpx.x, 1.0) / max(2.0 * view.z * (1.0 + curv * r2), 0.001);
        let uv_near = clamp(uv - n2 * (d * 1.15 + 0.045) * duv_scale, vec2<f32>(0.005), vec2<f32>(0.995));
        let uv_far = clamp(uv - n2 * (d * 0.75 + 0.085) * duv_scale, vec2<f32>(0.005), vec2<f32>(0.995));
        let spill_tight = max(m_phos * textureSampleLevel(t1, s_linear, uv_near, 0.0).rgb, vec3<f32>(0.0)) * U.glass2.rgb;
        let spill_wide = max(m_phos * textureSampleLevel(t2, s_linear, uv_far, 0.0).rgb, vec3<f32>(0.0)) * U.glass2.rgb;

        // Power state for live physical bezel LED (active even when Room light = 0)
        let pwr_on = clamp(U.emission.x * 1.35, 0.0, 1.0);
        let amb_gain = amb * 2.6;
        let micro_grain = 0.93 + 0.14 * hash12(floor(loc * 0.8));

        var cab = vec3<f32>(0.0);
        var emissive = vec3<f32>(0.0);

        if btheme == 1 {
            // 1. 1970s Walnut Woodgrain + Brushed Champagne Chrome Console (classic default)
            var plastic = vec3<f32>(0.017, 0.016, 0.015) * shade * micro_grain;
            let chromeMask = smoothstep(0.084, 0.090, d) * (1.0 - smoothstep(0.098, 0.104, d));
            let brush = 0.90 + 0.10 * sin(f.y * 260.0 + f.x * 12.0);
            let chrome = vec3<f32>(0.14, 0.132, 0.118) * brush * (0.65 + 0.65 * lightOuter);

            let woodMask = smoothstep(0.098, 0.106, d);
            let warp = 3.2 * vnoise(vec2<f32>(f.x * 2.4, f.y * 8.0)) + 1.4 * vnoise(vec2<f32>(f.x * 7.0, f.y * 20.0));
            let g1 = 0.5 + 0.5 * sin(f.y * 42.0 + warp);
            let g2 = 0.5 + 0.5 * sin(f.y * 115.0 + warp * 2.3 + f.x * 2.0);
            let grain = g1 * 0.68 + g2 * 0.32;
            var walnut = mix(vec3<f32>(0.022, 0.010, 0.0045), vec3<f32>(0.068, 0.031, 0.012), grain);
            walnut *= shade * (0.94 + 0.12 * vnoise(f * 36.0));

            cab = mix(plastic, walnut, woodMask);
            cab = mix(cab, chrome, chromeMask);
            // Vintage 70s dark-ebony chin nameplate with brushed champagne-gold "ZEROTH" wordmark
            let plate = step(abs(f.x), 0.165) * step(abs(f.y - 1.192), 0.030);
            let plate_rim = step(abs(f.x), 0.172) * step(abs(f.y - 1.192), 0.036) * (1.0 - plate);
            let zeroth_mask = sample_zeroth_wordmark(f - vec2<f32>(0.0, 1.192), pxw);
            cab = mix(cab, vec3<f32>(0.010, 0.008, 0.006), plate * 0.92);
            cab = mix(cab, vec3<f32>(0.15, 0.125, 0.072) * brush, plate_rim * 0.85);
            cab = mix(cab, vec3<f32>(0.24, 0.20, 0.115) * brush * (0.75 + 0.45 * lightOuter), zeroth_mask);
            cab *= amb_gain;
            cab += vec3<f32>(0.024, 0.019, 0.010) * zeroth_mask * (0.3 + 0.7 * clamp(amb * 2.0, 0.0, 1.0));

            let bevel_refl = spill_tight * bevel * (0.04 + 0.14 * (0.45 + 0.55 * lightBevel));
            let plastic_spill = spill_wide * vec3<f32>(0.022, 0.021, 0.020) * (1.0 - woodMask) * (1.0 - chromeMask) * exp(-d * 18.0);
            let chrome_spill = spill_wide * vec3<f32>(0.085, 0.080, 0.072) * brush * chromeMask * (0.65 + 0.55 * lightOuter);
            let logo_spill = spill_wide * vec3<f32>(0.16, 0.14, 0.09) * zeroth_mask;
            cab += bevel_refl + plastic_spill + chrome_spill + logo_spill;

            // Warm vintage amber pilot lamp on lower right
            let led_d = length(f - vec2<f32>(1.14, 1.19));
            let led_col = mix(vec3<f32>(0.18, 0.03, 0.01), vec3<f32>(1.15, 0.42, 0.05), pwr_on);
            emissive += led_col * ((1.0 - smoothstep(0.004, 0.012, led_d)) + 0.28 * exp(-led_d * 75.0) * pwr_on);
        } else if btheme == 2 {
            // 2. "SORRY '90s" — True Jet-Black 1990s Sony Trinitron (simplified organic sculpted geometry)
            let inner_cove = 1.0 - smoothstep(0.0, 0.062, d);
            // Smooth organic sculpted outer shoulder contour + gentle overhead satin sheen
            let shoulder = smoothstep(-0.048, -0.008, cab_sdf) * (1.0 - smoothstep(-0.006, 0.0, cab_sdf));
            let top_rim = shoulder * pow(clamp(lightOuter, 0.0, 1.0), 1.6);
            let fine_tex = 0.96 + 0.08 * hash12(floor(loc * 1.0));
            // True deep matte-black Sony ABS (low linear albedo so it reads jet black, never gray)
            let sony_shade = mix(0.62, 1.25 + 0.65 * lightBevel, inner_cove);
            var abs_black = vec3<f32>(0.0038, 0.0040, 0.0045) * sony_shade * fine_tex;
            // Subtle satin catch-light strictly along the softly sculpted outer shoulder & inner cove edge
            abs_black += vec3<f32>(0.0075, 0.0078, 0.0088) * top_rim;
            let cove_lip = smoothstep(0.052, 0.060, d) * (1.0 - smoothstep(0.062, 0.072, d));
            abs_black += vec3<f32>(0.0032, 0.0034, 0.0038) * cove_lip * (0.4 + 0.6 * lightBevel);

            // Simplified single horizontal sculpted chin reveal crease (classic Sony front panel contour)
            let chin_span = step(abs(f.x), 1.44);
            let chin_groove = (1.0 - smoothstep(0.0, 0.005, abs(f.y - 1.132))) * chin_span;
            let chin_lip = (1.0 - smoothstep(0.0, 0.006, abs(f.y - 1.138))) * chin_span;
            abs_black *= 1.0 - 0.65 * chin_groove;
            abs_black += vec3<f32>(0.0022, 0.0023, 0.0026) * chin_lip;

            // Minimalist dark-ruby IR sensor window tucked cleanly on lower-right chin
            let ir_box = step(abs(f.x - 1.21), 0.022) * step(abs(f.y - 1.198), 0.011);
            abs_black = mix(abs_black, vec3<f32>(0.007, 0.0012, 0.0016), ir_box);

            // Crisp brushed-silver "S O R R Y" wordmark centered cleanly on the lower chin
            let sorry_mask = sample_sorry_wordmark(f - vec2<f32>(0.0, 1.198), pxw);
            let silver_logo = vec3<f32>(0.22, 0.228, 0.242) * (0.75 + 0.35 * lightOuter);
            cab = mix(abs_black, silver_logo, sorry_mask) * amb_gain;
            // Subtle metallic glint so the SORRY wordmark remains delicately legible in dim rooms
            cab += vec3<f32>(0.022, 0.023, 0.026) * sorry_mask * (0.30 + 0.70 * clamp(amb * 2.0, 0.0, 1.0));

            // Glossy curved inner cove catches true color-accurate phosphor bounce; outer black stays deep
            let bevel_refl = spill_tight * inner_cove * (0.045 + 0.15 * (0.42 + 0.58 * lightBevel));
            let body_spill = spill_wide * vec3<f32>(0.010, 0.010, 0.011) * exp(-d * 18.0);
            let logo_spill = spill_wide * vec3<f32>(0.15, 0.15, 0.16) * sorry_mask;
            cab += bevel_refl + body_spill + logo_spill;

            // Iconic tiny Sony green-on / dim-red-standby Power LED on lower right
            let led_d = length(f - vec2<f32>(1.285, 1.198));
            let led_col = mix(vec3<f32>(0.34, 0.02, 0.015), vec3<f32>(0.10, 1.05, 0.32), pwr_on);
            emissive += led_col * ((1.0 - smoothstep(0.0035, 0.0095, led_d)) + 0.22 * exp(-led_d * 88.0));
        } else if btheme == 3 {
            // 3. 2000s Satin Metallic Silver WEGA Cabinet
            let inner_ring = 1.0 - smoothstep(0.048, 0.056, d);
            let seam = smoothstep(0.050, 0.055, d) * (1.0 - smoothstep(0.056, 0.061, d));
            let brush = 0.92 + 0.08 * sin(f.y * 320.0 + f.x * 8.0) + 0.03 * vnoise(vec2<f32>(f.x * 14.0, f.y * 120.0));
            let sheen = 0.78 + 0.38 * smoothstep(-1.4, 0.9, -f.x * 0.45 - f.y * 0.55);
            var silver = vec3<f32>(0.165, 0.175, 0.195) * brush * sheen * mix(0.66, 1.12, lightOuter);
            let graphite = vec3<f32>(0.014, 0.015, 0.018) * shade * micro_grain;
            cab = mix(silver, graphite, inner_ring);
            cab *= 1.0 - 0.65 * seam;

            // Perforated dark-graphite stereo speaker louvers on lower left & right
            let in_spk = step(0.60, abs(f.x)) * step(abs(f.x), 1.24) * step(1.148, f.y) * step(f.y, 1.232);
            let dots = smoothstep(0.25, 0.65, sin(f.x * 165.0)) * smoothstep(0.25, 0.65, sin(f.y * 220.0));
            cab = mix(cab, vec3<f32>(0.024, 0.027, 0.032), in_spk * dots * 0.85);

            // Silkscreened dark Panasonic-style "Panic" wordmark directly on the satin silver chin
            let panic_mask = sample_panic_wordmark(f - vec2<f32>(0.0, 1.192), pxw);
            cab = mix(cab, vec3<f32>(0.010, 0.014, 0.024), panic_mask * 0.96);
            cab *= amb_gain;

            let bevel_refl = spill_tight * bevel * (0.045 + 0.15 * (0.45 + 0.55 * lightBevel));
            let silver_spill = spill_wide * vec3<f32>(0.085, 0.090, 0.098) * (1.0 - inner_ring) * (1.0 - panic_mask * 0.85) * brush * exp(-d * 11.0);
            let ring_spill = spill_wide * vec3<f32>(0.020, 0.021, 0.024) * inner_ring * exp(-d * 18.0);
            cab += bevel_refl + silver_spill + ring_spill;

            // Ice-blue WEGA power LED (dim red in standby)
            let led_d = length(f - vec2<f32>(1.32, 1.192));
            let led_col = mix(vec3<f32>(0.32, 0.04, 0.03), vec3<f32>(0.18, 0.68, 1.25), pwr_on);
            emissive += led_col * ((1.0 - smoothstep(0.004, 0.011, led_d)) + 0.28 * exp(-led_d * 78.0));
        } else if btheme == 4 {
            // 4. Industrial Studio PVM / Broadcast Rack Monitor
            let inner_mask = 1.0 - smoothstep(0.044, 0.050, d);
            let groove = smoothstep(0.047, 0.051, d) * (1.0 - smoothstep(0.053, 0.057, d));
            let coat = 0.95 + 0.10 * hash12(floor(loc * 1.1));
            var slate = vec3<f32>(0.046, 0.050, 0.056) * shade * coat;
            let dark_mask = vec3<f32>(0.014, 0.015, 0.018) * shade * coat;
            cab = mix(slate, dark_mask, inner_mask);
            cab *= 1.0 - 0.6 * groove;

            // Front broadcast calibration control bay along bottom chin
            let bay = step(abs(f.x), 0.78) * step(1.142, f.y) * step(f.y, 1.238);
            cab = mix(cab, vec3<f32>(0.022, 0.024, 0.028) * coat, bay * 0.85);
            // Tiny molded pushbuttons & calibration rotary knobs inside the front bay
            let btn_zone = step(abs(f.x + 0.34), 0.36) * step(abs(f.y - 1.19), 0.015);
            let btn_cell = smoothstep(0.15, 0.35, sin((f.x + 0.70) * 52.0));
            cab = mix(cab, vec3<f32>(0.075, 0.080, 0.090), btn_zone * btn_cell * 0.85);
            // 4 rotary pot dials on the right half of the calibration bay
            let kx = (f.x - 0.12) / 0.16;
            let k_idx = round(kx);
            if k_idx >= 0.0 && k_idx <= 3.0 {
                let kd = length(vec2<f32>(f.x - (0.12 + k_idx * 0.16), f.y - 1.19));
                cab = mix(cab, vec3<f32>(0.010, 0.011, 0.013), 1.0 - smoothstep(0.020, 0.024, kd));
                cab = mix(cab, vec3<f32>(0.092, 0.098, 0.108), 1.0 - smoothstep(0.014, 0.018, kd));
                cab = mix(cab, vec3<f32>(0.22, 0.23, 0.25), (1.0 - smoothstep(0.002, 0.005, abs(f.x - (0.12 + k_idx * 0.16)))) * step(f.y, 1.19) * step(1.174, f.y));
            }

            // 4 machined Phillips rack screws tucked neatly in the square cabinet corners
            let sc_pos = cab_half - vec2<f32>(0.078, 0.078);
            let fp = abs(cf) - sc_pos;
            let sd = length(fp);
            let screw_well = 1.0 - smoothstep(0.027, 0.032, sd);
            let screw_head = 1.0 - smoothstep(0.020, 0.024, sd);
            let phillips = ((1.0 - smoothstep(0.002, 0.005, abs(fp.x))) * step(abs(fp.y), 0.013))
                         + ((1.0 - smoothstep(0.002, 0.005, abs(fp.y))) * step(abs(fp.x), 0.013));
            cab = mix(cab, vec3<f32>(0.010, 0.011, 0.013), screw_well);
            cab = mix(cab, vec3<f32>(0.11, 0.115, 0.125), screw_head);
            cab = mix(cab, vec3<f32>(0.020, 0.022, 0.026), min(phillips, 1.0) * screw_head);

            // Top-center recessed broadcast Tally window
            let tally = step(abs(f.x), 0.055) * step(abs(f.y + 1.148), 0.014);
            cab = mix(cab, vec3<f32>(0.09, 0.025, 0.015), tally);
            cab *= amb_gain;

            let bevel_refl = spill_tight * bevel * (0.04 + 0.13 * (0.45 + 0.55 * lightBevel));
            let metal_spill = spill_wide * vec3<f32>(0.035, 0.037, 0.040) * exp(-d * 14.0);
            cab += bevel_refl + metal_spill;

            // Green/amber PVM power & tally LEDs
            let led_d = length(f - vec2<f32>(0.96, 1.19));
            let led_col = mix(vec3<f32>(0.38, 0.16, 0.02), vec3<f32>(0.22, 1.05, 0.44), pwr_on);
            emissive += led_col * ((1.0 - smoothstep(0.004, 0.011, led_d)) + 0.24 * exp(-led_d * 80.0));
            emissive += vec3<f32>(0.95, 0.58, 0.08) * tally * 0.22 * pwr_on;
        } else if btheme == 5 {
            // 5. 1998 Translucent Frosted Atomic Purple Polycarbonate Shell
            let frost = 0.94 + 0.12 * vnoise(f * 65.0);
            let rim_gloss = smoothstep(-0.036, -0.005, cab_sdf) * (0.45 + 0.55 * lightOuter);
            var purple = vec3<f32>(0.062, 0.024, 0.135) * shade * frost;
            purple += vec3<f32>(0.11, 0.065, 0.20) * rim_gloss;

            // Internal braided copper degaussing coil loop visible through the translucent plastic
            let coil = smoothstep(0.046, 0.055, d) * (1.0 - smoothstep(0.078, 0.088, d));
            let coil_braid = 0.78 + 0.22 * sin((f.x + f.y) * 90.0);
            purple = mix(purple, vec3<f32>(0.095, 0.046, 0.028) * coil_braid, coil * 0.42);

            // Subtle internal structural mold ribs & PCB traces along bottom/right interior
            let pcb_zone = step(0.11, d) * step(cab_sdf, -0.025) * (step(0.95, f.y) + step(1.36, f.x));
            let trace_x = smoothstep(0.92, 0.98, abs(sin(f.x * 58.0)));
            let trace_y = smoothstep(0.92, 0.98, abs(sin(f.y * 58.0)));
            let traces = max(trace_x, trace_y) * min(pcb_zone, 1.0);
            purple += vec3<f32>(0.035, 0.075, 0.065) * traces * 0.55;

            // Internal radial structural ribs at regular intervals
            let rib = smoothstep(0.96, 0.995, abs(sin((f.x * 5.2 + f.y * 5.2) * PI))) * smoothstep(0.08, 0.11, d);
            purple *= 1.0 - 0.22 * rib;

            // Frosted bright-silver RCA-style "R U OK" wordmark silkscreened on the lower chin
            let ruok_mask = sample_ruok_wordmark(f - vec2<f32>(0.0, 1.192), pxw);
            purple = mix(purple, vec3<f32>(0.24, 0.23, 0.28) * (0.8 + 0.3 * lightOuter), ruok_mask);

            cab = purple * amb_gain;
            cab += vec3<f32>(0.028, 0.026, 0.034) * ruok_mask * (0.35 + 0.65 * clamp(amb * 2.0, 0.0, 1.0));

            // Real translucent subsurface phosphor refraction: screen colors glow softly through the purple shell!
            let bevel_refl = spill_tight * bevel * (0.06 + 0.18 * (0.45 + 0.55 * lightBevel));
            let subsurf = spill_wide * vec3<f32>(0.14, 0.085, 0.22) * exp(-d * 6.8) * frost;
            let rim_refract = spill_wide * vec3<f32>(0.16, 0.11, 0.25) * rim_gloss * 0.45;
            let ruok_spill = spill_wide * vec3<f32>(0.18, 0.18, 0.22) * ruok_mask;
            cab += bevel_refl + subsurf + rim_refract + ruok_spill;

            // Neon mint-green Atomic '98 power LED
            let led_d = length(f - vec2<f32>(1.24, 1.19));
            let led_col = mix(vec3<f32>(0.36, 0.04, 0.18), vec3<f32>(0.22, 1.18, 0.86), pwr_on);
            emissive += led_col * ((1.0 - smoothstep(0.004, 0.012, led_d)) + 0.34 * exp(-led_d * 65.0));
        } else {
            // 6. 1980s DEC VT100/VT220 Terminal Monitor Cabinet ("RI200" — Remote Interface 200)
            // Signature two-tone DEC industrial design: warm putty-ivory textured ABS outer shell
            // with a deep recessed matte-charcoal glare hood framing the 4:3 CRT tube.
            let hood_mask = 1.0 - smoothstep(0.082, 0.092, d);
            let hood_step = smoothstep(0.086, 0.093, d) * (1.0 - smoothstep(0.095, 0.104, d));
            let stipple = 0.94 + 0.12 * hash12(floor(loc * 0.95));
            let shoulder = smoothstep(-0.046, -0.006, cab_sdf) * (1.0 - smoothstep(-0.005, 0.0, cab_sdf));
            let top_catch = shoulder * pow(clamp(lightOuter, 0.0, 1.0), 1.45);

            // Warm 1980s DEC putty-beige ABS shell (slightly darker on bottom, warm catch-light on top)
            var putty = vec3<f32>(0.155, 0.144, 0.122) * mix(0.68, 1.14, lightOuter) * stipple;
            putty += vec3<f32>(0.032, 0.030, 0.025) * top_catch;

            // Deep matte-charcoal inner CRT glare hood
            let hood_shade = mix(0.56, 1.20 + 0.65 * lightBevel, bevel);
            let charcoal = vec3<f32>(0.012, 0.013, 0.015) * hood_shade * stipple;

            cab = mix(putty, charcoal, hood_mask);
            // Crisp dark parting shadow lip where the beige shell steps down into the dark hood
            cab *= 1.0 - 0.62 * hood_step;

            // Subtle upper-shell cooling louver slots on top-left & top-right beige brow
            let in_vents = step(0.62, abs(f.x)) * step(abs(f.x), 1.28) * step(-1.182, f.y) * step(f.y, -1.140);
            let vent_slats = smoothstep(0.42, 0.72, sin(f.x * 135.0));
            cab = mix(cab, vec3<f32>(0.022, 0.020, 0.017), in_vents * vent_slats * 0.80);

            // Signature DEC-style dark charcoal lower chin faceplate strip
            let strip_sdf = sd_rbox2(f - vec2<f32>(0.0, 1.192), vec2<f32>(1.36, 0.044), 0.014);
            let strip_mask = 1.0 - smoothstep(-0.003, 0.003, strip_sdf);
            let strip_rim = (1.0 - smoothstep(0.0, 0.006, abs(strip_sdf))) * (1.0 - strip_mask * 0.5);
            let strip_col = vec3<f32>(0.014, 0.015, 0.018) * stipple * (0.85 + 0.25 * lightOuter);
            cab = mix(cab, strip_col, strip_mask);
            cab *= 1.0 - 0.45 * strip_rim;

            // Sitron hardware brand mark: 1980s geometric half-circle lemon slice + "SITRON" wordmark + divider
            let sitron = sample_sitron_brand(f, pxw);
            let lem_stroke = sitron.x;
            let lem_fill = sitron.y;
            let sitron_txt = sitron.z;
            let lem_pulp = vec3<f32>(0.095, 0.075, 0.014) * (0.80 + 0.30 * lightOuter);
            let lem_ink = vec3<f32>(0.42, 0.34, 0.045) * (0.82 + 0.34 * lightOuter);
            cab = mix(cab, lem_pulp, lem_fill * 0.65);
            cab = mix(cab, lem_ink, lem_stroke);
            let sitron_ink = vec3<f32>(0.25, 0.242, 0.215) * (0.80 + 0.30 * lightOuter);
            cab = mix(cab, sitron_ink, sitron_txt);
            // Subtle brushed vertical divider between "SITRON" brand and "RI200c" model badge
            let div_m = 1.0 - smoothstep(-0.0018, 0.0018, sd_box2(f - vec2<f32>(-0.993, 1.192), vec2<f32>(0.0020, 0.017)));
            cab = mix(cab, vec3<f32>(0.095, 0.092, 0.085), div_m * 0.85);

            // Crisp ivory-silver "RI200" silk-screen + pasted-on burgundy enamel italic "c" badge
            let ri_wm = sample_ri200_wordmark(f - vec2<f32>(-0.84, 1.192), pxw);
            let ri_mask = ri_wm.x;
            let c_tag = ri_wm.y;
            let c_sh = ri_wm.z;
            let c_mask = ri_wm.w;
            let ri_ink = vec3<f32>(0.26, 0.25, 0.225) * (0.80 + 0.30 * lightOuter);
            cab = mix(cab, ri_ink, ri_mask);
            // Subtle drop shadow under the stuck-on color-revision decal
            cab *= 1.0 - 0.55 * c_sh * (1.0 - c_tag);
            // Glossy burgundy enamel decal body with subtle top-edge sheen
            let c_tag_sheen = 1.0 - smoothstep(1.174, 1.208, f.y);
            let c_tag_col = vec3<f32>(0.225, 0.036, 0.030) * (0.78 + 0.36 * lightOuter)
                + vec3<f32>(0.038, 0.012, 0.010) * c_tag_sheen;
            cab = mix(cab, c_tag_col, c_tag);
            // Crisp glossy warm-ivory italic lowercase 'c' stamped on the decal
            let c_ink = vec3<f32>(0.33, 0.315, 0.285) * (0.82 + 0.34 * lightOuter);
            cab = mix(cab, c_ink, c_mask);

            // Three subtle recessed tactile SET-UP / CONTRAST / HOLD control tabs on center-right chin
            let tab_zone = step(0.18, f.x) * step(f.x, 0.68) * step(abs(f.y - 1.192), 0.016);
            let tab_cells = smoothstep(0.10, 0.35, sin((f.x - 0.18) * 38.0));
            cab = mix(cab, vec3<f32>(0.048, 0.047, 0.044), tab_zone * tab_cells * 0.85);

            cab *= amb_gain;
            // Keep the Sitron lemon logo & RI200c wordmark softly legible even in a pitch-black room!
            let dim_read = 0.28 + 0.72 * clamp(amb * 2.0, 0.0, 1.0);
            cab += vec3<f32>(0.032, 0.031, 0.027) * (ri_mask + sitron_txt * 0.92) * dim_read;
            cab += vec3<f32>(0.048, 0.039, 0.006) * lem_stroke * dim_read;
            cab += vec3<f32>(0.010, 0.008, 0.002) * lem_fill * (1.0 - lem_stroke) * dim_read;
            cab += vec3<f32>(0.026, 0.005, 0.004) * c_tag * (1.0 - c_mask) * dim_read;
            cab += vec3<f32>(0.042, 0.040, 0.035) * c_mask * dim_read;

            // Realistic CRT phosphor screen spill onto the recessed dark hood & warm beige putty frame
            let bevel_refl = spill_tight * bevel * (0.045 + 0.16 * (0.45 + 0.55 * lightBevel));
            let hood_spill = spill_wide * vec3<f32>(0.022, 0.023, 0.025) * hood_mask * exp(-d * 15.0);
            let putty_spill = spill_wide * vec3<f32>(0.095, 0.088, 0.075) * (1.0 - hood_mask) * (1.0 - strip_mask) * exp(-d * 10.5);
            let ri_spill = spill_wide * (
                vec3<f32>(0.18, 0.175, 0.16) * (ri_mask + sitron_txt * 0.90 + c_mask * 1.15)
                + vec3<f32>(0.22, 0.185, 0.045) * lem_stroke
                + vec3<f32>(0.09, 0.035, 0.03) * c_tag * (1.0 - c_mask)
            );
            cab += bevel_refl + hood_spill + putty_spill + ri_spill;

            // Classic VT100/VT220 4-LED status bar on lower-right chin strip (POWER, ON LINE, LOCAL, LOCK)
            let led_p = length(f - vec2<f32>(1.02, 1.192));
            let led_o = length(f - vec2<f32>(1.10, 1.192));
            let led_l = length(f - vec2<f32>(1.18, 1.192));
            let led_k = length(f - vec2<f32>(1.26, 1.192));

            let col_pwr = mix(vec3<f32>(0.18, 0.02, 0.015), vec3<f32>(0.12, 1.05, 0.34), pwr_on);
            let col_onl = mix(vec3<f32>(0.03, 0.03, 0.02), vec3<f32>(0.95, 0.68, 0.10), pwr_on);
            let col_dim = vec3<f32>(0.045, 0.018, 0.014);

            emissive += col_pwr * ((1.0 - smoothstep(0.0035, 0.0095, led_p)) + 0.24 * exp(-led_p * 85.0) * pwr_on);
            emissive += col_onl * ((1.0 - smoothstep(0.0035, 0.0095, led_o)) + 0.22 * exp(-led_o * 85.0) * pwr_on);
            emissive += col_dim * (1.0 - smoothstep(0.0035, 0.0095, led_l));
            emissive += col_dim * (1.0 - smoothstep(0.0035, 0.0095, led_k));
        }

        let bz_lin = (cab + emissive) * U.glass1.y;
        let a = smoothstep(0.07 - pxw, 0.07 + pxw, sdf);
        let outside = smoothstep(-pxw, pxw, cab_sdf);
        scene_lin = mix(scene_lin, bz_lin, a);
        scene_lin = mix(scene_lin, room, outside);
        if transparent_bg {
            // Solid cabinet alpha (with subtle frosted translucency on Atomic '98 outer shell!)
            // plus a delicate soft drop shadow right outside the floating TV casing.
            var cab_a = 1.0;
            if btheme == 5 {
                cab_a = mix(0.86, 1.0, 1.0 - smoothstep(0.0, 0.048, d));
            }
            let shadow_a = 0.36 * exp(-max(cab_sdf, 0.0) * 28.0) * step(0.0, cab_sdf);
            let bezel_a = mix(cab_a, shadow_a, outside);
            tv_alpha = mix(1.0, bezel_a, a);
        }
    } else if btheme == 0 && sdf > 0.07 - pxw {
        let out_g = smoothstep(0.07 - pxw, 0.07 + pxw, sdf);
        scene_lin = mix(scene_lin, room, out_g);
        if transparent_bg {
            let shadow_a = 0.32 * exp(-max(sdf - 0.07, 0.0) * 28.0) * step(0.07, sdf);
            tv_alpha = mix(1.0, shadow_a, out_g);
        }
    }
    return vec4<f32>(max(scene_lin, vec3<f32>(0.0)), tv_alpha);
}

// ---------------------------------------------------------------- 10. PRESENT (Swapchain HDR / SDR + UI)
// t0 = linear HDR CRT texture (crt_rect.zw), t1 = premultiplied sRGB egui UI overlay (full window)
fn srgb_to_linear(s: vec3<f32>) -> vec3<f32> {
    let low = s / 12.92;
    let hi = pow(max((s + 0.055) / 1.055, vec3<f32>(0.0)), vec3<f32>(2.4));
    return select(hi, low, s < vec3<f32>(0.04045));
}

fn linear_to_srgb(l: vec3<f32>) -> vec3<f32> {
    let c = clamp(l, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, low, c < vec3<f32>(0.0031308));
}

fn tonemap_sdr(x: vec3<f32>) -> vec3<f32> {
    let hi = 0.8 + 0.2 * (vec3<f32>(1.0) - exp(-(x - 0.8) / 0.2));
    return select(x, hi, x >= vec3<f32>(0.8));
}

fn hdr_rolloff(nits: vec3<f32>, peak: f32) -> vec3<f32> {
    let knee = peak * 0.82;
    let span = max(peak - knee, 1.0);
    let hi = knee + span * (vec3<f32>(1.0) - exp(-(nits - knee) / span));
    return select(nits, hi, nits >= vec3<f32>(knee));
}

fn rec709_to_rec2020(c: vec3<f32>) -> vec3<f32> {
    let m = mat3x3<f32>(
        vec3<f32>(0.627404, 0.069097, 0.016391),
        vec3<f32>(0.329283, 0.919540, 0.088013),
        vec3<f32>(0.043313, 0.011362, 0.895595),
    );
    return max(m * c, vec3<f32>(0.0));
}

fn linear_nits_to_pq(nits: vec3<f32>) -> vec3<f32> {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let y = pow(clamp(nits / 10000.0, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(m1));
    return pow(max((c1 + c2 * y) / (1.0 + c3 * y), vec3<f32>(0.0)), vec3<f32>(m2));
}

@fragment
fn fs_present(in: VsOut) -> @location(0) vec4<f32> {
    let pos = in.pos.xy;
    let r = U.crt_rect;
    var crt_lin = vec3<f32>(0.0);
    var crt_a = 0.0;
    if pos.x >= r.x && pos.y >= r.y && pos.x < r.x + r.z && pos.y < r.y + r.w {
        let crt_uv = (pos - r.xy) / max(r.zw, vec2<f32>(1.0));
        let s = textureSampleLevel(t0, s_linear, crt_uv, 0.0);
        crt_lin = s.rgb;
        crt_a = clamp(s.a, 0.0, 1.0);
    }

    // Premultiplied sRGB egui UI overlay
    let ui_px = vec2<i32>(pos);
    let ui_raw = textureLoad(t1, ui_px, 0);
    let ui_a = clamp(ui_raw.a, 0.0, 1.0);
    // Un-premultiply before converting sRGB -> linear, then re-apply alpha
    let ui_srgb = select(vec3<f32>(0.0), clamp(ui_raw.rgb / max(ui_a, 1e-4), vec3<f32>(0.0), vec3<f32>(1.0)), ui_a > 1e-4);
    let ui_lin = srgb_to_linear(ui_srgb) * ui_a;

    let mode = i32(U.hdr0.x + 0.5);
    let alpha_mode = i32(U.cutoff.w + 0.5); // 0 = opaque, 1 = premultiplied transparent, 2 = postmultiplied
    let paper = U.hdr0.y;
    let peak = max(U.hdr0.z, 100.0);
    let ui_nits = U.hdr0.w;

    let out_a = select(1.0, clamp(ui_a + crt_a * (1.0 - ui_a), 0.0, 1.0), alpha_mode > 0);
    let crt_w = select(1.0, crt_a, alpha_mode > 0);

    if mode == 2 {
        // Native HDR scRGB (Rgba16Float, ExtendedSrgbLinear): 1.0 = 80 nits (Windows DX12 / Linux Vulkan)
        let crt_nits = hdr_rolloff(crt_lin * paper, peak);
        var out_rgb = (crt_nits * crt_w * (1.0 - ui_a) + ui_lin * ui_nits) / 80.0;
        if alpha_mode == 2 {
            out_rgb = select(vec3<f32>(0.0), out_rgb / max(out_a, 1e-4), out_a > 1e-4);
        }
        return vec4<f32>(out_rgb, out_a);
    }
    if mode == 3 {
        // Native HDR Metal EDR (Rgba16Float, ExtendedSrgbLinear on macOS): 1.0 = SDR white
        let headroom = max(peak / max(paper, 1.0), 1.0);
        let crt_edr = hdr_rolloff(crt_lin, headroom);
        var out_rgb = crt_edr * crt_w * (1.0 - ui_a) + ui_lin;
        if alpha_mode == 2 {
            out_rgb = select(vec3<f32>(0.0), out_rgb / max(out_a, 1e-4), out_a > 1e-4);
        }
        return vec4<f32>(out_rgb, out_a);
    }
    if mode == 4 {
        // Native HDR10 PQ (Rgb10a2Unorm, Bt2100Pq): 10-bit ST.2084 PQ
        let crt_nits = hdr_rolloff(crt_lin * paper, peak);
        let out_nits = crt_nits * crt_w * (1.0 - ui_a) + ui_lin * ui_nits;
        let pq = linear_nits_to_pq(rec709_to_rec2020(out_nits));
        return vec4<f32>(pq, out_a);
    }

    // SDR output (mode 0 = *Unorm gamma-encoded, mode 1 = *Srgb linear-encoded)
    let crt_sdr = pow(clamp(tonemap_sdr(crt_lin), vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    var col = crt_sdr * crt_w * (1.0 - ui_a) + ui_raw.rgb;
    let dn = rnd3(u32(pos.x), u32(pos.y), U.u0.x) - 0.5;
    let dither_mask = step(1.0 / 512.0, max(col.r, max(col.g, col.b))) * step(0.02, out_a);
    col += (dn / 255.0) * dither_mask;
    if alpha_mode == 1 {
        // Strict premultiplied invariant: rgb <= alpha so transparent regions are 100% invisible
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(out_a));
    } else if alpha_mode == 2 {
        col = select(vec3<f32>(0.0), clamp(col / max(out_a, 1e-4), vec3<f32>(0.0), vec3<f32>(1.0)), out_a > 1e-4);
    } else {
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if mode == 1 {
        let lin_col = srgb_to_linear(col);
        return vec4<f32>(select(lin_col, min(lin_col, vec3<f32>(out_a)), alpha_mode == 1), out_a);
    }
    return vec4<f32>(col, out_a);
}

// ---------------------------------------------------------------- 11. REAL CRT OUTPUTS (Bypass Tube)
// Clean 4:3 broadcast source + station bug + green TV OSD (no RF noise, no scanlines/mask/bezel).
// t0 = img_view, t1 = badge_view, t_osd = OSD overlay.
@fragment
fn fs_clean_tv_out(in: VsOut) -> @location(0) vec4<f32> {
    let sz = max(U.crt_rect.zw, vec2<f32>(1.0));
    let uv = clamp(in.pos.xy / sz, vec2<f32>(0.0), vec2<f32>(1.0));
    let pat = U.u0.y;
    var c: vec3<f32>;
    if pat == 0u { c = pat_bars(uv); }
    else if pat == 1u { c = pat_crosshatch(uv, sz); }
    else if pat == 2u { c = pat_chart(uv); }
    else if pat == 3u { c = pat_demo(uv, sz, U.p0.x); }
    else if pat == 4u { c = pat_motion(uv, U.p0.x); }
    else if pat == 5u { c = pat_ramp(uv); }
    else if pat == 6u { c = U.flat_reset.rgb; }
    else { c = pat_image(uv); }
    if U.glass2.w > 0.5 {
        let bug = textureSampleLevel(t1, s_linear, uv, 0.0);
        c = c * (1.0 - bug.a) + bug.rgb;
    }
    if U.scan2.w > 0.5 {
        let ov = textureSampleLevel(t_osd, s_linear, uv, 0.0);
        c = mix(c, ov.rgb, ov.a);
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// Post-tuner / pre-tube analog signal output for feeding a real CRT over composite/RF:
// preserves ALL RF snow, VHS tracking & shuttle bars, ghosting, interference, sync jitter,
// vertical hold roll, NTSC composite artifacts, and green TV OSD — while stripping fake
// scanlines, shadow mask, screen curvature, bezel, and phosphor glass bloom!
// t0 = drive (SW x NL), t_lines = line jitter table, t_osd = OSD overlay.
@fragment
fn fs_real_crt_signal(in: VsOut) -> @location(0) vec4<f32> {
    let sz = max(U.crt_rect.zw, vec2<f32>(1.0));
    let uv = clamp(in.pos.xy / sz, vec2<f32>(0.0), vec2<f32>(1.0));
    let s0 = mix(ACT0, ACT1, uv.x);
    // Subtract field interlace offset (`U.geom1.z`) so alternating 240-line fields align cleanly
    // instead of bobbing up and down at 30 Hz, while still preserving vertical hold roll (`U.geom1.y`).
    let lf = mix(VACT0, VACT0 + VLINES, uv.y) + U.geom1.y - U.geom1.z - 0.5;
    let k0 = floor(lf);
    let fy = lf - k0;
    let l0 = gl_mod(k0, NL);
    let l1 = gl_mod(k0 + 1.0, NL);
    let h0 = textureLoad(t_lines, vec2<i32>(clamp(i32(l0), 0, NL_I - 1), 0), 0).x;
    let h1 = textureLoad(t_lines, vec2<i32>(clamp(i32(l1), 0, NL_I - 1), 0), 0).x;
    let ty0 = (l0 + 0.5) / NL;
    let ty1 = (l1 + 0.5) / NL;
    // Gentle 3-tap horizontal video-output low-pass removes harsh 4xfsc subcarrier aliasing
    // while keeping RF snow, VHS tracking bars, ghosting, interference, and sync jitter intact.
    let tap = 1.25 / SW;
    let u0 = (s0 + h0) / SW;
    let u1 = (s0 + h1) / SW;
    let c0 = 0.25 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u0 - tap, ty0), 0.0).rgb
           + 0.50 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u0,       ty0), 0.0).rgb
           + 0.25 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u0 + tap, ty0), 0.0).rgb;
    let c1 = 0.25 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u1 - tap, ty1), 0.0).rgb
           + 0.50 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u1,       ty1), 0.0).rgb
           + 0.25 * textureSampleLevel(t0, s_repeat_x, vec2<f32>(u1 + tap, ty1), 0.0).rgb;
    var c = mix(c0, c1, fy);
    if U.scan2.w > 0.5 {
        let ov = textureSampleLevel(t_osd, s_linear, uv, 0.0);
        c = mix(c, ov.rgb, ov.a);
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
