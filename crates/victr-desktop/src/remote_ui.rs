//! Tactile skeuomorphic floating TV Remote Control with swappable hardware themes.
//!
//! Rendered directly with `egui::Painter` (zero external image assets) as a frameless,
//! draggable handheld remote featuring:
//! - Five skeuomorphic hardware themes (`Sorry '90s` classic boxy black Sony-style remote,
//!   `70s Woodgrain`, `2000s Silver`, `Studio PVM`, and translucent `Atomic '98` with visible
//!   internal PCB traces) plus `Basic` (handled by the compact UI window)
//! - Top IR emitter ruby lens with a live flashing IR transmit LED on every button press
//! - Tactile 3D rubber/plastic keys with recessed wells, specular rims, and press-down depth
//! - Continuous vertical VOL / CH rocker paddles and a circular D-Pad navigation ring + OK dome
//! - Crisp geometric VCR transport icons (RW, Play/Pause, FF, Restart)

use std::time::Instant;

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use victr_core::settings::RemoteTheme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RemoteAction {
    Close,
    CycleTheme(i32),
    TogglePhoneQr,
    Power,
    Mute,
    Info,
    Digit(char),
    Favorite,
    Ok,
    Guide,
    List,
    Search,
    VolDelta(f32),
    ChDelta(i32),
    NavUp,
    NavDown,
    NavLeft,
    NavRight,
    VcrRewind,
    VcrPlayPause,
    VcrFastForward,
    Restart,
    PrevEpisode,
    NextEpisode,
    ToggleSeen,
    CycleAudio,
    CycleSub,
    LastChannel,
    TogglePip,
    PipSwap,
    PipMove,
    ToggleCrop,
    PixelPerfect,
    Degauss,
    ToggleFullscreen,
    Whack,
}

#[derive(Clone, Copy, Debug)]
pub struct RemoteViewState {
    pub theme: RemoteTheme,
    pub power_on: bool,
    pub muted: bool,
    pub guide_active: bool,
    pub pip_active: bool,
    pub crop_43: bool,
    pub chaos: bool,
    pub vcr_shuttle_speed: f32,
    pub ir_flash: f32, // 0.0..=1.0 intensity of top IR LED
}

#[derive(Clone, Copy)]
struct Palette {
    body: Color32,
    body_hi: Color32,
    body_lo: Color32,
    border: Color32,
    well: Color32,
    recess: Color32,
    key_face: Color32,
    key_hi: Color32,
    key_shadow: Color32,
    key_text: Color32,
    key_dark: Color32,
    power_face: Color32,
    power_text: Color32,
    guide_face: Color32,
    guide_text: Color32,
    accent_face: Color32,
    accent_text: Color32,
    rocker_face: Color32,
    rocker_text: Color32,
    dpad_face: Color32,
    ok_face: Color32,
    silkscreen: Color32,
    led_color: Color32,
    key_radius: f32,
    body_radius: f32,
}

fn palette_for(theme: RemoteTheme) -> Palette {
    match theme {
        RemoteTheme::Trinitron90s | RemoteTheme::Basic => Palette {
            // Classic boxy matte-black 1990s Sony-style Remote Commander ("SORRY")
            body: Color32::from_rgb(22, 23, 27),
            body_hi: Color32::from_rgb(56, 59, 66),
            body_lo: Color32::from_rgb(10, 11, 13),
            border: Color32::from_rgb(66, 70, 78),
            well: Color32::from_rgb(9, 10, 12),
            recess: Color32::from_rgb(17, 18, 22),
            key_face: Color32::from_rgb(50, 53, 60),
            key_hi: Color32::from_rgb(84, 88, 98),
            key_shadow: Color32::from_rgb(12, 13, 16),
            key_text: Color32::from_rgb(238, 240, 244),
            key_dark: Color32::from_rgb(38, 40, 46),
            power_face: Color32::from_rgb(32, 138, 72), // Iconic 90s Sony green POWER chiclet
            power_text: Color32::from_rgb(240, 255, 245),
            guide_face: Color32::from_rgb(36, 102, 174),
            guide_text: Color32::from_rgb(242, 248, 255),
            accent_face: Color32::from_rgb(184, 136, 32),
            accent_text: Color32::from_rgb(255, 248, 224),
            rocker_face: Color32::from_rgb(46, 49, 56),
            rocker_text: Color32::from_rgb(234, 237, 242),
            dpad_face: Color32::from_rgb(42, 45, 52),
            ok_face: Color32::from_rgb(64, 68, 78),
            silkscreen: Color32::from_rgb(174, 179, 190),
            led_color: Color32::from_rgb(255, 54, 44),
            key_radius: 2.5,
            body_radius: 7.0,
        },
        RemoteTheme::Woodgrain70s => Palette {
            body: Color32::from_rgb(192, 172, 130), // brushed champagne gold faceplate
            body_hi: Color32::from_rgb(228, 212, 172),
            body_lo: Color32::from_rgb(122, 102, 68),
            border: Color32::from_rgb(92, 56, 30),
            well: Color32::from_rgb(38, 24, 14),
            recess: Color32::from_rgb(162, 142, 102),
            key_face: Color32::from_rgb(66, 52, 40),
            key_hi: Color32::from_rgb(112, 92, 72),
            key_shadow: Color32::from_rgb(28, 19, 12),
            key_text: Color32::from_rgb(248, 236, 206),
            key_dark: Color32::from_rgb(52, 40, 30),
            power_face: Color32::from_rgb(206, 82, 28),
            power_text: Color32::from_rgb(255, 246, 230),
            guide_face: Color32::from_rgb(186, 134, 34),
            guide_text: Color32::from_rgb(28, 18, 8),
            accent_face: Color32::from_rgb(226, 214, 184),
            accent_text: Color32::from_rgb(42, 28, 16),
            rocker_face: Color32::from_rgb(226, 214, 184),
            rocker_text: Color32::from_rgb(42, 28, 16),
            dpad_face: Color32::from_rgb(76, 58, 44),
            ok_face: Color32::from_rgb(224, 210, 178),
            silkscreen: Color32::from_rgb(58, 38, 20),
            led_color: Color32::from_rgb(255, 118, 36),
            key_radius: 3.0,
            body_radius: 14.0,
        },
        RemoteTheme::Silver2000s => Palette {
            body: Color32::from_rgb(186, 192, 202),
            body_hi: Color32::from_rgb(228, 232, 238),
            body_lo: Color32::from_rgb(122, 128, 138),
            border: Color32::from_rgb(110, 116, 126),
            well: Color32::from_rgb(36, 40, 48),
            recess: Color32::from_rgb(52, 57, 67),
            key_face: Color32::from_rgb(82, 88, 98),
            key_hi: Color32::from_rgb(126, 133, 146),
            key_shadow: Color32::from_rgb(28, 31, 38),
            key_text: Color32::from_rgb(244, 247, 252),
            key_dark: Color32::from_rgb(64, 70, 80),
            power_face: Color32::from_rgb(198, 46, 54),
            power_text: Color32::from_rgb(255, 246, 248),
            guide_face: Color32::from_rgb(34, 114, 212),
            guide_text: Color32::from_rgb(245, 250, 255),
            accent_face: Color32::from_rgb(208, 152, 34),
            accent_text: Color32::from_rgb(24, 20, 12),
            rocker_face: Color32::from_rgb(204, 210, 220),
            rocker_text: Color32::from_rgb(28, 33, 42),
            dpad_face: Color32::from_rgb(198, 204, 214),
            ok_face: Color32::from_rgb(44, 112, 206),
            silkscreen: Color32::from_rgb(42, 47, 56),
            led_color: Color32::from_rgb(76, 178, 255),
            key_radius: 8.0,
            body_radius: 26.0,
        },
        RemoteTheme::BroadcastPvm => Palette {
            body: Color32::from_rgb(52, 56, 63),
            body_hi: Color32::from_rgb(82, 88, 96),
            body_lo: Color32::from_rgb(26, 29, 34),
            border: Color32::from_rgb(102, 108, 118),
            well: Color32::from_rgb(18, 20, 24),
            recess: Color32::from_rgb(36, 40, 46),
            key_face: Color32::from_rgb(74, 79, 88),
            key_hi: Color32::from_rgb(112, 118, 128),
            key_shadow: Color32::from_rgb(22, 24, 28),
            key_text: Color32::from_rgb(242, 244, 246),
            key_dark: Color32::from_rgb(56, 60, 68),
            power_face: Color32::from_rgb(42, 136, 84),
            power_text: Color32::from_rgb(236, 255, 244),
            guide_face: Color32::from_rgb(198, 146, 32),
            guide_text: Color32::from_rgb(20, 18, 12),
            accent_face: Color32::from_rgb(192, 118, 32),
            accent_text: Color32::from_rgb(255, 248, 230),
            rocker_face: Color32::from_rgb(68, 73, 82),
            rocker_text: Color32::from_rgb(238, 242, 248),
            dpad_face: Color32::from_rgb(62, 67, 76),
            ok_face: Color32::from_rgb(188, 140, 34),
            silkscreen: Color32::from_rgb(198, 204, 214),
            led_color: Color32::from_rgb(255, 198, 48),
            key_radius: 2.5,
            body_radius: 10.0,
        },
        RemoteTheme::Translucent98 => Palette {
            body: Color32::from_rgba_unmultiplied(82, 48, 132, 232),
            body_hi: Color32::from_rgba_unmultiplied(156, 118, 214, 240),
            body_lo: Color32::from_rgba_unmultiplied(40, 22, 72, 240),
            border: Color32::from_rgba_unmultiplied(170, 134, 228, 245),
            well: Color32::from_rgba_unmultiplied(28, 16, 52, 220),
            recess: Color32::from_rgba_unmultiplied(54, 32, 92, 195),
            key_face: Color32::from_rgb(218, 214, 234),
            key_hi: Color32::from_rgb(248, 246, 255),
            key_shadow: Color32::from_rgb(62, 40, 102),
            key_text: Color32::from_rgb(38, 22, 68),
            key_dark: Color32::from_rgb(112, 82, 166),
            power_face: Color32::from_rgb(228, 56, 128),
            power_text: Color32::from_rgb(255, 244, 250),
            guide_face: Color32::from_rgb(48, 206, 168),
            guide_text: Color32::from_rgb(16, 42, 36),
            accent_face: Color32::from_rgb(242, 198, 62),
            accent_text: Color32::from_rgb(44, 28, 12),
            rocker_face: Color32::from_rgb(214, 208, 234),
            rocker_text: Color32::from_rgb(40, 22, 70),
            dpad_face: Color32::from_rgb(130, 96, 188),
            ok_face: Color32::from_rgb(64, 216, 178),
            silkscreen: Color32::from_rgb(224, 206, 252),
            led_color: Color32::from_rgb(92, 255, 208),
            key_radius: 7.5,
            body_radius: 24.0,
        },
    }
}

