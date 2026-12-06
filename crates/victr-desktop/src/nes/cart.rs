//! iNES 1.0 / NES 2.0 cartridge loader and hardware mappers.
//!
//! Covers >90% of the commercial & homebrew NES library:
//! - Mapper 0  (NROM)        — Super Mario Bros., Donkey Kong, Excitebike, Balloon Fight
//! - Mapper 1  (MMC1/SxROM)  — Zelda, Metroid, Mega Man 2, Final Fantasy, Tetris, Dr. Mario
//! - Mapper 2  (UxROM)       — Mega Man, Castlevania, Contra, DuckTales, Metal Gear
//! - Mapper 3  (CNROM)       — Gradius, Arkanoid, Adventure Island, Paperboy
//! - Mapper 4  (MMC3/TxROM)  — Super Mario Bros. 2 & 3, Mega Man 3-6, Kirby, Ninja Gaiden II/III
//! - Mapper 7  (AxROM)       — Battletoads, Marble Madness, Wizards & Warriors
//! - Mapper 9  (MMC2)        — Mike Tyson's Punch-Out!!
//! - Mapper 10 (MMC4)        — Fire Emblem, Famicom Wars
//! - Mapper 11 (Color Dreams) / Mapper 66 (GxROM) / Mapper 71 (Camerica)

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mirroring {
    Horizontal,
    Vertical,
    SingleScreenLo,
    SingleScreenHi,
    FourScreen,
}

/// Physical state of the 72-pin cartridge edge connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CartBusState {
    #[default]
    Seated,
    /// Crooked / dirty edge connector: corrupts CHR pattern address & data pins (and optional PRG bit)
    /// while keeping the console live — classic NES "tilted cartridge" hardware glitching!
    Tilted {
        chr_mask: u16,
        data_xor: u8,
        prg_bit_mask: u8,
    },
    /// Physically pulled out of the slot while powered on: PRG & CHR buses float open!
    Pulled,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cartridge {
    #[serde(skip)]
    pub prg_rom: Vec<u8>,
    #[serde(skip)]
    pub chr_rom: Vec<u8>,
    pub chr_ram: Vec<u8>,
    pub prg_ram: Vec<u8>,
    pub has_chr_ram: bool,
    pub has_battery: bool,
    pub mapper: u16,
    pub mirroring: Mirroring,
    #[serde(default)]
    pub bus_state: CartBusState,

    // Mapper 1 (MMC1)
    mmc1_shift: u8,
    mmc1_ctrl: u8,
    mmc1_chr0: u8,
    mmc1_chr1: u8,
    mmc1_prg: u8,
    mmc1_last_write_cycle: u64,

    // Mapper 2 / 3 / 7 / 11 / 66 / 71
    bank_prg: u8,
    bank_chr: u8,

    // Mapper 4 (MMC3)
    mmc3_bank_select: u8,
    mmc3_regs: [u8; 8],
    mmc3_irq_latch: u8,
    mmc3_irq_counter: u8,
    mmc3_irq_reload: bool,
    mmc3_irq_enabled: bool,
    mmc3_irq_pending: bool,
    mmc3_prg_ram_protect: u8,

    // Mapper 9 / 10 (MMC2 / MMC4)
    mmc2_prg: u8,
    mmc2_chr_fd0: u8,
    mmc2_chr_fe0: u8,
    mmc2_chr_fd1: u8,
    mmc2_chr_fe1: u8,
    mmc2_latch0: u8, // 0 = FD, 1 = FE
    mmc2_latch1: u8,
}

