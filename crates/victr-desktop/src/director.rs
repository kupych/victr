//! Unified Stage Cue-Sheet & OSC Show-Control Engine for ViCTR.
//!
//! Modeled after stage lighting consoles (ETC EOS / GrandMA / QLab) with OSC-style
//! address trees (`/victr/...`) so one master show cue sheet can orchestrate ViCTR
//! alongside DMX lights (`/dmx/...`), cameras (`/cam/...`), and audio (`/audio/...`).
//!
//! Supports:
//! - Seconds (`"at": 4.5`), SMPTE timecode (`"at": "00:01:12:15"`), musical beats
//!   (`"beat": 16` with `"bpm": 120`), and QLab-style Auto-Follow (`"follow": 2.0`)
//! - Smooth cue fade times (`"fade": 2.0` / `"fade_beats": 4`) with curves
//!   (`linear`, `s_curve`/`smoothstep`, `ease_in`, `ease_out`, `snap`)
//! - Stage-console FX / LFO layer (`sine`, `triangle`, `square`, `pulse`, `noise`)
//! - One-shot physical TV & NES console actions (power, degauss, whack, channel switch,
//!   chyrons, OSD, preset swaps, source swaps, NES pad/reset/cart-pull/cart-tilt)
//! - Exact shared OSC parameter router used by both offline/live cue sheets AND live UDP OSC!

