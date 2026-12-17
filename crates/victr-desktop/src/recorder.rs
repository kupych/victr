//! FFmpeg Video Recorder (Live In-App `Ctrl+R`) & Deterministic Headless Offline Renderer
//! (`victr --render show.json -o out.mp4`).
//!
//! Outputs crisp, universally compatible H.264 `.mp4` (`yuv420p`, `+faststart`, 320 kbps AAC)
//! ready to drop straight into DaVinci Resolve, Final Cut, Premiere, CapCut, or alongside
//! iPhone 15 Pro Max / Insta360 X5 footage.

use crate::audio::{AudioEngine, AudioParams, AudioRing, Processor, RATE as AUDIO_RATE};
use crate::director::{
    DirectorAction, DirectorRuntime, ShowScript, ShowSource, ViewControl, parse_pattern_name,
    resolve_preset_by_name,
};
use crate::nes::cart::CartBusState;
use crate::nes::cpu::Nes;
use crate::nes::ntsc::{NES_H, NES_W, NesNtscEncoder, render_dac_rgba_fallback};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use victr_core::badge;
use victr_core::gpu::{CaptureStage, FrameInput, Gpu};
use victr_core::osd::TvOsd;
use victr_core::settings::{self, Input, Pattern, Settings};
use victr_core::sim::Sim;

/// Returns a timestamped default output path under `~/Videos/victr_YYYYMMDD_HHMMSS.mp4`.
pub fn default_recording_path() -> PathBuf {
    let dir = std::env::var_os("HOME")
        .map(|h| {
            let home = PathBuf::from(h);
            let p = home.join("Videos");
            if p.is_dir() { p } else { home }
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    dir.join(format!("victr_{ts}.mp4"))
}

// ------------------------------------------------------------------ Live In-App Recorder

pub struct LiveRecorder {
    pub out_path: PathBuf,
    tmp_video_path: PathBuf,
    tmp_audio_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub started_at: Instant,
    pub frames_written: u64,
    pub dropped_frames: u64,
    last_frame: Option<Arc<Vec<u8>>>,
    tx: Option<SyncSender<Arc<Vec<u8>>>>,
    join: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl LiveRecorder {
    pub fn start(
        out_path: PathBuf,
        width: u32,
        height: u32,
        fps: u32,
        audio: Option<&AudioEngine>,
    ) -> Result<Self, String> {
        let w = (width & !1).max(4);
        let h = (height & !1).max(4);
        let fps = fps.clamp(15, 120);
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let stem = out_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("victr_rec");
        let tmp_dir = out_path.parent().unwrap_or_else(|| Path::new("."));
        let tmp_video_path = tmp_dir.join(format!(".{stem}_vid.mp4"));
        let tmp_audio_path = tmp_dir.join(format!(".{stem}_aud.s16le"));

        let mut child = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{w}x{h}"),
                "-r",
                &fps.to_string(),
                "-i",
                "pipe:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "17",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(&tmp_video_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't start ffmpeg (is ffmpeg installed?): {e}"))?;

        let mut stdin = child.stdin.take().ok_or("ffmpeg stdin unavailable")?;
        if let Some(eng) = audio {
            if let Ok(f) = File::create(&tmp_audio_path) {
                eng.set_rec_tap(f);
            }
        }
        // Anchor wall-clock right when the audio tap opens so video CFR frames stay locked to audio!
        let started_at = Instant::now();

        let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(16);
        let join = std::thread::spawn(move || {
            while let Ok(frame) = rx.recv() {
                if let Err(e) = stdin.write_all(&frame) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("ffmpeg video pipe closed: {e}"));
                }
            }
            drop(stdin);
            let out = child.wait_with_output().map_err(|e| e.to_string())?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(format!("ffmpeg encode failed: {}", err.trim()));
            }
            Ok(())
        });

        Ok(Self {
            out_path,
            tmp_video_path,
            tmp_audio_path,
            width: w,
            height: h,
            fps,
            started_at,
            frames_written: 0,
            dropped_frames: 0,
            last_frame: None,
            tx: Some(tx),
            join: Some(join),
        })
    }

    /// Returns `true` when wall-clock time has reached the next target CFR frame slot
    /// (prevents high-refresh 120/144/240Hz monitors from over-capturing into slow-motion video).
    pub fn needs_frame_now(&self) -> bool {
        let elapsed_frames = (self.started_at.elapsed().as_secs_f64() * self.fps as f64).floor() as u64;
        elapsed_frames >= self.frames_written
    }

    /// Wall-clock-paced CFR push: emits `frame` for every elapsed frame slot (duplicating via
    /// zero-copy `Arc` only if a render hitch occurred) so video duration stays locked 1:1 with
    /// the 48 kHz live audio tap regardless of monitor Hz or transient frame hitches.
    pub fn push_frame(&mut self, w: u32, h: u32, rgba: Arc<Vec<u8>>) {
        if w != self.width || h != self.height {
            self.dropped_frames += 1;
            return;
        }
        let target_total = ((self.started_at.elapsed().as_secs_f64() * self.fps as f64).round() as u64).max(1);
        if target_total <= self.frames_written {
            return;
        }
        let repeats = (target_total - self.frames_written).min(8);
        self.last_frame = Some(rgba.clone());
        if let Some(ref tx) = self.tx {
            for _ in 0..repeats {
                match tx.try_send(rgba.clone()) {
                    Ok(()) => self.frames_written += 1,
                    Err(TrySendError::Full(_)) => {
                        self.dropped_frames += 1;
                        break;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        self.dropped_frames += 1;
                        break;
                    }
                }
            }
        }
    }

    pub fn stop(mut self, audio: Option<&AudioEngine>) -> Result<PathBuf, String> {
        // Pad any final fractional wall-clock frames before closing the audio tap so tail aligns cleanly.
        if let (Some(frame), Some(tx)) = (self.last_frame.take(), self.tx.as_ref()) {
            let target_total = (self.started_at.elapsed().as_secs_f64() * self.fps as f64).round() as u64;
            let pad = target_total.saturating_sub(self.frames_written).min(8);
            for _ in 0..pad {
                if tx.try_send(frame.clone()).is_ok() {
                    self.frames_written += 1;
                } else {
                    break;
                }
            }
        }
        if let Some(eng) = audio {
            eng.clear_rec_tap();
        }
        // Close channel so background thread closes ffmpeg stdin and finishes encoding
        self.tx.take();
        if let Some(j) = self.join.take() {
            match j.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let _ = std::fs::remove_file(&self.tmp_video_path);
                    let _ = std::fs::remove_file(&self.tmp_audio_path);
                    return Err(e);
                }
                Err(_) => return Err("recorder thread panicked".into()),
            }
        }

        let has_audio = std::fs::metadata(&self.tmp_audio_path)
            .map(|m| m.len() > 4096)
            .unwrap_or(false);
        if has_audio {
            mux_video_and_s16le(&self.tmp_video_path, &self.tmp_audio_path, &self.out_path)?;
            let _ = std::fs::remove_file(&self.tmp_video_path);
            let _ = std::fs::remove_file(&self.tmp_audio_path);
        } else {
            let _ = std::fs::remove_file(&self.tmp_audio_path);
            std::fs::rename(&self.tmp_video_path, &self.out_path)
                .map_err(|e| format!("Couldn't move recorded video: {e}"))?;
        }
        Ok(self.out_path)
    }
}

