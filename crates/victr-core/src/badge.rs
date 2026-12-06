//! Pre-broadcast TV network bug ("DOG" — Digital On-screen Graphic) model & rasterizer.
//!
//! Rendered into a 640×480 premultiplied RGBA8 canvas and composited in `fs_source`
//! **before** NTSC composite encoding, RF noise/ghosting, scanlines, shadow mask, and
//! phosphor bloom — matching how real 1990s/2000s broadcast and cable stations stamped
//! their corner network logo into the outgoing video feed.

use crate::osd::{Canvas, glyph_8x8};
use serde::{Deserialize, Deserializer, Serialize};

pub const BADGE_W: usize = 640;
pub const BADGE_H: usize = 480;

/// SMPTE action/title-safe inset on a 640×480 4:3 broadcast raster so the bug sits
/// cleanly inside standard CRT overscan (4–8%).
const SAFE_MARGIN_X: f32 = 44.0;
const SAFE_MARGIN_Y: f32 = 34.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeStyle {
    /// Classic 90s frosted translucent network callsign with soft drop-shadow (FOX / NBC / FX vibe).
    #[default]
    Glass,
    /// Heavy broadcast black-outlined bold lettering — legible over bright scenes.
    Outline,
    /// Minimalist `[text]` bracketed corner bug (Adult Swim vibe).
    Brackets,
    /// Alternating black & white square letter tiles (90s Cartoon Network vibe).
    Checker,
    /// Framed retro cable chyron plaque with subtle gradient fill (TBS / TNT / Discovery vibe).
    Boxed,
}

impl BadgeStyle {
    pub const ALL: &'static [BadgeStyle] = &[
        BadgeStyle::Glass,
        BadgeStyle::Outline,
        BadgeStyle::Brackets,
        BadgeStyle::Checker,
        BadgeStyle::Boxed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BadgeStyle::Glass => "90s Glass",
            BadgeStyle::Outline => "Broadcast Bold",
            BadgeStyle::Brackets => "Bracketed [ ]",
            BadgeStyle::Checker => "Checker Tiles",
            BadgeStyle::Boxed => "Cable Box",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeCorner {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl BadgeCorner {
    pub const ALL: &'static [BadgeCorner] = &[
        BadgeCorner::BottomRight,
        BadgeCorner::BottomLeft,
        BadgeCorner::TopRight,
        BadgeCorner::TopLeft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BadgeCorner::BottomRight => "Bottom-Right",
            BadgeCorner::BottomLeft => "Bottom-Left",
            BadgeCorner::TopRight => "Top-Right",
            BadgeCorner::TopLeft => "Top-Left",
        }
    }
}

fn default_opacity() -> f32 {
    0.58
}

fn default_scale() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NetworkBadge {
    /// Custom badge text (e.g. `"TOON"`, `"AS"`, `"VTV"`). Empty falls back to channel callsign.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Optional local file path (relative to `<config_dir>/victr/` or absolute) or `http(s)://` URL to a PNG/JPEG/GIF/BMP logo.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
    /// Built-in retro text bug style (used when `image` is empty or unavailable).
    #[serde(default)]
    pub style: BadgeStyle,
    /// Corner of the 4:3 broadcast raster where the bug appears.
    #[serde(default)]
    pub corner: BadgeCorner,
    /// Broadcast watermark opacity (`0.15..=1.0`, default `0.58`).
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Relative bug scale (`0.5..=2.0`, default `1.0`).
    #[serde(default = "default_scale")]
    pub scale: f32,
    /// Optional hex color tint (`"#F5C542"`, `"cyan"`, etc.). Empty = classic broadcast white/silver.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
}