#[derive(Clone, Copy)]
enum KeyRole {
    Normal,
    Dark,
    Power,
    Guide,
    Accent,
}

#[derive(Clone, Copy)]
enum TransportGlyph {
    Rewind,
    PlayPause,
    FastForward,
    Restart,
}

/// Computes `0.0..=1.0` IR LED intensity from the timestamp of the most recent remote press.
pub fn ir_flash_intensity(last_press: Option<Instant>) -> f32 {
    let Some(t0) = last_press else { return 0.0 };
    let dt = t0.elapsed().as_secs_f32();
    if dt >= 0.18 {
        0.0
    } else {
        (1.0 - dt / 0.18).powi(2)
    }
}

/// Renders the floating skeuomorphic handheld TV Remote and returns `(bounding_rect, actions)`.
pub fn show_skeuomorphic_remote(
    ctx: &egui::Context,
    st: RemoteViewState,
) -> (Option<Rect>, Vec<RemoteAction>) {
    let pal = palette_for(st.theme);
    let mut actions = Vec::new();
    let mut out_rect = None;

    if st.ir_flash > 0.01 {
        ctx.request_repaint_after(std::time::Duration::from_millis(24));
    }

    let area_resp = egui::Area::new(egui::Id::unique("victr_skeuo_remote"))
        .movable(true)
        .default_pos(Pos2::new(26.0, 56.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            // Fixed physical proportions: 246 px wide handheld remote body
            const W: f32 = 246.0;
            const PAD_X: f32 = 16.0;
            const INNER_W: f32 = W - PAD_X * 2.0; // 214.0 px
            let extra_whack_h = if st.chaos { 28.0 } else { 0.0 };
            let total_h = 618.0 + extra_whack_h;

            let (body_rect, body_resp) = ui.allocate_exact_size(Vec2::new(W, total_h), Sense::empty());
            out_rect = Some(body_rect);
            let p = ui.painter().clone();

            // 1. Paint physical remote shell, texture, IR emitter window & top bar
            paint_remote_shell(&p, body_rect, st, &pal);

            // Top bar interactive controls: Theme pill (left) + Phone QR & Close (right)
            let theme_rect = Rect::from_min_size(
                Pos2::new(body_rect.left() + 14.0, body_rect.top() + 14.0),
                Vec2::new(104.0, 20.0),
            );
            let theme_resp = ui
                .interact(theme_rect, ui.scope_id().with("rem_theme"), Sense::click())
                .on_hover_text("Click to switch remote theme (right-click for previous)");
            paint_pill_tag(&p, theme_rect, st.theme.label(), theme_resp.hovered(), &pal);
            if theme_resp.clicked() {
                actions.push(RemoteAction::CycleTheme(1));
            } else if theme_resp.secondary_clicked() {
                actions.push(RemoteAction::CycleTheme(-1));
            }

            let qr_rect = Rect::from_min_size(
                Pos2::new(body_rect.right() - 64.0, body_rect.top() + 14.0),
                Vec2::new(26.0, 20.0),
            );
            let qr_resp = ui
                .interact(qr_rect, ui.scope_id().with("rem_phone_qr"), Sense::click())
                .on_hover_text("Open Phone Remote QR code (control ViCTR from your phone on LAN)");
            paint_qr_badge(&p, qr_rect, qr_resp.hovered(), &pal);
            if qr_resp.clicked() {
                actions.push(RemoteAction::TogglePhoneQr);
            }

            let close_rect = Rect::from_min_size(
                Pos2::new(body_rect.right() - 34.0, body_rect.top() + 14.0),
                Vec2::new(20.0, 20.0),
            );
            let close_resp = ui
                .interact(close_rect, ui.scope_id().with("rem_close"), Sense::click())
                .on_hover_text("Hide TV Remote (? or Esc)");
            paint_close_dot(&p, close_rect, close_resp.hovered(), &pal);
            if close_resp.clicked() {
                actions.push(RemoteAction::Close);
            }

            let x0 = body_rect.left() + PAD_X;
            let mut y = body_rect.top() + 44.0;

            // 2. Top row: POWER (round-pill dome) | MUTE | INFO
            {
                let gap = 8.0;
                let bw = (INNER_W - gap * 2.0) / 3.0;
                let r_pwr = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(bw, 28.0));
                let r_mute = Rect::from_min_size(Pos2::new(x0 + bw + gap, y), Vec2::new(bw, 28.0));
                let r_info = Rect::from_min_size(Pos2::new(x0 + (bw + gap) * 2.0, y), Vec2::new(bw, 28.0));

                if skeuo_key(ui, r_pwr, "rem_pwr", "POWER", KeyRole::Power, st.power_on, "Toggle CRT television power", &pal) {
                    actions.push(RemoteAction::Power);
                }
                if skeuo_key(ui, r_mute, "rem_mute", "MUTE", KeyRole::Dark, st.muted, "Mute / unmute audio (M)", &pal) {
                    actions.push(RemoteAction::Mute);
                }
                if skeuo_key(ui, r_info, "rem_info", "INFO", KeyRole::Dark, false, "Show channel & program OSD banner (I)", &pal) {
                    actions.push(RemoteAction::Info);
                }
                y += 38.0;
            }

            // 3. Recessed numeric keypad bay (1-9, FAV *, 0, OK)
            {
                let bay_h = 122.0;
                let bay = Rect::from_min_size(Pos2::new(x0 - 4.0, y - 4.0), Vec2::new(INNER_W + 8.0, bay_h));
                p.rect_filled(bay, CornerRadius::same(10), pal.recess);
                p.rect_stroke(bay, CornerRadius::same(10), Stroke::new(1.0, pal.well), StrokeKind::Inside);

                let gap_x = 8.0;
                let gap_y = 6.0;
                let kw = (INNER_W - gap_x * 2.0) / 3.0;
                let kh = 24.0;
                let rows: [[(&str, &str); 3]; 4] = [
                    [("1", "1"), ("2", "2"), ("3", "3")],
                    [("4", "4"), ("5", "5"), ("6", "6")],
                    [("7", "7"), ("8", "8"), ("9", "9")],
                    [("FAV *", "star"), ("0", "0"), ("ENT", "ok")],
                ];
                for (ri, row) in rows.iter().enumerate() {
                    let ry = y + ri as f32 * (kh + gap_y);
                    for (ci, (lbl, code)) in row.iter().enumerate() {
                        let rx = x0 + ci as f32 * (kw + gap_x);
                        let rect = Rect::from_min_size(Pos2::new(rx, ry), Vec2::new(kw, kh));
                        let (role, tip) = match *code {
                            "star" => (KeyRole::Accent, "Toggle favorite on current channel or episode (*)"),
                            "ok" => (KeyRole::Dark, "Tune entered channel or select highlighted item (Enter)"),
                            _ => (KeyRole::Normal, "Dial channel number (0-9)"),
                        };
                        if skeuo_key(ui, rect, &format!("rem_num_{code}"), lbl, role, false, tip, &pal) {
                            match *code {
                                "star" => actions.push(RemoteAction::Favorite),
                                "ok" => actions.push(RemoteAction::Ok),
                                d => {
                                    if let Some(ch) = d.chars().next() {
                                        actions.push(RemoteAction::Digit(ch));
                                    }
                                }
                            }
                        }
                    }
                }
                y += bay_h + 6.0;
            }

            // 4. GUIDE | LIST | FIND strip
            {
                let gap = 8.0;
                let bw = (INNER_W - gap * 2.0) / 3.0;
                let r_guide = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(bw, 26.0));
                let r_list = Rect::from_min_size(Pos2::new(x0 + bw + gap, y), Vec2::new(bw, 26.0));
                let r_find = Rect::from_min_size(Pos2::new(x0 + (bw + gap) * 2.0, y), Vec2::new(bw, 26.0));

                if skeuo_key(ui, r_guide, "rem_guide", "GUIDE", KeyRole::Guide, st.guide_active, "Toggle 90s Prevue Cable Guide (G)", &pal) {
                    actions.push(RemoteAction::Guide);
                }
                if skeuo_key(ui, r_list, "rem_list", "LIST", KeyRole::Dark, false, "Browse episodes, movies, or games on this channel (E)", &pal) {
                    actions.push(RemoteAction::List);
                }
                if skeuo_key(ui, r_find, "rem_find", "FIND", KeyRole::Dark, false, "Search channels or episodes in the Guide (/)", &pal) {
                    actions.push(RemoteAction::Search);
                }
                y += 36.0;
            }

            // 5. Center Ergonomic Control Bay: [VOL Rocker]  (Circular D-Pad + OK)  [CH Rocker]
            {
                let bay_h = 112.0;
                let bay = Rect::from_min_size(Pos2::new(x0 - 4.0, y - 4.0), Vec2::new(INNER_W + 8.0, bay_h));
                p.rect_filled(bay, CornerRadius::same(14), pal.recess);
                p.rect_stroke(bay, CornerRadius::same(14), Stroke::new(1.0, pal.well), StrokeKind::Inside);

                let rocker_w = 46.0;
                let rocker_h = 98.0;
                let ry = y + 3.0;

                // Left: VOL +/- rocker
                let vol_rect = Rect::from_min_size(Pos2::new(x0, ry), Vec2::new(rocker_w, rocker_h));
                match rocker_paddle(ui, vol_rect, "rem_vol", "VOL", "Volume up (+)", "Volume down (-)", &pal) {
                    Some(1) => actions.push(RemoteAction::VolDelta(0.05)),
                    Some(-1) => actions.push(RemoteAction::VolDelta(-0.05)),
                    _ => {}
                }

                // Center: Circular D-Pad ring + OK dome
                let dpad_center = Pos2::new(x0 + INNER_W * 0.5, ry + rocker_h * 0.5);
                if let Some(nav_act) = dpad_ring(ui, dpad_center, 49.0, &pal) {
                    actions.push(nav_act);
                }

                // Right: CH +/- rocker
                let ch_rect = Rect::from_min_size(Pos2::new(x0 + INNER_W - rocker_w, ry), Vec2::new(rocker_w, rocker_h));
                match rocker_paddle(ui, ch_rect, "rem_ch", "CH", "Next channel (PgUp, ] or Alt+])", "Previous channel (PgDn, [ or Alt+[)", &pal) {
                    Some(1) => actions.push(RemoteAction::ChDelta(1)),
                    Some(-1) => actions.push(RemoteAction::ChDelta(-1)),
                    _ => {}
                }

                y += bay_h + 6.0;
            }

            // 6. VCR Transport Deck (RW | PLAY/PAUSE | FF | 0:00) + Episode Strip (PREV | NEXT | SEEN)
            {
                p.text(
                    Pos2::new(x0 + 2.0, y),
                    Align2::LEFT_TOP,
                    "VCR / TRANSPORT",
                    FontId::monospace(8.5),
                    pal.silkscreen,
                );
                y += 12.0;

                let gap = 6.0;
                let tw = (INNER_W - gap * 3.0) / 4.0;
                let th = 26.0;
                let r_rw = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(tw, th));
                let r_pl = Rect::from_min_size(Pos2::new(x0 + tw + gap, y), Vec2::new(tw, th));
                let r_ff = Rect::from_min_size(Pos2::new(x0 + (tw + gap) * 2.0, y), Vec2::new(tw, th));
                let r_rs = Rect::from_min_size(Pos2::new(x0 + (tw + gap) * 3.0, y), Vec2::new(tw, th));

                if transport_key(ui, r_rw, "rem_rw", TransportGlyph::Rewind, st.vcr_shuttle_speed < -0.1, "VHS Rewind picture search (Shift+Left or ,)", &pal) {
                    actions.push(RemoteAction::VcrRewind);
                }
                if transport_key(ui, r_pl, "rem_play", TransportGlyph::PlayPause, false, "Play / Pause (Space)", &pal) {
                    actions.push(RemoteAction::VcrPlayPause);
                }
                if transport_key(ui, r_ff, "rem_ff", TransportGlyph::FastForward, st.vcr_shuttle_speed > 0.1, "VHS Fast-Forward picture search (Shift+Right or .)", &pal) {
                    actions.push(RemoteAction::VcrFastForward);
                }
                if transport_key(ui, r_rs, "rem_rst", TransportGlyph::Restart, false, "Restart from 0:00 / Retry stream (R / Alt+R)", &pal) {
                    actions.push(RemoteAction::Restart);
                }
                y += th + 7.0;

                let eg = 8.0;
                let ew = (INNER_W - eg * 2.0) / 3.0;
                let eh = 22.0;
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0, y), Vec2::new(ew, eh)), "rem_prev", "PREV", KeyRole::Dark, false, "Previous episode (P / Alt+P)", &pal) {
                    actions.push(RemoteAction::PrevEpisode);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + ew + eg, y), Vec2::new(ew, eh)), "rem_next", "NEXT", KeyRole::Dark, false, "Next episode (N / Alt+N)", &pal) {
                    actions.push(RemoteAction::NextEpisode);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + (ew + eg) * 2.0, y), Vec2::new(ew, eh)), "rem_seen", "SEEN", KeyRole::Dark, false, "Toggle watched status (W / Alt+W)", &pal) {
                    actions.push(RemoteAction::ToggleSeen);
                }
                y += eh + 6.0;

                // Audio track (SAP) & Subtitle / Closed Caption (CC) cycle keys
                let tw2 = (INNER_W - eg) / 2.0;
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0, y), Vec2::new(tw2, eh)), "rem_audio", "AUDIO / SAP", KeyRole::Dark, false, "Cycle audio track / language (A / Alt+A)", &pal) {
                    actions.push(RemoteAction::CycleAudio);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + tw2 + eg, y), Vec2::new(tw2, eh)), "rem_sub", "CC / SUB", KeyRole::Dark, false, "Cycle subtitles / closed captions (S / C / Alt+S)", &pal) {
                    actions.push(RemoteAction::CycleSub);
                }
                y += eh + 6.0;

                // Last Channel (JUMP) + 90s Trinitron Picture-in-Picture (PIP / SWAP / POS)
                let pw4 = (INNER_W - eg * 3.0) / 4.0;
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0, y), Vec2::new(pw4, eh)), "rem_last", "LAST", KeyRole::Dark, false, "Jump to previous channel (L / Backspace / Alt+L)", &pal) {
                    actions.push(RemoteAction::LastChannel);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + pw4 + eg, y), Vec2::new(pw4, eh)), "rem_pip", "PIP", KeyRole::Dark, st.pip_active, "Toggle Picture-in-Picture — or send highlighted Guide channel to PiP (V / Alt+V)", &pal) {
                    actions.push(RemoteAction::TogglePip);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + (pw4 + eg) * 2.0, y), Vec2::new(pw4, eh)), "rem_swap", "SWAP", KeyRole::Dark, false, "Swap Main & PiP screens + audio focus (X / Alt+X)", &pal) {
                    actions.push(RemoteAction::PipSwap);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + (pw4 + eg) * 3.0, y), Vec2::new(pw4, eh)), "rem_pos", "POS", KeyRole::Dark, false, "Cycle PiP corner & size (4 small, then 4 large) (B / Alt+B; Shift+B / Alt+Shift+B for size)", &pal) {
                    actions.push(RemoteAction::PipMove);
                }
                y += eh + 10.0;
            }

            // 7. CRT Display Service Strip (4:3 | 1:1 | DEGAUSS | FULLSCREEN + optional WHACK)
            {
                p.text(
                    Pos2::new(x0 + 2.0, y),
                    Align2::LEFT_TOP,
                    "PICTURE / CRT",
                    FontId::monospace(8.5),
                    pal.silkscreen,
                );
                y += 12.0;

                let gap = 6.0;
                let cw = (INNER_W - gap * 3.0) / 4.0;
                let ch = 22.0;
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0, y), Vec2::new(cw, ch)), "rem_crop", "4:3", KeyRole::Dark, st.crop_43, "Crop widescreen video to fill 4:3 (Shift+Z / Alt+Z)", &pal) {
                    actions.push(RemoteAction::ToggleCrop);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + cw + gap, y), Vec2::new(cw, ch)), "rem_pp", "1:1", KeyRole::Dark, false, "1:1 pixel-perfect phosphors (Ctrl+1)", &pal) {
                    actions.push(RemoteAction::PixelPerfect);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + (cw + gap) * 2.0, y), Vec2::new(cw, ch)), "rem_dg", "DGS", KeyRole::Dark, false, "Fire the CRT degaussing coil (D / Alt+D)", &pal) {
                    actions.push(RemoteAction::Degauss);
                }
                if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0 + (cw + gap) * 3.0, y), Vec2::new(cw, ch)), "rem_fs", "FULL", KeyRole::Dark, false, "Toggle fullscreen (F11)", &pal) {
                    actions.push(RemoteAction::ToggleFullscreen);
                }
                y += ch + 6.0;

                if st.chaos {
                    if skeuo_key(ui, Rect::from_min_size(Pos2::new(x0, y), Vec2::new(INNER_W, 22.0)), "rem_whack", "WHACK CABINET (K)", KeyRole::Accent, false, "Slap the cabinet back into sync (K)", &pal) {
                        actions.push(RemoteAction::Whack);
                    }
                    y += 28.0;
                }
            }

            // 8. Bottom etched brand nameplate
            let plate_y = (body_rect.bottom() - 28.0).max(y + 12.0);
            match st.theme {
                RemoteTheme::Trinitron90s => {
                    let rule_y = plate_y - 16.0;
                    p.line_segment(
                        [Pos2::new(x0, rule_y), Pos2::new(x0 + INNER_W, rule_y)],
                        Stroke::new(0.8, Color32::from_rgb(66, 70, 78)),
                    );
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y - 3.0),
                        Align2::CENTER_CENTER,
                        "S O R R Y",
                        FontId::proportional(14.5),
                        Color32::from_rgb(232, 236, 242),
                    );
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y + 11.5),
                        Align2::CENTER_CENTER,
                        "RM-Y95  REMOTE COMMANDER",
                        FontId::monospace(7.5),
                        Color32::from_rgb(138, 144, 156),
                    );
                }
                RemoteTheme::Woodgrain70s => {
                    let plate = Rect::from_center_size(
                        Pos2::new(body_rect.center().x, plate_y + 1.0),
                        Vec2::new(168.0, 28.0),
                    );
                    p.rect_filled(plate, CornerRadius::same(3), Color32::from_rgb(32, 20, 11));
                    p.rect_stroke(plate, CornerRadius::same(3), Stroke::new(1.0, Color32::from_rgb(212, 186, 128)), StrokeKind::Inside);
                    p.text(
                        Pos2::new(plate.center().x, plate.center().y - 4.5),
                        Align2::CENTER_CENTER,
                        "Z E R O T H",
                        FontId::proportional(12.5),
                        Color32::from_rgb(238, 214, 154),
                    );
                    p.text(
                        Pos2::new(plate.center().x, plate.center().y + 7.5),
                        Align2::CENTER_CENTER,
                        "SPACE COMMAND 74",
                        FontId::monospace(7.0),
                        Color32::from_rgb(184, 158, 108),
                    );
                }
                RemoteTheme::Silver2000s => {
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y - 3.0),
                        Align2::CENTER_CENTER,
                        "Panic",
                        FontId::proportional(16.0),
                        Color32::from_rgb(26, 32, 46),
                    );
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y + 11.5),
                        Align2::CENTER_CENTER,
                        "TAU-02  INFRARED",
                        FontId::monospace(7.5),
                        Color32::from_rgb(62, 68, 82),
                    );
                }
                RemoteTheme::Translucent98 => {
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y - 3.0),
                        Align2::CENTER_CENTER,
                        "R U OK",
                        FontId::proportional(14.5),
                        Color32::from_rgb(240, 232, 255),
                    );
                    p.text(
                        Pos2::new(body_rect.center().x, plate_y + 11.5),
                        Align2::CENTER_CENTER,
                        "ATOMIC '98  EDITION",
                        FontId::monospace(7.5),
                        Color32::from_rgb(188, 168, 224),
                    );
                }
                RemoteTheme::BroadcastPvm | RemoteTheme::Basic => {
                    let plate = Rect::from_center_size(
                        Pos2::new(body_rect.center().x, plate_y),
                        Vec2::new(152.0, 18.0),
                    );
                    p.rect_filled(plate, CornerRadius::same(4), pal.recess);
                    p.rect_stroke(plate, CornerRadius::same(4), Stroke::new(0.8, pal.body_hi), StrokeKind::Inside);
                    p.text(
                        plate.center(),
                        Align2::CENTER_CENTER,
                        st.theme.model_badge(),
                        FontId::monospace(9.5),
                        pal.silkscreen,
                    );
                }
            }

            let _ = body_resp;
        });

    if out_rect.is_none() {
        out_rect = Some(area_resp.response.rect);
    }
    (out_rect, actions)
}

