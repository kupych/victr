//! Automatic first-run and 1-click installer for the `libmpv` video engine.
//!
//! When ViCTR Desktop launches on macOS or Windows without `libmpv` installed,
//! this module fetches a self-contained `libmpv` runtime into `<config_dir>/lib/`
//! (which survives ViCTR self-updates and requires no admin rights):
//! 1. Preferred: ViCTR's own GitHub Release bundle (`victr-libmpv-<platform>`)
//!    with SHA-256 verification against `SHA256SUMS.txt`.
//! 2. macOS fallback: `brew install mpv` if Homebrew is already present.
//! 3. Windows fallback: latest `libmpv-2.dll` from `shinchiro/mpv-winbuild-cmake`.

use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

use crate::mpv;
use crate::updater;

const VICTR_RELEASES_API: &str = "https://api.github.com/repos/kupych/victr/releases?per_page=6";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const SHINCHIRO_LATEST_API: &str = "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest";

/// Returns the expected `victr-libmpv-*` GitHub Release asset filename for `(os, arch)`.
pub fn libmpv_asset_name_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("victr-libmpv-macos-arm64.tar.gz"),
        ("macos", "x86_64") => Some("victr-libmpv-macos-x86_64.tar.gz"),
        ("windows", "x86_64") => Some("victr-libmpv-windows-x86_64.zip"),
        _ => None,
    }
}

/// Returns true on platforms where ViCTR can automatically pull down `libmpv` on first run.
pub fn supports_auto_install() -> bool {
    libmpv_asset_name_for(std::env::consts::OS, std::env::consts::ARCH).is_some()
}

/// Actionable manual install hint for the current OS when automatic installation isn't used or fails.
pub fn manual_install_hint() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Install with Homebrew (`brew install mpv`) or click Install Video Engine in System Check."
    }
    #[cfg(target_os = "windows")]
    {
        "Click Install Video Engine in System Check, or drop `libmpv-2.dll` next to victr.exe."
    }
    #[cfg(target_os = "linux")]
    {
        "Install libmpv via your package manager: `sudo pacman -S mpv`, `sudo apt install libmpv2`, or `sudo dnf install mpv-libs`."
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        "Install mpv / libmpv for your platform to enable video playback."
    }
}

#[derive(Clone, Debug)]
pub enum BootstrapState {
    Idle,
    Checking,
    Downloading { source: String },
    Installing { detail: String },
    Installed { detail: String },
    Error(String),
}

enum BootstrapEvent {
    Downloading { source: String, total: u64 },
    Installing { detail: String },
    Done(Result<String, String>),
}

pub struct MpvBootstrap {
    pub state: BootstrapState,
    pub download_done: Arc<AtomicU64>,
    pub download_total: Arc<AtomicU64>,
    tx: Sender<BootstrapEvent>,
    rx: Receiver<BootstrapEvent>,
    pub auto_attempted: bool,
    card_frame_no: u64,
}

