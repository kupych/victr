//! Cycle-accurate Ricoh RP2C02 PPU (Picture Processing Unit).
//!
//! Runs dot-by-dot (`341` dots × `262` scanlines) with full Loopy scrolling (`v`, `t`, `x`, `w`),
//! per-pixel Sprite 0 hit, 8-sprite scanline evaluation (`8×8` & `8×16`), MMC3 A12 scanline IRQ
//! clocking on dot 260, NMI timing, odd-frame dot-skip, and **raw 9-bit 2C02 DAC pixel output**
//! (`color_6bit | (emphasis_3bit << 6)`) ready for direct 12-phase NTSC composite synthesis!

use super::cart::{Cartridge, Mirroring};
use super::ntsc::{NES_H, NES_W};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct SpriteSlot {
    x: u8,
    attr: u8,
    tile_lo: u8,
    tile_hi: u8,
    is_sprite0: bool,
}

fn default_dac_pixels() -> Box<[u16; NES_W * NES_H]> {
    Box::new([0x0F; NES_W * NES_H])
}

fn default_line_backdrop() -> [u16; NES_H] {
    [0x0F; NES_H]
}

fn default_oam2() -> [u8; 32] {
    [0xFF; 32]
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    // Registers
    pub ctrl: u8,       // $2000
    pub mask: u8,       // $2001
    pub status: u8,     // $2002
    pub oam_addr: u8,   // $2003
    #[serde(default)]
    pub io_bus: u8,     // PPU open-bus I/O latch (decays after ~600ms)
    #[serde(default)]
    io_bus_decay: [u32; 8],
    #[serde(default)]
    suppress_vbl: bool,
    #[serde(default)]
    pub suppress_nmi: bool,
    /// Delayed rendering-enable state (2C02 `$2001` bits 3-4 take effect ~2 dots after write)
    #[serde(default)]
    render_mask_eff: u8,
    #[serde(default)]
    render_mask_pipe: [u8; 2],
    #[serde(default)]
    pending_v_delay: u8,
    #[serde(default)]
    pending_v_val: u16,

    // Loopy scroll registers
    v: u16,             // current VRAM address (15 bits)
    t: u16,             // temporary VRAM address (15 bits)
    fine_x: u8,         // fine X scroll (3 bits)
    write_latch: bool,  // first/second write toggle ($2005/$2006)
    read_buf: u8,       // $2007 buffered read

    // Internal memories
    nametable: Vec<u8>, // 4096 bytes (supports 4-screen mirroring directly)
    palette: [u8; 32],
    pub oam: Vec<u8>,   // 256 bytes

    // Background tile pipeline shift registers
    nt_byte: u8,
    at_byte: u8,
    bg_lo_latch: u8,
    bg_hi_latch: u8,
    bg_shifter_lo: u16,
    bg_shifter_hi: u16,
    at_shifter_lo: u16,
    at_shifter_hi: u16,

    // Active scanline sprites (cycle-accurate Secondary OAM + shift registers)
    spr_slots: [SpriteSlot; 8],
    spr_count: usize,
    #[serde(default = "default_oam2")]
    oam2: [u8; 32],
    #[serde(default)]
    oam_buf: u8,
    #[serde(default)]
    oam2_addr: u8,
    #[serde(default)]
    oam2_full: bool,
    #[serde(default)]
    eval_done: bool,
    #[serde(default)]
    eval_copy_rem: u8,
    #[serde(default)]
    eval_overflow_m: u8,
    #[serde(default)]
    eval_first_sprite: bool,
    #[serde(default)]
    sprite0_on_next_line: bool,
    #[serde(default)]
    sprite0_on_cur_line: bool,
    #[serde(default)]
    spr_x: [u8; 8],
    #[serde(default)]
    spr_attr: [u8; 8],
    #[serde(default)]
    spr_lo: [u8; 8],
    #[serde(default)]
    spr_hi: [u8; 8],
    #[serde(default)]
    spr_is0: [bool; 8],
    #[serde(default)]
    spr_counting: [bool; 8],

    // Timing
    pub scanline: i16,  // 0..=261 (261 = pre-render)
    pub dot: u16,       // 0..=340
    pub frame: u64,
    pub nmi_pending: bool,
    pub frame_complete: bool,
    pub odd_dot_skipped: bool,

    // Raw 9-bit RP2C02 DAC outputs (`color_6bit | (emphasis_3bit << 6)`)
    #[serde(skip, default = "default_dac_pixels")]
    pub dac_pixels: Box<[u16; NES_W * NES_H]>,
    #[serde(skip, default = "default_line_backdrop")]
    pub line_backdrop: [u16; NES_H],
}

