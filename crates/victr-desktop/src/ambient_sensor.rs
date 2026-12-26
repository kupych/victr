//! Cross-platform laptop Ambient Light Sensor (ALS) reader for automatic CRT room lighting.
//!
//! Zero external crate dependencies:
//! - **macOS:** Dynamically loads `IOKit` + `CoreFoundation` via `dlopen`:
//!   1. `IOHIDEventSystemClient` (`PrimaryUsagePage = 0xff00 / 0x04` on Apple Silicon M-series,
//!      plus standard USB HID ALS `0x20 / 0x41`).
//!   2. `AppleLMUController` (`IOConnectCallMethod`) on Intel MacBooks.
//!   3. `ioreg` fallback scanning `"AmbientBrightness"` fixed-point lux values.
//! - **Linux:** Reads kernel IIO sysfs (`/sys/bus/iio/devices/iio:device*/in_illuminance_*`)
//!   with ACPI ALS (`/sys/bus/acpi/devices/ACPI0008:*/ali`) fallback.
//! - **Windows:** Spawns a single hidden PowerShell worker reading WinRT
//!   `Windows.Devices.Sensors.LightSensor::GetDefault().GetCurrentReading().IlluminanceInLux`.
//!
//! When disabled, no background thread or hardware connection is created.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct AmbientReading {
    pub lux: f32,
    pub source: &'static str,
}

#[derive(Clone, Debug, Default)]
pub enum SensorStatus {
    #[default]
    Idle,
    Probing,
    Active(AmbientReading),
    Unavailable(String),
}

/// Maps real-world illuminance (`lux >= 0`) to ViCTR's CRT `ambient` range (`0.0..=1.5`)
/// using a perceptual logarithmic curve (Weber–Fechner law):
/// - `0 lux` (pitch dark)       -> ~0.02
/// - `5 lux` (dim bedroom)      -> ~0.11
/// - `50 lux` (living room)     -> ~0.36
/// - `200 lux` (office/indoor)  -> ~0.57
/// - `500 lux` (bright indoor)  -> ~0.72
/// - `2000 lux` (window/sunlit) -> ~0.96
pub fn lux_to_ambient(lux: f32, sensitivity: f32) -> f32 {
    let l = if lux.is_finite() { lux.max(0.0) } else { 0.0 };
    let sens = if sensitivity.is_finite() {
        sensitivity.clamp(0.25, 2.0)
    } else {
        1.0
    };
    let norm = ((1.0 + l / 4.0).log10() / 3.1).clamp(0.0, 1.35).powf(1.15);
    (0.02 + norm * 1.10 * sens).clamp(0.0, 1.5)
}

/// Exponentially smooths `current` toward `target` with time constant `tau_secs` (~1.4s)
/// so waving a hand briefly over the sensor doesn't cause jarring CRT reflection flicker.
pub fn smooth_ambient(current: f32, target: f32, dt_secs: f32, tau_secs: f32) -> f32 {
    if !dt_secs.is_finite() || dt_secs <= 0.0 || tau_secs <= 0.0 {
        return current;
    }
    let dt = dt_secs.min(0.5);
    let alpha = 1.0 - (-dt / tau_secs).exp();
    (current + (target - current) * alpha).clamp(0.0, 1.5)
}

pub struct AmbientSensor {
    enabled: bool,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<SensorStatus>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl AmbientSensor {
    pub fn new() -> Self {
        Self {
            enabled: false,
            stop: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(SensorStatus::Idle)),
            worker: None,
        }
    }

    pub fn set_enabled(&mut self, enable: bool) {
        if enable == self.enabled {
            return;
        }
        self.enabled = enable;
        if enable {
            let stop = Arc::new(AtomicBool::new(false));
            let status = self.status.clone();
            if let Ok(mut st) = status.lock() {
                *st = SensorStatus::Probing;
            }
            self.stop = stop.clone();
            self.worker = std::thread::Builder::new()
                .name("victr-als".into())
                .spawn(move || run_sensor_loop(stop, status))
                .ok();
        } else {
            self.stop.store(true, Ordering::Relaxed);
            self.worker = None;
            if let Ok(mut st) = self.status.lock() {
                *st = SensorStatus::Idle;
            }
        }
    }

