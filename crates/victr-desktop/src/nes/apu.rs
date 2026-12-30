//! Bare-metal Ricoh RP2A03 APU (Audio Processing Unit).
//!
//! Implements all 5 authentic NES sound channels (Pulse 1, Pulse 2, Triangle, Noise, DMC),
//! the 4-step/5-step Frame Counter, the real nonlinear resistor-ladder 2A03 DAC mixer, and
//! NES hardware output analog filtering (90 Hz HPF + 440 Hz HPF + 14 kHz LPF) feeding
//! stereo 48 kHz samples directly into ViCTR's CRT television speaker DSP.

use serde::{Deserialize, Serialize};

const CPU_CLOCK_HZ: f64 = 1_789_773.0;

const LENGTH_TABLE: [u8; 32] = [
    10, 254, 20, 2, 40, 4, 80, 6, 160, 8, 60, 10, 14, 12, 26, 14,
    12, 16, 24, 18, 48, 20, 96, 22, 192, 24, 72, 26, 16, 28, 32, 30,
];

const DUTY_TABLE: [[u8; 8]; 4] = [
    [0, 1, 0, 0, 0, 0, 0, 0],
    [0, 1, 1, 0, 0, 0, 0, 0],
    [0, 1, 1, 1, 1, 0, 0, 0],
    [1, 0, 0, 1, 1, 1, 1, 1],
];