impl Default for NetworkBadge {
    fn default() -> Self {
        Self {
            text: String::new(),
            image: String::new(),
            style: BadgeStyle::Glass,
            corner: BadgeCorner::BottomRight,
            opacity: default_opacity(),
            scale: default_scale(),
            color: String::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NetworkBadgeWire {
    Shorthand(String),
    Full(NetworkBadgeFull),
}

#[derive(Deserialize)]
struct NetworkBadgeFull {
    #[serde(default)]
    text: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    style: BadgeStyle,
    #[serde(default)]
    corner: BadgeCorner,
    #[serde(default = "default_opacity")]
    opacity: f32,
    #[serde(default = "default_scale")]
    scale: f32,
    #[serde(default)]
    color: String,
}

fn looks_like_image_ref(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let low = t.to_ascii_lowercase();
    low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with('/')
        || low.starts_with("~/")
        || low.starts_with("./")
        || low.ends_with(".png")
        || low.ends_with(".jpg")
        || low.ends_with(".jpeg")
        || low.ends_with(".gif")
        || low.ends_with(".bmp")
}

impl<'de> Deserialize<'de> for NetworkBadge {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match NetworkBadgeWire::deserialize(deserializer)? {
            NetworkBadgeWire::Shorthand(s) => {
                let t = s.trim().to_string();
                let mut b = NetworkBadge::default();
                if looks_like_image_ref(&t) {
                    b.image = t;
                } else {
                    b.text = t;
                }
                Ok(b)
            }
            NetworkBadgeWire::Full(f) => Ok(NetworkBadge {
                text: f.text,
                image: f.image,
                style: f.style,
                corner: f.corner,
                opacity: f.opacity.clamp(0.10, 1.0),
                scale: f.scale.clamp(0.5, 2.0),
                color: f.color,
            }),
        }
    }
}

impl NetworkBadge {
    /// Deterministic cache key for detecting when the rendered 640×480 badge texture must be rebuilt.
    pub fn cache_key(&self, fallback_callsign: &str) -> String {
        format!(
            "{}|{}|{:?}|{:?}|{:.3}|{:.3}|{}|{}",
            self.text.trim(),
            self.image.trim(),
            self.style,
            self.corner,
            self.opacity,
            self.scale,
            self.color.trim(),
            fallback_callsign.trim()
        )
    }

    pub fn effective_text(&self, fallback_callsign: &str) -> String {
        let t = self.text.trim();
        let raw = if t.is_empty() { fallback_callsign.trim() } else { t };
        let clipped: String = raw.chars().take(12).collect();
        if clipped.is_empty() {
            "TV".to_string()
        } else {
            clipped
        }
    }
}

/// Parses `#RRGGBB`, `RRGGBB`, `#RGB`, or common broadcast color names into `[R, G, B]`.
pub fn parse_badge_color(spec: &str) -> Option<[u8; 3]> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "white" | "silver" => return Some([244, 246, 248]),
        "amber" | "gold" | "yellow" => return Some([250, 206, 86]),
        "cyan" | "aqua" | "blue" => return Some([118, 224, 248]),
        "mint" | "green" => return Some([124, 242, 166]),
        "red" | "crimson" => return Some([246, 102, 96]),
        "orange" | "nick" => return Some([255, 146, 46]),
        "pink" | "magenta" => return Some([248, 128, 214]),
        _ => {}
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some([r, g, b])
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
        Some([r * 17, g * 17, b * 17])
    } else {
        None
    }
}

fn draw_bold_glyph(c: &mut Canvas, x: i32, y: i32, ch: char, sx: i32, sy: i32, col: [u8; 4], bold: bool) {
    let g = glyph_8x8(ch);
    for (row, &bits) in g.iter().enumerate() {
        for bit in 0..8 {
            if (bits & (0x80 >> bit)) != 0 {
                let px = x + bit * sx;
                let py = y + row as i32 * sy;
                c.fill_rect(px, py, sx, sy, col);
                if bold {
                    c.fill_rect(px + 1, py, sx, sy, col);
                }
            }
        }
    }
}

fn draw_bold_text(c: &mut Canvas, x: i32, y: i32, text: &str, sx: i32, sy: i32, step_x: i32, col: [u8; 4], bold: bool) {
    let mut cx = x;
    for ch in text.chars() {
        draw_bold_glyph(c, cx, y, ch, sx, sy, col, bold);
        cx += step_x;
    }
}

fn draw_stroked_text(
    c: &mut Canvas,
    x: i32,
    y: i32,
    text: &str,
    sx: i32,
    sy: i32,
    step_x: i32,
    fg: [u8; 4],
    outline: [u8; 4],
    radius: i32,
    bold: bool,
) {
    for oy in -radius..=radius {
        for ox in -radius..=radius {
            if ox == 0 && oy == 0 {
                continue;
            }
            if ox * ox + oy * oy <= radius * radius + 1 {
                draw_bold_text(c, x + ox, y + oy, text, sx, sy, step_x, outline, bold);
            }
        }
    }
    draw_bold_text(c, x, y, text, sx, sy, step_x, fg, bold);
}