    pub fn status(&self) -> SensorStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(SensorStatus::Idle)
    }

    /// Returns `Some(new_ambient)` when enabled and an active lux reading is available,
    /// smoothly moving `current_ambient` toward the sensor target.
    pub fn poll_ambient(&self, dt_secs: f32, sensitivity: f32, current_ambient: f32) -> Option<f32> {
        if !self.enabled {
            return None;
        }
        let reading = match self.status.lock().ok()?.clone() {
            SensorStatus::Active(r) => r,
            _ => return None,
        };
        let target = lux_to_ambient(reading.lux, sensitivity);
        Some(smooth_ambient(current_ambient, target, dt_secs, 1.4))
    }
}

impl Drop for AmbientSensor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) {
    let mut waited = 0u64;
    while waited < total_ms && !stop.load(Ordering::Relaxed) {
        let step = (total_ms - waited).min(100);
        std::thread::sleep(Duration::from_millis(step));
        waited += step;
    }
}

// ============================================================================
// Linux: IIO sysfs (`/sys/bus/iio/devices`) + ACPI ALS (`/sys/bus/acpi/devices`)
// ============================================================================

#[cfg(any(target_os = "linux", test))]
fn read_f32_file(path: &std::path::Path) -> Option<f32> {
    std::fs::read_to_string(path).ok()?.trim().parse::<f32>().ok()
}