fn paint_remote_shell(p: &egui::Painter, r: Rect, st: RemoteViewState, pal: &Palette) {
    let br = CornerRadius::same(pal.body_radius as u8);

    // Layered ambient drop shadow behind the floating handheld remote
    for (expand, dy, alpha) in [(10.0, 10.0, 42u8), (5.0, 5.0, 68u8), (2.0, 2.0, 96u8)] {
        let sr = r.expand(expand).translate(Vec2::new(0.0, dy));
        p.rect_filled(sr, CornerRadius::same((pal.body_radius + expand * 0.4) as u8), Color32::from_black_alpha(alpha));
    }

    // Main outer casing
    p.rect_filled(r, br, pal.body);

    // Theme-specific physical surface details
    match st.theme {
        RemoteTheme::Woodgrain70s => {
            // Faux-walnut side rails framing the brushed champagne-gold center faceplate
            let rail_w = 11.0;
            let left_rail = Rect::from_min_max(r.min, Pos2::new(r.left() + rail_w, r.bottom()));
            let right_rail = Rect::from_min_max(Pos2::new(r.right() - rail_w, r.top()), r.max);
            for rail in [left_rail, right_rail] {
                p.rect_filled(rail, CornerRadius::same(6), Color32::from_rgb(76, 44, 22));
                let mut sx = rail.left() + 2.0;
                let mut idx = 0usize;
                while sx < rail.right() - 1.0 {
                    let shade = if idx % 2 == 0 {
                        Color32::from_rgb(96, 58, 30)
                    } else {
                        Color32::from_rgb(56, 32, 16)
                    };
                    p.line_segment([Pos2::new(sx, rail.top() + 8.0), Pos2::new(sx, rail.bottom() - 8.0)], Stroke::new(1.5, shade));
                    sx += 2.5;
                    idx += 1;
                }
            }
            // Subtle horizontal brushed-gold lines across the center plate
            let mut y = r.top() + 10.0;
            while y < r.bottom() - 10.0 {
                p.line_segment(
                    [Pos2::new(r.left() + rail_w + 2.0, y), Pos2::new(r.right() - rail_w - 2.0, y)],
                    Stroke::new(0.5, Color32::from_rgba_unmultiplied(255, 244, 210, 22)),
                );
                y += 4.0;
            }
        }
        RemoteTheme::Silver2000s => {
            // Subtle brushed satin aluminum sheen bands
            let mut y = r.top() + 12.0;
            while y < r.bottom() - 12.0 {
                p.line_segment(
                    [Pos2::new(r.left() + 8.0, y), Pos2::new(r.right() - 8.0, y)],
                    Stroke::new(0.6, Color32::from_rgba_unmultiplied(255, 255, 255, 20)),
                );
                y += 5.0;
            }
        }
        RemoteTheme::BroadcastPvm => {
            // 4 machined Phillips rack-screw heads in the corners
            let inset = 10.0;
            for pt in [
                Pos2::new(r.left() + inset, r.top() + inset),
                Pos2::new(r.right() - inset, r.top() + inset),
                Pos2::new(r.left() + inset, r.bottom() - inset),
                Pos2::new(r.right() - inset, r.bottom() - inset),
            ] {
                p.circle_filled(pt, 3.6, Color32::from_rgb(24, 26, 30));
                p.circle_filled(pt, 2.8, Color32::from_rgb(104, 110, 120));
                p.line_segment([pt + Vec2::new(-1.8, 0.0), pt + Vec2::new(1.8, 0.0)], Stroke::new(0.8, Color32::from_rgb(36, 40, 46)));
                p.line_segment([pt + Vec2::new(0.0, -1.8), pt + Vec2::new(0.0, 1.8)], Stroke::new(0.8, Color32::from_rgb(36, 40, 46)));
            }
        }
        RemoteTheme::Translucent98 => {
            // Faint internal PCB copper traces & IC chip outline visible beneath translucent casing
            let trace = Stroke::new(1.0, Color32::from_rgba_unmultiplied(136, 224, 186, 44));
            let via = Color32::from_rgba_unmultiplied(238, 206, 112, 58);
            let cx = r.center().x;
            for dx in [-76.0f32, -48.0, 48.0, 76.0] {
                p.line_segment(
                    [Pos2::new(cx + dx, r.top() + 36.0), Pos2::new(cx + dx, r.bottom() - 36.0)],
                    trace,
                );
                p.circle_filled(Pos2::new(cx + dx, r.top() + 58.0), 2.2, via);
                p.circle_filled(Pos2::new(cx + dx, r.bottom() - 62.0), 2.2, via);
            }
            let ic = Rect::from_center_size(Pos2::new(cx, r.bottom() - 96.0), Vec2::new(66.0, 26.0));
            p.rect_filled(ic, CornerRadius::same(3), Color32::from_rgba_unmultiplied(22, 16, 40, 88));
            p.rect_stroke(ic, CornerRadius::same(3), trace, StrokeKind::Inside);
        }
        RemoteTheme::Trinitron90s | RemoteTheme::Basic => {
            // Classic boxy Sony outer molding step & crisp horizontal silkscreen section rules
            p.rect_stroke(
                r.shrink(5.0),
                CornerRadius::same(4),
                Stroke::new(0.8, Color32::from_rgb(42, 45, 52)),
                StrokeKind::Inside,
            );
            // Subtle horizontal silkscreen lines between top power strip, keypad & nav bay
            for ry in [r.top() + 78.0, r.top() + 209.0, r.top() + 365.0] {
                p.line_segment(
                    [Pos2::new(r.left() + 14.0, ry), Pos2::new(r.right() - 14.0, ry)],
                    Stroke::new(0.7, Color32::from_rgb(56, 60, 68)),
                );
            }
        }
    }

    // Outer specular chamfer rim, top highlight & bottom edge depth
    p.rect_stroke(r, br, Stroke::new(1.6, pal.border), StrokeKind::Inside);
    p.rect_stroke(
        r.shrink(2.0),
        CornerRadius::same((pal.body_radius - 2.0).max(4.0) as u8),
        Stroke::new(0.9, Color32::from_rgba_unmultiplied(pal.body_hi.r(), pal.body_hi.g(), pal.body_hi.b(), 120)),
        StrokeKind::Inside,
    );
    p.line_segment(
        [
            Pos2::new(r.left() + pal.body_radius.max(6.0), r.bottom() - 1.5),
            Pos2::new(r.right() - pal.body_radius.max(6.0), r.bottom() - 1.5),
        ],
        Stroke::new(2.0, pal.body_lo),
    );

    // Recessed ruby-dark IR blaster window at top center
    let ir_win = Rect::from_center_size(Pos2::new(r.center().x, r.top() + 4.5), Vec2::new(42.0, 7.0));
    p.rect_filled(ir_win, CornerRadius::same(4), Color32::from_rgb(24, 6, 8));
    p.rect_stroke(ir_win, CornerRadius::same(4), Stroke::new(0.8, Color32::from_rgb(76, 28, 32)), StrokeKind::Inside);

    // Live IR transmit LED just inside the top faceplate
    let led_pos = Pos2::new(r.center().x, r.top() + 24.0);
    p.circle_filled(led_pos, 4.2, pal.well);
    let dim_led = Color32::from_rgb(
        pal.led_color.r() / 5,
        pal.led_color.g() / 5,
        pal.led_color.b() / 5,
    );
    p.circle_filled(led_pos, 2.7, dim_led);
    if st.ir_flash > 0.01 {
        let a_glow = (st.ir_flash * 140.0).clamp(0.0, 255.0) as u8;
        let a_core = (st.ir_flash * 255.0).clamp(0.0, 255.0) as u8;
        p.circle_filled(
            led_pos,
            8.5,
            Color32::from_rgba_unmultiplied(pal.led_color.r(), pal.led_color.g(), pal.led_color.b(), a_glow / 2),
        );
        p.circle_filled(
            led_pos,
            4.5,
            Color32::from_rgba_unmultiplied(pal.led_color.r(), pal.led_color.g(), pal.led_color.b(), a_glow),
        );
        p.circle_filled(
            led_pos,
            2.6,
            Color32::from_rgba_unmultiplied(255, 235, 220, a_core),
        );
    }
}

