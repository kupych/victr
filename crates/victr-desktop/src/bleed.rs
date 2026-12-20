//! Co-channel RF interference / ASCII-block glitch & custom image bleed for ViCTR.
//!
//! Triggered live over OSC:
//!   `/victr/bleed <"glitch"|"star"|"triad"|"lattice"|"slab"|/path/to/img.png> [duration_s] [strength]`
//!
//! Composites writhing, horizontally torn giant ASCII-block glitch overlays (or any custom image)
//! directly into the pre-CRT signal buffer so they inherit genuine horizontal sync tear,
//! scanlines, anomaly resonance glow, bloom, and phosphor afterglow.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const BLEED_W: usize = 800;
pub const BLEED_H: usize = 600;

const CELL_W: usize = 8;
const CELL_H: usize = 16;
const GRID_COLS: usize = BLEED_W / CELL_W; // 100
const GRID_ROWS: usize = BLEED_H / CELL_H; // 37
const GRID_Y_OFF: usize = (BLEED_H - GRID_ROWS * CELL_H) / 2; // 4px

static TRIGGER_COUNTER: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphKind {
    /// 8-point crossed geometric starburst glyph
    Star,
    /// Triad of heavy geometric wedge chevrons with horizontal crossbars
    Triad,
    /// Triple horizontal bar lattice intersecting vertical ribs
    Lattice,
    /// Multi-register carved geometric block slab split by divider bars
    Slab,
}

pub struct BleedOverlay {
    pub started_at: Instant,
    pub duration_s: f32,
    pub afterglow_s: f32,
    pub strength: f32,
    pub src_w: usize,
    pub src_h: usize,
    /// Pre-baked animation frames (cycled rapidly so glitch marks writhe & twitch live).
    pub frames: Vec<Vec<u8>>,
    /// Dedicated blurred phosphor-persistence mask of the main overlay silhouette (0..255).
    /// Lingers softly on the CRT glass after the violent RF tear & hum surge end.
    pub afterglow_mask: Option<Vec<u8>>,
}

impl BleedOverlay {
    pub fn from_source(source: &str, duration_s: f32, strength: f32) -> Self {
        let trimmed = source.trim();
        let seq = TRIGGER_COUNTER.fetch_add(1, Ordering::Relaxed);
        let time_salt = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos() ^ (d.as_secs() as u32))
            .unwrap_or(0x5A17_C0DE);
        let seed = hash_u32(seq.wrapping_mul(0x9E37_79B9) ^ time_salt);

        let all_kinds = [
            GlyphKind::Star,
            GlyphKind::Triad,
            GlyphKind::Lattice,
            GlyphKind::Slab,
        ];
        let rotating_kind = all_kinds[(seq as usize) % all_kinds.len()];

        let (src_w, src_h, frames, afterglow_mask) = match trimmed.to_ascii_lowercase().as_str() {
            "" | "glitch" | "rf" | "static" | "entity" => {
                let (f, glow) = gen_glitch_glyph_bundle(rotating_kind, seed, 4);
                (BLEED_W, BLEED_H, f, Some(glow))
            }
            "star" | "burst" => {
                let (f, glow) = gen_glitch_glyph_bundle(GlyphKind::Star, seed, 4);
                (BLEED_W, BLEED_H, f, Some(glow))
            }
            "triad" | "eye" | "chevron" => {
                let (f, glow) = gen_glitch_glyph_bundle(GlyphKind::Triad, seed, 4);
                (BLEED_W, BLEED_H, f, Some(glow))
            }
            "lattice" | "grid" | "core" => {
                let (f, glow) = gen_glitch_glyph_bundle(GlyphKind::Lattice, seed, 4);
                (BLEED_W, BLEED_H, f, Some(glow))
            }
            "slab" | "bars" => {
                let (f, glow) = gen_glitch_glyph_bundle(GlyphKind::Slab, seed, 4);
                (BLEED_W, BLEED_H, f, Some(glow))
            }
            _ => load_custom_image(trimmed)
                .map(|(w, h, rgba)| {
                    let mask = build_image_afterglow_mask(w, h, &rgba);
                    (w, h, vec![rgba], Some(mask))
                })
                .unwrap_or_else(|| {
                    let (f, glow) = gen_glitch_glyph_bundle(rotating_kind, seed, 4);
                    (BLEED_W, BLEED_H, f, Some(glow))
                }),
        };

        let afterglow_s = if afterglow_mask.is_some() { 3.2 } else { 0.0 };

        Self {
            started_at: Instant::now(),
            duration_s: duration_s.clamp(0.05, 3.0),
            afterglow_s,
            strength: strength.clamp(0.1, 1.0),
            src_w,
            src_h,
            frames,
            afterglow_mask,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.started_at.elapsed().as_secs_f32() >= (self.duration_s + self.afterglow_s)
    }

    /// Returns violent flash / sync-tear / hum-surge intensity envelope in `0.0..=1.0`.
    /// Drops cleanly to `0.0` once `duration_s` elapses so tearing and loud hum stop on cue.
    pub fn envelope(&self) -> f32 {
        let t = self.started_at.elapsed().as_secs_f32();
        let u = (t / self.duration_s).clamp(0.0, 1.0);
        if u >= 1.0 {
            return 0.0;
        }
        let release = ((1.0 - u) / 0.30).min(1.0);
        let flicker = 0.80 + 0.20 * ((t * 95.0).sin().abs());
        (self.strength * release * flicker).clamp(0.0, 1.0)
    }

    /// Long-persistence CRT phosphor afterglow envelope for the overlay silhouette.
    /// Peaks cleanly as the RF flash subsides, then decays over ~3.2s like over-excited red phosphor.
    pub fn afterglow_envelope(&self) -> f32 {
        if self.afterglow_s <= 0.0 || self.afterglow_mask.is_none() {
            return 0.0;
        }
        let t = self.started_at.elapsed().as_secs_f32();
        let total = self.duration_s + self.afterglow_s;
        if t >= total {
            return 0.0;
        }
        // Starts decaying right as the violent flash begins its release tail so there is zero pop
        let decay_start = self.duration_s * 0.72;
        if t <= decay_start {
            return self.strength * 0.65;
        }
        let dt = t - decay_start;
        // Authentic two-component CRT phosphor persistence (fast bright ember + slow haunting tail)
        let persist = 0.52 * (-dt / 0.48).exp() + 0.48 * (-dt / 1.55).exp();
        // Smooth taper to exact zero at the end of `afterglow_s`
        let tail_fade = ((total - t) / 0.35).clamp(0.0, 1.0);
        (self.strength * persist * tail_fade).clamp(0.0, 1.0)
    }

