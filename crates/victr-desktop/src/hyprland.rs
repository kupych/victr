//! Optional Hyprland compositor IPC integration for Floating TV mode.
//!
//! On Wayland/Hyprland, global compositor rules draw borders, background blur,
//! drop shadows, and rounding around transparent windows unless explicitly
//! disabled per-window, and `winit`'s `WindowLevel::AlwaysOnTop` is a no-op
//! because `xdg-shell` has no pin/always-on-top protocol.
//!
//! When running inside Hyprland (`HYPRLAND_INSTANCE_SIGNATURE` is set), this
//! module talks to `hyprctl` on a dedicated FIFO background worker thread so
//! entering Floating TV mode automatically floats, hugs the CRT cabinet aspect
//! ratio, strips borders/blur/shadow/glow/rounding, and pins the TV — and
//! docking cleanly `unset`s every property back to the user's Hyprland theme.
//!
//! Supports both Hyprland 0.55+ Lua dispatchers (`hl.dsp.window.*`) and legacy
//! hyprlang (`setfloating` / `setprop`) seamlessly, and compiles to a zero-cost
//! no-op on non-Linux platforms or non-Hyprland compositors.

/// Aspect ratio of the CRT cabinet footprint (`cab_half = (1.55, 1.245)`),
/// leaving just enough breathing room for the soft shader drop shadow.
pub const FLOATING_TV_ASPECT: f32 = 1.245;

/// Compute a snug cabinet-hugging floating window size from the current window
/// dimensions (clamped to a comfortable desktop TV height).
pub fn floating_size_for(cur_h: u32) -> (u32, u32) {
    let h = cur_h.clamp(420, 560);
    let w = ((h as f32) * FLOATING_TV_ASPECT).round() as u32;
    (w, h)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HyprlandFlavor {
    /// Hyprland 0.55+ Lua config provider (`hl.dsp.window.*`).
    Lua,
    /// Legacy Hyprland (< 0.55 / hyprlang) dispatchers & `setprop`.
    Legacy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientInfo {
    pub address: String,
    pub floating: bool,
    pub pinned: bool,
    pub size: Option<(u32, u32)>,
}

/// Detect whether `hyprctl -j status` (or plain-text `hyprctl status`) reports
/// the modern Lua config provider (`Hyprland 0.55+`).
pub fn parse_status_flavor(stdout: &str) -> HyprlandFlavor {
    let trimmed = stdout.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if val
            .get("configProvider")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.to_ascii_lowercase().contains("lua"))
        {
            return HyprlandFlavor::Lua;
        }
    }
    for line in trimmed.lines() {
        if let Some(rest) = line.trim().strip_prefix("configProvider:") {
            if rest.trim().to_ascii_lowercase().contains("lua") {
                return HyprlandFlavor::Lua;
            }
        }
    }
    HyprlandFlavor::Legacy
}

/// Parse `hyprctl -j clients` JSON and return info for the window matching `pid`.
pub fn parse_client_for_pid(json: &str, pid: u32) -> Option<ClientInfo> {
    let arr = serde_json::from_str::<serde_json::Value>(json).ok()?;
    let clients = arr.as_array()?;
    let target = pid as i64;
    for c in clients {
        if c.get("pid").and_then(|v| v.as_i64()) != Some(target) {
            continue;
        }
        let address = c
            .get("address")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let floating = c.get("floating").and_then(|v| v.as_bool()).unwrap_or(false);
        let pinned = c.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
        let size = c.get("size").and_then(|v| v.as_array()).and_then(|a| {
            let w = a.first()?.as_u64()? as u32;
            let h = a.get(1)?.as_u64()? as u32;
            (w > 0 && h > 0).then_some((w, h))
        });
        return Some(ClientInfo {
            address,
            floating,
            pinned,
            size,
        });
    }
    None
}

/// Build the window selector (`address:0x...` when known, else `pid:<pid>`).
pub fn window_selector(client: Option<&ClientInfo>, pid: u32) -> String {
    if let Some(c) = client {
        let addr = c.address.trim();
        if !addr.is_empty() && addr.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == 'x' || ch == 'X') {
            return format!("address:{addr}");
        }
    }
    format!("pid:{pid}")
}

