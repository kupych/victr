//! Co-channel RF interference / subliminal analog-horror image bleed for ViCTR.
//!
//! Triggered live over OSC (`/victr/bleed <"entity"|"eye"|"tablet"|/path/to/img.png> [duration_s] [strength]`).
//! Composites a torn, noisy spectral broadcast frame directly into the pre-CRT signal buffer
//! so it inherits genuine horizontal sync tear, scanlines, bloom, and phosphor afterglow.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

pub const BLEED_W: usize = 320;
pub const BLEED_H: usize = 240;

pub struct BleedOverlay {
    pub started_at: Instant,
    pub duration_s: f32,
    pub strength: f32,
    pub src_w: usize,
    pub src_h: usize,
    pub src_rgba: Vec<u8>,
}

impl BleedOverlay {
    pub fn from_source(source: &str, duration_s: f32, strength: f32) -> Self {
        let trimmed = source.trim();
        let (src_w, src_h, src_rgba) = match trimmed.to_ascii_lowercase().as_str() {
            "" | "entity" | "scream" | "face" => (BLEED_W, BLEED_H, gen_screaming_entity(BLEED_W, BLEED_H)),
            "eye" | "iris" => (BLEED_W, BLEED_H, gen_staring_eye(BLEED_W, BLEED_H)),
            "tablet" | "cuneiform" => (BLEED_W, BLEED_H, gen_cuneiform_tablet(BLEED_W, BLEED_H)),
            _ => load_custom_image(trimmed)
                .unwrap_or_else(|| (BLEED_W, BLEED_H, gen_screaming_entity(BLEED_W, BLEED_H))),
        };
        Self {
            started_at: Instant::now(),
            duration_s: duration_s.clamp(0.05, 3.0),
            strength: strength.clamp(0.1, 1.0),
            src_w,
            src_h,
            src_rgba,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.started_at.elapsed().as_secs_f32() >= self.duration_s
    }

    /// Returns current flickering intensity envelope in `0.0..=1.0`.
    pub fn envelope(&self) -> f32 {
        let t = self.started_at.elapsed().as_secs_f32();
        let u = (t / self.duration_s).clamp(0.0, 1.0);
        if u >= 1.0 {
            return 0.0;
        }
        let release = ((1.0 - u) / 0.30).min(1.0);
        let flicker = 0.78 + 0.22 * ((t * 95.0).sin().abs());
        (self.strength * release * flicker).clamp(0.0, 1.0)
    }

    /// Composites the torn RF bleed frame directly onto `base` (pre-CRT RGBA buffer).
    pub fn composite_onto(&self, base: &(usize, usize, Vec<u8>)) -> Arc<(usize, usize, Vec<u8>)> {
        let (bw, bh, ref bpix) = *base;
        let mut out = bpix.clone();
        let env = self.envelope();
        if env <= 0.01 || bw == 0 || bh == 0 {
            return Arc::new((bw, bh, out));
        }

        let t = self.started_at.elapsed().as_secs_f32();
        let frame_seed = (t * 60.0) as u32;

        for y in 0..bh {
            let fy = y as f32 / bh as f32;
            let sy = ((fy * self.src_h as f32) as usize).min(self.src_h - 1);

            // Dramatic horizontal-hold sync tearing: jagged multi-band horizontal rips across
            // BOTH the underlying terminal image AND the bleeding entity!
            let band = (y / 9) as u32;
            let b_hash = hash_u32(band.wrapping_mul(2654435761) ^ frame_seed.wrapping_mul(374761393));
            let h_hash = hash_u32((y as u32).wrapping_mul(1597334677) ^ frame_seed.wrapping_mul(2246822519));
            let band_rip = if (b_hash & 3) == 0 {
                ((((b_hash >> 4) & 0x7F) as f32 - 64.0) * 1.45 * env) as i32
            } else {
                0
            };
            let line_glitch = if (h_hash & 0x0F) == 0 {
                ((((h_hash >> 8) & 0x3F) as f32 - 32.0) * 1.2 * env) as i32
            } else {
                0
            };
            // Sweeping diagonal H-hold unlock tear across the whole frame
            let diag_tear = ((fy * 11.0 + t * 38.0).sin() * 26.0 * env
                + (fy * 37.0 - t * 82.0).sin() * 9.0 * env) as i32;
            let base_tear = diag_tear + band_rip + line_glitch;
            let ent_tear = (diag_tear / 2) + (band_rip * 2 / 3) + line_glitch;
            // Subtle dark/bright horizontal sync-loss streak bars
            let snow_band = ((fy * 6.0 - t * 18.0).sin() > 0.90) || ((h_hash & 0x3F) == 1);

            let row_off = y * bw;
            let srow_off = sy * self.src_w;

            for x in 0..bw {
                let bx = (x as i32 + base_tear).rem_euclid(bw as i32) as usize;
                let bidx = (row_off + bx) * 4;
                let br = bpix[bidx] as f32;
                let bg = bpix[bidx + 1] as f32;
                let bb = bpix[bidx + 2] as f32;

                let mut sx = ((x as i32 + ent_tear) * self.src_w as i32) / bw as i32;
                sx = sx.rem_euclid(self.src_w as i32);
                let sidx = (srow_off + sx as usize) * 4;
                let sr = self.src_rgba[sidx] as f32;
                let sg = self.src_rgba[sidx + 1] as f32;
                let sb = self.src_rgba[sidx + 2] as f32;
                let sa = (self.src_rgba[sidx + 3] as f32 / 255.0) * env;

                let p_hash = hash_u32(
                    (x as u32).wrapping_mul(73856093)
                        ^ (y as u32).wrapping_mul(19349663)
                        ^ frame_seed.wrapping_mul(83492791),
                );
                let grain = (((p_hash & 0xFF) as f32 / 255.0) - 0.5) * 65.0 * env;
                let snow = if snow_band && (p_hash & 3) == 0 { 130.0 * env } else { 0.0 };

                let didx = (row_off + x) * 4;
                let mix_a = sa.clamp(0.0, 0.94);
                let r = br * (1.0 - mix_a) + sr * mix_a + grain + snow;
                let g = bg * (1.0 - mix_a) + sg * mix_a + grain + snow;
                let b = bb * (1.0 - mix_a) + sb * mix_a + grain + snow;
                out[didx] = r.clamp(0.0, 255.0) as u8;
                out[didx + 1] = g.clamp(0.0, 255.0) as u8;
                out[didx + 2] = b.clamp(0.0, 255.0) as u8;
                out[didx + 3] = 255;
            }
        }

        Arc::new((bw, bh, out))
    }
}

fn load_custom_image(path: &str) -> Option<(usize, usize, Vec<u8>)> {
    let p = Path::new(path);
    if !p.is_file() {
        return None;
    }
    let img = image::open(p).ok()?;
    let resized = img.resize_exact(
        BLEED_W as u32,
        BLEED_H as u32,
        image::imageops::FilterType::Triangle,
    );
    Some((BLEED_W, BLEED_H, resized.to_rgba8().into_raw()))
}

#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^ (x >> 16)
}