    /// Composites the torn RF bleed frame (and/or lingering phosphor afterglow) onto `base`.
    pub fn composite_onto(&self, base: &(usize, usize, Vec<u8>)) -> Arc<(usize, usize, Vec<u8>)> {
        let (bw, bh, ref bpix) = *base;
        let mut out = bpix.clone();
        let env = self.envelope();
        let glow = self.afterglow_envelope();
        if (env <= 0.01 && glow <= 0.004) || bw == 0 || bh == 0 || self.frames.is_empty() {
            return Arc::new((bw, bh, out));
        }

        let same_size = bw == self.src_w && bh == self.src_h;

        // Fast, clean post-flash phase: NO horizontal tearing, NO dark veil, NO snow —
        // only the ghostly crimson overlay silhouette slowly fading from the CRT phosphor!
        if env <= 0.01 {
            if let Some(ref mask) = self.afterglow_mask {
                // Color cools from bright crimson-rose -> deep ember-red -> dark maroon as phosphor fades
                let heat = glow.powf(0.85);
                let gr_gain = 195.0 * glow;
                let gg_gain = 42.0 * heat * glow;
                let gb_gain = 52.0 * heat * glow;

                for y in 0..bh {
                    let sy = if same_size {
                        y
                    } else {
                        ((y * self.src_h) / bh).min(self.src_h - 1)
                    };
                    let row_off = y * bw;
                    let srow_off = sy * self.src_w;
                    for x in 0..bw {
                        let sx = if same_size {
                            x
                        } else {
                            ((x * self.src_w) / bw).min(self.src_w - 1)
                        };
                        let m = mask[srow_off + sx];
                        if m == 0 {
                            continue;
                        }
                        let mf = m as f32 / 255.0;
                        let didx = (row_off + x) * 4;
                        // Additive screen-like phosphor persistence right over the live terminal text
                        let r = out[didx] as f32 + mf * gr_gain;
                        let g = out[didx + 1] as f32 + mf * gg_gain;
                        let b = out[didx + 2] as f32 + mf * gb_gain;
                        out[didx] = r.clamp(0.0, 255.0) as u8;
                        out[didx + 1] = g.clamp(0.0, 255.0) as u8;
                        out[didx + 2] = b.clamp(0.0, 255.0) as u8;
                    }
                }
            }
            return Arc::new((bw, bh, out));
        }

        let t = self.started_at.elapsed().as_secs_f32();
        let frame_seed = (t * 60.0) as u32;
        let anim_idx = ((t * 24.0) as usize) % self.frames.len();
        let src_rgba = &self.frames[anim_idx];

        for y in 0..bh {
            let fy = y as f32 / bh as f32;
            let sy = if same_size {
                y
            } else {
                ((fy * self.src_h as f32) as usize).min(self.src_h - 1)
            };

            // Dramatic horizontal-hold sync tearing: jagged multi-band horizontal rips across
            // BOTH the underlying terminal image AND the bleeding RF overlay!
            let band = (y / 9) as u32;
            let b_hash =
                hash_u32(band.wrapping_mul(2654435761) ^ frame_seed.wrapping_mul(374761393));
            let h_hash =
                hash_u32((y as u32).wrapping_mul(1597334677) ^ frame_seed.wrapping_mul(2246822519));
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
            // Occasional thin horizontal sync-loss streak bars
            let snow_band = ((fy * 6.0 - t * 18.0).sin() > 0.91) || ((h_hash & 0x3F) == 1);

            let row_off = y * bw;
            let srow_off = sy * self.src_w;

            for x in 0..bw {
                let bx = (x as i32 + base_tear).rem_euclid(bw as i32) as usize;
                let bidx = (row_off + bx) * 4;
                let br = bpix[bidx] as f32;
                let bg = bpix[bidx + 1] as f32;
                let bb = bpix[bidx + 2] as f32;

                let sx = if same_size {
                    (x as i32 + ent_tear).rem_euclid(bw as i32) as usize
                } else {
                    (((x as i32 + ent_tear) * self.src_w as i32) / bw as i32)
                        .rem_euclid(self.src_w as i32) as usize
                };
                let sidx = (srow_off + sx) * 4;
                let sr = src_rgba[sidx] as f32;
                let sg = src_rgba[sidx + 1] as f32;
                let sb = src_rgba[sidx + 2] as f32;
                let sa = (src_rgba[sidx + 3] as f32 / 255.0) * env;

                let p_hash = hash_u32(
                    (x as u32).wrapping_mul(73856093)
                        ^ (y as u32).wrapping_mul(19349663)
                        ^ frame_seed.wrapping_mul(83492791),
                );
                let grain = (((p_hash & 0xFF) as f32 / 255.0) - 0.5) * 48.0 * env;
                let snow = if snow_band && (p_hash & 3) == 0 {
                    115.0 * env
                } else {
                    0.0
                };

                let didx = (row_off + x) * 4;
                let mix_a = sa.clamp(0.0, 0.96);
                let mut r = br * (1.0 - mix_a) + sr * mix_a + grain + snow;
                let mut g = bg * (1.0 - mix_a) + sg * mix_a + grain + snow;
                let mut b = bb * (1.0 - mix_a) + sb * mix_a + grain + snow;
                // Blend in the lingering phosphor glow during the release tail for a seamless handoff!
                if glow > 0.01 && env < 0.75 {
                    if let Some(ref mask) = self.afterglow_mask {
                        let m = mask[srow_off + sx] as f32 / 255.0;
                        if m > 0.0 {
                            let handoff = (1.0 - env / 0.75).clamp(0.0, 1.0) * glow;
                            r += m * 195.0 * handoff;
                            g += m * 42.0 * handoff;
                            b += m * 52.0 * handoff;
                        }
                    }
                }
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

// ============================================================================
// Parametric Geometric Wedge Glyph Geometry
// ============================================================================

#[derive(Clone, Copy)]
struct Wedge {
    /// Head position in normalized coords (`x` in `-1.33..1.33`, `y` in `-1.0..1.0`).
    x0: f32,
    y0: f32,
    /// Tail tip position.
    x1: f32,
    y1: f32,
    /// Half-width of the broad triangular reed head.
    head_w: f32,
    /// Half-width of the tapering shaft.
    shaft_w: f32,
    /// If true, renders an open corner-hook Winkelhaken (`<` chevron wedge).
    winkel: bool,
}

impl Wedge {
    const fn straight(x0: f32, y0: f32, x1: f32, y1: f32, head_w: f32, shaft_w: f32) -> Self {
        Self {
            x0,
            y0,
            x1,
            y1,
            head_w,
            shaft_w,
            winkel: false,
        }
    }

    const fn hook(x0: f32, y0: f32, x1: f32, y1: f32, head_w: f32) -> Self {
        Self {
            x0,
            y0,
            x1,
            y1,
            head_w,
            shaft_w: 0.0,
            winkel: true,
        }
    }

    /// Evaluates wedge coverage intensity in `0.0..=1.0` at `(px, py)`.
    fn eval(&self, px: f32, py: f32) -> f32 {
        let dx = self.x1 - self.x0;
        let dy = self.y1 - self.y0;
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let ux = dx / len;
        let uy = dy / len;
        let rx = px - self.x0;
        let ry = py - self.y0;
        // Projection along wedge axis (0 at head, len at tail) and perpendicular offset
        let along = rx * ux + ry * uy;
        let perp = (-rx * uy + ry * ux).abs();

        if self.winkel {
            // Iconic triangular notched Winkelhaken chevron (pointed apex at head, flared open mouth)
            if along < -0.02 || along > len {
                return 0.0;
            }
            let t = (along / len).clamp(0.0, 1.0);
            let outer = self.head_w * t;
            let inner = self.head_w * ((t - 0.44).max(0.0) / 0.56) * 0.58;
            if perp <= outer && perp >= inner {
                1.0
            } else {
                0.0
            }
        } else {
            // Classic triangular reed-stylus head at `along in [0, head_len]` + long tapering tail
            let head_len = (self.head_w * 1.45).min(len * 0.44);
            if along < -head_len * 0.12 || along > len {
                return 0.0;
            }
            let half_w = if along < head_len {
                // Broad triangular head with authentic slight V-notch at the back edge
                let ht = (along / head_len).clamp(0.0, 1.0);
                // Notched head edge near along == 0
                if along < head_len * 0.28 && perp < self.head_w * 0.42 * (1.0 - along / (head_len * 0.28)) {
                    return 0.0;
                }
                self.head_w * (1.0 - ht) + self.shaft_w * ht
            } else {
                // Tapering stylus shaft down to a sharp point
                let st = ((along - head_len) / (len - head_len).max(1e-4)).clamp(0.0, 1.0);
                self.shaft_w * (1.0 - 0.72 * st)
            };
            if perp <= half_w {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn wedges_for_kind(kind: GlyphKind) -> Vec<Wedge> {
    match kind {
        GlyphKind::Star => vec![
            // 8-point crossed geometric starburst + twin flanking vertical accents
            // Vertical central spear
            Wedge::straight(0.0, -0.82, 0.0, 0.84, 0.16, 0.055),
            // Horizontal central beam
            Wedge::straight(-0.92, 0.0, 0.92, 0.0, 0.16, 0.055),
            // Diagonal NW -> SE
            Wedge::straight(-0.68, -0.62, 0.66, 0.62, 0.15, 0.048),
            // Diagonal SW -> NE
            Wedge::straight(-0.68, 0.62, 0.66, -0.62, 0.15, 0.048),
            // Left & right twin corner accents
            Wedge::hook(-1.12, -0.34, -0.82, -0.34, 0.16),
            Wedge::hook(-1.12, 0.34, -0.82, 0.34, 0.16),
            Wedge::straight(0.96, -0.52, 0.96, 0.54, 0.12, 0.042),
        ],
        GlyphKind::Triad => vec![
            // Three geometric chevron wedges + top/bottom frame bars
            Wedge::hook(-0.92, 0.28, -0.18, 0.28, 0.36),
            Wedge::hook(-0.34, -0.26, 0.42, -0.26, 0.38),
            Wedge::hook(0.18, 0.28, 0.96, 0.28, 0.36),
            // Crown vertical & lower cross-bar
            Wedge::straight(-0.76, -0.74, 0.76, -0.74, 0.12, 0.040),
            Wedge::straight(-0.82, 0.74, 0.82, 0.74, 0.12, 0.040),
            Wedge::straight(0.88, -0.68, 0.88, 0.68, 0.14, 0.048),
        ],
        GlyphKind::Lattice => vec![
            // Triple horizontal beams colliding with crossed vertical ribs
            Wedge::straight(-1.05, -0.30, 0.98, -0.30, 0.15, 0.048),
            Wedge::straight(-1.05, 0.02, 1.04, 0.02, 0.17, 0.055),
            Wedge::straight(-1.05, 0.34, 0.98, 0.34, 0.15, 0.048),
            // Diagonal chevron jaws on the left
            Wedge::straight(-0.56, -0.78, 0.10, -0.04, 0.15, 0.052),
            Wedge::straight(-0.56, 0.78, 0.10, 0.04, 0.15, 0.052),
            // Twin heavy vertical enclosure spears on the right
            Wedge::straight(0.42, -0.76, 0.42, 0.78, 0.15, 0.050),
            Wedge::straight(0.76, -0.76, 0.76, 0.78, 0.15, 0.050),
        ],
        GlyphKind::Slab => vec![
            // 3-register carved geometric block slab
            // Register 1 (top)
            Wedge::straight(-0.86, -0.62, -0.36, -0.62, 0.11, 0.036),
            Wedge::straight(-0.62, -0.82, -0.62, -0.40, 0.11, 0.036),
            Wedge::straight(-0.78, -0.76, -0.44, -0.46, 0.09, 0.030),
            Wedge::hook(-0.18, -0.62, 0.16, -0.62, 0.18),
            Wedge::straight(0.32, -0.80, 0.32, -0.42, 0.11, 0.036),
            Wedge::straight(0.54, -0.80, 0.54, -0.42, 0.11, 0.036),
            Wedge::straight(0.24, -0.62, 0.88, -0.62, 0.11, 0.036),
            // Register 2 (middle)
            Wedge::straight(-0.96, -0.02, -0.26, -0.02, 0.13, 0.042),
            Wedge::straight(-0.62, -0.22, -0.62, 0.22, 0.12, 0.040),
            Wedge::hook(-0.14, -0.10, 0.20, -0.10, 0.16),
            Wedge::hook(-0.14, 0.12, 0.20, 0.12, 0.16),
            Wedge::straight(0.34, -0.22, 0.86, 0.20, 0.12, 0.040),
            Wedge::straight(0.34, 0.20, 0.86, -0.22, 0.12, 0.040),
            // Register 3 (bottom)
            Wedge::hook(-0.92, 0.60, -0.56, 0.60, 0.19),
            Wedge::hook(-0.48, 0.60, -0.12, 0.60, 0.19),
            Wedge::straight(0.06, 0.42, 0.06, 0.82, 0.12, 0.038),
            Wedge::straight(0.28, 0.42, 0.28, 0.82, 0.12, 0.038),
            Wedge::straight(0.50, 0.42, 0.50, 0.82, 0.12, 0.038),
            Wedge::straight(0.00, 0.60, 0.92, 0.60, 0.12, 0.040),
        ],
    }
}

const RF_GLITCH_STRINGS: &[&str] = &[
    "NO CARRIER // 0xFF",
    "SYNC LOST",
    "RF INTERFERENCE",
    "SIGNAL CORRUPT",
    "CARRIER DRIFT",
    "FRAME DROP",
    "HORIZ HOLD ERR",
    "BUFFER FAULT",
    "CO-CHANNEL BLEED",
    "V-SYNC UNLOCK",
];

// ============================================================================
// Crisp 8x16 Terminal ASCII, Block-Element & Combining-Mark Glitch Rasterizer
// ============================================================================

/// Generates `num_frames` writhing `800x600` RGBA frames of giant ASCII-block glitch glyphs,
/// plus a dedicated blurred CRT phosphor-persistence afterglow mask of the silhouette.
pub fn gen_glitch_glyph_bundle(
    kind: GlyphKind,
    seed: u32,
    num_frames: usize,
) -> (Vec<Vec<u8>>, Vec<u8>) {
    let wedges = wedges_for_kind(kind);
    let aspect = BLEED_W as f32 / BLEED_H as f32;

    // Precompute cell coverage across the 100x37 grid (4 quadrants per cell for crisp block shapes!)
    let mut cell_quads = vec![[0.0f32; 4]; GRID_COLS * GRID_ROWS];
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let mut q = [0.0f32; 4]; // TL, TR, BL, BR
            for qi in 0..4 {
                let qx = if (qi & 1) == 0 { 0.25 } else { 0.75 };
                let qy = if qi < 2 { 0.25 } else { 0.75 };
                let px = ((col as f32 + qx) / GRID_COLS as f32 * 2.0 - 1.0) * aspect;
                let py = (row as f32 + qy) / GRID_ROWS as f32 * 2.0 - 1.0;
                let mut best = 0.0f32;
                for w in &wedges {
                    best = best.max(w.eval(px, py));
                }
                q[qi] = best;
            }
            cell_quads[row * GRID_COLS + col] = q;
        }
    }

    // Also find top/bottom boundary cells of the glyph mass for dramatic glitch drip roots
    let mut is_body = vec![false; GRID_COLS * GRID_ROWS];
    for i in 0..cell_quads.len() {
        let q = cell_quads[i];
        is_body[i] = (q[0] + q[1] + q[2] + q[3]) >= 1.0;
    }

    let frames = (0..num_frames)
        .map(|fi| {
            let fseed = hash_u32(seed ^ (fi as u32).wrapping_mul(0x85EB_CA6B));
            render_glitch_glyph_frame(kind, &cell_quads, &is_body, fseed)
        })
        .collect();

    let afterglow_mask = build_glyph_afterglow_mask(&cell_quads);
    (frames, afterglow_mask)
}

/// Builds a luminance-based phosphor afterglow mask for any custom loaded RF bleed image.
fn build_image_afterglow_mask(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
    let mut mask = vec![0u8; w * h];
    for i in 0..(w * h) {
        let p = i * 4;
        if p + 3 < rgba.len() {
            let r = rgba[p] as f32;
            let g = rgba[p + 1] as f32;
            let b = rgba[p + 2] as f32;
            let a = rgba[p + 3] as f32 / 255.0;
            let luma = (0.45 * r + 0.35 * g + 0.20 * b) * a;
            mask[i] = ((luma - 28.0).max(0.0) * 1.15).clamp(0.0, 255.0) as u8;
        }
    }
    mask
}

/// Builds a crisp-core + soft-phosphor-halo `800x600` mask of the main overlay blocks
/// so the silhouette lingers on the CRT glass like over-excited long-persistence red phosphor.
fn build_glyph_afterglow_mask(cell_quads: &[[f32; 4]]) -> Vec<u8> {
    let mut core = vec![0u8; BLEED_W * BLEED_H];
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let q = cell_quads[row * GRID_COLS + col];
            if (q[0] + q[1] + q[2] + q[3]) <= 0.0 {
                continue;
            }
            let bx = col * CELL_W;
            let by = GRID_Y_OFF + row * CELL_H;
            for qi in 0..4 {
                if q[qi] <= 0.5 {
                    continue;
                }
                let qx0 = if (qi & 1) == 0 { 0 } else { 4 };
                let qy0 = if qi < 2 { 0 } else { 8 };
                for dy in 0..8 {
                    let y = by + qy0 + dy;
                    if y >= BLEED_H {
                        continue;
                    }
                    let scan_v: u8 = if (y & 1) == 0 { 230 } else { 188 };
                    let roff = y * BLEED_W + bx + qx0;
                    for dx in 0..4 {
                        core[roff + dx] = scan_v;
                    }
                }
            }
        }
    }

    // Separable fast box-blur halo (horizontal + vertical, radius 6px) for real CRT phosphor bloom
    let r = 6usize;
    let span = (2 * r + 1) as u32;
    let mut tmp = vec![0u8; BLEED_W * BLEED_H];
    for y in 0..BLEED_H {
        let roff = y * BLEED_W;
        let mut acc: u32 = 0;
        for x in 0..=r.min(BLEED_W - 1) {
            acc += core[roff + x] as u32;
        }
        for x in 0..BLEED_W {
            if x + r < BLEED_W && x > 0 {
                acc += core[roff + x + r] as u32;
            }
            if x > r {
                acc -= core[roff + x - r - 1] as u32;
            }
            tmp[roff + x] = (acc / span).min(255) as u8;
        }
    }

    let mut halo = vec![0u8; BLEED_W * BLEED_H];
    for x in 0..BLEED_W {
        let mut acc: u32 = 0;
        for y in 0..=r.min(BLEED_H - 1) {
            acc += tmp[y * BLEED_W + x] as u32;
        }
        for y in 0..BLEED_H {
            if y + r < BLEED_H && y > 0 {
                acc += tmp[(y + r) * BLEED_W + x] as u32;
            }
            if y > r {
                acc -= tmp[(y - r - 1) * BLEED_W + x] as u32;
            }
            let h = (acc / span).min(255) as u8;
            let c = core[y * BLEED_W + x];
            // Combine crisp block core with soft surrounding phosphor halation
            halo[y * BLEED_W + x] = c.max(((h as u16 * 185) / 255) as u8);
        }
    }

    halo
}

fn render_glitch_glyph_frame(
    kind: GlyphKind,
    cell_quads: &[[f32; 4]],
    is_body: &[bool],
    seed: u32,
) -> Vec<u8> {
    let mut buf = vec![0u8; BLEED_W * BLEED_H * 4];

    // 1. Dark spectral CRT veil (lets underlying image show through faintly while
    //    making the crimson/bone ASCII glitch blocks & tendrils punch violently!)
    for y in 0..BLEED_H {
        let fy = (y as f32 / BLEED_H as f32) * 2.0 - 1.0;
        let scan_dim = if (y & 1) == 0 { 1.0 } else { 0.86 };
        for x in 0..BLEED_W {
            let fx = (x as f32 / BLEED_W as f32) * 2.0 - 1.0;
            let vig = (1.0 - 0.35 * (fx * fx + fy * fy)).clamp(0.45, 1.0);
            let idx = (y * BLEED_W + x) * 4;
            buf[idx] = (14.0 * vig * scan_dim) as u8;
            buf[idx + 1] = (4.0 * vig * scan_dim) as u8;
            buf[idx + 2] = (8.0 * vig * scan_dim) as u8;
            buf[idx + 3] = 192;
        }
    }

    // 2. For Slab mode, draw trembling horizontal register divider bars (`═╬═`)
    if kind == GlyphKind::Slab {
        for &div_row in &[12usize, 24usize] {
            for col in 4..(GRID_COLS - 4) {
                let h = hash_u32(seed ^ (col as u32).wrapping_mul(7919) ^ (div_row as u32));
                let ch = if (col % 6) == 0 {
                    '╬'
                } else if (h & 7) == 0 {
                    '▒'
                } else {
                    '═'
                };
                draw_cell_glyph(&mut buf, col, div_row, ch, [215, 58, 76], 235);
                if (h & 3) == 0 {
                    draw_zalgo_stack(&mut buf, col, div_row, 2, [255, 70, 96], h ^ 0x55AA);
                }
            }
        }
    }

    // 3. Faint cursed static ASCII / diacritic background scatter so the whole terminal feels infected
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let h = hash_u32(
                seed ^ (col as u32).wrapping_mul(374761393) ^ (row as u32).wrapping_mul(668265263),
            );
            if !is_body[row * GRID_COLS + col] && (h & 0x1F) == 0 {
                let static_chars = [':', ';', '.', '^', '~', '/', '\\', '|', '░', '+', '-', '*'];
                let ch = static_chars[((h >> 6) as usize) % static_chars.len()];
                let col_rgb = if (h & 0x20) == 0 {
                    [155, 36, 54]
                } else {
                    [125, 190, 182]
                };
                draw_cell_glyph(&mut buf, col, row, ch, col_rgb, 150);
                if (h & 0x40) != 0 {
                    draw_zalgo_stack(&mut buf, col, row, 1 + ((h >> 10) & 1) as usize, col_rgb, h);
                }
            }
        }
    }

    // 4. Monumental ASCII-Block Glyph Body + Chromatic Glitch Edges
    for row in 0..GRID_ROWS {
        for col in 0..GRID_COLS {
            let idx = row * GRID_COLS + col;
            let q = cell_quads[idx];
            let sum = q[0] + q[1] + q[2] + q[3];
            let h = hash_u32(
                seed ^ (col as u32).wrapping_mul(2654435761) ^ (row as u32).wrapping_mul(2246822519),
            );

            if sum <= 0.0 {
                continue;
            }

            // Determine interior vs boundary cell
            let interior = col > 0
                && col + 1 < GRID_COLS
                && row > 0
                && row + 1 < GRID_ROWS
                && is_body[idx - 1]
                && is_body[idx + 1]
                && is_body[idx - GRID_COLS]
                && is_body[idx + GRID_COLS];

            // Pick crisp ASCII / Unicode block element matching the 2x2 sub-quadrant coverage
            let mask = ((q[0] > 0.5) as u8)
                | (((q[1] > 0.5) as u8) << 1)
                | (((q[2] > 0.5) as u8) << 2)
                | (((q[3] > 0.5) as u8) << 3);

            let ch = if mask == 0b1111 {
                if interior && (h & 0x0F) == 0 {
                    // Occasional glitch ASCII character etched inside the solid block!
                    let etched = ['▓', '╬', '#', '@', '█', '▓', '%'];
                    etched[((h >> 4) as usize) % etched.len()]
                } else if !interior && (h & 3) == 0 {
                    '▓'
                } else {
                    '█'
                }
            } else {
                match mask {
                    0b0011 => '▀',
                    0b1100 => '▄',
                    0b0101 => '▌',
                    0b1010 => '▐',
                    0b0111 => '▛',
                    0b1011 => '▜',
                    0b1101 => '▙',
                    0b1110 => '▟',
                    0b0110 | 0b1001 => '▒',
                    _ => {
                        if (h & 1) == 0 {
                            '▒'
                        } else {
                            '░'
                        }
                    }
                }
            };

            // Vivid crimson-scarlet core with hot pale-rose inner highlights (triggers Red Anomaly CRT glow!)
            let rgb = if interior {
                if (h & 7) == 0 {
                    [255, 224, 230] // hot white-pink core spark
                } else {
                    [255, 42, 72] // blazing anomaly crimson
                }
            } else if mask == 0b1111 {
                [245, 36, 62]
            } else {
                // Frayed ASCII edge glow
                if (h & 7) == 0 {
                    [210, 245, 240] // spectral cyan glitch edge
                } else {
                    [225, 28, 52]
                }
            };

            // Subtle chromatic ghost offset (1px cyan/dark-red misconvergence)
            if !interior || (h & 3) == 0 {
                draw_cell_glyph_offset(&mut buf, col, row, -2, 0, ch, [70, 220, 225], 115);
            }
            draw_cell_glyph(&mut buf, col, row, ch, rgb, 250);

            // Overlay dense Zalgo strikethroughs / marks directly across boundary block cells
            if !interior && (h & 1) == 0 {
                let z_col = if (h & 4) == 0 {
                    [255, 210, 220]
                } else {
                    [255, 48, 78]
                };
                draw_zalgo_stack(&mut buf, col, row, 2 + ((h >> 8) & 3) as usize, z_col, h ^ 0x1337);
            }
        }
    }

    // 5. Erupting Upward & Dripping Downward Glitch Tendrils from the Block Edges!
    for col in 1..(GRID_COLS - 1) {
        let col_h = hash_u32(seed ^ (col as u32).wrapping_mul(1597334677));
        // Skip some columns so tendrils form creepy uneven stalactite/stalagmite clusters
        if (col_h & 7) > 4 {
            continue;
        }
        for row in 0..GRID_ROWS {
            let idx = row * GRID_COLS + col;
            if !is_body[idx] {
                continue;
            }
            let top_edge = row == 0 || !is_body[idx - GRID_COLS];
            let bot_edge = row + 1 == GRID_ROWS || !is_body[idx + GRID_COLS];

            if top_edge {
                let h = hash_u32(seed ^ (col as u32).wrapping_mul(492876847) ^ (row as u32).wrapping_mul(97));
                let len = 2 + (h % 6) as usize; // 2..7 cells upward!
                for step in 1..=len {
                    if row < step {
                        break;
                    }
                    let tr = row - step;
                    let fade = 1.0 - (step as f32 / (len as f32 + 1.2));
                    let layers = ((5.0 * fade).ceil() as usize).max(1);
                    let sh = hash_u32(h ^ (step as u32).wrapping_mul(2654435761));
                    let col_rgb = zalgo_tendril_color(sh, fade);
                    draw_zalgo_stack(&mut buf, col, tr, layers, col_rgb, sh);
                    // Occasional cursed glitch character caught inside the rising Zalgo spire
                    if step <= 2 && (sh & 3) == 0 {
                        let glitch = ['#', '^', '|', '/', '\\', '!', '?', '▒', '░', '*'];
                        let gch = glitch[((sh >> 5) as usize) % glitch.len()];
                        draw_cell_glyph(&mut buf, col, tr, gch, col_rgb, (220.0 * fade) as u8);
                    }
                }
            }

            if bot_edge {
                let h = hash_u32(seed ^ (col as u32).wrapping_mul(920419823) ^ (row as u32).wrapping_mul(131));
                let len = 3 + (h % 8) as usize; // 3..10 cells dripping downward!
                for step in 1..=len {
                    let dr = row + step;
                    if dr >= GRID_ROWS {
                        break;
                    }
                    let fade = 1.0 - (step as f32 / (len as f32 + 1.4));
                    let layers = ((6.0 * fade).ceil() as usize).max(1);
                    let sh = hash_u32(h ^ (step as u32).wrapping_mul(374761393));
                    let col_rgb = zalgo_tendril_color(sh, fade);
                    draw_zalgo_stack(&mut buf, col, dr, layers, col_rgb, sh);
                    if step <= 3 && (sh & 3) == 0 {
                        let glitch = ['|', ':', ';', '!', '░', '▒', '\\', '/', 'v', 'x'];
                        let gch = glitch[((sh >> 5) as usize) % glitch.len()];
                        draw_cell_glyph(&mut buf, col, dr, gch, col_rgb, (215.0 * fade) as u8);
                    }
                }
            }
        }
    }

    // 6. Cursed Zalgo Whisper Strings around the perimeter (classic corrupted-text horror!)
    let whisper_slots: [(usize, usize); 4] = [
        (4, 2),
        (60, 4),
        (6, GRID_ROWS - 4),
        (56, GRID_ROWS - 3),
    ];
    for (slot_i, &(base_col, base_row)) in whisper_slots.iter().enumerate() {
        let sh = hash_u32(seed ^ (slot_i as u32).wrapping_mul(0xC2B2_AE35));
        if (sh & 3) == 3 {
            continue; // 3 of 4 slots active on average for organic asymmetry
        }
        let text = RF_GLITCH_STRINGS[((sh >> 4) as usize) % RF_GLITCH_STRINGS.len()];
        let jitter_c = ((sh >> 12) % 9) as usize;
        let start_col = (base_col + jitter_c).min(GRID_COLS.saturating_sub(text.len() + 2));
        for (ci, ch) in text.chars().enumerate() {
            let c = start_col + ci;
            if c >= GRID_COLS {
                break;
            }
            let ch_h = hash_u32(sh ^ (ci as u32).wrapping_mul(2246822519));
            let txt_rgb = if (ch_h & 7) == 0 {
                [255, 64, 92]
            } else {
                [235, 248, 244]
            };
            // Chromatic split ghost
            draw_cell_glyph_offset(&mut buf, c, base_row, 2, 0, ch, [255, 32, 60], 175);
            draw_cell_glyph(&mut buf, c, base_row, ch, txt_rgb, 245);
            // Heavy Zalgo diacritics stacked directly onto, above, and below each letter!
            let z_rgb = if (ch_h & 1) == 0 {
                [255, 48, 76]
            } else {
                [205, 240, 236]
            };
            draw_zalgo_stack(&mut buf, c, base_row, 3 + ((ch_h >> 3) & 3) as usize, z_rgb, ch_h);
            if base_row > 0 {
                draw_zalgo_stack(&mut buf, c, base_row - 1, 2 + ((ch_h >> 6) & 2) as usize, z_rgb, ch_h ^ 0xA11);
            }
            if base_row + 1 < GRID_ROWS {
                draw_zalgo_stack(&mut buf, c, base_row + 1, 2 + ((ch_h >> 9) & 3) as usize, z_rgb, ch_h ^ 0xB22);
            }
        }
    }

    buf
}

fn zalgo_tendril_color(h: u32, fade: f32) -> [u8; 3] {
    let f = (0.45 + 0.55 * fade).clamp(0.0, 1.0);
    match h & 7 {
        0 => [(255.0 * f) as u8, (225.0 * f) as u8, (232.0 * f) as u8], // stark bone-white spike
        1 => [(140.0 * f) as u8, (245.0 * f) as u8, (238.0 * f) as u8], // spectral cyan glitch
        _ => [(255.0 * f) as u8, (34.0 * f) as u8, (64.0 * f) as u8],   // anomaly crimson drip
    }
}

#[inline]
fn blend_px(buf: &mut [u8], x: i32, y: i32, rgb: [u8; 3], alpha: u8) {
    if x < 0 || y < 0 || x >= BLEED_W as i32 || y >= BLEED_H as i32 {
        return;
    }
    let idx = (y as usize * BLEED_W + x as usize) * 4;
    let a = alpha as f32 / 255.0;
    let inv = 1.0 - a;
    buf[idx] = (buf[idx] as f32 * inv + rgb[0] as f32 * a).clamp(0.0, 255.0) as u8;
    buf[idx + 1] = (buf[idx + 1] as f32 * inv + rgb[1] as f32 * a).clamp(0.0, 255.0) as u8;
    buf[idx + 2] = (buf[idx + 2] as f32 * inv + rgb[2] as f32 * a).clamp(0.0, 255.0) as u8;
    buf[idx + 3] = buf[idx + 3].max(alpha);
}

fn draw_cell_glyph(buf: &mut [u8], col: usize, row: usize, ch: char, rgb: [u8; 3], alpha: u8) {
    draw_cell_glyph_offset(buf, col, row, 0, 0, ch, rgb, alpha);
}

fn draw_cell_glyph_offset(
    buf: &mut [u8],
    col: usize,
    row: usize,
    dx: i32,
    dy: i32,
    ch: char,
    rgb: [u8; 3],
    alpha: u8,
) {
    let bx = (col * CELL_W) as i32 + dx;
    let by = (GRID_Y_OFF + row * CELL_H) as i32 + dy;

    // Fast exact renderers for full/half/quarter/shade/box block elements at full 8x16 crispness
    match ch {
        '█' => {
            for y in 0..16 {
                for x in 0..8 {
                    blend_px(buf, bx + x, by + y, rgb, alpha);
                }
            }
            return;
        }
        '▓' => {
            for y in 0..16 {
                for x in 0..8 {
                    if ((x + y) & 1) == 0 || ((x & 1) == 0 && (y & 2) == 0) {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '▒' => {
            for y in 0..16 {
                for x in 0..8 {
                    if ((x + y) & 1) == 0 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '░' => {
            for y in 0..16 {
                for x in 0..8 {
                    if (x & 1) == 0 && ((y + (x >> 1)) & 3) == 0 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '▀' => {
            for y in 0..8 {
                for x in 0..8 {
                    blend_px(buf, bx + x, by + y, rgb, alpha);
                }
            }
            return;
        }
        '▄' => {
            for y in 8..16 {
                for x in 0..8 {
                    blend_px(buf, bx + x, by + y, rgb, alpha);
                }
            }
            return;
        }
        '▌' => {
            for y in 0..16 {
                for x in 0..4 {
                    blend_px(buf, bx + x, by + y, rgb, alpha);
                }
            }
            return;
        }
        '▐' => {
            for y in 0..16 {
                for x in 4..8 {
                    blend_px(buf, bx + x, by + y, rgb, alpha);
                }
            }
            return;
        }
        '▛' => {
            for y in 0..16 {
                for x in 0..8 {
                    if y < 8 || x < 4 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '▜' => {
            for y in 0..16 {
                for x in 0..8 {
                    if y < 8 || x >= 4 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '▙' => {
            for y in 0..16 {
                for x in 0..8 {
                    if y >= 8 || x < 4 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '▟' => {
            for y in 0..16 {
                for x in 0..8 {
                    if y >= 8 || x >= 4 {
                        blend_px(buf, bx + x, by + y, rgb, alpha);
                    }
                }
            }
            return;
        }
        '═' => {
            for x in 0..8 {
                blend_px(buf, bx + x, by + 6, rgb, alpha);
                blend_px(buf, bx + x, by + 7, rgb, alpha);
                blend_px(buf, bx + x, by + 10, rgb, alpha);
                blend_px(buf, bx + x, by + 11, rgb, alpha);
            }
            return;
        }
        '╬' => {
            for x in 0..8 {
                blend_px(buf, bx + x, by + 6, rgb, alpha);
                blend_px(buf, bx + x, by + 10, rgb, alpha);
            }
            for y in 0..16 {
                blend_px(buf, bx + 2, by + y, rgb, alpha);
                blend_px(buf, bx + 5, by + y, rgb, alpha);
            }
            return;
        }
        _ => {}
    }

    // Crisp 8x8 bitmap ASCII font stretched cleanly to 8x16 VT100 terminal proportions
    let rows8 = ascii_bitmap_8x8(ch.to_ascii_uppercase());
    for (ry, &bits) in rows8.iter().enumerate() {
        for rx in 0..8 {
            if ((bits >> (7 - rx)) & 1) != 0 {
                let y2 = by + (ry as i32) * 2;
                blend_px(buf, bx + rx, y2, rgb, alpha);
                blend_px(buf, bx + rx, y2 + 1, rgb, alpha);
            }
        }
    }
}

/// Stacks `layers` authentic cursed Zalgo combining-diacritic patterns inside cell `(col, row)`
/// with micro-jitter so they tangle, spike, slash, and drip organically.
fn draw_zalgo_stack(
    buf: &mut [u8],
    col: usize,
    row: usize,
    layers: usize,
    rgb: [u8; 3],
    seed: u32,
) {
    let bx = (col * CELL_W) as i32;
    let by = (GRID_Y_OFF + row * CELL_H) as i32;
    for l in 0..layers {
        let h = hash_u32(seed ^ (l as u32).wrapping_mul(0x9E37_79B9));
        let mark = ZALGO_MARKS[(h as usize) % ZALGO_MARKS.len()];
        let jx = ((h >> 8) % 3) as i32 - 1;
        let jy = ((h >> 12) % 13) as i32; // distribute vertically across the 16px cell!
        let a = 155u8.saturating_add(((h >> 16) & 0x5F) as u8);
        for (my, &bits) in mark.iter().enumerate() {
            for mx in 0..8 {
                if ((bits >> (7 - mx)) & 1) != 0 {
                    blend_px(buf, bx + mx + jx, by + jy + my as i32, rgb, a);
                }
            }
        }
    }
}

/// 20 authentic 8x4 pixel-art Zalgo combining diacritic marks (tildes, double graves/acutes,
/// hooks, rings, X-overstrikes, drips, jagged underlines, bridges, crossed slashes, spikes).
const ZALGO_MARKS: [[u8; 4]; 20] = [
    [0b0110_0010, 0b1001_1100, 0b0000_0000, 0b0000_0000], // combining tilde ~
    [0b0110_0100, 0b1001_1000, 0b0110_0100, 0b1001_1000], // double tilde ≈
    [0b0100_1000, 0b0010_0100, 0b0001_0010, 0b0000_0000], // double grave ̏
    [0b0001_0010, 0b0010_0100, 0b0100_1000, 0b0000_0000], // double acute ̋
    [0b0011_1000, 0b0100_0100, 0b0011_1000, 0b0000_0000], // ring ̊
    [0b0101_0100, 0b0000_0000, 0b0010_1010, 0b0000_0000], // cursed diaeresis dots
    [0b0001_0000, 0b0010_1000, 0b0100_0100, 0b0000_0000], // circumflex ^
    [0b0100_0100, 0b0010_1000, 0b0001_0000, 0b0000_0000], // caron ˇ
    [0b1111_1111, 0b0000_0000, 0b1010_1010, 0b0000_0000], // strikethrough + dashed bar
    [0b0001_1000, 0b0001_0000, 0b0001_0000, 0b0011_0000], // vertical hook drip ̡
    [0b0100_0010, 0b0010_0100, 0b0001_1000, 0b0010_0100], // X overstrike ̽
    [0b1000_0001, 0b0100_0010, 0b0010_0100, 0b0001_1000], // long slash overlay ̷
    [0b0001_0000, 0b0001_0000, 0b0101_0100, 0b0001_0000], // vertical spike/cross ┼
    [0b0111_1110, 0b0100_0010, 0b0000_0000, 0b0000_0000], // combining bridge ͆
    [0b0000_0000, 0b0100_0010, 0b0111_1110, 0b0000_0000], // inverted bridge ̺
    [0b0010_0100, 0b0010_0100, 0b0000_0000, 0b0010_0100], // twin vertical ticks ̍
    [0b1010_1010, 0b0101_0101, 0b0000_0000, 0b0000_0000], // jagged underline ̰
    [0b0001_0000, 0b0011_1000, 0b0001_0000, 0b0001_0000], // upside-down dagger
    [0b0010_0000, 0b0101_0000, 0b0010_1000, 0b0001_0100], // diagonal lightning crack
    [0b0110_0000, 0b0010_0000, 0b0010_0100, 0b0001_1000], // cedilla curl ̧
];

fn ascii_bitmap_8x8(ch: char) -> [u8; 8] {
    match ch {
        'A' => [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00],
        'B' => [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00],
        'C' => [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00],
        'D' => [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00],
        'E' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00],
        'F' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00],
        'G' => [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00],
        'H' => [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        'I' => [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
        'J' => [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00],
        'K' => [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00],
        'L' => [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00],
        'M' => [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00],
        'N' => [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00],
        'O' => [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'P' => [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00],
        'Q' => [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00],
        'R' => [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00],
        'S' => [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00],
        'T' => [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
        'U' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'V' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
        'W' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
        'X' => [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00],
        'Y' => [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00],
        'Z' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00],
        '0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
        '1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
        '2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
        '3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
        '4' => [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00],
        '5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
        '6' => [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00],
        '7' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00],
        '8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
        '9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00],
        '+' => [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
        ':' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
        ';' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x30, 0x00],
        '/' => [0x02, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x40, 0x00],
        '\\' => [0x40, 0x60, 0x30, 0x18, 0x0C, 0x06, 0x02, 0x00],
        '|' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
        '!' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
        '?' => [0x3C, 0x66, 0x06, 0x1C, 0x18, 0x00, 0x18, 0x00],
        '#' => [0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0x00, 0x00],
        '@' => [0x3C, 0x66, 0x6E, 0x6A, 0x6E, 0x60, 0x3C, 0x00],
        '%' => [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00],
        '^' => [0x18, 0x3C, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00],
        '~' => [0x00, 0x32, 0x4C, 0x00, 0x00, 0x00, 0x00, 0x00],
        '*' => [0x00, 0x66, 0x3C, 0xFF, 0x3C, 0x66, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00],
        _ => [0x00; 8],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bleed_overlay_generates_glitch_glyphs_and_composites_onto_frame() {
        for kind in ["glitch", "star", "triad", "lattice", "slab"] {
            let b = BleedOverlay::from_source(kind, 0.3, 0.9);
            assert_eq!((b.src_w, b.src_h), (BLEED_W, BLEED_H));
            assert_eq!(b.frames.len(), 4);
            assert!(b.envelope() > 0.0);
            let base = (BLEED_W, BLEED_H, vec![12u8; BLEED_W * BLEED_H * 4]);
            let comp = b.composite_onto(&base);
            assert_eq!((comp.0, comp.1), (BLEED_W, BLEED_H));
            assert!(
                comp.2.chunks_exact(4).any(|px| px[0] > 180),
                "RF bleed red highlights should bleed through for {kind}"
            );
        }

        // Verify post-flash phosphor afterglow lingers cleanly after duration_s elapses
        let mut b = BleedOverlay::from_source("star", 0.25, 0.9);
        b.started_at = Instant::now() - std::time::Duration::from_millis(600);
        assert_eq!(b.envelope(), 0.0, "violent tear/hum envelope must end after duration_s");
        assert!(!b.is_finished(), "phosphor afterglow should still be lingering");
        assert!(b.afterglow_envelope() > 0.2, "afterglow envelope should be smoothly glowing");
        let base = (BLEED_W, BLEED_H, vec![12u8; BLEED_W * BLEED_H * 4]);
        let comp = b.composite_onto(&base);
        assert!(
            comp.2.chunks_exact(4).any(|px| px[0] > 70 && px[1] < 60),
            "lingering crimson afterglow should burn warmly onto the buffer"
        );
    }
}