impl MpvBootstrap {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            state: BootstrapState::Idle,
            download_done: Arc::new(AtomicU64::new(0)),
            download_total: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            auto_attempted: false,
            card_frame_no: 0,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.state,
            BootstrapState::Checking | BootstrapState::Downloading { .. } | BootstrapState::Installing { .. }
        )
    }

    /// Starts downloading/installing `libmpv` on a background thread.
    pub fn start_install(&mut self, auto_triggered: bool) {
        if self.is_busy() {
            return;
        }
        if auto_triggered {
            if self.auto_attempted {
                return;
            }
            self.auto_attempted = true;
        }
        self.download_done.store(0, Ordering::Relaxed);
        self.download_total.store(0, Ordering::Relaxed);
        self.state = BootstrapState::Checking;
        let tx = self.tx.clone();
        let done_ctr = self.download_done.clone();
        let total_ctr = self.download_total.clone();
        std::thread::spawn(move || {
            let res = run_bootstrap(&done_ctr, &total_ctr, &tx);
            let _ = tx.send(BootstrapEvent::Done(res));
        });
    }

    /// Polls background installer progress. Returns `Some(Ok(detail))` once when `libmpv` finishes
    /// installing, or `Some(Err(err))` once if installation fails.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        let mut finished = None;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BootstrapEvent::Downloading { source, total } => {
                    self.download_done.store(0, Ordering::Relaxed);
                    self.download_total.store(total, Ordering::Relaxed);
                    self.state = BootstrapState::Downloading { source };
                }
                BootstrapEvent::Installing { detail } => {
                    self.state = BootstrapState::Installing { detail };
                }
                BootstrapEvent::Done(Ok(detail)) => {
                    self.state = BootstrapState::Installed { detail: detail.clone() };
                    finished = Some(Ok(detail));
                }
                BootstrapEvent::Done(Err(e)) => {
                    self.state = BootstrapState::Error(e.clone());
                    finished = Some(Err(e));
                }
            }
        }
        finished
    }

    pub fn progress_fraction(&self) -> Option<(u64, u64)> {
        if matches!(self.state, BootstrapState::Downloading { .. }) {
            Some((
                self.download_done.load(Ordering::Relaxed),
                self.download_total.load(Ordering::Relaxed),
            ))
        } else {
            None
        }
    }

    /// Renders a 640×480 SMPTE color-bars broadcast standby test card with a live
    /// installation message and progress bar for display directly through the CRT pipeline.
    pub fn render_install_card(&mut self, anim_t: f32) -> (u64, Arc<(usize, usize, Vec<u8>)>) {
        let (stage_line, frac, detail_line) = match &self.state {
            BootstrapState::Checking => (
                "LOCATING VIDEO ENGINE PACKAGE...".to_string(),
                None,
                "CONTACTING RELEASE SERVER".to_string(),
            ),
            BootstrapState::Downloading { source } => {
                let done = self.download_done.load(Ordering::Relaxed);
                let total = self.download_total.load(Ordering::Relaxed);
                let frac = if total > 0 {
                    Some((done as f32 / total as f32).clamp(0.0, 1.0))
                } else {
                    None
                };
                let pct = frac.map(|f| format!("{:3.0}%  ", f * 100.0)).unwrap_or_default();
                let mb = if total > 0 {
                    format!(
                        "{pct}{:.1} / {:.1} MB",
                        done as f64 / 1_048_576.0,
                        total as f64 / 1_048_576.0
                    )
                } else {
                    format!("{:.1} MB DOWNLOADED", done as f64 / 1_048_576.0)
                };
                let short_src: String = source.chars().take(42).collect();
                (format!("DOWNLOADING: {}", short_src.to_ascii_uppercase()), frac, mb)
            }
            BootstrapState::Installing { detail } => {
                let short: String = detail.chars().take(44).collect();
                (
                    short.to_ascii_uppercase(),
                    None,
                    "UNPACKING & VERIFYING RUNTIME".to_string(),
                )
            }
            _ => (
                "PREPARING VIDEO ENGINE...".to_string(),
                None,
                "PLEASE WAIT".to_string(),
            ),
        };
        let rgba = build_smpte_standby_rgba(&stage_line, &detail_line, frac, anim_t);
        self.card_frame_no = self.card_frame_no.wrapping_add(1);
        let id = 0x5000_0000_0000_0000 | self.card_frame_no;
        (id, Arc::new((640, 480, rgba)))
    }
}

fn draw_centered(
    canvas: &mut victr_core::osd::Canvas,
    y: i32,
    text: &str,
    sx: i32,
    sy: i32,
    fg: [u8; 4],
    shadow: Option<[u8; 4]>,
) {
    let w = text.chars().count() as i32 * 8 * sx;
    let x = ((canvas.w as i32 - w) / 2).max(16);
    canvas.draw_text(x, y, text, sx, sy, fg, shadow);
}