#[inline]
fn noise2(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let u = fx * fx * (3.0 - 2.0 * fx);
    let v = fy * fy * (3.0 - 2.0 * fy);
    let h = |a: i32, b: i32| -> f32 {
        let z = hash_u32((a as u32).wrapping_mul(374761393) ^ (b as u32).wrapping_mul(668265263));
        (z & 0xFFFF) as f32 / 65535.0
    };
    let n00 = h(ix, iy);
    let n10 = h(ix + 1, iy);
    let n01 = h(ix, iy + 1);
    let n11 = h(ix + 1, iy + 1);
    let nx0 = n00 + (n10 - n00) * u;
    let nx1 = n01 + (n11 - n01) * u;
    nx0 + (nx1 - nx0) * v
}

fn fbm(x: f32, y: f32) -> f32 {
    0.55 * noise2(x, y) + 0.30 * noise2(x * 2.1 + 7.3, y * 2.1 - 3.1) + 0.15 * noise2(x * 4.5 - 2.2, y * 4.5 + 5.7)
}

/// High-contrast chiaroscuro analog-horror screaming entity (Mandela / cursed VHS aesthetic).
pub fn gen_screaming_entity(w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for py in 0..h {
        let y = (py as f32 / h as f32) * 2.0 - 1.0; // -1..1
        for px in 0..w {
            let x = ((px as f32 / w as f32) * 2.0 - 1.0) * (w as f32 / h as f32);

            // Subtle organic warping so the silhouette feels photographed/distorted, never geometric
            let warp_x = (fbm(x * 3.0 + 1.2, y * 3.0) - 0.5) * 0.08;
            let warp_y = (fbm(x * 3.0 - 4.1, y * 3.0 + 2.5) - 0.5) * 0.08;
            let wx = x + warp_x;
            let wy = y + warp_y;

            // Elongated gaunt head silhouette (narrow jaw, wide brow)
            let jaw_narrow = if wy > 0.1 { 1.0 - (wy - 0.1) * 0.38 } else { 1.0 };
            let head_r = ((wx / (0.64 * jaw_narrow)).powi(2) + ((wy + 0.02) / 0.88).powi(2)).sqrt();
            let head_mask = ((1.04 - head_r) / 0.14).clamp(0.0, 1.0);

            // Chiaroscuro facial plane lighting (harsh cold overhead flash from slightly left)
            let mut luma = if head_mask > 0.0 {
                let brow = (-((wy + 0.36) / 0.22).powi(2) - (wx / 0.48).powi(2)).exp() * 0.92;
                let l_cheek = (-((wx + 0.30) / 0.17).powi(2) - ((wy - 0.04) / 0.24).powi(2)).exp() * 0.96;
                let r_cheek = (-((wx - 0.30) / 0.18).powi(2) - ((wy - 0.03) / 0.24).powi(2)).exp() * 0.82;
                let nose = (-((wx + 0.01) / 0.075).powi(2) - ((wy + 0.04) / 0.20).powi(2)).exp() * 0.88;
                let chin = (-((wx) / 0.22).powi(2) - ((wy - 0.72) / 0.12).powi(2)).exp() * 0.65;
                let ambient = (1.0 - head_r).max(0.0) * 0.32;
                (ambient + brow + l_cheek + r_cheek + nose + chin) * head_mask
            } else {
                0.0
            };

            // Deep sunken hollow orbital eye sockets
            let le_d = (((wx + 0.23) / 0.16).powi(2) + ((wy + 0.16) / 0.135).powi(2)).sqrt();
            let re_d = (((wx - 0.23) / 0.16).powi(2) + ((wy + 0.15) / 0.140).powi(2)).sqrt();
            let eye_cavity = ((1.08 - le_d) / 0.30).clamp(0.0, 1.0)
                .max(((1.08 - re_d) / 0.30).clamp(0.0, 1.0));
            luma *= 1.0 - eye_cavity * 0.97;

            // Stark pinprick pale staring pupils slightly off-center inside the dark sockets
            let lp_d = (((wx + 0.215) / 0.032).powi(2) + ((wy + 0.155) / 0.032).powi(2)).sqrt();
            let rp_d = (((wx - 0.210) / 0.030).powi(2) + ((wy + 0.145) / 0.030).powi(2)).sqrt();
            let pupil = ((1.0 - lp_d) / 0.5).clamp(0.0, 1.0)
                .max(((1.0 - rp_d) / 0.5).clamp(0.0, 1.0));
            luma = (luma + pupil * 0.92).min(1.0);

            // Dark pinched nostril shadow
            let nos_d = (((wx) / 0.07).powi(2) + ((wy - 0.10) / 0.045).powi(2)).sqrt();
            luma *= 1.0 - ((1.0 - nos_d) / 0.35).clamp(0.0, 1.0) * 0.72;

            // Tall gaping stretched screaming mouth (deep void with pale taut rim)
            let m_d = (((wx) / 0.23).powi(2) + ((wy - 0.42) / 0.26).powi(2)).sqrt();
            let mouth_rim = (-((m_d - 1.02) / 0.13).powi(2)).exp() * head_mask * 0.55;
            luma = (luma + mouth_rim).min(1.0);
            let mouth_void = ((1.0 - m_d) / 0.18).clamp(0.0, 1.0);
            luma *= 1.0 - mouth_void * 0.99;

            // Harsh high-contrast analog film grain + surveillance-camera thresholding
            let tex = fbm(px as f32 * 0.11, py as f32 * 0.11);
            let raw = (luma + (tex - 0.5) * 0.24).clamp(0.0, 1.0);
            // S-curve contrast crush for stark security-camera horror look
            let c = raw * raw * (3.0 - 2.0 * raw);
            let final_v = ((c - 0.12) * 1.38).clamp(0.0, 1.0);

            // Cold spectral phosphor-tinted monochrome (slight sickly cyan/bone tint)
            let idx = (py * w + px) * 4;
            out[idx] = (final_v * 228.0) as u8;
            out[idx + 1] = (final_v * 238.0) as u8;
            out[idx + 2] = (final_v * 226.0) as u8;
            // High alpha everywhere inside the dark silhouette so the void mouth & eyes punch darkly through text!
            let alpha = (head_mask * 0.96 + final_v * 0.65).clamp(0.45, 1.0);
            out[idx + 3] = (alpha * 255.0) as u8;
        }
    }
    out
}