impl Cartridge {
    pub fn from_ines(data: &[u8]) -> Result<Self, String> {
        if data.len() < 16 || &data[0..4] != b"NES\x1a" {
            return Err("Not a valid iNES (.nes) ROM file.".into());
        }
        let flags6 = data[6];
        let flags7 = data[7];
        let is_nes2 = (flags7 & 0x0C) == 0x08;

        let mapper_lo = (flags6 >> 4) as u16;
        let mapper_hi = (flags7 & 0xF0) as u16;
        let mapper = if is_nes2 {
            mapper_lo | mapper_hi | (((data[8] & 0x0F) as u16) << 8)
        } else {
            mapper_lo | mapper_hi
        };

        let mut prg_banks_16k = data[4] as usize;
        let mut chr_banks_8k = data[5] as usize;
        if is_nes2 {
            let prg_msb = (data[9] & 0x0F) as usize;
            let chr_msb = ((data[9] >> 4) & 0x0F) as usize;
            if prg_msb < 0x0F {
                prg_banks_16k |= prg_msb << 8;
            }
            if chr_msb < 0x0F {
                chr_banks_8k |= chr_msb << 8;
            }
        }
        if prg_banks_16k == 0 {
            return Err("iNES ROM has 0 PRG-ROM banks.".into());
        }

        let has_trainer = (flags6 & 0x04) != 0;
        let has_battery = (flags6 & 0x02) != 0;
        let mirroring = if (flags6 & 0x08) != 0 {
            Mirroring::FourScreen
        } else if (flags6 & 0x01) != 0 {
            Mirroring::Vertical
        } else {
            Mirroring::Horizontal
        };

        let prg_start = 16 + if has_trainer { 512 } else { 0 };
        let prg_size = prg_banks_16k * 16384;
        let chr_size = chr_banks_8k * 8192;
        if data.len() < prg_start + prg_size {
            return Err(format!(
                "Truncated iNES ROM: expected at least {} bytes, got {}.",
                prg_start + prg_size,
                data.len()
            ));
        }

        let prg_rom = data[prg_start..prg_start + prg_size].to_vec();
        let chr_end = (prg_start + prg_size + chr_size).min(data.len());
        let has_chr_ram = chr_size == 0;
        let chr_rom = if has_chr_ram {
            Vec::new()
        } else {
            let mut v = data[prg_start + prg_size..chr_end].to_vec();
            if v.len() < chr_size {
                v.resize(chr_size, 0);
            }
            v
        };
        let chr_ram = if has_chr_ram { vec![0u8; 8192] } else { Vec::new() };

        if !matches!(mapper, 0 | 1 | 2 | 3 | 4 | 7 | 9 | 10 | 11 | 66 | 71) {
            return Err(format!(
                "Mapper {mapper} is not yet supported by Built-in Bare-Metal NES (switch NES core to Mesen in Settings)."
            ));
        }

        Ok(Self {
            prg_rom,
            chr_rom,
            chr_ram,
            prg_ram: vec![0u8; 8192],
            has_chr_ram,
            has_battery,
            mapper,
            mirroring: if mapper == 7 {
                Mirroring::SingleScreenLo
            } else {
                mirroring
            },
            bus_state: CartBusState::Seated,
            mmc1_shift: 0x10,
            mmc1_ctrl: 0x0C,
            mmc1_chr0: 0,
            mmc1_chr1: 0,
            mmc1_prg: 0,
            mmc1_last_write_cycle: 0,
            bank_prg: 0,
            bank_chr: 0,
            mmc3_bank_select: 0,
            mmc3_regs: [0, 2, 4, 5, 6, 7, 0, 1],
            mmc3_irq_latch: 0,
            mmc3_irq_counter: 0,
            mmc3_irq_reload: false,
            mmc3_irq_enabled: false,
            mmc3_irq_pending: false,
            mmc3_prg_ram_protect: 0x80,
            mmc2_prg: 0,
            mmc2_chr_fd0: 0,
            mmc2_chr_fe0: 0,
            mmc2_chr_fd1: 0,
            mmc2_chr_fe1: 0,
            mmc2_latch0: 1,
            mmc2_latch1: 1,
        })
    }

    /// Restores read-only ROM slices after deserializing a save state.
    pub fn restore_roms(&mut self, prg_rom: Vec<u8>, chr_rom: Vec<u8>) {
        self.prg_rom = prg_rom;
        self.chr_rom = chr_rom;
    }

    #[inline]
    fn prg_banks_16k(&self) -> usize {
        (self.prg_rom.len() / 16384).max(1)
    }

    #[inline]
    fn prg_banks_8k(&self) -> usize {
        (self.prg_rom.len() / 8192).max(1)
    }

    #[inline]
    fn chr_len(&self) -> usize {
        if self.has_chr_ram {
            self.chr_ram.len().max(1)
        } else {
            self.chr_rom.len().max(1)
        }
    }

    #[inline]
    fn read_chr_byte(&self, offset: usize) -> u8 {
        if self.has_chr_ram {
            self.chr_ram[offset % self.chr_ram.len()]
        } else if !self.chr_rom.is_empty() {
            self.chr_rom[offset % self.chr_rom.len()]
        } else {
            0
        }
    }

    #[inline]
    fn write_chr_byte(&mut self, offset: usize, val: u8) {
        if self.has_chr_ram && !self.chr_ram.is_empty() {
            let len = self.chr_ram.len();
            self.chr_ram[offset % len] = val;
        }
    }