fn paint_pill_tag(p: &egui::Painter, r: Rect, label: &str, hovered: bool, pal: &Palette) {
    let fill = if hovered { pal.key_hi } else { pal.recess };
    let cr = if pal.key_radius <= 3.0 { CornerRadius::same(4) } else { CornerRadius::same(10) };
    p.rect_filled(r, cr, fill);
    p.rect_stroke(r, cr, Stroke::new(0.9, pal.border), StrokeKind::Inside);
    let fg = if hovered { pal.key_text } else { pal.silkscreen };
    p.text(
        Pos2::new(r.left() + 8.0, r.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(9.5),
        fg,
    );
    // Tiny vector cycle chevron on the right edge
    let cx = r.right() - 9.0;
    let cy = r.center().y;
    p.add(Shape::convex_polygon(
        vec![
            Pos2::new(cx - 3.2, cy - 1.5),
            Pos2::new(cx + 3.2, cy - 1.5),
            Pos2::new(cx, cy + 2.4),
        ],
        fg,
        Stroke::NONE,
    ));
}

fn paint_qr_badge(p: &egui::Painter, r: Rect, hovered: bool, pal: &Palette) {
    let fill = if hovered { pal.key_hi } else { pal.recess };
    let cr = if pal.key_radius <= 3.0 { CornerRadius::same(4) } else { CornerRadius::same(8) };
    p.rect_filled(r, cr, fill);
    p.rect_stroke(r, cr, Stroke::new(0.9, pal.border), StrokeKind::Inside);
    let fg = if hovered { pal.key_text } else { pal.silkscreen };
    p.text(r.center(), Align2::CENTER_CENTER, "QR", FontId::monospace(9.5), fg);
}

fn paint_close_dot(p: &egui::Painter, r: Rect, hovered: bool, pal: &Palette) {
    let c = r.center();
    p.circle_filled(c, r.width() * 0.48, if hovered { pal.power_face } else { pal.recess });
    p.circle_stroke(c, r.width() * 0.48, Stroke::new(0.9, pal.border));
    let fg = if hovered { pal.power_text } else { pal.silkscreen };
    let d = 3.5;
    p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], Stroke::new(1.4, fg));
    p.line_segment([c + Vec2::new(d, -d), c + Vec2::new(-d, d)], Stroke::new(1.4, fg));
}