fn build_smpte_standby_rgba(stage: &str, detail: &str, frac: Option<f32>, anim_t: f32) -> Vec<u8> {
    const W: usize = 640;
    const H: usize = 480;
    let mut canvas = victr_core::osd::Canvas::new(W, H);

    // 1. Authentic SMPTE-1978 75% vertical color bars (top 67%: y = 0..320)
    const TOP_BARS: [[u8; 4]; 7] = [
        [191, 191, 191, 255], // 75% White
        [191, 191, 0, 255],   // Yellow
        [0, 191, 191, 255],   // Cyan
        [0, 191, 0, 255],     // Green
        [191, 0, 191, 255],   // Magenta
        [191, 0, 0, 255],     // Red
        [0, 0, 191, 255],     // Blue
    ];
    // Reverse blue/magenta/cyan castellations (y = 320..360)
    const MID_BARS: [[u8; 4]; 7] = [
        [0, 0, 191, 255],     // Blue
        [16, 16, 16, 255],    // Black
        [191, 0, 191, 255],   // Magenta
        [16, 16, 16, 255],    // Black
        [0, 191, 191, 255],   // Cyan
        [16, 16, 16, 255],    // Black
        [191, 191, 191, 255], // 75% White
    ];
    for i in 0..7 {
        let x0 = (i * W / 7) as i32;
        let x1 = ((i + 1) * W / 7) as i32;
        canvas.fill_rect(x0, 0, x1 - x0, 320, TOP_BARS[i]);
        canvas.fill_rect(x0, 320, x1 - x0, 40, MID_BARS[i]);
    }
    // Bottom SMPTE ramp + PLUGE (y = 360..480)
    let bot_w = W as i32;
    let b1 = bot_w * 5 / 28;
    let b2 = bot_w * 10 / 28;
    let b3 = bot_w * 15 / 28;
    let b4 = bot_w * 20 / 28;
    let p1 = bot_w * 21 / 28;
    let p2 = bot_w * 22 / 28;
    let p3 = bot_w * 23 / 28;
    canvas.fill_rect(0, 360, b1, 120, [0, 33, 76, 255]);        // -I
    canvas.fill_rect(b1, 360, b2 - b1, 120, [242, 242, 242, 255]); // 100% White
    canvas.fill_rect(b2, 360, b3 - b2, 120, [50, 0, 106, 255]);    // +Q
    canvas.fill_rect(b3, 360, b4 - b3, 120, [16, 16, 16, 255]);    // Black
    canvas.fill_rect(b4, 360, p1 - b4, 120, [8, 8, 8, 255]);       // Super-black
    canvas.fill_rect(p1, 360, p2 - p1, 120, [16, 16, 16, 255]);    // Black
    canvas.fill_rect(p2, 360, p3 - p2, 120, [29, 29, 29, 255]);    // +4% PLUGE
    canvas.fill_rect(p3, 360, bot_w - p3, 120, [16, 16, 16, 255]); // Black

    // 2. Centered 1990s cable-headend standby slate card (title-safe inset)
    let cx = 64;
    let cy = 128;
    let cw = 512;
    let ch = 224;
    // Drop shadow
    canvas.fill_rect(cx + 6, cy + 6, cw, ch, [6, 8, 14, 255]);
    // Dark broadcast slate background
    canvas.fill_rect(cx, cy, cw, ch, [14, 18, 30, 255]);
    canvas.stroke_rect(cx, cy, cw, ch, 3, [232, 236, 246, 255]);
    canvas.stroke_rect(cx + 6, cy + 6, cw - 12, ch - 12, 1, [88, 124, 178, 255]);

    // Top header band
    canvas.fill_rect(cx + 8, cy + 8, cw - 16, 44, [24, 46, 112, 255]);
    let shadow = Some([6, 8, 16, 255]);
    draw_centered(
        &mut canvas,
        cy + 22,
        "PLEASE STAND BY",
        2,
        2,
        [255, 222, 92, 255],
        shadow,
    );

    draw_centered(
        &mut canvas,
        cy + 68,
        "INSTALLING VIDEO ENGINE (LIBMPV)",
        1,
        2,
        [244, 248, 255, 255],
        shadow,
    );

    draw_centered(
        &mut canvas,
        cy + 96,
        stage,
        1,
        2,
        [152, 224, 255, 255],
        shadow,
    );

    // 3. Retro segmented broadcast progress bar
    let bx = cx + 36;
    let by = cy + 128;
    let bw = cw - 72;
    let bh = 26;
    canvas.fill_rect(bx, by, bw, bh, [8, 11, 20, 255]);
    canvas.stroke_rect(bx, by, bw, bh, 2, [196, 212, 238, 255]);

    let inner_x = bx + 4;
    let inner_y = by + 4;
    let inner_w = bw - 8;
    let inner_h = bh - 8;
    const SEGMENTS: i32 = 24;
    let seg_w = inner_w / SEGMENTS;
    if let Some(f) = frac {
        let filled = ((f * SEGMENTS as f32).round() as i32).clamp(0, SEGMENTS);
        for s in 0..filled {
            let sx = inner_x + s * seg_w;
            let col = if s < SEGMENTS * 2 / 3 {
                [64, 226, 164, 255]
            } else {
                [96, 236, 255, 255]
            };
            canvas.fill_rect(sx + 1, inner_y, (seg_w - 3).max(2), inner_h, col);
        }
    } else {
        // Indeterminate smooth broadcast scanner pulse
        let phase = (anim_t * 1.15).fract();
        let center = (phase * (SEGMENTS + 6) as f32) - 3.0;
        for s in 0..SEGMENTS {
            let dist = (s as f32 - center).abs();
            if dist < 3.2 {
                let col = if dist < 1.2 {
                    [255, 224, 96, 255]
                } else {
                    [92, 188, 248, 255]
                };
                let sx = inner_x + s * seg_w;
                canvas.fill_rect(sx + 1, inner_y, (seg_w - 3).max(2), inner_h, col);
            }
        }
    }

    draw_centered(
        &mut canvas,
        cy + 164,
        detail,
        1,
        2,
        [226, 234, 246, 255],
        shadow,
    );
    draw_centered(
        &mut canvas,
        cy + 192,
        "VIDEO WILL START AUTOMATICALLY WHEN READY",
        1,
        2,
        [176, 190, 212, 255],
        shadow,
    );

    canvas.rgba
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseAssetMatch {
    tag: String,
    name: String,
    url: String,
    size: u64,
    checksums_url: Option<String>,
}

fn find_victr_libmpv_asset(releases_json: &serde_json::Value, want_name: &str) -> Option<ReleaseAssetMatch> {
    let releases = releases_json.as_array()?;
    let want_low = want_name.to_ascii_lowercase();
    for rel in releases {
        if rel.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = rel.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) else { continue };
        let mut checksums_url = None;
        let mut matched: Option<(String, String, u64)> = None;
        for a in assets {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = a.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("");
            let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if name.eq_ignore_ascii_case("SHA256SUMS.txt") && !url.is_empty() {
                checksums_url = Some(url.to_string());
            } else if name.to_ascii_lowercase() == want_low && !url.is_empty() {
                matched = Some((name.to_string(), url.to_string(), size));
            }
        }
        if let Some((name, url, size)) = matched {
            return Some(ReleaseAssetMatch {
                tag,
                name,
                url,
                size,
                checksums_url,
            });
        }
    }
    None
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn pick_shinchiro_dev_asset(release_json: &serde_json::Value) -> Option<(String, String, u64)> {
    let assets = release_json.get("assets")?.as_array()?;
    let mut fallback: Option<(String, String, u64)> = None;
    for a in assets {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = a.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("");
        let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let low = name.to_ascii_lowercase();
        if low.starts_with("mpv-dev-x86_64-") && low.ends_with(".7z") && !url.is_empty() {
            if !low.contains("v3") {
                return Some((name.to_string(), url.to_string(), size));
            }
            if fallback.is_none() {
                fallback = Some((name.to_string(), url.to_string(), size));
            }
        }
    }
    fallback
}

fn download_bytes(
    url: &str,
    expected_size: u64,
    done_ctr: &Arc<AtomicU64>,
    total_ctr: &Arc<AtomicU64>,
) -> Result<Vec<u8>, String> {
    let resp = updater::http_agent(180)
        .get(url)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;
    if let Some(cl) = resp.header("Content-Length").and_then(|s| s.parse::<u64>().ok()) {
        total_ctr.store(cl, Ordering::Relaxed);
    } else if expected_size > 0 {
        total_ctr.store(expected_size, Ordering::Relaxed);
    }
    let mut reader = resp.into_reader();
    let mut buf = Vec::with_capacity(expected_size.min(96 * 1024 * 1024) as usize);
    let mut chunk = [0u8; 32 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        done_ctr.store(buf.len() as u64, Ordering::Relaxed);
        if buf.len() > 256 * 1024 * 1024 {
            return Err("libmpv bundle exceeded 256 MiB safety limit.".into());
        }
    }
    if buf.len() < 4096 {
        return Err("Downloaded libmpv archive was empty or truncated.".into());
    }
    Ok(buf)
}

fn run_bootstrap(
    done_ctr: &Arc<AtomicU64>,
    total_ctr: &Arc<AtomicU64>,
    tx: &Sender<BootstrapEvent>,
) -> Result<String, String> {
    if mpv::has_libmpv() {
        return Ok("libmpv is already installed.".into());
    }
    let Some(asset_name) = libmpv_asset_name_for(std::env::consts::OS, std::env::consts::ARCH) else {
        return Err(manual_install_hint().into());
    };
    let lib_dir = mpv::managed_lib_dir()
        .ok_or_else(|| "Couldn't locate ViCTR config folder for runtime libraries.".to_string())?;

    let mut errors: Vec<String> = Vec::new();

    // 1. Preferred: self-contained ViCTR GitHub Release libmpv bundle (zero Homebrew / 7-Zip needed)
    match install_from_victr_release(asset_name, &lib_dir, done_ctr, total_ctr, tx) {
        Ok(msg) => return Ok(msg),
        Err(e) => errors.push(e),
    }

    // 2. macOS fallback: if Homebrew is installed locally, install `mpv` (provides libmpv.2.dylib + mpv CLI)
    #[cfg(target_os = "macos")]
    {
        match install_via_homebrew(tx) {
            Ok(msg) => return Ok(msg),
            Err(e) => errors.push(e),
        }
    }

    // 3. Windows fallback: pull `libmpv-2.dll` directly from shinchiro/mpv-winbuild-cmake
    #[cfg(target_os = "windows")]
    {
        match install_from_shinchiro(&lib_dir, done_ctr, total_ctr, tx) {
            Ok(msg) => return Ok(msg),
            Err(e) => errors.push(e),
        }
    }

    let detail = errors.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" | ");
    Err(format!("{detail}. {}", manual_install_hint()))
}

