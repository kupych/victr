//! Native libretro game console host for ViCTR (`CH 03` Game Input).
//!
//! Dynamically loads installed libretro cores (e.g. `/usr/lib/libretro/*.so` or
//! `~/.config/retroarch/cores/*`) with zero build-time C dependencies, runs the core
//! at native console FPS, feeds raw 240p/480i frames straight into ViCTR's CRT physics
//! pipeline, and streams resampled PCM audio directly through ViCTR's analog TV DSP.
//!
//! Features:
//! - Auto-detects installed libretro cores and maps ROM extensions (NES, SNES, Genesis/MD,
//!   Master System, Game Gear, GB/GBC/GBA, PC Engine, PlayStation, Arcade)
//! - Keyboard + native Linux `/dev/input/js0` gamepad RetroPad input (bitmask + button API)
//! - Automatic SRAM battery saves (`.srm`) and Quick Save/Load States (`F2` / `F4`)
//! - ROM folder scanner exposing cartridges on `CH 03` (`GAME`) in the 90s Prevue Cable Guide
//! - `retro://<rom_path>` URL scheme for `channels.json` per-game / per-console pinned channels

use crate::audio::{AudioRing, RATE as AUDIO_RATE};
use crate::osd::Canvas;
use crate::provider::{Channel, ChannelKind, MediaItem};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ ROM Extensions & URL Scheme

pub const ROM_EXTS: &[&str] = &[
    "nes", "fds", "unif", "sfc", "smc", "fig", "swc", "md", "gen", "smd", "sms", "gg", "sg",
    "gba", "gb", "gbc", "pce", "p8", "n64", "z64", "v64", "gcm", "rvz", "wbfs", "ciso",
    "cdi", "gdi", "pbp", "cso", "zso", "chd", "cue", "iso", "zip",
];

fn rom_ext_key(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.to_ascii_lowercase().ends_with(".p8.png") {
            return "p8".to_string();
        }
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_rom_file(path: &Path) -> bool {
    let low = rom_ext_key(path);
    // Exclude `.zip` from drag-and-drop ambiguity unless explicitly picked, keep console extensions
    matches!(
        low.as_str(),
        "nes" | "fds" | "unif" | "sfc" | "smc" | "fig" | "swc"
            | "md" | "gen" | "smd" | "sms" | "gg" | "sg"
            | "gba" | "gb" | "gbc" | "pce" | "p8"
            | "n64" | "z64" | "v64" | "gcm" | "rvz" | "wbfs" | "ciso"
            | "cdi" | "gdi" | "pbp" | "cso" | "zso" | "chd" | "cue" | "iso"
    )
}

pub fn is_retro_url(src: &str) -> bool {
    let s = src.trim();
    s.len() >= 8 && s[..8].eq_ignore_ascii_case("retro://")
}

/// Parses `retro:///path/to/game.sfc?core=bsnes` into `(rom_path, optional_core_hint)`.
pub fn parse_retro_url(src: &str) -> (String, Option<String>) {
    let s = src.trim();
    let rest = if is_retro_url(s) { &s[8..] } else { s };
    if let Some((path, query)) = rest.split_once("?core=") {
        let core = query.split('&').next().unwrap_or("").trim();
        let hint = if core.is_empty() { None } else { Some(core.to_string()) };
        (path.to_string(), hint)
    } else {
        (rest.to_string(), None)
    }
}

pub fn make_retro_url(rom_path: &str, core_hint: Option<&str>) -> String {
    match core_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => format!("retro://{rom_path}?core={c}"),
        None => format!("retro://{rom_path}"),
    }
}

// ------------------------------------------------------------------ Config & Persistence

fn default_channel_num() -> u16 {
    3
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RetroConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_channel_num")]
    pub channel_number: u16,
    #[serde(default)]
    pub rom_dirs: Vec<String>,
    #[serde(default)]
    pub custom_core_dir: String,
    #[serde(default)]
    pub preferred_cores: HashMap<String, String>,
    #[serde(default)]
    pub last_rom: String,
    /// Selected Linux joystick device (`""` = Auto all real gamepads, or `"js1"` / `"/dev/input/js1"`).
    #[serde(default)]
    pub gamepad_device: String,
    /// Optional libretro core option overrides (`"pcsx2_renderer": "OpenGL"`, `"pcsx2_bios": "..."`, etc.).
    #[serde(default)]
    pub core_options: HashMap<String, String>,
}

impl Default for RetroConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            channel_number: default_channel_num(),
            rom_dirs: Vec::new(),
            custom_core_dir: String::new(),
            preferred_cores: HashMap::new(),
            last_rom: String::new(),
            gamepad_device: String::new(),
            core_options: HashMap::new(),
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("retro.json")))
}

pub fn retro_saves_dir() -> PathBuf {
    crate::settings::presets_dir()
        .and_then(|d| d.parent().map(|p| p.join("retro").join("saves")))
        .unwrap_or_else(|| std::env::temp_dir().join("victr-retro-saves"))
}

pub fn retro_system_dir() -> PathBuf {
    // Prefer user's existing RetroArch system dir if present so BIOS files work out of the box!
    if let Some(home) = std::env::var_os("HOME") {
        let ra = PathBuf::from(home).join(".config/retroarch/system");
        if ra.is_dir() {
            return ra;
        }
    }
    crate::settings::presets_dir()
        .and_then(|d| d.parent().map(|p| p.join("retro").join("system")))
        .unwrap_or_else(|| std::env::temp_dir().join("victr-retro-system"))
}

pub fn load_config() -> RetroConfig {
    let Some(path) = config_path() else { return RetroConfig::default() };
    let Ok(text) = std::fs::read_to_string(path) else { return RetroConfig::default() };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_config(cfg: &RetroConfig) -> Result<(), String> {
    let path = config_path().ok_or_else(|| "Couldn't locate config folder.".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create config folder: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("Couldn't save retro config: {e}"))
}

// ------------------------------------------------------------------ Core Discovery & Matching

#[derive(Clone, Debug)]
pub struct CoreInfo {
    pub name: String,
    pub path: PathBuf,
}

fn core_file_ext() -> &'static str {
    #[cfg(target_os = "windows")]
    { "dll" }
    #[cfg(target_os = "macos")]
    { "dylib" }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    { "so" }
}

pub fn discover_cores(custom_dir: &str) -> Vec<CoreInfo> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if !custom_dir.trim().is_empty() {
        dirs.push(PathBuf::from(custom_dir.trim()));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".config/retroarch/cores"));
        dirs.push(h.join(".local/share/retroarch/cores"));
    }
    #[cfg(not(target_os = "windows"))]
    {
        dirs.push(PathBuf::from("/usr/lib/libretro"));
        dirs.push(PathBuf::from("/usr/lib64/libretro"));
        dirs.push(PathBuf::from("/usr/local/lib/libretro"));
        dirs.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libretro"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("RetroArch\\cores"));
        }
        dirs.push(PathBuf::from(r"C:\RetroArch-Win64\cores"));
    }

    let ext_want = core_file_ext();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    // Always register ViCTR's built-in bare-metal Rust NES core (direct 2C02 12-phase NTSC wire).
    seen.insert(crate::nes::BARE_METAL_NES_CORE_NAME.to_string());
    out.push(CoreInfo {
        name: crate::nes::BARE_METAL_NES_CORE_NAME.into(),
        path: PathBuf::from(crate::nes::BARE_METAL_NES_SENTINEL),
    });
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if !p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(ext_want))
            {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            if !stem.contains("libretro") {
                continue;
            }
            let clean = stem.strip_suffix("_libretro").unwrap_or(stem).to_string();
            if seen.insert(clean.to_ascii_lowercase()) {
                out.push(CoreInfo { name: clean, path: p });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Infers a console family from parent directory names (e.g. `/roms/ps2/game.iso`, `/roms/gc/melee.iso`)
/// so shared disc extensions like `.iso`, `.chd`, and `.cue` route to the right core automatically.
fn console_hint_from_path(rom_path: &Path) -> Option<&'static str> {
    let mut cur = rom_path.parent();
    for _ in 0..3 {
        let dir = cur?;
        if let Some(name) = dir.file_name().and_then(|s| s.to_str()) {
            let low = name.to_ascii_lowercase();
            let norm: String = low.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if norm == "ps2" || norm == "playstation2" || norm == "pcsx2" || norm == "lrps2" {
                return Some("ps2");
            }
            if norm == "ps1" || norm == "psx" || norm == "playstation" || norm == "playstation1" {
                return Some("ps1");
            }
            if norm == "gc" || norm == "ngc" || norm == "gamecube" || norm == "wii" || norm == "dolphin" {
                return Some("gc");
            }
            if norm == "dc" || norm == "dreamcast" || norm == "naomi" || norm == "flycast" {
                return Some("dc");
            }
            if norm == "n64" || norm == "nintendo64" {
                return Some("n64");
            }
            if norm == "psp" || norm == "ppsspp" {
                return Some("psp");
            }
            if norm == "saturn" || norm == "segasaturn" {
                return Some("saturn");
            }
            if norm == "segacd" || norm == "megacd" {
                return Some("segacd");
            }
        }
        cur = dir.parent();
    }
    None
}

/// Picks the best installed libretro core for a ROM file (respecting optional hint & user overrides).
pub fn select_core_for_rom<'a>(
    rom_path: &Path,
    cores: &'a [CoreInfo],
    core_hint: Option<&str>,
    preferred: &HashMap<String, String>,
) -> Option<&'a CoreInfo> {
    if let Some(hint) = core_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let h_low = hint.to_ascii_lowercase();
        if let Some(found) = cores.iter().find(|c| {
            c.name.eq_ignore_ascii_case(&h_low)
                || c.name.to_ascii_lowercase().contains(&h_low)
                || c.path.to_string_lossy().to_ascii_lowercase().contains(&h_low)
        }) {
            return Some(found);
        }
    }

    let ext = rom_ext_key(rom_path);
    let folder_hint = console_hint_from_path(rom_path);

    // Check explicit preferred core by console folder hint first (e.g. `"ps2": "lrps2"`), then by extension.
    if let Some(fh) = folder_hint {
        if let Some(pref) = preferred.get(fh) {
            if let Some(found) = cores
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(pref) || c.path.to_string_lossy().contains(pref))
            {
                return Some(found);
            }
        }
    }
    if let Some(pref) = preferred.get(&ext) {
        if let Some(found) = cores
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(pref) || c.path.to_string_lossy().contains(pref))
        {
            return Some(found);
        }
    }

    let is_disc = matches!(ext.as_str(), "iso" | "chd" | "cue" | "cso" | "zso" | "pbp");
    let candidates: &[&str] = if is_disc {
        match folder_hint {
            Some("ps2") => &["lrps2", "pcsx2", "play"],
            Some("ps1") => &["mednafen_psx_hw", "mednafen_psx", "swanstation", "pcsx_rearmed"],
            Some("gc") => &["dolphin"],
            Some("dc") => &["flycast"],
            Some("psp") => &["ppsspp"],
            Some("saturn") => &["mednafen_saturn", "kronos", "yabause"],
            Some("segacd") => &["genesis_plus_gx", "picodrive"],
            _ => match ext.as_str() {
                "cso" | "zso" => &["lrps2", "pcsx2", "ppsspp"],
                "pbp" => &["mednafen_psx_hw", "mednafen_psx", "swanstation", "ppsspp"],
                "iso" => &["lrps2", "pcsx2", "dolphin", "mednafen_psx_hw", "mednafen_psx", "pcsx_rearmed", "swanstation", "ppsspp"],
                _ => &["mednafen_psx_hw", "mednafen_psx", "pcsx_rearmed", "swanstation", "lrps2", "pcsx2", "flycast", "genesis_plus_gx"],
            },
        }
    } else {
        match ext.as_str() {
            "nes" => &[crate::nes::BARE_METAL_NES_CORE_NAME, "mesen", "fceumm", "nestopia", "quicknes"],
            "fds" | "unif" => &["mesen", "fceumm", "nestopia", "quicknes"],
            "sfc" | "smc" | "fig" | "swc" => &["bsnes", "snes9x", "mesen-s", "bsnes_mercury"],
            "md" | "gen" | "smd" | "sms" | "gg" | "sg" => &["genesis_plus_gx", "picodrive", "blastem"],
            "gba" => &["mgba", "vba_next", "vbam", "gpsp"],
            "gb" | "gbc" => &["mgba", "gambatte", "sameboy", "tgbdual"],
            "pce" => &["mednafen_pce", "mednafen_pce_fast", "mednafen_supergrafx"],
            "p8" => &["fake08", "retro8"],
            "n64" | "z64" | "v64" => &["mupen64plus_next", "parallel_n64"],
            "gcm" | "rvz" | "wbfs" | "ciso" => &["dolphin"],
            "cdi" | "gdi" => &["flycast"],
            "zip" => &["mame", "fbneo", "fbalpha", "snes9x", "mesen"],
            _ => &[],
        }
    };

    for want in candidates {
        if let Some(c) = cores.iter().find(|c| c.name.eq_ignore_ascii_case(want)) {
            return Some(c);
        }
    }
    for want in candidates {
        if let Some(c) = cores.iter().find(|c| c.name.to_ascii_lowercase().contains(want)) {
            return Some(c);
        }
    }
    None
}

fn console_label_for_path(rom_path: &Path, ext: &str) -> &'static str {
    if let Some(fh) = console_hint_from_path(rom_path) {
        return match fh {
            "ps2" => "PS2",
            "ps1" => "PS1",
            "gc" => "GC/WII",
            "dc" => "DREAMCAST",
            "n64" => "N64",
            "psp" => "PSP",
            "saturn" => "SATURN",
            "segacd" => "SEGA CD",
            _ => "DISC",
        };
    }
    match ext {
        "nes" | "fds" | "unif" => "NES",
        "sfc" | "smc" | "fig" | "swc" => "SNES",
        "md" | "gen" | "smd" => "GENESIS",
        "sms" => "SMS",
        "gg" => "GAME GEAR",
        "gba" => "GBA",
        "gb" => "GB",
        "gbc" => "GBC",
        "pce" => "PC ENGINE",
        "p8" => "PICO-8",
        "n64" | "z64" | "v64" => "N64",
        "gcm" | "rvz" | "wbfs" | "ciso" => "GC/WII",
        "cdi" | "gdi" => "DREAMCAST",
        "cso" | "zso" => "PS2",
        "chd" | "cue" | "iso" | "pbp" => "DISC",
        _ => "ARCADE",
    }
}

// ------------------------------------------------------------------ ROM Scanner & Standby Screen

fn scan_roms_recursive(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.is_file() {
            let ext = rom_ext_key(&p);
            if !ext.is_empty() && ROM_EXTS.iter().any(|r| r.eq_ignore_ascii_case(&ext)) {
                out.push(p);
            }
        } else if p.is_dir() {
            scan_roms_recursive(&p, depth + 1, out);
        }
    }
}

fn dedup_rom_paths(rom_files: Vec<PathBuf>) -> Vec<PathBuf> {
    use std::collections::HashSet;

    // 1. Deduplicate identical files discovered via overlapping `rom_dirs` or symlinks.
    let mut seen_canon: HashSet<PathBuf> = HashSet::new();
    let mut unique: Vec<PathBuf> = Vec::with_capacity(rom_files.len());
    for p in rom_files {
        let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen_canon.insert(canon) {
            unique.push(p);
        }
    }

    // 2. If an extracted ROM (e.g. `Dr. Mario.nes`) sits next to a `.zip` with the same
    //    file stem in the same directory, drop the redundant `.zip` archive entry.
    let extracted_stems: HashSet<(PathBuf, String)> = unique
        .iter()
        .filter(|p| !rom_ext_key(p).eq_ignore_ascii_case("zip"))
        .filter_map(|p| {
            let parent = p.parent()?.to_path_buf();
            let stem = p.file_stem()?.to_str()?.to_ascii_lowercase();
            Some((parent, stem))
        })
        .collect();
    unique.retain(|p| {
        if !rom_ext_key(p).eq_ignore_ascii_case("zip") {
            return true;
        }
        let Some(parent) = p.parent() else { return true };
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { return true };
        !extracted_stems.contains(&(parent.to_path_buf(), stem.to_ascii_lowercase()))
    });

    unique.sort();
    unique
}

pub fn build_console_channel(cfg: &RetroConfig, cores: &[CoreInfo]) -> Option<Channel> {
    if !cfg.enabled || cores.is_empty() {
        return None;
    }
    let mut rom_files = Vec::new();
    for dir in &cfg.rom_dirs {
        let p = Path::new(dir.trim());
        if p.is_dir() {
            scan_roms_recursive(p, 0, &mut rom_files);
        }
    }
    rom_files = dedup_rom_paths(rom_files);

    let mut items: Vec<MediaItem> = rom_files
        .into_iter()
        .filter_map(|p| {
            let core = select_core_for_rom(&p, cores, None, &cfg.preferred_cores)?;
            let ext = rom_ext_key(&p);
            let sys = console_label_for_path(&p, &ext);
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("Cartridge");
            let stem = if fname.to_ascii_lowercase().ends_with(".p8.png") && fname.len() > 7 {
                &fname[..fname.len() - 7]
            } else {
                p.file_stem().and_then(|s| s.to_str()).unwrap_or("Cartridge")
            };
            let path_str = p.to_string_lossy().to_string();
            Some(MediaItem {
                id: path_str.clone(),
                title: format!("[{sys}] {stem}"),
                season: None,
                episode: None,
                overview: format!("{sys} cartridge · core: {}", core.name),
                runtime_secs: 3600.0,
                played: false,
                resume_secs: 0.0,
                artwork_id: String::new(),
                stream_url: make_retro_url(&path_str, Some(&core.name)),
                ..Default::default()
            })
        })
        .collect();
    items.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));

    // If no ROM dirs scanned yet, include last_rom or a standby sentinel so CH 03 is always tunable!
    if items.is_empty() {
        if !cfg.last_rom.trim().is_empty() && Path::new(cfg.last_rom.trim()).is_file() {
            let p = Path::new(cfg.last_rom.trim());
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Cartridge");
            let url = make_retro_url(cfg.last_rom.trim(), None);
            items.push(MediaItem {
                id: cfg.last_rom.clone(),
                title: stem.to_string(),
                season: None,
                episode: None,
                overview: "Last played cartridge".into(),
                runtime_secs: 3600.0,
                played: false,
                resume_secs: 0.0,
                artwork_id: String::new(),
                stream_url: url,
                ..Default::default()
            });
        } else {
            items.push(MediaItem {
                id: "retro:standby".into(),
                title: "INSERT CARTRIDGE".into(),
                season: None,
                episode: None,
                overview: "Drag & drop a ROM onto the TV or add ROM folders in Channels & Sources -> Game Console.".into(),
                runtime_secs: 3600.0,
                played: false,
                resume_secs: 0.0,
                artwork_id: String::new(),
                stream_url: "retro://standby".into(),
                ..Default::default()
            });
        }
    }

    let next_up = if !cfg.last_rom.is_empty() && items.iter().any(|i| i.id == cfg.last_rom) {
        Some(cfg.last_rom.clone())
    } else {
        items.first().map(|i| i.id.clone())
    };
    let core_list: String = cores
        .iter()
        .take(5)
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    Some(Channel {
        number: cfg.channel_number.max(2),
        provider_id: "retro".into(),
        source_key: "retro:console".into(),
        callsign: "GAME".into(),
        name: "Game Console".into(),
        artwork_id: String::new(),
        channel_type: "game".into(),
        profile_override: None,
        badge: None,
        kind: ChannelKind::Series {
            series_id: "retro:console".into(),
            overview: format!("CH {:02} RF/AV Game Input · Cores: {core_list}", cfg.channel_number.max(2)),
            is_continue: false,
            is_favorite: true,
            episodes: items,
            next_up_episode_id: next_up,
            loaded_episodes: true,
        },
    })
}