fn mux_video_and_s16le(video_path: &Path, audio_path: &Path, out_path: &Path) -> Result<(), String> {
    let out = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(video_path)
        .args([
            "-f",
            "s16le",
            "-ar",
            &AUDIO_RATE.to_string(),
            "-ac",
            "2",
            "-i",
        ])
        .arg(audio_path)
        .args([
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "320k",
            "-shortest",
            "-movflags",
            "+faststart",
        ])
        .arg(out_path)
        .output()
        .map_err(|e| format!("ffmpeg mux failed to launch: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg mux failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ Live Video Output (V4L2 Virtual Cam / OBS Stream)

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoOutKind {
    /// Linux `v4l2loopback` virtual camera device (e.g. `"/dev/video10"`).
    VirtualCam(String),
    /// Low-latency live network stream for OBS Media Source / VLC / LAN (e.g. `"udp://127.0.0.1:1234?pkt_size=1316"`, `"rtmp://..."`, `"srt://..."`).
    NetworkStream(String),
}

impl VideoOutKind {
    pub fn label(&self) -> String {
        match self {
            VideoOutKind::VirtualCam(dev) => format!("Virtual Cam ({dev})"),
            VideoOutKind::NetworkStream(url) => format!("Stream ({url})"),
        }
    }

    #[cfg(test)]
    pub fn ffmpeg_output_args(&self) -> Vec<String> {
        self.ffmpeg_output_args_for(CaptureStage::FullCrt, false)
    }

    pub fn ffmpeg_output_args_for(&self, stage: CaptureStage, with_audio: bool) -> Vec<String> {
        match self {
            VideoOutKind::VirtualCam(dev) => vec![
                "-vf".into(),
                "format=yuv420p".into(),
                "-f".into(),
                "v4l2".into(),
                dev.clone(),
            ],
            VideoOutKind::NetworkStream(url) => {
                let low = url.trim().to_ascii_lowercase();
                let fmt = if low.starts_with("rtmp://") || low.starts_with("rtmps://") {
                    "flv"
                } else {
                    "mpegts"
                };
                // Real CRT 640x480 mode uses Main@3.1 H.264 with `veryfast` (~6 Mbps) so even an
                // original Raspberry Pi 1 (VideoCore IV hardware decoder) decodes 480p cleanly
                // without macroblocking on RF snow / VHS grain, while a tight VBV buffer +
                // slice-threaded zerolatency settings keep end-to-end UDP lag minimal.
                let (preset, bv, maxrate, bufsize) = if stage.is_real_crt() {
                    ("veryfast", "6000k", "7500k", "600k")
                } else {
                    ("ultrafast", "8000k", "10000k", "1000k")
                };
                let mut args = vec![
                    "-map".into(),
                    "0:v:0".into(),
                ];
                if with_audio {
                    // Use native broadcast MP2 (192k) on MPEG-TS: ~28 ms lower latency than AAC,
                    // zero priming-frame negative PTS, and negligible CPU on Raspberry Pi 1.
                    // Keep AAC (128k) for RTMP/FLV where MP2 isn't standard.
                    let (acodec, abitrate) = if fmt == "mpegts" {
                        ("mp2", "192k")
                    } else {
                        ("aac", "128k")
                    };
                    args.extend([
                        "-map".into(),
                        "1:a:0".into(),
                        "-c:a".into(),
                        acodec.into(),
                        "-b:a".into(),
                        abitrate.into(),
                    ]);
                }
                args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-profile:v".into(),
                    "main".into(),
                    "-level".into(),
                    "3.1".into(),
                    "-preset".into(),
                    preset.into(),
                    "-tune".into(),
                    "zerolatency".into(),
                    "-b:v".into(),
                    bv.into(),
                    "-maxrate".into(),
                    maxrate.into(),
                    "-bufsize".into(),
                    bufsize.into(),
                    "-g".into(),
                    "15".into(),
                    "-keyint_min".into(),
                    "15".into(),
                    "-sc_threshold".into(),
                    "0".into(),
                    "-x264-params".into(),
                    "sliced-threads=1:rc-lookahead=0:sync-lookahead=0:bframes=0:repeat-headers=1:annexb=1".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-flush_packets".into(),
                    "1".into(),
                    "-muxdelay".into(),
                    "0".into(),
                    "-muxpreload".into(),
                    "0".into(),
                    "-max_interleave_delta".into(),
                    "1000".into(),
                ]);
                if fmt == "mpegts" {
                    // Positive TS offset prevents AAC's -1024 sample priming frame from wrapping
                    // 33-bit unsigned MPEG-TS PTS (95443.7s -> 0s), which otherwise forces mpv to
                    // reset playback on connect. Frequent PAT/PMT + PCR lets receivers lock fast.
                    args.extend([
                        "-output_ts_offset".into(),
                        "0.05".into(),
                        "-mpegts_flags".into(),
                        "+resend_headers".into(),
                        "-pcr_period".into(),
                        "20".into(),
                        "-pat_period".into(),
                        "0.1".into(),
                    ]);
                }
                args.extend([
                    "-f".into(),
                    fmt.into(),
                    url.trim().to_string(),
                ]);
                args
            }
        }
    }
}

/// Discovers Linux `/dev/video*` V4L2 devices and their human-readable driver labels.
pub fn list_v4l2_outputs() -> Vec<(String, String)> {
    let mut found: Vec<(u32, String, String)> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let Some(num_str) = name.strip_prefix("video") else { continue };
        let Ok(num) = num_str.parse::<u32>() else { continue };
        let dev = format!("/dev/{name}");
        if !Path::new(&dev).exists() {
            continue;
        }
        let label = std::fs::read_to_string(ent.path().join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| name.clone());
        found.push((num, dev, label));
    }
    found.sort_by_key(|(num, _, _)| *num);
    found.into_iter().map(|(_, dev, lbl)| (dev, lbl)).collect()
}