    pub fn cpu_read(&self, addr: u16) -> u8 {
        match self.bus_state {
            CartBusState::Pulled => {
                // Real NES open-bus capacitance returns the high byte of the address bus.
                return (addr >> 8) as u8;
            }
            CartBusState::Tilted { prg_bit_mask, .. } => {
                if prg_bit_mask != 0 && (addr & 0x0007) == 0x0005 {
                    let base = self.cpu_read_seated(addr);
                    return base ^ prg_bit_mask;
                }
            }
            CartBusState::Seated => {}
        }
        self.cpu_read_seated(addr)
    }

    fn cpu_read_seated(&self, addr: u16) -> u8 {
        if (0x6000..=0x7FFF).contains(&addr) {
            return self.prg_ram[(addr - 0x6000) as usize];
        }
        if addr < 0x8000 {
            return 0;
        }
        let prg_len = self.prg_rom.len();
        let off = (addr - 0x8000) as usize;
        match self.mapper {
            0 | 3 => {
                // NROM / CNROM: 16KB mirrored or 32KB direct
                self.prg_rom[off % prg_len]
            }
            1 => {
                // MMC1
                let mode = (self.mmc1_ctrl >> 2) & 0x03;
                let n16 = self.prg_banks_16k();
                let bank = (self.mmc1_prg & 0x0F) as usize;
                let idx = match mode {
                    0 | 1 => {
                        let b32 = (bank & !1) % n16;
                        (b32 * 16384 + off) % prg_len
                    }
                    2 => {
                        if addr < 0xC000 {
                            off % prg_len
                        } else {
                            ((bank % n16) * 16384 + (addr - 0xC000) as usize) % prg_len
                        }
                    }
                    _ => {
                        if addr < 0xC000 {
                            ((bank % n16) * 16384 + off) % prg_len
                        } else {
                            ((n16 - 1) * 16384 + (addr - 0xC000) as usize) % prg_len
                        }
                    }
                };
                self.prg_rom[idx]
            }
            2 | 71 => {
                // UxROM / Camerica: switchable 16KB at $8000, fixed last 16KB at $C000
                let n16 = self.prg_banks_16k();
                if addr < 0xC000 {
                    let b = (self.bank_prg as usize) % n16;
                    self.prg_rom[b * 16384 + off]
                } else {
                    self.prg_rom[(n16 - 1) * 16384 + (addr - 0xC000) as usize]
                }
            }
            4 => {
                // MMC3: 4 × 8KB PRG banks
                let n8 = self.prg_banks_8k();
                let prg_mode = (self.mmc3_bank_select & 0x40) != 0;
                let r6 = (self.mmc3_regs[6] as usize) % n8;
                let r7 = (self.mmc3_regs[7] as usize) % n8;
                let second_last = n8.saturating_sub(2);
                let last = n8.saturating_sub(1);
                let bank = match addr {
                    0x8000..=0x9FFF => if prg_mode { second_last } else { r6 },
                    0xA000..=0xBFFF => r7,
                    0xC000..=0xDFFF => if prg_mode { r6 } else { second_last },
                    _ => last,
                };
                self.prg_rom[bank * 8192 + (addr as usize & 0x1FFF)]
            }
            7 | 11 | 66 => {
                // AxROM / Color Dreams / GxROM: 32KB PRG bank switching
                let n32 = (prg_len / 32768).max(1);
                let b = (self.bank_prg as usize) % n32;
                self.prg_rom[(b * 32768 + off) % prg_len]
            }
            9 => {
                // MMC2 (Punch-Out!!): 8KB switchable at $8000, last 3 × 8KB fixed at $A000-$FFFF
                let n8 = self.prg_banks_8k();
                let bank = match addr {
                    0x8000..=0x9FFF => (self.mmc2_prg as usize) % n8,
                    0xA000..=0xBFFF => n8.saturating_sub(3),
                    0xC000..=0xDFFF => n8.saturating_sub(2),
                    _ => n8.saturating_sub(1),
                };
                self.prg_rom[bank * 8192 + (addr as usize & 0x1FFF)]
            }
            10 => {
                // MMC4: 16KB switchable at $8000, fixed last 16KB at $C000
                let n16 = self.prg_banks_16k();
                if addr < 0xC000 {
                    let b = (self.mmc2_prg as usize) % n16;
                    self.prg_rom[b * 16384 + off]
                } else {
                    self.prg_rom[(n16 - 1) * 16384 + (addr - 0xC000) as usize]
                }
            }
            _ => self.prg_rom[off % prg_len],
        }
    }