/// Giant staring analog CRT eye.
pub fn gen_staring_eye(w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for py in 0..h {
        let y = (py as f32 / h as f32) * 2.0 - 1.0;
        for px in 0..w {
            let x = ((px as f32 / w as f32) * 2.0 - 1.0) * (w as f32 / h as f32);
            let lid = (1.0 - (x / 1.15).powi(2)).max(0.0) * 0.68;
            let open = ((lid - y.abs()) / 0.08).clamp(0.0, 1.0);
            let r = (x * x + y * y).sqrt();
            let ang = y.atan2(x);
            let fibers = 0.5 + 0.5 * (ang * 24.0 + fbm(x * 5.0, y * 5.0) * 4.0).sin();
            let sclera = open * (0.78 - r * 0.22).max(0.0);
            let iris = ((0.46 - r) / 0.04).clamp(0.0, 1.0) * open;
            let pupil = ((0.18 - r) / 0.03).clamp(0.0, 1.0) * open;
            let glint = (((x + 0.11).powi(2) + (y + 0.11).powi(2)).sqrt() < 0.055) as u8 as f32;
            let mut v = sclera * (1.0 - iris) + iris * (0.25 + 0.45 * fibers);
            v *= 1.0 - pupil * 0.98;
            v = (v + glint * 0.95).clamp(0.0, 1.0);
            let idx = (py * w + px) * 4;
            out[idx] = (v * 235.0) as u8;
            out[idx + 1] = (v * 225.0) as u8;
            out[idx + 2] = (v * 210.0) as u8;
            out[idx + 3] = ((0.55 + open * 0.45) * 255.0) as u8;
        }
    }
    out
}

