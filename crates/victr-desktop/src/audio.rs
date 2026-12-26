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
            "--demuxer-max-bytes=16k",
            "--demuxer-max-back-bytes=0",
            "--demuxer-readahead-secs=0",
            "-",
        ]
    };
    let ffplay_args = vec![
        "-nodisp",
        "-autoexit",
        "-loglevel",
        "quiet",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-sync",
        "audio",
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

/// Native macOS CoreAudio (`AudioToolbox.framework` `AudioQueue`) low-latency sink (~25 ms).
/// Eliminates the 2–3 second pipe/demuxer delay from spawning `mpv`/`ffplay` for CRT synth
/// audio (static, whack, degauss, flyback whine) and works with zero external CLI tools.
#[cfg(target_os = "macos")]
mod macos_coreaudio {
    use super::*;
    use std::ffi::{c_char, c_void};

    const CHUNKS_PER_BUF: usize = 2; // 2 × 256 = 512 frames (~10.67 ms per buffer)
    const NUM_BUFFERS: usize = 3;    // ~21–32 ms total latency
    const BUF_FRAMES: usize = BLOCK * CHUNKS_PER_BUF;
    const BUF_BYTES: u32 = (BUF_FRAMES * 4) as u32;

    const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const K_LPCM_FLAG_SIGNED_INT: u32 = 1 << 2;
    const K_LPCM_FLAG_PACKED: u32 = 1 << 3;

    #[repr(C)]
    struct AudioStreamBasicDescription {
        m_sample_rate: f64,
        m_format_id: u32,
        m_format_flags: u32,
        m_bytes_per_packet: u32,
        m_frames_per_packet: u32,
        m_bytes_per_frame: u32,
        m_channels_per_frame: u32,
        m_bits_per_channel: u32,
        m_reserved: u32,
    }

    #[repr(C)]
    struct AudioQueueBuffer {
        m_audio_data_bytes_capacity: u32,
        m_audio_data: *mut c_void,
        m_audio_data_byte_size: u32,
        m_user_data: *mut c_void,
        m_packet_description_capacity: u32,
        m_packet_descriptions: *mut c_void,
        m_packet_description_count: u32,
    }

    type AudioQueueRef = *mut c_void;
    type AudioQueueOutputCallback =
        extern "C" fn(*mut c_void, AudioQueueRef, *mut AudioQueueBuffer);
    type FnEnqueue =
        extern "C" fn(AudioQueueRef, *mut AudioQueueBuffer, u32, *const c_void) -> i32;

    struct CoreAudioCtx {
        proc: Processor,
        params: Arc<Mutex<AudioParams>>,
        last_params: AudioParams,
        ring: Arc<AudioRing>,
        rec_tap: Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
        stream_tap: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
        stop: Arc<AtomicBool>,
        pcm: Vec<i16>,
        bytes: Vec<u8>,
        enqueue: FnEnqueue,
    }

    unsafe fn sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
        let ptr = unsafe { libc::dlsym(handle, name.as_ptr() as *const c_char) };
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy(&ptr) })
        }
    }

    fn fill_buffer(ctx: &mut CoreAudioCtx, buf: &mut AudioQueueBuffer) {
        if buf.m_audio_data.is_null() {
            buf.m_audio_data_byte_size = 0;
            return;
        }
        if let Ok(g) = ctx.params.try_lock() {
            ctx.last_params = g.clone();
        }
        let p = ctx.last_params.clone();
        let out_slice = unsafe {
            std::slice::from_raw_parts_mut(
                buf.m_audio_data as *mut u8,
                (BUF_BYTES as usize).min(buf.m_audio_data_bytes_capacity as usize),
            )
        };
        let mut off = 0usize;
        for _ in 0..CHUNKS_PER_BUF {
            ctx.proc.process(&p, &ctx.ring, &mut ctx.pcm);
            for (k, s) in ctx.pcm.iter().enumerate() {
                let b = s.to_le_bytes();
                ctx.bytes[2 * k] = b[0];
                ctx.bytes[2 * k + 1] = b[1];
            }
            let n = ctx.bytes.len().min(out_slice.len().saturating_sub(off));
            out_slice[off..off + n].copy_from_slice(&ctx.bytes[..n]);
            off += n;

            if let Ok(mut tap_guard) = ctx.rec_tap.try_lock() {
                if let Some(ref mut w) = *tap_guard {
                    let _ = w.write_all(&ctx.bytes);
                }
            }
            if let Ok(mut st_guard) = ctx.stream_tap.try_lock() {
                if let Some(ref tx) = *st_guard {
                    if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) =
                        tx.try_send(ctx.bytes.clone())
                    {
                        *st_guard = None;
                    }
                }
            }
        }
        buf.m_audio_data_byte_size = off as u32;
    }

    extern "C" fn aq_callback(
        user_data: *mut c_void,
        aq: AudioQueueRef,
        buf_ptr: *mut AudioQueueBuffer,
    ) {
        if user_data.is_null() || buf_ptr.is_null() {
            return;
        }
        let ctx = unsafe { &mut *(user_data as *mut CoreAudioCtx) };
        if ctx.stop.load(Ordering::Relaxed) {
            return;
        }
        let buf = unsafe { &mut *buf_ptr };
        fill_buffer(ctx, buf);
        let _ = (ctx.enqueue)(aq, buf_ptr, 0, std::ptr::null());
    }

    /// Runs the native CoreAudio AudioQueue loop until `stop` is signalled.
    /// Returns `true` if CoreAudio opened and ran; returns `false` if unavailable
    /// (so `run_output` can fall back to CLI sinks).
    pub fn try_run(
        params: &Arc<Mutex<AudioParams>>,
        ring: &Arc<AudioRing>,
        status: &Arc<Mutex<String>>,
        rec_tap: &Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
        stream_tap: &Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
        sink_state: &Arc<AtomicU8>,
        stop: &Arc<AtomicBool>,
    ) -> bool {
        let lib = unsafe {
            libc::dlopen(
                b"/System/Library/Frameworks/AudioToolbox.framework/AudioToolbox\0".as_ptr()
                    as *const c_char,
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            )
        };
        if lib.is_null() {
            return false;
        }

        let res = unsafe {
            let Some(aq_new): Option<
                extern "C" fn(
                    *const AudioStreamBasicDescription,
                    AudioQueueOutputCallback,
                    *mut c_void,
                    *const c_void,
                    *const c_void,
                    u32,
                    *mut AudioQueueRef,
                ) -> i32,
            > = sym(lib, b"AudioQueueNewOutput\0") else {
                libc::dlclose(lib);
                return false;
            };
            let Some(aq_alloc): Option<
                extern "C" fn(AudioQueueRef, u32, *mut *mut AudioQueueBuffer) -> i32,
            > = sym(lib, b"AudioQueueAllocateBuffer\0")
            else {
                libc::dlclose(lib);
                return false;
            };
            let Some(aq_enqueue): Option<FnEnqueue> = sym(lib, b"AudioQueueEnqueueBuffer\0") else {
                libc::dlclose(lib);
                return false;
            };
            let Some(aq_start): Option<extern "C" fn(AudioQueueRef, *const c_void) -> i32> =
                sym(lib, b"AudioQueueStart\0")
            else {
                libc::dlclose(lib);
                return false;
            };
            let Some(aq_stop): Option<extern "C" fn(AudioQueueRef, u8) -> i32> =
                sym(lib, b"AudioQueueStop\0")
            else {
                libc::dlclose(lib);
                return false;
            };
            let Some(aq_dispose): Option<extern "C" fn(AudioQueueRef, u8) -> i32> =
                sym(lib, b"AudioQueueDispose\0")
            else {
                libc::dlclose(lib);
                return false;
            };

            let asbd = AudioStreamBasicDescription {
                m_sample_rate: RATE as f64,
                m_format_id: K_AUDIO_FORMAT_LINEAR_PCM,
                m_format_flags: K_LPCM_FLAG_SIGNED_INT | K_LPCM_FLAG_PACKED,
                m_bytes_per_packet: 4,
                m_frames_per_packet: 1,
                m_bytes_per_frame: 4,
                m_channels_per_frame: 2,
                m_bits_per_channel: 16,
                m_reserved: 0,
            };

            let init_params = params.lock().map(|g| g.clone()).unwrap_or_default();
            let ctx_ptr = Box::into_raw(Box::new(CoreAudioCtx {
                proc: Processor::new(),
                params: params.clone(),
                last_params: init_params,
                ring: ring.clone(),
                rec_tap: rec_tap.clone(),
                stream_tap: stream_tap.clone(),
                stop: stop.clone(),
                pcm: vec![0i16; BLOCK * 2],
                bytes: vec![0u8; BLOCK * 4],
                enqueue: aq_enqueue,
            }));

            let mut aq: AudioQueueRef = std::ptr::null_mut();
            if aq_new(
                &asbd,
                aq_callback,
                ctx_ptr as *mut c_void,
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut aq,
            ) != 0
                || aq.is_null()
            {
                let _ = Box::from_raw(ctx_ptr);
                libc::dlclose(lib);
                return false;
            }

            let mut alloc_ok = true;
            for _ in 0..NUM_BUFFERS {
                let mut buf_ptr: *mut AudioQueueBuffer = std::ptr::null_mut();
                if aq_alloc(aq, BUF_BYTES, &mut buf_ptr) != 0 || buf_ptr.is_null() {
                    alloc_ok = false;
                    break;
                }
                fill_buffer(&mut *ctx_ptr, &mut *buf_ptr);
                if aq_enqueue(aq, buf_ptr, 0, std::ptr::null()) != 0 {
                    alloc_ok = false;
                    break;
                }
            }
            if !alloc_ok || aq_start(aq, std::ptr::null()) != 0 {
                aq_dispose(aq, 1);
                let _ = Box::from_raw(ctx_ptr);
                libc::dlclose(lib);
                return false;
            }

            *status.lock().unwrap() = "Sound out through CoreAudio (low-latency)".to_string();
            sink_state.store(SINK_READY, Ordering::Release);

            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            aq_stop(aq, 1);
            aq_dispose(aq, 1);
            // `ctx_ptr` stays alive until `AudioQueueDispose(aq, true)` has returned.
            let _ = Box::from_raw(ctx_ptr);
            libc::dlclose(lib);
            true
        };
        if res {
            sink_state.store(SINK_UNAVAILABLE, Ordering::Release);
        }
        res
    }
}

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
    #[cfg(target_os = "macos")]
    {
        if macos_coreaudio::try_run(&params, &ring, &status, &rec_tap, &stream_tap, &sink_state, &stop) {
            return;
        }
    }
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