    pub fn cpu_write(&mut self, addr: u16, val: u8, cpu_cycle: u64) {
        if self.bus_state == CartBusState::Pulled {
            return;
        }
        if (0x6000..=0x7FFF).contains(&addr) {
            self.prg_ram[(addr - 0x6000) as usize] = val;
            return;
        }
        if addr < 0x8000 {
            return;
        }
        match self.mapper {
            0 => {}
            1 => {
                // MMC1 consecutive-cycle write filter (ignore back-to-back dummy writes from RMW instructions)
                if val & 0x80 != 0 {
                    self.mmc1_shift = 0x10;
                    self.mmc1_ctrl |= 0x0C;
                    self.mmc1_last_write_cycle = cpu_cycle;
                    return;
                }
                if cpu_cycle.saturating_sub(self.mmc1_last_write_cycle) < 2 {
                    return;
                }
                self.mmc1_last_write_cycle = cpu_cycle;
                let complete = (self.mmc1_shift & 1) != 0;
                self.mmc1_shift = (self.mmc1_shift >> 1) | ((val & 1) << 4);
                if complete {
                    let reg = self.mmc1_shift & 0x1F;
                    match addr {
                        0x8000..=0x9FFF => {
                            self.mmc1_ctrl = reg;
                            self.mirroring = match reg & 0x03 {
                                0 => Mirroring::SingleScreenLo,
                                1 => Mirroring::SingleScreenHi,
                                2 => Mirroring::Vertical,
                                _ => Mirroring::Horizontal,
                            };
                        }
                        0xA000..=0xBFFF => self.mmc1_chr0 = reg,
                        0xC000..=0xDFFF => self.mmc1_chr1 = reg,
                        _ => self.mmc1_prg = reg,
                    }
                    self.mmc1_shift = 0x10;
                }
            }
            2 => {
                self.bank_prg = val & 0x0F;
            }
            3 => {
                self.bank_chr = val & 0x0F;
            }
            4 => {
                let even = (addr & 1) == 0;
                match addr {
                    0x8000..=0x9FFF => {
                        if even {
                            self.mmc3_bank_select = val;
                        } else {
                            let idx = (self.mmc3_bank_select & 0x07) as usize;
                            self.mmc3_regs[idx] = val;
                        }
                    }
                    0xA000..=0xBFFF => {
                        if even {
                            if self.mirroring != Mirroring::FourScreen {
                                self.mirroring = if (val & 1) != 0 {
                                    Mirroring::Horizontal
                                } else {
                                    Mirroring::Vertical
                                };
                            }
                        } else {
                            self.mmc3_prg_ram_protect = val;
                        }
                    }
                    0xC000..=0xDFFF => {
                        if even {
                            self.mmc3_irq_latch = val;
                        } else {
                            self.mmc3_irq_reload = true;
                        }
                    }
                    _ => {
                        if even {
                            self.mmc3_irq_enabled = false;
                            self.mmc3_irq_pending = false;
                        } else {
                            self.mmc3_irq_enabled = true;
                        }
                    }
                }
            }
            7 => {
                self.bank_prg = val & 0x07;
                self.mirroring = if (val & 0x10) != 0 {
                    Mirroring::SingleScreenHi
                } else {
                    Mirroring::SingleScreenLo
                };
            }
            9 | 10 => match addr {
                0xA000..=0xAFFF => self.mmc2_prg = val & 0x0F,
                0xB000..=0xBFFF => self.mmc2_chr_fd0 = val & 0x1F,
                0xC000..=0xCFFF => self.mmc2_chr_fe0 = val & 0x1F,
                0xD000..=0xDFFF => self.mmc2_chr_fd1 = val & 0x1F,
                0xE000..=0xEFFF => self.mmc2_chr_fe1 = val & 0x1F,
                0xF000..=0xFFFF => {
                    self.mirroring = if (val & 1) != 0 {
                        Mirroring::Horizontal
                    } else {
                        Mirroring::Vertical
                    };
                }
                _ => {}
            },
            11 => {
                self.bank_prg = val & 0x03;
                self.bank_chr = (val >> 4) & 0x0F;
            }
            66 => {
                self.bank_prg = (val >> 4) & 0x03;
                self.bank_chr = val & 0x03;
            }
            71 => {
                if addr >= 0xC000 {
                    self.bank_prg = val & 0x0F;
                } else if (0x9000..=0x9FFF).contains(&addr) {
                    self.mirroring = if (val & 0x10) != 0 {
                        Mirroring::SingleScreenHi
                    } else {
                        Mirroring::SingleScreenLo
                    };
                }
            }
            _ => {}
        }
    }

