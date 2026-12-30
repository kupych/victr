//! Cycle-accurate MOS 6502 (Ricoh 2A03, decimal mode disabled) CPU + NES System Bus.
//!
//! Executes every bus cycle individually (3 PPU dots + 1 APU cycle per CPU cycle) with:
//! - All 256 opcodes (all 151 official + all unofficial: NOPs, LAX, SAX, DCP, ISC, SLO, RLA,
//!   SRE, RRA, ANC, ASR, ARR, ANE, LXA, AXS, SHA, SHS, SHY, SHX, LAE, and hardware JAM/KIL)
//! - Authentic dummy reads & dummy writes (indexed page-cross, RMW write-back, implied, branch)
//! - True CPU external data bus open-bus retention (including `$4015` bit-5 & `$4016/$4017`)
//! - Exact penultimate-cycle interrupt polling (1-instruction CLI/SEI/PLP latency, instant RTI,
//!   branch polling rules, and NMI hijacking of BRK/IRQ)
//! - OAM DMA (`$4014`), standard `$4016/$4017` NES controllers, and JSON save states.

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
    pad_strobe_latch: bool,
    #[serde(default)]
    pub cpu_jammed: bool,
    #[serde(default)]
    data_bus: u8,
    #[serde(default)]
    internal_data_bus: u8,
    #[serde(default)]
    prev_nmi_line: bool,
    #[serde(default)]
    nmi_detected: bool,
    #[serde(default)]
    nmi_needs_service: bool,
    #[serde(default)]
    irq_needs_service: bool,
    #[serde(default)]
    in_dma: bool,
    #[serde(default)]
    oam_dma_pending: bool,
    #[serde(default)]
    oam_dma_page: u8,
    #[serde(default)]
    dma_interrupted_sh: bool,
    #[serde(default)]
    last_bus_read_addr: u16,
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
            pad_strobe_latch: false,
            cpu_jammed: false,
            data_bus: 0,
            internal_data_bus: 0,
            prev_nmi_line: false,
            nmi_detected: false,
            nmi_needs_service: false,
            irq_needs_service: false,
            in_dma: false,
            oam_dma_pending: false,
            oam_dma_page: 0,
            dma_interrupted_sh: false,
            last_bus_read_addr: 0,
            ntsc: NesNtscEncoder::new(),
        };
        nes.reset();
        Ok(nes)
    }

    pub fn reset(&mut self) {
        self.cpu_jammed = false;
        self.cpu.sp = self.cpu.sp.wrapping_sub(3);
        self.cpu.p |= FLAG_I | FLAG_U;
        let lo = self.read_raw(0xFFFC) as u16;
        let hi = self.read_raw(0xFFFD) as u16;
        self.cpu.pc = lo | (hi << 8);
        self.ppu.reset();
        self.prev_nmi_line = false;
        self.nmi_detected = false;
        self.nmi_needs_service = false;
        self.irq_needs_service = false;
        self.tick_peripherals(7);
    }

    pub fn load_sram(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() && !self.cart.prg_ram.is_empty() {
            let n = bytes.len().min(self.cart.prg_ram.len());
            self.cart.prg_ram[..n].copy_from_slice(&bytes[..n]);
        }
    }

    pub fn sram(&self) -> &[u8] {
        &self.cart.prg_ram
    }

    #[cfg(test)]
    pub fn ram_byte(&self, addr: u16) -> u8 {
        self.ram[(addr & 0x07FF) as usize]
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

    #[inline]
    fn sample_nmi_edge(&mut self) {
        let line = self.ppu.nmi_output();
        if line && !self.prev_nmi_line {
            self.nmi_detected = true;
        }
        self.prev_nmi_line = line;
    }

    #[inline]
    fn tick_apu_one(&mut self) {
        let is_put = (self.cpu.cycles & 1) == 1;
        // Controller OUT0 strobe only latches on GET -> PUT transitions!
        if !is_put {
            self.pad_strobe = self.pad_strobe_latch;
            if self.pad_strobe {
                self.pad1_shift = self.pad1_state;
                self.pad2_shift = self.pad2_state;
            }
        }
        self.apu.tick(is_put);
    }

    #[inline]
    fn tick_ppu_dot(&mut self) {
        self.ppu.tick(&mut self.cart);
        self.sample_nmi_edge();
    }

    fn tick_peripherals(&mut self, cpu_cycles: u32) {
        for _ in 0..cpu_cycles {
            self.cpu.cycles = self.cpu.cycles.wrapping_add(1);
            self.tick_ppu_dot();
            self.tick_ppu_dot();
            self.tick_ppu_dot();
            self.tick_apu_one();
        }
    }

    /// Side-effect-free peek for reset vectors.
    fn read_raw(&self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x1FFF => self.ram[(addr & 0x07FF) as usize],
            0x6000..=0xFFFF => self.cart.cpu_read(addr),
            _ => self.data_bus,
        }
    }

    /// Polls NMI edge detector and IRQ line (called right before the final bus cycle of
    /// an instruction, matching 6502 phi2 penultimate-cycle interrupt sampling).
    #[inline]
    fn poll_interrupts(&mut self) {
        self.nmi_needs_service = self.nmi_detected;
        self.irq_needs_service =
            (self.cpu.p & FLAG_I) == 0 && (self.cart.irq_pending() || self.apu.irq_pending());
    }

    /// Internal single-cycle bus read (without triggering recursive DMC DMA).
    fn raw_bus_read(&mut self, addr: u16, is_dmc_fetch: bool) -> u8 {
        self.cpu.cycles = self.cpu.cycles.wrapping_add(1);
        // Phi1: 1 PPU dot before CPU phi2 read latch
        self.tick_ppu_dot();

        let prev_addr = self.last_bus_read_addr;
        self.last_bus_read_addr = addr;

        let val = match addr {
            0x0000..=0x1FFF => {
                let v = self.ram[(addr & 0x07FF) as usize];
                self.data_bus = v;
                v
            }
            0x2000..=0x3FFF => {
                let v = self.ppu.cpu_read_reg(&mut self.cart, addr);
                if self.ppu.suppress_nmi {
                    self.ppu.suppress_nmi = false;
                    self.nmi_detected = false;
                    self.nmi_needs_service = false;
                }
                self.sample_nmi_edge();
                self.data_bus = v;
                v
            }
            0x4015 => {
                // Internal APU register: bit 5 comes from the CPU's INTERNAL data bus
                // (unaffected by external DMC DMA!), and reading $4015 does NOT update external `data_bus`.
                let v = (self.apu.read_status() & 0xDF) | (self.internal_data_bus & 0x20);
                if !is_dmc_fetch && !self.in_dma {
                    self.internal_data_bus = v;
                }
                v
            }
            0x4016 => {
                let bit = if self.pad_strobe {
                    self.pad1_state & 1
                } else {
                    let b = self.pad1_shift & 1;
                    // On real 2A03, consecutive DMA halt/dummy reads at $4016 keep /OE1 low
                    // and do not re-clock the shift register until another address is accessed.
                    if !self.in_dma || prev_addr != 0x4016 {
                        self.pad1_shift = (self.pad1_shift >> 1) | 0x80;
                    }
                    b
                };
                let v = (bit & 0x01) | (self.data_bus & 0xE0);
                self.data_bus = v;
                v
            }
            0x4017 => {
                let bit = if self.pad_strobe {
                    self.pad2_state & 1
                } else {
                    let b = self.pad2_shift & 1;
                    if !self.in_dma || prev_addr != 0x4017 {
                        self.pad2_shift = (self.pad2_shift >> 1) | 0x80;
                    }
                    b
                };
                let v = (bit & 0x01) | (self.data_bus & 0xE0);
                self.data_bus = v;
                v
            }
            0x6000..=0xFFFF => {
                let mut v = self.cart.cpu_read(addr);
                // Authentic 2A03 DMC DMA bus conflict when DMC reads $xx15/$xx16/$xx17 while
                // CPU was halted on $4000-$401F (handled via explicit bus conflict helper when needed).
                if is_dmc_fetch && (prev_addr & 0xFFE0) == 0x4000 {
                    let reg = 0x4000 | (addr & 0x001F);
                    if reg == 0x4015 {
                        v = (self.apu.read_status() & 0xDF) | (v & 0x20);
                    } else if reg == 0x4016 {
                        let b = if self.pad_strobe {
                            self.pad1_state & 1
                        } else {
                            let bit = self.pad1_shift & 1;
                            self.pad1_shift = (self.pad1_shift >> 1) | 0x80;
                            bit
                        };
                        v &= 0xFE | b;
                    } else if reg == 0x4017 {
                        let b = if self.pad_strobe {
                            self.pad2_state & 1
                        } else {
                            let bit = self.pad2_shift & 1;
                            self.pad2_shift = (self.pad2_shift >> 1) | 0x80;
                            bit
                        };
                        v &= 0xFE | b;
                    }
                }
                self.data_bus = v;
                v
            }
            _ => self.data_bus,
        };

        if !is_dmc_fetch && !self.in_dma && addr != 0x4015 {
            self.internal_data_bus = val;
        }

        // Remaining 2 PPU dots + APU cycle
        self.tick_ppu_dot();
        self.tick_ppu_dot();
        self.tick_apu_one();
        val
    }

    /// Runs pending OAM DMA and/or DMC DMA transfers right before a halted CPU READ at `halted_addr`.
    /// On real 2A03 hardware, RDY only halts the CPU on READ cycles (never WRITE cycles), so
    /// e.g. `INC $4014` overwrites the pending OAM page before a single OAM DMA starts on the next read!
    fn run_pending_dmas(&mut self, halted_addr: u16) {
        self.in_dma = true;
        self.dma_interrupted_sh = true;

        if self.oam_dma_pending {
            self.oam_dma_pending = false;
            let base = (self.oam_dma_page as u16) << 8;
            // Halt cycle
            let _ = self.raw_bus_read(halted_addr, false);
            // Alignment cycle so 1st DMA read lands on a GET (even) cycle
            if (self.cpu.cycles & 1) == 0 {
                if self.apu.dmc_dma_ready() {
                    let dmc_addr = self.apu.dmc_dma_addr();
                    let sample = self.raw_bus_read(dmc_addr, true);
                    self.apu.dmc_finish_dma(sample);
                    let _ = self.raw_bus_read(halted_addr, false);
                } else {
                    let _ = self.raw_bus_read(halted_addr, false);
                }
            }
            for i in 0..256u16 {
                // If DMC DMA is ready on a GET cycle, steal this GET + 1 PUT alignment cycle
                if self.apu.dmc_dma_ready() {
                    let dmc_addr = self.apu.dmc_dma_addr();
                    let sample = self.raw_bus_read(dmc_addr, true);
                    self.apu.dmc_finish_dma(sample);
                    let _ = self.raw_bus_read(base | i, false); // PUT alignment
                }
                let byte = self.raw_bus_read(base | i, false); // GET
                self.bus_write(0x2004, byte);                  // PUT
            }
            // If DMC DMA became ready right on the final OAM write, finish it too
            if self.apu.dmc_dma_ready() {
                if (self.cpu.cycles & 1) == 0 {
                    let _ = self.raw_bus_read(halted_addr, false);
                }
                let dmc_addr = self.apu.dmc_dma_addr();
                let sample = self.raw_bus_read(dmc_addr, true);
                self.apu.dmc_finish_dma(sample);
            }
        } else if self.apu.dmc_dma_ready() {
            // Standalone DMC DMA: halt + dummy + optional alignment + GET read
            let _ = self.raw_bus_read(halted_addr, false); // halt
            let _ = self.raw_bus_read(halted_addr, false); // dummy
            if (self.cpu.cycles & 1) == 0 {
                let _ = self.raw_bus_read(halted_addr, false); // align to GET
            }
            let dmc_addr = self.apu.dmc_dma_addr();
            let sample = self.raw_bus_read(dmc_addr, true);
            self.apu.dmc_finish_dma(sample);
        }

        self.in_dma = false;
    }

    /// Executes 1 CPU read cycle: handles pending OAM/DMC DMA before the read, advances
    /// 1 CPU cycle (3 PPU dots + 1 APU cycle), and updates the CPU data bus latches.
    fn bus_read(&mut self, addr: u16) -> u8 {
        if !self.in_dma && (self.oam_dma_pending || self.apu.dmc_dma_ready()) {
            self.run_pending_dmas(addr);
        }
        self.raw_bus_read(addr, false)
    }

    /// Executes 1 CPU write cycle: advances 1 CPU cycle (3 PPU dots + 1 APU cycle),
    /// drives `val` onto the CPU data bus, and writes to the target device.
    fn bus_write(&mut self, addr: u16, val: u8) {
        self.cpu.cycles = self.cpu.cycles.wrapping_add(1);
        let is_put = (self.cpu.cycles & 1) == 1;
        self.data_bus = val;
        if !self.in_dma {
            self.internal_data_bus = val;
        }
        self.last_bus_read_addr = addr;
        // Phi1..phi2: 2 PPU dots before write latches at end of phi2
        self.tick_ppu_dot();
        self.tick_ppu_dot();

        match addr {
            0x0000..=0x1FFF => {
                self.ram[(addr & 0x07FF) as usize] = val;
            }
            0x2000..=0x3FFF => {
                self.ppu.cpu_write_reg(&mut self.cart, addr, val);
                if self.ppu.suppress_nmi {
                    self.ppu.suppress_nmi = false;
                    self.nmi_detected = false;
                    self.nmi_needs_service = false;
                }
                self.sample_nmi_edge();
            }
            0x4014 => {
                self.oam_dma_pending = true;
                self.oam_dma_page = val;
            }
            0x4016 => {
                self.pad_strobe_latch = (val & 1) != 0;
            }
            0x4000..=0x4013 | 0x4015 | 0x4017 => {
                self.apu.write_reg(addr, val, is_put);
            }
            0x6000..=0xFFFF => {
                self.cart.cpu_write(addr, val, self.cpu.cycles);
            }
            _ => {}
        }

        // Final PPU dot + APU cycle
        self.tick_ppu_dot();
        self.tick_apu_one();
    }

    // ---------------------------------------------------------------- 6502 Helpers

    #[inline]
    fn fetch_u8(&mut self) -> u8 {
        let v = self.bus_read(self.cpu.pc);
        self.cpu.pc = self.cpu.pc.wrapping_add(1);
        v
    }

    #[inline]
    fn dummy_read_pc(&mut self) {
        let _ = self.bus_read(self.cpu.pc);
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

    // Cycle-accurate addressing helpers (every helper performs all address-setup cycles
    // EXCEPT the final read/write cycle so the caller can call `poll_interrupts()` right before it!)

    #[inline]
    fn addr_zp(&mut self) -> u16 {
        self.fetch_u8() as u16
    }

    #[inline]
    fn addr_zpx(&mut self) -> u16 {
        let base = self.fetch_u8();
        let _ = self.bus_read(base as u16); // dummy read of unindexed ZP
        base.wrapping_add(self.cpu.x) as u16
    }

    #[inline]
    fn addr_zpy(&mut self) -> u16 {
        let base = self.fetch_u8();
        let _ = self.bus_read(base as u16); // dummy read of unindexed ZP
        base.wrapping_add(self.cpu.y) as u16
    }

    #[inline]
    fn addr_abs(&mut self) -> u16 {
        let lo = self.fetch_u8() as u16;
        let hi = self.fetch_u8() as u16;
        lo | (hi << 8)
    }

    /// `abs,X` for READ instructions: dummy-reads unwrapped address ONLY on page cross.
    #[inline]
    fn addr_abx_read(&mut self) -> u16 {
        let lo = self.fetch_u8();
        let hi = self.fetch_u8();
        let sum_lo = lo.wrapping_add(self.cpu.x);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.x as u16);
        if unwrapped != addr {
            let _ = self.bus_read(unwrapped);
        }
        addr
    }

    /// `abs,Y` for READ instructions: dummy-reads unwrapped address ONLY on page cross.
    #[inline]
    fn addr_aby_read(&mut self) -> u16 {
        let lo = self.fetch_u8();
        let hi = self.fetch_u8();
        let sum_lo = lo.wrapping_add(self.cpu.y);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.y as u16);
        if unwrapped != addr {
            let _ = self.bus_read(unwrapped);
        }
        addr
    }

    /// `abs,X` for WRITE/RMW instructions: ALWAYS dummy-reads unwrapped address.
    /// Returns `(addr, hi_byte, page_crossed)`.
    #[inline]
    fn addr_abx_write(&mut self) -> (u16, u8, bool) {
        let lo = self.fetch_u8();
        let hi = self.fetch_u8();
        let sum_lo = lo.wrapping_add(self.cpu.x);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.x as u16);
        let _ = self.bus_read(unwrapped);
        (addr, hi, unwrapped != addr)
    }

    /// `abs,Y` for WRITE/RMW instructions: ALWAYS dummy-reads unwrapped address.
    /// Returns `(addr, hi_byte, page_crossed)`.
    #[inline]
    fn addr_aby_write(&mut self) -> (u16, u8, bool) {
        let lo = self.fetch_u8();
        let hi = self.fetch_u8();
        let sum_lo = lo.wrapping_add(self.cpu.y);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.y as u16);
        let _ = self.bus_read(unwrapped);
        (addr, hi, unwrapped != addr)
    }

    #[inline]
    fn addr_izx(&mut self) -> u16 {
        let base = self.fetch_u8();
        let _ = self.bus_read(base as u16); // dummy read
        let ptr = base.wrapping_add(self.cpu.x);
        let lo = self.bus_read(ptr as u16) as u16;
        let hi = self.bus_read(ptr.wrapping_add(1) as u16) as u16;
        lo | (hi << 8)
    }

    /// `(zp),Y` for READ instructions: dummy-reads unwrapped address ONLY on page cross.
    #[inline]
    fn addr_izy_read(&mut self) -> u16 {
        let ptr = self.fetch_u8();
        let lo = self.bus_read(ptr as u16);
        let hi = self.bus_read(ptr.wrapping_add(1) as u16);
        let sum_lo = lo.wrapping_add(self.cpu.y);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.y as u16);
        if unwrapped != addr {
            let _ = self.bus_read(unwrapped);
        }
        addr
    }

    /// `(zp),Y` for WRITE/RMW instructions: ALWAYS dummy-reads unwrapped address.
    /// Returns `(addr, hi_byte, page_crossed)`.
    #[inline]
    fn addr_izy_write(&mut self) -> (u16, u8, bool) {
        let ptr = self.fetch_u8();
        let lo = self.bus_read(ptr as u16);
        let hi = self.bus_read(ptr.wrapping_add(1) as u16);
        let sum_lo = lo.wrapping_add(self.cpu.y);
        let unwrapped = ((hi as u16) << 8) | (sum_lo as u16);
        let addr = (((hi as u16) << 8) | (lo as u16)).wrapping_add(self.cpu.y as u16);
        let _ = self.bus_read(unwrapped);
        (addr, hi, unwrapped != addr)
    }

    #[inline]
    fn final_read(&mut self, addr: u16) -> u8 {
        self.poll_interrupts();
        self.bus_read(addr)
    }

    #[inline]
    fn final_write(&mut self, addr: u16, val: u8) {
        self.poll_interrupts();
        self.bus_write(addr, val);
    }

    #[inline]
    fn final_fetch_u8(&mut self) -> u8 {
        self.poll_interrupts();
        self.fetch_u8()
    }

    #[inline]
    fn final_dummy_pc(&mut self) {
        self.poll_interrupts();
        self.dummy_read_pc();
    }

    #[inline]
    fn rmw_op<F: FnOnce(&mut Self, u8) -> u8>(&mut self, addr: u16, op: F) {
        let val = self.bus_read(addr);
        self.bus_write(addr, val); // Authentic 6502 RMW dummy write of unmodified value!
        let new_val = op(self, val);
        self.final_write(addr, new_val);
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

    fn branch(&mut self, cond: bool) {
        // C2: poll interrupts before fetching relative offset
        let off = self.final_fetch_u8() as i8;
        if cond {
            let old = self.cpu.pc;
            let new_pc = old.wrapping_add(off as i16 as u16);
            // C3: dummy read at old PC (does NOT re-poll interrupts!)
            let _ = self.bus_read(old);
            if (old & 0xFF00) != (new_pc & 0xFF00) {
                // C4 (page cross): re-poll interrupts OR-ing with the C2 poll (real 6502 latch!),
                // then dummy read at unwrapped PC.
                self.nmi_needs_service |= self.nmi_detected;
                self.irq_needs_service |= (self.cpu.p & FLAG_I) == 0
                    && (self.cart.irq_pending() || self.apu.irq_pending());
                let unwrapped = (old & 0xFF00) | (new_pc & 0x00FF);
                let _ = self.bus_read(unwrapped);
            }
            self.cpu.pc = new_pc;
        }
    }

    /// 7-cycle hardware interrupt (NMI or IRQ) with authentic NMI hijacking of IRQ.
    fn service_hardware_interrupt(&mut self, is_nmi: bool) {
        self.dummy_read_pc(); // C1
        self.dummy_read_pc(); // C2
        let pc = self.cpu.pc;
        self.push((pc >> 8) as u8); // C3
        self.push((pc & 0xFF) as u8); // C4
        // C5: vector selection happens right before pushing P (NMI can hijack IRQ!)
        let vector = if is_nmi || self.nmi_detected {
            self.nmi_detected = false;
            0xFFFAu16
        } else {
            0xFFFEu16
        };
        let flags = (self.cpu.p | FLAG_U) & !FLAG_B;
        self.push(flags); // C5
        self.cpu.p |= FLAG_I;
        let lo = self.bus_read(vector) as u16; // C6
        let hi = self.bus_read(vector + 1) as u16; // C7
        self.cpu.pc = lo | (hi << 8);
        self.nmi_needs_service = false;
        self.irq_needs_service = false;
    }

    pub fn step_instruction(&mut self) {
        if self.cpu_jammed {
            self.tick_peripherals(2);
            return;
        }

        // Service interrupt polled at the end of the previous instruction
        if self.nmi_needs_service {
            self.nmi_needs_service = false;
            self.irq_needs_service = false;
            self.service_hardware_interrupt(true);
            return;
        }
        if self.irq_needs_service {
            self.irq_needs_service = false;
            self.service_hardware_interrupt(false);
            return;
        }

        let op = self.fetch_u8(); // C1
        match op {
            // --- Loads ---
            0xA9 => { let v = self.final_fetch_u8(); self.cpu.a = v; self.set_zn(v); }
            0xA5 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xB5 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xAD => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xBD => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xB9 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xA1 => { let a = self.addr_izx(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }
            0xB1 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.cpu.a = v; self.set_zn(v); }

            0xA2 => { let v = self.final_fetch_u8(); self.cpu.x = v; self.set_zn(v); }
            0xA6 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.x = v; self.set_zn(v); }
            0xB6 => { let a = self.addr_zpy(); let v = self.final_read(a); self.cpu.x = v; self.set_zn(v); }
            0xAE => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.x = v; self.set_zn(v); }
            0xBE => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cpu.x = v; self.set_zn(v); }

            0xA0 => { let v = self.final_fetch_u8(); self.cpu.y = v; self.set_zn(v); }
            0xA4 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.y = v; self.set_zn(v); }
            0xB4 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cpu.y = v; self.set_zn(v); }
            0xAC => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.y = v; self.set_zn(v); }
            0xBC => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cpu.y = v; self.set_zn(v); }

            // --- Stores ---
            0x85 => { let a = self.addr_zp(); self.final_write(a, self.cpu.a); }
            0x95 => { let a = self.addr_zpx(); self.final_write(a, self.cpu.a); }
            0x8D => { let a = self.addr_abs(); self.final_write(a, self.cpu.a); }
            0x9D => { let (a, _, _) = self.addr_abx_write(); self.final_write(a, self.cpu.a); }
            0x99 => { let (a, _, _) = self.addr_aby_write(); self.final_write(a, self.cpu.a); }
            0x81 => { let a = self.addr_izx(); self.final_write(a, self.cpu.a); }
            0x91 => { let (a, _, _) = self.addr_izy_write(); self.final_write(a, self.cpu.a); }

            0x86 => { let a = self.addr_zp(); self.final_write(a, self.cpu.x); }
            0x96 => { let a = self.addr_zpy(); self.final_write(a, self.cpu.x); }
            0x8E => { let a = self.addr_abs(); self.final_write(a, self.cpu.x); }

            0x84 => { let a = self.addr_zp(); self.final_write(a, self.cpu.y); }
            0x94 => { let a = self.addr_zpx(); self.final_write(a, self.cpu.y); }
            0x8C => { let a = self.addr_abs(); self.final_write(a, self.cpu.y); }

            // --- Transfers & Stack ---
            0xAA => { self.final_dummy_pc(); self.cpu.x = self.cpu.a; self.set_zn(self.cpu.x); }
            0xA8 => { self.final_dummy_pc(); self.cpu.y = self.cpu.a; self.set_zn(self.cpu.y); }
            0x8A => { self.final_dummy_pc(); self.cpu.a = self.cpu.x; self.set_zn(self.cpu.a); }
            0x98 => { self.final_dummy_pc(); self.cpu.a = self.cpu.y; self.set_zn(self.cpu.a); }
            0xBA => { self.final_dummy_pc(); self.cpu.x = self.cpu.sp; self.set_zn(self.cpu.x); }
            0x9A => { self.final_dummy_pc(); self.cpu.sp = self.cpu.x; }
            0x48 => {
                self.dummy_read_pc();
                self.poll_interrupts();
                self.push(self.cpu.a);
            }
            0x08 => {
                self.dummy_read_pc();
                self.poll_interrupts();
                self.push(self.cpu.p | FLAG_B | FLAG_U);
            }
            0x68 => {
                self.dummy_read_pc();
                let _ = self.bus_read(0x0100 | self.cpu.sp as u16);
                self.poll_interrupts();
                let v = self.pop();
                self.cpu.a = v;
                self.set_zn(v);
            }
            0x28 => {
                self.dummy_read_pc();
                let _ = self.bus_read(0x0100 | self.cpu.sp as u16);
                // PLP polls interrupts BEFORE modifying I flag (1-instruction latency!)
                self.poll_interrupts();
                let v = self.pop();
                self.cpu.p = (v & !FLAG_B) | FLAG_U;
            }

            // --- Logic ---
            0x29 => { let v = self.final_fetch_u8(); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x25 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x35 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x2D => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x3D => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x39 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x21 => { let a = self.addr_izx(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }
            0x31 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.cpu.a &= v; self.set_zn(self.cpu.a); }

            0x09 => { let v = self.final_fetch_u8(); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x05 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x15 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x0D => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x1D => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x19 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x01 => { let a = self.addr_izx(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }
            0x11 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.cpu.a |= v; self.set_zn(self.cpu.a); }

            0x49 => { let v = self.final_fetch_u8(); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x45 => { let a = self.addr_zp(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x55 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x4D => { let a = self.addr_abs(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x5D => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x59 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x41 => { let a = self.addr_izx(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }
            0x51 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.cpu.a ^= v; self.set_zn(self.cpu.a); }

            0x24 => {
                let a = self.addr_zp();
                let v = self.final_read(a);
                self.set_flag(FLAG_Z, (self.cpu.a & v) == 0);
                self.set_flag(FLAG_V, (v & 0x40) != 0);
                self.set_flag(FLAG_N, (v & 0x80) != 0);
            }
            0x2C => {
                let a = self.addr_abs();
                let v = self.final_read(a);
                self.set_flag(FLAG_Z, (self.cpu.a & v) == 0);
                self.set_flag(FLAG_V, (v & 0x40) != 0);
                self.set_flag(FLAG_N, (v & 0x80) != 0);
            }

            // --- Arithmetic & Compares ---
            0x69 => { let v = self.final_fetch_u8(); self.adc(v); }
            0x65 => { let a = self.addr_zp(); let v = self.final_read(a); self.adc(v); }
            0x75 => { let a = self.addr_zpx(); let v = self.final_read(a); self.adc(v); }
            0x6D => { let a = self.addr_abs(); let v = self.final_read(a); self.adc(v); }
            0x7D => { let a = self.addr_abx_read(); let v = self.final_read(a); self.adc(v); }
            0x79 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.adc(v); }
            0x61 => { let a = self.addr_izx(); let v = self.final_read(a); self.adc(v); }
            0x71 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.adc(v); }

            0xE9 | 0xEB => { let v = self.final_fetch_u8(); self.adc(!v); }
            0xE5 => { let a = self.addr_zp(); let v = self.final_read(a); self.adc(!v); }
            0xF5 => { let a = self.addr_zpx(); let v = self.final_read(a); self.adc(!v); }
            0xED => { let a = self.addr_abs(); let v = self.final_read(a); self.adc(!v); }
            0xFD => { let a = self.addr_abx_read(); let v = self.final_read(a); self.adc(!v); }
            0xF9 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.adc(!v); }
            0xE1 => { let a = self.addr_izx(); let v = self.final_read(a); self.adc(!v); }
            0xF1 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.adc(!v); }

            0xC9 => { let v = self.final_fetch_u8(); self.cmp(self.cpu.a, v); }
            0xC5 => { let a = self.addr_zp(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xD5 => { let a = self.addr_zpx(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xCD => { let a = self.addr_abs(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xDD => { let a = self.addr_abx_read(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xD9 => { let a = self.addr_aby_read(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xC1 => { let a = self.addr_izx(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }
            0xD1 => { let a = self.addr_izy_read(); let v = self.final_read(a); self.cmp(self.cpu.a, v); }

            0xE0 => { let v = self.final_fetch_u8(); self.cmp(self.cpu.x, v); }
            0xE4 => { let a = self.addr_zp(); let v = self.final_read(a); self.cmp(self.cpu.x, v); }
            0xEC => { let a = self.addr_abs(); let v = self.final_read(a); self.cmp(self.cpu.x, v); }

            0xC0 => { let v = self.final_fetch_u8(); self.cmp(self.cpu.y, v); }
            0xC4 => { let a = self.addr_zp(); let v = self.final_read(a); self.cmp(self.cpu.y, v); }
            0xCC => { let a = self.addr_abs(); let v = self.final_read(a); self.cmp(self.cpu.y, v); }

            // --- Inc / Dec (RMW with authentic dummy write) ---
            0xE6 | 0xF6 | 0xEE | 0xFE => {
                let a = match op {
                    0xE6 => self.addr_zp(),
                    0xF6 => self.addr_zpx(),
                    0xEE => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| { let r = v.wrapping_add(1); s.set_zn(r); r });
            }
            0xC6 | 0xD6 | 0xCE | 0xDE => {
                let a = match op {
                    0xC6 => self.addr_zp(),
                    0xD6 => self.addr_zpx(),
                    0xCE => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| { let r = v.wrapping_sub(1); s.set_zn(r); r });
            }

            0xE8 => { self.final_dummy_pc(); self.cpu.x = self.cpu.x.wrapping_add(1); self.set_zn(self.cpu.x); }
            0xC8 => { self.final_dummy_pc(); self.cpu.y = self.cpu.y.wrapping_add(1); self.set_zn(self.cpu.y); }
            0xCA => { self.final_dummy_pc(); self.cpu.x = self.cpu.x.wrapping_sub(1); self.set_zn(self.cpu.x); }
            0x88 => { self.final_dummy_pc(); self.cpu.y = self.cpu.y.wrapping_sub(1); self.set_zn(self.cpu.y); }

            // --- Shifts & Rotates ---
            0x0A => {
                self.final_dummy_pc();
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                self.cpu.a = v << 1;
                self.set_zn(self.cpu.a);
            }
            0x06 | 0x16 | 0x0E | 0x1E => {
                let a = match op {
                    0x06 => self.addr_zp(),
                    0x16 => self.addr_zpx(),
                    0x0E => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| {
                    s.set_flag(FLAG_C, (v & 0x80) != 0);
                    let r = v << 1;
                    s.set_zn(r);
                    r
                });
            }

            0x4A => {
                self.final_dummy_pc();
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 1) != 0);
                self.cpu.a = v >> 1;
                self.set_zn(self.cpu.a);
            }
            0x46 | 0x56 | 0x4E | 0x5E => {
                let a = match op {
                    0x46 => self.addr_zp(),
                    0x56 => self.addr_zpx(),
                    0x4E => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| {
                    s.set_flag(FLAG_C, (v & 1) != 0);
                    let r = v >> 1;
                    s.set_zn(r);
                    r
                });
            }

            0x2A => {
                self.final_dummy_pc();
                let carry = if (self.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 0x80) != 0);
                self.cpu.a = (v << 1) | carry;
                self.set_zn(self.cpu.a);
            }
            0x26 | 0x36 | 0x2E | 0x3E => {
                let a = match op {
                    0x26 => self.addr_zp(),
                    0x36 => self.addr_zpx(),
                    0x2E => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let carry = if (s.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                    s.set_flag(FLAG_C, (v & 0x80) != 0);
                    let r = (v << 1) | carry;
                    s.set_zn(r);
                    r
                });
            }

            0x6A => {
                self.final_dummy_pc();
                let carry = if (self.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                let v = self.cpu.a;
                self.set_flag(FLAG_C, (v & 1) != 0);
                self.cpu.a = (v >> 1) | carry;
                self.set_zn(self.cpu.a);
            }
            0x66 | 0x76 | 0x6E | 0x7E => {
                let a = match op {
                    0x66 => self.addr_zp(),
                    0x76 => self.addr_zpx(),
                    0x6E => self.addr_abs(),
                    _ => self.addr_abx_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let carry = if (s.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                    s.set_flag(FLAG_C, (v & 1) != 0);
                    let r = (v >> 1) | carry;
                    s.set_zn(r);
                    r
                });
            }

            // --- Jumps, Calls & Returns ---
            0x4C => {
                let lo = self.fetch_u8() as u16;
                let hi = self.final_fetch_u8() as u16;
                self.cpu.pc = lo | (hi << 8);
            }
            0x6C => {
                // Authentic 6502 indirect JMP ($xxFF) page-wrap bug
                let ptr = self.addr_abs();
                let lo = self.bus_read(ptr) as u16;
                let hi_addr = (ptr & 0xFF00) | ((ptr.wrapping_add(1)) & 0x00FF);
                let hi = self.final_read(hi_addr) as u16;
                self.cpu.pc = lo | (hi << 8);
            }
            0x20 => {
                // Authentic 6502 JSR cycle order:
                // C2: lo = read(PC++), C3: dummy stack read, C4: push PC_hi, C5: push PC_lo,
                // C6: hi = read(PC) (after stack pushes — crucial for JSR edge cases & open bus!)
                let lo = self.fetch_u8() as u16;
                let _ = self.bus_read(0x0100 | self.cpu.sp as u16);
                let ret = self.cpu.pc;
                self.push((ret >> 8) as u8);
                self.push((ret & 0xFF) as u8);
                let hi = self.final_read(self.cpu.pc) as u16;
                self.cpu.pc = lo | (hi << 8);
            }
            0x60 => {
                self.dummy_read_pc();
                let _ = self.bus_read(0x0100 | self.cpu.sp as u16);
                let lo = self.pop() as u16;
                let hi = self.pop() as u16;
                let addr = lo | (hi << 8);
                let _ = self.final_read(addr);
                self.cpu.pc = addr.wrapping_add(1);
            }
            0x40 => {
                self.dummy_read_pc();
                let _ = self.bus_read(0x0100 | self.cpu.sp as u16);
                // RTI restores P on C4, BEFORE C6 poll_interrupts -> zero I-flag latency!
                let p = self.pop();
                self.cpu.p = (p & !FLAG_B) | FLAG_U;
                let lo = self.pop() as u16;
                self.poll_interrupts();
                let hi = self.pop() as u16;
                self.cpu.pc = lo | (hi << 8);
            }
            0x00 => {
                // BRK (7 cycles) with authentic NMI hijacking on C5!
                let _ = self.fetch_u8(); // C2: padding byte, increments PC
                let pc = self.cpu.pc;
                self.push((pc >> 8) as u8); // C3
                self.push((pc & 0xFF) as u8); // C4
                let vector = if self.nmi_detected {
                    self.nmi_detected = false;
                    0xFFFAu16
                } else {
                    0xFFFEu16
                };
                self.push(self.cpu.p | FLAG_B | FLAG_U); // C5
                self.cpu.p |= FLAG_I;
                let lo = self.bus_read(vector) as u16; // C6
                let hi = self.bus_read(vector + 1) as u16; // C7
                self.cpu.pc = lo | (hi << 8);
                self.nmi_needs_service = false;
                self.irq_needs_service = false;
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

            // --- Flags (CLI/SEI poll interrupts BEFORE changing I flag -> 1-instruction latency!) ---
            0x18 => { self.final_dummy_pc(); self.set_flag(FLAG_C, false); }
            0x38 => { self.final_dummy_pc(); self.set_flag(FLAG_C, true); }
            0x58 => { self.final_dummy_pc(); self.set_flag(FLAG_I, false); }
            0x78 => { self.final_dummy_pc(); self.set_flag(FLAG_I, true); }
            0xB8 => { self.final_dummy_pc(); self.set_flag(FLAG_V, false); }
            0xD8 => { self.final_dummy_pc(); self.set_flag(FLAG_D, false); }
            0xF8 => { self.final_dummy_pc(); self.set_flag(FLAG_D, true); }

            // --- Official & Unofficial NOPs (all perform authentic dummy reads!) ---
            0xEA | 0x1A | 0x3A | 0x5A | 0x7A | 0xDA | 0xFA => { self.final_dummy_pc(); }
            0x80 | 0x82 | 0x89 | 0xC2 | 0xE2 => { let _ = self.final_fetch_u8(); }
            0x04 | 0x44 | 0x64 => { let a = self.addr_zp(); let _ = self.final_read(a); }
            0x14 | 0x34 | 0x54 | 0x74 | 0xD4 | 0xF4 => { let a = self.addr_zpx(); let _ = self.final_read(a); }
            0x0C => { let a = self.addr_abs(); let _ = self.final_read(a); }
            0x1C | 0x3C | 0x5C | 0x7C | 0xDC | 0xFC => { let a = self.addr_abx_read(); let _ = self.final_read(a); }

            // --- Unofficial Immediates: ANC, ASR(ALR), ARR, ANE(XAA), LXA(OAL), AXS(SBX) ---
            0x0B | 0x2B => {
                // ANC #imm
                let v = self.final_fetch_u8();
                self.cpu.a &= v;
                self.set_zn(self.cpu.a);
                self.set_flag(FLAG_C, (self.cpu.a & 0x80) != 0);
            }
            0x4B => {
                // ASR / ALR #imm: A = (A & imm) >> 1
                let v = self.final_fetch_u8();
                let t = self.cpu.a & v;
                self.set_flag(FLAG_C, (t & 1) != 0);
                self.cpu.a = t >> 1;
                self.set_zn(self.cpu.a);
            }
            0x6B => {
                // ARR #imm
                let v = self.final_fetch_u8();
                let carry = if (self.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                let r = ((self.cpu.a & v) >> 1) | carry;
                self.cpu.a = r;
                self.set_zn(r);
                self.set_flag(FLAG_C, (r & 0x40) != 0);
                self.set_flag(FLAG_V, (((r >> 6) ^ (r >> 5)) & 1) != 0);
            }
            0x8B => {
                // ANE / XAA #imm
                let v = self.final_fetch_u8();
                let r = (self.cpu.a | 0xEE) & self.cpu.x & v;
                self.cpu.a = r;
                self.set_zn(r);
            }
            0xAB => {
                // LXA / OAL #imm
                let v = self.final_fetch_u8();
                let r = (self.cpu.a | 0xEE) & v;
                self.cpu.a = r;
                self.cpu.x = r;
                self.set_zn(r);
            }
            0xCB => {
                // AXS / SBX #imm: X = (A & X) - imm (no borrow)
                let v = self.final_fetch_u8();
                let ax = self.cpu.a & self.cpu.x;
                let r = ax.wrapping_sub(v);
                self.set_flag(FLAG_C, ax >= v);
                self.cpu.x = r;
                self.set_zn(r);
            }

            // --- Unofficial Memory / Combined Ops: LAX, SAX, LAE, SH*, DCP, ISC, SLO, RLA, SRE, RRA ---
            0xA7 | 0xB7 | 0xAF | 0xBF | 0xA3 | 0xB3 => {
                let a = match op {
                    0xA7 => self.addr_zp(),
                    0xB7 => self.addr_zpy(),
                    0xAF => self.addr_abs(),
                    0xBF => self.addr_aby_read(),
                    0xA3 => self.addr_izx(),
                    _ => self.addr_izy_read(),
                };
                let v = self.final_read(a);
                self.cpu.a = v;
                self.cpu.x = v;
                self.set_zn(v);
            }
            0x87 | 0x97 | 0x8F | 0x83 => {
                let a = match op {
                    0x87 => self.addr_zp(),
                    0x97 => self.addr_zpy(),
                    0x8F => self.addr_abs(),
                    _ => self.addr_izx(),
                };
                self.final_write(a, self.cpu.a & self.cpu.x);
            }
            0xBB => {
                // LAE / LAS abs,Y
                let a = self.addr_aby_read();
                let v = self.final_read(a) & self.cpu.sp;
                self.cpu.a = v;
                self.cpu.x = v;
                self.cpu.sp = v;
                self.set_zn(v);
            }
            0x93 => {
                // SHA (zp),Y (if DMA interrupted the dummy read, `(hi + 1)` masking is dropped!)
                self.dma_interrupted_sh = false;
                let (addr, hi, crossed) = self.addr_izy_write();
                let reg = self.cpu.a & self.cpu.x;
                let val = if self.dma_interrupted_sh { reg } else { reg & hi.wrapping_add(1) };
                let write_addr = if crossed { ((val as u16) << 8) | (addr & 0x00FF) } else { addr };
                self.final_write(write_addr, val);
            }
            0x9F => {
                // SHA abs,Y
                self.dma_interrupted_sh = false;
                let (addr, hi, crossed) = self.addr_aby_write();
                let reg = self.cpu.a & self.cpu.x;
                let val = if self.dma_interrupted_sh { reg } else { reg & hi.wrapping_add(1) };
                let write_addr = if crossed { ((val as u16) << 8) | (addr & 0x00FF) } else { addr };
                self.final_write(write_addr, val);
            }
            0x9B => {
                // SHS / TAS abs,Y
                self.dma_interrupted_sh = false;
                let (addr, hi, crossed) = self.addr_aby_write();
                self.cpu.sp = self.cpu.a & self.cpu.x;
                let val = if self.dma_interrupted_sh {
                    self.cpu.sp
                } else {
                    self.cpu.sp & hi.wrapping_add(1)
                };
                let write_addr = if crossed { ((val as u16) << 8) | (addr & 0x00FF) } else { addr };
                self.final_write(write_addr, val);
            }
            0x9C => {
                // SHY abs,X
                self.dma_interrupted_sh = false;
                let (addr, hi, crossed) = self.addr_abx_write();
                let val = if self.dma_interrupted_sh {
                    self.cpu.y
                } else {
                    self.cpu.y & hi.wrapping_add(1)
                };
                let write_addr = if crossed { ((val as u16) << 8) | (addr & 0x00FF) } else { addr };
                self.final_write(write_addr, val);
            }
            0x9E => {
                // SHX abs,Y
                self.dma_interrupted_sh = false;
                let (addr, hi, crossed) = self.addr_aby_write();
                let val = if self.dma_interrupted_sh {
                    self.cpu.x
                } else {
                    self.cpu.x & hi.wrapping_add(1)
                };
                let write_addr = if crossed { ((val as u16) << 8) | (addr & 0x00FF) } else { addr };
                self.final_write(write_addr, val);
            }

            0xC7 | 0xD7 | 0xCF | 0xDF | 0xDB | 0xC3 | 0xD3 => {
                // DCP
                let a = match op {
                    0xC7 => self.addr_zp(),
                    0xD7 => self.addr_zpx(),
                    0xCF => self.addr_abs(),
                    0xDF => self.addr_abx_write().0,
                    0xDB => self.addr_aby_write().0,
                    0xC3 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let r = v.wrapping_sub(1);
                    s.cmp(s.cpu.a, r);
                    r
                });
            }
            0xE7 | 0xF7 | 0xEF | 0xFF | 0xFB | 0xE3 | 0xF3 => {
                // ISC / ISB
                let a = match op {
                    0xE7 => self.addr_zp(),
                    0xF7 => self.addr_zpx(),
                    0xEF => self.addr_abs(),
                    0xFF => self.addr_abx_write().0,
                    0xFB => self.addr_aby_write().0,
                    0xE3 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let r = v.wrapping_add(1);
                    s.adc(!r);
                    r
                });
            }
            0x07 | 0x17 | 0x0F | 0x1F | 0x1B | 0x03 | 0x13 => {
                // SLO
                let a = match op {
                    0x07 => self.addr_zp(),
                    0x17 => self.addr_zpx(),
                    0x0F => self.addr_abs(),
                    0x1F => self.addr_abx_write().0,
                    0x1B => self.addr_aby_write().0,
                    0x03 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    s.set_flag(FLAG_C, (v & 0x80) != 0);
                    let r = v << 1;
                    s.cpu.a |= r;
                    s.set_zn(s.cpu.a);
                    r
                });
            }
            0x27 | 0x37 | 0x2F | 0x3F | 0x3B | 0x23 | 0x33 => {
                // RLA
                let a = match op {
                    0x27 => self.addr_zp(),
                    0x37 => self.addr_zpx(),
                    0x2F => self.addr_abs(),
                    0x3F => self.addr_abx_write().0,
                    0x3B => self.addr_aby_write().0,
                    0x23 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let carry = if (s.cpu.p & FLAG_C) != 0 { 1 } else { 0 };
                    s.set_flag(FLAG_C, (v & 0x80) != 0);
                    let r = (v << 1) | carry;
                    s.cpu.a &= r;
                    s.set_zn(s.cpu.a);
                    r
                });
            }
            0x47 | 0x57 | 0x4F | 0x5F | 0x5B | 0x43 | 0x53 => {
                // SRE
                let a = match op {
                    0x47 => self.addr_zp(),
                    0x57 => self.addr_zpx(),
                    0x4F => self.addr_abs(),
                    0x5F => self.addr_abx_write().0,
                    0x5B => self.addr_aby_write().0,
                    0x43 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    s.set_flag(FLAG_C, (v & 1) != 0);
                    let r = v >> 1;
                    s.cpu.a ^= r;
                    s.set_zn(s.cpu.a);
                    r
                });
            }
            0x67 | 0x77 | 0x6F | 0x7F | 0x7B | 0x63 | 0x73 => {
                // RRA
                let a = match op {
                    0x67 => self.addr_zp(),
                    0x77 => self.addr_zpx(),
                    0x6F => self.addr_abs(),
                    0x7F => self.addr_abx_write().0,
                    0x7B => self.addr_aby_write().0,
                    0x63 => self.addr_izx(),
                    _ => self.addr_izy_write().0,
                };
                self.rmw_op(a, |s, v| {
                    let carry = if (s.cpu.p & FLAG_C) != 0 { 0x80 } else { 0 };
                    s.set_flag(FLAG_C, (v & 1) != 0);
                    let r = (v >> 1) | carry;
                    s.adc(r);
                    r
                });
            }

            // Hardware JAM/KIL opcodes (commonly hit when pulling a cartridge live!)
            0x02 | 0x12 | 0x22 | 0x32 | 0x42 | 0x52 | 0x62 | 0x72 | 0x92 | 0xB2 | 0xD2 | 0xF2 => {
                self.cpu_jammed = true;
                self.tick_peripherals(1);
            }
        }
    }
}