#[cfg(unix)]
fn make_inheritable_audio_pipe() -> Option<(std::ffi::c_int, std::fs::File)> {
    use std::ffi::c_int;
    use std::os::unix::io::FromRawFd;
    const F_SETFD: c_int = 2;
    const FD_CLOEXEC: c_int = 1;
    unsafe extern "C" {
        fn pipe(fds: *mut c_int) -> c_int;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn close(fd: c_int) -> c_int;
    }
    let mut fds = [0 as c_int; 2];
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    // Keep read end inheritable by ffmpeg (`-i pipe:{rd}`), but mark write end close-on-exec
    // so ffmpeg closes cleanly when the parent finishes writing audio.
    if unsafe { fcntl(fds[1], F_SETFD, FD_CLOEXEC) } != 0 {
        unsafe {
            close(fds[0]);
            close(fds[1]);
        }
        return None;
    }
    // Shrink Linux pipe buffer to 4096 B (~21 ms at 48 kHz stereo s16) so the OS pipe
    // can never accumulate a 64 KiB (~341 ms) audio backlog ahead of FFmpeg's s16le reader.
    #[cfg(target_os = "linux")]
    {
        const F_SETPIPE_SZ: c_int = 1031;
        unsafe { fcntl(fds[1], F_SETPIPE_SZ, 4096 as c_int) };
    }
    let writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    Some((fds[0], writer))
}

pub struct LiveVideoOut {
    pub kind: VideoOutKind,
    pub stage: CaptureStage,
    pub has_audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub started_at: Instant,
    pub frames_sent: u64,
    pub last_error: Arc<Mutex<String>>,
    stream_tap: Option<Arc<Mutex<Option<SyncSender<Vec<u8>>>>>>,
    tx: Option<SyncSender<Arc<Vec<u8>>>>,
    join: Option<std::thread::JoinHandle<()>>,
    audio_join: Option<std::thread::JoinHandle<()>>,
}

impl LiveVideoOut {
    pub fn start(
        kind: VideoOutKind,
        stage: CaptureStage,
        width: u32,
        height: u32,
        fps: u32,
        audio: Option<&AudioEngine>,
    ) -> Result<Self, String> {
        let tap_arc = audio.map(|a| a.stream_tap.clone());
        Self::start_with_tap(kind, stage, width, height, fps, tap_arc)
    }

