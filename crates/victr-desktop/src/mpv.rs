//! Routes video from mpv into the simulated TV.
//!
//! Preferred path: libmpv loaded at run time (no build-time dependency) using its
//! software render API, so mpv keeps doing the decoding, audio, A/V sync, URLs
//! (via yt-dlp), etc., and hands us each frame as pixels.
//! Fallback path: the `mpv` command in encode mode writing raw frames to a pipe,
//! plus a second `mpv --no-video` for the sound.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::AudioRing;

pub const FW: usize = 640;
pub const FH: usize = 480;

#[derive(Default)]
pub struct Shared {
    pub frame: Option<Arc<(usize, usize, Vec<u8>)>>,
    pub frame_no: u64,
    pub status: String,
    pub pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub seeking: bool,
    pub ended: bool,
    pub running: bool,
    pub backend: &'static str,
    pub track_osd_seq: u64,
    pub track_osd: String,
}

enum Cmd {
    TogglePause,
    #[allow(dead_code)]
    SetPaused(bool),
    Seek(f64),
    SeekFast(f64),
    SeekAbs(f64),
    Speed(f64),
    SetShuttle(f64),
    Volume(f64),
    AudioDelay(f64),
    Crop(bool),
    CycleAudio,
    CycleSub,
    Key(String),
    #[cfg(test)]
    ForceReloadAt(f64),
    Stop,
}

pub struct Player {
    tx: Sender<Cmd>,
    pub shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
}

struct Audio {
    ring: Option<Arc<AudioRing>>,
    session: u64,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pump_active: Arc<AtomicBool>,
    drain_req: Arc<std::sync::atomic::AtomicU64>,
    drain_ack: Arc<std::sync::atomic::AtomicU64>,
    bytes_in: Arc<std::sync::atomic::AtomicU64>,
}

impl Audio {
    fn new(ring: Option<Arc<AudioRing>>, session: u64, stop: Arc<AtomicBool>) -> Self {
        Audio {
            ring,
            session,
            stop,
            paused: Arc::new(AtomicBool::new(false)),
            pump_active: Arc::new(AtomicBool::new(false)),
            drain_req: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            drain_ack: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            bytes_in: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
    /// Copies raw s16le stereo PCM from a generic reader (CLI fallback) into the ring.
    fn pump(&self, mut r: impl Read + Send + 'static) {
        if let Some(ring) = self.ring.clone() {
            let stop = self.stop.clone();
            let bytes_in = self.bytes_in.clone();
            let session = self.session;
            std::thread::spawn(move || {
                // 1024 B = 256 stereo frames (~5.3 ms) so samples reach the DSP ring promptly
                let mut buf = vec![0u8; 1024];
                loop {
                    match r.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                            let n = n & !3;
                            ring.push_s16_session(session, &buf[..n], &stop);
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                        }
                    }
                }
            });
        }
    }
    /// Copies raw s16le stereo PCM from libmpv's `ao=pcm` pipe into the ring, supporting
    /// sample-accurate pause gating (leaving unread burst bytes in the kernel pipe) and
    /// synchronous non-blocking pipe draining before seeks/shuttle so stale audio never leaks.
    #[cfg(unix)]
    fn pump_pipe_fd(&self, fd: c_int) {
        let Some(ring) = self.ring.clone() else {
            close_pipe(Some((fd, -1)));
            return;
        };
        let stop = self.stop.clone();
        let paused = self.paused.clone();
        let pump_active = self.pump_active.clone();
        let drain_req = self.drain_req.clone();
        let drain_ack = self.drain_ack.clone();
        let bytes_in = self.bytes_in.clone();
        let session = self.session;
        pump_active.store(true, Ordering::SeqCst);
        std::thread::spawn(move || {
            let mut r = fd_reader(fd);
            let mut buf = vec![0u8; 1024];
            let mut scratch = [0u8; 4096];
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let req = drain_req.load(Ordering::SeqCst);
                if req != drain_ack.load(Ordering::Relaxed) {
                    let mut avail = pipe_readable_bytes(fd);
                    while avail > 0 {
                        let want = avail.min(scratch.len());
                        match r.read(&mut scratch[..want]) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => avail = avail.saturating_sub(n),
                        }
                    }
                    drain_ack.store(req, Ordering::SeqCst);
                    continue;
                }
                if paused.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let mut pfd = PollFd { fd, events: POLLIN, revents: 0 };
                let pr = unsafe { poll(&mut pfd, 1, 5) };
                if pr <= 0 {
                    continue;
                }
                if (pfd.revents & POLLIN) == 0 && (pfd.revents & (POLLHUP | POLLERR)) != 0 {
                    break;
                }
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                        let n = n & !3;
                        ring.push_s16_session(session, &buf[..n], &stop);
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                }
            }
            pump_active.store(false, Ordering::SeqCst);
        });
    }
    #[cfg(not(unix))]
    fn pump_pipe_fd(&self, fd: c_int) {
        self.pump(fd_reader(fd));
    }
    fn set_paused(&self, on: bool) {
        self.paused.store(on, Ordering::SeqCst);
        if on {
            self.clear();
        }
    }
    /// Clears the ring and synchronously discards any stale bytes currently queued
    /// inside the kernel PCM pipe (must be called BEFORE issuing a seek/restart).
    fn drain_pipe(&self) {
        self.clear();
        if !self.pump_active.load(Ordering::Relaxed) {
            return;
        }
        let seq = self.drain_req.fetch_add(1, Ordering::SeqCst) + 1;
        for _ in 0..20 {
            if self.drain_ack.load(Ordering::SeqCst) >= seq || !self.pump_active.load(Ordering::Relaxed) {
                break;
            }
            self.clear();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.clear();
    }
    fn clear(&self) {
        if let Some(r) = &self.ring {
            r.clear_session(self.session);
        }
    }
}

impl Player {
    /// Starts playing `source` (a file path or a URL mpv understands).
    /// With `audio` set, mpv's sound is decoded to raw samples and routed through
    /// the simulated TV sound path instead of being played directly.
    pub fn start(source: &str, opts: StartOpts, audio: Option<Arc<AudioRing>>) -> Player {
        let StartOpts { volume, crop, .. } = opts;
        let session = audio.as_ref().map(|r| r.begin_session()).unwrap_or(0);
        let (tx, rx) = channel();
        let shared = Arc::new(Mutex::new(Shared {
            status: "Starting mpv…".into(),
            running: true,
            ..Default::default()
        }));
        let sh = shared.clone();
        let src = source.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            let audio = Audio::new(audio, session, stop2);
            let lib_err = match Lib::load() {
                Ok(lib) => match run_libmpv(&lib, &src, volume, crop, &opts, &rx, &sh, &audio) {
                    Ok(()) => {
                        finish(&sh);
                        return;
                    }
                    Err(e) => e,
                },
                Err(e) => e,
            };
            if let Err(e) = run_cli(&src, volume, crop, opts.start, opts.user_config, &rx, &sh, &lib_err, &audio) {
                let mut s = sh.lock().unwrap();
                s.status = e;
                s.running = false;
                return;
            }
            finish(&sh);
        });
        Player { tx, shared, stop }
    }
    pub fn toggle_pause(&self) {
        let _ = self.tx.send(Cmd::TogglePause);
    }
    #[allow(dead_code)]
    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(Cmd::SetPaused(paused));
    }
    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(Cmd::Seek(secs));
    }
    /// Fast keyframe-aligned relative seek used during stepped VHS FF/RW picture search.
    pub fn seek_fast(&self, secs: f64) {
        let _ = self.tx.send(Cmd::SeekFast(secs));
    }
    pub fn seek_abs(&self, secs: f64) {
        let _ = self.tx.send(Cmd::SeekAbs(secs));
    }
    #[allow(dead_code)]
    pub fn set_speed(&self, speed: f64) {
        let _ = self.tx.send(Cmd::Speed(speed));
    }
    /// Enters or exits VHS FF/RW shuttle cleanly (`0.0` = Play, `4.0`/`8.0` = smooth FF,
    /// `< 0` or `> 8.5` = paused keyframe-stepped shuttle) without letting `ao=pcm` drift A/V sync.
    pub fn set_shuttle(&self, speed: f64) {
        let _ = self.tx.send(Cmd::SetShuttle(speed));
    }
    pub fn volume(&self, v: f64) {
        let _ = self.tx.send(Cmd::Volume(v));
    }
    /// Adjusts A/V sync offset (in seconds, added on top of automatic DSP pipeline compensation).
    pub fn audio_delay(&self, offset_secs: f64) {
        let _ = self.tx.send(Cmd::AudioDelay(offset_secs));
    }
    pub fn crop(&self, c: bool) {
        let _ = self.tx.send(Cmd::Crop(c));
    }
    /// Cycles to the next available audio track (`SAP / AUDIO`).
    pub fn cycle_audio(&self) {
        let _ = self.tx.send(Cmd::CycleAudio);
    }
    /// Cycles to the next available subtitle track (`CC / SUB`, including Off).
    pub fn cycle_sub(&self) {
        let _ = self.tx.send(Cmd::CycleSub);
    }
    /// Sends a key to mpv (mpv key name, e.g. "SPACE", "LEFT", "Ctrl+s", "m"),
    /// so the person's own mpv key bindings work while watching the TV.
    pub fn key(&self, name: &str) {
        let _ = self.tx.send(Cmd::Key(name.to_string()));
    }
}

/// Formats a compact 90s TV OSD banner when switching audio/subtitle tracks.
pub fn format_track_osd(kind: &str, id: Option<&str>, lang: Option<&str>, title: Option<&str>) -> String {
    let id = id.map(str::trim).unwrap_or("");
    if id.is_empty() || id.eq_ignore_ascii_case("no") || id == "0" {
        return format!("{kind}: OFF");
    }
    let lang = lang.map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_ascii_uppercase());
    let title = title.map(str::trim).filter(|s| !s.is_empty());
    match (lang, title) {
        (Some(l), Some(t)) if !t.eq_ignore_ascii_case(&l) => {
            let short_t: String = t.chars().take(16).collect();
            format!("{kind} {id}: {l} ({short_t})")
        }
        (Some(l), _) => format!("{kind} {id}: {l}"),
        (None, Some(t)) => {
            let short_t: String = t.chars().take(20).collect();
            format!("{kind} {id}: {short_t}")
        }
        (None, None) => format!("{kind} {id}"),
    }
}

/// Returns the `aid` value to pass to libmpv when re-attaching audio after
/// shuttling or A/V resync so a user-selected audio track (or `"no"`) is
/// preserved instead of snapping back to `"auto"`.
fn resolve_restore_aid(preferred: Option<&str>) -> &str {
    match preferred.map(str::trim) {
        Some(s) if !s.is_empty() => s,
        _ => "auto",
    }
}

