//! Lightweight environment & dependency checks so newcomers see immediately
//! what is ready (video, YouTube/streams, web channels, retro cores, audio)
//! instead of hitting silent failures.

use std::path::{Path, PathBuf};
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

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Standard user tool & version-manager directories (mise, uv, pipx, pyenv, asdf, bun, deno,
/// cargo, Homebrew, `~/.local/bin`) that GUI app launchers / `.desktop` entries often omit
/// from `PATH`.
fn extra_user_bin_dirs_for_home(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(unix)]
    {
        if let Some(h) = home {
            for rel in [
                ".local/bin",
                "bin",
                ".local/share/mise/shims",
                ".pyenv/shims",
                ".asdf/shims",
                ".bun/bin",
                ".deno/bin",
                ".cargo/bin",
                ".local/share/pipx/venvs/yt-dlp/bin",
            ] {
                let p = h.join(rel);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
            // Also probe mise Python installs directly (newest first) in case shims aren't enabled.
            let mise_py = h.join(".local/share/mise/installs/python");
            if let Ok(rd) = std::fs::read_dir(&mise_py) {
                let mut py_bins: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path().join("bin"))
                    .filter(|p| p.is_dir())
                    .collect();
                py_bins.sort();
                py_bins.reverse();
                dirs.extend(py_bins);
            }
        }
        #[cfg(target_os = "macos")]
        for sys_dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
            let p = PathBuf::from(sys_dir);
            if p.is_dir() {
                dirs.push(p);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let p = PathBuf::from("/usr/local/bin");
            if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(h) = home {
            for rel in [".local\\bin", "scoop\\shims"] {
                let p = h.join(rel);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            for rel in ["mise\\shims", "Programs\\yt-dlp"] {
                let p = base.join(rel);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Appends missing existing user tool / version-manager bin directories to `PATH` once at
/// startup (before spawning any threads) so GUI-launched ViCTR, `libmpv`'s `ytdl_hook`, and
/// `yt-dlp`'s JS runtimes (`node`/`bun`/`deno`) all resolve tools like `yt-dlp`.
pub fn ensure_user_tool_paths() {
    let home = user_home_dir();
    let extras = extra_user_bin_dirs_for_home(home.as_deref());
    if extras.is_empty() {
        return;
    }
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    let mut changed = false;
    for dir in extras {
        if !paths.iter().any(|p| p == &dir) {
            paths.push(dir);
            changed = true;
        }
    }
    if changed {
        if let Ok(joined) = std::env::join_paths(&paths) {
            // SAFETY: Called once at the start of `main()` before any worker threads are spawned.
            unsafe {
                std::env::set_var("PATH", joined);
            }
        }
    }
}

fn find_in_dirs(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for dir in dirs {
        for name in names {
            let p = dir.join(name);
            if is_executable_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// Locates a tool binary in `PATH` first, then falls back to common user/version-manager tool
/// directories (e.g. `~/.local/bin`, `~/.local/share/mise/shims`, `~/.pyenv/shims`, Homebrew).
pub fn find_binary(names: &[&str]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let path_dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        if let Some(found) = find_in_dirs(&path_dirs, names) {
            return Some(found);
        }
    }
    let home = user_home_dir();
    let extras = extra_user_bin_dirs_for_home(home.as_deref());
    find_in_dirs(&extras, names)
}

/// Finds `yt-dlp` on `PATH` or in common user/version-manager install locations (`mise`, `uv`,
/// `pipx`, `pyenv`, `asdf`, `~/.local/bin`, Homebrew, etc.).
pub fn find_yt_dlp() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        &["yt-dlp.exe", "yt-dlp"]
    } else {
        &["yt-dlp"]
    };
    find_binary(candidates)
}

fn find_first_in_path(names: &[&str]) -> Option<String> {
    find_binary(names).map(|p| {
        p.file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string_lossy().into_owned())
    })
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
        if let Some(bin) = find_yt_dlp()
            .map(|p| {
                p.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "yt-dlp".into())
            })
            .or_else(|| find_first_in_path(&["youtube-dl"]))
        {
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

    #[cfg(unix)]
    #[test]
    fn finds_yt_dlp_in_mise_shims_and_python_installs_and_skips_non_executable() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("victr_test_ytdlp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let shims = base.join(".local/share/mise/shims");
        let py_bin = base.join(".local/share/mise/installs/python/3.13.7/bin");
        std::fs::create_dir_all(&shims).unwrap();
        std::fs::create_dir_all(&py_bin).unwrap();

        // Non-executable file in shims must be skipped in favor of executable binary in python/bin.
        let bad_shim = shims.join("yt-dlp");
        std::fs::write(&bad_shim, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bad_shim, std::fs::Permissions::from_mode(0o644)).unwrap();

        let good_bin = py_bin.join("yt-dlp");
        std::fs::write(&good_bin, "#!/bin/sh\necho 2026.12\n").unwrap();
        std::fs::set_permissions(&good_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dirs = extra_user_bin_dirs_for_home(Some(&base));
        assert_eq!(find_in_dirs(&dirs, &["yt-dlp"]), Some(good_bin.clone()));

        // Once the shim is executable, shims take priority over versioned python install dirs.
        std::fs::set_permissions(&bad_shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_in_dirs(&dirs, &["yt-dlp"]), Some(bad_shim));

        let _ = std::fs::remove_dir_all(&base);
    }
}