fn skeuo_key(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    label: &str,
    role: KeyRole,
    selected: bool,
    tip: &str,
    pal: &Palette,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), Sense::click()).on_hover_text(tip);
    let pressed = resp.is_pointer_button_down_on();
    let hovered = resp.hovered();
    let p = ui.painter();

    let (base_fill, text_col) = match role {
        KeyRole::Normal => (pal.key_face, pal.key_text),
        KeyRole::Dark => (pal.key_dark, pal.key_text),
        KeyRole::Power => (pal.power_face, pal.power_text),
        KeyRole::Guide => (pal.guide_face, pal.guide_text),
        KeyRole::Accent => (pal.accent_face, pal.accent_text),
    };
    let fill = if hovered && !pressed { brighten(base_fill, 18) } else if pressed { darken(base_fill, 14) } else { base_fill };
    let cr = CornerRadius::same(pal.key_radius as u8);

    // 1. Dark molded cutout well
    p.rect_filled(rect, cr, pal.well);

    // 2. Sculpted 3D keycap (presses down 1.5 px when held)
    let press_y = if pressed { 1.4 } else { 0.0 };
    let lip = if pressed { 0.5 } else { 2.2 };
    let cap = Rect::from_min_max(
        Pos2::new(rect.left() + 1.2, rect.top() + 0.8 + press_y),
        Pos2::new(rect.right() - 1.2, rect.bottom() - lip),
    );
    p.rect_filled(cap, cr, fill);

    // Top specular catch-light on the rubber dome
    let hi_alpha = if pressed { 30 } else { 85 };
    p.line_segment(
        [
            Pos2::new(cap.left() + pal.key_radius.min(5.0), cap.top() + 1.0),
            Pos2::new(cap.right() - pal.key_radius.min(5.0), cap.top() + 1.0),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, hi_alpha)),
    );
    // Subtle lower bevel edge
    p.rect_stroke(cap, cr, Stroke::new(0.8, pal.key_shadow), StrokeKind::Inside);

    // Tiny glowing indicator pip when toggled active (MUTE / GUIDE / 4:3 / POWER)
    if selected {
        let dot = Pos2::new(cap.right() - 6.0, cap.top() + 5.5);
        p.circle_filled(dot, 2.2, pal.led_color);
    }

    let font_sz = if label.len() <= 2 {
        11.5
    } else if label.len() <= 6 {
        9.5
    } else {
        8.5
    };
    p.text(
        cap.center() + Vec2::new(0.0, 0.3),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(font_sz),
        text_col,
    );

    resp.clicked()
}