/// Formats comma-separated per-file `loadfile` options for stall-recovery reloads.
fn format_reload_options(start: Option<f64>, preferred_aid: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(pos) = start {
        parts.push(format!("start={pos:.2}"));
    }
    if let Some(aid) = preferred_aid.map(str::trim).filter(|s| !s.is_empty() && *s != "auto") {
        parts.push(format!("aid={aid}"));
    }
    parts.join(",")
}

/// Recovery step chosen when `ao=pcm` stops producing audio while video keeps advancing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StallRecoveryAction {
    /// Attempt 1 on seekable media: bounce `aid` back on *before* an exact `absolute` seek
    /// so libmpv seeks video and audio together from the same demuxer position.
    SeekTogether,
    /// Attempt 1 on live/unseekable streams: bounce `aid` (`no` -> restore) without seeking.
    BounceAudioTrack,
    /// Attempt 2 (final fallback): full `loadfile ... replace` at `cur_pos` (or live edge).
    ReloadSource,
}

/// Advances the stall-recovery counter (`0 -> 1 -> 2`) and returns the next recovery action.
fn next_stall_recovery(stall_recoveries: &mut u32, is_seekable: bool) -> Option<StallRecoveryAction> {
    if *stall_recoveries >= 2 {
        return None;
    }
    *stall_recoveries += 1;
    Some(match (*stall_recoveries, is_seekable) {
        (1, true) => StallRecoveryAction::SeekTogether,
        (1, false) => StallRecoveryAction::BounceAudioTrack,
        _ => StallRecoveryAction::ReloadSource,
    })
}

/// Returns whether a libmpv `MPV_EVENT_END_FILE` with the given `mpv_end_file_reason`
/// represents a real end-of-playback (which may trigger episode auto-advance) rather
/// than an internal replacement (`loadfile ... replace`) or playlist redirect.
fn end_file_should_mark_ended(reason: c_int, reloading_for_recovery: bool) -> bool {
    if reason == END_FILE_REASON_REDIRECT {
        return false;
    }
    if reason == END_FILE_REASON_STOP && reloading_for_recovery {
        return false;
    }
    true
}

/// Baseline DSP pipeline latency compensation (in seconds) when routing audio through `AudioRing` + sink:
/// ~55 ms steady-state pcm_pipe + ~45 ms AudioRing + ~5 ms block + ~21 ms out pipe + ~35 ms sink
/// minus ~21 ms video presentation latency ≈ 140 ms net audio lag -> advance audio by -0.14 s.
const DSP_AUDIO_DELAY_BASE_SECS: f64 = -0.14;

#[derive(Clone)]
pub struct StartOpts {
    pub volume: f64,
    pub crop: bool,
    /// Seconds into the video to start at.
    pub start: f64,
    /// Load the person's own mpv.conf, input.conf and scripts.
    pub user_config: bool,
    /// Extra user A/V sync nudge in seconds (negative = earlier audio, positive = later audio).
    pub audio_delay: f64,
    /// Preferred audio language list (e.g. `"eng,en"`). Empty leaves mpv's default order.
    pub audio_lang: String,
    /// Preferred subtitle language list (e.g. `"eng,en"`). Empty leaves mpv's default order.
    pub sub_lang: String,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
    }
}

fn finish(sh: &Arc<Mutex<Shared>>) {
    let mut s = sh.lock().unwrap();
    s.running = false;
    if s.status.is_empty() || s.status.starts_with("Playing") {
        s.status = "Stopped.".into();
    }
}

fn publish(sh: &Arc<Mutex<Shared>>, data: Vec<u8>) {
    let mut s = sh.lock().unwrap();
    s.frame = Some(Arc::new((FW, FH, data)));
    s.frame_no += 1;
}

// ------------------------------------------------------------------ dynamic loading

/// Directory where ViCTR stores its self-installed runtime shared libraries (e.g. `libmpv`).
/// Survives app self-updates and requires no admin/sudo privileges.
pub fn managed_lib_dir() -> Option<std::path::PathBuf> {
    victr_core::settings::config_dir().map(|d| d.join("lib"))
}

fn managed_lib_filenames() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["libmpv.2.dylib", "libmpv.dylib"]
    }
    #[cfg(target_os = "windows")]
    {
        &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        &["libmpv.so.2", "libmpv.so.1", "libmpv.so"]
    }
    #[cfg(not(any(unix, windows)))]
    {
        &[]
    }
}

