//! Cross-platform in-app self-updater for ViCTR Desktop (GitHub Releases).
//!
//! Checks `https://api.github.com/repos/kupych/victr/releases/latest` on a background thread,
//! downloads the matching OS/architecture archive, verifies its SHA-256 digest against
//! `SHA256SUMS.txt` when present, extracts the updated binary, and atomically replaces the
//! running executable (including Windows `.old` rename swap and macOS ad-hoc `codesign`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::Duration;

const GITHUB_REPO: &str = "kupych/victr";
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/kupych/victr/releases/latest";
const RELEASES_PAGE_URL: &str = "https://github.com/kupych/victr/releases/latest";

/// Version string embedded at compile time. CI release builds pass `VICTR_RELEASE_TAG`
/// (e.g. `v0.5.1`); local builds fall back to `v<CARGO_PKG_VERSION>`.
pub fn current_version() -> &'static str {
    match option_env!("VICTR_RELEASE_TAG") {
        Some(tag) if !tag.is_empty() && (tag.starts_with('v') || tag.starts_with('V') || tag.as_bytes()[0].is_ascii_digit()) => tag,
        _ => concat!("v", env!("CARGO_PKG_VERSION")),
    }
}

/// Parses `"v0.5"`, `"v0.5.1"`, `"0.10.2-rc1"` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next().unwrap_or(s);
    let mut parts = core.split('.');
    let maj = parts.next()?.parse::<u32>().ok()?;
    let min = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let pat = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    Some((maj, min, pat))
}

pub fn is_newer(remote_tag: &str, local_tag: &str) -> bool {
    match (parse_semver(remote_tag), parse_semver(local_tag)) {
        (Some(r), Some(l)) => r > l,
        _ => false,
    }
}

pub fn platform_asset_suffix() -> Option<&'static str> {
    asset_suffix_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn asset_suffix_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("linux-x86_64.tar.gz"),
        ("macos", "aarch64") => Some("macos-arm64.tar.gz"),
        ("macos", "x86_64") => Some("macos-x86_64.tar.gz"),
        ("windows", "x86_64") => Some("windows-x86_64.zip"),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag: String,
    pub html_url: String,
    pub notes: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub checksums_url: Option<String>,
}

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate { latest: String },
    Available(ReleaseInfo),
    Downloading { tag: String },
    Installing { tag: String },
    Installed { tag: String, exe_path: PathBuf },
    Error(String),
}

enum UpdateEvent {
    CheckDone(Result<Option<ReleaseInfo>, String>, String),
    StageInstalling(String),
    InstallDone(Result<(String, PathBuf), String>),
}

pub struct UpdateManager {
    pub state: UpdateState,
    pub download_done: Arc<AtomicU64>,
    pub download_total: Arc<AtomicU64>,
    tx: Sender<UpdateEvent>,
    rx: Receiver<UpdateEvent>,
    pub notified_toast: bool,
}