fn transport_key(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    glyph: TransportGlyph,
    active: bool,
    tip: &str,
    pal: &Palette,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), Sense::click()).on_hover_text(tip);
    let pressed = resp.is_pointer_button_down_on();
    let hovered = resp.hovered();
    let p = ui.painter();

    let base = if active { pal.accent_face } else { pal.key_face };
    let fg = if active { pal.accent_text } else { pal.key_text };
    let fill = if hovered && !pressed { brighten(base, 18) } else if pressed { darken(base, 14) } else { base };
    let cr = CornerRadius::same(pal.key_radius as u8);

    p.rect_filled(rect, cr, pal.well);
    let press_y = if pressed { 1.4 } else { 0.0 };
    let lip = if pressed { 0.5 } else { 2.2 };
    let cap = Rect::from_min_max(
        Pos2::new(rect.left() + 1.2, rect.top() + 0.8 + press_y),
        Pos2::new(rect.right() - 1.2, rect.bottom() - lip),
    );
    p.rect_filled(cap, cr, fill);
    p.line_segment(
        [Pos2::new(cap.left() + 4.0, cap.top() + 1.0), Pos2::new(cap.right() - 4.0, cap.top() + 1.0)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, if pressed { 25 } else { 80 })),
    );
    p.rect_stroke(cap, cr, Stroke::new(0.8, pal.key_shadow), StrokeKind::Inside);

    let c = cap.center();
    match glyph {
        TransportGlyph::Rewind => {
            for ox in [-4.5f32, 2.5] {
                let pts = vec![
                    c + Vec2::new(ox - 3.5, 0.0),
                    c + Vec2::new(ox + 2.5, -4.2),
                    c + Vec2::new(ox + 2.5, 4.2),
                ];
                p.add(Shape::convex_polygon(pts, fg, Stroke::NONE));
            }
        }
        TransportGlyph::FastForward => {
            for ox in [-2.5f32, 4.5] {
                let pts = vec![
                    c + Vec2::new(ox + 3.5, 0.0),
                    c + Vec2::new(ox - 2.5, -4.2),
                    c + Vec2::new(ox - 2.5, 4.2),
                ];
                p.add(Shape::convex_polygon(pts, fg, Stroke::NONE));
            }
        }
        TransportGlyph::PlayPause => {
            let tri = vec![
                c + Vec2::new(-7.0, -4.2),
                c + Vec2::new(-7.0, 4.2),
                c + Vec2::new(-0.5, 0.0),
            ];
            p.add(Shape::convex_polygon(tri, fg, Stroke::NONE));
            p.rect_filled(Rect::from_min_size(c + Vec2::new(2.0, -4.0), Vec2::new(2.2, 8.0)), CornerRadius::ZERO, fg);
            p.rect_filled(Rect::from_min_size(c + Vec2::new(5.5, -4.0), Vec2::new(2.2, 8.0)), CornerRadius::ZERO, fg);
        }
        TransportGlyph::Restart => {
            p.rect_filled(Rect::from_min_size(c + Vec2::new(-6.0, -4.0), Vec2::new(2.2, 8.0)), CornerRadius::ZERO, fg);
            let tri = vec![
                c + Vec2::new(-2.8, 0.0),
                c + Vec2::new(4.5, -4.2),
                c + Vec2::new(4.5, 4.2),
            ];
            p.add(Shape::convex_polygon(tri, fg, Stroke::NONE));
        }
    }
    resp.clicked()
}