/// Ordered candidate library paths checked when loading `libmpv`:
/// 1. ViCTR's managed runtime folder (`<config_dir>/lib/`)
/// 2. Sibling `lib/` folder or same directory next to the `victr` executable
/// 3. Standard OS / Homebrew / `mpv.app` system library locations
pub fn lib_candidate_paths() -> Vec<String> {
    let mut out = Vec::new();
    let mut push_dir = |dir: &std::path::Path| {
        for &file in managed_lib_filenames() {
            let p = dir.join(file);
            if p.is_file() {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    };
    if let Some(dir) = managed_lib_dir() {
        push_dir(&dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(exe_dir) = exe.parent() {
            push_dir(&exe_dir.join("lib"));
            push_dir(exe_dir);
        }
    }
    #[cfg(any(unix, windows))]
    for &sys in dl::NAMES {
        out.push(sys.to_string());
    }
    out
}

#[cfg(unix)]
mod dl {
    use super::*;
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    pub fn open(names: &[String]) -> Option<(*mut c_void, String)> {
        for n in names {
            let Ok(c) = CString::new(n.as_str()) else { continue };
            let h = unsafe { dlopen(c.as_ptr(), 2 /* RTLD_NOW */) };
            if !h.is_null() {
                return Some((h, n.clone()));
            }
        }
        None
    }
    pub fn sym(h: *mut c_void, name: &str) -> *mut c_void {
        let c = CString::new(name).unwrap();
        unsafe { dlsym(h, c.as_ptr()) }
    }
    pub const NAMES: &[&str] = &[
        "libmpv.so.2",
        "libmpv.so.1",
        "libmpv.so",
        "libmpv.2.dylib",
        "libmpv.dylib",
        "/opt/homebrew/lib/libmpv.2.dylib",
        "/opt/homebrew/lib/libmpv.dylib",
        "/usr/local/lib/libmpv.2.dylib",
        "/usr/local/lib/libmpv.dylib",
        "/Applications/mpv.app/Contents/Frameworks/libmpv.2.dylib",
        "/Applications/mpv.app/Contents/Frameworks/libmpv.dylib",
        "/opt/local/lib/libmpv.2.dylib",
        "/opt/local/lib/libmpv.dylib",
    ];
}

#[cfg(windows)]
mod dl {
    use super::*;
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    unsafe extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn LoadLibraryExA(name: *const c_char, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(h: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    pub fn open(names: &[String]) -> Option<(*mut c_void, String)> {
        for n in names {
            let Ok(c) = CString::new(n.as_str()) else { continue };
            let h = if n.contains('\\') || n.contains('/') {
                unsafe { LoadLibraryExA(c.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) }
            } else {
                unsafe { LoadLibraryA(c.as_ptr()) }
            };
            if !h.is_null() {
                return Some((h, n.clone()));
            }
        }
        None
    }
    pub fn sym(h: *mut c_void, name: &str) -> *mut c_void {
        let c = CString::new(name).unwrap();
        unsafe { GetProcAddress(h, c.as_ptr()) }
    }
    pub const NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"];
}

/// Returns the loaded `libmpv` library path/name if a usable `libmpv` can be opened.
pub fn loaded_lib_source() -> Option<String> {
    #[cfg(any(unix, windows))]
    {
        let cands = lib_candidate_paths();
        dl::open(&cands).map(|(_, path)| path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Returns true if a usable `libmpv` shared library can be loaded on this system.
pub fn has_libmpv() -> bool {
    loaded_lib_source().is_some()
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
}

const END_FILE_REASON_STOP: c_int = 2;
const END_FILE_REASON_ERROR: c_int = 4;
const END_FILE_REASON_REDIRECT: c_int = 5;

type Handle = *mut c_void;
type RenderCtx = *mut c_void;

#[allow(clippy::type_complexity)]
struct Lib {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *mut MpvEvent,
    terminate_destroy: unsafe extern "C" fn(Handle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    rc_create: unsafe extern "C" fn(*mut RenderCtx, Handle, *mut RenderParam) -> c_int,
    rc_update: unsafe extern "C" fn(RenderCtx) -> u64,
    rc_render: unsafe extern "C" fn(RenderCtx, *mut RenderParam) -> c_int,
    rc_free: unsafe extern "C" fn(RenderCtx),
}

unsafe impl Send for Lib {}

impl Lib {
    #[cfg(any(unix, windows))]
    fn load() -> Result<Lib, String> {
        let cands = lib_candidate_paths();
        let (h, _) = dl::open(&cands).ok_or_else(|| "libmpv not found".to_string())?;
        macro_rules! f {
            ($n:expr) => {{
                let p = dl::sym(h, $n);
                if p.is_null() {
                    return Err(format!("libmpv is missing {}", $n));
                }
                unsafe { std::mem::transmute::<*mut c_void, _>(p) }
            }};
        }
        Ok(Lib {
            create: f!("mpv_create"),
            initialize: f!("mpv_initialize"),
            set_option_string: f!("mpv_set_option_string"),
            set_property_string: f!("mpv_set_property_string"),
            get_property: f!("mpv_get_property"),
            get_property_string: f!("mpv_get_property_string"),
            free: f!("mpv_free"),
            command: f!("mpv_command"),
            wait_event: f!("mpv_wait_event"),
            terminate_destroy: f!("mpv_terminate_destroy"),
            error_string: f!("mpv_error_string"),
            rc_create: f!("mpv_render_context_create"),
            rc_update: f!("mpv_render_context_update"),
            rc_render: f!("mpv_render_context_render"),
            rc_free: f!("mpv_render_context_free"),
        })
    }
    #[cfg(not(any(unix, windows)))]
    fn load() -> Result<Lib, String> {
        Err("libmpv is not supported on this platform".into())
    }
}

/// 64-byte aligned pixel buffer for mpv's software renderer.
struct AlignedBuf {
    ptr: *mut u8,
    layout: std::alloc::Layout,
}
impl AlignedBuf {
    fn new(len: usize) -> Self {
        let layout = std::alloc::Layout::from_size_align(len, 64).unwrap();
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        AlignedBuf { ptr, layout }
    }
    fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.layout.size()) }
    }
}
impl Drop for AlignedBuf {
    fn drop(&mut self) {
        unsafe { std::alloc::dealloc(self.ptr, self.layout) }
    }
}

const RP_API_TYPE: c_int = 1;
const RP_SW_SIZE: c_int = 17;
const RP_SW_FORMAT: c_int = 18;
const RP_SW_STRIDE: c_int = 19;
const RP_SW_POINTER: c_int = 20;
const EV_SHUTDOWN: c_int = 1;
const EV_END_FILE: c_int = 7;
const EV_FILE_LOADED: c_int = 8;
const EV_SEEK: c_int = 20;
const EV_PLAYBACK_RESTART: c_int = 21;
const FMT_DOUBLE: c_int = 5;
const FMT_FLAG: c_int = 3;

fn run_libmpv(
    lib: &Lib,
    src: &str,
    volume: f64,
    crop: bool,
    o: &StartOpts,
    rx: &Receiver<Cmd>,
    sh: &Arc<Mutex<Shared>>,
    audio: &Audio,
) -> Result<(), String> {
    unsafe {
        let h = (lib.create)();
        if h.is_null() {
            return Err("mpv_create failed".into());
        }
        let opt = |k: &str, v: &str| {
            let k = CString::new(k).unwrap();
            let v = CString::new(v).unwrap();
            (lib.set_option_string)(h, k.as_ptr(), v.as_ptr())
        };
        // The person's own mpv: their mpv.conf, input.conf (key bindings) and scripts.
        opt("config", if o.user_config { "yes" } else { "no" });
        opt("input-default-bindings", "yes");
        opt("ytdl", "yes");
        if let Some(yt) = crate::sys_check::find_yt_dlp() {
            opt("script-opts-append", &format!("ytdl_hook-ytdl_path={}", yt.to_string_lossy()));
        }
        // CRT raster is 640x480 (480i/480p): cap YouTube/HLS streams to 480p (~1.8 Mbps)
        // so mpv doesn't waste bandwidth & CPU decoding 1080p/4K only to downscale to 480 lines.
        opt("ytdl-format", "bestvideo[height<=480][fps<=60]+bestaudio/best[height<=480]/best[height<=720]/best");
        opt("hls-bitrate", "1800000");
        opt("hwdec", "auto-copy-safe");
        // Keep generous forward & back cache in RAM + auto-reconnect on HTTP/HTTPS streams
        // so pausing, rewinding, and fast-forwarding over Jellyfin/Plex never stall on dropped sockets.
        opt("cache", "yes");
        opt("demuxer-max-bytes", "64MiB");
        opt("demuxer-max-back-bytes", "32MiB");
        let src_low = src.to_ascii_lowercase();
        let is_vod_hls = src_low.contains("/videos/") && src_low.contains("master.m3u8");
        let is_live_http = (src_low.starts_with("http://") || src_low.starts_with("https://"))
            && ((src_low.contains(".m3u8") && !is_vod_hls)
                || src_low.contains("youtube.com")
                || src_low.contains("youtu.be")
                || src_low.contains("twitch.tv")
                || src_low.ends_with("/live"));
        if src_low.starts_with("http://") || src_low.starts_with("https://") {
            // Give live/remote streams a small initial buffer cushion before playback starts
            // so HLS segments don't starve at the live edge (`Cache: 0.0s`).
            opt("cache-pause-initial", "yes");
            opt("cache-pause-wait", "2");
            if !is_live_http {
                // Only apply byte-range HTTP reconnect on seekable direct media files (Jellyfin/Plex).
                // Applying `reconnect_streamed=1` to HLS/YouTube Live splices restarted segments
                // mid-packet, causing `Invalid video timestamp` jumps and corrupt AAC frames!
                opt(
                    "stream-lavf-o",
                    "reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=4",
                );
                opt("demuxer-lavf-o", "rw_timeout=8000000");
            }
        }
        if o.start > 0.0 {
            opt("start", &format!("{:.3}", o.start));
        }
        // Route decoded sound into our TV sound DSP pipe on Linux (where `pacat`/`pw-cat`/`aplay`
        // drain continuously and `F_SETPIPE_SZ` expands the pipe to 512 KiB).
        // On macOS, kernel pipes are capped at 16 KiB and `AudioEngine` falls back to a second
        // `mpv --demuxer=rawaudio` process whose 16 KiB reads starve the 45 ms ring and stall
        // `ao=pcm` (making both video jumpy/slow and audio stutter). Let `libmpv` output directly
        // to native CoreAudio on macOS (matching native WASAPI on Windows).
        let pcm_pipe = if cfg!(target_os = "linux") && audio.ring.is_some() {
            make_pipe()
        } else {
            None
        };
        // Settings the TV needs no matter what the person's config says. They are
        // applied before start-up and again afterwards, because mpv.conf is read
        // during start-up and could override them (e.g. vo=gpu or a custom ao).
        let verbose_log = std::env::var_os("VICTR_MPV_LOG").is_some();
        let essentials = |set: &dyn Fn(&str, &str) -> c_int| {
            set("vo", "libmpv");
            // Ensure CPU-readable frames for the libmpv software render context.
            // On macOS, `hwdec=no` avoids VideoToolbox GPU->CPU copyback stalls (and Apple Silicon
            // decodes 480p-1080p in <1 ms on CPU); on other platforms `auto-copy` overrides zero-copy
            // user mpv.conf settings that would otherwise leave `RP_API_TYPE="sw"` blank.
            set("hwdec", if cfg!(target_os = "macos") { "no" } else { "auto-copy" });
            set("terminal", if verbose_log { "yes" } else { "no" });
            if verbose_log {
                set("msg-level", "ao=v,ad=v,cplayer=v");
            }
            set("osc", "no");
            set("keep-open", "yes");
            set("panscan", if crop { "1.0" } else { "0.0" });
            if let Some((_, w)) = pcm_pipe {
                set("ao", "pcm");
                set("ao-pcm-file", &format!("/dev/fd/{w}"));
                set("ao-pcm-waveheader", "no");
                set("audio-format", "s16");
                set("audio-samplerate", "48000");
                set("audio-channels", "stereo");
                set("audio-buffer", "0.15");
                // Compensate for the shrunk DSP pipe + ring + sink latency (+ any user nudge)
                let delay = DSP_AUDIO_DELAY_BASE_SECS + o.audio_delay;
                set("audio-delay", &format!("{delay:.4}"));
                set("volume", "100");
            } else {
                set("audio-delay", &format!("{:.4}", o.audio_delay));
                set("volume", &format!("{volume:.0}"));
                set("mute", if volume <= 0.01 { "yes" } else { "no" });
            }
        };
        if !o.audio_lang.trim().is_empty() {
            opt("alang", o.audio_lang.trim());
        }
        if !o.sub_lang.trim().is_empty() {
            opt("slang", o.sub_lang.trim());
            // Keep subs off automatically when the selected audio already matches the preferred language,
            // while automatically showing English subs on foreign-language tracks.
            opt("subs-with-matching-audio", "no");
        }
        essentials(&opt);
        let r = (lib.initialize)(h);
        if r < 0 {
            let e = CStr::from_ptr((lib.error_string)(r)).to_string_lossy().to_string();
            (lib.terminate_destroy)(h);
            close_pipe(pcm_pipe);
            return Err(format!("mpv_initialize failed: {e}"));
        }
        if o.user_config {
            let setp = |k: &str, v: &str| {
                let k = CString::new(k).unwrap();
                let v = CString::new(v).unwrap();
                (lib.set_property_string)(h, k.as_ptr(), v.as_ptr())
            };
            essentials(&setp);
        }
        if let Some((r, _)) = pcm_pipe {
            audio.pump_pipe_fd(r);
        }
        let api = CString::new("sw").unwrap();
        let mut params = [
            RenderParam { kind: RP_API_TYPE, data: api.as_ptr() as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        let mut rc: RenderCtx = std::ptr::null_mut();
        let r = (lib.rc_create)(&mut rc, h, params.as_mut_ptr());
        if r < 0 || rc.is_null() {
            let e = CStr::from_ptr((lib.error_string)(r)).to_string_lossy().to_string();
            (lib.terminate_destroy)(h);
            close_pipe(pcm_pipe.map(|(_, w)| (-1, w)));
            return Err(format!("mpv software renderer unavailable: {e}"));
        }

        let cmd = |args: &[&str]| {
            let cs: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap()).collect();
            let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
            ptrs.push(std::ptr::null());
            (lib.command)(h, ptrs.as_ptr())
        };
        let prop = |k: &str, v: &str| {
            let k = CString::new(k).unwrap();
            let v = CString::new(v).unwrap();
            (lib.set_property_string)(h, k.as_ptr(), v.as_ptr())
        };
        let get_f64 = |k: &str| -> Option<f64> {
            let k = CString::new(k).unwrap();
            let mut v = 0f64;
            if (lib.get_property)(h, k.as_ptr(), FMT_DOUBLE, &mut v as *mut f64 as *mut c_void) >= 0 { Some(v) } else { None }
        };
        let get_flag = |k: &str| -> Option<bool> {
            let k = CString::new(k).unwrap();
            let mut v: c_int = 0;
            if (lib.get_property)(h, k.as_ptr(), FMT_FLAG, &mut v as *mut c_int as *mut c_void) >= 0 { Some(v != 0) } else { None }
        };
        let get_str = |k: &str| -> Option<String> {
            let k = CString::new(k).unwrap();
            let ptr = (lib.get_property_string)(h, k.as_ptr());
            if ptr.is_null() {
                return None;
            }
            let s = CStr::from_ptr(ptr).to_string_lossy().to_string();
            (lib.free)(ptr as *mut c_void);
            Some(s)
        };

        cmd(&["loadfile", src]);
        {
            let mut s = sh.lock().unwrap();
            s.backend = if pcm_pipe.is_some() { "libmpv, sound through the TV" } else { "libmpv" };
            s.status = "Loading…".into();
        }

        let buf = AlignedBuf::new(FW * FH * 4);
        let fmt = CString::new("rgb0").unwrap();
        let mut size: [c_int; 2] = [FW as c_int, FH as c_int];
        let mut stride: usize = FW * 4;
        let mut last_poll = Instant::now();
        let mut last_log = Instant::now();
        let mut last_log_bytes = 0u64;
        let mut last_poll_bytes = 0u64;
        let mut last_poll_pos = -1.0f64;
        let mut silent_play_since: Option<Instant> = None;
        let mut healthy_audio_since: Option<Instant> = None;
        let mut stall_recoveries: u32 = 0;
        let mut seek_started_at = Instant::now() - Duration::from_secs(10);
        let mut last_recovery = Instant::now() - Duration::from_secs(10);
        let mut shuttle_active = false;
        let mut reattach_aid_on_restart = false;
        let mut preferred_aid: Option<String> = None;
        let mut was_paused = false;
        let mut file_ended_event = false;
        let mut reloading_for_recovery = false;
        'outer: loop {
            // Drain pending commands and coalesce consecutive relative seeks so remote HTTP streams
            // never accumulate a backlog of overlapping range requests.
            let mut pending_seek = 0.0f64;
            let mut pending_seek_fast = false;
            let detach_audio_for_seek = |in_shuttle: bool,
                                         reattach_aid: &mut bool,
                                         pref_aid: &mut Option<String>,
                                         silent_play_since: &mut Option<Instant>,
                                         healthy_audio_since: &mut Option<Instant>,
                                         stall_recoveries: &mut u32,
                                         seek_started_at: &mut Instant| {
                if !in_shuttle {
                    if pcm_pipe.is_some() && pref_aid.as_deref() != Some("no") {
                        if pref_aid.is_none() {
                            if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty() && s != "no") {
                                *pref_aid = Some(cur_aid);
                            }
                        }
                        if !*reattach_aid {
                            prop("aid", "no");
                        }
                        *reattach_aid = true;
                    }
                    audio.drain_pipe();
                    *silent_play_since = None;
                    *healthy_audio_since = None;
                    *stall_recoveries = 0;
                    *seek_started_at = Instant::now();
                }
            };
            let flush_seek = |pending_seek: &mut f64,
                                  pending_seek_fast: &mut bool,
                                  in_shuttle: bool,
                                  reattach_aid: &mut bool,
                                  pref_aid: &mut Option<String>,
                                  silent_play_since: &mut Option<Instant>,
                                  healthy_audio_since: &mut Option<Instant>,
                                  stall_recoveries: &mut u32,
                                  seek_started_at: &mut Instant| {
                if pending_seek.abs() > 0.001 {
                    let mode = if *pending_seek_fast { "relative+keyframes" } else { "relative" };
                    detach_audio_for_seek(
                        in_shuttle,
                        reattach_aid,
                        pref_aid,
                        silent_play_since,
                        healthy_audio_since,
                        stall_recoveries,
                        seek_started_at,
                    );
                    cmd(&["seek", &format!("{:.3}", *pending_seek), mode]);
                    audio.clear();
                    sh.lock().unwrap().seeking = true;
                    *pending_seek = 0.0;
                    *pending_seek_fast = false;
                }
            };
            while let Ok(c) = rx.try_recv() {
                match c {
                    Cmd::Seek(s) => {
                        pending_seek += s;
                        continue;
                    }
                    Cmd::SeekFast(s) => {
                        pending_seek += s;
                        pending_seek_fast = true;
                        continue;
                    }
                    other => {
                        flush_seek(
                            &mut pending_seek,
                            &mut pending_seek_fast,
                            shuttle_active,
                            &mut reattach_aid_on_restart,
                            &mut preferred_aid,
                            &mut silent_play_since,
                            &mut healthy_audio_since,
                            &mut stall_recoveries,
                            &mut seek_started_at,
                        );
                        match other {
                            Cmd::Stop => break 'outer,
                            Cmd::TogglePause => {
                                cmd(&["cycle", "pause"]);
                                if let Some(p) = get_flag("pause") {
                                    audio.set_paused(p && !shuttle_active);
                                    was_paused = p;
                                }
                            }
                            Cmd::SetPaused(p) => {
                                prop("pause", if p { "yes" } else { "no" });
                                audio.set_paused(p && !shuttle_active);
                                was_paused = p;
                            }
                            Cmd::SeekAbs(s) => {
                                detach_audio_for_seek(
                                    shuttle_active,
                                    &mut reattach_aid_on_restart,
                                    &mut preferred_aid,
                                    &mut silent_play_since,
                                    &mut healthy_audio_since,
                                    &mut stall_recoveries,
                                    &mut seek_started_at,
                                );
                                cmd(&["seek", &format!("{s:.3}"), "absolute"]);
                                audio.clear();
                                sh.lock().unwrap().seeking = true;
                            }
                            Cmd::Speed(sp) => {
                                let clamped = sp.clamp(0.25, 16.0);
                                prop("speed", &format!("{clamped:.2}"));
                                if clamped > 1.05 {
                                    audio.clear();
                                }
                            }
                            Cmd::SetShuttle(spd) => {
                                if spd.abs() > 0.1 {
                                    // Snapshot the active audio track once on shuttle entry so
                                    // consecutive speed/direction changes (e.g. 4x -> 8x or FF -> RW)
                                    // never overwrite it with `"no"`.
                                    if !shuttle_active && !reattach_aid_on_restart {
                                        if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty()) {
                                            preferred_aid = Some(cur_aid);
                                        }
                                    }
                                    reattach_aid_on_restart = false;
                                    shuttle_active = true;
                                    // Detach audio decoding (`aid=no`) while shuttling, then flush any
                                    // remaining initial-burst bytes out of the kernel pipe.
                                    prop("aid", "no");
                                    audio.set_paused(false);
                                    audio.drain_pipe();
                                    if spd > 0.1 && spd <= 8.5 {
                                        prop("pause", "no");
                                        prop("speed", &format!("{:.2}", spd.clamp(1.0, 8.0)));
                                    } else {
                                        // Stepped RW & 16x/32x FF: pause decoder so only clean keyframes decode
                                        prop("speed", "1.0");
                                        prop("pause", "yes");
                                    }
                                } else {
                                    let was_sh = shuttle_active;
                                    shuttle_active = false;
                                    prop("speed", "1.0");
                                    prop("pause", "no");
                                    audio.set_paused(false);
                                    audio.drain_pipe();
                                    if was_sh {
                                        let cur_pos = get_f64("time-pos").unwrap_or_else(|| sh.lock().unwrap().pos).max(0.0);
                                        if pcm_pipe.is_some() && preferred_aid.as_deref() != Some("no") {
                                            // Keep `aid=no` while the landing `absolute` seek runs so mpv
                                            // never dumps stale pre-seek PCM into the pipe; EV_PLAYBACK_RESTART
                                            // re-attaches `preferred_aid` once video lands on `cur_pos`.
                                            reattach_aid_on_restart = true;
                                            cmd(&["seek", &format!("{cur_pos:.3}"), "absolute"]);
                                        } else {
                                            prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                                            cmd(&["seek", &format!("{cur_pos:.3}"), "absolute"]);
                                        }
                                        sh.lock().unwrap().seeking = true;
                                        silent_play_since = None;
                                        healthy_audio_since = None;
                                        stall_recoveries = 0;
                                        seek_started_at = Instant::now();
                                    }
                                }
                            }
                            Cmd::Volume(v) => {
                                if pcm_pipe.is_none() {
                                    prop("volume", &format!("{v:.0}"));
                                    prop("mute", if v <= 0.01 { "yes" } else { "no" });
                                }
                            }
                            Cmd::AudioDelay(offset) => {
                                let delay = if pcm_pipe.is_some() { DSP_AUDIO_DELAY_BASE_SECS + offset } else { offset };
                                prop("audio-delay", &format!("{delay:.4}"));
                            }
                            Cmd::Crop(c) => {
                                prop("panscan", if c { "1.0" } else { "0.0" });
                            }
                            Cmd::CycleAudio => {
                                reattach_aid_on_restart = false;
                                cmd(&["cycle", "audio"]);
                                let aid = get_str("aid");
                                if let Some(ref a) = aid {
                                    if !a.is_empty() {
                                        preferred_aid = Some(a.clone());
                                    }
                                }
                                if pcm_pipe.is_some() {
                                    audio.clear();
                                    silent_play_since = None;
                                    healthy_audio_since = None;
                                    stall_recoveries = 0;
                                    seek_started_at = Instant::now();
                                }
                                let lang = get_str("current-tracks/audio/lang");
                                let title = get_str("current-tracks/audio/title");
                                let label = format_track_osd("AUDIO", aid.as_deref(), lang.as_deref(), title.as_deref());
                                let mut s = sh.lock().unwrap();
                                s.track_osd_seq = s.track_osd_seq.wrapping_add(1);
                                s.track_osd = label;
                            }
                            Cmd::CycleSub => {
                                cmd(&["cycle", "sub"]);
                                let sid = get_str("sid");
                                let lang = get_str("current-tracks/sub/lang");
                                let title = get_str("current-tracks/sub/title");
                                let label = format_track_osd("SUB", sid.as_deref(), lang.as_deref(), title.as_deref());
                                let mut s = sh.lock().unwrap();
                                s.track_osd_seq = s.track_osd_seq.wrapping_add(1);
                                s.track_osd = label;
                            }
                            Cmd::Key(k) => {
                                let is_seek_key = matches!(
                                    k.as_str(),
                                    "LEFT"
                                        | "RIGHT"
                                        | "UP"
                                        | "DOWN"
                                        | "PGUP"
                                        | "PGDWN"
                                        | "Shift+LEFT"
                                        | "Shift+RIGHT"
                                        | "Shift+UP"
                                        | "Shift+DOWN"
                                        | "Shift+PGUP"
                                        | "Shift+PGDWN"
                                );
                                if is_seek_key {
                                    detach_audio_for_seek(
                                        shuttle_active,
                                        &mut reattach_aid_on_restart,
                                        &mut preferred_aid,
                                        &mut silent_play_since,
                                        &mut healthy_audio_since,
                                        &mut stall_recoveries,
                                        &mut seek_started_at,
                                    );
                                }
                                cmd(&["keypress", &k]);
                                if is_seek_key {
                                    audio.clear();
                                } else if !shuttle_active && !reattach_aid_on_restart {
                                    if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty()) {
                                        preferred_aid = Some(cur_aid);
                                    }
                                }
                                if let Some(p) = get_flag("pause") {
                                    audio.set_paused(p && !shuttle_active);
                                    was_paused = p;
                                }
                            }
                            #[cfg(test)]
                            Cmd::ForceReloadAt(pos) => {
                                reattach_aid_on_restart = false;
                                reloading_for_recovery = true;
                                silent_play_since = None;
                                healthy_audio_since = None;
                                audio.drain_pipe();
                                audio.clear();
                                let reload_opts = format_reload_options(Some(pos), preferred_aid.as_deref());
                                if cmd(&["loadfile", src, "replace", "-1", &reload_opts]) < 0 {
                                    cmd(&["loadfile", src, "replace", &reload_opts]);
                                }
                                sh.lock().unwrap().seeking = true;
                            }
                            Cmd::Seek(_) | Cmd::SeekFast(_) => {}
                        }
                    }
                }
            }
            flush_seek(
                &mut pending_seek,
                &mut pending_seek_fast,
                shuttle_active,
                &mut reattach_aid_on_restart,
                &mut preferred_aid,
                &mut silent_play_since,
                &mut healthy_audio_since,
                &mut stall_recoveries,
                &mut seek_started_at,
            );
            let mut saw_playback_restart = false;
            let mut saw_seek_ev = false;
            loop {
                let ev = (lib.wait_event)(h, 0.0);
                if ev.is_null() || (*ev).event_id == 0 {
                    break;
                }
                match (*ev).event_id {
                    EV_SHUTDOWN => break 'outer,
                    EV_FILE_LOADED => {
                        file_ended_event = false;
                        reloading_for_recovery = false;
                        silent_play_since = None;
                        healthy_audio_since = None;
                        let mut s = sh.lock().unwrap();
                        s.status = "Playing".into();
                        s.ended = false;
                        s.seeking = false;
                    }
                    EV_SEEK => {
                        saw_seek_ev = true;
                        sh.lock().unwrap().seeking = true;
                    }
                    EV_PLAYBACK_RESTART => {
                        saw_playback_restart = true;
                        sh.lock().unwrap().seeking = false;
                    }
                    EV_END_FILE => {
                        let (reason, file_err) = if !(*ev).data.is_null() {
                            let ef = &*((*ev).data as *const MpvEventEndFile);
                            (ef.reason, ef.error)
                        } else {
                            (0, 0)
                        };
                        if !end_file_should_mark_ended(reason, reloading_for_recovery) {
                            // `loadfile ... replace` (STOP) during stall recovery or playlist REDIRECT:
                            // the replacement file is loading next — never flip `ended = true` or
                            // autoplay will skip to the next episode!
                            continue;
                        }
                        reloading_for_recovery = false;
                        file_ended_event = true;
                        let mut s = sh.lock().unwrap();
                        s.ended = true;
                        s.seeking = false;
                        if reason == END_FILE_REASON_ERROR || file_err < 0 || (*ev).error < 0 || s.frame_no == 0 {
                            s.status = "mpv couldn't play that (check the path or URL).".into();
                        } else {
                            s.status = "Finished.".into();
                        }
                    }
                    _ => {}
                }
            }
            if saw_seek_ev && !saw_playback_restart && !shuttle_active {
                audio.drain_pipe();
            }
            if saw_playback_restart && !shuttle_active {
                if reattach_aid_on_restart && !get_flag("seeking").unwrap_or(false) {
                    reattach_aid_on_restart = false;
                    audio.drain_pipe();
                    prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                    silent_play_since = None;
                    healthy_audio_since = None;
                } else if !reattach_aid_on_restart {
                    audio.clear();
                }
            }
            if (lib.rc_update)(rc) & 1 != 0 {
                let mut p = [
                    RenderParam { kind: RP_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
                    RenderParam { kind: RP_SW_FORMAT, data: fmt.as_ptr() as *mut c_void },
                    RenderParam { kind: RP_SW_STRIDE, data: &mut stride as *mut usize as *mut c_void },
                    RenderParam { kind: RP_SW_POINTER, data: buf.ptr as *mut c_void },
                    RenderParam { kind: 0, data: std::ptr::null_mut() },
                ];
                if (lib.rc_render)(rc, p.as_mut_ptr()) >= 0 {
                    publish(sh, buf.as_slice().to_vec());
                }
            }
            if last_poll.elapsed() > Duration::from_millis(120) {
                last_poll = Instant::now();
                let pos = get_f64("time-pos");
                let dur = get_f64("duration");
                let paused = get_flag("pause");
                let seeking = get_flag("seeking");
                let eof_reached = get_flag("eof-reached").unwrap_or(false);
                let avsync = get_f64("avsync").unwrap_or(0.0);
                let audio_pts = get_f64("audio-pts");
                let is_paused = paused.unwrap_or(was_paused);
                let is_seeking = seeking.unwrap_or(false);
                audio.set_paused(is_paused && !shuttle_active);
                let cur_bytes = audio.bytes_in.load(Ordering::Relaxed);
                let bytes_delta = cur_bytes.saturating_sub(last_poll_bytes);
                last_poll_bytes = cur_bytes;
                let cur_pos = pos.unwrap_or(last_poll_pos.max(0.0));
                let pos_advancing = pos.is_some() && last_poll_pos >= 0.0 && (cur_pos - last_poll_pos) > 0.02;
                if let Some(p) = pos {
                    last_poll_pos = p;
                }
                if reattach_aid_on_restart
                    && !shuttle_active
                    && (!is_seeking || pos_advancing)
                    && seek_started_at.elapsed() > Duration::from_millis(250)
                {
                    reattach_aid_on_restart = false;
                    audio.drain_pipe();
                    prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                    silent_play_since = None;
                    healthy_audio_since = None;
                }

                // Track prolonged silent playback while video is actively advancing (PCM pipe only —
                // when `libmpv` outputs directly to CoreAudio/WASAPI, `audio.bytes_in` is unused
                // and must NEVER trigger phantom seek/reload recovery loops!).
                // Also skip when the user explicitly disabled the audio track (`aid=no`).
                let audio_track_disabled = preferred_aid.as_deref() == Some("no") || reattach_aid_on_restart;
                if pcm_pipe.is_some() && !is_paused && !shuttle_active && !is_seeking && !audio_track_disabled {
                    if bytes_delta > 0 {
                        silent_play_since = None;
                        let h0 = healthy_audio_since.get_or_insert_with(Instant::now);
                        if h0.elapsed() >= Duration::from_secs(4) {
                            stall_recoveries = 0;
                        }
                    } else if pos_advancing {
                        healthy_audio_since = None;
                        if silent_play_since.is_none() {
                            silent_play_since = Some(Instant::now());
                        }
                    }
                } else {
                    silent_play_since = None;
                    healthy_audio_since = None;
                }

                let silent_ms = silent_play_since.map_or(0, |t0| t0.elapsed().as_millis());
                let apts_runaway = pcm_pipe.is_some()
                    && bytes_delta == 0
                    && silent_ms >= 900
                    && pos.is_some()
                    && audio_pts.is_some_and(|a| (a - cur_pos).abs() > 3.5);
                let prolonged_silence = pcm_pipe.is_some() && silent_ms >= 1400;
                let severe_desync = pcm_pipe.is_some() && bytes_delta == 0 && silent_ms >= 900 && avsync.abs() > 3.5;

                let is_seekable = !is_live_http && get_flag("seekable").unwrap_or(true);
                // Only resync on unpause if audio-pts genuinely ran far away (> 3.5s) on a seekable file;
                // normal early pauses during ao_pcm's 1.36s burst resume cleanly from the kernel pipe.
                if pcm_pipe.is_some() && was_paused && !is_paused && !shuttle_active && !audio_track_disabled {
                    let far_drift = is_seekable && pos.is_some() && audio_pts.is_some_and(|a| (a - cur_pos).abs() > 3.5);
                    if far_drift && last_recovery.elapsed() > Duration::from_secs(2) {
                        reattach_aid_on_restart = false;
                        if preferred_aid.is_none() {
                            if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty() && s != "no") {
                                preferred_aid = Some(cur_aid);
                            }
                        }
                        prop("aid", "no");
                        audio.drain_pipe();
                        prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                        cmd(&["seek", &format!("{cur_pos:.3}"), "absolute"]);
                        audio.clear();
                        sh.lock().unwrap().seeking = true;
                        silent_play_since = None;
                        healthy_audio_since = None;
                        last_recovery = Instant::now();
                    }
                } else if !audio_track_disabled
                    && (apts_runaway || prolonged_silence || severe_desync)
                    && last_recovery.elapsed() > Duration::from_millis(2500)
                {
                    if let Some(action) = next_stall_recovery(&mut stall_recoveries, is_seekable) {
                        // Self-healing recovery for `delaying audio start` or severe A/V desync:
                        // Attempt 1 on seekable media re-attaches `aid` *before* an exact `absolute` seek
                        // so video & audio seek together (never detaching until after restart, which can
                        // re-trigger HTTP/MKV `0 B/s` stalls); Attempt 2 reloads the source at `cur_pos`.
                        // On live HLS/YouTube streams, NEVER `hr-seek` (which hangs at `seeking=true`).
                        reattach_aid_on_restart = false;
                        silent_play_since = None;
                        healthy_audio_since = None;
                        last_recovery = Instant::now();
                        if verbose_log {
                            eprintln!(
                                "[victr-mpv] audio stall detected (attempt={}, action={action:?}, live={}, pos={:.2}, apts={:?}, avsync={:.2}), resyncing…",
                                stall_recoveries, !is_seekable, cur_pos, audio_pts, avsync
                            );
                        }
                        match action {
                            StallRecoveryAction::SeekTogether => {
                                if preferred_aid.is_none() {
                                    if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty() && s != "no") {
                                        preferred_aid = Some(cur_aid);
                                    }
                                }
                                prop("aid", "no");
                                audio.drain_pipe();
                                prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                                cmd(&["seek", &format!("{cur_pos:.3}"), "absolute"]);
                                audio.clear();
                                sh.lock().unwrap().seeking = true;
                            }
                            StallRecoveryAction::BounceAudioTrack => {
                                if preferred_aid.is_none() {
                                    if let Some(cur_aid) = get_str("aid").filter(|s| !s.is_empty() && s != "no") {
                                        preferred_aid = Some(cur_aid);
                                    }
                                }
                                prop("aid", "no");
                                audio.drain_pipe();
                                prop("aid", resolve_restore_aid(preferred_aid.as_deref()));
                            }
                            StallRecoveryAction::ReloadSource => {
                                reloading_for_recovery = true;
                                audio.drain_pipe();
                                audio.clear();
                                let reload_opts = format_reload_options(
                                    if is_seekable { Some(cur_pos) } else { None },
                                    preferred_aid.as_deref(),
                                );
                                if !reload_opts.is_empty() {
                                    // mpv >= 0.38 expects `loadfile <url> <flags> <index> <options>`;
                                    // fall back to the legacy 3-arg form for older libmpv releases.
                                    if cmd(&["loadfile", src, "replace", "-1", &reload_opts]) < 0 {
                                        cmd(&["loadfile", src, "replace", &reload_opts]);
                                    }
                                } else {
                                    cmd(&["loadfile", src, "replace"]);
                                }
                                sh.lock().unwrap().seeking = true;
                            }
                        }
                    }
                }
                was_paused = is_paused;
                let mut s = sh.lock().unwrap();
                if let Some(p) = pos {
                    s.pos = p;
                }
                if let Some(d) = dur {
                    s.duration = d;
                }
                if let Some(p) = paused {
                    s.paused = p;
                }
                if let Some(sk) = seeking {
                    s.seeking = sk;
                }
                // Because `keep-open=yes` holds the final frame instead of emitting EV_END_FILE,
                // watch mpv's `eof-reached` flag so episode auto-advance triggers cleanly at EOF.
                if !reloading_for_recovery && eof_reached && !is_seeking && s.frame_no > 0 {
                    s.ended = true;
                    s.status = "Finished.".into();
                } else if !file_ended_event && s.ended && !eof_reached {
                    s.ended = false;
                    s.status = "Playing".into();
                }
                if verbose_log && last_log.elapsed() >= Duration::from_secs(1) {
                    let dt_s = last_log.elapsed().as_secs_f64().max(0.001);
                    let bps = (cur_bytes.saturating_sub(last_log_bytes)) as f64 / dt_s;
                    last_log_bytes = cur_bytes;
                    last_log = Instant::now();
                    eprintln!(
                        "[victr-mpv] pos={:.2} apts={:?} avsync={:.2} paused={} seeking={} shuttle={} pcm={:.0}B/s",
                        s.pos, audio_pts, avsync, is_paused, is_seeking, shuttle_active, bps
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        audio.stop.store(true, Ordering::SeqCst);
        audio.set_paused(false);
        audio.clear();
        (lib.rc_free)(rc);
        (lib.terminate_destroy)(h);
        close_pipe(pcm_pipe.map(|(_, w)| (-1, w)));
        audio.clear();
        Ok(())
    }
}

// ------------------------------------------------------------------ pipes

#[cfg(unix)]
const POLLIN: i16 = 0x0001;
#[cfg(unix)]
const POLLERR: i16 = 0x0008;
#[cfg(unix)]
const POLLHUP: i16 = 0x0010;

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[cfg(unix)]
unsafe extern "C" {
    fn pipe(fds: *mut c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    #[cfg(target_os = "linux")]
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn ioctl(fd: c_int, request: std::ffi::c_ulong, ...) -> c_int;
}

#[cfg(target_os = "linux")]
fn pipe_readable_bytes(fd: c_int) -> usize {
    // FIONREAD = 0x541B on Linux: exact byte count currently buffered in the pipe.
    let mut avail: c_int = 0;
    if unsafe { ioctl(fd, 0x541B, &mut avail as *mut c_int) } == 0 && avail > 0 {
        avail as usize
    } else {
        0
    }
}
#[cfg(target_os = "macos")]
fn pipe_readable_bytes(fd: c_int) -> usize {
    // FIONREAD = _IOR('f', 127, int) = 0x4004667f on macOS/BSD.
    let mut avail: c_int = 0;
    if unsafe { ioctl(fd, 0x4004_667f, &mut avail as *mut c_int) } == 0 && avail > 0 {
        avail as usize
    } else {
        0
    }
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn pipe_readable_bytes(_fd: c_int) -> usize {
    0
}

#[cfg(target_os = "linux")]
fn size_audio_pipe_fd(fd: c_int) {
    // F_SETPIPE_SZ = 1031: mpv's `ao=pcm` hardcodes a 65,536-sample (262,144 B = 1.365 s)
    // initial device buffer burst on every start, seek, and track attach. A 4 KiB pipe blocked
    // mpv's core inside `fwrite()` for 1.34 s and left a ~1.3 s silence gap while A-V caught up.
    // Sizing the pipe to 512 KiB absorbs the initial burst with zero blocking and naturally
    // drains down to ~12 KiB (~60 ms) at steady state.
    unsafe { fcntl(fd, 1031, 524_288 as c_int) };
}
#[cfg(not(target_os = "linux"))]
fn size_audio_pipe_fd(_fd: c_int) {}

#[cfg(unix)]
fn make_pipe() -> Option<(c_int, c_int)> {
    let mut fds = [0 as c_int; 2];
    if unsafe { pipe(fds.as_mut_ptr()) } == 0 {
        size_audio_pipe_fd(fds[1]);
        Some((fds[0], fds[1]))
    } else {
        None
    }
}
#[cfg(not(unix))]
fn make_pipe() -> Option<(c_int, c_int)> {
    None
}

#[cfg(unix)]
fn close_pipe(p: Option<(c_int, c_int)>) {
    if let Some((r, w)) = p {
        unsafe {
            if r >= 0 {
                close(r);
            }
            if w >= 0 {
                close(w);
            }
        }
    }
}
#[cfg(not(unix))]
fn close_pipe(_p: Option<(c_int, c_int)>) {}

#[cfg(unix)]
fn fd_reader(fd: c_int) -> std::fs::File {
    use std::os::unix::io::FromRawFd;
    unsafe { std::fs::File::from_raw_fd(fd) }
}
#[cfg(not(unix))]
fn fd_reader(_fd: c_int) -> std::io::Empty {
    std::io::empty()
}


// ------------------------------------------------------------------ fallback: mpv command

/// Where the `mpv` program lives.
#[derive(Clone, PartialEq)]
enum Route {
    /// Next to us (normal desktop use — stores resolved binary path, e.g. `/opt/homebrew/bin/mpv` on macOS).
    Local(String),
    /// On the host system while running inside a Flatpak sandbox: started with
    /// `flatpak-spawn --host`. Pictures and sound still come back through pipes.
    Host,
}

fn quiet_ok(mut c: Command) -> bool {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn find_route() -> Option<Route> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "mpv",
            "/opt/homebrew/bin/mpv",
            "/usr/local/bin/mpv",
            "/Applications/mpv.app/Contents/MacOS/mpv",
            "/opt/local/bin/mpv",
        ]
    } else {
        &["mpv"]
    };
    for &bin in candidates {
        let mut local = Command::new(bin);
        local.arg("--version");
        if quiet_ok(local) {
            return Some(Route::Local(bin.to_string()));
        }
    }
    if std::path::Path::new("/.flatpak-info").exists() {
        let mut host = Command::new("flatpak-spawn");
        host.args(["--host", "mpv", "--version"]);
        if quiet_ok(host) {
            return Some(Route::Host);
        }
    }
    None
}

fn find_ffmpeg() -> Option<&'static str> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["ffmpeg", "/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/opt/local/bin/ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    for &bin in candidates {
        let mut c = Command::new(bin);
        c.arg("-version");
        if quiet_ok(c) {
            return Some(bin);
        }
    }
    None
}

fn mpv_command(route: &Route) -> Command {
    match route {
        Route::Local(bin) => Command::new(bin),
        Route::Host => {
            let mut c = Command::new("flatpak-spawn");
            // --watch-bus: the host mpv exits if we do
            c.args(["--host", "--watch-bus", "mpv"]);
            c
        }
    }
}

/// Stops an mpv process. SIGTERM first: flatpak-spawn forwards it to the real
/// mpv on the host (a hard kill would only stop the go-between).
fn kill_child(c: &mut Option<Child>) {
    if let Some(ch) = c.as_mut() {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: c_int, sig: c_int) -> c_int;
            }
            unsafe { kill(ch.id() as c_int, 15) };
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(500) {
                if let Ok(Some(_)) = ch.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = ch.kill();
        let _ = ch.wait();
    }
    *c = None;
}

const FPS: f64 = 60000.0 / 1001.0;

fn spawn_video(route: &Route, src: &str, start: f64, crop: bool, user_config: bool) -> std::io::Result<Child> {
    let fit = if crop {
        format!("scale={FW}:{FH}:force_original_aspect_ratio=increase,crop={FW}:{FH}")
    } else {
        format!("scale={FW}:{FH}:force_original_aspect_ratio=decrease,pad={FW}:{FH}:-1:-1")
    };
    // Prefer `ffmpeg` for raw RGBA video piping when available locally (modern mpv 0.38+
    // builds on macOS/Homebrew often drop or break `--of=rawvideo --o=-`).
    if matches!(route, Route::Local(_)) {
        if let Some(ff) = find_ffmpeg() {
            let mut c = Command::new(ff);
            c.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
            if start > 0.05 {
                c.args(["-ss", &format!("{start:.3}")]);
            }
            c.args([
                "-i",
                src,
                "-an",
                "-sn",
                "-vf",
                &format!("{fit},fps=60000/1001,format=rgba"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            if let Ok(child) = c.spawn() {
                return Ok(child);
            }
        }
    }
    let mut c = mpv_command(route);
    c.arg(src);
    if !user_config {
        c.arg("--no-config");
    }
    if matches!(route, Route::Local(_)) {
        if let Some(yt) = crate::sys_check::find_yt_dlp() {
            c.arg(format!("--script-opts-append=ytdl_hook-ytdl_path={}", yt.to_string_lossy()));
        }
    }
    c.arg("--really-quiet")
        .arg("--no-terminal")
        .arg("--no-audio")
        .arg("--hwdec=no")
        .arg(format!("--start={start}"))
        // one picture per TV field (59.94 per second)
        .arg(format!("--vf=lavfi=[{fit},fps=60000/1001,format=rgba]"))
        .arg("--of=rawvideo")
        .arg("--ovc=rawvideo")
        .arg("--o=-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

fn spawn_audio(route: &Route, src: &str, start: f64, volume: f64, user_config: bool, audio: &Audio) -> Option<Child> {
    let mut c = mpv_command(route);
    c.arg(src);
    if !user_config {
        c.arg("--no-config");
    }
    if matches!(route, Route::Local(_)) {
        if let Some(yt) = crate::sys_check::find_yt_dlp() {
            c.arg(format!("--script-opts-append=ytdl_hook-ytdl_path={}", yt.to_string_lossy()));
        }
    }
    c.arg("--really-quiet")
        .arg("--no-terminal")
        .arg("--no-video")
        .arg(format!("--start={start}"))
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if cfg!(target_os = "linux") && audio.ring.is_some() {
        c.args([
            "--ao=pcm",
            "--ao-pcm-file=/dev/stdout",
            "--ao-pcm-waveheader=no",
            "--audio-format=s16",
            "--audio-samplerate=48000",
            "--audio-channels=stereo",
            "--audio-buffer=0.15",
        ])
        .stdout(Stdio::piped());
    } else {
        c.arg(format!("--volume={volume:.0}")).stdout(Stdio::null());
    }
    let mut child = c.spawn().ok()?;
    if let Some(out) = child.stdout.take() {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::io::AsRawFd;
            size_audio_pipe_fd(out.as_raw_fd());
        }
        audio.pump(out);
    }
    Some(child)
}

#[allow(clippy::too_many_arguments)]
fn run_cli(
    src: &str,
    mut volume: f64,
    mut crop: bool,
    first_start: f64,
    user_config: bool,
    rx: &Receiver<Cmd>,
    sh: &Arc<Mutex<Shared>>,
    lib_err: &str,
    audio: &Audio,
) -> Result<(), String> {
    let route = find_route().ok_or_else(|| {
        format!("Couldn't find mpv ({lib_err}, and no `mpv` program, here or on your system). Install mpv and try again.")
    })?;
    let frame_len = FW * FH * 4;
    let mut start = first_start.max(0.0);
    let mut paused = false;
    'restart: loop {
        // paused: nothing runs; wait for play/seek/stop
        while paused {
            sh.lock().unwrap().paused = true;
            match rx.recv() {
                Ok(Cmd::TogglePause) | Ok(Cmd::Key(_)) => paused = false,
                Ok(Cmd::SetPaused(p)) => paused = p,
                Ok(Cmd::Seek(d)) | Ok(Cmd::SeekFast(d)) => {
                    start = (start + d).max(0.0);
                    sh.lock().unwrap().pos = start;
                }
                Ok(Cmd::SeekAbs(t)) => {
                    start = t.max(0.0);
                    sh.lock().unwrap().pos = start;
                }
                Ok(Cmd::Speed(_)) | Ok(Cmd::SetShuttle(_)) => {}
                Ok(Cmd::Volume(v)) => volume = v,
                Ok(Cmd::AudioDelay(_)) | Ok(Cmd::CycleAudio) | Ok(Cmd::CycleSub) => {}
                Ok(Cmd::Crop(c)) => crop = c,
                #[cfg(test)]
                Ok(Cmd::ForceReloadAt(_)) => {}
                Ok(Cmd::Stop) | Err(_) => return Ok(()),
            }
        }
        let mut video = Some(spawn_video(&route, src, start, crop, user_config).map_err(|e| format!("Couldn't start mpv: {e}"))?);
        audio.clear();
        let mut audio_p = spawn_audio(&route, src, start, volume, user_config, audio);
        let mut out = video.as_mut().unwrap().stdout.take().unwrap();
        {
            let mut s = sh.lock().unwrap();
            s.backend = match (&route, audio.ring.is_some()) {
                (Route::Local(_), true) => "mpv program, sound through the TV",
                (Route::Local(_), false) => "mpv program",
                (Route::Host, true) => "your system's mpv (from the sandbox), sound through the TV",
                (Route::Host, false) => "your system's mpv (from the sandbox)",
            };
            s.status = "Playing".into();
            s.ended = false;
            s.paused = false;
            s.pos = start;
        }
        // read frames on a helper thread so pausing/stopping stays responsive
        let (ftx, frx) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            loop {
                let mut buf = vec![0u8; frame_len];
                if out.read_exact(&mut buf).is_err() {
                    break;
                }
                if ftx.send(buf).is_err() {
                    break;
                }
            }
        });
        let t0 = Instant::now();
        let mut shown = 0u64;
        let mut got_any = false;
        loop {
            while let Ok(c) = rx.try_recv() {
                // the mpv program can't take key presses here: map mpv's usual default keys
                let c = match c {
                    Cmd::Key(k) => match k.as_str() {
                        "SPACE" | "p" => Cmd::TogglePause,
                        "LEFT" => Cmd::Seek(-5.0),
                        "RIGHT" => Cmd::Seek(5.0),
                        "UP" => Cmd::Seek(60.0),
                        "DOWN" => Cmd::Seek(-60.0),
                        "q" => Cmd::Stop,
                        _ => continue,
                    },
                    other => other,
                };
                let pos = sh.lock().unwrap().pos;
                match c {
                    Cmd::Key(_) => {}
                    Cmd::Stop => {
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        return Ok(());
                    }
                    Cmd::TogglePause => {
                        // pause by stopping both processes and remembering the position
                        start = pos;
                        paused = true;
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        audio.clear();
                        continue 'restart;
                    }
                    Cmd::SetPaused(p) => {
                        if p {
                            start = pos;
                            paused = true;
                            kill_child(&mut video);
                            kill_child(&mut audio_p);
                            audio.clear();
                            continue 'restart;
                        }
                    }
                    Cmd::Speed(_) | Cmd::SetShuttle(_) => {}
                    Cmd::Seek(d) | Cmd::SeekFast(d) => {
                        start = (pos + d).max(0.0);
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        continue 'restart;
                    }
                    Cmd::SeekAbs(t) => {
                        start = t.max(0.0);
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        continue 'restart;
                    }
                    Cmd::Volume(v) => volume = v,
                    Cmd::AudioDelay(_) | Cmd::CycleAudio | Cmd::CycleSub => {}
                    Cmd::Crop(c) => {
                        crop = c;
                        start = pos;
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        continue 'restart;
                    }
                    #[cfg(test)]
                    Cmd::ForceReloadAt(_) => {}
                }
            }
            // pace frames at 59.94 per second against the wall clock (the sound process runs on its own)
            let due = (t0.elapsed().as_secs_f64() * FPS) as u64;
            if shown <= due {
                match frx.recv_timeout(Duration::from_millis(500)) {
                    Ok(f) => {
                        got_any = true;
                        shown += 1;
                        publish(sh, f);
                        sh.lock().unwrap().pos = start + shown as f64 / FPS;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => {
                        kill_child(&mut video);
                        kill_child(&mut audio_p);
                        let mut s = sh.lock().unwrap();
                        s.ended = true;
                        s.status = if got_any {
                            "Finished.".into()
                        } else if route == Route::Host {
                            "mpv couldn't play that. Files must be somewhere your system can see (e.g. your home folder).".into()
                        } else {
                            "mpv couldn't play that (check the path or URL).".into()
                        };
                        return Ok(());
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_mpv_sound_reaches_the_tv() {
        let Some(route) = find_route() else { return };
        let ring = AudioRing::new();
        let session = ring.begin_session();
        let audio = Audio::new(Some(ring.clone()), session, Arc::new(AtomicBool::new(false)));
        let mut child = spawn_audio(&route, "av://lavfi:sine=frequency=440:duration=2", 0.0, 100.0, false, &audio);
        assert!(child.is_some(), "mpv should start");
        let t = Instant::now();
        let mut got = 0;
        while t.elapsed() < Duration::from_secs(8) {
            got = ring.len();
            if got > 2000 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        audio.stop.store(true, Ordering::SeqCst);
        kill_child(&mut child);
        println!("route {:?}, samples in ring: {got}", route == Route::Host);
        assert!(got > 2000);
    }

    #[test]
    fn libmpv_keep_open_sets_ended_at_eof() {
        let player = Player::start(
            "av://lavfi:color=c=blue:s=160x120:d=0.4:r=15",
            StartOpts {
                volume: 0.0,
                crop: false,
                start: 0.0,
                user_config: false,
                audio_delay: 0.0,
                audio_lang: "eng,en".into(),
                sub_lang: "eng,en".into(),
            },
            None,
        );
        let t = Instant::now();
        let mut saw_frame = false;
        let mut saw_ended = false;
        while t.elapsed() < Duration::from_secs(6) {
            let sh = player.shared.lock().unwrap();
            if sh.frame_no > 0 {
                saw_frame = true;
            }
            if sh.ended {
                saw_ended = true;
                break;
            }
            if !sh.running {
                break;
            }
            drop(sh);
            std::thread::sleep(Duration::from_millis(40));
        }
        if saw_frame {
            assert!(saw_ended, "keep-open=yes playback must set ended=true when eof-reached fires");
        }
    }

    #[test]
    fn formats_audio_and_sub_track_osd_labels() {
        assert_eq!(format_track_osd("SUB", Some("no"), None, None), "SUB: OFF");
        assert_eq!(format_track_osd("AUDIO", Some("2"), Some("eng"), None), "AUDIO 2: ENG");
        assert_eq!(
            format_track_osd("SUB", Some("1"), Some("eng"), Some("Forced")),
            "SUB 1: ENG (Forced)"
        );
        assert_eq!(format_track_osd("AUDIO", Some("1"), None, Some("Commentary")), "AUDIO 1: Commentary");
    }

    #[test]
    fn restore_aid_preserves_selected_track_and_reload_options() {
        assert_eq!(resolve_restore_aid(None), "auto");
        assert_eq!(resolve_restore_aid(Some("")), "auto");
        assert_eq!(resolve_restore_aid(Some("2")), "2");
        assert_eq!(resolve_restore_aid(Some("no")), "no");

        assert_eq!(format_reload_options(Some(12.345), None), "start=12.35");
        assert_eq!(format_reload_options(Some(12.345), Some("auto")), "start=12.35");
        assert_eq!(format_reload_options(Some(12.345), Some("2")), "start=12.35,aid=2");
        assert_eq!(format_reload_options(None, Some("2")), "aid=2");
        assert_eq!(format_reload_options(None, None), "");
    }

    #[test]
    fn stall_recovery_escalates_and_caps_at_reload() {
        let mut attempts = 0;
        assert_eq!(next_stall_recovery(&mut attempts, true), Some(StallRecoveryAction::SeekTogether));
        assert_eq!(attempts, 1);
        assert_eq!(next_stall_recovery(&mut attempts, true), Some(StallRecoveryAction::ReloadSource));
        assert_eq!(attempts, 2);
        assert_eq!(next_stall_recovery(&mut attempts, true), None);
        assert_eq!(attempts, 2);

        let mut live_attempts = 0;
        assert_eq!(
            next_stall_recovery(&mut live_attempts, false),
            Some(StallRecoveryAction::BounceAudioTrack)
        );
        assert_eq!(live_attempts, 1);
        assert_eq!(
            next_stall_recovery(&mut live_attempts, false),
            Some(StallRecoveryAction::ReloadSource)
        );
        assert_eq!(live_attempts, 2);
        assert_eq!(next_stall_recovery(&mut live_attempts, false), None);

        assert!(end_file_should_mark_ended(0 /* EOF */, false));
        assert!(end_file_should_mark_ended(0 /* EOF */, true));
        assert!(end_file_should_mark_ended(END_FILE_REASON_ERROR, true));
        assert!(!end_file_should_mark_ended(END_FILE_REASON_STOP, true));
        assert!(end_file_should_mark_ended(END_FILE_REASON_STOP, false));
        assert!(!end_file_should_mark_ended(END_FILE_REASON_REDIRECT, false));
    }

    #[test]
    fn libmpv_recovery_reload_keeps_ended_false_and_resumes_audio() {
        let Some(ff) = find_ffmpeg() else { return };
        let tmp = std::env::temp_dir().join(format!("victr_test_reload_{}.mkv", std::process::id()));
        let mk = Command::new(ff)
            .args([
                "-y", "-nostdin", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "color=c=blue:s=160x120:d=15:r=15",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=15:sample_rate=48000",
                "-c:v", "mpeg2video",
                "-c:a", "aac",
            ])
            .arg(&tmp)
            .status();
        let Ok(st) = mk else { return };
        if !st.success() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        let ring = AudioRing::new();
        let player = Player::start(
            &tmp.to_string_lossy(),
            StartOpts {
                volume: 100.0,
                crop: false,
                start: 0.0,
                user_config: false,
                audio_delay: 0.0,
                audio_lang: "eng,en".into(),
                sub_lang: "eng,en".into(),
            },
            Some(ring.clone()),
        );
        // Wait for initial playback to start producing video + audio.
        let t0 = Instant::now();
        let mut started = false;
        while t0.elapsed() < Duration::from_secs(6) {
            let sh = player.shared.lock().unwrap();
            if sh.frame_no > 0 && ring.len() > 1000 {
                started = true;
                break;
            }
            drop(sh);
            std::thread::sleep(Duration::from_millis(25));
        }
        if started {
            // Trigger the exact Attempt-2 `loadfile ... replace -1 start=7.50` reload path.
            let _ = player.tx.send(Cmd::ForceReloadAt(7.5));
            let t1 = Instant::now();
            let mut resumed_near_target = false;
            let mut saw_ended = false;
            while t1.elapsed() < Duration::from_secs(5) {
                let sh = player.shared.lock().unwrap();
                if sh.ended {
                    saw_ended = true;
                    break;
                }
                if sh.pos >= 6.5 && !sh.seeking && ring.len() > 1000 {
                    resumed_near_target = true;
                    break;
                }
                drop(sh);
                std::thread::sleep(Duration::from_millis(15));
            }
            assert!(!saw_ended, "recovery `loadfile replace` must NOT set `ended=true` (would skip to next episode)");
            assert!(resumed_near_target, "recovery reload should resume near start=7.5s with active audio");
        }
        drop(player);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn libmpv_shuttle_preserves_non_default_audio_track() {
        let Some(ff) = find_ffmpeg() else { return };
        let tmp = std::env::temp_dir().join(format!("victr_test_dual_audio_{}.mkv", std::process::id()));
        let mk = Command::new(ff)
            .args([
                "-y",
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:d=3:r=15",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=3",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:1",
                "language=jpn",
                "-c:v",
                "mpeg2video",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&tmp)
            .status();
        let Ok(st) = mk else { return };
        if !st.success() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }

        let ring = AudioRing::new();
        let player = Player::start(
            &tmp.to_string_lossy(),
            StartOpts {
                volume: 0.0,
                crop: false,
                start: 0.0,
                user_config: false,
                audio_delay: 0.0,
                audio_lang: "eng,en".into(),
                sub_lang: "eng,en".into(),
            },
            Some(ring),
        );
        // Wait for first frame so libmpv has loaded tracks.
        let t = Instant::now();
        let mut ready = false;
        while t.elapsed() < Duration::from_secs(6) {
            let sh = player.shared.lock().unwrap();
            if sh.frame_no > 0 {
                ready = true;
                break;
            }
            if !sh.running {
                break;
            }
            drop(sh);
            std::thread::sleep(Duration::from_millis(25));
        }
        if ready {
            // Switch from default track 1 (ENG) to track 2 (JPN).
            let seq0 = player.shared.lock().unwrap().track_osd_seq;
            player.cycle_audio();
            let t1 = Instant::now();
            let mut osd1 = String::new();
            while t1.elapsed() < Duration::from_secs(3) {
                let sh = player.shared.lock().unwrap();
                if sh.track_osd_seq != seq0 {
                    osd1 = sh.track_osd.clone();
                    break;
                }
                drop(sh);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(osd1.starts_with("AUDIO 2:"), "expected track 2 after first cycle, got {osd1:?}");

            // Engage FF shuttle (4x -> 8x -> RW -4x) and return to normal playback.
            player.set_shuttle(4.0);
            std::thread::sleep(Duration::from_millis(80));
            player.set_shuttle(8.0);
            std::thread::sleep(Duration::from_millis(80));
            player.set_shuttle(-4.0);
            std::thread::sleep(Duration::from_millis(80));
            player.set_shuttle(0.0);
            std::thread::sleep(Duration::from_millis(150));

            // If track 2 was preserved, cycling once more advances past track 2 to AUDIO: OFF
            // (whereas resetting to track 1 would cycle right back to AUDIO 2).
            let seq1 = player.shared.lock().unwrap().track_osd_seq;
            player.cycle_audio();
            let t2 = Instant::now();
            let mut osd2 = String::new();
            while t2.elapsed() < Duration::from_secs(3) {
                let sh = player.shared.lock().unwrap();
                if sh.track_osd_seq != seq1 {
                    osd2 = sh.track_osd.clone();
                    break;
                }
                drop(sh);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(osd2, "AUDIO: OFF", "track 2 should stay selected after shuttle instead of resetting to track 1");
        }
        drop(player);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn av_sync_after_seek_and_shuttle() {
        let Some(ff) = find_ffmpeg() else { return };
        let tmp = std::env::temp_dir().join(format!("victr_test_avsync_{}.mkv", std::process::id()));
        // 120s video with 5s GOP (`-g 150`, like real TV shows) and linear frequency chirp
        // `f(t) = 200 + 30*t` Hz so we can measure exact audio timestamp up to 120s.
        let mk = Command::new(ff)
            .args([
                "-y", "-nostdin", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "testsrc=s=160x120:r=30:d=120",
                "-f", "lavfi", "-i", "aevalsrc=sin(2*PI*(200*t+15*t*t)):d=120:s=48000",
                "-c:v", "mpeg2video", "-g", "150",
                "-c:a", "aac",
            ])
            .arg(&tmp)
            .status();
        let Ok(st) = mk else { return };
        if !st.success() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        let ring = AudioRing::new();
        let stop_sink = Arc::new(AtomicBool::new(false));
        let ring_c = ring.clone();
        let stop_c = stop_sink.clone();
        let measured_audio_t = Arc::new(Mutex::new((0.0f64, 0usize)));
        let measured_c = measured_audio_t.clone();
        let sink = std::thread::spawn(move || {
            let mut proc = crate::audio::Processor::new();
            let params = crate::audio::AudioParams { enabled: true, power_on: true, warm: 1.0, volume: 1.0, ..Default::default() };
            let mut out = vec![0i16; crate::audio::BLOCK * 2];
            let block_dur = Duration::from_secs_f64(crate::audio::BLOCK as f64 / crate::audio::RATE as f64);
            let mut next = Instant::now();
            let mut ring_hist = Vec::with_capacity(5120);
            let mut all_blocks_active = true;
            while !stop_c.load(Ordering::Relaxed) {
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                }
                next += block_dur;
                proc.process(&params, &ring_c, &mut out);
                let mut block_sq = 0.0f32;
                for f in 0..crate::audio::BLOCK {
                    let s = out[f * 2] as f32 / 32768.0;
                    block_sq += s * s;
                    ring_hist.push(s);
                }
                let block_rms = (block_sq / crate::audio::BLOCK as f32).sqrt();
                if block_rms < 0.30 {
                    all_blocks_active = false;
                }
                if ring_hist.len() >= 4800 {
                    let rms: f32 = (ring_hist.iter().map(|x| x * x).sum::<f32>() / ring_hist.len() as f32).sqrt();
                    let t_est = if all_blocks_active && rms > 0.40 {
                        let mut zc = 0usize;
                        for k in 1..ring_hist.len() {
                            if ring_hist[k - 1] <= 0.0 && ring_hist[k] > 0.0 {
                                zc += 1;
                            }
                        }
                        let freq = zc as f64 * (48000.0 / ring_hist.len() as f64);
                        (freq - 200.0) / 30.0
                    } else {
                        -1.0
                    };
                    *measured_c.lock().unwrap() = (t_est, (rms * 1000.0) as usize);
                    ring_hist.clear();
                    all_blocks_active = true;
                }
            }
        });

        let player = Player::start(
            &tmp.to_string_lossy(),
            StartOpts {
                volume: 100.0,
                crop: false,
                start: 10.0,
                user_config: false,
                audio_delay: 0.0,
                audio_lang: "eng,en".into(),
                sub_lang: "eng,en".into(),
            },
            Some(ring.clone()),
        );
        // Sample `apos - vpos` until `max_wait_ms` and verify settled samples (`rms >= 450`,
        // clean tone above noise floor) stay within 0.75s of video position.
        let assert_sync = |label: &str, max_wait_ms: u64, settle_after_ms: u64| {
            let t0 = Instant::now();
            let mut valid = 0usize;
            while t0.elapsed() < Duration::from_millis(max_wait_ms) {
                std::thread::sleep(Duration::from_millis(250));
                let sh = player.shared.lock().unwrap();
                let (vpos, paused, seeking) = (sh.pos, sh.paused, sh.seeking);
                drop(sh);
                let (apos, rms) = *measured_audio_t.lock().unwrap();
                let diff = if apos >= 0.0 { apos - vpos } else { f64::NAN };
                eprintln!(
                    "[SYNC {label}] ms={:4} vpos={vpos:6.2} apos={apos:6.2} (A-V={diff:+6.2}s) rms={rms} paused={paused} seeking={seeking} ring_len={}",
                    t0.elapsed().as_millis(),
                    ring.len()
                );
                if !paused
                    && !seeking
                    && t0.elapsed() >= Duration::from_millis(settle_after_ms)
                    && apos >= 0.0
                    && rms >= 450
                {
                    assert!(
                        diff.abs() < 0.75,
                        "A/V desync in phase `{label}` at ms={}: vpos={vpos:.2}s, apos={apos:.2}s, A-V={diff:+.2}s",
                        t0.elapsed().as_millis()
                    );
                    valid += 1;
                }
            }
            assert!(
                valid >= 3,
                "phase `{label}` only produced {valid} settled audio samples (expected >= 3)"
            );
        };

        assert_sync("init", 1800, 600);

        // 1. Rapid coalesced relative seeks (LEFT/RIGHT arrow keys) & staggered seeks (> 90ms apart).
        eprintln!("=== rapid 4x seek(+5) ===");
        for _ in 0..4 {
            player.seek(5.0);
            std::thread::sleep(Duration::from_millis(40));
        }
        assert_sync("rapid_4x_seek_fwd", 2000, 750);

        eprintln!("=== staggered 3x seek(+5, 220ms apart) ===");
        for _ in 0..3 {
            player.seek(5.0);
            std::thread::sleep(Duration::from_millis(220));
        }
        assert_sync("staggered_3x_seek_fwd", 2000, 750);

        eprintln!("=== rapid 3x seek(-5) ===");
        for _ in 0..3 {
            player.seek(-5.0);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_sync("rapid_3x_seek_back", 2000, 750);

        // 2. Direct mpv key seeks (LEFT/RIGHT if triggered via Cmd::Key).
        eprintln!("=== 3x key(RIGHT) ===");
        for _ in 0..3 {
            player.key("RIGHT");
            std::thread::sleep(Duration::from_millis(120));
        }
        assert_sync("key_3x_right", 2200, 750);

        // 3. Paused seek -> resume.
        eprintln!("=== paused seek(+10) -> resume ===");
        player.set_paused(true);
        std::thread::sleep(Duration::from_millis(150));
        player.seek(-15.0);
        std::thread::sleep(Duration::from_millis(250));
        player.set_paused(false);
        assert_sync("paused_seek_resume", 2200, 750);

        // 4. Forward shuttle 4x -> 8x -> 0.0.
        eprintln!("=== shuttle 4x -> 8x -> 0.0 ===");
        player.set_shuttle(4.0);
        std::thread::sleep(Duration::from_millis(1200));
        player.set_shuttle(8.0);
        std::thread::sleep(Duration::from_millis(1200));
        player.set_shuttle(0.0);
        assert_sync("after_4x_8x_shuttle", 2200, 750);

        // 5. Reverse shuttle -8x -> play + immediate seek.
        eprintln!("=== shuttle -8x RW steps -> play + seek(+5) ===");
        player.set_shuttle(-8.0);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(160));
            player.seek_fast(-2.0);
        }
        player.set_shuttle(0.0);
        player.seek(5.0);
        assert_sync("after_RW_then_seek", 2500, 1000);

        drop(player);
        stop_sink.store(true, Ordering::SeqCst);
        let _ = sink.join();
        let _ = std::fs::remove_file(&tmp);
    }
}
