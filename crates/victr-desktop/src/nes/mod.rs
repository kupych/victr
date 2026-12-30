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
    CartState, LinuxGamepad, RetroCmd, RetroShared, srm_path_for, state_path_for_slot,
};
use cart::CartBusState;
use cpu::{
    NES_BTN_A, NES_BTN_B, NES_BTN_DOWN, NES_BTN_LEFT, NES_BTN_RIGHT, NES_BTN_SELECT,
    NES_BTN_START, NES_BTN_UP, Nes,
};
use ntsc::{NES_H, NES_W, NesNtscEncoder, render_dac_rgba_fallback};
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

/// Deterministic dirty-72-pin cartridge tilt profiles (CHR address/data pin faults).
fn nes_tilt_profile(step: u32) -> CartBusState {
    const PROFILES: &[(u16, u8, u8)] = &[
        (0x0010, 0x00, 0x00), // A4 stuck/flipped -> classic scrambled adjacent 8x8 tiles
        (0x0080, 0x24, 0x00), // A7 + D2/D5 dirty -> striped sprites & swapped tile halves
        (0x0400, 0x55, 0x00), // A10 high bank tilt -> wild tile bank swap + pixel static
        (0x0120, 0xAA, 0x01), // Heavy crooked cart -> CHR scramble + occasional PRG bit flip!
        (0x1008, 0x18, 0x00), // Pattern table swap (BG <-> Sprite tiles!)
    ];
    let (chr_mask, data_xor, prg_bit_mask) = PROFILES[(step as usize) % PROFILES.len()];
    CartBusState::Tilted {
        chr_mask,
        data_xor,
        prg_bit_mask,
    }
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
    rx: &Receiver<RetroCmd>,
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
        g.powered_on = true;
        g.cart_state = CartState::Seated;
        g.state_slot = 0;
        g.fast_forward = false;
        if let Some(summary) = gamepad.take_changed_summary() {
            g.active_gamepad = summary;
        }
    }

    // Authentic NES NTSC frame rate: 21,477,272.7 / (341 * 262 * 4 - 2) ≈ 60.0988 Hz
    let frame_dur = Duration::from_secs_f64(1.0 / 60.0988);
    let mut next_tick = Instant::now();
    let mut paused = false;
    let mut step_once = false;
    let mut fast_forward = false;
    let mut powered_on = true;
    let mut cart_state = CartState::Seated;
    let mut cic_blinking = false;
    let mut cic_frame: u32 = 0;
    let mut pulled_frames: u32 = 0;
    let mut tilt_step: u32 = 0;
    let mut state_slot: u8 = 0;
    let mut rgba_fallback = vec![0u8; NES_W * NES_H * 4];

    while !stop.load(Ordering::SeqCst) {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                RetroCmd::Reset => {
                    if !powered_on {
                        continue;
                    }
                    if cart_state == CartState::Pulled {
                        cic_blinking = true;
                        cic_frame = 0;
                        if let Some(ref r) = ring {
                            r.clear_session(audio_session);
                        }
                        let mut g = shared.lock().unwrap();
                        g.status = "10NES CIC blinking (no cartridge — press F8 to insert).".into();
                        g.notify_osd("RESET (NO CART)", true);
                    } else {
                        cic_blinking = false;
                        nes.reset();
                        let mut g = shared.lock().unwrap();
                        g.status = "Warm hardware RESET (6502 RESET vector).".into();
                        g.notify_osd("CONSOLE RESET", true);
                    }
                    next_tick = Instant::now();
                }
                RetroCmd::PowerToggle => {
                    if powered_on {
                        // Save battery SRAM before cutting console power!
                        if nes.cart.has_battery {
                            let _ = std::fs::write(&srm_path, nes.sram());
                        }
                        powered_on = false;
                        paused = false;
                        fast_forward = false;
                        cic_blinking = false;
                        if let Some(ref r) = ring {
                            r.clear_session(audio_session);
                        }
                        let mut g = shared.lock().unwrap();
                        g.powered_on = false;
                        g.paused = false;
                        g.fast_forward = false;
                        g.status = "Console powered OFF (dead composite wire — F9 to boot).".into();
                        g.raw_composite = Some(Arc::new(NesNtscEncoder::encode_power_off_field()));
                        g.frame = Some(Arc::new((NES_W, NES_H, vec![0u8; NES_W * NES_H * 4])));
                        g.frame_no += 1;
                        g.notify_osd("CONSOLE POWER OFF", true);
                    } else {
                        // True Cold Boot: fresh RAM, PPU, APU, mapper state, reload battery SRAM!
                        powered_on = true;
                        paused = false;
                        fast_forward = false;
                        pulled_frames = 0;
                        if let Ok(mut fresh) = Nes::from_ines(&rom_bytes, AUDIO_RATE as f64) {
                            if fresh.cart.has_battery {
                                if let Ok(bytes) = std::fs::read(&srm_path) {
                                    fresh.load_sram(&bytes);
                                }
                            }
                            fresh.cart.bus_state = match cart_state {
                                CartState::Seated => CartBusState::Seated,
                                CartState::Tilted => nes_tilt_profile(tilt_step),
                                CartState::Pulled => CartBusState::Pulled,
                            };
                            nes = fresh;
                        }
                        cic_blinking = cart_state == CartState::Pulled;
                        cic_frame = 0;
                        let mut g = shared.lock().unwrap();
                        g.powered_on = true;
                        g.paused = false;
                        g.fast_forward = false;
                        if cic_blinking {
                            g.status = "10NES CIC lockout blinking (no cartridge — press F8 to insert).".into();
                            g.notify_osd("POWER ON (NO CART)", true);
                        } else {
                            g.status = format!("Cold boot · Direct 2C02 NTSC (Mapper {})", nes.cart.mapper);
                            g.notify_osd("COLD BOOT", true);
                        }
                        next_tick = Instant::now();
                    }
                }
                RetroCmd::PullCartToggle => {
                    if cart_state == CartState::Pulled {
                        cart_state = CartState::Seated;
                        nes.cart.bus_state = CartBusState::Seated;
                        pulled_frames = 0;
                        if powered_on && cic_blinking {
                            // Re-seating into a CIC-blinking NES latches the cartridge cleanly on next reset cycle!
                            cic_blinking = false;
                            nes.reset();
                        }
                        let mut g = shared.lock().unwrap();
                        g.cart_state = CartState::Seated;
                        g.status = if powered_on && nes.cpu_jammed {
                            "Cartridge re-seated — 6502 halted (press F1 Reset or F9 Power).".into()
                        } else {
                            "Cartridge cleanly seated in 72-pin slot.".into()
                        };
                        g.notify_osd("CARTRIDGE SEATED", powered_on);
                    } else {
                        cart_state = CartState::Pulled;
                        nes.cart.bus_state = CartBusState::Pulled;
                        pulled_frames = 0;
                        let mut g = shared.lock().unwrap();
                        g.cart_state = CartState::Pulled;
                        g.status = if powered_on {
                            "Cartridge pulled live! Open PRG/CHR bus (F8 re-seat · F1 reset · F9 power).".into()
                        } else {
                            "Cartridge removed while powered off.".into()
                        };
                        g.notify_osd("CARTRIDGE PULLED", powered_on);
                    }
                }
                RetroCmd::TiltCart => {
                    tilt_step = tilt_step.wrapping_add(1);
                    cart_state = CartState::Tilted;
                    cic_blinking = false;
                    pulled_frames = 0;
                    nes.cart.bus_state = nes_tilt_profile(tilt_step);
                    let mut g = shared.lock().unwrap();
                    g.cart_state = CartState::Tilted;
                    g.status = format!(
                        "Cartridge tilted (72-pin fault #{}, F8 to re-seat · ⇧F8 to nudge).",
                        (tilt_step % 5) + 1
                    );
                    g.notify_osd("CARTRIDGE TILTED", powered_on);
                }
                RetroCmd::TogglePause => {
                    if !powered_on {
                        continue;
                    }
                    paused = !paused;
                    if paused {
                        if let Some(ref r) = ring {
                            r.clear_session(audio_session);
                        }
                    } else {
                        next_tick = Instant::now();
                    }
                    let mut g = shared.lock().unwrap();
                    g.paused = paused;
                    g.notify_osd(if paused { "PAUSED" } else { "RESUMED" }, false);
                }
                RetroCmd::FrameStep => {
                    if !powered_on {
                        continue;
                    }
                    paused = true;
                    step_once = true;
                    let mut g = shared.lock().unwrap();
                    g.paused = true;
                    g.notify_osd("FRAME STEP", false);
                }
                RetroCmd::ToggleFastForward => {
                    fast_forward = !fast_forward;
                    let mut g = shared.lock().unwrap();
                    g.fast_forward = fast_forward;
                    g.notify_osd(if fast_forward { "FAST FORWARD 3X" } else { "NORMAL SPEED" }, false);
                    next_tick = Instant::now();
                }
                RetroCmd::ChangeSlot(d) => {
                    state_slot = ((state_slot as i8 + d).rem_euclid(10)) as u8;
                    let mut g = shared.lock().unwrap();
                    g.state_slot = state_slot;
                    g.notify_osd(format!("STATE SLOT {state_slot}"), false);
                }
                RetroCmd::Stop => {
                    stop.store(true, Ordering::SeqCst);
                }
                RetroCmd::SaveState => {
                    if !powered_on {
                        let mut g = shared.lock().unwrap();
                        g.notify_osd("POWER ON TO SAVE", false);
                        continue;
                    }
                    match nes.save_state_bytes() {
                        Ok(bytes) => {
                            let sp = state_path_for_slot(rom_path, state_slot);
                            let mut g = shared.lock().unwrap();
                            if std::fs::write(&sp, bytes).is_ok() {
                                g.status = format!("Saved state slot {state_slot} (F2).");
                                g.notify_osd(format!("STATE {state_slot} SAVED"), false);
                            } else {
                                g.status = format!("Failed to write state slot {state_slot}.");
                                g.notify_osd("SAVE STATE FAILED", false);
                            }
                        }
                        Err(e) => {
                            let mut g = shared.lock().unwrap();
                            g.status = e;
                            g.notify_osd("SAVE STATE FAILED", false);
                        }
                    }
                }
                RetroCmd::LoadState => {
                    let sp = state_path_for_slot(rom_path, state_slot);
                    match std::fs::read(&sp)
                        .map_err(|_| format!("No save state in slot {state_slot}."))
                        .and_then(|b| nes.load_state_bytes(&b))
                    {
                        Ok(()) => {
                            powered_on = true;
                            cic_blinking = false;
                            cart_state = CartState::Seated;
                            pulled_frames = 0;
                            let mut g = shared.lock().unwrap();
                            g.powered_on = true;
                            g.cart_state = CartState::Seated;
                            g.status = format!("Loaded state slot {state_slot} (F4).");
                            g.notify_osd(format!("STATE {state_slot} LOADED"), false);
                            next_tick = Instant::now();
                        }
                        Err(e) => {
                            let mut g = shared.lock().unwrap();
                            g.status = e;
                            g.notify_osd(format!("NO STATE SLOT {state_slot}"), false);
                        }
                    }
                }
                RetroCmd::SetGamepad(dev) => {
                    gamepad.set_selected(dev);
                    shared.lock().unwrap().active_gamepad = gamepad.active_summary();
                }
            }
        }

        if stop.load(Ordering::SeqCst) {
            break;
        }
        if !powered_on {
            std::thread::sleep(Duration::from_millis(16));
            next_tick = Instant::now();
            continue;
        }
        if paused && !step_once {
            std::thread::sleep(Duration::from_millis(16));
            next_tick = Instant::now();
            continue;
        }

        // Authentic NES Front-Loader 10NES CIC 1 Hz Blinking Grey/Dark Screen when booted empty!
        if cic_blinking {
            let lit = (cic_frame / 55) % 2 == 0;
            let col = if lit { 0x00u16 } else { 0x0Fu16 }; // $00 = classic NES CIC grey, $0F = black reset
            let raw_comp = nes.ntsc.encode_solid_field(col);
            let pix = [col; NES_W * NES_H];
            render_dac_rgba_fallback(&pix, &mut rgba_fallback);
            {
                let mut sh = shared.lock().unwrap();
                sh.frame_no += 1;
                sh.raw_composite = Some(Arc::new(raw_comp));
                sh.frame = Some(Arc::new((NES_W, NES_H, rgba_fallback.clone())));
                if cic_frame > 0 && cic_frame % 55 == 0 {
                    sh.sync_jolt_seq = sh.sync_jolt_seq.wrapping_add(1);
                }
            }
            cic_frame = cic_frame.wrapping_add(1);
            next_tick += frame_dur;
            let now = Instant::now();
            if next_tick > now {
                std::thread::sleep(next_tick - now);
            } else {
                next_tick = now;
            }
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

        let run_frames = if step_once {
            step_once = false;
            1
        } else if fast_forward {
            3
        } else {
            1
        };

        let mut last_comp = None;
        for f_idx in 0..run_frames {
            let raw_comp = nes.step_frame();
            let mut audio = nes.take_audio_stereo();
            // When the cart is pulled live, gently decay any stuck APU crash buzz after ~0.8s
            // so you hear the iconic crash tone without blasting speakers indefinitely.
            if cart_state == CartState::Pulled {
                pulled_frames = pulled_frames.saturating_add(1);
                let gain = if pulled_frames <= 35 {
                    0.55
                } else if pulled_frames <= 75 {
                    0.55 * (1.0 - (pulled_frames - 35) as f32 / 40.0)
                } else {
                    0.0
                };
                for s in &mut audio {
                    *s *= gain;
                }
            }
            if f_idx == run_frames - 1 {
                if let Some(ref r) = ring {
                    if !audio.is_empty() {
                        r.push_f32_session_realtime(audio_session, &audio);
                    }
                }
                last_comp = Some(raw_comp);
            }
        }

        if let Some(raw_comp) = last_comp {
            render_dac_rgba_fallback(&nes.ppu.dac_pixels, &mut rgba_fallback);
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

    #[test]
    fn nes_cart_pull_tilt_power_off_and_save_state_slots_behave_like_hardware() {
        let mut rom = Vec::with_capacity(16 + 16384 + 8192);
        rom.extend_from_slice(b"NES\x1a\x01\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        let mut prg = vec![0xEAu8; 16384]; // NOP sled
        prg[0x3FFC..0x3FFE].copy_from_slice(&[0x00, 0x80]);
        rom.extend_from_slice(&prg);
        let chr: Vec<u8> = (0..8192).map(|i| (i & 0xFF) as u8 ^ 0x5A).collect();
        rom.extend_from_slice(&chr);

        let mut nes = Nes::from_ines(&rom, 48000.0).unwrap();
        let clean_state = nes.save_state_bytes().unwrap();

        // Tilted cart corrupts CHR reads without panicking
        nes.cart.bus_state = nes_tilt_profile(2);
        let tilted_chr = nes.cart.ppu_read(0x0010);
        nes.cart.bus_state = CartBusState::Seated;
        let seated_chr = nes.cart.ppu_read(0x0010);
        assert_ne!(tilted_chr, seated_chr);

        // Pulled cart returns PRG open-bus high byte & PPU floating low address byte
        nes.cart.bus_state = CartBusState::Pulled;
        assert_eq!(nes.cart.cpu_read(0x9234), 0x92);
        assert_eq!(nes.cart.ppu_read(0x01AB), 0xAB);
        // Stepping a frame with cart pulled must complete cleanly without hanging
        let pulled_field = nes.step_frame();
        assert_eq!(pulled_field.samples.len(), (victr_core::gpu::SW * victr_core::gpu::NL) as usize);

        // Loading a clean save state rescues the console back to Seated & unjammed!
        nes.load_state_bytes(&clean_state).unwrap();
        assert_eq!(nes.cart.bus_state, CartBusState::Seated);
        assert!(!nes.cpu_jammed);

        // Power-off composite wire is flat 0.0V; CIC blink solid field has real sync (-0.4)
        let off = NesNtscEncoder::encode_power_off_field();
        assert!(off.samples.iter().all(|&s| s == 0.0));
        let cic = nes.ntsc.encode_solid_field(0x00);
        assert!(cic.samples.iter().any(|&s| (s - (-0.4)).abs() < 1e-4));

        // Save-state slot path conventions (slot 0 -> .state, slots 1..9 -> .state1..state9)
        let rom_p = Path::new("/tmp/super_mario_bros.nes");
        assert!(state_path_for_slot(rom_p, 0).ends_with("super_mario_bros.state"));
        assert!(state_path_for_slot(rom_p, 3).ends_with("super_mario_bros.state3"));
        assert!(state_path_for_slot(rom_p, 9).ends_with("super_mario_bros.state9"));
    }

    #[test]
    #[ignore]
    fn accuracy_coin_report() {
        let rom_path = std::env::var("ACCURACY_COIN_ROM").expect("set ACCURACY_COIN_ROM");
        let asm_path = std::env::var("ACCURACY_COIN_ASM").ok();
        let rom = std::fs::read(&rom_path).expect("read AccuracyCoin.nes");
        let mut nes = Nes::from_ines(&rom, 48000.0).expect("load AccuracyCoin");
        // Wait until AccuracyCoin reaches the main menu (Debug_EC == 0x0A)
        for _ in 0..300 {
            let _ = nes.step_frame();
            let _ = nes.take_audio_stereo();
            if nes.ram_byte(0x00EC) == 0x0A {
                break;
            }
        }
        for _ in 0..10 {
            let _ = nes.step_frame();
            let _ = nes.take_audio_stereo();
        }
        // Press START for 4 frames to trigger AutomaticallyRunEveryTestInROM
        nes.pad1_state = NES_BTN_START;
        for _ in 0..4 {
            let _ = nes.step_frame();
            let _ = nes.take_audio_stereo();
        }
        nes.pad1_state = 0;

        let mut started = false;
        let mut idle_frames = 0usize;
        let mut frames = 0usize;
        while frames < 8000 {
            let _ = nes.step_frame();
            let _ = nes.take_audio_stereo();
            frames += 1;
            let running = nes.ram_byte(0x0035);
            if running != 0 {
                started = true;
                idle_frames = 0;
            } else if started {
                idle_frames += 1;
                if idle_frames >= 30 && nes.ram_byte(0x0038) > 0 {
                    break;
                }
            }
        }
        eprintln!(
            "AccuracyCoin finished={started} in {frames} frames (ROM tally={}/{}, Debug_EC={:#04X}, PC={:#06X}, jammed={})",
            nes.ram_byte(0x0038),
            nes.ram_byte(0x0037),
            nes.ram_byte(0x00EC),
            nes.cpu.pc,
            nes.cpu_jammed
        );

        let mut names = std::collections::BTreeMap::<u16, String>::new();
        if let Some(p) = asm_path {
            if let Ok(txt) = std::fs::read_to_string(p) {
                for line in txt.lines() {
                    let t = line.trim();
                    if let Some(rest) = t.strip_prefix("result_") {
                        if let Some((n, rhs)) = rest.split_once('=') {
                            let rhs = rhs.split(';').next().unwrap_or("").trim();
                            if let Some(hex) = rhs.strip_prefix('$') {
                                if let Ok(addr) = u16::from_str_radix(hex.trim(), 16) {
                                    if (0x0401..=0x04FF).contains(&addr) {
                                        names.insert(addr, n.trim().to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut pass = 0usize;
        let mut fail = 0usize;
        let mut skip = 0usize;
        let mut not_run = 0usize;
        for (addr, name) in &names {
            let val = nes.ram_byte(*addr);
            match val & 3 {
                1 => pass += 1,
                2 => {
                    fail += 1;
                    eprintln!("FAIL  ${addr:04X}  {name:<32}  err={}", val >> 2);
                }
                3 => {
                    skip += 1;
                    eprintln!("SKIP  ${addr:04X}  {name:<32}  raw={val:#04X}");
                }
                _ => {
                    not_run += 1;
                    eprintln!("UNRUN ${addr:04X}  {name:<32}");
                }
            }
        }
        eprintln!("=== SUMMARY: PASS={pass}  FAIL={fail}  SKIP={skip}  UNRUN={not_run}  TOTAL={} ===", names.len());
    }
}
