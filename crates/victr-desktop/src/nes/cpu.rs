//! Cycle-accurate MOS 6502 (Ricoh 2A03, decimal mode disabled) CPU + NES System Bus.
//!
//! Supports all 151 official 6502 opcodes plus commonly encountered unofficial opcodes
//! (`NOP` variants, `LAX`, `SAX`, `DCP`, `ISB`, `SLO`, `RLA`, `SRE`, `RRA`), exact
//! page-crossing timing, indirect `JMP ($xxFF)` page-wrap quirk, OAM DMA (`$4014`),
//! standard `$4016/$4017` NES controllers, NMI/IRQ/RESET vectors, and JSON save states.

use super::apu::Apu;
use super::cart::{CartBusState, Cartridge};
use super::ntsc::{NES_H, NES_W, NesNtscEncoder};
use super::ppu::Ppu;
use serde::{Deserialize, Serialize};
use victr_core::gpu::RawCompositeField;

// 6502 Status Flags
const FLAG_C: u8 = 0x01;
const FLAG_Z: u8 = 0x02;
const FLAG_I: u8 = 0x04;
const FLAG_D: u8 = 0x08;
const FLAG_B: u8 = 0x10;
const FLAG_U: u8 = 0x20;
const FLAG_V: u8 = 0x40;
const FLAG_N: u8 = 0x80;

// NES Controller 1 button bitmask (matches $4016 serial shift order!)
pub const NES_BTN_A: u8 = 0x01;
pub const NES_BTN_B: u8 = 0x02;
pub const NES_BTN_SELECT: u8 = 0x04;
pub const NES_BTN_START: u8 = 0x08;
pub const NES_BTN_UP: u8 = 0x10;
pub const NES_BTN_DOWN: u8 = 0x20;
pub const NES_BTN_LEFT: u8 = 0x40;
pub const NES_BTN_RIGHT: u8 = 0x80;

#[derive(Clone, Serialize, Deserialize)]
pub struct Cpu {
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub pc: u16,
    pub p: u8,
    pub cycles: u64,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            a: 0,
            x: 0,
            y: 0,
            sp: 0xFD,
            pc: 0x8000,
            p: FLAG_I | FLAG_U,
            cycles: 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Nes {
    pub cpu: Cpu,
    pub ppu: Ppu,
    pub apu: Apu,
    pub cart: Cartridge,
    ram: Vec<u8>, // 2KB internal WRAM
    pub pad1_state: u8,
    pub pad2_state: u8,
    pad1_shift: u8,
    pad2_shift: u8,
    pad_strobe: bool,
    #[serde(default)]
    pub cpu_jammed: bool,
    #[serde(skip)]
    pub ntsc: NesNtscEncoder,
}

impl Nes {
    pub fn from_ines(rom_bytes: &[u8], audio_rate: f64) -> Result<Self, String> {
        let cart = Cartridge::from_ines(rom_bytes)?;
        let mut nes = Self {
            cpu: Cpu::default(),
            ppu: Ppu::new(),
            apu: Apu::new(audio_rate),
            cart,
            ram: vec![0u8; 2048],
            pad1_state: 0,
            pad2_state: 0,
            pad1_shift: 0,
            pad2_shift: 0,
            pad_strobe: false,
            cpu_jammed: false,
            ntsc: NesNtscEncoder::new(),
        };
        nes.reset();
        Ok(nes)
    }

    pub fn reset(&mut self) {
        self.cpu_jammed = false;
        self.ppu.reset();
        self.ntsc.reset();
        let lo = self.read_raw(0xFFFC) as u16;
        let hi = self.read_raw(0xFFFD) as u16;
        self.cpu.pc = lo | (hi << 8);
        self.cpu.sp = self.cpu.sp.wrapping_sub(3);
        self.cpu.p |= FLAG_I | FLAG_U;
        self.cpu.cycles = 7;
    }

    pub fn load_sram(&mut self, data: &[u8]) {
        if !data.is_empty() && !self.cart.prg_ram.is_empty() {
            let n = data.len().min(self.cart.prg_ram.len());
            self.cart.prg_ram[..n].copy_from_slice(&data[..n]);
        }
    }

    pub fn sram(&self) -> &[u8] {
        &self.cart.prg_ram
    }