    fn start_with_tap(
        kind: VideoOutKind,
        stage: CaptureStage,
        width: u32,
        height: u32,
        fps: u32,
        stream_tap: Option<Arc<Mutex<Option<SyncSender<Vec<u8>>>>>>,
    ) -> Result<Self, String> {
        let w = (width & !1).max(4);
        let h = (height & !1).max(4);
        let fps = fps.clamp(15, 60);

        if let VideoOutKind::VirtualCam(ref dev) = kind {
            if !Path::new(dev).exists() {
                return Err(format!(
                    "Virtual camera device {dev} not found (load v4l2loopback first)."
                ));
            }
        }

        let want_audio = matches!(kind, VideoOutKind::NetworkStream(_)) && stream_tap.is_some();
        #[cfg(unix)]
        let aud_pipe = if want_audio { make_inheritable_audio_pipe() } else { None };
        #[cfg(not(unix))]
        let aud_pipe: Option<(i32, std::fs::File)> = None;
        let has_audio = aud_pipe.is_some();

        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{w}x{h}"),
            "-r",
            &fps.to_string(),
            "-i",
            "pipe:0",
        ]);
        if let Some((rd_fd, _)) = &aud_pipe {
            cmd.args([
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-avioflags",
                "direct",
                "-f",
                "s16le",
                "-ar",
                &AUDIO_RATE.to_string(),
                "-ac",
                "2",
                "-i",
                &format!("pipe:{rd_fd}"),
            ]);
        }
        for a in kind.ffmpeg_output_args_for(stage, has_audio) {
            cmd.arg(a);
        }
        let child_res = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();

        // Always close the parent's copy of the audio read fd after spawn (or on error).
        #[cfg(unix)]
        let aud_writer = if let Some((rd_fd, writer)) = aud_pipe {
            unsafe extern "C" {
                fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
            }
            unsafe { close(rd_fd) };
            Some(writer)
        } else {
            None
        };
        #[cfg(not(unix))]
        let aud_writer: Option<std::fs::File> = None;

        let mut child = child_res.map_err(|e| format!("Couldn't start ffmpeg video output: {e}"))?;

        let audio_join = if let (Some(mut aw), Some(tap)) = (aud_writer, stream_tap.as_ref()) {
            // Keep at most ~42 ms (8 x 5.33 ms blocks) queued so audio never builds stale lag.
            let (atx, arx) = sync_channel::<Vec<u8>>(8);
            *tap.lock().unwrap() = Some(atx);
            Some(std::thread::spawn(move || {
                while let Ok(chunk) = arx.recv() {
                    if aw.write_all(&chunk).is_err() {
                        break;
                    }
                }
            }))
        } else {
            None
        };

        let mut stdin = child.stdin.take().ok_or("ffmpeg stdin unavailable")?;
        let last_error = Arc::new(Mutex::new(String::new()));
        let err_bg = last_error.clone();
        // Single-frame in-flight channel keeps video queue latency <= 1 frame (16.7 ms @ 60 fps).
        let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(1);
        let join = std::thread::spawn(move || {
            while let Ok(frame) = rx.recv() {
                if stdin.write_all(&frame).is_err() {
                    break;
                }
            }
            drop(stdin);
            let _ = child.kill();
            if let Ok(out) = child.wait_with_output() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if !err.is_empty() {
                    *err_bg.lock().unwrap() = err;
                }
            }
        });

        Ok(Self {
            kind,
            stage,
            has_audio,
            width: w,
            height: h,
            fps,
            started_at: Instant::now(),
            frames_sent: 0,
            last_error,
            stream_tap,
            tx: Some(tx),
            join: Some(join),
            audio_join,
        })
    }

    pub fn needs_frame_now(&self) -> bool {
        let elapsed_frames = (self.started_at.elapsed().as_secs_f64() * self.fps as f64).floor() as u64;
        elapsed_frames >= self.frames_sent
    }

    pub fn push_frame(&mut self, w: u32, h: u32, rgba: Arc<Vec<u8>>) {
        // If the window/CRT resized (FullCrt mode), seamlessly restart the ffmpeg pipe at the new size!
        if w != self.width || h != self.height {
            let tap = self.stream_tap.clone();
            if let Ok(restarted) = Self::start_with_tap(self.kind.clone(), self.stage, w, h, self.fps, tap) {
                let prev_frames = self.frames_sent;
                *self = restarted;
                self.frames_sent = prev_frames;
            } else {
                return;
            }
        }
        let target_total = ((self.started_at.elapsed().as_secs_f64() * self.fps as f64).round() as u64).max(1);
        if target_total <= self.frames_sent {
            return;
        }
        let repeats = (target_total - self.frames_sent).min(2);
        if let Some(ref tx) = self.tx {
            for _ in 0..repeats {
                if tx.try_send(rgba.clone()).is_ok() {
                    self.frames_sent += 1;
                } else {
                    break;
                }
            }
        }
    }

    pub fn error_text(&self) -> String {
        self.last_error.lock().unwrap().clone()
    }
}

impl Drop for LiveVideoOut {
    fn drop(&mut self) {
        if let Some(ref tap) = self.stream_tap {
            tap.lock().unwrap().take();
        }
        self.tx.take();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Some(aj) = self.audio_join.take() {
            let _ = aj.join();
        }
    }
}

// ------------------------------------------------------------------ Offline Deterministic Renderer

struct VideoDecoder {
    child: Child,
    stdout: std::process::ChildStdout,
    w: usize,
    h: usize,
    frame_buf: Vec<u8>,
}

