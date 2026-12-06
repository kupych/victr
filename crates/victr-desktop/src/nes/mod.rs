//! Built-in Bare-Metal Rust NES Console (RP2A03 + RP2C02G -> Direct 910×263 NTSC Wire).
//!
//! Runs a pure-Rust NES emulator directly inside ViCTR with zero libretro middleman:
//! - RP2C02G PPU outputs raw 9-bit DAC words synthesized directly into ViCTR's `910×263`
//!   `14.318 MHz` composite voltage texture (bypassing `fs_source` & `fs_baseband`)
//! - RP2A03 APU feeds nonlinear resistor-ladder audio straight into ViCTR's analog TV speaker DSP
//! - Shares `RetroPlayer` keyboard, gamepad, `.srm` battery saves, and `F2`/`F4` save states

pub mod apu;
pub mod cart;
pub mod cpu;
pub mod ntsc;
pub mod ppu;

use crate::audio::{AudioRing, RATE as AUDIO_RATE};
use crate::retro::{
    BTN_A, BTN_B, BTN_DOWN, BTN_GUIDE, BTN_LEFT, BTN_RIGHT, BTN_SELECT, BTN_START, BTN_UP,
    LinuxGamepad, RetroCmd, RetroShared, srm_path_for, state_path_for,
};
use cpu::{
    NES_BTN_A, NES_BTN_B, NES_BTN_DOWN, NES_BTN_LEFT, NES_BTN_RIGHT, NES_BTN_SELECT,
    NES_BTN_START, NES_BTN_UP, Nes,
};
use ntsc::{NES_H, NES_W, render_dac_rgba_fallback};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const BARE_METAL_NES_CORE_NAME: &str = "bare-metal-nes";
pub const BARE_METAL_NES_SENTINEL: &str = "__victr_builtin_bare_metal_nes__";

fn retro_mask_to_nes_pad(mask: u32) -> u8 {
    let mut p = 0u8;
    // Standard NES ergonomics: RetroPad A (East / X key) -> NES A, RetroPad B (South / Z key) -> NES B
    if (mask & BTN_A) != 0 { p |= NES_BTN_A; }
    if (mask & BTN_B) != 0 { p |= NES_BTN_B; }
    if (mask & BTN_SELECT) != 0 { p |= NES_BTN_SELECT; }
    if (mask & BTN_START) != 0 { p |= NES_BTN_START; }
    if (mask & BTN_UP) != 0 { p |= NES_BTN_UP; }
    if (mask & BTN_DOWN) != 0 { p |= NES_BTN_DOWN; }
    if (mask & BTN_LEFT) != 0 { p |= NES_BTN_LEFT; }
    if (mask & BTN_RIGHT) != 0 { p |= NES_BTN_RIGHT; }
    p
}

