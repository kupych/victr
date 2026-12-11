//! 1990s Sony Trinitron Picture-in-Picture (PiP) raster compositor.
//!
//! Composites a secondary `small` video frame into a corner of the `640×480`
//! pre-CRT RGBA8 broadcast raster **before** NTSC composite encoding, scanlines,
//! curvature, shadow mask, and phosphor bloom — just like a real dual-tuner 1990s
//! CRT television's PiP video processor.

use crate::badge::BadgeCorner;
use crate::osd::glyph_8x8;

pub const PIP_RASTER_W: usize = 640;
pub const PIP_RASTER_H: usize = 480;

/// Compact Small PiP inset (~21.25% of 640×480, ~60.7% as wide as Large, exact 4:3).
pub const PIP_W_NORMAL: usize = 136;
pub const PIP_H_NORMAL: usize = 102;

/// Large PiP inset (35% of 640×480, exact 4:3).
pub const PIP_W_LARGE: usize = 224;
pub const PIP_H_LARGE: usize = 168;

/// Inset from raster edges so the PiP box stays cleanly inside CRT overscan & curved corners.
const PIP_MARGIN_X: usize = 32;
const PIP_MARGIN_Y: usize = 26;

/// Classic 90s Sony Trinitron 2px silver-white frame + 1px dark outer bevel.
const INNER_BORDER_PX: usize = 2;
const OUTER_BEVEL_PX: usize = 1;

const BORDER_WHITE: [u8; 4] = [228, 232, 238, 255];
const BORDER_DARK: [u8; 4] = [14, 16, 20, 255];
const TUNING_BG_A: [u8; 4] = [10, 22, 46, 255];
const TUNING_BG_B: [u8; 4] = [8, 17, 36, 255];
const TUNING_TEXT: [u8; 4] = [92, 255, 118, 255];
const TUNING_SHADOW: [u8; 4] = [4, 10, 18, 255];

/// Returns `(x, y, w, h)` of the PiP interior video rectangle inside `640×480`.
pub fn pip_inset_rect(corner: BadgeCorner, large: bool) -> (usize, usize, usize, usize) {
    let (w, h) = if large {
        (PIP_W_LARGE, PIP_H_LARGE)
    } else {
        (PIP_W_NORMAL, PIP_H_NORMAL)
    };
    let x = match corner {
        BadgeCorner::TopLeft | BadgeCorner::BottomLeft => PIP_MARGIN_X,
        BadgeCorner::TopRight | BadgeCorner::BottomRight => PIP_RASTER_W - PIP_MARGIN_X - w,
    };
    let y = match corner {
        BadgeCorner::TopLeft | BadgeCorner::TopRight => PIP_MARGIN_Y,
        BadgeCorner::BottomLeft | BadgeCorner::BottomRight => PIP_RASTER_H - PIP_MARGIN_Y - h,
    };
    (x, y, w, h)
}

/// Cycles PiP corner counter-clockwise around the screen:
/// Bottom-Right → Top-Right → Top-Left → Bottom-Left → Bottom-Right.
pub fn next_pip_corner(corner: BadgeCorner) -> BadgeCorner {
    match corner {
        BadgeCorner::BottomRight => BadgeCorner::TopRight,
        BadgeCorner::TopRight => BadgeCorner::TopLeft,
        BadgeCorner::TopLeft => BadgeCorner::BottomLeft,
        BadgeCorner::BottomLeft => BadgeCorner::BottomRight,
    }
}

/// 8-step PiP position + size cycle:
/// Cycles all 4 corners at Small size (`BottomRight → TopRight → TopLeft → BottomLeft`),
/// then all 4 corners at Large size, then wraps back to `(BottomRight, false)`.
pub fn next_pip_layout(corner: BadgeCorner, large: bool) -> (BadgeCorner, bool) {
    let next_corner = next_pip_corner(corner);
    let next_large = if corner == BadgeCorner::BottomLeft {
        !large
    } else {
        large
    };
    (next_corner, next_large)
}

/// Computes `(main_gain, pip_gain)` in `0.0..=1.0` from a DJ/broadcast crossfader `mix` in `0.0..=1.0`:
/// - `0.0` = Main only (`1.0, 0.0`)
/// - `0.25` = Main full + PiP background (`1.0, 0.5`)
/// - `0.5` = Both full (`1.0, 1.0`)
/// - `0.75` = Main background + PiP full (`0.5, 1.0`)
/// - `1.0` = PiP only (`0.0, 1.0`)
pub fn pip_mix_gains(mix: f32) -> (f32, f32) {
    let m = mix.clamp(0.0, 1.0);
    let main_gain = ((1.0 - m) * 2.0).clamp(0.0, 1.0);
    let pip_gain = (m * 2.0).clamp(0.0, 1.0);
    (main_gain, pip_gain)
}