impl VideoDecoder {
    fn open(path: &Path, fps: f64, start_secs: f64) -> Result<(Self, Option<f64>), String> {
        let (src_w, src_h, dur) = probe_video_info(path).unwrap_or((640, 480, None));
        // Decode at CRT-friendly resolution preserving exact aspect ratio (max 960 wide so shader
        // NTSC sampling is crisp and fast).
        let scale_w = src_w.clamp(320, 960) & !1;
        let scale_h = (((scale_w as f64 * src_h as f64 / src_w.max(1) as f64).round() as u32)
            .clamp(240, 720))
            & !1;
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-loglevel", "error"]);
        if start_secs > 0.001 {
            cmd.args(["-ss", &format!("{start_secs:.4}")]);
        }
        cmd.arg("-i")
            .arg(path)
            .args([
                "-vf",
                &format!("fps={fps:.6},scale={scale_w}:{scale_h}:flags=lanczos"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Couldn't spawn ffmpeg decoder for {}: {e}", path.display()))?;
        let stdout = child.stdout.take().ok_or("decoder stdout unavailable")?;
        let w = scale_w as usize;
        let h = scale_h as usize;
        Ok((
            Self {
                child,
                stdout,
                w,
                h,
                frame_buf: vec![0u8; w * h * 4],
            },
            dur.map(|d| (d - start_secs).max(0.5)),
        ))
    }

    fn next_frame(&mut self) -> Option<(usize, usize, Vec<u8>)> {
        match self.stdout.read_exact(&mut self.frame_buf) {
            Ok(()) => Some((self.w, self.h, self.frame_buf.clone())),
            Err(_) => None,
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct AudioDecoder {
    child: Child,
    stdout: std::process::ChildStdout,
}

impl AudioDecoder {
    fn open(path: &Path, start_secs: f64) -> Option<Self> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-loglevel", "error"]);
        if start_secs > 0.001 {
            cmd.args(["-ss", &format!("{start_secs:.4}")]);
        }
        cmd.arg("-i")
            .arg(path)
            .args([
                "-vn",
                "-f",
                "s16le",
                "-ar",
                &AUDIO_RATE.to_string(),
                "-ac",
                "2",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().ok()?;
        let stdout = child.stdout.take()?;
        Some(Self { child, stdout })
    }

    /// Reads `frames` stereo s16le audio frames (zero-padding cleanly on EOF).
    fn read_stereo_s16(&mut self, frames: usize) -> Vec<u8> {
        let need = frames * 4;
        let mut out = vec![0u8; need];
        let mut got = 0usize;
        while got < need {
            match self.stdout.read(&mut out[got..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        out
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn probe_video_info(path: &Path) -> Option<(u32, u32, Option<f64>)> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = txt.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let w: u32 = lines.first()?.parse().ok()?;
    let h: u32 = lines.get(1)?.parse().ok()?;
    let dur: Option<f64> = lines.get(2).and_then(|s| s.parse().ok());
    Some((w, h, dur))
}

fn resolve_asset_path(base_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base_dir.join(p)
    }
}

struct OfflineNesState {
    rom_bytes: Vec<u8>,
    nes: Nes,
    powered: bool,
    pulled: bool,
    tilt_step: u32,
    cic_frame: u32,
}

fn fill_audio_params(p: &mut AudioParams, s: &Settings, sim: &Sim) {
    p.enabled = s.sound;
    p.volume = s.volume;
    p.tv_speaker = s.tv_speaker;
    p.mono = s.mono;
    p.screen_inches = s.screen_inches;
    p.whine = s.whine;
    p.power_on = sim.power_on;
    p.warm = sim.warm;
    p.degauss_t = sim.degauss_t;
    p.channel_switch_t = sim.channel_switch_t;
    p.whack_t = sim.whack_t;
    p.splash_static = 0.0;
    p.test_tone = s.test_tone && s.pattern == Pattern::ColorBars;
    let (c_sig_drop, c_noise, c_ghost, c_track, c_warble, c_hum, c_ripple) = sim.chaos_audio_offsets();
    let (ch_ft, ch_tr) = sim.channel_aft_offsets();
    p.rf = s.input == Input::Rf;
    p.snr_db = (s.signal_db - c_sig_drop - ch_ft.abs() * 8.0).max(-25.0);
    p.fine_tune = (s.fine_tune + ch_ft).clamp(-1.0, 1.0);
    p.hum = (s.hum + c_hum).clamp(0.0, 1.0);
    p.impulse = s.impulse;
    p.vcr = s.vcr;
    p.tracking = (s.tracking + c_track + ch_tr).clamp(-1.0, 1.0);
    p.tape_wear = s.tape_wear;
    p.dropouts = s.dropouts;
    p.ghost = (s.ghost_amp.abs() + c_ghost.abs()).clamp(0.0, 1.0);
    p.extra_noise = (s.extra_noise + c_noise).clamp(0.0, 0.5);
    p.wow = (s.timebase_jitter + c_warble).clamp(0.0, 2.0);
    p.head_switch = s.head_switch;
    let (shuttle_int, shuttle_spd) = sim.shuttle_audio_state();
    p.shuttle = shuttle_int;
    p.shuttle_speed = shuttle_spd;
    p.age = (s.age_hours / 40000.0).clamp(0.0, 1.0);
    p.ripple = (s.ripple + c_ripple).clamp(0.0, 2.0);
}

/// Runs a complete, frame-exact headless GPU render of `script_path` into `out_path` (`.mp4`).
pub fn render_show_offline(script_path: &Path, out_path: &Path) -> Result<(), String> {
    let script = ShowScript::load_file(script_path)?;
    let base_dir = script_path.parent().unwrap_or_else(|| Path::new("."));
    let w = (script.width & !1).max(320);
    let h = (script.height & !1).max(240);
    let fps = script.fps.clamp(15.0, 120.0);
    let dt = 1.0 / fps;
    let quality = script.quality_mode();

    eprintln!(
        "[victr render] Initializing headless GPU ({w}x{h} @ {fps:.2} fps, {:?})…",
        quality
    );
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("No headless GPU adapter available: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("victr_offline_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .map_err(|e| format!("Couldn't create headless GPU device: {e}"))?;

    let mut gpu = Gpu::new_headless(&device, &queue, &adapter, w, h);

    let mut s: Settings = script
        .preset
        .as_deref()
        .and_then(resolve_preset_by_name)
        .unwrap_or_else(|| settings::preset(0));
    let mut view = ViewControl::default();
    let mut sim = Sim::new();
    let mut osd = TvOsd::new();
    let mut director = DirectorRuntime::new(script.clone());

    let mut video_dec: Option<VideoDecoder> = None;
    let mut audio_dec: Option<AudioDecoder> = None;
    let mut static_img: Option<(u64, Arc<(usize, usize, Vec<u8>)>)> = None;
    let mut nes_state: Option<OfflineNesState> = None;
    let mut detected_video_dur: Option<f64> = None;
    let mut img_counter = 1u64;

    let load_source = |src: &ShowSource,
                           s: &mut Settings,
                           video_dec: &mut Option<VideoDecoder>,
                           audio_dec: &mut Option<AudioDecoder>,
                           static_img: &mut Option<(u64, Arc<(usize, usize, Vec<u8>)>)>,
                           nes_state: &mut Option<OfflineNesState>,
                           img_counter: &mut u64|
     -> Result<Option<f64>, String> {
        *video_dec = None;
        *audio_dec = None;
        *static_img = None;
        *nes_state = None;
        match src {
            ShowSource::Video { video, start } => {
                let p = resolve_asset_path(base_dir, video);
                let (vd, dur) = VideoDecoder::open(&p, fps, *start)?;
                *audio_dec = AudioDecoder::open(&p, *start);
                *video_dec = Some(vd);
                s.pattern = Pattern::Video;
                Ok(dur)
            }
            ShowSource::Image { image } => {
                let p = resolve_asset_path(base_dir, image);
                let img = image::open(&p)
                    .map_err(|e| format!("Couldn't open image {}: {e}", p.display()))?
                    .to_rgba8();
                let (iw, ih) = (img.width() as usize, img.height() as usize);
                *img_counter += 1;
                *static_img = Some((*img_counter, Arc::new((iw, ih, img.into_raw()))));
                s.pattern = Pattern::Image;
                Ok(None)
            }
            ShowSource::Nes { nes } => {
                let p = resolve_asset_path(base_dir, nes);
                let rom_bytes = std::fs::read(&p)
                    .map_err(|e| format!("Couldn't read NES ROM {}: {e}", p.display()))?;
                let machine = Nes::from_ines(&rom_bytes, AUDIO_RATE as f64)?;
                *nes_state = Some(OfflineNesState {
                    rom_bytes,
                    nes: machine,
                    powered: true,
                    pulled: false,
                    tilt_step: 0,
                    cic_frame: 0,
                });
                s.pattern = Pattern::Video;
                Ok(None)
            }
            ShowSource::Pattern { pattern } => {
                s.pattern = parse_pattern_name(pattern).unwrap_or(Pattern::DemoScene);
                Ok(None)
            }
        }
    };

    if let Some(ref src) = script.source {
        detected_video_dur = load_source(
            src,
            &mut s,
            &mut video_dec,
            &mut audio_dec,
            &mut static_img,
            &mut nes_state,
            &mut img_counter,
        )?;
    }

    let duration_s = script
        .duration
        .or(detected_video_dur)
        .unwrap_or_else(|| director.inferred_duration_s())
        .max(0.5);
    let total_frames = (duration_s * fps).round().max(1.0) as u64;

    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let stem = out_path.file_stem().and_then(|s| s.to_str()).unwrap_or("render");
    let tmp_dir = out_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_video = tmp_dir.join(format!(".{stem}_render_vid.mp4"));
    let tmp_audio = tmp_dir.join(format!(".{stem}_render_aud.s16le"));

    let mut enc_child = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{w}x{h}"),
            "-r",
            &format!("{fps:.6}"),
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            &script.crf.clamp(0, 40).to_string(),
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&tmp_video)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start ffmpeg encoder: {e}"))?;
    let mut enc_stdin = enc_child.stdin.take().ok_or("ffmpeg encoder stdin unavailable")?;

    let mut aud_writer = BufWriter::with_capacity(
        65536,
        File::create(&tmp_audio).map_err(|e| format!("Couldn't create temp audio file: {e}"))?,
    );
    let audio_ring = AudioRing::new();
    let audio_session = audio_ring.begin_session();
    let mut audio_proc = Processor::new();
    let mut audio_params = AudioParams::default();
    let never_stop = AtomicBool::new(false);
    let mut audio_sample_acc = 0.0f64;

    let mut last_video_frame: Option<(u64, Arc<(usize, usize, Vec<u8>)>)> = None;
    let mut rgba_fallback = vec![0u8; NES_W * NES_H * 4];
    let mut badge_version = 0u64;
    let started = Instant::now();
    let crt_rect = [0.0, 0.0, w as f32, h as f32];

    eprintln!(
        "[victr render] Rendering {total_frames} frames ({duration_s:.2}s) -> {}",
        out_path.display()
    );

    for frame_idx in 0..total_frames {
        let t = frame_idx as f64 * dt;

        // 1. Evaluate Stage Cue Sheet (fades, LFO FX, one-shot actions)
        let actions = director.evaluate(t, dt as f32, &mut s, &mut view);
        for act in actions {
            match act {
                DirectorAction::PowerOn => sim.set_power(true),
                DirectorAction::PowerOff => sim.set_power(false),
                DirectorAction::PowerOffInstant => {
                    sim.power_on = false;
                    sim.warm = 0.0;
                    sim.off_t = 10.0;
                }
                DirectorAction::PowerToggle => sim.set_power(!sim.power_on),
                DirectorAction::Degauss => sim.degauss(),
                DirectorAction::Whack => {
                    sim.whack();
                }
                DirectorAction::ChannelSwitch => sim.switch_channel(),
                DirectorAction::Preset(name) => {
                    if let Some(ps) = resolve_preset_by_name(&name) {
                        let keep_pat = s.pattern;
                        s = ps;
                        if video_dec.is_some() || nes_state.is_some() {
                            s.pattern = Pattern::Video;
                        } else if static_img.is_some() {
                            s.pattern = Pattern::Image;
                        } else {
                            s.pattern = keep_pat;
                        }
                    }
                }
                DirectorAction::OsdChannel { ch, callsign, sub } => {
                    osd.show_channel(ch, &callsign, &sub, s.mono);
                }
                DirectorAction::OsdAction(text) => {
                    osd.show_action(&text);
                }
                DirectorAction::Chyron { .. } => {}
                DirectorAction::Bleed { .. } => {}
                DirectorAction::Ping(_) => {}
                DirectorAction::Tick(_) => {}
                DirectorAction::Source(src) => {
                    let _ = load_source(
                        &src,
                        &mut s,
                        &mut video_dec,
                        &mut audio_dec,
                        &mut static_img,
                        &mut nes_state,
                        &mut img_counter,
                    );
                }
                DirectorAction::NesReset => {
                    if let Some(ref mut ns) = nes_state {
                        ns.nes.reset();
                        sim.switch_channel();
                    }
                }
                DirectorAction::NesPower => {
                    if let Some(ref mut ns) = nes_state {
                        ns.powered = !ns.powered;
                        if ns.powered {
                            if let Ok(mut fresh) = Nes::from_ines(&ns.rom_bytes, AUDIO_RATE as f64) {
                                if ns.pulled {
                                    fresh.cart.bus_state = CartBusState::Pulled;
                                }
                                ns.nes = fresh;
                            }
                        }
                        sim.switch_channel();
                    }
                }
                DirectorAction::NesPullCart => {
                    if let Some(ref mut ns) = nes_state {
                        ns.pulled = !ns.pulled;
                        ns.nes.cart.bus_state = if ns.pulled {
                            CartBusState::Pulled
                        } else {
                            CartBusState::Seated
                        };
                        sim.switch_channel();
                    }
                }
                DirectorAction::NesTiltCart => {
                    if let Some(ref mut ns) = nes_state {
                        ns.tilt_step = ns.tilt_step.wrapping_add(1);
                        ns.pulled = false;
                        ns.nes.cart.bus_state = CartBusState::Tilted {
                            chr_mask: 0x0080u16.wrapping_mul((ns.tilt_step & 7) as u16 + 1) & 0x1FFF,
                            data_xor: 0x55,
                            prg_bit_mask: 0,
                        };
                        sim.switch_channel();
                    }
                }
                DirectorAction::NesPad(mask) => {
                    if let Some(ref mut ns) = nes_state {
                        ns.nes.pad1_state = mask;
                    }
                }
            }
        }

        // 2. Step video / NES source frame & collect audio samples
        let mut raw_composite = None;
        let mut cur_image = static_img.clone();

        audio_sample_acc += AUDIO_RATE as f64 / fps;
        let aud_frames_this_tick = audio_sample_acc.floor() as usize;
        audio_sample_acc -= aud_frames_this_tick as f64;

        let mut raw_passthrough_s16: Option<Vec<u8>> = None;

        if let Some(ref mut vd) = video_dec {
            if let Some((fw, fh, data)) = vd.next_frame() {
                img_counter += 1;
                last_video_frame = Some((img_counter, Arc::new((fw, fh, data))));
            }
            cur_image = last_video_frame.clone();
            if let Some(ref mut ad) = audio_dec {
                let s16 = ad.read_stereo_s16(aud_frames_this_tick);
                if script.audio_dsp {
                    audio_ring.push_s16_session(audio_session, &s16, &never_stop);
                } else {
                    raw_passthrough_s16 = Some(s16);
                }
            }
        } else if let Some(ref mut ns) = nes_state {
            if !ns.powered {
                img_counter += 1;
                raw_composite = Some((img_counter, Arc::new(NesNtscEncoder::encode_power_off_field())));
            } else if ns.pulled {
                let field = ns.nes.step_frame();
                let mut aud = ns.nes.take_audio_stereo();
                for x in &mut aud {
                    *x *= 0.35;
                }
                audio_ring.push_f32_session_realtime(audio_session, &aud);
                img_counter += 1;
                raw_composite = Some((img_counter, Arc::new(field)));
                ns.cic_frame = ns.cic_frame.wrapping_add(1);
            } else {
                let field = ns.nes.step_frame();
                let aud = ns.nes.take_audio_stereo();
                audio_ring.push_f32_session_realtime(audio_session, &aud);
                render_dac_rgba_fallback(&ns.nes.ppu.dac_pixels, &mut rgba_fallback);
                img_counter += 1;
                cur_image = Some((img_counter, Arc::new((NES_W, NES_H, rgba_fallback.clone()))));
                img_counter += 1;
                raw_composite = Some((img_counter, Arc::new(field)));
            }
        }

        // 3. Step CRT Simulation + OSD + Chyron
        sim.advance(dt);
        let mut fi: FrameInput = sim.field(&s, view.to_view_array(), dt as f32);
        fi.quality = quality;
        fi.image = cur_image;
        if let Some(rc) = raw_composite {
            fi.raw_composite = Some(rc);
            fi.u.interlaced = 0; // authentic 240p for bare-metal NES
        }
        if let Some(osd_entry) = osd.render() {
            fi.osd = Some(osd_entry);
        }
        if let Some(ref ch) = director.chyron {
            let a = ch.alpha();
            if a > 0.01 {
                let mut canvas = vec![0u8; badge::BADGE_W * badge::BADGE_H * 4];
                badge::stamp_music_video_chyron(&mut canvas, &ch.artist, &ch.title, &ch.sub, a);
                badge_version += 1;
                fi.badge = Some((badge_version, Arc::new(canvas)));
            }
        }

        // 4. Render CRT on GPU & read back clean RGBA8 frame into ffmpeg
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offline_crt_frame"),
        });
        gpu.render_crt(&device, &queue, &mut encoder, &fi, crt_rect);
        queue.submit(std::iter::once(encoder.finish()));

        let (_cw, _ch, rgba) = gpu.capture_crt_rgba8(&device, &queue)?;
        enc_stdin
            .write_all(&rgba)
            .map_err(|e| format!("ffmpeg encoder write error on frame {frame_idx}: {e}"))?;

        // 5. Render exact synchronized 48 kHz stereo audio for this frame
        if let Some(raw_s16) = raw_passthrough_s16 {
            aud_writer.write_all(&raw_s16).map_err(|e| e.to_string())?;
        } else if aud_frames_this_tick > 0 {
            fill_audio_params(&mut audio_params, &s, &sim);
            let mut s16_buf = vec![0i16; aud_frames_this_tick * 2];
            audio_proc.process(&audio_params, &audio_ring, &mut s16_buf);
            let mut bytes = Vec::with_capacity(s16_buf.len() * 2);
            for smp in s16_buf {
                bytes.extend_from_slice(&smp.to_le_bytes());
            }
            aud_writer.write_all(&bytes).map_err(|e| e.to_string())?;
        }

        if frame_idx % (fps.round().max(1.0) as u64) == 0 || frame_idx + 1 == total_frames {
            let el = started.elapsed().as_secs_f64().max(0.001);
            let pct = (frame_idx + 1) as f64 * 100.0 / total_frames as f64;
            let spd = (frame_idx + 1) as f64 / el;
            eprint!(
                "\r[victr render] [{}/{}] {:5.1}% · {:.1}s / {:.1}s · {:.1} fps   ",
                frame_idx + 1,
                total_frames,
                pct,
                t,
                duration_s,
                spd
            );
        }
    }
    eprintln!();

    drop(enc_stdin);
    let _ = aud_writer.flush();
    drop(aud_writer);

    let enc_out = enc_child.wait_with_output().map_err(|e| e.to_string())?;
    if !enc_out.status.success() {
        let _ = std::fs::remove_file(&tmp_video);
        let _ = std::fs::remove_file(&tmp_audio);
        return Err(format!(
            "ffmpeg video encode failed: {}",
            String::from_utf8_lossy(&enc_out.stderr).trim()
        ));
    }

    mux_video_and_s16le(&tmp_video, &tmp_audio, out_path)?;
    let _ = std::fs::remove_file(&tmp_video);
    let _ = std::fs::remove_file(&tmp_audio);

    eprintln!(
        "[victr render] Done in {:.1}s -> {}",
        started.elapsed().as_secs_f64(),
        out_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_out_kind_generates_v4l2_mpegts_and_rtmp_ffmpeg_args() {
        let vcam = VideoOutKind::VirtualCam("/dev/video10".into());
        let args = vcam.ffmpeg_output_args();
        assert!(args.contains(&"v4l2".to_string()));
        assert!(args.contains(&"/dev/video10".to_string()));

        let udp = VideoOutKind::NetworkStream("udp://127.0.0.1:1234?pkt_size=1316".into());
        let uargs = udp.ffmpeg_output_args();
        assert!(uargs.contains(&"mpegts".to_string()));
        assert!(uargs.contains(&"zerolatency".to_string()));

        let rtmp = VideoOutKind::NetworkStream("rtmp://localhost/live/victr".into());
        let rargs = rtmp.ffmpeg_output_args_for(CaptureStage::FullCrt, true);
        assert!(rargs.contains(&"flv".to_string()));
        assert!(rargs.contains(&"aac".to_string()));
        assert!(!rargs.contains(&"-mpegts_flags".to_string()));

        // Real CRT signal/clean modes lock to 640x480 with Main@3.1 + low-latency MPEG-TS + MP2 broadcast audio.
        let pi_args = udp.ffmpeg_output_args_for(CaptureStage::AnalogSignal, true);
        assert!(pi_args.contains(&"6000k".to_string()));
        assert!(pi_args.contains(&"600k".to_string()));
        assert!(pi_args.contains(&"veryfast".to_string()));
        assert!(pi_args.contains(&"mp2".to_string()));
        assert!(pi_args.contains(&"main".to_string()));
        assert!(pi_args.contains(&"-flush_packets".to_string()));
        assert!(pi_args.contains(&"-muxdelay".to_string()));
        assert!(pi_args.contains(&"-output_ts_offset".to_string()));
        assert!(pi_args.contains(&"+resend_headers".to_string()));
        assert_eq!(CaptureStage::AnalogSignal.capture_dims(1920, 1080, 1080), (640, 480));
        assert_eq!(CaptureStage::CleanBroadcast.capture_dims(1920, 1080, 1080), (640, 480));

        // V4L2 discovery must succeed cleanly without panicking
        let _ = list_v4l2_outputs();
    }

    #[test]
    fn headless_real_crt_signal_and_clean_stages_render_640x480() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .ok() else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("victr_test_real_crt"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: Default::default(),
            experimental_features: Default::default(),
            trace: Default::default(),
        })) else {
            return;
        };
        let mut gpu = Gpu::new_headless(&device, &queue, &adapter, 640, 480);
        let mut sim = Sim::new();
        let mut s = settings::preset(0);
        s.pattern = Pattern::ColorBars;
        sim.advance(1.0 / 60.0);
        let fi = sim.field(&s, [0.0, 0.0, 1.0], 1.0 / 60.0);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        gpu.render_crt(&device, &queue, &mut enc, &fi, [0.0, 0.0, 640.0, 480.0]);
        queue.submit(std::iter::once(enc.finish()));

        for stage in [CaptureStage::AnalogSignal, CaptureStage::CleanBroadcast] {
            gpu.reset_async_capture();
            let _ = gpu.capture_crt_rgba8_async(&device, &queue, 1080, stage);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let (w, h, rgba) = gpu
                .capture_crt_rgba8_async(&device, &queue, 1080, stage)
                .expect("async capture should yield completed 640x480 frame");
            assert_eq!((w, h), (640, 480));
            assert_eq!(rgba.len(), 640 * 480 * 4);
            // Color bars must produce bright non-black pixels in the center row.
            let mid = (240 * 640 + 320) * 4;
            let luma = rgba[mid] as u32 + rgba[mid + 1] as u32 + rgba[mid + 2] as u32;
            assert!(luma > 30, "stage {stage:?} center pixel unexpectedly black: {:?}", &rgba[mid..mid + 4]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_video_out_streams_mpegts_with_video_and_audio_to_udp() {
        use std::net::UdpSocket;

        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock.local_addr().unwrap();
        sock.set_read_timeout(Some(std::time::Duration::from_millis(50))).unwrap();

        let tap: Arc<Mutex<Option<SyncSender<Vec<u8>>>>> = Arc::new(Mutex::new(None));
        let url = format!("udp://{addr}?pkt_size=1316");
        let mut out = LiveVideoOut::start_with_tap(
            VideoOutKind::NetworkStream(url),
            CaptureStage::AnalogSignal,
            640,
            480,
            30,
            Some(tap.clone()),
        )
        .expect("LiveVideoOut should launch ffmpeg");
        assert!(out.has_audio);

        let frame = Arc::new(vec![128u8; 640 * 480 * 4]);
        let pcm_chunk = vec![0u8; 1600 * 4]; // 1/30s of 48kHz stereo s16le
        let mut received = Vec::new();
        let mut pkt = [0u8; 2048];
        for _ in 0..20 {
            if let Some(ref atx) = *tap.lock().unwrap() {
                let _ = atx.try_send(pcm_chunk.clone());
            }
            out.push_frame(640, 480, frame.clone());
            while let Ok(n) = sock.recv(&mut pkt) {
                received.extend_from_slice(&pkt[..n]);
            }
            std::thread::sleep(std::time::Duration::from_millis(34));
        }
        let err = out.error_text();
        drop(out);
        assert!(err.is_empty(), "ffmpeg reported error: {err}");
        assert!(
            received.len() >= 188 && received[0] == 0x47,
            "expected valid MPEG-TS UDP packets (sync byte 0x47), got {} bytes",
            received.len()
        );
    }
}