impl Ppu {
    pub fn new() -> Self {
        Self {
            ctrl: 0,
            mask: 0,
            status: 0,
            oam_addr: 0,
            io_bus: 0,
            io_bus_decay: [0; 8],
            suppress_vbl: false,
            suppress_nmi: false,
            render_mask_eff: 0,
            render_mask_pipe: [0; 2],
            pending_v_delay: 0,
            pending_v_val: 0,
            v: 0,
            t: 0,
            fine_x: 0,
            write_latch: false,
            read_buf: 0,
            nametable: vec![0u8; 4096],
            palette: [0u8; 32],
            oam: vec![0u8; 256],
            nt_byte: 0,
            at_byte: 0,
            bg_lo_latch: 0,
            bg_hi_latch: 0,
            bg_shifter_lo: 0,
            bg_shifter_hi: 0,
            at_shifter_lo: 0,
            at_shifter_hi: 0,
            spr_slots: [SpriteSlot::default(); 8],
            spr_count: 0,
            oam2: [0xFF; 32],
            oam_buf: 0xFF,
            oam2_addr: 0,
            oam2_full: false,
            eval_done: false,
            eval_copy_rem: 0,
            eval_overflow_m: 0,
            eval_first_sprite: true,
            sprite0_on_next_line: false,
            sprite0_on_cur_line: false,
            spr_x: [0xFF; 8],
            spr_attr: [0; 8],
            spr_lo: [0; 8],
            spr_hi: [0; 8],
            spr_is0: [false; 8],
            spr_counting: [false; 8],
            scanline: 0,
            dot: 0,
            frame: 0,
            nmi_pending: false,
            frame_complete: false,
            odd_dot_skipped: false,
            dac_pixels: Box::new([0x0F; NES_W * NES_H]),
            line_backdrop: [0x0F; NES_H],
        }
    }

    pub fn reset(&mut self) {
        self.ctrl = 0;
        self.mask = 0;
        self.status = 0;
        self.write_latch = false;
        self.read_buf = 0;
        self.suppress_vbl = false;
        self.suppress_nmi = false;
        self.render_mask_eff = 0;
        self.render_mask_pipe = [0; 2];
        self.pending_v_delay = 0;
        self.scanline = 0;
        self.dot = 0;
        self.nmi_pending = false;
        self.frame_complete = false;
    }

    #[inline]
    fn rendering_enabled(&self) -> bool {
        (self.render_mask_eff & 0x18) != 0
    }

    #[inline]
    fn map_nametable(&self, addr: u16, mirroring: Mirroring) -> usize {
        let a = (addr & 0x0FFF) as usize;
        let table = a / 0x0400;
        let off = a & 0x03FF;
        let mapped = match mirroring {
            Mirroring::Horizontal => match table {
                0 | 1 => 0,
                _ => 1,
            },
            Mirroring::Vertical => match table {
                0 | 2 => 0,
                _ => 1,
            },
            Mirroring::SingleScreenLo => 0,
            Mirroring::SingleScreenHi => 1,
            Mirroring::FourScreen => table,
        };
        mapped * 0x0400 + off
    }

    #[inline]
    fn palette_index(addr: u16) -> usize {
        let mut idx = (addr & 0x1F) as usize;
        if matches!(idx, 0x10 | 0x14 | 0x18 | 0x1C) {
            idx -= 0x10;
        }
        idx
    }

    fn ppu_read(&mut self, cart: &mut Cartridge, addr: u16) -> u8 {
        let a = addr & 0x3FFF;
        match a {
            0x0000..=0x1FFF => cart.ppu_read(a),
            0x2000..=0x3EFF => {
                let idx = self.map_nametable(a, cart.mirroring);
                self.nametable[idx]
            }
            _ => {
                let idx = Self::palette_index(a);
                let val = self.palette[idx] & 0x3F;
                if (self.mask & 0x01) != 0 { val & 0x30 } else { val }
            }
        }
    }

    fn ppu_write(&mut self, cart: &mut Cartridge, addr: u16, val: u8) {
        let a = addr & 0x3FFF;
        match a {
            0x0000..=0x1FFF => cart.ppu_write(a, val),
            0x2000..=0x3EFF => {
                let idx = self.map_nametable(a, cart.mirroring);
                self.nametable[idx] = val;
            }
            _ => {
                let idx = Self::palette_index(a);
                self.palette[idx] = val & 0x3F;
            }
        }
    }