/// Ancient glowing clay cuneiform tablet slab emerging from static.
pub fn gen_cuneiform_tablet(w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for py in 0..h {
        let y = py as f32 / h as f32;
        for px in 0..w {
            let x = px as f32 / w as f32;
            let stone = 0.22 + 0.18 * fbm(x * 9.0, y * 9.0);
            // Procedural carved wedge impressions in horizontal tablet registers
            let row = (y * 10.0).floor() as i32;
            let col = (x * 16.0).floor() as i32;
            let fx = (x * 16.0).fract() - 0.5;
            let fy = (y * 10.0).fract() - 0.5;
            let hval = hash_u32((row as u32).wrapping_mul(374761393) ^ (col as u32).wrapping_mul(668265263));
            let mut wedge = 0.0f32;
            if x > 0.12 && x < 0.88 && y > 0.10 && y < 0.90 {
                // Horizontal rule lines between registers
                if fy.abs() > 0.44 {
                    wedge = 0.65;
                } else if (hval & 3) != 0 {
                    // Triangular cuneiform wedge stroke
                    let orient = (hval >> 2) & 3;
                    let (u, v) = match orient {
                        0 => (fx, fy),
                        1 => (fy, -fx),
                        2 => (fx + fy * 0.5, fy - fx * 0.5),
                        _ => (fx - fy * 0.5, fy + fx * 0.5),
                    };
                    if u > -0.32 && u < 0.32 && v.abs() < (0.24 * (0.34 - u)).max(0.02) {
                        wedge = 0.92;
                    }
                }
            }
            let val = (stone + wedge * 0.72).clamp(0.0, 1.0);
            let idx = (py * w + px) * 4;
            out[idx] = (val * 245.0) as u8;
            out[idx + 1] = (val * 192.0) as u8;
            out[idx + 2] = (val * 118.0) as u8;
            out[idx + 3] = 235;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bleed_overlay_generates_entity_and_composites_onto_frame() {
        let b = BleedOverlay::from_source("entity", 0.3, 0.9);
        assert_eq!((b.src_w, b.src_h), (BLEED_W, BLEED_H));
        assert!(b.envelope() > 0.0);
        let base = (640usize, 480usize, vec![12u8; 640 * 480 * 4]);
        let comp = b.composite_onto(&base);
        assert_eq!((comp.0, comp.1), (640, 480));
        assert!(comp.2.chunks_exact(4).any(|px| px[0] > 140), "entity highlights should bleed through");
    }
}
