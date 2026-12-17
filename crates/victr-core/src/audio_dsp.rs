//! The TV's sound path, driven by the same knobs as the picture:
//! source audio (from mpv) -> VCR linear audio track -> RF FM sound carrier
//! (hiss, threshold clicks, static, mistuning, buzz, hum) -> TV amplifier and
//! cabinet speaker -> flyback whine, degauss buzz, power crackle -> output.
//!
//! Output goes to the first sound player found (pacat / pw-cat / aplay / mpv),
//! fed raw 48 kHz stereo 16-bit samples over a pipe.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

pub const RATE: f32 = 48000.0;
pub const BLOCK: usize = 256;

/// Ring buffer that mpv's decoded audio is written into (interleaved stereo f32).
pub struct AudioRing {
    buf: Mutex<VecDeque<f32>>,
    cap: usize,
    session: AtomicU64,
}

impl AudioRing {
    pub fn new() -> Arc<Self> {
        // 45 ms stereo ring (4,320 floats = 2,160 frames): generous enough to avoid
        // startup/HTTP underruns while keeping DSP lip-sync latency tight.
        let cap = (RATE * 0.045) as usize * 2;
        Arc::new(AudioRing {
            buf: Mutex::new(VecDeque::with_capacity(cap + 1024)),
            cap,
            session: AtomicU64::new(0),
        })
    }
    /// Claims exclusive ownership of the ring for a new player instance and clears
    /// any leftover samples from the previous player so teardown can never wipe
    /// the new stream's audio.
    pub fn begin_session(&self) -> u64 {
        let id = self.session.fetch_add(1, Ordering::SeqCst) + 1;
        self.buf.lock().unwrap().clear();
        id
    }
    /// Blocks while the ring is full (this is what paces mpv to real time).
    #[cfg(test)]
    pub fn push_s16(&self, bytes: &[u8], stop: &AtomicBool) {
        let cur = self.session.load(Ordering::Relaxed);
        self.push_s16_session(cur, bytes, stop);
    }
    /// Like `push_s16`, but aborts immediately if a newer player session has started.
    pub fn push_s16_session(&self, session: u64, bytes: &[u8], stop: &AtomicBool) {
        let mut i = 0;
        while i + 1 < bytes.len() {
            loop {
                if stop.load(Ordering::Relaxed) || self.session.load(Ordering::Relaxed) != session {
                    return;
                }
                if self.buf.lock().unwrap().len() < self.cap {
                    break;
                }
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::sleep(Duration::from_millis(1));
                #[cfg(target_arch = "wasm32")]
                return;
            }
            let mut b = self.buf.lock().unwrap();
            if self.session.load(Ordering::Relaxed) != session {
                return;
            }
            while i + 1 < bytes.len() && b.len() < self.cap + 512 {
                b.push_back(i16::from_le_bytes([bytes[i], bytes[i + 1]]) as f32 / 32768.0);
                i += 2;
            }
        }
    }
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.buf.lock().unwrap().len()
    }
    pub fn clear_session(&self, session: u64) {
        let mut b = self.buf.lock().unwrap();
        if self.session.load(Ordering::Relaxed) == session {
            b.clear();
        }
    }
    /// Non-blocking real-time push for 60 Hz emulators (drops oldest excess if buffer
    /// temporarily overflows so gameplay timing stays locked at exact console FPS).
    pub fn push_f32_session_realtime(&self, session: u64, samples: &[f32]) {
        if samples.is_empty() || self.session.load(Ordering::Relaxed) != session {
            return;
        }
        let mut b = self.buf.lock().unwrap();
        if self.session.load(Ordering::Relaxed) != session {
            return;
        }
        let max_len = self.cap + 512;
        if b.len() + samples.len() > max_len {
            let drop_n = (b.len() + samples.len() - max_len + 1) & !1;
            for _ in 0..drop_n.min(b.len()) {
                b.pop_front();
            }
        }
        b.extend(samples.iter().copied());
    }
    fn pop_frame(&self, b: &mut std::sync::MutexGuard<'_, VecDeque<f32>>) -> Option<(f32, f32)> {
        if b.len() >= 2 {
            let l = b.pop_front().unwrap();
            let r = b.pop_front().unwrap();
            Some((l, r))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioParams {
    pub enabled: bool,
    pub volume: f32,
    pub tv_speaker: bool,
    pub mono: bool,
    pub screen_inches: f32,
    pub whine: f32,
    pub power_on: bool,
    pub warm: f32,
    pub degauss_t: f32,
    pub channel_switch_t: f32,
    pub whack_t: f32,
    pub splash_static: f32,
    pub bleed_hum: f32,
    pub ping_seq: u32,
    pub ping_kind: u8,
    pub tick_seq: u32,
    pub tick_kind: u8,
    pub test_tone: bool,
    // RF
    pub rf: bool,
    pub snr_db: f32,
    pub fine_tune: f32,
    pub ghost: f32,
    pub hum: f32,
    pub impulse: f32,
    pub extra_noise: f32,
    // VCR
    pub vcr: bool,
    pub tape_bw_khz: f32,
    pub tape_wear: f32,
    pub tracking: f32,
    pub dropouts: f32,
    pub wow: f32,
    pub head_switch: f32,
    pub shuttle: f32,       // 0..1 VHS FF/RW picture-search active intensity
    pub shuttle_speed: f32, // 0..1 normalized shuttle speed for capstan/motor pitch
    // aging
    pub age: f32,
    pub ripple: f32,
}

impl Default for AudioParams {
    fn default() -> Self {
        AudioParams {
            enabled: true,
            volume: 0.5,
            tv_speaker: true,
            mono: true,
            screen_inches: 14.0,
            whine: 0.2,
            power_on: true,
            warm: 1.0,
            degauss_t: 10.0,
            channel_switch_t: 10.0,
            whack_t: 10.0,
            splash_static: 0.0,
            bleed_hum: 0.0,
            ping_seq: 0,
            ping_kind: 0,
            tick_seq: 0,
            tick_kind: 0,
            test_tone: false,
            rf: false,
            snr_db: 60.0,
            fine_tune: 0.0,
            ghost: 0.0,
            hum: 0.0,
            impulse: 0.0,
            extra_noise: 0.0,
            vcr: false,
            tape_bw_khz: 10.0,
            tape_wear: 0.0,
            tracking: 0.0,
            dropouts: 0.0,
            wow: 0.0,
            head_switch: 0.0,
            shuttle: 0.0,
            shuttle_speed: 0.0,
            age: 0.0,
            ripple: 0.0,
        }
    }
}

// ------------------------------------------------------------------ DSP blocks

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn set(&mut self, kind: u8, f: f32, q: f32, gain_db: f32) {
        let f = f.clamp(10.0, RATE * 0.45);
        let w = std::f32::consts::TAU * f / RATE;
        let (sn, cs) = (w.sin(), w.cos());
        let alpha = sn / (2.0 * q);
        let a = 10f32.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            0 => ((1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha), // low-pass
            1 => ((1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha), // high-pass
            _ => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a), // peak
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

struct OnePole {
    a: f32,
    y: f32,
}
impl OnePole {
    fn new(fc: f32) -> Self {
        OnePole { a: 1.0 - (-std::f32::consts::TAU * fc / RATE).exp(), y: 0.0 }
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        self.y += self.a * (x - self.y);
        self.y
    }
}

pub struct Processor {
    t: f64,
    rng: u64,
    // VCR
    delay: Vec<f32>,
    dpos: usize,
    tape_lp: [Biquad; 2],
    tape_hp: Biquad,
    hiss_hp: Biquad,
    dropout_env: f32,
    dropout_left: usize,
    // RF
    deemph: OnePole,
    static_lp: OnePole,
    click_env: f32,
    click_sign: f32,
    buzz_lp: OnePole,
    // speaker
    spk_hp: [Biquad; 2],
    spk_peak: Biquad,
    spk_lp: [Biquad; 2],
    cfg_key: (i32, i32, i32),
    // power, degauss & electrostatic crackle
    inited: bool,
    gain: f32,
    was_on: bool,
    last_degauss_t: f32,
    last_cs_t: f32,
    last_whack_t: f32,
    dg_local: f32,
    cs_local: f32,
    whack_local: f32,
    last_ping_seq: u32,
    ping_local: f32,
    ping_kind: u8,
    last_tick_seq: u32,
    tick_local: f32,
    tick_kind: u8,
    tick_pitch: f32,
    crackle: f32,
    spark_env_l: f32,
    spark_env_r: f32,
    spark_decay: f32,
    crackle_hp_l: Biquad,
    crackle_hp_r: Biquad,
}

impl Processor {
    pub fn new() -> Self {
        let mut crackle_hp_l = Biquad::default();
        let mut crackle_hp_r = Biquad::default();
        crackle_hp_l.set(1, 3800.0, 0.8, 0.0);
        crackle_hp_r.set(1, 3800.0, 0.8, 0.0);
        Processor {
            t: 0.0,
            rng: 0x9e37_79b9_7f4a_7c15,
            delay: vec![0.0; 4096],
            dpos: 0,
            tape_lp: [Biquad::default(); 2],
            tape_hp: Biquad::default(),
            hiss_hp: Biquad::default(),
            dropout_env: 1.0,
            dropout_left: 0,
            deemph: OnePole::new(2122.0), // 75 µs de-emphasis
            static_lp: OnePole::new(6000.0),
            click_env: 0.0,
            click_sign: 1.0,
            buzz_lp: OnePole::new(3000.0),
            spk_hp: [Biquad::default(); 2],
            spk_peak: Biquad::default(),
            spk_lp: [Biquad::default(); 2],
            cfg_key: (-1, -1, -1),
            inited: false,
            gain: 0.0,
            was_on: false,
            last_degauss_t: 10.0,
            last_cs_t: 10.0,
            last_whack_t: 10.0,
            dg_local: 10.0,
            cs_local: 10.0,
            whack_local: 10.0,
            last_ping_seq: 0,
            ping_local: 10.0,
            ping_kind: 0,
            last_tick_seq: 0,
            tick_local: 10.0,
            tick_kind: 0,
            tick_pitch: 1.0,
            crackle: 0.0,
            spark_env_l: 0.0,
            spark_env_r: 0.0,
            spark_decay: 0.94,
            crackle_hp_l,
            crackle_hp_r,
        }
    }

    #[inline]
    fn rnd(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32) / ((1u64 << 24) as f32)
    }
    #[inline]
    fn noise(&mut self) -> f32 {
        // approximately gaussian (sum of uniforms)
        (self.rnd() + self.rnd() + self.rnd() + self.rnd() - 2.0) * 1.2
    }

    fn configure(&mut self, p: &AudioParams) {
        let key = ((p.tape_bw_khz * 10.0) as i32, p.screen_inches as i32, p.tv_speaker as i32);
        if key == self.cfg_key {
            return;
        }
        self.cfg_key = key;
        let bw = p.tape_bw_khz * 1000.0;
        self.tape_lp[0].set(0, bw, 0.54, 0.0);
        self.tape_lp[1].set(0, bw, 1.31, 0.0);
        self.tape_hp.set(1, 90.0, 0.7, 0.0);
        self.hiss_hp.set(1, 2500.0, 0.7, 0.0);
        // A bigger cabinet holds a bigger speaker: lower bass cutoff, wider treble.
        let size = ((p.screen_inches - 9.0) / 27.0).clamp(0.0, 1.0);
        let f_low = 220.0 - 150.0 * size;
        let f_high = 5500.0 + 6500.0 * size;
        self.spk_hp[0].set(1, f_low, 0.7, 0.0);
        self.spk_hp[1].set(1, f_low * 0.8, 0.9, 0.0);
        self.spk_peak.set(2, f_low * 1.4, 1.6, 5.0 - 2.0 * size);
        self.spk_lp[0].set(0, f_high, 0.7, 0.0);
        self.spk_lp[1].set(0, f_high * 1.2, 0.9, 0.0);
    }

    pub fn process(&mut self, p: &AudioParams, ring: &AudioRing, out: &mut [i16]) {
        self.configure(p);
        let n = out.len() / 2;
        let dt = 1.0 / RATE as f64;

        // derived per-block quantities
        let snr = p.snr_db;
        // FM sound: ~20 dB of FM improvement above the threshold (~10 dB CNR)
        let hiss = if p.rf { (10f32.powf(-(snr + 18.0) / 20.0) * 0.8).min(0.02) } else { 0.0 };
        let sig_gain = if p.rf { smooth(-10.0, 6.0, snr) } else { 1.0 };
        let static_amp = if p.rf { 0.6 * (1.0 - smooth(-6.0, 9.0, snr)) } else { 0.0 };
        let click_rate = if p.rf { 250.0 * (-((snr - 4.0) / 5.0).powi(2)).exp() } else { 0.0 } + p.impulse * 18.0;
        let buzz_amp = if p.rf { 0.045 * p.fine_tune.abs() + 0.025 * (1.0 - smooth(5.0, 25.0, snr)) } else { 0.0 };
        let detune_dist = p.fine_tune * 0.8;
        let track_err = if p.vcr { p.tracking.abs() } else { 0.0 };
        let track_noise = ((track_err - 0.05) * 2.6).clamp(0.0, 1.0);
        let off_target = if p.power_on && p.enabled { smooth(0.14, 0.38, p.warm) } else { 0.0 };

        if !self.inited {
            self.inited = true;
            self.was_on = p.power_on;
            self.last_degauss_t = p.degauss_t;
            self.last_cs_t = p.channel_switch_t;
            self.last_whack_t = p.whack_t;
            self.last_ping_seq = p.ping_seq;
            self.last_tick_seq = p.tick_seq;
            if p.power_on && p.degauss_t >= 0.0 && p.degauss_t < 0.08 {
                self.crackle = 0.85;
                self.dg_local = p.degauss_t;
            }
            if p.channel_switch_t >= 0.0 && p.channel_switch_t < 0.05 {
                self.cs_local = p.channel_switch_t;
            }
            if p.whack_t >= 0.0 && p.whack_t < 0.05 {
                self.whack_local = p.whack_t;
            }
        } else {
            // Static electricity discharge/charge crackle on power switch or fresh degauss.
            // Advance one-shot chassis events (degauss, tuner click, whack) on our own
            // sample-accurate timers so pre-filling the OS audio pipe on startup or running
            // multiple audio blocks per UI frame never loops `t = 0` into a loud buzz/tone.
            if p.power_on != self.was_on {
                self.was_on = p.power_on;
                self.crackle = 1.0;
            }
            if p.degauss_t >= 0.0
                && (p.degauss_t < self.last_degauss_t - 0.05
                    || (p.degauss_t < 0.05 && self.last_degauss_t > 0.2))
            {
                self.crackle = self.crackle.max(0.75);
                self.dg_local = p.degauss_t;
            }
            if p.channel_switch_t >= 0.0
                && (p.channel_switch_t < self.last_cs_t - 0.03
                    || (p.channel_switch_t < 0.04 && self.last_cs_t > 0.15))
            {
                self.cs_local = p.channel_switch_t;
            }
            if p.whack_t >= 0.0
                && (p.whack_t < self.last_whack_t - 0.03
                    || (p.whack_t < 0.04 && self.last_whack_t > 0.15))
            {
                self.whack_local = p.whack_t;
            }
            if p.ping_seq != self.last_ping_seq {
                self.last_ping_seq = p.ping_seq;
                self.ping_local = 0.0;
                self.ping_kind = p.ping_kind;
            }
            if p.tick_seq != self.last_tick_seq {
                self.last_tick_seq = p.tick_seq;
                self.tick_local = 0.0;
                self.tick_kind = p.tick_kind;
                // Subtle organic +-4.5% pitch micro-variation per character
                let h = p.tick_seq.wrapping_mul(2654435761) ^ 0x9E37_79B9;
                let u = ((h >> 16) & 0xFF) as f32 / 255.0;
                self.tick_pitch = 0.955 + 0.090 * u;
            }
            self.last_degauss_t = p.degauss_t;
            self.last_cs_t = p.channel_switch_t;
            self.last_whack_t = p.whack_t;
            self.last_ping_seq = p.ping_seq;
            self.last_tick_seq = p.tick_seq;
        }
        let inv_rate = 1.0 / RATE;

        let mut b = ring.buf.lock().unwrap();
        for i in 0..n {
            self.t += dt;
            let t = self.t as f32;
            // ---- source
            let (mut l, mut r) = ring.pop_frame(&mut b).unwrap_or((0.0, 0.0));
            if p.test_tone {
                let s = 0.12 * (std::f32::consts::TAU * 1000.0 * t).sin();
                l += s;
                r += s;
            }

            // ---- VCR linear audio track (mono)
            if p.vcr {
                let m = 0.5 * (l + r);
                // wow (capstan ~0.5 Hz) and flutter (~9 Hz) as a modulated delay line
                let d_ms = 6.0
                    + p.wow * (1.6 * (std::f32::consts::TAU * 0.55 * t).sin() + 0.25 * (std::f32::consts::TAU * 9.3 * t).sin());
                let d = (d_ms * 0.001 * RATE).clamp(1.0, 4000.0);
                let len = self.delay.len();
                self.delay[self.dpos] = m;
                let rp = (self.dpos as f32 - d + len as f32) % len as f32;
                let i0 = rp.floor() as usize;
                let fr = rp - i0 as f32;
                let mut x = self.delay[i0 % len] * (1.0 - fr) + self.delay[(i0 + 1) % len] * fr;
                self.dpos = (self.dpos + 1) % len;
                x = self.tape_hp.run(x);
                x = self.tape_lp[0].run(x);
                x = self.tape_lp[1].run(x);
                // tape saturation
                x = (x * 1.4).tanh() / 1.4;
                // dropouts: oxide gaps make the level dip
                if self.dropout_left == 0 && self.rnd() < p.dropouts * (1.0 + 6.0 * track_noise) * 1.5 / RATE {
                    self.dropout_left = (RATE * (0.015 + 0.06 * self.rnd())) as usize;
                }
                let target = if self.dropout_left > 0 {
                    self.dropout_left -= 1;
                    0.15
                } else {
                    1.0
                };
                self.dropout_env += (target - self.dropout_env) * 0.01;
                x *= self.dropout_env;
                // tape hiss
                let h = self.noise();
                x += self.hiss_hp.run(h) * (0.004 + 0.025 * p.tape_wear);
                // mistracking: noise bursts buzzing at the head-switching rate (29.97 Hz)
                if track_noise > 0.0 {
                    let gate = ((std::f32::consts::TAU * 29.97 * t).sin() * 0.5 + 0.5).powf(6.0);
                    x += self.noise() * track_noise * 0.25 * gate;
                    x *= 1.0 - 0.6 * track_noise * gate;
                }
                if p.head_switch > 0.0 {
                    let ph = (t * 29.97).fract();
                    if ph < 0.004 {
                        x += p.head_switch * 0.01 * self.noise();
                    }
                }
                l = x;
                r = x;
            }

            // ---- VHS FF / RW shuttle audio (works on all profiles):
            // Real VCRs mute linear/Hi-Fi program audio during picture search while a soft
            // capstan/head-drum whirr and rhythmic guard-band noise bursts bleed through.
            if p.shuttle > 0.005 {
                let s_amt = p.shuttle.clamp(0.0, 1.0);
                let duck = (1.0 - s_amt * 0.92).max(0.0);
                l *= duck;
                r *= duck;
                let motor_hz = 118.0 + 96.0 * p.shuttle_speed;
                let whirr = (std::f32::consts::TAU * motor_hz * t).sin() * 0.014
                    + (std::f32::consts::TAU * motor_hz * 2.02 * t).sin() * 0.007;
                let bar_hz = 12.0 + 18.0 * p.shuttle_speed;
                let bar_gate = ((std::f32::consts::TAU * bar_hz * t).sin() * 0.5 + 0.5).powf(3.0);
                let rasp = self.noise() * (0.012 + 0.032 * bar_gate);
                let shuttle_sig = (whirr + rasp) * s_amt;
                l += shuttle_sig;
                r += shuttle_sig;
            }

            // ---- RF: FM sound carrier
            if p.rf {
                let mut m = [l, r];
                for v in m.iter_mut() {
                    // mistuned FM detector: off the linear part of the S-curve
                    *v += detune_dist * *v * v.abs() * 0.8;
                    *v = (*v * (1.0 + detune_dist.abs())).tanh() / (1.0 + detune_dist.abs());
                    *v *= sig_gain;
                }
                // hiss and full static, de-emphasised like a real FM receiver
                let n0 = self.noise();
                let hs = self.deemph.run(n0) * (hiss * 3.0);
                let n1 = self.noise();
                let st = self.static_lp.run(n1) * static_amp;
                // threshold "popcorn" clicks
                if self.rnd() < click_rate / RATE {
                    self.click_env = 0.5 + 0.5 * self.rnd();
                    self.click_sign = if self.rnd() > 0.5 { 1.0 } else { -1.0 };
                }
                let click = self.click_env * self.click_sign;
                self.click_env *= 0.93;
                // intercarrier / sync buzz at the field rate (only when mistuned or weak RF signal)
                let buzz = if buzz_amp > 1e-5 {
                    let fph = (t * 59.94).fract();
                    let pulse = if fph < 0.06 { 1.0 } else { 0.0 };
                    self.buzz_lp.run(pulse - 0.06) * buzz_amp * 4.5
                } else {
                    0.0
                };
                let common = hs + st + click * 0.35 + buzz;
                l = m[0] + common;
                r = m[1] + common;
                // multipath: a delayed copy of the FM carrier distorts the demodulated sound
                if p.ghost.abs() > 0.01 {
                    l += p.ghost.abs() * 0.3 * (l * 3.0).sin() * 0.1;
                    r += p.ghost.abs() * 0.3 * (r * 3.0).sin() * 0.1;
                }
            }
            // AC mains / transformer 60-cycle hum (power supply & ground loop: audible on all inputs!)
            if p.hum > 0.001 {
                let h60 = (std::f32::consts::TAU * 60.0 * t).sin();
                let h120 = (std::f32::consts::TAU * 120.0 * t).sin();
                let h180 = (std::f32::consts::TAU * 180.0 * t).sin();
                let hum_sig = p.hum.clamp(0.0, 1.0) * 0.105 * (0.55 * h60 + 0.70 * h120 + 0.32 * h180);
                l += hum_sig;
                r += hum_sig;
            }
            // Loud overdriven 60-cycle transformer surge during co-channel RF bleed / jumpscare
            if p.bleed_hum > 0.005 {
                let b_amt = p.bleed_hum.clamp(0.0, 1.0);
                let raw = 0.85 * (std::f32::consts::TAU * 60.0 * t).sin()
                    + 0.90 * (std::f32::consts::TAU * 120.0 * t).sin()
                    + 0.55 * (std::f32::consts::TAU * 180.0 * t).sin()
                    + 0.35 * (std::f32::consts::TAU * 240.0 * t).sin()
                    + 0.18 * (std::f32::consts::TAU * 360.0 * t).sin();
                let surge = (raw * 1.45).tanh() * 0.44 * b_amt + self.noise() * 0.055 * b_amt;
                l += surge;
                r += surge;
            }
            if p.extra_noise > 0.0 {
                let e = self.noise() * p.extra_noise * 0.18;
                l += e;
                r += e;
            }
            // Untuned RF static hiss during startup splash static phase
            if p.splash_static > 0.0 {
                let ns = self.noise();
                let st = self.static_lp.run(ns) * 0.22 * p.splash_static;
                l = st;
                r = st;
            }
            // Brief RF static burst when snapping to a new cable channel
            if self.cs_local < 0.25 {
                let ct = self.cs_local;
                let env = (1.0 - ct / 0.25).powi(2);
                let burst = self.noise() * 0.30 * env;
                l = l * (1.0 - 0.75 * env) + burst;
                r = r * (1.0 - 0.75 * env) + burst;
            }
            // DEC VT100 terminal bell / live comms notification ping (routed through CRT speaker EQ)
            if self.ping_local < 0.28 {
                let pt = self.ping_local;
                let ping_sig = match self.ping_kind {
                    1 => {
                        // Partner (LLOYDM) comms ping: warm crisp 2-tone VT100 chime (B5 -> E6)
                        if pt < 0.050 {
                            let env = (pt / 0.003).min(1.0) * (-pt / 0.026).exp();
                            let w = (std::f32::consts::TAU * 987.77 * pt).sin()
                                + 0.16 * (std::f32::consts::TAU * 1975.54 * pt).sin();
                            w * 0.14 * env
                        } else if pt >= 0.056 && pt < 0.145 {
                            let lt = pt - 0.056;
                            let env = (lt / 0.003).min(1.0) * (-lt / 0.034).exp();
                            let w = (std::f32::consts::TAU * 1318.51 * lt).sin()
                                + 0.14 * (std::f32::consts::TAU * 2637.02 * lt).sin();
                            w * 0.145 * env
                        } else {
                            0.0
                        }
                    }
                    3 => {
                        // Host Audit / IDS alert: urgent descending two-tone piezo warning
                        if pt < 0.065 {
                            let env = (pt / 0.002).min(1.0) * (-pt / 0.045).exp();
                            let raw = (std::f32::consts::TAU * 587.33 * pt).sin() * 1.9;
                            raw.tanh() * 0.16 * env
                        } else if pt >= 0.072 && pt < 0.165 {
                            let lt = pt - 0.072;
                            let env = (lt / 0.002).min(1.0) * (-lt / 0.055).exp();
                            let raw = (std::f32::consts::TAU * 415.30 * lt).sin() * 2.1;
                            raw.tanh() * 0.17 * env
                        } else {
                            0.0
                        }
                    }
                    4 => {
                        // BARROWE / tty0 eerie detuned vintage terminal/modem ping
                        if pt < 0.25 {
                            let env = (pt / 0.005).min(1.0) * (-pt / 0.095).exp();
                            let w = 0.60 * (std::f32::consts::TAU * 622.25 * pt).sin()
                                + 0.50 * (std::f32::consts::TAU * 629.50 * pt).sin()
                                + 0.30 * (std::f32::consts::TAU * 311.13 * pt).sin();
                            w * 0.16 * env
                        } else {
                            0.0
                        }
                    }
                    _ => {
                        // Classic DEC VT100 BEL (880 Hz soft bell)
                        if pt < 0.085 {
                            let env = (pt / 0.003).min(1.0) * (-pt / 0.028).exp();
                            let w = (std::f32::consts::TAU * 880.0 * pt).sin()
                                + 0.12 * (std::f32::consts::TAU * 1760.0 * pt).sin();
                            w * 0.115 * env
                        } else {
                            0.0
                        }
                    }
                };
                l += ping_sig;
                r += ping_sig;
                self.ping_local = (self.ping_local + inv_rate).min(10.0);
            }
            // Soft per-character serial TTY typing "boop" (separate channel so EOM bells never cut off)
            if self.tick_local < 0.032 {
                let tt = self.tick_local;
                let pm = self.tick_pitch;
                let tick_sig = match self.tick_kind {
                    1 => {
                        // LLOYDM: warm, soft VT100 vocal pip (~640 Hz, 18ms)
                        let env = (tt / 0.0022).min(1.0) * (-tt / 0.0068).exp();
                        let w = (std::f32::consts::TAU * 640.0 * pm * tt).sin()
                            + 0.14 * (std::f32::consts::TAU * 1280.0 * pm * tt).sin();
                        w * 0.052 * env
                    }
                    3 => {
                        // IDS: taut telemetry pip (~440 Hz, 16ms)
                        let env = (tt / 0.0018).min(1.0) * (-tt / 0.0062).exp();
                        let raw = (std::f32::consts::TAU * 440.0 * pm * tt).sin() * 1.6;
                        raw.tanh() * 0.055 * env
                    }
                    4 => {
                        // BARROWE (tty0): low, hollow, unsettling CRT pip (~295 Hz + sub, 24ms)
                        let env = (tt / 0.0030).min(1.0) * (-tt / 0.0095).exp();
                        let w = 0.72 * (std::f32::consts::TAU * 295.0 * pm * tt).sin()
                            + 0.35 * (std::f32::consts::TAU * 147.5 * pm * tt).sin()
                            + 0.22 * (std::f32::consts::TAU * 304.0 * tt).sin();
                        w * 0.068 * env
                    }
                    _ => {
                        // SYS: crisp 1200-baud teletype pip (~960 Hz, 12ms)
                        let env = (tt / 0.0015).min(1.0) * (-tt / 0.0045).exp();
                        (std::f32::consts::TAU * 960.0 * pm * tt).sin() * 0.042 * env
                    }
                };
                l += tick_sig;
                r += tick_sig;
                self.tick_local = (self.tick_local + inv_rate).min(10.0);
            }

            // ---- TV amplifier and cabinet speaker
            if p.mono {
                let m = 0.5 * (l + r);
                l = m;
                r = m;
            }
            let mut y = 0.5 * (l + r);
            let side = 0.5 * (l - r);
            if p.tv_speaker {
                y = self.spk_hp[0].run(y);
                y = self.spk_hp[1].run(y);
                y = self.spk_peak.run(y);
                y = self.spk_lp[0].run(y);
                y = self.spk_lp[1].run(y);
            }
            // supply ripple from dried-out capacitors leaks into the audio amp
            if p.ripple > 0.0 {
                y += p.ripple * 0.01 * (std::f32::consts::TAU * 120.0 * t).sin().abs();
            }
            // ---- Chassis & picture-tube acoustic sounds (bypass the warming audio amp)
            let mut chassis_c = 0.0f32;
            // flyback transformer whine at the line rate (15.734 kHz)
            if p.power_on && p.warm > 0.1 {
                chassis_c += p.whine * (0.004 + 0.006 * p.age) * (std::f32::consts::TAU * 15734.26 * t).sin();
            }
            // degauss coil: 60 Hz buzz (120 Hz force ripple) + initial relay/coil thump,
            // decaying along the same PTC thermistor envelope as the visual warp.
            if self.dg_local < 2.5 {
                let dg = self.dg_local;
                let rise = (dg / 0.02).min(1.0);
                let ptc = 1.0 / (1.0 + (dg / 0.36).powf(2.6));
                let a = rise * ptc * (-dg / 1.15).exp();
                let buzz = (std::f32::consts::TAU * 60.0 * t).sin().abs() - 0.63;
                let harm = 0.25 * (std::f32::consts::TAU * 120.0 * t).sin();
                chassis_c += 0.22 * a * (buzz + harm);
                if dg < 0.075 {
                    let k = 1.0 - dg / 0.075;
                    chassis_c += 0.24 * k * k * (std::f32::consts::TAU * 48.0 * dg).sin();
                }
                self.dg_local = (self.dg_local + inv_rate).min(10.0);
            }
            // Crisp electronic/mechanical tuner click on channel change
            if self.cs_local < 0.018 {
                let ct = self.cs_local;
                let k = 1.0 - ct / 0.018;
                chassis_c += 0.26 * k * k * (std::f32::consts::TAU * 880.0 * ct).sin();
            }
            if self.cs_local < 10.0 {
                self.cs_local = (self.cs_local + inv_rate).min(10.0);
            }
            // Percussive maintenance: hollow walnut CRT cabinet THWACK + internal chassis rattle
            if self.whack_local < 0.15 {
                let wt = self.whack_local;
                let body = (-wt * 26.0).exp()
                    * (0.58 * (std::f32::consts::TAU * 108.0 * wt).sin()
                        + 0.34 * (std::f32::consts::TAU * 172.0 * wt).sin());
                let slap = if wt < 0.018 {
                    let k = 1.0 - wt / 0.018;
                    k * k * (0.45 * self.noise() + 0.35 * (std::f32::consts::TAU * 390.0 * wt).sin())
                } else {
                    0.0
                };
                let rattle = (-wt * 38.0).exp() * 0.14 * self.noise() * (std::f32::consts::TAU * 62.0 * wt).sin();
                chassis_c += 0.68 * (body + slap + rattle);
                self.whack_local = (self.whack_local + inv_rate).min(10.0);
            }
            // Subtle high-voltage electrostatic faceplate crackle on power switch / degauss:
            // delicate high-passed micro-sparks & soft corona fizz across the glass.
            let mut crackle_l = 0.0f32;
            let mut crackle_r = 0.0f32;
            if self.crackle > 0.002 || self.spark_env_l > 0.001 || self.spark_env_r > 0.001 {
                let rate = 0.0028 * (0.18 + 0.82 * self.crackle);
                if self.crackle > 0.002 && self.rnd() < rate {
                    let u = self.rnd();
                    let amp = (0.22 + 0.78 * u * u) * self.crackle;
                    let pan = 0.22 + 0.56 * self.rnd();
                    self.spark_env_l = (self.spark_env_l + amp * (1.0 - pan)).min(1.0);
                    self.spark_env_r = (self.spark_env_r + amp * pan).min(1.0);
                    self.spark_decay = 0.91 + 0.065 * self.rnd();
                }
                let fizz = 0.028 * self.crackle * self.crackle;
                let raw_l = (self.rnd() * 2.0 - 1.0) * (self.spark_env_l + fizz);
                let raw_r = (self.rnd() * 2.0 - 1.0) * (self.spark_env_r + fizz);
                crackle_l = self.crackle_hp_l.run(raw_l) * 0.22;
                crackle_r = self.crackle_hp_r.run(raw_r) * 0.22;
                self.spark_env_l *= self.spark_decay;
                self.spark_env_r *= self.spark_decay;
                self.crackle *= 0.999952;
            }

            self.gain += (off_target - self.gain) * 0.0004;
            let vol = p.volume * p.volume * 1.6;
            let amp_g = self.gain * vol;
            let chassis_g = if p.enabled { vol } else { 0.0 };
            let mut ol = (y + side) * amp_g + (chassis_c + crackle_l) * chassis_g;
            let mut or = (y - side) * amp_g + (chassis_c + crackle_r) * chassis_g;
            ol = soft_clip(ol);
            or = soft_clip(or);
            out[2 * i] = (ol * 32767.0) as i16;
            out[2 * i + 1] = (or * 32767.0) as i16;
        }
    }

    /// Processes a stereo block directly into separate L/R `f32` channels (for WebAudio).
    pub fn process_f32(&mut self, p: &AudioParams, ring: &AudioRing, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len().min(out_r.len());
        let mut tmp = vec![0i16; n * 2];
        self.process(p, ring, &mut tmp);
        for i in 0..n {
            out_l[i] = tmp[2 * i] as f32 / 32767.0;
            out_r[i] = tmp[2 * i + 1] as f32 / 32767.0;
        }
    }
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn soft_clip(x: f32) -> f32 {
    if x.abs() < 0.8 { x } else { x.signum() * (0.8 + 0.2 * ((x.abs() - 0.8) / 0.2).tanh()) }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rms(p: &AudioParams, feed_tone: bool, seconds: f32) -> (f32, bool) {
        let ring = AudioRing::new();
        let mut proc = Processor::new();
        let mut out = vec![0i16; BLOCK * 2];
        let stop = AtomicBool::new(false);
        let mut acc = 0f64;
        let mut n = 0usize;
        let mut t = 0usize;
        let blocks = (seconds * RATE / BLOCK as f32) as usize;
        for _ in 0..blocks {
            if feed_tone {
                let mut bytes = Vec::with_capacity(BLOCK * 4);
                for _ in 0..BLOCK {
                    let v = (8000.0 * (std::f32::consts::TAU * 440.0 * t as f32 / RATE).sin()) as i16;
                    bytes.extend_from_slice(&v.to_le_bytes());
                    bytes.extend_from_slice(&v.to_le_bytes());
                    t += 1;
                }
                ring.push_s16(&bytes, &stop);
            }
            proc.process(p, &ring, &mut out);
            for s in &out {
                acc += (*s as f64 / 32768.0).powi(2);
                n += 1;
            }
        }
        let r = (acc / n as f64).sqrt() as f32;
        (r, r.is_finite())
    }

    #[test]
    fn signal_chain_levels() {
        let mut p = AudioParams { whine: 0.0, degauss_t: 10.0, ..Default::default() };
        let (clean, ok) = rms(&p, true, 3.0);
        assert!(ok && clean > 0.02, "clean tone should be audible: {clean}");

        p.rf = true;
        p.snr_db = -25.0;
        let (snow, ok) = rms(&p, false, 3.0);
        assert!(ok && snow > 0.03, "no-signal static should be loud: {snow}");

        p.snr_db = 45.0;
        let (quiet, _) = rms(&p, false, 3.0);
        assert!(quiet < snow * 0.2, "strong signal should be quiet without programme: {quiet} vs {snow}");

        p.power_on = false;
        let (off, _) = rms(&p, true, 3.0);
        assert!(off < 0.01, "power off should be silent: {off}");

        let mut v = AudioParams { whine: 0.0, degauss_t: 10.0, vcr: true, tape_wear: 1.0, tracking: 0.6, dropouts: 1.0, wow: 1.0, ..Default::default() };
        v.tape_bw_khz = 5.0;
        let (tape, ok) = rms(&v, true, 3.0);
        assert!(ok && tape > 0.01, "tape path should pass sound: {tape}");
        println!("clean {clean:.3} static {snow:.3} strong {quiet:.4} off {off:.4} tape {tape:.3}");
    }

    #[test]
    fn static_crackle_on_power_and_degauss() {
        let ring = AudioRing::new();
        let mut proc = Processor::new();
        let mut out = vec![0i16; BLOCK * 2];

        // Start powered off and idle -> silent
        let mut p = AudioParams { whine: 0.0, degauss_t: 10.0, power_on: false, warm: 0.0, ..Default::default() };
        proc.process(&p, &ring, &mut out);
        assert!(out.iter().all(|&s| s == 0), "idle powered-off TV should be silent");

        // Switch power on (cold heater, warm = 0.0, no degauss buzz yet) -> subtle static crackle audible
        p.power_on = true;
        let mut energy = 0f64;
        for _ in 0..80 {
            proc.process(&p, &ring, &mut out);
            energy += out.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum::<f64>();
        }
        let pwr_rms = (energy / (80 * BLOCK * 2) as f64).sqrt();
        assert!(pwr_rms > 0.0005 && pwr_rms < 0.08, "power-on crackle should be subtle and audible: {pwr_rms}");

        // Let crackle decay, then trigger a degauss -> crackle re-triggers cleanly
        for _ in 0..400 {
            proc.process(&p, &ring, &mut out);
        }
        assert!(proc.crackle < 0.01, "crackle should decay cleanly");
        p.degauss_t = 0.0;
        proc.process(&p, &ring, &mut out);
        assert!(proc.crackle >= 0.7, "degauss should trigger subtle static crackle: {}", proc.crackle);
    }

    #[test]
    fn old_session_cannot_wipe_new_session_audio() {
        let ring = AudioRing::new();
        let stop = AtomicBool::new(false);
        let s1 = ring.begin_session();
        let s2 = ring.begin_session();

        let bytes = [0x10u8, 0x20, 0x30, 0x40].repeat(64);
        // Stale push from s1 is ignored
        ring.push_s16_session(s1, &bytes, &stop);
        assert_eq!(ring.len(), 0);

        // Active push from s2 lands normally
        ring.push_s16_session(s2, &bytes, &stop);
        assert_eq!(ring.len(), 128);

        // Stale clear from s1 teardown does NOT wipe s2's buffered audio
        ring.clear_session(s1);
        assert_eq!(ring.len(), 128);

        // Clearing s2 itself works
        ring.clear_session(s2);
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn frozen_degauss_timer_does_not_loop_startup_tone() {
        let ring = AudioRing::new();
        let mut proc = Processor::new();
        let mut out = vec![0i16; BLOCK * 2];
        // Simulate startup pipe pre-fill where UI hasn't stepped `degauss_t` past 0.0 yet
        let p = AudioParams {
            whine: 0.0,
            degauss_t: 0.0,
            power_on: true,
            warm: 0.0,
            ..Default::default()
        };
        // Advance ~3 seconds worth of blocks with frozen `p.degauss_t == 0.0`
        for _ in 0..560 {
            proc.process(&p, &ring, &mut out);
        }
        let tail_rms = (out.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
        assert!(
            tail_rms < 0.005,
            "frozen degauss_t must decay cleanly instead of looping a loud startup tone (tail_rms={tail_rms})"
        );
    }
}
