//! Lightweight environment & dependency checks so newcomers see immediately
//! what is ready (video, YouTube/streams, web channels, retro cores, audio)
//! instead of hitting silent failures.

use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CheckLevel {
    Ready,
    Optional,
    Missing,
}

#[derive(Clone, Debug)]
pub struct CheckItem {
    pub label: &'static str,
    pub level: CheckLevel,
    pub detail: String,
    pub hint: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct HardwareTelemetry {
    pub os_arch: String,
    pub cpu_cores: usize,
    pub ram_total_mb: Option<u64>,
    pub ram_avail_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub vram_unified: bool,
}

impl HardwareTelemetry {
    pub fn probe() -> Self {
        let cpu_cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let (ram_total_mb, ram_avail_mb) = probe_system_ram_mb();
        let (vram_total_mb, vram_unified) = probe_vram_mb(ram_total_mb);
        Self {
            os_arch: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
            cpu_cores,
            ram_total_mb,
            ram_avail_mb,
            vram_total_mb,
            vram_unified,
        }
    }

    pub fn format_mb(mb: u64) -> String {
        if mb >= 1024 {
            format!("{:.1} GB", mb as f64 / 1024.0)
        } else {
            format!("{mb} MB")
        }
    }

    pub fn ram_summary(&self) -> String {
        match (self.ram_avail_mb, self.ram_total_mb) {
            (Some(av), Some(tot)) => format!("{} free / {} RAM", Self::format_mb(av), Self::format_mb(tot)),
            (None, Some(tot)) => format!("{} RAM", Self::format_mb(tot)),
            _ => "RAM unknown".into(),
        }
    }

    pub fn vram_summary(&self) -> String {
        match (self.vram_total_mb, self.vram_unified) {
            (Some(v), true) => format!("{} unified", Self::format_mb(v)),
            (Some(v), false) => format!("{} VRAM", Self::format_mb(v)),
            (None, _) => "VRAM n/a".into(),
        }
    }
}

#[cfg(target_os = "linux")]
fn probe_system_ram_mb() -> (Option<u64>, Option<u64>) {
    let Ok(txt) = std::fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok());
        }
    }
    (total_kb.map(|k| k / 1024), avail_kb.map(|k| k / 1024))
}

#[cfg(target_os = "macos")]
fn probe_system_ram_mb() -> (Option<u64>, Option<u64>) {
    use std::ffi::{CString, c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }
    let key = CString::new("hw.memsize").unwrap();
    let mut bytes: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let ok = unsafe {
        sysctlbyname(
            key.as_ptr(),
            &mut bytes as *mut u64 as *mut c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 && bytes > 0 {
        (Some(bytes / (1024 * 1024)), None)
    } else {
        (None, None)
    }
}

#[cfg(target_os = "windows")]
fn probe_system_ram_mb() -> (Option<u64>, Option<u64>) {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut ms = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
        (
            Some(ms.ull_total_phys / (1024 * 1024)),
            Some(ms.ull_avail_phys / (1024 * 1024)),
        )
    } else {
        (None, None)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn probe_system_ram_mb() -> (Option<u64>, Option<u64>) {
    (None, None)
}

#[cfg(target_os = "linux")]
fn probe_vram_mb(_ram_total_mb: Option<u64>) -> (Option<u64>, bool) {
    // 1) AMD / Intel DRM sysfs (`mem_info_vram_total` in bytes)
    let mut best_mb: Option<u64> = None;
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let p = entry.path().join("device/mem_info_vram_total");
            if let Ok(s) = std::fs::read_to_string(p) {
                if let Ok(bytes) = s.trim().parse::<u64>() {
                    let mb = bytes / (1024 * 1024);
                    if mb > 64 {
                        best_mb = Some(best_mb.map_or(mb, |b| b.max(mb)));
                    }
                }
            }
        }
    }
    if best_mb.is_some() {
        return (best_mb, false);
    }
    // 2) NVIDIA proprietary driver via `nvidia-smi` (cached once at boot)
    if let Ok(out) = Command::new("nvidia-smi")
        .args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            for line in txt.lines() {
                if let Ok(mb) = line.trim().parse::<u64>() {
                    if mb > 64 {
                        best_mb = Some(best_mb.map_or(mb, |b| b.max(mb)));
                    }
                }
            }
        }
    }
    (best_mb, false)
}