/// Renders a crisp 640×480 90s blue console-standby screen ("CH 03 GAME INPUT — INSERT CARTRIDGE").
pub fn render_standby_frame(ch_num: u16, msg: &str) -> Arc<(usize, usize, Vec<u8>)> {
    let mut c = Canvas::new(640, 480);
    c.fill_vgrad(0, 0, 640, 480, [14, 40, 152, 255], [10, 26, 114, 255]);
    let badge = format!("CH {:02}  GAME INPUT", ch_num);
    c.draw_text(44, 40, &badge, 2, 2, [96, 255, 134, 255], Some([6, 14, 48, 255]));
    c.draw_text(136, 184, "INSERT CARTRIDGE", 3, 3, [248, 212, 74, 255], Some([6, 14, 48, 255]));
    c.draw_text(
        82,
        244,
        "DRAG & DROP A ROM ONTO THE TV, PRESS E FOR ROMS,",
        1,
        2,
        [236, 244, 255, 255],
        None,
    );
    c.draw_text(
        106,
        270,
        "OR OPEN CHANNELS & SOURCES -> GAME CONSOLE",
        1,
        2,
        [182, 214, 255, 255],
        None,
    );
    if !msg.is_empty() {
        c.draw_text_clipped(60, 326, msg, 520, 1, 2, [255, 168, 132, 255], None);
    }
    c.draw_text(
        64,
        408,
        "KEYS: ARROWS=DPAD  Z/X=B/A  A/S=Y/X  Q/W=L/R  ENTER=START",
        1,
        2,
        [152, 212, 255, 255],
        None,
    );
    Arc::new((640, 480, c.rgba))
}

// ------------------------------------------------------------------ RetroPad Input Bitmask & Analog State

pub const BTN_B: u32 = 1 << 0;
pub const BTN_Y: u32 = 1 << 1;
pub const BTN_SELECT: u32 = 1 << 2;
pub const BTN_START: u32 = 1 << 3;
pub const BTN_UP: u32 = 1 << 4;
pub const BTN_DOWN: u32 = 1 << 5;
pub const BTN_LEFT: u32 = 1 << 6;
pub const BTN_RIGHT: u32 = 1 << 7;
pub const BTN_A: u32 = 1 << 8;
pub const BTN_X: u32 = 1 << 9;
pub const BTN_L: u32 = 1 << 10;
pub const BTN_R: u32 = 1 << 11;
pub const BTN_L2: u32 = 1 << 12;
pub const BTN_R2: u32 = 1 << 13;
pub const BTN_L3: u32 = 1 << 14;
pub const BTN_R3: u32 = 1 << 15;
/// Xbox / PlayStation / Home / Guide button (`BTN_MODE`, evdev `0x13c`) for opening the 90s Cable Guide.
/// Placed at bit 16 so bits 0..15 match the exact 16-bit libretro RetroPad mask (including L2/R2/L3/R3).
pub const BTN_GUIDE: u32 = 1 << 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GamepadState {
    /// RetroPad buttons bits 0..15 + `BTN_GUIDE` at bit 16 (physical D-pad + buttons + trigger thresholds).
    pub buttons: u32,
    /// Left analog stick thresholded to D-pad bits (for UI menus & 2D digital-only cores).
    pub stick_dpad: u32,
    /// Left analog stick (-32768..=32767).
    pub lx: i16,
    pub ly: i16,
    /// Right analog stick (-32768..=32767).
    pub rx: i16,
    pub ry: i16,
    /// Analog triggers (0..=32767).
    pub lt: i16,
    pub rt: i16,
}

impl GamepadState {
    /// Combined digital mask for UI navigation, web channels, and 2D digital-only cores.
    pub fn ui_mask(self) -> u32 {
        self.buttons | self.stick_dpad
    }
}

// ------------------------------------------------------------------ Native Linux `/dev/input/js*` Gamepad Discovery & Reader

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GamepadInfo {
    pub id: String,
    pub path: String,
    pub name: String,
    pub is_gamepad: bool,
}

impl GamepadInfo {
    pub fn display_label(&self) -> String {
        if self.name.is_empty() {
            self.id.clone()
        } else {
            format!("{} — {}", self.id, self.name)
        }
    }
}

fn parse_sysfs_bitset(raw: &str) -> Vec<u64> {
    raw.split_whitespace()
        .rev()
        .map(|w| u64::from_str_radix(w, 16).unwrap_or(0))
        .collect()
}

fn bitset_has(words: &[u64], bit: usize) -> bool {
    let wi = bit / 64;
    let bi = bit % 64;
    words.get(wi).is_some_and(|w| (w & (1u64 << bi)) != 0)
}