/// Runs the built-in bare-metal Rust NES core on `RetroPlayer`'s background thread.
pub fn run_bare_metal_nes_loop(
    rom_path: &Path,
    ring: Option<Arc<AudioRing>>,
    gamepad_device: String,
    shared: &Arc<Mutex<RetroShared>>,
    key_mask: Arc<AtomicU32>,
    gamepad_paused: Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    rx: Receiver<RetroCmd>,
) -> Result<(), String> {
    let rom_bytes = std::fs::read(rom_path).map_err(|e| format!("Couldn't read NES ROM: {e}"))?;
    let mut nes = Nes::from_ines(&rom_bytes, AUDIO_RATE as f64)?;

    let srm_path = srm_path_for(rom_path);
    if nes.cart.has_battery {
        if let Ok(bytes) = std::fs::read(&srm_path) {
            nes.load_sram(&bytes);
        }
    }

    let mut gamepad = LinuxGamepad::new(gamepad_device);
    let audio_session = ring.as_ref().map(|r| r.begin_session()).unwrap_or(0);
    {
        let mut g = shared.lock().unwrap();
        g.core_name = format!("Bare-Metal NES 2C02 NTSC (Mapper {})", nes.cart.mapper);
        g.status = "Direct 2C02 12-phase NTSC wire active".into();
        if let Some(summary) = gamepad.take_changed_summary() {
            g.active_gamepad = summary;
        }
    }

    // Authentic NES NTSC frame rate: 21,477,272.7 / (341 * 262 * 4 - 2) ≈ 60.0988 Hz
    let frame_dur = Duration::from_secs_f64(1.0 / 60.0988);
    let mut next_tick = Instant::now();
    let mut paused = false;
    let mut rgba_fallback = vec![0u8; NES_W * NES_H * 4];

    while !stop.load(Ordering::SeqCst) {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                RetroCmd::Reset => {
                    nes.reset();
                }
                RetroCmd::TogglePause => {
                    paused = !paused;
                    shared.lock().unwrap().paused = paused;
                }
                RetroCmd::Stop => {
                    stop.store(true, Ordering::SeqCst);
                }
                RetroCmd::SaveState => {
                    match nes.save_state_bytes() {
                        Ok(bytes) => {
                            let sp = state_path_for(rom_path);
                            if std::fs::write(&sp, bytes).is_ok() {
                                shared.lock().unwrap().status = "Saved state (F2).".into();
                            }
                        }
                        Err(e) => shared.lock().unwrap().status = e,
                    }
                }
                RetroCmd::LoadState => {
                    let sp = state_path_for(rom_path);
                    match std::fs::read(&sp).map_err(|e| format!("No save state: {e}")).and_then(|b| nes.load_state_bytes(&b)) {
                        Ok(()) => shared.lock().unwrap().status = "Loaded state (F4).".into(),
                        Err(e) => shared.lock().unwrap().status = e,
                    }
                }
                RetroCmd::SetGamepad(dev) => {
                    gamepad.set_selected(dev);
                    shared.lock().unwrap().active_gamepad = gamepad.active_summary();
                }
            }
        }

        if paused {
            std::thread::sleep(Duration::from_millis(16));
            next_tick = Instant::now();
            continue;
        }

        // Poll keyboard + Linux gamepad
        let gp_raw = gamepad.poll_mask();
        if let Some(summary) = gamepad.take_changed_summary() {
            shared.lock().unwrap().active_gamepad = summary;
        }
        let gp_mask = if gamepad_paused.load(Ordering::Relaxed) {
            0
        } else {
            gp_raw & !BTN_GUIDE
        };
        let combined = key_mask.load(Ordering::Relaxed) | gp_mask;
        nes.pad1_state = retro_mask_to_nes_pad(combined);

        // Execute 1 exact NES frame & emit direct 910×263 RP2C02G composite voltage waveform
        let raw_comp = nes.step_frame();
        let audio = nes.take_audio_stereo();
        if let Some(ref r) = ring {
            if !audio.is_empty() {
                r.push_f32_session_realtime(audio_session, &audio);
            }
        }

        render_dac_rgba_fallback(&nes.ppu.dac_pixels, &mut rgba_fallback);
        {
            let mut sh = shared.lock().unwrap();
            sh.frame_no += 1;
            sh.raw_composite = Some(Arc::new(raw_comp));
            sh.frame = Some(Arc::new((NES_W, NES_H, rgba_fallback.clone())));
        }

        next_tick += frame_dur;
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(80) {
            next_tick = now;
        }
    }

    if nes.cart.has_battery {
        let _ = std::fs::write(&srm_path, nes.sram());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_metal_nes_executes_6502_renders_ppu_and_emits_910x263_ntsc_composite() {
        // Synthetic NROM-128 ROM that sets universal backdrop color to $22 (SMB Sky Blue)
        // in PPU palette $3F00, enables rendering, and spins cleanly.
        let mut rom = Vec::with_capacity(16 + 16384 + 8192);
        rom.extend_from_slice(b"NES\x1a\x01\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        let mut prg = vec![0u8; 16384];
        let code: &[u8] = &[
            0x78,             // SEI
            0xA9, 0x3F,       // LDA #$3F
            0x8D, 0x06, 0x20, // STA $2006
            0xA9, 0x00,       // LDA #$00
            0x8D, 0x06, 0x20, // STA $2006
            0xA9, 0x22,       // LDA #$22 (SMB Sky Blue!)
            0x8D, 0x07, 0x20, // STA $2007
            0xA9, 0x0E,       // LDA #$0E (enable BG)
            0x8D, 0x01, 0x20, // STA $2001
            0x4C, 0x15, 0x80, // JMP $8015 (loop)
        ];
        prg[..code.len()].copy_from_slice(code);
        prg[0x3FFC..0x3FFE].copy_from_slice(&[0x00, 0x80]); // Reset vector -> $8000
        rom.extend_from_slice(&prg);
        rom.extend_from_slice(&vec![0u8; 8192]);

        let mut nes = Nes::from_ines(&rom, 48000.0).expect("valid NROM ROM");
        let field0 = nes.step_frame();
        let field1 = nes.step_frame();
        assert_eq!(field0.samples.len(), (victr_core::gpu::SW * victr_core::gpu::NL) as usize);
        assert_eq!(field1.samples.len(), (victr_core::gpu::SW * victr_core::gpu::NL) as usize);
        // Verify PPU wrote $22 to the framebuffer DAC pixels
        assert_eq!(nes.ppu.dac_pixels[120 * NES_W + 128] & 0x3F, 0x22);
        // Verify real 3-phase dot-crawl subcarrier phase advances between consecutive frames!
        assert_ne!(field0.line_phase_rad[100], field1.line_phase_rad[100]);
        // Verify APU produced ~800 stereo samples per frame (~1600 floats)
        let audio = nes.take_audio_stereo();
        assert!(audio.len() > 2000 && audio.len() < 4000, "unexpected audio len: {}", audio.len());
    }
}
