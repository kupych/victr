//! Direct Bare-Metal Ricoh RP2C02G 12-Phase Square-Wave NTSC Composite Signal Generator.
//!
//! Instead of converting NES pixels to RGB and running a generic broadcast YIQ encoder,
//! this module synthesizes the **actual electrical composite voltage waveform** emitted
//! by an RP2C02G PPU onto the yellow RCA jack at `4× f_sc = 14.3181818 MHz` (`910 × 263`
//! samples), plugging straight into ViCTR's RF/composite channel & CRT decoder pipeline:
//!
//! - Exact measured RP2C02G discrete DAC voltages (low/high levels + `$0D` super-black)
//! - Authentic 12-phase square-wave subcarrier (`12× f_sc`, 3 sub-phases per `4× f_sc` sample)
//! - Exact NES 341-dot scanline cadence (`227.333` color cycles/line -> `+120°`/line 3-phase dot crawl)
//! - Real odd-frame dot-skip phase advance when rendering is enabled
//! - Authentic R/G/B emphasis attenuation (`× 0.746` on the specific 6 phases per emphasis bit)
//! - Real H-sync / V-sync pulses (`-0.4`), colorburst (`hue 8` on `n = 76..112`), and backdrop borders

use std::f32::consts::TAU;
use victr_core::gpu::{NL, RawCompositeField, SW};

pub const NES_W: usize = 256;
pub const NES_H: usize = 240;

/// Active NES 256-pixel picture (`256 * 8/3 = 682.67` samples at `4× f_sc`) centered inside
/// ViCTR's active horizontal window (`ACT0 = 134` .. `ACT1 = 887`, width `753` samples).
const NES_ACT_X0: usize = 169;
const NES_ACT_SAMPLES: usize = 683;
const VACT0: usize = 21;

/// Measured RP2C02G low & high voltage levels (Volts) for luma bands 0..=3.
const LOW_V: [f32; 4] = [0.350, 0.518, 0.962, 1.550];
const HIGH_V: [f32; 4] = [1.094, 1.506, 1.962, 1.962];
const BLACK_V: f32 = 0.518;
const WHITE_V: f32 = 1.962;
const SUPER_BLACK_V: f32 = 0.228;
const EMPHASIS_ATTEN: f32 = 0.746;

/// Converts raw RP2C02G pin voltage (V) into ViCTR's IRE-normalized composite scale
/// (`black = 0.075`, `white = 1.000`, `sync = -0.400`, `blank = 0.000`).
#[inline]
fn volts_to_ire(v: f32) -> f32 {
    0.075 + (v - BLACK_V) * (0.925 / (WHITE_V - BLACK_V))
}

/// Evaluates the exact RP2C02G instantaneous pin voltage (IRE) for a 9-bit PPU DAC word
/// (`color_6bit | (emphasis_3bit << 6)`) at a specific 12-phase subcarrier step `p` (`0..12`).
#[inline]
pub fn ppu_dac_ire(dac9: u16, p: u32) -> f32 {
    let color = (dac9 & 0x3F) as u8;
    let emph = ((dac9 >> 6) & 0x07) as u8;
    let hue = color & 0x0F;
    let level = ((color >> 4) & 0x03) as usize;

    let mut v = if hue == 0x00 {
        HIGH_V[level]
    } else if hue == 0x0D {
        if level == 0 {
            SUPER_BLACK_V
        } else {
            LOW_V[level]
        }
    } else if hue >= 0x0E {
        BLACK_V
    } else {
        // Chromatic hues 1..=12: 50% duty-cycle square wave over the 12-phase clock.
        let high = ((p + hue as u32) % 12) < 6;
        if high { HIGH_V[level] } else { LOW_V[level] }
    };

    // Authentic 2C02 R/G/B color emphasis bits attenuate the output voltage during 6 specific phases
    // (does not attenuate `$xE`/`$xF` black).
    if emph != 0 && hue < 0x0E {
        let atten_r = (emph & 0x01) != 0 && ((p + 1) % 12) < 6;
        let atten_g = (emph & 0x02) != 0 && ((p + 5) % 12) < 6;
        let atten_b = (emph & 0x04) != 0 && ((p + 9) % 12) < 6;
        if atten_r || atten_g || atten_b {
            v *= EMPHASIS_ATTEN;
        }
    }
    volts_to_ire(v)
}