/// Renders one of the 5 built-in retro text network bugs into a tight straight-alpha `Canvas`
/// at `scale = 1.0`, ready to be scaled and blitted into a corner of the 640×480 broadcast raster.
fn rasterize_text_sprite(badge: &NetworkBadge, fallback_callsign: &str) -> Canvas {
    let raw_label = badge.effective_text(fallback_callsign);
    let accent = parse_badge_color(&badge.color).unwrap_or([242, 245, 248]);
    let dark = [10, 12, 16, 255];

    match badge.style {
        BadgeStyle::Glass => {
            // Classic 90s frosted translucent network watermark with subtle dark drop-shadow.
            let sx = 2;
            let sy = 2;
            let step = 17;
            let n = raw_label.chars().count().max(1) as i32;
            let w = (n * step + 10) as usize;
            let h = 26usize;
            let mut c = Canvas::new(w, h);
            let shadow = [6, 8, 12, 160];
            draw_bold_text(&mut c, 6, 7, &raw_label, sx, sy, step, shadow, true);
            draw_bold_text(&mut c, 5, 6, &raw_label, sx, sy, step, [accent[0], accent[1], accent[2], 245], true);
            // Subtle crisp top sheen line on upper pixels
            let hi = [
                accent[0].saturating_add(16),
                accent[1].saturating_add(16),
                accent[2].saturating_add(16),
                255,
            ];
            for py in 4..10 {
                for px in 0..w {
                    let i = (py * w + px) * 4;
                    if c.rgba[i + 3] > 200 && c.rgba[i] > 100 {
                        c.rgba[i] = hi[0];
                        c.rgba[i + 1] = hi[1];
                        c.rgba[i + 2] = hi[2];
                    }
                }
            }
            c
        }
        BadgeStyle::Outline => {
            // Heavy 90s broadcast white-with-black-stroke callsign (FOX / UPN / WB vibe).
            let sx = 2;
            let sy = 2;
            let step = 18;
            let n = raw_label.chars().count().max(1) as i32;
            let w = (n * step + 14) as usize;
            let h = 30usize;
            let mut c = Canvas::new(w, h);
            draw_stroked_text(
                &mut c,
                7,
                7,
                &raw_label,
                sx,
                sy,
                step,
                [accent[0], accent[1], accent[2], 255],
                [8, 8, 12, 240],
                2,
                true,
            );
            c
        }
        BadgeStyle::Brackets => {
            // Adult Swim minimalist `[text]` corner bug.
            let label = if raw_label.starts_with('[') && raw_label.ends_with(']') {
                raw_label
            } else {
                format!("[{raw_label}]")
            };
            let sx = 2;
            let sy = 2;
            let step = 16;
            let n = label.chars().count().max(1) as i32;
            let w = (n * step + 12) as usize;
            let h = 26usize;
            let mut c = Canvas::new(w, h);
            draw_stroked_text(
                &mut c,
                6,
                5,
                &label,
                sx,
                sy,
                step,
                [accent[0], accent[1], accent[2], 255],
                [6, 6, 10, 175],
                1,
                false,
            );
            c
        }
        BadgeStyle::Checker => {
            // Iconic 90s Cartoon Network alternating black & white square letter tiles.
            let chars: Vec<char> = raw_label.chars().collect();
            let tile = 22i32;
            let pad = 3i32;
            let w = (chars.len() as i32 * tile + pad * 2) as usize;
            let h = (tile + pad * 2) as usize;
            let mut c = Canvas::new(w, h);
            // Outer thin frame
            c.fill_rect(0, 0, w as i32, h as i32, [10, 10, 14, 235]);
            for (i, &ch) in chars.iter().enumerate() {
                let tx = pad + i as i32 * tile;
                let ty = pad;
                let light_bg = (i % 2) == 0;
                let (bg, fg) = if light_bg {
                    ([accent[0], accent[1], accent[2], 255], dark)
                } else {
                    ([14, 15, 20, 255], [accent[0], accent[1], accent[2], 255])
                };
                c.fill_rect(tx, ty, tile, tile, bg);
                // Center 16x16 glyph inside 22x22 tile
                draw_bold_glyph(&mut c, tx + 3, ty + 4, ch, 2, 2, fg, true);
            }
            c
        }
        BadgeStyle::Boxed => {
            // Retro cable station chyron plaque with subtle gradient + crisp border.
            let sx = 2;
            let sy = 2;
            let step = 16;
            let n = raw_label.chars().count().max(1) as i32;
            let text_w = n * step - 2;
            let pad_x = 12;
            let pad_y = 7;
            let w = (text_w + pad_x * 2) as usize;
            let h = (16 + pad_y * 2) as usize;
            let mut c = Canvas::new(w, h);
            let bg_top = [
                (accent[0] as u16 / 6 + 14) as u8,
                (accent[1] as u16 / 6 + 16) as u8,
                (accent[2] as u16 / 6 + 22) as u8,
                220,
            ];
            let bg_bot = [
                (accent[0] as u16 / 10 + 6) as u8,
                (accent[1] as u16 / 10 + 7) as u8,
                (accent[2] as u16 / 10 + 10) as u8,
                235,
            ];
            c.fill_vgrad(2, 2, w as i32 - 4, h as i32 - 4, bg_top, bg_bot);
            c.stroke_rect(0, 0, w as i32, h as i32, 2, [accent[0], accent[1], accent[2], 240]);
            draw_bold_text(&mut c, pad_x + 1, pad_y + 2, &raw_label, sx, sy, step, [4, 5, 8, 190], true);
            draw_bold_text(
                &mut c,
                pad_x,
                pad_y + 1,
                &raw_label,
                sx,
                sy,
                step,
                [accent[0], accent[1], accent[2], 255],
                true,
            );
            c
        }
    }
}