/// Sculpted vertical double-ended rocker paddle (returns `Some(1)` for top `+`, `Some(-1)` for bottom `-`).
fn rocker_paddle(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    label: &str,
    up_tip: &str,
    down_tip: &str,
    pal: &Palette,
) -> Option<i32> {
    let mid_y = rect.center().y;
    let top_rect = Rect::from_min_max(rect.min, Pos2::new(rect.right(), mid_y));
    let bot_rect = Rect::from_min_max(Pos2::new(rect.left(), mid_y), rect.max);

    let r_up = ui.interact(top_rect, ui.scope_id().with(format!("{id_salt}_up")), Sense::click()).on_hover_text(up_tip);
    let r_dn = ui.interact(bot_rect, ui.scope_id().with(format!("{id_salt}_dn")), Sense::click()).on_hover_text(down_tip);

    let p = ui.painter();
    let pill_r = if pal.key_radius <= 3.0 {
        CornerRadius::same(5)
    } else {
        CornerRadius::same((rect.width() * 0.45) as u8)
    };

    // Molded oval well
    p.rect_filled(rect, pill_r, pal.well);

    let up_down = r_up.is_pointer_button_down_on();
    let dn_down = r_dn.is_pointer_button_down_on();
    let cap_top = rect.top() + if up_down { 2.2 } else { 1.2 };
    let cap_bot = rect.bottom() - if dn_down { 1.0 } else { 2.6 };
    let cap = Rect::from_min_max(Pos2::new(rect.left() + 1.5, cap_top), Pos2::new(rect.right() - 1.5, cap_bot));

    let fill = if r_up.hovered() || r_dn.hovered() {
        brighten(pal.rocker_face, 14)
    } else {
        pal.rocker_face
    };
    p.rect_filled(cap, pill_r, fill);

    // Subtle shading on whichever half is hovered/pressed
    if up_down || r_up.hovered() {
        let hi = Rect::from_min_max(cap.min, Pos2::new(cap.right(), cap.center().y));
        let tint = if up_down { Color32::from_black_alpha(38) } else { Color32::from_white_alpha(22) };
        p.rect_filled(hi, pill_r, tint);
    }
    if dn_down || r_dn.hovered() {
        let lo = Rect::from_min_max(Pos2::new(cap.left(), cap.center().y), cap.max);
        let tint = if dn_down { Color32::from_black_alpha(38) } else { Color32::from_white_alpha(22) };
        p.rect_filled(lo, pill_r, tint);
    }

    p.rect_stroke(cap, pill_r, Stroke::new(0.9, pal.key_shadow), StrokeKind::Inside);

    // Center molded tactile ridge line + silkscreened label
    let cy = cap.center().y;
    p.line_segment(
        [Pos2::new(cap.left() + 7.0, cy - 8.5), Pos2::new(cap.right() - 7.0, cy - 8.5)],
        Stroke::new(0.8, Color32::from_black_alpha(45)),
    );
    p.line_segment(
        [Pos2::new(cap.left() + 7.0, cy + 8.5), Pos2::new(cap.right() - 7.0, cy + 8.5)],
        Stroke::new(0.8, Color32::from_black_alpha(45)),
    );
    p.text(
        Pos2::new(cap.center().x, cy),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(9.5),
        pal.rocker_text,
    );

    // Embossed `+` (top) and `-` (bottom)
    let top_c = Pos2::new(cap.center().x, cap.top() + 18.0);
    let bot_c = Pos2::new(cap.center().x, cap.bottom() - 18.0);
    p.line_segment([top_c + Vec2::new(-4.5, 0.0), top_c + Vec2::new(4.5, 0.0)], Stroke::new(1.8, pal.rocker_text));
    p.line_segment([top_c + Vec2::new(0.0, -4.5), top_c + Vec2::new(0.0, 4.5)], Stroke::new(1.8, pal.rocker_text));
    p.line_segment([bot_c + Vec2::new(-4.5, 0.0), bot_c + Vec2::new(4.5, 0.0)], Stroke::new(1.8, pal.rocker_text));

    if r_up.clicked() {
        Some(1)
    } else if r_dn.clicked() {
        Some(-1)
    } else {
        None
    }
}

