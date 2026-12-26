use crate::audio::AudioEngine;
use crate::capture::{self, CapturePlayer, WindowInfo};
use crate::terminal::{TerminalPhosphor, TerminalPlayer};
use crate::channels_file::{self, ChannelsFileManager};
use crate::custom_provider::CustomProviderManager;
use crate::folders::FoldersManager;
use crate::gpu::{FrameInput, HdrStatus};
use crate::guide::{GuideState, GuideView};
use crate::idle::IdleInhibitor;
use crate::jellyfin::JellyfinManager;
use crate::m3u::M3uManager;
use crate::mpv::{Player, StartOpts};
use crate::music_video::{MusicVideoChannelSpec, MusicVideoState};
use crate::mpv_bootstrap::{self, BootstrapState, MpvBootstrap};
use crate::osd::TvOsd;
use crate::plex::PlexManager;
use crate::provider::{self, ActiveWatch, ArtworkImage, Channel, ChannelKind, MediaItem, TuneTarget};
use crate::retro::{self, RetroManager, RetroPlayer};
use crate::settings::{self, AppConfig, BezelTheme, Input, LastWatched, Mask, Pattern, PhosphorSet, QualityMode, RemoteTheme, Settings, StartupDestination, StartupPreset, TapeSpeed, UserPreset};
use crate::sim::Sim;
use crate::splash::{SplashEvent, SplashState};
use crate::teletext::{self, TeletextInfo, TeletextMode, TeletextRenderer};
use crate::updater::{self, UpdateManager, UpdateState};
use crate::web_channel::{self, WebPlayer};
use egui::{Color32, RichText, Slider};
use std::path::PathBuf;
use std::sync::Arc;
use victr_core::badge::{self, BadgeCorner, BadgeStyle, NetworkBadge};

/// Output of one UI & simulation frame, consumed by the native wgpu/winit host.
pub struct FrameOutput {
    pub crt_rect: egui::Rect,
    pub fi: FrameInput,
    pub want_hdr: bool,
    pub prefer_pq: bool,
    pub want_transparent: bool,
    pub fullscreen_cmd: Option<bool>,
    pub floating_cmd: Option<bool>,
    pub always_on_top_cmd: Option<bool>,
    pub drag_window_cmd: bool,
    pub focus_cmd: bool,
    pub close_cmd: bool,
    pub take_screenshot: Option<PathBuf>,
    pub record_frame: bool,
    pub recording_active: bool,
    pub capture_stage: victr_core::gpu::CaptureStage,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PresetSel {
    BuiltIn(usize),
    User(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SettingsTab {
    Channels,
    Games,
    Picture,
    CrtTube,
    Sound,
}

impl SettingsTab {
    const ALL: [SettingsTab; 5] = [
        SettingsTab::Channels,
        SettingsTab::Games,
        SettingsTab::Picture,
        SettingsTab::CrtTube,
        SettingsTab::Sound,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Channels => "Channels & Sources",
            SettingsTab::Games => "Games & Capture",
            SettingsTab::Picture => "Picture & Signal",
            SettingsTab::CrtTube => "CRT Tube & Room",
            SettingsTab::Sound => "Sound & System",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum AddChKind {
    #[default]
    LiveStream,
    WebPage,
    VideoFolder,
    BlockMix,
    SmartQuery,
}

impl AddChKind {
    const ALL: [AddChKind; 5] = [
        AddChKind::LiveStream,
        AddChKind::WebPage,
        AddChKind::VideoFolder,
        AddChKind::BlockMix,
        AddChKind::SmartQuery,
    ];

    fn label(self) -> &'static str {
        match self {
            AddChKind::LiveStream => "Live Stream / YouTube",
            AddChKind::WebPage => "Website / Arcade",
            AddChKind::VideoFolder => "Video Folder",
            AddChKind::BlockMix => "TV Block (Mix)",
            AddChKind::SmartQuery => "Smart (SQL)",
        }
    }
}

#[derive(Clone, Debug)]
struct BadgeDraft {
    enabled: bool,
    use_image: bool,
    text: String,
    image: String,
    style: BadgeStyle,
    corner: BadgeCorner,
    opacity: f32,
    scale: f32,
    color: String,
}

impl Default for BadgeDraft {
    fn default() -> Self {
        Self {
            enabled: false,
            use_image: false,
            text: String::new(),
            image: String::new(),
            style: BadgeStyle::Glass,
            corner: BadgeCorner::BottomRight,
            opacity: 0.58,
            scale: 1.0,
            color: String::new(),
        }
    }
}

impl BadgeDraft {
    fn from_opt(badge: Option<&NetworkBadge>) -> Self {
        match badge {
            None => Self::default(),
            Some(b) => Self {
                enabled: true,
                use_image: !b.image.trim().is_empty(),
                text: b.text.clone(),
                image: b.image.clone(),
                style: b.style,
                corner: b.corner,
                opacity: b.opacity.clamp(0.10, 1.0),
                scale: b.scale.clamp(0.5, 2.0),
                color: b.color.clone(),
            },
        }
    }

    fn to_opt(&self) -> Option<NetworkBadge> {
        if !self.enabled {
            return None;
        }
        Some(NetworkBadge {
            text: if self.use_image { String::new() } else { self.text.trim().to_string() },
            image: if self.use_image { self.image.trim().to_string() } else { String::new() },
            style: self.style,
            corner: self.corner,
            opacity: self.opacity.clamp(0.10, 1.0),
            scale: self.scale.clamp(0.5, 2.0),
            color: self.color.trim().to_string(),
        })
    }
}

fn render_badge_editor(ui: &mut egui::Ui, id_prefix: &str, draft: &mut BadgeDraft) {
    ui.horizontal(|ui| {
        ui.checkbox(&mut draft.enabled, "Corner network badge (TV bug)")
            .on_hover_text("Broadcast a translucent station watermark in the corner (goes through NTSC/RF & scanlines)");
    });
    if !draft.enabled {
        return;
    }
    egui::Frame::group(ui.style())
        .fill(Color32::from_rgb(30, 28, 25))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Type").small().weak());
                if ui.selectable_label(!draft.use_image, "Retro Text").clicked() {
                    draft.use_image = false;
                }
                if ui.selectable_label(draft.use_image, "Custom PNG/Image").clicked() {
                    draft.use_image = true;
                }
            });
            if draft.use_image {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Logo").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.image)
                            .hint_text("/path/to/logo.png or badges/cn.png")
                            .desired_width(215.0),
                    );
                    if ui.small_button("Browse…").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Images", &["png", "jpg", "jpeg", "gif", "bmp"])
                            .pick_file()
                        {
                            draft.image = path.to_string_lossy().to_string();
                        }
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Text").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.text)
                            .hint_text("Callsign")
                            .desired_width(92.0),
                    );
                    ui.label(RichText::new("Style").small());
                    egui::ComboBox::from_id_salt(format!("{id_prefix}_style"))
                        .selected_text(draft.style.label())
                        .width(126.0)
                        .show_ui(ui, |ui| {
                            for &st in BadgeStyle::ALL {
                                ui.selectable_value(&mut draft.style, st, st.label());
                            }
                        });
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Corner").small());
                egui::ComboBox::from_id_salt(format!("{id_prefix}_corner"))
                    .selected_text(draft.corner.label())
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for &c in BadgeCorner::ALL {
                            ui.selectable_value(&mut draft.corner, c, c.label());
                        }
                    });
                ui.label(RichText::new("Tint").small());
                let swatches: &[(&str, &str, Color32)] = &[
                    ("W", "", Color32::from_rgb(242, 245, 248)),
                    ("Y", "#FACE56", Color32::from_rgb(250, 206, 86)),
                    ("O", "#FF922E", Color32::from_rgb(255, 146, 46)),
                    ("C", "#76E0F8", Color32::from_rgb(118, 224, 248)),
                    ("G", "#7CF2A6", Color32::from_rgb(124, 242, 166)),
                    ("R", "#F66660", Color32::from_rgb(246, 102, 96)),
                ];
                for &(lbl, hex, col) in swatches {
                    let sel = draft.color.trim().eq_ignore_ascii_case(hex);
                    if ui
                        .add(
                            egui::Button::new(RichText::new(lbl).small().strong().color(Color32::from_rgb(16, 16, 18)))
                                .fill(col)
                                .selected(sel)
                                .min_size(egui::vec2(18.0, 18.0)),
                        )
                        .on_hover_text(if hex.is_empty() { "Classic Broadcast White" } else { hex })
                        .clicked()
                    {
                        draft.color = hex.to_string();
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut draft.color)
                        .hint_text("#hex")
                        .desired_width(62.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Opacity").small());
                ui.add(
                    Slider::new(&mut draft.opacity, 0.15..=1.0)
                        .custom_formatter(|v, _| format!("{}%", (v * 100.0).round() as i32)),
                );
                ui.label(RichText::new("Size").small());
                ui.add(
                    Slider::new(&mut draft.scale, 0.55..=1.75)
                        .fixed_decimals(2)
                        .suffix("×"),
                );
            });
        });
}

#[derive(Clone, Debug)]
struct ChannelManagerUi {
    add_open: bool,
    add_kind: AddChKind,
    add_name: String,
    add_callsign: String,
    add_number: String,
    add_url: String,
    add_path: String,
    add_profile: String,
    add_badge: BadgeDraft,
    add_block_shows: Vec<String>,
    add_block_custom_show: String,
    add_block_shuffle: bool,
    add_block_live: bool,
    add_block_hide_sources: bool,
    add_query: String,
    add_smart_live: bool,
    add_msg: String,
    search: String,
    show_hidden: bool,
    edit_key: Option<String>,
    edit_inline_idx: Option<usize>,
    edit_match_text: String,
    edit_provider: String,
    edit_number: String,
    edit_name: String,
    edit_callsign: String,
    edit_profile: String,
    edit_badge: BadgeDraft,
    edit_url: String,
    edit_path: String,
    edit_stinger: String,
    edit_is_smart: bool,
    edit_query: String,
    edit_smart_live: bool,
    edit_hidden: bool,
}

impl Default for ChannelManagerUi {
    fn default() -> Self {
        Self {
            add_open: false,
            add_kind: AddChKind::LiveStream,
            add_name: String::new(),
            add_callsign: String::new(),
            add_number: String::new(),
            add_url: String::new(),
            add_path: String::new(),
            add_profile: String::new(),
            add_badge: BadgeDraft::default(),
            add_block_shows: Vec::new(),
            add_block_custom_show: String::new(),
            add_block_shuffle: false,
            add_block_live: true,
            add_block_hide_sources: false,
            add_query: crate::smart_query::SMART_TEMPLATES[0].query.to_string(),
            add_smart_live: false,
            add_msg: String::new(),
            search: String::new(),
            show_hidden: false,
            edit_key: None,
            edit_inline_idx: None,
            edit_match_text: String::new(),
            edit_provider: String::new(),
            edit_number: String::new(),
            edit_name: String::new(),
            edit_callsign: String::new(),
            edit_profile: String::new(),
            edit_badge: BadgeDraft::default(),
            edit_url: String::new(),
            edit_path: String::new(),
            edit_stinger: String::new(),
            edit_is_smart: false,
            edit_query: String::new(),
            edit_smart_live: false,
            edit_hidden: false,
        }
    }
}

pub struct CrtApp {
    s: Settings,
    sim: Sim,
    hdr_status: HdrStatus,
    hdr_seeded_peak: bool,
    hdr_prefer_pq: bool,
    gpu_error: Option<String>,
    zoom: f32,
    pan: [f32; 2],
    last_fi: FrameInput,
    image: Option<(u64, Arc<(usize, usize, Vec<u8>)>)>,
    image_name: String,
    image_counter: u64,
    clear_burn: bool,
    burn_now: bool,
    reset_trails: bool,
    preset_sel: PresetSel,
    user_presets: Vec<UserPreset>,
    app_cfg: AppConfig,
    save_preset_open: bool,
    save_preset_focus: bool,
    save_as_default: bool,
    preset_name_input: String,
    preset_msg: String,
    confirm_delete_idx: Option<usize>,
    degauss_mag_start: Option<f32>,
    degauss_pinned_t: Option<f32>,
    // slide-in right quick menu & floating tabbed full-settings window
    sidebar_open: bool,
    sidebar_anim: f32,
    handle_anim: f32,
    handle_vis: f32,
    sidebar_width: f32,
    sidebar_resizing: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    settings_rect: Option<egui::Rect>,
    pixel_perfect_req: bool,
    last_vis_rect: egui::Rect,
    last_full_h_px: f32,
    status_toast: Option<(String, std::time::Instant)>,
    message: String,
    screenshot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    last_instant: std::time::Instant,
    fps: f32,
    scan_clock: ScanClock,
    // video through mpv, live web page channels, libretro console & external window/V4L2 capture
    player: Option<Player>,
    web_player: Option<WebPlayer>,
    retro_player: Option<RetroPlayer>,
    retro_last_osd_seq: u64,
    retro_last_sync_jolt_seq: u64,
    capture_player: Option<CapturePlayer>,
    terminal_player: Option<TerminalPlayer>,
    terminal_cmd_input: String,
    terminal_error: String,
    bleed_overlay: Option<crate::bleed::BleedOverlay>,
    osc_ping_seq: u32,
    osc_ping_kind: u8,
    osc_tick_seq: u32,
    osc_tick_kind: u8,
    video_image: Option<(u64, Arc<(usize, usize, Vec<u8>)>)>,
    video_raw_composite: Option<(u64, Arc<victr_core::gpu::RawCompositeField>)>,
    video_frame_no: u64,
    video_name: String,
    video_url: String,
    crop: bool,
    seek_drag: Option<f64>,
    seek_drag_last: f64,
    vcr_shuttle_speed: f32,
    vcr_rw_last_step: std::time::Instant,
    // Multi-provider 90s cable guide & TV OSD
    jellyfin: JellyfinManager,
    plex: PlexManager,
    folders: FoldersManager,
    m3u: M3uManager,
    music_video: MusicVideoState,
    custom: CustomProviderManager,
    channels_file: ChannelsFileManager,
    retro: RetroManager,
    lineup: Vec<Channel>,
    active_watch: Option<ActiveWatch>,
    guide: GuideState,
    osd: TvOsd,
    badge_cache_key: Option<String>,
    badge_frame: Option<(u64, Arc<Vec<u8>>)>,
    badge_version: u64,
    badge_images: std::collections::HashMap<String, Option<(usize, usize, Vec<u8>)>>,
    badge_http_tx: std::sync::mpsc::Sender<(String, Option<(usize, usize, Vec<u8>)>)>,
    badge_http_rx: std::sync::mpsc::Receiver<(String, Option<(usize, usize, Vec<u8>)>)>,
    badge_http_inflight: std::collections::HashSet<String>,
    splash: SplashState,
    teletext: TeletextRenderer,
    tune_started_at: std::time::Instant,
    last_tune_start_secs: f64,
    startup_dest_pending: bool,
    current_channel: Option<u16>,
    previous_channel: Option<u16>,
    pending_tune_channel: Option<u16>,
    pending_tune_key: Option<(String, String)>,
    pending_surf_delta: Option<isize>,
    open_guide_on_connect: bool,
    notify_guide_synced: bool,
    last_ended_item: Option<String>,
    last_track_osd_seq: u64,
    muted: bool,
    show_api_key: bool,
    show_plex_token: bool,
    jf_username: String,
    jf_password: String,
    folder_path_input: String,
    m3u_ch_name: String,
    m3u_ch_url: String,
    m3u_ch_group: String,
    m3u_ch_logo: String,
    m3u_ch_is_web: bool,
    m3u_pl_url: String,
    music_video_draft: MusicVideoChannelSpec,
    music_video_year_min: String,
    music_video_year_max: String,
    music_video_bpm_min: String,
    music_video_bpm_max: String,
    music_video_consecutive_skips: u8,
    mv_subscribe_url: String,
    mv_curate_id: Option<String>,
    offline_cache: crate::offline_cache::OfflineCacheState,
    ambient_sensor: crate::ambient_sensor::AmbientSensor,
    seamless_transition: bool,
    seamless_started_at: std::time::Instant,
    seamless_outgoing_frame: Option<(u64, Arc<(usize, usize, Vec<u8>)>)>,
    seamless_fade_in_at: Option<std::time::Instant>,
    playing_stinger: bool,
    pending_after_stinger: Option<TuneTarget>,
    // 1990s Sony Trinitron Picture-in-Picture (dual-tuner sub-picture)
    pip_player: Option<Player>,
    pip_watch: Option<ActiveWatch>,
    pip_image: Option<(u64, Arc<(usize, usize, Vec<u8>)>)>,
    pip_frame_no: u64,
    pip_last_ended_item: Option<String>,
    pip_last_track_osd_seq: u64,
    pip_previous_channel: Option<u16>,
    pip_consecutive_skips: u8,
    pip_playing_stinger: bool,
    pip_pending_after_stinger: Option<TuneTarget>,
    pip_corner: victr_core::badge::BadgeCorner,
    pip_large: bool,
    pip_swapped: bool,
    /// Main ↔ PiP audio crossfader (`0.0` = Main A only, `0.5` = Both A+B, `1.0` = PiP B only).
    pip_audio_mix: f32,
    pip_comp_cache: Option<(
        (u64, u64, victr_core::badge::BadgeCorner, bool, bool),
        (u64, Arc<(usize, usize, Vec<u8>)>),
    )>,
    custom_ep_name: String,
    custom_ep_url: String,
    custom_ep_auth: String,
    custom_msg: String,
    web_profile_msg: String,
    web_profile_err: bool,
    web_profile_confirm_wipe: bool,
    new_type_name: String,
    channels_file_msg: String,
    smart_catalog: Vec<crate::smart_query::CatalogRow>,
    smart_shuffle_seed: u64,
    retro_selected_core: String,
    capture_windows: Vec<WindowInfo>,
    capture_monitors: Vec<String>,
    capture_v4l2: Vec<String>,
    capture_custom_query: String,
    panel_season_filter: Option<u32>,
    // sound
    audio: Option<AudioEngine>,
    // linking with the person's own mpv
    inbox: Option<crate::link::Inbox>,
    use_my_mpv: bool,
    link_msg: String,
    about_msg: String,
    // Layperson onboarding, visual channel manager, clickable TV remote & system checks
    welcome_open: bool,
    welcome_rect: Option<egui::Rect>,
    remote_open: bool,
    remote_rect: Option<egui::Rect>,
    remote_ir_flash_at: Option<std::time::Instant>,
    phone_remote: Option<crate::phone_remote::PhoneRemoteServer>,
    phone_remote_err: String,
    phone_qr_open: bool,
    phone_qr_rect: Option<egui::Rect>,
    sys_check: crate::sys_check::SystemCheck,
    sys_check_msg: String,
    updater: UpdateManager,
    mpv_bootstrap: MpvBootstrap,
    pending_video_retry: Option<(String, f64)>,
    ch_mgr: ChannelManagerUi,
    ui_gamepad: retro::LinuxGamepad,
    gp_prev_mask: u32,
    gp_repeat_dir: u32,
    gp_repeat_next: std::time::Instant,
    gp_chord_fired: bool,
    last_gamepad_activity: Option<std::time::Instant>,
    idle_inhibitor: IdleInhibitor,
    tv_hovered: bool,
    fullscreen: bool,
    pending_fullscreen: Option<bool>,
    floating_tv: bool,
    pending_floating: Option<bool>,
    pending_always_on_top: Option<bool>,
    pending_drag_window: bool,
    float_bar_rect: Option<egui::Rect>,
    pending_close: bool,
    quitting_since: Option<std::time::Instant>,
    shutdown_flushes: Vec<std::thread::JoinHandle<()>>,
    fs_since: std::time::Instant,
    last_pointer_move: std::time::Instant,
    // Live CRT-only video recorder, Virtual Cam / OBS stream out, Stage Cue-Sheet director & OSC
    headless: bool,
    recorder: Option<crate::recorder::LiveRecorder>,
    rec_status: String,
    video_out: Option<crate::recorder::LiveVideoOut>,
    video_out_stage: victr_core::gpu::CaptureStage,
    video_out_fps_override: Option<u32>,
    vcam_devices: Vec<(String, String)>,
    vcam_dev_input: String,
    stream_out_url: String,
    video_out_status: String,
    director: Option<crate::director::DirectorRuntime>,
    director_playing: bool,
    director_script_path: Option<PathBuf>,
    director_chyron: Option<crate::director::ActiveChyron>,
    osc_server: Option<crate::osc::OscServer>,
    osc_port_input: String,
    osc_status: String,
}

impl Drop for CrtApp {
    fn drop(&mut self) {
        // Save final local video timestamp if watching a standalone video
        if self.current_channel.is_none() {
            if let (Some(p), Some(LastWatched::LocalVideo { src, .. })) = (&self.player, &self.app_cfg.last_watched) {
                let pos = p.shared.lock().unwrap().pos;
                if pos > 2.0 {
                    let src = src.clone();
                    self.app_cfg.last_watched = Some(LastWatched::LocalVideo { src, pos_secs: pos });
                    let _ = settings::save_app_config(&self.app_cfg);
                }
            }
        }
        // Flush local folder / custom / channels watch progress if active (Main & PiP)
        if let Some(w) = self.active_watch.take() {
            self.flush_local_watch_on_shutdown(w);
        }
        if let Some(w) = self.pip_watch.take() {
            self.flush_local_watch_on_shutdown(w);
        }
        // Finalize any active live video recording & virtual cam/stream cleanly before tearing down.
        self.video_out = None;
        if let Some(rec) = self.recorder.take() {
            let _ = rec.stop(self.audio.as_ref());
        }
        self.osc_server = None;
        // Stop mpv / web browser / retro console / external capture first.
        self.player = None;
        self.pip_player = None;
        self.web_player = None;
        self.retro_player = None;
        self.capture_player = None;
        self.terminal_player = None;
        self.idle_inhibitor.release();
        for h in self.shutdown_flushes.drain(..) {
            let _ = h.join();
        }
        self.jellyfin.finish_watch_sync();
        self.jellyfin.finish_pip_watch_sync();
        self.plex.finish_watch_sync();
        self.plex.finish_pip_watch_sync();
        if self.inbox.is_some() {
            crate::link::cleanup();
        }
    }
}

/// Turns an egui key/text event into an mpv key name for `keypress`.
/// Maps an egui key event to Chrome DevTools Protocol `(key, code, vk, text)` for interactive
/// `web://` channels (e.g. PuzzleScript), excluding TV remote shortcuts (`G`, `E`, `N`, `P`, `I`, `M`, digits).
fn egui_key_to_cdp(key: egui::Key, shift: bool) -> Option<(&'static str, &'static str, i32, Option<&'static str>)> {
    use egui::Key;
    match key {
        Key::ArrowUp => Some(("ArrowUp", "ArrowUp", 38, None)),
        Key::ArrowDown => Some(("ArrowDown", "ArrowDown", 40, None)),
        Key::ArrowLeft => Some(("ArrowLeft", "ArrowLeft", 37, None)),
        Key::ArrowRight => Some(("ArrowRight", "ArrowRight", 39, None)),
        Key::Space => Some((" ", "Space", 32, Some(" "))),
        Key::Enter => Some(("Enter", "Enter", 13, Some("\r"))),
        Key::Escape => Some(("Escape", "Escape", 27, None)),
        Key::Backspace => Some(("Backspace", "Backspace", 8, None)),
        Key::Tab => Some(("Tab", "Tab", 9, None)),
        Key::A => Some((if shift { "A" } else { "a" }, "KeyA", 65, Some(if shift { "A" } else { "a" }))),
        Key::B => Some((if shift { "B" } else { "b" }, "KeyB", 66, Some(if shift { "B" } else { "b" }))),
        Key::C => Some((if shift { "C" } else { "c" }, "KeyC", 67, Some(if shift { "C" } else { "c" }))),
        Key::D => Some((if shift { "D" } else { "d" }, "KeyD", 68, Some(if shift { "D" } else { "d" }))),
        Key::F => Some((if shift { "F" } else { "f" }, "KeyF", 70, Some(if shift { "F" } else { "f" }))),
        Key::H => Some((if shift { "H" } else { "h" }, "KeyH", 72, Some(if shift { "H" } else { "h" }))),
        Key::J => Some((if shift { "J" } else { "j" }, "KeyJ", 74, Some(if shift { "J" } else { "j" }))),
        Key::K => Some((if shift { "K" } else { "k" }, "KeyK", 75, Some(if shift { "K" } else { "k" }))),
        Key::L => Some((if shift { "L" } else { "l" }, "KeyL", 76, Some(if shift { "L" } else { "l" }))),
        Key::O => Some((if shift { "O" } else { "o" }, "KeyO", 79, Some(if shift { "O" } else { "o" }))),
        Key::Q => Some((if shift { "Q" } else { "q" }, "KeyQ", 81, Some(if shift { "Q" } else { "q" }))),
        Key::R => Some((if shift { "R" } else { "r" }, "KeyR", 82, Some(if shift { "R" } else { "r" }))),
        Key::S => Some((if shift { "S" } else { "s" }, "KeyS", 83, Some(if shift { "S" } else { "s" }))),
        Key::T => Some((if shift { "T" } else { "t" }, "KeyT", 84, Some(if shift { "T" } else { "t" }))),
        Key::U => Some((if shift { "U" } else { "u" }, "KeyU", 85, Some(if shift { "U" } else { "u" }))),
        Key::V => Some((if shift { "V" } else { "v" }, "KeyV", 86, Some(if shift { "V" } else { "v" }))),
        Key::W => Some((if shift { "W" } else { "w" }, "KeyW", 87, Some(if shift { "W" } else { "w" }))),
        Key::X => Some((if shift { "X" } else { "x" }, "KeyX", 88, Some(if shift { "X" } else { "x" }))),
        Key::Y => Some((if shift { "Y" } else { "y" }, "KeyY", 89, Some(if shift { "Y" } else { "y" }))),
        Key::Z => Some((if shift { "Z" } else { "z" }, "KeyZ", 90, Some(if shift { "Z" } else { "z" }))),
        _ => None,
    }
}

fn mpv_key_name(ev: &egui::Event) -> Option<String> {
    use egui::{Event, Key};
    match ev {
        // printable characters arrive as text (respects the keyboard layout and Shift)
        Event::Text(t) => {
            let c = t.chars().next()?;
            Some(match c {
                ' ' => "SPACE".into(),
                '#' => "SHARP".into(),
                _ => c.to_string(),
            })
        }
        Event::Key { key, pressed: true, modifiers, .. } => {
            let base = match key {
                Key::ArrowLeft => "LEFT",
                Key::ArrowRight => "RIGHT",
                Key::ArrowUp => "UP",
                Key::ArrowDown => "DOWN",
                Key::Enter => "ENTER",
                Key::Escape => "ESC",
                Key::Backspace => "BS",
                Key::Tab => "TAB",
                Key::Delete => "DEL",
                Key::Insert => "INS",
                Key::Home => "HOME",
                Key::End => "END",
                Key::PageUp => "PGUP",
                Key::PageDown => "PGDWN",
                Key::F1 => "F1",
                Key::F2 => "F2",
                Key::F3 => "F3",
                Key::F4 => "F4",
                Key::F5 => "F5",
                Key::F6 => "F6",
                Key::F7 => "F7",
                Key::F8 => "F8",
                Key::F9 => "F9",
                Key::F10 => "F10",
                Key::F11 => "F11",
                Key::F12 => "F12",
                _ => {
                    // letters/digits with Ctrl or Alt don't produce text events
                    if modifiers.ctrl || modifiers.alt || modifiers.command {
                        let n = key.name();
                        if n.chars().count() == 1 {
                            let mut s = String::new();
                            if modifiers.ctrl || modifiers.command {
                                s.push_str("Ctrl+");
                            }
                            if modifiers.alt {
                                s.push_str("Alt+");
                            }
                            let ch = n.to_lowercase();
                            s.push_str(&if modifiers.shift { ch.to_uppercase() } else { ch });
                            return Some(s);
                        }
                    }
                    return None;
                }
            };
            let mut s = String::new();
            if modifiers.ctrl {
                s.push_str("Ctrl+");
            }
            if modifiers.alt {
                s.push_str("Alt+");
            }
            if modifiers.shift {
                s.push_str("Shift+");
            }
            s.push_str(base);
            Some(s)
        }
        _ => None,
    }
}

impl CrtApp {
    pub fn new(
        egui_ctx: &egui::Context,
        screenshot: Option<PathBuf>,
        preset: Option<usize>,
        zoom: Option<f32>,
        pattern: Option<usize>,
        mpv_src: Option<(String, f64)>,
        headless: bool,
        remote_port: Option<u16>,
    ) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(35, 33, 30);
        visuals.window_fill = Color32::from_rgb(40, 37, 33);
        visuals.window_stroke = egui::Stroke::new(1.0, Color32::from_rgb(138, 126, 106));
        visuals.extreme_bg_color = Color32::from_rgb(18, 17, 15);
        visuals.faint_bg_color = Color32::from_rgb(46, 43, 39);
        visuals.override_text_color = Some(Color32::from_rgb(232, 224, 206));
        visuals.selection.bg_fill = Color32::from_rgb(198, 108, 34);
        visuals.selection.stroke = egui::Stroke::new(1.0, Color32::from_rgb(245, 205, 145));
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(36, 34, 31);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(82, 76, 68));
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(48, 45, 41);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(44, 41, 37);
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(106, 98, 86));
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(76, 60, 44);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(70, 56, 42);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(218, 158, 84));
        visuals.widgets.active.bg_fill = Color32::from_rgb(182, 98, 32);
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(246, 204, 138));
        egui_ctx.set_theme(egui::Theme::Dark);
        egui_ctx.set_visuals_of(egui::Theme::Dark, visuals);
        egui_ctx.all_styles_mut(|style| {
            style.spacing.slider_width = 136.0;
            style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        });

        let user_presets = settings::load_user_presets();
        let app_cfg = settings::load_app_config();

        let (preset_sel, mut s) = if let Some(idx) = preset {
            let idx = idx.min(settings::PRESETS.len() - 1);
            (PresetSel::BuiltIn(idx), settings::preset(idx))
        } else {
            match &app_cfg.default_preset {
                Some(StartupPreset::User(file_name)) => {
                    if let Some((pos, p)) = user_presets.iter().enumerate().find(|(_, p)| p.file_name == *file_name) {
                        (PresetSel::User(pos), p.settings.clone())
                    } else {
                        (PresetSel::BuiltIn(0), settings::preset(0))
                    }
                }
                Some(StartupPreset::BuiltIn(idx)) => {
                    let idx = (*idx).min(settings::PRESETS.len() - 1);
                    (PresetSel::BuiltIn(idx), settings::preset(idx))
                }
                None => (PresetSel::BuiltIn(0), settings::preset(0)),
            }
        };
        if let Some(p) = pattern {
            s.pattern = Pattern::ALL[p.min(Pattern::ALL.len() - 1)];
        }
        // Cabinet bezel visibility & theme are independent of CRT presets (saved in AppConfig).
        s.show_bezel = app_cfg.show_bezel;
        s.bezel_theme = app_cfg
            .bezel_theme
            .unwrap_or_else(|| app_cfg.remote_theme.matching_bezel());

        let mut sim = Sim::new();
        if screenshot.is_some() || headless || !app_cfg.cold_power_on {
            sim.warm = 1.0;
            sim.degauss_t = 10.0;
        } else {
            // Cold CRT power-on: starts dark, fires auto-degauss & HV crackle, and slowly warms up.
            sim.warm = 0.0;
            sim.degauss_t = 0.0;
        }
        if headless {
            s.sound = true;
        }
        let audio = if screenshot.is_some() {
            None
        } else if headless {
            Some(AudioEngine::start_headless())
        } else {
            Some(AudioEngine::start())
        };
        let screenshot_mode = screenshot.is_some();
        let cli_has_media = mpv_src.is_some() || pattern.is_some();
        let show_splash = app_cfg.splash_screen && !screenshot_mode && !headless && !cli_has_media;
        let want_phone_remote =
            (app_cfg.phone_remote_autostart || headless || remote_port.is_some()) && !screenshot_mode;
        let phone_remote_init = if want_phone_remote {
            crate::phone_remote::PhoneRemoteServer::start_on_port(
                egui_ctx.clone(),
                crate::phone_remote::PhoneRemoteSnapshot {
                    theme: app_cfg.remote_theme,
                    ..Default::default()
                },
                remote_port,
            )
            .ok()
        } else {
            None
        };
        let startup_dest_pending =
            !screenshot_mode && !cli_has_media && app_cfg.startup_dest != StartupDestination::DefaultPattern;
        let (badge_http_tx, badge_http_rx) = std::sync::mpsc::channel();
        let mut app = CrtApp {
            s,
            sim,
            hdr_status: HdrStatus::default(),
            hdr_seeded_peak: false,
            hdr_prefer_pq: cfg!(target_os = "linux"),
            gpu_error: None,
            zoom: zoom.unwrap_or(1.0).clamp(1.0, 60.0),
            pan: [0.0, 0.0],
            last_fi: FrameInput::default(),
            image: None,
            image_name: String::new(),
            image_counter: 0,
            clear_burn: false,
            burn_now: preset_sel == PresetSel::BuiltIn(2),
            reset_trails: true,
            preset_sel,
            user_presets,
            app_cfg,
            save_preset_open: false,
            save_preset_focus: false,
            save_as_default: false,
            preset_name_input: String::new(),
            preset_msg: String::new(),
            confirm_delete_idx: None,
            degauss_mag_start: None,
            degauss_pinned_t: None,
            sidebar_open: false,
            sidebar_anim: 0.0,
            handle_anim: 0.0,
            handle_vis: 1.0,
            sidebar_width: 310.0,
            sidebar_resizing: false,
            settings_open: false,
            settings_tab: SettingsTab::Channels,
            settings_rect: None,
            pixel_perfect_req: false,
            last_vis_rect: egui::Rect::NOTHING,
            last_full_h_px: 0.0,
            status_toast: None,
            message: String::new(),
            screenshot,
            frames: 0,
            shot_requested: false,
            last_instant: std::time::Instant::now(),
            fps: 60.0,
            scan_clock: ScanClock::default(),
            player: None,
            web_player: None,
            retro_player: None,
            retro_last_osd_seq: 0,
            retro_last_sync_jolt_seq: 0,
            capture_player: None,
            terminal_player: None,
            terminal_cmd_input: std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string()),
            terminal_error: String::new(),
            bleed_overlay: None,
            osc_ping_seq: 0,
            osc_ping_kind: 0,
            osc_tick_seq: 0,
            osc_tick_kind: 0,
            video_image: None,
            video_raw_composite: None,
            video_frame_no: 0,
            video_name: String::new(),
            video_url: String::new(),
            crop: false,
            seek_drag: None,
            seek_drag_last: 0.0,
            vcr_shuttle_speed: 0.0,
            vcr_rw_last_step: std::time::Instant::now(),
            jellyfin: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                JellyfinManager::new_offline()
            } else {
                JellyfinManager::new()
            },
            plex: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                PlexManager::new_offline()
            } else {
                PlexManager::new()
            },
            folders: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                FoldersManager::new_offline()
            } else {
                FoldersManager::new()
            },
            m3u: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                M3uManager::new_offline()
            } else {
                M3uManager::new()
            },
            music_video: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                MusicVideoState::new_offline()
            } else {
                MusicVideoState::new()
            },
            custom: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                CustomProviderManager::new_offline()
            } else {
                CustomProviderManager::new()
            },
            channels_file: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                ChannelsFileManager::new_offline()
            } else {
                ChannelsFileManager::new()
            },
            retro: if screenshot_mode && !std::env::var_os("VICTR_GUIDE_CONNECT").is_some() {
                RetroManager::new_offline()
            } else {
                RetroManager::new()
            },
            lineup: Vec::new(),
            active_watch: None,
            guide: GuideState::new(),
            osd: TvOsd::new(),
            badge_cache_key: None,
            badge_frame: None,
            badge_version: 0,
            badge_images: std::collections::HashMap::new(),
            badge_http_tx,
            badge_http_rx,
            badge_http_inflight: std::collections::HashSet::new(),
            splash: SplashState::new(show_splash),
            teletext: TeletextRenderer::new(),
            tune_started_at: std::time::Instant::now(),
            last_tune_start_secs: 0.0,
            startup_dest_pending,
            current_channel: None,
            previous_channel: None,
            pending_tune_channel: None,
            pending_tune_key: None,
            pending_surf_delta: None,
            open_guide_on_connect: false,
            notify_guide_synced: false,
            last_ended_item: None,
            last_track_osd_seq: 0,
            muted: false,
            show_api_key: false,
            show_plex_token: false,
            jf_username: String::new(),
            jf_password: String::new(),
            folder_path_input: String::new(),
            m3u_ch_name: String::new(),
            m3u_ch_url: String::new(),
            m3u_ch_group: String::new(),
            m3u_ch_logo: String::new(),
            m3u_ch_is_web: false,
            m3u_pl_url: String::new(),
            music_video_draft: MusicVideoChannelSpec::default(),
            music_video_year_min: "1990".into(),
            music_video_year_max: "1999".into(),
            music_video_bpm_min: "90".into(),
            music_video_bpm_max: "145".into(),
            music_video_consecutive_skips: 0,
            mv_subscribe_url: String::new(),
            mv_curate_id: None,
            offline_cache: crate::offline_cache::OfflineCacheState::new(),
            ambient_sensor: crate::ambient_sensor::AmbientSensor::new(),
            seamless_transition: false,
            seamless_started_at: std::time::Instant::now(),
            seamless_outgoing_frame: None,
            seamless_fade_in_at: None,
            playing_stinger: false,
            pending_after_stinger: None,
            pip_player: None,
            pip_watch: None,
            pip_image: None,
            pip_frame_no: 0,
            pip_last_ended_item: None,
            pip_last_track_osd_seq: 0,
            pip_previous_channel: None,
            pip_consecutive_skips: 0,
            pip_playing_stinger: false,
            pip_pending_after_stinger: None,
            pip_corner: victr_core::badge::BadgeCorner::BottomRight,
            pip_large: false,
            pip_swapped: false,
            pip_audio_mix: 0.0,
            pip_comp_cache: None,
            custom_ep_name: String::new(),
            custom_ep_url: String::new(),
            custom_ep_auth: String::new(),
            custom_msg: String::new(),
            web_profile_msg: String::new(),
            web_profile_err: false,
            web_profile_confirm_wipe: false,
            new_type_name: String::new(),
            channels_file_msg: String::new(),
            smart_catalog: Vec::new(),
            smart_shuffle_seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(1),
            retro_selected_core: String::new(),
            capture_windows: Vec::new(),
            capture_monitors: Vec::new(),
            capture_v4l2: Vec::new(),
            capture_custom_query: String::new(),
            panel_season_filter: None,
            audio,
            inbox: if screenshot_mode || headless || settings::active_profile().is_some() {
                None
            } else {
                Some(crate::link::listen(egui_ctx.clone()))
            },
            use_my_mpv: true,
            link_msg: String::new(),
            about_msg: String::new(),
            welcome_open: false,
            welcome_rect: None,
            remote_open: false,
            remote_rect: None,
            remote_ir_flash_at: None,
            phone_remote: phone_remote_init,
            phone_remote_err: String::new(),
            phone_qr_open: false,
            phone_qr_rect: None,
            sys_check: crate::sys_check::SystemCheck::default(),
            sys_check_msg: String::new(),
            updater: UpdateManager::new(),
            mpv_bootstrap: MpvBootstrap::new(),
            pending_video_retry: None,
            ch_mgr: ChannelManagerUi::default(),
            ui_gamepad: retro::LinuxGamepad::new(String::new()),
            gp_prev_mask: 0,
            gp_repeat_dir: 0,
            gp_repeat_next: std::time::Instant::now(),
            gp_chord_fired: false,
            last_gamepad_activity: None,
            idle_inhibitor: IdleInhibitor::new(),
            tv_hovered: false,
            fullscreen: false,
            pending_fullscreen: None,
            floating_tv: false,
            pending_floating: None,
            pending_always_on_top: None,
            pending_drag_window: false,
            float_bar_rect: None,
            pending_close: false,
            quitting_since: None,
            shutdown_flushes: Vec::new(),
            fs_since: std::time::Instant::now(),
            last_pointer_move: std::time::Instant::now(),
            headless,
            recorder: None,
            rec_status: String::new(),
            video_out: None,
            video_out_stage: victr_core::gpu::CaptureStage::FullCrt,
            video_out_fps_override: None,
            vcam_devices: crate::recorder::list_v4l2_outputs(),
            vcam_dev_input: "/dev/video10".into(),
            stream_out_url: "udp://127.0.0.1:1234?pkt_size=1316".into(),
            video_out_status: String::new(),
            director: None,
            director_playing: false,
            director_script_path: None,
            director_chyron: None,
            osc_server: None,
            osc_port_input: "9000".into(),
            osc_status: String::new(),
        };
        app.sys_check = crate::sys_check::SystemCheck::run(app.retro.cores.len());
        updater::cleanup_old_exe();
        if !screenshot_mode {
            app.updater.check_now(true);
            if !crate::mpv::has_libmpv() && mpv_bootstrap::supports_auto_install() {
                app.mpv_bootstrap.start_install(true);
                app.status_toast = Some((
                    "Installing video engine (libmpv) in background…".into(),
                    std::time::Instant::now(),
                ));
            }
        }
        if !app.retro.cfg.gamepad_device.is_empty() {
            app.ui_gamepad.set_selected(app.retro.cfg.gamepad_device.clone());
        }
        // First-run onboarding: on a completely fresh install with no configured sources yet,
        // auto-seed the curated free starter pack so flipping channels works within seconds,
        // and present the friendly Welcome & Setup overlay once.
        let has_any_source = app.channels_file.file_exists
            || !app.folders.cfg.roots.is_empty()
            || !app.jellyfin.cfg.server_url.trim().is_empty()
            || !app.plex.cfg.server_url.trim().is_empty()
            || app.m3u.cfg.has_enabled_sources()
            || app.custom.has_enabled_sources()
            || !app.retro.cfg.rom_dirs.is_empty();
        if !screenshot_mode && !cli_has_media && !app.app_cfg.welcome_dismissed && !has_any_source {
            let _ = app.channels_file.install_starter_pack();
            app.welcome_open = true;
        }
        // Seed audio parameters immediately so cold power-on crackle & degauss play from frame 0.
        app.rebuild_lineup();
        app.update_audio();
        if let Some((src, start)) = mpv_src {
            app.start_video_at(src, start);
        }
        app
    }

    pub fn set_hdr_status(&mut self, status: HdrStatus) {
        if !self.hdr_seeded_peak {
            let os_confirmed_hdr = status.reported_peak_nits.is_some_and(|p| p > 350.0)
                || status.reported_edr_headroom.is_some_and(|h| h > 1.15);
            // Respect explicit HDR preference stored inside a user's default startup profile.
            if matches!(self.preset_sel, PresetSel::BuiltIn(_)) {
                if os_confirmed_hdr && status.supported {
                    self.s.hdr_mode = true;
                }
                if let Some(peak) = status.reported_peak_nits {
                    self.s.hdr_peak_nits = peak.clamp(300.0, 2000.0);
                    self.hdr_seeded_peak = true;
                }
                if let Some(sdr) = status.reported_sdr_nits {
                    self.s.hdr_ui_nits = sdr.clamp(80.0, 400.0);
                }
            } else {
                self.hdr_seeded_peak = true;
            }
        }
        self.hdr_status = status;
    }

    pub fn start_terminal(&mut self, command: Option<&str>, apply_vt_preset: bool) {
        self.stop_vcr_shuttle_silent();
        self.player = None;
        self.web_player = None;
        self.retro_player = None;
        self.capture_player = None;
        self.terminal_player = None;
        self.video_image = None;
        self.video_raw_composite = None;
        self.video_frame_no = 0;
        self.current_channel = None;
        self.guide.active = false;
        self.settings_open = false;
        self.welcome_open = false;
        let _ = self.splash.skip();
        self.startup_dest_pending = false;

        if apply_vt_preset {
            self.apply_preset(PresetSel::BuiltIn(settings::PRESET_TERMINAL));
            self.s.show_bezel = true;
            self.s.bezel_theme = BezelTheme::VtRi200;
        }
        let osc_port = if self.osc_server.is_some() {
            self.osc_port_input.trim().parse::<u16>().ok()
        } else {
            None
        };
        match TerminalPlayer::start(command, osc_port) {
            Ok(tp) => {
                let lbl = tp.command_label.clone();
                self.video_name = format!("VT100 · {lbl}");
                self.video_url = format!("pty://{lbl}");
                self.s.pattern = Pattern::Video;
                self.reset_trails = true;
                self.terminal_error.clear();
                self.terminal_player = Some(tp);
                self.osd.show_action("CRT TERMINAL");
            }
            Err(e) => {
                self.terminal_error = e;
                self.osd.show_action("TERMINAL ERROR");
            }
        }
    }

    pub fn start_osc_server(&mut self, port: u16) {
        self.osc_port_input = port.to_string();
        match crate::osc::OscServer::start(port) {
            Ok(srv) => {
                self.osc_status = format!("Listening for OSC on UDP 0.0.0.0:{port}");
                self.osc_server = Some(srv);
                self.osd.show_action(&format!("OSC UDP :{port}"));
            }
            Err(e) => {
                self.osc_status = e;
            }
        }
    }

    pub fn stop_osc_server(&mut self) {
        self.osc_server = None;
        self.osc_status = "OSC listener stopped.".into();
    }

    pub fn load_director_script(&mut self, path: &std::path::Path) {
        match crate::director::ShowScript::load_file(path) {
            Ok(script) => {
                if let Some(ref preset_name) = script.preset {
                    if let Some(sel) = self.find_preset_by_name(preset_name) {
                        self.apply_preset(sel);
                    } else if let Some(ps) = crate::director::resolve_preset_by_name(preset_name) {
                        self.s = ps;
                    }
                }
                if let Some(ref src) = script.source {
                    let base = path.parent().unwrap_or_else(|| std::path::Path::new("."));
                    self.apply_director_source(src, base);
                }
                let label = if script.name.is_empty() {
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("script").to_string()
                } else {
                    script.name.clone()
                };
                self.director = Some(crate::director::DirectorRuntime::new(script));
                self.director_playing = true;
                self.director_script_path = Some(path.to_path_buf());
                self.osd.show_action(&format!("CUE: {label}"));
            }
            Err(e) => {
                self.rec_status = e;
            }
        }
    }

    fn apply_director_source(&mut self, src: &crate::director::ShowSource, base_dir: &std::path::Path) {
        let resolve = |raw: &str| {
            let p = PathBuf::from(raw);
            if p.is_absolute() { p } else { base_dir.join(p) }
        };
        match src {
            crate::director::ShowSource::Video { video, start } => {
                let p = resolve(video);
                self.start_video_at(p.to_string_lossy().to_string(), *start);
            }
            crate::director::ShowSource::Image { image } => {
                let p = resolve(image);
                if let Ok(img) = image::open(&p) {
                    let rgba = img.to_rgba8();
                    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
                    self.image_counter += 1;
                    self.image = Some((self.image_counter, Arc::new((w, h, rgba.into_raw()))));
                    self.image_name = p.file_name().and_then(|n| n.to_str()).unwrap_or("image").to_string();
                    self.s.pattern = Pattern::Image;
                }
            }
            crate::director::ShowSource::Nes { nes } => {
                let p = resolve(nes);
                let url = format!("retro://{}?core={}", p.to_string_lossy(), crate::nes::BARE_METAL_NES_CORE_NAME);
                self.start_video_at(url, 0.0);
            }
            crate::director::ShowSource::Pattern { pattern } => {
                if let Some(pat) = crate::director::parse_pattern_name(pattern) {
                    self.player = None;
                    self.web_player = None;
                    self.retro_player = None;
                    self.capture_player = None;
                    self.terminal_player = None;
                    self.video_raw_composite = None;
                    self.s.pattern = pat;
                }
            }
        }
    }

    fn apply_director_action(&mut self, act: crate::director::DirectorAction) {
        use crate::director::DirectorAction;
        match act {
            DirectorAction::PowerOn => {
                self.sim.set_power(true);
                self.sync_player_volumes();
            }
            DirectorAction::PowerOff => {
                self.sim.set_power(false);
                self.sync_player_volumes();
            }
            DirectorAction::PowerOffInstant => {
                self.sim.power_on = false;
                self.sim.warm = 0.0;
                self.sim.off_t = 10.0;
                self.sync_player_volumes();
            }
            DirectorAction::PowerToggle => {
                self.sim.set_power(!self.sim.power_on);
                self.sync_player_volumes();
            }
            DirectorAction::Degauss => self.sim.degauss(),
            DirectorAction::Whack => {
                self.sim.whack();
            }
            DirectorAction::ChannelSwitch => self.sim.switch_channel(),
            DirectorAction::Preset(name) => {
                if let Some(sel) = self.find_preset_by_name(&name) {
                    self.apply_preset(sel);
                } else if let Some(ps) = crate::director::resolve_preset_by_name(&name) {
                    let keep_pat = self.s.pattern;
                    self.s = ps;
                    if self.player.is_some() || self.retro_player.is_some() || self.web_player.is_some() {
                        self.s.pattern = Pattern::Video;
                    } else if self.image.is_some() && keep_pat == Pattern::Image {
                        self.s.pattern = Pattern::Image;
                    }
                    self.reset_trails = true;
                }
            }
            DirectorAction::OsdChannel { ch, callsign, sub } => {
                self.osd.show_channel(ch, &callsign, &sub, self.s.mono);
            }
            DirectorAction::OsdAction(text) => {
                self.osd.show_action(&text);
            }
            DirectorAction::Chyron { artist, title, sub, duration } => {
                self.director_chyron = Some(crate::director::ActiveChyron {
                    artist,
                    title,
                    sub,
                    elapsed: 0.0,
                    duration,
                });
            }
            DirectorAction::Bleed { source, duration, strength } => {
                self.bleed_overlay = Some(crate::bleed::BleedOverlay::from_source(&source, duration, strength));
                // Trigger a real CRT horizontal sync jolt + audio static pop so the bleed tears through!
                self.sim.whack();
            }
            DirectorAction::Ping(kind) => {
                self.osc_ping_seq = self.osc_ping_seq.wrapping_add(1);
                self.osc_ping_kind = kind;
            }
            DirectorAction::Tick(kind) => {
                self.osc_tick_seq = self.osc_tick_seq.wrapping_add(1);
                self.osc_tick_kind = kind;
            }
            DirectorAction::Source(src) => {
                let base = self
                    .director_script_path
                    .as_deref()
                    .and_then(|p| p.parent())
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .to_path_buf();
                self.apply_director_source(&src, &base);
            }
            DirectorAction::NesReset => {
                if let Some(rp) = &self.retro_player {
                    rp.reset();
                }
            }
            DirectorAction::NesPower => {
                if let Some(rp) = &self.retro_player {
                    rp.power_toggle();
                }
            }
            DirectorAction::NesPullCart => {
                if let Some(rp) = &self.retro_player {
                    rp.pull_cart_toggle();
                }
            }
            DirectorAction::NesTiltCart => {
                if let Some(rp) = &self.retro_player {
                    rp.tilt_cart();
                }
            }
            DirectorAction::NesPad(mask) => {
                if let Some(rp) = &self.retro_player {
                    let mut rm = 0u32;
                    if (mask & crate::nes::cpu::NES_BTN_A) != 0 { rm |= retro::BTN_A; }
                    if (mask & crate::nes::cpu::NES_BTN_B) != 0 { rm |= retro::BTN_B; }
                    if (mask & crate::nes::cpu::NES_BTN_SELECT) != 0 { rm |= retro::BTN_SELECT; }
                    if (mask & crate::nes::cpu::NES_BTN_START) != 0 { rm |= retro::BTN_START; }
                    if (mask & crate::nes::cpu::NES_BTN_UP) != 0 { rm |= retro::BTN_UP; }
                    if (mask & crate::nes::cpu::NES_BTN_DOWN) != 0 { rm |= retro::BTN_DOWN; }
                    if (mask & crate::nes::cpu::NES_BTN_LEFT) != 0 { rm |= retro::BTN_LEFT; }
                    if (mask & crate::nes::cpu::NES_BTN_RIGHT) != 0 { rm |= retro::BTN_RIGHT; }
                    rp.key_mask.store(rm, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    }

    pub fn toggle_recording(&mut self) {
        if let Some(rec) = self.recorder.take() {
            if self.s.rolling_scan {
                self.reset_trails = true;
            }
            match rec.stop(self.audio.as_ref()) {
                Ok(path) => {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("video.mp4");
                    self.rec_status = format!("Saved recording -> {}", path.display());
                    self.osd.show_action(&format!("SAVED {name}"));
                    self.status_toast = Some((self.rec_status.clone(), std::time::Instant::now()));
                }
                Err(e) => {
                    self.rec_status = format!("Recording error: {e}");
                    self.osd.show_action("REC ERROR");
                }
            }
            return;
        }
        let (w, h) = victr_core::gpu::compute_live_capture_dims(
            self.hdr_status.crt_window_px[0].max(640),
            self.hdr_status.crt_window_px[1].max(480),
            1080,
        );
        let fps = self.scan_clock.monitor_hz.unwrap_or(60.0).round().clamp(30.0, 60.0) as u32;
        let out_path = crate::recorder::default_recording_path();
        match crate::recorder::LiveRecorder::start(out_path.clone(), w, h, fps, self.audio.as_ref()) {
            Ok(rec) => {
                let beam_note = if self.s.rolling_scan {
                    self.reset_trails = true;
                    " (rolling beam paused for clean capture)"
                } else {
                    ""
                };
                self.rec_status = format!(
                    "Recording {}x{} @ {}fps{beam_note} -> {}",
                    rec.width,
                    rec.height,
                    rec.fps,
                    out_path.display()
                );
                self.recorder = Some(rec);
                self.osd.show_action("REC STARTED");
            }
            Err(e) => {
                self.rec_status = e;
                self.osd.show_action("REC FAILED");
            }
        }
    }

    pub fn set_video_out_stage(&mut self, stage: victr_core::gpu::CaptureStage) {
        self.video_out_stage = stage;
    }

    pub fn set_video_out_fps(&mut self, fps: Option<u32>) {
        self.video_out_fps_override = fps.map(|f| f.clamp(15, 60));
    }

    pub fn set_startup_channel(&mut self, ch: u16) {
        self.app_cfg.startup_dest = StartupDestination::Channel;
        self.app_cfg.startup_channel = ch.max(1);
        self.startup_dest_pending = true;
    }

    pub fn phone_remote_url(&self) -> Option<&str> {
        self.phone_remote.as_ref().map(|s| s.url.as_str())
    }

    pub fn video_out_status_text(&self) -> &str {
        &self.video_out_status
    }

    pub fn start_video_out(&mut self, kind: crate::recorder::VideoOutKind) {
        self.video_out = None;
        let stage = self.video_out_stage;
        let (w, h) = stage.capture_dims(
            self.hdr_status.crt_window_px[0].max(640),
            self.hdr_status.crt_window_px[1].max(480),
            1080,
        );
        let fps = self
            .video_out_fps_override
            .unwrap_or_else(|| self.scan_clock.monitor_hz.unwrap_or(60.0).round().clamp(30.0, 60.0) as u32);
        let lbl = kind.label();
        match crate::recorder::LiveVideoOut::start(kind, stage, w, h, fps, self.audio.as_ref()) {
            Ok(out) => {
                if self.s.rolling_scan && !stage.is_real_crt() {
                    self.reset_trails = true;
                }
                let aud = if out.has_audio { " + audio" } else { "" };
                self.video_out_status = format!(
                    "Live out active -> {lbl} ({}x{} @ {}fps{aud}, {})",
                    out.width,
                    out.height,
                    out.fps,
                    out.stage.label()
                );
                self.video_out = Some(out);
                self.osd.show_action("VIDEO OUT LIVE");
            }
            Err(e) => {
                self.video_out_status = e;
                self.osd.show_action("VIDEO OUT FAILED");
            }
        }
    }

    pub fn stop_video_out(&mut self) {
        self.video_out = None;
        if self.s.rolling_scan {
            self.reset_trails = true;
        }
        self.video_out_status = "Live video output stopped.".into();
        self.osd.show_action("VIDEO OUT OFF");
    }

    pub fn push_recorded_frame(&mut self, w: u32, h: u32, rgba: Vec<u8>) {
        let frame = Arc::new(rgba);
        match (&mut self.recorder, &mut self.video_out) {
            (Some(rec), Some(vout)) => {
                vout.push_frame(w, h, frame.clone());
                rec.push_frame(w, h, frame);
            }
            (Some(rec), None) => rec.push_frame(w, h, frame),
            (None, Some(vout)) => vout.push_frame(w, h, frame),
            (None, None) => {}
        }
    }

    fn show_control_controls(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Video Recorder & Stage Show Control (Cues / OSC)").strong())
            .id_salt("sec_show_control")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Record clean, UI-free CRT video + analog TV audio to H.264 .mp4, preview stage-lighting cue sheets, or accept live UDP OSC messages from Chataigne / ossia score / QLab / Ableton / DMX rigs.")
                        .small()
                        .weak(),
                );
                ui.add_space(4.0);
                // Live Video Recorder
                ui.horizontal_wrapped(|ui| {
                    let is_rec = self.recorder.is_some();
                    let rec_txt = if let Some(ref rec) = self.recorder {
                        let secs = rec.started_at.elapsed().as_secs();
                        RichText::new(format!("■ Stop REC ({}:{:02})", secs / 60, secs % 60))
                            .color(Color32::from_rgb(255, 110, 100))
                            .strong()
                    } else {
                        RichText::new("● Record CRT Video (Ctrl+R)")
                            .color(Color32::from_rgb(245, 130, 120))
                            .strong()
                    };
                    if ui
                        .button(rec_txt)
                        .on_hover_text("Capture clean CRT-only output + TV audio to ~/Videos/victr_*.mp4")
                        .clicked()
                    {
                        self.toggle_recording();
                    }
                    if is_rec {
                        if let Some(ref rec) = self.recorder {
                            ui.label(
                                RichText::new(format!("{}x{} · {} frames", rec.width, rec.height, rec.frames_written))
                                    .small()
                                    .monospace()
                                    .weak(),
                            );
                        }
                    }
                });
                if !self.rec_status.is_empty() {
                    ui.label(RichText::new(&self.rec_status).small().color(Color32::from_rgb(156, 224, 186)));
                }

                ui.add_space(4.0);
                ui.separator();
                // Live Video Output: OBS Virtual Camera (v4l2loopback), OBS Stream & Real CRT TV Out
                ui.label(RichText::new("Live Video Output (OBS / Virtual Camera / Real CRT)").strong().small());
                let prev_stage = self.video_out_stage;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Output Mode:").small());
                    egui::ComboBox::from_id_salt("video_out_stage_combo")
                        .selected_text(self.video_out_stage.label())
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for st in victr_core::gpu::CaptureStage::ALL {
                                ui.selectable_value(&mut self.video_out_stage, st, st.label());
                            }
                        })
                        .response
                        .on_hover_text(
                            "Full CRT: full tube + scanlines for OBS. Real CRT RF/VHS Signal: 640×480 with RF snow, tracking, interference, sync jitter & TV OSD, bypassing scanlines/mask/bezel. Real CRT Clean: pure 640×480 + TV OSD.",
                        );
                });
                if self.video_out_stage != prev_stage {
                    if let Some(kind) = self.video_out.as_ref().map(|v| v.kind.clone()) {
                        self.start_video_out(kind);
                    }
                }
                let active_vcam = self
                    .video_out
                    .as_ref()
                    .is_some_and(|v| matches!(v.kind, crate::recorder::VideoOutKind::VirtualCam(_)));
                let active_stream = self
                    .video_out
                    .as_ref()
                    .is_some_and(|v| matches!(v.kind, crate::recorder::VideoOutKind::NetworkStream(_)));

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Virtual Cam:").small());
                    egui::ComboBox::from_id_salt("vcam_dev_combo")
                        .selected_text(&self.vcam_dev_input)
                        .width(145.0)
                        .show_ui(ui, |ui| {
                            for (dev, name) in &self.vcam_devices {
                                ui.selectable_value(&mut self.vcam_dev_input, dev.clone(), format!("{dev} · {name}"));
                            }
                            ui.selectable_value(&mut self.vcam_dev_input, "/dev/video10".into(), "/dev/video10 (custom)");
                        });
                    ui.add(egui::TextEdit::singleline(&mut self.vcam_dev_input).desired_width(96.0));
                    if ui.small_button("↻").on_hover_text("Rescan /dev/video* devices").clicked() {
                        self.vcam_devices = crate::recorder::list_v4l2_outputs();
                    }
                    if active_vcam {
                        if ui
                            .small_button(RichText::new("■ Stop Cam").color(Color32::from_rgb(255, 110, 100)).strong())
                            .clicked()
                        {
                            self.stop_video_out();
                        }
                    } else if ui
                        .small_button("Start Virtual Cam")
                        .on_hover_text("Feed clean CRT output into a v4l2loopback device for OBS / Discord / Zoom")
                        .clicked()
                    {
                        let dev = self.vcam_dev_input.trim().to_string();
                        self.start_video_out(crate::recorder::VideoOutKind::VirtualCam(dev));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("OBS Stream:").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.stream_out_url)
                            .hint_text("udp://127.0.0.1:1234?pkt_size=1316")
                            .desired_width(220.0),
                    );
                    if active_stream {
                        if ui
                            .small_button(RichText::new("■ Stop Stream").color(Color32::from_rgb(255, 110, 100)).strong())
                            .clicked()
                        {
                            self.stop_video_out();
                        }
                    } else if ui
                        .small_button("Start OBS Stream")
                        .on_hover_text("Stream low-latency H.264 MPEG-TS (or RTMP/SRT) straight to an OBS Media Source")
                        .clicked()
                    {
                        let url = self.stream_out_url.trim().to_string();
                        self.start_video_out(crate::recorder::VideoOutKind::NetworkStream(url));
                    }
                });
                if let Some(ref vout) = self.video_out {
                    let err = vout.error_text();
                    if !err.is_empty() {
                        ui.label(RichText::new(format!("Output error: {err}")).small().color(Color32::from_rgb(248, 122, 108)));
                    } else {
                        let aud = if vout.has_audio { " + audio" } else { "" };
                        ui.label(
                            RichText::new(format!(
                                "● LIVE {} · {}x{}{aud} · {} frames",
                                vout.kind.label(),
                                vout.width,
                                vout.height,
                                vout.frames_sent
                            ))
                            .small()
                            .monospace()
                            .color(Color32::from_rgb(124, 242, 166)),
                        );
                    }
                } else if !self.video_out_status.is_empty() {
                    ui.label(RichText::new(&self.video_out_status).small().weak());
                }
                ui.label(
                    RichText::new("Low-latency mpv: mpv --no-config --profile=low-latency --cache=no --demuxer-readahead-secs=0 --demuxer-thread=no --hwdec=no --vd-lavc-threads=1 --audio-buffer=0.05 --demuxer-lavf-probesize=200000 --demuxer-lavf-analyzeduration=0.3 'udp://@:1234?fifo_size=1024&overrun_nonfatal=1'")
                        .small()
                        .monospace()
                        .weak(),
                );

                ui.add_space(4.0);
                ui.separator();
                // Stage Cue Sheet Controls
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .small_button("Load Cue Sheet…")
                        .on_hover_text("Load and play a JSON stage cue sheet live on the CRT")
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Cue Sheet JSON", &["json"])
                            .pick_file()
                        {
                            self.load_director_script(&p);
                        }
                    }
                    if ui
                        .small_button("Save Sample Cue Sheet…")
                        .on_hover_text("Write a ready-to-edit example stage cue sheet demonstrating timecode, beats, fades, LFO FX, chyrons, and multi-fixture OSC paths")
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name("victr_show.cue.json")
                            .add_filter("Cue Sheet JSON", &["json"])
                            .save_file()
                        {
                            match std::fs::write(&p, crate::director::sample_cue_sheet_json()) {
                                Ok(()) => self.rec_status = format!("Saved sample cue sheet -> {}", p.display()),
                                Err(e) => self.rec_status = format!("Couldn't save sample: {e}"),
                            }
                        }
                    }
                    if self.director.is_some() {
                        if ui.small_button(if self.director_playing { "Pause Show" } else { "Play Show" }).clicked() {
                            self.director_playing = !self.director_playing;
                        }
                        if ui.small_button("Restart").clicked() {
                            if let Some(p) = self.director_script_path.clone() {
                                self.load_director_script(&p);
                            }
                        }
                        if ui.small_button("Stop").clicked() {
                            self.director = None;
                            self.director_playing = false;
                        }
                    }
                });
                if let Some(ref d) = self.director {
                    let cue_lbl = if d.active_cue_name.is_empty() { "—" } else { &d.active_cue_name };
                    ui.label(
                        RichText::new(format!("Show t={:.2}s · Active cue: {cue_lbl}", d.time_s))
                            .small()
                            .monospace()
                            .color(Color32::from_rgb(232, 186, 102)),
                    );
                }
                ui.label(
                    RichText::new("Offline headless render CLI:  victr --render show.cue.json -o out.mp4")
                        .small()
                        .monospace()
                        .weak(),
                );

                ui.add_space(4.0);
                ui.separator();
                // Live UDP OSC Receiver
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Live OSC UDP Port:").small());
                    ui.add(egui::TextEdit::singleline(&mut self.osc_port_input).desired_width(56.0));
                    if self.osc_server.is_some() {
                        if ui.small_button("Stop OSC").clicked() {
                            self.stop_osc_server();
                        }
                    } else if ui.small_button("Start OSC").clicked() {
                        let port = self.osc_port_input.trim().parse::<u16>().unwrap_or(9000);
                        self.start_osc_server(port);
                    }
                });
                if !self.osc_status.is_empty() {
                    ui.label(RichText::new(&self.osc_status).small().weak());
                }
                if let Some(ref srv) = self.osc_server {
                    if !srv.last_received.is_empty() {
                        ui.label(
                            RichText::new(format!("Last OSC: {}", srv.last_received))
                                .small()
                                .monospace()
                                .color(Color32::from_rgb(112, 236, 184)),
                        );
                    }
                }
            });
    }

    pub fn sync_gpu_telemetry(&mut self, active_quality: QualityMode, internal_px: [u32; 2], window_px: [u32; 2]) {
        self.hdr_status.active_quality = active_quality;
        self.hdr_status.crt_internal_px = internal_px;
        self.hdr_status.crt_window_px = window_px;
    }

    pub fn prefer_pq(&self) -> bool {
        self.hdr_prefer_pq
    }

    pub fn want_hdr(&self) -> bool {
        self.s.hdr_mode
    }

    pub fn fps(&self) -> f32 {
        self.fps
    }

    pub fn set_monitor_hz(&mut self, hz: Option<f32>) {
        self.scan_clock.set_monitor_hz(hz);
    }

    /// Fullscreen = only the TV: the window fills the screen and the settings are hidden.
    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        if on && self.floating_tv {
            self.set_floating_tv(false);
        }
        self.fullscreen = on;
        if on {
            // Start fullscreen cleanly tucked closed; handle remains accessible on the right edge.
            self.sidebar_open = false;
        }
        self.fs_since = std::time::Instant::now();
        self.last_pointer_move = std::time::Instant::now();
        self.reset_trails = true;
        self.pending_fullscreen = Some(on);
    }

    /// Floating TV mode: borderless transparent window showing only the CRT TV over your desktop.
    pub fn set_floating_tv(&mut self, on: bool) {
        if on == self.floating_tv {
            return;
        }
        if on && self.fullscreen {
            self.set_fullscreen(false);
        }
        self.floating_tv = on;
        if on {
            self.sidebar_open = false;
            self.settings_open = false;
        }
        self.last_pointer_move = std::time::Instant::now();
        self.reset_trails = true;
        self.pending_floating = Some(on);
        self.pending_always_on_top = Some(on && self.app_cfg.floating_always_on_top);
    }

    pub fn wants_start_fullscreen(&self) -> bool {
        self.app_cfg.start_fullscreen
    }

    /// Starts in fullscreen (the --fullscreen option or Start in fullscreen preference).
    pub fn start_fullscreen(&mut self, real_window: bool) {
        if real_window {
            self.set_fullscreen(true);
        } else {
            self.fullscreen = true;
            self.fs_since = std::time::Instant::now();
        }
    }

    pub fn sync_window_fullscreen(&mut self, is_fullscreen: bool) {
        if self.fullscreen
            && self.screenshot.is_none()
            && self.fs_since.elapsed().as_secs_f32() > 1.0
            && !is_fullscreen
        {
            self.fullscreen = false;
        }
    }

    pub fn set_sidebar_locked(&mut self, open: bool) {
        self.sidebar_open = open;
        self.sidebar_anim = if open { 1.0 } else { 0.0 };
        self.handle_anim = if open { 1.0 } else { 0.0 };
        self.handle_vis = if open { 1.0 } else { 0.0 };
        self.reset_trails = true;
    }

    pub fn request_pixel_perfect(&mut self) {
        self.pixel_perfect_req = true;
    }

    pub fn request_open_guide(&mut self) {
        self.open_guide_on_connect = true;
    }

    /// Pins the degauss clock to a specific timestamp (used by `--degauss` for captures).
    pub fn set_degauss_time(&mut self, t: f32) {
        self.sim.degauss();
        self.sim.degauss_t = t;
        self.degauss_pinned_t = Some(t);
    }

    fn current_preset_label(&self) -> String {
        match self.preset_sel {
            PresetSel::BuiltIn(i) => settings::PRESETS.get(i).copied().unwrap_or("Custom").to_string(),
            PresetSel::User(i) => self.user_presets.get(i).map(|p| p.name.clone()).unwrap_or_else(|| "Custom".into()),
        }
    }

    fn find_preset_by_name(&self, name: &str) -> Option<PresetSel> {
        let q = name.trim();
        if q.is_empty() {
            return None;
        }
        if let Some(pos) = self
            .user_presets
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(q) || p.file_name.eq_ignore_ascii_case(q))
        {
            return Some(PresetSel::User(pos));
        }
        if let Some(pos) = settings::PRESETS.iter().position(|n| n.eq_ignore_ascii_case(q)) {
            return Some(PresetSel::BuiltIn(pos));
        }
        None
    }

    /// Automatically switches to the TV profile mapped for `channel_type` (or `profile_override`),
    /// preserving active video playback, physical TV size/geometry & cabinet bezel, master sound,
    /// A/V sync, and HDR display preferences so switching channels never resizes the TV.
    fn apply_channel_profile(&mut self, channel_type: &str, profile_override: Option<&str>) {
        let Some(profile_name) = self.channels_file.resolve_profile(channel_type, profile_override) else {
            return;
        };
        let Some(sel) = self.find_preset_by_name(&profile_name) else {
            return;
        };
        if sel == self.preset_sel {
            return;
        }
        let saved_sound = self.s.sound;
        let saved_vol = self.s.volume;
        let saved_sync = self.s.audio_sync_ms;
        let saved_hdr = self.s.hdr_mode;
        let saved_pw = self.s.hdr_paper_white;
        let saved_peak = self.s.hdr_peak_nits;
        let saved_ui = self.s.hdr_ui_nits;
        // Preserve physical TV size, geometry & cabinet appearance across channel changes
        let saved_screen_inches = self.s.screen_inches;
        let saved_curv = self.s.curvature;
        let saved_corner = self.s.corner;
        let saved_hsize = self.s.h_size;
        let saved_vsize = self.s.v_size;
        let saved_hpos = self.s.h_pos;
        let saved_vpos = self.s.v_pos;
        let saved_pin = self.s.pincushion;
        let saved_overscan = self.s.overscan;
        let saved_show_bezel = self.s.show_bezel;
        let saved_bezel_theme = self.s.bezel_theme;
        self.apply_preset(sel);
        self.s.sound = saved_sound;
        self.s.volume = saved_vol;
        self.s.audio_sync_ms = saved_sync;
        self.s.hdr_mode = saved_hdr;
        self.s.hdr_paper_white = saved_pw;
        self.s.hdr_peak_nits = saved_peak;
        self.s.hdr_ui_nits = saved_ui;
        self.s.screen_inches = saved_screen_inches;
        self.s.curvature = saved_curv;
        self.s.corner = saved_corner;
        self.s.h_size = saved_hsize;
        self.s.v_size = saved_vsize;
        self.s.h_pos = saved_hpos;
        self.s.v_pos = saved_vpos;
        self.s.pincushion = saved_pin;
        self.s.overscan = saved_overscan;
        self.s.show_bezel = saved_show_bezel;
        self.s.bezel_theme = saved_bezel_theme;
        if let Some(p) = &self.player {
            p.audio_delay(self.s.audio_sync_ms as f64 / 1000.0);
        }
        self.sync_player_volumes();
        self.status_toast = Some((
            format!("TV Profile: {} ({channel_type})", self.current_preset_label()),
            std::time::Instant::now(),
        ));
    }

    fn apply_preset(&mut self, sel: PresetSel) {
        let old = self.s.clone();
        let next = match sel {
            PresetSel::BuiltIn(i) => settings::preset(i),
            PresetSel::User(i) => match self.user_presets.get(i) {
                Some(p) => p.settings.clone(),
                None => return,
            },
        };
        self.preset_sel = sel;
        self.s = next;
        if old.pattern == Pattern::Image || old.pattern == Pattern::Video {
            self.s.pattern = old.pattern;
        }
        // Cabinet bezel & remote theme are divorced from presets (always sourced from AppConfig).
        self.s.show_bezel = self.app_cfg.show_bezel;
        self.s.bezel_theme = self
            .app_cfg
            .bezel_theme
            .unwrap_or_else(|| self.app_cfg.remote_theme.matching_bezel());
        // keep the user's sound, HDR, and chaos novelty preferences when switching built-in presets
        if matches!(sel, PresetSel::BuiltIn(_)) {
            self.s.sound = old.sound;
            self.s.volume = old.volume;
            self.s.tv_speaker = old.tv_speaker;
            self.s.mono = old.mono;
            self.s.whine = old.whine;
            self.s.test_tone = old.test_tone;
            self.s.audio_sync_ms = old.audio_sync_ms;
            self.s.hdr_mode = old.hdr_mode;
            self.s.hdr_paper_white = old.hdr_paper_white;
            self.s.hdr_peak_nits = old.hdr_peak_nits;
            self.s.hdr_ui_nits = old.hdr_ui_nits;
            self.s.chaos = old.chaos;
            self.s.chaos_rate = old.chaos_rate;
        } else if let Some(p) = &self.player {
            p.volume((self.s.volume * 100.0) as f64);
            p.audio_delay(self.s.audio_sync_ms as f64 / 1000.0);
        }
        self.degauss_mag_start = None;
        self.reset_trails = true;
        if sel == PresetSel::BuiltIn(2) {
            self.burn_now = true;
        }
    }

    fn startup_preset_for(&self, sel: PresetSel) -> Option<StartupPreset> {
        match sel {
            PresetSel::BuiltIn(0) => None,
            PresetSel::BuiltIn(i) => Some(StartupPreset::BuiltIn(i)),
            PresetSel::User(i) => self.user_presets.get(i).map(|p| StartupPreset::User(p.file_name.clone())),
        }
    }

    fn is_startup_default(&self, sel: PresetSel) -> bool {
        match (&self.app_cfg.default_preset, sel) {
            (None, PresetSel::BuiltIn(0)) => true,
            (Some(StartupPreset::BuiltIn(a)), PresetSel::BuiltIn(b)) => *a == b,
            (Some(StartupPreset::User(fname)), PresetSel::User(i)) => {
                self.user_presets.get(i).is_some_and(|p| p.file_name == *fname)
            }
            _ => false,
        }
    }

    fn startup_preset_label(&self) -> String {
        match &self.app_cfg.default_preset {
            None => settings::PRESETS[0].to_string(),
            Some(StartupPreset::BuiltIn(i)) => settings::PRESETS.get(*i).copied().unwrap_or(settings::PRESETS[0]).to_string(),
            Some(StartupPreset::User(fname)) => self
                .user_presets
                .iter()
                .find(|p| p.file_name == *fname)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| settings::PRESETS[0].to_string()),
        }
    }

    fn set_startup_preset(&mut self, target: Option<StartupPreset>) {
        self.app_cfg.default_preset = target;
        match settings::save_app_config(&self.app_cfg) {
            Ok(()) => {
                self.preset_msg = format!("Startup profile set to \"{}\".", self.startup_preset_label());
            }
            Err(e) => {
                self.preset_msg = e;
            }
        }
    }

    fn open_save_preset_dialog(&mut self) {
        self.preset_name_input = match self.preset_sel {
            PresetSel::User(i) => self.user_presets.get(i).map(|p| p.name.clone()).unwrap_or_default(),
            PresetSel::BuiltIn(_) => String::new(),
        };
        self.save_as_default = self.is_startup_default(self.preset_sel);
        self.preset_msg.clear();
        self.save_preset_open = true;
        self.save_preset_focus = true;
    }

    fn save_current_preset(&mut self, raw_name: &str, make_default: bool) -> bool {
        match settings::save_user_preset(raw_name, &self.s) {
            Ok(saved) => {
                self.user_presets = settings::load_user_presets();
                if let Some(pos) = self.user_presets.iter().position(|p| p.file_name == saved.file_name) {
                    self.preset_sel = PresetSel::User(pos);
                }
                if make_default {
                    self.app_cfg.default_preset = Some(StartupPreset::User(saved.file_name.clone()));
                    let _ = settings::save_app_config(&self.app_cfg);
                    self.preset_msg = format!("Saved preset \"{}\" as startup default.", saved.name);
                } else {
                    self.preset_msg = format!("Saved preset \"{}\".", saved.name);
                }
                self.confirm_delete_idx = None;
                true
            }
            Err(e) => {
                self.preset_msg = e;
                false
            }
        }
    }

    fn delete_user_preset_at(&mut self, idx: usize) {
        let Some(target) = self.user_presets.get(idx).cloned() else { return };
        match settings::delete_user_preset(&target.file_name) {
            Ok(()) => {
                self.user_presets = settings::load_user_presets();
                self.preset_sel = match self.preset_sel {
                    PresetSel::User(cur) if cur == idx => PresetSel::BuiltIn(0),
                    PresetSel::User(cur) if cur > idx => PresetSel::User(cur - 1),
                    other => other,
                };
                if self.app_cfg.default_preset == Some(StartupPreset::User(target.file_name.clone())) {
                    self.app_cfg.default_preset = None;
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                self.confirm_delete_idx = None;
                self.preset_msg = format!("Deleted preset \"{}\".", target.name);
            }
            Err(e) => {
                self.preset_msg = e;
            }
        }
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Presets & Startup").strong())
            .default_open(false)
            .show(ui, |ui| {
                // Startup profile selector
                let mut new_startup: Option<Option<StartupPreset>> = None;
                let cur_startup_lbl = self.startup_preset_label();
                ui.horizontal(|ui| {
                    ui.label("Startup profile");
                    egui::ComboBox::from_id_salt("startup_profile")
                        .selected_text(&cur_startup_lbl)
                        .width(178.0)
                        .show_ui(ui, |ui| {
                            for (i, n) in settings::PRESETS.iter().enumerate() {
                                let target = if i == 0 { None } else { Some(StartupPreset::BuiltIn(i)) };
                                let sel = self.app_cfg.default_preset == target;
                                if ui.selectable_label(sel, *n).clicked() {
                                    new_startup = Some(target);
                                }
                            }
                            if !self.user_presets.is_empty() {
                                ui.separator();
                                ui.label(RichText::new("Saved presets").weak().small());
                                for p in &self.user_presets {
                                    let target = Some(StartupPreset::User(p.file_name.clone()));
                                    let sel = self.app_cfg.default_preset == target;
                                    if ui.selectable_label(sel, &p.name).clicked() {
                                        new_startup = Some(target);
                                    }
                                }
                            }
                        });
                    if !self.is_startup_default(self.preset_sel)
                        && ui
                            .small_button("Use current")
                            .on_hover_text("Load the currently active preset whenever ViCTR starts")
                            .clicked()
                    {
                        new_startup = Some(self.startup_preset_for(self.preset_sel));
                    }
                });
                if let Some(target) = new_startup {
                    self.set_startup_preset(target);
                }
                if ui
                    .checkbox(&mut self.app_cfg.cold_power_on, "Cold CRT power-on warm-up")
                    .on_hover_text("Start from a cold picture tube with slow filament fade-in, auto-degauss hum, and high-voltage faceplate crackle.")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut self.app_cfg.splash_screen, "Startup splash screen")
                        .on_hover_text("Boot into RF static, snap to the classic blue screen (\"ViCTR - Virtual CRT Television Receiver\"), then tune into your startup destination.")
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                    if ui
                        .small_button("Replay")
                        .on_hover_text("Preview the startup static -> blue screen splash sequence")
                        .clicked()
                    {
                        self.guide.active = false;
                        self.player = None;
                        self.web_player = None;
                        self.retro_player = None;
                        self.capture_player = None;
                        self.splash = SplashState::new(true);
                        self.startup_dest_pending =
                            self.app_cfg.startup_dest != StartupDestination::DefaultPattern;
                        self.reset_trails = true;
                    }
                });
                if ui
                    .checkbox(&mut self.app_cfg.start_fullscreen, "Start in fullscreen")
                    .on_hover_text("Automatically launch ViCTR in borderless fullscreen (F11 or Esc to exit).")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                if ui
                    .checkbox(&mut self.app_cfg.autoplay_next, "Autoplay next episode")
                    .on_hover_text("Automatically advance to the next episode or program when the current one finishes.")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Audio lang").small())
                        .on_hover_text("Preferred mpv audio language codes (comma-separated, e.g. eng,en). Press A anytime to cycle audio tracks.");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.app_cfg.audio_lang)
                                .hint_text("eng,en")
                                .desired_width(78.0),
                        )
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                    ui.label(RichText::new("Sub lang").small())
                        .on_hover_text("Preferred mpv subtitle language codes (e.g. eng,en). Press S or C anytime to cycle subtitles.");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.app_cfg.sub_lang)
                                .hint_text("eng,en")
                                .desired_width(78.0),
                        )
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                });
                self.render_startup_destination_picker(ui, "startup_dest_modal");
                ui.separator();

                let exists = self
                    .user_presets
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(self.preset_name_input.trim()));
                ui.horizontal(|ui| {
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.preset_name_input)
                            .hint_text("New preset name…")
                            .desired_width(250.0),
                    );
                    let btn_label = if exists { "Overwrite" } else { "Save" };
                    let submit = ui.button(btn_label).clicked()
                        || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    if submit {
                        let name = self.preset_name_input.clone();
                        if self.save_current_preset(&name, false) {
                            self.preset_name_input.clear();
                        }
                    }
                });
                if !self.user_presets.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Saved presets").weak().small());
                    let mut load_idx = None;
                    let mut delete_idx = None;
                    let mut toggle_default_fname: Option<(String, bool)> = None;
                    for i in 0..self.user_presets.len() {
                        let name = self.user_presets[i].name.clone();
                        let fname = self.user_presets[i].file_name.clone();
                        let active = self.preset_sel == PresetSel::User(i);
                        let is_def = self.app_cfg.default_preset == Some(StartupPreset::User(fname.clone()));
                        ui.horizontal(|ui| {
                            if ui.selectable_label(active, &name).clicked() {
                                load_idx = Some(i);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if self.confirm_delete_idx == Some(i) {
                                    if ui.small_button("Cancel").clicked() {
                                        self.confirm_delete_idx = None;
                                    }
                                    if ui
                                        .add(egui::Button::new(RichText::new("Delete").color(Color32::from_rgb(245, 110, 95))).small())
                                        .clicked()
                                    {
                                        delete_idx = Some(i);
                                    }
                                } else {
                                    if ui.small_button("×").on_hover_text("Delete this saved preset").clicked() {
                                        self.confirm_delete_idx = Some(i);
                                    }
                                    let star_txt = if is_def {
                                        RichText::new("★").color(Color32::from_rgb(245, 198, 72))
                                    } else {
                                        RichText::new("☆").weak()
                                    };
                                    let star_tip = if is_def {
                                        "Startup default profile (click to reset to factory default)"
                                    } else {
                                        "Set as default startup profile"
                                    };
                                    if ui.add(egui::Button::new(star_txt).small()).on_hover_text(star_tip).clicked() {
                                        toggle_default_fname = Some((fname, is_def));
                                    }
                                }
                            });
                        });
                    }
                    if let Some(i) = load_idx {
                        self.apply_preset(PresetSel::User(i));
                        self.confirm_delete_idx = None;
                    }
                    if let Some((fname, was_def)) = toggle_default_fname {
                        if was_def {
                            self.set_startup_preset(None);
                        } else {
                            self.set_startup_preset(Some(StartupPreset::User(fname)));
                        }
                    }
                    if let Some(i) = delete_idx {
                        self.delete_user_preset_at(i);
                    }
                } else {
                    ui.label(RichText::new("Save your current tube, signal, and VCR settings to reuse them later.").weak().small());
                }
                if !self.preset_msg.is_empty() {
                    ui.label(RichText::new(&self.preset_msg).small().color(Color32::from_rgb(235, 175, 100)));
                }
                if let Some(dir) = settings::presets_dir() {
                    ui.label(RichText::new(format!("Stored in {}", dir.display())).weak().small());
                }
            });
    }

    fn start_video(&mut self, src: String) {
        self.start_video_at(src, 0.0);
    }

    fn begin_quit(&mut self) {
        // Second Ctrl+Q during power-down collapse exits immediately.
        if self.quitting_since.is_some() {
            self.pending_close = true;
            return;
        }
        self.player = None;
        self.pip_player = None;
        self.pip_image = None;
        self.pip_playing_stinger = false;
        self.pip_pending_after_stinger = None;
        self.pip_comp_cache = None;
        self.web_player = None;
        self.retro_player = None;
        self.capture_player = None;
        self.sidebar_open = false;
        self.save_preset_open = false;
        if let Some(w) = self.active_watch.take() {
            self.flush_local_watch_on_shutdown(w);
        }
        if let Some(w) = self.pip_watch.take() {
            self.flush_local_watch_on_shutdown(w);
        }
        if self.shutdown_flushes.is_empty() {
            if let Some(h) = self.jellyfin.finish_watch_async_joinable() {
                self.shutdown_flushes.push(h);
            }
            if let Some(h) = self.jellyfin.finish_pip_watch_async_joinable() {
                self.shutdown_flushes.push(h);
            }
            if let Some(h) = self.plex.finish_watch_async_joinable() {
                self.shutdown_flushes.push(h);
            }
            if let Some(h) = self.plex.finish_pip_watch_async_joinable() {
                self.shutdown_flushes.push(h);
            }
        }
        if self.sim.power_on {
            self.sim.set_power(false);
            self.quitting_since = Some(std::time::Instant::now());
        } else {
            self.pending_close = true;
        }
    }

    fn has_channels(&self) -> bool {
        self.lineup.len() > 1
    }

    fn any_source_busy(&self) -> bool {
        self.jellyfin.busy || self.plex.busy || self.folders.busy || self.m3u.busy || self.music_video.busy || self.custom.busy
    }

    fn raw_provider_channels(&self) -> Vec<&Channel> {
        let mut out = Vec::with_capacity(
            self.channels_file.channels.len()
                + self.jellyfin.channels.len()
                + self.plex.channels.len()
                + self.folders.channels.len()
                + self.m3u.channels.len()
                + self.music_video.channels.len()
                + self.custom.channels.len()
                + 1,
        );
        out.extend(self.channels_file.channels.iter());
        if let Some(rc) = &self.retro.channel {
            out.push(rc);
        }
        out.extend(self.jellyfin.channels.iter());
        out.extend(self.plex.channels.iter());
        out.extend(self.folders.channels.iter());
        out.extend(self.m3u.channels.iter());
        out.extend(self.music_video.channels.iter());
        out.extend(self.custom.channels.iter());
        out
    }

    /// True when a channel is known to have zero playable episodes/items and should be auto-hidden.
    fn is_empty_channel(ch: &Channel) -> bool {
        match &ch.kind {
            ChannelKind::Series { episodes, loaded_episodes: true, .. } => episodes.is_empty(),
            ChannelKind::Block { mode, items, pending_loads: false, .. } => mode != "smart" && items.is_empty(),
            ChannelKind::MovieGenre { movies, .. } => movies.is_empty(),
            _ => false,
        }
    }

    fn resolve_hidden_rule_label(&self, rule: &channels_file::ChannelOverride) -> String {
        for ch in self.raw_provider_channels() {
            if channels_file::rule_matches_channel(rule, ch) && !ch.name.trim().is_empty() {
                return ch.name.clone();
            }
        }
        if let Some(ref custom_name) = rule.name {
            if !custom_name.trim().is_empty() {
                return custom_name.trim().to_string();
            }
        }
        if !rule.display_name.trim().is_empty() {
            return rule.display_name.trim().to_string();
        }
        rule.match_text.clone()
    }

    fn rebuild_lineup(&mut self) {
        self.badge_images.clear();
        self.badge_cache_key = None;
        let mut raw = Vec::with_capacity(
            self.jellyfin.channels.len()
                + self.plex.channels.len()
                + self.folders.channels.len()
                + self.m3u.channels.len()
                + self.music_video.channels.len()
                + self.custom.channels.len()
                + self.channels_file.channels.len()
                + 1,
        );
        raw.extend(self.channels_file.channels.iter().cloned());
        if let Some(rc) = &self.retro.channel {
            raw.push(rc.clone());
        }
        raw.extend(self.jellyfin.channels.iter().cloned());
        raw.extend(self.plex.channels.iter().cloned());
        raw.extend(self.folders.channels.iter().cloned());
        raw.extend(self.m3u.channels.iter().cloned());
        raw.extend(self.music_video.channels.iter().cloned());
        raw.extend(self.custom.channels.iter().cloned());
        let mut online_provs: Vec<&str> = Vec::new();
        if !self.jellyfin.channels.is_empty() {
            online_provs.push("jellyfin");
        }
        if !self.plex.channels.is_empty() {
            online_provs.push("plex");
        }
        raw.extend(self.offline_cache.build_offline_channels(&online_provs));
        // Build unified cross-provider catalog & evaluate SQL Smart Channels before blocks/overrides.
        let now_unix = chrono::Utc::now().timestamp();
        self.smart_catalog = crate::smart_query::build_catalog(
            &raw,
            &[
                ("jellyfin", &self.jellyfin.recent_episodes),
                ("plex", &self.plex.recent_episodes),
            ],
        );
        let smart_channels = channels_file::build_smart_channels(
            &self.channels_file.cfg,
            &self.smart_catalog,
            now_unix,
            self.smart_shuffle_seed,
        );
        let block_res = channels_file::build_block_channels(&self.channels_file.cfg, &raw);
        if !block_res.hidden_source_keys.is_empty() {
            raw.retain(|c| {
                !block_res
                    .hidden_source_keys
                    .iter()
                    .any(|(p, sk)| c.provider_id == *p && c.source_key == *sk)
            });
        }
        raw.extend(smart_channels);
        raw.extend(block_res.channels);
        for (prov, sid) in block_res.pending_episode_fetches {
            match prov.as_str() {
                "jellyfin" => self.jellyfin.ensure_series_episodes(&sid),
                "plex" => self.plex.ensure_series_episodes(&sid),
                _ => {}
            }
        }
        channels_file::apply_overrides(&mut raw, &self.channels_file.cfg);
        raw.retain(|ch| !Self::is_empty_channel(ch));
        provider::apply_open_watch_state(
            &mut raw,
            &self.channels_file.watch_state,
            &self.app_cfg.favorite_items,
        );
        if raw.is_empty() {
            self.lineup.clear();
            return;
        }
        self.lineup = provider::merge_channel_lineup(raw);
        // Keep active_watch, pip_watch & current_channel synced if channel numbers or types shifted
        if let Some(w) = &mut self.active_watch {
            if let Some(ch) = self
                .lineup
                .iter()
                .find(|c| c.provider_id == w.provider_id && c.source_key == w.source_key)
            {
                w.channel_number = ch.number;
                w.channel_type = ch.effective_type().to_string();
                if self.current_channel.is_some() {
                    self.current_channel = Some(ch.number);
                }
            }
        }
        if let Some(w) = &mut self.pip_watch {
            if let Some(ch) = self
                .lineup
                .iter()
                .find(|c| c.provider_id == w.provider_id && c.source_key == w.source_key)
            {
                w.channel_number = ch.number;
                w.channel_type = ch.effective_type().to_string();
            }
        }
    }

    fn resolve_badge_image_path(raw: &str) -> Option<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest))
        } else {
            None
        };
        let candidate = expanded.unwrap_or_else(|| PathBuf::from(trimmed));
        if candidate.is_absolute() {
            return candidate.is_file().then_some(candidate);
        }
        if let Some(cfg_dir) = channels_file::config_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            let direct = cfg_dir.join(&candidate);
            if direct.is_file() {
                return Some(direct);
            }
            let in_badges = cfg_dir.join("badges").join(&candidate);
            if in_badges.is_file() {
                return Some(in_badges);
            }
        }
        candidate.is_file().then_some(candidate)
    }

    fn load_badge_image(&mut self, spec: &str) -> Option<(usize, usize, Vec<u8>)> {
        let key = spec.trim().to_string();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.badge_images.get(&key) {
            return cached.clone();
        }
        if key.starts_with("http://") || key.starts_with("https://") {
            if self.badge_http_inflight.insert(key.clone()) {
                let tx = self.badge_http_tx.clone();
                let url = key.clone();
                std::thread::spawn(move || {
                    let loaded = ureq::AgentBuilder::new()
                        .timeout(std::time::Duration::from_secs(8))
                        .build()
                        .get(&url)
                        .call()
                        .ok()
                        .and_then(|resp| {
                            let mut bytes = Vec::new();
                            let mut reader = std::io::Read::take(resp.into_reader(), 8 * 1024 * 1024);
                            let _ = std::io::Read::read_to_end(&mut reader, &mut bytes);
                            image::load_from_memory(&bytes).ok()
                        })
                        .map(|img| {
                            let rgba = img.to_rgba8();
                            (rgba.width() as usize, rgba.height() as usize, rgba.into_raw())
                        });
                    let _ = tx.send((url, loaded));
                });
            }
            return None;
        }
        let loaded = Self::resolve_badge_image_path(&key)
            .and_then(|p| image::open(p).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                (rgba.width() as usize, rgba.height() as usize, rgba.into_raw())
            });
        self.badge_images.insert(key, loaded.clone());
        loaded
    }

    fn current_active_badge(&mut self) -> Option<(u64, Arc<Vec<u8>>)> {
        while let Ok((url, img_opt)) = self.badge_http_rx.try_recv() {
            self.badge_http_inflight.remove(&url);
            self.badge_images.insert(url, img_opt);
            self.badge_cache_key = None;
        }
        if (self.playing_stinger && !self.pip_is_big()) || (self.pip_playing_stinger && self.pip_is_big()) {
            return None;
        }
        let big_ch_num = if self.pip_is_big() {
            self.pip_watch.as_ref().map(|w| w.channel_number)
        } else {
            self.current_channel
        };
        let ch_badge = big_ch_num
            .and_then(|n| self.channel_by_number(n))
            .and_then(|ch| ch.badge.clone().map(|b| (b, ch.callsign.clone())));

        // Optional authentic 80s/90s music-video bottom-left lower-third track chyron (intro & outro credits)
        let music_video_chyron = self.big_watch().and_then(|w| {
            if w.provider_id != "music_video" {
                return None;
            }
            let track = self.music_video.chyron_for(&w.source_key, &w.item_id)?;
            let mut a = crate::music_video::chyron_alpha(w.last_pos, w.duration_secs);
            // If the user dropped in mid-video on a 24/7 live music video channel, pop up the
            // lower-third track credits briefly once picture locks in.
            if w.last_pos > 12.0 && w.dwell_secs >= 1.5 && w.dwell_secs <= 8.5 {
                let d = w.dwell_secs;
                let tune_a = if d < 2.1 {
                    (d - 1.5) / 0.6
                } else if d > 7.7 {
                    (8.5 - d) / 0.8
                } else {
                    1.0
                };
                a = a.max(tune_a.clamp(0.0, 1.0));
            }
            let q = (a * 16.0).round() as u8;
            (q > 0).then(|| {
                (
                    track.artist.clone(),
                    track.title.clone(),
                    track.chyron_subline(),
                    q,
                )
            })
        })
        .or_else(|| {
            self.director_chyron.as_ref().and_then(|c| {
                let q = (c.alpha() * 16.0).round() as u8;
                (q > 0).then(|| (c.artist.clone(), c.title.clone(), c.sub.clone(), q))
            })
        });

        if ch_badge.is_none() && music_video_chyron.is_none() {
            return None;
        }

        let (img_data, base_key) = if let Some((ref badge, ref callsign)) = ch_badge {
            let img_ref = badge.image.trim();
            let img_data = if !img_ref.is_empty() {
                self.load_badge_image(img_ref)
            } else {
                None
            };
            let bk = format!("{}|img={}", badge.cache_key(callsign), img_data.is_some() as u8);
            (img_data, bk)
        } else {
            (None, "none".to_string())
        };
        let chyron_key = match &music_video_chyron {
            Some((a, t, sub, q)) => format!("|mv={a}/{t}/{sub}/{q}"),
            None => String::new(),
        };
        let key = format!("{base_key}{chyron_key}");
        if self.badge_cache_key.as_deref() == Some(key.as_str()) {
            return self.badge_frame.clone();
        }
        let mut rgba = if let Some((ref badge, ref callsign)) = ch_badge {
            if let Some((w, h, ref bytes)) = img_data {
                badge::render_image_badge(badge, w, h, bytes)
            } else {
                badge::render_text_badge(badge, callsign)
            }
        } else {
            vec![0u8; badge::BADGE_W * badge::BADGE_H * 4]
        };
        if let Some((ref artist, ref title, ref sub, q)) = music_video_chyron {
            badge::stamp_music_video_chyron(&mut rgba, artist, title, sub, q as f32 / 16.0);
        }
        self.badge_version = self.badge_version.wrapping_add(1).max(1);
        let entry = (self.badge_version, Arc::new(rgba));
        self.badge_frame = Some(entry.clone());
        self.badge_cache_key = Some(key);
        Some(entry)
    }

    fn visible_channels(&self) -> Vec<&Channel> {
        provider::filter_visible_channels(
            &self.lineup,
            self.jellyfin.cfg.favorites_only,
            &self.jellyfin.cfg.filter_text,
        )
    }

    fn guide_visible_channels(&self) -> Vec<&Channel> {
        let base = self.visible_channels();
        self.guide.filter_channels(&base, &self.app_cfg.favorite_channels)
    }

    fn guide_picker_items(&self, ch_num: u16) -> Vec<MediaItem> {
        self.channel_by_number(ch_num)
            .map(|c| {
                self.guide
                    .filter_items(c.items(), &self.app_cfg.favorite_items)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn toggle_favorite_item(&mut self, item_id: &str, title: &str) {
        if item_id.is_empty() {
            return;
        }
        let added = if self.app_cfg.favorite_items.contains(item_id) {
            self.app_cfg.favorite_items.remove(item_id);
            false
        } else {
            self.app_cfg.favorite_items.insert(item_id.to_string());
            true
        };
        let _ = settings::save_app_config(&self.app_cfg);
        self.rebuild_lineup();
        let short: String = title.chars().take(22).collect();
        self.osd.show_action(&format!(
            "{} {}",
            if added { "FAV *" } else { "UNFAV" },
            short.to_ascii_uppercase()
        ));
    }

    fn toggle_favorite_channel(&mut self, ch: &Channel) {
        let key = GuideState::channel_fav_key(ch);
        let added = if self.app_cfg.favorite_channels.contains(&key) {
            self.app_cfg.favorite_channels.remove(&key);
            false
        } else {
            self.app_cfg.favorite_channels.insert(key);
            true
        };
        let _ = settings::save_app_config(&self.app_cfg);
        self.osd.show_action(&format!(
            "{} CH {:02} {}",
            if added { "FAV *" } else { "UNFAV" },
            ch.number,
            ch.callsign
        ));
    }

    fn channel_by_number(&self, number: u16) -> Option<&Channel> {
        self.lineup.iter().find(|c| c.number == number)
    }

    fn ensure_channel_episodes(&mut self, ch: &Channel) {
        if let ChannelKind::Series { series_id, loaded_episodes: false, .. } = &ch.kind {
            match ch.provider_id.as_str() {
                "jellyfin" => self.jellyfin.ensure_series_episodes(series_id),
                "plex" => self.plex.ensure_series_episodes(series_id),
                _ => {}
            }
        }
    }

    fn request_channel_artwork(&mut self, provider_id: &str, art_id: &str) -> Option<ArtworkImage> {
        if art_id.is_empty() {
            return None;
        }
        match provider_id {
            "jellyfin" => self.jellyfin.request_artwork(art_id),
            "plex" => self.plex.request_artwork(art_id),
            "folders" => self.folders.request_artwork(art_id),
            "m3u" => self.m3u.request_artwork(art_id),
            "custom" => self.custom.request_artwork(art_id),
            "channels" => {
                if let Some(img) = self.channels_file.request_artwork(art_id) {
                    return Some(img);
                }
                // Smart & Block channels carry artwork IDs from their origin provider (Jellyfin UUIDs,
                // Plex `/library/...` paths, or local folder image files).
                if art_id.starts_with("/library/") && self.plex.connected {
                    self.plex.request_artwork(art_id)
                } else if !art_id.starts_with("http://")
                    && !art_id.starts_with("https://")
                    && !art_id.contains('/')
                    && !art_id.contains('\\')
                    && self.jellyfin.connected
                {
                    self.jellyfin.request_artwork(art_id)
                } else {
                    self.folders.request_artwork(art_id)
                }
            }
            _ => None,
        }
    }

    fn item_origin_provider(&self, channel_number: u16, item_id: &str) -> String {
        if let Some(ch) = self.channel_by_number(channel_number) {
            if let Some(it) = ch.items().iter().find(|m| m.id == item_id) {
                if !it.origin_provider.is_empty() {
                    return it.origin_provider.clone();
                }
            }
            return ch.provider_id.clone();
        }
        String::new()
    }

    fn set_channel_item_played(&mut self, channel_number: u16, item_id: &str, played: bool) {
        let provider_id = self.item_origin_provider(channel_number, item_id);
        match provider_id.as_str() {
            "jellyfin" => self.jellyfin.set_item_played(item_id, played),
            "plex" => self.plex.set_item_played(item_id, played),
            "folders" => self.folders.set_item_played(item_id, played),
            "custom" => self.custom.set_item_played(item_id, played),
            "channels" => self.channels_file.set_item_played(item_id, played),
            _ => {}
        }
        if let Some(w) = &mut self.active_watch {
            if w.item_id == item_id {
                w.marked_played = played;
            }
        }
        if let Some(w) = &mut self.pip_watch {
            if w.item_id == item_id {
                w.marked_played = played;
            }
        }
        if played {
            self.offline_cache.on_item_marked_watched(item_id);
        }
        self.rebuild_lineup();
    }

    fn enqueue_offline_cache(&mut self, channel_name: &str, channel_provider: &str, item: &MediaItem) -> bool {
        let prov = if !item.origin_provider.is_empty() {
            item.origin_provider.as_str()
        } else {
            channel_provider
        };
        let (download_url, ext, quality) = match prov {
            "jellyfin" => {
                let base = self.jellyfin.cfg.normalized_url();
                let key = self.jellyfin.cfg.api_key.trim().to_string();
                if base.is_empty() || key.is_empty() {
                    return false;
                }
                let q = self.jellyfin.cfg.stream_quality.clone();
                let (u, ext) = crate::jellyfin::build_download_url_for_quality(&base, &key, &item.id, &q);
                (u, ext.to_string(), q)
            }
            "plex" => {
                if item.stream_url.trim().is_empty() {
                    return false;
                }
                (item.stream_url.clone(), "mkv".to_string(), "direct".to_string())
            }
            _ => return false,
        };
        let show_name = if !item.series_name.trim().is_empty() {
            item.series_name.clone()
        } else {
            channel_name.to_string()
        };
        self.offline_cache.enqueue(crate::offline_cache::CacheJob {
            item_id: item.id.clone(),
            provider_id: prov.to_string(),
            channel_name: show_name,
            title: item.title.clone(),
            season: item.season,
            episode: item.episode,
            runtime_secs: item.runtime_secs,
            download_url,
            quality,
            ext,
        })
    }

    fn flush_local_watch_on_shutdown(&mut self, w: ActiveWatch) {
        if w.dwell_secs < 10.0 || w.marked_played {
            return;
        }
        let eff_prov = self.item_origin_provider(w.channel_number, &w.item_id);
        let prov = if eff_prov.is_empty() { w.provider_id.as_str() } else { eff_prov.as_str() };
        match prov {
            "folders" => self.folders.save_resume(&w.item_id, w.last_pos, w.duration_secs),
            "custom" => self.custom.save_resume(&w.item_id, w.last_pos, w.duration_secs),
            "channels" if w.duration_secs > 10.0 => {
                self.channels_file.save_resume(&w.item_id, w.last_pos, w.duration_secs);
            }
            _ => {}
        }
    }

    fn finish_watch_entry(&mut self, w: ActiveWatch, is_pip: bool) {
        let eff_prov = self.item_origin_provider(w.channel_number, &w.item_id);
        let prov = if eff_prov.is_empty() { w.provider_id.as_str() } else { eff_prov.as_str() };
        match prov {
            "jellyfin" => {
                if is_pip {
                    self.jellyfin.finish_pip_watch();
                } else {
                    self.jellyfin.finish_watch();
                }
                self.rebuild_lineup();
            }
            "plex" => {
                if is_pip {
                    self.plex.finish_pip_watch();
                } else {
                    self.plex.finish_watch();
                }
                self.rebuild_lineup();
            }
            "folders" => {
                if w.dwell_secs >= 15.0 && !w.marked_played {
                    self.folders.save_resume(&w.item_id, w.last_pos, w.duration_secs);
                    self.rebuild_lineup();
                }
            }
            "custom" => {
                if w.dwell_secs >= 15.0 && !w.marked_played {
                    self.custom.save_resume(&w.item_id, w.last_pos, w.duration_secs);
                    self.rebuild_lineup();
                }
            }
            "channels" => {
                if w.dwell_secs >= 15.0 && !w.marked_played && w.duration_secs > 10.0 {
                    self.channels_file.save_resume(&w.item_id, w.last_pos, w.duration_secs);
                    self.rebuild_lineup();
                }
            }
            _ => {}
        }
    }

    fn finish_active_watch(&mut self) {
        let Some(w) = self.active_watch.take() else { return };
        self.finish_watch_entry(w, false);
    }

    fn finish_pip_watch(&mut self) {
        let Some(w) = self.pip_watch.take() else { return };
        self.finish_watch_entry(w, true);
    }

    fn refresh_all_sources(&mut self) {
        let mut started = false;
        if self.jellyfin.cfg.is_complete() && !self.jellyfin.busy {
            self.jellyfin.connect_and_load();
            started = true;
        }
        if self.plex.cfg.is_complete() && !self.plex.busy {
            self.plex.connect_and_load();
            started = true;
        }
        if self.folders.cfg.roots.iter().any(|r| r.enabled) && !self.folders.busy {
            self.folders.rescan_async();
            started = true;
        }
        if self.m3u.cfg.has_enabled_sources() && !self.m3u.busy {
            self.m3u.refresh_async();
            started = true;
        }
        if !self.custom.busy && (self.custom.has_enabled_sources() || crate::custom_provider::providers_dir().is_some_and(|d| d.is_dir())) {
            self.custom.refresh_async();
            started = true;
        }
        if self.channels_file.reload_from_disk() {
            self.rebuild_lineup();
            started = true;
        }
        self.retro.rescan();
        self.rebuild_lineup();
        if started {
            self.notify_guide_synced = true;
            self.osd.show_action("SYNCING GUIDE...");
        }
    }

    fn splash_waiting_for_sources(&self) -> bool {
        let jf_loading = !self.jellyfin.connected && self.jellyfin.cfg.is_complete() && self.jellyfin.busy;
        let px_loading = !self.plex.connected && self.plex.cfg.is_complete() && self.plex.busy;
        let dir_loading = self.folders.channels.is_empty()
            && self.folders.cfg.roots.iter().any(|r| r.enabled)
            && self.folders.busy;
        let m3u_loading = self.m3u.channels.is_empty() && self.m3u.cfg.has_enabled_sources() && self.m3u.busy;
        let cus_loading = self.custom.channels.is_empty() && self.custom.has_enabled_sources() && self.custom.busy;
        if !jf_loading && !px_loading && !dir_loading && !m3u_loading && !cus_loading {
            return false;
        }
        if self.open_guide_on_connect {
            return true;
        }
        if !self.startup_dest_pending {
            return false;
        }
        match self.app_cfg.startup_dest {
            StartupDestination::Guide | StartupDestination::Channel => true,
            StartupDestination::LastWatched => !matches!(self.app_cfg.last_watched, Some(LastWatched::LocalVideo { .. })),
            StartupDestination::DefaultPattern => false,
        }
    }

    fn render_startup_destination_picker(&mut self, ui: &mut egui::Ui, id_prefix: &str) {
        let mut dest = self.app_cfg.startup_dest;
        let mut ch_num = self.app_cfg.startup_channel.max(1);
        let mut changed = false;

        ui.horizontal_wrapped(|ui| {
            ui.label("On startup open");
            egui::ComboBox::from_id_salt(format!("{id_prefix}_dest"))
                .selected_text(dest.label())
                .width(156.0)
                .show_ui(ui, |ui| {
                    for d in StartupDestination::ALL {
                        ui.selectable_value(&mut dest, d, d.label());
                    }
                });
            if dest == StartupDestination::Channel {
                ui.label("CH");
                let dv = ui.add(
                    egui::DragValue::new(&mut ch_num)
                        .range(1..=999)
                        .speed(0.25)
                        .custom_formatter(|n, _| format!("{:02}", n as u16)),
                );
                if dv.changed() {
                    changed = true;
                }
                if let Some(cur) = self.current_channel {
                    if cur != ch_num && ui.small_button(format!("Use CH {:02}", cur)).clicked() {
                        ch_num = cur;
                        changed = true;
                    }
                }
            }
        });

        if dest != self.app_cfg.startup_dest {
            self.app_cfg.startup_dest = dest;
            changed = true;
        }
        if ch_num != self.app_cfg.startup_channel {
            self.app_cfg.startup_channel = ch_num;
            changed = true;
        }
        if changed {
            let _ = settings::save_app_config(&self.app_cfg);
        }

        match self.app_cfg.startup_dest {
            StartupDestination::LastWatched => {
                let note = match &self.app_cfg.last_watched {
                    Some(lw) => format!("Last watched: {}", lw.label()),
                    None => "No last watched item yet — will fall back to Cable Guide.".to_string(),
                };
                ui.label(RichText::new(note).weak().small());
            }
            StartupDestination::Channel => {
                let target_num = self.app_cfg.startup_channel.max(1);
                let note = if let Some(ch) = self.channel_by_number(target_num) {
                    format!("Will tune CH {:02} {} — {}", ch.number, ch.callsign, ch.name)
                } else {
                    format!("CH {:02} is not in your current lineup — will fall back to Cable Guide.", target_num)
                };
                ui.label(RichText::new(note).weak().small());
            }
            _ => {}
        }
    }

    fn apply_startup_destination(&mut self) {
        let ready = self.has_channels();
        let still_loading = self.any_source_busy();
        if self.open_guide_on_connect {
            if ready {
                self.open_guide_on_connect = false;
                self.startup_dest_pending = false;
                self.guide.active = true;
                self.sim.switch_channel();
                self.reset_trails = true;
                self.osd.show_channel(1, "GUIDE", "", self.s.mono);
            }
            return;
        }
        if !self.startup_dest_pending {
            return;
        }
        match self.app_cfg.startup_dest {
            StartupDestination::DefaultPattern => {
                self.startup_dest_pending = false;
            }
            StartupDestination::Guide => {
                if ready && !still_loading {
                    self.startup_dest_pending = false;
                    self.guide.active = true;
                    self.sim.switch_channel();
                    self.reset_trails = true;
                    self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                } else if !still_loading {
                    self.startup_dest_pending = false;
                }
            }
            StartupDestination::Channel => {
                let ch_num = self.app_cfg.startup_channel.max(1);
                if ch_num == 1 {
                    if ready && !still_loading {
                        self.startup_dest_pending = false;
                        self.tune_channel(1);
                    } else if !still_loading {
                        self.startup_dest_pending = false;
                    }
                } else if self.channel_by_number(ch_num).is_some() {
                    self.startup_dest_pending = false;
                    self.tune_channel(ch_num);
                } else if !still_loading {
                    self.startup_dest_pending = false;
                    if ready {
                        self.guide.active = true;
                        self.sim.switch_channel();
                        self.reset_trails = true;
                        self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                    }
                }
            }
            StartupDestination::LastWatched => match self.app_cfg.last_watched.clone() {
                Some(LastWatched::LocalVideo { src, pos_secs }) => {
                    self.startup_dest_pending = false;
                    self.sim.switch_channel();
                    self.start_video_at(src, pos_secs);
                }
                Some(LastWatched::Channel { provider_id, source_key, .. }) => {
                    let target_ch = self
                        .lineup
                        .iter()
                        .find(|c| c.provider_id == provider_id && c.source_key == source_key)
                        .map(|c| c.number);
                    if let Some(ch_num) = target_ch {
                        self.startup_dest_pending = false;
                        self.tune_channel(ch_num);
                    } else if !still_loading {
                        self.startup_dest_pending = false;
                        if ready {
                            self.guide.active = true;
                            self.sim.switch_channel();
                            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                        }
                    }
                }
                Some(LastWatched::JellyfinSeries { series_id, .. }) => {
                    let target_ch = self.lineup.iter().find_map(|c| match &c.kind {
                        ChannelKind::Series { series_id: sid, .. } if sid == &series_id => Some(c.number),
                        _ => None,
                    });
                    if let Some(ch_num) = target_ch {
                        self.startup_dest_pending = false;
                        self.tune_channel(ch_num);
                    } else if !still_loading {
                        self.startup_dest_pending = false;
                        if ready {
                            self.guide.active = true;
                            self.sim.switch_channel();
                            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                        }
                    }
                }
                Some(LastWatched::JellyfinGenre { genre }) => {
                    let target_ch = self.lineup.iter().find_map(|c| match &c.kind {
                        ChannelKind::MovieGenre { genre: g, .. } if g.eq_ignore_ascii_case(&genre) => Some(c.number),
                        _ => None,
                    });
                    if let Some(ch_num) = target_ch {
                        self.startup_dest_pending = false;
                        self.tune_channel(ch_num);
                    } else if !still_loading {
                        self.startup_dest_pending = false;
                        if ready {
                            self.guide.active = true;
                            self.sim.switch_channel();
                            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                        }
                    }
                }
                None => {
                    if ready && !still_loading {
                        self.startup_dest_pending = false;
                        self.guide.active = true;
                        self.sim.switch_channel();
                        self.osd.show_channel(1, "GUIDE", "", self.s.mono);
                    } else if !still_loading {
                        self.startup_dest_pending = false;
                    }
                }
            },
        }
    }

    fn toggle_guide(&mut self) {
        if !self.has_channels() {
            return;
        }
        self.guide.active = !self.guide.active;
        self.sim.switch_channel();
        self.reset_trails = true;
        if self.guide.active {
            self.guide.close_picker();
            if let Some(cur) = self.big_channel_number() {
                let (pos, len) = {
                    let vis = self.visible_channels();
                    (vis.iter().position(|c| c.number == cur), vis.len())
                };
                if let Some(pos) = pos {
                    self.guide.selected_idx = pos;
                    self.guide.clamp_selection(len);
                }
            }
            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
        } else if let Some(cur) = self.big_channel_number() {
            self.guide.close_picker();
            if let Some(w) = self.big_watch().cloned() {
                self.osd.show_channel(cur, &w.callsign, &w.title, self.s.mono);
            }
        }
    }

    fn resolve_channel_stinger(&self, provider_id: &str, source_key: &str) -> Option<PathBuf> {
        if let Some(ov) = self.channels_file.find_override(source_key, provider_id) {
            if let Some(ref s) = ov.stinger {
                if let Some(p) = crate::music_video::pick_stinger_file(s) {
                    return Some(p);
                }
            }
        }
        for (idx, def) in self.channels_file.cfg.channels.iter().enumerate() {
            let Some(ref s) = def.stinger else { continue };
            let expected_id = if def.id.trim().is_empty() {
                format!("cfg:{idx}:{}", if def.name.trim().is_empty() { "ch" } else { def.name.trim() })
            } else {
                format!("cfg:{}", def.id.trim())
            };
            let block_id = format!("cfg:block:{idx}:{}", def.name.trim());
            if source_key == expected_id || source_key == block_id {
                if let Some(p) = crate::music_video::pick_stinger_file(s) {
                    return Some(p);
                }
            }
        }
        if provider_id == "music_video" {
            for spec in &self.music_video.cfg.channels {
                if format!("music_video:{}", spec.id) == source_key {
                    if let Some(p) = crate::music_video::pick_stinger_file(&spec.stinger_path) {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn apply_tune_target(&mut self, target: TuneTarget) {
        self.apply_tune_target_mode(target, false);
    }

    fn apply_tune_target_mode(&mut self, target: TuneTarget, seamless: bool) {
        self.playing_stinger = false;
        self.pending_after_stinger = None;
        self.finish_active_watch();
        self.pending_tune_channel = None;
        self.pending_tune_key = None;
        self.pending_surf_delta = None;
        self.last_ended_item = None;
        if let Some(prev) = self.current_channel {
            if prev > 1 && prev != target.channel_number {
                self.previous_channel = Some(prev);
            }
        }
        self.current_channel = Some(target.channel_number);
        if let Some(ch) = self.channel_by_number(target.channel_number).cloned() {
            self.ensure_channel_episodes(&ch);
        }
        self.guide.active = false;
        self.guide.close_picker();

        // Optional local channel stinger / station-ID bumper played instantly on channel tune-in
        // while pre-resolving any YouTube stream URL in the background.
        if !seamless {
            if let Some(stinger_file) = self.resolve_channel_stinger(&target.provider_id, &target.source_key) {
                self.seamless_transition = false;
                self.seamless_outgoing_frame = None;
                self.seamless_fade_in_at = None;
                self.sim.switch_channel();
                self.apply_channel_profile(&target.channel_type, target.profile_override.as_deref());
                if target.stream_url.contains("youtube.com") || target.stream_url.contains("youtu.be") {
                    self.music_video.prefetch_stream_url(&target.stream_url);
                }
                self.pending_after_stinger = Some(target.clone());
                self.playing_stinger = true;
                self.start_video_at(stinger_file.to_string_lossy().to_string(), 0.0);
                self.video_name = format!("CH {:02} {}", target.channel_number, target.channel_name);
                self.osd.show_channel(target.channel_number, &target.callsign, "", self.s.mono);
                return;
            }
        }
        if seamless {
            // Smooth broadcast fade-to-black between consecutive videos on the same channel
            // (no RF channel-switch static jump, no CEEFAX teletext buffering card).
            self.seamless_outgoing_frame = self.video_image.clone();
            self.seamless_transition = true;
            self.seamless_started_at = std::time::Instant::now();
            self.seamless_fade_in_at = None;
        } else {
            self.seamless_transition = false;
            self.seamless_outgoing_frame = None;
            self.seamless_fade_in_at = None;
            self.sim.switch_channel();
        }
        self.active_watch = Some(ActiveWatch {
            channel_number: target.channel_number,
            provider_id: target.provider_id.clone(),
            source_key: target.source_key.clone(),
            channel_type: target.channel_type.clone(),
            item_id: target.item.id.clone(),
            title: target.item.short_label(),
            callsign: target.callsign.clone(),
            duration_secs: target.item.runtime_secs,
            dwell_secs: 0.0,
            reported_start: false,
            marked_played: target.item.played,
            last_progress_secs: 0.0,
            last_pos: target.start_secs,
            last_paused: false,
        });
        let scrobble_prov = if !target.item.origin_provider.is_empty() {
            target.item.origin_provider.as_str()
        } else {
            target.provider_id.as_str()
        };
        if scrobble_prov == "jellyfin" {
            self.jellyfin.begin_watch(&target);
        } else if scrobble_prov == "plex" {
            self.plex.begin_watch(&target);
        } else if target.provider_id == "channels" && !target.item.id.is_empty() && target.item.id != target.source_key {
            self.channels_file.record_last_item(&target.source_key, &target.item.id);
            self.rebuild_lineup();
        }
        // Automatically switch TV profile / preset if this channel's type (or override) maps to one
        self.apply_channel_profile(&target.channel_type, target.profile_override.as_deref());
        // Remember this channel as "Last watched" for startup auto-resume
        if !target.provider_id.is_empty() && target.provider_id != "guide" {
            self.app_cfg.last_watched = Some(LastWatched::Channel {
                provider_id: target.provider_id.clone(),
                source_key: target.source_key.clone(),
                channel_name: target.channel_name.clone(),
            });
            let _ = settings::save_app_config(&self.app_cfg);
        }
        let cached_local = self
            .offline_cache
            .local_path_for(&target.item.id)
            .map(|p| p.to_string_lossy().into_owned());
        let play_url = if let Some(local) = cached_local.clone() {
            local
        } else if target.provider_id == "music_video" {
            self.music_video
                .take_prefetched_url(&target.stream_url)
                .unwrap_or_else(|| target.stream_url.clone())
        } else {
            target.stream_url.clone()
        };
        self.start_video_at(play_url, target.start_secs);
        self.video_name = format!("CH {:02} {}", target.channel_number, target.channel_name);
        // On seamless music video transitions, let the authentic lower-third chyron introduce
        // the next track instead of flashing the green TV channel-change OSD.
        if !(seamless && target.provider_id == "music_video") {
            let sub = if cached_local.is_some() && target.provider_id != "offline" {
                format!("{} · CACHED", target.item.short_label())
            } else if target.is_live_clock {
                format!("LIVE · {}", target.item.short_label())
            } else {
                target.item.short_label()
            };
            self.osd.show_channel(target.channel_number, &target.callsign, &sub, self.s.mono);
        }
    }

    fn tune_specific(&mut self, channel_number: u16, item: MediaItem, from_start: bool) {
        let Some(ch) = self.channel_by_number(channel_number).cloned() else { return };
        let target = ch.tune_specific_item(&item, from_start);
        if self.pip_is_big() {
            if Self::channel_supports_pip(&ch)
                && !web_channel::is_web_channel_url(&target.stream_url)
                && !retro::is_retro_url(&target.stream_url)
                && !capture::is_capture_url(&target.stream_url)
            {
                self.guide.active = false;
                self.guide.close_picker();
                self.apply_pip_target_mode(target, true, false);
                return;
            } else {
                self.prepare_main_for_non_video_while_swapped();
            }
        }
        self.apply_tune_target(target);
    }

    fn open_episode_picker(&mut self, channel_number: u16) {
        if !self.has_channels() || channel_number <= 1 {
            return;
        }
        let Some(ch) = self.channel_by_number(channel_number).cloned() else { return };
        if matches!(ch.kind, ChannelKind::LiveStream { .. } | ChannelKind::Guide) {
            return;
        }
        if !self.guide.active {
            let (pos, len) = {
                let vis = self.visible_channels();
                (vis.iter().position(|c| c.number == channel_number), vis.len())
            };
            if let Some(pos) = pos {
                self.guide.selected_idx = pos;
                self.guide.clamp_selection(len);
            }
        }
        self.ensure_channel_episodes(&ch);
        let active_id = self
            .big_watch()
            .filter(|w| w.channel_number == channel_number)
            .or_else(|| self.active_watch.as_ref().filter(|w| w.channel_number == channel_number))
            .map(|w| w.item_id.as_str());
        let init_idx = ch.default_item_index(active_id);
        self.guide.active = true;
        self.guide.open_picker(channel_number, init_idx, ch.items().len());
        self.reset_trails = true;
    }

    fn step_episode(&mut self, delta: isize) {
        if self.pip_is_big() {
            if self.pip_playing_stinger && delta > 0 {
                if let Some(next) = self.pip_pending_after_stinger.take() {
                    self.pip_playing_stinger = false;
                    self.apply_pip_target_mode(next, false, true);
                    return;
                }
            }
            let Some(w) = self.pip_watch.as_ref() else { return };
            let ch_num = w.channel_number;
            let item_id = w.item_id.clone();
            let source_key = w.source_key.clone();
            let is_mv_ch = w.provider_id == "music_video";
            let Some(ch) = self.channel_by_number(ch_num).cloned() else { return };
            let target = if delta > 0 {
                if is_mv_ch {
                    if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                        self.music_video.record_play(&source_key, &url, false);
                    }
                    let main_url = self
                        .active_watch
                        .as_ref()
                        .and_then(|mw| self.music_video.track_meta.get(&mw.item_id).map(|t| t.youtube_url.clone()));
                    self.music_video.take_next_target(&ch, Some(&item_id), main_url.as_deref())
                } else {
                    ch.next_after(&item_id)
                }
            } else {
                ch.prev_before(&item_id)
            };
            if let Some(t) = target {
                let is_mv = t.provider_id == "music_video";
                self.apply_pip_target_mode(t, false, true);
                self.osd.show_action(match (is_mv, delta > 0) {
                    (true, true) => "NEXT VIDEO",
                    (true, false) => "PREV VIDEO",
                    (false, true) => "NEXT EPISODE",
                    (false, false) => "PREV EPISODE",
                });
            } else {
                self.osd.show_action(if delta > 0 { "LAST EPISODE" } else { "FIRST EPISODE" });
            }
            return;
        }
        if self.playing_stinger && delta > 0 {
            if let Some(next) = self.pending_after_stinger.take() {
                self.playing_stinger = false;
                self.apply_tune_target_mode(next, true);
                return;
            }
        }
        let Some(w) = self.active_watch.as_ref() else { return };
        let ch_num = w.channel_number;
        let item_id = w.item_id.clone();
        let source_key = w.source_key.clone();
        let is_mv_ch = w.provider_id == "music_video";
        let Some(ch) = self.channel_by_number(ch_num).cloned() else { return };
        let target = if delta > 0 {
            if is_mv_ch {
                // Stamp the skipped track so it goes to the back of the shuffle-bag rotation.
                if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                    self.music_video.record_play(&source_key, &url, false);
                }
                let pip_url = self
                    .pip_watch
                    .as_ref()
                    .and_then(|pw| self.music_video.track_meta.get(&pw.item_id).map(|t| t.youtube_url.clone()));
                self.music_video.take_next_target(&ch, Some(&item_id), pip_url.as_deref())
            } else {
                ch.next_after(&item_id)
            }
        } else {
            ch.prev_before(&item_id)
        };
        if let Some(t) = target {
            let is_mv = t.provider_id == "music_video";
            self.apply_tune_target_mode(t, true);
            self.osd.show_action(match (is_mv, delta > 0) {
                (true, true) => "NEXT VIDEO",
                (true, false) => "PREV VIDEO",
                (false, true) => "NEXT EPISODE",
                (false, false) => "PREV EPISODE",
            });
        } else {
            self.osd.show_action(if delta > 0 { "LAST EPISODE" } else { "FIRST EPISODE" });
        }
    }

    fn ban_current_music_video(&mut self) {
        let swapped = self.pip_is_big();
        let info = self.big_watch().and_then(|w| {
            (w.provider_id == "music_video").then(|| (w.channel_number, w.source_key.clone(), w.item_id.clone()))
        });
        let Some((ch_num, source_key, item_id)) = info else {
            return;
        };
        match self.music_video.remove_and_ban_track(&source_key, &item_id) {
            Ok(label) => {
                self.rebuild_lineup();
                self.osd.show_action("SONG REMOVED");
                self.status_toast = Some((
                    format!("Removed & banned \"{label}\" from channel"),
                    std::time::Instant::now(),
                ));
                if let Some(ch) = self.channel_by_number(ch_num).cloned() {
                    let other_url = if swapped {
                        self.active_watch
                            .as_ref()
                            .and_then(|mw| self.music_video.track_meta.get(&mw.item_id).map(|t| t.youtube_url.clone()))
                    } else {
                        self.pip_watch
                            .as_ref()
                            .and_then(|pw| self.music_video.track_meta.get(&pw.item_id).map(|t| t.youtube_url.clone()))
                    };
                    if let Some(next) = self.music_video.take_next_target(&ch, None, other_url.as_deref()) {
                        if swapped {
                            self.apply_pip_target_mode(next, false, true);
                        } else {
                            self.apply_tune_target_mode(next, true);
                        }
                    }
                }
            }
            Err(e) => {
                self.status_toast = Some((e, std::time::Instant::now()));
            }
        }
    }

    fn toggle_current_watched(&mut self) {
        let Some(w) = self.big_watch() else { return };
        let ch_num = w.channel_number;
        let item_id = w.item_id.clone();
        let new_played = !w.marked_played;
        self.set_channel_item_played(ch_num, &item_id, new_played);
        self.osd.show_action(if new_played { "MARKED WATCHED" } else { "MARKED UNWATCHED" });
    }

    fn tune_channel(&mut self, number: u16) {
        self.tune_channel_inner(number, None);
    }

    fn tune_channel_inner(&mut self, number: u16, surf_delta: Option<isize>) {
        if !self.has_channels() {
            return;
        }
        self.music_video_consecutive_skips = 0;
        if number == 1 {
            self.playing_stinger = false;
            self.pending_after_stinger = None;
            self.pending_tune_channel = None;
            self.pending_tune_key = None;
            self.pending_surf_delta = None;
            self.guide.active = true;
            self.sim.switch_channel();
            self.reset_trails = true;
            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
            return;
        }
        let Some(ch) = self.channel_by_number(number).cloned() else {
            self.pending_tune_channel = None;
            self.pending_tune_key = None;
            self.pending_surf_delta = None;
            self.osd.show_action(&format!("NO CH {:02}", number));
            return;
        };
        // When PiP is swapped full-screen, tuning a video channel updates the BIG screen while
        // keeping the corner channel untouched; tuning back to the channel already live in the
        // corner swaps it right back to BIG without rebooting Chrome/emulators or duplicating it.
        if self.pip_is_big() {
            if self.current_channel == Some(number) {
                self.guide.active = false;
                self.guide.close_picker();
                self.swap_pip();
                return;
            } else if Self::channel_supports_pip(&ch) {
                if let ChannelKind::Series { ref episodes, loaded_episodes, .. } = ch.kind {
                    if !loaded_episodes {
                        self.ensure_channel_episodes(&ch);
                        if episodes.is_empty() {
                            self.pending_tune_channel = Some(number);
                            self.pending_tune_key = Some((ch.provider_id.clone(), ch.source_key.clone()));
                            self.pending_surf_delta = surf_delta;
                            self.sim.switch_channel();
                            self.osd.show_channel(number, &ch.callsign, "TUNING...", self.s.mono);
                            return;
                        }
                    }
                } else if let ChannelKind::Block { ref items, pending_loads, .. } = ch.kind {
                    if items.is_empty() && pending_loads {
                        self.pending_tune_channel = Some(number);
                        self.pending_tune_key = Some((ch.provider_id.clone(), ch.source_key.clone()));
                        self.pending_surf_delta = surf_delta;
                        self.sim.switch_channel();
                        self.osd.show_channel(number, &ch.callsign, "LOADING BLOCK...", self.s.mono);
                        return;
                    }
                }
                self.guide.active = false;
                self.guide.close_picker();
                self.start_pip_channel(number);
                return;
            }
        }
        if let ChannelKind::Series { ref episodes, loaded_episodes, .. } = ch.kind {
            if !loaded_episodes {
                self.ensure_channel_episodes(&ch);
                if episodes.is_empty() {
                    self.pending_tune_channel = Some(number);
                    self.pending_tune_key = Some((ch.provider_id.clone(), ch.source_key.clone()));
                    self.pending_surf_delta = surf_delta;
                    self.sim.switch_channel();
                    self.osd.show_channel(number, &ch.callsign, "TUNING...", self.s.mono);
                    return;
                }
            }
        } else if let ChannelKind::Block { ref items, pending_loads, .. } = ch.kind {
            if items.is_empty() && pending_loads {
                self.pending_tune_channel = Some(number);
                self.pending_tune_key = Some((ch.provider_id.clone(), ch.source_key.clone()));
                self.pending_surf_delta = surf_delta;
                self.sim.switch_channel();
                self.osd.show_channel(number, &ch.callsign, "LOADING BLOCK...", self.s.mono);
                return;
            }
        }
        let now_unix = chrono::Utc::now().timestamp();
        let resolved = if ch.provider_id == "music_video" {
            let pip_url = self
                .pip_watch
                .as_ref()
                .and_then(|pw| self.music_video.track_meta.get(&pw.item_id).map(|t| t.youtube_url.clone()));
            self.music_video.take_next_target(&ch, None, pip_url.as_deref())
        } else {
            ch.resolve_now(now_unix)
        };
        let Some(target) = resolved else {
            self.pending_tune_channel = None;
            self.pending_tune_key = None;
            self.pending_surf_delta = None;
            // Advance current_channel past the off-air slot so pressing CH+/CH- again never loops back to it.
            if !self.pip_is_big() {
                self.current_channel = Some(number);
            }
            self.osd.show_action(&format!("CH {:02} OFF AIR", number));
            return;
        };
        // Non-video channel (e.g. PuzzleScript / NES / SNES) tuned while PiP is swapped full-screen:
        // move the corner video channel seamlessly into PiP so BIG opens the new channel while the
        // corner keeps playing what was already there (instead of teleporting the old BIG into PiP!).
        if self.pip_is_big() {
            self.prepare_main_for_non_video_while_swapped();
        }
        self.apply_tune_target(target);
    }

    fn surf_channel(&mut self, delta: isize) {
        if !self.has_channels() {
            return;
        }
        let vis: Vec<&Channel> = self.visible_channels();
        let nums: Vec<u16> = vis.iter().map(|c| c.number).collect();
        if nums.is_empty() {
            return;
        }
        let swapped_big = self.pip_is_big() && !self.guide.active;
        let cur = if self.guide.active {
            Some(1)
        } else if swapped_big {
            self.pip_watch
                .as_ref()
                .map(|w| w.channel_number)
                .or_else(|| self.pip_pending_after_stinger.as_ref().map(|t| t.channel_number))
        } else {
            self.pending_tune_channel.or(self.current_channel)
        };
        let cur_idx = cur.and_then(|n| nums.iter().position(|&x| x == n)).unwrap_or(0);
        let len = nums.len() as isize;
        let step = if delta >= 0 { 1isize } else { -1isize };
        let mut next_idx = ((cur_idx as isize + delta) % len + len) as usize % nums.len();
        // Skip empty channels (and non-video channels when surfing the swapped BIG screen).
        for _ in 0..nums.len() {
            let ok = if swapped_big {
                Self::channel_supports_pip(vis[next_idx])
            } else {
                !Self::is_empty_channel(vis[next_idx])
            };
            if ok {
                break;
            }
            next_idx = ((next_idx as isize + step) % len + len) as usize % nums.len();
        }
        self.tune_channel_inner(nums[next_idx], Some(step));
    }

    fn adjust_volume(&mut self, delta: f32) {
        self.s.volume = (self.s.volume + delta).clamp(0.0, 1.0);
        if delta > 0.0 && self.muted {
            self.muted = false;
        }
        self.sync_player_volumes();
        self.osd.show_volume(self.s.volume, self.muted);
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.sync_player_volumes();
        self.osd.show_volume(self.s.volume, self.muted);
    }

    fn pip_is_big(&self) -> bool {
        self.pip_swapped && self.pip_player.is_some()
    }

    fn big_mpv_player(&self) -> Option<&Player> {
        if self.pip_is_big() {
            self.pip_player.as_ref()
        } else {
            self.player.as_ref()
        }
    }

    fn big_watch(&self) -> Option<&ActiveWatch> {
        if self.pip_is_big() {
            self.pip_watch.as_ref()
        } else {
            self.active_watch.as_ref()
        }
    }

    fn big_channel_number(&self) -> Option<u16> {
        if self.pip_is_big() {
            self.pip_watch
                .as_ref()
                .map(|w| w.channel_number)
                .or_else(|| self.pip_pending_after_stinger.as_ref().map(|t| t.channel_number))
        } else {
            self.current_channel
        }
    }

    fn toggle_crop(&mut self) {
        self.crop = !self.crop;
        if let Some(p) = &self.player {
            p.crop(self.crop);
        }
        if let Some(pp) = &self.pip_player {
            pp.crop(self.crop);
        }
        self.osd.show_action(if self.crop { "4:3 CROP ON" } else { "4:3 CROP OFF" });
    }

    fn cycle_audio_track(&mut self) {
        if let Some(p) = self.big_mpv_player() {
            p.cycle_audio();
        } else {
            self.osd.show_action("AUDIO: N/A");
        }
    }

    fn cycle_sub_track(&mut self) {
        if let Some(p) = self.big_mpv_player() {
            p.cycle_sub();
        } else {
            self.osd.show_action("SUB: N/A");
        }
    }

    fn jump_last_channel(&mut self) {
        if self.pip_is_big() {
            let cur_pip = self.pip_watch.as_ref().map(|w| w.channel_number);
            let candidate = self
                .pip_previous_channel
                .filter(|&n| Some(n) != cur_pip)
                .or_else(|| {
                    self.previous_channel
                        .filter(|&n| Some(n) != cur_pip)
                        .filter(|&n| self.channel_by_number(n).is_some_and(Self::channel_supports_pip))
                });
            if let Some(prev) = candidate {
                self.start_pip_channel(prev);
                return;
            }
            self.osd.show_action("NO LAST CH");
            return;
        }
        if let Some(prev) = self.previous_channel {
            if self.guide.active || self.current_channel != Some(prev) {
                self.tune_channel(prev);
                return;
            }
        }
        self.osd.show_action("NO LAST CH");
    }

    fn channel_supports_pip(ch: &Channel) -> bool {
        if ch.number <= 1
            || Self::is_empty_channel(ch)
            || ch.provider_id == "retro"
            || ch.channel_type.eq_ignore_ascii_case("web")
        {
            return false;
        }
        match &ch.kind {
            ChannelKind::Guide => false,
            ChannelKind::LiveStream { stream_url, .. } => {
                !web_channel::is_web_channel_url(stream_url)
                    && !retro::is_retro_url(stream_url)
                    && !capture::is_capture_url(stream_url)
            }
            _ => !ch.items().first().is_some_and(|m| {
                web_channel::is_web_channel_url(&m.stream_url)
                    || retro::is_retro_url(&m.stream_url)
                    || capture::is_capture_url(&m.stream_url)
            }),
        }
    }

    fn pip_audio_gains(&self) -> (f32, f32) {
        if self.pip_player.is_none() {
            return (1.0, 0.0);
        }
        victr_core::pip::pip_mix_gains(self.pip_audio_mix)
    }

    fn sync_player_volumes(&self) {
        let base = if self.muted || !self.s.sound || !self.sim.power_on {
            0.0
        } else {
            self.s.volume
        };
        let (main_gain, pip_gain) = self.pip_audio_gains();
        if let Some(p) = &self.player {
            p.volume((base * main_gain * 100.0) as f64);
        }
        if let Some(wp) = &self.web_player {
            wp.set_volume(base * main_gain);
        }
        if let Some(pp) = &self.pip_player {
            pp.volume((base * pip_gain * 100.0) as f64);
        }
    }

    fn cycle_pip_audio_mix(&mut self) {
        if self.pip_player.is_none() {
            self.osd.show_action("PIP OFF");
            return;
        }
        let (next_mix, label) = victr_core::pip::next_pip_audio_preset(self.pip_audio_mix);
        self.pip_audio_mix = next_mix;
        self.sync_player_volumes();
        self.osd.show_action(label);
    }

    fn start_pip_channel(&mut self, ch_num: u16) {
        let Some(ch) = self.channel_by_number(ch_num).cloned() else {
            self.osd.show_action(&format!("PIP: NO CH {:02}", ch_num));
            return;
        };
        if !Self::channel_supports_pip(&ch) {
            self.osd.show_action("PIP: VIDEO CH ONLY");
            return;
        }
        self.ensure_channel_episodes(&ch);
        let now_unix = chrono::Utc::now().timestamp();
        let resolved = if ch.provider_id == "music_video" {
            let main_url = self
                .active_watch
                .as_ref()
                .and_then(|mw| self.music_video.track_meta.get(&mw.item_id).map(|t| t.youtube_url.clone()));
            self.music_video.take_next_target(&ch, None, main_url.as_deref())
        } else {
            ch.resolve_now(now_unix)
        };
        let Some(target) = resolved else {
            self.osd.show_action(&format!("PIP: CH {:02} LOADING", ch_num));
            return;
        };
        if web_channel::is_web_channel_url(&target.stream_url)
            || retro::is_retro_url(&target.stream_url)
            || capture::is_capture_url(&target.stream_url)
        {
            self.osd.show_action("PIP: VIDEO CH ONLY");
            return;
        }
        self.apply_pip_target(target, true);
    }

    fn apply_pip_target(&mut self, target: TuneTarget, show_osd: bool) {
        self.apply_pip_target_mode(target, show_osd, false);
    }

    fn apply_pip_target_mode(&mut self, target: TuneTarget, show_osd: bool, seamless: bool) {
        let was_active = self.pip_player.is_some();
        if let Some(prev_ch) = self
            .pip_watch
            .as_ref()
            .map(|w| w.channel_number)
            .or_else(|| self.pip_pending_after_stinger.as_ref().map(|t| t.channel_number))
        {
            if prev_ch > 1 && prev_ch != target.channel_number {
                self.pip_previous_channel = Some(prev_ch);
            }
        }
        if self.pip_is_big() {
            self.stop_vcr_shuttle_silent();
        }
        self.pip_playing_stinger = false;
        self.pip_pending_after_stinger = None;
        self.finish_pip_watch();
        self.pip_player = None;
        self.pip_image = None;
        self.pip_frame_no = 0;
        self.pip_last_ended_item = None;
        self.pip_last_track_osd_seq = 0;
        self.pip_comp_cache = None;
        // On fresh PiP activation, default to Both (0.5) over games/web/retro so music video
        // channels play alongside PuzzleScript/SNES, or Main only (0.0) over another video channel.
        // Preserve the user's chosen mix when auto-advancing between PiP videos!
        if !was_active {
            let main_is_non_video = self.web_player.is_some()
                || self.retro_player.is_some()
                || self.capture_player.is_some()
                || self.player.is_none();
            self.pip_audio_mix = if main_is_non_video { 0.5 } else { 0.0 };
        }

        let (_, pip_gain) = victr_core::pip::pip_mix_gains(self.pip_audio_mix);
        let init_vol = if !self.muted && self.s.sound && self.sim.power_on {
            (self.s.volume * pip_gain * 100.0) as f64
        } else {
            0.0
        };

        // Play the channel's local station-ID bumper in PiP too on fresh channel tune-in
        // while prefetching the upcoming YouTube stream URL in the background!
        if !seamless {
            if let Some(stinger_file) = self.resolve_channel_stinger(&target.provider_id, &target.source_key) {
                if self.pip_swapped {
                    self.sim.switch_channel();
                    self.apply_channel_profile(&target.channel_type, target.profile_override.as_deref());
                }
                if target.stream_url.contains("youtube.com") || target.stream_url.contains("youtu.be") {
                    self.music_video.prefetch_stream_url(&target.stream_url);
                }
                let opts = StartOpts {
                    volume: init_vol,
                    crop: self.crop,
                    start: 0.0,
                    user_config: self.use_my_mpv,
                    audio_delay: 0.0,
                    audio_lang: self.app_cfg.audio_lang.clone(),
                    sub_lang: self.app_cfg.sub_lang.clone(),
                };
                self.pip_watch = None;
                self.pip_pending_after_stinger = Some(target.clone());
                self.pip_playing_stinger = true;
                self.pip_player = Some(Player::start(&stinger_file.to_string_lossy(), opts, None));
                self.sync_player_volumes();
                if show_osd {
                    if self.pip_swapped {
                        self.osd
                            .show_channel(target.channel_number, &target.callsign, "", self.s.mono);
                    } else {
                        self.osd
                            .show_action(&format!("PIP: CH {:02} {}", target.channel_number, target.callsign));
                    }
                }
                return;
            }
        }

        if self.pip_swapped {
            self.apply_channel_profile(&target.channel_type, target.profile_override.as_deref());
        }
        let play_url = if let Some(local) = self.offline_cache.local_path_for(&target.item.id) {
            local.to_string_lossy().into_owned()
        } else if target.provider_id == "music_video" {
            self.music_video
                .take_prefetched_url(&target.stream_url)
                .unwrap_or_else(|| target.stream_url.clone())
        } else {
            target.stream_url.clone()
        };
        let opts = StartOpts {
            volume: init_vol,
            crop: self.crop,
            start: target.start_secs,
            user_config: self.use_my_mpv,
            audio_delay: 0.0,
            audio_lang: self.app_cfg.audio_lang.clone(),
            sub_lang: self.app_cfg.sub_lang.clone(),
        };
        // Pass `None` for the analog AudioRing so PiP plays via OS audio directly and never
        // preempts Main's AudioRing session.
        self.pip_player = Some(Player::start(&play_url, opts, None));
        self.pip_watch = Some(ActiveWatch {
            channel_number: target.channel_number,
            provider_id: target.provider_id.clone(),
            source_key: target.source_key.clone(),
            channel_type: target.channel_type.clone(),
            item_id: target.item.id.clone(),
            title: target.item.short_label(),
            callsign: target.callsign.clone(),
            duration_secs: target.item.runtime_secs,
            dwell_secs: 0.0,
            reported_start: false,
            marked_played: target.item.played,
            last_progress_secs: 0.0,
            last_pos: target.start_secs,
            last_paused: false,
        });
        let scrobble_prov = if !target.item.origin_provider.is_empty() {
            target.item.origin_provider.as_str()
        } else {
            target.provider_id.as_str()
        };
        if scrobble_prov == "jellyfin" {
            self.jellyfin.begin_pip_watch(&target);
        } else if scrobble_prov == "plex" {
            self.plex.begin_pip_watch(&target);
        } else if target.provider_id == "channels" && !target.item.id.is_empty() && target.item.id != target.source_key {
            self.channels_file.record_last_item(&target.source_key, &target.item.id);
            self.rebuild_lineup();
        }
        self.sync_player_volumes();
        if show_osd {
            if self.pip_swapped {
                self.osd.show_channel(
                    target.channel_number,
                    &target.callsign,
                    &target.item.short_label(),
                    self.s.mono,
                );
            } else {
                self.osd
                    .show_action(&format!("PIP: CH {:02} {}", target.channel_number, target.callsign));
            }
        }
    }

    /// Captures the video channel currently running on `Main` (at its live playback timestamp)
    /// so it can be moved seamlessly into the PiP corner when a non-video channel takes `Main`.
    fn snapshot_main_video_as_pip_target(&self) -> Option<TuneTarget> {
        if self.web_player.is_some() || self.retro_player.is_some() || self.capture_player.is_some() {
            return None;
        }
        if let Some(pending) = &self.pending_after_stinger {
            if !web_channel::is_web_channel_url(&pending.stream_url)
                && !retro::is_retro_url(&pending.stream_url)
                && !capture::is_capture_url(&pending.stream_url)
            {
                return Some(pending.clone());
            }
            return None;
        }
        if self.player.is_none() {
            return None;
        }
        let now_unix = chrono::Utc::now().timestamp();
        if let Some(w) = &self.active_watch {
            if let Some(ch) = self.channel_by_number(w.channel_number) {
                if !Self::channel_supports_pip(ch) {
                    return None;
                }
                let live_pos = self
                    .player
                    .as_ref()
                    .map(|p| p.shared.lock().unwrap().pos)
                    .filter(|p| p.is_finite() && *p >= 0.0)
                    .unwrap_or(w.last_pos)
                    .max(0.0);
                if let Some(item) = ch.items().iter().find(|m| m.id == w.item_id) {
                    let mut t = ch.tune_specific_item(item, false);
                    if !matches!(ch.kind, ChannelKind::LiveStream { .. }) {
                        t.start_secs = live_pos;
                    }
                    return Some(t);
                }
                if let Some(mut t) = ch.resolve_now(now_unix) {
                    if !matches!(ch.kind, ChannelKind::LiveStream { .. }) {
                        t.start_secs = live_pos;
                    }
                    return Some(t);
                }
            }
        }
        if let Some(ch_num) = self.current_channel {
            if let Some(ch) = self.channel_by_number(ch_num) {
                if Self::channel_supports_pip(ch) {
                    return ch.resolve_now(now_unix);
                }
            }
        }
        None
    }

    /// Prepares `Main` to open a non-video channel (e.g. PuzzleScript / NES / SNES) while PiP is
    /// currently swapped full-screen (`BIG = pip_player`, `SMALL = Main`):
    /// - If `SMALL` (`Main`) is a video channel, moves it seamlessly into `pip_player` at its live
    ///   timestamp and un-swaps so BIG switches to the new channel while PiP stays on the corner channel.
    /// - If `SMALL` (`Main`) is also non-video (cannot run inside PiP), clears PiP silently instead
    ///   of demoting the outgoing BIG channel back into the corner.
    fn prepare_main_for_non_video_while_swapped(&mut self) {
        let outgoing_big = self
            .pip_watch
            .as_ref()
            .map(|w| w.channel_number)
            .or_else(|| self.pip_pending_after_stinger.as_ref().map(|t| t.channel_number));
        if let Some(corner_target) = self.snapshot_main_video_as_pip_target() {
            let prev_main_img = self.video_image.clone();
            self.finish_active_watch();
            self.pip_audio_mix = (1.0 - self.pip_audio_mix).clamp(0.0, 1.0);
            self.pip_swapped = false;
            self.pip_comp_cache = None;
            self.badge_cache_key = None;
            self.playing_stinger = false;
            self.pending_after_stinger = None;
            if outgoing_big.is_some() {
                self.current_channel = outgoing_big;
            }
            self.apply_pip_target_mode(corner_target, false, true);
            if self.pip_image.is_none() {
                self.pip_image = prev_main_img;
            }
        } else {
            self.finish_pip_watch();
            self.pip_player = None;
            self.pip_image = None;
            self.pip_frame_no = 0;
            self.pip_last_ended_item = None;
            self.pip_consecutive_skips = 0;
            self.pip_playing_stinger = false;
            self.pip_pending_after_stinger = None;
            self.pip_swapped = false;
            self.pip_audio_mix = 0.0;
            self.pip_comp_cache = None;
            self.badge_cache_key = None;
            if outgoing_big.is_some() {
                self.current_channel = outgoing_big;
            }
            self.sync_player_volumes();
        }
    }

    fn stop_pip(&mut self) {
        // When swapped (PiP is BIG and Main/PuzzleScript is in the corner), closing PiP closes the
        // CORNER channel and promotes the BIG PiP channel seamlessly onto Main instead of killing
        // the show you're actively watching!
        if self.pip_swapped && self.pip_player.is_some() {
            self.stop_vcr_shuttle_silent();
            self.finish_active_watch();
            self.web_player = None;
            self.retro_player = None;
            self.capture_player = None;
            self.video_raw_composite = None;
            self.seamless_transition = false;
            self.seamless_outgoing_frame = None;
            self.seamless_fade_in_at = None;
            self.player = self.pip_player.take();
            self.active_watch = self.pip_watch.take();
            self.jellyfin.promote_pip_watch_to_main();
            self.plex.promote_pip_watch_to_main();
            self.video_image = self.pip_image.take();
            self.video_frame_no = self.pip_frame_no;
            self.last_ended_item = self.pip_last_ended_item.take();
            self.last_track_osd_seq = self.pip_last_track_osd_seq;
            self.playing_stinger = self.pip_playing_stinger;
            self.pending_after_stinger = self.pip_pending_after_stinger.take();
            self.current_channel = self
                .active_watch
                .as_ref()
                .map(|w| w.channel_number)
                .or_else(|| self.pending_after_stinger.as_ref().map(|t| t.channel_number));
            if let Some(w) = &self.active_watch {
                self.video_name = format!("CH {:02} {}", w.channel_number, w.callsign);
                let ch_type = w.channel_type.clone();
                let prof_ov = self
                    .channel_by_number(w.channel_number)
                    .and_then(|c| c.profile_override.clone());
                self.apply_channel_profile(&ch_type, prof_ov.as_deref());
            } else if let Some(t) = &self.pending_after_stinger {
                self.video_name = format!("CH {:02} {}", t.channel_number, t.channel_name);
                let ch_type = t.channel_type.clone();
                let prof_ov = t.profile_override.clone();
                self.apply_channel_profile(&ch_type, prof_ov.as_deref());
            }
            self.s.pattern = Pattern::Video;
            self.pip_frame_no = 0;
            self.pip_consecutive_skips = 0;
            self.pip_playing_stinger = false;
            self.pip_swapped = false;
            self.pip_audio_mix = 0.0;
            self.pip_comp_cache = None;
            self.badge_cache_key = None;
            self.sync_player_volumes();
            self.osd.show_action("PIP OFF");
            return;
        }
        self.finish_pip_watch();
        self.pip_player = None;
        self.pip_image = None;
        self.pip_frame_no = 0;
        self.pip_last_ended_item = None;
        self.pip_consecutive_skips = 0;
        self.pip_playing_stinger = false;
        self.pip_pending_after_stinger = None;
        self.pip_swapped = false;
        self.pip_audio_mix = 0.0;
        self.pip_comp_cache = None;
        self.badge_cache_key = None;
        self.sync_player_volumes();
        self.osd.show_action("PIP OFF");
    }

    fn toggle_pip(&mut self) {
        // When Guide is open, pressing PIP sends the highlighted channel straight to the PiP corner!
        if self.guide.active {
            let sel_ch = self
                .guide_visible_channels()
                .get(self.guide.selected_idx)
                .map(|c| c.number)
                .filter(|&n| n > 1);
            if let Some(ch_num) = sel_ch {
                self.guide.active = false;
                self.guide.close_picker();
                self.start_pip_channel(ch_num);
                return;
            }
        }
        if self.pip_player.is_some() {
            self.stop_pip();
            return;
        }
        // Auto-pick the smartest secondary video channel:
        // 1) previous channel if video-playable, 2) first music video channel, 3) first video channel.
        let cur = self.current_channel;
        let pick = self
            .previous_channel
            .filter(|&n| Some(n) != cur)
            .and_then(|n| self.channel_by_number(n))
            .filter(|c| Self::channel_supports_pip(c))
            .map(|c| c.number)
            .or_else(|| {
                self.visible_channels()
                    .into_iter()
                    .find(|c| Some(c.number) != cur && c.provider_id == "music_video" && Self::channel_supports_pip(c))
                    .map(|c| c.number)
            })
            .or_else(|| {
                self.visible_channels()
                    .into_iter()
                    .find(|c| Some(c.number) != cur && Self::channel_supports_pip(c))
                    .map(|c| c.number)
            });
        if let Some(ch_num) = pick {
            self.start_pip_channel(ch_num);
        } else {
            self.osd.show_action("PIP: NO VIDEO CH");
        }
    }

    fn swap_pip(&mut self) {
        if self.pip_player.is_none() {
            self.toggle_pip();
            return;
        }
        self.stop_vcr_shuttle_silent();
        self.pip_swapped = !self.pip_swapped;
        // Mirror the Main ↔ PiP crossfader so audio follows whichever screen becomes BIG
        // (0.0 Main <-> 1.0 PiP, while 0.5 Both stays 0.5 Both!).
        self.pip_audio_mix = (1.0 - self.pip_audio_mix).clamp(0.0, 1.0);
        self.pip_comp_cache = None;
        self.badge_cache_key = None;
        self.sync_player_volumes();
        // Switch TV Look preset to match whichever channel just became BIG (e.g. Game 2 <-> Broadcast)
        let big_ch_num = if self.pip_swapped {
            self.pip_watch
                .as_ref()
                .map(|w| w.channel_number)
                .or_else(|| self.pip_pending_after_stinger.as_ref().map(|t| t.channel_number))
        } else {
            self.current_channel
        };
        if let Some((ct, ov)) = big_ch_num
            .and_then(|n| self.channel_by_number(n))
            .map(|ch| (ch.effective_type().to_string(), ch.profile_override.clone()))
        {
            self.apply_channel_profile(&ct, ov.as_deref());
        }
        let big_label = if self.pip_swapped {
            self.pip_watch
                .as_ref()
                .map(|w| format!("SWAP: CH {:02} {}", w.channel_number, w.callsign))
                .or_else(|| {
                    self.pip_pending_after_stinger
                        .as_ref()
                        .map(|t| format!("SWAP: CH {:02} {}", t.channel_number, t.callsign))
                })
                .unwrap_or_else(|| "PIP SWAP".to_string())
        } else {
            self.active_watch
                .as_ref()
                .map(|w| format!("SWAP: CH {:02} {}", w.channel_number, w.callsign))
                .or_else(|| {
                    self.pending_after_stinger
                        .as_ref()
                        .map(|t| format!("SWAP: CH {:02} {}", t.channel_number, t.callsign))
                })
                .unwrap_or_else(|| "PIP SWAP".to_string())
        };
        self.osd.show_action(&big_label);
    }

    fn cycle_pip_corner(&mut self) {
        let (next_corner, next_large) = victr_core::pip::next_pip_layout(self.pip_corner, self.pip_large);
        self.pip_corner = next_corner;
        self.pip_large = next_large;
        self.pip_comp_cache = None;
        let sz = if self.pip_large { " (LARGE)" } else { " (SMALL)" };
        if self.pip_player.is_some() {
            self.osd
                .show_action(&format!("PIP: {}{}", self.pip_corner.label().to_uppercase(), sz));
        } else {
            self.osd
                .show_action(&format!("PIP POS: {}{}", self.pip_corner.label().to_uppercase(), sz));
        }
    }

    fn toggle_pip_size(&mut self) {
        self.pip_large = !self.pip_large;
        self.pip_comp_cache = None;
        self.osd
            .show_action(if self.pip_large { "PIP: LARGE" } else { "PIP: SMALL" });
    }

    fn show_info_osd(&mut self) {
        if self.guide.active {
            self.osd.show_channel(1, "GUIDE", "", self.s.mono);
            return;
        }
        if let Some(w) = self.big_watch().cloned() {
            let sub = if let Some(p) = self.big_mpv_player() {
                let sh = p.shared.lock().unwrap();
                if sh.duration > 1.0 {
                    format!("{} ({}/{})", w.title, hms(sh.pos), hms(sh.duration))
                } else {
                    w.title.clone()
                }
            } else {
                w.title.clone()
            };
            self.osd.show_channel(w.channel_number, &w.callsign, &sub, self.s.mono);
        } else if let Some(cur) = self.current_channel {
            self.osd.show_channel(cur, "TV", "", self.s.mono);
        } else {
            self.osd.show_action("VIDEO INPUT");
        }
        if let Some(p) = self.big_mpv_player() {
            let (dur, paused) = {
                let sh = p.shared.lock().unwrap();
                (sh.duration, sh.paused)
            };
            if dur > 1.0 {
                let lbl = if self.vcr_shuttle_speed != 0.0 {
                    Self::vcr_shuttle_label(self.vcr_shuttle_speed)
                } else if paused {
                    "PAUSE ||"
                } else {
                    "PLAY >"
                };
                self.show_video_progress_osd(lbl, None);
            }
        }
    }

    fn pick_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.folders.add_root(path.to_string_lossy().to_string());
        }
    }

    fn pick_channel_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            let p_str = path.to_string_lossy().to_string();
            if self.ch_mgr.add_name.trim().is_empty() {
                if let Some(base) = path.file_name().and_then(|n| n.to_str()) {
                    self.ch_mgr.add_name = base.to_string();
                }
            }
            self.ch_mgr.add_path = p_str;
        }
    }

    fn pick_m3u_playlist(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("M3U / M3U8 Playlists", &["m3u", "m3u8"])
            .add_filter("All files", &["*"])
            .pick_file()
        {
            let label = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Playlist").to_string();
            self.m3u.add_playlist(path.to_string_lossy().to_string(), label);
        }
    }

    fn pick_rom_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Game ROMs", retro::ROM_EXTS)
            .add_filter("All files", &["*"])
            .pick_file()
        {
            let p = path.to_string_lossy().to_string();
            let core_hint = if self.retro_selected_core.is_empty() {
                None
            } else {
                Some(self.retro_selected_core.clone())
            };
            self.launch_rom_on_console_channel(&p, core_hint.as_deref());
        }
    }

    fn pick_rom_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.retro.add_rom_dir(path.to_string_lossy().to_string());
            self.rebuild_lineup();
        }
    }

    fn launch_rom_on_console_channel(&mut self, rom_path: &str, core_hint: Option<&str>) {
        let ch_num = self.retro.cfg.channel_number.max(2);
        let url = retro::make_retro_url(rom_path, core_hint);
        let title = std::path::Path::new(rom_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Cartridge")
            .to_string();
        self.guide.active = false;
        self.guide.close_picker();
        self.current_channel = Some(ch_num);
        self.sim.switch_channel();
        self.apply_channel_profile("game", None);
        self.start_video_at(url, 0.0);
        self.video_name = format!("CH {:02} GAME · {title}", ch_num);
        self.osd.show_channel(ch_num, "GAME", &title, self.s.mono);
    }

    fn retro_gamepad_selector(&mut self, ui: &mut egui::Ui, id_salt: &str) {
        let cur = self.retro.cfg.gamepad_device.clone();
        let cur_label = if cur.is_empty() {
            "Auto (all gamepads)".to_string()
        } else {
            self.retro
                .gamepads
                .iter()
                .find(|g| g.id == cur || g.path == cur)
                .map(|g| g.display_label())
                .unwrap_or_else(|| format!("{cur} (disconnected)"))
        };
        let mut chosen: Option<String> = None;
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label("Controller");
            let cb_w = (ui.available_width() - 34.0).clamp(115.0, 260.0);
            egui::ComboBox::from_id_salt(id_salt)
                .selected_text(cur_label)
                .width(cb_w)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(cur.is_empty(), "Auto (all gamepads)")
                        .on_hover_text("Automatically uses all connected gamepads and skips RGB/LED/mouse HID devices.")
                        .clicked()
                    {
                        chosen = Some(String::new());
                    }
                    let real_gps: Vec<_> = self.retro.gamepads.iter().filter(|g| g.is_gamepad).cloned().collect();
                    let other_gps: Vec<_> = self.retro.gamepads.iter().filter(|g| !g.is_gamepad).cloned().collect();
                    if !real_gps.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Detected gamepads").weak().small());
                        for g in &real_gps {
                            let sel = cur == g.id || cur == g.path;
                            if ui.selectable_label(sel, g.display_label()).clicked() {
                                chosen = Some(g.id.clone());
                            }
                        }
                    }
                    if !other_gps.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Other js* devices (non-gamepad)").weak().small());
                        for g in &other_gps {
                            let sel = cur == g.id || cur == g.path;
                            if ui.selectable_label(sel, g.display_label()).clicked() {
                                chosen = Some(g.id.clone());
                            }
                        }
                    }
                });
            if ui
                .small_button("↻")
                .on_hover_text("Rescan connected USB/Bluetooth controllers")
                .clicked()
            {
                refresh = true;
            }
        });
        if refresh {
            self.retro.refresh_gamepads();
        }
        if let Some(dev) = chosen {
            let osd_name = if dev.is_empty() {
                "AUTO GAMEPADS".to_string()
            } else {
                self.retro
                    .gamepads
                    .iter()
                    .find(|g| g.id == dev)
                    .map(|g| if g.name.is_empty() { g.id.clone() } else { g.name.clone() })
                    .unwrap_or_else(|| dev.clone())
            };
            self.retro.set_gamepad_device(dev.clone());
            self.ui_gamepad.set_selected(dev.clone());
            if let Some(rp) = &self.retro_player {
                rp.set_gamepad(dev.clone());
            }
            if let Some(wp) = &self.web_player {
                wp.set_gamepad(dev);
            }
            self.osd.show_action(&format!("PAD: {osd_name}"));
        }
    }

    fn render_retro_action_bar(
        ui: &mut egui::Ui,
        rp: &RetroPlayer,
        paused: bool,
        powered_on: bool,
        cart_state: retro::CartState,
        state_slot: u8,
        fast_forward: bool,
    ) -> bool {
        let mut eject = false;
        // Row 1: Physical Console Front Panel (Power, Reset, Cartridge Pull / Tilt)
        ui.horizontal_wrapped(|ui| {
            let pwr_txt = if powered_on {
                RichText::new("● Power (F9)").color(Color32::from_rgb(255, 110, 100)).strong()
            } else {
                RichText::new("○ Power (F9)").weak()
            };
            if ui
                .small_button(pwr_txt)
                .on_hover_text("Flip the console POWER switch (cold off / cold boot)")
                .clicked()
            {
                rp.power_toggle();
            }
            if ui
                .add_enabled(powered_on, egui::Button::new("Reset (F1)").small())
                .on_hover_text("Press the console RESET button (warm reset)")
                .clicked()
            {
                rp.reset();
            }
            let cart_lbl = match cart_state {
                retro::CartState::Pulled => RichText::new("Re-seat (F8)").color(Color32::from_rgb(250, 200, 96)).strong(),
                retro::CartState::Tilted => RichText::new("Pull Cart (F8)").color(Color32::from_rgb(248, 150, 110)),
                retro::CartState::Seated => RichText::new("Pull Cart (F8)"),
            };
            if ui
                .small_button(cart_lbl)
                .on_hover_text("Physically pull or re-seat the cartridge while powered on/off")
                .clicked()
            {
                rp.pull_cart_toggle();
            }
            let tilt_lbl = if cart_state == retro::CartState::Tilted {
                RichText::new("Nudge (⇧F8)").color(Color32::from_rgb(248, 178, 96))
            } else {
                RichText::new("Tilt (⇧F8)")
            };
            if ui
                .small_button(tilt_lbl)
                .on_hover_text("Tilt the cartridge (crooked/dirty 72-pin connector glitches)")
                .clicked()
            {
                rp.tilt_cart();
            }
        });
        // Row 2: Save States (Slots 0–9) & RetroArch Controls
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(powered_on, egui::Button::new("Save (F2)").small())
                .on_hover_text("Save state to active slot (F2)")
                .clicked()
            {
                rp.save_state();
            }
            if ui
                .small_button("Load (F4)")
                .on_hover_text("Load state from active slot (F4)")
                .clicked()
            {
                rp.load_state();
            }
            if ui.small_button("◀").on_hover_text("Previous save slot (F6)").clicked() {
                rp.change_slot(-1);
            }
            ui.label(RichText::new(format!("S{state_slot}")).monospace().small().strong())
                .on_hover_text("Active save-state slot (F6 / F7 to switch 0–9)");
            if ui.small_button("▶").on_hover_text("Next save slot (F7)").clicked() {
                rp.change_slot(1);
            }
            if ui
                .add_enabled(powered_on, egui::Button::new(if paused { "Resume (F3)" } else { "Pause (F3)" }).small())
                .clicked()
            {
                rp.toggle_pause();
            }
            if ui
                .add_enabled(powered_on, egui::Button::new("Step (⇧F3)").small())
                .on_hover_text("Frame advance 1 exact frame (Shift+F3)")
                .clicked()
            {
                rp.frame_step();
            }
            let ff_lbl = if fast_forward {
                RichText::new("FF 3× (F10)").color(Color32::from_rgb(124, 242, 166)).strong()
            } else {
                RichText::new("FF (F10)")
            };
            if ui
                .add_enabled(powered_on, egui::Button::new(ff_lbl).small())
                .on_hover_text("Toggle 3× fast-forward (F10)")
                .clicked()
            {
                rp.toggle_fast_forward();
            }
            if ui.small_button("Eject").on_hover_text("Unload cartridge & return to standby").clicked() {
                eject = true;
            }
        });
        eject
    }

    fn retro_running_controls(&mut self, ui: &mut egui::Ui) {
        let Some(rp) = &self.retro_player else { return };
        let (gname, cname, status, active_gp, paused, running, powered_on, cart_state, state_slot, fast_forward) = {
            let sh = rp.shared.lock().unwrap();
            (
                sh.game_name.clone(),
                sh.core_name.clone(),
                sh.status.clone(),
                sh.active_gamepad.clone(),
                sh.paused,
                sh.running,
                sh.powered_on,
                sh.cart_state,
                sh.state_slot,
                sh.fast_forward,
            )
        };
        let hdr = if running {
            format!("Game Console · {gname}")
        } else {
            format!("Game Console (CH {:02})", self.retro.cfg.channel_number.max(2))
        };
        egui::CollapsingHeader::new(RichText::new(hdr).strong().color(Color32::from_rgb(138, 240, 178)))
            .id_salt("retro_running_menu")
            .default_open(true)
            .show(ui, |ui| {
                if !cname.is_empty() {
                    ui.label(RichText::new(format!("{status}")).weak().small());
                } else if !status.is_empty() {
                    ui.label(RichText::new(status).weak().small());
                }
                self.retro_gamepad_selector(ui, "retro_gp_running");
                if running && !active_gp.is_empty() {
                    ui.label(
                        RichText::new(format!("Active: {active_gp}"))
                            .small()
                            .color(Color32::from_rgb(156, 224, 186)),
                    );
                }
                let mut eject = false;
                if let Some(rp) = &self.retro_player {
                    ui.add_space(2.0);
                    if running {
                        eject = Self::render_retro_action_bar(
                            ui,
                            rp,
                            paused,
                            powered_on,
                            cart_state,
                            state_slot,
                            fast_forward,
                        );
                    } else if ui.small_button("Load ROM…").clicked() {
                        self.message = "pickrom".into();
                    }
                }
                if eject {
                    self.retro_player = None;
                }
            });
        ui.separator();
    }

    fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.settings_open = true;
    }

    fn render_preset_picker(&self, ui: &mut egui::Ui, id: &str, value: &mut String, width: f32) {
        let sel_text = if value.trim().is_empty() {
            "(Default TV look)".to_string()
        } else {
            value.clone()
        };
        egui::ComboBox::from_id_salt(id)
            .selected_text(&sel_text)
            .width(width)
            .show_ui(ui, |ui| {
                if ui.selectable_label(value.trim().is_empty(), "(Default TV look)").clicked() {
                    value.clear();
                }
                if !self.user_presets.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Saved presets").weak().small());
                    for p in &self.user_presets {
                        if ui.selectable_label(value.eq_ignore_ascii_case(&p.name), &p.name).clicked() {
                            *value = p.name.clone();
                        }
                    }
                }
                ui.separator();
                ui.label(RichText::new("Built-in presets").weak().small());
                for b in settings::PRESETS {
                    if ui.selectable_label(value.eq_ignore_ascii_case(b), b).clicked() {
                        *value = b.to_string();
                    }
                }
            });
    }

    fn channel_manager_controls(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let add_lbl = if self.ch_mgr.add_open && self.ch_mgr.add_kind != AddChKind::BlockMix {
                "Close Add Form"
            } else {
                "+ Add Channel"
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(add_lbl).strong().color(Color32::from_rgb(138, 240, 178)))
                        .selected(self.ch_mgr.add_open && self.ch_mgr.add_kind != AddChKind::BlockMix),
                )
                .on_hover_text("Add a live stream, YouTube Live URL, web channel, or video folder — no JSON editing needed")
                .clicked()
            {
                if self.ch_mgr.add_open && self.ch_mgr.add_kind != AddChKind::BlockMix {
                    self.ch_mgr.add_open = false;
                } else {
                    self.ch_mgr.add_open = true;
                    if self.ch_mgr.add_kind == AddChKind::BlockMix {
                        self.ch_mgr.add_kind = AddChKind::LiveStream;
                    }
                    self.ch_mgr.add_msg.clear();
                }
            }
            let blk_open = self.ch_mgr.add_open && self.ch_mgr.add_kind == AddChKind::BlockMix;
            if ui
                .add(egui::Button::new("+ Create TV Block").selected(blk_open))
                .on_hover_text("Combine multiple shows from your library into a 24/7 themed channel (e.g. Saturday Morning Cartoons)")
                .clicked()
            {
                if blk_open {
                    self.ch_mgr.add_open = false;
                } else {
                    self.ch_mgr.add_open = true;
                    self.ch_mgr.add_kind = AddChKind::BlockMix;
                    self.ch_mgr.add_msg.clear();
                }
            }
            if ui
                .button("Load Starter Pack")
                .on_hover_text("Adds free channels (WeatherStar 4000+, PICO-8 Arcade, PuzzleScript, NHK World, DW News) without duplicating existing ones")
                .clicked()
            {
                match self.channels_file.install_starter_pack() {
                    Ok(0) => {
                        self.ch_mgr.add_msg = "Starter channels are already in your lineup.".into();
                    }
                    Ok(n) => {
                        self.rebuild_lineup();
                        self.ch_mgr.add_msg = format!("Added {n} free starter channel{} — press G for Guide!", if n == 1 { "" } else { "s" });
                        self.osd.show_action("STARTER PACK ADDED");
                    }
                    Err(e) => self.ch_mgr.add_msg = e,
                }
            }
        });

        if !self.ch_mgr.add_msg.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&self.ch_mgr.add_msg).small().color(Color32::from_rgb(245, 206, 120)));
                if ui.small_button("×").clicked() {
                    self.ch_mgr.add_msg.clear();
                }
            });
        }

        // ---- Visual Add Channel / TV Block Form
        if self.ch_mgr.add_open {
            ui.add_space(4.0);
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(34, 31, 28))
                .stroke(egui::Stroke::new(1.0, Color32::from_rgb(138, 114, 78)))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for k in AddChKind::ALL {
                            if ui.selectable_label(self.ch_mgr.add_kind == k, k.label()).clicked() {
                                self.ch_mgr.add_kind = k;
                                self.ch_mgr.add_msg.clear();
                            }
                        }
                    });
                    ui.separator();

                    // Quick 1-click presets for Website / Arcade
                    if self.ch_mgr.add_kind == AddChKind::WebPage {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Quick picks:").weak().small());
                            if ui.small_button("WeatherStar 4000+").clicked() {
                                self.ch_mgr.add_name = "WeatherStar 4000+".into();
                                self.ch_mgr.add_callsign = "WS4K".into();
                                self.ch_mgr.add_number = "36".into();
                                self.ch_mgr.add_url = web_channel::WEATHERSTAR_PRESET_URL.into();
                            }
                            if ui.small_button("PICO-8 Arcade").clicked() {
                                self.ch_mgr.add_name = "PICO-8 BBS Arcade".into();
                                self.ch_mgr.add_callsign = "PICO8".into();
                                self.ch_mgr.add_number = "70".into();
                                self.ch_mgr.add_url = "https://www.lexaloffle.com/bbs/".into();
                            }
                            if ui.small_button("PuzzleScript Gallery").clicked() {
                                self.ch_mgr.add_name = "PuzzleScript Gallery".into();
                                self.ch_mgr.add_callsign = "PZLS".into();
                                self.ch_mgr.add_number = "71".into();
                                self.ch_mgr.add_url = "https://www.puzzlescript.net/Gallery/index.html".into();
                            }
                        });
                    }

                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.ch_mgr.add_name)
                                .hint_text(match self.ch_mgr.add_kind {
                                    AddChKind::LiveStream => "e.g. Tokyo Live Cam / NASA TV",
                                    AddChKind::WebPage => "e.g. WeatherStar 4000+",
                                    AddChKind::VideoFolder => "e.g. 90s Cartoons",
                                    AddChKind::BlockMix => "e.g. Saturday Morning Cartoons",
                                    AddChKind::SmartQuery => "e.g. New Episodes",
                                })
                                .desired_width(210.0),
                        );
                        ui.label("Ch #");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.ch_mgr.add_number)
                                .hint_text("Auto")
                                .desired_width(48.0),
                        );
                        ui.label("Tag");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.ch_mgr.add_callsign)
                                .hint_text("Auto")
                                .desired_width(58.0),
                        );
                    });

                    match self.ch_mgr.add_kind {
                        AddChKind::LiveStream => {
                            ui.horizontal(|ui| {
                                ui.label("Stream URL");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.ch_mgr.add_url)
                                        .hint_text("YouTube Live link or https://.../stream.m3u8")
                                        .desired_width(340.0),
                                );
                            });
                        }
                        AddChKind::WebPage => {
                            ui.horizontal(|ui| {
                                ui.label("Website URL");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.ch_mgr.add_url)
                                        .hint_text("https://4000.weatherstar.dev or any web page")
                                        .desired_width(340.0),
                                );
                            });
                        }
                        AddChKind::VideoFolder => {
                            ui.horizontal(|ui| {
                                ui.label("Folder");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.ch_mgr.add_path)
                                        .hint_text("/path/to/videos")
                                        .desired_width(280.0),
                                );
                                if ui.button("Browse…").clicked() {
                                    self.message = "pickchfolder".into();
                                }
                            });
                        }
                        AddChKind::BlockMix => {
                            let available_shows: Vec<String> = self
                                .lineup
                                .iter()
                                .filter(|c| {
                                    c.number > 1
                                        && matches!(c.kind, ChannelKind::Series { .. } | ChannelKind::MovieGenre { .. })
                                })
                                .map(|c| c.name.clone())
                                .collect();
                            if !available_shows.is_empty() {
                                ui.label(RichText::new("Pick shows from your library to mix into this channel:").small().weak());
                                egui::ScrollArea::vertical()
                                    .id_salt("ch_mgr_block_shows")
                                    .max_height(110.0)
                                    .show(ui, |ui| {
                                        for show in &available_shows {
                                            let mut checked = self
                                                .ch_mgr
                                                .add_block_shows
                                                .iter()
                                                .any(|s| s.eq_ignore_ascii_case(show));
                                            if ui.checkbox(&mut checked, show).changed() {
                                                if checked {
                                                    self.ch_mgr.add_block_shows.push(show.clone());
                                                } else {
                                                    self.ch_mgr
                                                        .add_block_shows
                                                        .retain(|s| !s.eq_ignore_ascii_case(show));
                                                }
                                            }
                                        }
                                    });
                            } else {
                                ui.label(
                                    RichText::new("Tip: Connect a Local Folder, Jellyfin, or Plex first so your shows appear here, or type show names below.")
                                        .weak()
                                        .small(),
                                );
                            }
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.ch_mgr.add_block_custom_show)
                                        .hint_text("Or type a show name and click Add…")
                                        .desired_width(230.0),
                                );
                                if ui.small_button("Add show").clicked() && !self.ch_mgr.add_block_custom_show.trim().is_empty() {
                                    let s = std::mem::take(&mut self.ch_mgr.add_block_custom_show).trim().to_string();
                                    if !self.ch_mgr.add_block_shows.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                                        self.ch_mgr.add_block_shows.push(s);
                                    }
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.ch_mgr.add_block_shuffle, "Shuffle order")
                                    .on_hover_text("Off = alternate shows cleanly in round-robin order");
                                ui.checkbox(&mut self.ch_mgr.add_block_live, "24/7 Live broadcast clock")
                                    .on_hover_text("Drop in mid-episode like real cable TV (off = play next unwatched from 0:00)");
                                ui.checkbox(&mut self.ch_mgr.add_block_hide_sources, "Hide individual shows")
                                    .on_hover_text("Hide the separate channels for these shows so they only appear in this block");
                            });
                        }
                        AddChKind::SmartQuery => {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Templates:").weak().small());
                                for tmpl in crate::smart_query::SMART_TEMPLATES {
                                    if ui.small_button(tmpl.label).clicked() {
                                        self.ch_mgr.add_name = tmpl.name.into();
                                        self.ch_mgr.add_callsign = tmpl.callsign.into();
                                        self.ch_mgr.add_query = tmpl.query.into();
                                        self.ch_mgr.add_smart_live = tmpl.live;
                                        self.ch_mgr.add_msg.clear();
                                    }
                                }
                            });
                            ui.add(
                                egui::TextEdit::multiline(&mut self.ch_mgr.add_query)
                                    .code_editor()
                                    .desired_rows(4)
                                    .desired_width(410.0)
                                    .hint_text("SELECT * FROM episodes WHERE NOT played AND (added >= -7d OR aired >= -7d) GROUP BY series PICK MIN(season, episode) ORDER BY newest DESC"),
                            );
                            let now_unix = chrono::Utc::now().timestamp();
                            match crate::smart_query::run_query(
                                &self.ch_mgr.add_query,
                                &self.smart_catalog,
                                now_unix,
                                self.smart_shuffle_seed,
                            ) {
                                Ok(rows) => {
                                    ui.label(
                                        RichText::new(format!(
                                            "✓ {} matching item{} right now (catalog: {} items)",
                                            rows.len(),
                                            if rows.len() == 1 { "" } else { "s" },
                                            self.smart_catalog.len()
                                        ))
                                        .small()
                                        .color(Color32::from_rgb(138, 240, 178)),
                                    );
                                    let preview = crate::smart_query::rows_to_media_items(&rows);
                                    for (pi, it) in preview.iter().take(5).enumerate() {
                                        ui.label(
                                            RichText::new(format!("  {}. {}", pi + 1, it.short_label()))
                                                .small()
                                                .weak()
                                                .monospace(),
                                        );
                                    }
                                    if preview.len() > 5 {
                                        ui.label(
                                            RichText::new(format!("  … and {} more", preview.len() - 5))
                                                .small()
                                                .weak(),
                                        );
                                    }
                                }
                                Err(err) => {
                                    ui.label(
                                        RichText::new(format!("SQL error: {err}"))
                                            .small()
                                            .color(Color32::from_rgb(245, 132, 118)),
                                    );
                                }
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.ch_mgr.add_smart_live, "24/7 Live broadcast clock")
                                    .on_hover_text("Off = play from top / next unwatched from 0:00 (recommended for New Episodes). On = drop in mid-video on a 24/7 schedule.");
                                ui.label(RichText::new("Fields ?").small().weak().underline()).on_hover_text(
                                    "Sources: episodes, movies, music, videos, all\n\
                                     Fields: played, unwatched, in_progress, next_up, favorite, special,\n\
                                     added, aired, newest, year, season, episode, runtime, title, series, genre, provider\n\
                                     Ops: = != < <= > >= CONTAINS LIKE IN BETWEEN AND OR NOT\n\
                                     Durations: -7d, -24h, -2w, -30d, NOW() - 7d, 30m, 2h\n\
                                     Grouping: GROUP BY series PICK MIN(season, episode)  |  ONE PER series BY ...",
                                );
                            });
                        }
                    }

                    let mut prof_val = self.ch_mgr.add_profile.clone();
                    ui.horizontal(|ui| {
                        ui.label("TV Look");
                        self.render_preset_picker(ui, "ch_mgr_add_preset", &mut prof_val, 190.0);
                    });
                    self.ch_mgr.add_profile = prof_val;

                    render_badge_editor(ui, "ch_mgr_add_badge", &mut self.ch_mgr.add_badge);

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("Save Channel").strong().color(Color32::from_rgb(138, 240, 178)))
                            .clicked()
                        {
                            let name = self.ch_mgr.add_name.trim().to_string();
                            let num = self.ch_mgr.add_number.trim().parse::<u16>().ok().filter(|&n| n >= 2);
                            let cs = self.ch_mgr.add_callsign.trim().to_string();
                            let prof = if self.ch_mgr.add_profile.trim().is_empty() {
                                None
                            } else {
                                Some(self.ch_mgr.add_profile.trim().to_string())
                            };
                            let mut err: Option<String> = None;
                            let def_opt: Option<channels_file::FileChannelDef> = match self.ch_mgr.add_kind {
                                AddChKind::LiveStream => {
                                    let u = self.ch_mgr.add_url.trim().to_string();
                                    if name.is_empty() || u.is_empty() {
                                        err = Some("Enter both a channel name and a stream URL.".into());
                                        None
                                    } else {
                                        Some(channels_file::FileChannelDef {
                                            number: num,
                                            id: String::new(),
                                            name,
                                            callsign: cs,
                                            kind: "live".into(),
                                            query: String::new(),
                                            channel_type: "live".into(),
                                            profile: prof,
                                            stream_url: u,
                                            path: String::new(),
                                            group: "Live".into(),
                                            genre: String::new(),
                                            now_title: String::new(),
                                            overview: String::new(),
                                            artwork_url: String::new(),
                                            is_favorite: false,
                                            enabled: true,
                                            items: Vec::new(),
                                            shows: Vec::new(),
                                            genres: Vec::new(),
                                            mode: String::new(),
                                            live: Some(true),
                                            hide_sources: false,
                                            badge: self.ch_mgr.add_badge.to_opt(),
                                            stinger: None,
                                        })
                                    }
                                }
                                AddChKind::WebPage => {
                                    let raw_u = self.ch_mgr.add_url.trim().to_string();
                                    if name.is_empty() || raw_u.is_empty() {
                                        err = Some("Enter both a channel name and a website URL.".into());
                                        None
                                    } else {
                                        let kind = if web_channel::is_pico8_gallery_url(&raw_u) {
                                            "pico8"
                                        } else if web_channel::is_puzzlescript_gallery_url(&raw_u) {
                                            "puzzlescript"
                                        } else {
                                            "web"
                                        };
                                        let u = if kind == "web" {
                                            web_channel::ensure_web_prefix(&raw_u)
                                        } else {
                                            raw_u
                                        };
                                        Some(channels_file::FileChannelDef {
                                            number: num,
                                            id: String::new(),
                                            name,
                                            callsign: cs,
                                            kind: kind.into(),
                                            query: String::new(),
                                            channel_type: "web".into(),
                                            profile: prof,
                                            stream_url: u,
                                            path: String::new(),
                                            group: "Web".into(),
                                            genre: String::new(),
                                            now_title: String::new(),
                                            overview: String::new(),
                                            artwork_url: String::new(),
                                            is_favorite: false,
                                            enabled: true,
                                            items: Vec::new(),
                                            shows: Vec::new(),
                                            genres: Vec::new(),
                                            mode: String::new(),
                                            live: Some(true),
                                            hide_sources: false,
                                            badge: self.ch_mgr.add_badge.to_opt(),
                                            stinger: None,
                                        })
                                    }
                                }
                                AddChKind::VideoFolder => {
                                    let p = self.ch_mgr.add_path.trim().to_string();
                                    if p.is_empty() {
                                        err = Some("Pick or enter a folder path.".into());
                                        None
                                    } else {
                                        let folder_name = if name.is_empty() {
                                            std::path::Path::new(&p)
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("Local Videos")
                                                .to_string()
                                        } else {
                                            name
                                        };
                                        Some(channels_file::FileChannelDef {
                                            number: num,
                                            id: String::new(),
                                            name: folder_name,
                                            callsign: cs,
                                            kind: "folder".into(),
                                            query: String::new(),
                                            channel_type: "series".into(),
                                            profile: prof,
                                            stream_url: String::new(),
                                            path: p,
                                            group: String::new(),
                                            genre: String::new(),
                                            now_title: String::new(),
                                            overview: String::new(),
                                            artwork_url: String::new(),
                                            is_favorite: false,
                                            enabled: true,
                                            items: Vec::new(),
                                            shows: Vec::new(),
                                            genres: Vec::new(),
                                            mode: String::new(),
                                            live: Some(true),
                                            hide_sources: false,
                                            badge: self.ch_mgr.add_badge.to_opt(),
                                            stinger: None,
                                        })
                                    }
                                }
                                AddChKind::BlockMix => {
                                    if name.is_empty() || self.ch_mgr.add_block_shows.is_empty() {
                                        err = Some("Give the block a name and select at least one show.".into());
                                        None
                                    } else {
                                        Some(channels_file::FileChannelDef {
                                            number: num,
                                            id: String::new(),
                                            name,
                                            callsign: cs,
                                            kind: "block".into(),
                                            query: String::new(),
                                            channel_type: "series".into(),
                                            profile: prof,
                                            stream_url: String::new(),
                                            path: String::new(),
                                            group: "Blocks".into(),
                                            genre: String::new(),
                                            now_title: String::new(),
                                            overview: String::new(),
                                            artwork_url: String::new(),
                                            is_favorite: false,
                                            enabled: true,
                                            items: Vec::new(),
                                            shows: self.ch_mgr.add_block_shows.clone(),
                                            genres: Vec::new(),
                                            mode: if self.ch_mgr.add_block_shuffle { "shuffle" } else { "alternate" }.into(),
                                            live: Some(self.ch_mgr.add_block_live),
                                            hide_sources: self.ch_mgr.add_block_hide_sources,
                                            badge: self.ch_mgr.add_badge.to_opt(),
                                            stinger: None,
                                        })
                                    }
                                }
                                AddChKind::SmartQuery => {
                                    let q = self.ch_mgr.add_query.trim().to_string();
                                    if name.is_empty() {
                                        err = Some("Give the smart channel a name.".into());
                                        None
                                    } else if let Err(parse_err) = crate::smart_query::parse_query(&q) {
                                        err = Some(format!("SQL query error: {parse_err}"));
                                        None
                                    } else {
                                        Some(channels_file::FileChannelDef {
                                            number: num,
                                            id: String::new(),
                                            name,
                                            callsign: cs,
                                            kind: "smart".into(),
                                            query: q,
                                            channel_type: String::new(),
                                            profile: prof,
                                            stream_url: String::new(),
                                            path: String::new(),
                                            group: "Smart".into(),
                                            genre: String::new(),
                                            now_title: String::new(),
                                            overview: String::new(),
                                            artwork_url: String::new(),
                                            is_favorite: false,
                                            enabled: true,
                                            items: Vec::new(),
                                            shows: Vec::new(),
                                            genres: Vec::new(),
                                            mode: "smart".into(),
                                            live: Some(self.ch_mgr.add_smart_live),
                                            hide_sources: false,
                                            badge: self.ch_mgr.add_badge.to_opt(),
                                            stinger: None,
                                        })
                                    }
                                }
                            };
                            if let Some(e) = err {
                                self.ch_mgr.add_msg = e;
                            } else if let Some(def) = def_opt {
                                match self.channels_file.upsert_inline_channel(None, def) {
                                    Ok(()) => {
                                        self.rebuild_lineup();
                                        self.osd.show_action("CHANNEL ADDED");
                                        self.ch_mgr.add_open = false;
                                        self.ch_mgr.add_name.clear();
                                        self.ch_mgr.add_callsign.clear();
                                        self.ch_mgr.add_number.clear();
                                        self.ch_mgr.add_url.clear();
                                        self.ch_mgr.add_path.clear();
                                        self.ch_mgr.add_profile.clear();
                                        self.ch_mgr.add_badge = BadgeDraft::default();
                                        self.ch_mgr.add_block_shows.clear();
                                        self.ch_mgr.add_msg = "Channel added to your lineup!".into();
                                    }
                                    Err(e) => self.ch_mgr.add_msg = e,
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.ch_mgr.add_open = false;
                        }
                    });
                });
        }

        // ---- Visual Channel Lineup Manager (Pin #, Rename, Assign TV Look, Hide/Unhide)
        let ch_count = self.lineup.iter().filter(|c| c.number > 1).count();
        let hidden_manual_count = self.channels_file.cfg.overrides.iter().filter(|r| r.hidden).count();
        let empty_auto_hidden: Vec<(String, String)> = self
            .raw_provider_channels()
            .into_iter()
            .filter(|ch| {
                Self::is_empty_channel(ch)
                    && !self
                        .channels_file
                        .cfg
                        .overrides
                        .iter()
                        .any(|r| r.hidden && channels_file::rule_matches_channel(r, ch))
            })
            .map(|ch| (ch.name.clone(), ch.provider_id.clone()))
            .collect();
        let hidden_count = hidden_manual_count + empty_auto_hidden.len();
        let mgr_hdr = if hidden_count > 0 {
            format!("Manage Channel Lineup ({ch_count} active · {hidden_count} hidden)")
        } else {
            format!("Manage Channel Lineup ({ch_count} channels)")
        };
        egui::CollapsingHeader::new(RichText::new(mgr_hdr).strong().small())
            .id_salt("src_channel_manager")
            .default_open(ch_count > 0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ch_mgr.search)
                            .hint_text("Filter channels…")
                            .desired_width(200.0),
                    );
                    if !self.ch_mgr.search.is_empty() && ui.small_button("×").clicked() {
                        self.ch_mgr.search.clear();
                    }
                    if hidden_count > 0 {
                        ui.checkbox(&mut self.ch_mgr.show_hidden, format!("Show hidden ({hidden_count})"));
                    }
                });

                let q = self.ch_mgr.search.trim().to_ascii_lowercase();
                let channels_snap: Vec<Channel> = self
                    .lineup
                    .iter()
                    .filter(|c| c.number > 1)
                    .filter(|c| {
                        q.is_empty()
                            || c.name.to_ascii_lowercase().contains(&q)
                            || c.callsign.to_ascii_lowercase().contains(&q)
                            || format!("{:02}", c.number).contains(&q)
                    })
                    .cloned()
                    .collect();

                let mut tune_req: Option<u16> = None;
                let mut pip_req: Option<u16> = None;
                let mut hide_req: Option<(String, String, String)> = None;
                let mut unhide_req: Option<(String, String)> = None;
                let mut save_edit = false;
                let mut delete_inline_req: Option<usize> = None;

                egui::ScrollArea::vertical()
                    .id_salt("ch_mgr_list_scroll")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        if channels_snap.is_empty() {
                            ui.label(
                                RichText::new("No channels yet. Click \"+ Add Channel\" or \"Load Starter Pack\" above, or connect a source below.")
                                    .weak()
                                    .small(),
                            );
                        }
                        for ch in &channels_snap {
                            let row_key = format!("{}:{}", ch.provider_id, ch.source_key);
                            let is_editing = self.ch_mgr.edit_key.as_deref() == Some(row_key.as_str());
                            let badge = provider::source_badge(&ch.provider_id);

                            // Find matching inline channels.json index (inline channels & TV Blocks)
                            let is_block = matches!(ch.kind, ChannelKind::Block { .. });
                            let inline_idx = if ch.provider_id == "channels" || is_block {
                                self.channels_file.cfg.channels.iter().enumerate().position(|(idx, def)| {
                                    let expected_id = if def.id.trim().is_empty() {
                                        format!("cfg:{idx}:{}", if def.name.trim().is_empty() { "ch" } else { def.name.trim() })
                                    } else {
                                        format!("cfg:{}", def.id.trim())
                                    };
                                    let block_id = format!("cfg:block:{idx}:{}", def.name.trim());
                                    let smart_id = if def.id.trim().is_empty() {
                                        format!("smart:{idx}:{}", def.name.trim())
                                    } else {
                                        format!("smart:{}", def.id.trim())
                                    };
                                    ch.source_key == expected_id
                                        || ch.source_key == block_id
                                        || ch.source_key == smart_id
                                        || def.name.eq_ignore_ascii_case(&ch.name)
                                })
                            } else {
                                None
                            };

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("CH {:02}", ch.number))
                                        .monospace()
                                        .strong()
                                        .small()
                                        .color(Color32::from_rgb(242, 198, 108)),
                                );
                                ui.label(RichText::new(format!("{:<5}", ch.callsign)).monospace().small().weak());
                                ui.label(RichText::new(&ch.name).small());
                                ui.label(RichText::new(format!("[{badge}]")).small().weak());
                                if ch.badge.is_some() {
                                    ui.label(
                                        RichText::new("[BUG]")
                                            .small()
                                            .monospace()
                                            .color(Color32::from_rgb(245, 206, 106)),
                                    )
                                    .on_hover_text("Corner network badge enabled");
                                }
                                if let Some(ref prof) = ch.profile_override {
                                    ui.label(
                                        RichText::new(format!("· {prof}"))
                                            .small()
                                            .color(Color32::from_rgb(138, 220, 238)),
                                    );
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .small_button("Hide")
                                        .on_hover_text("Hide this channel from your Guide")
                                        .clicked()
                                    {
                                        hide_req = Some((ch.source_key.clone(), ch.provider_id.clone(), ch.name.clone()));
                                    }
                                    if ui
                                        .add(egui::Button::new(if is_editing { "Close" } else { "Edit" }).selected(is_editing).small())
                                        .on_hover_text("Pin channel #, rename, or pick a TV preset for this channel")
                                        .clicked()
                                    {
                                        if is_editing {
                                            self.ch_mgr.edit_key = None;
                                        } else {
                                            self.ch_mgr.edit_key = Some(row_key.clone());
                                            self.ch_mgr.edit_inline_idx = inline_idx;
                                            self.ch_mgr.edit_match_text = ch.source_key.clone();
                                            self.ch_mgr.edit_provider = ch.provider_id.clone();
                                            if let Some(i) = inline_idx {
                                                let def = &self.channels_file.cfg.channels[i];
                                                self.ch_mgr.edit_number = def.number.map(|n| n.to_string()).unwrap_or_default();
                                                self.ch_mgr.edit_name = def.name.clone();
                                                self.ch_mgr.edit_callsign = def.callsign.clone();
                                                self.ch_mgr.edit_profile = def.profile.clone().unwrap_or_default();
                                                self.ch_mgr.edit_badge = BadgeDraft::from_opt(def.badge.as_ref());
                                                self.ch_mgr.edit_url = def.stream_url.clone();
                                                self.ch_mgr.edit_path = def.path.clone();
                                                self.ch_mgr.edit_stinger = def.stinger.clone().unwrap_or_default();
                                                self.ch_mgr.edit_is_smart = def.is_smart();
                                                self.ch_mgr.edit_query = def.query.clone();
                                                self.ch_mgr.edit_smart_live = def.is_live_clock();
                                                self.ch_mgr.edit_hidden = !def.enabled;
                                            } else {
                                                let existing_ov = self
                                                    .channels_file
                                                    .find_override(&ch.source_key, &ch.provider_id)
                                                    .cloned();
                                                self.ch_mgr.edit_number = existing_ov
                                                    .as_ref()
                                                    .and_then(|o| o.number)
                                                    .map(|n| n.to_string())
                                                    .unwrap_or_default();
                                                self.ch_mgr.edit_name = existing_ov
                                                    .as_ref()
                                                    .and_then(|o| o.name.clone())
                                                    .unwrap_or_else(|| ch.name.clone());
                                                self.ch_mgr.edit_callsign = existing_ov
                                                    .as_ref()
                                                    .and_then(|o| o.callsign.clone())
                                                    .unwrap_or_else(|| ch.callsign.clone());
                                                self.ch_mgr.edit_profile = existing_ov
                                                    .as_ref()
                                                    .and_then(|o| o.profile.clone())
                                                    .or_else(|| ch.profile_override.clone())
                                                    .unwrap_or_default();
                                                self.ch_mgr.edit_badge = BadgeDraft::from_opt(
                                                    existing_ov
                                                        .as_ref()
                                                        .and_then(|o| o.badge.as_ref())
                                                        .or(ch.badge.as_ref()),
                                                );
                                                self.ch_mgr.edit_url.clear();
                                                self.ch_mgr.edit_path.clear();
                                                self.ch_mgr.edit_is_smart = false;
                                                self.ch_mgr.edit_query.clear();
                                                self.ch_mgr.edit_smart_live = false;
                                                self.ch_mgr.edit_stinger = existing_ov
                                                    .as_ref()
                                                    .and_then(|o| o.stinger.clone())
                                                    .or_else(|| {
                                                        if ch.provider_id == "music_video" {
                                                            self.music_video
                                                                .cfg
                                                                .channels
                                                                .iter()
                                                                .find(|s| format!("music_video:{}", s.id) == ch.source_key)
                                                                .map(|s| s.stinger_path.clone())
                                                        } else {
                                                            None
                                                        }
                                                    })
                                                    .unwrap_or_default();
                                                self.ch_mgr.edit_hidden = existing_ov.as_ref().is_some_and(|o| o.hidden);
                                            }
                                        }
                                    }
                                    if Self::channel_supports_pip(ch)
                                        && ui
                                            .small_button("PiP")
                                            .on_hover_text("Play this channel in the Picture-in-Picture corner")
                                            .clicked()
                                    {
                                        pip_req = Some(ch.number);
                                    }
                                    if ui.small_button("Tune").clicked() {
                                        tune_req = Some(ch.number);
                                    }
                                });
                            });

                            if is_editing {
                                egui::Frame::group(ui.style())
                                    .fill(Color32::from_rgb(36, 33, 30))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label("Ch #");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.ch_mgr.edit_number)
                                                    .hint_text("Auto")
                                                    .desired_width(48.0),
                                            );
                                            ui.label("Name");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.ch_mgr.edit_name)
                                                    .desired_width(175.0),
                                            );
                                            ui.label("Tag");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.ch_mgr.edit_callsign)
                                                    .desired_width(54.0),
                                            );
                                        });
                                        if self.ch_mgr.edit_inline_idx.is_some() {
                                            if !self.ch_mgr.edit_url.is_empty() {
                                                ui.horizontal(|ui| {
                                                    ui.label("URL");
                                                    ui.add(
                                                        egui::TextEdit::singleline(&mut self.ch_mgr.edit_url)
                                                            .desired_width(330.0),
                                                    );
                                                });
                                            }
                                            if !self.ch_mgr.edit_path.is_empty() {
                                                ui.horizontal(|ui| {
                                                    ui.label("Folder");
                                                    ui.add(
                                                        egui::TextEdit::singleline(&mut self.ch_mgr.edit_path)
                                                            .desired_width(320.0),
                                                    );
                                                });
                                            }
                                            if self.ch_mgr.edit_is_smart {
                                                ui.label(RichText::new("SQL Query").small().weak());
                                                ui.add(
                                                    egui::TextEdit::multiline(&mut self.ch_mgr.edit_query)
                                                        .code_editor()
                                                        .desired_rows(4)
                                                        .desired_width(385.0),
                                                );
                                                let now_unix = chrono::Utc::now().timestamp();
                                                match crate::smart_query::run_query(
                                                    &self.ch_mgr.edit_query,
                                                    &self.smart_catalog,
                                                    now_unix,
                                                    self.smart_shuffle_seed,
                                                ) {
                                                    Ok(rows) => {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "✓ {} match{}",
                                                                rows.len(),
                                                                if rows.len() == 1 { "" } else { "es" }
                                                            ))
                                                            .small()
                                                            .color(Color32::from_rgb(138, 240, 178)),
                                                        );
                                                    }
                                                    Err(err) => {
                                                        ui.label(
                                                            RichText::new(format!("SQL error: {err}"))
                                                                .small()
                                                                .color(Color32::from_rgb(245, 132, 118)),
                                                        );
                                                    }
                                                }
                                                ui.checkbox(&mut self.ch_mgr.edit_smart_live, "24/7 Live broadcast clock");
                                            }
                                        }
                                        let mut edit_prof = self.ch_mgr.edit_profile.clone();
                                        ui.horizontal(|ui| {
                                            ui.label("TV Look");
                                            self.render_preset_picker(ui, "ch_mgr_edit_preset", &mut edit_prof, 185.0);
                                        });
                                        self.ch_mgr.edit_profile = edit_prof;
                                        render_badge_editor(ui, "ch_mgr_edit_badge", &mut self.ch_mgr.edit_badge);
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new("Stinger").small())
                                                .on_hover_text("Local video file or folder of station-ID bumpers played when tuning into this channel");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.ch_mgr.edit_stinger)
                                                    .hint_text("Optional bumper clip or folder…")
                                                    .desired_width(215.0),
                                            );
                                            if ui.small_button("Browse…").on_hover_text("Pick a single stinger video file").clicked() {
                                                if let Some(p) = rfd::FileDialog::new()
                                                    .add_filter("Video", &["mp4", "webm", "mkv", "mov", "avi", "ts", "m4v"])
                                                    .pick_file()
                                                {
                                                    self.ch_mgr.edit_stinger = p.to_string_lossy().to_string();
                                                }
                                            }
                                            if ui.small_button("Folder…").on_hover_text("Pick a folder of stinger clips to rotate randomly on tune-in").clicked() {
                                                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                                    self.ch_mgr.edit_stinger = p.to_string_lossy().to_string();
                                                }
                                            }
                                            if !self.ch_mgr.edit_stinger.is_empty() && ui.small_button("×").clicked() {
                                                self.ch_mgr.edit_stinger.clear();
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            if ui
                                                .button(RichText::new("Save").strong().color(Color32::from_rgb(138, 240, 178)))
                                                .clicked()
                                            {
                                                save_edit = true;
                                            }
                                            if let Some(i) = self.ch_mgr.edit_inline_idx {
                                                if ui
                                                    .button(RichText::new("Delete").color(Color32::from_rgb(242, 132, 120)))
                                                    .clicked()
                                                {
                                                    delete_inline_req = Some(i);
                                                }
                                            }
                                        });
                                    });
                            }
                        }

                        if self.ch_mgr.show_hidden && hidden_count > 0 {
                            ui.separator();
                            if hidden_manual_count > 0 {
                                ui.label(RichText::new("Hidden channels").weak().small().strong());
                                let hidden_rules: Vec<(String, String, String)> = self
                                    .channels_file
                                    .cfg
                                    .overrides
                                    .iter()
                                    .filter(|r| r.hidden)
                                    .map(|r| {
                                        let label = self.resolve_hidden_rule_label(r);
                                        (r.match_text.clone(), r.provider.clone(), label)
                                    })
                                    .collect();
                                for (m, p, label) in hidden_rules {
                                    let prov_badge = if p.trim().is_empty() {
                                        "Any".to_string()
                                    } else {
                                        provider::source_badge(&p).to_string()
                                    };
                                    ui.horizontal(|ui| {
                                        let lbl = ui.label(
                                            RichText::new(format!("{label}  [{prov_badge}]")).weak().small(),
                                        );
                                        if label != m {
                                            lbl.on_hover_text(format!("Match ID: {m}"));
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.small_button("Unhide").clicked() {
                                                unhide_req = Some((m, p));
                                            }
                                        });
                                    });
                                }
                            }
                            if !empty_auto_hidden.is_empty() {
                                if hidden_manual_count > 0 {
                                    ui.add_space(4.0);
                                }
                                ui.label(
                                    RichText::new(format!(
                                        "Auto-hidden (0 episodes available · {})",
                                        empty_auto_hidden.len()
                                    ))
                                    .weak()
                                    .small()
                                    .strong(),
                                );
                                for (name, prov) in &empty_auto_hidden {
                                    let prov_badge = provider::source_badge(prov);
                                    ui.label(
                                        RichText::new(format!("{name}  [{prov_badge} · 0 episodes]"))
                                            .weak()
                                            .small(),
                                    );
                                }
                            }
                        }
                    });

                if let Some(n) = tune_req {
                    self.tune_channel(n);
                }
                if let Some(n) = pip_req {
                    self.start_pip_channel(n);
                }
                if let Some((m, p, dn)) = hide_req {
                    let _ = self.channels_file.set_channel_hidden(&m, &p, true, Some(&dn));
                    self.rebuild_lineup();
                    self.osd.show_action("CHANNEL HIDDEN");
                }
                if let Some((m, p)) = unhide_req {
                    let _ = self.channels_file.set_channel_hidden(&m, &p, false, None);
                    self.rebuild_lineup();
                    self.osd.show_action("CHANNEL RESTORED");
                }
                if let Some(idx) = delete_inline_req {
                    let _ = self.channels_file.remove_inline_channel(idx);
                    self.ch_mgr.edit_key = None;
                    self.rebuild_lineup();
                    self.osd.show_action("CHANNEL REMOVED");
                }
                if save_edit {
                    let num = self.ch_mgr.edit_number.trim().parse::<u16>().ok().filter(|&n| n >= 2);
                    let prof = if self.ch_mgr.edit_profile.trim().is_empty() {
                        None
                    } else {
                        Some(self.ch_mgr.edit_profile.trim().to_string())
                    };
                    if let Some(idx) = self.ch_mgr.edit_inline_idx {
                        if let Some(mut def) = self.channels_file.cfg.channels.get(idx).cloned() {
                            def.number = num;
                            if !self.ch_mgr.edit_name.trim().is_empty() {
                                def.name = self.ch_mgr.edit_name.trim().to_string();
                            }
                            def.callsign = self.ch_mgr.edit_callsign.trim().to_string();
                            def.profile = prof;
                            def.badge = self.ch_mgr.edit_badge.to_opt();
                            def.stinger = (!self.ch_mgr.edit_stinger.trim().is_empty())
                                .then(|| self.ch_mgr.edit_stinger.trim().to_string());
                            if !self.ch_mgr.edit_url.trim().is_empty() {
                                def.stream_url = self.ch_mgr.edit_url.trim().to_string();
                            }
                            if !self.ch_mgr.edit_path.trim().is_empty() {
                                def.path = self.ch_mgr.edit_path.trim().to_string();
                            }
                            if self.ch_mgr.edit_is_smart {
                                def.query = self.ch_mgr.edit_query.trim().to_string();
                                def.live = Some(self.ch_mgr.edit_smart_live);
                            }
                            let _ = self.channels_file.upsert_inline_channel(Some(idx), def);
                        }
                    } else {
                        let stinger_val = (!self.ch_mgr.edit_stinger.trim().is_empty())
                            .then(|| self.ch_mgr.edit_stinger.trim().to_string());
                        let rule = channels_file::ChannelOverride {
                            match_text: self.ch_mgr.edit_match_text.clone(),
                            provider: self.ch_mgr.edit_provider.clone(),
                            kind: String::new(),
                            number: num,
                            name: (!self.ch_mgr.edit_name.trim().is_empty())
                                .then(|| self.ch_mgr.edit_name.trim().to_string()),
                            callsign: (!self.ch_mgr.edit_callsign.trim().is_empty())
                                .then(|| self.ch_mgr.edit_callsign.trim().to_string()),
                            channel_type: None,
                            profile: prof,
                            favorite: None,
                            hidden: self.ch_mgr.edit_hidden,
                            display_name: String::new(),
                            badge: self.ch_mgr.edit_badge.to_opt(),
                            stinger: stinger_val.clone(),
                        };
                        let _ = self.channels_file.upsert_override(rule);
                        // Keep music_videos.json stinger_path in sync when edited from Channel Manager
                        if self.ch_mgr.edit_provider == "music_video" {
                            if let Some(spec_id) = self.ch_mgr.edit_match_text.strip_prefix("music_video:") {
                                self.music_video
                                    .set_stinger_path_by_id(spec_id, stinger_val.as_deref().unwrap_or(""));
                            }
                        }
                    }
                    self.ch_mgr.edit_key = None;
                    self.rebuild_lineup();
                    self.osd.show_action("CHANNEL SAVED");
                }
            });
        ui.separator();
    }

    fn channels_sources_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Build your cable lineup from local video folders, Jellyfin, Plex, free live streams, and interactive web channels.")
                .weak()
                .small(),
        );
        ui.add_space(4.0);
        self.render_startup_destination_picker(ui, "startup_dest_channels");
        self.channel_manager_controls(ui);

        // ---- Unified Guide & On-Air controls (shown whenever any source has channels)
        if self.has_channels() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let lbl = if self.guide.active { "Exit Cable Guide (G)" } else { "Open Cable Guide (G)" };
                        if ui.button(lbl).clicked() {
                            self.toggle_guide();
                        }
                        if ui.small_button("Ch -").clicked() {
                            self.surf_channel(-1);
                        }
                        if ui.small_button("Ch +").clicked() {
                            self.surf_channel(1);
                        }
                        if ui
                            .add_enabled(!self.any_source_busy(), egui::Button::new("Refresh").small())
                            .on_hover_text("Reload channels from all enabled sources (F5 / R in guide)")
                            .clicked()
                        {
                            self.refresh_all_sources();
                        }
                    });
                    let mut cfg_changed = false;
                    if ui
                        .checkbox(&mut self.jellyfin.cfg.favorites_only, "Favorites & Continue Watching only")
                        .changed()
                    {
                        cfg_changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label("Filter");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.jellyfin.cfg.filter_text)
                                    .hint_text("Search channels or source…")
                                    .desired_width(210.0),
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                        if !self.jellyfin.cfg.filter_text.is_empty() && ui.small_button("×").clicked() {
                            self.jellyfin.cfg.filter_text.clear();
                            cfg_changed = true;
                        }
                    });
                    if cfg_changed {
                        let _ = crate::jellyfin::save_config(&self.jellyfin.cfg);
                    }

                    // Active playback quick actions (Mark Watched, Next/Prev Episode, Restart, Episode Picker, Ban Song)
                    if let Some(w) = self.big_watch().cloned() {
                        let ch_num = w.channel_number;
                        let title = w.title.clone();
                        let played = w.marked_played;
                        let is_mv = w.provider_id == "music_video";
                        let badge = provider::source_badge(&w.provider_id);
                        let ch_type = w.channel_type.clone();
                        ui.separator();
                        ui.label(
                            RichText::new(format!("On air [{badge} · {ch_type}]: CH {:02} · {}", ch_num, title))
                                .strong()
                                .small()
                                .color(Color32::from_rgb(138, 240, 178)),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button(if is_mv { "Prev Vid" } else { "Prev Ep" }).on_hover_text("Previous (P)").clicked() {
                                self.step_episode(-1);
                            }
                            if ui.small_button(if is_mv { "Next Vid" } else { "Next Ep" }).on_hover_text("Next (N)").clicked() {
                                self.step_episode(1);
                            }
                            if is_mv {
                                if ui
                                    .small_button(RichText::new("× Ban Song (⇧Del)").color(Color32::from_rgb(248, 122, 108)))
                                    .on_hover_text("Remove this song from the .m3u & ban it from Auto-Drip / Rebuild, then skip")
                                    .clicked()
                                {
                                    self.ban_current_music_video();
                                }
                            } else {
                                let w_lbl = if played { "Mark Unwatched" } else { "Mark Watched" };
                                if ui.small_button(w_lbl).on_hover_text("Toggle watched status (W)").clicked() {
                                    self.toggle_current_watched();
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui
                                .small_button(if is_mv { "Pick Video (E)" } else { "Pick Episode (E)" })
                                .on_hover_text("Browse all tracks/episodes on the CRT guide (E · Del to ban in music channels)")
                                .clicked()
                            {
                                self.open_episode_picker(ch_num);
                            }
                            if ui.small_button("Restart 0:00").on_hover_text("Restart from the beginning (R)").clicked() {
                                if let Some(p) = self.big_mpv_player() {
                                    p.seek_abs(0.0);
                                    self.osd.show_action("RESTART 0:00");
                                }
                            }
                        });
                    }

                    // Quick Episode / Movie browser for the active (or guide-selected) channel
                    let browse_ch_num = self
                        .guide
                        .picker_channel()
                        .or(self.current_channel)
                        .or_else(|| {
                            self.visible_channels()
                                .get(self.guide.selected_idx)
                                .filter(|c| c.number > 1)
                                .map(|c| c.number)
                        });
                    if let Some(bch_num) = browse_ch_num {
                        if let Some(bch) = self.channel_by_number(bch_num).cloned() {
                            if !matches!(bch.kind, ChannelKind::Guide | ChannelKind::LiveStream { .. }) {
                                self.ensure_channel_episodes(&bch);
                                let items = bch.items().to_vec();
                                let bch_remote_series = if bch.provider_id == "jellyfin" || bch.provider_id == "plex" {
                                    match &bch.kind {
                                        ChannelKind::Series { series_id, .. } => Some((bch.provider_id.clone(), series_id.clone())),
                                        _ => None,
                                    }
                                } else {
                                    None
                                };
                                let badge = provider::source_badge(&bch.provider_id);
                                let header = format!("Episodes / Movies — CH {:02} {} [{badge}] ({})", bch.number, bch.name, items.len());
                                let bch_name_owned = bch.name.clone();
                                let bch_prov_owned = bch.provider_id.clone();
                                let can_cache_ch = matches!(bch.provider_id.as_str(), "jellyfin" | "plex")
                                    || items.iter().any(|m| matches!(m.origin_provider.as_str(), "jellyfin" | "plex"));
                                let mut play_req: Option<(MediaItem, bool)> = None;
                                let mut watch_toggle: Option<(String, bool)> = None;
                                let mut reload_sid: Option<(String, String)> = None;
                                let mut cache_add_items: Vec<MediaItem> = Vec::new();
                                let mut cache_remove_id: Option<String> = None;
                                egui::CollapsingHeader::new(RichText::new(header).small().strong())
                                    .id_salt("ch_ep_browser")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        let mut seasons: Vec<u32> = items.iter().filter_map(|m| m.season).collect();
                                        seasons.sort_unstable();
                                        seasons.dedup();
                                        if let Some(sf) = self.panel_season_filter {
                                            if !seasons.contains(&sf) {
                                                self.panel_season_filter = None;
                                            }
                                        }
                                        ui.horizontal_wrapped(|ui| {
                                            if seasons.len() > 1 {
                                                if ui.selectable_label(self.panel_season_filter.is_none(), "All").clicked() {
                                                    self.panel_season_filter = None;
                                                }
                                                for s in &seasons {
                                                    let lbl = if *s == 0 { "Specials".to_string() } else { format!("S{s}") };
                                                    if ui
                                                        .selectable_label(self.panel_season_filter == Some(*s), lbl)
                                                        .clicked()
                                                    {
                                                        self.panel_season_filter = Some(*s);
                                                    }
                                                }
                                            }
                                            if let Some((prov, sid)) = &bch_remote_series {
                                                if ui.small_button("Reload list").on_hover_text("Re-fetch all episodes for this series from the server").clicked() {
                                                    reload_sid = Some((prov.clone(), sid.clone()));
                                                }
                                            }
                                            if can_cache_ch {
                                                if ui
                                                    .small_button("⬇ Next 5")
                                                    .on_hover_text("Pre-cache the next 5 unwatched episodes locally for smooth offline/flight playback (uses current Jellyfin Quality setting)")
                                                    .clicked()
                                                {
                                                    let mut picked = 0usize;
                                                    for it in &items {
                                                        if picked >= 5 {
                                                            break;
                                                        }
                                                        if it.played
                                                            || self.offline_cache.is_cached(&it.id)
                                                            || self.offline_cache.is_queued_or_active(&it.id)
                                                        {
                                                            continue;
                                                        }
                                                        cache_add_items.push(it.clone());
                                                        picked += 1;
                                                    }
                                                }
                                            }
                                        });
                                        if let Some((dl_title, got, tot, pending)) = self.offline_cache.active_progress() {
                                            let got_s = crate::offline_cache::format_bytes(got);
                                            let msg = match tot {
                                                Some(t) if t > 0 => {
                                                    let pct = ((got as f64 / t as f64) * 100.0).min(100.0);
                                                    format!("⬇ {dl_title}: {got_s} / {} ({pct:.0}%){}", crate::offline_cache::format_bytes(t), if pending > 0 { format!(" · +{pending} queued") } else { String::new() })
                                                }
                                                _ => format!("⬇ {dl_title}: {got_s}{}", if pending > 0 { format!(" · +{pending} queued") } else { String::new() }),
                                            };
                                            ui.label(RichText::new(msg).small().color(Color32::from_rgb(235, 175, 100)));
                                        }
                                        let active_id = self.active_watch.as_ref().map(|w| w.item_id.as_str());
                                        egui::ScrollArea::vertical()
                                            .id_salt("ch_ep_scroll")
                                            .max_height(210.0)
                                            .show(ui, |ui| {
                                                for item in &items {
                                                    if let Some(sf) = self.panel_season_filter {
                                                        if item.season != Some(sf) {
                                                            continue;
                                                        }
                                                    }
                                                    let is_now = active_id == Some(item.id.as_str());
                                                    let item_cacheable = matches!(item.origin_provider.as_str(), "jellyfin" | "plex")
                                                        || matches!(bch_prov_owned.as_str(), "jellyfin" | "plex");
                                                    ui.horizontal(|ui| {
                                                        let mut checked = item.played;
                                                        if ui
                                                            .checkbox(&mut checked, "")
                                                            .on_hover_text("Toggle watched status")
                                                            .changed()
                                                        {
                                                            watch_toggle = Some((item.id.clone(), checked));
                                                        }
                                                        if item_cacheable {
                                                            if let Some(ent) = self.offline_cache.index.entries.get(&item.id) {
                                                                if ui
                                                                    .small_button(RichText::new("✓").color(Color32::from_rgb(112, 236, 184)))
                                                                    .on_hover_text(format!("Cached offline ({}) — plays locally with zero buffering. Click to remove.", crate::offline_cache::format_bytes(ent.size_bytes)))
                                                                    .clicked()
                                                                {
                                                                    cache_remove_id = Some(item.id.clone());
                                                                }
                                                            } else if self.offline_cache.is_queued_or_active(&item.id) {
                                                                ui.label(RichText::new("…").small().color(Color32::from_rgb(235, 175, 100)))
                                                                    .on_hover_text("Downloading / queued for offline cache");
                                                            } else if ui
                                                                .small_button("⬇")
                                                                .on_hover_text("Pre-cache this episode locally for smooth offline playback")
                                                                .clicked()
                                                            {
                                                                cache_add_items.push(item.clone());
                                                            }
                                                        }
                                                        let lbl = item.short_label();
                                                        let r = ui.selectable_label(is_now, lbl);
                                                        if r.clicked() {
                                                            play_req = Some((item.clone(), false));
                                                        }
                                                    });
                                                }
                                            });
                                    });
                                if let Some((prov, sid)) = reload_sid {
                                    if prov == "jellyfin" {
                                        self.jellyfin.reload_series_episodes(&sid);
                                    } else if prov == "plex" {
                                        self.plex.reload_series_episodes(&sid);
                                    }
                                }
                                if let Some(cid) = cache_remove_id {
                                    if self.offline_cache.remove(&cid) {
                                        self.rebuild_lineup();
                                    }
                                }
                                if !cache_add_items.is_empty() {
                                    let mut added = 0usize;
                                    for it in &cache_add_items {
                                        if self.enqueue_offline_cache(&bch_name_owned, &bch_prov_owned, it) {
                                            added += 1;
                                        }
                                    }
                                    if added > 0 {
                                        self.osd.show_action(&format!("CACHING {added} VIDEO{}", if added == 1 { "" } else { "S" }));
                                    }
                                }
                                if let Some((iid, played)) = watch_toggle {
                                    self.set_channel_item_played(bch_num, &iid, played);
                                    self.osd.show_action(if played { "MARKED WATCHED" } else { "MARKED UNWATCHED" });
                                }
                                if let Some((item, from_start)) = play_req {
                                    self.tune_specific(bch_num, item, from_start);
                                }
                            }
                        }
                    }

                    ui.label(
                        RichText::new("Remote: G Guide · E Episodes · W Watched · N/P Next/Prev · 0-9 Dial · PgUp/Dn Ch · -/+ Vol · M Mute · R Restart · I Info")
                            .weak()
                            .small(),
                    );
                    ui.separator();
                }

                // ---- Editable channels.json & Channel Type -> TV Profile Automation (collapsed by default for laypeople)
                let tp_count = self.channels_file.cfg.type_profiles.values().filter(|v| !v.trim().is_empty()).count();
                let cf_hdr = if tp_count > 0 {
                    format!("Advanced: Auto TV Profiles & channels.json ({tp_count} auto)")
                } else {
                    "Advanced: Auto TV Profiles & channels.json".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(cf_hdr).strong().small())
                    .id_salt("src_channels_file")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Auto-switch TV presets by channel type (e.g. series -> Broadcast, movies -> VHS) and pin/define/override channels in channels.json (auto-reloads on save).")
                                .weak()
                                .small(),
                        );
                        ui.add_space(3.0);

                        // Build list of available profile names (saved user presets first, then built-in)
                        let mut preset_names: Vec<String> = self.user_presets.iter().map(|p| p.name.clone()).collect();
                        for b in settings::PRESETS {
                            preset_names.push(b.to_string());
                        }

                        // Always show the 5 standard types plus any custom types defined by the user
                        let mut display_types: Vec<String> = vec![
                            "series".into(),
                            "movies".into(),
                            "live".into(),
                            "web".into(),
                            "game".into(),
                        ];
                        for k in self.channels_file.cfg.type_profiles.keys() {
                            if !display_types.iter().any(|d| d.eq_ignore_ascii_case(k)) {
                                display_types.push(k.clone());
                            }
                        }

                        let mut set_mapping: Option<(String, String)> = None;
                        let mut remove_mapping: Option<String> = None;
                        for t_key in &display_types {
                            let cur_val = self
                                .channels_file
                                .cfg
                                .type_profiles
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case(t_key))
                                .map(|(_, v)| v.clone())
                                .unwrap_or_default();
                            let sel_text = if cur_val.is_empty() {
                                "(No auto-switch)".to_string()
                            } else {
                                cur_val.clone()
                            };
                            let is_builtin = matches!(t_key.as_str(), "series" | "movies" | "live" | "web" | "game");
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{t_key:<9}")).monospace().small());
                                egui::ComboBox::from_id_salt(format!("tp_combo_{t_key}"))
                                    .selected_text(&sel_text)
                                    .width(176.0)
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_label(cur_val.is_empty(), "(No auto-switch)").clicked() {
                                            set_mapping = Some((t_key.clone(), String::new()));
                                        }
                                        if !self.user_presets.is_empty() {
                                            ui.separator();
                                            ui.label(RichText::new("Saved presets").weak().small());
                                            for p in &self.user_presets {
                                                if ui
                                                    .selectable_label(cur_val.eq_ignore_ascii_case(&p.name), &p.name)
                                                    .clicked()
                                                {
                                                    set_mapping = Some((t_key.clone(), p.name.clone()));
                                                }
                                            }
                                        }
                                        ui.separator();
                                        ui.label(RichText::new("Built-in presets").weak().small());
                                        for b in settings::PRESETS {
                                            if ui.selectable_label(cur_val.eq_ignore_ascii_case(b), b).clicked() {
                                                set_mapping = Some((t_key.clone(), b.to_string()));
                                            }
                                        }
                                    });
                                if !is_builtin && ui.small_button("×").on_hover_text("Remove custom type").clicked() {
                                    remove_mapping = Some(t_key.clone());
                                }
                            });
                        }

                        // Fallback default profile
                        let mut new_default_prof: Option<String> = None;
                        let def_cur = self.channels_file.cfg.default_profile.clone();
                        let def_lbl = if def_cur.is_empty() {
                            "(None)".to_string()
                        } else {
                            def_cur.clone()
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("fallback ").monospace().small())
                                .on_hover_text("Applied to channels whose type has no mapping above");
                            egui::ComboBox::from_id_salt("tp_combo_fallback")
                                .selected_text(&def_lbl)
                                .width(176.0)
                                .show_ui(ui, |ui| {
                                    if ui.selectable_label(def_cur.is_empty(), "(None)").clicked() {
                                        new_default_prof = Some(String::new());
                                    }
                                    for name in &preset_names {
                                        if ui.selectable_label(def_cur.eq_ignore_ascii_case(name), name).clicked() {
                                            new_default_prof = Some(name.clone());
                                        }
                                    }
                                });
                        });

                        // Add custom channel type (e.g. "broadcast", "vhs", "weather")
                        ui.horizontal(|ui| {
                            let te = ui.add(
                                egui::TextEdit::singleline(&mut self.new_type_name)
                                    .hint_text("Add custom type (e.g. broadcast, vhs)…")
                                    .desired_width(214.0),
                            );
                            let add_t = ui.small_button("Add").clicked()
                                || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if add_t && !self.new_type_name.trim().is_empty() {
                                let k = std::mem::take(&mut self.new_type_name);
                                self.channels_file.set_type_profile(k, String::new());
                            }
                        });

                        if let Some((k, v)) = set_mapping {
                            self.channels_file.set_type_profile(k.clone(), v);
                            if let Some(w) = &self.active_watch {
                                if w.channel_type.eq_ignore_ascii_case(&k) {
                                    let ct = w.channel_type.clone();
                                    self.apply_channel_profile(&ct, None);
                                }
                            }
                        }
                        if let Some(k) = remove_mapping {
                            self.channels_file.remove_type_profile(&k);
                        }
                        if let Some(dp) = new_default_prof {
                            self.channels_file.cfg.default_profile = dp;
                            let _ = self.channels_file.save_to_disk();
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if !self.channels_file.file_exists {
                                if ui
                                    .small_button("Create channels.json")
                                    .on_hover_text("Create a starter channels.json with WeatherStar 4000+, type->profile mappings, and override examples")
                                    .clicked()
                                {
                                    match self.channels_file.create_starter_file() {
                                        Ok(p) => {
                                            self.rebuild_lineup();
                                            self.channels_file_msg = format!("Created {}", p.display());
                                        }
                                        Err(e) => self.channels_file_msg = e,
                                    }
                                }
                            } else if ui.small_button("Reload").clicked() {
                                if self.channels_file.reload_from_disk() {
                                    self.rebuild_lineup();
                                    self.osd.show_action("CHANNELS.JSON RELOADED");
                                }
                            }
                            if let Some(path) = channels_file::config_path() {
                                if ui.small_button("Copy path").clicked() {
                                    ui.ctx().copy_text(path.display().to_string());
                                    self.channels_file_msg = "Copied channels.json path.".into();
                                }
                                if ui
                                    .small_button("Open Config Folder")
                                    .on_hover_text("Open ViCTR's config folder in your file manager")
                                    .clicked()
                                {
                                    if let Some(dir) = path.parent() {
                                        if let Err(e) = crate::sys_check::open_path_in_file_manager(dir) {
                                            self.channels_file_msg = e;
                                        }
                                    }
                                }
                            }
                        });
                        if let Some(path) = channels_file::config_path() {
                            ui.label(RichText::new(format!("File: {}", path.display())).weak().small());
                        }
                        if !self.channels_file_msg.is_empty() {
                            ui.label(RichText::new(&self.channels_file_msg).small().color(Color32::from_rgb(235, 175, 100)));
                        }
                        if !self.channels_file.status.is_empty() {
                            ui.label(RichText::new(&self.channels_file.status).small().color(Color32::from_rgb(112, 236, 184)));
                        }
                        if !self.channels_file.last_error.is_empty() {
                            let mut clear_err = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&self.channels_file.last_error)
                                        .small()
                                        .color(Color32::from_rgb(248, 122, 108)),
                                );
                                if ui.small_button("×").on_hover_text("Dismiss error").clicked() {
                                    clear_err = true;
                                }
                            });
                            if clear_err {
                                self.channels_file.last_error.clear();
                            }
                        }
                    });

                // ---- Source 1: Local Nested Folders
                let dir_count = self.folders.channels.len();
                let dir_hdr = if dir_count > 0 {
                    format!("Local Folders ({dir_count} ch)")
                } else {
                    "Local Folders".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(dir_hdr).strong().small())
                    .id_salt("src_local_folders")
                    .default_open(!self.jellyfin.connected)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Point at any media folder — nested TV shows (Show/Season 1/S01E01.mkv) and movie folders automatically become cable channels with local watched tracking.")
                                .weak()
                                .small(),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            if ui.button("Add folder…").clicked() {
                                self.message = "pickfolder".into();
                            }
                            if !self.folders.cfg.roots.is_empty()
                                && ui
                                    .add_enabled(!self.folders.busy, egui::Button::new("Rescan"))
                                    .on_hover_text("Rescan all configured folders for new videos")
                                    .clicked()
                            {
                                self.folders.rescan_async();
                            }
                        });
                        ui.horizontal(|ui| {
                            let te = ui.add(
                                egui::TextEdit::singleline(&mut self.folder_path_input)
                                    .hint_text("/path/to/TV or Movies folder")
                                    .desired_width(235.0),
                            );
                            let add_clicked = ui.small_button("Add").clicked()
                                || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if add_clicked && !self.folder_path_input.trim().is_empty() {
                                let p = std::mem::take(&mut self.folder_path_input);
                                self.folders.add_root(p);
                            }
                        });
                        let mut remove_idx: Option<usize> = None;
                        let mut toggle_changed = false;
                        for (i, root) in self.folders.cfg.roots.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut root.enabled, "").changed() {
                                    toggle_changed = true;
                                }
                                let display = if root.label.is_empty() { &root.path } else { &root.label };
                                ui.label(RichText::new(display).small()).on_hover_text(&root.path);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").on_hover_text("Remove folder").clicked() {
                                        remove_idx = Some(i);
                                    }
                                });
                            });
                        }
                        if toggle_changed {
                            let _ = crate::folders::save_config(&self.folders.cfg);
                            self.folders.rescan_async();
                        }
                        if let Some(idx) = remove_idx {
                            self.folders.remove_root(idx);
                        }
                        if !self.folders.status.is_empty() {
                            let col = if self.folders.busy {
                                Color32::from_rgb(235, 175, 100)
                            } else {
                                Color32::from_rgb(112, 236, 184)
                            };
                            ui.label(RichText::new(&self.folders.status).small().color(col));
                        }
                    });

                // ---- Source 2: Jellyfin Server
                let jf_hdr = if self.jellyfin.connected {
                    format!("Jellyfin Server ({} ch)", self.jellyfin.channels.len())
                } else {
                    "Jellyfin Server".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(jf_hdr).strong().small())
                    .id_salt("src_jellyfin")
                    .default_open(self.jellyfin.connected || self.folders.cfg.roots.is_empty())
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Server URL");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.jellyfin.cfg.server_url)
                                    .hint_text("http://192.168.1.10:8096")
                                    .desired_width(230.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("API Key / Token");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.jellyfin.cfg.api_key)
                                    .password(!self.show_api_key)
                                    .hint_text("API Key or sign in below")
                                    .desired_width(166.0),
                            );
                            if ui.small_button(if self.show_api_key { "Hide" } else { "Show" }).clicked() {
                                self.show_api_key = !self.show_api_key;
                            }
                        });
                        egui::CollapsingHeader::new(RichText::new("Sign in with username & password (recommended for watched sync)").small())
                            .id_salt("jf_user_login")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("Username");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.jf_username)
                                            .hint_text("Jellyfin username")
                                            .desired_width(175.0),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Password");
                                    let pw_te = ui.add(
                                        egui::TextEdit::singleline(&mut self.jf_password)
                                            .password(true)
                                            .hint_text("Password (not stored)")
                                            .desired_width(135.0),
                                    );
                                    let submit = ui
                                        .add_enabled(!self.jellyfin.busy, egui::Button::new("Sign in"))
                                        .clicked()
                                        || (pw_te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                    if submit && !self.jellyfin.busy {
                                        let u = self.jf_username.clone();
                                        let p = std::mem::take(&mut self.jf_password);
                                        self.jellyfin.sign_in_async(u, p);
                                    }
                                });
                                ui.label(
                                    RichText::new("Gets a real Jellyfin user session token so watched status & resume progress always save cleanly. Your password is never saved.")
                                        .weak()
                                        .small(),
                                );
                            });
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!self.jellyfin.busy, egui::Button::new("Connect / Fetch Users")).clicked() {
                                let _ = crate::jellyfin::save_config(&self.jellyfin.cfg);
                                self.jellyfin.fetch_users_async();
                            }
                            if self.jellyfin.connected
                                && ui
                                    .add_enabled(!self.jellyfin.busy, egui::Button::new("Refresh"))
                                    .on_hover_text("Reload channels, episodes, and watched states from Jellyfin")
                                    .clicked()
                            {
                                self.jellyfin.connect_and_load();
                            }
                            if self.jellyfin.connected
                                && ui
                                    .add_enabled(!self.jellyfin.busy, egui::Button::new("Rescan Server"))
                                    .on_hover_text("Ask Jellyfin to scan its media libraries for new files, then reload the guide")
                                    .clicked()
                            {
                                self.jellyfin.scan_server_library();
                            }
                            if self.jellyfin.connected && ui.button("Disconnect").clicked() {
                                self.jellyfin.disconnect();
                                self.rebuild_lineup();
                                if !self.has_channels() {
                                    self.guide.active = false;
                                    self.current_channel = None;
                                }
                            }
                        });

                        if !self.jellyfin.users.is_empty() {
                            let selected_name = if self.jellyfin.cfg.user_name.is_empty() {
                                "Select user…".to_string()
                            } else {
                                self.jellyfin.cfg.user_name.clone()
                            };
                            let mut chosen: Option<(String, String)> = None;
                            ui.horizontal(|ui| {
                                ui.label("User");
                                egui::ComboBox::from_id_salt("jellyfin_user")
                                    .selected_text(selected_name)
                                    .width(205.0)
                                    .show_ui(ui, |ui| {
                                        for u in &self.jellyfin.users {
                                            let sel = self.jellyfin.cfg.user_id == u.id;
                                            if ui.selectable_label(sel, &u.name).clicked() {
                                                chosen = Some((u.id.clone(), u.name.clone()));
                                            }
                                        }
                                    });
                            });
                            if let Some((uid, uname)) = chosen {
                                self.jellyfin.cfg.user_id = uid;
                                self.jellyfin.cfg.user_name = uname;
                                self.jellyfin.connect_and_load();
                            }
                        } else if !self.jellyfin.cfg.user_name.is_empty() {
                            ui.label(RichText::new(format!("User: {}", self.jellyfin.cfg.user_name)).small());
                        }

                        if self.jellyfin.connected {
                            let mut auto_changed = false;
                            let mut quality_changed = false;
                            ui.horizontal(|ui| {
                                ui.label("Auto-sync");
                                let cur_mins = self.jellyfin.cfg.auto_refresh_mins;
                                let lbl = if cur_mins == 0 {
                                    "Manual only".to_string()
                                } else {
                                    format!("Every {cur_mins} min")
                                };
                                egui::ComboBox::from_id_salt("jf_auto_sync")
                                    .selected_text(lbl)
                                    .width(126.0)
                                    .show_ui(ui, |ui| {
                                        for &(mins, text) in &[
                                            (0u32, "Manual only"),
                                            (5, "Every 5 min"),
                                            (10, "Every 10 min"),
                                            (15, "Every 15 min"),
                                            (30, "Every 30 min"),
                                            (60, "Every 60 min"),
                                        ] {
                                            if ui.selectable_label(self.jellyfin.cfg.auto_refresh_mins == mins, text).clicked() {
                                                self.jellyfin.cfg.auto_refresh_mins = mins;
                                                auto_changed = true;
                                            }
                                        }
                                    });
                            });
                            ui.horizontal(|ui| {
                                ui.label("Quality")
                                    .on_hover_text("Direct Play streams original files; 480p/360p modes use Jellyfin server HLS transcoding for smooth playback on plane Wi-Fi or slow links");
                                let cur_q = crate::jellyfin::stream_quality_label(&self.jellyfin.cfg.stream_quality);
                                egui::ComboBox::from_id_salt("jf_stream_quality")
                                    .selected_text(cur_q)
                                    .width(190.0)
                                    .show_ui(ui, |ui| {
                                        for &(code, label) in crate::jellyfin::STREAM_QUALITIES {
                                            if ui
                                                .selectable_label(self.jellyfin.cfg.stream_quality == code, label)
                                                .clicked()
                                            {
                                                self.jellyfin.cfg.stream_quality = code.to_string();
                                                quality_changed = true;
                                            }
                                        }
                                    });
                            });
                            if auto_changed || quality_changed {
                                let _ = crate::jellyfin::save_config(&self.jellyfin.cfg);
                            }
                            if quality_changed {
                                self.jellyfin.apply_stream_quality();
                                self.rebuild_lineup();
                                let q_lbl = crate::jellyfin::stream_quality_label(&self.jellyfin.cfg.stream_quality);
                                self.osd.show_action(&format!("JELLYFIN: {}", q_lbl.to_ascii_uppercase()));
                                // If currently watching a Jellyfin episode/movie, seamlessly reload at current timestamp!
                                let reload_cur = self.active_watch.as_ref().and_then(|w| {
                                    let prov = self.item_origin_provider(w.channel_number, &w.item_id);
                                    (prov == "jellyfin").then(|| (w.item_id.clone(), w.last_pos.max(0.0)))
                                });
                                if let Some((iid, cur_pos)) = reload_cur {
                                    let new_url = crate::jellyfin::build_stream_url_for_quality(
                                        &self.jellyfin.cfg.normalized_url(),
                                        self.jellyfin.cfg.api_key.trim(),
                                        &iid,
                                        &self.jellyfin.cfg.stream_quality,
                                    );
                                    self.start_video_at(new_url, cur_pos);
                                }
                            }
                        }

                        if !self.jellyfin.status.is_empty() {
                            let col = if self.jellyfin.connected {
                                Color32::from_rgb(112, 236, 184)
                            } else {
                                Color32::from_rgb(235, 175, 100)
                            };
                            let status_line = if self.jellyfin.connected {
                                match self.jellyfin.last_sync_label() {
                                    Some(ago) => format!("{} (synced {ago})", self.jellyfin.status),
                                    None => self.jellyfin.status.clone(),
                                }
                            } else {
                                self.jellyfin.status.clone()
                            };
                            ui.label(RichText::new(status_line).small().color(col));
                        }
                        if !self.jellyfin.last_error.is_empty() {
                            let mut clear_err = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&self.jellyfin.last_error)
                                        .small()
                                        .color(Color32::from_rgb(248, 122, 108)),
                                );
                                if ui.small_button("×").on_hover_text("Dismiss error").clicked() {
                                    clear_err = true;
                                }
                            });
                            if clear_err {
                                self.jellyfin.last_error.clear();
                            }
                        }
                    });

                // ---- Source 3: Plex Media Server
                let px_hdr = if self.plex.connected {
                    format!("Plex Server ({} ch)", self.plex.channels.len())
                } else {
                    "Plex Server".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(px_hdr).strong().small())
                    .id_salt("src_plex")
                    .default_open(self.plex.connected)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Server URL");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.plex.cfg.server_url)
                                    .hint_text("http://192.168.1.10:32400")
                                    .desired_width(230.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("X-Plex-Token");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.plex.cfg.token)
                                    .password(!self.show_plex_token)
                                    .hint_text("Paste your Plex token")
                                    .desired_width(172.0),
                            )
                            .on_hover_text("Find your token in Plex Web: open any item -> Get Info -> View XML -> copy X-Plex-Token from the URL.");
                            if ui.small_button(if self.show_plex_token { "Hide" } else { "Show" }).clicked() {
                                self.show_plex_token = !self.show_plex_token;
                            }
                        });
                        ui.horizontal(|ui| {
                            let connect_lbl = if self.plex.connected { "Reconnect" } else { "Connect" };
                            if ui.add_enabled(!self.plex.busy, egui::Button::new(connect_lbl)).clicked() {
                                self.plex.connect_and_load();
                            }
                            if self.plex.connected
                                && ui
                                    .add_enabled(!self.plex.busy, egui::Button::new("Refresh"))
                                    .on_hover_text("Reload channels, episodes, and watched states from Plex")
                                    .clicked()
                            {
                                self.plex.connect_and_load();
                            }
                            if self.plex.connected
                                && ui
                                    .add_enabled(!self.plex.busy, egui::Button::new("Rescan Server"))
                                    .on_hover_text("Ask Plex to scan its libraries for new media, then reload the guide")
                                    .clicked()
                            {
                                self.plex.scan_server_library();
                            }
                            if self.plex.connected && ui.button("Disconnect").clicked() {
                                self.plex.disconnect();
                                self.rebuild_lineup();
                                if !self.has_channels() {
                                    self.guide.active = false;
                                    self.current_channel = None;
                                }
                            }
                        });
                        if self.plex.connected {
                            let mut auto_changed = false;
                            ui.horizontal(|ui| {
                                ui.label("Auto-sync");
                                let cur_mins = self.plex.cfg.auto_refresh_mins;
                                let lbl = if cur_mins == 0 {
                                    "Manual only".to_string()
                                } else {
                                    format!("Every {cur_mins} min")
                                };
                                egui::ComboBox::from_id_salt("plex_auto_sync")
                                    .selected_text(lbl)
                                    .width(126.0)
                                    .show_ui(ui, |ui| {
                                        for &(mins, text) in &[
                                            (0u32, "Manual only"),
                                            (5, "Every 5 min"),
                                            (10, "Every 10 min"),
                                            (15, "Every 15 min"),
                                            (30, "Every 30 min"),
                                            (60, "Every 60 min"),
                                        ] {
                                            if ui.selectable_label(self.plex.cfg.auto_refresh_mins == mins, text).clicked() {
                                                self.plex.cfg.auto_refresh_mins = mins;
                                                auto_changed = true;
                                            }
                                        }
                                    });
                            });
                            if auto_changed {
                                let _ = crate::plex::save_config(&self.plex.cfg);
                            }
                        }
                        if !self.plex.status.is_empty() {
                            let col = if self.plex.connected {
                                Color32::from_rgb(112, 236, 184)
                            } else {
                                Color32::from_rgb(235, 175, 100)
                            };
                            let status_line = if self.plex.connected {
                                match self.plex.last_sync_label() {
                                    Some(ago) => format!("{} (synced {ago})", self.plex.status),
                                    None => self.plex.status.clone(),
                                }
                            } else {
                                self.plex.status.clone()
                            };
                            ui.label(RichText::new(status_line).small().color(col));
                        }
                        if !self.plex.last_error.is_empty() {
                            let mut clear_err = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&self.plex.last_error)
                                        .small()
                                        .color(Color32::from_rgb(248, 122, 108)),
                                );
                                if ui.small_button("×").on_hover_text("Dismiss error").clicked() {
                                    clear_err = true;
                                }
                            });
                            if clear_err {
                                self.plex.last_error.clear();
                            }
                        }
                    });

                // ---- Offline Pre-Cache (Flight / Offline Playback)
                let oc_cnt = self.offline_cache.cached_count();
                let oc_bytes = self.offline_cache.total_bytes();
                let oc_active = self.offline_cache.active.is_some();
                let oc_hdr = if oc_active {
                    format!("Offline Cache ({oc_cnt} saved · downloading…)")
                } else if oc_cnt > 0 {
                    format!("Offline Cache ({oc_cnt} saved · {})", crate::offline_cache::format_bytes(oc_bytes))
                } else {
                    "Offline Cache (Flight Mode)".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(oc_hdr).strong().small())
                    .id_salt("src_offline_cache")
                    .default_open(oc_active)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Use ⬇ or '⬇ Next 5' in any Jellyfin/Plex episode list to save episodes locally using your selected Quality. Cached episodes automatically play from disk (even offline in Airplane Mode)!")
                                .weak()
                                .small(),
                        );
                        if let Some((dl_title, got, tot, pending)) = self.offline_cache.active_progress() {
                            let dl_title = dl_title.to_string();
                            ui.add_space(3.0);
                            ui.horizontal(|ui| {
                                let txt = match tot {
                                    Some(t) if t > 0 => format!(
                                        "Downloading {dl_title}: {} / {} ({:.0}%)",
                                        crate::offline_cache::format_bytes(got),
                                        crate::offline_cache::format_bytes(t),
                                        ((got as f64 / t as f64) * 100.0).min(100.0)
                                    ),
                                    _ => format!(
                                        "Downloading {dl_title}: {}…",
                                        crate::offline_cache::format_bytes(got)
                                    ),
                                };
                                ui.label(RichText::new(txt).small().color(Color32::from_rgb(235, 175, 100)));
                                if ui.small_button("Cancel").clicked() {
                                    self.offline_cache.cancel_all();
                                }
                            });
                            if let Some(t) = tot.filter(|&v| v > 0) {
                                let frac = (got as f32 / t as f32).clamp(0.0, 1.0);
                                ui.add(egui::ProgressBar::new(frac).desired_height(6.0));
                            }
                            if pending > 0 {
                                ui.label(RichText::new(format!("+{pending} more queued")).small().weak());
                            }
                        }
                        if !self.offline_cache.status.is_empty() && !oc_active {
                            ui.label(RichText::new(&self.offline_cache.status).small().color(Color32::from_rgb(112, 236, 184)));
                        }
                        ui.horizontal(|ui| {
                            let mut auto_del = self.offline_cache.index.auto_delete_watched;
                            if ui
                                .checkbox(&mut auto_del, "Auto-delete after watched")
                                .on_hover_text("Automatically free disk space when a cached episode is marked watched")
                                .changed()
                            {
                                self.offline_cache.index.auto_delete_watched = auto_del;
                                self.offline_cache.save_index();
                            }
                            if oc_cnt > 0
                                && ui
                                    .small_button("Clear All")
                                    .on_hover_text("Delete all locally cached episodes")
                                    .clicked()
                            {
                                self.offline_cache.clear_all();
                                self.rebuild_lineup();
                            }
                        });
                        if oc_cnt > 0 {
                            let mut remove_one: Option<String> = None;
                            egui::ScrollArea::vertical()
                                .id_salt("offline_cache_list")
                                .max_height(130.0)
                                .show(ui, |ui| {
                                    for ent in self.offline_cache.index.entries.values() {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .small_button(RichText::new("×").color(Color32::from_rgb(248, 122, 108)))
                                                .on_hover_text("Delete cached file")
                                                .clicked()
                                            {
                                                remove_one = Some(ent.item_id.clone());
                                            }
                                            let se = match (ent.season, ent.episode) {
                                                (Some(s), Some(e)) => format!("S{s:02}E{e:02} · "),
                                                _ => String::new(),
                                            };
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} — {}{} ({})",
                                                    ent.channel_name,
                                                    se,
                                                    ent.title,
                                                    crate::offline_cache::format_bytes(ent.size_bytes)
                                                ))
                                                .small(),
                                            );
                                        });
                                    }
                                });
                            if let Some(id) = remove_one {
                                if self.offline_cache.remove(&id) {
                                    self.rebuild_lineup();
                                }
                            }
                        }
                    });

                // ---- Source 4: M3U / M3U8 Live Streams & Arbitrary Online Channels
                let m3u_count = self.m3u.channels.len();
                let m3u_hdr = if m3u_count > 0 {
                    format!("Live Streams / M3U8 ({m3u_count} ch)")
                } else {
                    "Live Streams / M3U8".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(m3u_hdr).strong().small())
                    .id_salt("src_m3u")
                    .default_open(m3u_count > 0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Add arbitrary online .m3u8 live streams (auto-probing HLS metadata), live web channels (like WeatherStar 4000+), or .m3u/.m3u8 playlists onto CH 80+.")
                                .weak()
                                .small(),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            let has_ws4k = self
                                .m3u
                                .cfg
                                .channels
                                .iter()
                                .any(|c| c.url.contains("4000.weatherstar.dev"));
                            if !has_ws4k
                                && ui
                                    .small_button("+ WeatherStar 4000+")
                                    .on_hover_text("Add the classic 1990s Weather Channel emulator (4000.weatherstar.dev) as a live CRT web channel")
                                    .clicked()
                            {
                                self.m3u.add_channel(
                                    "WeatherStar 4000+".into(),
                                    web_channel::WEATHERSTAR_PRESET_URL.into(),
                                    "Weather".into(),
                                    String::new(),
                                );
                            }
                        });
                        ui.label(RichText::new("Add a single live / web channel").small().strong());
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.m3u_ch_name)
                                    .hint_text("e.g. WeatherStar 4000+")
                                    .desired_width(130.0),
                            );
                            ui.label("Group");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.m3u_ch_group)
                                    .hint_text("Live")
                                    .desired_width(82.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("URL");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.m3u_ch_url)
                                    .hint_text("https://.../stream.m3u8 or 4000.weatherstar.dev")
                                    .desired_width(256.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.m3u_ch_is_web, "Web page")
                                .on_hover_text("Render a live web page (e.g. 4000.weatherstar.dev) via headless Chromium at 640×480 straight into the CRT");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.m3u_ch_logo)
                                    .hint_text("Optional logo URL")
                                    .desired_width(134.0),
                            );
                            if ui
                                .add_enabled(!self.m3u_ch_url.trim().is_empty(), egui::Button::new("Add Ch").small())
                                .clicked()
                            {
                                let n = std::mem::take(&mut self.m3u_ch_name);
                                let raw_u = std::mem::take(&mut self.m3u_ch_url);
                                let u = if self.m3u_ch_is_web {
                                    web_channel::ensure_web_prefix(&raw_u)
                                } else {
                                    raw_u
                                };
                                let g = std::mem::take(&mut self.m3u_ch_group);
                                let l = std::mem::take(&mut self.m3u_ch_logo);
                                self.m3u.add_channel(n, u, g, l);
                            }
                        });
                        let mut ch_toggle = false;
                        let mut ch_remove: Option<usize> = None;
                        for (i, ch) in self.m3u.cfg.channels.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut ch.enabled, "").changed() {
                                    ch_toggle = true;
                                }
                                let lbl = if ch.name.is_empty() { &ch.url } else { &ch.name };
                                ui.label(RichText::new(lbl).small()).on_hover_text(&ch.url);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").on_hover_text("Remove channel").clicked() {
                                        ch_remove = Some(i);
                                    }
                                });
                            });
                        }
                        if ch_toggle {
                            let _ = crate::m3u::save_config(&self.m3u.cfg);
                            self.m3u.refresh_async();
                        }
                        if let Some(i) = ch_remove {
                            self.m3u.remove_channel(i);
                        }

                        ui.add_space(4.0);
                        ui.label(RichText::new("M3U / M3U8 Playlists (URL or file)").small().strong());
                        ui.horizontal(|ui| {
                            let te = ui.add(
                                egui::TextEdit::singleline(&mut self.m3u_pl_url)
                                    .hint_text("https://.../channels.m3u8 or local path")
                                    .desired_width(210.0),
                            );
                            let add = ui.small_button("Add").clicked()
                                || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if add && !self.m3u_pl_url.trim().is_empty() {
                                let u = std::mem::take(&mut self.m3u_pl_url);
                                self.m3u.add_playlist(u, String::new());
                            }
                            if ui.small_button("File…").on_hover_text("Browse for a local .m3u / .m3u8 file").clicked() {
                                self.message = "pickm3u".into();
                            }
                        });
                        let mut pl_toggle = false;
                        let mut pl_remove: Option<usize> = None;
                        for (i, pl) in self.m3u.cfg.playlists.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut pl.enabled, "").changed() {
                                    pl_toggle = true;
                                }
                                let lbl = if pl.label.is_empty() { &pl.url_or_path } else { &pl.label };
                                ui.label(RichText::new(lbl).small()).on_hover_text(&pl.url_or_path);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").on_hover_text("Remove playlist").clicked() {
                                        pl_remove = Some(i);
                                    }
                                });
                            });
                        }
                        if pl_toggle {
                            let _ = crate::m3u::save_config(&self.m3u.cfg);
                            self.m3u.refresh_async();
                        }
                        if let Some(i) = pl_remove {
                            self.m3u.remove_playlist(i);
                        }

                        if self.m3u.cfg.has_enabled_sources() {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!self.m3u.busy, egui::Button::new("Refresh Streams").small())
                                    .clicked()
                                {
                                    self.m3u.refresh_async();
                                }
                            });
                        }
                        if !self.m3u.status.is_empty() {
                            let col = if self.m3u.busy {
                                Color32::from_rgb(235, 175, 100)
                            } else {
                                Color32::from_rgb(112, 236, 184)
                            };
                            ui.label(RichText::new(&self.m3u.status).small().color(col));
                        }
                        if !self.m3u.last_error.is_empty() {
                            let mut clear_err = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&self.m3u.last_error)
                                        .small()
                                        .color(Color32::from_rgb(248, 122, 108)),
                                );
                                if ui.small_button("×").on_hover_text("Dismiss error").clicked() {
                                    clear_err = true;
                                }
                            });
                            if clear_err {
                                self.m3u.last_error.clear();
                            }
                        }
                    });

                // ---- Source 4b: Music Video Channels (Specs -> YouTube -> .m3u)
                let mv_count = self.music_video.channels.len();
                let mv_hdr = if mv_count > 0 {
                    format!("Music Video Channels ({mv_count} ch)")
                } else {
                    "Music Video Channels (YouTube → .m3u)".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(mv_hdr).strong().small())
                    .id_salt("src_music_video")
                    .default_open(mv_count > 0 || self.music_video.busy)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Build a music video channel from Tunebat-style specs (genre, era, BPM, seed artists), a YouTube playlist URL, or subscribe to a public Channel Pack JSON (with name, badge, stingers, & tracks).")
                                .small()
                                .weak(),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Subscribe Pack").small().strong());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.mv_subscribe_url)
                                    .hint_text("https://.../channel.json (GitHub / Gist / URL)")
                                    .desired_width(215.0),
                            );
                            if ui
                                .add_enabled(
                                    !self.music_video.busy && !self.mv_subscribe_url.trim().is_empty(),
                                    egui::Button::new("Subscribe").small(),
                                )
                                .on_hover_text("Import a public Shareable Channel Pack JSON (pulls name, badge, stingers, & tracks)")
                                .clicked()
                            {
                                let u = std::mem::take(&mut self.mv_subscribe_url);
                                self.music_video.subscribe_channel_pack_async(&u);
                            }
                            if ui
                                .add_enabled(!self.music_video.busy, egui::Button::new("File…").small())
                                .on_hover_text("Import a local Channel Pack .json file")
                                .clicked()
                            {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("Channel Pack JSON", &["json"])
                                    .pick_file()
                                {
                                    self.music_video.subscribe_channel_pack_async(&p.to_string_lossy());
                                }
                            }
                        });
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Presets:").small().weak());
                            for (lbl, preset) in MusicVideoChannelSpec::presets() {
                                if ui.small_button(lbl).clicked() {
                                    self.music_video_year_min = preset.year_min.map(|v| v.to_string()).unwrap_or_default();
                                    self.music_video_year_max = preset.year_max.map(|v| v.to_string()).unwrap_or_default();
                                    self.music_video_bpm_min = preset.bpm_min.map(|v| v.to_string()).unwrap_or_default();
                                    self.music_video_bpm_max = preset.bpm_max.map(|v| v.to_string()).unwrap_or_default();
                                    self.music_video_draft = preset;
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Name").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.name)
                                    .hint_text("90s Music Videos")
                                    .desired_width(150.0),
                            );
                            ui.label(RichText::new("Bug").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.badge_text)
                                    .hint_text("VTV")
                                    .desired_width(52.0),
                            );
                            ui.label(RichText::new("Videos").small());
                            ui.add(egui::DragValue::new(&mut self.music_video_draft.track_count).range(5..=100));
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Genre / Vibe").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.genre)
                                    .hint_text("90s grunge, 80s synthpop, hip hop…")
                                    .desired_width(250.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Seed Artists").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.seed_artists)
                                    .hint_text("Nirvana, Soundgarden, Pearl Jam…")
                                    .desired_width(250.0),
                            );
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Years").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_year_min)
                                    .hint_text("1990")
                                    .desired_width(48.0),
                            );
                            ui.label("–");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_year_max)
                                    .hint_text("1999")
                                    .desired_width(48.0),
                            );
                            ui.add_space(6.0);
                            ui.label(RichText::new("BPM").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_bpm_min)
                                    .hint_text("90")
                                    .desired_width(42.0),
                            );
                            ui.label("–");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_bpm_max)
                                    .hint_text("145")
                                    .desired_width(42.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Or YT Playlist").small())
                                .on_hover_text("Public or unlisted YouTube playlist URL — acts as a live auto-syncing source of truth (up to 500 videos, no API key needed)");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.playlist_url)
                                    .hint_text("Optional https://youtube.com/playlist?list=…")
                                    .desired_width(245.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Badge Image").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.badge_image)
                                    .hint_text("Optional local PNG or public URL for corner bug")
                                    .desired_width(235.0),
                            );
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Stinger").small())
                                .on_hover_text("Local bumper clip, folder of bumpers, or a YouTube URL to download locally and play on tune-in instead of Teletext");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music_video_draft.stinger_path)
                                    .hint_text("Optional bumper clip, folder, or YT URL…")
                                    .desired_width(185.0),
                            );
                            if ui.small_button("Browse…").on_hover_text("Pick a single stinger video file").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("Video", &["mp4", "webm", "mkv", "mov", "avi", "ts", "m4v"])
                                    .pick_file()
                                {
                                    self.music_video_draft.stinger_path = p.to_string_lossy().to_string();
                                }
                            }
                            if ui.small_button("Folder…").on_hover_text("Pick a folder of stinger clips to rotate randomly on tune-in").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                    self.music_video_draft.stinger_path = p.to_string_lossy().to_string();
                                }
                            }
                            let is_url = self.music_video_draft.stinger_path.trim().starts_with("http://")
                                || self.music_video_draft.stinger_path.trim().starts_with("https://");
                            let grab_lbl = if is_url { "Download Clip" } else { "Grab Bumper" };
                            if ui
                                .add_enabled(!self.music_video.busy, egui::Button::new(grab_lbl).small())
                                .on_hover_text("Download a short local station-ID bumper into ~/.config/victr/bumpers/ so tuning in plays it immediately while the first music video buffers")
                                .clicked()
                            {
                                let slug = if self.music_video_draft.name.trim().is_empty() {
                                    "music-video".to_string()
                                } else {
                                    crate::music_video::slugify(&self.music_video_draft.name)
                                };
                                let existing_id = self
                                    .music_video
                                    .cfg
                                    .channels
                                    .iter()
                                    .find(|c| c.id == slug)
                                    .map(|c| c.id.clone());
                                let query_or_url = if is_url {
                                    self.music_video_draft.stinger_path.trim().to_string()
                                } else {
                                    "90s music television bumper ident commercial".to_string()
                                };
                                self.music_video.download_stinger_async(&query_or_url, &slug, existing_id);
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Feed Mode").small().weak());
                            let feed_label = match self.music_video_draft.feed_mode.as_str() {
                                "live_24_7" => "Live 24/7 Clock",
                                "newest_first" => "Newest First (RSS)",
                                _ => "Shuffle (Unplayed First)",
                            };
                            egui::ComboBox::from_id_salt("mv_feed_mode_combo")
                                .selected_text(feed_label)
                                .width(155.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.music_video_draft.feed_mode,
                                        "shuffle".to_string(),
                                        "Shuffle (Unplayed First)",
                                    )
                                    .on_hover_text("Lively shuffle bag that prioritizes unplayed songs & avoids back-to-back artists");
                                    ui.selectable_value(
                                        &mut self.music_video_draft.feed_mode,
                                        "live_24_7".to_string(),
                                        "Live 24/7 Clock",
                                    )
                                    .on_hover_text("Shared wall-clock 24/7 broadcast schedule — every viewer tunes into the exact same video & second");
                                    ui.selectable_value(
                                        &mut self.music_video_draft.feed_mode,
                                        "newest_first".to_string(),
                                        "Newest First (RSS)",
                                    )
                                    .on_hover_text("Plays newly added feed drops first in exact order like an RSS feed");
                                });
                            ui.label(RichText::new("Auto-sync").small().weak());
                            ui.add(
                                egui::DragValue::new(&mut self.music_video_draft.refresh_mins)
                                    .range(5..=1440)
                                    .suffix(" min"),
                            )
                            .on_hover_text("Background polling interval (minutes) for subscribed JSON feeds or linked YouTube playlists — new additions hot-swap into the next track without interrupting playback");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut self.music_video_draft.auto_drip, "Auto-drip new videos")
                                .on_hover_text("Silently discover and add 1-2 fresh matching music videos into the .m3u every few songs so the channel stays alive");
                            ui.checkbox(&mut self.music_video_draft.drop_in_mid_song, "Drop in mid-song")
                                .on_hover_text("Start partway into the first song on tune-in like channel-surfing live cable; off (default) starts cleanly at 0:00");
                            ui.checkbox(&mut self.music_video_draft.show_chyron, "Music video lower-third credits")
                                .on_hover_text("Burn classic 80s/90s Artist & Song credits at the start and end of each video");
                            // Preserve original `draft.id` when editing an existing channel so renaming
                            // it (e.g. "MTV 120 Minutes" -> "MüZ") updates in-place instead of duplicating!
                            let draft_id_trim = self.music_video_draft.id.trim().to_string();
                            let existing_id: Option<String> = if !draft_id_trim.is_empty()
                                && self.music_video.cfg.channels.iter().any(|c| c.id == draft_id_trim)
                            {
                                Some(draft_id_trim)
                            } else {
                                let slug = crate::music_video::slugify(&self.music_video_draft.name);
                                (!slug.is_empty()
                                    && self.music_video.cfg.channels.iter().any(|c| c.id == slug))
                                .then_some(slug)
                            };
                            if let Some(ref edit_id) = existing_id {
                                if ui
                                    .small_button("Save Settings")
                                    .on_hover_text("Save Name, Feed Mode, Auto-sync, Badge & Stinger changes in-place without duplicating or rebuilding the .m3u")
                                    .clicked()
                                {
                                    let mut spec = self.music_video_draft.clone();
                                    spec.id = edit_id.clone();
                                    spec.year_min = self.music_video_year_min.trim().parse().ok();
                                    spec.year_max = self.music_video_year_max.trim().parse().ok();
                                    spec.bpm_min = self.music_video_bpm_min.trim().parse().ok();
                                    spec.bpm_max = self.music_video_bpm_max.trim().parse().ok();
                                    let new_stinger = spec.stinger_path.trim().to_string();
                                    let new_name = spec.name.trim().to_string();
                                    if self.music_video.save_spec_settings(spec) {
                                        // Keep any existing channels.json override in sync so it doesn't shadow stinger/name
                                        let sk = format!("music_video:{edit_id}");
                                        if let Some(mut ov) = self.channels_file.find_override(&sk, "music_video").cloned() {
                                            ov.stinger = (!new_stinger.is_empty()).then_some(new_stinger);
                                            if !new_name.is_empty() {
                                                ov.name = Some(new_name);
                                            }
                                            let _ = self.channels_file.upsert_override(ov);
                                        }
                                        self.rebuild_lineup();
                                    }
                                }
                                if ui
                                    .small_button("New")
                                    .on_hover_text("Clear the editor to create a brand-new channel instead of editing this one")
                                    .clicked()
                                {
                                    self.music_video_draft = MusicVideoChannelSpec::default();
                                    self.music_video_year_min = "1990".into();
                                    self.music_video_year_max = "1999".into();
                                    self.music_video_bpm_min = "90".into();
                                    self.music_video_bpm_max = "145".into();
                                }
                            }
                            let can_build = !self.music_video.busy
                                && !self.music_video_draft.name.trim().is_empty()
                                && (!self.music_video_draft.genre.trim().is_empty()
                                    || !self.music_video_draft.seed_artists.trim().is_empty()
                                    || !self.music_video_draft.playlist_url.trim().is_empty());
                            if ui
                                .add_enabled(
                                    can_build,
                                    egui::Button::new(RichText::new("Build Playlist (.m3u)").strong().small()),
                                )
                                .clicked()
                            {
                                let mut spec = self.music_video_draft.clone();
                                spec.id = existing_id.unwrap_or_else(|| crate::music_video::slugify(&spec.name));
                                if self.music_video.cfg.channels.iter().all(|c| c.id != spec.id) {
                                    spec.m3u_path.clear();
                                }
                                spec.year_min = self.music_video_year_min.trim().parse().ok();
                                spec.year_max = self.music_video_year_max.trim().parse().ok();
                                spec.bpm_min = self.music_video_bpm_min.trim().parse().ok();
                                spec.bpm_max = self.music_video_bpm_max.trim().parse().ok();
                                self.music_video.upsert_and_build(spec);
                            }
                        });
                        if !self.music_video.status.is_empty() {
                            let col = if self.music_video.busy {
                                Color32::from_rgb(235, 175, 100)
                            } else if self.music_video.status.starts_with("Build failed") {
                                Color32::from_rgb(248, 122, 108)
                            } else {
                                Color32::from_rgb(112, 236, 184)
                            };
                            ui.label(RichText::new(&self.music_video.status).small().color(col));
                        }
                        if !self.music_video.cfg.channels.is_empty() {
                            ui.separator();
                            let specs_snap = self.music_video.cfg.channels.clone();
                            let mut rebuild_id: Option<String> = None;
                            let mut sync_url: Option<String> = None;
                            let mut sync_yt_id: Option<String> = None;
                            let mut drip_id: Option<String> = None;
                            let mut remove_id: Option<String> = None;
                            let mut toggle_id: Option<(String, bool)> = None;
                            let mut ban_req: Option<(String, String, String)> = None;
                            let mut clear_bans_id: Option<String> = None;
                            for spec in &specs_snap {
                                let n_vids = self.music_video.track_count_for(spec);
                                let can_drip = !spec.genre.trim().is_empty() || !spec.seed_artists.trim().is_empty();
                                let is_curating = self.mv_curate_id.as_deref() == Some(spec.id.as_str());
                                ui.horizontal_wrapped(|ui| {
                                    let mut en = spec.enabled;
                                    if ui.checkbox(&mut en, "").changed() {
                                        toggle_id = Some((spec.id.clone(), en));
                                    }
                                    ui.label(RichText::new(&spec.name).small().strong());
                                    ui.label(RichText::new(format!("({n_vids})")).small().weak());
                                    if spec.feed_mode == "live_24_7" {
                                        ui.label(
                                            RichText::new("LIVE 24/7")
                                                .small()
                                                .strong()
                                                .color(Color32::from_rgb(245, 185, 88)),
                                        )
                                        .on_hover_text("Shared 24/7 wall-clock broadcast schedule");
                                    } else if spec.feed_mode == "newest_first" {
                                        ui.label(
                                            RichText::new("RSS")
                                                .small()
                                                .strong()
                                                .color(Color32::from_rgb(112, 236, 184)),
                                        )
                                        .on_hover_text("Newest-first RSS feed order");
                                    }
                                    let has_sub_url = !spec.subscribe_url.trim().is_empty();
                                    let has_yt_pl = {
                                        let u = spec.playlist_url.trim();
                                        u.starts_with("http://") || u.starts_with("https://")
                                    };
                                    if has_sub_url || has_yt_pl {
                                        let tip = if has_sub_url {
                                            format!("Subscribed feed: {}", spec.subscribe_url)
                                        } else {
                                            format!("YouTube playlist auto-sync: {}", spec.playlist_url)
                                        };
                                        ui.label(
                                            RichText::new(format!("auto-sync {}m", spec.refresh_mins.clamp(5, 1440)))
                                                .small()
                                                .weak(),
                                        )
                                        .on_hover_text(tip);
                                    }
                                    let songs_lbl = if is_curating { "Hide Songs" } else { "Songs" };
                                    if ui
                                        .small_button(songs_lbl)
                                        .on_hover_text("Curate & ban/remove individual songs from this channel")
                                        .clicked()
                                    {
                                        self.mv_curate_id = if is_curating { None } else { Some(spec.id.clone()) };
                                    }
                                    if ui
                                        .small_button("YT Queue")
                                        .on_hover_text("Open all songs in YouTube (batches of 50) so you can click 'Save to playlist' in 1 click (zero auth!)")
                                        .clicked()
                                    {
                                        let tracks = self.music_video.tracks_for_spec(spec);
                                        let urls = crate::music_video::youtube_batch_urls(&tracks);
                                        if urls.is_empty() {
                                            self.music_video.status = "No YouTube video IDs in this channel yet.".into();
                                        } else {
                                            for u in &urls {
                                                crate::music_video::open_url_in_browser(u);
                                            }
                                            self.music_video.status = format!(
                                                "Opened {} YouTube queue tab(s) — click 'Save to playlist' in YouTube to save!",
                                                urls.len()
                                            );
                                        }
                                    }
                                    if ui
                                        .small_button("Export JSON…")
                                        .on_hover_text("Export a public Shareable Channel Pack JSON (name, badge, stingers, playlist URL, tracks & blocklist) to host on GitHub / Gist")
                                        .clicked()
                                    {
                                        if let Ok(json) = self.music_video.export_channel_pack_json(&spec.id) {
                                            if let Some(p) = rfd::FileDialog::new()
                                                .set_file_name(format!("{}.channel.json", spec.id))
                                                .add_filter("Channel Pack JSON", &["json"])
                                                .save_file()
                                            {
                                                match std::fs::write(&p, json) {
                                                    Ok(()) => {
                                                        self.music_video.status = format!("Exported channel pack -> {}", p.display());
                                                    }
                                                    Err(e) => {
                                                        self.music_video.status = format!("Export failed: {e}");
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if has_sub_url
                                        && ui
                                            .add_enabled(!self.music_video.busy, egui::Button::new("Sync").small())
                                            .on_hover_text("Pull latest tracks, badge & stingers from subscribed JSON URL")
                                            .clicked()
                                    {
                                        sync_url = Some(spec.subscribe_url.clone());
                                    } else if !has_sub_url
                                        && has_yt_pl
                                        && ui
                                            .add_enabled(!self.music_video.busy, egui::Button::new("Sync").small())
                                            .on_hover_text("Pull added/removed videos from the linked YouTube playlist right now (preserves existing chyron metadata)")
                                            .clicked()
                                    {
                                        sync_yt_id = Some(spec.id.clone());
                                    }
                                    if can_drip
                                        && ui
                                            .small_button("+ Drip")
                                            .on_hover_text("Discover & append 2 fresh matching music videos into this channel right now")
                                            .clicked()
                                    {
                                        drip_id = Some(spec.id.clone());
                                    }
                                    if ui
                                        .add_enabled(!self.music_video.busy, egui::Button::new("Rebuild").small())
                                        .on_hover_text("Re-run track discovery & YouTube sourcing into the .m3u file")
                                        .clicked()
                                    {
                                        rebuild_id = Some(spec.id.clone());
                                    }
                                    if ui
                                        .small_button("Edit")
                                        .on_hover_text("Load these specs back into the builder above")
                                        .clicked()
                                    {
                                        self.music_video_year_min = spec.year_min.map(|v| v.to_string()).unwrap_or_default();
                                        self.music_video_year_max = spec.year_max.map(|v| v.to_string()).unwrap_or_default();
                                        self.music_video_bpm_min = spec.bpm_min.map(|v| v.to_string()).unwrap_or_default();
                                        self.music_video_bpm_max = spec.bpm_max.map(|v| v.to_string()).unwrap_or_default();
                                        self.music_video_draft = spec.clone();
                                    }
                                    if ui.small_button("×").on_hover_text("Remove music video channel").clicked() {
                                        remove_id = Some(spec.id.clone());
                                    }
                                });
                                if is_curating {
                                    let tracks = self.music_video.tracks_for_spec(spec);
                                    egui::Frame::new()
                                        .fill(Color32::from_rgb(18, 21, 24))
                                        .corner_radius(4.0)
                                        .inner_margin(egui::Margin::same(6))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} songs · {} banned",
                                                        tracks.len(),
                                                        spec.blocked_ids.len()
                                                    ))
                                                    .small()
                                                    .weak(),
                                                );
                                                if !spec.blocked_ids.is_empty()
                                                    && ui
                                                        .small_button("Clear Bans")
                                                        .on_hover_text("Allow previously banned videos to be re-discovered")
                                                        .clicked()
                                                {
                                                    clear_bans_id = Some(spec.id.clone());
                                                }
                                            });
                                            egui::ScrollArea::vertical()
                                                .id_salt(format!("mv_curate_{}", spec.id))
                                                .max_height(180.0)
                                                .show(ui, |ui| {
                                                    for (ti, t) in tracks.iter().enumerate() {
                                                        ui.horizontal(|ui| {
                                                            if ui
                                                                .small_button(RichText::new("×").color(Color32::from_rgb(248, 122, 108)))
                                                                .on_hover_text("Remove & ban this song from channel")
                                                                .clicked()
                                                            {
                                                                ban_req = Some((spec.id.clone(), t.youtube_url.clone(), t.display_label()));
                                                            }
                                                            ui.label(
                                                                RichText::new(format!("{:>2}. {}", ti + 1, t.display_label()))
                                                                    .small(),
                                                            )
                                                            .on_hover_text(&t.youtube_url);
                                                        });
                                                    }
                                                });
                                        });
                                }
                                if !spec.m3u_path.is_empty() {
                                    ui.label(RichText::new(&spec.m3u_path).monospace().small().weak());
                                }
                            }
                            if let Some((id, en)) = toggle_id {
                                if let Some(s) = self.music_video.cfg.channels.iter_mut().find(|c| c.id == id) {
                                    s.enabled = en;
                                }
                                let _ = crate::music_video::save_config(&self.music_video.cfg);
                                self.music_video.reload_from_disk();
                                self.rebuild_lineup();
                            }
                            if let Some(url) = sync_url {
                                self.music_video.subscribe_channel_pack_async(&url);
                            }
                            if let Some(id) = sync_yt_id {
                                self.music_video.sync_youtube_playlist_by_id(&id);
                            }
                            if let Some(id) = rebuild_id {
                                self.music_video.rebuild_by_id(&id);
                            }
                            if let Some(id) = drip_id {
                                self.music_video.drip_now_by_id(&id);
                            }
                            if let Some((sid, url, lbl)) = ban_req {
                                if self.music_video.remove_and_ban_by_url(&sid, &url, Some(&lbl)).is_ok() {
                                    self.rebuild_lineup();
                                }
                            }
                            if let Some(id) = clear_bans_id {
                                self.music_video.clear_blocked_ids(&id);
                            }
                            if let Some(id) = remove_id {
                                if self.mv_curate_id.as_deref() == Some(id.as_str()) {
                                    self.mv_curate_id = None;
                                }
                                self.music_video.remove_by_id(&id);
                                self.rebuild_lineup();
                            }
                        }
                    });

                // ---- Source 5: Custom Integrators (Drop-in Scripts & HTTP JSON Feeds)
                let cus_count = self.custom.channels.len();
                let cus_hdr = if cus_count > 0 {
                    format!("Custom Integrators ({cus_count} ch)")
                } else {
                    "Custom Integrators".to_string()
                };
                egui::CollapsingHeader::new(RichText::new(cus_hdr).strong().small())
                    .id_salt("src_custom")
                    .default_open(cus_count > 0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Plug in custom scripts/binaries (stdout JSON) or HTTP JSON feed endpoints using the ViCTR provider JSON schema.")
                                .weak()
                                .small(),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!self.custom.busy, egui::Button::new("Rescan & Run").small())
                                .on_hover_text("Discover scripts in the providers folder and refresh all custom endpoints")
                                .clicked()
                            {
                                self.custom.refresh_async();
                            }
                            if ui
                                .small_button("Create Example Plugin")
                                .on_hover_text("Writes a documented README.md + example-channel.sh.disabled into the providers folder")
                                .clicked()
                            {
                                self.custom_msg = match crate::custom_provider::create_example_plugin() {
                                    Ok(dir) => format!("Created template in {}", dir.display()),
                                    Err(e) => e,
                                };
                            }
                        });
                        if let Some(dir) = crate::custom_provider::providers_dir() {
                            ui.label(RichText::new(format!("Plugins dir: {}", dir.display())).weak().small());
                        }
                        if !self.custom.scripts.is_empty() {
                            ui.label(RichText::new("Discovered plugin scripts").small().strong());
                            let scripts: Vec<String> = self.custom.scripts.iter().map(|s| s.file_name.clone()).collect();
                            let mut script_toggle: Option<(String, bool)> = None;
                            for fname in scripts {
                                let mut en = !self.custom.cfg.disabled_scripts.contains(&fname);
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut en, "").changed() {
                                        script_toggle = Some((fname.clone(), en));
                                    }
                                    ui.label(RichText::new(&fname).monospace().small());
                                });
                            }
                            if let Some((fname, en)) = script_toggle {
                                self.custom.set_script_enabled(&fname, en);
                            }
                        }

                        ui.add_space(4.0);
                        ui.label(RichText::new("HTTP JSON feed endpoints").small().strong());
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.custom_ep_name)
                                    .hint_text("My Feed")
                                    .desired_width(110.0),
                            );
                            ui.label("URL");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.custom_ep_url)
                                    .hint_text("https://.../channels.json")
                                    .desired_width(142.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Auth");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.custom_ep_auth)
                                    .hint_text("Optional Authorization header")
                                    .desired_width(210.0),
                            );
                            if ui
                                .add_enabled(!self.custom_ep_url.trim().is_empty(), egui::Button::new("Add Feed").small())
                                .clicked()
                            {
                                let n = std::mem::take(&mut self.custom_ep_name);
                                let u = std::mem::take(&mut self.custom_ep_url);
                                let a = std::mem::take(&mut self.custom_ep_auth);
                                self.custom.add_endpoint(n, u, a);
                            }
                        });
                        let mut ep_toggle = false;
                        let mut ep_remove: Option<usize> = None;
                        for (i, ep) in self.custom.cfg.endpoints.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut ep.enabled, "").changed() {
                                    ep_toggle = true;
                                }
                                ui.label(RichText::new(&ep.name).small()).on_hover_text(&ep.url);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").on_hover_text("Remove endpoint").clicked() {
                                        ep_remove = Some(i);
                                    }
                                });
                            });
                        }
                        if ep_toggle {
                            let _ = crate::custom_provider::save_config(&self.custom.cfg);
                            self.custom.refresh_async();
                        }
                        if let Some(i) = ep_remove {
                            self.custom.remove_endpoint(i);
                        }

                        if !self.custom_msg.is_empty() {
                            ui.label(RichText::new(&self.custom_msg).small().color(Color32::from_rgb(235, 175, 100)));
                        }
                        if !self.custom.status.is_empty() {
                            let col = if self.custom.busy {
                                Color32::from_rgb(235, 175, 100)
                            } else {
                                Color32::from_rgb(112, 236, 184)
                            };
                            ui.label(RichText::new(&self.custom.status).small().color(col));
                        }
                        if !self.custom.last_error.is_empty() {
                            let mut clear_err = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&self.custom.last_error)
                                        .small()
                                        .color(Color32::from_rgb(248, 122, 108)),
                                );
                                if ui.small_button("×").on_hover_text("Dismiss error").clicked() {
                                    clear_err = true;
                                }
                            });
                            if clear_err {
                                self.custom.last_error.clear();
                            }
                        }
                    });

                // ---- Source 6: Web Channels & Persistent Chromium Profile (PuzzleScript / PICO-8 / WeatherStar saves)
                egui::CollapsingHeader::new(RichText::new("Web Channels & Browser Saves").strong().small())
                    .id_salt("src_web_profile")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Interactive web channels (PuzzleScript, PICO-8, WeatherStar 4000+) share a persistent Chromium profile so game checkpoints, localStorage & cookies survive channel switches and restarts.")
                                .weak()
                                .small(),
                        );
                        let prof_path = web_channel::persistent_profile_dir();
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!("Profile: {}", prof_path.display()))
                                .monospace()
                                .small()
                                .weak(),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("Open chrome://settings")
                                .on_hover_text("Closes any running headless web channel and opens a normal Chromium window at chrome://settings for this profile")
                                .clicked()
                            {
                                self.web_profile_confirm_wipe = false;
                                // Gracefully stop active web channel so Chromium releases SingletonLock & flushes localStorage
                                self.web_player = None;
                                match web_channel::open_profile_settings() {
                                    Ok(msg) => {
                                        self.web_profile_msg = msg;
                                        self.web_profile_err = false;
                                    }
                                    Err(err) => {
                                        self.web_profile_msg = err;
                                        self.web_profile_err = true;
                                    }
                                }
                            }
                            if !self.web_profile_confirm_wipe {
                                if ui
                                    .small_button("Wipe Web Data")
                                    .on_hover_text("Delete all saved localStorage, cookies, IndexedDB & cache for web channels")
                                    .clicked()
                                {
                                    self.web_profile_confirm_wipe = true;
                                }
                            } else {
                                if ui
                                    .small_button(RichText::new("Confirm Wipe").color(Color32::from_rgb(248, 122, 108)).strong())
                                    .clicked()
                                {
                                    self.web_profile_confirm_wipe = false;
                                    self.web_player = None;
                                    match web_channel::wipe_profile_data() {
                                        Ok(msg) => {
                                            self.web_profile_msg = msg;
                                            self.web_profile_err = false;
                                        }
                                        Err(err) => {
                                            self.web_profile_msg = err;
                                            self.web_profile_err = true;
                                        }
                                    }
                                }
                                if ui.small_button("Cancel").clicked() {
                                    self.web_profile_confirm_wipe = false;
                                }
                            }
                        });
                        if !self.web_profile_msg.is_empty() {
                            let mut clear_msg = false;
                            let col = if self.web_profile_err {
                                Color32::from_rgb(248, 122, 108)
                            } else {
                                Color32::from_rgb(112, 236, 184)
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(&self.web_profile_msg).small().color(col));
                                if ui.small_button("×").on_hover_text("Dismiss message").clicked() {
                                    clear_msg = true;
                                }
                            });
                            if clear_msg {
                                self.web_profile_msg.clear();
                                self.web_profile_err = false;
                            }
                        }
                    });
    }

    fn games_capture_controls(&mut self, ui: &mut egui::Ui) {
        // ---- Native libretro Game Console Input (CH 03)
        let game_hdr = format!("Game Console (CH {:02} / libretro)", self.retro.cfg.channel_number.max(2));
        egui::CollapsingHeader::new(RichText::new(game_hdr).strong())
            .id_salt("tab_retro_console")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Play NES, SNES, Genesis, GB/GBA, PC Engine & Arcade ROMs directly on CH 03 using your installed libretro cores — zero-lag 240p + analog CRT sound.")
                        .weak()
                        .small(),
                );
                ui.add_space(4.0);
                let mut retro_cfg_changed = false;
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut self.retro.cfg.enabled, "Enable CH").changed() {
                        retro_cfg_changed = true;
                    }
                    let mut ch_n = self.retro.cfg.channel_number.max(2) as i32;
                    if ui.add(egui::DragValue::new(&mut ch_n).range(2..=99)).changed() {
                        self.retro.cfg.channel_number = ch_n as u16;
                        retro_cfg_changed = true;
                    }
                    if ui.small_button("Tune Now").clicked() {
                        let n = self.retro.cfg.channel_number.max(2);
                        self.tune_channel(n);
                    }
                });
                if retro_cfg_changed {
                    let _ = retro::save_config(&self.retro.cfg);
                    self.retro.rescan();
                    self.rebuild_lineup();
                }
                ui.horizontal(|ui| {
                    if ui.button("Load ROM…").clicked() {
                        self.message = "pickrom".into();
                    }
                    if ui.button("Add ROM Folder…").clicked() {
                        self.message = "pickromdir".into();
                    }
                    if ui.small_button("Rescan").clicked() {
                        self.retro.rescan();
                        self.rebuild_lineup();
                    }
                });
                if !self.retro.cores.is_empty() {
                    let cur_core_lbl = if self.retro_selected_core.is_empty() {
                        "Auto-detect by ROM extension".to_string()
                    } else {
                        self.retro_selected_core.clone()
                    };
                    ui.horizontal(|ui| {
                        ui.label("Core");
                        egui::ComboBox::from_id_salt("retro_core_sel")
                            .selected_text(cur_core_lbl)
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(self.retro_selected_core.is_empty(), "Auto-detect by ROM extension")
                                    .clicked()
                                {
                                    self.retro_selected_core.clear();
                                }
                                for c in &self.retro.cores {
                                    if ui
                                        .selectable_label(self.retro_selected_core == c.name, &c.name)
                                        .clicked()
                                    {
                                        self.retro_selected_core = c.name.clone();
                                    }
                                }
                            });
                    });
                }
                self.retro_gamepad_selector(ui, "retro_gp_tab");
                if let Some(rp) = &self.retro_player {
                    let (gname, cname, status, active_gp, paused, running, powered_on, cart_state, state_slot, fast_forward) = {
                        let sh = rp.shared.lock().unwrap();
                        (
                            sh.game_name.clone(),
                            sh.core_name.clone(),
                            sh.status.clone(),
                            sh.active_gamepad.clone(),
                            sh.paused,
                            sh.running,
                            sh.powered_on,
                            sh.cart_state,
                            sh.state_slot,
                            sh.fast_forward,
                        )
                    };
                    ui.separator();
                    let title_line = if cname.is_empty() {
                        format!("Cartridge: {gname}")
                    } else {
                        format!("Cartridge: {gname} ({cname})")
                    };
                    ui.label(RichText::new(title_line).strong().color(Color32::from_rgb(138, 240, 178)));
                    ui.label(RichText::new(status).weak().small());
                    if running && !active_gp.is_empty() {
                        ui.label(RichText::new(format!("Active pad: {active_gp}")).small().color(Color32::from_rgb(156, 224, 186)));
                    }
                    let mut eject = false;
                    if running {
                        eject = Self::render_retro_action_bar(
                            ui,
                            rp,
                            paused,
                            powered_on,
                            cart_state,
                            state_slot,
                            fast_forward,
                        );
                    }
                    if eject {
                        self.retro_player = None;
                    }
                }
                if !self.retro.cfg.rom_dirs.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("ROM Folders").strong().small());
                    let mut rm_dir: Option<usize> = None;
                    for (i, d) in self.retro.cfg.rom_dirs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let lbl = std::path::Path::new(d)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(d);
                            ui.label(RichText::new(lbl).small()).on_hover_text(d);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("Remove ROM folder").clicked() {
                                    rm_dir = Some(i);
                                }
                            });
                        });
                    }
                    if let Some(idx) = rm_dir {
                        self.retro.remove_rom_dir(idx);
                        self.rebuild_lineup();
                    }
                }
                if !self.retro.status.is_empty() {
                    ui.label(RichText::new(&self.retro.status).small().color(Color32::from_rgb(112, 236, 184)));
                }
                ui.label(
                    RichText::new("Pad: Arrows=D-Pad · Z/X=B/A · A/S=Y/X · Q/W=L/R · Enter=Start · Backspace=Select\nConsole: F1=Reset · F2/F4=Save/Load · F6/F7=Slot 0–9 · F3=Pause (⇧F3 Step) · F8=Pull Cart (⇧F8 Tilt) · F9=Power · F10=FF 3×")
                        .weak()
                        .small(),
                );
            });

        ui.add_space(6.0);

        // ---- Built-in High-Res Sitron RI200c Color CRT Terminal (PTY)
        let term_hdr = if self.terminal_player.is_some() {
            "Sitron RI200c CRT Terminal (LIVE)".to_string()
        } else {
            "Sitron RI200c CRT Terminal (PTY — Shell / CLI / TUI)".to_string()
        };
        egui::CollapsingHeader::new(RichText::new(term_hdr).strong())
            .id_salt("tab_crt_terminal")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Run any interactive shell, retro CLI game, or TUI app directly inside the CRT phosphor at crisp 92x29 pixel-perfect resolution (Alt+S opens Settings, F11 Fullscreen).")
                        .weak()
                        .small(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Command:").small());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.terminal_cmd_input)
                            .hint_text("leave empty for default shell")
                            .desired_width(210.0),
                    );
                });
                let mut launch_term: Option<Option<String>> = None;
                let mut stop_term = false;
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Launch Command").clicked() {
                        let c = self.terminal_cmd_input.trim().to_string();
                        launch_term = Some(if c.is_empty() { None } else { Some(c) });
                    }
                    if ui.button("Launch Shell").clicked() {
                        launch_term = Some(None);
                    }
                    if self.terminal_player.is_some() && ui.button("Stop Terminal").clicked() {
                        stop_term = true;
                    }
                });
                if let Some(tp) = &self.terminal_player {
                    let cur_ph = tp.phosphor();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Phosphor:").small());
                        for ph in TerminalPhosphor::ALL {
                            if ui.selectable_label(cur_ph == ph, ph.label()).clicked() {
                                tp.set_phosphor(ph);
                            }
                        }
                    });
                    let st = tp.shared.lock().unwrap().status.clone();
                    ui.label(RichText::new(st).small().color(Color32::from_rgb(112, 236, 184)));
                } else if !self.terminal_error.is_empty() {
                    ui.label(RichText::new(&self.terminal_error).small().color(Color32::from_rgb(248, 122, 108)));
                }
                if stop_term {
                    self.terminal_player = None;
                    self.video_image = None;
                    self.video_frame_no = 0;
                }
                if let Some(cmd_opt) = launch_term {
                    if self.osc_server.is_none() {
                        self.start_osc_server(9000);
                    }
                    self.start_terminal(cmd_opt.as_deref(), true);
                }
            });

        ui.add_space(6.0);

        // ---- External Emulator Window / Monitor / USB Capture Card (AV 1)
        let cap_hdr = if self.capture_player.is_some() {
            "External Input / Capture (LIVE)".to_string()
        } else {
            "External Input / Capture (Dolphin, PCSX2, RetroArch…)".to_string()
        };
        egui::CollapsingHeader::new(RichText::new(cap_hdr).strong())
            .id_salt("tab_capture_input")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Mirror any running emulator window (Dolphin, PCSX2, RetroArch, etc.), Wayland monitor, or USB HDMI/Composite capture card (/dev/video0) directly into the CRT.")
                        .weak()
                        .small(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Scan Windows & Devices").clicked() {
                        self.capture_windows = capture::list_open_windows();
                        self.capture_monitors = capture::list_monitors();
                        self.capture_v4l2 = capture::list_v4l2_devices();
                    }
                    if self.capture_player.is_some() && ui.button("Stop Capture").clicked() {
                        self.capture_player = None;
                    }
                });
                let mut cap_start: Option<(String, String)> = None;
                ui.horizontal_wrapped(|ui| {
                    for (lbl, q) in [
                        ("Dolphin", "capture://window/dolphin"),
                        ("PCSX2", "capture://window/pcsx2"),
                        ("RetroArch", "capture://window/retroarch"),
                    ] {
                        if ui
                            .button(lbl)
                            .on_hover_text(format!("Mirror any open {lbl} window onto the CRT (auto-waits until launched)"))
                            .clicked()
                        {
                            cap_start = Some((lbl.to_string(), q.to_string()));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.capture_custom_query)
                            .hint_text("Window title/class or capture:// URL")
                            .desired_width(280.0),
                    );
                    let go = ui.button("Mirror").clicked()
                        || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    if go && !self.capture_custom_query.trim().is_empty() {
                        let raw = self.capture_custom_query.trim().to_string();
                        let url = if capture::is_capture_url(&raw) {
                            raw.clone()
                        } else {
                            format!("capture://window/{raw}")
                        };
                        cap_start = Some((raw, url));
                    }
                });
                if !self.capture_windows.is_empty() {
                    ui.add_space(3.0);
                    ui.label(RichText::new("Open windows (click to mirror)").small().strong());
                    let wins = self.capture_windows.clone();
                    for w in wins {
                        let lbl = w.label();
                        let url = format!("capture://window/{}", w.match_key());
                        if ui.selectable_label(false, &lbl).clicked() {
                            cap_start = Some((lbl, url));
                        }
                    }
                }
                if !self.capture_monitors.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Displays:").weak().small());
                        for m in self.capture_monitors.clone() {
                            if ui.small_button(&m).clicked() {
                                cap_start = Some((m.clone(), format!("capture://output/{m}")));
                            }
                        }
                    });
                }
                if !self.capture_v4l2.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Capture cards:").weak().small());
                        for d in self.capture_v4l2.clone() {
                            if ui.small_button(&d).clicked() {
                                cap_start = Some((d.clone(), format!("capture://v4l2{d}")));
                            }
                        }
                    });
                }
                if let Some((lbl, url)) = cap_start {
                    self.guide.active = false;
                    self.sim.switch_channel();
                    self.apply_channel_profile("game", None);
                    self.start_video_at(url, 0.0);
                    self.video_name = format!("AV 1 · {lbl}");
                    self.osd.show_channel(0, "AV1", &lbl, self.s.mono);
                }
                if let Some(cp) = &self.capture_player {
                    let st = cp.shared.lock().unwrap().status.clone();
                    ui.label(RichText::new(st).small().color(Color32::from_rgb(112, 236, 184)));
                }
                ui.label(
                    RichText::new("Tip: Pin Dolphin/PCSX2 to a channel in channels.json with kind:\"capture\" and stream_url:\"capture://window/dolphin\".")
                        .weak()
                        .small(),
                );
            });
    }

    fn start_video_at(&mut self, src: String, start: f64) {
        // Stop any previous player FIRST so teardown cannot race with the new audio/video session,
        // and clear the previous channel's frame immediately so static plays until frame #1 arrives.
        self.stop_vcr_shuttle_silent();
        self.player = None;
        self.web_player = None;
        self.retro_player = None;
        self.capture_player = None;
        self.terminal_player = None;
        self.video_image = None;
        self.video_raw_composite = None;
        self.video_frame_no = 0;
        self.video_url = src.clone();
        self.tune_started_at = std::time::Instant::now();
        self.last_tune_start_secs = start;
        let _ = self.splash.skip();
        self.startup_dest_pending = false;
        if self.current_channel.is_none() && self.screenshot.is_none() {
            self.app_cfg.last_watched = Some(LastWatched::LocalVideo { src: src.clone(), pos_secs: start });
            let _ = settings::save_app_config(&self.app_cfg);
        }
        if capture::is_capture_url(&src) {
            self.capture_player = Some(CapturePlayer::start(&src));
            self.video_name = src.clone();
            self.video_frame_no = 0;
            self.s.pattern = Pattern::Video;
            self.reset_trails = true;
            if self.pip_player.is_some() && self.pip_audio_mix < 0.25 {
                self.pip_audio_mix = 0.5;
            }
            self.sync_player_volumes();
            return;
        }
        if retro::is_retro_url(&src) {
            let (rom_path, core_hint) = retro::parse_retro_url(&src);
            let ch_num = self.retro.cfg.channel_number.max(2);
            if rom_path.is_empty() || rom_path == "standby" || !std::path::Path::new(&rom_path).is_file() {
                let msg = if rom_path == "standby" || rom_path.is_empty() {
                    String::new()
                } else {
                    format!("ROM not found: {rom_path}")
                };
                self.retro_player = Some(RetroPlayer::start_standby(ch_num, &msg));
            } else {
                let hint = core_hint.as_deref().or_else(|| {
                    if self.retro_selected_core.is_empty() {
                        None
                    } else {
                        Some(self.retro_selected_core.as_str())
                    }
                });
                if let Some(core) = retro::select_core_for_rom(
                    std::path::Path::new(&rom_path),
                    &self.retro.cores,
                    hint,
                    &self.retro.cfg.preferred_cores,
                )
                .cloned()
                {
                    let ring = self.audio.as_ref().map(|a| a.ring.clone());
                    let gamepad_dev = self.retro.cfg.gamepad_device.clone();
                    let core_opts = self.retro.cfg.core_options.clone();
                    self.retro_last_osd_seq = 0;
                    self.retro_last_sync_jolt_seq = 0;
                    self.retro_player = Some(RetroPlayer::start(
                        core.path,
                        std::path::PathBuf::from(&rom_path),
                        ring,
                        gamepad_dev,
                        core_opts,
                    ));
                    self.retro.set_last_rom(&rom_path);
                    self.rebuild_lineup();
                } else {
                    let msg = format!("No libretro core found for {rom_path}");
                    self.retro_player = Some(RetroPlayer::start_standby(ch_num, &msg));
                }
            }
            self.video_name = format!("CH {:02} GAME", ch_num);
            self.video_frame_no = 0;
            self.s.pattern = Pattern::Video;
            self.reset_trails = true;
            if self.pip_player.is_some() && self.pip_audio_mix < 0.25 {
                self.pip_audio_mix = 0.5;
            }
            self.sync_player_volumes();
            return;
        }
        if web_channel::is_web_channel_url(&src) {
            if self.pip_player.is_some() && self.pip_audio_mix < 0.25 {
                self.pip_audio_mix = 0.5;
            }
            let (main_gain, _) = self.pip_audio_gains();
            let init_vol = if self.muted || !self.s.sound || !self.sim.power_on {
                0.0
            } else {
                self.s.volume * main_gain
            };
            let gamepad_dev = self.retro.cfg.gamepad_device.clone();
            self.web_player = Some(WebPlayer::start(&src, init_vol, gamepad_dev));
            self.video_name = web_channel::normalize_web_target_url(&src);
            self.video_frame_no = 0;
            self.s.pattern = Pattern::Video;
            self.reset_trails = true;
            self.sync_player_volumes();
            return;
        }
        if self.mpv_bootstrap.is_busy() {
            self.pending_video_retry = Some((src.clone(), start));
        } else if !crate::mpv::has_libmpv() && mpv_bootstrap::supports_auto_install() {
            self.pending_video_retry = Some((src.clone(), start));
            if !self.mpv_bootstrap.auto_attempted {
                self.mpv_bootstrap.start_install(true);
            }
        } else {
            self.pending_video_retry = None;
        }
        let (main_gain, _) = self.pip_audio_gains();
        let ring = self.audio.as_ref().and_then(|a| a.active_ring());
        let opts = StartOpts {
            volume: if !self.muted && self.s.sound && self.sim.power_on {
                (self.s.volume * main_gain * 100.0) as f64
            } else {
                0.0
            },
            crop: self.crop,
            start,
            user_config: self.use_my_mpv,
            audio_delay: self.s.audio_sync_ms as f64 / 1000.0,
            audio_lang: self.app_cfg.audio_lang.clone(),
            sub_lang: self.app_cfg.sub_lang.clone(),
        };
        self.last_track_osd_seq = 0;
        self.player = Some(Player::start(&src, opts, ring));
        self.sync_player_volumes();
        self.video_name = if src.contains("://") {
            src.clone()
        } else {
            std::path::Path::new(&src).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| src.clone())
        };
        self.video_frame_no = 0;
        self.s.pattern = Pattern::Video;
        self.reset_trails = true;
    }

    fn stop_vcr_shuttle_silent(&mut self) {
        if self.vcr_shuttle_speed != 0.0 {
            self.vcr_shuttle_speed = 0.0;
            self.sim.set_vcr_shuttle(0.0);
            if let Some(p) = &self.player {
                p.set_shuttle(0.0);
            }
            if let Some(pp) = &self.pip_player {
                pp.set_shuttle(0.0);
            }
        }
    }

    fn vcr_shuttle_label(speed: f32) -> &'static str {
        if speed >= 24.0 {
            "FF >>>> 32X"
        } else if speed >= 12.0 {
            "FF >>> 16X"
        } else if speed >= 6.0 {
            "FF >>> 8X"
        } else if speed > 0.1 {
            "FF >> 4X"
        } else if speed <= -24.0 {
            "REW <<<< 32X"
        } else if speed <= -12.0 {
            "REW <<< 16X"
        } else if speed <= -6.0 {
            "REW <<< 8X"
        } else if speed < -0.1 {
            "REW << 4X"
        } else {
            "PLAY >"
        }
    }

    fn show_video_progress_osd(&mut self, label: &str, override_pos: Option<f64>) {
        if let Some(p) = self.big_mpv_player() {
            let (pos, dur) = {
                let sh = p.shared.lock().unwrap();
                (sh.pos, sh.duration)
            };
            let p_eff = override_pos.unwrap_or(pos).clamp(0.0, if dur > 0.0 { dur } else { f64::MAX });
            self.osd.show_progress(label, p_eff, dur);
        }
    }

    fn set_vcr_shuttle(&mut self, speed: f32) {
        let was_shuttling = self.vcr_shuttle_speed != 0.0;
        self.vcr_shuttle_speed = speed;
        self.sim.set_vcr_shuttle(speed);
        let lbl = Self::vcr_shuttle_label(speed);
        if let Some(p) = self.big_mpv_player() {
            p.set_shuttle(speed as f64);
            if speed > 0.1 {
                if speed > 8.5 {
                    self.vcr_rw_last_step = std::time::Instant::now() - std::time::Duration::from_millis(250);
                }
                self.osd.show_action(lbl);
                self.show_video_progress_osd(lbl, None);
            } else if speed < -0.1 {
                self.vcr_rw_last_step = std::time::Instant::now() - std::time::Duration::from_millis(250);
                self.osd.show_action(lbl);
                self.show_video_progress_osd(lbl, None);
            } else if was_shuttling {
                self.osd.show_action("PLAY >");
                self.show_video_progress_osd("PLAY >", None);
            }
        }
    }

    fn cycle_vcr_shuttle(&mut self, dir: f32) {
        if self.big_mpv_player().is_none() {
            return;
        }
        let s = self.vcr_shuttle_speed;
        let next = if dir > 0.0 {
            if s > 0.1 && s < 6.0 {
                8.0
            } else if s >= 6.0 && s < 12.0 {
                16.0
            } else if s >= 12.0 && s < 24.0 {
                32.0
            } else {
                4.0
            }
        } else if s < -0.1 && s > -6.0 {
            -8.0
        } else if s <= -6.0 && s > -12.0 {
            -16.0
        } else if s <= -12.0 && s > -24.0 {
            -32.0
        } else {
            -4.0
        };
        self.set_vcr_shuttle(next);
    }

    fn seek_video_rel(&mut self, delta: f64) {
        self.stop_vcr_shuttle_silent();
        if let Some(p) = self.big_mpv_player() {
            let cur_pos = p.shared.lock().unwrap().pos;
            p.seek(delta);
            self.sim.trigger_seek_shuttle(delta as f32);
            let secs = delta.abs().round() as i64;
            let lbl = if delta >= 0.0 {
                format!("FF >> +{secs}S")
            } else {
                format!("REW << -{secs}S")
            };
            self.osd.show_action(&lbl);
            self.show_video_progress_osd(&lbl, Some((cur_pos + delta).max(0.0)));
        }
    }

    fn seek_video_abs(&mut self, target: f64, prev_pos: f64) {
        self.stop_vcr_shuttle_silent();
        if let Some(p) = self.big_mpv_player() {
            let delta = target - prev_pos;
            p.seek_abs(target);
            self.sim.trigger_seek_shuttle(if delta.abs() < 0.25 { 5.0 } else { delta as f32 });
            let lbl = if delta < 0.0 { "REW <<" } else { "FF >>" };
            self.osd.show_action(lbl);
            self.show_video_progress_osd(lbl, Some(target));
        }
    }

    fn pick_video(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Videos", &["mp4", "mkv", "webm", "avi", "mov", "m4v", "mpg", "mpeg", "ts", "flv", "wmv", "ogv", "3gp", "vob"])
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.start_video(path.to_string_lossy().to_string());
        }
    }

    fn video_controls(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Video through mpv").strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut stop = false;
                ui.horizontal(|ui| {
                    if ui.button("Open a video…").clicked() {
                        self.message = "pickvideo".into();
                    }
                    if (self.player.is_some()
                        || self.web_player.is_some()
                        || self.retro_player.is_some()
                        || self.capture_player.is_some()
                        || self.terminal_player.is_some())
                        && ui.button("Stop").clicked()
                    {
                        stop = true;
                    }
                });
                if stop {
                    self.stop_vcr_shuttle_silent();
                    self.player.take();
                    self.web_player.take();
                    self.retro_player.take();
                    self.capture_player.take();
                    self.terminal_player.take();
                    self.video_image = None;
                    self.video_frame_no = 0;
                }
                ui.horizontal(|ui| {
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.video_url).hint_text("file path or URL (mpv + yt-dlp)").desired_width(260.0),
                    );
                    let go = ui.button("Play").clicked() || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    if go && !self.video_url.trim().is_empty() {
                        let u = self.video_url.trim().to_string();
                        self.start_video(u);
                    }
                });
                let mut toggle = false;
                let mut seek: Option<f64> = None;
                let mut seek_abs: Option<(f64, f64)> = None;
                let mut shuttle_cmd: Option<f32> = None; // 0 = play, -1 = cycle RW, +1 = cycle FF
                if let Some(p) = &self.player {
                    let sh = p.shared.lock().unwrap();
                    let (pos, dur, paused, running) = (sh.pos, sh.duration, sh.paused, sh.running);
                    let status = format!("{} — {}", self.video_name, sh.status);
                    let backend = sh.backend;
                    drop(sh);
                    ui.label(RichText::new(status).small());
                    if !backend.is_empty() {
                        ui.label(RichText::new(format!("via {backend}")).weak().small());
                    }
                    if running {
                        let rw_on = self.vcr_shuttle_speed < -0.1;
                        let ff_on = self.vcr_shuttle_speed > 0.1;
                        ui.horizontal_wrapped(|ui| {
                            let rw_lbl = if self.vcr_shuttle_speed <= -24.0 {
                                "<<<< 32×"
                            } else if self.vcr_shuttle_speed <= -12.0 {
                                "<<< 16×"
                            } else if self.vcr_shuttle_speed <= -6.0 {
                                "<<< 8×"
                            } else if rw_on {
                                "<< 4×"
                            } else {
                                "<< RW"
                            };
                            if ui
                                .add(egui::Button::new(rw_lbl).selected(rw_on))
                                .on_hover_text("VHS Rewind picture search (click to step 4× → 8× → 16× → 32×, Space or Play to resume)")
                                .clicked()
                            {
                                shuttle_cmd = Some(-1.0);
                            }
                            let play_lbl = if rw_on || ff_on || paused { "Play >" } else { "Pause ||" };
                            if ui.button(play_lbl).clicked() {
                                if rw_on || ff_on {
                                    shuttle_cmd = Some(0.0);
                                } else {
                                    toggle = true;
                                }
                            }
                            let ff_lbl = if self.vcr_shuttle_speed >= 24.0 {
                                "32× >>>>"
                            } else if self.vcr_shuttle_speed >= 12.0 {
                                "16× >>>"
                            } else if self.vcr_shuttle_speed >= 6.0 {
                                "8× >>>"
                            } else if ff_on {
                                "4× >>"
                            } else {
                                "FF >>"
                            };
                            if ui
                                .add(egui::Button::new(ff_lbl).selected(ff_on))
                                .on_hover_text("VHS Fast-Forward picture search (click to step 4× → 8× → 16× → 32×, Space or Play to resume)")
                                .clicked()
                            {
                                shuttle_cmd = Some(1.0);
                            }
                            if ui.button("−10 s").clicked() {
                                seek = Some(-10.0);
                            }
                            if ui.button("+10 s").clicked() {
                                seek = Some(10.0);
                            }
                            ui.label(RichText::new(format!("{} / {}", hms(pos), hms(dur))).monospace().small());
                        });
                        if dur > 0.0 {
                            let mut v = self.seek_drag.unwrap_or(pos);
                            let r = ui.add(Slider::new(&mut v, 0.0..=dur).show_value(false).text("position"));
                            if r.dragged() {
                                let dir = v - self.seek_drag_last;
                                if dir.abs() > 0.05 {
                                    self.sim.trigger_scrub_shuttle(dir as f32);
                                    self.seek_drag_last = v;
                                } else if self.seek_drag.is_none() {
                                    self.seek_drag_last = pos;
                                }
                                let lbl = if dir < 0.0 { "REW <<" } else { "FF >>" };
                                self.osd.show_progress(lbl, v, dur);
                                self.seek_drag = Some(v);
                            } else if r.drag_stopped() || r.clicked() {
                                seek_abs = Some((v, pos));
                                self.seek_drag = None;
                            }
                        }
                    }
                } else if let Some(wp) = &self.web_player {
                    let st = wp.shared.lock().unwrap().status.clone();
                    ui.label(RichText::new(format!("{} — {}", self.video_name, st)).small());
                    ui.label(RichText::new("via headless Chromium CDP (640×480)").weak().small());
                }
                if ui
                    .checkbox(&mut self.crop, "Crop widescreen to fill 4:3 (Shift+Z)")
                    .on_hover_text("Pan-and-scan widescreen video so it fills the 4:3 CRT screen without letterbox bars (shortcut: Shift+Z).")
                    .changed()
                {
                    if let Some(p) = &self.player {
                        p.crop(self.crop);
                    }
                    self.osd.show_action(if self.crop { "4:3 CROP ON" } else { "4:3 CROP OFF" });
                }
                ui.checkbox(&mut self.use_my_mpv, "Use my mpv settings (mpv.conf, key bindings, scripts)")
                    .on_hover_text("Loads your own mpv configuration. Your mpv keys work while the mouse is over the TV.");
                ui.add_space(4.0);
                ui.label(RichText::new("Link with my mpv").strong().small());
                ui.horizontal(|ui| {
                    if ui
                        .button("Add Ctrl+T shortcut to mpv")
                        .on_hover_text("Installs a tiny mpv script. In mpv, press Ctrl+T to pause there and continue watching on this TV.")
                        .clicked()
                    {
                        self.link_msg = match crate::link::install_mpv_script() {
                            Ok(files) => format!(
                                "Done. Restart mpv, then press Ctrl+T while watching to send the video here.\nInstalled: {}",
                                files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ")
                            ),
                            Err(e) => format!("Couldn't install the mpv script: {e}"),
                        };
                    }
                });
                if !self.link_msg.is_empty() {
                    ui.label(RichText::new(&self.link_msg).small());
                }
                ui.label(
                    RichText::new(
                        "Needs mpv installed. You can also drop a video onto the window, or run: victr --mpv <file or URL> [--start seconds].",
                    )
                    .weak()
                    .small(),
                );
                if let Some(cmd) = shuttle_cmd {
                    if cmd == 0.0 {
                        self.set_vcr_shuttle(0.0);
                    } else {
                        self.cycle_vcr_shuttle(cmd);
                    }
                }
                if toggle {
                    if let Some(p) = &self.player {
                        p.toggle_pause();
                    }
                }
                if let Some(d) = seek {
                    self.seek_video_rel(d);
                }
                if let Some((t, prev)) = seek_abs {
                    self.seek_video_abs(t, prev);
                }
            });
    }

    fn is_waiting_for_first_frame(&self) -> bool {
        if self.guide.active || self.splash.is_active() {
            return false;
        }
        if self.pending_tune_channel.is_some() {
            return true;
        }
        let has_active_stream = self.player.is_some()
            || self.web_player.is_some()
            || self.retro_player.is_some()
            || self.capture_player.is_some()
            || self.terminal_player.is_some();
        self.s.pattern == Pattern::Video && has_active_stream && self.video_image.is_none()
    }

    /// True when the active stream is an online web/live stream (YouTube Live, M3U8/HLS,
    /// or `web://` channel) rather than local files, Jellyfin, Plex, retro console, or capture.
    fn is_web_stream_source(&self) -> bool {
        if self.web_player.is_some() {
            return true;
        }
        if self.player.is_some() {
            let is_http = self.video_url.starts_with("http://") || self.video_url.starts_with("https://");
            if !is_http {
                return false;
            }
            if let Some(w) = &self.active_watch {
                if matches!(w.provider_id.as_str(), "jellyfin" | "plex" | "folders") {
                    return false;
                }
            }
            return true;
        }
        false
    }

    /// Computes Teletext data-channel state (`Loading` or `Inactive`) ONLY for online web
    /// stream videos and `web://` channels while waiting for frame #1 (after a brief 0.35s RF static pop).
    /// Jellyfin, Plex, local files, retro consoles, and capture stay pure classic RF static.
    fn teletext_status(&self) -> Option<(TeletextMode, String, &'static str)> {
        if self.seamless_transition || !self.is_waiting_for_first_frame() || !self.is_web_stream_source() {
            return None;
        }
        let elapsed = self.tune_started_at.elapsed().as_secs_f32();
        let (mode, status, kind) = if let Some(p) = &self.player {
            let (running, ended, st) = {
                let sh = p.shared.lock().unwrap();
                (sh.running, sh.ended, sh.status.clone())
            };
            let kind = "WEB STREAM";
            if ended || !running {
                let reason = if st.is_empty() || st == "Loading…" || st == "Playing" {
                    "OFF AIR / STREAM UNAVAILABLE".to_string()
                } else {
                    st
                };
                (TeletextMode::Inactive, reason, kind)
            } else if elapsed >= 18.0 {
                (TeletextMode::Inactive, "TIMED OUT - NO SIGNAL".to_string(), kind)
            } else {
                let msg = if st.is_empty() || st == "Starting mpv…" || st == "Loading…" {
                    "CONNECTING & BUFFERING...".to_string()
                } else {
                    st
                };
                (TeletextMode::Loading, msg, kind)
            }
        } else if let Some(wp) = &self.web_player {
            let (running, st) = {
                let sh = wp.shared.lock().unwrap();
                (sh.running, sh.status.clone())
            };
            if !running {
                (TeletextMode::Inactive, st, "WEB CHANNEL")
            } else if elapsed >= 20.0 {
                (TeletextMode::Inactive, "TIMED OUT - NO RESPONSE".to_string(), "WEB CHANNEL")
            } else {
                (TeletextMode::Loading, st, "WEB CHANNEL")
            }
        } else {
            return None;
        };

        // Keep a crisp ~0.35s authentic RF static burst on initial channel change before
        // cutting cleanly to the Teletext status page (or immediately on error/inactive).
        if mode == TeletextMode::Loading && elapsed < 0.35 {
            return None;
        }
        Some((mode, status, kind))
    }

    /// True during the brief initial RF static snow burst (~0.35s) right after switching channels
    /// before either frame #1 arrives or the Teletext tuning/buffering screen takes over.
    fn is_tuning_static(&self) -> bool {
        !self.seamless_transition && self.is_waiting_for_first_frame() && self.teletext_status().is_none()
    }

    fn update_audio(&mut self) {
        let tuning_static = self.is_tuning_static();
        let (main_gain, _) = self.pip_audio_gains();
        let retro_pip_scale = if self.retro_player.is_some() && self.pip_player.is_some() {
            main_gain
        } else {
            1.0
        };
        let Some(a) = &self.audio else { return };
        let s = &self.s;
        let mut p = a.params.lock().unwrap();
        p.enabled = s.sound;
        p.volume = if self.muted { 0.0 } else { s.volume * retro_pip_scale };
        p.tv_speaker = s.tv_speaker;
        p.mono = s.mono;
        p.screen_inches = s.screen_inches;
        p.whine = s.whine;
        p.power_on = self.sim.power_on;
        p.warm = self.sim.warm;
        p.degauss_t = self.sim.degauss_t;
        p.channel_switch_t = self.sim.channel_switch_t;
        p.whack_t = self.sim.whack_t;
        p.splash_static = if self.splash.is_static() || tuning_static { 1.0 } else { 0.0 };
        p.bleed_hum = self.bleed_overlay.as_ref().map_or(0.0, |b| b.envelope());
        p.ping_seq = self.osc_ping_seq;
        p.ping_kind = self.osc_ping_kind;
        p.tick_seq = self.osc_tick_seq;
        p.tick_kind = self.osc_tick_kind;
        p.test_tone = s.test_tone
            && s.pattern == Pattern::ColorBars
            && !self.splash.is_active()
            && !self.mpv_bootstrap.is_busy();
        let (c_sig_drop, c_noise, c_ghost, c_track, c_warble, c_hum, c_ripple) = self.sim.chaos_audio_offsets();
        let (ch_ft, ch_tr) = self.sim.channel_aft_offsets();
        p.rf = s.input == Input::Rf;
        p.snr_db = (s.signal_db - c_sig_drop - ch_ft.abs() * 8.0).max(-25.0);
        p.fine_tune = (s.fine_tune + ch_ft).clamp(-1.0, 1.0);
        p.ghost = (s.ghost_amp + c_ghost).clamp(-0.6, 0.6);
        p.hum = (s.hum + c_hum).min(1.0);
        p.impulse = s.impulse;
        p.extra_noise = s.extra_noise + c_noise + ch_ft.abs() * 0.06;
        p.vcr = s.vcr;
        let base_bw = match s.tape_speed {
            TapeSpeed::Sp => 10.0,
            TapeSpeed::Lp => 7.0,
            TapeSpeed::Ep => 5.0,
        };
        p.tape_bw_khz = base_bw * (1.0 - 0.35 * s.tape_wear);
        p.tape_wear = s.tape_wear;
        p.tracking = (s.tracking + c_track + ch_tr).clamp(-1.0, 1.0);
        p.dropouts = s.dropouts;
        p.wow = s.timebase_jitter + c_warble;
        p.head_switch = s.head_switch;
        let (sh_amt, sh_spd) = self.sim.shuttle_audio_state();
        p.shuttle = sh_amt;
        p.shuttle_speed = sh_spd;
        p.age = (s.age_hours / 40000.0).clamp(0.0, 1.0);
        p.ripple = s.ripple + c_ripple;
    }

    fn sound_controls(&mut self, ui: &mut egui::Ui) {
        let status = self.audio.as_ref().map(|a| a.status.lock().unwrap().clone()).unwrap_or_default();
        let mut vol_dirty = false;
        let mut sync_dirty = false;
        let pip_active = self.pip_player.is_some();
        let mut pip_mix = self.pip_audio_mix;
        let s = &mut self.s;
        egui::CollapsingHeader::new(RichText::new("Sound").strong())
            .default_open(true)
            .show(ui, |ui| {
                if ui
                    .checkbox(&mut s.sound, "Sound on")
                    .on_hover_text(
                        "The sound goes through the same signal path as the picture: antenna static, tuning, hum, tape wear, and the TV's own speaker.",
                    )
                    .changed()
                {
                    vol_dirty = true;
                }
                if sl(ui, &mut s.volume, 0.0..=1.0, "Volume", "").changed() {
                    vol_dirty = true;
                }
                // Picture-in-Picture A / Both / B audio crossfader
                let (mg, pg) = victr_core::pip::pip_mix_gains(pip_mix);
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    let lbl = if pip_active {
                        RichText::new("PiP Audio Mix").strong().small()
                    } else {
                        RichText::new("PiP Audio Mix").weak().small()
                    };
                    ui.label(lbl);
                    ui.label(
                        RichText::new(format!("A {:>3}% · B {:>3}%", (mg * 100.0).round() as u32, (pg * 100.0).round() as u32))
                            .monospace()
                            .weak()
                            .small(),
                    );
                });
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(pip_mix <= 0.05, "Main (A)")
                        .on_hover_text("Play Main channel audio only (Shift+X cycles A / Both / B)")
                        .clicked()
                    {
                        pip_mix = 0.0;
                        vol_dirty = true;
                    }
                    if ui
                        .selectable_label((pip_mix - 0.5).abs() <= 0.08, "Both (A+B)")
                        .on_hover_text("Mix Main and PiP audio together at full level")
                        .clicked()
                    {
                        pip_mix = 0.5;
                        vol_dirty = true;
                    }
                    if ui
                        .selectable_label(pip_mix >= 0.95, "PiP (B)")
                        .on_hover_text("Play PiP channel audio only")
                        .clicked()
                    {
                        pip_mix = 1.0;
                        vol_dirty = true;
                    }
                });
                if sl(
                    ui,
                    &mut pip_mix,
                    0.0..=1.0,
                    "A ↔ B mix",
                    "Crossfade between Main channel audio (0.0 = A), Both at full level (0.5 = A+B), and PiP channel audio (1.0 = B). Shortcut: Shift+X / Alt+Shift+X.",
                )
                .changed()
                {
                    vol_dirty = true;
                }
                ui.add_space(2.0);
                ui.checkbox(&mut s.tv_speaker, "Through the TV's speaker")
                    .on_hover_text("Small cabinet speaker: thin bass, boxy resonance, dull treble. Its size follows the screen size.");
                ui.checkbox(&mut s.mono, "Mono (most CRT TVs)");
                sl(ui, &mut s.whine, 0.0..=1.0, "Flyback whine", "The 15.7 kHz squeal of the line output transformer (not everyone can hear it).");
                if sl(
                    ui,
                    &mut s.audio_sync_ms,
                    -250.0..=250.0,
                    "A/V sync (ms)",
                    "Fine lip-sync offset on top of automatic DSP latency compensation. Negative makes sound earlier, positive makes sound later.",
                )
                .changed()
                {
                    sync_dirty = true;
                }
                ui.checkbox(&mut s.test_tone, "1 kHz tone with colour bars");
                if !status.is_empty() {
                    ui.label(RichText::new(status).weak().small());
                }
            });
        if vol_dirty {
            self.pip_audio_mix = pip_mix.clamp(0.0, 1.0);
            self.sync_player_volumes();
        }
        if sync_dirty {
            if let Some(p) = &self.player {
                p.audio_delay(self.s.audio_sync_ms as f64 / 1000.0);
            }
        }
    }

    fn load_image_bytes(&mut self, name: String, bytes: &[u8]) {
        match image::load_from_memory(bytes) {
            Ok(img) => {
                let mut rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let maxd = 2048u32;
                if w > maxd || h > maxd {
                    let k = maxd as f32 / w.max(h) as f32;
                    rgba = image::imageops::resize(
                        &rgba,
                        ((w as f32 * k) as u32).max(1),
                        ((h as f32 * k) as u32).max(1),
                        image::imageops::FilterType::Triangle,
                    );
                }
                let (w, h) = rgba.dimensions();
                self.image_counter += 1;
                self.image = Some((self.image_counter, Arc::new((w as usize, h as usize, rgba.into_raw()))));
                self.image_name = name;
                self.s.pattern = Pattern::Image;
                self.message.clear();
            }
            Err(e) => self.message = format!("Couldn't open that picture: {e}"),
        }
    }

    fn pick_image(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Pictures", &["png", "jpg", "jpeg", "bmp", "gif"])
            .pick_file()
        {
            match std::fs::read(&path) {
                Ok(b) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    self.load_image_bytes(name, &b);
                }
                Err(e) => self.message = format!("Couldn't read that file: {e}"),
            }
        }
    }

    fn view_half_at_zoom(&self, rect: egui::Rect, zoom: f32) -> f32 {
        let a = rect.width() / rect.height().max(1.0);
        let m: f32 = if self.s.show_bezel { 0.26 } else { 0.03 };
        let base = (1.0 + m).max((4.0 / 3.0 + m) / a);
        base / zoom
    }

    fn view_half(&self, rect: egui::Rect) -> f32 {
        self.view_half_at_zoom(rect, self.zoom)
    }

    fn effective_crt_h_px(&self) -> f32 {
        if self.hdr_status.crt_internal_px[1] > 0 {
            self.hdr_status.crt_internal_px[1] as f32
        } else {
            self.last_full_h_px
        }
    }

    fn apply_pixel_perfect_screen_size(&mut self) {
        let crt_h = self.effective_crt_h_px();
        if self.last_vis_rect.width() <= 0.0 || crt_h <= 0.0 {
            return;
        }
        let h_1x = self.view_half_at_zoom(self.last_vis_rect, 1.0);
        let inches = pixel_perfect_screen_inches(self.s.pitch_mm, self.s.mask, crt_h, h_1x);
        self.s.screen_inches = inches;
        self.zoom = 1.0;
        self.pan = [0.0, 0.0];
        self.reset_trails = true;
        let scaled = self.hdr_status.crt_internal_px[1] > 0
            && self.hdr_status.crt_window_px[1] > self.hdr_status.crt_internal_px[1];
        let toast = if scaled {
            format!(
                "Pixel-perfect 1× ({}p internal): {:.2}\" ({:.2} mm) — set Quality → Ultra for native Retina",
                self.hdr_status.crt_internal_px[1], inches, self.s.pitch_mm
            )
        } else {
            format!(
                "Pixel-perfect 1× phosphors: screen size {:.2}\" ({:.2} mm pitch)",
                inches, self.s.pitch_mm
            )
        };
        self.status_toast = Some((toast, std::time::Instant::now()));
        self.osd.show_action(&format!("1:1 PIXEL {:.1}\"", inches));
    }

    fn render_performance_controls(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Performance & Hardware").strong())
            .id_salt("perf_quality_section")
            .default_open(true)
            .show(ui, |ui| {
                let mut q = self.app_cfg.quality_mode;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Quality");
                    for mode in QualityMode::ALL {
                        let lbl = if mode == QualityMode::Auto && q == QualityMode::Auto {
                            format!("Auto ({})", self.hdr_status.active_quality.short_label())
                        } else {
                            mode.short_label().to_string()
                        };
                        if ui
                            .selectable_label(q == mode, lbl)
                            .on_hover_text(mode.description())
                            .clicked()
                        {
                            q = mode;
                        }
                    }
                });
                if q != self.app_cfg.quality_mode {
                    self.app_cfg.quality_mode = q;
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                let eff = if q == QualityMode::Auto { self.hdr_status.active_quality } else { q };
                ui.label(RichText::new(eff.description()).weak().small());

                if self.hdr_status.is_software {
                    ui.label(
                        RichText::new("⚠ Software GPU renderer active — Low quality is recommended; check graphics drivers.")
                            .small()
                            .color(Color32::from_rgb(246, 138, 108)),
                    );
                }

                let hw = &self.sys_check.hw;
                let gpu_name = if self.hdr_status.adapter_name.is_empty() {
                    "Detecting GPU…"
                } else {
                    self.hdr_status.adapter_name.as_str()
                };
                let fps = self.fps.max(0.1);
                let ms = 1000.0 / fps;
                let [iw, ih] = self.hdr_status.crt_internal_px;
                let [ww, wh] = self.hdr_status.crt_window_px;
                let scale_pct = if wh > 0 { ((ih as f32 / wh as f32) * 100.0).round() as u32 } else { 100 };

                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "GPU: {} ({} · {})",
                        gpu_name, self.hdr_status.device_type, self.hdr_status.backend
                    ))
                    .monospace()
                    .small()
                    .weak(),
                );
                ui.label(
                    RichText::new(format!(
                        "Mem: {} · {} · {} threads ({})",
                        hw.ram_summary(),
                        hw.vram_summary(),
                        hw.cpu_cores,
                        hw.os_arch
                    ))
                    .monospace()
                    .small()
                    .weak(),
                );
                if iw > 0 && ih > 0 {
                    ui.label(
                        RichText::new(format!(
                            "CRT: {iw}×{ih} ({scale_pct}% of {ww}×{wh}) · {fps:.1} FPS ({ms:.1} ms)"
                        ))
                        .monospace()
                        .small()
                        .color(if fps >= 50.0 {
                            Color32::from_rgb(122, 232, 174)
                        } else if fps >= 30.0 {
                            Color32::from_rgb(244, 198, 102)
                        } else {
                            Color32::from_rgb(246, 118, 106)
                        }),
                    );
                }
            });
    }

    fn format_diagnostics_report(&self) -> String {
        let hw = &self.sys_check.hw;
        let fps = self.fps.max(0.1);
        let [iw, ih] = self.hdr_status.crt_internal_px;
        let [ww, wh] = self.hdr_status.crt_window_px;
        let vid_backend = self
            .player
            .as_ref()
            .map(|p| {
                let g = p.shared.lock().unwrap();
                format!("{} ({}, frames={})", g.backend, g.status, g.frame_no)
            })
            .unwrap_or_else(|| "idle".into());
        let aud_status = self
            .audio
            .as_ref()
            .map(|a| a.status.lock().unwrap().clone())
            .unwrap_or_else(|| "none".into());
        let mut out = format!(
            "ViCTR Diagnostics\nOS/Arch: {}\nCPU threads: {}\nRAM: {}\nVRAM: {}\nGPU: {} ({} · {})\nOutput: {}\nQuality: {} (active: {})\nCRT internal: {}x{} (window {}x{})\nPerformance: {:.1} FPS ({:.1} ms)\nVideo player: {}\nAudio sink: {}\n",
            hw.os_arch,
            hw.cpu_cores,
            hw.ram_summary(),
            hw.vram_summary(),
            self.hdr_status.adapter_name,
            self.hdr_status.device_type,
            self.hdr_status.backend,
            self.hdr_status.summary(),
            self.app_cfg.quality_mode.label(),
            self.hdr_status.active_quality.label(),
            iw,
            ih,
            ww,
            wh,
            fps,
            1000.0 / fps,
            vid_backend,
            aud_status,
        );
        out.push_str("System checks:\n");
        for it in &self.sys_check.items {
            out.push_str(&format!("  - {}: {}\n", it.label, it.detail));
        }
        out
    }

    fn picture_signal_controls(&mut self, ui: &mut egui::Ui) {
        self.render_performance_controls(ui);
        let s = &mut self.s;
        egui::CollapsingHeader::new(RichText::new("Picture source").strong())
            .default_open(true)
            .show(ui, |ui| {
                egui::ComboBox::from_id_salt("pattern")
                    .selected_text(s.pattern.label())
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for p in Pattern::ALL {
                            ui.selectable_value(&mut s.pattern, p, p.label());
                        }
                    });
                if s.pattern == Pattern::FlatField {
                    ui.horizontal(|ui| {
                        ui.label("Field colour");
                        ui.color_edit_button_rgb(&mut s.flat_color);
                        for (n, c) in [("W", [1.0, 1.0, 1.0]), ("R", [1.0, 0.0, 0.0]), ("G", [0.0, 1.0, 0.0]), ("B", [0.0, 0.0, 1.0])] {
                            if ui.small_button(n).clicked() {
                                s.flat_color = c;
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Open a picture…").clicked() {
                        self.message = "pick".into();
                    }
                    if !self.image_name.is_empty() {
                        ui.label(RichText::new(&self.image_name).weak());
                    }
                });
                ui.label(RichText::new("You can also drop a picture onto the window.").weak().small());
                ui.horizontal(|ui| {
                    ui.label("Scan mode");
                    ui.radio_value(&mut s.interlaced, false, "240p (consoles)");
                    ui.radio_value(&mut s.interlaced, true, "480i (broadcast)");
                });
            });

        egui::CollapsingHeader::new(RichText::new("Signal & antenna").strong())
            .default_open(true)
            .show(ui, |ui| {
                egui::ComboBox::from_id_salt("input")
                    .selected_text(s.input.label())
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for p in Input::ALL {
                            ui.selectable_value(&mut s.input, p, p.label());
                        }
                    });
                let rf = s.input == Input::Rf;
                ui.add_enabled_ui(rf, |ui| {
                    sl(ui, &mut s.signal_db, -25.0..=50.0, "Signal strength (dB)", "Carrier-to-noise ratio at the tuner. Below ~25 dB snow appears, below ~12 dB sync and colour start to fail.");
                    sl(ui, &mut s.fine_tune, -1.0..=1.0, "Fine tuning", "Off-tuning moves the picture on the IF filter slope: one way loses colour and rings, the other adds a sound/colour beat pattern.");
                    sl(ui, &mut s.ghost_amp, -0.6..=0.6, "Ghost strength", "Multipath reflection (e.g. from a building) arriving later than the direct signal.");
                    sl(ui, &mut s.ghost_delay_us, 0.2..=8.0, "Ghost delay (µs)", "Extra path length of the reflection: 1 µs ≈ 300 m.");
                    sl(ui, &mut s.interference, 0.0..=0.3, "RF interference", "A stray carrier beating with the picture: diagonal herringbone bars.");
                    sl(ui, &mut s.interference_freq, 0.01..=0.5, "Interference frequency", "Beat frequency relative to the sample clock.");
                    sl(ui, &mut s.hum, 0.0..=1.0, "Hum bars", "Mains hum leaking into the signal: slow rolling bright/dark bands.");
                    sl(ui, &mut s.impulse, 0.0..=1.0, "Impulse noise", "Ignition and switch sparks: short bursts of white streaks.");
                });
                sl(ui, &mut s.extra_noise, 0.0..=0.3, "Cable / baseband noise", "Gaussian noise added to any input.");
            });

        egui::CollapsingHeader::new(RichText::new("VCR & tape tracking").strong())
            .default_open(false)
            .show(ui, |ui| {
                ui.checkbox(&mut s.vcr, "Play through a VCR");
                ui.add_enabled_ui(s.vcr, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Tape speed");
                        ui.radio_value(&mut s.tape_speed, TapeSpeed::Sp, "SP");
                        ui.radio_value(&mut s.tape_speed, TapeSpeed::Lp, "LP");
                        ui.radio_value(&mut s.tape_speed, TapeSpeed::Ep, "EP");
                    });
                    ui.horizontal(|ui| {
                        sl(ui, &mut s.tracking, -1.0..=1.0, "Tracking", "Misalignment between the video heads and the recorded tracks: noise bars that crawl up the picture.");
                        if ui.small_button("Auto").clicked() {
                            s.tracking = 0.0;
                        }
                    });
                    sl(ui, &mut s.tape_wear, 0.0..=1.0, "Tape wear", "Worn oxide: more luma noise and colour streaking.");
                    sl(ui, &mut s.dropouts, 0.0..=1.0, "Dropouts", "Missing oxide flakes give short white streaks.");
                    sl(ui, &mut s.head_switch, 0.0..=1.0, "Head-switch skew", "The jump in timing when the drum switches heads, bending the bottom lines.");
                    sl(ui, &mut s.timebase_jitter, 0.0..=1.5, "Timebase wobble", "Tape stretch and drum speed variation: wavy verticals.");
                    sl(ui, &mut s.chroma_delay, 0.0..=10.0, "Colour delay (samples)", "Colour-under recording lags colour behind luma.");
                    sl(ui, &mut s.edge_enhance, 0.0..=2.0, "Edge enhancement", "The VCR's sharpening circuit: bright halos on edges.");
                });
            });

        egui::CollapsingHeader::new(RichText::new("TV controls").strong())
            .default_open(true)
            .show(ui, |ui| {
                sl(ui, &mut s.brightness, -1.0..=1.0, "Brightness", "Shifts the gun cutoff (black level).");
                sl(ui, &mut s.contrast, 0.2..=2.0, "Contrast (picture)", "Video amplifier gain.");
                sl(ui, &mut s.color, 0.0..=2.5, "Colour", "Chroma gain.");
                sl(ui, &mut s.tint, -60.0..=60.0, "Tint (°)", "Rotates the decoded hue (NTSC hue control).");
                sl(ui, &mut s.sharpness, -0.5..=2.0, "Sharpness", "Luma peaking.");
                ui.horizontal(|ui| {
                    ui.label("Y/C separation");
                    ui.radio_value(&mut s.comb_filter, false, "Notch").on_hover_text("Older sets: blurrier, dot crawl on colour edges.");
                    ui.radio_value(&mut s.comb_filter, true, "Comb").on_hover_text("Later sets: sharper, hanging dots on vertical colour edges.");
                });
                ui.checkbox(&mut s.color_killer, "Colour killer").on_hover_text("Turns colour off when the colour burst is too noisy.");
                sl(ui, &mut s.h_hold, -1.0..=1.0, "Horizontal hold", "Free-running frequency of the line oscillator. Too far and the AFC can't pull it in: the picture tears into diagonal bars.");
                sl(ui, &mut s.v_hold, -1.0..=1.0, "Vertical hold", "Free-running frequency of the field oscillator. Too far and the picture rolls.");
                sl(ui, &mut s.afc_speed, 0.02..=1.0, "AFC speed", "How fast the line oscillator follows the incoming sync: slow = stable on noise but bends with VCR jumps.");
            });
    }

    fn crt_tube_controls(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.s;
        egui::CollapsingHeader::new(RichText::new("Picture tube").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    sl(ui, &mut s.screen_inches, 4.0..=48.0, "Screen size (in)", "Visible diagonal. Sets how big the mask pitch is relative to the picture.");
                    if ui
                        .small_button("1:1")
                        .on_hover_text("Set screen size so each phosphor is pixel-perfect at 1× zoom (Ctrl+1)")
                        .clicked()
                    {
                        self.pixel_perfect_req = true;
                    }
                });
                egui::ComboBox::from_id_salt("mask")
                    .selected_text(s.mask.label())
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for p in Mask::ALL {
                            ui.selectable_value(&mut s.mask, p, p.label());
                        }
                    });
                sl(ui, &mut s.pitch_mm, 0.2..=1.5, "Mask pitch (mm)", "Distance between phosphor triads (default 0.62 mm). Zoom in or press Ctrl+1 to see them.");
                sl(ui, &mut s.mask_strength, 0.0..=1.0, "Mask visibility", "1 = physically correct; lower blends the phosphor pattern away.");
                sl(ui, &mut s.anti_moire, 0.0..=1.0, "Anti-moiré", "Aligns the mask to display pixels around 1× zoom and pre-filters scanlines so curved glass stays free of moiré rings.");
                sl(ui, &mut s.black_matrix, 0.0..=0.6, "Black matrix", "Dark surround between phosphors (improves contrast, costs brightness).");
                sl(ui, &mut s.spot, 0.12..=1.0, "Beam spot height", "Electron spot size relative to the line pitch: small = visible scanlines.");
                sl(ui, &mut s.spot_h, 0.3..=4.0, "Beam spot width", "Horizontal spot size (in samples).");
                sl(ui, &mut s.bloom, 0.0..=2.0, "Spot blooming", "Higher beam current widens the spot: bright lines grow fatter.");
                sl(ui, &mut s.gamma, 1.8..=3.0, "Gun gamma", "Electron gun transfer curve (current ∝ voltage^γ).");
                sl(ui, &mut s.color_temp, 5000.0..=11000.0, "White point (K)", "6500 K is the broadcast standard; many sets shipped at 9300 K.");
                egui::ComboBox::from_id_salt("phosphor")
                    .selected_text(s.phosphor.label())
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for p in PhosphorSet::ALL {
                            ui.selectable_value(&mut s.phosphor, p, p.label());
                        }
                    });
                sl(ui, &mut s.persistence, 0.0..=0.9, "Phosphor afterglow", "Fraction of light emitted in the slow decay tail.");
                sl(ui, &mut s.persistence_ms, 1.0..=300.0, "Afterglow time (ms)", "Time constant of the decay tail.");
                sl(ui, &mut s.phosphor_sat, 0.0..=1.0, "Phosphor saturation", "Light output flattens at very high current density.");
                sl(ui, &mut s.curvature, 0.0..=0.12, "Screen curvature", "Bulge of the faceplate.");
                sl(ui, &mut s.corner, 0.0..=0.35, "Corner rounding", "");
                sl(ui, &mut s.overscan, -0.05..=0.2, "Overscan", "How much of the picture is hidden behind the bezel.");
                ui.horizontal(|ui| {
                    ui.add(Slider::new(&mut s.h_size, 0.7..=1.3).text("H size"));
                });
                ui.horizontal(|ui| {
                    ui.add(Slider::new(&mut s.v_size, 0.7..=1.3).text("V size"));
                });
                sl(ui, &mut s.h_pos, -1.0..=1.0, "H position", "");
                sl(ui, &mut s.v_pos, -1.0..=1.0, "V position", "");
                sl(ui, &mut s.pincushion, -1.0..=1.5, "Pincushion", "Uncorrected deflection geometry: sides bow in (or out when negative).");
                ui.label(RichText::new("Convergence (mm)").small());
                sl(ui, &mut s.conv_r[0], -2.0..=2.0, "Red horizontal", "");
                sl(ui, &mut s.conv_r[1], -2.0..=2.0, "Red vertical", "");
                sl(ui, &mut s.conv_b[0], -2.0..=2.0, "Blue horizontal", "");
                sl(ui, &mut s.conv_b[1], -2.0..=2.0, "Blue vertical", "");
                sl(ui, &mut s.conv_dyn, 0.0..=3.0, "Corner misconvergence", "Guns drift apart towards the corners.");
                sl(ui, &mut s.abl, 0.0..=1.0, "Auto beam limiter", "Bright scenes reduce contrast to protect the tube.");
                sl(ui, &mut s.breathing, 0.0..=1.0, "HV breathing", "Weak high-voltage regulation: the picture grows on bright scenes.");
            });

        egui::CollapsingHeader::new(RichText::new("Scanning & flicker").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.checkbox(&mut s.rolling_scan, "Rolling scan (the beam paints the picture)").on_hover_text(
                    "Each spot lights up when the beam sweeps over it, left to right and top to bottom, then fades. \
                     Every frame on your monitor shows only the light given off during that frame.",
                );
                ui.add_enabled_ui(s.rolling_scan, |ui| {
                    ui.add(Slider::new(&mut s.slow_mo, 1.0..=20000.0).logarithmic(true).text("Slow motion ×"))
                        .on_hover_text("1× is real time. Slow it down to watch the beam draw each line and the glow fade behind it.");
                    ui.horizontal(|ui| {
                        for (label, v) in [("Real", 1.0), ("100×", 100.0), ("1000×", 1000.0), ("10000×", 10000.0)] {
                            if ui.small_button(label).clicked() {
                                s.slow_mo = v;
                            }
                        }
                    });
                    ui.add(Slider::new(&mut s.decay_ms, 0.02..=8.0).logarithmic(true).text("Phosphor decay (ms)"))
                        .on_hover_text("How fast the green phosphor fades after the beam passes; red fades about 3× slower, blue about 3× faster.");
                    ui.add(Slider::new(&mut s.scan_exposure, 0.1..=10.0).logarithmic(true).text("Camera exposure"))
                        .on_hover_text("Brightness of the slow-motion view, like a high-speed camera's exposure.");
                    ui.label(
                        RichText::new(
                            "At 1× on a 60 Hz monitor the scan is too fast to show and the picture looks steady, like a CRT to your eye. \
                             On a 120 Hz+ monitor you see real flicker; in slow motion you can watch the beam.",
                        )
                        .weak()
                        .small(),
                    );
                });
            });

        egui::CollapsingHeader::new(RichText::new("Aging & wear").strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut age = s.age_hours;
                if ui
                    .add(Slider::new(&mut age, 0.0..=40000.0).text("Tube age (hours)").step_by(100.0))
                    .on_hover_text("Sets all the wear values below at once.")
                    .changed()
                {
                    s.apply_age(age);
                }
                sl(ui, &mut s.wear[0], 0.0..=1.0, "Red cathode wear", "Low emission: dimmer, highlights smear and turn 'silvery'.");
                sl(ui, &mut s.wear[1], 0.0..=1.0, "Green cathode wear", "");
                sl(ui, &mut s.wear[2], 0.0..=1.0, "Blue cathode wear", "");
                sl(ui, &mut s.focus_loss, 0.0..=1.5, "Focus loss", "Defocused, wider electron spot.");
                sl(ui, &mut s.cutoff_drift, 0.0..=1.5, "Grey-scale drift", "Gun cutoffs drift apart: tinted shadows.");
                if sl(ui, &mut s.magnetization, 0.0..=1.0, "Magnetisation", "A magnetised mask bends the beams onto the wrong phosphors: colour blotches.").changed() {
                    self.degauss_mag_start = None;
                }
                sl(ui, &mut s.glass_yellow, 0.0..=1.0, "Glass browning", "Years of X-rays darken and yellow the faceplate.");
                sl(ui, &mut s.ripple, 0.0..=1.5, "Capacitor ripple", "Dried-out filter capacitors: a wobbling band rolls slowly through the raster.");
                sl(ui, &mut s.burn_speed, 0.0..=1.0, "Burn-in speed", "Speeds up phosphor wear from static pictures (time-lapse).");
                sl(ui, &mut s.burn_visible, 0.0..=1.0, "Burn-in visibility", "");
                ui.horizontal(|ui| {
                    if ui.button("Burn in this picture").clicked() {
                        self.burn_now = true;
                    }
                    if ui.button("New phosphor (clear)").clicked() {
                        self.clear_burn = true;
                    }
                });
                ui.separator();
                let faults = self.sim.chaos_active_faults();
                ui.checkbox(&mut s.chaos, "Chaos engine (signal & sync drift)")
                    .on_hover_text("Novelty mode: occasional weak signal/snow, multipath ghosting, VCR tracking drift, timebase warble, H/V-hold slip, or hum/ripple. Hit Whack! (or K) to knock it back into gear.");
                ui.add_enabled_ui(s.chaos, |ui| {
                    sl(ui, &mut s.chaos_rate, 0.1..=2.0, "Drift frequency", "How often the old chassis acts up.");
                    ui.horizontal(|ui| {
                        let whack_lbl = if faults.is_empty() {
                            RichText::new("Whack cabinet! (K)")
                        } else {
                            RichText::new("Whack cabinet! (K)").color(Color32::from_rgb(255, 210, 96)).strong()
                        };
                        if ui
                            .button(whack_lbl)
                            .on_hover_text("Percussive maintenance: slap the side of the CRT to knock drifting circuits back into lock (shortcut: K).")
                            .clicked()
                        {
                            self.sim.whack();
                        }
                        if faults.is_empty() {
                            ui.label(RichText::new("Chassis steady").weak().small());
                        } else {
                            ui.label(
                                RichText::new(format!("Drifting: {}", faults.join(", ")))
                                    .small()
                                    .color(Color32::from_rgb(245, 168, 86)),
                            );
                        }
                    });
                });
            });

        let mut toggle_float = false;
        egui::CollapsingHeader::new(RichText::new("Cabinet & Remote (independent of presets)").strong())
            .id_salt("cabinet_remote_section")
            .default_open(true)
            .show(ui, |ui| {
                if ui.checkbox(&mut s.show_bezel, "Show cabinet bezel").changed() {
                    self.app_cfg.show_bezel = s.show_bezel;
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Cabinet bezel theme");
                    let mut bt = self.app_cfg.bezel_theme;
                    if ui
                        .selectable_label(bt.is_none(), "Match Remote")
                        .on_hover_text("Automatically match the TV cabinet bezel to your selected TV Remote theme")
                        .clicked()
                    {
                        bt = None;
                    }
                    for theme in BezelTheme::ALL.iter().copied() {
                        if ui.selectable_label(bt == Some(theme), theme.label()).clicked() {
                            bt = Some(theme);
                        }
                    }
                    if bt != self.app_cfg.bezel_theme {
                        self.app_cfg.bezel_theme = bt;
                        s.bezel_theme = bt.unwrap_or_else(|| self.app_cfg.remote_theme.matching_bezel());
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("TV Remote theme");
                    let mut rt = self.app_cfg.remote_theme;
                    for theme in RemoteTheme::ALL.iter().copied() {
                        if ui.selectable_label(rt == theme, theme.label()).clicked() {
                            rt = theme;
                        }
                    }
                    if rt != self.app_cfg.remote_theme {
                        self.app_cfg.remote_theme = rt;
                        if self.app_cfg.bezel_theme.is_none() {
                            s.bezel_theme = rt.matching_bezel();
                        }
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let lbl = if self.phone_remote.is_some() {
                        "Phone Remote QR (LAN active)"
                    } else {
                        "Phone Remote QR (Control from phone)"
                    };
                    if ui
                        .add(egui::Button::new(lbl).selected(self.phone_qr_open || self.phone_remote.is_some()))
                        .on_hover_text("Open a local LAN web remote and QR code so your phone can control ViCTR over Wi-Fi")
                        .clicked()
                    {
                        self.phone_qr_open = !self.phone_qr_open;
                    }
                    if ui
                        .checkbox(&mut self.app_cfg.phone_remote_autostart, "Auto-start on launch")
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let fl_lbl = if self.floating_tv {
                        "Exit Floating TV (Alt+F)"
                    } else {
                        "Float TV over desktop (Alt+F)"
                    };
                    if ui
                        .add(egui::Button::new(fl_lbl).selected(self.floating_tv))
                        .on_hover_text("Hide the window frame & background so only the glowing CRT floats over your desktop — drag anywhere on the TV to move it.")
                        .clicked()
                    {
                        toggle_float = true;
                    }
                    if ui
                        .checkbox(&mut self.app_cfg.floating_always_on_top, "Always on top")
                        .on_hover_text("Pin the Floating TV above other desktop windows")
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                        if self.floating_tv {
                            self.pending_always_on_top = Some(self.app_cfg.floating_always_on_top);
                        }
                    }
                });
                ui.label(
                    RichText::new("Saved separately from CRT presets — switching channels or presets keeps your chosen TV cabinet & remote.")
                        .weak()
                        .small(),
                );
            });

        egui::CollapsingHeader::new(RichText::new("Room, glass & eye").strong())
            .default_open(false)
            .show(ui, |ui| {
                let als_status = self.ambient_sensor.status();
                let als_driving = self.app_cfg.auto_room_light
                    && matches!(als_status, crate::ambient_sensor::SensorStatus::Active(_));
                ui.add_enabled_ui(!als_driving, |ui| {
                    sl(ui, &mut s.ambient, 0.0..=1.5, "Room light", "Light falling on the screen: raises blacks and adds reflections.");
                });
                if ui
                    .checkbox(&mut self.app_cfg.auto_room_light, "Auto room light (laptop sensor)")
                    .on_hover_text("Reads your laptop's built-in ambient light sensor (lux) and smoothly adjusts Room light to match your room.")
                    .changed()
                {
                    self.ambient_sensor.set_enabled(self.app_cfg.auto_room_light);
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                if self.app_cfg.auto_room_light {
                    match &als_status {
                        crate::ambient_sensor::SensorStatus::Active(r) => {
                            let target = crate::ambient_sensor::lux_to_ambient(r.lux, self.app_cfg.room_light_sensitivity);
                            let lux_str = if r.lux < 10.0 {
                                format!("{:.1}", r.lux)
                            } else {
                                format!("{:.0}", r.lux)
                            };
                            ui.label(
                                RichText::new(format!(
                                    "Sensor: {lux_str} lux ({}) -> room {target:.2}",
                                    r.source
                                ))
                                .monospace()
                                .small()
                                .color(Color32::from_rgb(112, 236, 184)),
                            );
                        }
                        crate::ambient_sensor::SensorStatus::Probing | crate::ambient_sensor::SensorStatus::Idle => {
                            ui.label(
                                RichText::new("Probing laptop ambient light sensor...")
                                    .monospace()
                                    .small()
                                    .weak(),
                            );
                        }
                        crate::ambient_sensor::SensorStatus::Unavailable(msg) => {
                            ui.label(
                                RichText::new(msg)
                                    .small()
                                    .color(Color32::from_rgb(236, 184, 112)),
                            );
                        }
                    }
                    let prev_sens = self.app_cfg.room_light_sensitivity;
                    sl(
                        ui,
                        &mut self.app_cfg.room_light_sensitivity,
                        0.25..=2.0,
                        "Sensor sensitivity",
                        "Scales how strongly ambient lux raises CRT room light & glass glare.",
                    );
                    if (self.app_cfg.room_light_sensitivity - prev_sens).abs() > 1e-4 {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                }
                sl(ui, &mut s.reflection, 0.0..=1.5, "Glass reflection", "");
                sl(ui, &mut s.halation, 0.0..=0.6, "Halation", "Light scattered inside the thick faceplate glass: wide glow around bright areas.");
                sl(ui, &mut s.diffusion, 0.0..=0.8, "Glass diffusion", "Short-range light spread in the glass and phosphor layer.");
                sl(ui, &mut s.vignette, 0.0..=1.0, "Corner falloff", "Beams hit the corners at a slant: less light there.");
                sl(ui, &mut s.exposure, 0.3..=3.0, "Viewing exposure", "");
                sl(ui, &mut s.eye_ms, 0.0..=60.0, "Eye / camera integration (ms)", "How long your eye (or a camera) blends successive fields. 0 = a fast shutter.");
                ui.separator();
                let hdr_active = self.hdr_status.active_mode.is_hdr();
                ui.checkbox(&mut s.hdr_mode, "Native HDR output (OLED / HDR)")
                    .on_hover_text("Requests a native 16-bit float scRGB / EDR or 10-bit HDR10 PQ swapchain via wgpu so individual CRT phosphors can hit 600–1000+ nits while the UI stays comfortable. Automatically falls back to SDR when the display/compositor is in SDR.");
                let status_col = if hdr_active {
                    Color32::from_rgb(112, 236, 184)
                } else {
                    Color32::from_rgb(184, 174, 156)
                };
                let status_lbl = ui.label(RichText::new(format!("Output: {}", self.hdr_status.summary())).monospace().small().color(status_col));
                if !self.hdr_status.adapter_name.is_empty() {
                    status_lbl.on_hover_text(format!("GPU: {}", self.hdr_status.adapter_name));
                }
                if s.hdr_mode && !self.hdr_status.supported {
                    ui.label(
                        RichText::new("No HDR swapchain reported by OS/compositor — running in SDR fallback.")
                            .weak()
                            .small(),
                    );
                }
                ui.add_enabled_ui(hdr_active, |ui| {
                    if self.hdr_status.has_scrgb && self.hdr_status.has_pq {
                        ui.checkbox(&mut self.hdr_prefer_pq, "Prefer 10-bit HDR10 PQ over scRGB")
                            .on_hover_text("Switches between 16-bit float scRGB and 10-bit BT.2020 ST.2084 PQ if your compositor/display prefers one over the other.");
                    }
                    sl(ui, &mut s.hdr_paper_white, 80.0..=500.0, "HDR paper white (nits)", "Average brightness of nominal white; individual lit phosphors peak 3–5× higher.");
                    sl(ui, &mut s.hdr_peak_nits, 300.0..=2000.0, "HDR peak luminance (nits)", "Peak brightness ceiling of your OLED/HDR display.");
                    sl(ui, &mut s.hdr_ui_nits, 80.0..=400.0, "HDR UI brightness (nits)", "Brightness of the ViCTR control bar and service panel in HDR mode.");
                });
                ui.label(RichText::new("Tip: set Room light to 0 for true 0.000 OLED pure blacks.").weak().small());
            });
        if toggle_float {
            self.set_floating_tv(!self.floating_tv);
        }
    }

    fn system_check_controls(&mut self, ui: &mut egui::Ui) {
        let (ready, opt, missing) = self.sys_check.summary_counts();
        let hdr = if missing > 0 {
            format!("System Check ({ready} ready · {missing} missing)")
        } else if opt > 0 {
            format!("System Check ({ready} ready · {opt} optional)")
        } else {
            format!("System Check (All {ready} ready)")
        };
        egui::CollapsingHeader::new(RichText::new(hdr).strong())
            .id_salt("system_check_section")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Hardware telemetry & helper tools for video playback, YouTube/web channels, retro cores, and sound.")
                        .weak()
                        .small(),
                );
                ui.add_space(4.0);
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(30, 28, 25))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let hw = &self.sys_check.hw;
                        let gpu_col = if self.hdr_status.is_software {
                            Color32::from_rgb(246, 118, 106)
                        } else {
                            Color32::from_rgb(138, 224, 240)
                        };
                        let gpu_name = if self.hdr_status.adapter_name.is_empty() {
                            "Detecting…"
                        } else {
                            self.hdr_status.adapter_name.as_str()
                        };
                        let fps = self.fps.max(0.1);
                        let [iw, ih] = self.hdr_status.crt_internal_px;
                        let [ww, wh] = self.hdr_status.crt_window_px;
                        ui.label(
                            RichText::new(format!(
                                "GPU: {} ({} · {})",
                                gpu_name, self.hdr_status.device_type, self.hdr_status.backend
                            ))
                            .monospace()
                            .small()
                            .color(gpu_col),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Memory: {} · {} · {} threads ({})",
                                hw.ram_summary(),
                                hw.vram_summary(),
                                hw.cpu_cores,
                                hw.os_arch
                            ))
                            .monospace()
                            .small(),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Quality: {} (active: {}) · CRT {}×{} / {}×{} · {:.1} FPS ({:.1} ms)",
                                self.app_cfg.quality_mode.short_label(),
                                self.hdr_status.active_quality.short_label(),
                                iw,
                                ih,
                                ww,
                                wh,
                                fps,
                                1000.0 / fps
                            ))
                            .monospace()
                            .small()
                            .weak(),
                        );
                        if let Some(p) = &self.player {
                            let g = p.shared.lock().unwrap();
                            ui.label(
                                RichText::new(format!(
                                    "Video: {} · {} ({} frames)",
                                    g.backend, g.status, g.frame_no
                                ))
                                .monospace()
                                .small()
                                .weak(),
                            );
                        }
                        if let Some(a) = &self.audio {
                            let st = a.status.lock().unwrap().clone();
                            ui.label(RichText::new(format!("Audio: {st}")).monospace().small().weak());
                        }
                    });
                ui.add_space(4.0);
                for it in &self.sys_check.items {
                    let col = match it.level {
                        crate::sys_check::CheckLevel::Ready => Color32::from_rgb(112, 236, 172),
                        crate::sys_check::CheckLevel::Optional => Color32::from_rgb(244, 198, 102),
                        crate::sys_check::CheckLevel::Missing => Color32::from_rgb(246, 118, 106),
                    };
                    ui.horizontal_wrapped(|ui| {
                        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 4.0, col);
                        ui.label(RichText::new(it.label).strong().small());
                        ui.label(RichText::new("—").weak().small());
                        ui.label(RichText::new(&it.detail).small().color(col));
                    });
                    if !it.hint.is_empty() {
                        ui.indent(format!("syscheck_hint_{}", it.label), |ui| {
                            ui.label(RichText::new(it.hint).weak().small());
                        });
                    }
                }
                ui.add_space(4.0);
                self.render_mpv_bootstrap_controls(ui, false);
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("Re-check").clicked() {
                        self.retro.rescan();
                        self.sys_check = crate::sys_check::SystemCheck::run(self.retro.cores.len());
                        self.sys_check_msg = "System check refreshed.".into();
                    }
                    if ui
                        .small_button("Copy Diagnostics")
                        .on_hover_text("Copy GPU, RAM, VRAM, FPS, video & audio status to clipboard for troubleshooting")
                        .clicked()
                    {
                        let report = self.format_diagnostics_report();
                        ui.ctx().copy_text(report);
                        self.sys_check_msg = "Diagnostics copied to clipboard!".into();
                    }
                    if let Some(dir) = settings::config_dir() {
                        if ui
                            .small_button("Open Config Folder")
                            .on_hover_text(format!("Open {}", dir.display()))
                            .clicked()
                        {
                            match crate::sys_check::open_path_in_file_manager(&dir) {
                                Ok(()) => self.sys_check_msg.clear(),
                                Err(e) => self.sys_check_msg = e,
                            }
                        }
                    }
                    if ui.small_button("Welcome & Setup…").clicked() {
                        self.welcome_open = true;
                    }
                    if ui.small_button("TV Remote (?)").clicked() {
                        self.remote_open = !self.remote_open;
                    }
                });
                if !self.sys_check_msg.is_empty() {
                    ui.label(RichText::new(&self.sys_check_msg).small().color(Color32::from_rgb(235, 175, 100)));
                }
            });
    }

    fn render_mpv_bootstrap_controls(&mut self, ui: &mut egui::Ui, compact: bool) {
        let video_missing = self
            .sys_check
            .items
            .iter()
            .any(|it| it.label == "Video Playback" && it.level == crate::sys_check::CheckLevel::Missing);
        let mut start_install = false;
        match self.mpv_bootstrap.state.clone() {
            BootstrapState::Idle => {
                if video_missing && mpv_bootstrap::supports_auto_install() {
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Install Video Engine (libmpv)").clicked() {
                            start_install = true;
                        }
                        if !compact {
                            ui.label(
                                RichText::new("Downloads a self-contained libmpv runtime into ViCTR's config folder.")
                                    .weak()
                                    .small(),
                            );
                        }
                    });
                }
            }
            BootstrapState::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Looking up video engine (libmpv) runtime…").small());
                });
            }
            BootstrapState::Downloading { source } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("Downloading libmpv ({source})…")).small());
                });
                if let Some((done, total)) = self.mpv_bootstrap.progress_fraction() {
                    let frac = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
                    let text = if total > 0 {
                        format!("{:.1} / {:.1} MB", done as f64 / 1_048_576.0, total as f64 / 1_048_576.0)
                    } else {
                        format!("{:.1} MB", done as f64 / 1_048_576.0)
                    };
                    ui.add(egui::ProgressBar::new(frac).text(text));
                }
            }
            BootstrapState::Installing { detail } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(detail).small().color(Color32::from_rgb(244, 198, 102)));
                });
            }
            BootstrapState::Installed { detail } => {
                if !compact {
                    ui.label(RichText::new(detail).small().color(Color32::from_rgb(112, 236, 172)));
                }
            }
            BootstrapState::Error(err) => {
                if video_missing {
                    ui.horizontal_wrapped(|ui| {
                        if mpv_bootstrap::supports_auto_install() && ui.small_button("Retry libmpv Install").clicked() {
                            start_install = true;
                        }
                        ui.label(RichText::new(err).small().color(Color32::from_rgb(246, 118, 106)));
                    });
                }
            }
        }
        if start_install {
            self.mpv_bootstrap.start_install(false);
        }
    }

    fn render_update_controls(&mut self, ui: &mut egui::Ui, compact_banner: bool) {
        let mut do_check = false;
        let mut do_install: Option<updater::ReleaseInfo> = None;
        let mut do_relaunch: Option<PathBuf> = None;

        match self.updater.state.clone() {
            UpdateState::Idle => {
                if !compact_banner {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Version {}", updater::current_version()))
                                .monospace()
                                .small(),
                        );
                        if ui.small_button("Check for Updates").clicked() {
                            do_check = true;
                        }
                    });
                }
            }
            UpdateState::Checking => {
                if !compact_banner {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Checking GitHub Releases…").small().weak());
                    });
                }
            }
            UpdateState::UpToDate { latest } => {
                if !compact_banner {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Up to date ({} · latest {})",
                                updater::current_version(),
                                latest
                            ))
                            .small()
                            .color(Color32::from_rgb(122, 232, 174)),
                        );
                        if ui.small_button("Check again").clicked() {
                            do_check = true;
                        }
                    });
                }
            }
            UpdateState::Available(info) => {
                let mb = if info.asset_size > 0 {
                    format!(" ({:.1} MB)", info.asset_size as f64 / (1024.0 * 1024.0))
                } else {
                    String::new()
                };
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(30, 44, 34))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Update available: {} -> {}{}",
                                    updater::current_version(),
                                    info.tag,
                                    mb
                                ))
                                .strong()
                                .small()
                                .color(Color32::from_rgb(138, 240, 178)),
                            );
                            if ui
                                .button(
                                    RichText::new("Download & Install")
                                        .strong()
                                        .color(Color32::from_rgb(138, 240, 178)),
                                )
                                .clicked()
                            {
                                do_install = Some(info.clone());
                            }
                        });
                        if !compact_banner && !info.notes.is_empty() {
                            let preview: String = info.notes.chars().take(280).collect();
                            ui.label(RichText::new(preview).weak().small());
                        }
                    });
            }
            UpdateState::Downloading { tag } => {
                let (done, total) = self.updater.progress_fraction().unwrap_or((0, 0));
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(30, 36, 44))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let txt = if total > 0 {
                            format!(
                                "Downloading {tag}… {:.1} / {:.1} MB",
                                done as f64 / (1024.0 * 1024.0),
                                total as f64 / (1024.0 * 1024.0)
                            )
                        } else {
                            format!("Downloading {tag}… {:.1} MB", done as f64 / (1024.0 * 1024.0))
                        };
                        ui.label(RichText::new(txt).small());
                        if total > 0 {
                            let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
                            ui.add(egui::ProgressBar::new(frac).show_percentage());
                        }
                    });
            }
            UpdateState::Installing { tag } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!("Verifying SHA-256 & installing {tag}…"))
                            .small()
                            .color(Color32::from_rgb(245, 206, 120)),
                    );
                });
            }
            UpdateState::Installed { tag, exe_path } => {
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(28, 48, 36))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("Updated to {tag}!"))
                                    .strong()
                                    .small()
                                    .color(Color32::from_rgb(138, 240, 178)),
                            );
                            if ui
                                .button(
                                    RichText::new("Restart ViCTR Now")
                                        .strong()
                                        .color(Color32::from_rgb(138, 240, 178)),
                                )
                                .clicked()
                            {
                                do_relaunch = Some(exe_path);
                            }
                        });
                    });
            }
            UpdateState::Error(err) => {
                if !compact_banner {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&err).small().color(Color32::from_rgb(246, 128, 114)));
                        if ui.small_button("Retry").clicked() {
                            do_check = true;
                        }
                    });
                }
            }
        }

        if do_check {
            self.updater.check_now(false);
        }
        if let Some(info) = do_install {
            self.updater.start_install(info);
        }
        if let Some(exe) = do_relaunch {
            match updater::relaunch(&exe) {
                Ok(()) => self.pending_close = true,
                Err(e) => self.about_msg = e,
            }
        }
    }

    fn about_controls(&mut self, ui: &mut egui::Ui) {
        let update_active = !matches!(self.updater.state, UpdateState::Idle | UpdateState::UpToDate { .. });
        egui::CollapsingHeader::new(RichText::new(format!("About & Updates ({})", updater::current_version())).strong())
            .id_salt("about_and_updates_section")
            .default_open(update_active)
            .show(ui, |ui| {
                self.render_update_controls(ui, false);
                ui.separator();
                ui.label(
                    RichText::new(
                        "ViCTR (Virtual CRT Television Receiver) is an open-source, physics-based CRT simulator modeling the analog NTSC signal chain, electron optics, phosphor persistence, rolling scan, and audio path.",
                    )
                    .small(),
                );
                let path = crate::about::app_dir()
                    .or_else(crate::about::exe_path)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                if !path.is_empty() {
                    ui.label(RichText::new(&path).monospace().small());
                }
                ui.horizontal(|ui| {
                    if !path.is_empty() && ui.button("Copy location").clicked() {
                        ui.ctx().copy_text(path.clone());
                        self.about_msg = "Copied.".into();
                    }
                    if ui.button("Add to my apps menu").on_hover_text("Adds a \"ViCTR\" entry with its own icon to your desktop's apps menu.").clicked() {
                        self.about_msg = match crate::about::install_menu_entry() {
                            Ok(m) => m,
                            Err(e) => e,
                        };
                    }
                });
                if !self.about_msg.is_empty() {
                    ui.label(RichText::new(&self.about_msg).small());
                }
                ui.separator();
                if ui
                    .checkbox(&mut self.app_cfg.start_fullscreen, "Start in fullscreen")
                    .on_hover_text("Automatically launch ViCTR in borderless fullscreen (F11 or Esc to exit).")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                if ui
                    .checkbox(&mut self.app_cfg.autoplay_next, "Autoplay next episode")
                    .on_hover_text("Automatically advance to the next episode or program when the current one finishes.")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Audio lang").small())
                        .on_hover_text("Preferred mpv audio language codes (comma-separated, e.g. eng,en). Press A anytime to cycle audio tracks.");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.app_cfg.audio_lang)
                                .hint_text("eng,en")
                                .desired_width(78.0),
                        )
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                    ui.label(RichText::new("Sub lang").small())
                        .on_hover_text("Preferred mpv subtitle language codes (e.g. eng,en). Press S or C anytime to cycle subtitles.");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.app_cfg.sub_lang)
                                .hint_text("eng,en")
                                .desired_width(78.0),
                        )
                        .changed()
                    {
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                });
            });
    }

    fn sidebar_contents(&mut self, ui: &mut egui::Ui) {
        let full_rect = ui.max_rect();
        // Faux walnut woodgrain side rails + brushed dark-metal faceplate
        paint_wood_panel(ui.painter(), full_rect, false);
        let metal_rect = full_rect.shrink2(egui::vec2(7.0, 4.0));
        paint_brushed_metal(ui.painter(), metal_rect);
        ui.painter().rect_stroke(
            metal_rect,
            2.0,
            egui::Stroke::new(1.0, Color32::from_rgb(138, 126, 106)),
            egui::StrokeKind::Inside,
        );
        paint_screw(ui.painter(), metal_rect.left_top() + egui::vec2(7.0, 7.0), 2.5);
        paint_screw(ui.painter(), metal_rect.right_top() + egui::vec2(-7.0, 7.0), 2.5);
        paint_screw(ui.painter(), metal_rect.left_bottom() + egui::vec2(7.0, -7.0), 2.5);
        paint_screw(ui.painter(), metal_rect.right_bottom() + egui::vec2(-7.0, -7.0), 2.5);

        let inner_frame = egui::Frame::NONE.inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 10 });
        inner_frame.show(ui, |ui| {
            let content_w = (full_rect.width() - 28.0).max(200.0);
            ui.set_max_width(content_w);

            // Header row
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("QUICK MENU")
                        .strong()
                        .size(12.5)
                        .color(Color32::from_rgb(242, 184, 96)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Close >")
                        .on_hover_text("Slide the quick menu closed")
                        .clicked()
                    {
                        self.sidebar_open = false;
                    }
                    if ui
                        .add(egui::Button::new(RichText::new("Quit").color(Color32::from_rgb(236, 152, 132))).small())
                        .on_hover_text("Power down the CRT, save watch progress, and quit (Ctrl+Q)")
                        .clicked()
                    {
                        self.begin_quit();
                    }
                    if self.fullscreen
                        && ui
                            .small_button("Exit FS")
                            .on_hover_text("Leave fullscreen (F11 or Esc)")
                            .clicked()
                    {
                        self.message = "exitfs".into();
                    }
                });
            });
            ui.separator();

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width((content_w - 6.0).max(190.0));
                ui.add_space(2.0);

                // ---- Active Game Console (when running on CH 03)
                self.retro_running_controls(ui);

                // ---- Active Video / Tape Transport (when playing a file or stream)
                if let Some(p) = &self.player {
                    let (pos, dur, paused, running) = {
                        let sh = p.shared.lock().unwrap();
                        (sh.pos, sh.duration, sh.paused, sh.running)
                    };
                    if running {
                        let rw_on = self.vcr_shuttle_speed < -0.1;
                        let ff_on = self.vcr_shuttle_speed > 0.1;
                        let mut q_shuttle: Option<f32> = None;
                        let mut q_toggle = false;
                        let mut q_seek: Option<f64> = None;
                        let mut q_seek_abs: Option<(f64, f64)> = None;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("TAPE / TRANSPORT").strong().small().color(Color32::from_rgb(232, 186, 102)));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if dur > 0.0 {
                                    ui.label(RichText::new(format!("{}/{}", hms(pos), hms(dur))).monospace().small().weak());
                                }
                            });
                        });
                        ui.horizontal_wrapped(|ui| {
                            let rw_lbl = if self.vcr_shuttle_speed <= -24.0 {
                                "<<< 32×"
                            } else if self.vcr_shuttle_speed <= -12.0 {
                                "<<< 16×"
                            } else if self.vcr_shuttle_speed <= -6.0 {
                                "<<< 8×"
                            } else if rw_on {
                                "<< 4×"
                            } else {
                                "<< RW"
                            };
                            if ui
                                .add(egui::Button::new(rw_lbl).selected(rw_on).small())
                                .on_hover_text("VHS Rewind picture search (click for 4× → 8× → 16× → 32×)")
                                .clicked()
                            {
                                q_shuttle = Some(-1.0);
                            }
                            let play_lbl = if rw_on || ff_on || paused { "Play >" } else { "Pause" };
                            if ui.small_button(play_lbl).clicked() {
                                if rw_on || ff_on {
                                    q_shuttle = Some(0.0);
                                } else {
                                    q_toggle = true;
                                }
                            }
                            let ff_lbl = if self.vcr_shuttle_speed >= 24.0 {
                                "32× >>>"
                            } else if self.vcr_shuttle_speed >= 12.0 {
                                "16× >>>"
                            } else if self.vcr_shuttle_speed >= 6.0 {
                                "8× >>>"
                            } else if ff_on {
                                "4× >>"
                            } else {
                                "FF >>"
                            };
                            if ui
                                .add(egui::Button::new(ff_lbl).selected(ff_on).small())
                                .on_hover_text("VHS Fast-Forward picture search (click for 4× → 8× → 16× → 32×)")
                                .clicked()
                            {
                                q_shuttle = Some(1.0);
                            }
                            if ui.small_button("-10s").clicked() {
                                q_seek = Some(-10.0);
                            }
                            if ui.small_button("+10s").clicked() {
                                q_seek = Some(10.0);
                            }
                        });
                        if dur > 0.0 {
                            let mut v = self.seek_drag.unwrap_or(pos);
                            let r = ui.add(
                                Slider::new(&mut v, 0.0..=dur)
                                    .show_value(false),
                            );
                            if r.dragged() {
                                let dir = v - self.seek_drag_last;
                                if dir.abs() > 0.05 {
                                    self.sim.trigger_scrub_shuttle(dir as f32);
                                    self.seek_drag_last = v;
                                } else if self.seek_drag.is_none() {
                                    self.seek_drag_last = pos;
                                }
                                let lbl = if dir < 0.0 { "REW <<" } else { "FF >>" };
                                self.osd.show_progress(lbl, v, dur);
                                self.seek_drag = Some(v);
                            } else if r.drag_stopped() || r.clicked() {
                                q_seek_abs = Some((v, pos));
                                self.seek_drag = None;
                            }
                        }
                        if let Some(cmd) = q_shuttle {
                            if cmd == 0.0 {
                                self.set_vcr_shuttle(0.0);
                            } else {
                                self.cycle_vcr_shuttle(cmd);
                            }
                        }
                        if q_toggle {
                            if let Some(p) = &self.player {
                                p.toggle_pause();
                            }
                        }
                        if let Some(d) = q_seek {
                            self.seek_video_rel(d);
                        }
                        if let Some((t, prev)) = q_seek_abs {
                            self.seek_video_abs(t, prev);
                        }
                        ui.separator();
                    }
                }

                // ---- Active CRT Terminal badge
                if let Some(tp) = &self.terminal_player {
                    let st = tp.shared.lock().unwrap().status.clone();
                    let cur_ph = tp.phosphor();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("VT100 · CRT Terminal").strong().color(Color32::from_rgb(138, 240, 178)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Stop").clicked() {
                                self.terminal_player = None;
                            }
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        for ph in TerminalPhosphor::ALL {
                            if ui.selectable_label(cur_ph == ph, ph.label()).clicked() {
                                if let Some(tp2) = &self.terminal_player {
                                    tp2.set_phosphor(ph);
                                }
                            }
                        }
                    });
                    ui.label(RichText::new(st).weak().small());
                    ui.separator();
                }

                // ---- Active External Capture badge (when mirroring Dolphin/PCSX2/etc.)
                if let Some(cp) = &self.capture_player {
                    let st = cp.shared.lock().unwrap().status.clone();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("AV 1 · Live Capture").strong().color(Color32::from_rgb(138, 240, 178)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Stop").clicked() {
                                self.capture_player = None;
                            }
                        });
                    });
                    ui.label(RichText::new(st).weak().small());
                    ui.separator();
                }

                // ---- Receiver quick actions
                ui.horizontal_wrapped(|ui| {
                    let pwr_label = if self.sim.power_on {
                        RichText::new("Power").color(Color32::WHITE).strong()
                    } else {
                        RichText::new("Power off").color(Color32::from_rgb(210, 140, 120))
                    };
                    if ui.add(egui::Button::new(pwr_label).selected(self.sim.power_on).small()).clicked() {
                        let on = !self.sim.power_on;
                        self.sim.set_power(on);
                        self.sync_player_volumes();
                    }
                    if ui.small_button("Degauss").clicked() {
                        self.sim.degauss();
                        if self.s.magnetization > 0.0 {
                            self.degauss_mag_start = Some(self.s.magnetization);
                        }
                    }
                    if self.s.chaos && ui.small_button("Whack!").clicked() {
                        self.sim.whack();
                    }
                    let crop_lbl = if self.crop {
                        RichText::new("4:3 Crop").color(Color32::from_rgb(255, 214, 96)).strong()
                    } else {
                        RichText::new("4:3 Crop")
                    };
                    if ui
                        .add(egui::Button::new(crop_lbl).selected(self.crop).small())
                        .on_hover_text("Crop widescreen video to fill 4:3 screen (Shift+Z)")
                        .clicked()
                    {
                        self.toggle_crop();
                    }
                    let crt_h = self.effective_crt_h_px();
                    let pp_active = self.last_vis_rect.width() > 0.0
                        && crt_h > 0.0
                        && (self.zoom - 1.0).abs() < 0.01
                        && (self.s.screen_inches
                            - pixel_perfect_screen_inches(
                                self.s.pitch_mm,
                                self.s.mask,
                                crt_h,
                                self.view_half_at_zoom(self.last_vis_rect, 1.0),
                            ))
                        .abs()
                            < 0.08;
                    let pp_lbl = if pp_active {
                        RichText::new("1:1").color(Color32::from_rgb(255, 214, 96)).strong()
                    } else {
                        RichText::new("1:1")
                    };
                    if ui
                        .add(egui::Button::new(pp_lbl).selected(pp_active).small())
                        .on_hover_text("Snap screen size so each phosphor is 1:1 pixel-perfect at 1× zoom (Ctrl+1)")
                        .clicked()
                    {
                        self.pixel_perfect_req = true;
                    }
                    if ui.small_button("Reset view").clicked() {
                        self.zoom = 1.0;
                        self.pan = [0.0, 0.0];
                        self.reset_trails = true;
                    }
                    if !self.fullscreen && ui.small_button("Fullscreen").clicked() {
                        self.set_fullscreen(true);
                    }
                    let rem_lbl = if self.remote_open {
                        RichText::new("Remote (?)").color(Color32::from_rgb(138, 240, 178)).strong()
                    } else {
                        RichText::new("Remote (?)")
                    };
                    if ui
                        .add(egui::Button::new(rem_lbl).selected(self.remote_open).small())
                        .on_hover_text("Open the clickable retro TV remote & keyboard shortcut reference (?)")
                        .clicked()
                    {
                        self.remote_open = !self.remote_open;
                    }
                    if ui
                        .small_button("Setup…")
                        .on_hover_text("Open the Welcome & Quick Setup Guide")
                        .clicked()
                    {
                        self.welcome_open = true;
                    }
                });

                ui.add_space(4.0);

                // ---- Quick TV Preset switcher
                let mut sel = self.preset_sel;
                let selected_label = self.current_preset_label();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Preset").small().weak());
                    egui::ComboBox::from_id_salt("quick_preset_sel")
                        .selected_text(selected_label)
                        .width((content_w - 110.0).max(110.0))
                        .show_ui(ui, |ui| {
                            for (i, n) in settings::PRESETS.iter().enumerate() {
                                ui.selectable_value(&mut sel, PresetSel::BuiltIn(i), *n);
                            }
                            if !self.user_presets.is_empty() {
                                ui.separator();
                                ui.label(RichText::new("Saved presets").weak().small());
                                for (i, p) in self.user_presets.iter().enumerate() {
                                    ui.selectable_value(&mut sel, PresetSel::User(i), &p.name);
                                }
                            }
                        });
                    if ui.small_button("Save…").clicked() {
                        self.open_save_preset_dialog();
                    }
                });
                if sel != self.preset_sel {
                    self.apply_preset(sel);
                }

                // ---- Quick Volume, Mute & HDR
                ui.horizontal(|ui| {
                    let mute_lbl = if self.muted { "Unmute" } else { "Mute" };
                    if ui.small_button(mute_lbl).clicked() {
                        self.toggle_mute();
                    }
                    if ui
                        .add(
                            Slider::new(&mut self.s.volume, 0.0..=1.0)
                                .show_value(false)
                                .text("Vol"),
                        )
                        .changed()
                    {
                        if let Some(p) = &self.player {
                            p.volume(if self.muted { 0.0 } else { (self.s.volume * 100.0) as f64 });
                        }
                    }
                    if self.hdr_status.supported {
                        let hdr_on = self.hdr_status.active_mode.is_hdr();
                        let hdr_lbl = if hdr_on {
                            RichText::new("HDR").color(Color32::from_rgb(255, 214, 96)).strong()
                        } else {
                            RichText::new("HDR").weak()
                        };
                        if ui.add(egui::Button::new(hdr_lbl).selected(hdr_on).small()).clicked() {
                            self.s.hdr_mode = !self.s.hdr_mode;
                        }
                    }
                });

                // ---- Quick Cable Remote (when any channel source is active)
                if self.has_channels() {
                    ui.separator();
                    if let Some(w) = self.big_watch() {
                        ui.label(
                            RichText::new(format!("CH {:02} {} · {}", w.channel_number, w.callsign, w.title))
                                .small()
                                .color(Color32::from_rgb(138, 240, 178)),
                        );
                    } else if let Some(ch) = self.current_channel {
                        ui.label(
                            RichText::new(format!("CH {:02}", ch))
                                .small()
                                .color(Color32::from_rgb(138, 240, 178)),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        let glbl = if self.guide.active { "Exit Guide (G)" } else { "Cable Guide (G)" };
                        if ui.add(egui::Button::new(glbl).selected(self.guide.active).small()).clicked() {
                            self.toggle_guide();
                        }
                        if ui.small_button("Ch -").clicked() {
                            self.surf_channel(-1);
                        }
                        if ui.small_button("Ch +").clicked() {
                            self.surf_channel(1);
                        }
                        if let Some(w_snap) = self.big_watch().map(|w| (w.channel_number, w.item_id.clone(), w.title.clone(), w.marked_played)) {
                            let (w_ch, w_iid, w_title, w_played) = w_snap;
                            let is_fav = !w_iid.is_empty() && self.app_cfg.favorite_items.contains(&w_iid);
                            if ui.small_button("Prev").clicked() {
                                self.step_episode(-1);
                            }
                            if ui.small_button("Next").clicked() {
                                self.step_episode(1);
                            }
                            if ui.small_button("List (E)").on_hover_text("Browse episodes/games on this channel (E)").clicked() {
                                self.open_episode_picker(w_ch);
                            }
                            let seen_lbl = if w_played {
                                RichText::new("Watched").color(Color32::from_rgb(138, 240, 178)).strong()
                            } else {
                                RichText::new("Mark Watched")
                            };
                            if ui
                                .add(egui::Button::new(seen_lbl).selected(w_played).small())
                                .on_hover_text("Mark this episode or game as watched/played so it won't auto-play again (W)")
                                .clicked()
                            {
                                self.toggle_current_watched();
                            }
                            if !w_iid.is_empty() {
                                let fav_lbl = if is_fav {
                                    RichText::new("Fav *").color(Color32::from_rgb(255, 214, 96)).strong()
                                } else {
                                    RichText::new("Fav *")
                                };
                                if ui
                                    .add(egui::Button::new(fav_lbl).selected(is_fav).small())
                                    .on_hover_text("Favorite this item to float it to the top (*)")
                                    .clicked()
                                {
                                    self.toggle_favorite_item(&w_iid, &w_title);
                                }
                            }
                        }
                    });
                }

                // ---- Full Tabbed Settings Window Launchers
                ui.separator();
                ui.label(
                    RichText::new("FULL CONTROLS (TABBED WINDOW)")
                        .strong()
                        .small()
                        .color(Color32::from_rgb(232, 186, 102)),
                );
                ui.add_space(3.0);
                let btn_w = (content_w - 10.0).max(180.0);
                for (tab, subtitle) in [
                    (SettingsTab::Channels, "Guide, channels.json, Profiles, Jellyfin, Plex, M3U8, Web"),
                    (SettingsTab::Games, "CH 03 libretro ROMs, Gamepads, Dolphin/PCSX2 Capture"),
                    (SettingsTab::Picture, "Presets, Video, 240p/480i, RF/Composite/S-Video, VCR"),
                    (SettingsTab::CrtTube, "Mask, Phosphors, Rolling Scan, Burn-in, Chaos, Room/HDR"),
                    (SettingsTab::Sound, "Analog TV Speaker/Hum/Flyback DSP & App Info"),
                ] {
                    let active = self.settings_open && self.settings_tab == tab;
                    let label = if active {
                        RichText::new(format!("{}  (Open)", tab.label())).strong().color(Color32::from_rgb(255, 214, 112))
                    } else {
                        RichText::new(format!("{}…", tab.label()))
                    };
                    if ui
                        .add_sized([btn_w, 26.0], egui::Button::new(label).selected(active))
                        .on_hover_text(subtitle)
                        .clicked()
                    {
                        self.open_settings_tab(tab);
                    }
                }

                if !self.message.is_empty()
                    && self.message != "pick"
                    && self.message != "pickvideo"
                    && self.message != "pickfolder"
                    && self.message != "pickchfolder"
                    && self.message != "pickm3u"
                    && self.message != "pickrom"
                    && self.message != "pickromdir"
                    && self.message != "exitfs"
                {
                    ui.add_space(6.0);
                    ui.colored_label(Color32::from_rgb(230, 120, 90), &self.message);
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Scroll: zoom · Drag: pan · G: Guide · ?: Remote · Shift+Z: 4:3 Crop · Ctrl+1: 1:1.")
                        .weak()
                        .small(),
                );
                ui.add_space(8.0);
            });
        });
    }

    fn show_settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            self.settings_rect = None;
            return;
        }
        let mut open = self.settings_open;
        let win_resp = egui::Window::new("ViCTR Service & Settings")
            .id(egui::Id::unique("victr_full_settings_win"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([660.0, 620.0])
            .min_size([460.0, 360.0])
            .default_pos([64.0, 56.0])
            .show(ctx, |ui| {
                // Top horizontal tab bar
                ui.horizontal_wrapped(|ui| {
                    for tab in SettingsTab::ALL {
                        let sel = self.settings_tab == tab;
                        let lbl = if sel {
                            RichText::new(tab.label()).strong().color(Color32::from_rgb(255, 214, 112))
                        } else {
                            RichText::new(tab.label())
                        };
                        if ui.selectable_label(sel, lbl).clicked() {
                            self.settings_tab = tab;
                        }
                    }
                });
                ui.separator();
                self.render_update_controls(ui, true);

                egui::ScrollArea::vertical()
                    .id_salt(("settings_tab_scroll", self.settings_tab as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let w = (ui.available_width() - 8.0).max(320.0);
                        ui.set_width(w);
                        match self.settings_tab {
                            SettingsTab::Channels => {
                                self.channels_sources_controls(ui);
                            }
                            SettingsTab::Games => {
                                self.games_capture_controls(ui);
                            }
                            SettingsTab::Picture => {
                                self.preset_controls(ui);
                                self.video_controls(ui);
                                self.picture_signal_controls(ui);
                            }
                            SettingsTab::CrtTube => {
                                self.crt_tube_controls(ui);
                            }
                            SettingsTab::Sound => {
                                self.sound_controls(ui);
                                self.show_control_controls(ui);
                                self.system_check_controls(ui);
                                self.about_controls(ui);
                            }
                        }
                        ui.add_space(12.0);
                    });
            });
        self.settings_rect = win_resp.map(|r| r.response.rect);
        self.settings_open = open;
    }

    fn dismiss_welcome(&mut self) {
        self.welcome_open = false;
        self.welcome_rect = None;
        if !self.app_cfg.welcome_dismissed {
            self.app_cfg.welcome_dismissed = true;
            let _ = settings::save_app_config(&self.app_cfg);
        }
    }

    fn toggle_current_favorite(&mut self) {
        if self.guide.active {
            if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                if let Some(item) = self.guide_picker_items(pch_num).get(sel_idx).cloned() {
                    self.toggle_favorite_item(&item.id, &item.short_label());
                }
            } else if let Some(ch) = self.guide_visible_channels().get(self.guide.selected_idx).cloned().cloned() {
                if ch.number > 1 {
                    self.toggle_favorite_channel(&ch);
                }
            }
        } else if let Some(w) = self.big_watch().cloned() {
            if !w.item_id.is_empty() {
                self.toggle_favorite_item(&w.item_id, &w.title);
            } else if let Some(ch) = self.channel_by_number(w.channel_number).cloned() {
                self.toggle_favorite_channel(&ch);
            }
        } else if let Some(ch) = self.current_channel.and_then(|n| self.channel_by_number(n).cloned()) {
            if ch.number > 1 {
                self.toggle_favorite_channel(&ch);
            }
        }
    }

    /// Polls Linux gamepads for couch-TV navigation of the 90s Prevue Cable Guide,
    /// Episode/Game Picker, and live TV remote controls, while pausing game-core
    /// gamepad forwarding whenever the Guide or a modal overlay is open.
    fn poll_ui_gamepad(&mut self, retro_playing: bool, web_playing: bool) {
        if self.screenshot.is_some() {
            return;
        }
        let ui_owns_pad = self.guide.active || self.welcome_open || self.settings_open || self.save_preset_open;
        let pip_big = self.pip_is_big();
        if let Some(rp) = &self.retro_player {
            rp.gamepad_paused.store(ui_owns_pad || pip_big, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(wp) = &self.web_player {
            wp.gamepad_paused.store(ui_owns_pad || pip_big, std::sync::atomic::Ordering::Relaxed);
        }

        let mask = self.ui_gamepad.poll_mask();
        if mask != 0 {
            self.last_gamepad_activity = Some(std::time::Instant::now());
        }
        let pressed = mask & !self.gp_prev_mask;
        self.gp_prev_mask = mask;

        // Smooth directional repeat for D-pad / Left Stick
        let dir_bits = mask & (retro::BTN_UP | retro::BTN_DOWN | retro::BTN_LEFT | retro::BTN_RIGHT);
        let now = std::time::Instant::now();
        let mut dir_fire = pressed & (retro::BTN_UP | retro::BTN_DOWN | retro::BTN_LEFT | retro::BTN_RIGHT);
        if dir_bits == 0 {
            self.gp_repeat_dir = 0;
        } else if dir_fire != 0 {
            self.gp_repeat_dir = dir_bits;
            self.gp_repeat_next = now + std::time::Duration::from_millis(300);
        } else if dir_bits == self.gp_repeat_dir && now >= self.gp_repeat_next {
            dir_fire = dir_bits;
            self.gp_repeat_next = now + std::time::Duration::from_millis(85);
        }

        // Welcome modal dismiss on A/B/Start
        if self.welcome_open {
            if (pressed & (retro::BTN_B | retro::BTN_A | retro::BTN_START | retro::BTN_GUIDE)) != 0 {
                self.dismiss_welcome();
            }
            return;
        }
        if self.save_preset_open || self.settings_open {
            if (pressed & retro::BTN_A) != 0 {
                self.save_preset_open = false;
                self.settings_open = false;
            }
            return;
        }

        // Global Cable Guide / Game List toggle: Home/Guide button OR Select+Start chord (works even mid-game!)
        // When inside a multi-item game channel (CH 03 ROMs, PuzzleScript, PICO-8), jump straight to its
        // Item Picker so 1 press returns to the game list (and B/Circle backs out to the full Cable Guide).
        let chord_down = (mask & (retro::BTN_SELECT | retro::BTN_START)) == (retro::BTN_SELECT | retro::BTN_START);
        if !chord_down {
            self.gp_chord_fired = false;
        }
        let chord_trigger = chord_down && !self.gp_chord_fired;
        if chord_trigger {
            self.gp_chord_fired = true;
        }
        if self.has_channels() && ((pressed & retro::BTN_GUIDE) != 0 || chord_trigger) {
            if !self.guide.active && (retro_playing || web_playing) {
                let game_picker_ch = self
                    .current_channel
                    .filter(|&n| n > 1)
                    .and_then(|n| self.channel_by_number(n))
                    .filter(|ch| !matches!(ch.kind, ChannelKind::LiveStream { .. } | ChannelKind::Guide) && !ch.items().is_empty())
                    .map(|ch| ch.number);
                if let Some(ch_num) = game_picker_ch {
                    self.sim.switch_channel();
                    self.open_episode_picker(ch_num);
                    return;
                }
            }
            self.toggle_guide();
            return;
        }

        // Inside 90s Prevue Cable Guide & Episode/Game Picker
        if self.guide.active && self.has_channels() {
            let up = (dir_fire & retro::BTN_UP) != 0;
            let down = (dir_fire & retro::BTN_DOWN) != 0;
            let left = (dir_fire & retro::BTN_LEFT) != 0;
            let right = (dir_fire & retro::BTN_RIGHT) != 0;
            let page_up = (pressed & retro::BTN_L) != 0;
            let page_down = (pressed & retro::BTN_R) != 0;
            let confirm = (pressed & (retro::BTN_B | retro::BTN_START)) != 0;
            let back = (pressed & retro::BTN_A) != 0;
            let action_x = (pressed & retro::BTN_Y) != 0; // Xbox X / PS Square: List (Grid) or Mark Watched (Picker)
            let fav_y = (pressed & retro::BTN_X) != 0;    // Xbox Y / PS Triangle: Favorite *

            if back {
                if self.guide.search_active || !self.guide.search_query.is_empty() {
                    self.guide.clear_search();
                } else if self.guide.picker_channel().is_some() {
                    self.guide.close_picker();
                } else {
                    self.toggle_guide();
                }
                return;
            }
            if fav_y {
                self.toggle_current_favorite();
            }

            if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                let items = self.guide_picker_items(pch_num);
                if up {
                    self.guide.picker_move(-1, items.len());
                } else if down {
                    self.guide.picker_move(1, items.len());
                } else if page_up {
                    self.guide.picker_move(-6, items.len());
                } else if page_down {
                    self.guide.picker_move(6, items.len());
                }
                if left {
                    self.guide.picker_jump_season(-1, &items);
                } else if right {
                    self.guide.picker_jump_season(1, &items);
                }
                if action_x {
                    if let Some((iid, played)) = items.get(sel_idx).map(|m| (m.id.clone(), !m.played)) {
                        self.set_channel_item_played(pch_num, &iid, played);
                        self.osd.show_action(if played { "MARKED WATCHED" } else { "MARKED UNWATCHED" });
                    }
                } else if confirm {
                    if let Some(item) = items.get(sel_idx).cloned() {
                        self.tune_specific(pch_num, item, false);
                    }
                }
            } else {
                let vis_len = self.guide_visible_channels().len();
                if up {
                    self.guide.move_selection(-1, vis_len);
                } else if down {
                    self.guide.move_selection(1, vis_len);
                } else if page_up {
                    self.guide.move_selection(-6, vis_len);
                } else if page_down {
                    self.guide.move_selection(6, vis_len);
                }
                if left {
                    self.guide.shift_time(-1);
                } else if right {
                    self.guide.shift_time(1);
                }
                if action_x {
                    let sel_ch = self
                        .guide_visible_channels()
                        .get(self.guide.selected_idx)
                        .map(|c| c.number);
                    if let Some(n) = sel_ch.filter(|&n| n > 1) {
                        self.open_episode_picker(n);
                    }
                } else if confirm {
                    let target_ch = self
                        .guide_visible_channels()
                        .get(self.guide.selected_idx)
                        .map(|c| c.number);
                    if let Some(n) = target_ch {
                        if n == 1 {
                            self.toggle_guide();
                        } else {
                            self.tune_channel(n);
                        }
                    }
                }
            }
            return;
        }

        // Watching TV / videos / streams (not playing a retro or web game): couch TV remote controls!
        if !retro_playing && !web_playing {
            if self.has_channels() && (pressed & (retro::BTN_START | retro::BTN_SELECT)) != 0 {
                self.toggle_guide();
                return;
            }
            if self.has_channels() && (pressed & retro::BTN_L) != 0 {
                self.surf_channel(-1);
            }
            if self.has_channels() && (pressed & retro::BTN_R) != 0 {
                self.surf_channel(1);
            }
            if self.has_channels() && (pressed & retro::BTN_X) != 0 {
                if let Some(cur) = self.big_channel_number().filter(|&n| n > 1) {
                    self.open_episode_picker(cur);
                }
            }
            if (pressed & retro::BTN_Y) != 0 {
                self.show_info_osd();
            }
            if (pressed & retro::BTN_A) != 0 {
                self.toggle_mute();
            }
            if (pressed & retro::BTN_B) != 0 {
                if let Some(p) = self.big_mpv_player() {
                    p.toggle_pause();
                    let paused = p.shared.lock().unwrap().paused;
                    self.osd.show_action(if paused { "PLAY >" } else { "PAUSE ||" });
                }
            }
            if (dir_fire & retro::BTN_UP) != 0 {
                self.adjust_volume(0.05);
            } else if (dir_fire & retro::BTN_DOWN) != 0 {
                self.adjust_volume(-0.05);
            }
            if (pressed & retro::BTN_LEFT) != 0 {
                self.seek_video_rel(-10.0);
            } else if (pressed & retro::BTN_RIGHT) != 0 {
                self.seek_video_rel(10.0);
            }
        }
    }

    fn show_welcome_window(&mut self, ctx: &egui::Context) {
        if !self.welcome_open {
            self.welcome_rect = None;
            return;
        }
        let mut open = self.welcome_open;
        let mut action: Option<&'static str> = None;
        let win_resp = egui::Window::new("Welcome to ViCTR")
            .id(egui::Id::unique("victr_welcome_win"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(500.0);
                ui.label(
                    RichText::new("Your virtual CRT television receiver")
                        .strong()
                        .size(16.0)
                        .color(Color32::from_rgb(245, 204, 118)),
                );
                ui.label(
                    RichText::new("Flip through free starter channels right away, drag-and-drop any video, picture, or ROM onto the screen, or connect your own library below.")
                        .small(),
                );
                ui.add_space(10.0);

                // 4 friendly quick-start cards in a 2x2 grid
                egui::Grid::new("welcome_cards_grid")
                    .num_columns(2)
                    .spacing([10.0, 10.0])
                    .show(ui, |ui| {
                        let card_w = 236.0;
                        let card = |ui: &mut egui::Ui,
                                    title: &str,
                                    desc: &str,
                                    btn: &str,
                                    accent: Color32|
                         -> bool {
                            let mut clicked = false;
                            egui::Frame::group(ui.style())
                                .fill(Color32::from_rgb(35, 32, 28))
                                .stroke(egui::Stroke::new(1.0, Color32::from_rgb(108, 92, 68)))
                                .show(ui, |ui| {
                                    ui.set_width(card_w);
                                    ui.set_min_height(88.0);
                                    ui.label(RichText::new(title).strong().color(accent));
                                    ui.label(RichText::new(desc).weak().small());
                                    ui.add_space(6.0);
                                    if ui.button(btn).clicked() {
                                        clicked = true;
                                    }
                                });
                            clicked
                        };

                        if card(
                            ui,
                            "1. Start Flipping Channels",
                            "Open the 90s Cable Guide with free WeatherStar, PICO-8 Arcade, PuzzleScript & live news.",
                            "Open Cable Guide (G)",
                            Color32::from_rgb(138, 240, 178),
                        ) {
                            action = Some("guide");
                        }
                        if card(
                            ui,
                            "2. Add a Video Folder",
                            "Point at a folder of TV shows or movies on your computer — turns into channels automatically.",
                            "Pick Video Folder…",
                            Color32::from_rgb(245, 204, 118),
                        ) {
                            action = Some("folder");
                        }
                        ui.end_row();

                        if card(
                            ui,
                            "3. Connect Jellyfin / Plex",
                            "Sign in to Jellyfin or Plex, add YouTube/live streams, or build custom TV blocks visually.",
                            "Open Channel Manager…",
                            Color32::from_rgb(142, 212, 245),
                        ) {
                            action = Some("channels");
                        }
                        if card(
                            ui,
                            "4. Play Retro Games",
                            "Run NES, SNES, GBA, Genesis, or Arcade ROMs directly on CH 03 with gamepad support.",
                            "Open Games & Consoles…",
                            Color32::from_rgb(236, 162, 128),
                        ) {
                            action = Some("games");
                        }
                        ui.end_row();
                    });

                ui.add_space(10.0);
                // Compact System Check strip
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(28, 26, 23))
                    .show(ui, |ui| {
                        ui.set_width(484.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("System:").strong().small());
                            for it in &self.sys_check.items {
                                let col = match it.level {
                                    crate::sys_check::CheckLevel::Ready => Color32::from_rgb(112, 236, 172),
                                    crate::sys_check::CheckLevel::Optional => Color32::from_rgb(244, 198, 102),
                                    crate::sys_check::CheckLevel::Missing => Color32::from_rgb(246, 118, 106),
                                };
                                let short = match it.label {
                                    "Video Playback" => "Video",
                                    "YouTube & Web Streams" => "Streams",
                                    "Web & Arcade Channels" => "Web",
                                    "Retro Console (CH 03)" => "Retro",
                                    "Analog TV Sound DSP" => "Audio",
                                    _ => "Capture",
                                };
                                let (dot_rect, dot_resp) = ui.allocate_exact_size(egui::vec2(8.0, 10.0), egui::Sense::hover());
                                ui.painter().circle_filled(dot_rect.center(), 3.5, col);
                                let resp = ui.label(RichText::new(short).small().color(col));
                                let tip = if it.hint.is_empty() {
                                    format!("{}: {}", it.label, it.detail)
                                } else {
                                    format!("{}: {}\n{}", it.label, it.detail, it.hint)
                                };
                                dot_resp.on_hover_text(&tip);
                                resp.on_hover_text(tip);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Details…").clicked() {
                                    action = Some("syscheck");
                                }
                            });
                        });
                        self.render_mpv_bootstrap_controls(ui, true);
                    });

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Handy keys:  G Guide  ·  ? Clickable Remote  ·  E Episodes  ·  Shift+Z 4:3 Crop  ·  Ctrl+1 1:1  ·  F11 Fullscreen")
                        .weak()
                        .small(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Open Clickable Remote (?)").clicked() {
                        action = Some("remote");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(RichText::new("Start Watching").strong().color(Color32::from_rgb(245, 204, 118)))
                            .clicked()
                        {
                            action = Some("dismiss");
                        }
                    });
                });
            });
        self.welcome_rect = win_resp.map(|r| r.response.rect);
        if !open {
            self.dismiss_welcome();
        }
        if let Some(act) = action {
            self.dismiss_welcome();
            match act {
                "guide" => {
                    if !self.has_channels() {
                        let _ = self.channels_file.install_starter_pack();
                        self.rebuild_lineup();
                    }
                    if !self.guide.active {
                        self.toggle_guide();
                    }
                }
                "folder" => {
                    self.open_settings_tab(SettingsTab::Channels);
                    self.message = "pickfolder".into();
                }
                "channels" => {
                    self.open_settings_tab(SettingsTab::Channels);
                }
                "games" => {
                    self.open_settings_tab(SettingsTab::Games);
                }
                "syscheck" => {
                    self.open_settings_tab(SettingsTab::Sound);
                }
                "remote" => {
                    self.remote_open = true;
                }
                _ => {}
            }
        }
    }

    fn show_remote_window(&mut self, ctx: &egui::Context) {
        if !self.remote_open {
            self.remote_rect = None;
            return;
        }
        if self.app_cfg.remote_theme == RemoteTheme::Basic {
            self.show_basic_remote_window(ctx);
            return;
        }
        let st = crate::remote_ui::RemoteViewState {
            theme: self.app_cfg.remote_theme,
            power_on: self.sim.power_on,
            muted: self.muted,
            guide_active: self.guide.active,
            pip_active: self.pip_player.is_some(),
            crop_43: self.crop,
            chaos: self.s.chaos,
            vcr_shuttle_speed: self.vcr_shuttle_speed,
            ir_flash: crate::remote_ui::ir_flash_intensity(self.remote_ir_flash_at),
        };
        let (rect, actions) = crate::remote_ui::show_skeuomorphic_remote(ctx, st);
        self.remote_rect = rect;
        for act in actions {
            self.handle_remote_action(act);
        }
    }

    fn handle_remote_action(&mut self, act: crate::remote_ui::RemoteAction) {
        use crate::remote_ui::RemoteAction;
        match act {
            RemoteAction::Close => {
                self.remote_open = false;
                return;
            }
            RemoteAction::TogglePhoneQr => {
                self.phone_qr_open = !self.phone_qr_open;
                return;
            }
            RemoteAction::CycleTheme(delta) => {
                self.app_cfg.remote_theme = if delta < 0 {
                    self.app_cfg.remote_theme.prev()
                } else {
                    self.app_cfg.remote_theme.next()
                };
                if self.app_cfg.bezel_theme.is_none() {
                    self.s.bezel_theme = self.app_cfg.remote_theme.matching_bezel();
                }
                let _ = settings::save_app_config(&self.app_cfg);
                return;
            }
            _ => {
                self.remote_ir_flash_at = Some(std::time::Instant::now());
            }
        }
        match act {
            RemoteAction::Close | RemoteAction::CycleTheme(_) | RemoteAction::TogglePhoneQr => {}
            RemoteAction::Power => {
                let on = !self.sim.power_on;
                self.sim.set_power(on);
                self.sync_player_volumes();
            }
            RemoteAction::Mute => self.toggle_mute(),
            RemoteAction::Info => self.show_info_osd(),
            RemoteAction::Digit(ch) => {
                if let Some(ch_num) = self.osd.push_digit(ch) {
                    self.tune_channel(ch_num);
                }
            }
            RemoteAction::Favorite => self.toggle_current_favorite(),
            RemoteAction::Ok => {
                if let Some(ch_num) = self.osd.commit_digits() {
                    self.tune_channel(ch_num);
                } else if self.guide.active {
                    if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                        if let Some(item) = self.guide_picker_items(pch_num).get(sel_idx).cloned() {
                            self.tune_specific(pch_num, item, false);
                        }
                    } else if let Some(n) = self
                        .guide_visible_channels()
                        .get(self.guide.selected_idx)
                        .map(|c| c.number)
                    {
                        if n == 1 {
                            self.toggle_guide();
                        } else {
                            self.tune_channel(n);
                        }
                    }
                }
            }
            RemoteAction::Guide => self.toggle_guide(),
            RemoteAction::List => {
                if self.guide.active {
                    if self.guide.picker_channel().is_some() {
                        self.guide.close_picker();
                    } else if let Some(n) = self
                        .guide_visible_channels()
                        .get(self.guide.selected_idx)
                        .map(|c| c.number)
                        .filter(|&n| n > 1)
                    {
                        self.open_episode_picker(n);
                    }
                } else if let Some(cur) = self.big_channel_number().filter(|&n| n > 1) {
                    self.open_episode_picker(cur);
                }
            }
            RemoteAction::Search => {
                if !self.guide.active {
                    self.toggle_guide();
                }
                self.guide.start_search();
            }
            RemoteAction::VolDelta(d) => self.adjust_volume(d),
            RemoteAction::ChDelta(d) => self.surf_channel(d as isize),
            RemoteAction::NavUp => {
                if self.guide.active {
                    if let Some((pch, _)) = self.guide.picker_selected() {
                        let len = self.guide_picker_items(pch).len();
                        self.guide.picker_move(-1, len);
                    } else {
                        let len = self.guide_visible_channels().len();
                        self.guide.move_selection(-1, len);
                    }
                } else {
                    self.seek_video_rel(60.0);
                }
            }
            RemoteAction::NavDown => {
                if self.guide.active {
                    if let Some((pch, _)) = self.guide.picker_selected() {
                        let len = self.guide_picker_items(pch).len();
                        self.guide.picker_move(1, len);
                    } else {
                        let len = self.guide_visible_channels().len();
                        self.guide.move_selection(1, len);
                    }
                } else {
                    self.seek_video_rel(-60.0);
                }
            }
            RemoteAction::NavLeft => {
                if self.guide.active {
                    if let Some((pch, _)) = self.guide.picker_selected() {
                        let items = self.guide_picker_items(pch);
                        self.guide.picker_jump_season(-1, &items);
                    } else {
                        self.guide.shift_time(-1);
                    }
                } else {
                    self.seek_video_rel(-5.0);
                }
            }
            RemoteAction::NavRight => {
                if self.guide.active {
                    if let Some((pch, _)) = self.guide.picker_selected() {
                        let items = self.guide_picker_items(pch);
                        self.guide.picker_jump_season(1, &items);
                    } else {
                        self.guide.shift_time(1);
                    }
                } else {
                    self.seek_video_rel(5.0);
                }
            }
            RemoteAction::VcrRewind => self.cycle_vcr_shuttle(-1.0),
            RemoteAction::VcrPlayPause => {
                if self.vcr_shuttle_speed != 0.0 {
                    self.set_vcr_shuttle(0.0);
                } else if let Some(p) = self.big_mpv_player() {
                    p.toggle_pause();
                }
            }
            RemoteAction::VcrFastForward => self.cycle_vcr_shuttle(1.0),
            RemoteAction::Restart => {
                let big_p = if self.pip_swapped && self.pip_player.is_some() {
                self.pip_player.as_ref()
            } else {
                self.player.as_ref()
            };
            if let Some(p) = big_p {
                    p.seek_abs(0.0);
                    self.osd.show_action("RESTART 0:00");
                }
            }
            RemoteAction::PrevEpisode => self.step_episode(-1),
            RemoteAction::NextEpisode => self.step_episode(1),
            RemoteAction::ToggleSeen => {
                if self.big_watch().is_some() {
                    self.toggle_current_watched();
                }
            }
            RemoteAction::CycleAudio => self.cycle_audio_track(),
            RemoteAction::CycleSub => self.cycle_sub_track(),
            RemoteAction::LastChannel => self.jump_last_channel(),
            RemoteAction::TogglePip => self.toggle_pip(),
            RemoteAction::PipSwap => self.swap_pip(),
            RemoteAction::PipMove => self.cycle_pip_corner(),
            RemoteAction::ToggleCrop => self.toggle_crop(),
            RemoteAction::PixelPerfect => self.pixel_perfect_req = true,
            RemoteAction::Degauss => {
                self.sim.degauss();
                if self.s.magnetization > 0.0 {
                    self.degauss_mag_start = Some(self.s.magnetization);
                }
            }
            RemoteAction::ToggleFullscreen => self.set_fullscreen(!self.fullscreen),
            RemoteAction::Whack => {
                let _ = self.sim.whack();
            }
        }
    }

    fn show_basic_remote_window(&mut self, ctx: &egui::Context) {
        let mut open = self.remote_open;
        let win_resp = egui::Window::new("TV Remote  (?)")
            .id(egui::Id::unique("victr_remote_win"))
            .open(&mut open)
            .collapsible(true)
            .auto_sized()
            .default_pos([26.0, 72.0])
            .show(ctx, |ui| {
                // Exact 222px content grid: 3x70+2x6 = 222, 4x51+3x6 = 222, 53+6+104+6+53 = 222
                ui.set_max_width(222.0);
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);

                // Theme picker + Phone QR button so you can switch themes or pair a phone anytime
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Theme").weak().small());
                    let mut rt = self.app_cfg.remote_theme;
                    egui::ComboBox::from_id_salt("basic_remote_theme_cb")
                        .width(120.0)
                        .selected_text(rt.label())
                        .show_ui(ui, |ui| {
                            for theme in RemoteTheme::ALL.iter().copied() {
                                ui.selectable_value(&mut rt, theme, theme.label());
                            }
                        });
                    if rt != self.app_cfg.remote_theme {
                        self.app_cfg.remote_theme = rt;
                        if self.app_cfg.bezel_theme.is_none() {
                            self.s.bezel_theme = rt.matching_bezel();
                        }
                        let _ = settings::save_app_config(&self.app_cfg);
                    }
                    if ui
                        .add(egui::Button::new(RichText::new("QR").small()).selected(self.phone_qr_open))
                        .on_hover_text("Control TV from your phone (LAN QR code)")
                        .clicked()
                    {
                        self.phone_qr_open = !self.phone_qr_open;
                    }
                });
                ui.separator();

                // Helper to draw a crisp font-independent directional arrow button
                let arrow_btn = |ui: &mut egui::Ui, dir: u8, tip: &str| -> bool {
                    let resp = ui
                        .add_sized([32.0, 22.0], egui::Button::new(""))
                        .on_hover_text(tip);
                    let c = resp.rect.center();
                    let col = if resp.hovered() {
                        Color32::from_rgb(248, 214, 132)
                    } else {
                        Color32::from_rgb(218, 212, 202)
                    };
                    let pts = match dir {
                        0 => vec![c + egui::vec2(0.0, -4.5), c + egui::vec2(-5.0, 3.5), c + egui::vec2(5.0, 3.5)], // Up
                        1 => vec![c + egui::vec2(0.0, 4.5), c + egui::vec2(-5.0, -3.5), c + egui::vec2(5.0, -3.5)], // Down
                        2 => vec![c + egui::vec2(-4.5, 0.0), c + egui::vec2(3.5, -5.0), c + egui::vec2(3.5, 5.0)], // Left
                        _ => vec![c + egui::vec2(4.5, 0.0), c + egui::vec2(-3.5, -5.0), c + egui::vec2(-3.5, 5.0)], // Right
                    };
                    ui.painter().add(egui::Shape::convex_polygon(pts, col, egui::Stroke::NONE));
                    resp.clicked()
                };

                // Top power / mute / info row
                ui.horizontal(|ui| {
                    let pwr_col = if self.sim.power_on {
                        Color32::from_rgb(248, 122, 112)
                    } else {
                        Color32::from_rgb(138, 240, 178)
                    };
                    if ui
                        .add_sized([70.0, 26.0], egui::Button::new(RichText::new("POWER").strong().small().color(pwr_col)))
                        .on_hover_text("Toggle CRT television power")
                        .clicked()
                    {
                        let on = !self.sim.power_on;
                        self.sim.set_power(on);
                        self.sync_player_volumes();
                    }
                    if ui
                        .add_sized([70.0, 26.0], egui::Button::new(RichText::new("MUTE").small()).selected(self.muted))
                        .on_hover_text("Mute / unmute audio (M)")
                        .clicked()
                    {
                        self.toggle_mute();
                    }
                    if ui
                        .add_sized([70.0, 26.0], egui::Button::new(RichText::new("INFO").small()))
                        .on_hover_text("Show channel & program OSD banner (I)")
                        .clicked()
                    {
                        self.show_info_osd();
                    }
                });

                ui.add_space(3.0);

                // 0-9 Numeric Channel Keypad + Favorite + OK
                let rows: [[(&str, &str); 3]; 4] = [
                    [("1", "1"), ("2", "2"), ("3", "3")],
                    [("4", "4"), ("5", "5"), ("6", "6")],
                    [("7", "7"), ("8", "8"), ("9", "9")],
                    [("FAV *", "star"), ("0", "0"), ("OK", "ok")],
                ];
                for row in rows {
                    ui.horizontal(|ui| {
                        for (lbl, code) in row {
                            let tip = match code {
                                "star" => "Toggle favorite on current channel or episode (*)",
                                "ok" => "Tune entered channel or select highlighted item (Enter)",
                                _ => "Dial channel number (0-9)",
                            };
                            if ui
                                .add_sized([70.0, 24.0], egui::Button::new(RichText::new(lbl).monospace().strong()))
                                .on_hover_text(tip)
                                .clicked()
                            {
                                match code {
                                    "star" => self.toggle_current_favorite(),
                                    "ok" => {
                                        if let Some(ch_num) = self.osd.commit_digits() {
                                            self.tune_channel(ch_num);
                                        } else if self.guide.active {
                                            if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                                                if let Some(item) = self.guide_picker_items(pch_num).get(sel_idx).cloned() {
                                                    self.tune_specific(pch_num, item, false);
                                                }
                                            } else if let Some(n) = self
                                                .guide_visible_channels()
                                                .get(self.guide.selected_idx)
                                                .map(|c| c.number)
                                            {
                                                if n == 1 {
                                                    self.toggle_guide();
                                                } else {
                                                    self.tune_channel(n);
                                                }
                                            }
                                        }
                                    }
                                    d => {
                                        if let Some(ch) = d.chars().next() {
                                            if let Some(ch_num) = self.osd.push_digit(ch) {
                                                self.tune_channel(ch_num);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    });
                }

                ui.add_space(3.0);
                ui.separator();

                // Guide / Episodes / Search strip
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([70.0, 25.0], egui::Button::new(RichText::new("GUIDE").strong().small()).selected(self.guide.active))
                        .on_hover_text("Toggle 90s Prevue Cable Guide (G)")
                        .clicked()
                    {
                        self.toggle_guide();
                    }
                    if ui
                        .add_sized([70.0, 25.0], egui::Button::new(RichText::new("LIST").small()))
                        .on_hover_text("Browse episodes, movies, or games on this channel (E)")
                        .clicked()
                    {
                        if self.guide.active {
                            if self.guide.picker_channel().is_some() {
                                self.guide.close_picker();
                            } else if let Some(n) = self
                                .guide_visible_channels()
                                .get(self.guide.selected_idx)
                                .map(|c| c.number)
                                .filter(|&n| n > 1)
                            {
                                self.open_episode_picker(n);
                            }
                        } else if let Some(cur) = self.big_channel_number().filter(|&n| n > 1) {
                            self.open_episode_picker(cur);
                        }
                    }
                    if ui
                        .add_sized([70.0, 25.0], egui::Button::new(RichText::new("FIND /").small()))
                        .on_hover_text("Search channels or episodes in the Guide (/)")
                        .clicked()
                    {
                        if !self.guide.active {
                            self.toggle_guide();
                        }
                        self.guide.start_search();
                    }
                });

                ui.add_space(2.0);

                // VOL / D-Pad / CH rocker block (53 + 6 + 104 + 6 + 53 = 222px)
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        if ui
                            .add_sized([53.0, 25.0], egui::Button::new(RichText::new("VOL +").small()))
                            .on_hover_text("Volume up (+)")
                            .clicked()
                        {
                            self.adjust_volume(0.05);
                        }
                        if ui
                            .add_sized([53.0, 25.0], egui::Button::new(RichText::new("VOL -").small()))
                            .on_hover_text("Volume down (-)")
                            .clicked()
                        {
                            self.adjust_volume(-0.05);
                        }
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(36.0);
                            if arrow_btn(ui, 0, "Guide Up / Skip +60s") {
                                if self.guide.active {
                                    if let Some((pch, _)) = self.guide.picker_selected() {
                                        let len = self.guide_picker_items(pch).len();
                                        self.guide.picker_move(-1, len);
                                    } else {
                                        let len = self.guide_visible_channels().len();
                                        self.guide.move_selection(-1, len);
                                    }
                                } else {
                                    self.seek_video_rel(60.0);
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            if arrow_btn(ui, 2, "Guide Left / Prev Season / -5s") {
                                if self.guide.active {
                                    if let Some((pch, _)) = self.guide.picker_selected() {
                                        let items = self.guide_picker_items(pch);
                                        self.guide.picker_jump_season(-1, &items);
                                    } else {
                                        self.guide.shift_time(-1);
                                    }
                                } else {
                                    self.seek_video_rel(-5.0);
                                }
                            }
                            if arrow_btn(ui, 1, "Guide Down / Skip -60s") {
                                if self.guide.active {
                                    if let Some((pch, _)) = self.guide.picker_selected() {
                                        let len = self.guide_picker_items(pch).len();
                                        self.guide.picker_move(1, len);
                                    } else {
                                        let len = self.guide_visible_channels().len();
                                        self.guide.move_selection(1, len);
                                    }
                                } else {
                                    self.seek_video_rel(-60.0);
                                }
                            }
                            if arrow_btn(ui, 3, "Guide Right / Next Season / +5s") {
                                if self.guide.active {
                                    if let Some((pch, _)) = self.guide.picker_selected() {
                                        let items = self.guide_picker_items(pch);
                                        self.guide.picker_jump_season(1, &items);
                                    } else {
                                        self.guide.shift_time(1);
                                    }
                                } else {
                                    self.seek_video_rel(5.0);
                                }
                            }
                        });
                    });
                    ui.vertical(|ui| {
                        if ui
                            .add_sized([53.0, 25.0], egui::Button::new(RichText::new("CH +").small()))
                            .on_hover_text("Next channel (PgUp or ])")
                            .clicked()
                        {
                            self.surf_channel(1);
                        }
                        if ui
                            .add_sized([53.0, 25.0], egui::Button::new(RichText::new("CH -").small()))
                            .on_hover_text("Previous channel (PgDn or [)")
                            .clicked()
                        {
                            self.surf_channel(-1);
                        }
                    });
                });

                ui.add_space(2.0);

                // Episode & VCR Transport strip (4x51 + 3x6 = 222px)
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([51.0, 24.0], egui::Button::new(RichText::new("<< RW").small()))
                        .on_hover_text("VHS Rewind picture search (Shift+Left or ,)")
                        .clicked()
                    {
                        self.cycle_vcr_shuttle(-1.0);
                    }
                    if ui
                        .add_sized([51.0, 24.0], egui::Button::new(RichText::new("PLAY/||").small()))
                        .on_hover_text("Play / Pause (Space)")
                        .clicked()
                    {
                        if self.vcr_shuttle_speed != 0.0 {
                            self.set_vcr_shuttle(0.0);
                        } else if let Some(p) = self.big_mpv_player() {
                            p.toggle_pause();
                        }
                    }
                    if ui
                        .add_sized([51.0, 24.0], egui::Button::new(RichText::new("FF >>").small()))
                        .on_hover_text("VHS Fast-Forward picture search (Shift+Right or .)")
                        .clicked()
                    {
                        self.cycle_vcr_shuttle(1.0);
                    }
                    if ui
                        .add_sized([51.0, 24.0], egui::Button::new(RichText::new("0:00").small()))
                        .on_hover_text("Restart from beginning / Retry stream (R)")
                        .clicked()
                    {
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                self.pip_player.as_ref()
            } else {
                self.player.as_ref()
            };
            if let Some(p) = big_p {
                            p.seek_abs(0.0);
                            self.osd.show_action("RESTART 0:00");
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("PREV (P)").small()))
                        .on_hover_text("Previous episode (P)")
                        .clicked()
                    {
                        self.step_episode(-1);
                    }
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("NEXT (N)").small()))
                        .on_hover_text("Next episode (N)")
                        .clicked()
                    {
                        self.step_episode(1);
                    }
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("SEEN (W)").small()))
                        .on_hover_text("Toggle watched status (W)")
                        .clicked()
                    {
                        if self.big_watch().is_some() {
                            self.toggle_current_watched();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([108.0, 22.0], egui::Button::new(RichText::new("AUDIO (A)").small()))
                        .on_hover_text("Cycle audio track / language (A)")
                        .clicked()
                    {
                        self.cycle_audio_track();
                    }
                    if ui
                        .add_sized([108.0, 22.0], egui::Button::new(RichText::new("CC / SUB (S)").small()))
                        .on_hover_text("Cycle subtitle / closed-caption track (S or C)")
                        .clicked()
                    {
                        self.cycle_sub_track();
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([51.0, 22.0], egui::Button::new(RichText::new("LAST").small()))
                        .on_hover_text("Jump to previous channel (L / Backspace / Alt+L)")
                        .clicked()
                    {
                        self.jump_last_channel();
                    }
                    if ui
                        .add_sized(
                            [51.0, 22.0],
                            egui::Button::new(RichText::new("PIP").small()).selected(self.pip_player.is_some()),
                        )
                        .on_hover_text("Toggle Picture-in-Picture — or send Guide channel to PiP (V / Alt+V)")
                        .clicked()
                    {
                        self.toggle_pip();
                    }
                    if ui
                        .add_sized([51.0, 22.0], egui::Button::new(RichText::new("SWAP").small()))
                        .on_hover_text("Swap Main & PiP screens + audio focus (X / Alt+X)")
                        .clicked()
                    {
                        self.swap_pip();
                    }
                    if ui
                        .add_sized([51.0, 22.0], egui::Button::new(RichText::new("POS").small()))
                        .on_hover_text("Cycle PiP corner & size (4 small, then 4 large) (B / Alt+B; Shift+B / Alt+Shift+B for size)")
                        .clicked()
                    {
                        self.cycle_pip_corner();
                    }
                });

                ui.add_space(3.0);
                ui.separator();

                // CRT & Display Shortcuts strip (2 clean rows, flush to 222px)
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("4:3 Crop").small()).selected(self.crop))
                        .on_hover_text("Crop widescreen video to fill 4:3 (Shift+Z)")
                        .clicked()
                    {
                        self.toggle_crop();
                    }
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("1:1").small()))
                        .on_hover_text("1:1 pixel-perfect phosphors (Ctrl+1)")
                        .clicked()
                    {
                        self.pixel_perfect_req = true;
                    }
                    if ui
                        .add_sized([70.0, 22.0], egui::Button::new(RichText::new("Degauss").small()))
                        .on_hover_text("Fire the CRT degaussing coil")
                        .clicked()
                    {
                        self.sim.degauss();
                        if self.s.magnetization > 0.0 {
                            self.degauss_mag_start = Some(self.s.magnetization);
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let fs_w = if self.s.chaos { 108.0 } else { 222.0 };
                    if ui
                        .add_sized([fs_w, 22.0], egui::Button::new(RichText::new("Fullscreen (F11)").small()))
                        .on_hover_text("Toggle fullscreen (F11)")
                        .clicked()
                    {
                        self.set_fullscreen(!self.fullscreen);
                    }
                    if self.s.chaos
                        && ui
                            .add_sized([108.0, 22.0], egui::Button::new(RichText::new("Whack (K)").small()))
                            .on_hover_text("Slap the cabinet back into sync (K)")
                            .clicked()
                    {
                        self.sim.whack();
                    }
                });

                ui.add_space(3.0);
                ui.label(
                    RichText::new("Gamepad: Home or Select+Start = Guide/Game List · D-Pad = Move · A = Tune · B = Back · X = List/Seen · Y = Fav · LB/RB = Page.")
                        .weak()
                        .small(),
                );
                ui.label(
                    RichText::new("Drop any video, image, or ROM onto the TV · Scroll to zoom · Double-click to reset.")
                        .weak()
                        .small(),
                );
            });
        self.remote_rect = win_resp.map(|r| r.response.rect);
        self.remote_open = open;
    }

    fn phone_remote_snapshot(&self) -> crate::phone_remote::PhoneRemoteSnapshot {
        let channel_label = if !self.sim.power_on {
            "STANDBY".to_string()
        } else if self.guide.active {
            "CH 01 · PREVUE GUIDE".to_string()
        } else if let Some(w) = self.big_watch() {
            if w.title.is_empty() {
                format!("CH {:02} · {}", w.channel_number, w.callsign)
            } else {
                format!("CH {:02} · {}", w.channel_number, w.title)
            }
        } else if let Some(cur) = self.current_channel {
            format!("CH {:02}", cur)
        } else {
            "ViCTR CRT".to_string()
        };
        crate::phone_remote::PhoneRemoteSnapshot {
            theme: self.app_cfg.remote_theme,
            channel_label,
            power_on: self.sim.power_on,
            muted: self.muted,
            guide_active: self.guide.active,
            pip_active: self.pip_player.is_some(),
            crop_43: self.crop,
            chaos: self.s.chaos,
            vcr_shuttle_speed: self.vcr_shuttle_speed,
        }
    }

    fn poll_phone_remote(&mut self, ctx: &egui::Context) {
        if self.phone_qr_open && self.phone_remote.is_none() && self.phone_remote_err.is_empty() {
            let snap = self.phone_remote_snapshot();
            match crate::phone_remote::PhoneRemoteServer::start(ctx.clone(), snap) {
                Ok(srv) => {
                    self.phone_remote = Some(srv);
                    self.phone_remote_err.clear();
                }
                Err(e) => {
                    self.phone_remote_err = e;
                }
            }
        }
        let actions = if let Some(srv) = &self.phone_remote {
            srv.update_snapshot(self.phone_remote_snapshot());
            srv.drain_actions()
        } else {
            return;
        };
        for act in actions {
            self.handle_remote_action(act);
        }
    }

    fn show_phone_qr_window(&mut self, ctx: &egui::Context) {
        if !self.phone_qr_open {
            self.phone_qr_rect = None;
            return;
        }
        let mut open = self.phone_qr_open;
        let mut stop_now = false;
        let mut retry_now = false;
        let win_resp = egui::Window::new("Phone Remote (LAN)")
            .id(egui::Id::unique("victr_phone_qr_win"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(276.0);
                ui.vertical_centered(|ui| {
                    if let Some(srv) = &self.phone_remote {
                        ui.label(RichText::new("Scan with your phone's camera").strong());
                        ui.label(
                            RichText::new("Phone must be on the same Wi-Fi / LAN as this computer.")
                                .weak()
                                .small(),
                        );
                        ui.add_space(8.0);
                        crate::phone_remote::paint_qr_widget(ui, &srv.qr, 212.0);
                        ui.add_space(8.0);

                        ui.label(RichText::new(&srv.url).monospace().small().color(Color32::from_rgb(168, 224, 192)));
                        ui.add_space(4.0);

                        let (status_txt, status_col) = if srv.recent_client_connected() {
                            (
                                format!("● Connected · {} commands received", srv.total_commands()),
                                Color32::from_rgb(122, 236, 156),
                            )
                        } else if srv.lan_ip == "127.0.0.1" {
                            (
                                "⚠ No LAN IP detected — check Wi-Fi/Ethernet".to_string(),
                                Color32::from_rgb(246, 182, 104),
                            )
                        } else {
                            (
                                format!("● Listening on {}:{}", srv.lan_ip, srv.port),
                                Color32::from_rgb(176, 196, 224),
                            )
                        };
                        ui.label(RichText::new(status_txt).small().color(status_col));
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            if ui.button("Copy URL").clicked() {
                                ctx.copy_text(srv.url.clone());
                                self.status_toast = Some((
                                    "Copied Phone Remote URL".to_string(),
                                    std::time::Instant::now(),
                                ));
                            }
                            if ui
                                .button("Stop Server")
                                .on_hover_text("Shut down the local LAN web remote server")
                                .clicked()
                            {
                                stop_now = true;
                            }
                        });
                    } else if !self.phone_remote_err.is_empty() {
                        ui.label(
                            RichText::new(&self.phone_remote_err)
                                .color(Color32::from_rgb(246, 138, 108)),
                        );
                        ui.add_space(6.0);
                        if ui.button("Retry").clicked() {
                            retry_now = true;
                        }
                    } else {
                        ui.label("Starting local LAN remote server…");
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                if ui
                    .checkbox(&mut self.app_cfg.phone_remote_autostart, "Auto-start Phone Remote on launch")
                    .changed()
                {
                    let _ = settings::save_app_config(&self.app_cfg);
                }
                ui.label(
                    RichText::new("Tip: you can close this QR window — the server keeps running until you click Stop Server or quit ViCTR.")
                        .weak()
                        .small(),
                );
            });

        if stop_now {
            self.phone_remote = None;
            self.phone_remote_err.clear();
            open = false;
        } else if retry_now {
            self.phone_remote_err.clear();
        }
        self.phone_qr_rect = win_resp.map(|r| r.response.rect);
        self.phone_qr_open = open;
    }
}

/// Paints a procedural 1970s faux walnut woodgrain finish inside `rect`.
fn paint_wood_panel(painter: &egui::Painter, rect: egui::Rect, horizontal: bool) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    painter.rect_filled(rect, 0.0, Color32::from_rgb(64, 38, 21));
    let step = 2.0f32;
    if horizontal {
        let mut y = rect.top();
        while y < rect.bottom() {
            let h = step.min(rect.bottom() - y);
            let t = y - rect.top();
            let g = 0.5
                + 0.30 * (t * 0.27 + (t * 0.07).sin() * 1.4).sin()
                + 0.14 * (t * 0.71).cos()
                + 0.06 * (t * 1.53).sin();
            let v = (y - rect.top()) / rect.height().max(1.0);
            let sheen = 1.08 - 0.24 * v;
            let r = ((44.0 + 50.0 * g) * sheen).clamp(0.0, 255.0) as u8;
            let gr = ((24.0 + 30.0 * g) * sheen).clamp(0.0, 255.0) as u8;
            let b = ((12.0 + 16.0 * g) * sheen).clamp(0.0, 255.0) as u8;
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(rect.left(), y), egui::vec2(rect.width(), h)),
                0.0,
                Color32::from_rgb(r, gr, b),
            );
            y += step;
        }
    } else {
        let mut x = rect.left();
        while x < rect.right() {
            let w = step.min(rect.right() - x);
            let t = x - rect.left();
            let g = 0.5
                + 0.32 * (t * 0.31 + (t * 0.09).sin() * 1.3).sin()
                + 0.12 * (t * 0.79).cos()
                + 0.06 * (t * 1.61).sin();
            let r = (42.0 + 48.0 * g).clamp(0.0, 255.0) as u8;
            let gr = (23.0 + 29.0 * g).clamp(0.0, 255.0) as u8;
            let b = (11.0 + 15.0 * g).clamp(0.0, 255.0) as u8;
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, rect.height())),
                0.0,
                Color32::from_rgb(r, gr, b),
            );
            x += step;
        }
    }
    // Lacquer top highlight and recessed bottom edge
    painter.line_segment(
        [rect.left_top() + egui::vec2(0.0, 0.5), rect.right_top() + egui::vec2(0.0, 0.5)],
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(245, 200, 145, 38)),
    );
    painter.line_segment(
        [rect.left_bottom() - egui::vec2(0.0, 0.5), rect.right_bottom() - egui::vec2(0.0, 0.5)],
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 140)),
    );
}

/// Paints a brushed dark gunmetal / anodized aluminum receiver faceplate inside `rect`.
fn paint_brushed_metal(painter: &egui::Painter, rect: egui::Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    painter.rect_filled(rect, 2.0, Color32::from_rgb(38, 36, 33));
    let bands = 10usize;
    let bh = rect.height() / bands as f32;
    for i in 0..bands {
        let t = i as f32 / (bands - 1).max(1) as f32;
        // Subtle metallic satin reflection across the faceplate height
        let luma = 47.0 - 15.0 * t + 5.0 * (t * std::f32::consts::PI * 2.0).sin();
        let col = Color32::from_rgb(luma as u8, (luma * 0.96) as u8, (luma * 0.90) as u8);
        let y0 = rect.top() + i as f32 * bh;
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(rect.left(), y0), egui::vec2(rect.width(), bh + 0.5)),
            0.0,
            col,
        );
    }
    // Fine horizontal hairline brush striations
    let mut y = rect.top() + 1.0;
    let mut idx = 0u32;
    while y < rect.bottom() - 1.0 {
        let col = if idx % 3 == 0 {
            Color32::from_rgba_unmultiplied(255, 246, 228, 7)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 12)
        };
        painter.line_segment([egui::pos2(rect.left() + 1.0, y), egui::pos2(rect.right() - 1.0, y)], egui::Stroke::new(1.0, col));
        y += 2.0;
        idx += 1;
    }
    // Top specular metal bevel and bottom shadow
    painter.line_segment(
        [rect.left_top() + egui::vec2(1.0, 1.0), rect.right_top() + egui::vec2(-1.0, 1.0)],
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 245, 224, 34)),
    );
    painter.line_segment(
        [rect.left_bottom() + egui::vec2(1.0, -1.0), rect.right_bottom() + egui::vec2(-1.0, -1.0)],
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 120)),
    );
}

/// Paints a small vintage slotted brushed-steel faceplate screw.
fn paint_screw(painter: &egui::Painter, center: egui::Pos2, r: f32) {
    painter.circle_filled(center, r + 0.8, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
    painter.circle_filled(center, r, Color32::from_rgb(112, 106, 96));
    painter.circle_stroke(center, r, egui::Stroke::new(0.7, Color32::from_rgb(168, 158, 140)));
    let d = r * 0.65;
    painter.line_segment(
        [center + egui::vec2(-d, -d * 0.6), center + egui::vec2(d, d * 0.6)],
        egui::Stroke::new(1.0, Color32::from_rgb(28, 26, 24)),
    );
}

/// Draws the retro ViCTR brushed-metal nameplate logo with miniature glowing CRT emblem.
fn draw_victr_logo(ui: &mut egui::Ui) {
    let badge_size = egui::vec2(182.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(badge_size, egui::Sense::hover());
    let p = ui.painter();

    // Recessed brushed-aluminum badge plate
    p.rect_filled(rect, 3.0, Color32::from_rgb(26, 25, 23));
    p.rect_filled(rect.shrink(1.0), 2.0, Color32::from_rgb(34, 32, 29));
    p.rect_stroke(rect, 3.0, egui::Stroke::new(1.1, Color32::from_rgb(168, 152, 122)), egui::StrokeKind::Inside);
    // Tiny mounting rivets
    paint_screw(p, egui::pos2(rect.left() + 5.5, rect.center().y), 1.6);
    paint_screw(p, egui::pos2(rect.right() - 5.5, rect.center().y), 1.6);

    // Miniature glowing retro CRT emblem
    let tv_rect = egui::Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.top() + 4.5), egui::vec2(22.0, 17.0));
    p.rect_filled(tv_rect, 3.5, Color32::from_rgb(78, 46, 24));
    p.rect_stroke(tv_rect, 3.5, egui::Stroke::new(0.9, Color32::from_rgb(190, 168, 128)), egui::StrokeKind::Inside);
    let glass = tv_rect.shrink(2.3);
    p.rect_filled(glass, 2.5, Color32::from_rgb(14, 24, 22));
    // Glowing RGB / amber scanlines inside the mini tube
    for (idx, col) in [
        Color32::from_rgb(245, 110, 75),
        Color32::from_rgb(110, 235, 150),
        Color32::from_rgb(85, 195, 255),
        Color32::from_rgb(248, 186, 86),
    ]
    .iter()
    .enumerate()
    {
        let y = glass.top() + 2.2 + idx as f32 * 2.7;
        p.line_segment(
            [egui::pos2(glass.left() + 1.5, y), egui::pos2(glass.right() - 1.5, y)],
            egui::Stroke::new(1.3, *col),
        );
    }
    // Tiny glass glint
    p.circle_filled(glass.left_top() + egui::vec2(3.0, 2.5), 1.1, Color32::from_rgba_unmultiplied(255, 255, 255, 160));

    // "ViCTR" metallic + amber-gold retro logotype
    let vi_pos = egui::pos2(tv_rect.right() + 6.0, rect.center().y - 0.5);
    let vi_galley = p.layout_no_wrap("Vi".into(), egui::FontId::proportional(15.5), Color32::from_rgb(232, 224, 206));
    let vi_w = vi_galley.size().x;
    p.galley(egui::pos2(vi_pos.x, rect.center().y - vi_galley.size().y * 0.5 - 1.0), vi_galley, Color32::WHITE);

    let ctr_galley = p.layout_no_wrap("CTR".into(), egui::FontId::proportional(15.5), Color32::from_rgb(246, 178, 74));
    let ctr_w = ctr_galley.size().x;
    p.galley(egui::pos2(vi_pos.x + vi_w - 0.5, rect.center().y - ctr_galley.size().y * 0.5 - 1.0), ctr_galley, Color32::WHITE);

    // Warm copper accent rule beneath logotype
    let rule_y = rect.bottom() - 4.0;
    p.line_segment(
        [egui::pos2(vi_pos.x, rule_y), egui::pos2(vi_pos.x + vi_w + ctr_w, rule_y)],
        egui::Stroke::new(1.2, Color32::from_rgb(212, 128, 48)),
    );

    // Vertical divider + stacked "VIRTUAL CRT / TV RECEIVER" engraved caption
    let div_x = vi_pos.x + vi_w + ctr_w + 6.0;
    p.line_segment(
        [egui::pos2(div_x, rect.top() + 5.0), egui::pos2(div_x, rect.bottom() - 5.0)],
        egui::Stroke::new(0.9, Color32::from_rgb(104, 96, 84)),
    );
    p.text(
        egui::pos2(div_x + 5.0, rect.top() + 8.5),
        egui::Align2::LEFT_CENTER,
        "VIRTUAL CRT",
        egui::FontId::monospace(7.5),
        Color32::from_rgb(188, 176, 152),
    );
    p.text(
        egui::pos2(div_x + 5.0, rect.bottom() - 8.5),
        egui::Align2::LEFT_CENTER,
        "TV RECEIVER",
        egui::FontId::monospace(7.5),
        Color32::from_rgb(154, 144, 126),
    );

    resp.on_hover_text("ViCTR — Virtual CRT Television Receiver");
}

fn sl(ui: &mut egui::Ui, v: &mut f32, r: std::ops::RangeInclusive<f32>, label: &str, tip: &str) -> egui::Response {
    let resp = ui.add(Slider::new(v, r).text(label));
    if tip.is_empty() { resp } else { resp.on_hover_text(tip) }
}

fn lamp(ui: &mut egui::Ui, on: bool, label: &str, tip: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    // Recessed chrome LED bezel
    p.circle_filled(c, 5.5, Color32::from_rgb(96, 90, 80));
    p.circle_filled(c, 4.4, Color32::from_rgb(18, 16, 15));
    let (core, halo) = if on {
        (Color32::from_rgb(76, 236, 124), Color32::from_rgba_unmultiplied(76, 236, 124, 58))
    } else {
        (Color32::from_rgb(228, 66, 48), Color32::from_rgba_unmultiplied(228, 66, 48, 48))
    };
    p.circle_filled(c, 6.2, halo);
    p.circle_filled(c, 3.6, core);
    // Tiny jeweled glass highlight
    p.circle_filled(c + egui::vec2(-1.1, -1.1), 1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 195));
    ui.label(RichText::new(label).small().color(Color32::from_rgb(218, 208, 188))).on_hover_text(tip);
}

impl CrtApp {
    pub fn run_ui(&mut self, ui: &mut egui::Ui) -> FrameOutput {
        let ctx = ui.ctx().clone();
        let now = std::time::Instant::now();
        let real_dt = (now - self.last_instant).as_secs_f32();
        self.last_instant = now;
        if real_dt > 0.0 {
            self.fps = self.fps * 0.95 + (1.0 / real_dt).min(1000.0) * 0.05;
        }
        self.ambient_sensor.set_enabled(self.app_cfg.auto_room_light);
        if let Some(next_amb) = self.ambient_sensor.poll_ambient(
            real_dt,
            self.app_cfg.room_light_sensitivity,
            self.s.ambient,
        ) {
            self.s.ambient = next_amb;
        }

        // dropped pictures, ROM cartridges, or videos
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            let path = f.path().to_path_buf();
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if retro::is_rom_file(&path) && !path.as_os_str().is_empty() {
                self.launch_rom_on_console_channel(&path.to_string_lossy(), None);
                continue;
            }
            if !["png", "jpg", "jpeg", "bmp", "gif"].contains(&ext.as_str()) && !path.as_os_str().is_empty() {
                // anything that isn't a picture or ROM goes to mpv
                self.start_video(path.to_string_lossy().to_string());
                continue;
            }
            if let Ok(b) = f.bytes() {
                let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.load_image_bytes(name, &b);
            }
        }

        // videos sent from the person's mpv (Ctrl+T shortcut / second launch)
        let mut focus_cmd = false;
        let requests: Vec<(String, f64)> = self.inbox.as_ref().map(|i| std::mem::take(&mut *i.lock().unwrap())).unwrap_or_default();
        for (src, start) in requests {
            self.start_video_at(src, start);
            focus_cmd = true;
        }

        // Poll background media providers & remote digit-entry commit timer
        let prev_jf_err = self.jellyfin.last_error.clone();
        let prev_px_err = self.plex.last_error.clone();
        let jf_changed = self.jellyfin.poll();
        let px_changed = self.plex.poll();
        let dir_changed = self.folders.poll();
        let m3u_changed = self.m3u.poll();
        let mv_changed = self.music_video.poll();
        if let Some(stinger_p) = self.music_video.last_downloaded_stinger.take() {
            self.music_video_draft.stinger_path = stinger_p;
        }
        let cus_changed = self.custom.poll();
        let (cf_changed, cf_hot) = self.channels_file.poll();
        let oc_changed = self.offline_cache.poll();
        let any_changed = jf_changed || px_changed || dir_changed || m3u_changed || mv_changed || cus_changed || cf_changed || oc_changed;
        if any_changed {
            self.rebuild_lineup();
        }
        if cf_hot {
            self.osd.show_action("CHANNELS.JSON RELOADED");
            if let Some((ct, ov)) = self.active_watch.as_ref().and_then(|w| {
                self.channel_by_number(w.channel_number)
                    .map(|ch| (ch.effective_type().to_string(), ch.profile_override.clone()))
            }) {
                self.apply_channel_profile(&ct, ov.as_deref());
            }
        }
        if !self.jellyfin.last_error.is_empty() && self.jellyfin.last_error != prev_jf_err {
            self.osd.show_action("JELLYFIN SYNC ERR");
        }
        if !self.plex.last_error.is_empty() && self.plex.last_error != prev_px_err {
            self.osd.show_action("PLEX SYNC ERR");
        }
        if any_changed && self.notify_guide_synced && !self.any_source_busy() {
            self.notify_guide_synced = false;
            if self.has_channels() {
                self.osd.show_action("GUIDE SYNCED");
            }
        }
        // Step startup splash screen (RF static -> blue screen -> configured startup destination)
        if self.splash.is_active() {
            let skip_key = !ctx.text_edit_focused()
                && !self.save_preset_open
                && ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
                });
            let ev = if skip_key {
                self.splash.skip();
                SplashEvent::Finished
            } else {
                self.splash.step(real_dt, self.splash_waiting_for_sources())
            };
            match ev {
                SplashEvent::None => {}
                SplashEvent::SnappedToBlue => {
                    self.sim.snap_input();
                    self.reset_trails = true;
                }
                SplashEvent::Finished => {
                    self.reset_trails = true;
                    if self.startup_dest_pending || self.open_guide_on_connect {
                        self.apply_startup_destination();
                    } else {
                        self.sim.switch_channel();
                    }
                }
            }
        } else if self.startup_dest_pending || self.open_guide_on_connect {
            self.apply_startup_destination();
        }
        if let Some(pending) = self.pending_tune_channel {
            let matched = if let Some((ref prov, ref sk)) = self.pending_tune_key {
                self.lineup
                    .iter()
                    .find(|c| c.provider_id == *prov && c.source_key == *sk)
            } else {
                self.channel_by_number(pending)
            };
            if let Some(ch) = matched {
                let target_num = ch.number;
                let empty = Self::is_empty_channel(ch);
                let ready = match &ch.kind {
                    ChannelKind::Series { loaded_episodes: true, .. } => true,
                    ChannelKind::Block { items, pending_loads, .. } => !items.is_empty() || !pending_loads,
                    _ => false,
                };
                if empty {
                    self.pending_tune_channel = None;
                    self.pending_tune_key = None;
                    let surf = self.pending_surf_delta.take();
                    if let Some(d) = surf {
                        self.surf_channel(d);
                    } else {
                        self.osd.show_action(&format!("CH {:02} OFF AIR", target_num));
                    }
                } else if ready {
                    self.pending_tune_channel = None;
                    self.pending_tune_key = None;
                    let surf = self.pending_surf_delta.take();
                    self.tune_channel_inner(target_num, surf);
                }
            } else {
                // Pending channel disappeared from the active lineup (e.g. finished loading with 0 episodes
                // and got auto-hidden): skip smoothly when surfing instead of stalling on NO CH.
                self.pending_tune_channel = None;
                self.pending_tune_key = None;
                let surf = self.pending_surf_delta.take();
                if let Some(d) = surf {
                    self.surf_channel(d);
                } else {
                    self.osd.show_action(&format!("CH {:02} OFF AIR", pending));
                }
            }
        }
        if let Some(ch_num) = self.osd.poll_digit_commit() {
            if self.has_channels() {
                self.tune_channel(ch_num);
            }
        }

        let terminal_running = self
            .terminal_player
            .as_ref()
            .is_some_and(|tp| tp.shared.lock().unwrap().running);
        let modal_open = self.save_preset_open
            || self.welcome_open
            || self.phone_qr_open
            || self.remote_open
            || self.settings_open
            || self.guide.active;
        let terminal_captures_keys = terminal_running && !modal_open && !ctx.text_edit_focused();

        // fullscreen: F11 toggles, Alt+F toggles borderless transparent Floating TV, Esc leaves
        // (when the CRT PTY terminal has focus and no modal is open, Esc/Ctrl+R/Ctrl+Q go straight to Vim/shell!)
        let f11 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11));
        let alt_f = !ctx.text_edit_focused()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::F));
        let alt_s = terminal_captures_keys
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::S));
        if alt_s {
            self.settings_open = !self.settings_open;
        }
        let esc = (modal_open || (!terminal_captures_keys && (self.fullscreen || self.floating_tv)))
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let ctrl_1 = !ctx.text_edit_focused()
            && !terminal_captures_keys
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Num1));
        let ctrl_r = !ctx.text_edit_focused()
            && !terminal_captures_keys
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::R));
        let ctrl_q = (!terminal_captures_keys
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Q)))
            || (terminal_captures_keys
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::Q)));
        if ctrl_q {
            self.begin_quit();
        }
        if ctrl_r {
            self.toggle_recording();
        }

        // Poll live UDP OSC messages & tick active Stage Cue Sheet director
        if self.osc_server.is_some() {
            let msgs = self.osc_server.as_mut().unwrap().drain();
            if !msgs.is_empty() {
                let mut view = crate::director::ViewControl {
                    zoom: self.zoom,
                    pan_x: self.pan[0],
                    pan_y: self.pan[1],
                };
                let mut acts = Vec::new();
                for m in &msgs {
                    if let Some(a) = crate::director::dispatch_live_osc(m, &mut self.s, &mut view) {
                        acts.push(a);
                    }
                }
                self.zoom = view.zoom;
                self.pan = [view.pan_x, view.pan_y];
                for a in acts {
                    self.apply_director_action(a);
                }
            }
        }
        if self.director_playing && self.director.is_some() {
            let mut view = crate::director::ViewControl {
                zoom: self.zoom,
                pan_x: self.pan[0],
                pan_y: self.pan[1],
            };
            let acts = {
                let d = self.director.as_mut().unwrap();
                let next_t = d.time_s + real_dt as f64;
                d.evaluate(next_t, real_dt, &mut self.s, &mut view)
            };
            self.zoom = view.zoom;
            self.pan = [view.pan_x, view.pan_y];
            for a in acts {
                self.apply_director_action(a);
            }
            if self.director.as_ref().is_some_and(|d| d.finished) {
                self.director_playing = false;
            }
        }
        if let Some(ref mut ch) = self.director_chyron {
            ch.elapsed += real_dt;
            if ch.elapsed >= ch.duration {
                self.director_chyron = None;
            }
        }
        if let Some(t0) = self.quitting_since {
            // Exit cleanly once the CRT raster dot-collapse & phosphor fade completes (~1.25 s).
            if t0.elapsed() >= std::time::Duration::from_millis(1250) {
                self.pending_close = true;
            }
        }
        if f11 {
            self.set_fullscreen(!self.fullscreen);
        } else if alt_f {
            self.set_floating_tv(!self.floating_tv);
        } else if esc {
            if self.save_preset_open {
                self.save_preset_open = false;
            } else if self.welcome_open {
                self.dismiss_welcome();
            } else if self.phone_qr_open {
                self.phone_qr_open = false;
            } else if self.remote_open {
                self.remote_open = false;
            } else if self.settings_open {
                self.settings_open = false;
            } else if self.guide.active {
                if self.guide.search_active || !self.guide.search_query.is_empty() {
                    self.guide.clear_search();
                } else if self.guide.picker_channel().is_some() {
                    self.guide.close_picker();
                } else {
                    self.toggle_guide();
                }
            } else if self.floating_tv {
                self.set_floating_tv(false);
            } else {
                self.set_fullscreen(false);
            }
        }
        if ctrl_1 {
            self.pixel_perfect_req = true;
        }

        let pip_is_big = self.pip_is_big();
        let retro_playing = !pip_is_big
            && self.retro_player.as_ref().is_some_and(|rp| rp.shared.lock().unwrap().running);
        let web_playing = !pip_is_big
            && self.web_player.as_ref().is_some_and(|wp| wp.shared.lock().unwrap().running);
        // Only interactive web game channels (PuzzleScript, PICO-8, itch.io, etc.) need to reserve
        // game keys (X/Z/WASD/Arrows/Backspace); passive web TV channels like WeatherStar 4000+
        // keep all single-key TV shortcuts active!
        let web_url_low = self.video_url.to_ascii_lowercase();
        let web_game_playing = web_playing
            && (web_url_low.contains("puzzlescript")
                || web_url_low.contains("lexaloffle.com/bbs")
                || web_url_low.contains("pico-8")
                || web_url_low.contains("pico8")
                || web_url_low.contains("itch.io")
                || web_url_low.contains("dos.zone")
                || web_url_low.contains("js-dos"));
        let game_keys_active = retro_playing || web_game_playing;
        self.poll_ui_gamepad(retro_playing, web_game_playing);
        // Keep the OS display/idle daemon (hypridle, GNOME, KDE, macOS, Windows) awake while
        // watching unpaused media, playing a retro/web game, mirroring capture, or actively
        // using a gamepad (since raw `/dev/input/js*` reads don't reset Wayland idle timers).
        let video_active = self.player.as_ref().is_some_and(|p| {
            let sh = p.shared.lock().unwrap();
            sh.running && !sh.paused && !sh.ended
        }) || self.pip_player.as_ref().is_some_and(|p| {
            let sh = p.shared.lock().unwrap();
            sh.running && !sh.paused && !sh.ended
        });
        let retro_active = self.retro_player.as_ref().is_some_and(|rp| {
            let sh = rp.shared.lock().unwrap();
            sh.running && !sh.paused
        });
        let capture_active = self
            .capture_player
            .as_ref()
            .is_some_and(|cp| cp.shared.lock().unwrap().running)
            || terminal_running;
        let recent_gamepad = self
            .last_gamepad_activity
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(90));
        let want_inhibit = self.screenshot.is_none()
            && !self.headless
            && self.sim.power_on
            && (video_active || retro_active || web_playing || capture_active || recent_gamepad);
        if let Some(new_tag) = self.updater.poll() {
            self.status_toast = Some((
                format!("ViCTR {new_tag} available — open Settings -> About to update"),
                std::time::Instant::now(),
            ));
        }
        if let Some(res) = self.mpv_bootstrap.poll() {
            match res {
                Ok(detail) => {
                    if let Some(a) = self.audio.as_mut() {
                        a.restart_if_unavailable();
                    }
                    self.sys_check = crate::sys_check::SystemCheck::run(self.retro.cores.len());
                    self.sys_check_msg = detail;
                    self.status_toast = Some((
                        "Video engine (libmpv) installed — ready to play!".into(),
                        std::time::Instant::now(),
                    ));
                    if let Some((src, start)) = self.pending_video_retry.take() {
                        self.start_video_at(src, start);
                    }
                }
                Err(err) => {
                    self.sys_check_msg = err;
                }
            }
        }
        if self.mpv_bootstrap.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        } else if self.updater.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        self.idle_inhibitor.set_active(want_inhibit);
        if let Some(rp) = &self.retro_player {
            if retro_playing && !self.guide.active && !ctx.text_edit_focused() && !self.save_preset_open {
                let mask = ctx.input(|i| {
                    // Never leak Alt/Ctrl/Cmd TV shortcuts (e.g. Alt+X PiP swap, Alt+V PiP,
                    // Alt+A audio, Ctrl+R record) into the console controller buttons!
                    if i.modifiers.alt || i.modifiers.ctrl || i.modifiers.command {
                        return 0;
                    }
                    let mut m: u32 = 0;
                    if i.key_down(egui::Key::ArrowUp) { m |= retro::BTN_UP; }
                    if i.key_down(egui::Key::ArrowDown) { m |= retro::BTN_DOWN; }
                    if i.key_down(egui::Key::ArrowLeft) { m |= retro::BTN_LEFT; }
                    if i.key_down(egui::Key::ArrowRight) { m |= retro::BTN_RIGHT; }
                    if i.key_down(egui::Key::Z) { m |= retro::BTN_B; }
                    if i.key_down(egui::Key::X) { m |= retro::BTN_A; }
                    if i.key_down(egui::Key::A) { m |= retro::BTN_Y; }
                    if i.key_down(egui::Key::S) { m |= retro::BTN_X; }
                    if i.key_down(egui::Key::Q) { m |= retro::BTN_L; }
                    if i.key_down(egui::Key::W) { m |= retro::BTN_R; }
                    if i.key_down(egui::Key::OpenBracket) { m |= retro::BTN_L2; }
                    if i.key_down(egui::Key::CloseBracket) { m |= retro::BTN_R2; }
                    if i.key_down(egui::Key::Enter) { m |= retro::BTN_START; }
                    if i.key_down(egui::Key::Backspace) || i.key_down(egui::Key::Tab) { m |= retro::BTN_SELECT; }
                    m
                });
                rp.key_mask.store(mask, std::sync::atomic::Ordering::Relaxed);
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
                    rp.reset();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
                    rp.save_state();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F3)) {
                    rp.frame_step();
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F3)) {
                    rp.toggle_pause();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F4)) {
                    rp.load_state();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F6)) {
                    rp.change_slot(-1);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F7)) {
                    rp.change_slot(1);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F8)) {
                    rp.tilt_cart();
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F8)) {
                    rp.pull_cart_toggle();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F9)) {
                    rp.power_toggle();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F10)) {
                    rp.toggle_fast_forward();
                }
            } else {
                rp.key_mask.store(0, std::sync::atomic::Ordering::Relaxed);
            }
        }
        // Forward keyboard directly into the active CRT PTY terminal (shell, vim, CLI games, etc.)
        let mut remote_consumed = false;
        if terminal_captures_keys {
            if let Some(tp) = &self.terminal_player {
                let app_cur = tp.app_cursor_keys();
                let mut to_send: Vec<u8> = Vec::new();
                ctx.input(|i| {
                    for ev in &i.events {
                        match ev {
                            egui::Event::Text(text) => {
                                if !i.modifiers.alt && !i.modifiers.ctrl {
                                    for ch in text.chars() {
                                        if !ch.is_control() {
                                            let mut buf = [0u8; 4];
                                            to_send.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                        }
                                    }
                                }
                            }
                            egui::Event::Key { key, pressed: true, modifiers, .. } => {
                                if !modifiers.alt && *key != egui::Key::F11 {
                                    if let Some(bytes) = crate::terminal::egui_key_to_pty_bytes(*key, *modifiers, app_cur) {
                                        to_send.extend_from_slice(&bytes);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                });
                if !to_send.is_empty() {
                    tp.write_bytes(&to_send);
                }
            }
            // Allow Alt+G to open Cable Guide even while terminal is active; block plain TV keys.
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::G)) {
                self.toggle_guide();
            }
            remote_consumed = true;
        }
        // TV remote & 90s Cable Guide keyboard controls (only suppressed while typing in a TextEdit or CRT terminal)
        if !remote_consumed
            && (!terminal_running || self.guide.active)
            && !ctx.text_edit_focused()
            && !self.save_preset_open
        {
            // Live `/` search typing inside the 90s Cable Guide (Grid or Episode/Game Picker)
            if self.guide.active && self.guide.search_active {
                remote_consumed = true;
                let typed: Vec<char> = ctx.input(|i| {
                    i.events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::Text(t) => Some(t.chars().collect::<Vec<_>>()),
                            _ => None,
                        })
                        .flatten()
                        .filter(|c| !c.is_control())
                        .collect()
                });
                for c in typed {
                    self.guide.push_search_char(c);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
                    self.guide.pop_search_char();
                }
                if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                    let items = self.guide_picker_items(pch_num);
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        self.guide.picker_move(-1, items.len());
                    }
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                        self.guide.picker_move(1, items.len());
                    }
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                        self.guide.search_active = false;
                        if let Some(item) = items.get(sel_idx).cloned() {
                            self.tune_specific(pch_num, item, false);
                        }
                    }
                } else {
                    let vis_len = self.guide_visible_channels().len();
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        self.guide.move_selection(-1, vis_len);
                    }
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                        self.guide.move_selection(1, vis_len);
                    }
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                        self.guide.search_active = false;
                        let target_ch = self
                            .guide_visible_channels()
                            .get(self.guide.selected_idx)
                            .map(|c| c.number);
                        if let Some(n) = target_ch {
                            if n == 1 {
                                self.toggle_guide();
                            } else {
                                self.tune_channel(n);
                            }
                        }
                    }
                }
            } else {
            // Check `?` (clickable TV Remote / shortcuts), `/` (search in Guide), and `*` (favorite toggle)
            let typed_qmark = !retro_playing
                && ctx.input_mut(|i| {
                    let mut hit = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Slash)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::Questionmark);
                    if !hit {
                        hit = i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?"));
                    }
                    hit
                });
            if typed_qmark {
                self.remote_open = !self.remote_open;
                remote_consumed = true;
            }
            let typed_slash = !typed_qmark
                && self.guide.active
                && ctx.input_mut(|i| {
                    let mut hit = i.consume_key(egui::Modifiers::NONE, egui::Key::Slash);
                    if !hit {
                        hit = i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "/"));
                    }
                    hit
                });
            if typed_slash {
                self.guide.start_search();
                remote_consumed = true;
            }
            let typed_star = !typed_qmark
                && !typed_slash
                && ctx.input_mut(|i| {
                    let mut hit = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Num8);
                    if !hit {
                        hit = i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "*"));
                    }
                    hit
                });
            if typed_star {
                remote_consumed = true;
                self.toggle_current_favorite();
            }

            // Volume (- / + / Alt+- / Alt+=) and Mute (M / Alt+M) always work like a real TV remote
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Minus)
                    || i.consume_key(egui::Modifiers::ALT, egui::Key::Minus)
            }) {
                self.adjust_volume(-0.05);
                remote_consumed = true;
            }
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Equals)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::Plus)
                    || i.consume_key(egui::Modifiers::SHIFT, egui::Key::Equals)
                    || i.consume_key(egui::Modifiers::ALT, egui::Key::Equals)
                    || i.consume_key(egui::Modifiers::ALT, egui::Key::Plus)
                    || i.consume_key(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::Equals)
            }) {
                self.adjust_volume(0.05);
                remote_consumed = true;
            }
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::M)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::M)
            }) {
                self.toggle_mute();
                remote_consumed = true;
            }
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::Z)
                    || (!game_keys_active && i.consume_key(egui::Modifiers::SHIFT, egui::Key::Z))
            }) {
                self.toggle_crop();
                remote_consumed = true;
            }
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::D)
                    || (!game_keys_active && !self.guide.active && i.consume_key(egui::Modifiers::NONE, egui::Key::D))
            }) {
                self.sim.degauss();
                if self.s.magnetization > 0.001 {
                    self.degauss_mag_start = Some(self.s.magnetization);
                }
                self.osd.show_action("DEGAUSS");
                remote_consumed = true;
            }
            if !self.guide.active
                && ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::A)
                        || (!game_keys_active && i.consume_key(egui::Modifiers::NONE, egui::Key::A))
                })
            {
                self.cycle_audio_track();
                remote_consumed = true;
            }
            if !self.guide.active
                && ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::S)
                        || i.consume_key(egui::Modifiers::ALT, egui::Key::C)
                        || (!game_keys_active
                            && (i.consume_key(egui::Modifiers::NONE, egui::Key::S)
                                || i.consume_key(egui::Modifiers::NONE, egui::Key::C)))
                })
            {
                self.cycle_sub_track();
                remote_consumed = true;
            }
            // Last Channel (L / Backspace, or Alt+L while gaming — L works directly on web games too!)
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::L)
                    || (!retro_playing
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::NONE, egui::Key::L))
                    || (!game_keys_active
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace))
            }) {
                self.jump_last_channel();
                remote_consumed = true;
            }
            // Picture-in-Picture (V in TV, Guide, or web games; Alt+V anywhere)
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::V)
                    || (!retro_playing && i.consume_key(egui::Modifiers::NONE, egui::Key::V))
            }) {
                self.toggle_pip();
                remote_consumed = true;
            }
            // PiP Audio Mix quick-cycle (Shift+X / Alt+Shift+X) & PiP Swap (X in TV/Weather, Alt+X in games)
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::X)
                    || (!retro_playing
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::SHIFT, egui::Key::X))
            }) {
                self.cycle_pip_audio_mix();
                remote_consumed = true;
            } else if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::X)
                    || (!game_keys_active
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::NONE, egui::Key::X))
            }) {
                self.swap_pip();
                remote_consumed = true;
            }
            // PiP Corner+Size Cycle (B / Alt+B) & Size Toggle (Shift+B / Alt+Shift+B)
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::B)
                    || (!retro_playing
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::SHIFT, egui::Key::B))
            }) {
                self.toggle_pip_size();
                remote_consumed = true;
            } else if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::B)
                    || (!retro_playing
                        && !self.guide.active
                        && i.consume_key(egui::Modifiers::NONE, egui::Key::B))
            }) {
                self.cycle_pip_corner();
                remote_consumed = true;
            }
            if self.s.chaos
                && ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::K)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::K)
                })
            {
                self.sim.whack();
                remote_consumed = true;
            }

            if self.has_channels() {
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::G)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::G)
                }) {
                    self.toggle_guide();
                    remote_consumed = true;
                }
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp)
                        || i.consume_key(egui::Modifiers::ALT, egui::Key::PageUp)
                        || i.consume_key(egui::Modifiers::ALT, egui::Key::CloseBracket)
                        || (!retro_playing && i.consume_key(egui::Modifiers::NONE, egui::Key::CloseBracket))
                }) {
                    self.surf_channel(1);
                    remote_consumed = true;
                }
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown)
                        || i.consume_key(egui::Modifiers::ALT, egui::Key::PageDown)
                        || i.consume_key(egui::Modifiers::ALT, egui::Key::OpenBracket)
                        || (!retro_playing && i.consume_key(egui::Modifiers::NONE, egui::Key::OpenBracket))
                }) {
                    self.surf_channel(-1);
                    remote_consumed = true;
                }
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::I)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::I)
                }) {
                    self.show_info_osd();
                    remote_consumed = true;
                }
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::E)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::E)
                }) {
                    remote_consumed = true;
                    if self.guide.active {
                        if self.guide.picker_channel().is_some() {
                            self.guide.close_picker();
                        } else {
                            let sel_ch = self
                                .guide_visible_channels()
                                .get(self.guide.selected_idx)
                                .map(|c| c.number);
                            if let Some(n) = sel_ch.filter(|&n| n > 1) {
                                self.open_episode_picker(n);
                            }
                        }
                    } else if let Some(cur) = self.big_channel_number().filter(|&n| n > 1) {
                        self.open_episode_picker(cur);
                    }
                }
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::W)
                        || ((!game_keys_active || self.guide.active)
                            && i.consume_key(egui::Modifiers::NONE, egui::Key::W))
                }) {
                    remote_consumed = true;
                    if let (true, Some((ch_num, idx))) = (self.guide.active, self.guide.picker_selected()) {
                        if let Some((iid, played)) = self
                            .guide_picker_items(ch_num)
                            .get(idx)
                            .map(|m| (m.id.clone(), !m.played))
                        {
                            self.set_channel_item_played(ch_num, &iid, played);
                            self.osd.show_action(if played { "MARKED WATCHED" } else { "MARKED UNWATCHED" });
                        }
                    } else if self.big_watch().is_some() {
                        self.toggle_current_watched();
                    }
                }
                if !self.guide.active
                    && ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::ALT, egui::Key::N)
                            || i.consume_key(egui::Modifiers::NONE, egui::Key::N)
                    })
                {
                    self.step_episode(1);
                    remote_consumed = true;
                }
                if !self.guide.active
                    && ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::ALT, egui::Key::P)
                            || i.consume_key(egui::Modifiers::NONE, egui::Key::P)
                    })
                {
                    self.step_episode(-1);
                    remote_consumed = true;
                }
                // Ban & remove current song (Shift+Delete) or highlighted song in Guide Video Picker (Delete)
                if self.guide.active {
                    if let Some((ch_num, idx)) = self.guide.picker_selected() {
                        if ctx.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                                || i.consume_key(egui::Modifiers::SHIFT, egui::Key::Delete)
                        }) {
                            let mv_target = self.channel_by_number(ch_num).and_then(|ch| {
                                (ch.provider_id == "music_video").then(|| ch.source_key.clone())
                            });
                            if let (Some(sk), Some(item)) =
                                (mv_target, self.guide_picker_items(ch_num).get(idx).cloned())
                            {
                                if self.music_video.remove_and_ban_track(&sk, &item.id).is_ok() {
                                    self.rebuild_lineup();
                                    let new_len = self.guide_picker_items(ch_num).len();
                                    self.guide.open_picker(ch_num, idx.min(new_len.saturating_sub(1)), new_len);
                                    self.osd.show_action("SONG REMOVED");
                                    remote_consumed = true;
                                }
                            }
                        }
                    }
                } else if !game_keys_active
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Delete))
                {
                    self.ban_current_music_video();
                    remote_consumed = true;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
                    self.refresh_all_sources();
                    remote_consumed = true;
                }
                let teletext_showing = self.teletext_status().is_some();
                if ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::ALT, egui::Key::R)
                        || ((!web_playing || self.guide.active || teletext_showing)
                            && i.consume_key(egui::Modifiers::NONE, egui::Key::R))
                }) {
                    if self.guide.active && self.guide.picker_selected().is_none() {
                        self.refresh_all_sources();
                        remote_consumed = true;
                    } else if let (true, Some((ch_num, idx))) = (self.guide.active, self.guide.picker_selected()) {
                        if let Some(item) = self.guide_picker_items(ch_num).get(idx).cloned() {
                            self.tune_specific(ch_num, item, true);
                            self.osd.show_action("RESTART 0:00");
                            remote_consumed = true;
                        }
                    } else if teletext_showing {
                        if !self.video_url.is_empty() {
                            let url = self.video_url.clone();
                            let start = self.last_tune_start_secs;
                            self.sim.switch_channel();
                            self.start_video_at(url, start);
                        } else if let Some(ch) = self.current_channel {
                            self.tune_channel(ch);
                        }
                        self.osd.show_action("RE-TUNING...");
                        remote_consumed = true;
                    } else if let Some(p) = &self.player {
                        p.seek_abs(0.0);
                        self.osd.show_action("RESTART 0:00");
                        remote_consumed = true;
                    }
                }
                // Direct 0-9 channel number entry
                let digit_keys = [
                    (egui::Key::Num0, '0'),
                    (egui::Key::Num1, '1'),
                    (egui::Key::Num2, '2'),
                    (egui::Key::Num3, '3'),
                    (egui::Key::Num4, '4'),
                    (egui::Key::Num5, '5'),
                    (egui::Key::Num6, '6'),
                    (egui::Key::Num7, '7'),
                    (egui::Key::Num8, '8'),
                    (egui::Key::Num9, '9'),
                ];
                for (k, ch) in digit_keys {
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k)) {
                        remote_consumed = true;
                        if let Some(ch_num) = self.osd.push_digit(ch) {
                            self.tune_channel(ch_num);
                        }
                    }
                }
                if self.guide.active {
                    if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                        let items = self.guide_picker_items(pch_num);
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
                            if !self.guide.search_query.is_empty() {
                                self.guide.clear_search();
                            } else {
                                self.guide.close_picker();
                            }
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                            self.guide.picker_move(-1, items.len());
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                            self.guide.picker_move(1, items.len());
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                            self.guide.picker_jump_season(-1, &items);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                            self.guide.picker_jump_season(1, &items);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::D)) {
                            remote_consumed = true;
                            if let Some(ch) = self.channel_by_number(pch_num).cloned() {
                                let ch_name = ch.name.clone();
                                let ch_prov = ch.provider_id.clone();
                                let is_cacheable = matches!(ch_prov.as_str(), "jellyfin" | "plex")
                                    || items.iter().any(|m| matches!(m.origin_provider.as_str(), "jellyfin" | "plex"));
                                if !is_cacheable {
                                    self.osd.show_action("CACHE: JELLYFIN/PLEX ONLY");
                                } else {
                                    let mut added = 0usize;
                                    // Pick up to 5 unwatched, uncached episodes starting from the highlighted row
                                    let order = items
                                        .iter()
                                        .skip(sel_idx)
                                        .chain(items.iter().take(sel_idx));
                                    let mut to_add = Vec::new();
                                    for it in order {
                                        if to_add.len() >= 5 {
                                            break;
                                        }
                                        if it.played
                                            || self.offline_cache.is_cached(&it.id)
                                            || self.offline_cache.is_queued_or_active(&it.id)
                                        {
                                            continue;
                                        }
                                        to_add.push(it.clone());
                                    }
                                    for it in &to_add {
                                        if self.enqueue_offline_cache(&ch_name, &ch_prov, it) {
                                            added += 1;
                                        }
                                    }
                                    if added > 0 {
                                        self.osd.show_action(&format!(
                                            "CACHING {added} EPISODE{}",
                                            if added == 1 { "" } else { "S" }
                                        ));
                                    } else {
                                        self.osd.show_action("NEXT 5 ALREADY CACHED");
                                    }
                                }
                            }
                        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::D)) {
                            remote_consumed = true;
                            if let (Some(ch), Some(item)) =
                                (self.channel_by_number(pch_num).cloned(), items.get(sel_idx).cloned())
                            {
                                let ch_name = ch.name.clone();
                                let ch_prov = ch.provider_id.clone();
                                let item_cacheable = matches!(item.origin_provider.as_str(), "jellyfin" | "plex")
                                    || matches!(ch_prov.as_str(), "jellyfin" | "plex");
                                if !item_cacheable {
                                    self.osd.show_action("CACHE: JELLYFIN/PLEX ONLY");
                                } else if self.offline_cache.is_cached(&item.id) {
                                    if self.offline_cache.remove(&item.id) {
                                        self.rebuild_lineup();
                                    }
                                    self.osd.show_action("CACHE REMOVED");
                                } else if self.offline_cache.is_queued_or_active(&item.id) {
                                    self.osd.show_action("ALREADY CACHING...");
                                } else if self.enqueue_offline_cache(&ch_name, &ch_prov, &item) {
                                    self.osd.show_action("CACHING EPISODE");
                                }
                            }
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                            remote_consumed = true;
                            if let Some(ch_num) = self.osd.commit_digits() {
                                self.tune_channel(ch_num);
                            } else if let Some(item) = items.get(sel_idx).cloned() {
                                self.tune_specific(pch_num, item, false);
                            }
                        }
                    } else {
                        let vis_len = self.guide_visible_channels().len();
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace))
                            && !self.guide.search_query.is_empty()
                        {
                            self.guide.clear_search();
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                            self.guide.move_selection(-1, vis_len);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                            self.guide.move_selection(1, vis_len);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                            self.guide.shift_time(-1);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                            self.guide.shift_time(1);
                            remote_consumed = true;
                        }
                        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                            remote_consumed = true;
                            if let Some(ch_num) = self.osd.commit_digits() {
                                self.tune_channel(ch_num);
                            } else {
                                let target_ch = self
                                    .guide_visible_channels()
                                    .get(self.guide.selected_idx)
                                    .map(|c| c.number);
                                if let Some(n) = target_ch {
                                    if n == 1 {
                                        self.toggle_guide();
                                    } else {
                                        self.tune_channel(n);
                                    }
                                }
                            }
                        }
                    }
                } else if self.osd.has_pending_digits()
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                {
                    remote_consumed = true;
                    if let Some(ch_num) = self.osd.commit_digits() {
                        self.tune_channel(ch_num);
                    }
                }
            }
            }
        }
        // Forward remaining unconsumed keys to the active web channel (AFTER TV shortcuts so
        // consumed shortcuts like V/B/L/G/M/I/E never leak into PuzzleScript or PICO-8!).
        if let Some(wp) = &self.web_player {
            if web_playing
                && !self.guide.active
                && !remote_consumed
                && !ctx.text_edit_focused()
                && !self.save_preset_open
                && !self.osd.has_pending_digits()
            {
                let key_evs: Vec<(bool, egui::Key, bool)> = ctx.input(|i| {
                    i.events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::Key { key, pressed, modifiers, .. }
                                if !modifiers.ctrl && !modifiers.alt && !modifiers.command =>
                            {
                                Some((*pressed, *key, modifiers.shift))
                            }
                            _ => None,
                        })
                        .collect()
                });
                for (pressed, key, shift) in key_evs {
                    if let Some((cdp_key, cdp_code, vk, text)) = egui_key_to_cdp(key, shift) {
                        wp.send_key(pressed, cdp_key, cdp_code, vk, text);
                    }
                }
            }
        }
        // pointer activity: shows the hint, hides the idle pointer in fullscreen
        if ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_down()) {
            self.last_pointer_move = std::time::Instant::now();
        }

        // Smoothly demagnetise the shadow mask as the degauss coil sweeps through it
        if let Some(start_mag) = self.degauss_mag_start {
            let progress = (self.sim.degauss_t / 0.85).clamp(0.0, 1.0);
            self.s.magnetization = start_mag * (1.0 - progress).powi(2);
            if progress >= 1.0 {
                self.s.magnetization = 0.0;
                self.degauss_mag_start = None;
            }
        }
        if let Some(t) = self.degauss_pinned_t {
            self.sim.degauss_t = t;
        }

        // the person's mpv key bindings work while the pointer is over the TV (paused while browsing Guide)
        // Plus automatic VHS RW/FF helical-scan effects on seek keys and Shift+Left/Right (or , / .) shuttle!
        if self.big_mpv_player().is_some()
            && self.s.pattern == Pattern::Video
            && !self.guide.active
            && !remote_consumed
            && !ctx.text_edit_focused()
            && (self.tv_hovered || (self.fullscreen && !self.sidebar_open))
        {
            let keys: Vec<String> = ctx.input(|i| i.events.iter().filter_map(mpv_key_name).collect());
            for k in keys {
                match k.as_str() {
                    "Shift+LEFT" | "," => {
                        self.cycle_vcr_shuttle(-1.0);
                    }
                    "Shift+RIGHT" | "." => {
                        self.cycle_vcr_shuttle(1.0);
                    }
                    "SPACE" if self.vcr_shuttle_speed != 0.0 => {
                        self.set_vcr_shuttle(0.0);
                    }
                    "SPACE" => {
                        let will_pause = self.big_mpv_player().is_some_and(|p| !p.shared.lock().unwrap().paused);
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                self.pip_player.as_ref()
            } else {
                self.player.as_ref()
            };
            if let Some(p) = big_p {
                            p.key(&k);
                        }
                        let lbl = if will_pause { "PAUSE ||" } else { "PLAY >" };
                        self.osd.show_action(lbl);
                        self.show_video_progress_osd(lbl, None);
                    }
                    "LEFT" => {
                        self.stop_vcr_shuttle_silent();
                        let cur_pos = self.big_mpv_player().map(|p| p.shared.lock().unwrap().pos).unwrap_or(0.0);
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                            self.pip_player.as_ref()
                        } else {
                            self.player.as_ref()
                        };
                        if let Some(p) = big_p {
                            p.seek(-5.0);
                        }
                        self.sim.trigger_seek_shuttle(-5.0);
                        self.osd.show_action("REW <<");
                        self.show_video_progress_osd("REW <<", Some((cur_pos - 5.0).max(0.0)));
                    }
                    "RIGHT" => {
                        self.stop_vcr_shuttle_silent();
                        let cur_pos = self.big_mpv_player().map(|p| p.shared.lock().unwrap().pos).unwrap_or(0.0);
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                            self.pip_player.as_ref()
                        } else {
                            self.player.as_ref()
                        };
                        if let Some(p) = big_p {
                            p.seek(5.0);
                        }
                        self.sim.trigger_seek_shuttle(5.0);
                        self.osd.show_action("FF >>");
                        self.show_video_progress_osd("FF >>", Some(cur_pos + 5.0));
                    }
                    "DOWN" => {
                        self.stop_vcr_shuttle_silent();
                        let cur_pos = self.big_mpv_player().map(|p| p.shared.lock().unwrap().pos).unwrap_or(0.0);
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                            self.pip_player.as_ref()
                        } else {
                            self.player.as_ref()
                        };
                        if let Some(p) = big_p {
                            p.seek(-60.0);
                        }
                        self.sim.trigger_seek_shuttle(-60.0);
                        self.osd.show_action("REW <<<");
                        self.show_video_progress_osd("REW <<<", Some((cur_pos - 60.0).max(0.0)));
                    }
                    "UP" => {
                        self.stop_vcr_shuttle_silent();
                        let cur_pos = self.big_mpv_player().map(|p| p.shared.lock().unwrap().pos).unwrap_or(0.0);
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                            self.pip_player.as_ref()
                        } else {
                            self.player.as_ref()
                        };
                        if let Some(p) = big_p {
                            p.seek(60.0);
                        }
                        self.sim.trigger_seek_shuttle(60.0);
                        self.osd.show_action("FF >>>");
                        self.show_video_progress_osd("FF >>>", Some(cur_pos + 60.0));
                    }
                    _ => {
                        let big_p = if self.pip_swapped && self.pip_player.is_some() {
                self.pip_player.as_ref()
            } else {
                self.player.as_ref()
            };
            if let Some(p) = big_p {
                            p.key(&k);
                        }
                    }
                }
            }
        }

        // Drive continuous VHS RW (and 16x/32x FF) stepped picture-search & keep OSD progress bar live!
        if self.vcr_shuttle_speed != 0.0 {
            let mut cancel_shuttle = false;
            let spd = self.vcr_shuttle_speed;
            let lbl = Self::vcr_shuttle_label(spd);
            let mut live_osd: Option<(f64, f64)> = None;
            let big_p = if self.pip_swapped && self.pip_player.is_some() {
                self.pip_player.as_ref()
            } else {
                self.player.as_ref()
            };
            if let Some(p) = big_p {
                let (pos, dur, ended, running, seeking) = {
                    let sh = p.shared.lock().unwrap();
                    (sh.pos, sh.duration, sh.ended, sh.running, sh.seeking)
                };
                let step_ready = (!seeking && self.vcr_rw_last_step.elapsed() >= std::time::Duration::from_millis(125))
                    || self.vcr_rw_last_step.elapsed() >= std::time::Duration::from_millis(550);
                if !running || ended {
                    cancel_shuttle = true;
                } else if spd < -0.1 {
                    if pos <= 0.6 {
                        p.seek_abs(0.0);
                        cancel_shuttle = true;
                    } else if step_ready {
                        let dt_s = self.vcr_rw_last_step.elapsed().as_secs_f64().clamp(0.10, 0.35);
                        self.vcr_rw_last_step = std::time::Instant::now();
                        let step = spd as f64 * dt_s;
                        p.seek_fast(step);
                        self.osd.show_action(lbl);
                    }
                    live_osd = Some((pos, dur));
                } else if spd > 8.5 {
                    if dur > 1.0 && pos >= dur - 1.5 {
                        cancel_shuttle = true;
                    } else if step_ready {
                        let dt_s = self.vcr_rw_last_step.elapsed().as_secs_f64().clamp(0.10, 0.35);
                        self.vcr_rw_last_step = std::time::Instant::now();
                        let step = spd as f64 * dt_s;
                        p.seek_fast(step);
                        self.osd.show_action(lbl);
                    }
                    live_osd = Some((pos, dur));
                } else if spd > 0.1 {
                    if self.vcr_rw_last_step.elapsed() >= std::time::Duration::from_millis(550) {
                        self.vcr_rw_last_step = std::time::Instant::now();
                        self.osd.show_action(lbl);
                    }
                    live_osd = Some((pos, dur));
                }
            } else {
                cancel_shuttle = true;
            }
            if let Some((pos, dur)) = live_osd {
                self.osd.show_progress(lbl, pos, dur);
            }
            if cancel_shuttle {
                self.set_vcr_shuttle(0.0);
            }
        }

        // newest frame from mpv + multi-provider watch-progress sync & episode auto-advance
        let mut auto_next_target = None;
        if let Some(p) = &self.player {
            let sh = p.shared.lock().unwrap();
            let (pos, dur, paused, ended) = (sh.pos, sh.duration, sh.paused, sh.ended);
            let track_osd = if sh.track_osd_seq != self.last_track_osd_seq && !sh.track_osd.is_empty() {
                self.last_track_osd_seq = sh.track_osd_seq;
                Some(sh.track_osd.clone())
            } else {
                None
            };
            if sh.frame_no != self.video_frame_no {
                self.video_frame_no = sh.frame_no;
                if let Some(f) = &sh.frame {
                    self.image_counter += 1;
                    self.video_image = Some((self.image_counter, f.clone()));
                    if self.seamless_transition {
                        self.seamless_transition = false;
                        self.seamless_outgoing_frame = None;
                        self.seamless_fade_in_at = Some(std::time::Instant::now());
                    }
                }
            }
            drop(sh);
            if let Some(lbl) = track_osd {
                self.osd.show_action(&lbl);
            }
            let mut rebuild_after_tick = false;
            if self.video_frame_no > 0 {
                if let Some(w) = self.active_watch.as_mut() {
                    if !paused {
                        w.dwell_secs += real_dt.clamp(0.0, 0.25);
                    }
                    w.last_pos = pos;
                    w.last_paused = paused;
                    if dur > 10.0 {
                        w.duration_secs = dur;
                    }
                    let eff_prov = if w.provider_id == "channels" {
                        self.lineup
                            .iter()
                            .find(|c| c.number == w.channel_number)
                            .and_then(|c| c.items().iter().find(|m| m.id == w.item_id))
                            .map(|m| m.origin_provider.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(w.provider_id.as_str())
                            .to_string()
                    } else {
                        w.provider_id.clone()
                    };
                    if eff_prov == "jellyfin" {
                        if self.jellyfin.tick_watch(real_dt, pos, dur, paused) {
                            w.marked_played = true;
                            rebuild_after_tick = true;
                        }
                    } else if eff_prov == "plex" {
                        if self.plex.tick_watch(real_dt, pos, dur, paused) {
                            w.marked_played = true;
                            rebuild_after_tick = true;
                        }
                    } else if (eff_prov == "folders" || eff_prov == "custom" || eff_prov == "channels")
                        && w.dwell_secs >= 20.0
                    {
                        let hit_90 = !w.marked_played && w.duration_secs > 30.0 && pos >= w.duration_secs * 0.90;
                        if hit_90 || w.dwell_secs - w.last_progress_secs >= 15.0 {
                            w.last_progress_secs = w.dwell_secs;
                            let iid = w.item_id.clone();
                            let d = w.duration_secs;
                            if hit_90 {
                                w.marked_played = true;
                            }
                            if eff_prov == "folders" {
                                self.folders.save_resume(&iid, pos, d);
                            } else if eff_prov == "custom" {
                                self.custom.save_resume(&iid, pos, d);
                            } else if d > 10.0 {
                                self.channels_file.save_resume(&iid, pos, d);
                            }
                            if hit_90 {
                                rebuild_after_tick = true;
                            }
                        }
                    }
                }
            }
            if rebuild_after_tick {
                self.rebuild_lineup();
            }
            // Stamp music video play history after 8s dwell (and trigger background drip-feed discovery)
            if let Some((source_key, item_id)) = self.active_watch.as_mut().and_then(|w| {
                if w.provider_id == "music_video" && !w.reported_start && w.dwell_secs >= 8.0 {
                    w.reported_start = true;
                    Some((w.source_key.clone(), w.item_id.clone()))
                } else {
                    None
                }
            }) {
                if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                    self.music_video.record_play(&source_key, &url, true);
                }
            }
            // Pre-resolve the exact queued next music video's direct CDN stream URL in the
            // background once the current video has played for 5 seconds so transitions cut cleanly
            // to black and open in ~200ms without waiting on yt-dlp.
            if let Some((ch_num, item_id)) = self.active_watch.as_ref().and_then(|w| {
                (w.provider_id == "music_video" && w.dwell_secs >= 5.0)
                    .then(|| (w.channel_number, w.item_id.clone()))
            }) {
                if let Some(ch) = self.channel_by_number(ch_num).cloned() {
                    let pip_url = self
                        .pip_watch
                        .as_ref()
                        .and_then(|pw| self.music_video.track_meta.get(&pw.item_id).map(|t| t.youtube_url.clone()));
                    if let Some(next_url) = self
                        .music_video
                        .peek_or_queue_next(&ch, Some(&item_id), pip_url.as_deref())
                        .map(|t| t.stream_url)
                    {
                        self.music_video.prefetch_stream_url(&next_url);
                    }
                }
            }
            if self.playing_stinger {
                if ended {
                    self.playing_stinger = false;
                    if let Some(next) = self.pending_after_stinger.take() {
                        auto_next_target = Some(next);
                    }
                }
            } else {
                if self.video_frame_no > 0 {
                    self.music_video_consecutive_skips = 0;
                }
                let is_mv_dead_video = ended
                    && self.video_frame_no == 0
                    && self.music_video_consecutive_skips < 5
                    && self.active_watch.as_ref().is_some_and(|w| w.provider_id == "music_video");
                if (ended && self.app_cfg.autoplay_next && self.video_frame_no > 0) || is_mv_dead_video {
                    if let Some(w) = &self.active_watch {
                        if self.last_ended_item.as_deref() != Some(w.item_id.as_str()) {
                            let ch_num = w.channel_number;
                            let item_id = w.item_id.clone();
                            let source_key = w.source_key.clone();
                            let is_mv = w.provider_id == "music_video";
                            self.last_ended_item = Some(item_id.clone());
                            if is_mv_dead_video {
                                self.music_video_consecutive_skips = self.music_video_consecutive_skips.saturating_add(1);
                                if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                                    self.music_video.record_play(&source_key, &url, false);
                                }
                            }
                            if let Some(ch) = self.channel_by_number(ch_num).cloned() {
                                if is_mv {
                                    let pip_url = self
                                        .pip_watch
                                        .as_ref()
                                        .and_then(|pw| self.music_video.track_meta.get(&pw.item_id).map(|t| t.youtube_url.clone()));
                                    auto_next_target = self.music_video.take_next_target(&ch, Some(&item_id), pip_url.as_deref());
                                } else {
                                    auto_next_target = ch.next_after(&item_id);
                                }
                            }
                        }
                    }
                } else if !ended && self.last_ended_item.is_some() {
                    self.last_ended_item = None;
                }
            }
        } else if let Some(wp) = &self.web_player {
            let sh = wp.shared.lock().unwrap();
            if sh.frame_no != self.video_frame_no {
                self.video_frame_no = sh.frame_no;
                if let Some(f) = &sh.frame {
                    self.image_counter += 1;
                    self.video_image = Some((self.image_counter, f.clone()));
                    if self.seamless_transition {
                        self.seamless_transition = false;
                        self.seamless_outgoing_frame = None;
                        self.seamless_fade_in_at = Some(std::time::Instant::now());
                    }
                }
            }
        } else if let Some(rp) = &self.retro_player {
            let (osd_evt, jolt) = {
                let sh = rp.shared.lock().unwrap();
                if sh.frame_no != self.video_frame_no {
                    self.video_frame_no = sh.frame_no;
                    if let Some(f) = &sh.frame {
                        self.image_counter += 1;
                        self.video_image = Some((self.image_counter, f.clone()));
                        if self.seamless_transition {
                            self.seamless_transition = false;
                            self.seamless_outgoing_frame = None;
                            self.seamless_fade_in_at = Some(std::time::Instant::now());
                        }
                    }
                    if let Some(raw) = &sh.raw_composite {
                        self.image_counter += 1;
                        self.video_raw_composite = Some((self.image_counter, raw.clone()));
                    } else {
                        self.video_raw_composite = None;
                    }
                }
                let osd = if sh.osd_seq != self.retro_last_osd_seq && !sh.osd_msg.is_empty() {
                    self.retro_last_osd_seq = sh.osd_seq;
                    Some(sh.osd_msg.clone())
                } else {
                    None
                };
                let j = if sh.sync_jolt_seq != self.retro_last_sync_jolt_seq {
                    self.retro_last_sync_jolt_seq = sh.sync_jolt_seq;
                    true
                } else {
                    false
                };
                (osd, j)
            };
            if jolt {
                self.sim.switch_channel();
            }
            if let Some(msg) = osd_evt {
                self.osd.show_action(&msg);
            }
        } else if let Some(tp) = &self.terminal_player {
            let (running, frame_no, frame) = {
                let sh = tp.shared.lock().unwrap();
                (sh.running, sh.frame_no, sh.frame.clone())
            };
            if frame_no != self.video_frame_no {
                self.video_frame_no = frame_no;
                if let Some(f) = frame {
                    self.image_counter += 1;
                    self.video_image = Some((self.image_counter, f));
                }
            }
            if !running {
                self.terminal_player = None;
                self.osd.show_action("TERMINAL CLOSED");
            }
        } else if let Some(cp) = &self.capture_player {
            let sh = cp.shared.lock().unwrap();
            if sh.frame_no != self.video_frame_no {
                self.video_frame_no = sh.frame_no;
                if let Some(f) = &sh.frame {
                    self.image_counter += 1;
                    self.video_image = Some((self.image_counter, f.clone()));
                    if self.seamless_transition {
                        self.seamless_transition = false;
                        self.seamless_outgoing_frame = None;
                        self.seamless_fade_in_at = Some(std::time::Instant::now());
                    }
                }
            }
        }
        if let Some(next) = auto_next_target {
            let show_next_osd = next.provider_id != "music_video";
            self.apply_tune_target_mode(next, true);
            if show_next_osd {
                self.osd.show_action("NEXT UP");
            }
        }

        // Tick secondary Picture-in-Picture tuner: capture decoded frames, prefetch next
        // music video URL, and seamlessly advance to the next video/episode on EOF.
        let mut pip_next_target: Option<TuneTarget> = None;
        if let Some(pp) = &self.pip_player {
            let (ended, pos, dur, paused, track_osd) = {
                let sh = pp.shared.lock().unwrap();
                if sh.frame_no != self.pip_frame_no {
                    self.pip_frame_no = sh.frame_no;
                    if let Some(f) = &sh.frame {
                        self.image_counter += 1;
                        self.pip_image = Some((self.image_counter, f.clone()));
                    }
                }
                let t_osd = if sh.track_osd_seq != self.pip_last_track_osd_seq && !sh.track_osd.is_empty() {
                    self.pip_last_track_osd_seq = sh.track_osd_seq;
                    Some(sh.track_osd.clone())
                } else {
                    None
                };
                (sh.ended, sh.pos, sh.duration, sh.paused, t_osd)
            };
            if let Some(lbl) = track_osd {
                self.osd.show_action(&lbl);
            }
            let mut pip_rebuild_after_tick = false;
            if self.pip_frame_no > 0 {
                if let Some(w) = self.pip_watch.as_mut() {
                    if !paused {
                        w.dwell_secs += real_dt.clamp(0.0, 0.25);
                    }
                    w.last_pos = pos;
                    w.last_paused = paused;
                    if dur > 10.0 {
                        w.duration_secs = dur;
                    }
                    let eff_prov = if w.provider_id == "channels" {
                        self.lineup
                            .iter()
                            .find(|c| c.number == w.channel_number)
                            .and_then(|c| c.items().iter().find(|m| m.id == w.item_id))
                            .map(|m| m.origin_provider.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(w.provider_id.as_str())
                            .to_string()
                    } else {
                        w.provider_id.clone()
                    };
                    if eff_prov == "jellyfin" {
                        if self.jellyfin.tick_pip_watch(real_dt, pos, dur, paused) {
                            w.marked_played = true;
                            pip_rebuild_after_tick = true;
                        }
                    } else if eff_prov == "plex" {
                        if self.plex.tick_pip_watch(real_dt, pos, dur, paused) {
                            w.marked_played = true;
                            pip_rebuild_after_tick = true;
                        }
                    } else if (eff_prov == "folders" || eff_prov == "custom" || eff_prov == "channels")
                        && w.dwell_secs >= 20.0
                    {
                        let hit_90 = !w.marked_played && w.duration_secs > 30.0 && pos >= w.duration_secs * 0.90;
                        if hit_90 || w.dwell_secs - w.last_progress_secs >= 15.0 {
                            w.last_progress_secs = w.dwell_secs;
                            let iid = w.item_id.clone();
                            let d = w.duration_secs;
                            if hit_90 {
                                w.marked_played = true;
                            }
                            if eff_prov == "folders" {
                                self.folders.save_resume(&iid, pos, d);
                            } else if eff_prov == "custom" {
                                self.custom.save_resume(&iid, pos, d);
                            } else if d > 10.0 {
                                self.channels_file.save_resume(&iid, pos, d);
                            }
                            if hit_90 {
                                pip_rebuild_after_tick = true;
                            }
                        }
                    }
                }
            }
            if pip_rebuild_after_tick {
                self.rebuild_lineup();
            }
            if let Some((source_key, item_id)) = self.pip_watch.as_mut().and_then(|w| {
                if w.provider_id == "music_video" && !w.reported_start && w.dwell_secs >= 8.0 {
                    w.reported_start = true;
                    Some((w.source_key.clone(), w.item_id.clone()))
                } else {
                    None
                }
            }) {
                if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                    self.music_video.record_play(&source_key, &url, true);
                }
            }
            if let Some((ch_num, item_id)) = self.pip_watch.as_ref().and_then(|w| {
                (w.provider_id == "music_video" && w.dwell_secs >= 5.0)
                    .then(|| (w.channel_number, w.item_id.clone()))
            }) {
                if let Some(ch) = self.channel_by_number(ch_num).cloned() {
                    let main_url = self
                        .active_watch
                        .as_ref()
                        .and_then(|mw| self.music_video.track_meta.get(&mw.item_id).map(|t| t.youtube_url.clone()));
                    if let Some(next_url) = self
                        .music_video
                        .peek_or_queue_next(&ch, Some(&item_id), main_url.as_deref())
                        .map(|t| t.stream_url)
                    {
                        self.music_video.prefetch_stream_url(&next_url);
                    }
                }
            }
            if self.pip_playing_stinger {
                if ended {
                    self.pip_playing_stinger = false;
                    if let Some(next) = self.pip_pending_after_stinger.take() {
                        pip_next_target = Some(next);
                    }
                }
            } else {
                if self.pip_frame_no > 0 {
                    self.pip_consecutive_skips = 0;
                }
                let is_pip_mv_dead = ended
                    && self.pip_frame_no == 0
                    && self.pip_consecutive_skips < 5
                    && self.pip_watch.as_ref().is_some_and(|w| w.provider_id == "music_video");
                if (ended && self.app_cfg.autoplay_next && self.pip_frame_no > 0) || is_pip_mv_dead {
                    if let Some(w) = &self.pip_watch {
                        if self.pip_last_ended_item.as_deref() != Some(w.item_id.as_str()) {
                            let ch_num = w.channel_number;
                            let item_id = w.item_id.clone();
                            let source_key = w.source_key.clone();
                            let is_mv = w.provider_id == "music_video";
                            self.pip_last_ended_item = Some(item_id.clone());
                            if is_pip_mv_dead {
                                self.pip_consecutive_skips = self.pip_consecutive_skips.saturating_add(1);
                                if let Some(url) = self.music_video.track_meta.get(&item_id).map(|t| t.youtube_url.clone()) {
                                    self.music_video.record_play(&source_key, &url, false);
                                }
                            }
                            if let Some(ch) = self.channel_by_number(ch_num).cloned() {
                                if is_mv {
                                    let main_url = self
                                        .active_watch
                                        .as_ref()
                                        .and_then(|mw| self.music_video.track_meta.get(&mw.item_id).map(|t| t.youtube_url.clone()));
                                    pip_next_target = self.music_video.take_next_target(&ch, Some(&item_id), main_url.as_deref());
                                } else {
                                    pip_next_target = ch.next_after(&item_id);
                                }
                            }
                        }
                    }
                } else if !ended && self.pip_last_ended_item.is_some() {
                    self.pip_last_ended_item = None;
                }
            }
        }
        if let Some(next) = pip_next_target {
            self.apply_pip_target_mode(next, false, true);
        }
        self.update_audio();

        let mut go_fullscreen = false;
        if !self.fullscreen && !self.floating_tv {
            egui::Panel::top("top")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 0)))
                .show(ui, |ui| {
                    let bar_rect = ui.max_rect();
                    // Outer faux walnut woodgrain fascia with inset brushed-metal receiver control deck
                    paint_wood_panel(ui.painter(), bar_rect, true);
                    let deck_rect = bar_rect.shrink2(egui::vec2(10.0, 4.0));
                    paint_brushed_metal(ui.painter(), deck_rect);
                    ui.painter().rect_stroke(
                        deck_rect,
                        2.0,
                        egui::Stroke::new(1.0, Color32::from_rgb(146, 134, 112)),
                        egui::StrokeKind::Inside,
                    );
                    paint_screw(ui.painter(), egui::pos2(deck_rect.left() + 5.5, deck_rect.center().y), 2.0);
                    paint_screw(ui.painter(), egui::pos2(deck_rect.right() - 5.5, deck_rect.center().y), 2.0);

                    egui::Frame::NONE
                        .inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 8 })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_victr_logo(ui);
                                ui.separator();
                                let pwr_label = if self.sim.power_on {
                                    RichText::new("Power").color(Color32::WHITE).strong()
                                } else {
                                    RichText::new("Power off").color(Color32::from_rgb(210, 140, 120))
                                };
                                if ui
                                    .add(egui::Button::new(pwr_label).selected(self.sim.power_on))
                                    .on_hover_text("Toggle main TV receiver power (with CRT warm-up & collapse)")
                                    .clicked()
                                {
                                    let on = !self.sim.power_on;
                                    self.sim.set_power(on);
                                    self.sync_player_volumes();
                                }
                                if ui
                                    .button("Degauss")
                                    .on_hover_text("Fire the perimeter degaussing coil: clears magnetisation with the classic AC magnetic warp and colour rings.")
                                    .clicked()
                                {
                                    self.sim.degauss();
                                    if self.s.magnetization > 0.0 {
                                        self.degauss_mag_start = Some(self.s.magnetization);
                                    }
                                }
                                if self.s.chaos {
                                    let drifting = !self.sim.chaos_active_faults().is_empty();
                                    let lbl = if drifting {
                                        RichText::new("Whack!").color(Color32::from_rgb(255, 212, 92)).strong()
                                    } else {
                                        RichText::new("Whack!")
                                    };
                                    if ui
                                        .add(egui::Button::new(lbl).selected(drifting))
                                        .on_hover_text("Percussive maintenance: slap the side of the CRT to knock drifting circuits back into gear (shortcut: K).")
                                        .clicked()
                                    {
                                        self.sim.whack();
                                    }
                                }
                                ui.separator();
                                ui.label(RichText::new("Preset").color(Color32::from_rgb(210, 198, 176)).small());
                                let mut sel = self.preset_sel;
                                let selected_label = self.current_preset_label();
                                egui::ComboBox::from_id_salt("preset")
                                    .selected_text(selected_label)
                                    .width(182.0)
                                    .show_ui(ui, |ui| {
                                        for (i, n) in settings::PRESETS.iter().enumerate() {
                                            ui.selectable_value(&mut sel, PresetSel::BuiltIn(i), *n);
                                        }
                                        if !self.user_presets.is_empty() {
                                            ui.separator();
                                            ui.label(RichText::new("Saved presets").weak().small());
                                            for (i, p) in self.user_presets.iter().enumerate() {
                                                ui.selectable_value(&mut sel, PresetSel::User(i), &p.name);
                                            }
                                        }
                                    });
                                if sel != self.preset_sel {
                                    self.apply_preset(sel);
                                }
                                if ui
                                    .button("Save…")
                                    .on_hover_text("Save the current CRT settings as a new preset.")
                                    .clicked()
                                {
                                    self.open_save_preset_dialog();
                                }
                                if ui.button("Reset view").clicked() {
                                    self.zoom = 1.0;
                                    self.pan = [0.0, 0.0];
                                    self.reset_trails = true;
                                }
                                if ui.button("Fullscreen").on_hover_text("Just the TV, no settings (F11). Press F11 or Esc to come back.").clicked() {
                                    go_fullscreen = true;
                                }
                                let rec_btn = if let Some(ref rec) = self.recorder {
                                    let secs = rec.started_at.elapsed().as_secs();
                                    RichText::new(format!("■ REC {}:{:02}", secs / 60, secs % 60))
                                        .color(Color32::from_rgb(255, 96, 90))
                                        .strong()
                                } else {
                                    RichText::new("● REC").color(Color32::from_rgb(240, 130, 120))
                                };
                                if ui
                                    .button(rec_btn)
                                    .on_hover_text("Record clean CRT-only video + TV audio to ~/Videos/*.mp4 (Ctrl+R)")
                                    .clicked()
                                {
                                    self.toggle_recording();
                                }
                                if let Some(ref vout) = self.video_out {
                                    if ui
                                        .button(
                                            RichText::new("● LIVE OUT")
                                                .color(Color32::from_rgb(124, 242, 166))
                                                .strong(),
                                        )
                                        .on_hover_text(format!("{} — click to stop", vout.kind.label()))
                                        .clicked()
                                    {
                                        self.stop_video_out();
                                    }
                                }
                                ui.separator();
                                lamp(ui, self.sim.h_locked, "H", "Line oscillator locked to the incoming sync.");
                                lamp(ui, self.sim.v_locked, "V", "Field oscillator locked (picture not rolling).");
                                lamp(ui, self.sim.color_on, "CLR", "Colour killer off: colour is being decoded.");

                                // Recessed vacuum-fluorescent telemetry readout window
                                egui::Frame::new()
                                    .fill(Color32::from_rgb(13, 17, 15))
                                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(98, 90, 78)))
                                    .corner_radius(3.0)
                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 7.0;
                                            ui.label(
                                                RichText::new(format!("SNR {:>2.0}dB", self.sim.snr_db))
                                                    .small()
                                                    .monospace()
                                                    .color(Color32::from_rgb(112, 236, 184)),
                                            );
                                            ui.label(
                                                RichText::new(format!("{:>3.0}fps", self.fps))
                                                    .small()
                                                    .monospace()
                                                    .color(Color32::from_rgb(232, 186, 102)),
                                            );
                                            ui.label(
                                                RichText::new(format!("{:.1}×", self.zoom))
                                                    .small()
                                                    .monospace()
                                                    .color(Color32::from_rgb(206, 174, 118)),
                                            );
                                            if self.hdr_status.active_mode.is_hdr() {
                                                ui.label(
                                                    RichText::new("HDR")
                                                        .small()
                                                        .strong()
                                                        .monospace()
                                                        .color(Color32::from_rgb(255, 206, 92)),
                                                );
                                            }
                                        });
                                    });

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .button("Float")
                                        .on_hover_text("Borderless transparent Floating TV over your desktop (Alt+F)")
                                        .clicked()
                                    {
                                        self.set_floating_tv(true);
                                    }
                                    if self.has_channels() {
                                        let guide_lbl = if self.guide.active {
                                            RichText::new("Guide").color(Color32::from_rgb(248, 206, 72)).strong()
                                        } else if let Some(ch) = self.current_channel {
                                            RichText::new(format!("CH {:02}", ch)).color(Color32::from_rgb(112, 236, 152)).strong()
                                        } else {
                                            RichText::new("Guide")
                                        };
                                        if ui
                                            .add(egui::Button::new(guide_lbl).selected(self.guide.active))
                                            .on_hover_text("Toggle 90s Prevue Cable Guide (G)")
                                            .clicked()
                                        {
                                            self.toggle_guide();
                                        }
                                    }
                                    if self.hdr_status.supported {
                                        let hdr_on = self.hdr_status.active_mode.is_hdr();
                                        let hdr_lbl = if hdr_on {
                                            RichText::new("HDR").color(Color32::from_rgb(255, 214, 96)).strong()
                                        } else {
                                            RichText::new("HDR").color(Color32::from_rgb(176, 168, 152))
                                        };
                                        if ui
                                            .add(egui::Button::new(hdr_lbl).selected(hdr_on))
                                            .on_hover_text(format!("Toggle native HDR output ({})", self.hdr_status.summary()))
                                            .clicked()
                                        {
                                            self.s.hdr_mode = !self.s.hdr_mode;
                                        }
                                    }
                                    let btn_label = if self.sidebar_open {
                                        RichText::new("Quick >").color(Color32::WHITE).strong()
                                    } else {
                                        RichText::new("< Quick")
                                    };
                                    let btn = egui::Button::new(btn_label).selected(self.sidebar_open);
                                    if ui
                                        .add(btn)
                                        .on_hover_text("Toggle the slim Quick Menu drawer (or click the right-edge pull handle).")
                                        .clicked()
                                    {
                                        self.sidebar_open = !self.sidebar_open;
                                    }
                                    let set_lbl = if self.settings_open {
                                        RichText::new("Settings").color(Color32::from_rgb(255, 214, 112)).strong()
                                    } else {
                                        RichText::new("Settings")
                                    };
                                    if ui
                                        .add(egui::Button::new(set_lbl).selected(self.settings_open))
                                        .on_hover_text("Open the full tabbed Service & Settings window")
                                        .clicked()
                                    {
                                        self.settings_open = !self.settings_open;
                                    }
                                });
                            });
                        });
                });
        }
        if go_fullscreen {
            self.set_fullscreen(true);
        }
        if self.message == "pick" {
            self.message.clear();
            self.pick_image();
        }
        if self.message == "pickvideo" {
            self.message.clear();
            self.pick_video();
        }
        if self.message == "pickfolder" {
            self.message.clear();
            self.pick_folder();
        }
        if self.message == "pickchfolder" {
            self.message.clear();
            self.pick_channel_folder();
        }
        if self.message == "pickm3u" {
            self.message.clear();
            self.pick_m3u_playlist();
        }
        if self.message == "pickrom" {
            self.message.clear();
            self.pick_rom_file();
        }
        if self.message == "pickromdir" {
            self.message.clear();
            self.pick_rom_folder();
        }
        if self.message == "exitfs" {
            self.message.clear();
            self.set_fullscreen(false);
        }

        // Advance drawer & right-edge handle animations BEFORE rendering the CRT,
        // so the TV smoothly glides left to stay completely unobstructed beside the
        // sliding panel with zero OpenGL FBO reallocations (in both windowed and fullscreen).
        let dt_ui = real_dt.clamp(0.0, 0.05);
        let prev_anim = self.sidebar_anim;
        let target = if self.sidebar_open { 1.0 } else { 0.0 };
        let step = dt_ui / 0.20;
        if self.sidebar_anim < target {
            self.sidebar_anim = (self.sidebar_anim + step).min(target);
        } else if self.sidebar_anim > target {
            self.sidebar_anim = (self.sidebar_anim - step).max(target);
        }
        if (self.sidebar_anim - prev_anim).abs() > 1e-5 {
            self.reset_trails = true;
        }

        let mut central_rect = egui::Rect::NOTHING;
        let mut frame_fi = FrameInput::default();
        let ptr_pos = ctx.input(|i| i.pointer.hover_pos());
        let eased = 1.0 - (1.0 - self.sidebar_anim).powi(3);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                central_rect = rect;
                let max_w = (rect.width() - 260.0).max(270.0).min(420.0);
                let drawer_w = self.sidebar_width.clamp(270.0, max_w);
                let drawer_vis_w = drawer_w * eased;
                let drawer_x = rect.right() - drawer_vis_w;
                let tab_w = 24.0;
                let over_handle = ptr_pos.is_some_and(|p| {
                    let tab_left = drawer_x - tab_w;
                    let cy = rect.center().y;
                    p.x >= tab_left - 2.0 && p.x <= drawer_x + 4.0 && (p.y - cy).abs() <= 50.0
                });
                let over_drawer = self.sidebar_anim > 0.01
                    && ptr_pos.is_some_and(|p| p.x >= drawer_x - 6.0 && p.y >= rect.top());
                let over_settings = self.settings_open
                    && self
                        .settings_rect
                        .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(6.0).contains(p)));
                let over_remote = self.remote_open
                    && self
                        .remote_rect
                        .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(6.0).contains(p)));
                let over_phone_qr = self.phone_qr_open
                    && self
                        .phone_qr_rect
                        .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(6.0).contains(p)));
                let over_float_bar = self.floating_tv
                    && self
                        .float_bar_rect
                        .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(8.0).contains(p)));
                let over_welcome = self.welcome_open
                    && self
                        .welcome_rect
                        .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(6.0).contains(p)));
                let overlay_active = over_drawer
                    || over_handle
                    || self.sidebar_resizing
                    || self.save_preset_open
                    || self.welcome_open
                    || over_welcome
                    || over_float_bar
                    || over_phone_qr
                    || over_remote
                    || over_settings;

                let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                self.tv_hovered = resp.hovered() && !overlay_active;
                if (resp.clicked() || resp.drag_started()) && !overlay_active {
                    ctx.memory_mut(|m| {
                        if let Some(id) = m.focused() {
                            m.surrender_focus(id);
                        }
                    });
                }

                // Visible TV region to the left of the sliding service panel:
                // the TV smoothly shifts & fits into this rect with zero FBO churn.
                let vis_rect = egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2((rect.right() - drawer_vis_w).max(rect.left() + 120.0), rect.bottom()),
                );
                let ppp = ctx.pixels_per_point();
                self.last_vis_rect = vis_rect;
                self.last_full_h_px = (rect.height() * ppp).round();
                if self.pixel_perfect_req {
                    self.pixel_perfect_req = false;
                    self.apply_pixel_perfect_screen_size();
                }

                // zoom, pan & direct mouse interaction on the 90s Cable Guide
                let h = self.view_half(vis_rect);
                let shift_x = (drawer_vis_w / rect.height().max(1.0)) * h;
                let ctrl_down = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                let shift_down = ctx.input(|i| i.modifiers.shift);
                if self.tv_hovered {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll.abs() > 0.0 {
                        if self.guide.active && self.has_channels() && !ctrl_down {
                            let step = if scroll > 0.0 { -1 } else { 1 };
                            if let Some(pch_num) = self.guide.picker_channel() {
                                let len = self.guide_picker_items(pch_num).len();
                                self.guide.picker_scroll(step, len);
                            } else {
                                let vis_len = self.guide_visible_channels().len();
                                self.guide.scroll_rows(step, vis_len);
                            }
                        } else if shift_down && !self.guide.active && !self.pip_is_big() && self.web_player.is_some() {
                            if let (Some(wp), Some(mp)) = (&self.web_player, resp.hover_pos()) {
                                let nx = (mp.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0;
                                let ny = (mp.y - rect.top()) / rect.height().max(1.0) * 2.0 - 1.0;
                                let a = rect.width() / rect.height().max(1.0);
                                let fx = nx * a * h + (self.pan[0] + shift_x);
                                let fy = ny * h + self.pan[1];
                                let gu = ((fx / (4.0 / 3.0)) * 0.5 + 0.5).clamp(0.0, 1.0);
                                let gv = (fy * 0.5 + 0.5).clamp(0.0, 1.0);
                                wp.send_scroll(
                                    gu * web_channel::WEB_W as f32,
                                    gv * web_channel::WEB_H as f32,
                                    0.0,
                                    -scroll * 2.5,
                                );
                            }
                        } else if let Some(mp) = resp.hover_pos() {
                            let nx = (mp.x - rect.left()) / rect.width() * 2.0 - 1.0;
                            let ny = (mp.y - rect.top()) / rect.height() * 2.0 - 1.0;
                            let a = rect.width() / rect.height();
                            let px = nx * a * h + (self.pan[0] + shift_x);
                            let py = ny * h + self.pan[1];
                            self.zoom = (self.zoom * (scroll * 0.004).exp()).clamp(1.0, 60.0);
                            let h2 = self.view_half(vis_rect);
                            let shift_x2 = (drawer_vis_w / rect.height().max(1.0)) * h2;
                            self.pan = [px - nx * a * h2 - shift_x2, py - ny * h2];
                            self.reset_trails = true;
                        }
                    }
                }
                let mut guide_clicked_tune: Option<u16> = None;
                let mut guide_clicked_picker: Option<u16> = None;
                let mut picker_clicked_play: Option<(u16, MediaItem)> = None;
                if self.guide.active
                    && self.has_channels()
                    && !overlay_active
                    && (resp.clicked() || resp.double_clicked() || resp.secondary_clicked())
                {
                    if let Some(mp) = resp.interact_pointer_pos() {
                        let nx = (mp.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0;
                        let ny = (mp.y - rect.top()) / rect.height().max(1.0) * 2.0 - 1.0;
                        let a = rect.width() / rect.height().max(1.0);
                        let fx = nx * a * h + (self.pan[0] + shift_x);
                        let fy = ny * h + self.pan[1];
                        let gu = (fx / (4.0 / 3.0)) * 0.5 + 0.5;
                        let gv = fy * 0.5 + 0.5;
                        if let Some((pch_num, cur_sel)) = self.guide.picker_selected() {
                            if resp.secondary_clicked() {
                                self.guide.close_picker();
                            } else {
                                let items = self.guide_picker_items(pch_num);
                                if let Some(idx) = self.guide.picker_hit_test(gu, gv, items.len()) {
                                    let already = cur_sel == idx;
                                    if let GuideView::ItemPicker { selected_item, .. } = &mut self.guide.view {
                                        *selected_item = idx;
                                    }
                                    self.guide.clamp_picker(items.len());
                                    if resp.double_clicked() || already {
                                        if let Some(item) = items.get(idx).cloned() {
                                            picker_clicked_play = Some((pch_num, item));
                                        }
                                    }
                                }
                            }
                        } else {
                            let vis_nums: Vec<u16> = self.guide_visible_channels().iter().map(|c| c.number).collect();
                            if let Some(row_idx) = self.guide.hit_test_row(gu, gv, vis_nums.len()) {
                                let already = self.guide.selected_idx == row_idx;
                                self.guide.selected_idx = row_idx;
                                self.guide.clamp_selection(vis_nums.len());
                                if resp.secondary_clicked() {
                                    guide_clicked_picker = vis_nums.get(row_idx).copied().filter(|&n| n > 1);
                                } else if resp.double_clicked() || already {
                                    guide_clicked_tune = vis_nums.get(row_idx).copied();
                                }
                            }
                        }
                    }
                }
                if let Some((pch_num, item)) = picker_clicked_play {
                    self.tune_specific(pch_num, item, false);
                } else if let Some(n) = guide_clicked_picker {
                    self.open_episode_picker(n);
                } else if let Some(n) = guide_clicked_tune {
                    if n == 1 {
                        self.toggle_guide();
                    } else {
                        self.tune_channel(n);
                    }
                } else if !self.guide.active
                    && !self.pip_is_big()
                    && !overlay_active
                    && (resp.clicked() || resp.secondary_clicked())
                {
                    if let (Some(wp), Some(mp)) = (&self.web_player, resp.interact_pointer_pos()) {
                        let nx = (mp.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0;
                        let ny = (mp.y - rect.top()) / rect.height().max(1.0) * 2.0 - 1.0;
                        let a = rect.width() / rect.height().max(1.0);
                        let fx = nx * a * h + (self.pan[0] + shift_x);
                        let fy = ny * h + self.pan[1];
                        let gu = (fx / (4.0 / 3.0)) * 0.5 + 0.5;
                        let gv = fy * 0.5 + 0.5;
                        if (0.0..=1.0).contains(&gu) && (0.0..=1.0).contains(&gv) {
                            let btn = if resp.secondary_clicked() { "right" } else { "left" };
                            wp.send_mouse_click(
                                gu * web_channel::WEB_W as f32,
                                gv * web_channel::WEB_H as f32,
                                btn,
                            );
                        }
                    }
                }
                if self.floating_tv
                    && !overlay_active
                    && !self.guide.active
                    && self.zoom <= 1.01
                    && resp.drag_started_by(egui::PointerButton::Primary)
                {
                    self.pending_drag_window = true;
                } else if resp.dragged() && !overlay_active {
                    let d = resp.drag_delta();
                    let k = 2.0 * h / rect.height();
                    self.pan[0] -= d.x * k;
                    self.pan[1] -= d.y * k;
                    self.reset_trails = true;
                }
                if resp.double_clicked() && !overlay_active && !self.guide.active {
                    self.zoom = 1.0;
                    self.pan = [0.0, 0.0];
                    self.reset_trails = true;
                }
                if self.zoom <= 1.0001 {
                    self.pan = [0.0, 0.0];
                }
                // keep the visible window on the tube
                let lim = (1.0 - 1.0 / self.zoom).max(0.0);
                self.pan[0] = self.pan[0].clamp(-1.45 * lim, 1.45 * lim);
                self.pan[1] = self.pan[1].clamp(-1.1 * lim, 1.1 * lim);
                let h = self.view_half(vis_rect);
                let shift_x = (drawer_vis_w / rect.height().max(1.0)) * h;
                let view = [self.pan[0] + shift_x, self.pan[1], h];

                // simulation step
                let tuning_static = self.is_tuning_static();
                self.sim.set_tuning_static(tuning_static);
                // Auto-pause rolling beam scan while live recording or OBS streaming is active so
                // captured frames are full-brightness and flicker-free (no rolling shutter bars!).
                let rec_active = self.recorder.is_some() || self.video_out.is_some();
                let effective_rolling = self.s.rolling_scan && !rec_active;
                // In slow motion the whole TV (beam, signal, animation) runs on a slowed clock.
                let slow = if effective_rolling { self.s.slow_mo.max(1.0) } else { 1.0 };
                let mut scan_step = (0.0f32, 1.0f32, 1.0f32 / 60.0); // (phase, window, frame time)
                let new_field = if effective_rolling {
                    // Beam clock locked to the display's refresh: every displayed frame
                    // advances the beam by exactly the slice it shows, so slices tile
                    // seamlessly (no gaps or double-lit bands).
                    let forced = if self.screenshot.is_some() { Some(1.0 / 60.0) } else { None };
                    let (nf, phase, w, frame_dt) = self.scan_clock.step(real_dt, slow, forced);
                    self.sim.advance(frame_dt as f64 / slow as f64);
                    scan_step = (phase, w, frame_dt);
                    nf || self.frames < 2
                } else {
                    self.sim.advance(real_dt as f64) || self.frames < 2
                };
                let show_mpv_install_card = self.mpv_bootstrap.is_busy()
                    && self.web_player.is_none()
                    && self.retro_player.is_none()
                    && self.capture_player.is_none()
                    && self.terminal_player.is_none();
                let mut fi = if new_field {
                    // Authentic 1990s Prevue Cable Guide & standby test card broadcast: always output
                    // 480i while open so text stays crisp even on 240p presets.
                    if (self.guide.active || show_mpv_install_card) && !self.s.interlaced {
                        let mut hi_s = self.s.clone();
                        hi_s.interlaced = true;
                        self.sim.field(&hi_s, view, real_dt)
                    } else {
                        self.sim.field(&self.s, view, real_dt)
                    }
                } else {
                    let mut f = self.last_fi.clone();
                    f.new_field = false;
                    f.u.view = view;
                    f
                };
                // glass blur radii in quarter-resolution pixels
                let px_per_face = rect.height() * ppp / (2.0 * h);
                let mm = 2.0 / (self.s.screen_inches * 25.4 * 0.6);
                fi.u.diffuse_sigma_px = (0.9 * mm * px_per_face / 4.0).clamp(0.3, 30.0);
                fi.u.halation_sigma_px = (9.0 * mm * px_per_face / 4.0).clamp(0.8, 60.0);
                // rolling scan: how much beam time this displayed frame covers
                fi.u.scan = effective_rolling as i32;
                if effective_rolling {
                    let (phase, w, frame_dt) = scan_step;
                    fi.u.scan_phase = phase;
                    fi.u.scan_w = w;
                    fi.u.tau_fast = [self.s.decay_ms * 3.0, self.s.decay_ms, self.s.decay_ms * 0.3]
                        .map(|ms| (ms / 1000.0 * 59.94).max(1e-5));
                    // auto exposure like a camera: short frames are brightened up to the green decay time
                    fi.u.scan_a = (w.max(fi.u.tau_fast[1] * 1.5)).min(1.0) * self.s.scan_exposure;
                    fi.u.eye_k_frame = if self.s.eye_ms <= 0.5 { 1.0 } else { 1.0 - (-(frame_dt * 1000.0) / self.s.eye_ms).exp() };
                }
                if self.splash.is_active() {
                    if resp.clicked() && !overlay_active {
                        self.splash.skip();
                        self.reset_trails = true;
                        if self.startup_dest_pending || self.open_guide_on_connect {
                            self.apply_startup_destination();
                        } else {
                            self.sim.switch_channel();
                        }
                    }
                }
                fi.badge = None;
                if self.splash.is_active() {
                    let hint = if self.mpv_bootstrap.is_busy() {
                        Some("INSTALLING VIDEO ENGINE...")
                    } else if self.splash_waiting_for_sources() {
                        match self.app_cfg.startup_dest {
                            StartupDestination::LastWatched => Some("TUNING LAST WATCHED..."),
                            StartupDestination::Channel => Some("TUNING STARTUP CHANNEL..."),
                            _ => Some("LOADING GUIDE..."),
                        }
                    } else {
                        None
                    };
                    fi.image = Some(self.splash.render(hint));
                    fi.u.pattern = Pattern::Image.id();
                } else if show_mpv_install_card {
                    let anim_t = self.fs_since.elapsed().as_secs_f32();
                    fi.image = Some(self.mpv_bootstrap.render_install_card(anim_t));
                    fi.u.pattern = Pattern::Image.id();
                } else if self.guide.active && self.has_channels() {
                    // Ensure episodes for all visible rows & artwork for the highlighted channel are fetched
                    let (needed_sids, sel_art_provider, sel_art_id) =
                        if let Some((pch_num, sel_idx)) = self.guide.picker_selected() {
                            if let Some(pch) = self.channel_by_number(pch_num).cloned() {
                                let items = self.guide_picker_items(pch_num);
                                self.guide.clamp_picker(items.len());
                                let mut sids = Vec::new();
                                if pch.provider_id == "jellyfin" || pch.provider_id == "plex" {
                                    if let ChannelKind::Series { series_id, loaded_episodes: false, .. } = &pch.kind {
                                        sids.push((pch.provider_id.clone(), series_id.clone()));
                                    }
                                }
                                let art = items
                                    .get(sel_idx)
                                    .map(|m| m.artwork_id.clone())
                                    .filter(|a| !a.is_empty())
                                    .unwrap_or_else(|| pch.artwork_id.clone());
                                (sids, pch.provider_id.clone(), art)
                            } else {
                                self.guide.close_picker();
                                (Vec::new(), String::new(), String::new())
                            }
                        } else {
                            let vis_len = self.guide_visible_channels().len();
                            self.guide.clamp_selection(vis_len);
                            let vis = self.guide_visible_channels();
                            let mut sids = Vec::new();
                            for row in 0..6 {
                                if let Some(ch) = vis.get(self.guide.scroll_row + row) {
                                    if ch.provider_id == "jellyfin" || ch.provider_id == "plex" {
                                        if let ChannelKind::Series { series_id, loaded_episodes: false, .. } = &ch.kind {
                                            sids.push((ch.provider_id.clone(), series_id.clone()));
                                        }
                                    }
                                }
                            }
                            let (prov, art) = vis
                                .get(self.guide.selected_idx)
                                .map(|ch| (ch.provider_id.clone(), ch.preview_info(chrono::Utc::now().timestamp()).3))
                                .unwrap_or_default();
                            (sids, prov, art)
                        };
                    for (prov, sid) in needed_sids {
                        if prov == "jellyfin" {
                            self.jellyfin.ensure_series_episodes(&sid);
                        } else if prov == "plex" {
                            self.plex.ensure_series_episodes(&sid);
                        }
                    }
                    let art_img = self.request_channel_artwork(&sel_art_provider, &sel_art_id);
                    let now_lbl = self.big_watch().map(|w| {
                        format!("NOW: CH {:02} {}", w.channel_number, w.callsign)
                    });
                    let active_id = self.big_watch().map(|w| w.item_id.clone());
                    let picker_ch = self.guide.picker_channel().and_then(|n| self.channel_by_number(n).cloned());
                    if picker_ch.is_some() {
                        self.guide.cached_items = self.offline_cache.index.entries.keys().cloned().collect();
                        self.guide.caching_items.clear();
                        if let Some(a) = &self.offline_cache.active {
                            self.guide.caching_items.insert(a.job.item_id.clone());
                        }
                        for q in &self.offline_cache.queue {
                            self.guide.caching_items.insert(q.item_id.clone());
                        }
                    }
                    let vis = provider::filter_visible_channels(
                        &self.lineup,
                        self.jellyfin.cfg.favorites_only,
                        &self.jellyfin.cfg.filter_text,
                    );
                    let live_vid = if self.pip_is_big() {
                        self.pip_image.as_ref().map(|(_, f)| f)
                    } else {
                        self.video_image.as_ref().map(|(_, f)| f)
                    };
                    let guide_frame = self.guide.render(
                        &vis,
                        picker_ch.as_ref(),
                        active_id.as_deref(),
                        live_vid,
                        now_lbl.as_deref(),
                        art_img.as_ref(),
                        &self.app_cfg.favorite_channels,
                        &self.app_cfg.favorite_items,
                    );
                    fi.image = Some(guide_frame);
                    fi.u.pattern = Pattern::Image.id();
                } else if self.seamless_transition {
                    // Smooth broadcast fade-to-black between consecutive videos on the same channel
                    let fade_out = (1.0 - self.seamless_started_at.elapsed().as_secs_f32() / 0.35).clamp(0.0, 1.0);
                    if fade_out > 0.01 && self.seamless_outgoing_frame.is_some() {
                        fi.image = self.seamless_outgoing_frame.clone();
                        fi.u.contrast *= fade_out;
                        fi.u.brightness *= fade_out;
                    } else {
                        fi.image = None;
                        fi.u.pattern = Pattern::FlatField.id();
                        fi.u.flat = [0.0, 0.0, 0.0];
                    }
                    fi.badge = self.current_active_badge();
                } else if tuning_static {
                    fi.image = None;
                    fi.u.pattern = Pattern::FlatField.id();
                    fi.u.flat = [0.16, 0.16, 0.16];
                } else if let Some((tt_mode, tt_status, tt_kind)) = self.teletext_status() {
                    let ch_num = self.pending_tune_channel.or(self.current_channel);
                    let (callsign, title, subtitle) = if let Some(w) = &self.active_watch {
                        let ch_name = self
                            .channel_by_number(w.channel_number)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| w.callsign.clone());
                        (w.callsign.clone(), ch_name, w.title.clone())
                    } else if let Some(ch) = ch_num.and_then(|n| self.channel_by_number(n)) {
                        (ch.callsign.clone(), ch.name.clone(), String::new())
                    } else {
                        (String::new(), self.video_name.clone(), String::new())
                    };
                    let host = teletext::extract_source_host(&self.video_url);
                    let elapsed = self.tune_started_at.elapsed().as_secs_f32();
                    let tt_frame = self.teletext.render(&TeletextInfo {
                        mode: tt_mode,
                        channel_number: ch_num,
                        callsign: &callsign,
                        title: &title,
                        subtitle: &subtitle,
                        source_kind: tt_kind,
                        source_host: &host,
                        status_line: &tt_status,
                        elapsed_secs: elapsed,
                    });
                    fi.image = Some(tt_frame);
                    fi.u.pattern = Pattern::Image.id();
                } else {
                    if self.pip_player.is_some() {
                        let main_img = if self.s.pattern == Pattern::Video {
                            self.video_image.as_ref()
                        } else {
                            self.image.as_ref()
                        };
                        let pip_img = self.pip_image.as_ref();
                        let (big, small) = if self.pip_swapped {
                            (pip_img, main_img)
                        } else {
                            (main_img, pip_img)
                        };
                        let key = (
                            big.map(|(id, _)| *id).unwrap_or(0),
                            small.map(|(id, _)| *id).unwrap_or(0),
                            self.pip_corner,
                            self.pip_large,
                            self.pip_swapped,
                        );
                        let need_recomp = self
                            .pip_comp_cache
                            .as_ref()
                            .map(|(k, _)| *k != key)
                            .unwrap_or(true);
                        if need_recomp {
                            let label = if self.pip_swapped {
                                self.active_watch
                                    .as_ref()
                                    .map(|w| format!("CH {:02} {}", w.channel_number, w.callsign))
                                    .or_else(|| {
                                        self.pending_after_stinger
                                            .as_ref()
                                            .map(|t| format!("CH {:02} {}", t.channel_number, t.callsign))
                                    })
                            } else {
                                self.pip_watch
                                    .as_ref()
                                    .map(|w| format!("CH {:02} {}", w.channel_number, w.callsign))
                                    .or_else(|| {
                                        self.pip_pending_after_stinger
                                            .as_ref()
                                            .map(|t| format!("CH {:02} {}", t.channel_number, t.callsign))
                                    })
                            };
                            let comp = victr_core::pip::composite_pip_frame(
                                big.map(|(_, f)| f.as_ref()),
                                small.map(|(_, f)| f.as_ref()),
                                self.pip_corner,
                                self.pip_large,
                                label.as_deref(),
                            );
                            self.image_counter += 1;
                            self.pip_comp_cache = Some((key, (self.image_counter, Arc::new(comp))));
                        }
                        fi.image = self.pip_comp_cache.as_ref().map(|(_, img)| img.clone());
                        if self.s.pattern != Pattern::Video {
                            fi.u.pattern = Pattern::Image.id();
                        }
                        fi.badge = if self.s.pattern == Pattern::Video || self.pip_swapped {
                            self.current_active_badge()
                        } else {
                            None
                        };
                    } else {
                        if self.s.pattern == Pattern::Video && self.video_raw_composite.is_some() {
                            // Direct bare-metal 910×263 NTSC composite wire (240p progressive)!
                            fi.raw_composite = self.video_raw_composite.clone();
                            fi.u.interlaced = 0;
                            fi.image = None;
                            fi.badge = None;
                        } else {
                            fi.image = if self.s.pattern == Pattern::Video { self.video_image.clone() } else { self.image.clone() };
                            fi.badge = if self.s.pattern == Pattern::Video { self.current_active_badge() } else { None };
                            fi.force_43_fill = self.terminal_player.is_some();
                        }
                    }
                    if let Some(ref bleed) = self.bleed_overlay {
                        if bleed.is_finished() {
                            self.bleed_overlay = None;
                        } else {
                            let env = bleed.envelope();
                            let glow = bleed.afterglow_envelope();
                            if let Some((_, ref base_img)) = fi.image {
                                let comp = bleed.composite_onto(base_img);
                                self.image_counter += 1;
                                fi.image = Some((self.image_counter, comp));
                            }
                            // Boost 60-cycle hum & RF interference only during the violent flash;
                            // during the post-flash tail, gently feed the Red Anomaly phosphor bloom!
                            fi.u.noise = (fi.u.noise + env * 0.09).min(0.45);
                            fi.u.interf_amp = (fi.u.interf_amp + env * 0.68).min(1.0);
                            fi.u.hum = (fi.u.hum + env * 0.85).min(1.0);
                            fi.u.anomaly_glow = (fi.u.anomaly_glow + glow * 0.65).min(2.0);
                        }
                    }
                    if let Some(t0) = self.seamless_fade_in_at {
                        let fade_in = (t0.elapsed().as_secs_f32() / 0.40).clamp(0.0, 1.0);
                        fi.u.contrast *= fade_in;
                        fi.u.brightness *= fade_in;
                        if fade_in >= 1.0 {
                            self.seamless_fade_in_at = None;
                        }
                    }
                }
                fi.osd = if self.terminal_player.is_some() {
                    None
                } else {
                    self.osd.render()
                };
                fi.quality = self.app_cfg.quality_mode;
                if new_field {
                    fi.clear_burn = std::mem::take(&mut self.clear_burn);
                    fi.burn_now = std::mem::take(&mut self.burn_now);
                    fi.reset_trails = std::mem::take(&mut self.reset_trails);
                }
                self.last_fi = fi.clone();
                self.last_fi.clear_burn = false;
                self.last_fi.burn_now = false;
                self.last_fi.reset_trails = false;
                frame_fi = fi;

                if let Some(e) = &self.gpu_error {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("Graphics problem:\n{e}"),
                        egui::FontId::monospace(12.0),
                        Color32::from_rgb(240, 120, 100),
                    );
                }
                if self.fullscreen {
                    let idle = self.last_pointer_move.elapsed().as_secs_f32();
                    let since = self.fs_since.elapsed().as_secs_f32();
                    // short hint after entering, and whenever the mouse moves
                    let show = since < 3.0 || idle < 2.0;
                    if show {
                        let a = (1.0 - (idle.min(since) - 1.5).max(0.0) / 1.5).clamp(0.0, 1.0);
                        let text = "F11 or Esc: leave fullscreen   ·   scroll: zoom   ·   double-click: reset";
                        let pos = vis_rect.center_bottom() + egui::vec2(0.0, -24.0);
                        let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(14.0), Color32::from_gray(220));
                        let bg = egui::Rect::from_center_size(pos, galley.size() + egui::vec2(24.0, 12.0));
                        ui.painter().rect_filled(bg, 8.0, Color32::from_black_alpha((170.0 * a) as u8));
                        ui.painter().text(
                            pos,
                            egui::Align2::CENTER_CENTER,
                            text,
                            egui::FontId::proportional(14.0),
                            Color32::from_white_alpha((220.0 * a) as u8),
                        );
                    }
                    if idle > 2.0 && self.tv_hovered {
                        ctx.set_cursor_icon(egui::CursorIcon::None);
                    }
                }
                if let Some((ref msg, when)) = self.status_toast {
                    let age = when.elapsed().as_secs_f32();
                    if age < 2.6 {
                        let a = (1.0 - (age - 1.8).max(0.0) / 0.8).clamp(0.0, 1.0);
                        let pos = vis_rect.center_top() + egui::vec2(0.0, 26.0);
                        let galley = ui.painter().layout_no_wrap(msg.clone(), egui::FontId::proportional(13.5), Color32::from_rgb(245, 210, 145));
                        let bg = egui::Rect::from_center_size(pos, galley.size() + egui::vec2(22.0, 10.0));
                        ui.painter().rect_filled(bg, 6.0, Color32::from_rgba_unmultiplied(24, 22, 19, (215.0 * a) as u8));
                        ui.painter().rect_stroke(
                            bg,
                            6.0,
                            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(186, 142, 82, (200.0 * a) as u8)),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().text(
                            pos,
                            egui::Align2::CENTER_CENTER,
                            msg,
                            egui::FontId::proportional(13.5),
                            Color32::from_rgba_unmultiplied(245, 220, 170, (245.0 * a) as u8),
                        );
                    } else {
                        self.status_toast = None;
                    }
                }
                if !self.sim.power_on && self.quitting_since.is_none() {
                    ui.painter().text(
                        rect.left_bottom() + egui::vec2(12.0, -12.0),
                        egui::Align2::LEFT_BOTTOM,
                        "Power is off — press Power on",
                        egui::FontId::proportional(13.0),
                        Color32::from_gray(120),
                    );
                }
            });

        // Slide-in right quick menu & translucent pull handle (works in both windowed and fullscreen)
        if central_rect.width() > 0.0 && central_rect.height() > 0.0 {
            let max_w = (central_rect.width() - 260.0).max(270.0).min(420.0);
            let drawer_w = self.sidebar_width.clamp(270.0, max_w);
            let drawer_x = central_rect.right() - drawer_w * eased;

            let tab_w = 24.0;
            let tab_h = 92.0;
            let tab_top = central_rect.center().y - tab_h * 0.5;
            let tab_bottom = tab_top + tab_h;

            // Handle fades in smoothly when the mouse moves (or while the service panel is open)
            // and slowly fades completely away once the mouse goes idle.
            let pointer_idle = self.last_pointer_move.elapsed().as_secs_f32();
            let drawer_visible = self.sidebar_open || self.sidebar_anim > 0.01;
            let show_handle = drawer_visible || (!self.floating_tv && pointer_idle < 2.0 && !self.save_preset_open);
            let vis_target = if show_handle { 1.0 } else { 0.0 };
            let vis_step = dt_ui / if show_handle { 0.18 } else { 1.4 };
            if self.handle_vis < vis_target {
                self.handle_vis = (self.handle_vis + vis_step).min(vis_target);
            } else if self.handle_vis > vis_target {
                self.handle_vis = (self.handle_vis - vis_step).max(vis_target);
            }
            let vis_eased = self.handle_vis * self.handle_vis * (3.0 - 2.0 * self.handle_vis);

            let near_handle = ptr_pos.is_some_and(|p| {
                p.x >= drawer_x - tab_w - 36.0
                    && p.x <= drawer_x + 8.0
                    && p.y >= central_rect.top()
                    && p.y <= central_rect.bottom()
            });
            let highlight_handle = drawer_visible || (near_handle && show_handle && !self.save_preset_open);
            let h_target = if highlight_handle { 1.0 } else { 0.0 };
            let h_step = dt_ui / if highlight_handle { 0.14 } else { 0.24 };
            if self.handle_anim < h_target {
                self.handle_anim = (self.handle_anim + h_step).min(h_target);
            } else if self.handle_anim > h_target {
                self.handle_anim = (self.handle_anim - h_step).max(h_target);
            }
            let handle_eased = 1.0 - (1.0 - self.handle_anim).powi(3);
            let handle_alpha = (0.35 + 0.65 * handle_eased) * vis_eased;

            // Animated service panel drawer
            if self.sidebar_anim > 0.005 {
                let drawer_rect = egui::Rect::from_min_size(egui::pos2(drawer_x, central_rect.top()), egui::vec2(drawer_w, central_rect.height()));
                // Subtle drop shadow along the left edge of the drawer
                let shadow_layer = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("controls_drawer_shadow")));
                for i in 0..6 {
                    let w = 4.0;
                    let x0 = drawer_rect.left() - (i as f32 + 1.0) * w;
                    let alpha = ((6 - i) as f32 * 15.0 * eased) as u8;
                    shadow_layer.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(x0, drawer_rect.top()), egui::vec2(w, drawer_rect.height())),
                        0.0,
                        Color32::from_black_alpha(alpha),
                    );
                }

                // Left-edge resize grip (split above & below the pull handle so clicks never collide)
                let mut resizing = false;
                for (tag, y0, y1) in [
                    ("controls_drawer_resize_top", drawer_rect.top(), (tab_top - 4.0).max(drawer_rect.top())),
                    ("controls_drawer_resize_bot", (tab_bottom + 4.0).min(drawer_rect.bottom()), drawer_rect.bottom()),
                ] {
                    if y1 > y0 + 2.0 {
                        egui::Area::new(egui::Id::unique(tag))
                            .order(egui::Order::Tooltip)
                            .fixed_pos(egui::pos2(drawer_rect.left() - 3.0, y0))
                            .interactable(true)
                            .show(&ctx, |ui| {
                                let (_, rresp) = ui.allocate_exact_size(egui::vec2(7.0, y1 - y0), egui::Sense::drag());
                                if rresp.hovered() || rresp.dragged() {
                                    ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                                }
                                if rresp.dragged() {
                                    resizing = true;
                                    self.sidebar_width = (self.sidebar_width - rresp.drag_delta().x).clamp(270.0, max_w);
                                    self.reset_trails = true;
                                }
                            });
                    }
                }
                self.sidebar_resizing = resizing;

                let visible_drawer_rect = drawer_rect.intersect(central_rect);
                egui::Area::new(egui::Id::unique("controls_drawer"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(drawer_rect.min)
                    .constrain(false)
                    .interactable(true)
                    .show(&ctx, |ui| {
                        ui.set_clip_rect(visible_drawer_rect);
                        ui.scope_builder(egui::UiBuilder::new().max_rect(drawer_rect), |ui| {
                            self.sidebar_contents(ui);
                        });
                    });
            } else {
                self.sidebar_resizing = false;
            }

            // Retro walnut & brushed-metal pull handle: fades in on mouse movement or while open,
            // and melts completely away once the mouse idles; clicking toggles open/closed.
            // Drawn on Order::Tooltip so clicking inside the drawer can never occlude the handle!
            if vis_eased > 0.004 {
                let tab_x = (drawer_x - tab_w).max(central_rect.left());
                let tab_pos = egui::pos2(tab_x, tab_top);
                egui::Area::new(egui::Id::unique("controls_pull_tab"))
                    .order(egui::Order::Tooltip)
                    .fixed_pos(tab_pos)
                    .constrain(false)
                    .interactable(true)
                    .show(&ctx, |ui| {
                        ui.set_clip_rect(central_rect);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(tab_w, tab_h), egui::Sense::click());
                        let hot = resp.hovered() && show_handle;
                        if hot {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let a = if hot { vis_eased } else { handle_alpha };
                        let fade = |c: Color32| {
                            Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * a) as u8)
                        };
                        let rounding = egui::CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 };
                        let wood_bg = fade(if hot {
                            Color32::from_rgb(92, 54, 30)
                        } else {
                            Color32::from_rgb(66, 39, 21)
                        });
                        let stroke = fade(if hot {
                            Color32::from_rgb(232, 168, 86)
                        } else {
                            Color32::from_rgb(142, 128, 106)
                        });
                        ui.painter().rect_filled(rect, rounding, wood_bg);
                        let plate = egui::Rect::from_min_max(
                            rect.min + egui::vec2(3.0, 4.0),
                            rect.max - egui::vec2(0.0, 4.0),
                        );
                        ui.painter().rect_filled(
                            plate,
                            egui::CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
                            fade(if hot { Color32::from_rgb(56, 52, 46) } else { Color32::from_rgb(40, 38, 35) }),
                        );
                        ui.painter().rect_stroke(rect, rounding, egui::Stroke::new(1.1, stroke), egui::StrokeKind::Inside);
                        let c = plate.center();
                        let ridge_col = fade(Color32::from_rgb(112, 104, 90));
                        for &dy in &[-24.0f32, -19.0, 19.0, 24.0] {
                            ui.painter().line_segment(
                                [egui::pos2(plate.left() + 4.0, c.y + dy), egui::pos2(plate.right() - 4.0, c.y + dy)],
                                egui::Stroke::new(1.0, ridge_col),
                            );
                        }
                        let arrow_col = fade(if hot { Color32::from_rgb(248, 186, 92) } else { Color32::from_rgb(214, 200, 176) });
                        let arrow_stroke = egui::Stroke::new(2.0, arrow_col);
                        if self.sidebar_open {
                            // ">" chevron to close
                            ui.painter().line_segment([c + egui::vec2(-3.0, -6.0), c + egui::vec2(3.0, 0.0)], arrow_stroke);
                            ui.painter().line_segment([c + egui::vec2(3.0, 0.0), c + egui::vec2(-3.0, 6.0)], arrow_stroke);
                        } else {
                            // "<" chevron to open
                            ui.painter().line_segment([c + egui::vec2(3.0, -6.0), c + egui::vec2(-3.0, 0.0)], arrow_stroke);
                            ui.painter().line_segment([c + egui::vec2(-3.0, 0.0), c + egui::vec2(3.0, 6.0)], arrow_stroke);
                        }
                        let tip = if self.sidebar_open {
                            "Close service panel"
                        } else {
                            "Open service panel"
                        };
                        if resp.on_hover_text(tip).clicked() {
                            self.sidebar_open = !self.sidebar_open;
                        }
                    });
            }
        } else {
            self.sidebar_resizing = false;
        }

        // Auto-hiding mini pill when hovering in borderless Floating TV mode
        let over_prev_pill = self
            .float_bar_rect
            .is_some_and(|r| ptr_pos.is_some_and(|p| r.expand(12.0).contains(p)));
        self.float_bar_rect = None;
        if self.floating_tv && !self.save_preset_open {
            let idle = if over_prev_pill { 0.0 } else { self.last_pointer_move.elapsed().as_secs_f32() };
            if idle < 2.2 {
                let fade_a = if idle > 1.7 { ((2.2 - idle) / 0.5).clamp(0.0, 1.0) } else { 1.0 };
                let bg = Color32::from_rgba_unmultiplied(18, 20, 24, (215.0 * fade_a) as u8);
                let stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(92, 98, 112, (200.0 * fade_a) as u8));
                let area = egui::Area::new(egui::Id::unique("victr_floating_hud_pill"))
                    .anchor(egui::Align2::CENTER_TOP, [0.0, 10.0])
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        egui::Frame::NONE
                            .fill(bg)
                            .stroke(stroke)
                            .corner_radius(egui::CornerRadius::same(14))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if ui
                                        .add(egui::Button::new(RichText::new("Remote").small()).selected(self.remote_open))
                                        .on_hover_text("Toggle TV Remote (?)")
                                        .clicked()
                                    {
                                        self.remote_open = !self.remote_open;
                                    }
                                    if ui
                                        .add(egui::Button::new(RichText::new("Guide").small()).selected(self.guide.active))
                                        .on_hover_text("Toggle Cable Guide (G)")
                                        .clicked()
                                    {
                                        self.toggle_guide();
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Pin").small())
                                                .selected(self.app_cfg.floating_always_on_top),
                                        )
                                        .on_hover_text("Toggle Always on Top")
                                        .clicked()
                                    {
                                        self.app_cfg.floating_always_on_top = !self.app_cfg.floating_always_on_top;
                                        self.pending_always_on_top = Some(self.app_cfg.floating_always_on_top);
                                        let _ = settings::save_app_config(&self.app_cfg);
                                    }
                                    if ui
                                        .add(egui::Button::new(RichText::new("Settings").small()).selected(self.settings_open))
                                        .on_hover_text("Open Settings")
                                        .clicked()
                                    {
                                        self.settings_open = !self.settings_open;
                                    }
                                    if ui
                                        .button(RichText::new("Dock").small().color(Color32::from_rgb(248, 206, 128)))
                                        .on_hover_text("Exit Floating TV mode back to normal window (Alt+F or Esc)")
                                        .clicked()
                                    {
                                        self.set_floating_tv(false);
                                    }
                                });
                            });
                    });
                self.float_bar_rect = Some(area.response.rect);
            }
        }

        // Floating tabbed full-controls window, clickable TV Remote, LAN Phone QR & Welcome guide
        self.poll_phone_remote(&ctx);
        self.show_settings_window(&ctx);
        self.show_remote_window(&ctx);
        self.show_phone_qr_window(&ctx);
        self.show_welcome_window(&ctx);

        // Save-preset modal dialog
        if self.save_preset_open {
            let mut open = self.save_preset_open;
            let mut close_now = false;
            egui::Window::new("Save preset")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.set_min_width(300.0);
                    ui.label("Save your current CRT, signal, VCR, and room settings as a reusable preset.");
                    ui.add_space(6.0);
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.preset_name_input)
                            .hint_text("e.g. Sony Trinitron RGB")
                            .desired_width(290.0),
                    );
                    if self.save_preset_focus {
                        te.request_focus();
                        self.save_preset_focus = false;
                    }
                    let exists = self
                        .user_presets
                        .iter()
                        .any(|p| p.name.eq_ignore_ascii_case(self.preset_name_input.trim()));
                    if exists {
                        ui.label(RichText::new("A saved preset with this name already exists and will be updated.").small().color(Color32::from_rgb(235, 175, 100)));
                    }
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.save_as_default, "Set as default startup profile");
                    if !self.preset_msg.is_empty() {
                        ui.colored_label(Color32::from_rgb(235, 130, 100), &self.preset_msg);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let save_label = if exists { "Overwrite preset" } else { "Save preset" };
                        if ui.button(save_label).clicked() || enter {
                            let name = self.preset_name_input.clone();
                            let make_def = self.save_as_default;
                            if self.save_current_preset(&name, make_def) {
                                close_now = true;
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close_now = true;
                        }
                    });
                });
            self.save_preset_open = open && !close_now;
        }

        // screenshot mode
        self.frames += 1;
        let mut take_screenshot = None;
        if let Some(path) = self.screenshot.clone() {
            if self.frames >= 120 && !self.shot_requested {
                self.shot_requested = true;
                take_screenshot = Some(path);
            }
        }
        ctx.request_repaint();

        FrameOutput {
            crt_rect: central_rect,
            fi: frame_fi,
            want_hdr: self.s.hdr_mode,
            prefer_pq: self.hdr_prefer_pq,
            want_transparent: self.floating_tv,
            fullscreen_cmd: self.pending_fullscreen.take(),
            floating_cmd: self.pending_floating.take(),
            always_on_top_cmd: self.pending_always_on_top.take(),
            drag_window_cmd: std::mem::take(&mut self.pending_drag_window),
            focus_cmd,
            close_cmd: self.pending_close,
            take_screenshot,
            record_frame: self.recorder.as_ref().is_some_and(|r| r.needs_frame_now())
                || self.video_out.as_ref().is_some_and(|v| v.needs_frame_now()),
            recording_active: self.recorder.is_some() || self.video_out.is_some(),
            capture_stage: if self.recorder.is_some() {
                victr_core::gpu::CaptureStage::FullCrt
            } else {
                self.video_out
                    .as_ref()
                    .map_or(victr_core::gpu::CaptureStage::FullCrt, |v| v.stage)
            },
        }
    }
}

fn hms(t: f64) -> String {
    if !t.is_finite() || t <= 0.0 {
        return "0:00".into();
    }
    let t = t as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// Computes the CRT diagonal (in inches) where each phosphor maps 1:1 onto
/// physical display pixels at 1× zoom.
pub fn pixel_perfect_screen_inches(pitch_mm: f32, mask: Mask, view_h_px: f32, view_half_1x: f32) -> f32 {
    let target_px_per_pitch = match mask {
        Mask::ApertureGrille | Mask::SlotMask | Mask::None => 3.0,
        Mask::ShadowMask => 3.0 * 3.0f32.sqrt(),
    };
    let inches = (pitch_mm * view_h_px) / (15.24 * view_half_1x.max(1e-3) * target_px_per_pitch);
    inches.clamp(4.0, 48.0)
}

/// Beam clock for the rolling scan, locked to the display refresh.
///
/// Raw frame times measured by the app are noisy (compositor and vsync jitter),
/// while the monitor actually shows frames at a steady rate. Using the noisy
/// times made each frame's slice of the sweep a different size than the slice
/// the beam really advanced, so bands were occasionally lit twice or skipped:
/// a periodic flicker. Here every frame advances the beam by a whole number of
/// refresh periods (normally one; more after a dropped frame), and the slice
/// shown is exactly that advance, carried across field boundaries without loss.
#[derive(Default)]
pub struct ScanClock {
    phase: f64,
    recent: std::collections::VecDeque<f32>,
    locked_hz: Option<f32>,
    monitor_hz: Option<f32>,
}

impl ScanClock {
    pub fn set_monitor_hz(&mut self, hz: Option<f32>) {
        self.monitor_hz = hz.filter(|h| h.is_finite() && *h >= 24.0 && *h <= 1000.0);
    }

    /// Returns (new field started, beam phase 0..1, slice width in fields, frame time).
    pub fn step(&mut self, real_dt: f32, slow: f32, forced_period: Option<f32>) -> (bool, f32, f32, f32) {
        let period = match forced_period {
            Some(p) => p,
            None => {
                if real_dt > 0.0005 && real_dt < 0.1 {
                    self.recent.push_back(real_dt);
                    if self.recent.len() > 121 {
                        self.recent.pop_front();
                    }
                }
                if self.recent.len() < 8 {
                    // Use the OS-reported monitor refresh rate immediately on startup
                    1.0 / self.monitor_hz.unwrap_or(60.0)
                } else {
                    // Trimmed mean of recent frame times (ignores dropped frames and
                    // timing spikes), then snap to the monitor rate or a standard refresh rate.
                    let mut v: Vec<f32> = self.recent.iter().copied().collect();
                    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let cut = v.len() / 10;
                    let keep = &v[cut..v.len() - cut];
                    let mean = keep.iter().sum::<f32>() / keep.len().max(1) as f32;
                    let est_hz = 1.0 / mean.clamp(1.0 / 1000.0, 0.1);
                    const RATES: [f32; 18] = [
                        50.0, 59.94, 60.0, 72.0, 75.0, 90.0, 100.0, 119.88, 120.0, 138.0, 144.0, 165.0, 175.0, 180.0,
                        200.0, 240.0, 360.0, 480.0,
                    ];
                    // stay locked to the current standard rate unless timing clearly moved away
                    if let Some(l) = self.locked_hz {
                        if (est_hz / l - 1.0).abs() < 0.12 {
                            return self.advance(real_dt, 1.0 / l, slow, false);
                        }
                        self.locked_hz = None;
                    }
                    let mut best = est_hz;
                    let mut best_err = 0.06;
                    if let Some(mh) = self.monitor_hz {
                        let e = (est_hz / mh - 1.0).abs();
                        if e < best_err {
                            best_err = e;
                            best = mh;
                            self.locked_hz = Some(mh);
                        }
                    }
                    for r in RATES {
                        let e = (est_hz / r - 1.0).abs();
                        if e < best_err {
                            best_err = e;
                            best = r;
                            self.locked_hz = Some(r);
                        }
                    }
                    1.0 / best
                }
            }
        };
        self.advance(real_dt, period, slow, forced_period.is_some())
    }

    fn advance(&mut self, real_dt: f32, period: f32, slow: f32, forced: bool) -> (bool, f32, f32, f32) {
        // Whole refresh periods only: hold steady at 1 period across normal compositor
        // jitter (up to 1.65x period), and catch up cleanly on genuine dropped frames.
        let steps = if forced || real_dt < period * 1.65 {
            1.0
        } else {
            (real_dt / period).round().clamp(1.0, 8.0)
        };
        let frame_dt = steps * period;
        let adv = frame_dt as f64 * 59.94 / slow as f64;
        self.phase += adv;
        let mut new_field = false;
        if self.phase >= 1.0 {
            self.phase = self.phase.fract();
            new_field = true;
        }
        (new_field, self.phase as f32, adv.min(1.0) as f32, frame_dt)
    }
}

#[cfg(test)]
mod scan_clock_tests {
    use super::ScanClock;

    #[test]
    fn slices_tile_under_jitter_at_240hz() {
        let mut c = ScanClock::default();
        let mut seed = 12345u64;
        let mut prev_phase = 0.0f64;
        let mut total_w = 0.0f64;
        let mut fields = 0u32;
        let mut widths = Vec::new();
        for i in 0..2400 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let jitter = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.0025; // ±1.25 ms noise
            let dt = 1.0 / 240.0 + jitter;
            let (nf, phase, w, _) = c.step(dt, 1.0, None);
            if i > 200 {
                // the slice must start exactly where the previous one ended
                let start = (phase as f64 - w as f64).rem_euclid(1.0);
                let gap = (start - prev_phase).rem_euclid(1.0);
                assert!(gap < 1e-4 || gap > 1.0 - 1e-4, "gap {gap} at frame {i}");
                total_w += w as f64;
                widths.push(w);
                if nf {
                    fields += 1;
                }
            }
            prev_phase = phase as f64;
        }
        // every frame shows the same slice size despite the noisy timings
        let mut uniq: Vec<i32> = widths.iter().map(|w| (w * 100000.0) as i32).collect(); uniq.sort(); uniq.dedup(); println!("distinct widths x1e5: {:?} first-bad {:?}", uniq, widths.iter().position(|w| (*w - 0.24975).abs() > 1e-3));
        let wmin = widths.iter().cloned().fold(1.0f32, f32::min);
        let wmax = widths.iter().cloned().fold(0.0f32, f32::max);
        assert!(wmax - wmin < 1e-3, "slice sizes vary: {wmin}..{wmax}");
        assert!((total_w - fields as f64).abs() < 1.5);
    }

    #[test]
    fn pixel_perfect_screen_size_matches_exact_triad_pitch() {
        use super::pixel_perfect_screen_inches;
        use crate::settings::Mask;
        let view_h_px = 1080.0f32;
        let view_half_1x = 1.26f32;
        let pitch_mm = 0.62f32;
        let inches = pixel_perfect_screen_inches(pitch_mm, Mask::SlotMask, view_h_px, view_half_1x);
        let pitch_face = pitch_mm * (2.0 / (inches * 25.4 * 0.6));
        let pxw = 2.0 * view_half_1x / view_h_px;
        let px_per_triad = pitch_face / pxw;
        assert!((px_per_triad - 3.0).abs() < 1e-4, "expected 3.0 px/triad, got {px_per_triad}");

        let inches_sm = pixel_perfect_screen_inches(pitch_mm, Mask::ShadowMask, view_h_px, view_half_1x);
        let pitch_face_sm = pitch_mm * (2.0 / (inches_sm * 25.4 * 0.6));
        let d_px = (pitch_face_sm / 3.0f32.sqrt()) / pxw;
        assert!((d_px - 3.0).abs() < 1e-4, "expected 3.0 px/dot spacing, got {d_px}");
    }
}