/// Build a `hyprctl --batch` command string for entering Floating TV mode.
pub fn build_enter_batch(
    flavor: HyprlandFlavor,
    selector: &str,
    target_size: (u32, u32),
    pin: bool,
    currently_pinned: bool,
) -> String {
    let (w, h) = target_size;
    let mut cmds: Vec<String> = Vec::new();
    match flavor {
        HyprlandFlavor::Lua => {
            cmds.push(format!(
                "dispatch hl.dsp.window.float({{ action = 'set', window = '{selector}' }})"
            ));
            // Resize BEFORE locking keep_aspect_ratio so Hyprland snaps cleanly to 1.245:1.
            cmds.push(format!(
                "dispatch hl.dsp.window.resize({{ x = {w}, y = {h}, relative = false, window = '{selector}' }})"
            ));
            for (prop, val) in [
                ("no_blur", "1"),
                ("no_shadow", "1"),
                ("no_glow", "1"),
                ("decorate", "0"),
                ("border_size", "0"),
                ("rounding", "0"),
                ("keep_aspect_ratio", "1"),
            ] {
                cmds.push(format!(
                    "dispatch hl.dsp.window.set_prop({{ prop = '{prop}', value = '{val}', window = '{selector}' }})"
                ));
            }
            if pin {
                cmds.push(format!(
                    "dispatch hl.dsp.window.pin({{ action = 'set', window = '{selector}' }})"
                ));
            }
        }
        HyprlandFlavor::Legacy => {
            cmds.push(format!("dispatch setfloating {selector}"));
            cmds.push(format!("dispatch resizewindowpixel exact {w} {h},{selector}"));
            for (prop, val) in [
                ("no_blur", "1"),
                ("noblur", "1"),
                ("no_shadow", "1"),
                ("noshadow", "1"),
                ("decorate", "0"),
                ("border_size", "0"),
                ("bordersize", "0"),
                ("rounding", "0"),
                ("keep_aspect_ratio", "1"),
                ("keepaspectratio", "1"),
            ] {
                cmds.push(format!("setprop {selector} {prop} {val}"));
            }
            if pin && !currently_pinned {
                cmds.push(format!("dispatch pin {selector}"));
            }
        }
    }
    cmds.join(" ; ")
}

/// Build a `hyprctl --batch` command string for docking back to normal mode.
pub fn build_exit_batch(
    flavor: HyprlandFlavor,
    selector: &str,
    was_floating_before: bool,
    prev_size: Option<(u32, u32)>,
    currently_pinned: bool,
) -> String {
    let mut cmds: Vec<String> = Vec::new();
    match flavor {
        HyprlandFlavor::Lua => {
            cmds.push(format!(
                "dispatch hl.dsp.window.pin({{ action = 'unset', window = '{selector}' }})"
            ));
            // Unset keep_aspect_ratio first so any restore resize is unconstrained.
            for prop in [
                "keep_aspect_ratio",
                "no_blur",
                "no_shadow",
                "no_glow",
                "decorate",
                "border_size",
                "rounding",
            ] {
                cmds.push(format!(
                    "dispatch hl.dsp.window.set_prop({{ prop = '{prop}', value = 'unset', window = '{selector}' }})"
                ));
            }
            if !was_floating_before {
                cmds.push(format!(
                    "dispatch hl.dsp.window.float({{ action = 'unset', window = '{selector}' }})"
                ));
            } else if let Some((pw, ph)) = prev_size {
                cmds.push(format!(
                    "dispatch hl.dsp.window.resize({{ x = {pw}, y = {ph}, relative = false, window = '{selector}' }})"
                ));
            }
        }
        HyprlandFlavor::Legacy => {
            if currently_pinned {
                cmds.push(format!("dispatch pin {selector}"));
            }
            for (prop, val) in [
                ("keep_aspect_ratio", "unset"),
                ("keepaspectratio", "0"),
                ("no_blur", "unset"),
                ("noblur", "0"),
                ("no_shadow", "unset"),
                ("noshadow", "0"),
                ("decorate", "unset"),
                ("decorate", "1"),
                ("border_size", "unset"),
                ("bordersize", "unset"),
                ("rounding", "unset"),
            ] {
                cmds.push(format!("setprop {selector} {prop} {val}"));
            }
            if !was_floating_before {
                cmds.push(format!("dispatch settiled {selector}"));
            } else if let Some((pw, ph)) = prev_size {
                cmds.push(format!("dispatch resizewindowpixel exact {pw} {ph},{selector}"));
            }
        }
    }
    cmds.join(" ; ")
}