/// Bilinearly resamples a straight-alpha RGBA sprite into a 640×480 **premultiplied-alpha**
/// broadcast frame at the chosen safe-area corner with the configured opacity & scale.
fn blit_sprite_to_frame(
    src_w: usize,
    src_h: usize,
    src_rgba: &[u8],
    dst_w: f32,
    dst_h: f32,
    corner: BadgeCorner,
    opacity: f32,
    tint: Option<[u8; 3]>,
) -> Vec<u8> {
    let mut out = vec![0u8; BADGE_W * BADGE_H * 4];
    if src_w == 0 || src_h == 0 || src_rgba.len() < src_w * src_h * 4 {
        return out;
    }

    let dw = dst_w.round().clamp(4.0, (BADGE_W as f32) * 0.45) as i32;
    let dh = dst_h.round().clamp(4.0, (BADGE_H as f32) * 0.35) as i32;

    let (x0, y0) = match corner {
        BadgeCorner::BottomRight => (
            (BADGE_W as f32 - SAFE_MARGIN_X - dw as f32).round() as i32,
            (BADGE_H as f32 - SAFE_MARGIN_Y - dh as f32).round() as i32,
        ),
        BadgeCorner::BottomLeft => (
            SAFE_MARGIN_X.round() as i32,
            (BADGE_H as f32 - SAFE_MARGIN_Y - dh as f32).round() as i32,
        ),
        BadgeCorner::TopRight => (
            (BADGE_W as f32 - SAFE_MARGIN_X - dw as f32).round() as i32,
            SAFE_MARGIN_Y.round() as i32,
        ),
        BadgeCorner::TopLeft => (SAFE_MARGIN_X.round() as i32, SAFE_MARGIN_Y.round() as i32),
    };

    let op = opacity.clamp(0.05, 1.0);
    let tint_rgb = tint.map(|t| [t[0] as f32 / 255.0, t[1] as f32 / 255.0, t[2] as f32 / 255.0]);

    // Sample in premultiplied space so transparent boundaries never bleed black halos when scaling.
    let sample_premul = |sx: usize, sy: usize| -> [f32; 4] {
        let i = (sy * src_w + sx) * 4;
        let a = src_rgba[i + 3] as f32 / 255.0;
        [
            (src_rgba[i] as f32 / 255.0) * a,
            (src_rgba[i + 1] as f32 / 255.0) * a,
            (src_rgba[i + 2] as f32 / 255.0) * a,
            a,
        ]
    };

    for dy in 0..dh {
        let py = y0 + dy;
        if py < 0 || py >= BADGE_H as i32 {
            continue;
        }
        let fy = ((dy as f32 + 0.5) * (src_h as f32 / dh as f32) - 0.5).clamp(0.0, (src_h - 1) as f32);
        let sy0 = fy.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let ty = fy - sy0 as f32;

        for dx in 0..dw {
            let px = x0 + dx;
            if px < 0 || px >= BADGE_W as i32 {
                continue;
            }
            let fx = ((dx as f32 + 0.5) * (src_w as f32 / dw as f32) - 0.5).clamp(0.0, (src_w - 1) as f32);
            let sx0 = fx.floor() as usize;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let tx = fx - sx0 as f32;

            let c00 = sample_premul(sx0, sy0);
            let c10 = sample_premul(sx1, sy0);
            let c01 = sample_premul(sx0, sy1);
            let c11 = sample_premul(sx1, sy1);

            let mut p = [0.0f32; 4];
            for ch in 0..4 {
                let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
                let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
                p[ch] = (top + (bot - top) * ty) * op;
            }
            if let Some(tr) = tint_rgb {
                p[0] *= tr[0];
                p[1] *= tr[1];
                p[2] *= tr[2];
            }

            let oi = (py as usize * BADGE_W + px as usize) * 4;
            out[oi] = (p[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[oi + 1] = (p[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[oi + 2] = (p[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            out[oi + 3] = (p[3].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

/// Renders a built-in retro text network badge into a 640×480 premultiplied RGBA8 buffer.
pub fn render_text_badge(badge: &NetworkBadge, fallback_callsign: &str) -> Vec<u8> {
    let sprite = rasterize_text_sprite(badge, fallback_callsign);
    let scale = badge.scale.clamp(0.5, 2.0);
    // Keep very long badges neatly bounded inside the corner envelope
    let max_w = 220.0 * scale.max(1.0);
    let raw_w = sprite.w as f32 * scale;
    let raw_h = sprite.h as f32 * scale;
    let fit = if raw_w > max_w { max_w / raw_w } else { 1.0 };
    blit_sprite_to_frame(
        sprite.w,
        sprite.h,
        &sprite.rgba,
        raw_w * fit,
        raw_h * fit,
        badge.corner,
        badge.opacity,
        None,
    )
}

/// Composites a decoded custom PNG/JPEG/GIF/BMP RGBA image into a 640×480 premultiplied RGBA8
/// broadcast corner bug, preserving aspect ratio inside a title-safe envelope.
pub fn render_image_badge(badge: &NetworkBadge, img_w: usize, img_h: usize, img_rgba: &[u8]) -> Vec<u8> {
    if img_w == 0 || img_h == 0 || img_rgba.len() < img_w * img_h * 4 {
        return vec![0u8; BADGE_W * BADGE_H * 4];
    }
    let scale = badge.scale.clamp(0.5, 2.0);
    // Classic 90s broadcast logo envelope (~116×64 px at scale 1.0 on 640×480)
    let box_w = 116.0 * scale;
    let box_h = 64.0 * scale;
    let aspect = img_w as f32 / img_h as f32;
    let (dst_w, dst_h) = if box_w / box_h > aspect {
        (box_h * aspect, box_h)
    } else {
        (box_w, box_w / aspect)
    };
    let tint = parse_badge_color(&badge.color);
    blit_sprite_to_frame(img_w, img_h, img_rgba, dst_w, dst_h, badge.corner, badge.opacity, tint)
}

/// Composites an authentic 1980s/90s music-video bottom-left lower-third credit block
/// (Artist / `"Song Title"` / optional Album · Year) onto an existing 640×480 premultiplied
/// RGBA8 pre-broadcast badge canvas so the credits pass through real NTSC chroma bleed,
/// scanlines, shadow mask, and phosphor glow.
pub fn stamp_music_video_chyron(
    frame_rgba: &mut [u8],
    artist: &str,
    title: &str,
    subline: &str,
    alpha: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.004 || frame_rgba.len() < BADGE_W * BADGE_H * 4 {
        return;
    }

    let artist = artist.trim();
    let title = title.trim();
    let subline = subline.trim();
    if artist.is_empty() && title.is_empty() {
        return;
    }

    let trunc = |s: &str, max_chars: usize| -> String {
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i >= max_chars {
                out.pop();
                out.push('.');
                out.push('.');
                break;
            }
            out.push(ch);
        }
        out
    };

    let mut lines: Vec<(String, i32, [f32; 3])> = Vec::new();
    if !artist.is_empty() {
        lines.push((trunc(artist, 26), 2, [0.98, 0.98, 0.99]));
    }
    if !title.is_empty() {
        let quoted = format!("\"{}\"", trunc(title, 28));
        lines.push((quoted, 2, [0.95, 0.94, 0.90]));
    }
    if !subline.is_empty() {
        lines.push((trunc(subline, 36), 1, [0.82, 0.83, 0.85]));
    }

    let x0 = SAFE_MARGIN_X as i32 + 4;
    let total_h: i32 = lines
        .iter()
        .map(|(_, sc, _)| 8 * *sc + if *sc >= 2 { 6 } else { 4 })
        .sum();
    let mut y = BADGE_H as i32 - SAFE_MARGIN_Y as i32 - total_h;

    let blend_px = |buf: &mut [u8], px: i32, py: i32, rgb: [f32; 3], a: f32| {
        if px < 0 || py < 0 || px >= BADGE_W as i32 || py >= BADGE_H as i32 || a <= 0.001 {
            return;
        }
        let idx = (py as usize * BADGE_W + px as usize) * 4;
        let da = buf[idx + 3] as f32 / 255.0;
        let dr = buf[idx] as f32 / 255.0;
        let dg = buf[idx + 1] as f32 / 255.0;
        let db = buf[idx + 2] as f32 / 255.0;
        let sr = rgb[0] * a;
        let sg = rgb[1] * a;
        let sb = rgb[2] * a;
        let inv = 1.0 - a;
        let oa = (a + da * inv).clamp(0.0, 1.0);
        buf[idx] = ((sr + dr * inv).clamp(0.0, oa) * 255.0).round() as u8;
        buf[idx + 1] = ((sg + dg * inv).clamp(0.0, oa) * 255.0).round() as u8;
        buf[idx + 2] = ((sb + db * inv).clamp(0.0, oa) * 255.0).round() as u8;
        buf[idx + 3] = (oa * 255.0).round() as u8;
    };

    for (text, sc, col) in lines {
        let step_x = 8 * sc;
        let shadow_off = sc.max(1);
        for (ci, ch) in text.chars().enumerate() {
            let g = glyph_8x8(ch);
            let gx = x0 + ci as i32 * step_x;
            for (row, &bits) in g.iter().enumerate() {
                for col_i in 0..8 {
                    if (bits >> (7 - col_i)) & 1 == 0 {
                        continue;
                    }
                    let bx = gx + col_i * sc;
                    let by = y + row as i32 * sc;
                    for sy in 0..sc {
                        for sx in 0..sc {
                            blend_px(frame_rgba, bx + sx + shadow_off, by + sy + shadow_off, [0.0, 0.0, 0.0], 0.85 * alpha);
                            blend_px(frame_rgba, bx + sx - 1, by + sy, [0.0, 0.0, 0.0], 0.45 * alpha);
                            blend_px(frame_rgba, bx + sx + 1, by + sy, [0.0, 0.0, 0.0], 0.45 * alpha);
                            blend_px(frame_rgba, bx + sx, by + sy - 1, [0.0, 0.0, 0.0], 0.45 * alpha);
                            blend_px(frame_rgba, bx + sx, by + sy + 1, [0.0, 0.0, 0.0], 0.45 * alpha);
                        }
                    }
                }
            }
        }
        for (ci, ch) in text.chars().enumerate() {
            let g = glyph_8x8(ch);
            let gx = x0 + ci as i32 * step_x;
            for (row, &bits) in g.iter().enumerate() {
                for col_i in 0..8 {
                    if (bits >> (7 - col_i)) & 1 == 0 {
                        continue;
                    }
                    let bx = gx + col_i * sc;
                    let by = y + row as i32 * sc;
                    for sy in 0..sc {
                        for sx in 0..sc {
                            blend_px(frame_rgba, bx + sx, by + sy, col, 0.96 * alpha);
                            if sc >= 2 {
                                blend_px(frame_rgba, bx + sx + 1, by + sy, col, 0.55 * alpha);
                            }
                        }
                    }
                }
            }
        }
        y += 8 * sc + if sc >= 2 { 6 } else { 4 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_supports_shorthand_and_full_object() {
        let txt: NetworkBadge = serde_json::from_str("\"TOON\"").unwrap();
        assert_eq!(txt.text, "TOON");
        assert!(txt.image.is_empty());
        assert_eq!(txt.style, BadgeStyle::Glass);
        assert_eq!(txt.corner, BadgeCorner::BottomRight);

        let img: NetworkBadge = serde_json::from_str("\"badges/fox90s.png\"").unwrap();
        assert_eq!(img.image, "badges/fox90s.png");
        assert!(img.text.is_empty());

        let full: NetworkBadge = serde_json::from_str(
            r##"{"text":"CN","style":"checker","corner":"top_left","opacity":0.75,"scale":1.2,"color":"#F5C542"}"##,
        )
        .unwrap();
        assert_eq!(full.text, "CN");
        assert_eq!(full.style, BadgeStyle::Checker);
        assert_eq!(full.corner, BadgeCorner::TopLeft);
        assert!((full.opacity - 0.75).abs() < 1e-4);
        assert!((full.scale - 1.2).abs() < 1e-4);
        assert_eq!(full.color, "#F5C542");
    }

    #[test]
    fn all_text_styles_render_premultiplied_in_chosen_corner() {
        for &style in BadgeStyle::ALL {
            for &corner in BadgeCorner::ALL {
                let b = NetworkBadge {
                    text: "TOON".into(),
                    style,
                    corner,
                    opacity: 0.6,
                    scale: 1.0,
                    ..Default::default()
                };
                let buf = render_text_badge(&b, "FALL");
                assert_eq!(buf.len(), BADGE_W * BADGE_H * 4);
                let mut lit = 0usize;
                for y in 0..BADGE_H {
                    for x in 0..BADGE_W {
                        let i = (y * BADGE_W + x) * 4;
                        let a = buf[i + 3];
                        // Premultiplied invariant: r,g,b <= a
                        assert!(buf[i] <= a && buf[i + 1] <= a && buf[i + 2] <= a);
                        if a > 0 {
                            lit += 1;
                            match corner {
                                BadgeCorner::BottomRight => {
                                    assert!(x > BADGE_W / 2 && y > BADGE_H / 2);
                                }
                                BadgeCorner::BottomLeft => {
                                    assert!(x < BADGE_W / 2 && y > BADGE_H / 2);
                                }
                                BadgeCorner::TopRight => {
                                    assert!(x > BADGE_W / 2 && y < BADGE_H / 2);
                                }
                                BadgeCorner::TopLeft => {
                                    assert!(x < BADGE_W / 2 && y < BADGE_H / 2);
                                }
                            }
                        }
                    }
                }
                assert!(lit > 100, "style {:?} corner {:?} should render visible pixels", style, corner);
            }
        }
    }

    #[test]
    fn image_badge_respects_aspect_and_opacity() {
        // 40x20 solid white logo
        let img = vec![255u8; 40 * 20 * 4];
        let b = NetworkBadge {
            image: "logo.png".into(),
            corner: BadgeCorner::BottomRight,
            opacity: 0.5,
            scale: 1.0,
            ..Default::default()
        };
        let buf = render_image_badge(&b, 40, 20, &img);
        assert_eq!(buf.len(), BADGE_W * BADGE_H * 4);
        let max_a = buf.chunks_exact(4).map(|p| p[3]).max().unwrap_or(0);
        assert!((max_a as i32 - 128).abs() <= 2, "expected ~50% alpha, got {max_a}");
    }

    #[test]
    fn music_video_chyron_stamps_premultiplied_bottom_left_pixels() {
        let mut frame = vec![0u8; BADGE_W * BADGE_H * 4];
        stamp_music_video_chyron(&mut frame, "Nirvana", "Smells Like Teen Spirit", "Nevermind · 1991", 0.9);
        let mut bl_lit = 0usize;
        for y in (BADGE_H * 2 / 3)..BADGE_H {
            for x in 0..(BADGE_W / 2) {
                let i = (y * BADGE_W + x) * 4;
                let a = frame[i + 3];
                assert!(frame[i] <= a && frame[i + 1] <= a && frame[i + 2] <= a);
                if a > 120 {
                    bl_lit += 1;
                }
            }
        }
        assert!(bl_lit > 200, "expected visible music video chyron pixels in bottom-left");
    }
}
