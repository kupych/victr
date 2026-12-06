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

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    // Registers
    pub ctrl: u8,       // $2000
    pub mask: u8,       // $2001
    pub status: u8,     // $2002
    pub oam_addr: u8,   // $2003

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

    // Active scanline sprites (up to 8 per scanline)
    spr_slots: [SpriteSlot; 8],
    spr_count: usize,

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
        self.scanline = 0;
        self.dot = 0;
        self.nmi_pending = false;
        self.frame_complete = false;
    }

    #[inline]
    fn rendering_enabled(&self) -> bool {
        (self.mask & 0x18) != 0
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

    pub fn cpu_read_reg(&mut self, cart: &mut Cartridge, reg: u16) -> u8 {
        match reg & 7 {
            2 => {
                let res = (self.status & 0xE0) | (self.read_buf & 0x1F);
                self.status &= !0x80; // clear VBlank flag
                self.write_latch = false;
                res
            }
            4 => self.oam[self.oam_addr as usize],
            7 => {
                let addr = self.v & 0x3FFF;
                let data = self.ppu_read(cart, addr);
                let res = if addr >= 0x3F00 {
                    // Palette reads are immediate; read buffer gets underlying nametable byte
                    let nt_idx = self.map_nametable(addr, cart.mirroring);
                    self.read_buf = self.nametable[nt_idx];
                    data
                } else {
                    let prev = self.read_buf;
                    self.read_buf = data;
                    prev
                };
                self.v = self.v.wrapping_add(if (self.ctrl & 0x04) != 0 { 32 } else { 1 }) & 0x7FFF;
                res
            }
            _ => 0,
        }
    }

    pub fn cpu_write_reg(&mut self, cart: &mut Cartridge, reg: u16, val: u8) {
        match reg & 7 {
            0 => {
                let prev_nmi = (self.ctrl & 0x80) != 0;
                self.ctrl = val;
                let now_nmi = (self.ctrl & 0x80) != 0;
                if !prev_nmi && now_nmi && (self.status & 0x80) != 0 {
                    self.nmi_pending = true;
                }
                self.t = (self.t & !0x0C00) | (((val as u16) & 0x03) << 10);
            }
            1 => {
                self.mask = val;
            }
            3 => {
                self.oam_addr = val;
            }
            4 => {
                self.oam[self.oam_addr as usize] = val;
                self.oam_addr = self.oam_addr.wrapping_add(1);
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
                    self.v = self.t;
                    self.write_latch = false;
                }
            }
            7 => {
                let addr = self.v & 0x3FFF;
                self.ppu_write(cart, addr, val);
                self.v = self.v.wrapping_add(if (self.ctrl & 0x04) != 0 { 32 } else { 1 }) & 0x7FFF;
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
        if (self.mask & 0x08) != 0 {
            self.bg_shifter_lo <<= 1;
            self.bg_shifter_hi <<= 1;
            self.at_shifter_lo <<= 1;
            self.at_shifter_hi <<= 1;
        }
    }

    fn evaluate_sprites_for_next_scanline(&mut self, cart: &mut Cartridge, next_line: i16) {
        self.spr_count = 0;
        let spr_h: i16 = if (self.ctrl & 0x20) != 0 { 16 } else { 8 };
        let mut found = 0usize;
        for i in 0..64usize {
            let y = self.oam[i * 4] as i16 + 1; // OAM Y is stored as (scanline - 1)
            let diff = next_line - y;
            if diff >= 0 && diff < spr_h {
                if found < 8 {
                    let tile = self.oam[i * 4 + 1];
                    let attr = self.oam[i * 4 + 2];
                    let x = self.oam[i * 4 + 3];
                    let flip_v = (attr & 0x80) != 0;
                    let flip_h = (attr & 0x40) != 0;
                    let row = if flip_v { (spr_h - 1 - diff) as u16 } else { diff as u16 };
                    let addr = if spr_h == 8 {
                        let base = if (self.ctrl & 0x08) != 0 { 0x1000u16 } else { 0x0000u16 };
                        base + (tile as u16) * 16 + row
                    } else {
                        let base = ((tile & 1) as u16) * 0x1000;
                        let tile_idx = (tile & 0xFE) as u16 + if row >= 8 { 1 } else { 0 };
                        base + tile_idx * 16 + (row & 7)
                    };
                    let mut lo = cart.ppu_read(addr);
                    let mut hi = cart.ppu_read(addr + 8);
                    if flip_h {
                        lo = lo.reverse_bits();
                        hi = hi.reverse_bits();
                    }
                    self.spr_slots[found] = SpriteSlot {
                        x,
                        attr,
                        tile_lo: lo,
                        tile_hi: hi,
                        is_sprite0: i == 0,
                    };
                    found += 1;
                } else {
                    self.status |= 0x20; // Sprite overflow flag
                    break;
                }
            }
        }
        self.spr_count = found;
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

    /// Advances the PPU by 1 dot (`5.369318 MHz`, 3 dots per CPU cycle).
    pub fn tick(&mut self, cart: &mut Cartridge) {
        let sl = self.scanline;
        let dot = self.dot;
        let rendering = self.rendering_enabled();

        if sl < 240 || sl == 261 {
            // Clear VBlank / Sprite 0 / Overflow at pre-render dot 1
            if sl == 261 && dot == 1 {
                self.status &= !0xE0;
                self.nmi_pending = false;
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
                if (self.mask & 0x08) != 0 && (x >= 8 || (self.mask & 0x02) != 0) {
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
                if (self.mask & 0x10) != 0 && (x >= 8 || (self.mask & 0x04) != 0) {
                    for s_idx in 0..self.spr_count {
                        let s = &self.spr_slots[s_idx];
                        let sx = s.x as usize;
                        if x >= sx && x < sx + 8 {
                            let shift = 7 - (x - sx);
                            let p0 = (s.tile_lo >> shift) & 1;
                            let p1 = ((s.tile_hi >> shift) & 1) << 1;
                            let pix = p0 | p1;
                            if pix != 0 {
                                spr_pix = pix;
                                spr_pal = (s.attr & 0x03) + 4;
                                spr_behind = (s.attr & 0x20) != 0;
                                spr_is0 = s.is_sprite0;
                                break;
                            }
                        }
                    }
                }

                // Exact Sprite 0 hit detection (never at x == 255)
                if spr_is0 && bg_pix != 0 && spr_pix != 0 && x < 255 {
                    self.status |= 0x40;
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

            // Background tile fetches & shift register ticks
            if rendering && ((1..=256).contains(&dot) || (321..=336).contains(&dot)) {
                self.shift_bg();
                match dot & 7 {
                    1 => {
                        self.load_bg_shifters();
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
                    }
                    _ => {}
                }
            }

            if rendering {
                if dot == 256 {
                    self.inc_y();
                } else if dot == 257 {
                    self.load_bg_shifters();
                    self.copy_x();
                    // Evaluate sprites for the upcoming visible scanline
                    let next_sl = if sl == 261 { 0 } else { sl + 1 };
                    if next_sl < 240 {
                        self.evaluate_sprites_for_next_scanline(cart, next_sl);
                    } else {
                        self.spr_count = 0;
                    }
                } else if dot == 260 {
                    // MMC3 A12 rising-edge scanline IRQ clock
                    cart.clock_scanline_irq();
                } else if sl == 261 && (280..=304).contains(&dot) {
                    self.copy_y();
                }
            }
        } else if sl == 241 && dot == 1 {
            // Enter VBlank & trigger NMI if enabled
            self.status |= 0x80;
            if (self.ctrl & 0x80) != 0 {
                self.nmi_pending = true;
            }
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