    fn map_chr_offset(&self, addr: u16) -> usize {
        let a = (addr & 0x1FFF) as usize;
        let len = self.chr_len();
        match self.mapper {
            0 | 2 | 7 | 71 => a % len,
            1 => {
                let chr_4k = (self.mmc1_ctrl & 0x10) != 0;
                if chr_4k {
                    if a < 0x1000 {
                        ((self.mmc1_chr0 as usize) * 4096 + a) % len
                    } else {
                        ((self.mmc1_chr1 as usize) * 4096 + (a - 0x1000)) % len
                    }
                } else {
                    (((self.mmc1_chr0 & !1) as usize) * 4096 + a) % len
                }
            }
            3 | 11 | 66 => ((self.bank_chr as usize) * 8192 + a) % len,
            4 => {
                let inv = (self.mmc3_bank_select & 0x80) != 0;
                let eff = if inv { a ^ 0x1000 } else { a };
                let off = match eff {
                    0x0000..=0x07FF => ((self.mmc3_regs[0] & !1) as usize) * 1024 + (eff & 0x07FF),
                    0x0800..=0x0FFF => ((self.mmc3_regs[1] & !1) as usize) * 1024 + (eff & 0x07FF),
                    0x1000..=0x13FF => (self.mmc3_regs[2] as usize) * 1024 + (eff & 0x03FF),
                    0x1400..=0x17FF => (self.mmc3_regs[3] as usize) * 1024 + (eff & 0x03FF),
                    0x1800..=0x1BFF => (self.mmc3_regs[4] as usize) * 1024 + (eff & 0x03FF),
                    _ => (self.mmc3_regs[5] as usize) * 1024 + (eff & 0x03FF),
                };
                off % len
            }
            9 | 10 => {
                if a < 0x1000 {
                    let b = if self.mmc2_latch0 == 0 { self.mmc2_chr_fd0 } else { self.mmc2_chr_fe0 };
                    ((b as usize) * 4096 + a) % len
                } else {
                    let b = if self.mmc2_latch1 == 0 { self.mmc2_chr_fd1 } else { self.mmc2_chr_fe1 };
                    ((b as usize) * 4096 + (a - 0x1000)) % len
                }
            }
            _ => a % len,
        }
    }

    pub fn ppu_read(&mut self, addr: u16) -> u8 {
        match self.bus_state {
            CartBusState::Pulled => {
                // Multiplexed PPU AD0..AD7 pins float open and read back the low address byte,
                // producing the iconic crisp vertical/diagonal striped garbage tiles of a pulled NES cart!
                return (addr & 0xFF) as u8;
            }
            CartBusState::Tilted { chr_mask, data_xor, .. } => {
                let a = (addr ^ chr_mask) & 0x1FFF;
                let val = self.read_chr_byte(self.map_chr_offset(a));
                return val ^ data_xor;
            }
            CartBusState::Seated => {}
        }
        let a = addr & 0x1FFF;
        let val = self.read_chr_byte(self.map_chr_offset(a));
        // MMC2 / MMC4 post-fetch latch switching
        if self.mapper == 9 {
            match a {
                0x0FD8 => self.mmc2_latch0 = 0,
                0x0FE8 => self.mmc2_latch0 = 1,
                0x1FD8..=0x1FDF => self.mmc2_latch1 = 0,
                0x1FE8..=0x1FEF => self.mmc2_latch1 = 1,
                _ => {}
            }
        } else if self.mapper == 10 {
            match a {
                0x0FD8..=0x0FDF => self.mmc2_latch0 = 0,
                0x0FE8..=0x0FEF => self.mmc2_latch0 = 1,
                0x1FD8..=0x1FDF => self.mmc2_latch1 = 0,
                0x1FE8..=0x1FEF => self.mmc2_latch1 = 1,
                _ => {}
            }
        }
        val
    }

    pub fn ppu_write(&mut self, addr: u16, val: u8) {
        if self.bus_state == CartBusState::Pulled {
            return;
        }
        let off = self.map_chr_offset(addr & 0x1FFF);
        self.write_chr_byte(off, val);
    }

    /// Called by the PPU on dot 260 of every visible & pre-render scanline when rendering is enabled.
    pub fn clock_scanline_irq(&mut self) {
        if self.bus_state == CartBusState::Pulled || self.mapper != 4 {
            return;
        }
        if self.mmc3_irq_counter == 0 || self.mmc3_irq_reload {
            self.mmc3_irq_counter = self.mmc3_irq_latch;
            self.mmc3_irq_reload = false;
        } else {
            self.mmc3_irq_counter = self.mmc3_irq_counter.wrapping_sub(1);
        }
        if self.mmc3_irq_counter == 0 && self.mmc3_irq_enabled {
            self.mmc3_irq_pending = true;
        }
    }

    pub fn irq_pending(&self) -> bool {
        self.bus_state != CartBusState::Pulled && self.mapper == 4 && self.mmc3_irq_pending
    }
}