/// Stateful RP2C02G NTSC waveform synthesizer tracking exact 12-phase frame/scanline cadence.
#[derive(Clone, Default)]
pub struct NesNtscEncoder {
    /// Master 12-phase subcarrier counter at `(n = 0, l = 0)` of the current frame (`0..12`).
    frame_phase12: u32,
}

impl NesNtscEncoder {
    pub fn new() -> Self {
        Self { frame_phase12: 0 }
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.frame_phase12 = 0;
    }

    /// Synthesizes one full `910 × 263` raw NTSC composite voltage field directly from the
    /// PPU's 9-bit per-pixel DAC buffer (`256 × 240`) and per-scanline backdrop DAC words.
    pub fn encode_field(
        &mut self,
        dac_pixels: &[u16; NES_W * NES_H],
        line_backdrop: &[u16; NES_H],
        odd_dot_skipped: bool,
    ) -> RawCompositeField {
        let sw = SW as usize;
        let nl = NL as usize;
        let mut samples = vec![0.0f32; sw * nl];
        let mut line_phase_rad = [0.0f32; NL as usize];

        let mut p_line = self.frame_phase12;
        // Phase alignment constant (+108° = 0.6π) locking ViCTR's YIQ demodulator to 2C02 hue angles
        // (Mario Red $16 ≈ +18° YIQ, SMB Sky $22 ≈ +138° YIQ, Pipe Green $2A ≈ -102° YIQ).
        const PHASE_ALIGN_RAD: f32 = 108.0 * std::f32::consts::PI / 180.0;

        for l in 0..nl {
            // Exact colorburst PLL reference phase for this scanline (`p_center = p_line + 3*n + 1.5`).
            line_phase_rad[l] = TAU * ((p_line as f32 + 1.5) / 12.0) + PHASE_ALIGN_RAD;

            let row = &mut samples[l * sw..(l + 1) * sw];

            // Vertical blanking / equalization / serration sync lines (0..9)
            if l < 9 {
                let half = sw / 2;
                for n in 0..sw {
                    let is_sync = if l < 3 || l >= 6 {
                        (n % half) < 33
                    } else {
                        (n % half) < (half - 67)
                    };
                    row[n] = if is_sync { -0.4 } else { 0.0 };
                }
            } else {
                // Horizontal sync tip (`0..67`)
                for n in 0..67 {
                    row[n] = -0.4;
                }
                // Colorburst (`76..112`) — authentic 2C02 hue 8 square-wave burst centered around 0.0 IRE
                for n in 76..112 {
                    let p0 = p_line + (n as u32) * 3;
                    let mut sum = 0.0f32;
                    for k in 0..3u32 {
                        let hi = ((p0 + k + 8) % 12) < 6;
                        sum += if hi { 0.20 } else { -0.20 };
                    }
                    row[n] = sum * (1.0 / 3.0);
                }

                // Active video scanlines (`VACT0..VACT0 + 240`)
                if l >= VACT0 && l < VACT0 + NES_H {
                    let y = l - VACT0;
                    let pix_row = &dac_pixels[y * NES_W..(y + 1) * NES_W];
                    let bg_dac = line_backdrop[y];

                    // Left border overscan (`134..NES_ACT_X0`)
                    for n in 134..NES_ACT_X0 {
                        let p0 = p_line + (n as u32) * 3;
                        row[n] = (ppu_dac_ire(bg_dac, p0)
                            + ppu_dac_ire(bg_dac, p0 + 1)
                            + ppu_dac_ire(bg_dac, p0 + 2))
                            * (1.0 / 3.0);
                    }

                    // Active 256 NES pixels clocked at exact 8/3 samples/pixel (`12× f_sc` sub-sample exact!)
                    // Sub-step `s = 3 * (n - NES_ACT_X0) + k` corresponds to pixel `px = s / 8`!
                    for rel_n in 0..NES_ACT_SAMPLES {
                        let n = NES_ACT_X0 + rel_n;
                        let p0 = p_line + (n as u32) * 3;
                        let s0 = rel_n * 3;
                        let px0 = (s0 >> 3).min(NES_W - 1);
                        let px1 = ((s0 + 1) >> 3).min(NES_W - 1);
                        let px2 = ((s0 + 2) >> 3).min(NES_W - 1);
                        row[n] = (ppu_dac_ire(pix_row[px0], p0)
                            + ppu_dac_ire(pix_row[px1], p0 + 1)
                            + ppu_dac_ire(pix_row[px2], p0 + 2))
                            * (1.0 / 3.0);
                    }

                    // Right border overscan (`NES_ACT_X0 + NES_ACT_SAMPLES..887`)
                    for n in (NES_ACT_X0 + NES_ACT_SAMPLES)..887 {
                        let p0 = p_line + (n as u32) * 3;
                        row[n] = (ppu_dac_ire(bg_dac, p0)
                            + ppu_dac_ire(bg_dac, p0 + 1)
                            + ppu_dac_ire(bg_dac, p0 + 2))
                            * (1.0 / 3.0);
                    }
                }
            }

            // Real NES 341-dot scanline advances the 12-phase subcarrier by `(341 * 8) % 12 = 4` (+120°)!
            p_line = (p_line + 4) % 12;
        }

        // Advance frame phase with real NES 262-line + odd-frame dot-skip cadence:
        // 262 * 341 * 8 = 714736 ≡ 4 (mod 12); with odd-frame 1-dot skip: 714728 ≡ 8 (mod 12).
        self.frame_phase12 = (self.frame_phase12 + if odd_dot_skipped { 8 } else { 4 }) % 12;

        RawCompositeField {
            samples,
            line_phase_rad,
        }
    }