impl UpdateManager {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            state: UpdateState::Idle,
            download_done: Arc::new(AtomicU64::new(0)),
            download_total: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            notified_toast: false,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Installing { .. }
        )
    }

    /// Triggers a non-blocking background check against GitHub Releases.
    pub fn check_now(&mut self, silent: bool) {
        if self.is_busy() {
            return;
        }
        if !silent {
            self.state = UpdateState::Checking;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = fetch_latest_release();
            match res {
                Ok((latest_tag, Some(info))) => {
                    if is_newer(&latest_tag, current_version()) {
                        let _ = tx.send(UpdateEvent::CheckDone(Ok(Some(info)), latest_tag));
                    } else {
                        let _ = tx.send(UpdateEvent::CheckDone(Ok(None), latest_tag));
                    }
                }
                Ok((latest_tag, None)) => {
                    if silent {
                        let _ = tx.send(UpdateEvent::CheckDone(Ok(None), latest_tag));
                    } else {
                        let _ = tx.send(UpdateEvent::CheckDone(
                            Err(format!(
                                "Release {latest_tag} has no prebuilt archive for {}/{}.",
                                std::env::consts::OS,
                                std::env::consts::ARCH
                            )),
                            latest_tag,
                        ));
                    }
                }
                Err(e) => {
                    if silent {
                        // Silent startup checks fail quietly when offline
                        let _ = tx.send(UpdateEvent::CheckDone(Ok(None), String::new()));
                    } else {
                        let _ = tx.send(UpdateEvent::CheckDone(Err(e), String::new()));
                    }
                }
            }
        });
    }

    /// Downloads, verifies SHA-256, extracts, and atomically installs `info` in the background.
    pub fn start_install(&mut self, info: ReleaseInfo) {
        if self.is_busy() {
            return;
        }
        let tag = info.tag.clone();
        self.download_done.store(0, Ordering::Relaxed);
        self.download_total.store(info.asset_size, Ordering::Relaxed);
        self.state = UpdateState::Downloading { tag: tag.clone() };
        let tx = self.tx.clone();
        let done_ctr = self.download_done.clone();
        let total_ctr = self.download_total.clone();
        std::thread::spawn(move || {
            let res = download_and_install(&info, &done_ctr, &total_ctr, &tx);
            let _ = tx.send(UpdateEvent::InstallDone(res.map(|p| (tag, p))));
        });
    }

    /// Polls completed background update events. Returns `Some(new_tag)` once when a newer version is first discovered.
    pub fn poll(&mut self) -> Option<String> {
        let mut newly_found = None;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                UpdateEvent::CheckDone(Ok(Some(info)), _) => {
                    let tag = info.tag.clone();
                    self.state = UpdateState::Available(info);
                    if !self.notified_toast {
                        self.notified_toast = true;
                        newly_found = Some(tag);
                    }
                }
                UpdateEvent::CheckDone(Ok(None), latest) => {
                    if !latest.is_empty() {
                        self.state = UpdateState::UpToDate { latest };
                    } else if matches!(self.state, UpdateState::Checking) {
                        self.state = UpdateState::Idle;
                    }
                }
                UpdateEvent::CheckDone(Err(e), _) => {
                    self.state = UpdateState::Error(e);
                }
                UpdateEvent::StageInstalling(tag) => {
                    self.state = UpdateState::Installing { tag };
                }
                UpdateEvent::InstallDone(Ok((tag, exe_path))) => {
                    self.state = UpdateState::Installed { tag, exe_path };
                }
                UpdateEvent::InstallDone(Err(e)) => {
                    self.state = UpdateState::Error(e);
                }
            }
        }
        newly_found
    }

    pub fn progress_fraction(&self) -> Option<(u64, u64)> {
        if matches!(self.state, UpdateState::Downloading { .. }) {
            let d = self.download_done.load(Ordering::Relaxed);
            let t = self.download_total.load(Ordering::Relaxed);
            Some((d, t))
        } else {
            None
        }
    }
}

/// Removes any leftover `.old` / `.update.tmp` sibling files from a prior self-update.
pub fn cleanup_old_exe() {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let old = old_backup_path(&exe);
    if old.exists() {
        let _ = std::fs::remove_file(&old);
    }
    let staged = staged_temp_path(&exe);
    if staged.exists() {
        let _ = std::fs::remove_file(&staged);
    }
}

/// If `exe_path` resides inside a macOS `.app` bundle (`.../ViCTR.app/Contents/MacOS/victr`),
/// returns the outer `.../ViCTR.app` directory.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn app_bundle_root(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let ext = app_dir.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("app") {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