/// Circular D-Pad navigation ring with a central raised OK dome.
fn dpad_ring(ui: &mut egui::Ui, center: Pos2, radius: f32, pal: &Palette) -> Option<RemoteAction> {
    let p = ui.painter().clone();

    // Outer recessed circular dish + raised directional ring
    p.circle_filled(center, radius, pal.well);
    p.circle_filled(center + Vec2::new(0.0, 1.0), radius - 2.0, pal.key_shadow);
    p.circle_filled(center, radius - 2.4, pal.dpad_face);
    p.circle_stroke(center, radius - 2.4, Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 42)));

    let arm = 26.0;
    let r_up = Rect::from_center_size(center + Vec2::new(0.0, -30.0), Vec2::new(34.0, arm));
    let r_dn = Rect::from_center_size(center + Vec2::new(0.0, 30.0), Vec2::new(34.0, arm));
    let r_lt = Rect::from_center_size(center + Vec2::new(-30.0, 0.0), Vec2::new(arm, 34.0));
    let r_rt = Rect::from_center_size(center + Vec2::new(30.0, 0.0), Vec2::new(arm, 34.0));
    let r_ok = Rect::from_center_size(center, Vec2::new(36.0, 36.0));

    let resp_up = ui.interact(r_up, ui.scope_id().with("rem_nav_up"), Sense::click()).on_hover_text("Guide Up / Skip +60s");
    let resp_dn = ui.interact(r_dn, ui.scope_id().with("rem_nav_dn"), Sense::click()).on_hover_text("Guide Down / Skip -60s");
    let resp_lt = ui.interact(r_lt, ui.scope_id().with("rem_nav_lt"), Sense::click()).on_hover_text("Guide Left / Prev Season / -5s");
    let resp_rt = ui.interact(r_rt, ui.scope_id().with("rem_nav_rt"), Sense::click()).on_hover_text("Guide Right / Next Season / +5s");
    let resp_ok = ui.interact(r_ok, ui.scope_id().with("rem_nav_ok"), Sense::click()).on_hover_text("Select / Tune (Enter)");

    let arrow_col = |resp: &egui::Response| -> Color32 {
        if resp.is_pointer_button_down_on() {
            pal.led_color
        } else if resp.hovered() {
            brighten(pal.key_text, 25)
        } else {
            pal.rocker_text
        }
    };

    // Subtle directional hover highlights
    for (resp, offset) in [
        (&resp_up, Vec2::new(0.0, -31.0)),
        (&resp_dn, Vec2::new(0.0, 31.0)),
        (&resp_lt, Vec2::new(-31.0, 0.0)),
        (&resp_rt, Vec2::new(31.0, 0.0)),
    ] {
        if resp.hovered() || resp.is_pointer_button_down_on() {
            let tint = if resp.is_pointer_button_down_on() {
                Color32::from_black_alpha(55)
            } else {
                Color32::from_white_alpha(28)
            };
            p.circle_filled(center + offset, 12.0, tint);
        }
    }

    // Crisp vector directional triangles
    let draw_tri = |pos: Pos2, pts: [Vec2; 3], col: Color32| {
        p.add(Shape::convex_polygon(
            vec![pos + pts[0], pos + pts[1], pos + pts[2]],
            col,
            Stroke::NONE,
        ));
    };
    draw_tri(center + Vec2::new(0.0, -32.0), [Vec2::new(0.0, -4.8), Vec2::new(-5.5, 3.6), Vec2::new(5.5, 3.6)], arrow_col(&resp_up));
    draw_tri(center + Vec2::new(0.0, 32.0), [Vec2::new(0.0, 4.8), Vec2::new(-5.5, -3.6), Vec2::new(5.5, -3.6)], arrow_col(&resp_dn));
    draw_tri(center + Vec2::new(-32.0, 0.0), [Vec2::new(-4.8, 0.0), Vec2::new(3.6, -5.5), Vec2::new(3.6, 5.5)], arrow_col(&resp_lt));
    draw_tri(center + Vec2::new(32.0, 0.0), [Vec2::new(4.8, 0.0), Vec2::new(-3.6, -5.5), Vec2::new(-3.6, 5.5)], arrow_col(&resp_rt));

    // Central raised OK dome button
    let ok_pressed = resp_ok.is_pointer_button_down_on();
    p.circle_filled(center, 18.5, pal.well);
    let ok_c = center + Vec2::new(0.0, if ok_pressed { 1.0 } else { -0.4 });
    let ok_fill = if resp_ok.hovered() && !ok_pressed {
        brighten(pal.ok_face, 18)
    } else if ok_pressed {
        darken(pal.ok_face, 16)
    } else {
        pal.ok_face
    };
    p.circle_filled(ok_c, 16.5, ok_fill);
    p.circle_stroke(ok_c, 16.5, Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, if ok_pressed { 25 } else { 75 })));
    let ok_txt = match pal.ok_face {
        c if (c.r() as u16 + c.g() as u16 + c.b() as u16) > 460 => Color32::from_rgb(24, 20, 14),
        _ => Color32::from_rgb(248, 250, 255),
    };
    p.text(ok_c, Align2::CENTER_CENTER, "OK", FontId::monospace(10.5), ok_txt);

    if resp_ok.clicked() {
        Some(RemoteAction::Ok)
    } else if resp_up.clicked() {
        Some(RemoteAction::NavUp)
    } else if resp_dn.clicked() {
        Some(RemoteAction::NavDown)
    } else if resp_lt.clicked() {
        Some(RemoteAction::NavLeft)
    } else if resp_rt.clicked() {
        Some(RemoteAction::NavRight)
    } else {
        None
    }
}

fn brighten(c: Color32, amt: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r().saturating_add(amt),
        c.g().saturating_add(amt),
        c.b().saturating_add(amt),
        c.a(),
    )
}

fn darken(c: Color32, amt: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r().saturating_sub(amt),
        c.g().saturating_sub(amt),
        c.b().saturating_sub(amt),
        c.a(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_remote_themes_cycle_and_have_palettes() {
        let mut t = RemoteTheme::Trinitron90s;
        for _ in 0..RemoteTheme::ALL.len() {
            let p = palette_for(t);
            assert!(p.body_radius >= 6.0);
            assert!(!t.label().is_empty());
            assert!(!t.model_badge().is_empty());
            assert_eq!(t.next().prev(), t);
            t = t.next();
        }
        assert_eq!(t, RemoteTheme::Trinitron90s);
        assert!(RemoteTheme::ALL.contains(&RemoteTheme::Basic));
    }
}