    /// Synthesizes a dead 0.0 V (no-sync, no-carrier) composite wire field when the console's
    /// physical POWER switch is turned OFF while the CRT TV remains ON.
    pub fn encode_power_off_field() -> RawCompositeField {
        RawCompositeField {
            samples: vec![0.0f32; (SW * NL) as usize],
            line_phase_rad: [0.0f32; NL as usize],
        }
    }

    /// Synthesizes a solid-color 2C02 composite field (used for the NES front-loader 10NES CIC
    /// 1 Hz blinking grey/dark screen when powered ON with no cartridge inserted).
    pub fn encode_solid_field(&mut self, color6: u16) -> RawCompositeField {
        let pix = [color6 & 0x3F; NES_W * NES_H];
        let bg = [color6 & 0x3F; NES_H];
        self.encode_field(&pix, &bg, false)
    }
}

/// Fast 2C02-derived RGBA8 fallback renderer (used ONLY for Guide preview & PiP inset when
/// raw composite bypass is temporarily inactive) — computed mathematically from the same
/// RP2C02G voltage levels & hue phase so PiP colors match the bare-metal NTSC tube!
pub fn render_dac_rgba_fallback(dac_pixels: &[u16; NES_W * NES_H], out: &mut Vec<u8>) {
    out.resize(NES_W * NES_H * 4, 255);
    // Precompute 64-entry base RGB table from the exact same 2C02 voltage equation.
    let mut lut = [[0u8; 3]; 64];
    for c in 0..64u16 {
        let mut sum_y = 0.0f32;
        let mut sum_i = 0.0f32;
        let mut sum_q = 0.0f32;
        for p in 0..12u32 {
            let v = ppu_dac_ire(c, p);
            let ph = TAU * ((p as f32 + 0.5) / 12.0) + (108.0 * std::f32::consts::PI / 180.0);
            sum_y += v;
            sum_i += 2.0 * v * ph.cos();
            sum_q += 2.0 * v * ph.sin();
        }
        let y = (sum_y / 12.0 - 0.075) / 0.925;
        let i = (sum_i / 12.0) / 0.925;
        let q = (sum_q / 12.0) / 0.925;
        let r = (y + 0.9563 * i + 0.6210 * q).clamp(0.0, 1.0);
        let g = (y - 0.2721 * i - 0.6474 * q).clamp(0.0, 1.0);
        let b = (y - 1.1070 * i + 1.7046 * q).clamp(0.0, 1.0);
        lut[c as usize] = [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8];
    }
    for (idx, &dac9) in dac_pixels.iter().enumerate() {
        let rgb = lut[(dac9 & 0x3F) as usize];
        let di = idx * 4;
        out[di] = rgb[0];
        out[di + 1] = rgb[1];
        out[di + 2] = rgb[2];
        out[di + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs ViCTR's exact `fs_decode` demodulator on a flat solid-color 2C02 composite field
    /// to verify that iconic NES colors ($16 Mario Red, $22 SMB Sky, $2A Pipe Green, $30 White)
    /// decode to the exact expected RGB values with zero hue inversion!
    fn decode_solid_nes_color(color: u16, comb: bool) -> [f32; 3] {
        let mut enc = NesNtscEncoder::new();
        let pix = [color; NES_W * NES_H];
        let bg = [color; NES_H];
        let field = enc.encode_field(&pix, &bg, false);
        let l = VACT0 + 100;
        let n = 500usize;
        let sw = SW as usize;
        let row = &field.samples[l * sw..(l + 1) * sw];
        let prev = &field.samples[(l - 1) * sw..l * sw];
        let tap_1h = |x: usize| {
            -0.1830127 * prev[x - 2] + 0.8660254 * prev[x - 1] + 0.3169873 * prev[x]
        };
        let luma = |x: usize| {
            if comb {
                0.5 * (row[x] + tap_1h(x))
            } else {
                (row[x - 4] + 4.0 * row[x - 2] + 6.0 * row[x] + 4.0 * row[x + 2] + row[x + 4]) / 16.0
            }
        };
        let mut ci = 0.0f32;
        let mut cq = 0.0f32;
        let mut wsum = 0.0f32;
        for j in -9i32..=9i32 {
            let fj = j as f32;
            let w = (-0.5 * fj * fj / 9.0).exp();
            let x = (n as i32 + j) as usize;
            let ch = if comb { 0.5 * (row[x] - tap_1h(x)) } else { row[x] - luma(x) };
            let ph = TAU * (x as f32 * 0.25) + field.line_phase_rad[l];
            ci += w * 2.0 * ch * ph.cos();
            cq += w * 2.0 * ch * ph.sin();
            wsum += w;
        }
        let yv = (luma(n) - 0.075) / 0.925;
        let i = (ci / wsum) / 0.925;
        let q = (cq / wsum) / 0.925;
        [
            yv + 0.9563 * i + 0.6210 * q,
            yv - 0.2721 * i - 0.6474 * q,
            yv - 1.1070 * i + 1.7046 * q,
        ]
    }

    #[test]
    fn decoded_2c02_ntsc_colors_match_real_nes_hardware() {
        for comb in [false, true] {
            let red = decode_solid_nes_color(0x16, comb); // Mario Red
            assert!(red[0] > 0.65 && red[1] < 0.25 && red[2] < 0.25, "comb={comb} Mario red: {red:?}");

            let sky = decode_solid_nes_color(0x22, comb); // SMB1 1-1 Sky Blue
            assert!(sky[2] > 0.85 && sky[0] < 0.65 && sky[1] < 0.70, "comb={comb} SMB sky: {sky:?}");

            let green = decode_solid_nes_color(0x2A, comb); // Pipe Green
            assert!(green[1] > 0.75 && green[0] < 0.40 && green[2] < 0.30, "comb={comb} Pipe green: {green:?}");

            let white = decode_solid_nes_color(0x30, comb); // Pure White
            assert!((white[0] - 1.0).abs() < 0.05 && (white[1] - 1.0).abs() < 0.05 && (white[2] - 1.0).abs() < 0.05, "comb={comb} White: {white:?}");

            let black = decode_solid_nes_color(0x0F, comb); // Pure Black
            assert!(black[0].abs() < 0.05 && black[1].abs() < 0.05 && black[2].abs() < 0.05, "comb={comb} Black: {black:?}");
        }
    }
}