#[cfg(any(target_os = "linux", test))]
fn probe_iio_dir(root: &std::path::Path) -> Option<AmbientReading> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        for name in ["in_illuminance_input", "in_illuminance0_input"] {
            if let Some(lux) = read_f32_file(&dir.join(name)) {
                if lux.is_finite() && lux >= 0.0 {
                    return Some(AmbientReading {
                        lux,
                        source: "Linux IIO",
                    });
                }
            }
        }
        for (raw_name, scale_name) in [
            ("in_illuminance_raw", "in_illuminance_scale"),
            ("in_illuminance0_raw", "in_illuminance0_scale"),
            ("in_illuminance_raw", "in_illuminance_calibscale"),
        ] {
            if let Some(raw) = read_f32_file(&dir.join(raw_name)) {
                let scale = read_f32_file(&dir.join(scale_name)).unwrap_or(1.0);
                let lux = raw * scale;
                if lux.is_finite() && lux >= 0.0 {
                    return Some(AmbientReading {
                        lux,
                        source: "Linux IIO",
                    });
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn probe_acpi_als() -> Option<AmbientReading> {
    let entries = std::fs::read_dir("/sys/bus/acpi/devices").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("ACPI0008:") {
            continue;
        }
        if let Some(lux) = read_f32_file(&entry.path().join("ali")) {
            if lux.is_finite() && lux >= 0.0 {
                return Some(AmbientReading {
                    lux,
                    source: "ACPI ALS",
                });
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn run_sensor_loop(stop: Arc<AtomicBool>, status: Arc<Mutex<SensorStatus>>) {
    let iio_root = std::path::Path::new("/sys/bus/iio/devices");
    while !stop.load(Ordering::Relaxed) {
        let reading = probe_iio_dir(iio_root).or_else(probe_acpi_als);
        let ok = reading.is_some();
        if let Ok(mut st) = status.lock() {
            match reading {
                Some(r) => *st = SensorStatus::Active(r),
                None => {
                    *st = SensorStatus::Unavailable(
                        "No ambient light sensor found in /sys/bus/iio or ACPI.".into(),
                    );
                }
            }
        }
        let delay_ms = if ok { 500 } else { 3000 };
        sleep_interruptible(&stop, delay_ms);
    }
}

// ============================================================================
// macOS: IOKit IOHIDEventSystemClient (Apple Silicon) + AppleLMUController (Intel) + ioreg
// ============================================================================

#[cfg(any(target_os = "macos", test))]
fn parse_ioreg_ambient_brightness(text: &str) -> Option<f32> {
    for line in text.lines() {
        if !line.contains("AmbientBrightness") {
            continue;
        }
        let (_, rhs) = line.split_once('=')?;
        let tok = rhs.trim().trim_matches('"').split_whitespace().next()?;
        if let Ok(v) = tok.parse::<f64>() {
            if v.is_finite() && v >= 0.0 {
                // Apple display drivers store AmbientBrightness as 16.16 fixed-point lux.
                let lux = if v > 10_000.0 { v / 65536.0 } else { v };
                return Some(lux as f32);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
mod macos_als {
    use super::{AmbientReading, parse_ioreg_ambient_brightness};
    use std::ffi::{c_char, c_double, c_int, c_void};
    use std::process::{Command, Stdio};

    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFArrayRef = *const c_void;
    type IOHIDEventSystemClientRef = *const c_void;
    type IOHIDServiceClientRef = *const c_void;
    type IOHIDEventRef = *const c_void;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_IOHID_EVENT_TYPE_ALS: i64 = 12;
    const K_IOHID_EVENT_FIELD_ALS_LEVEL: i32 = (12 << 16);

    unsafe fn sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
        let ptr = unsafe { libc::dlsym(handle, name.as_ptr() as *const c_char) };
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy(&ptr) })
        }
    }

    pub struct MacAlsProber {
        cf: *mut c_void,
        iokit: *mut c_void,
        // 0 = auto, 1 = IOHID, 2 = AppleLMU, 3 = ioreg
        preferred: u8,
    }

    impl MacAlsProber {
        pub fn new() -> Self {
            let cf = unsafe {
                libc::dlopen(
                    b"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation\0".as_ptr()
                        as *const c_char,
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                )
            };
            let iokit = unsafe {
                libc::dlopen(
                    b"/System/Library/Frameworks/IOKit.framework/IOKit\0".as_ptr() as *const c_char,
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                )
            };
            Self {
                cf,
                iokit,
                preferred: 0,
            }
        }

        pub fn read(&mut self) -> Option<AmbientReading> {
            match self.preferred {
                1 => {
                    if let Some(r) = self.read_iohid() {
                        return Some(r);
                    }
                }
                2 => {
                    if let Some(r) = self.read_lmu() {
                        return Some(r);
                    }
                }
                3 => {
                    if let Some(r) = self.read_ioreg() {
                        return Some(r);
                    }
                }
                _ => {}
            }
            if let Some(r) = self.read_iohid() {
                self.preferred = 1;
                return Some(r);
            }
            if let Some(r) = self.read_lmu() {
                self.preferred = 2;
                return Some(r);
            }
            if let Some(r) = self.read_ioreg() {
                self.preferred = 3;
                return Some(r);
            }
            None
        }

        fn read_iohid(&self) -> Option<AmbientReading> {
            if self.cf.is_null() || self.iokit.is_null() {
                return None;
            }
            unsafe {
                let cf_release: extern "C" fn(CFTypeRef) = sym(self.cf, b"CFRelease\0")?;
                let cf_string_create: extern "C" fn(CFAllocatorRef, *const c_char, u32) -> CFStringRef =
                    sym(self.cf, b"CFStringCreateWithCString\0")?;
                let cf_number_create: extern "C" fn(CFAllocatorRef, isize, *const c_void) -> CFNumberRef =
                    sym(self.cf, b"CFNumberCreate\0")?;
                let cf_dict_create: extern "C" fn(
                    CFAllocatorRef,
                    *const *const c_void,
                    *const *const c_void,
                    isize,
                    *const c_void,
                    *const c_void,
                ) -> CFDictionaryRef = sym(self.cf, b"CFDictionaryCreate\0")?;
                let cf_array_count: extern "C" fn(CFArrayRef) -> isize =
                    sym(self.cf, b"CFArrayGetCount\0")?;
                let cf_array_val: extern "C" fn(CFArrayRef, isize) -> *const c_void =
                    sym(self.cf, b"CFArrayGetValueAtIndex\0")?;
                let key_cbs = libc::dlsym(
                    self.cf,
                    b"kCFTypeDictionaryKeyCallBacks\0".as_ptr() as *const c_char,
                ) as *const c_void;
                let val_cbs = libc::dlsym(
                    self.cf,
                    b"kCFTypeDictionaryValueCallBacks\0".as_ptr() as *const c_char,
                ) as *const c_void;

                let hid_create: extern "C" fn(CFAllocatorRef) -> IOHIDEventSystemClientRef =
                    sym(self.iokit, b"IOHIDEventSystemClientCreate\0")?;
                let hid_set_match: extern "C" fn(IOHIDEventSystemClientRef, CFDictionaryRef) -> c_int =
                    sym(self.iokit, b"IOHIDEventSystemClientSetMatching\0")?;
                let hid_copy_services: extern "C" fn(IOHIDEventSystemClientRef) -> CFArrayRef =
                    sym(self.iokit, b"IOHIDEventSystemClientCopyServices\0")?;
                let hid_copy_event: extern "C" fn(IOHIDServiceClientRef, i64, i32, i64) -> IOHIDEventRef =
                    sym(self.iokit, b"IOHIDServiceClientCopyEvent\0")?;
                let hid_get_float: extern "C" fn(IOHIDEventRef, i32) -> c_double =
                    sym(self.iokit, b"IOHIDEventGetFloatValue\0")?;

                let client = hid_create(std::ptr::null());
                if client.is_null() {
                    return None;
                }

                let mut result: Option<AmbientReading> = None;
                // Try Apple Silicon SPU ALS (0xff00 / 4), then standard HID ALS (0x20 / 0x41).
                for (page, usage) in [(0xff00_i32, 4_i32), (0x20_i32, 0x41_i32)] {
                    let k_page = cf_string_create(
                        std::ptr::null(),
                        b"PrimaryUsagePage\0".as_ptr() as *const c_char,
                        K_CF_STRING_ENCODING_UTF8,
                    );
                    let k_usage = cf_string_create(
                        std::ptr::null(),
                        b"PrimaryUsage\0".as_ptr() as *const c_char,
                        K_CF_STRING_ENCODING_UTF8,
                    );
                    let n_page = cf_number_create(
                        std::ptr::null(),
                        K_CF_NUMBER_SINT32_TYPE,
                        &page as *const i32 as *const c_void,
                    );
                    let n_usage = cf_number_create(
                        std::ptr::null(),
                        K_CF_NUMBER_SINT32_TYPE,
                        &usage as *const i32 as *const c_void,
                    );
                    let keys = [k_page as *const c_void, k_usage as *const c_void];
                    let vals = [n_page as *const c_void, n_usage as *const c_void];
                    let dict = cf_dict_create(
                        std::ptr::null(),
                        keys.as_ptr(),
                        vals.as_ptr(),
                        2,
                        key_cbs,
                        val_cbs,
                    );
                    if !dict.is_null() {
                        hid_set_match(client, dict);
                        let services = hid_copy_services(client);
                        if !services.is_null() {
                            let count = cf_array_count(services);
                            for idx in 0..count {
                                let svc = cf_array_val(services, idx) as IOHIDServiceClientRef;
                                if svc.is_null() {
                                    continue;
                                }
                                let ev = hid_copy_event(svc, K_IOHID_EVENT_TYPE_ALS, 0, 0);
                                if !ev.is_null() {
                                    let lux = hid_get_float(ev, K_IOHID_EVENT_FIELD_ALS_LEVEL);
                                    cf_release(ev);
                                    if lux.is_finite() && lux >= 0.0 {
                                        result = Some(AmbientReading {
                                            lux: lux as f32,
                                            source: "IOKit HID",
                                        });
                                        break;
                                    }
                                }
                            }
                            cf_release(services);
                        }
                        cf_release(dict);
                    }
                    if !k_page.is_null() { cf_release(k_page); }
                    if !k_usage.is_null() { cf_release(k_usage); }
                    if !n_page.is_null() { cf_release(n_page); }
                    if !n_usage.is_null() { cf_release(n_usage); }
                    if result.is_some() {
                        break;
                    }
                }
                cf_release(client);
                result
            }
        }

        fn read_lmu(&self) -> Option<AmbientReading> {
            if self.iokit.is_null() {
                return None;
            }
            unsafe {
                let io_matching: extern "C" fn(*const c_char) -> CFDictionaryRef =
                    sym(self.iokit, b"IOServiceMatching\0")?;
                let io_get_service: extern "C" fn(u32, CFDictionaryRef) -> u32 =
                    sym(self.iokit, b"IOServiceGetMatchingService\0")?;
                let io_open: extern "C" fn(u32, u32, u32, *mut u32) -> c_int =
                    sym(self.iokit, b"IOServiceOpen\0")?;
                let io_close: extern "C" fn(u32) -> c_int = sym(self.iokit, b"IOServiceClose\0")?;
                let io_release: extern "C" fn(u32) -> c_int =
                    sym(self.iokit, b"IOObjectRelease\0")?;
                let io_call_method: extern "C" fn(
                    u32,
                    u32,
                    *const u64,
                    u32,
                    *const c_void,
                    usize,
                    *mut u64,
                    *mut u32,
                    *mut c_void,
                    *mut usize,
                ) -> c_int = sym(self.iokit, b"IOConnectCallMethod\0")?;

                let matching = io_matching(b"AppleLMUController\0".as_ptr() as *const c_char);
                if matching.is_null() {
                    return None;
                }
                let service = io_get_service(0, matching);
                if service == 0 {
                    return None;
                }
                let mut conn: u32 = 0;
                let kr = io_open(service, libc::mach_task_self(), 0, &mut conn);
                if kr != 0 || conn == 0 {
                    io_release(service);
                    return None;
                }
                let mut values = [0u64; 2];
                let mut out_cnt: u32 = 2;
                let kr2 = io_call_method(
                    conn,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    values.as_mut_ptr(),
                    &mut out_cnt,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                io_close(conn);
                io_release(service);
                if kr2 != 0 {
                    return None;
                }
                let avg = if out_cnt >= 2 {
                    (values[0] as f64 + values[1] as f64) * 0.5
                } else {
                    values[0] as f64
                };
                // Modern Intel MacBook LMU reports 16.16-scaled illuminance (~0..67_092_480 -> ~0..1024 lux).
                let lux = (avg / 65536.0).max(0.0) as f32;
                Some(AmbientReading {
                    lux,
                    source: "Apple LMU",
                })
            }
        }

        fn read_ioreg(&self) -> Option<AmbientReading> {
            for cls in ["AppleCLCD2", "AppleARMBacklight", "AppleBacklightDisplay"] {
                let Ok(out) = Command::new("/usr/sbin/ioreg")
                    .args(["-r", "-c", cls, "-w", "0"])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                else {
                    continue;
                };
                if !out.status.success() {
                    continue;
                }
                let txt = String::from_utf8_lossy(&out.stdout);
                if let Some(lux) = parse_ioreg_ambient_brightness(&txt) {
                    return Some(AmbientReading {
                        lux,
                        source: "macOS ioreg",
                    });
                }
            }
            None
        }
    }

    impl Drop for MacAlsProber {
        fn drop(&mut self) {
            unsafe {
                if !self.iokit.is_null() {
                    libc::dlclose(self.iokit);
                }
                if !self.cf.is_null() {
                    libc::dlclose(self.cf);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn run_sensor_loop(stop: Arc<AtomicBool>, status: Arc<Mutex<SensorStatus>>) {
    let mut prober = macos_als::MacAlsProber::new();
    while !stop.load(Ordering::Relaxed) {
        let reading = prober.read();
        let ok = reading.is_some();
        if let Ok(mut st) = status.lock() {
            match reading {
                Some(r) => *st = SensorStatus::Active(r),
                None => {
                    *st = SensorStatus::Unavailable(
                        "No ambient light sensor detected on this Mac.".into(),
                    );
                }
            }
        }
        let delay_ms = if ok { 500 } else { 3000 };
        sleep_interruptible(&stop, delay_ms);
    }
}

// ============================================================================
// Windows: persistent hidden PowerShell worker reading WinRT LightSensor
// ============================================================================

#[cfg(target_os = "windows")]
fn run_sensor_loop(stop: Arc<AtomicBool>, status: Arc<Mutex<SensorStatus>>) {
    use std::io::{BufRead, BufReader};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = concat!(
        "$ErrorActionPreference='SilentlyContinue';",
        "$null=[Windows.Devices.Sensors.LightSensor,Windows.Devices.Sensors,ContentType=WindowsRuntime];",
        "$s=[Windows.Devices.Sensors.LightSensor]::GetDefault();",
        "if($null -eq $s){[Console]::Out.WriteLine('NONE');[Console]::Out.Flush();exit 0}",
        "while($true){",
        "$r=$s.GetCurrentReading();",
        "if($null -ne $r){[Console]::Out.WriteLine($r.IlluminanceInLux.ToString([System.Globalization.CultureInfo]::InvariantCulture));[Console]::Out.Flush()}",
        "Start-Sleep -Milliseconds 1000}"
    );

    let mut child = match Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            if let Ok(mut st) = status.lock() {
                *st = SensorStatus::Unavailable(format!("Windows LightSensor unavailable: {e}"));
            }
            return;
        }
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return;
    };
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let s = line.trim();
                if s.eq_ignore_ascii_case("NONE") {
                    if let Ok(mut st) = status.lock() {
                        *st = SensorStatus::Unavailable(
                            "No Windows ambient light sensor detected on this PC.".into(),
                        );
                    }
                    break;
                }
                if let Ok(lux) = s.parse::<f32>() {
                    if lux.is_finite() && lux >= 0.0 {
                        if let Ok(mut st) = status.lock() {
                            *st = SensorStatus::Active(AmbientReading {
                                lux,
                                source: "Windows LightSensor",
                            });
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn run_sensor_loop(_stop: Arc<AtomicBool>, status: Arc<Mutex<SensorStatus>>) {
    if let Ok(mut st) = status.lock() {
        *st = SensorStatus::Unavailable("Ambient light sensor not supported on this OS.".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lux_curve_is_monotonic_and_physically_calibrated() {
        let dark = lux_to_ambient(0.0, 1.0);
        let dim = lux_to_ambient(5.0, 1.0);
        let room = lux_to_ambient(50.0, 1.0);
        let office = lux_to_ambient(250.0, 1.0);
        let bright = lux_to_ambient(2000.0, 1.0);
        assert!(dark >= 0.0 && dark <= 0.05, "dark={dark}");
        assert!(dim > dark && dim < 0.25, "dim={dim}");
        assert!(room > dim && room < 0.55, "room={room}");
        assert!(office > room && office < 0.85, "office={office}");
        assert!(bright > office && bright <= 1.5, "bright={bright}");
        assert_eq!(lux_to_ambient(f32::NAN, 1.0), dark);
        assert!(lux_to_ambient(200.0, 1.5) > lux_to_ambient(200.0, 0.5));
    }

    #[test]
    fn smoothing_converges_without_overshoot() {
        let mut v = 0.25;
        let target = 0.80;
        for _ in 0..300 {
            v = smooth_ambient(v, target, 1.0 / 60.0, 1.4);
            assert!(v >= 0.25 && v <= target + 1e-5);
        }
        assert!((v - target).abs() < 0.05, "v={v}");
    }

    #[test]
    fn probes_linux_iio_sysfs_both_input_and_raw_scale() {
        let root = std::env::temp_dir().join(format!("victr-iio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dev = root.join("iio:device0");
        std::fs::create_dir_all(&dev).unwrap();

        std::fs::write(dev.join("in_illuminance_raw"), "250\n").unwrap();
        std::fs::write(dev.join("in_illuminance_scale"), "0.5\n").unwrap();
        let r1 = probe_iio_dir(&root).unwrap();
        assert!((r1.lux - 125.0).abs() < 1e-3);

        std::fs::write(dev.join("in_illuminance_input"), "420\n").unwrap();
        let r2 = probe_iio_dir(&root).unwrap();
        assert!((r2.lux - 420.0).abs() < 1e-3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_macos_ioreg_ambient_brightness() {
        let sample = r#"
          | |   "AmbientBrightness" = 9830400
        "#;
        let lux = parse_ioreg_ambient_brightness(sample).unwrap();
        assert!((lux - 150.0).abs() < 0.1, "lux={lux}");
    }
}
