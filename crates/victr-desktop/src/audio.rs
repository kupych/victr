//! Desktop sound sink for ViCTR: feeds `victr_core::audio_dsp::Processor` output
//! to the first local audio player found (`pacat` / `pw-cat` / `aplay` / `mpv` / `ffplay`)
//! as raw 48 kHz stereo 16-bit PCM over a pipe.

pub use victr_core::audio_dsp::*;

use std::io::{BufWriter, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ output

const SINK_PROBING: u8 = 0;
const SINK_READY: u8 = 1;
const SINK_UNAVAILABLE: u8 = 2;

pub struct AudioEngine {
    pub params: Arc<Mutex<AudioParams>>,
    pub ring: Arc<AudioRing>,
    pub status: Arc<Mutex<String>>,
    pub rec_tap: Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
    pub stream_tap: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
    sink_state: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
}

impl AudioEngine {
    pub fn start() -> AudioEngine {
        let params = Arc::new(Mutex::new(AudioParams::default()));
        let ring = AudioRing::new();
        let status = Arc::new(Mutex::new("Looking for a sound output…".to_string()));
        let rec_tap = Arc::new(Mutex::new(None));
        let stream_tap = Arc::new(Mutex::new(None));
        let sink_state = Arc::new(AtomicU8::new(SINK_PROBING));
        let stop = Arc::new(AtomicBool::new(false));
        let (p2, r2, s2, t2, lt2, ss2, st2) = (
            params.clone(),
            ring.clone(),
            status.clone(),
            rec_tap.clone(),
            stream_tap.clone(),
            sink_state.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || run_output(p2, r2, s2, t2, lt2, ss2, st2));
        AudioEngine { params, ring, status, rec_tap, stream_tap, sink_state, stop }
    }

    /// Silent real-time 48 kHz audio engine for `--headless` broadcasting:
    /// runs the analog DSP processor at real-time pace and feeds `stream_tap` / `rec_tap`
    /// without opening any local desktop speaker sink (zero sound on the host PC!).
    pub fn start_headless() -> AudioEngine {
        let params = Arc::new(Mutex::new(AudioParams::default()));
        let ring = AudioRing::new();
        let status = Arc::new(Mutex::new("Headless stream audio (silent on host)".to_string()));
        let rec_tap = Arc::new(Mutex::new(None));
        let stream_tap = Arc::new(Mutex::new(None));
        let sink_state = Arc::new(AtomicU8::new(SINK_READY));
        let stop = Arc::new(AtomicBool::new(false));
        let (p2, r2, t2, lt2, st2) = (
            params.clone(),
            ring.clone(),
            rec_tap.clone(),
            stream_tap.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || run_headless_output(p2, r2, t2, lt2, st2));
        AudioEngine { params, ring, status, rec_tap, stream_tap, sink_state, stop }
    }

    pub fn set_rec_tap(&self, file: std::fs::File) {
        *self.rec_tap.lock().unwrap() = Some(BufWriter::with_capacity(32768, file));
    }

    pub fn clear_rec_tap(&self) {
        if let Some(mut w) = self.rec_tap.lock().unwrap().take() {
            let _ = w.flush();
        }
    }

    /// Returns `Some(ring)` only when a local audio sink process is actually consuming
    /// from `ring`. When no external sink exists (e.g. fresh macOS/Windows install using
    /// bundled `libmpv` without CLI `mpv`), returns `None` so `libmpv` plays audio directly
    /// through CoreAudio / WASAPI instead of blocking on an unconsumed PCM pipe.
    pub fn active_ring(&self) -> Option<Arc<AudioRing>> {
        let deadline = Instant::now() + Duration::from_millis(250);
        while self.sink_state.load(Ordering::Acquire) == SINK_PROBING && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.sink_state.load(Ordering::Acquire) == SINK_READY {
            Some(self.ring.clone())
        } else {
            None
        }
    }

    /// Re-probes audio sinks if none were found at startup (e.g. after Homebrew installs `mpv`).
    pub fn restart_if_unavailable(&mut self) {
        if self.sink_state.load(Ordering::Acquire) != SINK_UNAVAILABLE {
            return;
        }
        self.sink_state.store(SINK_PROBING, Ordering::SeqCst);
        *self.status.lock().unwrap() = "Looking for a sound output…".to_string();
        let (p2, r2, s2, t2, lt2, ss2, st2) = (
            self.params.clone(),
            self.ring.clone(),
            self.status.clone(),
            self.rec_tap.clone(),
            self.stream_tap.clone(),
            self.sink_state.clone(),
            self.stop.clone(),
        );
        std::thread::spawn(move || run_output(p2, r2, s2, t2, lt2, ss2, st2));
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn sinks() -> Vec<(&'static str, Vec<&'static str>)> {
    let mpv_args = |buf: &'static str, sbuf: &'static str| {
        vec![
            "--no-config",
            "--really-quiet",
            "--no-terminal",
            "--no-video",
            "--demuxer=rawaudio",
            "--demuxer-rawaudio-format=s16le",
            "--demuxer-rawaudio-rate=48000",
            "--demuxer-rawaudio-channels=2",
            "--cache=no",
            buf,
            sbuf,
            "--demuxer-readahead-secs=0",
            "-",
        ]
    };
    let ffplay_args = vec![
        "-nodisp",
        "-autoexit",
        "-loglevel",
        "quiet",
        "-f",
        "s16le",
        "-ar",
        "48000",
        "-ch_layout",
        "stereo",
        "-i",
        "pipe:0",
    ];
    let mut out = vec![
        (
            "pacat",
            vec![
                "--playback",
                "--raw",
                "--format=s16le",
                "--rate=48000",
                "--channels=2",
                "--latency-msec=35",
                "--client-name=ViCTR",
            ],
        ),
        ("pw-cat", vec!["--playback", "--format", "s16", "--rate", "48000", "--channels", "2", "--latency", "35ms", "-"]),
        ("aplay", vec!["-q", "-f", "S16_LE", "-r", "48000", "-c", "2", "-t", "raw", "--buffer-time=40000"]),
    ];
    if cfg!(target_os = "macos") {
        // CoreAudio on macOS underruns heavily at 25 ms / 4 KiB; use 80 ms / 16 KiB and check
        // Homebrew & mpv.app paths directly in case ViCTR was launched from Finder/Dock.
        for bin in [
            "mpv",
            "/opt/homebrew/bin/mpv",
            "/usr/local/bin/mpv",
            "/Applications/mpv.app/Contents/MacOS/mpv",
        ] {
            out.push((bin, mpv_args("--audio-buffer=0.08", "--stream-buffer-size=16k")));
        }
        for bin in ["ffplay", "/opt/homebrew/bin/ffplay", "/usr/local/bin/ffplay"] {
            out.push((bin, ffplay_args.clone()));
        }
    } else {
        out.push(("mpv", mpv_args("--audio-buffer=0.025", "--stream-buffer-size=4k")));
        out.push(("ffplay", ffplay_args));
    }
    out
}

#[cfg(target_os = "linux")]
fn shrink_pipe(child: &Child) {
    use std::os::unix::io::AsRawFd;
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    if let Some(stdin) = child.stdin.as_ref() {
        // F_SETPIPE_SZ: 4096 B (minimum page size = ~21 ms at 48 kHz stereo s16) keeps lip-sync tight
        unsafe { fcntl(stdin.as_raw_fd(), 1031, 4096i32) };
    }
}
#[cfg(not(target_os = "linux"))]
fn shrink_pipe(_child: &Child) {}

fn run_headless_output(
    params: Arc<Mutex<AudioParams>>,
    ring: Arc<AudioRing>,
    rec_tap: Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
    stream_tap: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
    stop: Arc<AtomicBool>,
) {
    let mut proc = Processor::new();
    let mut buf = vec![0i16; BLOCK * 2];
    let mut bytes = vec![0u8; BLOCK * 4];
    let block_dur = Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
    let mut next_tick = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(80) {
            next_tick = now;
        }
        next_tick += block_dur;

        let p = params.lock().unwrap().clone();
        proc.process(&p, &ring, &mut buf);
        for (k, s) in buf.iter().enumerate() {
            let b = s.to_le_bytes();
            bytes[2 * k] = b[0];
            bytes[2 * k + 1] = b[1];
        }
        if let Ok(mut tap_guard) = rec_tap.try_lock() {
            if let Some(ref mut w) = *tap_guard {
                let _ = w.write_all(&bytes);
            }
        }
        if let Ok(mut st_guard) = stream_tap.try_lock() {
            if let Some(ref tx) = *st_guard {
                if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = tx.try_send(bytes.clone()) {
                    *st_guard = None;
                }
            }
        }
    }
}

fn run_output(
    params: Arc<Mutex<AudioParams>>,
    ring: Arc<AudioRing>,
    status: Arc<Mutex<String>>,
    rec_tap: Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
    stream_tap: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
    sink_state: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
) {
    let mut proc = Processor::new();
    let mut buf = vec![0i16; BLOCK * 2];
    let mut bytes = vec![0u8; BLOCK * 4];
    for (cmd, args) in sinks() {
        if stop.load(Ordering::SeqCst) {
            sink_state.store(SINK_UNAVAILABLE, Ordering::Release);
            return;
        }
        let child = Command::new(cmd).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let mut child: Child = match child {
            Ok(c) => c,
            Err(_) => continue,
        };
        shrink_pipe(&child);
        let mut stdin = child.stdin.take().unwrap();
        *status.lock().unwrap() = format!("Sound out through {cmd}");
        sink_state.store(SINK_READY, Ordering::Release);
        let mut written = 0usize;
        let block_dur = Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
        let mut next_tick = Instant::now();
        let pace_output = !cfg!(target_os = "linux");
        let ok = loop {
            if stop.load(Ordering::SeqCst) {
                let _ = child.kill();
                sink_state.store(SINK_UNAVAILABLE, Ordering::Release);
                return;
            }
            if pace_output {
                let now = Instant::now();
                if next_tick > now {
                    std::thread::sleep(next_tick - now);
                } else if now.duration_since(next_tick) > Duration::from_millis(80) {
                    next_tick = now;
                }
                next_tick += block_dur;
            }
            let p = params.lock().unwrap().clone();
            proc.process(&p, &ring, &mut buf);
            for (k, s) in buf.iter().enumerate() {
                let b = s.to_le_bytes();
                bytes[2 * k] = b[0];
                bytes[2 * k + 1] = b[1];
            }
            if let Ok(mut tap_guard) = rec_tap.try_lock() {
                if let Some(ref mut w) = *tap_guard {
                    let _ = w.write_all(&bytes);
                }
            }
            if let Ok(mut st_guard) = stream_tap.try_lock() {
                if let Some(ref tx) = *st_guard {
                    if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = tx.try_send(bytes.clone()) {
                        *st_guard = None;
                    }
                }
            }
            if stdin.write_all(&bytes).is_err() {
                break written > (RATE as usize) * 4; // ran for a while: it was a real sink
            }
            written += bytes.len();
        };
        let _ = child.kill();
        let _ = child.wait();
        if ok {
            sink_state.store(SINK_UNAVAILABLE, Ordering::Release);
            *status.lock().unwrap() = format!("Sound output ({cmd}) stopped.");
            return;
        }
        sink_state.store(SINK_PROBING, Ordering::Release);
    }
    sink_state.store(SINK_UNAVAILABLE, Ordering::Release);
    *status.lock().unwrap() = "No local audio sink CLI found (libmpv will use system audio directly).".to_string();
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn engine_writes_to_sink() {
        let fake = "/tmp/crtfake";
        if !std::path::Path::new(&format!("{fake}/pacat")).exists() {
            return;
        }
        let _ = std::fs::remove_file(format!("{fake}/sound.raw"));
        let path = std::env::var("PATH").unwrap_or_default();
        unsafe { std::env::set_var("PATH", format!("{fake}:{path}")) };
        let eng = AudioEngine::start();
        {
            let mut p = eng.params.lock().unwrap();
            p.rf = true;
            p.snr_db = -25.0;
        }
        std::thread::sleep(Duration::from_millis(1500));
        let st = eng.status.lock().unwrap().clone();
        drop(eng);
        std::thread::sleep(Duration::from_millis(200));
        let len = std::fs::metadata(format!("{fake}/sound.raw")).map(|m| m.len()).unwrap_or(0);
        println!("status: {st}, bytes: {len}");
        assert!(st.contains("pacat"));
        assert!(len > 10000);
    }
}
