//! Cross-platform OS idle / screensaver inhibitor for ViCTR.
//!
//! Prevents desktop idle daemons (`hypridle`, GNOME, KDE, `swayidle`, macOS sleep,
//! Windows display sleep) from dimming or locking the screen while ViCTR is actively
//! playing video, running a libretro console or interactive web game channel
//! (e.g. PuzzleScript / PICO-8 with a gamepad), or receiving recent gamepad input.
//! Releases the lock automatically when paused, powered off, or when ViCTR exits.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Child, Command, Stdio};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct IdleInhibitor {
    active: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    child: Option<Child>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    last_attempt: Option<Instant>,
}

impl IdleInhibitor {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Transitions the OS idle inhibitor on or off (idempotent, cheap to call every frame).
    pub fn set_active(&mut self, want: bool) {
        if want == self.active {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if self.active {
                // Reap if the helper exited unexpectedly (e.g., bus restart) and allow retry after backoff.
                if let Some(ch) = self.child.as_mut() {
                    if let Ok(Some(_)) = ch.try_wait() {
                        self.child = None;
                        self.active = false;
                    }
                }
            }
            return;
        }
        if want {
            self.acquire();
        } else {
            self.release();
        }
    }

    #[cfg(target_os = "linux")]
    fn acquire(&mut self) {
        if self.last_attempt.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        self.last_attempt = Some(Instant::now());
        // `cat` blocks waiting on our piped stdin. The moment ViCTR drops the pipe
        // (even on SIGKILL / crash), `cat` receives EOF and `systemd-inhibit` exits
        // cleanly and releases the logind `idle` inhibitor with zero leaked processes.
        let spawn = Command::new("systemd-inhibit")
            .args([
                "--what=idle",
                "--who=ViCTR",
                "--why=Watching TV or playing a game",
                "--mode=block",
                "cat",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(ch) = spawn {
            self.child = Some(ch);
            self.active = true;
        }
    }

    #[cfg(target_os = "macos")]
    fn acquire(&mut self) {
        if self.last_attempt.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        self.last_attempt = Some(Instant::now());
        let pid = std::process::id().to_string();
        let spawn = Command::new("caffeinate")
            .args(["-di", "-w", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(ch) = spawn {
            self.child = Some(ch);
            self.active = true;
        }
    }

    #[cfg(target_os = "windows")]
    fn acquire(&mut self) {
        unsafe extern "system" {
            fn SetThreadExecutionState(es_flags: u32) -> u32;
        }
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        }
        self.active = true;
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn acquire(&mut self) {
        self.active = true;
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn release(&mut self) {
        self.active = false;
        self.last_attempt = None;
        if let Some(mut ch) = self.child.take() {
            // Drop piped stdin first so `cat` gets clean EOF, then reap cleanly.
            drop(ch.stdin.take());
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_millis(120) {
                if let Ok(Some(_)) = ch.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }

    #[cfg(target_os = "windows")]
    pub fn release(&mut self) {
        if self.active {
            unsafe extern "system" {
                fn SetThreadExecutionState(es_flags: u32) -> u32;
            }
            const ES_CONTINUOUS: u32 = 0x8000_0000;
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
            self.active = false;
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub fn release(&mut self) {
        self.active = false;
    }
}

impl Drop for IdleInhibitor {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_inhibitor_toggles_and_releases_cleanly() {
        let mut inh = IdleInhibitor::new();
        assert!(!inh.is_active());
        inh.set_active(false);
        assert!(!inh.is_active());
        inh.set_active(true);
        inh.release();
        assert!(!inh.is_active());
    }
}