fn install_from_victr_release(
    asset_name: &str,
    lib_dir: &Path,
    done_ctr: &Arc<AtomicU64>,
    total_ctr: &Arc<AtomicU64>,
    tx: &Sender<BootstrapEvent>,
) -> Result<String, String> {
    let resp = updater::http_agent(15)
        .get(VICTR_RELEASES_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Couldn't query ViCTR releases: {e}"))?;
    let json: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("Invalid ViCTR release JSON: {e}"))?;
    let m = find_victr_libmpv_asset(&json, asset_name)
        .ok_or_else(|| format!("No `{asset_name}` runtime bundle published on ViCTR Releases yet"))?;

    let _ = tx.send(BootstrapEvent::Downloading {
        source: format!("ViCTR {} ({})", m.tag, m.name),
        total: m.size,
    });
    let bytes = download_bytes(&m.url, m.size, done_ctr, total_ctr)?;

    let _ = tx.send(BootstrapEvent::Installing {
        detail: "Verifying & extracting libmpv…".into(),
    });

    if let Some(ref sums_url) = m.checksums_url {
        if let Ok(resp) = updater::http_agent(15).get(sums_url).call() {
            if let Ok(sums_txt) = resp.into_string() {
                if let Some(expected) = updater::parse_sha256sums(&sums_txt, &m.name) {
                    let actual = updater::sha256_hex(&bytes);
                    if !actual.eq_ignore_ascii_case(&expected) {
                        return Err(format!(
                            "SHA-256 mismatch for {} (expected {}, got {})",
                            m.name,
                            &expected[..12.min(expected.len())],
                            &actual[..12]
                        ));
                    }
                }
            }
        }
    }

    let work_dir = std::env::temp_dir().join(format!("victr-libmpv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("Couldn't create temp dir: {e}"))?;
    let archive_path = work_dir.join(&m.name);
    std::fs::write(&archive_path, &bytes).map_err(|e| format!("Couldn't write temp archive: {e}"))?;

    let res = (|| -> Result<String, String> {
        let extract_dir = work_dir.join("extracted");
        std::fs::create_dir_all(&extract_dir).map_err(|e| format!("Couldn't create extract dir: {e}"))?;
        updater::extract_archive(&archive_path, &extract_dir)?;
        let count = install_extracted_libs(&extract_dir, lib_dir)?;
        if count == 0 {
            return Err("Runtime bundle contained no shared libraries.".into());
        }
        prepare_installed_libs(lib_dir);
        if !mpv::has_libmpv() {
            return Err(format!(
                "Extracted {count} library file(s) to {}, but the OS loader could not open libmpv.",
                lib_dir.display()
            ));
        }
        Ok(format!("Installed libmpv ({count} file{}) into {}", if count == 1 { "" } else { "s" }, lib_dir.display()))
    })();

    let _ = std::fs::remove_dir_all(&work_dir);
    res
}

#[cfg(target_os = "macos")]
fn install_via_homebrew(tx: &Sender<BootstrapEvent>) -> Result<String, String> {
    let brew = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew", "brew"]
        .into_iter()
        .find(|b| {
            if b.starts_with('/') {
                Path::new(b).is_file()
            } else {
                Command::new(b)
                    .arg("--version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            }
        })
        .ok_or_else(|| "Homebrew not found".to_string())?;

    let _ = tx.send(BootstrapEvent::Installing {
        detail: "Installing mpv via Homebrew (this may take a minute)…".into(),
    });
    let out = Command::new(brew)
        .args(["install", "mpv"])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to run `{brew} install mpv`: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("brew install failed");
        return Err(format!("Homebrew install failed: {}", tail.trim()));
    }
    if mpv::has_libmpv() {
        Ok("Installed mpv & libmpv via Homebrew.".into())
    } else {
        Err("Homebrew finished, but libmpv.2.dylib still could not be loaded".into())
    }
}

#[cfg(target_os = "windows")]
fn install_from_shinchiro(
    lib_dir: &Path,
    done_ctr: &Arc<AtomicU64>,
    total_ctr: &Arc<AtomicU64>,
    tx: &Sender<BootstrapEvent>,
) -> Result<String, String> {
    let resp = updater::http_agent(15)
        .get(SHINCHIRO_LATEST_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Couldn't query mpv-winbuild-cmake: {e}"))?;
    let json: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("Invalid mpv-winbuild-cmake JSON: {e}"))?;
    let (name, url, size) = pick_shinchiro_dev_asset(&json)
        .ok_or_else(|| "No Windows x86_64 libmpv archive found in latest mpv-winbuild-cmake release".to_string())?;

    let _ = tx.send(BootstrapEvent::Downloading {
        source: format!("mpv-winbuild-cmake ({name})"),
        total: size,
    });
    let bytes = download_bytes(&url, size, done_ctr, total_ctr)?;

    let _ = tx.send(BootstrapEvent::Installing {
        detail: "Extracting libmpv-2.dll…".into(),
    });
    let work_dir = std::env::temp_dir().join(format!("victr-libmpv-win-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("Couldn't create temp dir: {e}"))?;
    let archive_path = work_dir.join(&name);
    std::fs::write(&archive_path, &bytes).map_err(|e| format!("Couldn't write temp archive: {e}"))?;

    let res = (|| -> Result<String, String> {
        let extract_dir = work_dir.join("extracted");
        std::fs::create_dir_all(&extract_dir).map_err(|e| format!("Couldn't create extract dir: {e}"))?;
        extract_7z_windows(&archive_path, &extract_dir)?;
        let count = install_extracted_libs(&extract_dir, lib_dir)?;
        if count == 0 {
            return Err("Extracted archive did not contain libmpv-2.dll".into());
        }
        if !mpv::has_libmpv() {
            return Err(format!("Installed libmpv-2.dll to {}, but LoadLibrary failed", lib_dir.display()));
        }
        Ok(format!("Installed libmpv-2.dll into {}", lib_dir.display()))
    })();

    let _ = std::fs::remove_dir_all(&work_dir);
    res
}

#[cfg(target_os = "windows")]
fn extract_7z_windows(archive_path: &Path, dst_dir: &Path) -> Result<(), String> {
    // Windows 11 23H2+ built-in bsdtar supports `.7z` natively.
    if let Ok(st) = Command::new("tar")
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(dst_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        if st.success() {
            return Ok(());
        }
    }
    for bin in ["7z", r"C:\Program Files\7-Zip\7z.exe", r"C:\Program Files (x86)\7-Zip\7z.exe"] {
        if let Ok(st) = Command::new(bin)
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", dst_dir.display()))
            .arg(archive_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if st.success() {
                return Ok(());
            }
        }
    }
    Err("Windows could not extract .7z archive (needs Windows 11 tar or 7-Zip)".into())
}

fn is_runtime_lib_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let low = name.to_ascii_lowercase();
    if cfg!(target_os = "macos") {
        low.ends_with(".dylib")
    } else if cfg!(target_os = "windows") {
        low.ends_with(".dll")
    } else {
        low.ends_with(".so") || low.contains(".so.")
    }
}

fn collect_runtime_libs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_runtime_libs(&p, out);
        } else if p.is_file() && is_runtime_lib_file(&p) {
            out.push(p);
        }
    }
}

fn install_extracted_libs(extract_dir: &Path, lib_dir: &Path) -> Result<usize, String> {
    let mut libs = Vec::new();
    collect_runtime_libs(extract_dir, &mut libs);
    if libs.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(lib_dir)
        .map_err(|e| format!("Couldn't create {}: {e}", lib_dir.display()))?;
    let mut count = 0usize;
    for src in libs {
        let Some(name) = src.file_name() else { continue };
        let dst = lib_dir.join(name);
        std::fs::copy(&src, &dst)
            .map_err(|e| format!("Couldn't install {}: {e}", dst.display()))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(target_os = "macos")]
fn prepare_installed_libs(lib_dir: &Path) {
    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(lib_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Ok(rd) = std::fs::read_dir(lib_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("dylib")) {
                let _ = Command::new("codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&p)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn prepare_installed_libs(_lib_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_supported_platform_assets() {
        assert_eq!(libmpv_asset_name_for("macos", "aarch64"), Some("victr-libmpv-macos-arm64.tar.gz"));
        assert_eq!(libmpv_asset_name_for("macos", "x86_64"), Some("victr-libmpv-macos-x86_64.tar.gz"));
        assert_eq!(libmpv_asset_name_for("windows", "x86_64"), Some("victr-libmpv-windows-x86_64.zip"));
        assert_eq!(libmpv_asset_name_for("linux", "x86_64"), None);
    }

    #[test]
    fn finds_libmpv_asset_across_recent_victr_releases() {
        let json = serde_json::json!([
            {
                "tag_name": "v0.5.2",
                "draft": false,
                "assets": [
                    { "name": "victr-v0.5.2-macos-arm64.tar.gz", "browser_download_url": "https://example/app.tar.gz", "size": 9000 }
                ]
            },
            {
                "tag_name": "v0.5.1",
                "draft": false,
                "assets": [
                    { "name": "SHA256SUMS.txt", "browser_download_url": "https://example/SHA256SUMS.txt", "size": 400 },
                    { "name": "victr-libmpv-macos-arm64.tar.gz", "browser_download_url": "https://example/libmpv.tar.gz", "size": 42000000 }
                ]
            }
        ]);
        let m = find_victr_libmpv_asset(&json, "victr-libmpv-macos-arm64.tar.gz").expect("should match older release");
        assert_eq!(m.tag, "v0.5.1");
        assert_eq!(m.url, "https://example/libmpv.tar.gz");
        assert_eq!(m.checksums_url.as_deref(), Some("https://example/SHA256SUMS.txt"));
    }

    #[test]
    fn picks_non_v3_shinchiro_dev_archive_first() {
        let json = serde_json::json!({
            "assets": [
                { "name": "mpv-dev-x86_64-v3-20260101.7z", "browser_download_url": "https://example/v3.7z", "size": 100 },
                { "name": "mpv-dev-x86_64-20260101.7z", "browser_download_url": "https://example/base.7z", "size": 200 }
            ]
        });
        let (name, url, size) = pick_shinchiro_dev_asset(&json).unwrap();
        assert_eq!(name, "mpv-dev-x86_64-20260101.7z");
        assert_eq!(url, "https://example/base.7z");
        assert_eq!(size, 200);
    }

    #[test]
    fn smpte_install_card_renders_640x480_with_progress() {
        let mut b = MpvBootstrap::new();
        b.state = BootstrapState::Downloading {
            source: "ViCTR v0.5.1".into(),
        };
        b.download_done.store(15 * 1_048_576, Ordering::Relaxed);
        b.download_total.store(30 * 1_048_576, Ordering::Relaxed);
        let (id1, img1) = b.render_install_card(0.25);
        let (id2, img2) = b.render_install_card(0.5);
        assert_ne!(id1, id2);
        assert_eq!((img1.0, img1.1, img1.2.len()), (640, 480, 640 * 480 * 4));
        assert_eq!((img2.0, img2.1, img2.2.len()), (640, 480, 640 * 480 * 4));
    }
}