/// Cycles quick PiP audio presets: Main (`0.0`) → Both (`0.5`) → PiP (`1.0`) → Main (`0.0`).
pub fn next_pip_audio_preset(mix: f32) -> (f32, &'static str) {
    if mix < 0.25 {
        (0.5, "PIP AUDIO: BOTH (A+B)")
    } else if mix < 0.75 {
        (1.0, "PIP AUDIO: PIP (B)")
    } else {
        (0.0, "PIP AUDIO: MAIN (A)")
    }
}

/// Composites `big` (full-screen) and `small` (inset corner) into a `640×480` RGBA8 frame.
///
/// - `big` may be `None` (black raster) or any `(w, h, rgba8)` buffer (scaled cleanly to `640×480`).
/// - `small` may be `None` while the PiP tuner is buffering; in that case a classic dark-blue
///   Sony sub-tuner screen with optional `tuning_label` (e.g. `"CH 42 MUSIC"`) is rendered inside
///   the framed inset.
pub fn composite_pip_frame(
    big: Option<&(usize, usize, Vec<u8>)>,
    small: Option<&(usize, usize, Vec<u8>)>,
    corner: BadgeCorner,
    large: bool,
    tuning_label: Option<&str>,
) -> (usize, usize, Vec<u8>) {
    let mut out = vec![0u8; PIP_RASTER_W * PIP_RASTER_H * 4];

    // 1. Blit or scale the full-screen `big` source into the 640×480 output raster.
    if let Some((bw, bh, bdata)) = big {
        if *bw == PIP_RASTER_W
            && *bh == PIP_RASTER_H
            && bdata.len() >= PIP_RASTER_W * PIP_RASTER_H * 4
        {
            out.copy_from_slice(&bdata[..PIP_RASTER_W * PIP_RASTER_H * 4]);
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
        } else if *bw > 0 && *bh > 0 && bdata.len() >= (*bw) * (*bh) * 4 {
            let bw = *bw;
            let bh = *bh;
            for dy in 0..PIP_RASTER_H {
                let sy = (dy * bh) / PIP_RASTER_H;
                let src_row = sy * bw * 4;
                let dst_row = dy * PIP_RASTER_W * 4;
                for dx in 0..PIP_RASTER_W {
                    let sx = (dx * bw) / PIP_RASTER_W;
                    let si = src_row + sx * 4;
                    let di = dst_row + dx * 4;
                    out[di] = bdata[si];
                    out[di + 1] = bdata[si + 1];
                    out[di + 2] = bdata[si + 2];
                    out[di + 3] = 255;
                }
            }
        } else {
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    } else {
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    // 2. Draw outer dark bevel + 2px classic silver-white Trinitron border around inset rect.
    let (ix, iy, iw, ih) = pip_inset_rect(corner, large);
    let total_border = INNER_BORDER_PX + OUTER_BEVEL_PX;
    let ox0 = ix.saturating_sub(total_border);
    let oy0 = iy.saturating_sub(total_border);
    let ox1 = (ix + iw + total_border).min(PIP_RASTER_W);
    let oy1 = (iy + ih + total_border).min(PIP_RASTER_H);

    let bx0 = ix.saturating_sub(INNER_BORDER_PX);
    let by0 = iy.saturating_sub(INNER_BORDER_PX);
    let bx1 = (ix + iw + INNER_BORDER_PX).min(PIP_RASTER_W);
    let by1 = (iy + ih + INNER_BORDER_PX).min(PIP_RASTER_H);

    for y in oy0..oy1 {
        let row = y * PIP_RASTER_W * 4;
        for x in ox0..ox1 {
            if x >= ix && x < ix + iw && y >= iy && y < iy + ih {
                continue;
            }
            let color = if x >= bx0 && x < bx1 && y >= by0 && y < by1 {
                BORDER_WHITE
            } else {
                BORDER_DARK
            };
            let di = row + x * 4;
            out[di..di + 4].copy_from_slice(&color);
        }
    }

    // 3. Fill inset interior with smoothly downscaled `small` video, or tuning slate.
    let valid_small = small.filter(|(sw, sh, sdata)| *sw > 0 && *sh > 0 && sdata.len() >= (*sw) * (*sh) * 4);
    if let Some((sw, sh, sdata)) = valid_small {
        let sw = *sw;
        let sh = *sh;
        // 2×2 symmetrically centered box-averaged sampling inside each destination pixel footprint
        // so downscaling 640×480 -> 136×102 (or 224×168) is anti-aliased and shimmer-free.
        for dy in 0..ih {
            let sy0 = (dy * sh) / ih;
            let sy1 = (((dy + 1) * sh) / ih).saturating_sub(1).max(sy0).min(sh - 1);
            let sy_q = (sy1 - sy0) / 4;
            let sy_a = sy0 + sy_q;
            let sy_b = sy1 - sy_q;
            let dst_row = (iy + dy) * PIP_RASTER_W * 4;
            for dx in 0..iw {
                let sx0 = (dx * sw) / iw;
                let sx1 = (((dx + 1) * sw) / iw).saturating_sub(1).max(sx0).min(sw - 1);
                let sx_q = (sx1 - sx0) / 4;
                let sx_a = sx0 + sx_q;
                let sx_b = sx1 - sx_q;

                let i00 = (sy_a * sw + sx_a) * 4;
                let i10 = (sy_a * sw + sx_b) * 4;
                let i01 = (sy_b * sw + sx_a) * 4;
                let i11 = (sy_b * sw + sx_b) * 4;

                let r = (sdata[i00] as u16 + sdata[i10] as u16 + sdata[i01] as u16 + sdata[i11] as u16) >> 2;
                let g = (sdata[i00 + 1] as u16
                    + sdata[i10 + 1] as u16
                    + sdata[i01 + 1] as u16
                    + sdata[i11 + 1] as u16)
                    >> 2;
                let b = (sdata[i00 + 2] as u16
                    + sdata[i10 + 2] as u16
                    + sdata[i01 + 2] as u16
                    + sdata[i11 + 2] as u16)
                    >> 2;

                let di = dst_row + (ix + dx) * 4;
                out[di] = r as u8;
                out[di + 1] = g as u8;
                out[di + 2] = b as u8;
                out[di + 3] = 255;
            }
        }
    } else {
        // Classic Sony blue-black sub-tuner screen while buffering.
        for dy in 0..ih {
            let color = if (dy / 2) % 2 == 0 {
                TUNING_BG_A
            } else {
                TUNING_BG_B
            };
            let dst_row = (iy + dy) * PIP_RASTER_W * 4;
            for dx in 0..iw {
                let di = dst_row + (ix + dx) * 4;
                out[di..di + 4].copy_from_slice(&color);
            }
        }

        let header = tuning_label.unwrap_or("PIP");
        draw_mini_text(&mut out, ix + 10, iy + 12, ix + iw - 8, header, 1);
        draw_mini_text(&mut out, ix + 10, iy + ih - 20, ix + iw - 8, "TUNING...", 1);
    }

    (PIP_RASTER_W, PIP_RASTER_H, out)
}

fn draw_mini_text(buf: &mut [u8], x0: usize, y0: usize, max_x: usize, text: &str, scale: usize) {
    let mut cx = x0;
    for ch in text.chars() {
        if cx + 8 * scale > max_x {
            break;
        }
        let glyph = glyph_8x8(ch);
        for (row_i, bits) in glyph.iter().enumerate() {
            for col_i in 0..8 {
                if (bits >> (7 - col_i)) & 1 == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = cx + col_i * scale + sx;
                        let py = y0 + row_i * scale + sy;
                        // 1px shadow
                        if px + 1 < PIP_RASTER_W && py + 1 < PIP_RASTER_H {
                            let si = ((py + 1) * PIP_RASTER_W + (px + 1)) * 4;
                            buf[si..si + 4].copy_from_slice(&TUNING_SHADOW);
                        }
                        if px < PIP_RASTER_W && py < PIP_RASTER_H {
                            let di = (py * PIP_RASTER_W + px) * 4;
                            buf[di..di + 4].copy_from_slice(&TUNING_TEXT);
                        }
                    }
                }
            }
        }
        cx += 8 * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(w: usize, h: usize, rgba: [u8; 4]) -> (usize, usize, Vec<u8>) {
        let mut v = vec![0u8; w * h * 4];
        for px in v.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
        (w, h, v)
    }

    fn px_at(frame: &(usize, usize, Vec<u8>), x: usize, y: usize) -> [u8; 4] {
        let i = (y * frame.0 + x) * 4;
        [frame.2[i], frame.2[i + 1], frame.2[i + 2], frame.2[i + 3]]
    }

    #[test]
    fn composites_inset_and_border_in_all_four_corners() {
        let big = solid_frame(640, 480, [20, 40, 60, 0]); // alpha 0 like mpv rgb0
        let small = solid_frame(320, 240, [200, 80, 30, 0]);

        // Verify compact Small (136×102, ~60% width of Large) and Large (224×168) are exact 4:3.
        let (_, _, sw, sh) = pip_inset_rect(BadgeCorner::BottomRight, false);
        let (_, _, lw, lh) = pip_inset_rect(BadgeCorner::BottomRight, true);
        assert_eq!((sw, sh), (136, 102));
        assert_eq!((lw, lh), (224, 168));
        assert_eq!(sw * 3, sh * 4);
        assert_eq!(lw * 3, lh * 4);

        for corner in BadgeCorner::ALL {
            for large in [false, true] {
                let out = composite_pip_frame(Some(&big), Some(&small), *corner, large, None);
                assert_eq!((out.0, out.1), (640, 480));

                let (ix, iy, iw, ih) = pip_inset_rect(*corner, large);
                // Interior pixel matches small frame color with solid alpha 255.
                assert_eq!(px_at(&out, ix + iw / 2, iy + ih / 2), [200, 80, 30, 255]);
                // 1px inside inner border is silver-white.
                assert_eq!(px_at(&out, ix - 1, iy + 10), BORDER_WHITE);
                // Outer bevel pixel is dark.
                assert_eq!(px_at(&out, ix - 3, iy + 10), BORDER_DARK);
                // Center of screen far from inset preserves big frame color with alpha 255.
                assert_eq!(px_at(&out, 320, 240), [20, 40, 60, 255]);
            }
        }
    }

    #[test]
    fn scales_non_640x480_big_and_renders_tuning_slate_when_small_missing() {
        let big = solid_frame(256, 224, [15, 90, 45, 255]); // SNES-style retro frame
        let out = composite_pip_frame(Some(&big), None, BadgeCorner::BottomRight, false, Some("CH 42 MUSIC"));
        assert_eq!((out.0, out.1), (640, 480));
        // Background outside inset is scaled big frame.
        assert_eq!(px_at(&out, 100, 100), [15, 90, 45, 255]);
        // Center of PiP inset is dark Sony tuning blue.
        let (ix, iy, iw, ih) = pip_inset_rect(BadgeCorner::BottomRight, false);
        let center = px_at(&out, ix + iw / 2, iy + ih / 2);
        assert!(center == TUNING_BG_A || center == TUNING_BG_B);
    }

    #[test]
    fn corner_cycle_visits_all_four_and_wraps() {
        let mut c = BadgeCorner::BottomRight;
        c = next_pip_corner(c);
        assert_eq!(c, BadgeCorner::TopRight);
        c = next_pip_corner(c);
        assert_eq!(c, BadgeCorner::TopLeft);
        c = next_pip_corner(c);
        assert_eq!(c, BadgeCorner::BottomLeft);
        c = next_pip_corner(c);
        assert_eq!(c, BadgeCorner::BottomRight);

        // 8-step layout cycle visits all 4 normal corners, then all 4 large corners, then wraps.
        let mut state = (BadgeCorner::BottomRight, false);
        let expected = [
            (BadgeCorner::TopRight, false),
            (BadgeCorner::TopLeft, false),
            (BadgeCorner::BottomLeft, false),
            (BadgeCorner::BottomRight, true),
            (BadgeCorner::TopRight, true),
            (BadgeCorner::TopLeft, true),
            (BadgeCorner::BottomLeft, true),
            (BadgeCorner::BottomRight, false),
        ];
        for exp in expected {
            state = next_pip_layout(state.0, state.1);
            assert_eq!(state, exp);
        }
    }

    #[test]
    fn pip_audio_mix_crossfader_and_presets_behave_smoothly() {
        assert_eq!(pip_mix_gains(0.0), (1.0, 0.0));
        assert_eq!(pip_mix_gains(0.25), (1.0, 0.5));
        assert_eq!(pip_mix_gains(0.5), (1.0, 1.0));
        assert_eq!(pip_mix_gains(0.75), (0.5, 1.0));
        assert_eq!(pip_mix_gains(1.0), (0.0, 1.0));
        assert_eq!(next_pip_audio_preset(0.0).0, 0.5);
        assert_eq!(next_pip_audio_preset(0.5).0, 1.0);
        assert_eq!(next_pip_audio_preset(1.0).0, 0.0);
    }
}