/// Build a `hyprctl --batch` command string for toggling Pin while floating.
pub fn build_pin_batch(
    flavor: HyprlandFlavor,
    selector: &str,
    pin: bool,
    currently_pinned: bool,
) -> Option<String> {
    match flavor {
        HyprlandFlavor::Lua => {
            let action = if pin { "set" } else { "unset" };
            Some(format!(
                "dispatch hl.dsp.window.pin({{ action = '{action}', window = '{selector}' }})"
            ))
        }
        HyprlandFlavor::Legacy => {
            if currently_pinned == pin {
                None
            } else {
                Some(format!("dispatch pin {selector}"))
            }
        }
    }
}

/// Returns true when running inside a live Hyprland session.
#[cfg(target_os = "linux")]
pub fn is_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

#[cfg(not(target_os = "linux"))]
pub fn is_hyprland() -> bool {
    false
}

/// Apply or revert Hyprland floating window rules asynchronously on a FIFO worker.
#[cfg(target_os = "linux")]
pub fn set_floating(floating: bool, pin: bool, target_size: (u32, u32), wait_for_map: bool) {
    if !is_hyprland() {
        return;
    }
    let _ = worker_tx().send(HyprCmd::SetFloating {
        floating,
        pin,
        target_size,
        wait_for_map,
    });
}

#[cfg(not(target_os = "linux"))]
pub fn set_floating(_floating: bool, _pin: bool, _target_size: (u32, u32), _wait_for_map: bool) {}

/// Pin or unpin the floating TV window across workspaces on Hyprland.
#[cfg(target_os = "linux")]
pub fn set_pinned(pin: bool) {
    if !is_hyprland() {
        return;
    }
    let _ = worker_tx().send(HyprCmd::SetPinned(pin));
}

#[cfg(not(target_os = "linux"))]
pub fn set_pinned(_pin: bool) {}

#[cfg(target_os = "linux")]
enum HyprCmd {
    SetFloating {
        floating: bool,
        pin: bool,
        target_size: (u32, u32),
        wait_for_map: bool,
    },
    SetPinned(bool),
}

#[cfg(target_os = "linux")]
fn worker_tx() -> &'static std::sync::mpsc::Sender<HyprCmd> {
    use std::sync::{mpsc, OnceLock};
    static TX: OnceLock<mpsc::Sender<HyprCmd>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<HyprCmd>();
        let _ = std::thread::Builder::new()
            .name("victr-hyprland-ipc".into())
            .spawn(move || worker_loop(rx));
        tx
    })
}

#[cfg(target_os = "linux")]
fn worker_loop(rx: std::sync::mpsc::Receiver<HyprCmd>) {
    let pid = std::process::id();
    let flavor = detect_flavor();
    let mut saved_was_floating = false;
    let mut saved_size: Option<(u32, u32)> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            HyprCmd::SetFloating {
                floating,
                pin,
                target_size,
                wait_for_map,
            } => {
                let client = query_client(pid, if wait_for_map { 16 } else { 2 });
                let selector = window_selector(client.as_ref(), pid);
                let cur_pinned = client.as_ref().is_some_and(|c| c.pinned);
                if floating {
                    if let Some(ref c) = client {
                        saved_was_floating = c.floating;
                        saved_size = c.size;
                    }
                    let batch = build_enter_batch(flavor, &selector, target_size, pin, cur_pinned);
                    run_hyprctl_batch(&batch);
                } else {
                    let batch =
                        build_exit_batch(flavor, &selector, saved_was_floating, saved_size, cur_pinned);
                    run_hyprctl_batch(&batch);
                }
            }
            HyprCmd::SetPinned(pin) => {
                let client = query_client(pid, 1);
                let selector = window_selector(client.as_ref(), pid);
                let cur_pinned = client.as_ref().is_some_and(|c| c.pinned);
                if let Some(batch) = build_pin_batch(flavor, &selector, pin, cur_pinned) {
                    run_hyprctl_batch(&batch);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn detect_flavor() -> HyprlandFlavor {
    let out = std::process::Command::new("hyprctl")
        .args(["-j", "status"])
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout);
            return parse_status_flavor(&s);
        }
    }
    HyprlandFlavor::Legacy
}