    #[inline]
    fn refresh_io_bus(&mut self, val: u8, mask: u8) {
        self.io_bus = (self.io_bus & !mask) | (val & mask);
        for bit in 0..8 {
            if (mask & (1 << bit)) != 0 {
                // ~600 ms decay ≈ 36 NTSC frames ≈ 3,200,000 dots
                self.io_bus_decay[bit] = 3_200_000;
            }
        }
    }

    pub fn cpu_read_reg(&mut self, cart: &mut Cartridge, reg: u16) -> u8 {
        match reg & 7 {
            2 => {
                // Reading $2002 on dot 0 of scanline 241 suppresses VBlank + NMI for this frame.
                // Reading on dot 1 or 2 returns VBlank=1 but suppresses NMI.
                if self.scanline == 241 && self.dot == 1 {
                    self.suppress_vbl = true;
                    self.suppress_nmi = true;
                } else if self.scanline == 241 && (self.dot == 2 || self.dot == 3) {
                    self.suppress_nmi = true;
                }
                let mut status_bits = self.status & 0xE0;
                // On pre-render dot 0 (self.dot == 1 after phi1 dot 0), VBlank latches at M2 rise
                // while sprite flags reflect M2 fall (~2 dots later, after dot 1 clears them).
                if self.scanline == 261 && self.dot == 1 {
                    status_bits &= !0x60;
                }
                let res = status_bits | (self.io_bus & 0x1F);
                self.refresh_io_bus(res, 0xE0);
                self.status &= !0x80; // clear VBlank flag
                self.write_latch = false;
                res
            }
            4 => {
                let v = if self.rendering_enabled() && (self.scanline < 240 || self.scanline == 261) {
                    self.oam_buf
                } else {
                    let mut raw = self.oam[self.oam_addr as usize];
                    if (self.oam_addr & 3) == 2 {
                        raw &= 0xE3; // Unimplemented sprite attribute bits 2-4 read as 0
                    }
                    raw
                };
                self.refresh_io_bus(v, 0xFF);
                v
            }
            7 => {
                let addr = self.v & 0x3FFF;
                let data = self.ppu_read(cart, addr);
                let res = if addr >= 0x3F00 {
                    // Palette reads are immediate (low 6 bits; upper 2 bits from PPU open bus).
                    // Read buffer gets underlying nametable byte.
                    let nt_idx = self.map_nametable(addr, cart.mirroring);
                    self.read_buf = self.nametable[nt_idx];
                    let out = (data & 0x3F) | (self.io_bus & 0xC0);
                    self.refresh_io_bus(out, 0x3F);
                    out
                } else {
                    let prev = self.read_buf;
                    self.read_buf = data;
                    self.refresh_io_bus(prev, 0xFF);
                    prev
                };
                if self.rendering_enabled() && (self.scanline < 240 || self.scanline == 261) {
                    // Hardware glitch: $2007 access during rendering clocks both coarse X and fine Y!
                    self.inc_coarse_x();
                    self.inc_y();
                } else {
                    self.v = self.v.wrapping_add(if (self.ctrl & 0x04) != 0 { 32 } else { 1 }) & 0x7FFF;
                }
                res
            }
            _ => self.io_bus,
        }
    }