use crate::osc::{OscArg, OscMessage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use victr_core::settings::{self, Input, Mask, Pattern, QualityMode, Settings};

// ------------------------------------------------------------------ Schema

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TimeSpec {
    Seconds(f64),
    Timecode(String),
}

impl TimeSpec {
    pub fn to_seconds(&self, fps: f64) -> f64 {
        match self {
            TimeSpec::Seconds(s) => *s,
            TimeSpec::Timecode(tc) => parse_timecode(tc, fps).unwrap_or(0.0),
        }
    }
}

/// Parses `"HH:MM:SS:FF"`, `"HH:MM:SS.sss"`, `"MM:SS.sss"`, or plain seconds `"12.5"`.
pub fn parse_timecode(s: &str, fps: f64) -> Option<f64> {
    let t = s.trim();
    if let Ok(sec) = t.parse::<f64>() {
        return Some(sec);
    }
    let parts: Vec<&str> = t.split(':').collect();
    match parts.len() {
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let sec: f64 = parts[1].parse().ok()?;
            Some(m * 60.0 + sec)
        }
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec)
        }
        4 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            let frames: f64 = parts[3].parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec + frames / fps.max(1.0))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShowSource {
    Video {
        video: String,
        #[serde(default)]
        start: f64,
    },
    Image {
        image: String,
    },
    Nes {
        nes: String,
    },
    Pattern {
        pattern: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CueActionSpec {
    /// Shorthand OSC address string, e.g. `"/victr/action/degauss"`
    Path(String),
    /// Structured OSC action with payload fields
    Detailed {
        path: String,
        #[serde(default)]
        value: Option<serde_json::Value>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        ch: Option<u16>,
        #[serde(default)]
        callsign: Option<String>,
        #[serde(default)]
        artist: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        sub: Option<String>,
        #[serde(default)]
        duration: Option<f32>,
        #[serde(default)]
        buttons: Option<Vec<String>>,
        #[serde(default)]
        source: Option<ShowSource>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CueFxSpec {
    /// OSC address to modulate additively (e.g. `"/victr/snow"`, `"/victr/tracking"`, `"/victr/zoom"`).
    pub path: String,
    /// `"sine"` | `"triangle"` | `"square"` | `"pulse"` | `"noise"`
    #[serde(default = "default_wave")]
    pub wave: String,
    #[serde(default = "default_amp")]
    pub amp: f32,
    #[serde(default)]
    pub rate_hz: Option<f32>,
    #[serde(default)]
    pub rate_beats: Option<f32>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub duration_beats: Option<f64>,
    #[serde(default)]
    pub phase: f32,
}

fn default_wave() -> String {
    "sine".into()
}
fn default_amp() -> f32 {
    0.1
}
fn default_width() -> u32 {
    1920
}
fn default_height() -> u32 {
    1080
}
fn default_fps() -> f64 {
    60.0
}
fn default_crf() -> u8 {
    16
}
fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CueSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub at: Option<TimeSpec>,
    #[serde(default)]
    pub beat: Option<f64>,
    /// QLab/EOS Auto-Follow: seconds after previous cue's trigger time.
    #[serde(default)]
    pub follow: Option<f64>,
    /// Fade duration in seconds (default 0.0 = snap).
    #[serde(default)]
    pub fade: Option<f64>,
    /// Fade duration in musical beats (overrides `fade` if `bpm` is set).
    #[serde(default)]
    pub fade_beats: Option<f64>,
    /// `"linear"` | `"s_curve"` | `"smoothstep"` | `"ease_in"` | `"ease_out"` | `"snap"`
    #[serde(default)]
    pub curve: String,
    /// OSC-addressed parameter targets (non-`/victr/` paths are cleanly ignored!).
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
    /// One-shot OSC actions fired when this cue triggers.
    #[serde(default)]
    pub actions: Vec<CueActionSpec>,
    /// Optional stage-console LFO / chaser effects launched by this cue.
    #[serde(default)]
    pub fx: Vec<CueFxSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShowScript {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: f64,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub beat_offset: f64,
    #[serde(default = "default_crf")]
    pub crf: u8,
    #[serde(default = "default_true")]
    pub audio_dsp: bool,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub source: Option<ShowSource>,
    #[serde(default)]
    pub cues: Vec<CueSpec>,
}

impl ShowScript {
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("Couldn't read cue script {}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("Invalid cue script JSON in {}: {e}", path.display()))
    }

    pub fn quality_mode(&self) -> QualityMode {
        match self.quality.as_deref().unwrap_or("ultra").to_ascii_lowercase().as_str() {
            "low" | "fast" => QualityMode::Low,
            "balanced" => QualityMode::Balanced,
            "high" => QualityMode::High,
            "auto" => QualityMode::Auto,
            _ => QualityMode::Ultra,
        }
    }
}

// ------------------------------------------------------------------ Curves & OSC Router

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Snap,
    Linear,
    SCurve,
    EaseIn,
    EaseOut,
}

impl Curve {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "snap" | "step" => Curve::Snap,
            "s_curve" | "scurve" | "smoothstep" | "smooth" => Curve::SCurve,
            "ease_in" | "easein" | "in" => Curve::EaseIn,
            "ease_out" | "easeout" | "out" => Curve::EaseOut,
            _ => Curve::Linear,
        }
    }

    pub fn eval(self, u: f32) -> f32 {
        let t = u.clamp(0.0, 1.0);
        match self {
            Curve::Snap => if t >= 1.0 { 1.0 } else { 0.0 },
            Curve::Linear => t,
            Curve::SCurve => t * t * (3.0 - 2.0 * t),
            Curve::EaseIn => t * t,
            Curve::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ViewControl {
    /// Human-friendly zoom: `1.0` = default framing, `>1.0` = zoom in closer (`view[2] = 1.0 / zoom`).
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for ViewControl {
    fn default() -> Self {
        Self { zoom: 1.0, pan_x: 0.0, pan_y: 0.0 }
    }
}

impl ViewControl {
    pub fn to_view_array(self) -> [f32; 3] {
        [self.pan_x, self.pan_y, (1.0 / self.zoom.max(0.1)).clamp(0.05, 4.0)]
    }
}

/// Normalizes an OSC path into a canonical ViCTR parameter/action key.
/// Returns `None` for non-ViCTR namespaces (e.g. `/dmx/*`, `/cam/*`, `/audio/*`) so multi-device
/// stage cue sheets can safely carry light & camera cues in the same file!
pub fn normalize_victr_path(raw: &str) -> Option<String> {
    let p = raw.trim();
    if p.starts_with('/') {
        let low = p.to_ascii_lowercase();
        let rest = low.strip_prefix("/victr/")?;
        let rest = rest.strip_prefix("param/").unwrap_or(rest);
        Some(rest.to_string())
    } else {
        // Bare key inside a ViCTR-local map (e.g. "zoom", "snow")
        Some(p.to_ascii_lowercase())
    }
}

/// Reads the current numeric value of any continuous ViCTR parameter (used as fade start value).
pub fn read_param_f32(key: &str, s: &Settings, view: &ViewControl) -> Option<f32> {
    Some(match key {
        "zoom" => view.zoom,
        "view_z" => 1.0 / view.zoom.max(0.05),
        "pan_x" | "view_x" => view.pan_x,
        "pan_y" | "view_y" => view.pan_y,
        "bezel" | "show_bezel" => if s.show_bezel { 1.0 } else { 0.0 },
        "signal_db" => s.signal_db,
        "snow" => ((48.0 - s.signal_db) / 44.0).clamp(0.0, 1.0),
        "fine_tune" => s.fine_tune,
        "ghost" | "ghost_amp" => s.ghost_amp,
        "ghost_delay" | "ghost_delay_us" => s.ghost_delay_us,
        "interference" | "interf_amp" => s.interference,
        "interference_freq" | "interf_freq" => s.interference_freq,
        "hum" => s.hum,
        "impulse" => s.impulse,
        "noise" | "extra_noise" => s.extra_noise,
        "anomaly_glow" | "red_anomaly" => s.anomaly_glow,
        "vcr" => if s.vcr { 1.0 } else { 0.0 },
        "tracking" => s.tracking,
        "tape_wear" | "tape_noise" => s.tape_wear,
        "dropouts" | "dropout" => s.dropouts,
        "head_switch" => s.head_switch,
        "timebase_jitter" | "jitter" => s.timebase_jitter,
        "chroma_delay" => s.chroma_delay,
        "edge_enhance" | "vcr_sharp" => s.edge_enhance,
        "brightness" => s.brightness,
        "contrast" => s.contrast,
        "color" => s.color,
        "tint" => s.tint,
        "sharpness" | "sharp" => s.sharpness,
        "comb" | "comb_filter" => if s.comb_filter { 1.0 } else { 0.0 },
        "h_hold" => s.h_hold,
        "v_hold" => s.v_hold,
        "color_killer" => if s.color_killer { 1.0 } else { 0.0 },
        "interlaced" => if s.interlaced { 1.0 } else { 0.0 },
        "mask_strength" => s.mask_strength,
        "pitch_mm" | "pitch" => s.pitch_mm,
        "curvature" | "curv" => s.curvature,
        "corner" => s.corner,
        "overscan" => s.overscan,
        "h_size" | "hsize" => s.h_size,
        "v_size" | "vsize" => s.v_size,
        "h_pos" | "hpos" => s.h_pos,
        "v_pos" | "vpos" => s.v_pos,
        "pincushion" | "pin" => s.pincushion,
        "spot" => s.spot,
        "spot_h" => s.spot_h,
        "bloom" => s.bloom,
        "gamma" => s.gamma,
        "color_temp" => s.color_temp,
        "persistence" => s.persistence,
        "conv_r_x" => s.conv_r[0],
        "conv_r_y" => s.conv_r[1],
        "conv_b_x" => s.conv_b[0],
        "conv_b_y" => s.conv_b[1],
        "conv_dyn" => s.conv_dyn,
        "abl" => s.abl,
        "breathing" | "breath" => s.breathing,
        "age_hours" | "age" => s.age_hours,
        "magnetization" | "purity" => s.magnetization,
        "glass_yellow" => s.glass_yellow,
        "ripple" => s.ripple,
        "ambient" => s.ambient,
        "reflection" | "reflect" => s.reflection,
        "halation" => s.halation,
        "diffusion" | "diffuse" => s.diffusion,
        "vignette" => s.vignette,
        "exposure" => s.exposure,
        "volume" => s.volume,
        "tv_speaker" => if s.tv_speaker { 1.0 } else { 0.0 },
        "mono" => if s.mono { 1.0 } else { 0.0 },
        "whine" => s.whine,
        _ => return None,
    })
}

/// Applies a numeric value to any ViCTR parameter cleanly clamped to safe physical bounds.
pub fn write_param_f32(key: &str, v: f32, s: &mut Settings, view: &mut ViewControl) -> bool {
    match key {
        "zoom" => view.zoom = v.clamp(0.25, 16.0),
        "view_z" => view.zoom = (1.0 / v.clamp(0.06, 4.0)).clamp(0.25, 16.0),
        "pan_x" | "view_x" => view.pan_x = v.clamp(-2.0, 2.0),
        "pan_y" | "view_y" => view.pan_y = v.clamp(-2.0, 2.0),
        "bezel" | "show_bezel" => s.show_bezel = v >= 0.5,
        "input" => {
            s.input = match v.round() as i32 {
                0 => Input::Rf,
                1 => Input::Composite,
                2 => Input::SVideo,
                _ => Input::Component,
            };
        }
        "mask" => {
            s.mask = match v.round() as i32 {
                0 => Mask::ApertureGrille,
                1 => Mask::SlotMask,
                3 => Mask::None,
                _ => Mask::ShadowMask,
            };
        }
        "signal_db" => s.signal_db = v.clamp(-10.0, 60.0),
        "snow" => {
            let k = v.clamp(0.0, 1.0);
            if k > 0.02 {
                s.input = Input::Rf;
            }
            s.signal_db = 48.0 - k * 44.0;
            s.extra_noise = (0.004 + k * 0.14).clamp(0.0, 0.25);
        }
        "fine_tune" => s.fine_tune = v.clamp(-1.0, 1.0),
        "ghost" | "ghost_amp" => s.ghost_amp = v.clamp(-0.6, 0.6),
        "ghost_delay" | "ghost_delay_us" => s.ghost_delay_us = v.clamp(0.1, 8.0),
        "interference" | "interf_amp" => s.interference = v.clamp(0.0, 1.0),
        "interference_freq" | "interf_freq" => s.interference_freq = v.clamp(0.01, 5.0),
        "hum" => s.hum = v.clamp(0.0, 1.0),
        "impulse" => s.impulse = v.clamp(0.0, 1.0),
        "noise" | "extra_noise" => s.extra_noise = v.clamp(0.0, 0.5),
        "anomaly_glow" | "red_anomaly" => s.anomaly_glow = v.clamp(0.0, 2.0),
        "vcr" => s.vcr = v >= 0.5,
        "tracking" => s.tracking = v.clamp(-1.0, 1.0),
        "tape_wear" | "tape_noise" => s.tape_wear = v.clamp(0.0, 1.0),
        "dropouts" | "dropout" => s.dropouts = v.clamp(0.0, 1.0),
        "head_switch" => s.head_switch = v.clamp(0.0, 1.0),
        "timebase_jitter" | "jitter" => s.timebase_jitter = v.clamp(0.0, 2.0),
        "chroma_delay" => s.chroma_delay = v.clamp(-10.0, 10.0),
        "edge_enhance" | "vcr_sharp" => s.edge_enhance = v.clamp(0.0, 2.0),
        "brightness" => s.brightness = v.clamp(-0.5, 0.5),
        "contrast" => s.contrast = v.clamp(0.2, 2.0),
        "color" => s.color = v.clamp(0.0, 2.5),
        "tint" => s.tint = v.clamp(-1.0, 1.0),
        "sharpness" | "sharp" => s.sharpness = v.clamp(-1.0, 2.0),
        "comb" | "comb_filter" => s.comb_filter = v >= 0.5,
        "h_hold" => s.h_hold = v.clamp(-1.0, 1.0),
        "v_hold" => s.v_hold = v.clamp(-1.0, 1.0),
        "color_killer" => s.color_killer = v >= 0.5,
        "interlaced" => s.interlaced = v >= 0.5,
        "mask_strength" => s.mask_strength = v.clamp(0.0, 1.0),
        "pitch_mm" | "pitch" => s.pitch_mm = v.clamp(0.2, 1.5),
        "curvature" | "curv" => s.curvature = v.clamp(0.0, 0.25),
        "corner" => s.corner = v.clamp(0.0, 0.35),
        "overscan" => s.overscan = v.clamp(-0.15, 0.25),
        "h_size" | "hsize" => s.h_size = v.clamp(0.5, 1.5),
        "v_size" | "vsize" => s.v_size = v.clamp(0.5, 1.5),
        "h_pos" | "hpos" => s.h_pos = v.clamp(-0.5, 0.5),
        "v_pos" | "vpos" => s.v_pos = v.clamp(-0.5, 0.5),
        "pincushion" | "pin" => s.pincushion = v.clamp(-0.5, 0.5),
        "spot" => s.spot = v.clamp(0.1, 1.0),
        "spot_h" => s.spot_h = v.clamp(0.3, 3.0),
        "bloom" => s.bloom = v.clamp(0.0, 1.5),
        "gamma" => s.gamma = v.clamp(1.2, 3.5),
        "color_temp" => s.color_temp = v.clamp(3500.0, 12000.0),
        "persistence" => s.persistence = v.clamp(0.0, 1.0),
        "conv_r_x" => s.conv_r[0] = v.clamp(-4.0, 4.0),
        "conv_r_y" => s.conv_r[1] = v.clamp(-4.0, 4.0),
        "conv_b_x" => s.conv_b[0] = v.clamp(-4.0, 4.0),
        "conv_b_y" => s.conv_b[1] = v.clamp(-4.0, 4.0),
        "conv_dyn" => s.conv_dyn = v.clamp(0.0, 4.0),
        "abl" => s.abl = v.clamp(0.0, 1.0),
        "breathing" | "breath" => s.breathing = v.clamp(0.0, 1.0),
        "age_hours" | "age" => s.apply_age(v.clamp(0.0, 50000.0)),
        "magnetization" | "purity" => s.magnetization = v.clamp(0.0, 1.5),
        "glass_yellow" => s.glass_yellow = v.clamp(0.0, 1.0),
        "ripple" => s.ripple = v.clamp(0.0, 2.0),
        "ambient" => s.ambient = v.clamp(0.0, 1.5),
        "reflection" | "reflect" => s.reflection = v.clamp(0.0, 1.5),
        "halation" => s.halation = v.clamp(0.0, 1.0),
        "diffusion" | "diffuse" => s.diffusion = v.clamp(0.0, 1.0),
        "vignette" => s.vignette = v.clamp(0.0, 1.0),
        "exposure" => s.exposure = v.clamp(0.2, 3.0),
        "volume" => s.volume = v.clamp(0.0, 1.0),
        "tv_speaker" => s.tv_speaker = v >= 0.5,
        "mono" => s.mono = v >= 0.5,
        "whine" => s.whine = v.clamp(0.0, 1.0),
        _ => return false,
    }
    true
}

pub fn write_param_str(key: &str, val: &str, s: &mut Settings) -> bool {
    let low = val.trim().to_ascii_lowercase();
    match key {
        "input" => {
            if let Some(inp) = match low.as_str() {
                "rf" | "antenna" => Some(Input::Rf),
                "composite" | "comp" => Some(Input::Composite),
                "svideo" | "s-video" | "yc" => Some(Input::SVideo),
                "component" | "rgb" => Some(Input::Component),
                _ => None,
            } {
                s.input = inp;
                return true;
            }
        }
        "mask" => {
            if let Some(m) = match low.as_str() {
                "aperture" | "aperture_grille" | "grille" | "trinitron" => Some(Mask::ApertureGrille),
                "slot" | "slot_mask" => Some(Mask::SlotMask),
                "shadow" | "shadow_mask" | "dot" => Some(Mask::ShadowMask),
                "none" | "maskless" | "off" | "vt" => Some(Mask::None),
                _ => None,
            } {
                s.mask = m;
                return true;
            }
        }
        "pattern" => {
            if let Some(p) = parse_pattern_name(&low) {
                s.pattern = p;
                return true;
            }
        }
        _ => {}
    }
    false
}

pub fn parse_pattern_name(s: &str) -> Option<Pattern> {
    match s.trim().to_ascii_lowercase().as_str() {
        "demo" | "demo_scene" => Some(Pattern::DemoScene),
        "bars" | "color_bars" | "smpte" => Some(Pattern::ColorBars),
        "chart" | "test_chart" => Some(Pattern::TestChart),
        "crosshatch" | "grid" => Some(Pattern::Crosshatch),
        "gray" | "gray_ramp" | "pluge" => Some(Pattern::GrayRamp),
        "motion" | "motion_test" => Some(Pattern::MotionTest),
        "flat" | "flat_field" => Some(Pattern::FlatField),
        "image" => Some(Pattern::Image),
        "video" => Some(Pattern::Video),
        _ => Pattern::from_key(s),
    }
}

pub fn resolve_preset_by_name(name: &str) -> Option<Settings> {
    let t = name.trim();
    if let Ok(idx) = t.parse::<usize>() {
        if idx < settings::PRESETS.len() {
            return Some(settings::preset(idx));
        }
    }
    let low = t.to_ascii_lowercase();
    for (i, p) in settings::PRESETS.iter().enumerate() {
        if p.to_ascii_lowercase() == low || p.to_ascii_lowercase().contains(&low) {
            return Some(settings::preset(i));
        }
    }
    for up in settings::load_user_presets() {
        if up.name.to_ascii_lowercase() == low || up.name.to_ascii_lowercase().contains(&low) {
            return Some(up.settings);
        }
    }
    None
}

// ------------------------------------------------------------------ Actions

#[derive(Clone, Debug)]
pub enum DirectorAction {
    PowerOn,
    PowerOff,
    PowerOffInstant,
    PowerToggle,
    Degauss,
    Whack,
    ChannelSwitch,
    Preset(String),
    OsdChannel { ch: u16, callsign: String, sub: String },
    OsdAction(String),
    Chyron { artist: String, title: String, sub: String, duration: f32 },
    Bleed { source: String, duration: f32, strength: f32 },
    Ping(u8),
    Tick(u8),
    Source(ShowSource),
    NesReset,
    NesPower,
    NesPullCart,
    NesTiltCart,
    NesPad(u8),
}

pub fn parse_nes_buttons(buttons: &[String]) -> u8 {
    use crate::nes::cpu::*;
    let mut m = 0u8;
    for b in buttons {
        match b.trim().to_ascii_lowercase().as_str() {
            "a" => m |= NES_BTN_A,
            "b" => m |= NES_BTN_B,
            "select" | "sel" => m |= NES_BTN_SELECT,
            "start" => m |= NES_BTN_START,
            "up" => m |= NES_BTN_UP,
            "down" => m |= NES_BTN_DOWN,
            "left" => m |= NES_BTN_LEFT,
            "right" => m |= NES_BTN_RIGHT,
            _ => {}
        }
    }
    m
}

fn decode_cue_action(spec: &CueActionSpec) -> Option<DirectorAction> {
    match spec {
        CueActionSpec::Path(p) => {
            let key = normalize_victr_path(p)?;
            decode_simple_action_key(&key)
        }
        CueActionSpec::Detailed {
            path,
            value,
            name,
            text,
            ch,
            callsign,
            artist,
            title,
            sub,
            duration,
            buttons,
            source,
        } => {
            let key = normalize_victr_path(path)?;
            let key = key.strip_prefix("action/").unwrap_or(&key);
            match key {
                "preset" => {
                    let n = name
                        .clone()
                        .or_else(|| value.as_ref().and_then(|v| v.as_str().map(|s| s.to_string())))
                        .or_else(|| value.as_ref().and_then(|v| v.as_u64().map(|i| i.to_string())))?;
                    Some(DirectorAction::Preset(n))
                }
                "osd_action" | "osd" => {
                    let t = text
                        .clone()
                        .or_else(|| value.as_ref().and_then(|v| v.as_str().map(|s| s.to_string())))
                        .unwrap_or_default();
                    Some(DirectorAction::OsdAction(t))
                }
                "osd_channel" => Some(DirectorAction::OsdChannel {
                    ch: ch.unwrap_or(3),
                    callsign: callsign.clone().unwrap_or_else(|| "VTV".into()),
                    sub: sub.clone().unwrap_or_default(),
                }),
                "chyron" => Some(DirectorAction::Chyron {
                    artist: artist.clone().unwrap_or_default(),
                    title: title.clone().unwrap_or_default(),
                    sub: sub.clone().unwrap_or_default(),
                    duration: duration.unwrap_or(6.0).max(1.0),
                }),
                "source" => source.clone().map(DirectorAction::Source),
                "nes/pad" => Some(DirectorAction::NesPad(
                    buttons.as_deref().map(parse_nes_buttons).unwrap_or(0),
                )),
                other => decode_simple_action_key(other),
            }
        }
    }
}

fn decode_simple_action_key(key: &str) -> Option<DirectorAction> {
    let k = key.strip_prefix("action/").unwrap_or(key);
    match k {
        "power_on" => Some(DirectorAction::PowerOn),
        "power_off" => Some(DirectorAction::PowerOff),
        "power_off_instant" | "blackout" => Some(DirectorAction::PowerOffInstant),
        "power_toggle" | "power" => Some(DirectorAction::PowerToggle),
        "degauss" => Some(DirectorAction::Degauss),
        "whack" | "slap" => Some(DirectorAction::Whack),
        "channel_switch" | "switch" => Some(DirectorAction::ChannelSwitch),
        "nes/reset" => Some(DirectorAction::NesReset),
        "nes/power" => Some(DirectorAction::NesPower),
        "nes/cart_pull" | "nes/pull" => Some(DirectorAction::NesPullCart),
        "nes/cart_tilt" | "nes/tilt" => Some(DirectorAction::NesTiltCart),
        _ => None,
    }
}

/// Applies a live incoming UDP OSC message directly to Settings / View, returning any one-shot action.
pub fn dispatch_live_osc(
    msg: &OscMessage,
    s: &mut Settings,
    view: &mut ViewControl,
) -> Option<DirectorAction> {
    let key = normalize_victr_path(&msg.address)?;
    // Check action paths first
    let k_act = key.strip_prefix("action/").unwrap_or(&key);
    match k_act {
        "preset" => {
            if let Some(arg) = msg.args.first() {
                let name = match arg {
                    OscArg::String(st) => st.clone(),
                    OscArg::Int(i) => i.to_string(),
                    OscArg::Float(f) => (*f as i32).to_string(),
                    OscArg::Bool(_) => return None,
                };
                return Some(DirectorAction::Preset(name));
            }
            return None;
        }
        "osd" | "osd_action" => {
            let text = msg.args.first().and_then(|a| a.as_str()).unwrap_or("").to_string();
            return Some(DirectorAction::OsdAction(text));
        }
        "osd_channel" => {
            let ch = msg.args.first().and_then(|a| a.as_f32()).unwrap_or(3.0) as u16;
            let callsign = msg.args.get(1).and_then(|a| a.as_str()).unwrap_or("VTV").to_string();
            let sub = msg.args.get(2).and_then(|a| a.as_str()).unwrap_or("").to_string();
            return Some(DirectorAction::OsdChannel { ch, callsign, sub });
        }
        "chyron" => {
            let artist = msg.args.first().and_then(|a| a.as_str()).unwrap_or("").to_string();
            let title = msg.args.get(1).and_then(|a| a.as_str()).unwrap_or("").to_string();
            let sub = msg.args.get(2).and_then(|a| a.as_str()).unwrap_or("").to_string();
            let duration = msg.args.get(3).and_then(|a| a.as_f32()).unwrap_or(6.0);
            return Some(DirectorAction::Chyron { artist, title, sub, duration });
        }
        "bleed" | "subliminal" => {
            let source = msg.args.first().and_then(|a| a.as_str()).unwrap_or("entity").to_string();
            let duration = msg.args.get(1).and_then(|a| a.as_f32()).unwrap_or(0.24).clamp(0.05, 3.0);
            let strength = msg.args.get(2).and_then(|a| a.as_f32()).unwrap_or(0.85).clamp(0.1, 1.0);
            return Some(DirectorAction::Bleed { source, duration, strength });
        }
        "ping" | "beep" | "bell" => {
            let kind = match msg.args.first().and_then(|a| a.as_str()).unwrap_or("comms").to_ascii_lowercase().as_str() {
                "comms" | "partner" | "mara" | "lloydm" | "chat" => 1,
                "ids" | "alert" | "warn" | "error" => 3,
                "barrowe" | "ghost" | "tty0" | "eerie" => 4,
                _ => 2,
            };
            return Some(DirectorAction::Ping(kind));
        }
        "tick" | "boop" | "pip" => {
            let kind = match msg.args.first().and_then(|a| a.as_str()).unwrap_or("comms").to_ascii_lowercase().as_str() {
                "comms" | "partner" | "mara" | "lloydm" | "chat" => 1,
                "ids" | "alert" | "warn" | "error" => 3,
                "barrowe" | "ghost" | "tty0" | "eerie" => 4,
                _ => 2,
            };
            return Some(DirectorAction::Tick(kind));
        }
        "nes/pad" => {
            let names: Vec<String> = msg
                .args
                .iter()
                .filter_map(|a| a.as_str().map(|s| s.to_string()))
                .collect();
            return Some(DirectorAction::NesPad(parse_nes_buttons(&names)));
        }
        _ => {}
    }
    if let Some(act) = decode_simple_action_key(&key) {
        // If an argument was passed as 0.0/false (e.g. button release on an OSC pad), ignore release!
        if let Some(first) = msg.args.first() {
            if first.as_bool() == Some(false) {
                return None;
            }
        }
        return Some(act);
    }

    // Continuous / enum parameter update
    if let Some(arg) = msg.args.first() {
        if let Some(st) = arg.as_str() {
            if write_param_str(&key, st, s) {
                return None;
            }
        }
        if let Some(f) = arg.as_f32() {
            write_param_f32(&key, f, s, view);
        }
    }
    None
}

// ------------------------------------------------------------------ Timeline Runtime

struct ResolvedCue {
    trigger_s: f64,
    fade_s: f64,
    curve: Curve,
    spec: CueSpec,
    fired: bool,
}

struct ActiveFade {
    key: String,
    start_val: f32,
    end_val: f32,
    start_s: f64,
    duration_s: f64,
    curve: Curve,
}

struct ActiveFx {
    key: String,
    wave: String,
    amp: f32,
    rate_hz: f32,
    phase: f32,
    start_s: f64,
    end_s: Option<f64>,
}

pub struct ActiveChyron {
    pub artist: String,
    pub title: String,
    pub sub: String,
    pub elapsed: f32,
    pub duration: f32,
}

impl ActiveChyron {
    pub fn alpha(&self) -> f32 {
        if self.elapsed < 0.0 || self.elapsed >= self.duration {
            return 0.0;
        }
        let fade_in = (self.elapsed / 0.45).clamp(0.0, 1.0);
        let fade_out = ((self.duration - self.elapsed) / 0.55).clamp(0.0, 1.0);
        fade_in.min(fade_out)
    }
}

pub struct DirectorRuntime {
    pub script: ShowScript,
    cues: Vec<ResolvedCue>,
    fades: Vec<ActiveFade>,
    fx: Vec<ActiveFx>,
    base_values: BTreeMap<String, f32>,
    pub time_s: f64,
    pub chyron: Option<ActiveChyron>,
    pub active_cue_name: String,
    pub finished: bool,
}

impl DirectorRuntime {
    pub fn new(script: ShowScript) -> Self {
        let fps = script.fps.max(1.0);
        let bpm = script.bpm.unwrap_or(120.0).max(1.0);
        let beat_sec = 60.0 / bpm;
        let beat_off = script.beat_offset;

        let mut cues = Vec::with_capacity(script.cues.len());
        let mut prev_t = 0.0f64;
        for c in &script.cues {
            let trigger_s = if let Some(ref at) = c.at {
                at.to_seconds(fps)
            } else if let Some(beat) = c.beat {
                beat_off + beat * beat_sec
            } else if let Some(follow) = c.follow {
                prev_t + follow.max(0.0)
            } else {
                prev_t
            };
            let fade_s = if let Some(fb) = c.fade_beats {
                (fb * beat_sec).max(0.0)
            } else {
                c.fade.unwrap_or(0.0).max(0.0)
            };
            prev_t = trigger_s;
            cues.push(ResolvedCue {
                trigger_s,
                fade_s,
                curve: Curve::parse(&c.curve),
                spec: c.clone(),
                fired: false,
            });
        }
        cues.sort_by(|a, b| a.trigger_s.total_cmp(&b.trigger_s));

        Self {
            script,
            cues,
            fades: Vec::new(),
            fx: Vec::new(),
            base_values: BTreeMap::new(),
            time_s: 0.0,
            chyron: None,
            active_cue_name: String::new(),
            finished: false,
        }
    }

    pub fn inferred_duration_s(&self) -> f64 {
        if let Some(d) = self.script.duration {
            return d.max(0.5);
        }
        let max_cue = self
            .cues
            .iter()
            .map(|c| c.trigger_s + c.fade_s)
            .fold(0.0f64, f64::max);
        (max_cue + 2.0).max(5.0)
    }

    /// Advances the show timeline to `t` seconds, updating `Settings` & `ViewControl`
    /// with active cue fades + LFO FX, and returning any newly fired one-shot actions.
    pub fn evaluate(
        &mut self,
        t: f64,
        dt: f32,
        s: &mut Settings,
        view: &mut ViewControl,
    ) -> Vec<DirectorAction> {
        self.time_s = t;
        let mut actions = Vec::new();
        let bpm = self.script.bpm.unwrap_or(120.0).max(1.0);
        let beat_sec = 60.0 / bpm;

        // 1. Fire any cues whose trigger timestamp <= t
        for cue in &mut self.cues {
            if cue.fired || cue.trigger_s > t + 1e-6 {
                continue;
            }
            cue.fired = true;
            if !cue.spec.name.is_empty() {
                self.active_cue_name = cue.spec.name.clone();
            }
            // Actions
            for act_spec in &cue.spec.actions {
                if let Some(act) = decode_cue_action(act_spec) {
                    if let DirectorAction::Chyron { ref artist, ref title, ref sub, duration } = act {
                        self.chyron = Some(ActiveChyron {
                            artist: artist.clone(),
                            title: title.clone(),
                            sub: sub.clone(),
                            elapsed: 0.0,
                            duration,
                        });
                    }
                    actions.push(act);
                }
            }
            // Parameter values (snap or start fade)
            for (raw_path, val) in &cue.spec.values {
                let Some(key) = normalize_victr_path(raw_path) else { continue };
                if let Some(st) = val.as_str() {
                    if write_param_str(&key, st, s) {
                        continue;
                    }
                }
                let target_f = if let Some(f) = val.as_f64() {
                    f as f32
                } else if let Some(b) = val.as_bool() {
                    if b { 1.0 } else { 0.0 }
                } else {
                    continue;
                };
                // Replace any existing fade on this parameter
                self.fades.retain(|f| f.key != key);
                if cue.fade_s <= 1e-5 {
                    write_param_f32(&key, target_f, s, view);
                    self.base_values.insert(key, target_f);
                } else {
                    let start_val = self
                        .base_values
                        .get(&key)
                        .copied()
                        .or_else(|| read_param_f32(&key, s, view))
                        .unwrap_or(target_f);
                    self.fades.push(ActiveFade {
                        key: key.clone(),
                        start_val,
                        end_val: target_f,
                        start_s: cue.trigger_s,
                        duration_s: cue.fade_s,
                        curve: cue.curve,
                    });
                }
            }
            // FX / LFO layer
            for fx_spec in &cue.spec.fx {
                let Some(key) = normalize_victr_path(&fx_spec.path) else { continue };
                self.fx.retain(|e| e.key != key);
                if fx_spec.amp.abs() <= 1e-6 {
                    continue;
                }
                if !self.base_values.contains_key(&key) {
                    if let Some(cur) = read_param_f32(&key, s, view) {
                        self.base_values.insert(key.clone(), cur);
                    }
                }
                let rate_hz = if let Some(rb) = fx_spec.rate_beats {
                    1.0 / (rb.max(0.05) * beat_sec as f32)
                } else {
                    fx_spec.rate_hz.unwrap_or(1.0).max(0.01)
                };
                let dur = fx_spec
                    .duration_beats
                    .map(|db| db * beat_sec)
                    .or(fx_spec.duration);
                self.fx.push(ActiveFx {
                    key,
                    wave: fx_spec.wave.to_ascii_lowercase(),
                    amp: fx_spec.amp,
                    rate_hz,
                    phase: fx_spec.phase,
                    start_s: cue.trigger_s,
                    end_s: dur.map(|d| cue.trigger_s + d.max(0.0)),
                });
            }
        }

        // 2. Step active fades
        let mut still_fading = Vec::with_capacity(self.fades.len());
        for f in self.fades.drain(..) {
            let u = ((t - f.start_s) / f.duration_s.max(1e-6)) as f32;
            let k = f.curve.eval(u);
            let cur = f.start_val + (f.end_val - f.start_val) * k;
            write_param_f32(&f.key, cur, s, view);
            self.base_values.insert(f.key.clone(), cur);
            if u < 1.0 {
                still_fading.push(f);
            }
        }
        self.fades = still_fading;

        // 3. Apply active LFO FX additively on top of base parameter values
        let mut active_fx = Vec::with_capacity(self.fx.len());
        for fx in self.fx.drain(..) {
            if let Some(end) = fx.end_s {
                if t >= end {
                    if let Some(&base) = self.base_values.get(&fx.key) {
                        write_param_f32(&fx.key, base, s, view);
                    }
                    continue;
                }
            }
            let elapsed = (t - fx.start_s).max(0.0) as f32;
            let cyc = elapsed * fx.rate_hz + fx.phase;
            let frac = cyc.fract();
            let wave_val = match fx.wave.as_str() {
                "triangle" | "tri" => 1.0 - 4.0 * (frac - 0.5).abs(),
                "square" | "sq" => if frac < 0.5 { 1.0 } else { -1.0 },
                "pulse" => if frac < 0.2 { 1.0 } else { 0.0 },
                "noise" | "random" => {
                    let step = cyc.floor() as u32;
                    let h = step.wrapping_mul(2654435761) ^ 0x9E37_79B9;
                    ((h & 0xFFFF) as f32 / 32768.0) - 1.0
                }
                _ => (cyc * std::f32::consts::TAU).sin(),
            };
            let base = self
                .base_values
                .get(&fx.key)
                .copied()
                .or_else(|| read_param_f32(&fx.key, s, view))
                .unwrap_or(0.0);
            write_param_f32(&fx.key, base + fx.amp * wave_val, s, view);
            active_fx.push(fx);
        }
        self.fx = active_fx;

        // 4. Advance chyron envelope
        if let Some(ref mut ch) = self.chyron {
            ch.elapsed += dt;
            if ch.elapsed >= ch.duration {
                self.chyron = None;
            }
        }

        if let Some(dur) = self.script.duration {
            if t >= dur {
                self.finished = true;
            }
        }
        actions
    }
}

/// Generates a clean, ready-to-edit example stage cue sheet demonstrating
/// timecode/beats/auto-follow, OSC multi-fixture paths, fades, LFO FX, and CRT actions.
pub fn sample_cue_sheet_json() -> String {
    r#"{
  "name": "ViCTR Music Video / Stage Cue Demo",
  "width": 1920,
  "height": 1080,
  "fps": 60,
  "bpm": 120,
  "duration": 16.0,
  "crf": 16,
  "audio_dsp": true,
  "preset": "Retro console on a home TV",
  "source": { "pattern": "demo" },
  "cues": [
    {
      "name": "Blackout",
      "at": 0.0,
      "actions": ["/victr/action/power_off_instant"],
      "values": { "/victr/zoom": 1.0, "/dmx/wash1/dimmer": 0.0 }
    },
    {
      "name": "Cold Power On",
      "at": 0.5,
      "actions": ["/victr/action/power_on"],
      "values": { "/dmx/wash1/dimmer": 0.4 }
    },
    {
      "name": "Intro Credits",
      "beat": 4,
      "actions": [
        { "path": "/victr/chyron", "artist": "YOUR ARTIST", "title": "Track Title", "sub": "Directed on ViCTR · 1994", "duration": 5.5 }
      ]
    },
    {
      "name": "Slow Camera Push-In",
      "beat": 8,
      "fade_beats": 8,
      "curve": "s_curve",
      "values": {
        "/victr/zoom": 1.42,
        "/victr/bloom": 0.62,
        "/dmx/wash1/dimmer": 0.9
      }
    },
    {
      "name": "Chorus Degauss + Whack",
      "beat": 16,
      "actions": ["/victr/action/degauss", "/victr/action/whack"],
      "fx": [
        { "path": "/victr/snow", "wave": "pulse", "amp": 0.25, "rate_beats": 1.0, "duration_beats": 4 }
      ]
    },
    {
      "name": "VHS Tracking Decay",
      "beat": 20,
      "fade_beats": 4,
      "curve": "ease_in",
      "values": {
        "/victr/vcr": 1,
        "/victr/tracking": 0.75,
        "/victr/tape_wear": 0.85,
        "/victr/dropouts": 0.7
      }
    },
    {
      "name": "Clean Recovery",
      "follow": 2.5,
      "fade": 0.6,
      "curve": "ease_out",
      "actions": ["/victr/action/whack"],
      "values": {
        "/victr/tracking": 0.0,
        "/victr/vcr": 0,
        "/victr/zoom": 1.0
      }
    },
    {
      "name": "Tube Power Down",
      "at": 14.5,
      "actions": ["/victr/action/power_off"]
    }
  ]
}
"#
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_smpte_timecode_and_stage_cue_sheet_fades_and_fx() {
        assert!((parse_timecode("00:01:02:30", 60.0).unwrap() - 62.5).abs() < 1e-4);
        assert!((parse_timecode("01:30.25", 60.0).unwrap() - 90.25).abs() < 1e-4);

        let script: ShowScript = serde_json::from_str(&sample_cue_sheet_json()).expect("valid sample cue sheet");
        let mut rt = DirectorRuntime::new(script);
        let mut s = Settings::default();
        let mut view = ViewControl::default();

        // t=0.0 -> Blackout
        let a0 = rt.evaluate(0.0, 1.0 / 60.0, &mut s, &mut view);
        assert!(a0.iter().any(|a| matches!(a, DirectorAction::PowerOffInstant)));

        // t=0.5 -> PowerOn
        let a1 = rt.evaluate(0.5, 1.0 / 60.0, &mut s, &mut view);
        assert!(a1.iter().any(|a| matches!(a, DirectorAction::PowerOn)));

        // Beat 8 @ 120 BPM = 4.0s -> start zoom fade 1.0 -> 1.42 over 4.0s (to 8.0s)
        let _ = rt.evaluate(4.0, 1.0 / 60.0, &mut s, &mut view);
        let _ = rt.evaluate(6.0, 1.0 / 60.0, &mut s, &mut view);
        // Midpoint of s_curve(0.5) = 0.5 -> zoom ≈ 1.21
        assert!((view.zoom - 1.21).abs() < 0.03, "expected midpoint zoom ~1.21, got {}", view.zoom);
        let _ = rt.evaluate(8.0, 1.0 / 60.0, &mut s, &mut view);
        assert!((view.zoom - 1.42).abs() < 0.02, "expected final zoom 1.42, got {}", view.zoom);

        // Non-/victr/ paths like /dmx/wash1/dimmer are safely ignored
        assert_eq!(normalize_victr_path("/dmx/wash1/dimmer"), None);
        assert_eq!(normalize_victr_path("/cam/1/focus"), None);
        assert_eq!(normalize_victr_path("/victr/zoom").as_deref(), Some("zoom"));
    }

    #[test]
    fn live_osc_dispatches_params_and_actions() {
        let mut s = Settings::default();
        let mut view = ViewControl::default();

        let m_zoom = OscMessage { address: "/victr/zoom".into(), args: vec![OscArg::Float(1.75)] };
        assert!(dispatch_live_osc(&m_zoom, &mut s, &mut view).is_none());
        assert!((view.zoom - 1.75).abs() < 1e-4);

        let m_deg = OscMessage { address: "/victr/action/degauss".into(), args: vec![] };
        assert!(matches!(dispatch_live_osc(&m_deg, &mut s, &mut view), Some(DirectorAction::Degauss)));

        let m_dmx = OscMessage { address: "/dmx/strobe".into(), args: vec![OscArg::Float(1.0)] };
        assert!(dispatch_live_osc(&m_dmx, &mut s, &mut view).is_none());
    }
}