#[cfg(target_os = "linux")]
fn query_client(pid: u32, max_attempts: usize) -> Option<ClientInfo> {
    for attempt in 0..max_attempts.max(1) {
        if let Ok(o) = std::process::Command::new("hyprctl")
            .args(["-j", "clients"])
            .output()
        {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout);
                if let Some(info) = parse_client_for_pid(&s, pid) {
                    return Some(info);
                }
            }
        }
        if attempt + 1 < max_attempts {
            std::thread::sleep(std::time::Duration::from_millis(55));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn run_hyprctl_batch(batch: &str) {
    let _ = std::process::Command::new("hyprctl")
        .args(["--quiet", "--batch", batch])
        .output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_lua_and_legacy_status() {
        assert_eq!(
            parse_status_flavor("{\n    \"configProvider\": \"lua\",\n    \"backend\": \"drm\"\n}\n"),
            HyprlandFlavor::Lua
        );
        assert_eq!(
            parse_status_flavor("configProvider: lua\nbackend: wayland\n"),
            HyprlandFlavor::Lua
        );
        assert_eq!(
            parse_status_flavor("{\"configProvider\": \"hyprlang\"}"),
            HyprlandFlavor::Legacy
        );
        assert_eq!(parse_status_flavor("unknown request"), HyprlandFlavor::Legacy);
    }

    #[test]
    fn parses_client_for_matching_pid() {
        let json = r#"[
            {"address": "0x111", "pid": 42, "floating": false, "pinned": false, "size": [1000, 600]},
            {"address": "0x55ab12", "pid": 9001, "floating": true, "pinned": true, "size": [623, 500]}
        ]"#;
        let c = parse_client_for_pid(json, 9001).expect("should find pid 9001");
        assert_eq!(c.address, "0x55ab12");
        assert!(c.floating);
        assert!(c.pinned);
        assert_eq!(c.size, Some((623, 500)));
        assert_eq!(window_selector(Some(&c), 9001), "address:0x55ab12");
        assert_eq!(window_selector(None, 9001), "pid:9001");
        assert!(parse_client_for_pid(json, 777).is_none());
    }

    #[test]
    fn lua_enter_batch_resizes_before_locking_aspect_and_strips_chrome() {
        let batch = build_enter_batch(HyprlandFlavor::Lua, "address:0xabc", (623, 500), true, false);
        let float_i = batch.find("hl.dsp.window.float({ action = 'set'").unwrap();
        let resize_i = batch.find("hl.dsp.window.resize({ x = 623, y = 500").unwrap();
        let aspect_i = batch.find("prop = 'keep_aspect_ratio', value = '1'").unwrap();
        let pin_i = batch.find("hl.dsp.window.pin({ action = 'set'").unwrap();
        assert!(float_i < resize_i);
        assert!(resize_i < aspect_i);
        assert!(aspect_i < pin_i);
        assert!(batch.contains("prop = 'no_blur', value = '1'"));
        assert!(batch.contains("prop = 'no_shadow', value = '1'"));
        assert!(batch.contains("prop = 'no_glow', value = '1'"));
        assert!(batch.contains("prop = 'border_size', value = '0'"));
        assert!(batch.contains("prop = 'decorate', value = '0'"));
        assert!(batch.contains("prop = 'rounding', value = '0'"));
    }

    #[test]
    fn lua_exit_batch_unsets_props_and_restores_tiled_or_floating() {
        let tiled = build_exit_batch(HyprlandFlavor::Lua, "pid:123", false, Some((1440, 900)), true);
        assert!(tiled.contains("hl.dsp.window.pin({ action = 'unset'"));
        assert!(tiled.contains("prop = 'no_blur', value = 'unset'"));
        assert!(tiled.contains("prop = 'border_size', value = 'unset'"));
        assert!(tiled.contains("hl.dsp.window.float({ action = 'unset'"));
        assert!(!tiled.contains("hl.dsp.window.resize"));

        let floating = build_exit_batch(HyprlandFlavor::Lua, "pid:123", true, Some((1200, 800)), false);
        assert!(!floating.contains("hl.dsp.window.float"));
        assert!(floating.contains("hl.dsp.window.resize({ x = 1200, y = 800"));
    }

    #[test]
    fn legacy_pin_avoids_double_toggle() {
        assert_eq!(build_pin_batch(HyprlandFlavor::Legacy, "pid:7", true, true), None);
        assert_eq!(
            build_pin_batch(HyprlandFlavor::Legacy, "pid:7", true, false).as_deref(),
            Some("dispatch pin pid:7")
        );
        assert_eq!(
            build_pin_batch(HyprlandFlavor::Lua, "pid:7", false, false).as_deref(),
            Some("dispatch hl.dsp.window.pin({ action = 'unset', window = 'pid:7' })")
        );
    }

    #[test]
    fn floating_size_hugs_cabinet_aspect() {
        assert_eq!(floating_size_for(500), (623, 500));
        assert_eq!(floating_size_for(900), (697, 560));
        assert_eq!(floating_size_for(300), (523, 420));
    }
}