#[cfg(target_os = "macos")]
fn probe_vram_mb(ram_total_mb: Option<u64>) -> (Option<u64>, bool) {
    // Apple Silicon shares unified memory between CPU & GPU.
    if cfg!(target_arch = "aarch64") {
        (ram_total_mb, true)
    } else {
        (None, false)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn probe_vram_mb(_ram_total_mb: Option<u64>) -> (Option<u64>, bool) {
    (None, false)
}

#[derive(Clone, Debug, Default)]
pub struct SystemCheck {
    pub items: Vec<CheckItem>,
    pub hw: HardwareTelemetry,
}

fn has_libmpv_library() -> Option<String> {
    let src = crate::mpv::loaded_lib_source()?;
    if let Some(dir) = crate::mpv::managed_lib_dir() {
        if src.starts_with(dir.to_string_lossy().as_ref()) {
            return Some("libmpv (ViCTR managed)".into());
        }
    }
    Some("libmpv".into())
}

fn find_first_in_path(names: &[&str]) -> Option<String> {
    for n in names {
        if crate::web_channel::which_in_path(n).is_some() {
            return Some((*n).to_string());
        }
        #[cfg(target_os = "macos")]
        {
            for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
                let p = Path::new(dir).join(n);
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

impl SystemCheck {
    pub fn run(retro_core_count: usize) -> Self {
        let mut items = Vec::with_capacity(6);

        // 1. Video playback (libmpv or mpv CLI)
        let libmpv = has_libmpv_library();
        let mpv_cli = find_first_in_path(&["mpv", "mpv.exe"]);
        if let Some(lib) = libmpv {
            items.push(CheckItem {
                label: "Video Playback",
                level: CheckLevel::Ready,
                detail: format!("Ready ({lib})"),
                hint: "",
            });
        } else if let Some(bin) = mpv_cli {
            items.push(CheckItem {
                label: "Video Playback",
                level: CheckLevel::Ready,
                detail: format!("Ready ({bin} CLI)"),
                hint: "Tip: installing libmpv gives smoother seeking and zero-lag playback.",
            });
        } else {
            items.push(CheckItem {
                label: "Video Playback",
                level: CheckLevel::Missing,
                detail: "mpv / libmpv not found".into(),
                hint: crate::mpv_bootstrap::manual_install_hint(),
            });
        }

        // 2. Online / YouTube streams (yt-dlp)
        if let Some(bin) = find_first_in_path(&["yt-dlp", "yt-dlp.exe", "youtube-dl"]) {
            items.push(CheckItem {
                label: "YouTube & Web Streams",
                level: CheckLevel::Ready,
                detail: format!("Ready ({bin})"),
                hint: "",
            });
        } else {
            items.push(CheckItem {
                label: "YouTube & Web Streams",
                level: CheckLevel::Optional,
                detail: "yt-dlp not found".into(),
                hint: "Install yt-dlp to tune YouTube Live channels and web video URLs (direct .m3u8 streams still work).",
            });
        }

        // 3. Interactive Web Channels (Chromium / Chrome)
        if let Some(browser) = crate::web_channel::find_chromium_binary() {
            let name = browser
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Chromium".into());
            items.push(CheckItem {
                label: "Web & Arcade Channels",
                level: CheckLevel::Ready,
                detail: format!("Ready ({name})"),
                hint: "",
            });
        } else {
            items.push(CheckItem {
                label: "Web & Arcade Channels",
                level: CheckLevel::Optional,
                detail: "Chromium / Chrome not found".into(),
                hint: "Install Chromium or Chrome for WeatherStar 4000+, PICO-8 BBS, and PuzzleScript channels.",
            });
        }

        // 4. Retro Game Console (libretro cores)
        if retro_core_count > 0 {
            items.push(CheckItem {
                label: "Retro Console (CH 03)",
                level: CheckLevel::Ready,
                detail: format!(
                    "{retro_core_count} core{} installed",
                    if retro_core_count == 1 { "" } else { "s" }
                ),
                hint: "",
            });
        } else {
            items.push(CheckItem {
                label: "Retro Console (CH 03)",
                level: CheckLevel::Optional,
                detail: "No libretro cores found".into(),
                hint: "Install RetroArch libretro cores (e.g. fceumm, snes9x, mgba, genesis_plus_gx) to play ROMs directly on CH 03.",
            });
        }

        // 5. Audio DSP output
        #[cfg(target_os = "linux")]
        let audio_bins: &[&str] = &["pw-cat", "pacat", "aplay", "mpv", "ffplay"];
        #[cfg(not(target_os = "linux"))]
        let audio_bins: &[&str] = &["mpv", "ffplay", "mpv.exe", "ffplay.exe"];
        if let Some(bin) = find_first_in_path(audio_bins) {
            items.push(CheckItem {
                label: "Analog TV Sound DSP",
                level: CheckLevel::Ready,
                detail: format!("Ready ({bin})"),
                hint: "",
            });
        } else {
            items.push(CheckItem {
                label: "Analog TV Sound DSP",
                level: CheckLevel::Optional,
                detail: "No audio sink CLI found".into(),
                hint: "Install PipeWire (pw-cat), PulseAudio (pacat), or ALSA (aplay) for simulated TV speaker/RF audio.",
            });
        }

        // 6. Window / Capture mirror (Linux Wayland)
        #[cfg(target_os = "linux")]
        {
            if find_first_in_path(&["wf-recorder"]).is_some() {
                items.push(CheckItem {
                    label: "Emulator / Screen Capture",
                    level: CheckLevel::Ready,
                    detail: "Ready (wf-recorder)".into(),
                    hint: "",
                });
            } else {
                items.push(CheckItem {
                    label: "Emulator / Screen Capture",
                    level: CheckLevel::Optional,
                    detail: "wf-recorder not found".into(),
                    hint: "Optional: install wf-recorder to mirror Dolphin, PCSX2, or monitors onto AV 1.",
                });
            }
        }

        Self {
            items,
            hw: HardwareTelemetry::probe(),
        }
    }

    pub fn summary_counts(&self) -> (usize, usize, usize) {
        let mut ready = 0;
        let mut opt = 0;
        let mut missing = 0;
        for it in &self.items {
            match it.level {
                CheckLevel::Ready => ready += 1,
                CheckLevel::Optional => opt += 1,
                CheckLevel::Missing => missing += 1,
            }
        }
        (ready, opt, missing)
    }
}

/// Opens a folder (or file) in the user's desktop file manager without blocking the UI.
pub fn open_path_in_file_manager(path: &Path) -> Result<(), String> {
    if !path.exists() {
        std::fs::create_dir_all(path).map_err(|e| format!("Couldn't create {}: {e}", path.display()))?;
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Couldn't open folder ({}): {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_check_populates_items_without_panicking() {
        let chk = SystemCheck::run(2);
        assert!(chk.items.len() >= 5);
        assert!(chk.items.iter().any(|i| i.label == "Retro Console (CH 03)" && i.level == CheckLevel::Ready));
        let (r, o, m) = chk.summary_counts();
        assert_eq!(r + o + m, chk.items.len());
        assert!(chk.hw.cpu_cores >= 1);
        #[cfg(target_os = "linux")]
        assert!(chk.hw.ram_total_mb.is_some_and(|m| m > 128));
    }
}