const TRIANGLE_SEQ: [u8; 32] = [
    15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

const NOISE_PERIODS: [u16; 16] = [
    4, 8, 16, 32, 64, 96, 128, 160, 202, 254, 380, 508, 762, 1016, 2034, 4068,
];

const DMC_PERIODS: [u16; 16] = [
    428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54,
];

#[derive(Clone, Default, Serialize, Deserialize)]
struct Envelope {
    start: bool,
    loop_flag: bool,
    constant: bool,
    volume: u8,
    divider: u8,
    decay: u8,
}

impl Envelope {
    fn clock(&mut self) {
        if self.start {
            self.start = false;
            self.decay = 15;
            self.divider = self.volume;
        } else if self.divider == 0 {
            self.divider = self.volume;
            if self.decay > 0 {
                self.decay -= 1;
            } else if self.loop_flag {
                self.decay = 15;
            }
        } else {
            self.divider -= 1;
        }
    }

    #[inline]
    fn output(&self) -> u8 {
        if self.constant { self.volume } else { self.decay }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Pulse {
    is_pulse1: bool,
    enabled: bool,
    duty: u8,
    duty_pos: u8,
    length_halt: bool,
    length_counter: u8,
    env: Envelope,
    sweep_enabled: bool,
    sweep_period: u8,
    sweep_negate: bool,
    sweep_shift: u8,
    sweep_reload: bool,
    sweep_divider: u8,
    timer_period: u16,
    timer_val: u16,
}

impl Pulse {
    fn new(is_pulse1: bool) -> Self {
        Self { is_pulse1, ..Default::default() }
    }

    fn sweep_target(&self) -> u16 {
        let delta = self.timer_period >> self.sweep_shift;
        if self.sweep_negate {
            let sub = if self.is_pulse1 { delta.wrapping_add(1) } else { delta };
            self.timer_period.saturating_sub(sub)
        } else {
            self.timer_period.wrapping_add(delta)
        }
    }

    fn sweep_muting(&self) -> bool {
        self.timer_period < 8 || (!self.sweep_negate && self.sweep_target() > 0x7FF)
    }

    fn clock_timer(&mut self) {
        if self.timer_val == 0 {
            self.timer_val = self.timer_period;
            self.duty_pos = (self.duty_pos + 1) & 7;
        } else {
            self.timer_val -= 1;
        }
    }

    fn clock_length(&mut self) {
        if !self.length_halt && self.length_counter > 0 {
            self.length_counter -= 1;
        }
    }

    fn clock_sweep(&mut self) {
        let target = self.sweep_target();
        if self.sweep_divider == 0 && self.sweep_enabled && self.sweep_shift > 0 && !self.sweep_muting() {
            self.timer_period = target;
        }
        if self.sweep_divider == 0 || self.sweep_reload {
            self.sweep_divider = self.sweep_period;
            self.sweep_reload = false;
        } else {
            self.sweep_divider -= 1;
        }
    }

    #[inline]
    fn output(&self) -> u8 {
        if !self.enabled || self.length_counter == 0 || self.sweep_muting() {
            return 0;
        }
        if DUTY_TABLE[self.duty as usize][self.duty_pos as usize] != 0 {
            self.env.output()
        } else {
            0
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Triangle {
    enabled: bool,
    control: bool,
    linear_reload_val: u8,
    linear_counter: u8,
    linear_reload: bool,
    length_counter: u8,
    timer_period: u16,
    timer_val: u16,
    seq_pos: u8,
}

impl Triangle {
    fn clock_timer(&mut self) {
        if self.timer_val == 0 {
            self.timer_val = self.timer_period;
            if self.length_counter > 0 && self.linear_counter > 0 && self.timer_period >= 2 {
                self.seq_pos = (self.seq_pos + 1) & 31;
            }
        } else {
            self.timer_val -= 1;
        }
    }

    fn clock_linear(&mut self) {
        if self.linear_reload {
            self.linear_counter = self.linear_reload_val;
        } else if self.linear_counter > 0 {
            self.linear_counter -= 1;
        }
        if !self.control {
            self.linear_reload = false;
        }
    }

    fn clock_length(&mut self) {
        if !self.control && self.length_counter > 0 {
            self.length_counter -= 1;
        }
    }

    #[inline]
    fn output(&self) -> u8 {
        if !self.enabled || self.timer_period < 2 {
            return 0;
        }
        TRIANGLE_SEQ[self.seq_pos as usize]
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Noise {
    enabled: bool,
    length_halt: bool,
    length_counter: u8,
    env: Envelope,
    mode: bool,
    timer_period: u16,
    timer_val: u16,
    shift_reg: u16,
}

impl Default for Noise {
    fn default() -> Self {
        Self {
            enabled: false,
            length_halt: false,
            length_counter: 0,
            env: Envelope::default(),
            mode: false,
            timer_period: NOISE_PERIODS[0],
            timer_val: 0,
            shift_reg: 1,
        }
    }
}

impl Noise {
    fn clock_timer(&mut self) {
        if self.timer_val == 0 {
            self.timer_val = self.timer_period.saturating_sub(1);
            let bit = if self.mode { (self.shift_reg >> 6) & 1 } else { (self.shift_reg >> 1) & 1 };
            let feedback = (self.shift_reg & 1) ^ bit;
            self.shift_reg = (self.shift_reg >> 1) | (feedback << 14);
        } else {
            self.timer_val -= 1;
        }
    }

    fn clock_length(&mut self) {
        if !self.length_halt && self.length_counter > 0 {
            self.length_counter -= 1;
        }
    }

    #[inline]
    fn output(&self) -> u8 {
        if !self.enabled || self.length_counter == 0 || (self.shift_reg & 1) != 0 {
            0
        } else {
            self.env.output()
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Dmc {
    irq_enabled: bool,
    irq_flag: bool,
    loop_flag: bool,
    timer_period: u16,
    timer_val: u16,
    output_level: u8,
    sample_addr: u16,
    sample_len: u16,
    cur_addr: u16,
    bytes_remaining: u16,
    sample_buf: u8,
    sample_buf_empty: bool,
    shift_reg: u8,
    bits_remaining: u8,
    silence: bool,
    #[serde(default)]
    dma_pending: bool,
    #[serde(default)]
    dma_load_delay: u8,
    #[serde(default)]
    enable_delay: u8,
    #[serde(default)]
    dma_is_reload: bool,
}

impl Default for Dmc {
    fn default() -> Self {
        Self {
            irq_enabled: false,
            irq_flag: false,
            loop_flag: false,
            timer_period: DMC_PERIODS[0],
            timer_val: DMC_PERIODS[0] - 1,
            output_level: 0,
            sample_addr: 0xC000,
            sample_len: 1,
            cur_addr: 0xC000,
            bytes_remaining: 0,
            sample_buf: 0,
            sample_buf_empty: true,
            shift_reg: 0,
            bits_remaining: 8,
            silence: true,
            dma_pending: false,
            dma_load_delay: 0,
            enable_delay: 0,
            dma_is_reload: false,
        }
    }
}

impl Dmc {
    fn restart(&mut self) {
        self.cur_addr = self.sample_addr;
        self.bytes_remaining = self.sample_len;
    }

    fn clock(&mut self) {
        if self.enable_delay > 0 {
            self.enable_delay -= 1;
        }
        if self.dma_load_delay > 0 {
            self.dma_load_delay -= 1;
            if self.dma_load_delay == 0 && self.sample_buf_empty && self.bytes_remaining > 0 {
                self.dma_pending = true;
                self.dma_is_reload = false;
            }
        }
        if self.timer_val == 0 {
            self.timer_val = self.timer_period.saturating_sub(1);
            if !self.silence {
                if (self.shift_reg & 1) != 0 {
                    if self.output_level <= 125 {
                        self.output_level += 2;
                    }
                } else if self.output_level >= 2 {
                    self.output_level -= 2;
                }
            }
            self.shift_reg >>= 1;
            if self.bits_remaining > 0 {
                self.bits_remaining -= 1;
            }
            if self.bits_remaining == 0 {
                self.bits_remaining = 8;
                if self.sample_buf_empty {
                    self.silence = true;
                } else {
                    self.silence = false;
                    self.shift_reg = self.sample_buf;
                    self.sample_buf_empty = true;
                    if self.bytes_remaining > 0 {
                        self.dma_pending = true;
                        self.dma_is_reload = true;
                        self.dma_load_delay = 0;
                    }
                }
            }
        } else {
            self.timer_val -= 1;
        }
    }

    fn finish_dma(&mut self, byte: u8) {
        self.dma_pending = false;
        self.dma_is_reload = false;
        self.sample_buf = byte;
        self.sample_buf_empty = false;
        self.cur_addr = if self.cur_addr == 0xFFFF { 0x8000 } else { self.cur_addr + 1 };
        if self.bytes_remaining > 0 {
            self.bytes_remaining -= 1;
            if self.bytes_remaining == 0 {
                if self.loop_flag {
                    self.restart();
                } else if self.irq_enabled {
                    self.irq_flag = true;
                }
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Apu {
    p1: Pulse,
    p2: Pulse,
    tri: Triangle,
    noise: Noise,
    dmc: Dmc,
    frame_mode_5: bool,
    irq_inhibit: bool,
    frame_irq: bool,
    #[serde(default)]
    frame_irq_glitch: bool,
    #[serde(default)]
    clear_frame_irq_on_get: bool,
    #[serde(default)]
    frame_reset_delay: u8,
    cycle: u64,
    frame_cycle: u32,

    // Downsampler & analog NES output filters (90 Hz HPF + 440 Hz HPF + 14 kHz LPF)
    sample_rate: f64,
    sample_accum: f64,
    mix_sum: f64,
    mix_cnt: u32,
    hp90_prev_x: f32,
    hp90_prev_y: f32,
    hp440_prev_x: f32,
    hp440_prev_y: f32,
    lp14k_prev_y: f32,
    #[serde(skip)]
    pub out_stereo: Vec<f32>,
}

impl Apu {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            p1: Pulse::new(true),
            p2: Pulse::new(false),
            tri: Triangle::default(),
            noise: Noise::default(),
            dmc: Dmc::default(),
            frame_mode_5: false,
            irq_inhibit: false,
            frame_irq: false,
            frame_irq_glitch: false,
            clear_frame_irq_on_get: false,
            frame_reset_delay: 0,
            cycle: 0,
            frame_cycle: 0,
            sample_rate: sample_rate.max(8000.0),
            sample_accum: 0.0,
            mix_sum: 0.0,
            mix_cnt: 0,
            hp90_prev_x: 0.0,
            hp90_prev_y: 0.0,
            hp440_prev_x: 0.0,
            hp440_prev_y: 0.0,
            lp14k_prev_y: 0.0,
            out_stereo: Vec::with_capacity(2048),
        }
    }

    pub fn irq_pending(&self) -> bool {
        self.frame_irq || self.dmc.irq_flag
    }

    #[inline]
    pub fn dmc_dma_ready(&self) -> bool {
        self.dmc.dma_pending && self.dmc.enable_delay == 0
    }

    #[inline]
    pub fn dmc_dma_addr(&self) -> u16 {
        self.dmc.cur_addr
    }

    #[inline]
    pub fn dmc_finish_dma(&mut self, byte: u8) {
        self.dmc.finish_dma(byte);
    }

    pub fn read_status(&mut self) -> u8 {
        let mut s = 0u8;
        if self.p1.length_counter > 0 { s |= 0x01; }
        if self.p2.length_counter > 0 { s |= 0x02; }
        if self.tri.length_counter > 0 { s |= 0x04; }
        if self.noise.length_counter > 0 { s |= 0x08; }
        if self.dmc.bytes_remaining > 0 { s |= 0x10; }
        if self.frame_irq || self.frame_irq_glitch { s |= 0x40; }
        if self.dmc.irq_flag { s |= 0x80; }
        // Real 2A03 clears bit 6 (frame_irq) on the next PUT->GET transition, not immediately!
        self.clear_frame_irq_on_get = true;
        s
    }

    pub fn write_reg(&mut self, addr: u16, val: u8, is_put_cycle: bool) {
        match addr {
            0x4000 => {
                self.p1.duty = (val >> 6) & 3;
                self.p1.length_halt = (val & 0x20) != 0;
                self.p1.env.loop_flag = self.p1.length_halt;
                self.p1.env.constant = (val & 0x10) != 0;
                self.p1.env.volume = val & 0x0F;
            }
            0x4001 => {
                self.p1.sweep_enabled = (val & 0x80) != 0;
                self.p1.sweep_period = (val >> 4) & 7;
                self.p1.sweep_negate = (val & 0x08) != 0;
                self.p1.sweep_shift = val & 7;
                self.p1.sweep_reload = true;
            }
            0x4002 => {
                self.p1.timer_period = (self.p1.timer_period & 0xFF00) | (val as u16);
            }
            0x4003 => {
                self.p1.timer_period = (self.p1.timer_period & 0x00FF) | (((val & 7) as u16) << 8);
                if self.p1.enabled {
                    self.p1.length_counter = LENGTH_TABLE[(val >> 3) as usize];
                }
                self.p1.duty_pos = 0;
                self.p1.env.start = true;
            }
            0x4004 => {
                self.p2.duty = (val >> 6) & 3;
                self.p2.length_halt = (val & 0x20) != 0;
                self.p2.env.loop_flag = self.p2.length_halt;
                self.p2.env.constant = (val & 0x10) != 0;
                self.p2.env.volume = val & 0x0F;
            }
            0x4005 => {
                self.p2.sweep_enabled = (val & 0x80) != 0;
                self.p2.sweep_period = (val >> 4) & 7;
                self.p2.sweep_negate = (val & 0x08) != 0;
                self.p2.sweep_shift = val & 7;
                self.p2.sweep_reload = true;
            }
            0x4006 => {
                self.p2.timer_period = (self.p2.timer_period & 0xFF00) | (val as u16);
            }
            0x4007 => {
                self.p2.timer_period = (self.p2.timer_period & 0x00FF) | (((val & 7) as u16) << 8);
                if self.p2.enabled {
                    self.p2.length_counter = LENGTH_TABLE[(val >> 3) as usize];
                }
                self.p2.duty_pos = 0;
                self.p2.env.start = true;
            }
            0x4008 => {
                self.tri.control = (val & 0x80) != 0;
                self.tri.linear_reload_val = val & 0x7F;
            }
            0x400A => {
                self.tri.timer_period = (self.tri.timer_period & 0xFF00) | (val as u16);
            }
            0x400B => {
                self.tri.timer_period = (self.tri.timer_period & 0x00FF) | (((val & 7) as u16) << 8);
                if self.tri.enabled {
                    self.tri.length_counter = LENGTH_TABLE[(val >> 3) as usize];
                }
                self.tri.linear_reload = true;
            }
            0x400C => {
                self.noise.length_halt = (val & 0x20) != 0;
                self.noise.env.loop_flag = self.noise.length_halt;
                self.noise.env.constant = (val & 0x10) != 0;
                self.noise.env.volume = val & 0x0F;
            }
            0x400E => {
                self.noise.mode = (val & 0x80) != 0;
                self.noise.timer_period = NOISE_PERIODS[(val & 0x0F) as usize];
            }
            0x400F => {
                if self.noise.enabled {
                    self.noise.length_counter = LENGTH_TABLE[(val >> 3) as usize];
                }
                self.noise.env.start = true;
            }
            0x4010 => {
                self.dmc.irq_enabled = (val & 0x80) != 0;
                if !self.dmc.irq_enabled {
                    self.dmc.irq_flag = false;
                }
                self.dmc.loop_flag = (val & 0x40) != 0;
                self.dmc.timer_period = DMC_PERIODS[(val & 0x0F) as usize];
            }
            0x4011 => {
                self.dmc.output_level = val & 0x7F;
            }
            0x4012 => {
                self.dmc.sample_addr = 0xC000 | ((val as u16) << 6);
            }
            0x4013 => {
                self.dmc.sample_len = ((val as u16) << 4) | 1;
            }
            0x4015 => {
                self.p1.enabled = (val & 0x01) != 0;
                if !self.p1.enabled { self.p1.length_counter = 0; }
                self.p2.enabled = (val & 0x02) != 0;
                if !self.p2.enabled { self.p2.length_counter = 0; }
                self.tri.enabled = (val & 0x04) != 0;
                if !self.tri.enabled { self.tri.length_counter = 0; }
                self.noise.enabled = (val & 0x08) != 0;
                if !self.noise.enabled { self.noise.length_counter = 0; }
                self.dmc.irq_flag = false;
                if (val & 0x10) == 0 {
                    self.dmc.bytes_remaining = 0;
                    self.dmc.dma_load_delay = 0;
                    self.dmc.enable_delay = 0;
                } else if self.dmc.bytes_remaining == 0 {
                    self.dmc.restart();
                    // DMC enable takes 2 cycles (PUT write) or 3 cycles (GET write) before a DMA can start
                    // (+1 because this write cycle's own `tick()` immediately decrements it)
                    let dly = if is_put_cycle { 3 } else { 4 };
                    self.dmc.enable_delay = dly;
                    if self.dmc.sample_buf_empty && !self.dmc.dma_pending {
                        self.dmc.dma_load_delay = dly;
                    }
                }
            }
            0x4017 => {
                self.frame_mode_5 = (val & 0x80) != 0;
                self.irq_inhibit = (val & 0x40) != 0;
                if self.irq_inhibit {
                    self.frame_irq = false;
                }
                // Real 2A03 resets frame counter 3 cycles after PUT write, 4 cycles after GET write!
                self.frame_reset_delay = if is_put_cycle { 3 } else { 4 };
            }
            _ => {}
        }
    }

    fn clock_quarter_frame(&mut self) {
        self.p1.env.clock();
        self.p2.env.clock();
        self.tri.clock_linear();
        self.noise.env.clock();
    }

    fn clock_half_frame(&mut self) {
        self.p1.clock_length();
        self.p1.clock_sweep();
        self.p2.clock_length();
        self.p2.clock_sweep();
        self.tri.clock_length();
        self.noise.clock_length();
    }

    /// Advances the APU by 1 CPU cycle (1.789773 MHz).
    /// `is_put_cycle` is true on odd CPU cycles (PUT), false on even CPU cycles (GET).
    pub fn tick(&mut self, is_put_cycle: bool) {
        self.cycle = self.cycle.wrapping_add(1);

        // Clear frame IRQ on PUT -> GET transition (end of PUT cycle)
        if is_put_cycle && self.clear_frame_irq_on_get {
            self.frame_irq = false;
            self.clear_frame_irq_on_get = false;
        }

        // Triangle, Noise & DMC clock every CPU cycle; Pulse clocks every 2 CPU cycles.
        self.tri.clock_timer();
        self.noise.clock_timer();
        self.dmc.clock();
        if (self.cycle & 1) == 0 {
            self.p1.clock_timer();
            self.p2.clock_timer();
        }

        // Delayed $4017 frame counter reset (3 cycles on PUT write, 4 cycles on GET write)
        if self.frame_reset_delay > 0 {
            self.frame_reset_delay -= 1;
            if self.frame_reset_delay == 0 {
                self.frame_cycle = 0;
                if self.frame_mode_5 {
                    self.clock_quarter_frame();
                    self.clock_half_frame();
                }
                // Skip incrementing frame_cycle on the exact reset cycle
                self.mix_sample();
                return;
            }
        }

        self.frame_cycle += 1;

        // Frame sequencer (exact NTSC CPU cycle thresholds)
        if !self.frame_mode_5 {
            match self.frame_cycle {
                7457 => self.clock_quarter_frame(),
                14913 => {
                    self.clock_quarter_frame();
                    self.clock_half_frame();
                }
                22371 => self.clock_quarter_frame(),
                29828 => {
                    // Status bit 6 becomes visible at 29828; actual IRQ line asserts at 29829.
                    self.frame_irq_glitch = true;
                }
                29829 => {
                    self.clock_quarter_frame();
                    self.clock_half_frame();
                    self.frame_irq_glitch = true;
                    if !self.irq_inhibit {
                        self.frame_irq = true;
                    }
                }
                29830 => {
                    self.frame_irq_glitch = false;
                    if !self.irq_inhibit {
                        self.frame_irq = true;
                    }
                    self.frame_cycle = 0;
                }
                _ => {}
            }
        } else {
            match self.frame_cycle {
                7457 => self.clock_quarter_frame(),
                14913 => {
                    self.clock_quarter_frame();
                    self.clock_half_frame();
                }
                22371 => self.clock_quarter_frame(),
                37281 => {
                    self.clock_quarter_frame();
                    self.clock_half_frame();
                }
                37282 => {
                    self.frame_cycle = 0;
                }
                _ => {}
            }
        }

        self.mix_sample();
    }

    #[inline]
    fn mix_sample(&mut self) {

        // Authentic nonlinear RP2A03 DAC mixing
        let p_sum = (self.p1.output() + self.p2.output()) as f64;
        let pulse_out = if p_sum > 0.0 {
            95.88 / ((8128.0 / p_sum) + 100.0)
        } else {
            0.0
        };
        let t = self.tri.output() as f64;
        let n = self.noise.output() as f64;
        let d = self.dmc.output_level as f64;
        let tnd_in = (t / 8227.0) + (n / 12241.0) + (d / 22638.0);
        let tnd_out = if tnd_in > 0.0 {
            159.79 / ((1.0 / tnd_in) + 100.0)
        } else {
            0.0
        };
        self.mix_sum += pulse_out + tnd_out;
        self.mix_cnt += 1;

        self.sample_accum += self.sample_rate;
        if self.sample_accum >= CPU_CLOCK_HZ {
            self.sample_accum -= CPU_CLOCK_HZ;
            let raw = (self.mix_sum / self.mix_cnt.max(1) as f64) as f32;
            self.mix_sum = 0.0;
            self.mix_cnt = 0;

            // Real NES motherboard output RC filters (90 Hz HPF -> 440 Hz HPF -> 14 kHz LPF)
            let y1 = 0.9883 * (self.hp90_prev_y + raw - self.hp90_prev_x);
            self.hp90_prev_x = raw;
            self.hp90_prev_y = y1;

            let y2 = 0.9456 * (self.hp440_prev_y + y1 - self.hp440_prev_x);
            self.hp440_prev_x = y1;
            self.hp440_prev_y = y2;

            let y3 = self.lp14k_prev_y + 0.65 * (y2 - self.lp14k_prev_y);
            self.lp14k_prev_y = y3;

            let s = (y3 * 1.45).clamp(-0.98, 0.98);
            self.out_stereo.push(s);
            self.out_stereo.push(s);
        }
    }
}