/// Refreshes a macOS `.app` bundle's Info.plist version and ad-hoc code signature
/// after in-place replacement of `Contents/MacOS/victr`.
#[cfg(target_os = "macos")]
fn refresh_macos_app_bundle(app_bundle: &Path, tag: &str) {
    let short_ver = tag.trim().trim_start_matches(['v', 'V']);
    if short_ver.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
        let plist = app_bundle.join("Contents").join("Info.plist");
        if plist.is_file() {
            for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
                let _ = Command::new("/usr/libexec/PlistBuddy")
                    .args(["-c", &format!("Set :{key} {short_ver}")])
                    .arg(&plist)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(app_bundle)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(app_bundle)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Spawns the newly installed executable detached so the current process can exit cleanly.
pub fn relaunch(exe_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let Some(app_bundle) = app_bundle_root(exe_path) {
        if Command::new("open")
            .arg("-n")
            .arg(&app_bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Command::new(exe_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Updated binary saved, but relaunch failed ({e}). Please reopen ViCTR manually."))
}

fn old_backup_path(exe: &Path) -> PathBuf {
    let mut name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "victr".into());
    name.push_str(".old");
    exe.with_file_name(name)
}

fn staged_temp_path(exe: &Path) -> PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "victr".into());
    exe.with_file_name(format!(".{name}.update.tmp"))
}

pub(crate) fn http_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(&format!("ViCTR/{} (+https://github.com/{})", current_version(), GITHUB_REPO))
        .build()
}

pub(crate) fn is_app_release_asset(name: &str, suffix: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with("victr-libmpv-") && lower.ends_with(suffix)
}

fn fetch_latest_release() -> Result<(String, Option<ReleaseInfo>), String> {
    let resp = http_agent(12)
        .get(LATEST_RELEASE_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Update check failed: {e}"))?;
    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;

    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Latest release has no tag_name.".to_string())?
        .to_string();
    let html_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();
    let notes = val
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let Some(suffix) = platform_asset_suffix() else {
        return Ok((tag, None));
    };
    let Some(assets) = val.get("assets").and_then(|v| v.as_array()) else {
        return Ok((tag, None));
    };

    let mut checksums_url = None;
    let mut matched: Option<(String, String, u64)> = None;
    for a in assets {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = a.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("");
        let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if name.eq_ignore_ascii_case("SHA256SUMS.txt") && !url.is_empty() {
            checksums_url = Some(url.to_string());
        } else if is_app_release_asset(name, suffix) && !url.is_empty() {
            matched = Some((name.to_string(), url.to_string(), size));
        }
    }

    let info = matched.map(|(asset_name, asset_url, asset_size)| ReleaseInfo {
        tag: tag.clone(),
        html_url,
        notes,
        asset_name,
        asset_url,
        asset_size,
        checksums_url,
    });
    Ok((tag, info))
}

fn download_and_install(
    info: &ReleaseInfo,
    done_ctr: &Arc<AtomicU64>,
    total_ctr: &Arc<AtomicU64>,
    tx: &Sender<UpdateEvent>,
) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't locate current executable: {e}"))?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let exe_dir = exe
        .parent()
        .ok_or_else(|| "Couldn't resolve install directory.".to_string())?;

    // Check write permission before spending bandwidth downloading the archive.
    let probe = staged_temp_path(&exe);
    if let Err(e) = std::fs::write(&probe, b"") {
        return Err(format!(
            "No write permission in {} ({e}). Download manually from {}.",
            exe_dir.display(),
            info.html_url
        ));
    }
    let _ = std::fs::remove_file(&probe);

    // 1. Download archive with streaming progress
    let resp = http_agent(120)
        .get(&info.asset_url)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;
    if let Some(cl) = resp.header("Content-Length").and_then(|s| s.parse::<u64>().ok()) {
        total_ctr.store(cl, Ordering::Relaxed);
    }
    let mut reader = resp.into_reader();
    let mut archive_bytes = Vec::with_capacity(info.asset_size.min(64 * 1024 * 1024) as usize);
    let mut chunk = [0u8; 32 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        archive_bytes.extend_from_slice(&chunk[..n]);
        done_ctr.store(archive_bytes.len() as u64, Ordering::Relaxed);
        if archive_bytes.len() > 256 * 1024 * 1024 {
            return Err("Update archive exceeded 256 MiB safety limit.".into());
        }
    }
    if archive_bytes.len() < 1024 {
        return Err("Downloaded update archive was empty or truncated.".into());
    }

    let _ = tx.send(UpdateEvent::StageInstalling(info.tag.clone()));

    // 2. Verify SHA-256 against SHA256SUMS.txt when published in the release
    if let Some(ref sums_url) = info.checksums_url {
        let sums_txt = http_agent(15)
            .get(sums_url)
            .call()
            .map_err(|e| format!("Couldn't fetch SHA256SUMS.txt: {e}"))?
            .into_string()
            .map_err(|e| format!("Couldn't read SHA256SUMS.txt: {e}"))?;
        if let Some(expected) = parse_sha256sums(&sums_txt, &info.asset_name) {
            let actual = sha256_hex(&archive_bytes);
            if !actual.eq_ignore_ascii_case(&expected) {
                return Err(format!(
                    "SHA-256 verification failed for {} (expected {}, got {}). Aborted.",
                    info.asset_name,
                    &expected[..12.min(expected.len())],
                    &actual[..12]
                ));
            }
        }
    }

    // 3. Extract archive into a temporary working directory
    let work_dir = std::env::temp_dir().join(format!("victr-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("Couldn't create temp dir: {e}"))?;
    let archive_path = work_dir.join(&info.asset_name);
    std::fs::write(&archive_path, &archive_bytes)
        .map_err(|e| format!("Couldn't write update archive: {e}"))?;

    let extract_res = extract_archive(&archive_path, &work_dir);
    if let Err(e) = extract_res {
        let _ = std::fs::remove_dir_all(&work_dir);
        return Err(e);
    }

    let want_bin = if cfg!(target_os = "windows") { "victr.exe" } else { "victr" };
    let Some(new_bin) = find_extracted_binary(&work_dir, want_bin) else {
        let _ = std::fs::remove_dir_all(&work_dir);
        return Err(format!("Extracted archive did not contain `{want_bin}`."));
    };

    // 4. Atomically replace the running executable
    let replace_res = replace_executable(&exe, &new_bin);
    let _ = std::fs::remove_dir_all(&work_dir);
    replace_res?;
    #[cfg(target_os = "macos")]
    if let Some(app_bundle) = app_bundle_root(&exe) {
        refresh_macos_app_bundle(&app_bundle, &info.tag);
    }
    Ok(exe)
}

pub(crate) fn extract_archive(archive_path: &Path, dst_dir: &Path) -> Result<(), String> {
    let is_zip = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    if !is_zip {
        let st = Command::new("tar")
            .arg("-xzf")
            .arg(archive_path)
            .arg("-C")
            .arg(dst_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed to run `tar`: {e}"))?;
        if !st.status.success() {
            let err = String::from_utf8_lossy(&st.stderr);
            return Err(format!("`tar` extraction failed: {}", err.trim()));
        }
        return Ok(());
    }

    // Windows zip extraction: try built-in `tar -xf` (Win10/11 bsdtar), fall back to PowerShell.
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
    let ps_cmd = format!(
        "Expand-Archive -Force -LiteralPath '{}' -DestinationPath '{}'",
        archive_path.display().to_string().replace('\'', "''"),
        dst_dir.display().to_string().replace('\'', "''")
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to extract zip archive: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Zip extraction failed: {}", err.trim()));
    }
    Ok(())
}

fn find_extracted_binary(root: &Path, bin_name: &str) -> Option<PathBuf> {
    let direct = root.join(bin_name);
    if direct.is_file() {
        return Some(direct);
    }
    let Ok(rd) = std::fs::read_dir(root) else { return None };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let cand = p.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn replace_executable(target_exe: &Path, new_bin: &Path) -> Result<(), String> {
    let staged = staged_temp_path(target_exe);
    std::fs::copy(new_bin, &staged)
        .map_err(|e| format!("Couldn't stage updated binary next to {}: {e}", target_exe.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
        #[cfg(target_os = "macos")]
        {
            // Clear any quarantine flag and refresh ad-hoc signature for Apple Silicon.
            let _ = Command::new("xattr")
                .args(["-d", "com.apple.quarantine"])
                .arg(&staged)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&staged)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        std::fs::rename(&staged, target_exe).map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            format!("Couldn't replace {}: {e}", target_exe.display())
        })?;
        Ok(())
    }

    #[cfg(windows)]
    {
        // Windows locks running .exe files against deletion/overwrite, but allows renaming them.
        let backup = old_backup_path(target_exe);
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(target_exe, &backup).map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            format!("Couldn't move running executable aside: {e}")
        })?;
        if let Err(e) = std::fs::rename(&staged, target_exe) {
            let _ = std::fs::rename(&backup, target_exe);
            let _ = std::fs::remove_file(&staged);
            return Err(format!("Couldn't place updated executable: {e}"));
        }
        Ok(())
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = std::fs::remove_file(&staged);
        Err("Self-update is not supported on this platform.".into())
    }
}

/// Parses standard `sha256sum` output (`<64-hex>  [path/]<filename>`) for `asset_name`.
pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    let want = asset_name.trim().to_ascii_lowercase();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(file) = parts.next() else { continue };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let cleaned = file.trim_start_matches('*');
        let base = Path::new(cleaned)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(cleaned)
            .to_ascii_lowercase();
        if base == want {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Pure-Rust FIPS 180-4 SHA-256 digest (hex-encoded lowercase) with zero external crate deps.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_work() {
        assert_eq!(parse_semver("v0.5"), Some((0, 5, 0)));
        assert_eq!(parse_semver("v0.5.1"), Some((0, 5, 1)));
        assert_eq!(parse_semver("0.10.2-beta"), Some((0, 10, 2)));
        assert!(is_newer("v0.5.1", "v0.5"));
        assert!(is_newer("v0.10", "v0.5.9"));
        assert!(!is_newer("v0.5", "v0.5.0"));
        assert!(!is_newer("v0.4.9", "v0.5"));
    }

    #[test]
    fn sha256_matches_nist_test_vectors_and_parses_checksums_file() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  dist/victr-v0.6-macos-arm64.tar.gz\n";
        assert_eq!(
            parse_sha256sums(sums, "victr-v0.6-macos-arm64.tar.gz").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(parse_sha256sums(sums, "victr-v0.6-linux-x86_64.tar.gz"), None);
    }

    #[test]
    fn asset_suffix_and_atomic_replace_work() {
        assert_eq!(asset_suffix_for("linux", "x86_64"), Some("linux-x86_64.tar.gz"));
        assert_eq!(asset_suffix_for("macos", "aarch64"), Some("macos-arm64.tar.gz"));
        assert_eq!(asset_suffix_for("macos", "x86_64"), Some("macos-x86_64.tar.gz"));
        assert_eq!(asset_suffix_for("windows", "x86_64"), Some("windows-x86_64.zip"));
        assert!(is_app_release_asset("victr-v0.6-macos-arm64.tar.gz", "macos-arm64.tar.gz"));
        assert!(!is_app_release_asset("victr-libmpv-macos-arm64.tar.gz", "macos-arm64.tar.gz"));
        assert!(!is_app_release_asset("victr-libmpv-windows-x86_64.zip", "windows-x86_64.zip"));

        let dir = std::env::temp_dir().join(format!("victr-upd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("victr");
        let fresh = dir.join("victr_new");
        std::fs::write(&target, b"old-binary").unwrap();
        std::fs::write(&fresh, b"new-binary-v0.6").unwrap();

        replace_executable(&target, &fresh).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new-binary-v0.6");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_macos_app_bundle_root() {
        assert_eq!(
            app_bundle_root(Path::new("/Applications/ViCTR.app/Contents/MacOS/victr")),
            Some(PathBuf::from("/Applications/ViCTR.app"))
        );
        assert_eq!(app_bundle_root(Path::new("/usr/local/bin/victr")), None);
        assert_eq!(app_bundle_root(Path::new("/tmp/ViCTR/Contents/MacOS/victr")), None);
    }
}