fn looks_like_non_gamepad(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "led controller",
        "rgb",
        "aura",
        "mystic light",
        "keyboard",
        "mouse",
        "touchpad",
        "trackpad",
        "accelerometer",
        "gyro",
        "sensor",
        "consumer control",
        "system control",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

fn classify_gamepad(name: &str, key_words: &[u64]) -> bool {
    if looks_like_non_gamepad(name) {
        return false;
    }
    // BTN_SOUTH / BTN_GAMEPAD (0x130) or BTN_JOYSTICK (0x120)
    bitset_has(key_words, 0x130) || bitset_has(key_words, 0x120)
}

fn is_nintendo_layout(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("nintendo") || low.contains("pro controller") || low.contains("joy-con") || low.contains("switch")
}

/// Replicates Linux `drivers/input/joydev.c` button numbering from `capabilities/key`.
fn build_joydev_button_map(key_words: &[u64], nintendo_layout: bool) -> Vec<u32> {
    if key_words.is_empty() {
        return vec![BTN_B, BTN_A, BTN_Y, BTN_X, BTN_L, BTN_R, BTN_SELECT, BTN_START];
    }
    let map_code = |code: usize| -> u32 {
        match code {
            0x130 => BTN_B, // BTN_SOUTH (Cross / Xbox A)
            0x131 => BTN_A, // BTN_EAST  (Circle / Xbox B)
            0x133 => {
                if nintendo_layout { BTN_X } else { BTN_Y } // BTN_NORTH (Nintendo X / Xbox X / PS Square)
            }
            0x134 => {
                if nintendo_layout { BTN_Y } else { BTN_X } // BTN_WEST  (Nintendo Y / Xbox Y / PS Triangle)
            }
            0x136 => BTN_L,      // BTN_TL  (L1 / LB)
            0x137 => BTN_R,      // BTN_TR  (R1 / RB)
            0x138 => BTN_L2,     // BTN_TL2 (L2 / ZL)
            0x139 => BTN_R2,     // BTN_TR2 (R2 / ZR)
            0x13a => BTN_SELECT, // BTN_SELECT
            0x13b => BTN_START,  // BTN_START
            0x13c => BTN_GUIDE,  // BTN_MODE (Xbox / PS / Home)
            0x13d => BTN_L3,     // BTN_THUMBL (L3)
            0x13e => BTN_R3,     // BTN_THUMBR (R3)
            0x220 => BTN_UP,     // BTN_DPAD_UP
            0x221 => BTN_DOWN,   // BTN_DPAD_DOWN
            0x222 => BTN_LEFT,   // BTN_DPAD_LEFT
            0x223 => BTN_RIGHT,  // BTN_DPAD_RIGHT
            _ => 0,
        }
    };
    let max_bit = (key_words.len() * 64).min(0x300);
    let mut out = Vec::new();
    for code in 0x120..max_bit {
        if bitset_has(key_words, code) {
            out.push(map_code(code));
        }
    }
    for code in 0x100..0x120.min(max_bit) {
        if bitset_has(key_words, code) {
            out.push(map_code(code));
        }
    }
    out
}

/// Replicates Linux `drivers/input/joydev.c` axis numbering from `capabilities/abs`.
fn build_joydev_axis_map(abs_words: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    let max_bit = (abs_words.len() * 64).min(64);
    for code in 0..max_bit {
        if bitset_has(abs_words, code) {
            out.push(code as u8);
        }
    }
    out
}

#[cfg(target_os = "linux")]
pub fn discover_gamepads() -> Vec<GamepadInfo> {
    let mut found: Vec<(u32, GamepadInfo)> = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    for entry in rd.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        let Some(num_str) = id.strip_prefix("js") else { continue };
        let Ok(idx) = num_str.parse::<u32>() else { continue };
        let dev_path = format!("/dev/input/{id}");
        if !Path::new(&dev_path).exists() {
            continue;
        }
        let sys_dev = entry.path().join("device");
        let name = std::fs::read_to_string(sys_dev.join("name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let key_words = std::fs::read_to_string(sys_dev.join("capabilities/key"))
            .map(|s| parse_sysfs_bitset(&s))
            .unwrap_or_default();
        let is_gamepad = classify_gamepad(&name, &key_words);
        found.push((
            idx,
            GamepadInfo {
                id,
                path: dev_path,
                name,
                is_gamepad,
            },
        ));
    }
    found.sort_by_key(|(idx, _)| *idx);
    found.into_iter().map(|(_, info)| info).collect()
}

#[cfg(not(target_os = "linux"))]
pub fn discover_gamepads() -> Vec<GamepadInfo> {
    Vec::new()
}

#[cfg(target_os = "linux")]
struct OpenGamepad {
    id: String,
    name: String,
    file: std::fs::File,
    btn_map: Vec<u32>,
    axis_map: Vec<u8>,
    has_rx_ry: bool,
    buttons: u32,
    trigger_bits: u32,
    stick_bits: u32,
    hat_bits: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: i16,
    rt: i16,
}

#[cfg(target_os = "linux")]
impl OpenGamepad {
    fn open(info: &GamepadInfo) -> Option<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x800) // O_NONBLOCK
            .open(&info.path)
            .ok()?;
        let sys_dev = PathBuf::from("/sys/class/input").join(&info.id).join("device");
        let key_words = std::fs::read_to_string(sys_dev.join("capabilities/key"))
            .map(|s| parse_sysfs_bitset(&s))
            .unwrap_or_default();
        let abs_words = std::fs::read_to_string(sys_dev.join("capabilities/abs"))
            .map(|s| parse_sysfs_bitset(&s))
            .unwrap_or_default();
        let btn_map = build_joydev_button_map(&key_words, is_nintendo_layout(&info.name));
        let axis_map = build_joydev_axis_map(&abs_words);
        let has_rx_ry = axis_map.contains(&3) && axis_map.contains(&4);
        Some(Self {
            id: info.id.clone(),
            name: if info.name.is_empty() { info.id.clone() } else { info.name.clone() },
            file,
            btn_map,
            axis_map,
            has_rx_ry,
            buttons: 0,
            trigger_bits: 0,
            stick_bits: 0,
            hat_bits: 0,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
            lt: 0,
            rt: 0,
        })
    }

    fn apply_deadzone(v: i16) -> i16 {
        const ANALOG_DEAD: i32 = 2400; // ~7% inner deadzone to eliminate stick drift
        if (v as i32).abs() < ANALOG_DEAD { 0 } else { v }
    }

    fn poll(&mut self) -> Result<GamepadState, ()> {
        use std::io::Read;
        let mut ev = [0u8; 8];
        loop {
            match self.file.read(&mut ev) {
                Ok(8) => {
                    let value = i16::from_le_bytes([ev[4], ev[5]]);
                    let kind = ev[6] & !0x80; // strip JS_EVENT_INIT
                    let number = ev[7] as usize;
                    if kind == 1 {
                        let bit = self.btn_map.get(number).copied().unwrap_or(0);
                        if value != 0 {
                            self.buttons |= bit;
                        } else {
                            self.buttons &= !bit;
                        }
                    } else if kind == 2 {
                        const DPAD_DEAD: i16 = 12000;
                        const TRIG_PRESS: i16 = 6000;
                        let abs_code = self.axis_map.get(number).copied().unwrap_or_else(|| match number {
                            0 => 0,
                            1 => 1,
                            2 => 2,
                            3 => 3,
                            4 => 4,
                            5 => 5,
                            6 => 16,
                            7 => 17,
                            _ => 255,
                        });
                        match abs_code {
                            0 => {
                                // ABS_X (left stick horizontal)
                                self.lx = Self::apply_deadzone(value);
                                self.stick_bits &= !(BTN_LEFT | BTN_RIGHT);
                                if value < -DPAD_DEAD {
                                    self.stick_bits |= BTN_LEFT;
                                } else if value > DPAD_DEAD {
                                    self.stick_bits |= BTN_RIGHT;
                                }
                            }
                            1 => {
                                // ABS_Y (left stick vertical)
                                self.ly = Self::apply_deadzone(value);
                                self.stick_bits &= !(BTN_UP | BTN_DOWN);
                                if value < -DPAD_DEAD {
                                    self.stick_bits |= BTN_UP;
                                } else if value > DPAD_DEAD {
                                    self.stick_bits |= BTN_DOWN;
                                }
                            }
                            2 => {
                                // ABS_Z: Left Trigger (L2) on Xbox / DualShock / DualSense,
                                // or Right Stick X on legacy pads without ABS_RX/ABS_RY.
                                if self.has_rx_ry {
                                    let trig = ((value as i32 + 32767) / 2).clamp(0, 32767) as i16;
                                    self.lt = if trig < 800 { 0 } else { trig };
                                    if trig > TRIG_PRESS {
                                        self.trigger_bits |= BTN_L2;
                                    } else {
                                        self.trigger_bits &= !BTN_L2;
                                    }
                                } else {
                                    self.rx = Self::apply_deadzone(value);
                                }
                            }
                            3 => {
                                // ABS_RX (right stick horizontal)
                                self.rx = Self::apply_deadzone(value);
                            }
                            4 => {
                                // ABS_RY (right stick vertical)
                                self.ry = Self::apply_deadzone(value);
                            }
                            5 => {
                                // ABS_RZ: Right Trigger (R2) on Xbox / DualShock / DualSense,
                                // or Right Stick Y on legacy pads without ABS_RX/ABS_RY.
                                if self.has_rx_ry {
                                    let trig = ((value as i32 + 32767) / 2).clamp(0, 32767) as i16;
                                    self.rt = if trig < 800 { 0 } else { trig };
                                    if trig > TRIG_PRESS {
                                        self.trigger_bits |= BTN_R2;
                                    } else {
                                        self.trigger_bits &= !BTN_R2;
                                    }
                                } else {
                                    self.ry = Self::apply_deadzone(value);
                                }
                            }
                            16 => {
                                // ABS_HAT0X (D-pad horizontal)
                                self.hat_bits &= !(BTN_LEFT | BTN_RIGHT);
                                if value < -DPAD_DEAD {
                                    self.hat_bits |= BTN_LEFT;
                                } else if value > DPAD_DEAD {
                                    self.hat_bits |= BTN_RIGHT;
                                }
                            }
                            17 => {
                                // ABS_HAT0Y (D-pad vertical)
                                self.hat_bits &= !(BTN_UP | BTN_DOWN);
                                if value < -DPAD_DEAD {
                                    self.hat_bits |= BTN_UP;
                                } else if value > DPAD_DEAD {
                                    self.hat_bits |= BTN_DOWN;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return Err(()),
            }
        }
        Ok(GamepadState {
            buttons: self.buttons | self.trigger_bits | self.hat_bits,
            stick_dpad: self.stick_bits,
            lx: self.lx,
            ly: self.ly,
            rx: self.rx,
            ry: self.ry,
            lt: self.lt,
            rt: self.rt,
        })
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct LinuxGamepad {
    selected: String, // "" = auto (all real gamepads), or "js1" / "/dev/input/js1"
    devices: Vec<OpenGamepad>,
    last_probe: Instant,
    changed: bool,
}

#[cfg(target_os = "linux")]
impl LinuxGamepad {
    pub(crate) fn new(selected: String) -> Self {
        let mut gp = Self {
            selected,
            devices: Vec::new(),
            last_probe: Instant::now() - Duration::from_secs(5),
            changed: true,
        };
        gp.refresh_devices();
        gp
    }

    pub(crate) fn set_selected(&mut self, selected: String) {
        self.selected = selected;
        self.devices.clear();
        self.last_probe = Instant::now() - Duration::from_secs(5);
        self.changed = true;
        self.refresh_devices();
    }

    pub(crate) fn active_summary(&self) -> String {
        if self.devices.is_empty() {
            if self.selected.is_empty() {
                "None (keyboard only)".into()
            } else {
                format!("{} not connected (keyboard only)", self.selected)
            }
        } else {
            self.devices
                .iter()
                .map(|d| format!("{} ({})", d.name, d.id))
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    pub(crate) fn take_changed_summary(&mut self) -> Option<String> {
        if self.changed {
            self.changed = false;
            Some(self.active_summary())
        } else {
            None
        }
    }

    fn refresh_devices(&mut self) {
        if self.last_probe.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_probe = Instant::now();
        let all = discover_gamepads();
        let sel = self.selected.trim();
        let wanted: Vec<&GamepadInfo> = if sel.is_empty() {
            all.iter().filter(|g| g.is_gamepad).collect()
        } else {
            all.iter().filter(|g| g.id == sel || g.path == sel).collect()
        };

        // Remove any currently-open devices no longer in `wanted`
        let before = self.devices.len();
        self.devices.retain(|d| wanted.iter().any(|w| w.id == d.id));
        if self.devices.len() != before {
            self.changed = true;
        }
        // Open any newly attached wanted devices
        for info in wanted {
            if !self.devices.iter().any(|d| d.id == info.id) {
                if let Some(opened) = OpenGamepad::open(info) {
                    self.devices.push(opened);
                    self.changed = true;
                }
            }
        }
    }

    pub(crate) fn poll_state(&mut self) -> GamepadState {
        self.refresh_devices();
        let mut out = GamepadState::default();
        let mut i = 0;
        while i < self.devices.len() {
            match self.devices[i].poll() {
                Ok(st) => {
                    out.buttons |= st.buttons;
                    out.stick_dpad |= st.stick_dpad;
                    if (st.lx as i32).abs() > (out.lx as i32).abs() { out.lx = st.lx; }
                    if (st.ly as i32).abs() > (out.ly as i32).abs() { out.ly = st.ly; }
                    if (st.rx as i32).abs() > (out.rx as i32).abs() { out.rx = st.rx; }
                    if (st.ry as i32).abs() > (out.ry as i32).abs() { out.ry = st.ry; }
                    out.lt = out.lt.max(st.lt);
                    out.rt = out.rt.max(st.rt);
                    i += 1;
                }
                Err(()) => {
                    self.devices.remove(i);
                    self.changed = true;
                }
            }
        }
        out
    }

    pub(crate) fn poll_mask(&mut self) -> u32 {
        self.poll_state().ui_mask()
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) struct LinuxGamepad;

#[cfg(not(target_os = "linux"))]
impl LinuxGamepad {
    pub(crate) fn new(_selected: String) -> Self { Self }
    pub(crate) fn set_selected(&mut self, _selected: String) {}
    pub(crate) fn active_summary(&self) -> String { "Keyboard only".into() }
    pub(crate) fn take_changed_summary(&mut self) -> Option<String> { None }
    pub(crate) fn poll_state(&mut self) -> GamepadState { GamepadState::default() }
    pub(crate) fn poll_mask(&mut self) -> u32 { 0 }
}

// ------------------------------------------------------------------ Libretro FFI & Dynamic Loader

#[repr(C)]
struct RetroSystemInfo {
    library_name: *const c_char,
    library_version: *const c_char,
    valid_extensions: *const c_char,
    need_fullpath: bool,
    block_extract: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RetroGameGeometry {
    base_width: c_uint,
    base_height: c_uint,
    max_width: c_uint,
    max_height: c_uint,
    aspect_ratio: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RetroSystemTiming {
    fps: f64,
    sample_rate: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RetroSystemAvInfo {
    geometry: RetroGameGeometry,
    timing: RetroSystemTiming,
}

#[repr(C)]
struct RetroGameInfo {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}

#[repr(C)]
struct RetroLogCallback {
    log: Option<unsafe extern "C" fn(c_uint, *const c_char)>,
}

const RETRO_NUM_CORE_OPTION_VALUES_MAX: usize = 128;

#[repr(C)]
struct RetroVariable {
    key: *const c_char,
    value: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RetroCoreOptionValue {
    value: *const c_char,
    label: *const c_char,
}

#[repr(C)]
struct RetroCoreOptionDefinition {
    key: *const c_char,
    desc: *const c_char,
    info: *const c_char,
    values: [RetroCoreOptionValue; RETRO_NUM_CORE_OPTION_VALUES_MAX],
    default_value: *const c_char,
}

#[repr(C)]
struct RetroCoreOptionsIntl {
    us: *const RetroCoreOptionDefinition,
    local: *const RetroCoreOptionDefinition,
}

#[repr(C)]
struct RetroCoreOptionV2Category {
    key: *const c_char,
    desc: *const c_char,
    info: *const c_char,
}

#[repr(C)]
struct RetroCoreOptionV2Definition {
    key: *const c_char,
    desc: *const c_char,
    desc_categorized: *const c_char,
    info: *const c_char,
    info_categorized: *const c_char,
    category_key: *const c_char,
    values: [RetroCoreOptionValue; RETRO_NUM_CORE_OPTION_VALUES_MAX],
    default_value: *const c_char,
}

#[repr(C)]
struct RetroCoreOptionsV2 {
    categories: *const RetroCoreOptionV2Category,
    definitions: *const RetroCoreOptionV2Definition,
}

#[repr(C)]
struct RetroCoreOptionsV2Intl {
    us: *const RetroCoreOptionsV2,
    local: *const RetroCoreOptionsV2,
}

/// Manages libretro core options (V0 `SET_VARIABLES`, V1 `SET_CORE_OPTIONS`, V2 `SET_CORE_OPTIONS_V2`),
/// applying authentic CRT-friendly defaults (validated against each core's declared allowed values)
/// and user overrides from `retro.json`.
struct CoreOptionStore {
    user_overrides: HashMap<String, String>,
    crt_defaults: HashMap<String, String>,
    values: HashMap<String, CString>,
}

impl CoreOptionStore {
    fn new(user_overrides: HashMap<String, String>) -> Self {
        let mut crt_defaults: HashMap<String, String> = HashMap::new();
        // Authentic CRT defaults for 3D HW cores (only applied if the core declares a matching value):
        // LRPS2 / PCSX2: OpenGL renderer + 1x native PS2 480i/240p resolution
        crt_defaults.insert("pcsx2_renderer".into(), "OpenGL".into());
        crt_defaults.insert("pcsx2_upscale_multiplier".into(), "1".into());
        // Dolphin: OpenGL renderer + 1x native resolution
        crt_defaults.insert("dolphin_renderer".into(), "Hardware".into());
        crt_defaults.insert("dolphin_efb_scale".into(), "x1 (640 x 528)".into());
        // Flycast: native 640x480 Dreamcast resolution
        crt_defaults.insert("reicast_internal_resolution".into(), "640x480".into());
        // Beetle PSX HW: OpenGL HW renderer + 1x native PS1 resolution
        crt_defaults.insert("beetle_psx_hw_renderer".into(), "hardware_gl".into());
        crt_defaults.insert("beetle_psx_hw_internal_resolution".into(), "1x(native)".into());

        let mut values = HashMap::new();
        for (k, v) in &crt_defaults {
            if let Ok(cs) = CString::new(v.as_str()) {
                values.insert(k.clone(), cs);
            }
        }
        for (k, v) in &user_overrides {
            if let Ok(cs) = CString::new(v.as_str()) {
                values.insert(k.clone(), cs);
            }
        }
        Self {
            user_overrides,
            crt_defaults,
            values,
        }
    }

    fn register_option(&mut self, key: &str, default_val: &str, allowed: &[String]) {
        if key.is_empty() {
            return;
        }
        // Priority: 1) User override from retro.json  2) Validated CRT default  3) Core's default_value
        let chosen = if let Some(u) = self.user_overrides.get(key) {
            u.as_str()
        } else if let Some(d) = self.crt_defaults.get(key) {
            if allowed.is_empty() || allowed.iter().any(|a| a == d) {
                d.as_str()
            } else if !default_val.is_empty() {
                default_val
            } else {
                allowed.first().map(String::as_str).unwrap_or("")
            }
        } else if !default_val.is_empty() {
            default_val
        } else {
            allowed.first().map(String::as_str).unwrap_or("")
        };
        if !chosen.is_empty() {
            if let Ok(cs) = CString::new(chosen) {
                self.values.insert(key.to_string(), cs);
            }
        }
    }

    unsafe fn register_v0(&mut self, mut ptr: *const RetroVariable) {
        if ptr.is_null() {
            return;
        }
        while !unsafe { (*ptr).key }.is_null() {
            let key = unsafe { CStr::from_ptr((*ptr).key) }.to_string_lossy().into_owned();
            let raw_val = if unsafe { (*ptr).value }.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr((*ptr).value) }.to_string_lossy().into_owned()
            };
            // Format: "Description; val1|val2|val3"
            let opts_str = raw_val.split_once(';').map(|(_, r)| r.trim()).unwrap_or("");
            let allowed: Vec<String> = opts_str
                .split('|')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let def = allowed.first().map(String::as_str).unwrap_or("");
            self.register_option(&key, def, &allowed);
            ptr = unsafe { ptr.add(1) };
        }
    }

    unsafe fn register_v1(&mut self, mut ptr: *const RetroCoreOptionDefinition) {
        if ptr.is_null() {
            return;
        }
        while !unsafe { (*ptr).key }.is_null() {
            let def_ref = unsafe { &*ptr };
            let key = unsafe { CStr::from_ptr(def_ref.key) }.to_string_lossy().into_owned();
            let mut allowed = Vec::new();
            for v in &def_ref.values {
                if v.value.is_null() {
                    break;
                }
                allowed.push(unsafe { CStr::from_ptr(v.value) }.to_string_lossy().into_owned());
            }
            let def_val = if def_ref.default_value.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(def_ref.default_value) }.to_string_lossy().into_owned()
            };
            self.register_option(&key, &def_val, &allowed);
            ptr = unsafe { ptr.add(1) };
        }
    }

    unsafe fn register_v2(&mut self, mut ptr: *const RetroCoreOptionV2Definition) {
        if ptr.is_null() {
            return;
        }
        while !unsafe { (*ptr).key }.is_null() {
            let def_ref = unsafe { &*ptr };
            let key = unsafe { CStr::from_ptr(def_ref.key) }.to_string_lossy().into_owned();
            let mut allowed = Vec::new();
            for v in &def_ref.values {
                if v.value.is_null() {
                    break;
                }
                allowed.push(unsafe { CStr::from_ptr(v.value) }.to_string_lossy().into_owned());
            }
            let def_val = if def_ref.default_value.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(def_ref.default_value) }.to_string_lossy().into_owned()
            };
            self.register_option(&key, &def_val, &allowed);
            ptr = unsafe { ptr.add(1) };
        }
    }

    fn get_ptr(&self, key: &str) -> Option<*const c_char> {
        self.values.get(key).map(|cs| cs.as_ptr())
    }
}

const RETRO_HW_FRAME_BUFFER_VALID: *const c_void = usize::MAX as *const c_void;

#[cfg(test)]
const RETRO_HW_CONTEXT_NONE: c_uint = 0;
const RETRO_HW_CONTEXT_OPENGL: c_uint = 1;
const RETRO_HW_CONTEXT_OPENGLES2: c_uint = 2;
const RETRO_HW_CONTEXT_OPENGL_CORE: c_uint = 3;
const RETRO_HW_CONTEXT_OPENGLES3: c_uint = 4;
const RETRO_HW_CONTEXT_OPENGLES_VERSION: c_uint = 5;

type FnHwContextReset = unsafe extern "C" fn();
type FnHwGetCurrentFramebuffer = unsafe extern "C" fn() -> usize;
type FnHwGetProcAddress = unsafe extern "C" fn(*const c_char) -> *const c_void;

/// Exact `libretro.h` `struct retro_hw_render_callback` ABI.
#[repr(C)]
#[derive(Clone, Copy)]
struct RetroHwRenderCallback {
    context_type: c_uint,
    context_reset: Option<FnHwContextReset>,
    get_current_framebuffer: Option<FnHwGetCurrentFramebuffer>,
    get_proc_address: Option<FnHwGetProcAddress>,
    depth: bool,
    stencil: bool,
    bottom_left_origin: bool,
    version_major: c_uint,
    version_minor: c_uint,
    cache_context: bool,
    context_destroy: Option<FnHwContextReset>,
    debug_context: bool,
}

#[derive(Clone, Copy)]
struct HwRenderRequest {
    context_type: c_uint,
    context_reset: Option<FnHwContextReset>,
    context_destroy: Option<FnHwContextReset>,
    depth: bool,
    stencil: bool,
    bottom_left_origin: bool,
    version_major: c_uint,
    version_minor: c_uint,
    debug_context: bool,
}

type FnInit = unsafe extern "C" fn();
type FnDeinit = unsafe extern "C" fn();
type FnReset = unsafe extern "C" fn();
type FnRun = unsafe extern "C" fn();
type FnUnload = unsafe extern "C" fn();
type FnLoadGame = unsafe extern "C" fn(*const RetroGameInfo) -> bool;
type FnGetSysInfo = unsafe extern "C" fn(*mut RetroSystemInfo);
type FnGetAvInfo = unsafe extern "C" fn(*mut RetroSystemAvInfo);
type FnSetCtrlPort = unsafe extern "C" fn(c_uint, c_uint);
type FnGetMemData = unsafe extern "C" fn(c_uint) -> *mut c_void;
type FnGetMemSize = unsafe extern "C" fn(c_uint) -> usize;
type FnSerSize = unsafe extern "C" fn() -> usize;
type FnSer = unsafe extern "C" fn(*mut c_void, usize) -> bool;
type FnUnser = unsafe extern "C" fn(*const c_void, usize) -> bool;

type CbEnv = unsafe extern "C" fn(c_uint, *mut c_void) -> bool;
type CbVideo = unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize);
type CbAudioSample = unsafe extern "C" fn(i16, i16);
type CbAudioBatch = unsafe extern "C" fn(*const i16, usize) -> usize;
type CbInputPoll = unsafe extern "C" fn();
type CbInputState = unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16;

type FnSetEnv = unsafe extern "C" fn(CbEnv);
type FnSetVideo = unsafe extern "C" fn(CbVideo);
type FnSetAudioSample = unsafe extern "C" fn(CbAudioSample);
type FnSetAudioBatch = unsafe extern "C" fn(CbAudioBatch);
type FnSetInputPoll = unsafe extern "C" fn(CbInputPoll);
type FnSetInputState = unsafe extern "C" fn(CbInputState);

#[cfg(unix)]
mod dynlib {
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::path::Path;

    const RTLD_NOW: c_int = 2;
    const RTLD_LOCAL: c_int = 0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub struct DynLib(*mut c_void);

    impl DynLib {
        pub fn open(path: &Path) -> Result<Self, String> {
            let c = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "invalid path".to_string())?;
            let h = unsafe { dlopen(c.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if h.is_null() {
                let err = unsafe {
                    let p = dlerror();
                    if p.is_null() { "dlopen failed".into() } else { std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned() }
                };
                return Err(err);
            }
            Ok(Self(h))
        }

        pub unsafe fn sym<T: Copy>(&self, name: &str) -> Result<T, String> {
            let c = CString::new(name).map_err(|_| "invalid sym".to_string())?;
            let p = unsafe { dlsym(self.0, c.as_ptr()) };
            if p.is_null() {
                return Err(format!("missing symbol {name}"));
            }
            Ok(unsafe { std::mem::transmute_copy(&p) })
        }
    }

    impl Drop for DynLib {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { dlclose(self.0) };
            }
        }
    }
}

#[cfg(windows)]
mod dynlib {
    use std::ffi::{CString, c_char, c_void};
    use std::path::Path;

    unsafe extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(h: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(h: *mut c_void) -> i32;
    }

    pub struct DynLib(*mut c_void);

    impl DynLib {
        pub fn open(path: &Path) -> Result<Self, String> {
            let c = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "invalid path".to_string())?;
            let h = unsafe { LoadLibraryA(c.as_ptr()) };
            if h.is_null() {
                return Err(format!("LoadLibrary failed for {}", path.display()));
            }
            Ok(Self(h))
        }

        pub unsafe fn sym<T: Copy>(&self, name: &str) -> Result<T, String> {
            let c = CString::new(name).map_err(|_| "invalid sym".to_string())?;
            let p = unsafe { GetProcAddress(self.0, c.as_ptr()) };
            if p.is_null() {
                return Err(format!("missing symbol {name}"));
            }
            Ok(unsafe { std::mem::transmute_copy(&p) })
        }
    }

    impl Drop for DynLib {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { FreeLibrary(self.0) };
            }
        }
    }
}

// ------------------------------------------------------------------ Headless EGL / OpenGL HW Render Host

#[cfg(target_os = "linux")]
mod hw_gl {
    use super::{
        HwRenderRequest, RETRO_HW_CONTEXT_OPENGL_CORE, RETRO_HW_CONTEXT_OPENGLES2,
        RETRO_HW_CONTEXT_OPENGLES3, RETRO_HW_CONTEXT_OPENGLES_VERSION, dynlib::DynLib,
    };
    use std::ffi::{CString, c_char, c_int, c_uint, c_void};
    use std::path::Path;

    type EglDisplay = *mut c_void;
    type EglConfig = *mut c_void;
    type EglContext = *mut c_void;
    type EglSurface = *mut c_void;
    type EglDevice = *mut c_void;
    type EglBoolean = c_uint;
    type EglEnum = c_uint;
    type EglInt = i32;

    const EGL_TRUE: EglBoolean = 1;
    const EGL_NONE: EglInt = 0x3038;
    const EGL_RED_SIZE: EglInt = 0x3024;
    const EGL_GREEN_SIZE: EglInt = 0x3023;
    const EGL_BLUE_SIZE: EglInt = 0x3022;
    const EGL_ALPHA_SIZE: EglInt = 0x3021;
    const EGL_DEPTH_SIZE: EglInt = 0x3025;
    const EGL_STENCIL_SIZE: EglInt = 0x3026;
    const EGL_SURFACE_TYPE: EglInt = 0x3033;
    const EGL_PBUFFER_BIT: EglInt = 0x0001;
    const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
    const EGL_OPENGL_ES2_BIT: EglInt = 0x0004;
    const EGL_OPENGL_BIT: EglInt = 0x0008;
    const EGL_OPENGL_ES3_BIT: EglInt = 0x0040;
    const EGL_WIDTH: EglInt = 0x3057;
    const EGL_HEIGHT: EglInt = 0x3056;
    const EGL_OPENGL_ES_API: EglEnum = 0x30A0;
    const EGL_OPENGL_API: EglEnum = 0x30A2;
    const EGL_CONTEXT_MAJOR_VERSION: EglInt = 0x3098;
    const EGL_CONTEXT_MINOR_VERSION: EglInt = 0x30FB;
    const EGL_CONTEXT_OPENGL_PROFILE_MASK: EglInt = 0x30FD;
    const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: EglInt = 0x0000_0001;
    const EGL_CONTEXT_OPENGL_COMPATIBILITY_PROFILE_BIT: EglInt = 0x0000_0002;
    const EGL_CONTEXT_OPENGL_DEBUG: EglInt = 0x31B0;
    const EGL_PLATFORM_DEVICE_EXT: EglEnum = 0x313F;
    const EGL_PLATFORM_SURFACELESS_MESA: EglEnum = 0x31DD;

    type FnEglGetDisplay = unsafe extern "C" fn(*mut c_void) -> EglDisplay;
    type FnEglInitialize = unsafe extern "C" fn(EglDisplay, *mut EglInt, *mut EglInt) -> EglBoolean;
    type FnEglTerminate = unsafe extern "C" fn(EglDisplay) -> EglBoolean;
    type FnEglBindApi = unsafe extern "C" fn(EglEnum) -> EglBoolean;
    type FnEglChooseConfig =
        unsafe extern "C" fn(EglDisplay, *const EglInt, *mut EglConfig, EglInt, *mut EglInt) -> EglBoolean;
    type FnEglCreatePbufferSurface =
        unsafe extern "C" fn(EglDisplay, EglConfig, *const EglInt) -> EglSurface;
    type FnEglDestroySurface = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
    type FnEglCreateContext =
        unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const EglInt) -> EglContext;
    type FnEglDestroyContext = unsafe extern "C" fn(EglDisplay, EglContext) -> EglBoolean;
    type FnEglMakeCurrent =
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBoolean;
    type FnEglGetProcAddress = unsafe extern "C" fn(*const c_char) -> *const c_void;
    type FnEglQueryDevicesExt =
        unsafe extern "C" fn(EglInt, *mut EglDevice, *mut EglInt) -> EglBoolean;
    type FnEglGetPlatformDisplayExt =
        unsafe extern "C" fn(EglEnum, *mut c_void, *const EglInt) -> EglDisplay;

    // OpenGL constants
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_RGBA: c_uint = 0x1908;
    const GL_RGBA8: c_int = 0x8058;
    const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    const GL_LINEAR: c_int = 0x2601;
    const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    const GL_CLAMP_TO_EDGE: c_int = 0x812F;
    const GL_FRAMEBUFFER: c_uint = 0x8D40;
    const GL_READ_FRAMEBUFFER: c_uint = 0x8CA8;
    const GL_DRAW_FRAMEBUFFER: c_uint = 0x8CA9;
    const GL_RENDERBUFFER: c_uint = 0x8D41;
    const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
    const GL_DEPTH_ATTACHMENT: c_uint = 0x8D00;
    const GL_DEPTH_STENCIL_ATTACHMENT: c_uint = 0x821A;
    const GL_DEPTH_COMPONENT24: c_uint = 0x81A6;
    const GL_DEPTH24_STENCIL8: c_uint = 0x88F0;
    const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
    const GL_READ_FRAMEBUFFER_BINDING: c_uint = 0x8CAA;
    const GL_DRAW_FRAMEBUFFER_BINDING: c_uint = 0x8CA6;
    const GL_PIXEL_PACK_BUFFER: c_uint = 0x88EB;
    const GL_PIXEL_PACK_BUFFER_BINDING: c_uint = 0x88ED;
    const GL_PACK_ALIGNMENT: c_uint = 0x0D05;
    const GL_PACK_ROW_LENGTH: c_uint = 0x0D02;
    const GL_PACK_SKIP_ROWS: c_uint = 0x0D03;
    const GL_PACK_SKIP_PIXELS: c_uint = 0x0D04;
    const GL_TEXTURE_BINDING_2D: c_uint = 0x8069;
    const GL_RENDERBUFFER_BINDING: c_uint = 0x8CA7;
    const GL_READ_BUFFER: c_uint = 0x0C02;

    type FnGlGenTextures = unsafe extern "C" fn(c_int, *mut c_uint);
    type FnGlDeleteTextures = unsafe extern "C" fn(c_int, *const c_uint);
    type FnGlBindTexture = unsafe extern "C" fn(c_uint, c_uint);
    type FnGlTexImage2D = unsafe extern "C" fn(
        c_uint,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
        *const c_void,
    );
    type FnGlTexParameteri = unsafe extern "C" fn(c_uint, c_uint, c_int);
    type FnGlGenFramebuffers = unsafe extern "C" fn(c_int, *mut c_uint);
    type FnGlDeleteFramebuffers = unsafe extern "C" fn(c_int, *const c_uint);
    type FnGlBindFramebuffer = unsafe extern "C" fn(c_uint, c_uint);
    type FnGlFramebufferTexture2D =
        unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint, c_int);
    type FnGlCheckFramebufferStatus = unsafe extern "C" fn(c_uint) -> c_uint;
    type FnGlGenRenderbuffers = unsafe extern "C" fn(c_int, *mut c_uint);
    type FnGlDeleteRenderbuffers = unsafe extern "C" fn(c_int, *const c_uint);
    type FnGlBindRenderbuffer = unsafe extern "C" fn(c_uint, c_uint);
    type FnGlRenderbufferStorage = unsafe extern "C" fn(c_uint, c_uint, c_int, c_int);
    type FnGlFramebufferRenderbuffer =
        unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint);
    type FnGlReadPixels =
        unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_uint, c_uint, *mut c_void);
    type FnGlPixelStorei = unsafe extern "C" fn(c_uint, c_int);
    type FnGlGetIntegerv = unsafe extern "C" fn(c_uint, *mut c_int);
    type FnGlBindBuffer = unsafe extern "C" fn(c_uint, c_uint);
    type FnGlReadBuffer = unsafe extern "C" fn(c_uint);
    type FnGlFinish = unsafe extern "C" fn();

    struct GlFns {
        gen_textures: FnGlGenTextures,
        delete_textures: FnGlDeleteTextures,
        bind_texture: FnGlBindTexture,
        tex_image_2d: FnGlTexImage2D,
        tex_parameteri: FnGlTexParameteri,
        gen_framebuffers: FnGlGenFramebuffers,
        delete_framebuffers: FnGlDeleteFramebuffers,
        bind_framebuffer: FnGlBindFramebuffer,
        framebuffer_texture_2d: FnGlFramebufferTexture2D,
        check_framebuffer_status: FnGlCheckFramebufferStatus,
        gen_renderbuffers: FnGlGenRenderbuffers,
        delete_renderbuffers: FnGlDeleteRenderbuffers,
        bind_renderbuffer: FnGlBindRenderbuffer,
        renderbuffer_storage: FnGlRenderbufferStorage,
        framebuffer_renderbuffer: FnGlFramebufferRenderbuffer,
        read_pixels: FnGlReadPixels,
        pixel_storei: FnGlPixelStorei,
        get_integerv: FnGlGetIntegerv,
        bind_buffer: Option<FnGlBindBuffer>,
        read_buffer: Option<FnGlReadBuffer>,
        finish: Option<FnGlFinish>,
    }

    pub struct HwGlContext {
        _egl_lib: DynLib,
        gl_lib: Option<DynLib>,
        egl_get_proc_address: FnEglGetProcAddress,
        egl_make_current: FnEglMakeCurrent,
        egl_destroy_context: FnEglDestroyContext,
        egl_destroy_surface: FnEglDestroySurface,
        egl_terminate: FnEglTerminate,
        display: EglDisplay,
        surface: EglSurface,
        context: EglContext,
        gl: GlFns,
        fbo: c_uint,
        color_tex: c_uint,
        depth_rbo: c_uint,
        pub fbo_w: u32,
        pub fbo_h: u32,
        need_depth: bool,
        need_stencil: bool,
        pub bottom_left_origin: bool,
        is_gles: bool,
        read_scratch: Vec<u8>,
    }

    fn open_egl_lib() -> Result<DynLib, String> {
        for name in ["libEGL.so.1", "libEGL.so"] {
            if let Ok(lib) = DynLib::open(Path::new(name)) {
                return Ok(lib);
            }
        }
        Err("libEGL.so.1 not found".into())
    }

    fn open_gl_lib(is_gles: bool) -> Option<DynLib> {
        let names: &[&str] = if is_gles {
            &["libGLESv2.so.2", "libGLESv2.so"]
        } else {
            &["libOpenGL.so.0", "libGL.so.1", "libGL.so"]
        };
        for name in names {
            if let Ok(lib) = DynLib::open(Path::new(name)) {
                return Some(lib);
            }
        }
        None
    }

    /// Fast probe to check whether headless EGL can be loaded on this system.
    pub fn is_available() -> bool {
        open_egl_lib().is_ok()
    }

    unsafe fn resolve_gl_raw(
        egl_gpa: FnEglGetProcAddress,
        gl_lib: Option<&DynLib>,
        sym: *const c_char,
    ) -> *const c_void {
        if sym.is_null() {
            return std::ptr::null();
        }
        let p = unsafe { egl_gpa(sym) };
        if !p.is_null() {
            return p;
        }
        if let Some(lib) = gl_lib {
            if let Ok(name) = unsafe { std::ffi::CStr::from_ptr(sym) }.to_str() {
                if let Ok(fp) = unsafe { lib.sym::<*const c_void>(name) } {
                    return fp;
                }
            }
        }
        std::ptr::null()
    }

    unsafe fn load_gl_fn<T: Copy>(
        egl_gpa: FnEglGetProcAddress,
        gl_lib: Option<&DynLib>,
        name: &str,
    ) -> Result<T, String> {
        let c = CString::new(name).map_err(|_| "invalid GL symbol".to_string())?;
        let p = unsafe { resolve_gl_raw(egl_gpa, gl_lib, c.as_ptr()) };
        if p.is_null() {
            return Err(format!("missing OpenGL symbol {name}"));
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }

    impl HwGlContext {
        pub fn create(req: HwRenderRequest, init_w: u32, init_h: u32) -> Result<Self, String> {
            let egl_lib = open_egl_lib()?;
            let egl_get_display: FnEglGetDisplay = unsafe { egl_lib.sym("eglGetDisplay")? };
            let egl_initialize: FnEglInitialize = unsafe { egl_lib.sym("eglInitialize")? };
            let egl_terminate: FnEglTerminate = unsafe { egl_lib.sym("eglTerminate")? };
            let egl_bind_api: FnEglBindApi = unsafe { egl_lib.sym("eglBindAPI")? };
            let egl_choose_config: FnEglChooseConfig = unsafe { egl_lib.sym("eglChooseConfig")? };
            let egl_create_pbuffer_surface: FnEglCreatePbufferSurface =
                unsafe { egl_lib.sym("eglCreatePbufferSurface")? };
            let egl_destroy_surface: FnEglDestroySurface =
                unsafe { egl_lib.sym("eglDestroySurface")? };
            let egl_create_context: FnEglCreateContext =
                unsafe { egl_lib.sym("eglCreateContext")? };
            let egl_destroy_context: FnEglDestroyContext =
                unsafe { egl_lib.sym("eglDestroyContext")? };
            let egl_make_current: FnEglMakeCurrent = unsafe { egl_lib.sym("eglMakeCurrent")? };
            let egl_get_proc_address: FnEglGetProcAddress =
                unsafe { egl_lib.sym("eglGetProcAddress")? };

            let is_gles = matches!(
                req.context_type,
                RETRO_HW_CONTEXT_OPENGLES2
                    | RETRO_HW_CONTEXT_OPENGLES3
                    | RETRO_HW_CONTEXT_OPENGLES_VERSION
            );

            // Build candidate headless EGL displays:
            // 1) EGL_EXT_platform_device (NVIDIA + Mesa hardware GPUs, works completely headless)
            // 2) EGL_PLATFORM_SURFACELESS_MESA (Mesa headless)
            // 3) EGL_DEFAULT_DISPLAY (fallback)
            let mut candidate_displays: Vec<EglDisplay> = Vec::new();
            let query_devices: Option<FnEglQueryDevicesExt> = unsafe {
                let c = CString::new("eglQueryDevicesEXT").unwrap();
                let p = egl_get_proc_address(c.as_ptr());
                if p.is_null() { None } else { Some(std::mem::transmute_copy(&p)) }
            };
            let get_platform_display: Option<FnEglGetPlatformDisplayExt> = unsafe {
                let c = CString::new("eglGetPlatformDisplayEXT").unwrap();
                let p = egl_get_proc_address(c.as_ptr());
                if p.is_null() { None } else { Some(std::mem::transmute_copy(&p)) }
            };
            if let (Some(qd), Some(gpd)) = (query_devices, get_platform_display) {
                let mut devs = [std::ptr::null_mut(); 8];
                let mut num: EglInt = 0;
                if unsafe { qd(devs.len() as EglInt, devs.as_mut_ptr(), &mut num) } == EGL_TRUE {
                    for &dev in devs.iter().take((num.max(0) as usize).min(devs.len())) {
                        let d = unsafe { gpd(EGL_PLATFORM_DEVICE_EXT, dev, std::ptr::null()) };
                        if !d.is_null() {
                            candidate_displays.push(d);
                        }
                    }
                }
            }
            if let Some(gpd) = get_platform_display {
                let d = unsafe { gpd(EGL_PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), std::ptr::null()) };
                if !d.is_null() {
                    candidate_displays.push(d);
                }
            }
            let def_d = unsafe { egl_get_display(std::ptr::null_mut()) };
            if !def_d.is_null() {
                candidate_displays.push(def_d);
            }
            if candidate_displays.is_empty() {
                return Err("No EGL display available for headless OpenGL".into());
            }

            let renderable = if is_gles {
                if req.context_type == RETRO_HW_CONTEXT_OPENGLES2 {
                    EGL_OPENGL_ES2_BIT
                } else {
                    EGL_OPENGL_ES3_BIT
                }
            } else {
                EGL_OPENGL_BIT
            };

            let cfg_attrs_pbuf: &[EglInt] = &[
                EGL_SURFACE_TYPE,
                EGL_PBUFFER_BIT,
                EGL_RENDERABLE_TYPE,
                renderable,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_ALPHA_SIZE,
                8,
                EGL_DEPTH_SIZE,
                if req.depth { 24 } else { 0 },
                EGL_STENCIL_SIZE,
                if req.stencil { 8 } else { 0 },
                EGL_NONE,
            ];
            let cfg_attrs_minimal: &[EglInt] = &[
                EGL_RENDERABLE_TYPE,
                renderable,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_NONE,
            ];
            let pbuf_attrs: &[EglInt] = &[EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];

            let mut chosen: Option<(EglDisplay, EglSurface, EglContext)> = None;
            for dpy in candidate_displays {
                let mut maj: EglInt = 0;
                let mut min: EglInt = 0;
                if unsafe { egl_initialize(dpy, &mut maj, &mut min) } != EGL_TRUE {
                    continue;
                }
                let api = if is_gles { EGL_OPENGL_ES_API } else { EGL_OPENGL_API };
                if unsafe { egl_bind_api(api) } != EGL_TRUE {
                    unsafe { egl_terminate(dpy) };
                    continue;
                }

                let mut cfg: EglConfig = std::ptr::null_mut();
                let mut ncfg: EglInt = 0;
                let mut has_pbuf = unsafe {
                    egl_choose_config(dpy, cfg_attrs_pbuf.as_ptr(), &mut cfg, 1, &mut ncfg)
                } == EGL_TRUE
                    && ncfg > 0;
                if !has_pbuf {
                    let ok = unsafe {
                        egl_choose_config(dpy, cfg_attrs_minimal.as_ptr(), &mut cfg, 1, &mut ncfg)
                    } == EGL_TRUE
                        && ncfg > 0;
                    if !ok {
                        unsafe { egl_terminate(dpy) };
                        continue;
                    }
                    has_pbuf = false;
                }

                // Try requested OpenGL version/profile first, then graceful fallback.
                let ctx_attempts = build_context_attr_attempts(req, is_gles);
                let mut ctx: EglContext = std::ptr::null_mut();
                for attrs in &ctx_attempts {
                    let c = unsafe { egl_create_context(dpy, cfg, std::ptr::null_mut(), attrs.as_ptr()) };
                    if !c.is_null() {
                        ctx = c;
                        break;
                    }
                }
                if ctx.is_null() {
                    unsafe { egl_terminate(dpy) };
                    continue;
                }

                // Prefer a tiny 1×1 pbuffer surface (works on NVIDIA + Mesa); fall back to surfaceless.
                let mut surf: EglSurface = std::ptr::null_mut();
                let mut current_ok = false;
                if has_pbuf {
                    surf = unsafe { egl_create_pbuffer_surface(dpy, cfg, pbuf_attrs.as_ptr()) };
                    if !surf.is_null()
                        && unsafe { egl_make_current(dpy, surf, surf, ctx) } == EGL_TRUE
                    {
                        current_ok = true;
                    } else if !surf.is_null() {
                        unsafe { egl_destroy_surface(dpy, surf) };
                        surf = std::ptr::null_mut();
                    }
                }
                if !current_ok
                    && unsafe { egl_make_current(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) }
                        == EGL_TRUE
                {
                    current_ok = true;
                }
                if current_ok {
                    chosen = Some((dpy, surf, ctx));
                    break;
                }
                unsafe {
                    egl_destroy_context(dpy, ctx);
                    egl_terminate(dpy);
                }
            }

            let Some((display, surface, context)) = chosen else {
                return Err("Could not initialize headless EGL OpenGL context on any GPU".into());
            };

            let gl_lib = open_gl_lib(is_gles);
            let gl_ref = gl_lib.as_ref();
            let gl = unsafe {
                GlFns {
                    gen_textures: load_gl_fn(egl_get_proc_address, gl_ref, "glGenTextures")?,
                    delete_textures: load_gl_fn(egl_get_proc_address, gl_ref, "glDeleteTextures")?,
                    bind_texture: load_gl_fn(egl_get_proc_address, gl_ref, "glBindTexture")?,
                    tex_image_2d: load_gl_fn(egl_get_proc_address, gl_ref, "glTexImage2D")?,
                    tex_parameteri: load_gl_fn(egl_get_proc_address, gl_ref, "glTexParameteri")?,
                    gen_framebuffers: load_gl_fn(egl_get_proc_address, gl_ref, "glGenFramebuffers")?,
                    delete_framebuffers: load_gl_fn(egl_get_proc_address, gl_ref, "glDeleteFramebuffers")?,
                    bind_framebuffer: load_gl_fn(egl_get_proc_address, gl_ref, "glBindFramebuffer")?,
                    framebuffer_texture_2d: load_gl_fn(
                        egl_get_proc_address,
                        gl_ref,
                        "glFramebufferTexture2D",
                    )?,
                    check_framebuffer_status: load_gl_fn(
                        egl_get_proc_address,
                        gl_ref,
                        "glCheckFramebufferStatus",
                    )?,
                    gen_renderbuffers: load_gl_fn(egl_get_proc_address, gl_ref, "glGenRenderbuffers")?,
                    delete_renderbuffers: load_gl_fn(
                        egl_get_proc_address,
                        gl_ref,
                        "glDeleteRenderbuffers",
                    )?,
                    bind_renderbuffer: load_gl_fn(egl_get_proc_address, gl_ref, "glBindRenderbuffer")?,
                    renderbuffer_storage: load_gl_fn(
                        egl_get_proc_address,
                        gl_ref,
                        "glRenderbufferStorage",
                    )?,
                    framebuffer_renderbuffer: load_gl_fn(
                        egl_get_proc_address,
                        gl_ref,
                        "glFramebufferRenderbuffer",
                    )?,
                    read_pixels: load_gl_fn(egl_get_proc_address, gl_ref, "glReadPixels")?,
                    pixel_storei: load_gl_fn(egl_get_proc_address, gl_ref, "glPixelStorei")?,
                    get_integerv: load_gl_fn(egl_get_proc_address, gl_ref, "glGetIntegerv")?,
                    bind_buffer: load_gl_fn(egl_get_proc_address, gl_ref, "glBindBuffer").ok(),
                    read_buffer: load_gl_fn(egl_get_proc_address, gl_ref, "glReadBuffer").ok(),
                    finish: load_gl_fn(egl_get_proc_address, gl_ref, "glFinish").ok(),
                }
            };

            let mut out = Self {
                _egl_lib: egl_lib,
                gl_lib,
                egl_get_proc_address,
                egl_make_current,
                egl_destroy_context,
                egl_destroy_surface,
                egl_terminate,
                display,
                surface,
                context,
                gl,
                fbo: 0,
                color_tex: 0,
                depth_rbo: 0,
                fbo_w: 0,
                fbo_h: 0,
                need_depth: req.depth,
                need_stencil: req.stencil,
                bottom_left_origin: req.bottom_left_origin,
                is_gles,
                read_scratch: Vec::new(),
            };
            out.ensure_fbo(init_w.max(64), init_h.max(64))?;
            Ok(out)
        }

        pub fn fbo_id(&self) -> usize {
            self.fbo as usize
        }

        pub fn get_proc_address(&self, sym: *const c_char) -> *const c_void {
            unsafe { resolve_gl_raw(self.egl_get_proc_address, self.gl_lib.as_ref(), sym) }
        }

        pub fn bind_fbo(&self) {
            unsafe { (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo) };
        }

        /// Creates or grows the offscreen FBO (color RGBA8 texture + optional depth/stencil RBO)
        /// while preserving all surrounding OpenGL binding state.
        pub fn ensure_fbo(&mut self, want_w: u32, want_h: u32) -> Result<(), String> {
            let w = want_w.clamp(64, 4096);
            let h = want_h.clamp(64, 4096);
            if self.fbo != 0 && self.fbo_w >= w && self.fbo_h >= h {
                return Ok(());
            }
            let new_w = w.max(self.fbo_w);
            let new_h = h.max(self.fbo_h);

            unsafe {
                let mut prev_draw_fbo: c_int = 0;
                let mut prev_read_fbo: c_int = 0;
                let mut prev_tex: c_int = 0;
                let mut prev_rbo: c_int = 0;
                (self.gl.get_integerv)(GL_DRAW_FRAMEBUFFER_BINDING, &mut prev_draw_fbo);
                (self.gl.get_integerv)(GL_READ_FRAMEBUFFER_BINDING, &mut prev_read_fbo);
                (self.gl.get_integerv)(GL_TEXTURE_BINDING_2D, &mut prev_tex);
                (self.gl.get_integerv)(GL_RENDERBUFFER_BINDING, &mut prev_rbo);

                if self.fbo == 0 {
                    (self.gl.gen_framebuffers)(1, &mut self.fbo);
                }
                if self.color_tex == 0 {
                    (self.gl.gen_textures)(1, &mut self.color_tex);
                }
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.color_tex);
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA8,
                    new_w as c_int,
                    new_h as c_int,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    std::ptr::null(),
                );
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
                (self.gl.framebuffer_texture_2d)(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_2D,
                    self.color_tex,
                    0,
                );

                if self.need_depth || self.need_stencil {
                    if self.depth_rbo == 0 {
                        (self.gl.gen_renderbuffers)(1, &mut self.depth_rbo);
                    }
                    (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, self.depth_rbo);
                    let fmt = if self.need_stencil {
                        GL_DEPTH24_STENCIL8
                    } else {
                        GL_DEPTH_COMPONENT24
                    };
                    let attach = if self.need_stencil {
                        GL_DEPTH_STENCIL_ATTACHMENT
                    } else {
                        GL_DEPTH_ATTACHMENT
                    };
                    (self.gl.renderbuffer_storage)(GL_RENDERBUFFER, fmt, new_w as c_int, new_h as c_int);
                    (self.gl.framebuffer_renderbuffer)(
                        GL_FRAMEBUFFER,
                        attach,
                        GL_RENDERBUFFER,
                        self.depth_rbo,
                    );
                }

                let status = (self.gl.check_framebuffer_status)(GL_FRAMEBUFFER);

                (self.gl.bind_texture)(GL_TEXTURE_2D, prev_tex as c_uint);
                (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, prev_rbo as c_uint);
                (self.gl.bind_framebuffer)(GL_DRAW_FRAMEBUFFER, prev_draw_fbo as c_uint);
                (self.gl.bind_framebuffer)(GL_READ_FRAMEBUFFER, prev_read_fbo as c_uint);

                if status != GL_FRAMEBUFFER_COMPLETE {
                    return Err(format!("Incomplete offscreen GL FBO (status 0x{status:x})"));
                }
            }
            self.fbo_w = new_w;
            self.fbo_h = new_h;
            Ok(())
        }

        /// Reads `(w, h)` pixels back from our offscreen FBO into top-to-bottom RGBA8,
        /// cleanly saving and restoring pixel-pack / PBO / read-buffer GL state.
        pub fn read_back_rgba(&mut self, w: usize, h: usize) -> Option<(usize, usize, Vec<u8>)> {
            let rw = w.min(self.fbo_w as usize);
            let rh = h.min(self.fbo_h as usize);
            if rw == 0 || rh == 0 {
                return None;
            }
            let byte_len = rw * rh * 4;
            if self.read_scratch.len() != byte_len {
                self.read_scratch.resize(byte_len, 0);
            }

            unsafe {
                let mut prev_read_fbo: c_int = 0;
                let mut prev_pbo: c_int = 0;
                let mut prev_align: c_int = 4;
                let mut prev_row_len: c_int = 0;
                let mut prev_skip_rows: c_int = 0;
                let mut prev_skip_px: c_int = 0;
                let mut prev_read_buf: c_int = GL_COLOR_ATTACHMENT0 as c_int;

                (self.gl.get_integerv)(GL_READ_FRAMEBUFFER_BINDING, &mut prev_read_fbo);
                if self.gl.bind_buffer.is_some() {
                    (self.gl.get_integerv)(GL_PIXEL_PACK_BUFFER_BINDING, &mut prev_pbo);
                }
                (self.gl.get_integerv)(GL_PACK_ALIGNMENT, &mut prev_align);
                if !self.is_gles {
                    (self.gl.get_integerv)(GL_PACK_ROW_LENGTH, &mut prev_row_len);
                    (self.gl.get_integerv)(GL_PACK_SKIP_ROWS, &mut prev_skip_rows);
                    (self.gl.get_integerv)(GL_PACK_SKIP_PIXELS, &mut prev_skip_px);
                }
                if self.gl.read_buffer.is_some() {
                    (self.gl.get_integerv)(GL_READ_BUFFER, &mut prev_read_buf);
                }

                (self.gl.bind_framebuffer)(GL_READ_FRAMEBUFFER, self.fbo);
                if let Some(bb) = self.gl.bind_buffer {
                    if prev_pbo != 0 {
                        bb(GL_PIXEL_PACK_BUFFER, 0);
                    }
                }
                if let Some(rb) = self.gl.read_buffer {
                    rb(GL_COLOR_ATTACHMENT0);
                }
                (self.gl.pixel_storei)(GL_PACK_ALIGNMENT, 1);
                if !self.is_gles {
                    (self.gl.pixel_storei)(GL_PACK_ROW_LENGTH, 0);
                    (self.gl.pixel_storei)(GL_PACK_SKIP_ROWS, 0);
                    (self.gl.pixel_storei)(GL_PACK_SKIP_PIXELS, 0);
                }
                if let Some(fin) = self.gl.finish {
                    fin();
                }

                (self.gl.read_pixels)(
                    0,
                    0,
                    rw as c_int,
                    rh as c_int,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    self.read_scratch.as_mut_ptr() as *mut c_void,
                );

                // Restore GL state so the core never observes mutated bindings.
                (self.gl.pixel_storei)(GL_PACK_ALIGNMENT, prev_align);
                if !self.is_gles {
                    (self.gl.pixel_storei)(GL_PACK_ROW_LENGTH, prev_row_len);
                    (self.gl.pixel_storei)(GL_PACK_SKIP_ROWS, prev_skip_rows);
                    (self.gl.pixel_storei)(GL_PACK_SKIP_PIXELS, prev_skip_px);
                }
                if let Some(bb) = self.gl.bind_buffer {
                    if prev_pbo != 0 {
                        bb(GL_PIXEL_PACK_BUFFER, prev_pbo as c_uint);
                    }
                }
                if let Some(rb) = self.gl.read_buffer {
                    if prev_read_buf != 0 {
                        rb(prev_read_buf as c_uint);
                    }
                }
                (self.gl.bind_framebuffer)(GL_READ_FRAMEBUFFER, prev_read_fbo as c_uint);
            }

            let row_bytes = rw * 4;
            let mut out = vec![0u8; byte_len];
            if self.bottom_left_origin {
                // Standard OpenGL: glReadPixels row 0 is the bottom of the screen -> flip vertically.
                for y in 0..rh {
                    let src = &self.read_scratch[(rh - 1 - y) * row_bytes..(rh - y) * row_bytes];
                    let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
                    dst.copy_from_slice(src);
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
            } else {
                out.copy_from_slice(&self.read_scratch);
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some((rw, rh, out))
        }
    }

    fn build_context_attr_attempts(req: HwRenderRequest, is_gles: bool) -> Vec<Vec<EglInt>> {
        let mut attempts = Vec::new();
        if is_gles {
            let maj = match req.context_type {
                RETRO_HW_CONTEXT_OPENGLES2 => 2,
                RETRO_HW_CONTEXT_OPENGLES3 => 3,
                RETRO_HW_CONTEXT_OPENGLES_VERSION => req.version_major.max(2) as EglInt,
                _ => 3,
            };
            let mut a = vec![EGL_CONTEXT_MAJOR_VERSION, maj];
            if req.context_type == RETRO_HW_CONTEXT_OPENGLES_VERSION && req.version_minor > 0 {
                a.extend_from_slice(&[EGL_CONTEXT_MINOR_VERSION, req.version_minor as EglInt]);
            }
            a.push(EGL_NONE);
            attempts.push(a);
            attempts.push(vec![EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE]);
            attempts.push(vec![EGL_CONTEXT_MAJOR_VERSION, 2, EGL_NONE]);
        } else if req.context_type == RETRO_HW_CONTEXT_OPENGL_CORE {
            let maj = req.version_major.max(3) as EglInt;
            let min = req.version_minor as EglInt;
            let mut exact = vec![
                EGL_CONTEXT_MAJOR_VERSION,
                maj,
                EGL_CONTEXT_MINOR_VERSION,
                min,
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
            ];
            if req.debug_context {
                exact.extend_from_slice(&[EGL_CONTEXT_OPENGL_DEBUG, EGL_TRUE as EglInt]);
            }
            exact.push(EGL_NONE);
            attempts.push(exact);

            // Fallback: 3.3 Core without debug flag, then driver default Core profile
            attempts.push(vec![
                EGL_CONTEXT_MAJOR_VERSION,
                3,
                EGL_CONTEXT_MINOR_VERSION,
                3,
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
                EGL_NONE,
            ]);
            attempts.push(vec![
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
                EGL_NONE,
            ]);
        } else {
            // RETRO_HW_CONTEXT_OPENGL (Compatibility profile)
            if req.version_major >= 3 {
                attempts.push(vec![
                    EGL_CONTEXT_MAJOR_VERSION,
                    req.version_major as EglInt,
                    EGL_CONTEXT_MINOR_VERSION,
                    req.version_minor as EglInt,
                    EGL_CONTEXT_OPENGL_PROFILE_MASK,
                    EGL_CONTEXT_OPENGL_COMPATIBILITY_PROFILE_BIT,
                    EGL_NONE,
                ]);
            }
            attempts.push(vec![
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_COMPATIBILITY_PROFILE_BIT,
                EGL_NONE,
            ]);
            attempts.push(vec![EGL_NONE]);
        }
        attempts
    }

    impl Drop for HwGlContext {
        fn drop(&mut self) {
            unsafe {
                if self.depth_rbo != 0 {
                    (self.gl.delete_renderbuffers)(1, &self.depth_rbo);
                }
                if self.color_tex != 0 {
                    (self.gl.delete_textures)(1, &self.color_tex);
                }
                if self.fbo != 0 {
                    (self.gl.delete_framebuffers)(1, &self.fbo);
                }
                (self.egl_make_current)(
                    self.display,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if !self.context.is_null() {
                    (self.egl_destroy_context)(self.display, self.context);
                }
                if !self.surface.is_null() {
                    (self.egl_destroy_surface)(self.display, self.surface);
                }
                if !self.display.is_null() {
                    (self.egl_terminate)(self.display);
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod hw_gl {
    use super::HwRenderRequest;
    use std::ffi::{c_char, c_void};

    pub struct HwGlContext {
        pub fbo_w: u32,
        pub fbo_h: u32,
    }

    pub fn is_available() -> bool {
        false
    }

    impl HwGlContext {
        pub fn create(_req: HwRenderRequest, _init_w: u32, _init_h: u32) -> Result<Self, String> {
            Err("Headless OpenGL HW render is currently implemented on Linux (EGL).".into())
        }
        pub fn fbo_id(&self) -> usize { 0 }
        pub fn get_proc_address(&self, _sym: *const c_char) -> *const c_void { std::ptr::null() }
        pub fn bind_fbo(&self) {}
        pub fn ensure_fbo(&mut self, _w: u32, _h: u32) -> Result<(), String> { Ok(()) }
        pub fn read_back_rgba(&mut self, _w: usize, _h: usize) -> Option<(usize, usize, Vec<u8>)> { None }
    }
}

// ------------------------------------------------------------------ Thread-Local Core Callback Context

struct CoreRuntime {
    pixel_fmt: u32, // 0 = 0RGB1555, 1 = XRGB8888, 2 = RGB565
    system_dir: CString,
    save_dir: CString,
    src_rate: f64,
    resample_phase: f64,
    prev_l: f32,
    prev_r: f32,
    audio_out: Vec<f32>,
    ring: Option<Arc<AudioRing>>,
    audio_session: u64,
    shared: Arc<Mutex<RetroShared>>,
    input_mask: u32,
    stick_dpad: u32,
    analog_lx: i16,
    analog_ly: i16,
    analog_rx: i16,
    analog_ry: i16,
    analog_lt: i16,
    analog_rt: i16,
    core_uses_analog: bool,
    key_mask: Arc<AtomicU32>,
    gamepad_paused: Arc<AtomicBool>,
    gamepad: LinuxGamepad,
    options: CoreOptionStore,
    hw_available: bool,
    hw_req: Option<HwRenderRequest>,
    hw_ctx: Option<hw_gl::HwGlContext>,
    hw_want_size: (u32, u32),
}

thread_local! {
    static TLS_CTX: RefCell<*mut CoreRuntime> = const { RefCell::new(std::ptr::null_mut()) };
}

unsafe extern "C" fn cb_hw_get_current_framebuffer() -> usize {
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return 0;
    }
    let ctx = unsafe { &*ctx_ptr };
    ctx.hw_ctx.as_ref().map(|hw| hw.fbo_id()).unwrap_or(0)
}

unsafe extern "C" fn cb_hw_get_proc_address(sym: *const c_char) -> *const c_void {
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return std::ptr::null();
    }
    let ctx = unsafe { &*ctx_ptr };
    ctx.hw_ctx
        .as_ref()
        .map(|hw| hw.get_proc_address(sym))
        .unwrap_or(std::ptr::null())
}

fn hw_context_type_supported(ctx_type: c_uint) -> bool {
    matches!(
        ctx_type,
        RETRO_HW_CONTEXT_OPENGL
            | RETRO_HW_CONTEXT_OPENGL_CORE
            | RETRO_HW_CONTEXT_OPENGLES2
            | RETRO_HW_CONTEXT_OPENGLES3
            | RETRO_HW_CONTEXT_OPENGLES_VERSION
    )
}

unsafe extern "C" fn cb_log(_level: c_uint, _fmt: *const c_char) {}

unsafe extern "C" fn cb_environment(cmd: c_uint, data: *mut c_void) -> bool {
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return false;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    match cmd {
        // RETRO_ENVIRONMENT_GET_CAN_DUPE
        3 => {
            if !data.is_null() {
                unsafe { *(data as *mut bool) = true };
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY
        9 => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = ctx.system_dir.as_ptr() };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_PIXEL_FORMAT
        10 => {
            if data.is_null() {
                return false;
            }
            let fmt = unsafe { *(data as *const u32) };
            if fmt <= 2 {
                ctx.pixel_fmt = fmt;
                true
            } else {
                false
            }
        }
        // RETRO_ENVIRONMENT_SET_HW_RENDER
        14 => {
            if data.is_null() || !ctx.hw_available {
                return false;
            }
            let cb = unsafe { &mut *(data as *mut RetroHwRenderCallback) };
            if !hw_context_type_supported(cb.context_type) {
                return false;
            }
            cb.get_current_framebuffer = Some(cb_hw_get_current_framebuffer);
            cb.get_proc_address = Some(cb_hw_get_proc_address);
            ctx.hw_req = Some(HwRenderRequest {
                context_type: cb.context_type,
                context_reset: cb.context_reset,
                context_destroy: cb.context_destroy,
                depth: cb.depth,
                stencil: cb.stencil,
                bottom_left_origin: cb.bottom_left_origin,
                version_major: cb.version_major,
                version_minor: cb.version_minor,
                debug_context: cb.debug_context,
            });
            true
        }
        // RETRO_ENVIRONMENT_GET_VARIABLE
        15 => {
            if data.is_null() {
                return false;
            }
            let var = unsafe { &mut *(data as *mut RetroVariable) };
            if var.key.is_null() {
                var.value = std::ptr::null();
                return false;
            }
            let key = unsafe { CStr::from_ptr(var.key) }.to_string_lossy();
            if let Some(ptr) = ctx.options.get_ptr(&key) {
                var.value = ptr;
                true
            } else {
                var.value = std::ptr::null();
                false
            }
        }
        // RETRO_ENVIRONMENT_SET_VARIABLES
        16 => {
            if !data.is_null() {
                unsafe { ctx.options.register_v0(data as *const RetroVariable) };
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE
        17 => {
            if !data.is_null() {
                unsafe { *(data as *mut bool) = false };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME
        18 => true,
        // RETRO_ENVIRONMENT_GET_LOG_INTERFACE
        27 => {
            if !data.is_null() {
                unsafe { (*(data as *mut RetroLogCallback)).log = Some(cb_log) };
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_CORE_ASSETS_DIRECTORY
        30 => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = ctx.system_dir.as_ptr() };
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY
        31 => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = ctx.save_dir.as_ptr() };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO
        32 => {
            if !data.is_null() {
                let info = unsafe { *(data as *const RetroSystemAvInfo) };
                if info.timing.sample_rate > 8000.0 {
                    ctx.src_rate = info.timing.sample_rate;
                }
                let mw = info.geometry.max_width.max(info.geometry.base_width);
                let mh = info.geometry.max_height.max(info.geometry.base_height);
                if mw > 0 && mh > 0 {
                    ctx.hw_want_size = (ctx.hw_want_size.0.max(mw), ctx.hw_want_size.1.max(mh));
                }
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_GEOMETRY
        37 => {
            if !data.is_null() {
                let g = unsafe { *(data as *const RetroGameGeometry) };
                let mw = g.max_width.max(g.base_width);
                let mh = g.max_height.max(g.base_height);
                if mw > 0 && mh > 0 {
                    ctx.hw_want_size = (ctx.hw_want_size.0.max(mw), ctx.hw_want_size.1.max(mh));
                }
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_INPUT_BITMASKS
        51 => true,
        // RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION
        52 => {
            if !data.is_null() {
                unsafe { *(data as *mut c_uint) = 2 };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_CORE_OPTIONS
        53 => {
            if !data.is_null() {
                unsafe { ctx.options.register_v1(data as *const RetroCoreOptionDefinition) };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL
        54 => {
            if !data.is_null() {
                let intl = unsafe { &*(data as *const RetroCoreOptionsIntl) };
                let defs = if !intl.us.is_null() { intl.us } else { intl.local };
                unsafe { ctx.options.register_v1(defs) };
            }
            true
        }
        // RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER
        56 => {
            if data.is_null() || !ctx.hw_available {
                return false;
            }
            unsafe { *(data as *mut c_uint) = RETRO_HW_CONTEXT_OPENGL_CORE };
            true
        }
        // RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2
        67 => {
            if !data.is_null() {
                let v2 = unsafe { &*(data as *const RetroCoreOptionsV2) };
                unsafe { ctx.options.register_v2(v2.definitions) };
            }
            true
        }
        // RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL
        68 => {
            if !data.is_null() {
                let intl = unsafe { &*(data as *const RetroCoreOptionsV2Intl) };
                let v2_ptr = if !intl.us.is_null() { intl.us } else { intl.local };
                if !v2_ptr.is_null() {
                    let v2 = unsafe { &*v2_ptr };
                    unsafe { ctx.options.register_v2(v2.definitions) };
                }
            }
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn cb_video_refresh(data: *const c_void, width: c_uint, height: c_uint, pitch: usize) {
    if data.is_null() || width == 0 || height == 0 {
        return;
    }
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    let w = width as usize;
    let h = height as usize;

    // Hardware-rendered frame in our offscreen OpenGL FBO (`RETRO_HW_FRAME_BUFFER_VALID` == `(void*)-1`).
    if data == RETRO_HW_FRAME_BUFFER_VALID {
        if let Some(hw) = ctx.hw_ctx.as_mut() {
            if width > hw.fbo_w || height > hw.fbo_h {
                ctx.hw_want_size = (ctx.hw_want_size.0.max(width), ctx.hw_want_size.1.max(height));
            }
            if let Some((rw, rh, rgba)) = hw.read_back_rgba(w, h) {
                let mut sh = ctx.shared.lock().unwrap();
                sh.frame_no += 1;
                sh.frame = Some(Arc::new((rw, rh, rgba)));
            }
        }
        return;
    }

    let mut rgba = vec![0u8; w * h * 4];
    let base = data as *const u8;

    match ctx.pixel_fmt {
        // XRGB8888 (LE: B, G, R, X)
        1 => {
            for y in 0..h {
                let row = unsafe { std::slice::from_raw_parts(base.add(y * pitch), w * 4) };
                let dst = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let si = x * 4;
                    dst[si] = row[si + 2];
                    dst[si + 1] = row[si + 1];
                    dst[si + 2] = row[si];
                    dst[si + 3] = 255;
                }
            }
        }
        // RGB565
        2 => {
            for y in 0..h {
                let row = unsafe { std::slice::from_raw_parts(base.add(y * pitch), w * 2) };
                let dst = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let px = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let r5 = ((px >> 11) & 0x1F) as u8;
                    let g6 = ((px >> 5) & 0x3F) as u8;
                    let b5 = (px & 0x1F) as u8;
                    let di = x * 4;
                    dst[di] = (r5 << 3) | (r5 >> 2);
                    dst[di + 1] = (g6 << 2) | (g6 >> 4);
                    dst[di + 2] = (b5 << 3) | (b5 >> 2);
                    dst[di + 3] = 255;
                }
            }
        }
        // 0RGB1555
        _ => {
            for y in 0..h {
                let row = unsafe { std::slice::from_raw_parts(base.add(y * pitch), w * 2) };
                let dst = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let px = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let r5 = ((px >> 10) & 0x1F) as u8;
                    let g5 = ((px >> 5) & 0x1F) as u8;
                    let b5 = (px & 0x1F) as u8;
                    let di = x * 4;
                    dst[di] = (r5 << 3) | (r5 >> 2);
                    dst[di + 1] = (g5 << 3) | (g5 >> 2);
                    dst[di + 2] = (b5 << 3) | (b5 >> 2);
                    dst[di + 3] = 255;
                }
            }
        }
    }

    let mut sh = ctx.shared.lock().unwrap();
    sh.frame_no += 1;
    sh.frame = Some(Arc::new((w, h, rgba)));
}

fn push_resampled_audio(ctx: &mut CoreRuntime, frames: &[(i16, i16)]) {
    let Some(ref ring) = ctx.ring else { return };
    if frames.is_empty() {
        return;
    }
    let ratio = ctx.src_rate / AUDIO_RATE as f64;
    ctx.audio_out.clear();
    for &(li, ri) in frames {
        let l = li as f32 / 32768.0;
        let r = ri as f32 / 32768.0;
        while ctx.resample_phase < 1.0 {
            let t = ctx.resample_phase as f32;
            ctx.audio_out.push(ctx.prev_l + (l - ctx.prev_l) * t);
            ctx.audio_out.push(ctx.prev_r + (r - ctx.prev_r) * t);
            ctx.resample_phase += ratio;
        }
        ctx.resample_phase -= 1.0;
        ctx.prev_l = l;
        ctx.prev_r = r;
    }
    if !ctx.audio_out.is_empty() {
        ring.push_f32_session_realtime(ctx.audio_session, &ctx.audio_out);
    }
}

unsafe extern "C" fn cb_audio_sample(left: i16, right: i16) {
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    push_resampled_audio(ctx, &[(left, right)]);
}

unsafe extern "C" fn cb_audio_batch(data: *const i16, frames: usize) -> usize {
    if data.is_null() || frames == 0 {
        return 0;
    }
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return frames;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    let slice = unsafe { std::slice::from_raw_parts(data, frames * 2) };
    let mut pairs = Vec::with_capacity(frames);
    for chunk in slice.chunks_exact(2) {
        pairs.push((chunk[0], chunk[1]));
    }
    push_resampled_audio(ctx, &pairs);
    frames
}

unsafe extern "C" fn cb_input_poll() {
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    let kb = ctx.key_mask.load(Ordering::Relaxed);
    let gp = ctx.gamepad.poll_state();
    if ctx.gamepad_paused.load(Ordering::Relaxed) {
        ctx.input_mask = kb & !BTN_GUIDE;
        ctx.stick_dpad = 0;
        ctx.analog_lx = 0;
        ctx.analog_ly = 0;
        ctx.analog_rx = 0;
        ctx.analog_ry = 0;
        ctx.analog_lt = 0;
        ctx.analog_rt = 0;
    } else {
        ctx.input_mask = (kb | gp.buttons) & !BTN_GUIDE;
        ctx.stick_dpad = gp.stick_dpad;
        ctx.analog_lx = gp.lx;
        ctx.analog_ly = gp.ly;
        ctx.analog_rx = gp.rx;
        ctx.analog_ry = gp.ry;
        ctx.analog_lt = gp.lt;
        ctx.analog_rt = gp.rt;
    }
}

unsafe extern "C" fn cb_input_state(port: c_uint, device: c_uint, index: c_uint, id: c_uint) -> i16 {
    if port != 0 {
        return 0;
    }
    let ctx_ptr = TLS_CTX.with(|c| *c.borrow());
    if ctx_ptr.is_null() {
        return 0;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    let base_dev = device & 0xFF;
    match base_dev {
        // RETRO_DEVICE_JOYPAD (1)
        1 => {
            // For 2D digital-only cores, mirror left stick onto D-pad for comfort;
            // once a 3D core queries RETRO_DEVICE_ANALOG, keep stick & D-pad independent!
            let mask = if ctx.core_uses_analog {
                ctx.input_mask & 0xFFFF
            } else {
                (ctx.input_mask | ctx.stick_dpad) & 0xFFFF
            };
            if id == 256 {
                // RETRO_DEVICE_ID_JOYPAD_MASK
                mask as u16 as i16
            } else if id < 16 {
                if (mask & (1u32 << id)) != 0 { 1 } else { 0 }
            } else {
                0
            }
        }
        // RETRO_DEVICE_ANALOG (5) — DualShock 2 / GameCube / N64 / Dreamcast sticks & pressure
        5 => {
            ctx.core_uses_analog = true;
            match index {
                0 => match id {
                    0 => ctx.analog_lx,
                    1 => ctx.analog_ly,
                    _ => 0,
                },
                1 => match id {
                    0 => ctx.analog_rx,
                    1 => ctx.analog_ry,
                    _ => 0,
                },
                // RETRO_DEVICE_INDEX_ANALOG_BUTTON (2): analog triggers & pressure-sensitive face buttons
                2 => match id {
                    12 => {
                        if ctx.analog_lt > 0 {
                            ctx.analog_lt
                        } else if (ctx.input_mask & BTN_L2) != 0 {
                            32767
                        } else {
                            0
                        }
                    }
                    13 => {
                        if ctx.analog_rt > 0 {
                            ctx.analog_rt
                        } else if (ctx.input_mask & BTN_R2) != 0 {
                            32767
                        } else {
                            0
                        }
                    }
                    b if b < 16 => {
                        if (ctx.input_mask & (1u32 << b)) != 0 { 32767 } else { 0 }
                    }
                    _ => 0,
                },
                _ => 0,
            }
        }
        _ => 0,
    }
}

// ------------------------------------------------------------------ RetroPlayer Handle

/// Physical state of the game cartridge in the console slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CartState {
    #[default]
    Seated,
    Tilted,
    Pulled,
}

pub struct RetroShared {
    pub frame: Option<Arc<(usize, usize, Vec<u8>)>>,
    /// Direct hardware raw `910×263` NTSC composite voltage field (used by Built-in Bare-Metal NES).
    pub raw_composite: Option<Arc<victr_core::gpu::RawCompositeField>>,
    pub frame_no: u64,
    pub core_name: String,
    pub game_name: String,
    pub status: String,
    pub active_gamepad: String,
    pub paused: bool,
    pub running: bool,
    pub powered_on: bool,
    pub cart_state: CartState,
    pub state_slot: u8,
    pub fast_forward: bool,
    pub osd_msg: String,
    pub osd_seq: u64,
    pub sync_jolt_seq: u64,
}

impl RetroShared {
    pub(crate) fn notify_osd(&mut self, msg: impl Into<String>, sync_jolt: bool) {
        self.osd_msg = msg.into();
        self.osd_seq = self.osd_seq.wrapping_add(1);
        if sync_jolt {
            self.sync_jolt_seq = self.sync_jolt_seq.wrapping_add(1);
        }
    }
}

pub(crate) enum RetroCmd {
    TogglePause,
    FrameStep,
    Reset,
    PowerToggle,
    PullCartToggle,
    TiltCart,
    SaveState,
    LoadState,
    ChangeSlot(i8),
    ToggleFastForward,
    SetGamepad(String),
    Stop,
}

pub struct RetroPlayer {
    pub shared: Arc<Mutex<RetroShared>>,
    pub key_mask: Arc<AtomicU32>,
    pub gamepad_paused: Arc<AtomicBool>,
    tx: Sender<RetroCmd>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for RetroPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(RetroCmd::Stop);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

impl RetroPlayer {
    pub fn start_standby(ch_num: u16, msg: &str) -> Self {
        let (tx, _rx) = channel();
        let shared = Arc::new(Mutex::new(RetroShared {
            frame: Some(render_standby_frame(ch_num, msg)),
            raw_composite: None,
            frame_no: 1,
            core_name: String::new(),
            game_name: "INSERT CARTRIDGE".into(),
            status: if msg.is_empty() {
                "Waiting for ROM cartridge…".into()
            } else {
                msg.to_string()
            },
            active_gamepad: String::new(),
            paused: false,
            running: false,
            powered_on: false,
            cart_state: CartState::Pulled,
            state_slot: 0,
            fast_forward: false,
            osd_msg: String::new(),
            osd_seq: 0,
            sync_jolt_seq: 0,
        }));
        Self {
            shared,
            key_mask: Arc::new(AtomicU32::new(0)),
            gamepad_paused: Arc::new(AtomicBool::new(false)),
            tx,
            stop: Arc::new(AtomicBool::new(true)),
            join: None,
        }
    }

    pub fn start(
        core_path: PathBuf,
        rom_path: PathBuf,
        ring: Option<Arc<AudioRing>>,
        gamepad_device: String,
        core_options: HashMap<String, String>,
    ) -> Self {
        let game_name = rom_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Game")
            .to_string();
        let core_name = core_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.strip_suffix("_libretro").unwrap_or(s).to_string())
            .unwrap_or_else(|| "libretro".into());

        let shared = Arc::new(Mutex::new(RetroShared {
            frame: None,
            raw_composite: None,
            frame_no: 0,
            core_name: core_name.clone(),
            game_name: game_name.clone(),
            status: format!("Booting {game_name} ({core_name})…"),
            active_gamepad: "Detecting…".into(),
            paused: false,
            running: true,
            powered_on: true,
            cart_state: CartState::Seated,
            state_slot: 0,
            fast_forward: false,
            osd_msg: String::new(),
            osd_seq: 0,
            sync_jolt_seq: 0,
        }));
        let key_mask = Arc::new(AtomicU32::new(0));
        let gamepad_paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();

        let sh_bg = shared.clone();
        let km_bg = key_mask.clone();
        let gp_paused_bg = gamepad_paused.clone();
        let stop_bg = stop.clone();

        let join = std::thread::spawn(move || {
            let is_builtin_nes = core_path.to_string_lossy() == crate::nes::BARE_METAL_NES_SENTINEL;
            let res = if is_builtin_nes {
                match crate::nes::run_bare_metal_nes_loop(
                    &rom_path,
                    ring.clone(),
                    gamepad_device.clone(),
                    &sh_bg,
                    km_bg.clone(),
                    gp_paused_bg.clone(),
                    &stop_bg,
                    &rx,
                ) {
                    Ok(()) => Ok(()),
                    Err(e) if e.contains("Mapper ") && !stop_bg.load(Ordering::SeqCst) => {
                        // Exotic mapper not yet in Built-in Bare-Metal NES: try falling back to Mesen/FCEUmm if installed.
                        let fallback = discover_cores("").into_iter().find(|c| {
                            ["mesen", "fceumm", "nestopia", "quicknes"]
                                .iter()
                                .any(|k| c.name.eq_ignore_ascii_case(k))
                        });
                        if let Some(fb) = fallback {
                            {
                                let mut g = sh_bg.lock().unwrap();
                                g.core_name = fb.name.clone();
                                g.status = format!("Exotic mapper — fell back to {}", fb.name);
                            }
                            run_core_loop(
                                &fb.path,
                                &rom_path,
                                ring,
                                gamepad_device,
                                core_options,
                                &sh_bg,
                                km_bg,
                                gp_paused_bg,
                                &stop_bg,
                                &rx,
                            )
                        } else {
                            Err(e)
                        }
                    }
                    Err(e) => Err(e),
                }
            } else {
                run_core_loop(
                    &core_path,
                    &rom_path,
                    ring,
                    gamepad_device,
                    core_options,
                    &sh_bg,
                    km_bg,
                    gp_paused_bg,
                    &stop_bg,
                    &rx,
                )
            };
            if let Err(err) = res {
                let mut g = sh_bg.lock().unwrap();
                g.status = err.clone();
                g.running = false;
                g.raw_composite = None;
                g.frame_no += 1;
                g.frame = Some(render_standby_frame(3, &err));
            }
        });

        Self {
            shared,
            key_mask,
            gamepad_paused,
            tx,
            stop,
            join: Some(join),
        }
    }

    pub fn toggle_pause(&self) {
        let _ = self.tx.send(RetroCmd::TogglePause);
    }

    pub fn frame_step(&self) {
        let _ = self.tx.send(RetroCmd::FrameStep);
    }

    pub fn reset(&self) {
        let _ = self.tx.send(RetroCmd::Reset);
    }

    pub fn power_toggle(&self) {
        let _ = self.tx.send(RetroCmd::PowerToggle);
    }

    pub fn pull_cart_toggle(&self) {
        let _ = self.tx.send(RetroCmd::PullCartToggle);
    }

    pub fn tilt_cart(&self) {
        let _ = self.tx.send(RetroCmd::TiltCart);
    }

    pub fn save_state(&self) {
        let _ = self.tx.send(RetroCmd::SaveState);
    }

    pub fn load_state(&self) {
        let _ = self.tx.send(RetroCmd::LoadState);
    }

    pub fn change_slot(&self, delta: i8) {
        let _ = self.tx.send(RetroCmd::ChangeSlot(delta));
    }

    pub fn toggle_fast_forward(&self) {
        let _ = self.tx.send(RetroCmd::ToggleFastForward);
    }

    pub fn set_gamepad(&self, device: String) {
        let _ = self.tx.send(RetroCmd::SetGamepad(device));
    }
}

pub(crate) fn srm_path_for(rom_path: &Path) -> PathBuf {
    let dir = retro_saves_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stem = rom_path.file_stem().and_then(|s| s.to_str()).unwrap_or("game");
    dir.join(format!("{stem}.srm"))
}

pub(crate) fn state_path_for_slot(rom_path: &Path, slot: u8) -> PathBuf {
    let dir = retro_saves_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stem = rom_path.file_stem().and_then(|s| s.to_str()).unwrap_or("game");
    if slot == 0 {
        dir.join(format!("{stem}.state"))
    } else {
        dir.join(format!("{stem}.state{slot}"))
    }
}

/// Applies deterministic crooked-pin / open-bus corruption to an RGBA framebuffer
/// when simulating a pulled or tilted cartridge on a libretro core.
fn corrupt_rgba_bus_glitch(w: usize, h: usize, src: &[u8], seed: u32, pulled: bool) -> Vec<u8> {
    let mut out = src.to_vec();
    if w == 0 || h == 0 || out.len() < w * h * 4 {
        return out;
    }
    let stripe_h = if pulled { 8 } else { 16 };
    for y in 0..h {
        let band = (y / stripe_h) as u32;
        let hash = band.wrapping_mul(2654435761).wrapping_add(seed.wrapping_mul(40503));
        if pulled {
            // Frozen open-bus tile bars & repeating scanline latches
            let src_y = ((y / 4) * 4 + ((hash as usize) & 7)).min(h - 1);
            let x_shift = ((hash >> 8) as usize) % w;
            let bit_xor = ((hash >> 16) as u8) & 0xC3;
            for x in 0..w {
                let sx = (x + x_shift) % w;
                let si = (src_y * w + sx) * 4;
                let di = (y * w + x) * 4;
                if (x / 8) % 3 == ((hash as usize) % 3) {
                    out[di] = src[si] ^ bit_xor;
                    out[di + 1] = src[si + 1] ^ (bit_xor.rotate_left(2));
                    out[di + 2] = src[si + 2] ^ (bit_xor.rotate_left(4));
                    out[di + 3] = 255;
                } else {
                    out[di..di + 4].copy_from_slice(&src[si..si + 4]);
                }
            }
        } else if (hash & 3) == 0 {
            // Crooked-pin CHR line glitch: shifts & bit-flips select 8px bands while game stays live
            let x_shift = (((hash >> 5) & 0x1F) as usize) % w;
            let mask = ((hash >> 12) as u8) & 0x60;
            for x in 0..w {
                let sx = (x + x_shift) % w;
                let si = (y * w + sx) * 4;
                let di = (y * w + x) * 4;
                out[di] = src[si] ^ mask;
                out[di + 1] = src[si + 1];
                out[di + 2] = src[si + 2] ^ (mask >> 1);
                out[di + 3] = 255;
            }
        }
    }
    out
}

fn run_core_loop(
    core_path: &Path,
    rom_path: &Path,
    ring: Option<Arc<AudioRing>>,
    mut gamepad_device: String,
    core_options: HashMap<String, String>,
    shared: &Arc<Mutex<RetroShared>>,
    key_mask: Arc<AtomicU32>,
    gamepad_paused: Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    rx: &Receiver<RetroCmd>,
) -> Result<(), String> {
    let mut state_slot: u8 = 0;
    let mut cart_state = CartState::Seated;
    let mut tilt_seed: u32 = 1;

    while !stop.load(Ordering::SeqCst) {
        // If powered ON while cartridge is pulled out, simulate empty-slot blinking / blank signal!
        if cart_state == CartState::Pulled {
            let mut blink_frame = 0u32;
            let mut powered_on = true;
            {
                let mut g = shared.lock().unwrap();
                g.powered_on = true;
                g.cart_state = CartState::Pulled;
                g.status = "No cartridge inserted — press F8 to insert, F9 to power off.".into();
                g.notify_osd("NO CARTRIDGE", true);
            }
            while !stop.load(Ordering::SeqCst) && cart_state == CartState::Pulled {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        RetroCmd::Stop => stop.store(true, Ordering::SeqCst),
                        RetroCmd::PowerToggle => {
                            powered_on = !powered_on;
                            let mut g = shared.lock().unwrap();
                            g.powered_on = powered_on;
                            if powered_on {
                                g.status = "No cartridge inserted — press F8 to insert.".into();
                                g.notify_osd("POWER ON (NO CART)", true);
                            } else {
                                g.status = "Console powered OFF (F9 to boot).".into();
                                g.notify_osd("CONSOLE POWER OFF", true);
                            }
                        }
                        RetroCmd::PullCartToggle => {
                            cart_state = CartState::Seated;
                            let mut g = shared.lock().unwrap();
                            g.cart_state = CartState::Seated;
                            g.notify_osd("CARTRIDGE SEATED", true);
                        }
                        RetroCmd::TiltCart => {
                            cart_state = CartState::Tilted;
                            tilt_seed = tilt_seed.wrapping_add(1);
                            let mut g = shared.lock().unwrap();
                            g.cart_state = CartState::Tilted;
                            g.notify_osd("CARTRIDGE TILTED", true);
                        }
                        RetroCmd::ChangeSlot(d) => {
                            state_slot = ((state_slot as i8 + d).rem_euclid(10)) as u8;
                            let mut g = shared.lock().unwrap();
                            g.state_slot = state_slot;
                            g.notify_osd(format!("STATE SLOT {state_slot}"), false);
                        }
                        RetroCmd::SetGamepad(dev) => {
                            gamepad_device = dev;
                        }
                        _ => {}
                    }
                }
                if stop.load(Ordering::SeqCst) || cart_state != CartState::Pulled {
                    break;
                }
                let mut sh = shared.lock().unwrap();
                sh.frame_no += 1;
                if powered_on {
                    let lit = (blink_frame / 55) % 2 == 0;
                    let v = if lit { 0x62u8 } else { 0x08u8 };
                    let mut rgba = vec![v; 256 * 240 * 4];
                    for px in rgba.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                    sh.raw_composite = None;
                    sh.frame = Some(Arc::new((256, 240, rgba)));
                    blink_frame = blink_frame.wrapping_add(1);
                } else {
                    sh.raw_composite = Some(Arc::new(crate::nes::ntsc::NesNtscEncoder::encode_power_off_field()));
                    sh.frame = Some(Arc::new((256, 240, vec![0u8; 256 * 240 * 4])));
                }
                drop(sh);
                std::thread::sleep(Duration::from_millis(16));
            }
            if stop.load(Ordering::SeqCst) {
                break;
            }
            if !powered_on {
                // Stay powered off until user flips F9 Power ON
                let mut wait_power = true;
                while !stop.load(Ordering::SeqCst) && wait_power {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            RetroCmd::Stop => stop.store(true, Ordering::SeqCst),
                            RetroCmd::PowerToggle => {
                                wait_power = false;
                            }
                            RetroCmd::PullCartToggle => {
                                cart_state = if cart_state == CartState::Pulled {
                                    CartState::Seated
                                } else {
                                    CartState::Pulled
                                };
                                let mut g = shared.lock().unwrap();
                                g.cart_state = cart_state;
                                g.notify_osd(
                                    if cart_state == CartState::Pulled { "CARTRIDGE PULLED" } else { "CARTRIDGE SEATED" },
                                    false,
                                );
                            }
                            RetroCmd::SetGamepad(dev) => gamepad_device = dev,
                            _ => {}
                        }
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
                continue;
            }
        }

        // Run one live powered-on libretro session; returns `true` if user powered OFF (cold reboot wait).
        let powered_off = run_core_session(
            core_path,
            rom_path,
            ring.clone(),
            &mut gamepad_device,
            &core_options,
            shared,
            key_mask.clone(),
            gamepad_paused.clone(),
            stop,
            rx,
            &mut state_slot,
            &mut cart_state,
            &mut tilt_seed,
        )?;
        if !powered_off || stop.load(Ordering::SeqCst) {
            break;
        }

        // Console POWER OFF state: dead 0.0V no-sync composite wire until user flips F9 Power ON!
        {
            let mut g = shared.lock().unwrap();
            g.powered_on = false;
            g.paused = false;
            g.fast_forward = false;
            g.status = "Console powered OFF — press F9 to cold-boot.".into();
            g.raw_composite = Some(Arc::new(crate::nes::ntsc::NesNtscEncoder::encode_power_off_field()));
            g.frame = Some(Arc::new((256, 240, vec![0u8; 256 * 240 * 4])));
            g.frame_no += 1;
            g.notify_osd("CONSOLE POWER OFF", true);
        }
        let mut waiting_power_on = true;
        while !stop.load(Ordering::SeqCst) && waiting_power_on {
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    RetroCmd::Stop => stop.store(true, Ordering::SeqCst),
                    RetroCmd::PowerToggle => {
                        waiting_power_on = false;
                        let mut g = shared.lock().unwrap();
                        g.powered_on = true;
                        g.raw_composite = None;
                        g.notify_osd("COLD BOOT", true);
                    }
                    RetroCmd::PullCartToggle => {
                        cart_state = if cart_state == CartState::Pulled {
                            CartState::Seated
                        } else {
                            CartState::Pulled
                        };
                        let mut g = shared.lock().unwrap();
                        g.cart_state = cart_state;
                        g.notify_osd(
                            if cart_state == CartState::Pulled { "CARTRIDGE PULLED" } else { "CARTRIDGE SEATED" },
                            false,
                        );
                    }
                    RetroCmd::TiltCart => {
                        cart_state = CartState::Tilted;
                        tilt_seed = tilt_seed.wrapping_add(1);
                        let mut g = shared.lock().unwrap();
                        g.cart_state = CartState::Tilted;
                        g.notify_osd("CARTRIDGE TILTED", false);
                    }
                    RetroCmd::ChangeSlot(d) => {
                        state_slot = ((state_slot as i8 + d).rem_euclid(10)) as u8;
                        let mut g = shared.lock().unwrap();
                        g.state_slot = state_slot;
                        g.notify_osd(format!("STATE SLOT {state_slot}"), false);
                    }
                    RetroCmd::SetGamepad(dev) => gamepad_device = dev,
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }
    Ok(())
}

fn run_core_session(
    core_path: &Path,
    rom_path: &Path,
    ring: Option<Arc<AudioRing>>,
    gamepad_device: &mut String,
    core_options: &HashMap<String, String>,
    shared: &Arc<Mutex<RetroShared>>,
    key_mask: Arc<AtomicU32>,
    gamepad_paused: Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    rx: &Receiver<RetroCmd>,
    state_slot: &mut u8,
    cart_state: &mut CartState,
    tilt_seed: &mut u32,
) -> Result<bool, String> {
    let lib = dynlib::DynLib::open(core_path).map_err(|e| format!("Failed to load core: {e}"))?;
    let f_init: FnInit = unsafe { lib.sym("retro_init")? };
    let f_deinit: FnDeinit = unsafe { lib.sym("retro_deinit")? };
    let f_reset: FnReset = unsafe { lib.sym("retro_reset")? };
    let f_run: FnRun = unsafe { lib.sym("retro_run")? };
    let f_load_game: FnLoadGame = unsafe { lib.sym("retro_load_game")? };
    let f_unload_game: FnUnload = unsafe { lib.sym("retro_unload_game")? };
    let f_sys_info: FnGetSysInfo = unsafe { lib.sym("retro_get_system_info")? };
    let f_av_info: FnGetAvInfo = unsafe { lib.sym("retro_get_system_av_info")? };
    let f_set_port: Option<FnSetCtrlPort> = unsafe { lib.sym("retro_set_controller_port_device").ok() };
    let f_mem_data: Option<FnGetMemData> = unsafe { lib.sym("retro_get_memory_data").ok() };
    let f_mem_size: Option<FnGetMemSize> = unsafe { lib.sym("retro_get_memory_size").ok() };
    let f_ser_size: Option<FnSerSize> = unsafe { lib.sym("retro_serialize_size").ok() };
    let f_ser: Option<FnSer> = unsafe { lib.sym("retro_serialize").ok() };
    let f_unser: Option<FnUnser> = unsafe { lib.sym("retro_unserialize").ok() };

    let f_set_env: FnSetEnv = unsafe { lib.sym("retro_set_environment")? };
    let f_set_vid: FnSetVideo = unsafe { lib.sym("retro_set_video_refresh")? };
    let f_set_as: FnSetAudioSample = unsafe { lib.sym("retro_set_audio_sample")? };
    let f_set_ab: FnSetAudioBatch = unsafe { lib.sym("retro_set_audio_sample_batch")? };
    let f_set_ip: FnSetInputPoll = unsafe { lib.sym("retro_set_input_poll")? };
    let f_set_is: FnSetInputState = unsafe { lib.sym("retro_set_input_state")? };

    let sys_dir_p = retro_system_dir();
    let save_dir_p = retro_saves_dir();
    let _ = std::fs::create_dir_all(&sys_dir_p);
    let _ = std::fs::create_dir_all(&save_dir_p);

    let audio_session = ring.as_ref().map(|r| r.begin_session()).unwrap_or(0);
    let mut ctx = Box::new(CoreRuntime {
        pixel_fmt: 0,
        system_dir: CString::new(sys_dir_p.to_string_lossy().as_bytes()).unwrap(),
        save_dir: CString::new(save_dir_p.to_string_lossy().as_bytes()).unwrap(),
        src_rate: 48000.0,
        resample_phase: 0.0,
        prev_l: 0.0,
        prev_r: 0.0,
        audio_out: Vec::with_capacity(4096),
        ring: ring.clone(),
        audio_session,
        shared: shared.clone(),
        input_mask: 0,
        stick_dpad: 0,
        analog_lx: 0,
        analog_ly: 0,
        analog_rx: 0,
        analog_ry: 0,
        analog_lt: 0,
        analog_rt: 0,
        core_uses_analog: false,
        key_mask,
        gamepad_paused,
        gamepad: LinuxGamepad::new(gamepad_device.clone()),
        options: CoreOptionStore::new(core_options.clone()),
        hw_available: hw_gl::is_available(),
        hw_req: None,
        hw_ctx: None,
        hw_want_size: (640, 480),
    });
    if let Some(summary) = ctx.gamepad.take_changed_summary() {
        shared.lock().unwrap().active_gamepad = summary;
    }

    let ctx_raw: *mut CoreRuntime = &mut *ctx;
    TLS_CTX.with(|c| *c.borrow_mut() = ctx_raw);

    struct TlsGuard;
    impl Drop for TlsGuard {
        fn drop(&mut self) {
            TLS_CTX.with(|c| *c.borrow_mut() = std::ptr::null_mut());
        }
    }
    let _tls_guard = TlsGuard;

    unsafe {
        // Canonical RetroArch / libretro lifecycle order:
        // 1) `retro_set_environment` first (so `retro_init` can query dirs/options/logging)
        // 2) `retro_init` next (cores like Mesen allocate their internal video/audio/input
        //    handlers inside `retro_init`, so calling `retro_set_video_refresh` before
        //    `retro_init` dereferences a null pointer!)
        // 3) Video, audio, and input callbacks before `retro_load_game`.
        f_set_env(cb_environment);
        f_init();
        f_set_vid(cb_video_refresh);
        f_set_as(cb_audio_sample);
        f_set_ab(cb_audio_batch);
        f_set_ip(cb_input_poll);
        f_set_is(cb_input_state);
    }

    let mut sys_info = RetroSystemInfo {
        library_name: std::ptr::null(),
        library_version: std::ptr::null(),
        valid_extensions: std::ptr::null(),
        need_fullpath: false,
        block_extract: false,
    };
    unsafe { f_sys_info(&mut sys_info) };
    let core_disp = if sys_info.library_name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(sys_info.library_name).to_string_lossy().into_owned() }
    };

    let rom_cpath = CString::new(rom_path.to_string_lossy().as_bytes()).map_err(|_| "Invalid ROM path.".to_string())?;
    let rom_bytes = if sys_info.need_fullpath {
        Vec::new()
    } else {
        std::fs::read(rom_path).map_err(|e| format!("Couldn't read ROM: {e}"))?
    };

    let game_info = RetroGameInfo {
        path: rom_cpath.as_ptr(),
        data: if rom_bytes.is_empty() { std::ptr::null() } else { rom_bytes.as_ptr() as *const c_void },
        size: rom_bytes.len(),
        meta: std::ptr::null(),
    };

    let loaded = unsafe { f_load_game(&game_info) };
    if !loaded {
        unsafe { f_deinit() };
        return Err(format!(
            "Core {} rejected this ROM (check BIOS or use Window Capture for 3D HW cores).",
            if core_disp.is_empty() { "libretro" } else { &core_disp }
        ));
    }

    if let Some(set_port) = f_set_port {
        let name_low = core_disp.to_ascii_lowercase();
        let path_low = core_path.to_string_lossy().to_ascii_lowercase();
        // Only PS2 (LRPS2/PCSX2) defaults to RETRO_DEVICE_ANALOG (5 = DualShock 2).
        // PS1 cores (mednafen_psx / swanstation) MUST default to RETRO_DEVICE_JOYPAD (1) because
        // classic 1995-1997 PS1 games (e.g. PaRappa, FF7, Crash 1) completely ignore a DualShock
        // in analog mode; and N64/DC/GC/PSP cores already read RETRO_DEVICE_ANALOG sticks under JOYPAD (1).
        let port_dev = if ["pcsx2", "lrps2", "parallel ps2"]
            .iter()
            .any(|kw| name_low.contains(kw) || path_low.contains(kw))
        {
            5
        } else {
            1
        };
        unsafe { set_port(0, port_dev) };
    }

    let mut av_info = RetroSystemAvInfo::default();
    unsafe { f_av_info(&mut av_info) };
    let fps = if av_info.timing.fps > 20.0 && av_info.timing.fps < 120.0 {
        av_info.timing.fps
    } else {
        59.94
    };
    if av_info.timing.sample_rate > 8000.0 {
        ctx.src_rate = av_info.timing.sample_rate;
    }

    // If the core requested OpenGL HW rendering during `retro_load_game`, initialize
    // the headless EGL/OpenGL context + offscreen FBO on this thread and call `context_reset`.
    if let Some(hw_req) = ctx.hw_req {
        let init_w = av_info.geometry.max_width.max(av_info.geometry.base_width).max(640);
        let init_h = av_info.geometry.max_height.max(av_info.geometry.base_height).max(480);
        ctx.hw_want_size = (ctx.hw_want_size.0.max(init_w), ctx.hw_want_size.1.max(init_h));
        match hw_gl::HwGlContext::create(hw_req, ctx.hw_want_size.0, ctx.hw_want_size.1) {
            Ok(hw) => {
                hw.bind_fbo();
                ctx.hw_ctx = Some(hw);
                if let Some(reset) = hw_req.context_reset {
                    unsafe { reset() };
                }
            }
            Err(e) => {
                unsafe {
                    f_unload_game();
                    f_deinit();
                }
                return Err(format!("OpenGL HW render init failed: {e}"));
            }
        }
    }

    // Load SRAM battery save (.srm) if present
    let srm_path = srm_path_for(rom_path);
    if let (Some(get_data), Some(get_size)) = (f_mem_data, f_mem_size) {
        let sz = unsafe { get_size(0) };
        let ptr = unsafe { get_data(0) };
        if sz > 0 && !ptr.is_null() {
            if let Ok(saved) = std::fs::read(&srm_path) {
                let copy_len = saved.len().min(sz);
                unsafe { std::ptr::copy_nonoverlapping(saved.as_ptr(), ptr as *mut u8, copy_len) };
            }
        }
    }

    {
        let mut g = shared.lock().unwrap();
        if !core_disp.is_empty() {
            g.core_name = core_disp.clone();
        }
        let mode_tag = if ctx.hw_ctx.is_some() { " · GL HW" } else { "" };
        g.status = format!("Playing via {} ({:.2} Hz{mode_tag})", g.core_name, fps);
    }

    let frame_dur = Duration::from_secs_f64(1.0 / fps);
    let mut next_tick = Instant::now();
    let mut paused = false;
    let mut fast_forward = false;
    let mut powered_off = false;
    let mut step_once = false;
    let mut pulled_frozen = false;

    while !stop.load(Ordering::Relaxed) && !powered_off {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                RetroCmd::Stop => {
                    stop.store(true, Ordering::SeqCst);
                }
                RetroCmd::PowerToggle => {
                    powered_off = true;
                }
                RetroCmd::TogglePause => {
                    paused = !paused;
                    let mut g = shared.lock().unwrap();
                    g.paused = paused;
                    g.notify_osd(if paused { "PAUSED" } else { "RESUMED" }, false);
                    if paused {
                        if let Some(r) = &ring {
                            r.clear_session(audio_session);
                        }
                    } else {
                        next_tick = Instant::now();
                    }
                }
                RetroCmd::FrameStep => {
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
                RetroCmd::Reset => {
                    if *cart_state != CartState::Pulled {
                        pulled_frozen = false;
                        unsafe { f_reset() };
                        let mut g = shared.lock().unwrap();
                        g.status = format!("Reset {} (slot {}).", g.core_name, *state_slot);
                        g.notify_osd("CONSOLE RESET", true);
                    } else {
                        let mut g = shared.lock().unwrap();
                        g.notify_osd("RESET (NO CART)", true);
                    }
                    next_tick = Instant::now();
                }
                RetroCmd::PullCartToggle => {
                    if *cart_state == CartState::Pulled {
                        *cart_state = CartState::Seated;
                        let mut g = shared.lock().unwrap();
                        g.cart_state = CartState::Seated;
                        g.status = "Cartridge re-seated (press F1 Reset or F9 Power to reboot).".into();
                        g.notify_osd("CARTRIDGE SEATED", true);
                    } else {
                        *cart_state = CartState::Pulled;
                        pulled_frozen = true;
                        *tilt_seed = tilt_seed.wrapping_add(1);
                        if let Some(r) = &ring {
                            r.clear_session(audio_session);
                        }
                        let mut g = shared.lock().unwrap();
                        g.cart_state = CartState::Pulled;
                        if let Some(ref f) = g.frame {
                            let glitched = corrupt_rgba_bus_glitch(f.0, f.1, &f.2, *tilt_seed, true);
                            g.frame = Some(Arc::new((f.0, f.1, glitched)));
                            g.frame_no += 1;
                        }
                        g.status = "Cartridge pulled live! (F8 re-seat · F1 reset · F9 power)".into();
                        g.notify_osd("CARTRIDGE PULLED", true);
                    }
                }
                RetroCmd::TiltCart => {
                    *tilt_seed = tilt_seed.wrapping_add(1);
                    *cart_state = CartState::Tilted;
                    pulled_frozen = false;
                    let mut g = shared.lock().unwrap();
                    g.cart_state = CartState::Tilted;
                    g.status = "Cartridge tilted (dirty connector pins — F8 to re-seat).".into();
                    g.notify_osd("CARTRIDGE TILTED", true);
                }
                RetroCmd::ChangeSlot(d) => {
                    *state_slot = ((*state_slot as i8 + d).rem_euclid(10)) as u8;
                    let mut g = shared.lock().unwrap();
                    g.state_slot = *state_slot;
                    g.notify_osd(format!("STATE SLOT {}", *state_slot), false);
                }
                RetroCmd::SaveState => {
                    let slot = *state_slot;
                    let mut ok = false;
                    if let (Some(ssz), Some(ser)) = (f_ser_size, f_ser) {
                        let sz = unsafe { ssz() };
                        if sz > 0 {
                            let mut buf = vec![0u8; sz];
                            if unsafe { ser(buf.as_mut_ptr() as *mut c_void, sz) } {
                                if std::fs::write(state_path_for_slot(rom_path, slot), &buf).is_ok() {
                                    ok = true;
                                }
                            }
                        }
                    }
                    let mut g = shared.lock().unwrap();
                    if ok {
                        g.status = format!("Saved state slot {slot} (F2).");
                        g.notify_osd(format!("STATE {slot} SAVED"), false);
                    } else {
                        g.status = format!("Core doesn't support save states (slot {slot}).");
                        g.notify_osd("SAVE STATE FAILED", false);
                    }
                }
                RetroCmd::LoadState => {
                    let slot = *state_slot;
                    let mut res_msg: Option<&'static str> = None;
                    if let Some(unser) = f_unser {
                        match std::fs::read(state_path_for_slot(rom_path, slot)) {
                            Ok(buf) => {
                                if unsafe { unser(buf.as_ptr() as *const c_void, buf.len()) } {
                                    *cart_state = CartState::Seated;
                                    pulled_frozen = false;
                                    next_tick = Instant::now();
                                } else {
                                    res_msg = Some("STATE LOAD FAILED");
                                }
                            }
                            Err(_) => {
                                res_msg = Some("NO STATE IN SLOT");
                            }
                        }
                    } else {
                        res_msg = Some("NO STATE SUPPORT");
                    }
                    let mut g = shared.lock().unwrap();
                    if let Some(err) = res_msg {
                        g.status = format!("{err} (slot {slot}).");
                        g.notify_osd(format!("NO STATE SLOT {slot}"), false);
                    } else {
                        g.cart_state = CartState::Seated;
                        g.status = format!("Loaded state slot {slot} (F4).");
                        g.notify_osd(format!("STATE {slot} LOADED"), false);
                    }
                }
                RetroCmd::SetGamepad(dev) => {
                    *gamepad_device = dev.clone();
                    ctx.gamepad.set_selected(dev);
                    shared.lock().unwrap().active_gamepad = ctx.gamepad.active_summary();
                }
            }
        }
        if stop.load(Ordering::Relaxed) || powered_off {
            break;
        }
        if pulled_frozen || (paused && !step_once) {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }
        let run_count = if step_once {
            step_once = false;
            1
        } else if fast_forward {
            3
        } else {
            1
        };

        if let Some(hw) = ctx.hw_ctx.as_mut() {
            let (want_w, want_h) = ctx.hw_want_size;
            if want_w > hw.fbo_w || want_h > hw.fbo_h {
                let _ = hw.ensure_fbo(want_w, want_h);
            }
            hw.bind_fbo();
        }
        for _ in 0..run_count {
            unsafe { f_run() };
        }
        if *cart_state == CartState::Tilted {
            let mut g = shared.lock().unwrap();
            if let Some(ref f) = g.frame {
                let glitched = corrupt_rgba_bus_glitch(f.0, f.1, &f.2, *tilt_seed, false);
                g.frame = Some(Arc::new((f.0, f.1, glitched)));
            }
        }
        if let Some(summary) = ctx.gamepad.take_changed_summary() {
            shared.lock().unwrap().active_gamepad = summary;
        }

        next_tick += frame_dur;
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(100) {
            next_tick = now;
        }
    }

    // Save SRAM battery save (.srm) cleanly before tearing down
    if let (Some(get_data), Some(get_size)) = (f_mem_data, f_mem_size) {
        let sz = unsafe { get_size(0) };
        let ptr = unsafe { get_data(0) };
        if sz > 0 && !ptr.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, sz) };
            let _ = std::fs::write(&srm_path, slice);
        }
    }

    if let Some(r) = &ring {
        r.clear_session(audio_session);
    }
    // Tear down HW GL resources inside the core while the EGL context is still current.
    if ctx.hw_ctx.is_some() {
        if let Some(destroy) = ctx.hw_req.and_then(|r| r.context_destroy) {
            unsafe { destroy() };
        }
    }
    unsafe {
        f_unload_game();
        f_deinit();
    }
    ctx.hw_ctx = None;
    Ok(powered_off)
}

// ------------------------------------------------------------------ Manager

pub struct RetroManager {
    pub cfg: RetroConfig,
    pub cores: Vec<CoreInfo>,
    pub gamepads: Vec<GamepadInfo>,
    pub channel: Option<Channel>,
    pub status: String,
}

impl RetroManager {
    pub fn new_offline() -> Self {
        Self {
            cfg: RetroConfig::default(),
            cores: Vec::new(),
            gamepads: Vec::new(),
            channel: None,
            status: String::new(),
        }
    }

    pub fn new() -> Self {
        let cfg = load_config();
        let mut mgr = Self {
            cfg,
            ..Self::new_offline()
        };
        mgr.rescan();
        mgr
    }

    pub fn refresh_gamepads(&mut self) {
        self.gamepads = discover_gamepads();
    }

    pub fn set_gamepad_device(&mut self, device: String) {
        if self.cfg.gamepad_device != device {
            self.cfg.gamepad_device = device;
            let _ = save_config(&self.cfg);
        }
    }

    pub fn rescan(&mut self) {
        self.cores = discover_cores(&self.cfg.custom_core_dir);
        self.gamepads = discover_gamepads();
        self.channel = build_console_channel(&self.cfg, &self.cores);
        let n_roms = self
            .channel
            .as_ref()
            .map(|c| {
                c.items()
                    .iter()
                    .filter(|i| i.id != "retro:standby")
                    .count()
            })
            .unwrap_or(0);
        self.status = if self.cores.is_empty() {
            "No libretro cores found in /usr/lib/libretro or ~/.config/retroarch/cores.".into()
        } else {
            format!("{} core(s) found · {} ROM(s)", self.cores.len(), n_roms)
        };
    }

    pub fn add_rom_dir(&mut self, dir: String) {
        let trimmed = dir.trim().to_string();
        if trimmed.is_empty() || self.cfg.rom_dirs.iter().any(|d| d == &trimmed) {
            return;
        }
        self.cfg.rom_dirs.push(trimmed);
        let _ = save_config(&self.cfg);
        self.rescan();
    }

    pub fn remove_rom_dir(&mut self, idx: usize) {
        if idx < self.cfg.rom_dirs.len() {
            self.cfg.rom_dirs.remove(idx);
            let _ = save_config(&self.cfg);
            self.rescan();
        }
    }

    pub fn set_last_rom(&mut self, rom_path: &str) {
        if self.cfg.last_rom != rom_path {
            self.cfg.last_rom = rom_path.to_string();
            let _ = save_config(&self.cfg);
            self.rescan();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retro_url_and_core_matching_work() {
        assert!(is_retro_url("retro:///roms/mario.sfc?core=bsnes"));
        assert!(!is_retro_url("https://example.com/live.m3u8"));
        assert_eq!(
            parse_retro_url("retro:///roms/mario.sfc?core=bsnes"),
            ("/roms/mario.sfc".into(), Some("bsnes".into()))
        );
        assert_eq!(
            parse_retro_url("retro:///roms/sonic.md"),
            ("/roms/sonic.md".into(), None)
        );

        let cores = vec![
            CoreInfo { name: "bsnes".into(), path: PathBuf::from("/usr/lib/libretro/bsnes_libretro.so") },
            CoreInfo { name: "mesen".into(), path: PathBuf::from("/usr/lib/libretro/mesen_libretro.so") },
            CoreInfo { name: "genesis_plus_gx".into(), path: PathBuf::from("/usr/lib/libretro/genesis_plus_gx_libretro.so") },
            CoreInfo { name: "fake08".into(), path: PathBuf::from("/usr/lib/libretro/fake08_libretro.so") },
        ];
        let empty = HashMap::new();
        assert_eq!(select_core_for_rom(Path::new("smw.sfc"), &cores, None, &empty).unwrap().name, "bsnes");
        assert_eq!(select_core_for_rom(Path::new("smb3.nes"), &cores, None, &empty).unwrap().name, "mesen");
        assert_eq!(select_core_for_rom(Path::new("sonic.md"), &cores, None, &empty).unwrap().name, "genesis_plus_gx");
        assert_eq!(select_core_for_rom(Path::new("celeste.p8"), &cores, None, &empty).unwrap().name, "fake08");
        assert_eq!(select_core_for_rom(Path::new("celeste.p8.png"), &cores, None, &empty).unwrap().name, "fake08");
        assert!(is_rom_file(Path::new("celeste.p8.png")));
        assert!(!is_rom_file(Path::new("screenshot.png")));
    }

    #[test]
    fn standby_frame_renders_at_640x480() {
        let f = render_standby_frame(3, "");
        assert_eq!(f.0, 640);
        assert_eq!(f.1, 480);
        assert_eq!(f.2.len(), 640 * 480 * 4);
    }

    #[test]
    fn gamepad_classification_and_dynamic_mapping_match_real_devices() {
        // Real sysfs capabilities captured from Linux:
        // 1. ASRock LED Controller (bogus js0 HID device -> must NOT classify as gamepad)
        let led_keys = parse_sysfs_bitset(
            "c000 0 0 40000001000000 1200000000 c00000000000000 100000800000000 40000010cc00 10168000000000 0",
        );
        assert!(!classify_gamepad("ASRock LED Controller", &led_keys));

        // 2. Razer Wolverine V3 Pro (Xbox layout: D-pad on abs 6,7; L/R on 4,5; Select/Start on 6,7)
        let razer_keys = parse_sysfs_bitset("7cdb000000000000 0 0 0 0");
        let razer_abs = parse_sysfs_bitset("3003f");
        assert!(classify_gamepad("Razer Wolverine V3 Pro (2.4 GHz Dongle)", &razer_keys));
        let razer_btns = build_joydev_button_map(&razer_keys, is_nintendo_layout("Razer Wolverine V3 Pro"));
        assert_eq!(razer_btns[0], BTN_B);
        assert_eq!(razer_btns[1], BTN_A);
        assert_eq!(razer_btns[2], BTN_Y);
        assert_eq!(razer_btns[3], BTN_X);
        assert_eq!(razer_btns[4], BTN_L);
        assert_eq!(razer_btns[5], BTN_R);
        assert_eq!(razer_btns[6], BTN_SELECT);
        assert_eq!(razer_btns[7], BTN_START);
        let razer_axes = build_joydev_axis_map(&razer_abs);
        assert_eq!(razer_axes[6], 16); // ABS_HAT0X
        assert_eq!(razer_axes[7], 17); // ABS_HAT0Y

        // 3. Nintendo Switch Pro Controller (hid-nintendo: Capture at btn 4, L/R at 5/6, Select/Start at 9/10, D-pad at abs 4/5)
        let pro_keys = parse_sysfs_bitset("7ffb000000000000 0 0 0 0");
        let pro_abs = parse_sysfs_bitset("3001b");
        assert!(classify_gamepad("Nintendo Co., Ltd. Pro Controller", &pro_keys));
        let pro_btns = build_joydev_button_map(&pro_keys, is_nintendo_layout("Nintendo Co., Ltd. Pro Controller"));
        assert_eq!(pro_btns[0], BTN_B);      // South (B)
        assert_eq!(pro_btns[1], BTN_A);      // East (A)
        assert_eq!(pro_btns[2], BTN_X);      // North (X)
        assert_eq!(pro_btns[3], BTN_Y);      // West (Y)
        assert_eq!(pro_btns[4], 0);          // Capture (ignored)
        assert_eq!(pro_btns[5], BTN_L);      // L
        assert_eq!(pro_btns[6], BTN_R);      // R
        assert_eq!(pro_btns[9], BTN_SELECT); // Minus
        assert_eq!(pro_btns[10], BTN_START); // Plus
        let pro_axes = build_joydev_axis_map(&pro_abs);
        assert_eq!(pro_axes[4], 16); // ABS_HAT0X
        assert_eq!(pro_axes[5], 17); // ABS_HAT0Y
    }

    #[test]
    fn hw_render_callback_abi_layout_matches_libretro_h() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<RetroHwRenderCallback>(), 64);
        assert_eq!(RETRO_HW_FRAME_BUFFER_VALID, (-1isize) as *const c_void);
        assert!(!hw_context_type_supported(RETRO_HW_CONTEXT_NONE));
        assert!(hw_context_type_supported(RETRO_HW_CONTEXT_OPENGL));
        assert!(hw_context_type_supported(RETRO_HW_CONTEXT_OPENGL_CORE));
        assert!(hw_context_type_supported(RETRO_HW_CONTEXT_OPENGLES2));
        assert!(hw_context_type_supported(RETRO_HW_CONTEXT_OPENGLES3));
        assert!(hw_context_type_supported(RETRO_HW_CONTEXT_OPENGLES_VERSION));
        assert!(!hw_context_type_supported(6)); // Vulkan -> reject so core falls back to OpenGL Core
        assert!(!hw_context_type_supported(7)); // D3D11 -> reject
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hw_gl_headless_fbo_renders_and_reads_back_pixels() {
        let req = HwRenderRequest {
            context_type: RETRO_HW_CONTEXT_OPENGL_CORE,
            context_reset: None,
            context_destroy: None,
            depth: true,
            stencil: true,
            bottom_left_origin: true,
            version_major: 3,
            version_minor: 3,
            debug_context: false,
        };
        let mut hw = match hw_gl::HwGlContext::create(req, 160, 120) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Skipping live EGL FBO test (no GPU device accessible in test env): {e}");
                return;
            }
        };
        assert_ne!(hw.fbo_id(), 0);
        hw.bind_fbo();

        type FnClearColor = unsafe extern "C" fn(f32, f32, f32, f32);
        type FnClear = unsafe extern "C" fn(c_uint);
        type FnScissor = unsafe extern "C" fn(i32, i32, i32, i32);
        type FnEnable = unsafe extern "C" fn(c_uint);

        let resolve = |name: &str| -> *const c_void {
            let c = CString::new(name).unwrap();
            hw.get_proc_address(c.as_ptr())
        };
        let p_cc = resolve("glClearColor");
        let p_cl = resolve("glClear");
        let p_sc = resolve("glScissor");
        let p_en = resolve("glEnable");
        assert!(!p_cc.is_null() && !p_cl.is_null() && !p_sc.is_null() && !p_en.is_null());

        let gl_clear_color: FnClearColor = unsafe { std::mem::transmute_copy(&p_cc) };
        let gl_clear: FnClear = unsafe { std::mem::transmute_copy(&p_cl) };
        let gl_scissor: FnScissor = unsafe { std::mem::transmute_copy(&p_sc) };
        let gl_enable: FnEnable = unsafe { std::mem::transmute_copy(&p_en) };

        const GL_COLOR_BUFFER_BIT: c_uint = 0x0000_4000;
        const GL_SCISSOR_TEST: c_uint = 0x0C11;

        unsafe {
            // OpenGL bottom-left origin: y=0..60 is bottom half (blue), y=60..120 is top half (red).
            gl_enable(GL_SCISSOR_TEST);
            gl_scissor(0, 0, 160, 60);
            gl_clear_color(0.0, 0.25, 1.0, 1.0);
            gl_clear(GL_COLOR_BUFFER_BIT);
            gl_scissor(0, 60, 160, 60);
            gl_clear_color(1.0, 0.0, 0.0, 1.0);
            gl_clear(GL_COLOR_BUFFER_BIT);
        }

        let (rw, rh, rgba) = hw.read_back_rgba(160, 120).expect("readback should succeed");
        assert_eq!((rw, rh), (160, 120));
        // Row 5 (near top of image after vertical flip) should be red (255, 0, 0, 255)
        let top_px = &rgba[(5 * 160 + 80) * 4..(5 * 160 + 80) * 4 + 4];
        assert!(top_px[0] > 240 && top_px[2] < 15 && top_px[3] == 255, "expected red top pixel, got {top_px:?}");
        // Row 115 (near bottom of image after vertical flip) should be blue (0, ~64, 255, 255)
        let bot_px = &rgba[(115 * 160 + 80) * 4..(115 * 160 + 80) * 4 + 4];
        assert!(bot_px[0] < 15 && bot_px[2] > 240 && bot_px[3] == 255, "expected blue bottom pixel, got {bot_px:?}");

        // Dynamic FBO resize (e.g., PS2 switching 240p -> 480i)
        hw.ensure_fbo(640, 480).expect("FBO resize should succeed");
        assert_eq!((hw.fbo_w, hw.fbo_h), (640, 480));
    }

    #[test]
    fn ps2_and_3d_console_routing_and_core_options_work() {
        let cores = vec![
            CoreInfo { name: "mednafen_psx_hw".into(), path: PathBuf::from("/usr/lib/libretro/mednafen_psx_hw_libretro.so") },
            CoreInfo { name: "lrps2".into(), path: PathBuf::from("/usr/lib/libretro/lrps2_libretro.so") },
            CoreInfo { name: "dolphin".into(), path: PathBuf::from("/usr/lib/libretro/dolphin_libretro.so") },
            CoreInfo { name: "flycast".into(), path: PathBuf::from("/usr/lib/libretro/flycast_libretro.so") },
            CoreInfo { name: "mupen64plus_next".into(), path: PathBuf::from("/usr/lib/libretro/mupen64plus_next_libretro.so") },
        ];
        let empty = HashMap::new();
        assert_eq!(
            select_core_for_rom(Path::new("/roms/ps2/Metal Gear Solid 2.iso"), &cores, None, &empty).unwrap().name,
            "lrps2"
        );
        assert_eq!(
            select_core_for_rom(Path::new("/roms/ps2/Silent Hill 2.chd"), &cores, None, &empty).unwrap().name,
            "lrps2"
        );
        assert_eq!(
            select_core_for_rom(Path::new("/roms/ps1/Symphony.chd"), &cores, None, &empty).unwrap().name,
            "mednafen_psx_hw"
        );
        assert_eq!(
            select_core_for_rom(Path::new("/roms/gamecube/Melee.iso"), &cores, None, &empty).unwrap().name,
            "dolphin"
        );
        assert_eq!(
            select_core_for_rom(Path::new("/roms/dreamcast/Crazy Taxi.chd"), &cores, None, &empty).unwrap().name,
            "flycast"
        );
        assert_eq!(
            select_core_for_rom(Path::new("/roms/Mario64.z64"), &cores, None, &empty).unwrap().name,
            "mupen64plus_next"
        );
        assert_eq!(console_label_for_path(Path::new("/roms/ps2/MGS2.iso"), "iso"), "PS2");

        // CoreOptionStore validates CRT defaults against allowed values and honors retro.json overrides
        let mut overrides = HashMap::new();
        overrides.insert("pcsx2_bios".into(), "scph39001.bin".into());
        let mut store = CoreOptionStore::new(overrides);
        store.register_option(
            "pcsx2_renderer",
            "Auto",
            &["Auto".into(), "OpenGL".into(), "Vulkan".into(), "Software".into()],
        );
        store.register_option(
            "pcsx2_bios",
            "default.bin",
            &["default.bin".into(), "scph39001.bin".into()],
        );
        store.register_option(
            "pcsx2_aspect_ratio",
            "4:3",
            &["4:3".into(), "16:9".into()],
        );
        let get_str = |k: &str| {
            let p = store.get_ptr(k).expect("key should exist");
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        };
        assert_eq!(get_str("pcsx2_renderer"), "OpenGL");
        assert_eq!(get_str("pcsx2_bios"), "scph39001.bin");
        assert_eq!(get_str("pcsx2_aspect_ratio"), "4:3");

        // DualShock 2 button bits: L2/R2/L3/R3 live cleanly in bits 12..15, Guide at bit 16
        assert_eq!(BTN_L2, 1 << 12);
        assert_eq!(BTN_R2, 1 << 13);
        assert_eq!(BTN_L3, 1 << 14);
        assert_eq!(BTN_R3, 1 << 15);
        assert_eq!(BTN_GUIDE, 1 << 16);
        assert_eq!(BTN_GUIDE & 0xFFFF, 0);
    }

    #[test]
    fn mesen_nes_core_boots_synthetic_rom_without_crashing() {
        let cores = discover_cores("");
        let Some(mesen) = cores.iter().find(|c| c.name.eq_ignore_ascii_case("mesen")) else {
            return; // skip cleanly on machines without mesen_libretro installed
        };
        let rom_path = std::env::temp_dir().join(format!("victr_mesen_smoke_{}.nes", std::process::id()));
        // Minimal valid iNES 1.0 NROM-128 ROM: 16B header + 16KB PRG (JMP $8000 loop) + 8KB CHR.
        let mut rom = Vec::with_capacity(16 + 16384 + 8192);
        rom.extend_from_slice(b"NES\x1a\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        let mut prg = vec![0u8; 16384];
        prg[0..3].copy_from_slice(&[0x4C, 0x00, 0x80]); // JMP $8000
        prg[0x3FFC..0x3FFE].copy_from_slice(&[0x00, 0x80]); // Reset vector -> $8000
        rom.extend_from_slice(&prg);
        rom.extend_from_slice(&vec![0u8; 8192]);
        std::fs::write(&rom_path, &rom).unwrap();

        let player = RetroPlayer::start(
            mesen.path.clone(),
            rom_path.clone(),
            None,
            String::new(),
            HashMap::new(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got_frame = false;
        while Instant::now() < deadline {
            let sh = player.shared.lock().unwrap();
            if sh.frame_no > 0 {
                let f = sh.frame.as_ref().unwrap();
                assert_eq!((f.0, f.1), (256, 240));
                got_frame = true;
                break;
            }
            if !sh.running {
                panic!("Mesen stopped unexpectedly: {}", sh.status);
            }
            drop(sh);
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(player);
        let _ = std::fs::remove_file(&rom_path);
        assert!(got_frame, "Mesen should produce a 256x240 video frame");
    }

    #[test]
    fn dedup_rom_paths_removes_overlapping_dirs_and_zip_siblings() {
        let root = std::env::temp_dir().join(format!("victr_rom_dedup_{}", std::process::id()));
        let nes = root.join("NES");
        let _ = std::fs::create_dir_all(&nes);
        let dr_nes = nes.join("Dr. Mario.nes");
        let dr_zip = nes.join("Dr. Mario.zip");
        let mm_zip = nes.join("Mega Man 2.zip");
        std::fs::write(&dr_nes, b"nes").unwrap();
        std::fs::write(&dr_zip, b"zip").unwrap();
        std::fs::write(&mm_zip, b"zip").unwrap();

        let mut scanned = Vec::new();
        scan_roms_recursive(&nes, 0, &mut scanned);
        scan_roms_recursive(&root, 0, &mut scanned);
        let deduped = dedup_rom_paths(scanned);

        let names: Vec<String> = deduped
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(names, vec!["Dr. Mario.nes", "Mega Man 2.zip"]);
    }
}