    pub fn cpu_write_reg(&mut self, cart: &mut Cartridge, reg: u16, val: u8) {
        self.refresh_io_bus(val, 0xFF);
        match reg & 7 {
            0 => {
                let prev_nmi = (self.ctrl & 0x80) != 0;
                self.ctrl = val;
                let now_nmi = (self.ctrl & 0x80) != 0;
                if !prev_nmi && now_nmi && (self.status & 0x80) != 0 {
                    self.nmi_pending = true;
                }
                if !now_nmi && self.scanline == 241 && (self.dot == 2 || self.dot == 3) {
                    // Disabling NMI within 2 dots of VBlank start suppresses NMI on 2C02!
                    self.suppress_nmi = true;
                }
                self.t = (self.t & !0x0C00) | (((val as u16) & 0x03) << 10);
            }
            1 => {
                self.mask = val;
                // Delay rendering-enable bits by 2 dots to match 2C02 pipeline latency
                self.render_mask_pipe[1] = val & 0x18;
            }
            3 => {
                self.oam_addr = val;
            }
            4 => {
                if self.rendering_enabled() && (self.scanline < 240 || self.scanline == 261) {
                    // Hardware quirk: $2004 writes during rendering do not modify OAM,
                    // but glitchily increment the high 6 bits and zero the low 2 bits (`& 0xFC`)!
                    self.oam_addr = self.oam_addr.wrapping_add(4) & 0xFC;
                } else {
                    let stored = if (self.oam_addr & 3) == 2 { val & 0xE3 } else { val };
                    self.oam[self.oam_addr as usize] = stored;
                    self.oam_addr = self.oam_addr.wrapping_add(1);
                }
            }
            5 => {
                if !self.write_latch {
                    self.fine_x = val & 0x07;
                    self.t = (self.t & !0x001F) | ((val as u16) >> 3);
                    self.write_latch = true;
                } else {
                    self.t = (self.t & !0x73E0)
                        | (((val as u16) & 0x07) << 12)
                        | (((val as u16) & 0xF8) << 2);
                    self.write_latch = false;
                }
            }
            6 => {
                if !self.write_latch {
                    self.t = (self.t & 0x00FF) | (((val as u16) & 0x3F) << 8);
                    self.write_latch = true;
                } else {
                    self.t = (self.t & 0xFF00) | (val as u16);
                    // On real 2C02, t -> v copy happens ~3 dots after the 2nd $2006 write
                    // during rendering (or immediately during VBlank/forced blank).
                    if self.rendering_enabled() && (self.scanline < 240 || self.scanline == 261) {
                        self.pending_v_val = self.t;
                        self.pending_v_delay = 3;
                    } else {
                        self.v = self.t;
                    }
                    self.write_latch = false;
                }
            }
            7 => {
                let addr = self.v & 0x3FFF;
                self.ppu_write(cart, addr, val);
                if self.rendering_enabled() && (self.scanline < 240 || self.scanline == 261) {
                    self.inc_coarse_x();
                    self.inc_y();
                } else {
                    self.v = self.v.wrapping_add(if (self.ctrl & 0x04) != 0 { 32 } else { 1 }) & 0x7FFF;
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn inc_coarse_x(&mut self) {
        if (self.v & 0x001F) == 31 {
            self.v &= !0x001F;
            self.v ^= 0x0400;
        } else {
            self.v += 1;
        }
    }

    #[inline]
    fn inc_y(&mut self) {
        if (self.v & 0x7000) != 0x7000 {
            self.v += 0x1000;
        } else {
            self.v &= !0x7000;
            let mut y = (self.v & 0x03E0) >> 5;
            if y == 29 {
                y = 0;
                self.v ^= 0x0800;
            } else if y == 31 {
                y = 0;
            } else {
                y += 1;
            }
            self.v = (self.v & !0x03E0) | (y << 5);
        }
    }

    #[inline]
    fn copy_x(&mut self) {
        self.v = (self.v & !0x041F) | (self.t & 0x041F);
    }

    #[inline]
    fn copy_y(&mut self) {
        self.v = (self.v & !0x7BE0) | (self.t & 0x7BE0);
    }

    #[inline]
    fn load_bg_shifters(&mut self) {
        self.bg_shifter_lo = (self.bg_shifter_lo & 0xFF00) | (self.bg_lo_latch as u16);
        self.bg_shifter_hi = (self.bg_shifter_hi & 0xFF00) | (self.bg_hi_latch as u16);
        let at_lo = if (self.at_byte & 0x01) != 0 { 0xFF } else { 0x00 };
        let at_hi = if (self.at_byte & 0x02) != 0 { 0xFF } else { 0x00 };
        self.at_shifter_lo = (self.at_shifter_lo & 0xFF00) | at_lo;
        self.at_shifter_hi = (self.at_shifter_hi & 0xFF00) | at_hi;
    }

    #[inline]
    fn shift_bg(&mut self) {
        // Real 2C02 shifts BG registers whenever rendering is enabled (even if only sprites are on!).
        // Serial-in is 0 for low bitplane and 1 for high bitplane (tested by BGSerialIn!).
        self.bg_shifter_lo <<= 1;
        self.bg_shifter_hi = (self.bg_shifter_hi << 1) | 1;
        self.at_shifter_lo <<= 1;
        self.at_shifter_hi <<= 1;
    }

    fn sprite_pattern_addr(&self, y_byte: u8, tile: u8, attr: u8, sl: i16) -> Option<u16> {
        // Real 2C02 compares against the low 8 bits of the scanline counter (so pre-render 261 -> 5!).
        let eval_sl = (sl as u16 & 0xFF) as i16;
        let spr_h: i16 = if (self.ctrl & 0x20) != 0 { 16 } else { 8 };
        let diff = eval_sl - (y_byte as i16);
        if diff < 0 || diff >= spr_h {
            return None;
        }
        let flip_v = (attr & 0x80) != 0;
        let row = if flip_v { (spr_h - 1 - diff) as u16 } else { diff as u16 };
        let addr = if spr_h == 8 {
            let base = if (self.ctrl & 0x08) != 0 { 0x1000u16 } else { 0x0000u16 };
            base + (tile as u16) * 16 + (row & 7)
        } else {
            let base = ((tile & 1) as u16) * 0x1000;
            let tile_idx = (tile & 0xFE) as u16 + if row >= 8 { 1 } else { 0 };
            base + tile_idx * 16 + (row & 7)
        };
        Some(addr)
    }

    fn step_sprite_evaluation(&mut self, sl: i16, dot: u16) {
        if (1..=64).contains(&dot) {
            // Secondary OAM clear (dots 1..=64 on visible scanlines)
            if (dot & 1) == 1 {
                self.oam_buf = 0xFF;
            } else {
                self.oam2[((dot - 2) / 2) as usize] = 0xFF;
            }
            if dot == 64 {
                self.oam2_addr = 0;
                self.oam2_full = false;
                self.eval_done = false;
                self.eval_copy_rem = 0;
                self.eval_overflow_m = 0;
                self.eval_first_sprite = true;
                self.sprite0_on_next_line = false;
            }
        } else if (65..=256).contains(&dot) {
            if (dot & 1) == 1 {
                // Odd dot: read from primary OAM at current `oam_addr`
                let mut v = self.oam[self.oam_addr as usize];
                if (self.oam_addr & 3) == 2 {
                    v &= 0xE3;
                }
                self.oam_buf = v;
            } else {
                // Even dot: evaluate / write to secondary OAM
                if !self.eval_done {
                    if !self.oam2_full {
                        self.oam2[(self.oam2_addr & 31) as usize] = self.oam_buf;
                        if self.eval_copy_rem > 0 {
                            self.oam2_addr = self.oam2_addr.wrapping_add(1);
                            self.eval_copy_rem -= 1;
                            if self.eval_copy_rem == 0 {
                                // Hardware misaligned-OAM quirk on byte 3 (X): if X is NOT in range
                                // of scanline, oam_addr advances by +1 and clears low 2 bits (& 0xFC)!
                                let spr_h: i16 = if (self.ctrl & 0x20) != 0 { 16 } else { 8 };
                                let diff = sl - (self.oam_buf as i16);
                                let in_range = diff >= 0 && diff < spr_h;
                                let prev_n = self.oam_addr >> 2;
                                self.oam_addr = if in_range {
                                    self.oam_addr.wrapping_add(1)
                                } else {
                                    self.oam_addr.wrapping_add(1) & 0xFC
                                };
                                if (self.oam_addr >> 2) < prev_n {
                                    self.eval_done = true;
                                }
                            } else {
                                self.oam_addr = self.oam_addr.wrapping_add(1);
                            }
                            if self.oam2_addr >= 32 {
                                self.oam2_addr = 0;
                                self.oam2_full = true;
                            }
                        } else {
                            let spr_h: i16 = if (self.ctrl & 0x20) != 0 { 16 } else { 8 };
                            let diff = sl - (self.oam_buf as i16);
                            let was_first = self.eval_first_sprite;
                            self.eval_first_sprite = false;
                            if diff >= 0 && diff < spr_h {
                                // First sprite evaluated becomes Sprite 0 (ArbitrarySpriteZero!)
                                if was_first {
                                    self.sprite0_on_next_line = true;
                                }
                                self.oam2_addr = self.oam2_addr.wrapping_add(1);
                                self.oam_addr = self.oam_addr.wrapping_add(1);
                                self.eval_copy_rem = 3;
                            } else {
                                if (self.oam_addr >> 2) == 63 {
                                    self.eval_done = true;
                                }
                                // Real 2C02 clears low 2 bits on out-of-range Y (`(oam_addr + 4) & 0xFC`)
                                self.oam_addr = self.oam_addr.wrapping_add(4) & 0xFC;
                            }
                        }
                    } else {
                        // Overflow evaluation with authentic 2C02 diagonal `n+1, m+1` bug
                        if self.eval_overflow_m > 0 {
                            self.eval_overflow_m -= 1;
                            self.oam_addr = self.oam_addr.wrapping_add(1);
                            if (self.oam_addr & 0xFC) == 0 && self.eval_overflow_m == 0 {
                                self.eval_done = true;
                            }
                        } else {
                            let spr_h: i16 = if (self.ctrl & 0x20) != 0 { 16 } else { 8 };
                            let diff = sl - (self.oam_buf as i16);
                            if diff >= 0 && diff < spr_h {
                                self.status |= 0x20;
                                self.eval_overflow_m = 3;
                                self.oam_addr = self.oam_addr.wrapping_add(1);
                            } else {
                                if (self.oam_addr >> 2) == 63 {
                                    self.eval_done = true;
                                }
                                let n = ((self.oam_addr >> 2).wrapping_add(1)) & 63;
                                let m = ((self.oam_addr & 3).wrapping_add(1)) & 3;
                                self.oam_addr = (n << 2) | m;
                            }
                        }
                    }
                } else {
                    self.oam_addr = self.oam_addr.wrapping_add(4) & 0xFC;
                }
            }
        }
    }

    fn step_sprite_fetch(&mut self, cart: &mut Cartridge, sl: i16, dot: u16) {
        let slot = ((dot - 257) / 8) as usize;
        let phase = (dot - 257) & 7;
        if dot == 257 {
            self.sprite0_on_cur_line = self.sprite0_on_next_line;
            self.oam2_addr = 0;
        }
        let idx = (self.oam2_addr & 31) as usize;
        match phase {
            0 => {
                self.oam_buf = self.oam2[idx];
                self.spr_slots[slot].tile_lo = self.oam_buf; // stash fetched Y for phase 5/7
                if !self.oam2_full {
                    self.oam2_addr = self.oam2_addr.wrapping_add(1) & 31;
                    if self.oam2_addr == 0 {
                        self.oam2_full = true;
                    }
                }
            }
            1 => {
                self.oam_buf = self.oam2[idx];
                self.spr_slots[slot].tile_hi = self.oam_buf; // stash fetched tile for phase 5/7
                if !self.oam2_full {
                    self.oam2_addr = self.oam2_addr.wrapping_add(1) & 31;
                    if self.oam2_addr == 0 {
                        self.oam2_full = true;
                    }
                }
            }
            2 => {
                let attr = self.oam2[idx] & 0xE3;
                self.oam_buf = attr;
                self.spr_attr[slot] = attr;
                self.spr_is0[slot] = slot == 0 && self.sprite0_on_cur_line;
                if !self.oam2_full {
                    self.oam2_addr = self.oam2_addr.wrapping_add(1) & 31;
                    if self.oam2_addr == 0 {
                        self.oam2_full = true;
                    }
                }
            }
            3 => {
                let x = self.oam2[idx];
                self.oam_buf = x;
                self.spr_x[slot] = x;
                if !self.oam2_full {
                    self.oam2_addr = self.oam2_addr.wrapping_add(1) & 31;
                    if self.oam2_addr == 0 {
                        self.oam2_full = true;
                    }
                }
            }
            4..=7 => {
                // Phases 4..7 hold the last X byte on oam_buf
                self.oam_buf = if self.oam2_full {
                    self.oam2[idx]
                } else {
                    self.oam2[self.oam2_addr.wrapping_sub(1) as usize & 31]
                };
                if phase == 5 || phase == 7 {
                    let y = self.spr_slots[slot].tile_lo;
                    let tile = self.spr_slots[slot].tile_hi;
                    let attr = self.spr_attr[slot];
                    let flip_h = (attr & 0x40) != 0;
                    if let Some(addr) = self.sprite_pattern_addr(y, tile, attr, sl) {
                        let mut b = cart.ppu_read(if phase == 5 { addr } else { addr + 8 });
                        if flip_h {
                            b = b.reverse_bits();
                        }
                        if phase == 5 {
                            self.spr_lo[slot] = b;
                        } else {
                            self.spr_hi[slot] = b;
                        }
                    } else {
                        let dummy_base = if (self.ctrl & 0x08) != 0 { 0x1000u16 } else { 0x0000u16 };
                        let _ = cart.ppu_read(dummy_base | 0x0FF0 | if phase == 5 { 0 } else { 8 });
                        if phase == 5 {
                            self.spr_lo[slot] = 0;
                        } else {
                            self.spr_hi[slot] = 0;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn make_dac9(&self, raw_color: u8) -> u16 {
        let mut c = raw_color & 0x3F;
        if (self.mask & 0x01) != 0 {
            c &= 0x30; // Grayscale bit
        }
        let emph = ((self.mask >> 5) & 0x07) as u16;
        (c as u16) | (emph << 6)
    }

    pub fn nmi_output(&self) -> bool {
        (self.ctrl & 0x80) != 0 && (self.status & 0x80) != 0
    }

    /// Advances the PPU by 1 dot (`5.369318 MHz`, 3 dots per CPU cycle).
    pub fn tick(&mut self, cart: &mut Cartridge) {
        // Advance delayed $2001 rendering-enable pipeline & $2006 v-copy delay
        self.render_mask_eff = self.render_mask_pipe[0];
        self.render_mask_pipe[0] = self.render_mask_pipe[1];
        self.render_mask_pipe[1] = self.mask & 0x18;
        if self.pending_v_delay > 0 {
            self.pending_v_delay -= 1;
            if self.pending_v_delay == 0 {
                self.v = self.pending_v_val;
            }
        }

        // Decay PPU I/O open bus bits (~600ms lifetime)
        if self.io_bus != 0 && (self.dot & 63) == 0 {
            for bit in 0..8 {
                if self.io_bus_decay[bit] > 64 {
                    self.io_bus_decay[bit] -= 64;
                } else {
                    self.io_bus_decay[bit] = 0;
                    self.io_bus &= !(1 << bit);
                }
            }
        }
        let sl = self.scanline;
        let dot = self.dot;
        let rendering = self.rendering_enabled();

        if sl < 240 || sl == 261 {
            // Clear VBlank / Sprite 0 / Overflow at pre-render dot 1
            if sl == 261 && dot == 1 {
                self.status &= !0xE0;
                self.nmi_pending = false;
                self.suppress_vbl = false;
            }

            // Record per-scanline universal backdrop color for authentic overscan borders
            if sl >= 0 && sl < 240 && dot == 1 {
                self.line_backdrop[sl as usize] = self.make_dac9(self.palette[0]);
            }

            // Emit visible pixel (dot 1..=256 on scanlines 0..240)
            if sl >= 0 && sl < 240 && (1..=256).contains(&dot) {
                let x = (dot - 1) as usize;
                let mut bg_pix = 0u8;
                let mut bg_pal = 0u8;
                if (self.render_mask_eff & 0x08) != 0 && (x >= 8 || (self.mask & 0x02) != 0) {
                    let bit = 0x8000u16 >> self.fine_x;
                    let p0 = if (self.bg_shifter_lo & bit) != 0 { 1 } else { 0 };
                    let p1 = if (self.bg_shifter_hi & bit) != 0 { 2 } else { 0 };
                    bg_pix = p0 | p1;
                    let a0 = if (self.at_shifter_lo & bit) != 0 { 1 } else { 0 };
                    let a1 = if (self.at_shifter_hi & bit) != 0 { 2 } else { 0 };
                    bg_pal = a0 | a1;
                }

                let mut spr_pix = 0u8;
                let mut spr_pal = 0u8;
                let mut spr_behind = false;
                let mut spr_is0 = false;
                if (self.render_mask_eff & 0x10) != 0 && (x >= 8 || (self.mask & 0x04) != 0) {
                    for s_idx in 0..8 {
                        if !self.spr_counting[s_idx] {
                            let p0 = (self.spr_lo[s_idx] >> 7) & 1;
                            let p1 = ((self.spr_hi[s_idx] >> 7) & 1) << 1;
                            let pix = p0 | p1;
                            if pix != 0 {
                                spr_pix = pix;
                                spr_pal = (self.spr_attr[s_idx] & 0x03) + 4;
                                spr_behind = (self.spr_attr[s_idx] & 0x20) != 0;
                                spr_is0 = self.spr_is0[s_idx];
                                break;
                            }
                        }
                    }
                }

                // Exact Sprite 0 hit detection (never at x == 255)
                if spr_is0 && bg_pix != 0 && spr_pix != 0 && x < 255 {
                    self.status |= 0x40;
                }

                // Real 2C02: sprite X counters ALWAYS decrement while `counting` (even if rendering
                // is disabled!), transitioning to halted (`!counting`) at 0; shifters ONLY shift when
                // rendering is enabled and halted!
                for s_idx in 0..8 {
                    if self.spr_counting[s_idx] {
                        if self.spr_x[s_idx] > 0 {
                            self.spr_x[s_idx] -= 1;
                        }
                        if self.spr_x[s_idx] == 0 {
                            self.spr_counting[s_idx] = false;
                        }
                    } else if rendering {
                        self.spr_lo[s_idx] <<= 1;
                        self.spr_hi[s_idx] <<= 1;
                    }
                }

                let raw_color = if !rendering {
                    // When rendering is disabled and `v` points into palette RAM ($3F00-$3FFF),
                    // the 2C02 outputs that palette color directly (classic hardware quirk!).
                    let v_addr = self.v & 0x3FFF;
                    if v_addr >= 0x3F00 {
                        self.palette[Self::palette_index(v_addr)]
                    } else {
                        self.palette[0]
                    }
                } else {
                    match (bg_pix, spr_pix) {
                        (0, 0) => self.palette[0],
                        (0, sp) => self.palette[(spr_pal as usize) * 4 + sp as usize],
                        (bp, 0) => self.palette[(bg_pal as usize) * 4 + bp as usize],
                        (bp, sp) => {
                            if !spr_behind {
                                self.palette[(spr_pal as usize) * 4 + sp as usize]
                            } else {
                                self.palette[(bg_pal as usize) * 4 + bp as usize]
                            }
                        }
                    }
                };
                self.dac_pixels[(sl as usize) * NES_W + x] = self.make_dac9(raw_color);
            }

            // Background shift registers shift on dots 2..=257 and 322..=337 when rendering
            if rendering && ((2..=257).contains(&dot) || (322..=337).contains(&dot)) {
                self.shift_bg();
            }

            // Background tile fetches (dots 1..=256 and 321..=336)
            if rendering && ((1..=256).contains(&dot) || (321..=336).contains(&dot)) {
                match dot & 7 {
                    1 => {
                        let nt_addr = 0x2000 | (self.v & 0x0FFF);
                        self.nt_byte = self.ppu_read(cart, nt_addr);
                    }
                    3 => {
                        let at_addr = 0x23C0
                            | (self.v & 0x0C00)
                            | ((self.v >> 4) & 0x38)
                            | ((self.v >> 2) & 0x07);
                        let mut at = self.ppu_read(cart, at_addr);
                        if (self.v & 0x0040) != 0 {
                            at >>= 4;
                        }
                        if (self.v & 0x0002) != 0 {
                            at >>= 2;
                        }
                        self.at_byte = at & 0x03;
                    }
                    5 => {
                        let base = if (self.ctrl & 0x10) != 0 { 0x1000u16 } else { 0x0000u16 };
                        let fine_y = (self.v >> 12) & 7;
                        self.bg_lo_latch = cart.ppu_read(base + (self.nt_byte as u16) * 16 + fine_y);
                    }
                    7 => {
                        let base = if (self.ctrl & 0x10) != 0 { 0x1000u16 } else { 0x0000u16 };
                        let fine_y = (self.v >> 12) & 7;
                        self.bg_hi_latch = cart.ppu_read(base + (self.nt_byte as u16) * 16 + fine_y + 8);
                    }
                    0 => {
                        self.inc_coarse_x();
                        self.load_bg_shifters();
                    }
                    _ => {}
                }
            }

            if rendering {
                if sl < 240 && (1..=256).contains(&dot) {
                    self.step_sprite_evaluation(sl, dot);
                }
                if (257..=320).contains(&dot) {
                    // Real 2C02 continuously resets OAMADDR to 0 during sprite tile fetches!
                    self.oam_addr = 0;
                    self.step_sprite_fetch(cart, sl, dot);
                } else if (321..=340).contains(&dot) {
                    self.oam_buf = self.oam2[(self.oam2_addr & 31) as usize];
                }
                if dot == 256 {
                    self.inc_y();
                    // Real 2C02 clears the "OAM2 Overflowed" (frozen increment) flag on dot 256
                    // (and dots 64 & 340) ONLY when rendering is enabled!
                    self.oam2_full = false;
                } else if dot == 257 {
                    self.copy_x();
                } else if dot == 339 {
                    // On dot 339 (when rendering is enabled), arm sprite X counters for next scanline!
                    for s_idx in 0..8 {
                        self.spr_counting[s_idx] = self.spr_x[s_idx] > 0;
                    }
                } else if dot == 340 {
                    self.oam2_full = false;
                } else if dot == 260 {
                    // MMC3 A12 rising-edge scanline IRQ clock
                    cart.clock_scanline_irq();
                } else if sl == 261 && (280..=304).contains(&dot) {
                    self.copy_y();
                }
            }
        } else if sl == 241 && dot == 1 {
            // Enter VBlank & trigger NMI unless suppressed by a dot-0 $2002 read!
            if !self.suppress_vbl {
                self.status |= 0x80;
                if (self.ctrl & 0x80) != 0 {
                    self.nmi_pending = true;
                }
            }
            self.suppress_vbl = false;
        }

        // Advance dot & scanline (with authentic odd-frame dot-skip at pre-render dot 339!)
        if sl == 261 && dot == 339 && rendering && (self.frame & 1) == 1 {
            self.dot = 0;
            self.scanline = 0;
            self.frame = self.frame.wrapping_add(1);
            self.odd_dot_skipped = true;
            self.frame_complete = true;
            return;
        }

        self.dot += 1;
        if self.dot >= 341 {
            self.dot = 0;
            self.scanline += 1;
            if self.scanline >= 262 {
                self.scanline = 0;
                self.frame = self.frame.wrapping_add(1);
                self.odd_dot_skipped = false;
                self.frame_complete = true;
            }
        }
    }
}