    pub fn save_state_bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|e| format!("Save state failed: {e}"))
    }

    pub fn load_state_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut loaded: Nes = serde_json::from_slice(bytes).map_err(|e| format!("Load state failed: {e}"))?;
        let prg = std::mem::take(&mut self.cart.prg_rom);
        let chr = std::mem::take(&mut self.cart.chr_rom);
        loaded.cart.restore_roms(prg, chr);
        loaded.cart.bus_state = CartBusState::Seated;
        loaded.cpu_jammed = false;
        loaded.ppu.dac_pixels = Box::new([0x0F; NES_W * NES_H]);
        loaded.ppu.line_backdrop = [0x0F; NES_H];
        loaded.ntsc = NesNtscEncoder::new();
        *self = loaded;
        Ok(())
    }

    /// Runs the NES console for one complete NTSC frame (until the 2C02 finishes scanline 261)
    /// and directly synthesizes the raw `910 × 263` RP2C02G composite voltage waveform!
    pub fn step_frame(&mut self) -> RawCompositeField {
        self.ppu.frame_complete = false;
        let mut safety = 0u32;
        while !self.ppu.frame_complete && safety < 50_000 {
            self.step_instruction();
            safety += 1;
        }
        self.ntsc.encode_field(
            &self.ppu.dac_pixels,
            &self.ppu.line_backdrop,
            self.ppu.odd_dot_skipped,
        )
    }

    pub fn take_audio_stereo(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.apu.out_stereo)
    }

    // ---------------------------------------------------------------- Bus & Timing

    fn tick_peripherals(&mut self, cpu_cycles: u32) {
        for _ in 0..cpu_cycles {
            self.cpu.cycles = self.cpu.cycles.wrapping_add(1);
            // 3 PPU dots per CPU cycle
            self.ppu.tick(&mut self.cart);
            self.ppu.tick(&mut self.cart);
            self.ppu.tick(&mut self.cart);
            // 1 APU cycle per CPU cycle (DMC reads directly from PRG ROM / WRAM)
            let cart_ref = &self.cart;
            let ram_ref = &self.ram;
            self.apu.tick(|addr| {
                if addr < 0x2000 {
                    ram_ref[(addr & 0x07FF) as usize]
                } else if addr >= 0x6000 {
                    cart_ref.cpu_read(addr)
                } else {
                    0
                }
            });
        }
    }

    /// Side-effect-free peek for reset vectors.
    fn read_raw(&self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x1FFF => self.ram[(addr & 0x07FF) as usize],
            0x6000..=0xFFFF => self.cart.cpu_read(addr),
            _ => 0,
        }
    }

    fn bus_read(&mut self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x1FFF => self.ram[(addr & 0x07FF) as usize],
            0x2000..=0x3FFF => self.ppu.cpu_read_reg(&mut self.cart, addr),
            0x4015 => self.apu.read_status(),
            0x4016 => {
                if self.pad_strobe {
                    (self.pad1_state & 1) | 0x40
                } else {
                    let b = self.pad1_shift & 1;
                    self.pad1_shift = (self.pad1_shift >> 1) | 0x80;
                    b | 0x40
                }
            }
            0x4017 => {
                if self.pad_strobe {
                    (self.pad2_state & 1) | 0x40
                } else {
                    let b = self.pad2_shift & 1;
                    self.pad2_shift = (self.pad2_shift >> 1) | 0x80;
                    b | 0x40
                }
            }
            0x6000..=0xFFFF => self.cart.cpu_read(addr),
            _ => 0,
        }
    }

    fn bus_write(&mut self, addr: u16, val: u8) {
        match addr {
            0x0000..=0x1FFF => {
                self.ram[(addr & 0x07FF) as usize] = val;
            }
            0x2000..=0x3FFF => {
                self.ppu.cpu_write_reg(&mut self.cart, addr, val);
            }
            0x4014 => {
                // OAM DMA: copy 256 bytes from page `$val00..$valFF` to PPU OAM (513 or 514 CPU cycles)
                let base = (val as u16) << 8;
                let mut page = [0u8; 256];
                for i in 0..256u16 {
                    page[i as usize] = self.bus_read(base | i);
                }
                for b in page {
                    let idx = self.ppu.oam_addr as usize;
                    self.ppu.oam[idx] = b;
                    self.ppu.oam_addr = self.ppu.oam_addr.wrapping_add(1);
                }
                let dma_cycles = 513 + (self.cpu.cycles & 1) as u32;
                self.tick_peripherals(dma_cycles);
            }
            0x4016 => {
                let strobe = (val & 1) != 0;
                if self.pad_strobe && !strobe {
                    self.pad1_shift = self.pad1_state;
                    self.pad2_shift = self.pad2_state;
                }
                self.pad_strobe = strobe;
                if strobe {
                    self.pad1_shift = self.pad1_state;
                    self.pad2_shift = self.pad2_state;
                }
            }
            0x4000..=0x4013 | 0x4015 | 0x4017 => {
                self.apu.write_reg(addr, val);
            }
            0x6000..=0xFFFF => {
                self.cart.cpu_write(addr, val, self.cpu.cycles);
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- 6502 Helpers

    #[inline]
    fn read_u16(&mut self, addr: u16) -> u16 {
        let lo = self.bus_read(addr) as u16;
        let hi = self.bus_read(addr.wrapping_add(1)) as u16;
        lo | (hi << 8)
    }

    #[inline]
    fn fetch_u8(&mut self) -> u8 {
        let v = self.bus_read(self.cpu.pc);
        self.cpu.pc = self.cpu.pc.wrapping_add(1);
        v
    }

    #[inline]
    fn fetch_u16(&mut self) -> u16 {
        let lo = self.fetch_u8() as u16;
        let hi = self.fetch_u8() as u16;
        lo | (hi << 8)
    }

    #[inline]
    fn push(&mut self, v: u8) {
        let sp = self.cpu.sp;
        self.bus_write(0x0100 | sp as u16, v);
        self.cpu.sp = sp.wrapping_sub(1);
    }

    #[inline]
    fn pop(&mut self) -> u8 {
        self.cpu.sp = self.cpu.sp.wrapping_add(1);
        self.bus_read(0x0100 | self.cpu.sp as u16)
    }

    #[inline]
    fn push_u16(&mut self, v: u16) {
        self.push((v >> 8) as u8);
        self.push((v & 0xFF) as u8);
    }

    #[inline]
    fn pop_u16(&mut self) -> u16 {
        let lo = self.pop() as u16;
        let hi = self.pop() as u16;
        lo | (hi << 8)
    }

    #[inline]
    fn set_flag(&mut self, flag: u8, cond: bool) {
        if cond {
            self.cpu.p |= flag;
        } else {
            self.cpu.p &= !flag;
        }
    }

    #[inline]
    fn set_zn(&mut self, v: u8) {
        self.set_flag(FLAG_Z, v == 0);
        self.set_flag(FLAG_N, (v & 0x80) != 0);
    }

    // Addressing modes returning `(addr, page_crossed)`
    fn addr_zp(&mut self) -> u16 { self.fetch_u8() as u16 }
    fn addr_zpx(&mut self) -> u16 { self.fetch_u8().wrapping_add(self.cpu.x) as u16 }
    fn addr_zpy(&mut self) -> u16 { self.fetch_u8().wrapping_add(self.cpu.y) as u16 }
    fn addr_abs(&mut self) -> u16 { self.fetch_u16() }
    fn addr_abx(&mut self) -> (u16, bool) {
        let base = self.fetch_u16();
        let addr = base.wrapping_add(self.cpu.x as u16);
        (addr, (base & 0xFF00) != (addr & 0xFF00))
    }
    fn addr_aby(&mut self) -> (u16, bool) {
        let base = self.fetch_u16();
        let addr = base.wrapping_add(self.cpu.y as u16);
        (addr, (base & 0xFF00) != (addr & 0xFF00))
    }
    fn addr_izx(&mut self) -> u16 {
        let ptr = self.fetch_u8().wrapping_add(self.cpu.x);
        let lo = self.bus_read(ptr as u16) as u16;
        let hi = self.bus_read(ptr.wrapping_add(1) as u16) as u16;
        lo | (hi << 8)
    }
    fn addr_izy(&mut self) -> (u16, bool) {
        let ptr = self.fetch_u8();
        let lo = self.bus_read(ptr as u16) as u16;
        let hi = self.bus_read(ptr.wrapping_add(1) as u16) as u16;
        let base = lo | (hi << 8);
        let addr = base.wrapping_add(self.cpu.y as u16);
        (addr, (base & 0xFF00) != (addr & 0xFF00))
    }

    fn adc(&mut self, v: u8) {
        let c = if (self.cpu.p & FLAG_C) != 0 { 1u16 } else { 0u16 };
        let sum = self.cpu.a as u16 + v as u16 + c;
        let res = sum as u8;
        let overflow = (!(self.cpu.a ^ v) & (self.cpu.a ^ res) & 0x80) != 0;
        self.set_flag(FLAG_C, sum > 0xFF);
        self.set_flag(FLAG_V, overflow);
        self.cpu.a = res;
        self.set_zn(res);
    }

    fn cmp(&mut self, reg: u8, v: u8) {
        let res = reg.wrapping_sub(v);
        self.set_flag(FLAG_C, reg >= v);
        self.set_zn(res);
    }

    fn branch(&mut self, cond: bool) -> u32 {
        let off = self.fetch_u8() as i8;
        if cond {
            let old = self.cpu.pc;
            let new = old.wrapping_add(off as i16 as u16);
            self.cpu.pc = new;
            if (old & 0xFF00) != (new & 0xFF00) { 4 } else { 3 }
        } else {
            2
        }
    }

    fn handle_interrupt(&mut self, vector: u16, set_b: bool) {
        self.push_u16(self.cpu.pc);
        let mut flags = (self.cpu.p | FLAG_U) & !FLAG_B;
        if set_b {
            flags |= FLAG_B;
        }
        self.push(flags);
        self.cpu.p |= FLAG_I;
        self.cpu.pc = self.read_u16(vector);
        self.tick_peripherals(7);
    }

    pub fn step_instruction(&mut self) {
        if self.cpu_jammed {
            // Halted 6502 (KIL/JAM opcode from pulled/crashed cart): PPU keeps scanning frozen VRAM.
            self.tick_peripherals(2);
            return;
        }
        // Check NMI first, then IRQ (if I flag is clear)
        if self.ppu.nmi_pending {
            self.ppu.nmi_pending = false;
            self.handle_interrupt(0xFFFA, false);
            return;
        }
        if (self.cpu.p & FLAG_I) == 0 && (self.cart.irq_pending() || self.apu.irq_pending()) {
            self.handle_interrupt(0xFFFE, false);
            return;
        }

        let op = self.fetch_u8();
        let cycles: u32 = match op {
            // --- Loads & Stores ---
            0xA9 => { let v = self.fetch_u8(); self.cpu.a = v; self.set_zn(v); 2 }
            0xA5 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 3 }
            0xB5 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 4 }
            0xAD => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 4 }
            0xBD => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 4 + pg as u32 }
            0xB9 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 4 + pg as u32 }
            0xA1 => { let a = self.addr_izx(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 6 }
            0xB1 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.cpu.a = v; self.set_zn(v); 5 + pg as u32 }

            0xA2 => { let v = self.fetch_u8(); self.cpu.x = v; self.set_zn(v); 2 }
            0xA6 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.x = v; self.set_zn(v); 3 }
            0xB6 => { let a = self.addr_zpy(); let v = self.bus_read(a); self.cpu.x = v; self.set_zn(v); 4 }
            0xAE => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.x = v; self.set_zn(v); 4 }
            0xBE => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cpu.x = v; self.set_zn(v); 4 + pg as u32 }

            0xA0 => { let v = self.fetch_u8(); self.cpu.y = v; self.set_zn(v); 2 }
            0xA4 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.y = v; self.set_zn(v); 3 }
            0xB4 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cpu.y = v; self.set_zn(v); 4 }
            0xAC => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.y = v; self.set_zn(v); 4 }
            0xBC => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cpu.y = v; self.set_zn(v); 4 + pg as u32 }

            0x85 => { let a = self.addr_zp(); self.bus_write(a, self.cpu.a); 3 }
            0x95 => { let a = self.addr_zpx(); self.bus_write(a, self.cpu.a); 4 }
            0x8D => { let a = self.addr_abs(); self.bus_write(a, self.cpu.a); 4 }
            0x9D => { let (a, _) = self.addr_abx(); self.bus_write(a, self.cpu.a); 5 }
            0x99 => { let (a, _) = self.addr_aby(); self.bus_write(a, self.cpu.a); 5 }
            0x81 => { let a = self.addr_izx(); self.bus_write(a, self.cpu.a); 6 }
            0x91 => { let (a, _) = self.addr_izy(); self.bus_write(a, self.cpu.a); 6 }

            0x86 => { let a = self.addr_zp(); self.bus_write(a, self.cpu.x); 3 }
            0x96 => { let a = self.addr_zpy(); self.bus_write(a, self.cpu.x); 4 }
            0x8E => { let a = self.addr_abs(); self.bus_write(a, self.cpu.x); 4 }

            0x84 => { let a = self.addr_zp(); self.bus_write(a, self.cpu.y); 3 }
            0x94 => { let a = self.addr_zpx(); self.bus_write(a, self.cpu.y); 4 }
            0x8C => { let a = self.addr_abs(); self.bus_write(a, self.cpu.y); 4 }

            // --- Transfers & Stack ---
            0xAA => { self.cpu.x = self.cpu.a; self.set_zn(self.cpu.x); 2 }
            0xA8 => { self.cpu.y = self.cpu.a; self.set_zn(self.cpu.y); 2 }
            0x8A => { self.cpu.a = self.cpu.x; self.set_zn(self.cpu.a); 2 }
            0x98 => { self.cpu.a = self.cpu.y; self.set_zn(self.cpu.a); 2 }
            0xBA => { self.cpu.x = self.cpu.sp; self.set_zn(self.cpu.x); 2 }
            0x9A => { self.cpu.sp = self.cpu.x; 2 }
            0x48 => { self.push(self.cpu.a); 3 }
            0x08 => { self.push(self.cpu.p | FLAG_B | FLAG_U); 3 }
            0x68 => { let v = self.pop(); self.cpu.a = v; self.set_zn(v); 4 }
            0x28 => { self.cpu.p = (self.pop() & !FLAG_B) | FLAG_U; 4 }

            // --- Logic ---
            0x29 => { let v = self.fetch_u8(); self.cpu.a &= v; self.set_zn(self.cpu.a); 2 }
            0x25 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 3 }
            0x35 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 4 }
            0x2D => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 4 }
            0x3D => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x39 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x21 => { let a = self.addr_izx(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 6 }
            0x31 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); 5 + pg as u32 }

            0x09 => { let v = self.fetch_u8(); self.cpu.a |= v; self.set_zn(self.cpu.a); 2 }
            0x05 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 3 }
            0x15 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 4 }
            0x0D => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 4 }
            0x1D => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x19 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x01 => { let a = self.addr_izx(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 6 }
            0x11 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); 5 + pg as u32 }

            0x49 => { let v = self.fetch_u8(); self.cpu.a ^= v; self.set_zn(self.cpu.a); 2 }
            0x45 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 3 }
            0x55 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 4 }
            0x4D => { let a = self.addr_abs(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 4 }
            0x5D => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x59 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 4 + pg as u32 }
            0x41 => { let a = self.addr_izx(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 6 }
            0x51 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); 5 + pg as u32 }

            0x24 => {
                let a = self.addr_zp();
                let v = self.bus_read(a);
                self.set_flag(FLAG_Z, (self.cpu.a & v) == 0);
                self.set_flag(FLAG_V, (v & 0x40) != 0);
                self.set_flag(FLAG_N, (v & 0x80) != 0);
                3
            }
            0x2C => {
                let a = self.addr_abs();
                let v = self.bus_read(a);
                self.set_flag(FLAG_Z, (self.cpu.a & v) == 0);
                self.set_flag(FLAG_V, (v & 0x40) != 0);
                self.set_flag(FLAG_N, (v & 0x80) != 0);
                4
            }

            // --- Arithmetic & Compares ---
            0x69 => { let v = self.fetch_u8(); self.adc(v); 2 }
            0x65 => { let a = self.addr_zp(); let v = self.bus_read(a); self.adc(v); 3 }
            0x75 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.adc(v); 4 }
            0x6D => { let a = self.addr_abs(); let v = self.bus_read(a); self.adc(v); 4 }
            0x7D => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.adc(v); 4 + pg as u32 }
            0x79 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.adc(v); 4 + pg as u32 }
            0x61 => { let a = self.addr_izx(); let v = self.bus_read(a); self.adc(v); 6 }
            0x71 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.adc(v); 5 + pg as u32 }

            0xE9 | 0xEB => { let v = self.fetch_u8(); self.adc(!v); 2 }
            0xE5 => { let a = self.addr_zp(); let v = self.bus_read(a); self.adc(!v); 3 }
            0xF5 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.adc(!v); 4 }
            0xED => { let a = self.addr_abs(); let v = self.bus_read(a); self.adc(!v); 4 }
            0xFD => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.adc(!v); 4 + pg as u32 }
            0xF9 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.adc(!v); 4 + pg as u32 }
            0xE1 => { let a = self.addr_izx(); let v = self.bus_read(a); self.adc(!v); 6 }
            0xF1 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.adc(!v); 5 + pg as u32 }

            0xC9 => { let v = self.fetch_u8(); self.cmp(self.cpu.a, v); 2 }
            0xC5 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 3 }
            0xD5 => { let a = self.addr_zpx(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 4 }
            0xCD => { let a = self.addr_abs(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 4 }
            0xDD => { let (a, pg) = self.addr_abx(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 4 + pg as u32 }
            0xD9 => { let (a, pg) = self.addr_aby(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 4 + pg as u32 }
            0xC1 => { let a = self.addr_izx(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 6 }
            0xD1 => { let (a, pg) = self.addr_izy(); let v = self.bus_read(a); self.cmp(self.cpu.a, v); 5 + pg as u32 }

            0xE0 => { let v = self.fetch_u8(); self.cmp(self.cpu.x, v); 2 }
            0xE4 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cmp(self.cpu.x, v); 3 }
            0xEC => { let a = self.addr_abs(); let v = self.bus_read(a); self.cmp(self.cpu.x, v); 4 }

            0xC0 => { let v = self.fetch_u8(); self.cmp(self.cpu.y, v); 2 }
            0xC4 => { let a = self.addr_zp(); let v = self.bus_read(a); self.cmp(self.cpu.y, v); 3 }
            0xCC => { let a = self.addr_abs(); let v = self.bus_read(a); self.cmp(self.cpu.y, v); 4 }

            // --- Inc / Dec ---
            0xE6 => { let a = self.addr_zp(); let v = self.bus_read(a).wrapping_add(1); self.bus_write(a, v); self.set_zn(v); 5 }
            0xF6 => { let a = self.addr_zpx(); let v = self.bus_read(a).wrapping_add(1); self.bus_write(a, v); self.set_zn(v); 6 }
            0xEE => { let a = self.addr_abs(); let v = self.bus_read(a).wrapping_add(1); self.bus_write(a, v); self.set_zn(v); 6 }
            0xFE => { let (a, _) = self.addr_abx(); let v = self.bus_read(a).wrapping_add(1); self.bus_write(a, v); self.set_zn(v); 7 }

            0xC6 => { let a = self.addr_zp(); let v = self.bus_read(a).wrapping_sub(1); self.bus_write(a, v); self.set_zn(v); 5 }
            0xD6 => { let a = self.addr_zpx(); let v = self.bus_read(a).wrapping_sub(1); self.bus_write(a, v); self.set_zn(v); 6 }
            0xCE => { let a = self.addr_abs(); let v = self.bus_read(a).wrapping_sub(1); self.bus_write(a, v); self.set_zn(v); 6 }
            0xDE => { let (a, _) = self.addr_abx(); let v = self.bus_read(a).wrapping_sub(1); self.bus_write(a, v); self.set_zn(v); 7 }

            0xE8 => { self.cpu.x = self.cpu.x.wrapping_add(1); self.set_zn(self.cpu.x); 2 }
            0xC8 => { self.cpu.y = self.cpu.y.wrapping_add(1); self.set_zn(self.cpu.y); 2 }
            0xCA => { self.cpu.x = self.cpu.x.wrapping_sub(1); self.set_zn(self.cpu.x); 2 }
            0x88 => { self.cpu.y = self.cpu.y.wrapping_sub(1); self.set_zn(self.cpu.y); 2 }

            // --- Shifts & Rotates ---
            0x0A => { let v = self.cpu.a; self.set_flag(FLAG_C, (v & 0x80) != 0); self.cpu.a = v << 1; self.set_zn(self.cpu.a); 2 }
            0x06 | 0x16 | 0x0E | 0x1E => {
                let (a, c) = match op {
                    0x06 => (self.addr_zp(), 5),
                    0x16 => (self.addr_zpx(), 6),
                    0x0E => (self.addr_abs(), 6),
                    _ => (self.addr_abx().0, 7),
                };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                let r = v << 1;
                self.bus_write(a, r);
                self.set_zn(r);
                c
            }

            0x4A => { let v = self.cpu.a; self.set_flag(FLAG_C, (v & 1) != 0); self.cpu.a = v >> 1; self.set_zn(self.cpu.a); 2 }
            0x46 | 0x56 | 0x4E | 0x5E => {
                let (a, c) = match op {
                    0x46 => (self.addr_zp(), 5),
                    0x56 => (self.addr_zpx(), 6),
                    0x4E => (self.addr_abs(), 6),
                    _ => (self.addr_abx().0, 7),
                };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 1) != 0);
                let r = v >> 1;
                self.bus_write(a, r);
                self.set_zn(r);
                c
            }

            0x2A => {
                let carry = if (self.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                self.cpu.a = (v << 1) | carry;
                self.set_zn(self.cpu.a);
                2
            }
            0x26 | 0x36 | 0x2E | 0x3E => {
                let (a, c) = match op {
                    0x26 => (self.addr_zp(), 5),
                    0x36 => (self.addr_zpx(), 6),
                    0x2E => (self.addr_abs(), 6),
                    _ => (self.addr_abx().0, 7),
                };
                let carry = if (self.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                let r = (v << 1) | carry;
                self.bus_write(a, r);
                self.set_zn(r);
                c
            }

            0x6A => {
                let carry = if (self.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 1) != 0);
                self.cpu.a = (v >> 1) | carry;
                self.set_zn(self.cpu.a);
                2
            }
            0x66 | 0x76 | 0x6E | 0x7E => {
                let (a, c) = match op {
                    0x66 => (self.addr_zp(), 5),
                    0x76 => (self.addr_zpx(), 6),
                    0x6E => (self.addr_abs(), 6),
                    _ => (self.addr_abx().0, 7),
                };
                let carry = if (self.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 1) != 0);
                let r = (v >> 1) | carry;
                self.bus_write(a, r);
                self.set_zn(r);
                c
            }

            // --- Jumps, Calls & Returns ---
            0x4C => { self.cpu.pc = self.fetch_u16(); 3 }
            0x6C => {
                // Authentic 6502 indirect JMP ($xxFF) page-wrap bug
                let ptr = self.fetch_u16();
                let lo = self.bus_read(ptr) as u16;
                let hi_addr = (ptr & 0xFF00) | ((ptr.wrapping_add(1)) & 0x00FF);
                let hi = self.bus_read(hi_addr) as u16;
                self.cpu.pc = lo | (hi << 8);
                5
            }
            0x20 => {
                let target = self.fetch_u16();
                self.push_u16(self.cpu.pc.wrapping_sub(1));
                self.cpu.pc = target;
                6
            }
            0x60 => { self.cpu.pc = self.pop_u16().wrapping_add(1); 6 }
            0x40 => {
                self.cpu.p = (self.pop() & !FLAG_B) | FLAG_U;
                self.cpu.pc = self.pop_u16();
                6
            }
            0x00 => {
                self.cpu.pc = self.cpu.pc.wrapping_add(1);
                self.handle_interrupt(0xFFFE, true);
                return;
            }

            // --- Branches ---
            0x10 => self.branch((self.cpu.p & FLAG_N) == 0),
            0x30 => self.branch((self.cpu.p & FLAG_N) != 0),
            0x50 => self.branch((self.cpu.p & FLAG_V) == 0),
            0x70 => self.branch((self.cpu.p & FLAG_V) != 0),
            0x90 => self.branch((self.cpu.p & FLAG_C) == 0),
            0xB0 => self.branch((self.cpu.p & FLAG_C) != 0),
            0xD0 => self.branch((self.cpu.p & FLAG_Z) == 0),
            0xF0 => self.branch((self.cpu.p & FLAG_Z) != 0),

            // --- Flags ---
            0x18 => { self.set_flag(FLAG_C, false); 2 }
            0x38 => { self.set_flag(FLAG_C, true); 2 }
            0x58 => { self.set_flag(FLAG_I, false); 2 }
            0x78 => { self.set_flag(FLAG_I, true); 2 }
            0xB8 => { self.set_flag(FLAG_V, false); 2 }
            0xD8 => { self.set_flag(FLAG_D, false); 2 }
            0xF8 => { self.set_flag(FLAG_D, true); 2 }

            // --- Official & Unofficial NOPs ---
            0xEA | 0x1A | 0x3A | 0x5A | 0x7A | 0xDA | 0xFA => 2,
            0x80 | 0x82 | 0x89 | 0xC2 | 0xE2 => { let _ = self.fetch_u8(); 2 }
            0x04 | 0x44 | 0x64 => { let _ = self.addr_zp(); 3 }
            0x14 | 0x34 | 0x54 | 0x74 | 0xD4 | 0xF4 => { let _ = self.addr_zpx(); 4 }
            0x0C => { let _ = self.addr_abs(); 4 }
            0x1C | 0x3C | 0x5C | 0x7C | 0xDC | 0xFC => { let (_, pg) = self.addr_abx(); 4 + pg as u32 }

            // --- Common Unofficial Opcodes (LAX, SAX, DCP, ISB, SLO, RLA, SRE, RRA) ---
            0xA7 | 0xB7 | 0xAF | 0xBF | 0xA3 | 0xB3 => {
                let (a, c) = match op {
                    0xA7 => (self.addr_zp(), 3),
                    0xB7 => (self.addr_zpy(), 4),
                    0xAF => (self.addr_abs(), 4),
                    0xBF => { let (x, pg) = self.addr_aby(); (x, 4 + pg as u32) }
                    0xA3 => (self.addr_izx(), 6),
                    _ => { let (x, pg) = self.addr_izy(); (x, 5 + pg as u32) }
                };
                let v = self.bus_read(a);
                self.cpu.a = v;
                self.cpu.x = v;
                self.set_zn(v);
                c
            }
            0x87 | 0x97 | 0x8F | 0x83 => {
                let (a, c) = match op {
                    0x87 => (self.addr_zp(), 3),
                    0x97 => (self.addr_zpy(), 4),
                    0x8F => (self.addr_abs(), 4),
                    _ => (self.addr_izx(), 6),
                };
                self.bus_write(a, self.cpu.a & self.cpu.x);
                c
            }
            0xC7 | 0xD7 | 0xCF | 0xDF | 0xDB | 0xC3 | 0xD3 => {
                let (a, c) = match op {
                    0xC7 => (self.addr_zp(), 5),
                    0xD7 => (self.addr_zpx(), 6),
                    0xCF => (self.addr_abs(), 6),
                    0xDF => (self.addr_abx().0, 7),
                    0xDB => (self.addr_aby().0, 7),
                    0xC3 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let v = self.bus_read(a).wrapping_sub(1);
                self.bus_write(a, v);
                self.cmp(self.cpu.a, v);
                c
            }
            0xE7 | 0xF7 | 0xEF | 0xFF | 0xFB | 0xE3 | 0xF3 => {
                let (a, c) = match op {
                    0xE7 => (self.addr_zp(), 5),
                    0xF7 => (self.addr_zpx(), 6),
                    0xEF => (self.addr_abs(), 6),
                    0xFF => (self.addr_abx().0, 7),
                    0xFB => (self.addr_aby().0, 7),
                    0xE3 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let v = self.bus_read(a).wrapping_add(1);
                self.bus_write(a, v);
                self.adc(!v);
                c
            }
            0x07 | 0x17 | 0x0F | 0x1F | 0x1B | 0x03 | 0x13 => {
                let (a, c) = match op {
                    0x07 => (self.addr_zp(), 5),
                    0x17 => (self.addr_zpx(), 6),
                    0x0F => (self.addr_abs(), 6),
                    0x1F => (self.addr_abx().0, 7),
                    0x1B => (self.addr_aby().0, 7),
                    0x03 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                let r = v << 1;
                self.bus_write(a, r);
                self.cpu.a |= r;
                self.set_zn(self.cpu.a);
                c
            }
            0x27 | 0x37 | 0x2F | 0x3F | 0x3B | 0x23 | 0x33 => {
                let (a, c) = match op {
                    0x27 => (self.addr_zp(), 5),
                    0x37 => (self.addr_zpx(), 6),
                    0x2F => (self.addr_abs(), 6),
                    0x3F => (self.addr_abx().0, 7),
                    0x3B => (self.addr_aby().0, 7),
                    0x23 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let carry = if (self.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                let r = (v << 1) | carry;
                self.bus_write(a, r);
                self.cpu.a &= r;
                self.set_zn(self.cpu.a);
                c
            }
            0x47 | 0x57 | 0x4F | 0x5F | 0x5B | 0x43 | 0x53 => {
                let (a, c) = match op {
                    0x47 => (self.addr_zp(), 5),
                    0x57 => (self.addr_zpx(), 6),
                    0x4F => (self.addr_abs(), 6),
                    0x5F => (self.addr_abx().0, 7),
                    0x5B => (self.addr_aby().0, 7),
                    0x43 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 1) != 0);
                let r = v >> 1;
                self.bus_write(a, r);
                self.cpu.a ^= r;
                self.set_zn(self.cpu.a);
                c
            }
            0x67 | 0x77 | 0x6F | 0x7F | 0x7B | 0x63 | 0x73 => {
                let (a, c) = match op {
                    0x67 => (self.addr_zp(), 5),
                    0x77 => (self.addr_zpx(), 6),
                    0x6F => (self.addr_abs(), 6),
                    0x7F => (self.addr_abx().0, 7),
                    0x7B => (self.addr_aby().0, 7),
                    0x63 => (self.addr_izx(), 8),
                    _ => (self.addr_izy().0, 8),
                };
                let carry = if (self.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                let v = self.bus_read(a);
                self.set_flag(FLAG_C, (v & 1) != 0);
                let r = (v >> 1) | carry;
                self.bus_write(a, r);
                self.adc(r);
                c
            }
            // Official 6502 hardware JAM/KIL opcodes (commonly hit when pulling a cartridge live!)
            0x02 | 0x12 | 0x22 | 0x32 | 0x42 | 0x52 | 0x62 | 0x72 | 0x92 | 0xB2 | 0xD2 | 0xF2 => {
                self.cpu_jammed = true;
                2
            }
            _ => 2,
        };
        self.tick_peripherals(cycles);
    }
}
