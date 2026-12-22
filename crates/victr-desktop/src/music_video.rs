//! Music Video Channel Builder (Specs -> Track Discovery -> YouTube URLs -> `.m3u`).
//!
//! Lets the user define music-video channels by Tunebat-style specs (genre/vibe, seed artists,
//! release year range, BPM tempo range, track count) — or paste an existing YouTube playlist URL.
//!
//! Pipeline (runs on a background thread with live progress):
//! 1. **Track Discovery**: Queries free, zero-API-key metadata sources (Deezer public API with
//!    related-artist expansion + `/track/{id}` for real BPM & release year, supplemented by the
//!    iTunes Search API) and filters/ranks tracks to the requested era & BPM specs with per-artist
//!    variety caps. Falls back cleanly to direct `yt-dlp` YouTube search if offline/niche.
//! 2. **YouTube Sourcing**: Resolves each track via `yt-dlp --flat-playlist --dump-single-json`
//!    (`ytsearch5:...`), scoring candidates to prefer official music videos / VEVO uploads matching
//!    the track duration while rejecting lyric videos, covers, reactions, shorts, and 1-hour loops.
//! 3. **Standard `.m3u` Output**: Writes a clean, editable `#EXTM3U` file under
//!    `<config_dir>/victr/music_videos/<slug>.m3u` containing rich `#EXTINF` metadata (`artist`,
//!    `title`, `album`, `year`, `bpm`, `tvg-logo`) and YouTube watch URLs. Subsequent launches load
//!    the `.m3u` instantaneously into a 24/7 broadcast or jukebox `ChannelKind::Block` with an
//!    authentic 80s/90s music-video bottom-left track chyron and corner network bug.

use crate::provider::{Channel, ChannelKind, MediaItem, TuneTarget, make_callsign};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use victr_core::badge::{BadgeCorner, BadgeStyle, NetworkBadge};

fn default_true() -> bool {
    true
}

fn default_track_count() -> usize {
    25
}

fn default_badge_text() -> String {
    "VTV".into()
}

pub fn default_feed_mode() -> String {
    "shuffle".into()
}

pub fn default_refresh_mins() -> u32 {
    30
}

fn is_default_feed_mode(s: &str) -> bool {
    s.is_empty() || s == "shuffle"
}

fn is_default_refresh_mins(v: &u32) -> bool {
    *v == 30
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// User-defined music video channel spec (saved in `music_videos.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MusicVideoChannelSpec {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub callsign: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub seed_artists: String,
    #[serde(default)]
    pub year_min: Option<u16>,
    #[serde(default)]
    pub year_max: Option<u16>,
    #[serde(default)]
    pub bpm_min: Option<u16>,
    #[serde(default)]
    pub bpm_max: Option<u16>,
    #[serde(default = "default_track_count")]
    pub track_count: usize,
    /// Optional direct YouTube playlist URL (imports videos directly via `yt-dlp`).
    #[serde(default)]
    pub playlist_url: String,
    /// Path to the generated (or custom) `.m3u` playlist file.
    #[serde(default)]
    pub m3u_path: String,
    /// Legacy field kept for serde compatibility; see `drop_in_mid_song`.
    #[serde(default)]
    pub live_clock: bool,
    /// `true` = drop in mid-song on a 24/7 cable clock; `false` (default) = start videos cleanly at 0:00.
    #[serde(default)]
    pub drop_in_mid_song: bool,
    /// Automatically discover and drip 1-2 fresh matching music videos into this channel's `.m3u`
    /// in the background while you watch so the rotation stays alive.
    #[serde(default = "default_true")]
    pub auto_drip: bool,
    /// Burn classic 80s/90s music-video bottom-left track credits at the start & end of each video.
    #[serde(default = "default_true")]
    pub show_chyron: bool,
    /// Corner network bug text (e.g. `"VTV"`, `"MUSIC"`, `"ALT90"`). Empty disables bug.
    #[serde(default = "default_badge_text")]
    pub badge_text: String,
    /// Optional corner network bug image (local path or HTTP(S) URL cached on subscribe).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub badge_image: String,
    /// Optional local stinger/bumper video file (or folder of clips) played when tuning into this channel.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stinger_path: String,
    /// Optional public stinger/bumper clip URLs included when sharing/subscribing a Channel Pack JSON.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stinger_urls: Vec<String>,
    /// Optional remote Channel Pack JSON URL (for community/public channel subscriptions).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subscribe_url: String,
    /// Feed playback mode: `"shuffle"` (unplayed-first shuffle bag, default),
    /// `"live_24_7"` (shared wall-clock 24/7 broadcast schedule), or
    /// `"newest_first"` (plays newly added feed tracks first in order, like an RSS feed).
    #[serde(default = "default_feed_mode")]
    pub feed_mode: String,
    /// Background auto-sync interval in minutes for subscribed remote Channel Pack JSON feeds (5..=1440).
    #[serde(default = "default_refresh_mins")]
    pub refresh_mins: u32,
    /// Broadcast epoch (UNIX timestamp in seconds) used as the shared t=0 anchor for `"live_24_7"` mode.
    #[serde(default)]
    pub epoch_unix: i64,
    /// Cached HTTP `ETag` from the last remote Channel Pack sync (`If-None-Match` conditional GET).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_etag: String,
    /// Banned/removed track keys (`yt:<id>` or `url:...`) excluded from Rebuild, Auto-Drip, & Sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for MusicVideoChannelSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "90s Music Videos".into(),
            callsign: "MUSIC".into(),
            genre: "90s grunge alternative rock".into(),
            seed_artists: "Nirvana, Soundgarden, Pearl Jam, Alice in Chains, Smashing Pumpkins".into(),
            year_min: Some(1990),
            year_max: Some(1999),
            bpm_min: Some(90),
            bpm_max: Some(145),
            track_count: 25,
            playlist_url: String::new(),
            m3u_path: String::new(),
            live_clock: false,
            drop_in_mid_song: false,
            auto_drip: true,
            show_chyron: true,
            badge_text: "VTV".into(),
            badge_image: String::new(),
            stinger_path: String::new(),
            stinger_urls: Vec::new(),
            subscribe_url: String::new(),
            feed_mode: default_feed_mode(),
            refresh_mins: default_refresh_mins(),
            epoch_unix: 0,
            last_etag: String::new(),
            blocked_ids: Vec::new(),
            enabled: true,
        }
    }
}

impl MusicVideoChannelSpec {
    pub fn ensure_id_and_path(&mut self) {
        if self.id.trim().is_empty() {
            self.id = slugify(&self.name);
        }
        if self.callsign.trim().is_empty() {
            self.callsign = make_callsign(&self.name);
        }
        if self.m3u_path.trim().is_empty() {
            if let Some(dir) = music_video_playlists_dir() {
                self.m3u_path = dir.join(format!("{}.m3u", self.id)).to_string_lossy().to_string();
            }
        }
    }

    pub fn resolved_m3u_path(&self) -> Option<PathBuf> {
        let p = self.m3u_path.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
        let slug = if self.id.trim().is_empty() {
            slugify(&self.name)
        } else {
            self.id.trim().to_string()
        };
        music_video_playlists_dir().map(|d| d.join(format!("{slug}.m3u")))
    }

    /// 1-click curated music video channel starter specs (with Tunebat-style year & BPM ranges).
    pub fn presets() -> Vec<(&'static str, MusicVideoChannelSpec)> {
        vec![
            (
                "90s Alt",
                MusicVideoChannelSpec {
                    id: "90s-alt".into(),
                    name: "90s Alt & Grunge".into(),
                    callsign: "ALT90".into(),
                    genre: "90s grunge alternative rock".into(),
                    seed_artists: "Nirvana, Soundgarden, Pearl Jam, Smashing Pumpkins, Weezer, Radiohead".into(),
                    year_min: Some(1990),
                    year_max: Some(1999),
                    bpm_min: Some(90),
                    bpm_max: Some(145),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
            (
                "80s Pop",
                MusicVideoChannelSpec {
                    id: "80s-pop".into(),
                    name: "80s Pop & New Wave".into(),
                    callsign: "POP80".into(),
                    genre: "80s new wave synthpop".into(),
                    seed_artists: "Tears for Fears, Depeche Mode, a-ha, Talking Heads, Duran Duran, New Order".into(),
                    year_min: Some(1980),
                    year_max: Some(1989),
                    bpm_min: Some(105),
                    bpm_max: Some(140),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
            (
                "90s Hip Hop",
                MusicVideoChannelSpec {
                    id: "90s-hip-hop".into(),
                    name: "90s Golden Age Hip Hop".into(),
                    callsign: "HIP90".into(),
                    genre: "90s golden age hip hop".into(),
                    seed_artists: "A Tribe Called Quest, Wu-Tang Clan, Nas, OutKast, Beastie Boys, Mobb Deep".into(),
                    year_min: Some(1988),
                    year_max: Some(1999),
                    bpm_min: Some(82),
                    bpm_max: Some(106),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
            (
                "Late Night Indie",
                MusicVideoChannelSpec {
                    id: "late-night-indie".into(),
                    name: "Late Night Indie & Shoegaze".into(),
                    callsign: "INDIE".into(),
                    genre: "shoegaze indie post-punk".into(),
                    seed_artists: "Pixies, Sonic Youth, My Bloody Valentine, Pavement, Blur, Cocteau Twins".into(),
                    year_min: Some(1986),
                    year_max: Some(1999),
                    bpm_min: Some(95),
                    bpm_max: Some(150),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
            (
                "Metal & Rock",
                MusicVideoChannelSpec {
                    id: "late-night-metal".into(),
                    name: "Late Night Metal".into(),
                    callsign: "METAL".into(),
                    genre: "thrash heavy metal".into(),
                    seed_artists: "Metallica, Megadeth, Iron Maiden, Pantera, Slayer, Alice in Chains".into(),
                    year_min: Some(1983),
                    year_max: Some(1996),
                    bpm_min: Some(105),
                    bpm_max: Some(180),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
            (
                "Synthwave",
                MusicVideoChannelSpec {
                    id: "late-night-synthwave".into(),
                    name: "Late Night Synthwave".into(),
                    callsign: "SYNTH".into(),
                    genre: "synthwave retrowave outrun".into(),
                    seed_artists: "Kavinsky, The Midnight, Carpenter Brut, Gunship, Timecop1983".into(),
                    year_min: Some(2010),
                    year_max: Some(2026),
                    bpm_min: Some(88),
                    bpm_max: Some(130),
                    track_count: 25,
                    badge_text: "VTV".into(),
                    ..Default::default()
                },
            ),
        ]
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MusicVideoConfig {
    #[serde(default)]
    pub channels: Vec<MusicVideoChannelSpec>,
}

/// Single resolved music video track stored in `#EXTM3U` and Shareable Channel Pack JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MusicVideoTrack {
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<u16>,
    #[serde(default = "default_track_duration")]
    pub duration_secs: f64,
    pub youtube_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thumbnail_url: String,
}

fn default_track_duration() -> f64 {
    230.0
}

/// Public, shareable Music Video Channel Pack JSON (hostable on GitHub / Gist / any URL).
/// Bundles channel identity (name, callsign, corner bug, custom stinger clip URLs), discovery
/// seeds, optional YouTube playlist URL, curated track list, and banned track IDs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareableChannelPack {
    #[serde(default = "default_pack_schema")]
    pub schema: String,
    pub name: String,
    #[serde(default)]
    pub callsign: String,
    #[serde(default = "default_badge_text")]
    pub badge_text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub badge_image: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub seed_artists: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_max: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm_max: Option<u16>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub playlist_url: String,
    #[serde(default = "default_feed_mode", skip_serializing_if = "is_default_feed_mode")]
    pub feed_mode: String,
    #[serde(default = "default_refresh_mins", skip_serializing_if = "is_default_refresh_mins")]
    pub refresh_mins: u32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub epoch_unix: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stingers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_ids: Vec<String>,
    #[serde(default)]
    pub tracks: Vec<MusicVideoTrack>,
}

fn default_pack_schema() -> String {
    "victr-music-channel-v1".into()
}

/// Builds zero-auth YouTube batch queue URLs (`https://www.youtube.com/watch_videos?video_ids=...`,
/// up to 50 videos per batch) so a user can open a curated `.m3u` in YouTube and save it as a real
/// public YouTube playlist in 1 click without needing Google API keys or OAuth!
pub fn youtube_batch_urls(tracks: &[MusicVideoTrack]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for t in tracks {
        if let Some(id) = extract_youtube_id(&t.youtube_url) {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    ids.chunks(50)
        .map(|chunk| format!("https://www.youtube.com/watch_videos?video_ids={}", chunk.join(",")))
        .collect()
}

/// Opens a URL in the user's default system browser.
pub fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", "", url]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

fn download_url_to_file(url: &str, dest: &Path) -> Result<(), String> {
    if dest.is_file() && std::fs::metadata(dest).map(|m| m.len() > 256).unwrap_or(false) {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let agent = make_agent();
    let resp = agent.get(url).call().map_err(|e| format!("GET {url} failed: {e}"))?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut bytes)
        .map_err(|e| format!("read failed: {e}"))?;
    if bytes.is_empty() {
        return Err("empty download".into());
    }
    std::fs::write(dest, &bytes).map_err(|e| format!("write {} failed: {e}", dest.display()))
}

pub(crate) struct AppliedChannelPack {
    pub spec: MusicVideoChannelSpec,
    pub added_count: usize,
    pub total_count: usize,
    pub stinger_count: usize,
    pub changed: bool,
}

fn normalize_feed_mode(raw: &str) -> String {
    match raw.trim() {
        "live_24_7" => "live_24_7".into(),
        "newest_first" => "newest_first".into(),
        _ => "shuffle".into(),
    }
}

/// Applies a parsed `ShareableChannelPack` onto disk (caching remote stingers/badge images,
/// preserving local `blocked_ids` & user toggles, saving `.m3u`, and detecting whether anything
/// actually changed so silent background RSS syncs skip redundant reloads).
pub(crate) fn apply_channel_pack_to_disk(
    pack: ShareableChannelPack,
    raw_source: &str,
    is_http: bool,
    prev: Option<&MusicVideoChannelSpec>,
    etag: String,
    on_progress: Option<&dyn Fn(String)>,
) -> Result<AppliedChannelPack, String> {
    let slug = prev
        .map(|p| p.id.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| slugify(&pack.name));

    // Merge pack blocklist with any local bans the user already made
    let mut blocked: Vec<String> = prev.map(|p| p.blocked_ids.clone()).unwrap_or_default();
    for b in &pack.blocked_ids {
        if !blocked.iter().any(|x| x == b) {
            blocked.push(b.clone());
        }
    }

    // Download & cache any remote stinger/bumper clips into ~/.config/victr/bumpers/<slug>/
    let mut stinger_path = prev.map(|p| p.stinger_path.clone()).unwrap_or_default();
    let mut cached_stingers = 0usize;
    if !pack.stingers.is_empty() {
        if let Some(bdir) = bumpers_dir().map(|d| d.join(&slug)) {
            let _ = std::fs::create_dir_all(&bdir);
            for (idx, st_url) in pack.stingers.iter().enumerate() {
                let u = st_url.trim();
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    continue;
                }
                if let Some(cb) = on_progress {
                    cb(format!(
                        "Caching stinger {}/{} for {}…",
                        idx + 1,
                        pack.stingers.len(),
                        pack.name
                    ));
                }
                let ext = u
                    .split('?')
                    .next()
                    .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
                    .filter(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "webm" | "mkv" | "mov"))
                    .unwrap_or("mp4");
                let dest = bdir.join(format!("stinger_{:02}.{ext}", idx + 1));
                if download_url_to_file(u, &dest).is_ok() {
                    cached_stingers += 1;
                }
            }
            if cached_stingers > 0 {
                stinger_path = bdir.to_string_lossy().to_string();
            }
        }
    }

    // Cache remote badge image locally if provided as HTTP(S) URL
    let mut badge_image = pack.badge_image.clone();
    if badge_image.starts_with("http://") || badge_image.starts_with("https://") {
        if let Some(bdir) = bumpers_dir().map(|d| d.join(&slug)) {
            let ext = badge_image
                .split('?')
                .next()
                .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
                .filter(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp"))
                .unwrap_or("png");
            let dest = bdir.join(format!("badge.{ext}"));
            if download_url_to_file(&badge_image, &dest).is_ok() {
                badge_image = dest.to_string_lossy().to_string();
            }
        }
    }

    let feed_mode = normalize_feed_mode(&pack.feed_mode);
    let refresh_mins = if pack.refresh_mins == 0 {
        default_refresh_mins()
    } else {
        pack.refresh_mins.clamp(5, 1440)
    };

    let mut spec = MusicVideoChannelSpec {
        id: slug.clone(),
        name: pack.name.clone(),
        callsign: if pack.callsign.trim().is_empty() {
            make_callsign(&pack.name)
        } else {
            pack.callsign.clone()
        },
        genre: pack.genre.clone(),
        seed_artists: pack.seed_artists.clone(),
        year_min: pack.year_min,
        year_max: pack.year_max,
        bpm_min: pack.bpm_min,
        bpm_max: pack.bpm_max,
        track_count: pack.tracks.len().clamp(10, 100),
        playlist_url: pack.playlist_url.clone(),
        m3u_path: prev.map(|p| p.m3u_path.clone()).unwrap_or_default(),
        live_clock: false,
        drop_in_mid_song: prev.map(|p| p.drop_in_mid_song).unwrap_or(false),
        auto_drip: prev.map(|p| p.auto_drip).unwrap_or(true),
        show_chyron: prev.map(|p| p.show_chyron).unwrap_or(true),
        badge_text: pack.badge_text.clone(),
        badge_image,
        stinger_path,
        stinger_urls: pack.stingers.clone(),
        subscribe_url: if is_http {
            raw_source.to_string()
        } else {
            prev.map(|p| p.subscribe_url.clone()).unwrap_or_default()
        },
        feed_mode,
        refresh_mins,
        epoch_unix: pack.epoch_unix,
        last_etag: if etag.is_empty() {
            prev.map(|p| p.last_etag.clone()).unwrap_or_default()
        } else {
            etag
        },
        blocked_ids: blocked.clone(),
        enabled: prev.map(|p| p.enabled).unwrap_or(true),
    };
    spec.ensure_id_and_path();

    let prev_tracks: Vec<MusicVideoTrack> = prev
        .and_then(|p| p.resolved_m3u_path())
        .and_then(|p| load_m3u_file(&p).ok())
        .unwrap_or_default();
    let prev_keys: Vec<String> = prev_tracks
        .iter()
        .map(|t| track_history_key(&t.youtube_url))
        .collect();
    let prev_key_set: HashSet<String> = prev_keys.iter().cloned().collect();

    let blocked_set: HashSet<String> = blocked.iter().cloned().collect();
    let mut seen_new: HashSet<String> = HashSet::new();
    let clean_tracks: Vec<MusicVideoTrack> = pack
        .tracks
        .into_iter()
        .filter(|t| {
            if t.youtube_url.trim().is_empty() {
                return false;
            }
            let k = track_history_key(&t.youtube_url);
            !blocked_set.contains(&k) && seen_new.insert(k)
        })
        .collect();

    let final_tracks = if !clean_tracks.is_empty() {
        if let Some(m3u_p) = spec.resolved_m3u_path() {
            save_m3u_file(&m3u_p, &spec, &clean_tracks)?;
            spec.m3u_path = m3u_p.to_string_lossy().to_string();
        }
        clean_tracks
    } else {
        // Pack references a YouTube playlist URL or discovery specs without inline tracks -> build now!
        let noop = |_m: String| {};
        let prog_cb: &dyn Fn(String) = on_progress.unwrap_or(&noop);
        let (m3u_p, built_tracks) = build_playlist_from_spec(&spec, prog_cb)?;
        spec.m3u_path = m3u_p.to_string_lossy().to_string();
        built_tracks
    };

    let new_keys: Vec<String> = final_tracks
        .iter()
        .map(|t| track_history_key(&t.youtube_url))
        .collect();
    let added_count = new_keys
        .iter()
        .filter(|k| !prev_key_set.contains(*k))
        .count();

    let meta_changed = prev.map_or(true, |p| {
        p.name != spec.name
            || p.callsign != spec.callsign
            || p.badge_text != spec.badge_text
            || p.badge_image != spec.badge_image
            || p.stinger_urls != spec.stinger_urls
            || p.feed_mode != spec.feed_mode
            || p.refresh_mins != spec.refresh_mins
            || p.epoch_unix != spec.epoch_unix
            || p.playlist_url != spec.playlist_url
            || p.blocked_ids != spec.blocked_ids
    });
    let changed = meta_changed || new_keys != prev_keys;

    Ok(AppliedChannelPack {
        spec,
        added_count,
        total_count: final_tracks.len(),
        stinger_count: cached_stingers,
        changed,
    })
}

impl MusicVideoTrack {
    pub fn display_label(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else if self.title.is_empty() {
            self.artist.clone()
        } else {
            format!("{} - {}", self.artist, self.title)
        }
    }

    pub fn chyron_subline(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.album.trim().is_empty() {
            parts.push(self.album.trim().to_string());
        }
        if let Some(y) = self.year {
            parts.push(y.to_string());
        }
        if parts.is_empty() {
            if let Some(b) = self.bpm {
                parts.push(format!("{b} BPM"));
            }
        }
        parts.join(" · ")
    }
}

pub fn config_path() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("music_videos.json")))
}

pub fn history_path() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("music_videos_history.json")))
}

/// Persistent play history (`track_history_key(youtube_url)` -> UNIX seconds last played).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MusicVideoHistory {
    #[serde(default)]
    pub last_played: HashMap<String, i64>,
}

pub fn load_history() -> MusicVideoHistory {
    let Some(path) = history_path() else { return MusicVideoHistory::default() };
    let text = std::fs::read_to_string(&path).or_else(|_| {
        let legacy = path.with_file_name(["m", "tv_history.json"].concat());
        std::fs::read_to_string(legacy)
    });
    let Ok(text) = text else { return MusicVideoHistory::default() };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_history(hist: &MusicVideoHistory) -> Result<(), String> {
    let Some(path) = history_path() else { return Err("no config dir".into()) };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::to_string_pretty(hist).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| e.to_string())
}

/// Normalizes a YouTube URL (watch?v=, youtu.be/, /shorts/) to a canonical `yt:<id>` key
/// so play history and deduplication match across URL formats.
pub fn extract_youtube_id(url: &str) -> Option<String> {
    let u = url.trim();
    if let Some(pos) = u.find("v=") {
        let rest = &u[pos + 2..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() >= 8 {
            return Some(id);
        }
    }
    for prefix in ["youtu.be/", "/shorts/", "/embed/"] {
        if let Some(pos) = u.find(prefix) {
            let rest = &u[pos + prefix.len()..];
            let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
            if id.len() >= 8 {
                return Some(id);
            }
        }
    }
    None
}

pub fn track_history_key(url: &str) -> String {
    if let Some(id) = extract_youtube_id(url) {
        format!("yt:{id}")
    } else {
        url.trim().to_string()
    }
}

static RNG_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_entropy_u64() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let seq = RNG_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut z = nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Shuffled least-recently-played ("shuffle-bag") track selector:
/// - Prioritizes never-played tracks (`last_played == 0`, including freshly dripped-in videos).
/// - Otherwise selects randomly from the oldest ~35% of `last_played` timestamps (round-robin
///   dupe reduction without looping in a fixed order).
/// - Avoids back-to-back tracks from the same artist whenever another artist is in the pool.
pub fn pick_lively_index(
    items: &[MediaItem],
    track_meta: &HashMap<String, MusicVideoTrack>,
    history: &HashMap<String, i64>,
    current_item_id: Option<&str>,
    recent_keys: &[String],
    exclude_key: Option<&str>,
    rng_seed: u64,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    if items.len() == 1 {
        return Some(0);
    }

    let current_artist: Option<String> = current_item_id
        .and_then(|cid| track_meta.get(cid))
        .map(|t| t.artist.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty());

    let mut candidates: Vec<(usize, i64, bool)> = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        if current_item_id == Some(item.id.as_str()) {
            continue;
        }
        let key = track_history_key(&item.stream_url);
        if exclude_key.is_some_and(|ex| ex == key) && items.len() > 2 {
            continue;
        }
        let is_recent = recent_keys.iter().any(|r| r == &key);
        let lp = if is_recent {
            i64::MAX - 1
        } else {
            history.get(&key).copied().unwrap_or(0)
        };
        let same_artist = current_artist.as_ref().is_some_and(|ca| {
            track_meta
                .get(&item.id)
                .map(|t| t.artist.trim().to_ascii_lowercase() == *ca)
                .unwrap_or(false)
        });
        candidates.push((idx, lp, same_artist));
    }
    if candidates.is_empty() {
        return Some(0);
    }

    // 1. Prefer never-played tracks (last_played == 0) first so brand-new & unplayed videos shine.
    let mut pool: Vec<(usize, bool)> = candidates
        .iter()
        .filter(|(_, lp, _)| *lp == 0)
        .map(|(idx, _, sa)| (*idx, *sa))
        .collect();

    // 2. Otherwise take the oldest ~35% of last_played timestamps (min 3, max 12) for lively
    //    shuffled round-robin rotation with minimal repeats.
    if pool.is_empty() {
        candidates.sort_by_key(|(_, lp, _)| *lp);
        let bag_len = ((candidates.len() as f32 * 0.35).ceil() as usize)
            .clamp(3, 12)
            .min(candidates.len());
        pool = candidates
            .iter()
            .take(bag_len)
            .map(|(idx, _, sa)| (*idx, *sa))
            .collect();
    }

    // 3. Avoid back-to-back songs by the same artist if any other artist is available in the pool.
    let diff_artist: Vec<usize> = pool
        .iter()
        .filter(|(_, sa)| !*sa)
        .map(|(idx, _)| *idx)
        .collect();
    let final_pool: Vec<usize> = if !diff_artist.is_empty() {
        diff_artist
    } else {
        pool.into_iter().map(|(idx, _)| idx).collect()
    };

    let pick_i = (rng_seed as usize) % final_pool.len();
    Some(final_pool[pick_i])
}

/// Deterministic 24/7 shared broadcast clock for `feed_mode == "live_24_7"`.
/// Maps `(now_unix - epoch_unix) mod total_playlist_duration` to `(track_index, seek_offset_secs)`
/// so every subscriber tuning into the same channel JSON lands on the exact same video at the exact same second.
pub fn resolve_live_24_7_position(
    items: &[MediaItem],
    epoch_unix: i64,
    now_unix: i64,
) -> Option<(usize, f64)> {
    if items.is_empty() {
        return None;
    }
    let total: f64 = items.iter().map(|i| i.runtime_secs.max(30.0)).sum();
    if total <= 0.0 {
        return Some((0, 0.0));
    }
    let elapsed = (now_unix.saturating_sub(epoch_unix)) as f64;
    let mut pos = elapsed.rem_euclid(total);
    for (idx, item) in items.iter().enumerate() {
        let dur = item.runtime_secs.max(30.0);
        if pos < dur || idx + 1 == items.len() {
            let clamped = pos.max(0.0).min((dur - 1.0).max(0.0));
            return Some((idx, clamped));
        }
        pos -= dur;
    }
    Some((0, 0.0))
}

/// RSS-style `"newest_first"` selector: plays unplayed tracks strictly in feed order first
/// (so newly synced videos play immediately in order), then falls back to the oldest-played track.
pub fn pick_newest_first_index(
    items: &[MediaItem],
    history: &HashMap<String, i64>,
    current_item_id: Option<&str>,
    recent_keys: &[String],
    exclude_key: Option<&str>,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    if items.len() == 1 {
        return Some(0);
    }
    let recent_set: HashSet<&str> = recent_keys.iter().map(|s| s.as_str()).collect();

    // 1. First unplayed item in feed order (excluding current, PiP duplicate, & session recent)
    for (idx, item) in items.iter().enumerate() {
        if current_item_id == Some(item.id.as_str()) {
            continue;
        }
        let key = track_history_key(&item.stream_url);
        if exclude_key == Some(key.as_str()) && items.len() > 2 {
            continue;
        }
        if !recent_set.contains(key.as_str()) && history.get(&key).copied().unwrap_or(0) == 0 {
            return Some(idx);
        }
    }

    // 2. Fallback: oldest-played item (preferring non-recent), breaking ties by feed order
    let mut best: Option<(usize, bool, i64)> = None;
    for (idx, item) in items.iter().enumerate() {
        if current_item_id == Some(item.id.as_str()) {
            continue;
        }
        let key = track_history_key(&item.stream_url);
        if exclude_key == Some(key.as_str()) && items.len() > 2 {
            continue;
        }
        let is_recent = recent_set.contains(key.as_str());
        let lp = history.get(&key).copied().unwrap_or(0);
        let better = match best {
            None => true,
            Some((best_idx, best_recent, best_lp)) => {
                (is_recent, lp, idx) < (best_recent, best_lp, best_idx)
            }
        };
        if better {
            best = Some((idx, is_recent, lp));
        }
    }
    best.map(|(i, _, _)| i).or(Some(0))
}

/// Merges freshly dripped tracks into an existing playlist, deduplicating by video ID/URL
/// and trimming oldest-played entries only if the playlist exceeds `max_tracks`.
pub fn merge_dripped_tracks(
    existing: &[MusicVideoTrack],
    new_tracks: &[MusicVideoTrack],
    history: &HashMap<String, i64>,
    max_tracks: usize,
) -> (Vec<MusicVideoTrack>, usize) {
    let mut out = existing.to_vec();
    let mut seen_keys: HashSet<String> = existing.iter().map(|t| track_history_key(&t.youtube_url)).collect();
    let mut seen_norm: HashSet<String> = existing.iter().map(|t| norm_key(&t.artist, &t.title)).collect();
    let mut added = 0usize;

    for t in new_tracks {
        let k = track_history_key(&t.youtube_url);
        let nk = norm_key(&t.artist, &t.title);
        if seen_keys.insert(k) && (t.title.is_empty() || seen_norm.insert(nk)) {
            out.push(t.clone());
            added += 1;
        }
    }

    if out.len() > max_tracks && max_tracks > 0 {
        let excess = out.len() - max_tracks;
        let protected_start = out.len().saturating_sub(added);
        let mut removable: Vec<(usize, i64)> = (0..protected_start)
            .map(|i| {
                let lp = history
                    .get(&track_history_key(&out[i].youtube_url))
                    .copied()
                    .unwrap_or(0);
                // Prefer evicting tracks that have already been played (lp > 0) before unplayed ones
                let sort_key = if lp > 0 { lp } else { i64::MAX };
                (i, sort_key)
            })
            .collect();
        removable.sort_by_key(|(_, k)| *k);
        let drop_set: HashSet<usize> = removable.into_iter().take(excess).map(|(i, _)| i).collect();
        let mut trimmed = Vec::with_capacity(max_tracks);
        for (i, t) in out.into_iter().enumerate() {
            if !drop_set.contains(&i) {
                trimmed.push(t);
            }
        }
        out = trimmed;
    }

    (out, added)
}

pub fn music_video_playlists_dir() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("music_videos")))
}

pub fn bumpers_dir() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("bumpers")))
}

/// Resolves a stinger/bumper setting (a single local video file or a folder of video clips)
/// into a concrete playable local file path, picking randomly when given a folder.
pub fn pick_stinger_file(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return None;
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest))
    } else {
        None
    };
    let mut candidate = expanded.unwrap_or_else(|| PathBuf::from(trimmed));
    if !candidate.is_absolute() {
        if let Some(cfg_dir) = crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.to_path_buf())) {
            let joined = cfg_dir.join(&candidate);
            if joined.exists() {
                candidate = joined;
            }
        }
    }
    if candidate.is_file() {
        return Some(candidate);
    }
    if candidate.is_dir() {
        let mut videos: Vec<PathBuf> = std::fs::read_dir(&candidate)
            .ok()?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| {
                            matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "mp4" | "webm" | "mkv" | "mov" | "avi" | "ts" | "m4v"
                            )
                        })
            })
            .collect();
        if videos.is_empty() {
            return None;
        }
        videos.sort();
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        return Some(videos.swap_remove(seed % videos.len()));
    }
    None
}

/// Picks the best short station ID / bumper clip (3–25s) from a list of YouTube search candidates.
pub fn pick_short_bumper_candidate(cands: &[YtCandidate]) -> Option<&YtCandidate> {
    cands
        .iter()
        .filter(|c| {
            let t = c.title.to_ascii_lowercase();
            let bad = t.contains("compilation") || t.contains("1 hour") || t.contains("all bumpers");
            !bad && c.duration_secs.is_some_and(|d| (3.0..=25.0).contains(&d))
        })
        .max_by_key(|c| {
            let d = c.duration_secs.unwrap_or(10.0);
            let t = c.title.to_ascii_lowercase();
            let mut s = 0i32;
            if (4.0..=14.0).contains(&d) {
                s += 30;
            }
            if t.contains("bumper") || t.contains("ident") || t.contains("id") || t.contains("stinger") {
                s += 25;
            }
            s
        })
}

pub fn load_config() -> MusicVideoConfig {
    let Some(path) = config_path() else { return MusicVideoConfig::default() };
    let text = std::fs::read_to_string(&path).or_else(|_| {
        let legacy = path.with_file_name(["m", "tv.json"].concat());
        std::fs::read_to_string(legacy)
    });
    let Ok(text) = text else { return MusicVideoConfig::default() };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_config(cfg: &MusicVideoConfig) -> Result<(), String> {
    let path = config_path().ok_or_else(|| "Couldn't locate config folder.".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create config folder: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("Couldn't save music video channel config: {e}"))
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in s.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "music-video-channel".into()
    } else {
        trimmed.to_string()
    }
}

// ------------------------------------------------------------------ M3U Read / Write

fn escape_attr(s: &str) -> String {
    s.replace('"', "'").replace(['\r', '\n'], " ").trim().to_string()
}

fn parse_attr(line: &str, key: &str) -> Option<String> {
    let pat = format!("{key}=\"");
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

/// Serializes a music video channel's resolved YouTube tracks into a standard `#EXTM3U` file.
pub fn serialize_m3u(spec: &MusicVideoChannelSpec, tracks: &[MusicVideoTrack]) -> String {
    let mut out = String::from("#EXTM3U\n");
    if let Ok(spec_json) = serde_json::to_string(spec) {
        out.push_str(&format!("#VICTR-MUSIC-VIDEO-SPEC:{spec_json}\n"));
    }
    for t in tracks {
        let secs = t.duration_secs.round().max(1.0) as i64;
        let mut attrs = Vec::new();
        if !t.artist.trim().is_empty() {
            attrs.push(format!("artist=\"{}\"", escape_attr(&t.artist)));
        }
        if !t.title.trim().is_empty() {
            attrs.push(format!("title=\"{}\"", escape_attr(&t.title)));
        }
        if !t.album.trim().is_empty() {
            attrs.push(format!("album=\"{}\"", escape_attr(&t.album)));
        }
        if let Some(y) = t.year {
            attrs.push(format!("year=\"{y}\""));
        }
        if let Some(b) = t.bpm {
            attrs.push(format!("bpm=\"{b}\""));
        }
        if !t.thumbnail_url.trim().is_empty() {
            attrs.push(format!("tvg-logo=\"{}\"", escape_attr(&t.thumbnail_url)));
        }
        let attr_str = if attrs.is_empty() {
            String::new()
        } else {
            format!(" {}", attrs.join(" "))
        };
        let label = escape_attr(&t.display_label());
        out.push_str(&format!("#EXTINF:{secs}{attr_str},{label}\n{}\n", t.youtube_url.trim()));
    }
    out
}

/// Parses a standard `#EXTM3U` file into `MusicVideoTrack` entries (preserving artist/title/album/year/bpm
/// attributes when present, and gracefully parsing plain `#EXTINF:<secs>,Artist - Title` lines).
pub fn parse_m3u(text: &str) -> Vec<MusicVideoTrack> {
    let mut tracks = Vec::new();
    let mut pending_meta: Option<(f64, String, String, String, Option<u16>, Option<u16>, String)> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (meta_part, display_part) = rest.split_once(',').unwrap_or((rest, ""));
            let dur_secs = meta_part
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<f64>().ok())
                .filter(|&d| d > 10.0)
                .unwrap_or(240.0);
            let mut artist = parse_attr(meta_part, "artist").unwrap_or_default();
            let mut title = parse_attr(meta_part, "title").unwrap_or_default();
            let album = parse_attr(meta_part, "album").unwrap_or_default();
            let year = parse_attr(meta_part, "year").and_then(|s| s.parse::<u16>().ok());
            let bpm = parse_attr(meta_part, "bpm").and_then(|s| s.parse::<u16>().ok());
            let logo = parse_attr(meta_part, "tvg-logo").unwrap_or_default();

            if artist.is_empty() && title.is_empty() {
                let (a, t) = split_artist_title(display_part, "");
                artist = a;
                title = t;
            }
            pending_meta = Some((dur_secs, artist, title, album, year, bpm, logo));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let (dur, artist, title, album, year, bpm, logo) = pending_meta.take().unwrap_or_else(|| {
            (240.0, String::new(), line.to_string(), String::new(), None, None, String::new())
        });
        tracks.push(MusicVideoTrack {
            artist,
            title,
            album,
            year,
            bpm,
            duration_secs: dur,
            youtube_url: line.to_string(),
            thumbnail_url: logo,
        });
    }
    tracks
}

pub fn load_m3u_file(path: &Path) -> Result<Vec<MusicVideoTrack>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    Ok(parse_m3u(&text))
}

pub fn save_m3u_file(path: &Path, spec: &MusicVideoChannelSpec, tracks: &[MusicVideoTrack]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
    }
    let body = serialize_m3u(spec, tracks);
    std::fs::write(path, body).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

// ------------------------------------------------------------------ Title / Candidate Helpers

/// Strips YouTube music-video boilerplate like `(Official Music Video)`, `[4K Remaster]`, `[HD]`
/// so the music video chyron reads cleanly like real 1990s broadcast credits.
pub fn clean_video_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    let junk_tags = [
        "official music video",
        "official video",
        "official hd video",
        "official 4k video",
        "official lyric video",
        "music video",
        "official audio",
        "remastered",
        "4k remaster",
        "hd remaster",
        "hq",
        "hd",
        "4k",
        "vevo",
    ];
    for (open, close) in [('(', ')'), ('[', ']')] {
        loop {
            let mut removed = false;
            if let Some(a) = s.rfind(open) {
                if let Some(rel_b) = s[a..].find(close) {
                    let b = a + rel_b;
                    let inside = s[a + 1..b].to_ascii_lowercase();
                    if junk_tags.iter().any(|j| inside.contains(j)) {
                        s.replace_range(a..=b, "");
                        s = s.trim().to_string();
                        removed = true;
                    }
                }
            }
            if !removed {
                break;
            }
        }
    }
    s.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '|' || c == '—')
        .to_string()
}

/// Splits `"Artist - Song Title (Official Music Video)"` into `(Artist, Song Title)`.
pub fn split_artist_title(raw_title: &str, fallback_uploader: &str) -> (String, String) {
    let cleaned = clean_video_title(raw_title);
    for sep in [" - ", " – ", " — ", " | "] {
        if let Some((a, t)) = cleaned.split_once(sep) {
            let a = a.trim();
            let t = t.trim().trim_matches('"').trim();
            if !a.is_empty() && !t.is_empty() {
                return (a.to_string(), t.to_string());
            }
        }
    }
    let up = fallback_uploader
        .trim()
        .trim_end_matches("VEVO")
        .trim_end_matches("Vevo")
        .trim_end_matches(" - Topic")
        .trim_end_matches(" Official")
        .trim();
    (up.to_string(), cleaned)
}

/// Classic 80s/90s music-video lower-third chyron alpha envelope:
/// appears ~2.5s–11.2s into the song and again ~16s–7.8s before the end.
pub fn chyron_alpha(pos_secs: f64, dur_secs: f64) -> f32 {
    let fade_window = |t: f64, t_in0: f64, t_in1: f64, t_out0: f64, t_out1: f64| -> f32 {
        if t < t_in0 || t > t_out1 {
            0.0
        } else if t < t_in1 {
            ((t - t_in0) / (t_in1 - t_in0).max(0.01)) as f32
        } else if t > t_out0 {
            ((t_out1 - t) / (t_out1 - t_out0).max(0.01)) as f32
        } else {
            1.0
        }
    };
    let intro = fade_window(pos_secs, 2.5, 3.1, 10.4, 11.2);
    let outro = if dur_secs >= 45.0 {
        let rem = dur_secs - pos_secs;
        fade_window(rem, 7.8, 8.6, 15.4, 16.0)
    } else {
        0.0
    };
    intro.max(outro).clamp(0.0, 1.0)
}

#[derive(Clone, Debug)]
struct CandidateTrack {
    artist: String,
    title: String,
    album: String,
    year: Option<u16>,
    bpm: Option<u16>,
    duration_secs: f64,
    deezer_id: Option<u64>,
    artwork_url: String,
    from_seed_graph: bool,
    seed_votes: usize,
}

#[derive(Clone, Debug)]
pub struct YtCandidate {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration_secs: Option<f64>,
    pub thumbnail: String,
}

/// Returns `true` for YouTube Music auto-generated still-image "Art Tracks" (`Artist - Topic`,
/// `lh3.googleusercontent.com` square album covers), static audio uploads, visualizers,
/// lyric videos, covers, reactions, and non-music-video clutter.
pub fn is_static_art_track(cand: &YtCandidate) -> bool {
    let ch_low = cand.channel.trim().to_ascii_lowercase();
    let t_low = cand.title.trim().to_ascii_lowercase();
    let thumb_low = cand.thumbnail.trim().to_ascii_lowercase();

    // Auto-generated YouTube Music Art Tracks always use `"<Artist> - Topic"` channels
    // and/or `lh3.googleusercontent.com` square album-cover thumbnails.
    if ch_low.ends_with(" - topic")
        || ch_low == "topic"
        || ch_low.contains("auto-generated by youtube")
        || thumb_low.contains("lh3.googleusercontent.com")
    {
        return true;
    }

    for bad in [
        "official audio",
        "audio only",
        "(audio)",
        "[audio]",
        "visualizer",
        "visualiser",
        "lyric video",
        "(lyrics)",
        "[lyrics]",
        "with lyrics",
        "karaoke",
        "cover",
        "reaction",
        "slowed",
        "reverb",
        "nightcore",
        "instrumental",
        "1 hour",
        "10 hour",
        "interview",
        "podcast",
        "tutorial",
        "lesson",
        "#shorts",
        "full album",
        "sped up",
        "provided to youtube",
    ] {
        if t_low.contains(bad) {
            return true;
        }
    }
    false
}

/// Returns `true` when the YouTube result has a positive signal that it is an actual
/// filmed music video (and not a static album-cover audio upload).
pub fn has_music_video_signal(cand: &YtCandidate) -> bool {
    if is_static_art_track(cand) {
        return false;
    }
    let t_low = cand.title.to_ascii_lowercase();
    let ch_low = cand.channel.to_ascii_lowercase();
    for good in [
        "official music video",
        "official video",
        "music video",
        "official hd video",
        "official 4k video",
        "(video)",
        "[video]",
        "(mv)",
        "[mv]",
        "m/v",
        "video clip",
        "videoclip",
        "promo video",
        "official clip",
        "remastered video",
    ] {
        if t_low.contains(good) {
            return true;
        }
    }
    if t_low.contains("video") && !t_low.contains("lyric") && !t_low.contains("audio") {
        return true;
    }
    // Official VEVO channels upload genuine music videos once audio/lyric/visualizer are excluded
    ch_low.contains("vevo") && !t_low.contains("audio") && !t_low.contains("lyric")
}

fn strip_bracketed(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth_p = 0u32;
    let mut depth_b = 0u32;
    for ch in s.chars() {
        match ch {
            '(' => depth_p += 1,
            ')' => depth_p = depth_p.saturating_sub(1),
            '[' => depth_b += 1,
            ']' => depth_b = depth_b.saturating_sub(1),
            _ if depth_p == 0 && depth_b == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn compact_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn all_alnum_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn significant_tokens(s: &str) -> Vec<String> {
    let stripped = strip_bracketed(s);
    let raw = all_alnum_tokens(&stripped);
    let filtered: Vec<String> = raw
        .iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "the"
                    | "and"
                    | "feat"
                    | "ft"
                    | "with"
                    | "official"
                    | "music"
                    | "video"
                    | "remaster"
                    | "remastered"
                    | "version"
                    | "edit"
                    | "mix"
                    | "vevo"
                    | "hd"
                    | "4k"
            )
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        raw
    } else {
        filtered
    }
}

/// Verifies that a YouTube candidate's title/channel actually matches the requested `artist` AND `title`.
/// Prevents YouTube search fallbacks (e.g. random VEVO Coldplay or trap videos) from slipping through
/// when an obscure song has no official video on YouTube.
pub fn youtube_matches_artist_and_title(cand: &YtCandidate, artist: &str, title: &str) -> bool {
    // 1. Artist match (against title + channel)
    let artist_trimmed = artist.trim();
    if !artist_trimmed.is_empty() {
        let hay = format!("{} {}", cand.title, cand.channel);
        let hay_compact = compact_alnum(&hay);
        let hay_tokens: HashSet<String> = all_alnum_tokens(&hay).into_iter().collect();

        let a_compact = compact_alnum(artist_trimmed);
        let a_no_the = a_compact.strip_prefix("the").unwrap_or(&a_compact);
        let a_tokens = significant_tokens(artist_trimmed);
        let needed = ((a_tokens.len() * 2 + 2) / 3).max(1);
        let matched = a_tokens.iter().filter(|t| hay_tokens.contains(*t)).count();

        let artist_ok = (!a_compact.is_empty() && hay_compact.contains(&a_compact))
            || (a_no_the.len() >= 3 && hay_compact.contains(a_no_the))
            || (!a_tokens.is_empty() && matched >= needed);
        if !artist_ok {
            return false;
        }
    }

    // 2. Title match (against video title)
    let title_trimmed = title.trim();
    if !title_trimmed.is_empty() {
        let t_clean = strip_bracketed(title_trimmed);
        let t_base = t_clean.split(" - ").next().unwrap_or(&t_clean);
        let t_compact = compact_alnum(t_base);
        let title_hay_compact = compact_alnum(&cand.title);
        let title_hay_tokens: HashSet<String> = all_alnum_tokens(&cand.title).into_iter().collect();
        let t_tokens = significant_tokens(t_base);
        let needed = ((t_tokens.len() + 1) / 2).max(1);
        let matched = t_tokens.iter().filter(|t| title_hay_tokens.contains(*t)).count();

        let title_ok = (!t_compact.is_empty() && title_hay_compact.contains(&t_compact))
            || (!t_tokens.is_empty() && matched >= needed);
        if !title_ok {
            return false;
        }
    }

    true
}

/// Checks whether a Deezer artist search result actually matches the requested seed artist name
/// (prevents ambiguous names or typos from resolving to an unrelated trap/EDM artist).
pub fn deezer_artist_name_matches(seed: &str, candidate: &str) -> bool {
    let s_compact = compact_alnum(seed);
    let c_compact = compact_alnum(candidate);
    if s_compact.is_empty() || c_compact.is_empty() {
        return false;
    }
    let s_no_the = s_compact.strip_prefix("the").unwrap_or(&s_compact);
    let c_no_the = c_compact.strip_prefix("the").unwrap_or(&c_compact);
    if s_compact == c_compact || (!s_no_the.is_empty() && s_no_the == c_no_the) {
        return true;
    }
    let s_toks: HashSet<String> = significant_tokens(seed).into_iter().collect();
    let c_toks: HashSet<String> = significant_tokens(candidate).into_iter().collect();
    !s_toks.is_empty() && s_toks == c_toks
}

fn is_reissue_or_compilation(album: &str, title: &str) -> bool {
    let combined = format!("{} {}", album, title).to_ascii_lowercase();
    for kw in [
        "remaster",
        "best of",
        "greatest",
        "anthology",
        "collection",
        "deluxe",
        "anniversary",
        "expanded",
        "golden best",
        "expressions",
        "essential",
        "complete",
        "edition",
        "singles",
        "archive",
        "reissue",
        "live",
    ] {
        if combined.contains(kw) {
            return true;
        }
    }
    false
}

/// Hard-enforces channel release year and BPM bounds so out-of-era tracks (e.g. 2024 trap on
/// 1986–1999 indie, or 2015 pop on 1972–1994 City Pop) are rejected instead of slipping through.
/// Allows verified seed-graph compilation/remaster reissues (e.g. a 2008 Best Of for an 80s artist).
pub fn candidate_passes_strict_bounds(
    year: Option<u16>,
    bpm: Option<u16>,
    album: &str,
    title: &str,
    spec: &MusicVideoChannelSpec,
    from_seed_graph: bool,
) -> bool {
    if let Some(y) = year {
        if let Some(lo) = spec.year_min {
            if y < lo.saturating_sub(2) {
                return false;
            }
        }
        if let Some(hi) = spec.year_max {
            let grace = if from_seed_graph { 3 } else { 2 };
            if y > hi.saturating_add(grace) {
                let reissue_ok = from_seed_graph && is_reissue_or_compilation(album, title);
                if !reissue_ok {
                    return false;
                }
            }
        }
    }
    if let Some(b) = bpm {
        if spec.bpm_min.is_some() || spec.bpm_max.is_some() {
            let lo = spec.bpm_min.unwrap_or(0).saturating_sub(8);
            let hi = spec.bpm_max.unwrap_or(u16::MAX).saturating_add(8);
            let in_range = |v: u16| v >= lo && v <= hi;
            // Allow half-time / double-time BPM detection common on Deezer
            if !(in_range(b) || in_range(b.saturating_mul(2)) || in_range(b / 2)) {
                return false;
            }
        }
    }
    true
}

/// Scores a YouTube search result so genuine official music videos win over still-image
/// YouTube Music Art Tracks, lyric videos, covers, reactions, shorts, and 1-hour loops.
/// Hard-rejects (`-1000`) any video whose title/channel does not match the requested artist & song.
pub fn score_youtube_candidate(
    cand: &YtCandidate,
    artist: &str,
    title: &str,
    expected_dur: f64,
) -> i32 {
    if is_static_art_track(cand) || !youtube_matches_artist_and_title(cand, artist, title) {
        return -1000;
    }
    let t_low = cand.title.to_ascii_lowercase();
    let ch_low = cand.channel.to_ascii_lowercase();
    let a_low = artist.to_ascii_lowercase();
    let s_low = title.to_ascii_lowercase();
    let mut score = 0i32;

    if t_low.contains("official music video") || t_low.contains("official video") {
        score += 55;
    } else if t_low.contains("music video") || t_low.contains("official hd video") || t_low.contains("official 4k video") {
        score += 38;
    } else if has_music_video_signal(cand) {
        score += 22;
    } else {
        score -= 40;
    }

    if ch_low.contains("vevo") {
        score += 30;
    } else if !a_low.is_empty() && ch_low.contains(&a_low) {
        score += 18;
    }
    if !a_low.is_empty() && t_low.contains(&a_low) {
        score += 12;
    }
    if !s_low.is_empty() && t_low.contains(&s_low) {
        score += 15;
    }
    if t_low.contains("audio") || t_low.contains("lyric") {
        score -= 60;
    }
    if t_low.contains("live at") || t_low.contains("live from") {
        score -= 22;
    }

    if let Some(d) = cand.duration_secs {
        if d < 75.0 || d > 720.0 {
            score -= 60;
        } else if expected_dur > 60.0 {
            let diff = (d - expected_dur).abs();
            if diff <= 35.0 {
                score += 22;
            } else if diff <= 95.0 {
                // Music videos often include a 30-90s cinematic intro/outro
                score += 16;
            } else if diff > 180.0 {
                score -= 25;
            }
        }
    }
    score
}

fn norm_key(artist: &str, title: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    // Strip "(Remastered ...)" / "- Remastered" suffixes when deduplicating
    let t_base = title
        .split('(')
        .next()
        .unwrap_or(title)
        .split(" - ")
        .next()
        .unwrap_or(title);
    format!("{}::{}", clean(artist), clean(t_base))
}

fn matches_spec_bounds(c: &CandidateTrack, spec: &MusicVideoChannelSpec) -> (bool, bool) {
    let year_ok = match (spec.year_min, spec.year_max, c.year) {
        (None, None, _) => true,
        (min, max, Some(y)) => min.is_none_or(|lo| y >= lo) && max.is_none_or(|hi| y <= hi),
        (_, _, None) => false,
    };
    let bpm_ok = match (spec.bpm_min, spec.bpm_max, c.bpm) {
        (None, None, _) => true,
        (min, max, Some(b)) => min.is_none_or(|lo| b >= lo) && max.is_none_or(|hi| b <= hi),
        (_, _, None) => false,
    };
    (year_ok, bpm_ok)
}

// ------------------------------------------------------------------ Network Discovery + yt-dlp

fn make_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(15))
        .build()
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn get_json_value(agent: &ureq::Agent, url: &str) -> Option<serde_json::Value> {
    let resp = agent
        .get(url)
        .set("User-Agent", "ViCTR/0.5 (CRT Music Video Builder)")
        .call()
        .ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    serde_json::from_reader(resp.into_reader()).ok()
}

fn parse_year_prefix(date_str: &str) -> Option<u16> {
    let y: u16 = date_str.trim().get(0..4)?.parse().ok()?;
    (1950..=2035).contains(&y).then_some(y)
}

fn resolve_deezer_artist_id(agent: &ureq::Agent, seed: &str) -> Option<u64> {
    let q = url_encode(seed.trim());
    let val = get_json_value(agent, &format!("https://api.deezer.com/search/artist?q={q}&limit=8"))?;
    let arr = val.get("data")?.as_array()?;
    for item in arr {
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if deezer_artist_name_matches(seed, name) {
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()) {
                return Some(id);
            }
        }
    }
    None
}

fn deezer_push_tracks(
    arr: &[serde_json::Value],
    out: &mut Vec<CandidateTrack>,
    seen: &mut HashSet<String>,
    from_seed_graph: bool,
    seed_votes: usize,
) {
    for item in arr {
        let title = item.get("title_short").or_else(|| item.get("title")).and_then(|v| v.as_str()).unwrap_or("").trim();
        let artist = item.get("artist").and_then(|a| a.get("name")).and_then(|v| v.as_str()).unwrap_or("").trim();
        if title.is_empty() || artist.is_empty() {
            continue;
        }
        let key = norm_key(artist, title);
        if !seen.insert(key) {
            continue;
        }
        let album = item.get("album").and_then(|a| a.get("title")).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let artwork = item
            .get("album")
            .and_then(|a| a.get("cover_medium").or_else(|| a.get("cover")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let dur = item.get("duration").and_then(|v| v.as_f64()).unwrap_or(220.0);
        let id = item.get("id").and_then(|v| v.as_u64());
        let year = item.get("release_date").and_then(|v| v.as_str()).and_then(parse_year_prefix);
        let bpm = item
            .get("bpm")
            .and_then(|v| v.as_f64())
            .filter(|&b| b >= 45.0 && b <= 240.0)
            .map(|b| b.round() as u16);
        out.push(CandidateTrack {
            artist: artist.to_string(),
            title: title.to_string(),
            album,
            year,
            bpm,
            duration_secs: dur,
            deezer_id: id,
            artwork_url: artwork,
            from_seed_graph,
            seed_votes,
        });
    }
}

fn discover_candidates(spec: &MusicVideoChannelSpec, progress: &dyn Fn(String)) -> Vec<CandidateTrack> {
    let agent = make_agent();
    let mut pool: Vec<CandidateTrack> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let want = spec.track_count.clamp(5, 100);
    let need_detail_enrichment =
        spec.bpm_min.is_some() || spec.bpm_max.is_some() || spec.year_min.is_some() || spec.year_max.is_some();

    let seeds: Vec<String> = spec
        .seed_artists
        .split([',', '\n', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // 1. Verified seed artists via Deezer (top tracks + multi-seed consensus related neighbors)
    let mut rel_votes: HashMap<u64, usize> = HashMap::new();
    let mut seed_artist_ids: HashSet<u64> = HashSet::new();
    for seed in seeds.iter().take(12) {
        progress(format!("Discovering tracks for {seed}…"));
        if let Some(aid) = resolve_deezer_artist_id(&agent, seed) {
            if seed_artist_ids.insert(aid) {
                if let Some(top) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{aid}/top?limit=10")) {
                    if let Some(arr) = top.get("data").and_then(|d| d.as_array()) {
                        deezer_push_tracks(arr, &mut pool, &mut seen, true, 100);
                    }
                }
                if let Some(rel) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{aid}/related?limit=12")) {
                    if let Some(arr) = rel.get("data").and_then(|d| d.as_array()) {
                        for r in arr {
                            if let Some(rid) = r.get("id").and_then(|v| v.as_u64()) {
                                if !seed_artist_ids.contains(&rid) {
                                    *rel_votes.entry(rid).or_insert(0) += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Prioritize related artists shared by 2+ seed artists so taste stays laser-focused
    let mut ranked_rel: Vec<(u64, usize)> = rel_votes
        .into_iter()
        .filter(|(rid, _)| !seed_artist_ids.contains(rid))
        .collect();
    ranked_rel.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (rid, votes) in ranked_rel.into_iter().take(12) {
        if pool.len() >= want * 4 {
            break;
        }
        if let Some(top) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{rid}/top?limit=6")) {
            if let Some(arr) = top.get("data").and_then(|d| d.as_array()) {
                deezer_push_tracks(arr, &mut pool, &mut seen, true, votes);
            }
        }
    }

    // 2. Genre / Vibe keyword search ONLY when no seed artists are provided or seed discovery fell short
    let genre_q = spec.genre.trim();
    if !genre_q.is_empty() && (seeds.is_empty() || pool.len() < want * 2) {
        progress(format!("Searching {genre_q} catalog…"));
        let enc = url_encode(genre_q);
        if let Some(val) = get_json_value(&agent, &format!("https://api.deezer.com/search?q={enc}&limit=50")) {
            if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                deezer_push_tracks(arr, &mut pool, &mut seen, false, 0);
            }
        }
        let itunes_q = match (spec.year_min, spec.year_max) {
            (Some(lo), Some(hi)) if hi - lo <= 12 => format!("{genre_q} {}s", (lo / 10) * 10),
            _ => genre_q.to_string(),
        };
        if let Some(val) = get_json_value(
            &agent,
            &format!(
                "https://itunes.apple.com/search?term={}&media=music&entity=song&limit=60",
                url_encode(&itunes_q)
            ),
        ) {
            if let Some(arr) = val.get("results").and_then(|r| r.as_array()) {
                for item in arr {
                    let artist = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("").trim();
                    let title = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if artist.is_empty() || title.is_empty() {
                        continue;
                    }
                    let key = norm_key(artist, title);
                    if !seen.insert(key) {
                        continue;
                    }
                    let album = item.get("collectionName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let year = item.get("releaseDate").and_then(|v| v.as_str()).and_then(parse_year_prefix);
                    let dur = item
                        .get("trackTimeMillis")
                        .and_then(|v| v.as_f64())
                        .map(|ms| ms / 1000.0)
                        .filter(|&d| d > 60.0)
                        .unwrap_or(220.0);
                    let art = item
                        .get("artworkUrl100")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    pool.push(CandidateTrack {
                        artist: artist.to_string(),
                        title: title.to_string(),
                        album,
                        year,
                        bpm: None,
                        duration_secs: dur,
                        deezer_id: None,
                        artwork_url: art,
                        from_seed_graph: false,
                        seed_votes: 0,
                    });
                }
            }
        }
    }

    // 3. Enrich Deezer tracks with real BPM & release_date (Tunebat-style filtering!)
    if need_detail_enrichment {
        let enrich_limit = (want * 3).min(75);
        let mut enriched = 0usize;
        for c in &mut pool {
            if enriched >= enrich_limit {
                break;
            }
            if c.bpm.is_some() && c.year.is_some() {
                continue;
            }
            let Some(did) = c.deezer_id else { continue };
            enriched += 1;
            if enriched % 6 == 1 {
                progress(format!("Checking BPM & release year ({enriched}/{enrich_limit})…"));
            }
            if let Some(det) = get_json_value(&agent, &format!("https://api.deezer.com/track/{did}")) {
                if let Some(b) = det.get("bpm").and_then(|v| v.as_f64()).filter(|&b| b >= 45.0 && b <= 240.0) {
                    c.bpm = Some(b.round() as u16);
                }
                if c.year.is_none() {
                    c.year = det.get("release_date").and_then(|v| v.as_str()).and_then(parse_year_prefix);
                }
            }
        }
    }

    // 4. Hard-filter out-of-era / out-of-BPM tracks, then rank exact matches & multi-seed consensus first
    let strict_pool: Vec<CandidateTrack> = pool
        .iter()
        .filter(|c| candidate_passes_strict_bounds(c.year, c.bpm, &c.album, &c.title, spec, c.from_seed_graph))
        .cloned()
        .collect();
    let working_pool = if strict_pool.is_empty() { pool } else { strict_pool };

    let mut tier_exact: Vec<CandidateTrack> = Vec::new();
    let mut tier_partial: Vec<CandidateTrack> = Vec::new();
    let mut tier_rest: Vec<CandidateTrack> = Vec::new();
    for c in working_pool {
        let (y_ok, b_ok) = matches_spec_bounds(&c, spec);
        if y_ok && b_ok {
            tier_exact.push(c);
        } else if y_ok || b_ok {
            tier_partial.push(c);
        } else {
            tier_rest.push(c);
        }
    }
    for tier in [&mut tier_exact, &mut tier_partial, &mut tier_rest] {
        tier.sort_by(|a, b| b.seed_votes.cmp(&a.seed_votes));
    }

    // Over-fetch ranked candidates (3x requested count) so deep album cuts without an official
    // music video can be skipped cleanly while still filling the full playlist with real videos.
    let pool_cap = (want * 3).clamp(30, 150);
    let mut selected: Vec<CandidateTrack> = Vec::new();
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let max_cand_per_artist = if seeds.len() <= 2 && genre_q.is_empty() { 10 } else { 5 };
    for tier in [tier_exact, tier_partial, tier_rest] {
        for c in tier {
            if selected.len() >= pool_cap {
                break;
            }
            let akey = c.artist.to_ascii_lowercase();
            let cnt = per_artist.entry(akey).or_insert(0);
            if *cnt >= max_cand_per_artist {
                continue;
            }
            *cnt += 1;
            selected.push(c);
        }
    }
    selected
}

fn find_yt_dlp() -> Option<PathBuf> {
    crate::sys_check::find_yt_dlp()
}

fn run_yt_dlp_flat_json(yt_dlp: &Path, query_or_url: &str, max_items: usize) -> Result<Vec<YtCandidate>, String> {
    let mut cmd = Command::new(yt_dlp);
    cmd.args([
        "--flat-playlist",
        "--dump-single-json",
        "--no-warnings",
        "--ignore-errors",
        "--playlist-end",
        &max_items.to_string(),
        query_or_url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let out = cmd.output().map_err(|e| format!("Failed to run yt-dlp: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).map_err(|e| {
        let err = String::from_utf8_lossy(&out.stderr);
        format!("yt-dlp returned invalid JSON ({e}): {}", err.trim())
    })?;
    let mut list = Vec::new();
    let entries = val
        .get("entries")
        .and_then(|e| e.as_array())
        .cloned()
        .unwrap_or_else(|| vec![val]);
    for entry in entries {
        if entry.is_null() {
            continue;
        }
        let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
        if id.is_empty() {
            continue;
        }
        let title = entry.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if title == "[Deleted video]" || title == "[Private video]" {
            continue;
        }
        let channel = entry
            .get("channel")
            .or_else(|| entry.get("uploader"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let duration_secs = entry.get("duration").and_then(|v| v.as_f64());
        let thumbnail = entry
            .get("thumbnails")
            .and_then(|t| t.as_array())
            .and_then(|a| a.last())
            .and_then(|x| x.get("url"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
        list.push(YtCandidate {
            id: id.to_string(),
            title,
            channel,
            duration_secs,
            thumbnail,
        });
    }
    Ok(list)
}

/// Maximum number of videos pulled from a direct YouTube playlist URL during build/sync.
const YOUTUBE_PLAYLIST_MAX_TRACKS: usize = 500;

/// Merges freshly fetched YouTube playlist tracks against an existing `.m3u` playlist:
/// - Treats the YouTube playlist order & membership as the source of truth (respecting `blocked_ids`
///   and deduplicating repeated video IDs).
/// - Preserves rich chyron metadata (`artist`, `title`, `album`, `year`, `bpm`, `thumbnail_url`)
///   from `existing` for any video ID already present so syncing never wipes out Deezer/iTunes credits.
/// - Returns `(merged_tracks, changed, added_count, newly_added_indices)`.
pub fn merge_youtube_playlist_tracks(
    fetched: Vec<MusicVideoTrack>,
    existing: &[MusicVideoTrack],
    blocked_ids: &[String],
) -> (Vec<MusicVideoTrack>, bool, usize, Vec<usize>) {
    let blocked: HashSet<String> = blocked_ids
        .iter()
        .map(|b| b.strip_prefix("yt:").unwrap_or(b).to_string())
        .collect();
    let existing_by_id: HashMap<String, &MusicVideoTrack> = existing
        .iter()
        .filter_map(|t| {
            let k = extract_youtube_id(&t.youtube_url).unwrap_or_else(|| track_history_key(&t.youtube_url));
            (!k.is_empty()).then_some((k, t))
        })
        .collect();
    let existing_order: Vec<String> = existing
        .iter()
        .map(|t| extract_youtube_id(&t.youtube_url).unwrap_or_else(|| track_history_key(&t.youtube_url)))
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut merged: Vec<MusicVideoTrack> = Vec::new();
    let mut merged_order: Vec<String> = Vec::new();
    let mut newly_added_indices: Vec<usize> = Vec::new();
    let mut added_count = 0usize;

    for mut t in fetched {
        let id = extract_youtube_id(&t.youtube_url).unwrap_or_else(|| track_history_key(&t.youtube_url));
        if id.is_empty() || blocked.contains(&id) || !seen.insert(id.clone()) {
            continue;
        }
        if let Some(prev) = existing_by_id.get(&id) {
            if !prev.artist.trim().is_empty() {
                t.artist = prev.artist.clone();
            }
            if !prev.title.trim().is_empty() {
                t.title = prev.title.clone();
            }
            if !prev.album.trim().is_empty() {
                t.album = prev.album.clone();
            }
            if prev.year.is_some() {
                t.year = prev.year;
            }
            if prev.bpm.is_some() {
                t.bpm = prev.bpm;
            }
            if t.thumbnail_url.trim().is_empty() && !prev.thumbnail_url.trim().is_empty() {
                t.thumbnail_url = prev.thumbnail_url.clone();
            }
            if t.duration_secs <= 20.0 && prev.duration_secs > 20.0 {
                t.duration_secs = prev.duration_secs;
            }
        } else {
            added_count += 1;
            newly_added_indices.push(merged.len());
        }
        merged_order.push(id);
        merged.push(t);
    }

    let changed = merged_order != existing_order;
    (merged, changed, added_count, newly_added_indices)
}

/// Best-effort zero-API-key chyron enrichment (`album` + `year`) for newly added YouTube playlist
/// tracks via iTunes Search API. Capped to `max_lookups` so large initial imports stay snappy.
fn enrich_playlist_tracks_from_itunes(tracks: &mut [MusicVideoTrack], indices: &[usize], max_lookups: usize) {
    let agent = make_agent();
    let mut done = 0usize;
    for &idx in indices {
        if done >= max_lookups {
            break;
        }
        let Some(t) = tracks.get_mut(idx) else { continue };
        if !t.album.trim().is_empty() && t.year.is_some() {
            continue;
        }
        if t.artist.trim().is_empty() || t.title.trim().is_empty() {
            continue;
        }
        done += 1;
        let query = format!("{} {}", t.artist.trim(), t.title.trim());
        let Some(val) = get_json_value(
            &agent,
            &format!(
                "https://itunes.apple.com/search?term={}&media=music&entity=song&limit=5",
                url_encode(&query)
            ),
        ) else {
            continue;
        };
        let Some(arr) = val.get("results").and_then(|r| r.as_array()) else {
            continue;
        };
        let title_toks: HashSet<String> = significant_tokens(&t.title).into_iter().collect();
        for item in arr {
            let cand_artist = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let cand_title = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("").trim();
            if cand_artist.is_empty() || cand_title.is_empty() {
                continue;
            }
            if !deezer_artist_name_matches(&t.artist, cand_artist) {
                continue;
            }
            let cand_toks = significant_tokens(cand_title);
            if !title_toks.is_empty() && !cand_toks.iter().any(|tok| title_toks.contains(tok)) {
                continue;
            }
            if t.album.trim().is_empty() {
                if let Some(alb) = item.get("collectionName").and_then(|v| v.as_str()).map(str::trim) {
                    if !alb.is_empty() {
                        t.album = alb.to_string();
                    }
                }
            }
            if t.year.is_none() {
                t.year = item.get("releaseDate").and_then(|v| v.as_str()).and_then(parse_year_prefix);
            }
            break;
        }
    }
}

/// Converts raw `yt-dlp --flat-playlist` entries into `MusicVideoTrack` items.
fn yt_candidates_to_tracks(entries: Vec<YtCandidate>) -> Vec<MusicVideoTrack> {
    entries
        .into_iter()
        .map(|c| {
            let (artist, title) = split_artist_title(&c.title, &c.channel);
            MusicVideoTrack {
                artist,
                title,
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: c.duration_secs.filter(|&d| d > 20.0).unwrap_or(230.0),
                youtube_url: format!("https://www.youtube.com/watch?v={}", c.id),
                thumbnail_url: c.thumbnail,
            }
        })
        .collect()
}

/// Executes the full spec -> track discovery -> YouTube sourcing -> `.m3u` build pipeline.
pub fn build_playlist_from_spec(
    spec: &MusicVideoChannelSpec,
    progress: &dyn Fn(String),
) -> Result<(PathBuf, Vec<MusicVideoTrack>), String> {
    let yt_dlp = find_yt_dlp()
        .ok_or_else(|| "yt-dlp not found in PATH. Install yt-dlp to source YouTube music videos.".to_string())?;
    let m3u_path = spec
        .resolved_m3u_path()
        .ok_or_else(|| "Couldn't resolve destination .m3u file path.".to_string())?;
    let want = spec.track_count.clamp(5, 100);
    let mut resolved: Vec<MusicVideoTrack> = Vec::new();
    let mut seen_ids: HashSet<String> = spec
        .blocked_ids
        .iter()
        .map(|b| b.strip_prefix("yt:").unwrap_or(b).to_string())
        .collect();

    // Direct YouTube Playlist URL path (source of truth: pulls full playlist up to 500 tracks,
    // preserves rich album/year/bpm metadata from existing `.m3u`, and enriches newly added songs).
    if !spec.playlist_url.trim().is_empty() {
        progress("Fetching YouTube playlist…".into());
        let existing = load_m3u_file(&m3u_path).unwrap_or_default();
        let entries = run_yt_dlp_flat_json(&yt_dlp, spec.playlist_url.trim(), YOUTUBE_PLAYLIST_MAX_TRACKS)?;
        let fetched = yt_candidates_to_tracks(entries);
        let (mut merged, _changed, _added, newly_added) =
            merge_youtube_playlist_tracks(fetched, &existing, &spec.blocked_ids);
        if !newly_added.is_empty() {
            progress(format!("Enriching metadata for {} new video(s)…", newly_added.len().min(12)));
            enrich_playlist_tracks_from_itunes(&mut merged, &newly_added, 12);
        }
        resolved = merged;
    } else {
        // Spec-driven discovery (Deezer BPM/Year + iTunes) -> YouTube Music Video sourcing
        let candidates = discover_candidates(spec, progress);
        let seed_cnt = spec
            .seed_artists
            .split([',', '\n', ';'])
            .filter(|s| !s.trim().is_empty())
            .count();
        let max_per_artist = if seed_cnt <= 2 && spec.genre.trim().is_empty() { 5 } else { 2 };
        let mut resolved_per_artist: HashMap<String, usize> = HashMap::new();

        for cand in &candidates {
            if resolved.len() >= want {
                break;
            }
            let akey = cand.artist.to_ascii_lowercase();
            if resolved_per_artist.get(&akey).copied().unwrap_or(0) >= max_per_artist {
                continue;
            }
            progress(format!(
                "Found {}/{} videos — checking {} - {}",
                resolved.len(),
                want,
                cand.artist,
                cand.title
            ));
            let query = format!("ytsearch8:{} {} official music video", cand.artist, cand.title);
            let Ok(hits) = run_yt_dlp_flat_json(&yt_dlp, &query, 8) else { continue };
            let best = hits
                .into_iter()
                .filter(|h| !seen_ids.contains(&h.id) && has_music_video_signal(h))
                .max_by_key(|h| score_youtube_candidate(h, &cand.artist, &cand.title, cand.duration_secs));
            if let Some(hit) = best {
                if score_youtube_candidate(&hit, &cand.artist, &cand.title, cand.duration_secs) < 25 {
                    continue;
                }
                seen_ids.insert(hit.id.clone());
                *resolved_per_artist.entry(akey).or_insert(0) += 1;
                resolved.push(MusicVideoTrack {
                    artist: cand.artist.clone(),
                    title: cand.title.clone(),
                    album: cand.album.clone(),
                    year: cand.year,
                    bpm: cand.bpm,
                    duration_secs: hit.duration_secs.filter(|&d| d > 30.0).unwrap_or(cand.duration_secs),
                    youtube_url: format!("https://www.youtube.com/watch?v={}", hit.id),
                    thumbnail_url: if hit.thumbnail.is_empty() {
                        cand.artwork_url.clone()
                    } else {
                        hit.thumbnail
                    },
                });
            }
        }

        // Fallback to direct YouTube search if metadata APIs returned nothing/too few
        if resolved.is_empty() {
            let mut terms = Vec::new();
            if !spec.genre.trim().is_empty() {
                terms.push(spec.genre.trim().to_string());
            }
            if !spec.seed_artists.trim().is_empty() {
                terms.push(spec.seed_artists.split(',').next().unwrap_or("").trim().to_string());
            }
            if let Some(lo) = spec.year_min {
                terms.push(format!("{}s", (lo / 10) * 10));
            }
            let fetch_n = (want * 2).min(120);
            let q = format!("ytsearch{fetch_n}:{} official music video", terms.join(" "));
            progress("Sourcing music videos directly from YouTube…".into());
            let entries = run_yt_dlp_flat_json(&yt_dlp, &q, fetch_n)?;
            for c in entries {
                if resolved.len() >= want {
                    break;
                }
                if !has_music_video_signal(&c) || !seen_ids.insert(c.id.clone()) {
                    continue;
                }
                let (artist, title) = split_artist_title(&c.title, &c.channel);
                resolved.push(MusicVideoTrack {
                    artist,
                    title,
                    album: String::new(),
                    year: None,
                    bpm: None,
                    duration_secs: c.duration_secs.filter(|&d| d > 20.0).unwrap_or(230.0),
                    youtube_url: format!("https://www.youtube.com/watch?v={}", c.id),
                    thumbnail_url: c.thumbnail,
                });
            }
        }
    }

    if resolved.is_empty() {
        return Err("No playable YouTube music videos found for those specs.".into());
    }

    // Deterministic DJ shuffle so consecutive songs aren't from the same artist
    let mut keyed: Vec<(u64, MusicVideoTrack)> = resolved
        .into_iter()
        .map(|t| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in spec.name.bytes().chain(t.youtube_url.bytes()) {
                h ^= b as u64;
                h = h.wrapping_mul(0x1000_0000_01b3);
            }
            (h, t)
        })
        .collect();
    keyed.sort_by_key(|(h, _)| *h);
    let tracks: Vec<MusicVideoTrack> = keyed.into_iter().map(|(_, t)| t).collect();

    save_m3u_file(&m3u_path, spec, &tracks)?;
    Ok((m3u_path, tracks))
}

/// Lightweight background drip-feed discovery: finds `want_new` (typically 2) brand-new
/// verified music videos matching `spec` that aren't already in `existing_tracks`.
fn drip_discover_tracks(spec: &MusicVideoChannelSpec, existing_tracks: &[MusicVideoTrack], want_new: usize) -> Vec<MusicVideoTrack> {
    let Some(yt_dlp) = find_yt_dlp() else { return Vec::new() };
    let agent = make_agent();
    let seed = next_entropy_u64();

    let mut existing_ids: HashSet<String> = existing_tracks
        .iter()
        .filter_map(|t| extract_youtube_id(&t.youtube_url))
        .collect();
    for b in &spec.blocked_ids {
        existing_ids.insert(b.strip_prefix("yt:").unwrap_or(b).to_string());
    }
    let mut existing_norm: HashSet<String> = existing_tracks
        .iter()
        .map(|t| norm_key(&t.artist, &t.title))
        .collect();

    let mut pool: Vec<CandidateTrack> = Vec::new();
    let mut seen: HashSet<String> = existing_norm.clone();

    // Anchor strictly to `spec.seed_artists` so drip never plays "telephone game" drift through
    // previously added tangent artists. Fall back to existing playlist artists ONLY when no seeds exist.
    let mut artist_seeds: Vec<String> = spec
        .seed_artists
        .split([',', '\n', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let has_explicit_seeds = !artist_seeds.is_empty();
    if !has_explicit_seeds {
        for t in existing_tracks {
            let a = t.artist.trim();
            if !a.is_empty() && !artist_seeds.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                artist_seeds.push(a.to_string());
            }
        }
    }

    // 1. Sample up to 6 verified seed artists -> deep catalog top tracks + multi-seed consensus neighbors
    if !artist_seeds.is_empty() {
        let mut rel_votes: HashMap<u64, usize> = HashMap::new();
        let mut seed_aids: HashSet<u64> = HashSet::new();
        let sample_count = artist_seeds.len().min(6);
        let start_idx = (seed as usize) % artist_seeds.len();
        for hop in 0..sample_count {
            let pick = (start_idx + hop) % artist_seeds.len();
            if let Some(aid) = resolve_deezer_artist_id(&agent, &artist_seeds[pick]) {
                if seed_aids.insert(aid) {
                    if let Some(top) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{aid}/top?limit=25")) {
                        if let Some(arr) = top.get("data").and_then(|d| d.as_array()) {
                            deezer_push_tracks(arr, &mut pool, &mut seen, true, 100);
                        }
                    }
                    if let Some(rel) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{aid}/related?limit=15")) {
                        if let Some(arr) = rel.get("data").and_then(|d| d.as_array()) {
                            for r in arr {
                                if let Some(rid) = r.get("id").and_then(|v| v.as_u64()) {
                                    if !seed_aids.contains(&rid) {
                                        *rel_votes.entry(rid).or_insert(0) += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Rank related artists by how many of our seed artists agree on them (multi-seed consensus!)
        let mut ranked_rel: Vec<(u64, usize, u64)> = rel_votes
            .into_iter()
            .filter(|(rid, _)| !seed_aids.contains(rid))
            .map(|(rid, votes)| {
                let tie = seed.wrapping_add(rid.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                (rid, votes, tie)
            })
            .collect();
        ranked_rel.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
        for (rid, votes, _) in ranked_rel.into_iter().take(4) {
            if let Some(top) = get_json_value(&agent, &format!("https://api.deezer.com/artist/{rid}/top?limit=12")) {
                if let Some(arr) = top.get("data").and_then(|d| d.as_array()) {
                    deezer_push_tracks(arr, &mut pool, &mut seen, true, votes);
                }
            }
        }
    }

    // 2. Genre keyword search ONLY when no seed artists are configured (prevents Deezer full-text
    //    search from matching "Post" -> Post Malone or "Pop"/"City" -> unrelated mainstream pop!)
    let genre_q = spec.genre.trim();
    if !genre_q.is_empty() && !has_explicit_seeds && pool.is_empty() {
        let offset = ((seed >> 8) % 5) * 25;
        let enc = url_encode(genre_q);
        if let Some(val) = get_json_value(
            &agent,
            &format!("https://api.deezer.com/search?q={enc}&index={offset}&limit=30"),
        ) {
            if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                deezer_push_tracks(arr, &mut pool, &mut seen, false, 0);
            }
        }
    }

    if pool.is_empty() {
        return Vec::new();
    }

    // Shuffle fresh candidates with entropy while favoring multi-seed consensus neighbors first
    let mut shuffled: Vec<(bool, u64, CandidateTrack)> = pool
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let h = seed.wrapping_add((i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let strong = c.seed_votes >= 2;
            (strong, h, c)
        })
        .collect();
    shuffled.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut fresh: Vec<CandidateTrack> = shuffled.into_iter().map(|(_, _, c)| c).take(16).collect();

    let need_detail =
        spec.bpm_min.is_some() || spec.bpm_max.is_some() || spec.year_min.is_some() || spec.year_max.is_some();
    if need_detail {
        for c in fresh.iter_mut().take(14) {
            let Some(did) = c.deezer_id else { continue };
            if let Some(det) = get_json_value(&agent, &format!("https://api.deezer.com/track/{did}")) {
                if let Some(b) = det.get("bpm").and_then(|v| v.as_f64()).filter(|&b| b >= 45.0 && b <= 240.0) {
                    c.bpm = Some(b.round() as u16);
                }
                if c.year.is_none() {
                    c.year = det.get("release_date").and_then(|v| v.as_str()).and_then(parse_year_prefix);
                }
            }
        }
    }

    // Hard-reject candidates that violate the channel's release year or BPM bounds!
    fresh.retain(|c| candidate_passes_strict_bounds(c.year, c.bpm, &c.album, &c.title, spec, c.from_seed_graph));

    // Rank matching bounds + multi-seed consensus first, then verify up to 8 via yt-dlp
    fresh.sort_by_key(|c| {
        let (y_ok, b_ok) = matches_spec_bounds(c, spec);
        let tier = match (y_ok, b_ok) {
            (true, true) => 0u8,
            (true, false) | (false, true) => 1u8,
            (false, false) => 2u8,
        };
        (tier, !(c.seed_votes >= 2))
    });

    let mut found: Vec<MusicVideoTrack> = Vec::new();
    for cand in fresh.into_iter().take(8) {
        if found.len() >= want_new {
            break;
        }
        let nk = norm_key(&cand.artist, &cand.title);
        if existing_norm.contains(&nk) {
            continue;
        }
        let query = format!("ytsearch8:{} {} official music video", cand.artist, cand.title);
        let Ok(hits) = run_yt_dlp_flat_json(&yt_dlp, &query, 8) else { continue };
        let best = hits
            .into_iter()
            .filter(|h| !existing_ids.contains(&h.id) && has_music_video_signal(h))
            .max_by_key(|h| score_youtube_candidate(h, &cand.artist, &cand.title, cand.duration_secs));
        if let Some(hit) = best {
            if score_youtube_candidate(&hit, &cand.artist, &cand.title, cand.duration_secs) < 25 {
                continue;
            }
            existing_ids.insert(hit.id.clone());
            existing_norm.insert(nk);
            found.push(MusicVideoTrack {
                artist: cand.artist,
                title: cand.title,
                album: cand.album,
                year: cand.year,
                bpm: cand.bpm,
                duration_secs: hit.duration_secs.filter(|&d| d > 30.0).unwrap_or(cand.duration_secs),
                youtube_url: format!("https://www.youtube.com/watch?v={}", hit.id),
                thumbnail_url: if hit.thumbnail.is_empty() {
                    cand.artwork_url
                } else {
                    hit.thumbnail
                },
            });
        }
    }
    found
}

// ------------------------------------------------------------------ Runtime State

pub enum MusicVideoEvent {
    Progress(String),
    Built {
        spec_id: String,
        m3u_path: PathBuf,
        tracks: Vec<MusicVideoTrack>,
    },
    Failed(String),
    Prefetched {
        youtube_url: String,
        direct_url: Option<String>,
    },
    StingerDownloaded {
        spec_id: Option<String>,
        path: PathBuf,
    },
    Dripped {
        spec_id: String,
        new_tracks: Vec<MusicVideoTrack>,
    },
    PackImported {
        spec: MusicVideoChannelSpec,
        track_count: usize,
        stinger_count: usize,
    },
    FeedSynced {
        spec: MusicVideoChannelSpec,
        added_count: usize,
        total_count: usize,
        stinger_count: usize,
    },
    FeedUnchanged {
        spec_id: String,
        etag: Option<String>,
        status: Option<String>,
    },
}

pub struct MusicVideoState {
    pub cfg: MusicVideoConfig,
    pub channels: Vec<Channel>,
    /// Lookup from `MediaItem::id` -> full `MusicVideoTrack` metadata for the lower-third chyron.
    pub track_meta: HashMap<String, MusicVideoTrack>,
    /// Lookup from `Channel::source_key` -> whether lower-third chyron is enabled on that channel.
    pub chyron_enabled: HashMap<String, bool>,
    /// Persistent `last_played` timestamps (`yt:<id>` -> UNIX seconds) for lively shuffle-bag rotation.
    pub history: MusicVideoHistory,
    /// Per-channel pre-selected next `MediaItem::id` so 5s-ahead prefetch matches the exact shuffled next track.
    queued_next: HashMap<String, String>,
    /// Per-channel recent track keys played/skipped in this session so rapid skipping never repeats.
    session_recent: HashMap<String, VecDeque<String>>,
    /// Per-channel play count since the last background drip-feed discovery.
    plays_since_drip: HashMap<String, u32>,
    /// Per-channel timestamp of the last drip-feed attempt (cooldown guard).
    last_drip_at: HashMap<String, Instant>,
    /// Active background drip-feed workers keyed by `spec_id`.
    drip_inflight: HashSet<String>,
    /// Startup timestamp (delays initial silent RSS feed sync by a few seconds so boot stays instant).
    started_at: Instant,
    /// Per-channel timestamp of the last silent background RSS feed check (`spec.id` -> `Instant`).
    last_sub_check: HashMap<String, Instant>,
    /// Active background RSS feed sync workers keyed by `spec.id` (never touches `self.busy`).
    sub_inflight: HashSet<String>,
    /// Last hot-reload mtime check for `music_videos.json` so hand-edits apply immediately.
    last_cfg_check: Instant,
    last_cfg_mtime: Option<SystemTime>,
    /// `true` in unit tests / screenshot offline mode so background network polling never fires.
    offline: bool,
    /// Pre-resolved direct CDN stream URLs (`youtube_url` -> `(direct_url, resolved_at)`) so
    /// switching to the next music video opens in ~200ms without waiting for yt-dlp.
    prefetched: HashMap<String, (String, std::time::Instant)>,
    prefetch_inflight: HashSet<String>,
    /// Set briefly when a background stinger download finishes so the UI can populate the draft field.
    pub last_downloaded_stinger: Option<String>,
    pub busy: bool,
    pub building_id: Option<String>,
    pub status: String,
    tx: Sender<MusicVideoEvent>,
    rx: Receiver<MusicVideoEvent>,
}

impl MusicVideoState {
    pub fn new_offline() -> Self {
        let (tx, rx) = channel();
        Self {
            cfg: MusicVideoConfig::default(),
            channels: Vec::new(),
            track_meta: HashMap::new(),
            chyron_enabled: HashMap::new(),
            history: MusicVideoHistory::default(),
            queued_next: HashMap::new(),
            session_recent: HashMap::new(),
            plays_since_drip: HashMap::new(),
            last_drip_at: HashMap::new(),
            drip_inflight: HashSet::new(),
            started_at: Instant::now(),
            last_sub_check: HashMap::new(),
            sub_inflight: HashSet::new(),
            last_cfg_check: Instant::now(),
            last_cfg_mtime: None,
            offline: true,
            prefetched: HashMap::new(),
            prefetch_inflight: HashSet::new(),
            last_downloaded_stinger: None,
            busy: false,
            building_id: None,
            status: String::new(),
            tx,
            rx,
        }
    }

    pub fn new() -> Self {
        let cfg = load_config();
        let history = load_history();
        let last_cfg_mtime = config_path()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        let (tx, rx) = channel();
        let mut st = Self {
            cfg,
            channels: Vec::new(),
            track_meta: HashMap::new(),
            chyron_enabled: HashMap::new(),
            history,
            queued_next: HashMap::new(),
            session_recent: HashMap::new(),
            plays_since_drip: HashMap::new(),
            last_drip_at: HashMap::new(),
            drip_inflight: HashSet::new(),
            started_at: Instant::now(),
            last_sub_check: HashMap::new(),
            sub_inflight: HashSet::new(),
            last_cfg_check: Instant::now(),
            last_cfg_mtime,
            offline: false,
            prefetched: HashMap::new(),
            prefetch_inflight: HashSet::new(),
            last_downloaded_stinger: None,
            busy: false,
            building_id: None,
            status: String::new(),
            tx,
            rx,
        };
        st.reload_from_disk();
        st
    }

    /// Loads all saved `.m3u` playlists instantaneously from disk into `ChannelKind::Block` channels.
    pub fn reload_from_disk(&mut self) {
        self.channels.clear();
        self.track_meta.clear();
        self.chyron_enabled.clear();

        let specs = self.cfg.channels.clone();
        for spec in &specs {
            if !spec.enabled {
                continue;
            }
            let Some(path) = spec.resolved_m3u_path() else { continue };
            let Ok(tracks) = load_m3u_file(&path) else { continue };
            if tracks.is_empty() {
                continue;
            }
            self.push_channel_from_tracks(spec, &tracks);
        }
    }

    fn push_channel_from_tracks(&mut self, spec: &MusicVideoChannelSpec, tracks: &[MusicVideoTrack]) {
        let source_key = format!("music_video:{}", spec.id);
        self.chyron_enabled.insert(source_key.clone(), spec.show_chyron);

        let mut items = Vec::with_capacity(tracks.len());
        for (i, t) in tracks.iter().enumerate() {
            let item_id = format!("music_video:{}:{}", spec.id, track_history_key(&t.youtube_url));
            self.track_meta.insert(item_id.clone(), t.clone());
            items.push(MediaItem {
                id: item_id,
                title: t.display_label(),
                season: None,
                episode: Some((i + 1) as u32),
                overview: t.chyron_subline(),
                runtime_secs: t.duration_secs.max(30.0),
                played: false,
                resume_secs: 0.0,
                artwork_id: t.thumbnail_url.clone(),
                stream_url: t.youtube_url.clone(),
                year: t.year,
                series_name: t.artist.clone(),
                origin_provider: "music_video".into(),
                ..Default::default()
            });
        }

        let callsign = if spec.callsign.trim().is_empty() {
            make_callsign(&spec.name)
        } else {
            spec.callsign.trim().chars().take(5).collect::<String>().to_ascii_uppercase()
        };
        let has_badge = !spec.badge_text.trim().is_empty() || !spec.badge_image.trim().is_empty();
        let badge = has_badge.then(|| NetworkBadge {
            text: spec.badge_text.trim().to_string(),
            image: spec.badge_image.trim().to_string(),
            style: BadgeStyle::Outline,
            corner: BadgeCorner::BottomRight,
            opacity: 0.72,
            scale: 1.0,
            color: String::new(),
        });

        let mut spec_desc = Vec::new();
        if !spec.genre.trim().is_empty() {
            spec_desc.push(spec.genre.trim().to_string());
        }
        if let (Some(a), Some(b)) = (spec.year_min, spec.year_max) {
            spec_desc.push(format!("{a}-{b}"));
        }
        if let (Some(a), Some(b)) = (spec.bpm_min, spec.bpm_max) {
            spec_desc.push(format!("{a}-{b} BPM"));
        }
        let overview = if spec_desc.is_empty() {
            format!("Music Video Channel · {} videos", items.len())
        } else {
            format!("{} · {} videos", spec_desc.join(" · "), items.len())
        };

        self.channels.push(Channel {
            number: 0,
            provider_id: "music_video".into(),
            source_key,
            callsign,
            name: spec.name.clone(),
            artwork_id: tracks.first().map(|t| t.thumbnail_url.clone()).unwrap_or_default(),
            channel_type: "music".into(),
            profile_override: None,
            badge,
            kind: ChannelKind::Block {
                overview,
                is_favorite: false,
                items,
                mode: match spec.feed_mode.as_str() {
                    "live_24_7" => "sequential".into(),
                    "newest_first" => "newest".into(),
                    _ => "shuffle".into(),
                },
                live_clock: spec.drop_in_mid_song || spec.feed_mode == "live_24_7",
                pending_loads: false,
            },
        });
    }

    pub fn upsert_and_build(&mut self, mut spec: MusicVideoChannelSpec) {
        spec.ensure_id_and_path();
        let sid = spec.id.clone();
        if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == sid) {
            *existing = spec.clone();
        } else {
            self.cfg.channels.push(spec.clone());
        }
        self.save_cfg_and_stamp();
        self.start_build(spec);
    }

    /// Updates an existing channel's metadata/feed settings (`feed_mode`, `refresh_mins`, badge,
    /// stinger, chyron, etc.) without re-running playlist discovery or touching its `.m3u` tracks.
    pub fn save_spec_settings(&mut self, mut spec: MusicVideoChannelSpec) -> bool {
        spec.ensure_id_and_path();
        spec.feed_mode = normalize_feed_mode(&spec.feed_mode);
        spec.refresh_mins = spec.refresh_mins.clamp(5, 1440);
        let sid = spec.id.clone();
        if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == sid) {
            let sync_source_changed = existing.playlist_url.trim() != spec.playlist_url.trim()
                || existing.subscribe_url.trim() != spec.subscribe_url.trim();
            if spec.m3u_path.trim().is_empty() {
                spec.m3u_path = existing.m3u_path.clone();
            }
            if spec.blocked_ids.is_empty() {
                spec.blocked_ids = existing.blocked_ids.clone();
            }
            if spec.last_etag.is_empty() {
                spec.last_etag = existing.last_etag.clone();
            }
            *existing = spec.clone();
            if sync_source_changed {
                self.last_sub_check.remove(&sid);
            }
            self.save_cfg_and_stamp();
            let source_key = format!("music_video:{sid}");
            self.queued_next.remove(&source_key);
            self.reload_from_disk();
            self.status = format!("Updated settings for {} ({}).", spec.name, spec.feed_mode);
            true
        } else {
            false
        }
    }

    /// Updates just `stinger_path` on an existing channel spec (e.g. synced from Channel Manager).
    pub fn set_stinger_path_by_id(&mut self, id: &str, stinger: &str) {
        if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == id) {
            let trimmed = stinger.trim().to_string();
            if existing.stinger_path != trimmed {
                existing.stinger_path = trimmed;
                self.save_cfg_and_stamp();
            }
        }
    }

    fn save_cfg_and_stamp(&mut self) {
        let _ = save_config(&self.cfg);
        if !self.offline {
            self.last_cfg_mtime = config_path()
                .and_then(|p| std::fs::metadata(p).ok())
                .and_then(|m| m.modified().ok());
        }
    }

    fn poll_config_hot_reload(&mut self) -> bool {
        if self.offline || self.busy || self.last_cfg_check.elapsed() < std::time::Duration::from_millis(1500) {
            return false;
        }
        self.last_cfg_check = Instant::now();
        let Some(path) = config_path() else { return false };
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        if mtime.is_some() && mtime != self.last_cfg_mtime {
            self.last_cfg_mtime = mtime;
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(new_cfg) = serde_json::from_str::<MusicVideoConfig>(&text) {
                    self.cfg = new_cfg;
                    self.queued_next.clear();
                    self.reload_from_disk();
                    self.status = "Reloaded music_videos.json from disk.".into();
                    return true;
                }
            }
        }
        false
    }

    pub fn rebuild_by_id(&mut self, id: &str) {
        if let Some(spec) = self.cfg.channels.iter().find(|c| c.id == id).cloned() {
            self.start_build(spec);
        }
    }

    pub fn remove_by_id(&mut self, id: &str) {
        self.cfg.channels.retain(|c| c.id != id);
        self.save_cfg_and_stamp();
        self.reload_from_disk();
    }

    fn start_build(&mut self, spec: MusicVideoChannelSpec) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.building_id = Some(spec.id.clone());
        self.status = format!("Building {}…", spec.name);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sid = spec.id.clone();
            let tx_prog = tx.clone();
            let res = build_playlist_from_spec(&spec, &move |msg| {
                let _ = tx_prog.send(MusicVideoEvent::Progress(msg));
            });
            match res {
                Ok((m3u_path, tracks)) => {
                    let _ = tx.send(MusicVideoEvent::Built {
                        spec_id: sid,
                        m3u_path,
                        tracks,
                    });
                }
                Err(err) => {
                    let _ = tx.send(MusicVideoEvent::Failed(err));
                }
            }
        });
    }

    /// Returns `true` when the music video channel lineup changed and the host should rebuild the lineup.
    pub fn poll(&mut self) -> bool {
        let mut changed = self.poll_config_hot_reload();
        self.tick_subscriptions();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                MusicVideoEvent::Progress(msg) => {
                    self.status = msg;
                }
                MusicVideoEvent::Built {
                    spec_id,
                    m3u_path,
                    tracks,
                } => {
                    self.busy = false;
                    self.building_id = None;
                    let count = tracks.len();
                    if let Some(s) = self.cfg.channels.iter_mut().find(|c| c.id == spec_id) {
                        s.m3u_path = m3u_path.to_string_lossy().to_string();
                        self.save_cfg_and_stamp();
                    }
                    self.status = format!("Saved {} ({count} music videos).", m3u_path.display());
                    self.reload_from_disk();
                    changed = true;
                }
                MusicVideoEvent::Failed(err) => {
                    self.busy = false;
                    self.building_id = None;
                    self.status = format!("Build failed: {err}");
                }
                MusicVideoEvent::Prefetched {
                    youtube_url,
                    direct_url,
                } => {
                    self.prefetch_inflight.remove(&youtube_url);
                    if let Some(url) = direct_url {
                        self.prefetched.insert(youtube_url, (url, std::time::Instant::now()));
                    }
                }
                MusicVideoEvent::StingerDownloaded { spec_id, path } => {
                    self.busy = false;
                    self.building_id = None;
                    let p_str = path.to_string_lossy().to_string();
                    self.last_downloaded_stinger = Some(p_str.clone());
                    if let Some(sid) = spec_id {
                        if let Some(s) = self.cfg.channels.iter_mut().find(|c| c.id == sid) {
                            s.stinger_path = p_str.clone();
                            self.save_cfg_and_stamp();
                        }
                    }
                    self.status = format!("Saved stinger bumper -> {}", path.display());
                    changed = true;
                }
                MusicVideoEvent::Dripped { spec_id, new_tracks } => {
                    self.drip_inflight.remove(&spec_id);
                    if !new_tracks.is_empty() {
                        if let Some(spec) = self.cfg.channels.iter().find(|c| c.id == spec_id).cloned() {
                            if let Some(path) = spec.resolved_m3u_path() {
                                let existing = load_m3u_file(&path).unwrap_or_default();
                                let blocked: HashSet<String> = spec.blocked_ids.iter().cloned().collect();
                                let clean_new: Vec<MusicVideoTrack> = new_tracks
                                    .into_iter()
                                    .filter(|t| !blocked.contains(&track_history_key(&t.youtube_url)))
                                    .collect();
                                let (merged, added) = merge_dripped_tracks(
                                    &existing,
                                    &clean_new,
                                    &self.history.last_played,
                                    150,
                                );
                                if added > 0 && save_m3u_file(&path, &spec, &merged).is_ok() {
                                    let source_key = format!("music_video:{spec_id}");
                                    self.queued_next.remove(&source_key);
                                    self.reload_from_disk();
                                    self.status = format!(
                                        "{}: +{added} fresh video{} dripped into rotation ({} total)",
                                        spec.name,
                                        if added == 1 { "" } else { "s" },
                                        merged.len()
                                    );
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                MusicVideoEvent::PackImported {
                    spec,
                    track_count,
                    stinger_count,
                } => {
                    self.busy = false;
                    self.building_id = None;
                    let sid = spec.id.clone();
                    let name = spec.name.clone();
                    let source_key = format!("music_video:{sid}");
                    self.queued_next.remove(&source_key);
                    self.last_sub_check.insert(sid.clone(), Instant::now());
                    if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == sid) {
                        *existing = spec;
                    } else {
                        self.cfg.channels.push(spec);
                    }
                    self.save_cfg_and_stamp();
                    self.reload_from_disk();
                    let st_note = if stinger_count > 0 {
                        format!(", {stinger_count} stinger(s) cached")
                    } else {
                        String::new()
                    };
                    self.status = format!("Imported {name} ({track_count} videos{st_note}).");
                    changed = true;
                }
                MusicVideoEvent::FeedSynced {
                    spec,
                    added_count,
                    total_count,
                    stinger_count,
                } => {
                    let sid = spec.id.clone();
                    let name = spec.name.clone();
                    self.sub_inflight.remove(&sid);
                    let source_key = format!("music_video:{sid}");
                    // Clear queued next so the very next track picks up new drops without interrupting current playback!
                    self.queued_next.remove(&source_key);
                    if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == sid) {
                        *existing = spec;
                    } else {
                        self.cfg.channels.push(spec);
                    }
                    self.save_cfg_and_stamp();
                    self.reload_from_disk();
                    let st_note = if stinger_count > 0 {
                        format!(", {stinger_count} stinger(s)")
                    } else {
                        String::new()
                    };
                    self.status = if added_count > 0 {
                        format!(
                            "{name} feed synced: +{added_count} new video{} ({total_count} total{st_note}).",
                            if added_count == 1 { "" } else { "s" }
                        )
                    } else {
                        format!("{name} feed updated ({total_count} videos{st_note}).")
                    };
                    changed = true;
                }
                MusicVideoEvent::FeedUnchanged { spec_id, etag, status } => {
                    self.sub_inflight.remove(&spec_id);
                    if let Some(new_etag) = etag.filter(|s| !s.is_empty()) {
                        if let Some(existing) = self.cfg.channels.iter_mut().find(|c| c.id == spec_id) {
                            if existing.last_etag != new_etag {
                                existing.last_etag = new_etag;
                                self.save_cfg_and_stamp();
                            }
                        }
                    }
                    if let Some(msg) = status {
                        self.status = msg;
                    }
                }
            }
        }
        changed
    }

    /// Peeks (or chooses and queues) the next track for a music video channel without consuming it —
    /// used by the 5s-ahead CDN URL pre-fetcher so the exact upcoming video is pre-buffered before the cut.
    /// Honors `spec.feed_mode`:
    /// - `"live_24_7"`: deterministic shared wall-clock broadcast schedule on tune-in, sequential advance on EOF
    /// - `"newest_first"`: RSS-style unplayed items in feed order first, then oldest-played
    /// - `"shuffle"` (default): lively unplayed-first shuffle bag avoiding same-artist back-to-back
    pub fn peek_or_queue_next(
        &mut self,
        ch: &Channel,
        current_item_id: Option<&str>,
        exclude_url: Option<&str>,
    ) -> Option<TuneTarget> {
        let items = ch.items();
        if items.is_empty() {
            return None;
        }
        let ex_key = exclude_url.map(track_history_key);
        let (feed_mode, epoch_unix) = self
            .cfg
            .channels
            .iter()
            .find(|s| format!("music_video:{}", s.id) == ch.source_key)
            .map(|s| (s.feed_mode.clone(), s.epoch_unix))
            .unwrap_or_else(|| (default_feed_mode(), 0));

        if feed_mode == "live_24_7" {
            if current_item_id.is_none() {
                let now_unix = chrono::Utc::now().timestamp();
                let (idx, offset) = resolve_live_24_7_position(items, epoch_unix, now_unix)?;
                let mut target = ch.tune_specific_item(&items[idx], false);
                target.start_secs = offset;
                target.is_live_clock = true;
                return Some(target);
            }
            if let Some(queued_id) = self.queued_next.get(&ch.source_key) {
                if current_item_id != Some(queued_id.as_str()) {
                    if let Some(item) = items.iter().find(|i| i.id == *queued_id) {
                        return Some(ch.tune_specific_item(item, true));
                    }
                }
            }
            let cur_idx = items
                .iter()
                .position(|i| current_item_id == Some(i.id.as_str()));
            let mut next_idx = cur_idx.map(|i| (i + 1) % items.len()).unwrap_or(0);
            if items.len() > 2 && ex_key.as_deref() == Some(track_history_key(&items[next_idx].stream_url).as_str()) {
                next_idx = (next_idx + 1) % items.len();
            }
            let item = &items[next_idx];
            self.queued_next.insert(ch.source_key.clone(), item.id.clone());
            return Some(ch.tune_specific_item(item, true));
        }

        if let Some(queued_id) = self.queued_next.get(&ch.source_key) {
            if current_item_id != Some(queued_id.as_str()) {
                if let Some(item) = items.iter().find(|i| i.id == *queued_id) {
                    let k = track_history_key(&item.stream_url);
                    if ex_key.as_deref() != Some(k.as_str()) || items.len() <= 2 {
                        return Some(ch.tune_specific_item(item, true));
                    }
                }
            }
        }
        let recent: Vec<String> = self
            .session_recent
            .get(&ch.source_key)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        let idx = if feed_mode == "newest_first" {
            pick_newest_first_index(
                items,
                &self.history.last_played,
                current_item_id,
                &recent,
                ex_key.as_deref(),
            )?
        } else {
            pick_lively_index(
                items,
                &self.track_meta,
                &self.history.last_played,
                current_item_id,
                &recent,
                ex_key.as_deref(),
                next_entropy_u64(),
            )?
        };
        let item = &items[idx];
        self.queued_next.insert(ch.source_key.clone(), item.id.clone());
        Some(ch.tune_specific_item(item, true))
    }

    /// Consumes the queued next track for a music video channel (for tune-in, auto-advance, or
    /// `NEXT VIDEO`), recording it in the session anti-repeat buffer.
    pub fn take_next_target(
        &mut self,
        ch: &Channel,
        current_item_id: Option<&str>,
        exclude_url: Option<&str>,
    ) -> Option<TuneTarget> {
        let spec_opt = self
            .cfg
            .channels
            .iter()
            .find(|s| format!("music_video:{}", s.id) == ch.source_key);
        let is_live_24_7 = spec_opt.is_some_and(|s| s.feed_mode == "live_24_7");
        let spec_drop_in = current_item_id.is_none()
            && !is_live_24_7
            && spec_opt.is_some_and(|s| s.drop_in_mid_song);

        let mut target = self.peek_or_queue_next(ch, current_item_id, exclude_url)?;
        self.queued_next.remove(&ch.source_key);

        // If the user explicitly enabled "Drop in mid-song" on a non-live-24/7 channel, start tune-in
        // slightly into the track (15%–55%) for that authentic channel-surf vibe.
        if spec_drop_in && target.item.runtime_secs > 45.0 {
            let frac = 0.15 + ((next_entropy_u64() % 40) as f64 / 100.0);
            target.start_secs = (target.item.runtime_secs * frac).min(target.item.runtime_secs - 25.0).max(0.0);
            target.is_live_clock = true;
        }

        let key = track_history_key(&target.stream_url);
        let q = self.session_recent.entry(ch.source_key.clone()).or_default();
        if !q.iter().any(|x| x == &key) {
            q.push_back(key);
            let cap = (ch.items().len() / 2).clamp(4, 14);
            while q.len() > cap {
                q.pop_front();
            }
        }
        Some(target)
    }

    /// Stamps `last_played` for a played/skipped music video track and (when `trigger_drip` is true)
    /// periodically spawns a silent background drip-feed worker to add 1-2 fresh music videos.
    pub fn record_play(&mut self, source_key: &str, youtube_url: &str, trigger_drip: bool) {
        let key = track_history_key(youtube_url);
        let now = chrono::Utc::now().timestamp();
        self.history.last_played.insert(key.clone(), now);
        let _ = save_history(&self.history);

        let q = self.session_recent.entry(source_key.to_string()).or_default();
        if !q.iter().any(|x| x == &key) {
            q.push_back(key);
            while q.len() > 14 {
                q.pop_front();
            }
        }

        if !trigger_drip {
            return;
        }
        let Some(spec_id) = source_key.strip_prefix("music_video:") else { return };
        let Some(spec) = self.cfg.channels.iter().find(|c| c.id == spec_id).cloned() else { return };
        let has_seeds = !spec.genre.trim().is_empty() || !spec.seed_artists.trim().is_empty();
        if !spec.auto_drip || !has_seeds {
            return;
        }
        let current_len = self.track_count_for(&spec);
        let threshold = if current_len < 30 { 2 } else { 3 };
        let cooldown_ok = self
            .last_drip_at
            .get(spec_id)
            .map(|t| t.elapsed() >= std::time::Duration::from_secs(180))
            .unwrap_or(true);
        let plays = self.plays_since_drip.entry(spec_id.to_string()).or_insert(0);
        *plays += 1;
        if *plays >= threshold && cooldown_ok {
            *plays = 0;
            self.spawn_drip_worker(spec);
        }
    }

    /// Manually triggers a lightweight background drip of 2 fresh music videos for `id`.
    pub fn drip_now_by_id(&mut self, id: &str) {
        if let Some(spec) = self.cfg.channels.iter().find(|c| c.id == id).cloned() {
            if spec.genre.trim().is_empty() && spec.seed_artists.trim().is_empty() {
                self.status = "Add a Genre or Seed Artists to enable Auto-Drip on this channel.".into();
                return;
            }
            self.status = format!("Dripping fresh videos for {}…", spec.name);
            self.spawn_drip_worker(spec);
        }
    }

    /// Removes a track from a channel's `.m3u` and adds its canonical ID (`yt:<id>`) to the
    /// channel's persistent `blocked_ids` list so Rebuild, Auto-Drip, & Sync never re-add it.
    pub fn remove_and_ban_track(&mut self, source_key: &str, item_id: &str) -> Result<String, String> {
        let spec_id = source_key
            .strip_prefix("music_video:")
            .ok_or_else(|| "Not a music video channel.".to_string())?
            .to_string();
        let meta = self
            .track_meta
            .get(item_id)
            .cloned()
            .ok_or_else(|| "Track not found in channel.".to_string())?;
        self.remove_and_ban_by_url(&spec_id, &meta.youtube_url, Some(&meta.display_label()))
    }

    pub fn remove_and_ban_by_url(
        &mut self,
        spec_id: &str,
        youtube_url: &str,
        label_hint: Option<&str>,
    ) -> Result<String, String> {
        let ban_key = track_history_key(youtube_url);
        let spec_idx = self
            .cfg
            .channels
            .iter()
            .position(|c| c.id == spec_id)
            .ok_or_else(|| "Channel spec not found.".to_string())?;

        if !self.cfg.channels[spec_idx].blocked_ids.iter().any(|b| b == &ban_key) {
            self.cfg.channels[spec_idx].blocked_ids.push(ban_key.clone());
        }
        let spec = self.cfg.channels[spec_idx].clone();
        self.save_cfg_and_stamp();

        let path = spec
            .resolved_m3u_path()
            .ok_or_else(|| "No .m3u path for channel.".to_string())?;
        let existing = load_m3u_file(&path).unwrap_or_default();
        let removed_label = existing
            .iter()
            .find(|t| track_history_key(&t.youtube_url) == ban_key)
            .map(|t| t.display_label())
            .or_else(|| label_hint.map(|s| s.to_string()))
            .unwrap_or_else(|| ban_key.clone());
        let kept: Vec<MusicVideoTrack> = existing
            .into_iter()
            .filter(|t| track_history_key(&t.youtube_url) != ban_key)
            .collect();
        save_m3u_file(&path, &spec, &kept)?;

        let source_key = format!("music_video:{spec_id}");
        self.queued_next.remove(&source_key);
        self.reload_from_disk();
        self.status = format!("Removed & banned \"{removed_label}\" ({} videos left).", kept.len());
        Ok(removed_label)
    }

    pub fn clear_blocked_ids(&mut self, spec_id: &str) {
        let cleared_name = if let Some(spec) = self.cfg.channels.iter_mut().find(|c| c.id == spec_id) {
            spec.blocked_ids.clear();
            Some(spec.name.clone())
        } else {
            None
        };
        if let Some(name) = cleared_name {
            self.save_cfg_and_stamp();
            self.status = format!("Cleared banned songs list for {name}.");
        }
    }

    pub fn tracks_for_spec(&self, spec: &MusicVideoChannelSpec) -> Vec<MusicVideoTrack> {
        spec.resolved_m3u_path()
            .and_then(|p| load_m3u_file(&p).ok())
            .unwrap_or_default()
    }

    /// Exports a curated channel (identity, corner bug, stinger URLs, playlist URL, tracks, and
    /// blocklist) as a pretty-printed public Shareable Channel Pack JSON string.
    pub fn export_channel_pack_json(&self, spec_id: &str) -> Result<String, String> {
        let spec = self
            .cfg
            .channels
            .iter()
            .find(|c| c.id == spec_id)
            .ok_or_else(|| "Channel not found.".to_string())?;
        let tracks = self.tracks_for_spec(spec);
        let mut stingers = spec.stinger_urls.clone();
        if stingers.is_empty()
            && (spec.stinger_path.starts_with("http://") || spec.stinger_path.starts_with("https://"))
        {
            stingers.push(spec.stinger_path.clone());
        }
        let pack = ShareableChannelPack {
            schema: default_pack_schema(),
            name: spec.name.clone(),
            callsign: spec.callsign.clone(),
            badge_text: spec.badge_text.clone(),
            badge_image: spec.badge_image.clone(),
            genre: spec.genre.clone(),
            seed_artists: spec.seed_artists.clone(),
            year_min: spec.year_min,
            year_max: spec.year_max,
            bpm_min: spec.bpm_min,
            bpm_max: spec.bpm_max,
            playlist_url: spec.playlist_url.clone(),
            feed_mode: if spec.feed_mode.trim().is_empty() {
                default_feed_mode()
            } else {
                spec.feed_mode.clone()
            },
            refresh_mins: spec.refresh_mins.clamp(5, 1440),
            epoch_unix: spec.epoch_unix,
            stingers,
            blocked_ids: spec.blocked_ids.clone(),
            tracks,
        };
        serde_json::to_string_pretty(&pack).map_err(|e| format!("Serialize pack failed: {e}"))
    }

    /// Imports or re-syncs a public Shareable Channel Pack JSON from an HTTP(S) URL or local file.
    /// Automatically caches any listed stinger `.mp4` bumpers and badge images locally!
    pub fn subscribe_channel_pack_async(&mut self, url_or_path: &str) {
        if self.busy {
            return;
        }
        let raw = url_or_path.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let existing_channels = self.cfg.channels.clone();
        self.busy = true;
        self.status = format!("Fetching channel pack ({raw})…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let is_http = raw.starts_with("http://") || raw.starts_with("https://");
            let (json_text, etag) = if is_http {
                let agent = make_agent();
                match agent
                    .get(&raw)
                    .set("User-Agent", "ViCTR/0.5 (CRT Feed Subscribe)")
                    .call()
                {
                    Ok(r) => {
                        let et = r.header("etag").unwrap_or("").to_string();
                        match r.into_string() {
                            Ok(t) => (t, et),
                            Err(e) => {
                                let _ = tx.send(MusicVideoEvent::Failed(format!("Couldn't read pack: {e}")));
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(MusicVideoEvent::Failed(format!("Couldn't fetch pack: {e}")));
                        return;
                    }
                }
            } else {
                match std::fs::read_to_string(&raw) {
                    Ok(t) => (t, String::new()),
                    Err(e) => {
                        let _ = tx.send(MusicVideoEvent::Failed(format!("Couldn't read pack file: {e}")));
                        return;
                    }
                }
            };

            let pack: ShareableChannelPack = match serde_json::from_str(&json_text) {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(MusicVideoEvent::Failed(format!("Invalid channel pack JSON: {e}")));
                    return;
                }
            };
            let slug = slugify(&pack.name);
            let prev = existing_channels
                .iter()
                .find(|c| c.id == slug || (is_http && c.subscribe_url == raw));
            let tx_prog = tx.clone();
            match apply_channel_pack_to_disk(
                pack,
                &raw,
                is_http,
                prev,
                etag,
                Some(&move |m| {
                    let _ = tx_prog.send(MusicVideoEvent::Progress(m));
                }),
            ) {
                Ok(applied) => {
                    let _ = tx.send(MusicVideoEvent::PackImported {
                        spec: applied.spec,
                        track_count: applied.total_count,
                        stinger_count: applied.stinger_count,
                    });
                }
                Err(e) => {
                    let _ = tx.send(MusicVideoEvent::Failed(e));
                }
            }
        });
    }

    /// Periodically polls subscribed HTTP(S) Channel Pack JSON feeds and linked YouTube
    /// playlists (`playlist_url`) in the background without touching `self.busy` or interrupting
    /// the currently playing music video.
    fn tick_subscriptions(&mut self) {
        if self.offline || self.started_at.elapsed() < std::time::Duration::from_secs(4) {
            return;
        }
        let due: Vec<MusicVideoChannelSpec> = self
            .cfg
            .channels
            .iter()
            .filter(|s| {
                if !s.enabled || self.sub_inflight.contains(&s.id) {
                    return false;
                }
                let sub_u = s.subscribe_url.trim();
                let pl_u = s.playlist_url.trim();
                let has_sub = sub_u.starts_with("http://") || sub_u.starts_with("https://");
                let has_pl = pl_u.starts_with("http://") || pl_u.starts_with("https://");
                if !has_sub && !has_pl {
                    return false;
                }
                let interval = std::time::Duration::from_secs((s.refresh_mins.clamp(5, 1440) as u64) * 60);
                self.last_sub_check
                    .get(&s.id)
                    .map(|t| t.elapsed() >= interval)
                    .unwrap_or(true)
            })
            .cloned()
            .collect();

        for spec in due {
            self.sub_inflight.insert(spec.id.clone());
            self.last_sub_check.insert(spec.id.clone(), Instant::now());
            let sub_u = spec.subscribe_url.trim();
            if sub_u.starts_with("http://") || sub_u.starts_with("https://") {
                self.spawn_feed_sync_worker(spec);
            } else {
                self.spawn_youtube_playlist_sync_worker(spec, false);
            }
        }
    }

    /// Manually triggers an immediate background sync for a YouTube-playlist-backed channel.
    pub fn sync_youtube_playlist_by_id(&mut self, id: &str) {
        if self.sub_inflight.contains(id) {
            return;
        }
        let Some(spec) = self.cfg.channels.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let pl_u = spec.playlist_url.trim();
        if !(pl_u.starts_with("http://") || pl_u.starts_with("https://")) {
            return;
        }
        self.sub_inflight.insert(spec.id.clone());
        self.last_sub_check.insert(spec.id.clone(), Instant::now());
        self.status = format!("Syncing {} from YouTube playlist…", spec.name);
        self.spawn_youtube_playlist_sync_worker(spec, true);
    }

    /// Spawns a quiet background sync worker that pulls a channel's `playlist_url` via `yt-dlp`,
    /// preserves existing `.m3u` chyron metadata, enriches newly added tracks, and updates the `.m3u`
    /// only when the playlist actually changed.
    pub fn spawn_youtube_playlist_sync_worker(&mut self, mut spec: MusicVideoChannelSpec, manual: bool) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sid = spec.id.clone();
            let name = spec.name.clone();
            let Some(yt_dlp) = find_yt_dlp() else {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: manual.then(|| "Sync failed: yt-dlp not found in PATH.".into()),
                });
                return;
            };
            let Some(m3u_path) = spec.resolved_m3u_path() else {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: manual.then(|| "Sync failed: couldn't resolve .m3u path.".into()),
                });
                return;
            };
            let existing = load_m3u_file(&m3u_path).unwrap_or_default();
            let entries = match run_yt_dlp_flat_json(&yt_dlp, spec.playlist_url.trim(), YOUTUBE_PLAYLIST_MAX_TRACKS) {
                Ok(e) => e,
                Err(e) => {
                    let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                        spec_id: sid,
                        etag: None,
                        status: manual.then(|| format!("{name} sync failed: {e}")),
                    });
                    return;
                }
            };
            let fetched = yt_candidates_to_tracks(entries);
            let (mut merged, changed, added_count, newly_added) =
                merge_youtube_playlist_tracks(fetched, &existing, &spec.blocked_ids);
            if merged.is_empty() {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: manual.then(|| format!("{name} sync skipped: playlist returned 0 playable videos.")),
                });
                return;
            }
            if !changed && !existing.is_empty() {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: manual.then(|| format!("{name} is already up to date ({} videos).", merged.len())),
                });
                return;
            }
            if !newly_added.is_empty() {
                enrich_playlist_tracks_from_itunes(&mut merged, &newly_added, 12);
            }
            if spec.m3u_path.trim().is_empty() {
                spec.m3u_path = m3u_path.to_string_lossy().into_owned();
            }
            if let Err(e) = save_m3u_file(&m3u_path, &spec, &merged) {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: manual.then(|| format!("{name} sync failed: {e}")),
                });
                return;
            }
            let total_count = merged.len();
            let _ = tx.send(MusicVideoEvent::FeedSynced {
                spec,
                added_count,
                total_count,
                stinger_count: 0,
            });
        });
    }

    /// Spawns a quiet background HTTP feed sync for one subscribed channel.
    pub fn spawn_feed_sync_worker(&mut self, spec: MusicVideoChannelSpec) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sid = spec.id.clone();
            let url = spec.subscribe_url.trim().to_string();
            let agent = make_agent();
            let mut req = agent
                .get(&url)
                .set("User-Agent", "ViCTR/0.5 (CRT 24/7 Feed Sync)");
            if !spec.last_etag.trim().is_empty() {
                req = req.set("If-None-Match", spec.last_etag.trim());
            }
            let resp = match req.call() {
                Ok(r) => r,
                Err(_) => {
                    let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                        spec_id: sid,
                        etag: None,
                        status: None,
                    });
                    return;
                }
            };
            if resp.status() == 304 {
                let etag = resp.header("etag").map(|s| s.to_string());
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag,
                    status: None,
                });
                return;
            }
            let new_etag = resp.header("etag").unwrap_or("").to_string();
            let Ok(json_text) = resp.into_string() else {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: None,
                });
                return;
            };
            let Ok(pack) = serde_json::from_str::<ShareableChannelPack>(&json_text) else {
                let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                    spec_id: sid,
                    etag: None,
                    status: None,
                });
                return;
            };

            match apply_channel_pack_to_disk(pack, &url, true, Some(&spec), new_etag.clone(), None) {
                Ok(applied) if applied.changed => {
                    let _ = tx.send(MusicVideoEvent::FeedSynced {
                        spec: applied.spec,
                        added_count: applied.added_count,
                        total_count: applied.total_count,
                        stinger_count: applied.stinger_count,
                    });
                }
                _ => {
                    let _ = tx.send(MusicVideoEvent::FeedUnchanged {
                        spec_id: sid,
                        etag: (!new_etag.is_empty()).then_some(new_etag),
                        status: None,
                    });
                }
            }
        });
    }

    fn spawn_drip_worker(&mut self, spec: MusicVideoChannelSpec) {
        if self.drip_inflight.contains(&spec.id) {
            return;
        }
        let Some(path) = spec.resolved_m3u_path() else { return };
        let existing = load_m3u_file(&path).unwrap_or_default();
        self.drip_inflight.insert(spec.id.clone());
        self.last_drip_at.insert(spec.id.clone(), Instant::now());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let new_tracks = drip_discover_tracks(&spec, &existing, 2);
            let _ = tx.send(MusicVideoEvent::Dripped {
                spec_id: spec.id,
                new_tracks,
            });
        });
    }

    /// Downloads a short local station ID / bumper video clip via `yt-dlp` into
    /// `<config_dir>/victr/bumpers/<slug>.mp4` so it plays instantaneously on channel tune-in.
    /// Accepts either a direct YouTube/video URL or a search query (automatically picking a 3-25s clip).
    pub fn download_stinger_async(&mut self, query_or_url: &str, slug: &str, spec_id: Option<String>) {
        if self.busy {
            return;
        }
        let Some(yt_dlp) = find_yt_dlp() else {
            self.status = "Build failed: yt-dlp not found in PATH.".into();
            return;
        };
        let Some(dir) = bumpers_dir() else {
            self.status = "Build failed: couldn't locate bumpers config folder.".into();
            return;
        };
        self.busy = true;
        self.status = "Grabbing short station ID bumper…".into();
        let q = query_or_url.trim().to_string();
        let safe_slug = slugify(slug);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res: Result<PathBuf, String> = (|| {
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("Couldn't create bumpers folder: {e}"))?;
                let target_url = if q.starts_with("http://") || q.starts_with("https://") {
                    q
                } else {
                    let _ = tx.send(MusicVideoEvent::Progress(format!("Searching YouTube for short bumper ({q})…")));
                    let cands = run_yt_dlp_flat_json(&yt_dlp, &format!("ytsearch12:{q}"), 12)?;
                    let best = pick_short_bumper_candidate(&cands)
                        .ok_or_else(|| "Couldn't find a short (3-25s) bumper clip for that query — paste a specific YouTube URL instead.".to_string())?;
                    format!("https://www.youtube.com/watch?v={}", best.id)
                };
                let _ = tx.send(MusicVideoEvent::Progress("Downloading local bumper clip…".into()));
                let out_path = dir.join(format!("{safe_slug}-bumper.mp4"));
                let _ = std::fs::remove_file(&out_path);
                let out = Command::new(&yt_dlp)
                    .args([
                        "-f",
                        "best[height<=480][ext=mp4][acodec!=none][vcodec!=none]/best[height<=480][acodec!=none][vcodec!=none]/best[height<=480]/best",
                        "--no-playlist",
                        "--no-warnings",
                        "--recode-video",
                        "mp4",
                        "-o",
                        &out_path.to_string_lossy(),
                        &target_url,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                    .map_err(|e| format!("Failed to run yt-dlp: {e}"))?;
                if out_path.is_file() {
                    Ok(out_path)
                } else {
                    // Check if yt-dlp wrote a sibling extension (.webm/.mkv)
                    let prefix = format!("{safe_slug}-bumper.");
                    if let Ok(rd) = std::fs::read_dir(&dir) {
                        for entry in rd.flatten() {
                            let p = entry.path();
                            if p.is_file()
                                && p.file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.starts_with(&prefix))
                            {
                                return Ok(p);
                            }
                        }
                    }
                    let err = String::from_utf8_lossy(&out.stderr);
                    Err(format!("Bumper download failed: {}", err.trim()))
                }
            })();
            match res {
                Ok(path) => {
                    let _ = tx.send(MusicVideoEvent::StingerDownloaded { spec_id, path });
                }
                Err(e) => {
                    let _ = tx.send(MusicVideoEvent::Failed(e));
                }
            }
        });
    }

    /// Pre-resolves the direct muxed CDN stream URL for `youtube_url` in the background so
    /// the next music video starts almost instantaneously when the current video finishes.
    pub fn prefetch_stream_url(&mut self, youtube_url: &str) {
        let key = youtube_url.trim();
        if key.is_empty() || self.prefetch_inflight.contains(key) {
            return;
        }
        // Keep cached signed URLs fresh (< 20 minutes old)
        if let Some((_, t0)) = self.prefetched.get(key) {
            if t0.elapsed() < std::time::Duration::from_secs(20 * 60) {
                return;
            }
        }
        let Some(yt_dlp) = find_yt_dlp() else { return };
        self.prefetch_inflight.insert(key.to_string());
        let url_owned = key.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let direct = Command::new(yt_dlp)
                .args([
                    "-f",
                    "best[height<=720][acodec!=none][vcodec!=none]/best[acodec!=none][vcodec!=none]",
                    "-g",
                    "--no-warnings",
                    "--no-playlist",
                    &url_owned,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| {
                    let s = String::from_utf8_lossy(&o.stdout);
                    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| l.starts_with("http")).collect();
                    // Only use single muxed A+V stream URLs (separate DASH pairs fall back cleanly to mpv+yt-dlp)
                    (lines.len() == 1).then(|| lines[0].to_string())
                });
            let _ = tx.send(MusicVideoEvent::Prefetched {
                youtube_url: url_owned,
                direct_url: direct,
            });
        });
    }

    /// Consumes a fresh pre-resolved CDN URL for `youtube_url` if available.
    pub fn take_prefetched_url(&mut self, youtube_url: &str) -> Option<String> {
        let key = youtube_url.trim();
        let (direct, t0) = self.prefetched.remove(key)?;
        (t0.elapsed() < std::time::Duration::from_secs(20 * 60)).then_some(direct)
    }

    pub fn track_count_for(&self, spec: &MusicVideoChannelSpec) -> usize {
        let key = format!("music_video:{}", spec.id);
        self.channels
            .iter()
            .find(|c| c.source_key == key)
            .map(|c| c.items().len())
            .unwrap_or(0)
    }

    pub fn chyron_for(&self, source_key: &str, item_id: &str) -> Option<&MusicVideoTrack> {
        if !self.chyron_enabled.get(source_key).copied().unwrap_or(false) {
            return None;
        }
        self.track_meta.get(item_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_youtube_music_video_titles_and_splits_artist() {
        assert_eq!(
            split_artist_title("Nirvana - Smells Like Teen Spirit (Official Music Video)", "NirvanaVEVO"),
            ("Nirvana".into(), "Smells Like Teen Spirit".into())
        );
        assert_eq!(
            split_artist_title("a-ha - Take On Me (Official Video) [4K Remaster]", "a-ha"),
            ("a-ha".into(), "Take On Me".into())
        );
        assert_eq!(
            split_artist_title("Black Hole Sun (Official Music Video)", "SoundgardenVEVO"),
            ("Soundgarden".into(), "Black Hole Sun".into())
        );
    }

    #[test]
    fn m3u_roundtrips_rich_metadata_and_parses_plain_extinf() {
        let spec = MusicVideoChannelSpec::default();
        let tracks = vec![
            MusicVideoTrack {
                artist: "Nirvana".into(),
                title: "Smells Like Teen Spirit".into(),
                album: "Nevermind".into(),
                year: Some(1991),
                bpm: Some(117),
                duration_secs: 301.0,
                youtube_url: "https://www.youtube.com/watch?v=hTWKbfoikeg".into(),
                thumbnail_url: "https://i.ytimg.com/vi/hTWKbfoikeg/hqdefault.jpg".into(),
            },
            MusicVideoTrack {
                artist: "Soundgarden".into(),
                title: "Black Hole Sun".into(),
                album: "Superunknown".into(),
                year: Some(1994),
                bpm: Some(105),
                duration_secs: 320.0,
                youtube_url: "https://www.youtube.com/watch?v=3mbBbFH9fAg".into(),
                thumbnail_url: String::new(),
            },
        ];
        let text = serialize_m3u(&spec, &tracks);
        assert!(text.starts_with("#EXTM3U\n"));
        assert!(text.contains("bpm=\"117\""));
        let parsed = parse_m3u(&text);
        assert_eq!(parsed, tracks);

        let plain = "#EXTM3U\n#EXTINF:245,Pearl Jam - Even Flow (Official Video)\nhttps://www.youtube.com/watch?v=CxKWTolnS6I\n";
        let plain_parsed = parse_m3u(plain);
        assert_eq!(plain_parsed.len(), 1);
        assert_eq!(plain_parsed[0].artist, "Pearl Jam");
        assert_eq!(plain_parsed[0].title, "Even Flow");
        assert_eq!(plain_parsed[0].duration_secs, 245.0);
    }

    #[test]
    fn scores_official_music_videos_above_lyrics_and_covers() {
        let official = YtCandidate {
            id: "a".into(),
            title: "Nirvana - Come As You Are (Official Music Video)".into(),
            channel: "NirvanaVEVO".into(),
            duration_secs: Some(225.0),
            thumbnail: String::new(),
        };
        let lyric = YtCandidate {
            id: "b".into(),
            title: "Nirvana - Come As You Are (Lyric Video)".into(),
            channel: "RandomLyrics".into(),
            duration_secs: Some(219.0),
            thumbnail: String::new(),
        };
        let cover = YtCandidate {
            id: "c".into(),
            title: "Come As You Are - Acoustic Cover (Slowed + Reverb)".into(),
            channel: "GuitarCovers".into(),
            duration_secs: Some(240.0),
            thumbnail: String::new(),
        };
        let s_off = score_youtube_candidate(&official, "Nirvana", "Come As You Are", 219.0);
        let s_lyr = score_youtube_candidate(&lyric, "Nirvana", "Come As You Are", 219.0);
        let s_cov = score_youtube_candidate(&cover, "Nirvana", "Come As You Are", 219.0);
        assert!(s_off > s_lyr + 50, "official ({s_off}) should beat lyric ({s_lyr})");
        assert!(s_off > s_cov + 80, "official ({s_off}) should beat cover ({s_cov})");
    }

    #[test]
    fn hard_rejects_youtube_music_topic_art_tracks_and_audio_uploads() {
        let topic_art = YtCandidate {
            id: "t1".into(),
            title: "Come As You Are".into(),
            channel: "Nirvana - Topic".into(),
            duration_secs: Some(219.0),
            thumbnail: "https://lh3.googleusercontent.com/abc=w544-h544".into(),
        };
        let audio = YtCandidate {
            id: "t2".into(),
            title: "Nirvana - Come As You Are (Official Audio)".into(),
            channel: "NirvanaVEVO".into(),
            duration_secs: Some(219.0),
            thumbnail: "https://i.ytimg.com/vi/t2/hqdefault.jpg".into(),
        };
        let visualizer = YtCandidate {
            id: "t3".into(),
            title: "Nirvana - Come As You Are (Official Visualizer)".into(),
            channel: "Nirvana".into(),
            duration_secs: Some(219.0),
            thumbnail: "https://i.ytimg.com/vi/t3/hqdefault.jpg".into(),
        };
        let real_mv = YtCandidate {
            id: "t4".into(),
            title: "Nirvana - Come As You Are (Official Music Video)".into(),
            channel: "NirvanaVEVO".into(),
            duration_secs: Some(225.0),
            thumbnail: "https://i.ytimg.com/vi/t4/hqdefault.jpg".into(),
        };
        assert!(is_static_art_track(&topic_art));
        assert!(!has_music_video_signal(&topic_art));
        assert_eq!(score_youtube_candidate(&topic_art, "Nirvana", "Come As You Are", 219.0), -1000);
        assert!(is_static_art_track(&audio));
        assert!(!has_music_video_signal(&audio));
        assert!(is_static_art_track(&visualizer));
        assert!(!has_music_video_signal(&visualizer));
        assert!(!is_static_art_track(&real_mv));
        assert!(has_music_video_signal(&real_mv));
        assert!(score_youtube_candidate(&real_mv, "Nirvana", "Come As You Are", 219.0) >= 80);
    }

    #[test]
    fn chyron_envelope_fades_at_intro_and_outro() {
        assert_eq!(chyron_alpha(0.5, 240.0), 0.0);
        assert!(chyron_alpha(2.8, 240.0) > 0.3 && chyron_alpha(2.8, 240.0) < 0.7);
        assert_eq!(chyron_alpha(6.0, 240.0), 1.0);
        assert_eq!(chyron_alpha(120.0, 240.0), 0.0);
        assert_eq!(chyron_alpha(228.0, 240.0), 1.0);
        assert_eq!(chyron_alpha(238.0, 240.0), 0.0);
    }

    #[test]
    fn picks_short_bumper_clip_and_resolves_folder_stingers() {
        let cands = vec![
            YtCandidate {
                id: "long".into(),
                title: "90s Music TV Bumpers Compilation 1 Hour".into(),
                channel: "Retro".into(),
                duration_secs: Some(3600.0),
                thumbnail: String::new(),
            },
            YtCandidate {
                id: "short".into(),
                title: "90s Music Channel Claymation Bumper Ident".into(),
                channel: "VHSArchive".into(),
                duration_secs: Some(7.0),
                thumbnail: String::new(),
            },
        ];
        assert_eq!(pick_short_bumper_candidate(&cands).map(|c| c.id.as_str()), Some("short"));

        let dir = std::env::temp_dir().join(format!("victr_stinger_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("music_id.mp4");
        std::fs::write(&clip, b"fake").unwrap();
        assert_eq!(pick_stinger_file(&clip.to_string_lossy()), Some(clip.clone()));
        assert_eq!(pick_stinger_file(&dir.to_string_lossy()), Some(clip));
        assert_eq!(pick_stinger_file("https://youtube.com/watch?v=abc"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lively_shuffle_bag_prioritizes_unplayed_avoids_same_artist_and_round_robins() {
        assert_eq!(
            track_history_key("https://www.youtube.com/watch?v=hTWKbfoikeg&list=PL123"),
            "yt:hTWKbfoikeg"
        );
        assert_eq!(track_history_key("https://youtu.be/hTWKbfoikeg"), "yt:hTWKbfoikeg");

        let mk = |id: &str, artist: &str, url: &str| {
            let item = MediaItem {
                id: id.into(),
                title: format!("{artist} - Song {id}"),
                season: None,
                episode: None,
                overview: String::new(),
                runtime_secs: 220.0,
                played: false,
                resume_secs: 0.0,
                artwork_id: String::new(),
                stream_url: url.into(),
                ..Default::default()
            };
            let track = MusicVideoTrack {
                artist: artist.into(),
                title: format!("Song {id}"),
                album: String::new(),
                year: Some(1994),
                bpm: Some(110),
                duration_secs: 220.0,
                youtube_url: url.into(),
                thumbnail_url: String::new(),
            };
            (item, track)
        };

        let pairs = vec![
            mk("a", "Nirvana", "https://www.youtube.com/watch?v=aaaaaaaaaaa"),
            mk("b", "Nirvana", "https://www.youtube.com/watch?v=bbbbbbbbbbb"),
            mk("c", "Soundgarden", "https://www.youtube.com/watch?v=ccccccccccc"),
            mk("d", "Pearl Jam", "https://www.youtube.com/watch?v=ddddddddddd"),
            mk("e", "Weezer", "https://www.youtube.com/watch?v=eeeeeeeeeee"),
        ];
        let items: Vec<MediaItem> = pairs.iter().map(|(i, _)| i.clone()).collect();
        let meta: HashMap<String, MusicVideoTrack> = pairs.iter().map(|(i, t)| (i.id.clone(), t.clone())).collect();

        // When only "d" and "b" are unplayed and current is "a" (Nirvana), it MUST prefer
        // unplayed non-Nirvana track "d" over same-artist "b" and over already-played tracks!
        let mut hist = HashMap::new();
        hist.insert("yt:aaaaaaaaaaa".into(), 500);
        hist.insert("yt:ccccccccccc".into(), 100);
        hist.insert("yt:eeeeeeeeeee".into(), 200);
        let picked = pick_lively_index(&items, &meta, &hist, Some("a"), &[], None, 0).unwrap();
        assert_eq!(items[picked].id, "d");

        // When all tracks have played, it pulls from the oldest-played subset (c=100, e=200, b=300)
        // and never picks the freshest track (d=900).
        hist.insert("yt:bbbbbbbbbbb".into(), 300);
        hist.insert("yt:ddddddddddd".into(), 900);
        for seed in 0..16u64 {
            let p = pick_lively_index(&items, &meta, &hist, Some("a"), &[], None, seed).unwrap();
            assert_ne!(items[p].id, "a");
            assert_ne!(items[p].id, "d");
        }

        // Merge dripped tracks deduplicates by video ID and trims oldest-played over cap.
        let existing: Vec<MusicVideoTrack> = pairs.iter().map(|(_, t)| t.clone()).collect();
        let dup = existing[0].clone();
        let fresh = MusicVideoTrack {
            artist: "Radiohead".into(),
            title: "Creep".into(),
            album: "Pablo Honey".into(),
            year: Some(1993),
            bpm: Some(92),
            duration_secs: 238.0,
            youtube_url: "https://www.youtube.com/watch?v=fffffffffff".into(),
            thumbnail_url: String::new(),
        };
        let (merged, added) = merge_dripped_tracks(&existing, &[dup, fresh], &hist, 5);
        assert_eq!(added, 1);
        assert_eq!(merged.len(), 5);
        assert!(merged.iter().any(|t| t.artist == "Radiohead"));
        // Oldest played track "c" (100) should have been evicted to stay within cap 5.
        assert!(!merged.iter().any(|t| t.youtube_url.contains("ccccccccccc")));
    }

    #[test]
    fn youtube_batch_urls_and_shareable_channel_pack_and_ban_work() {
        let mut tracks = Vec::new();
        for i in 0..55usize {
            tracks.push(MusicVideoTrack {
                artist: format!("Artist {i}"),
                title: format!("Song {i}"),
                album: String::new(),
                year: Some(1994),
                bpm: Some(120),
                duration_secs: 210.0,
                youtube_url: format!("https://www.youtube.com/watch?v=vid{:08}", i),
                thumbnail_url: String::new(),
            });
        }
        // Duplicate of first track should be deduplicated
        tracks.push(tracks[0].clone());
        let batches = youtube_batch_urls(&tracks);
        assert_eq!(batches.len(), 2, "expected 50 + 5 batches");
        assert!(batches[0].starts_with("https://www.youtube.com/watch_videos?video_ids=vid00000000,"));
        assert_eq!(batches[0].split(',').count(), 50);
        assert_eq!(batches[1].split(',').count(), 5);

        // ShareableChannelPack roundtrip with badge, stingers, blocked_ids & tracks
        let pack = ShareableChannelPack {
            schema: default_pack_schema(),
            name: "Curated 90s".into(),
            callsign: "CUR90".into(),
            badge_text: "VTV".into(),
            badge_image: "https://example.com/vtv.png".into(),
            genre: "90s alt".into(),
            seed_artists: "Nirvana, Weezer".into(),
            year_min: Some(1990),
            year_max: Some(1999),
            bpm_min: None,
            bpm_max: None,
            playlist_url: "https://www.youtube.com/playlist?list=PLTEST".into(),
            feed_mode: "live_24_7".into(),
            refresh_mins: 15,
            epoch_unix: 1_700_000_000,
            stingers: vec!["https://example.com/bump1.mp4".into()],
            blocked_ids: vec!["yt:badvideo123".into()],
            tracks: tracks[..2].to_vec(),
        };
        let json = serde_json::to_string_pretty(&pack).unwrap();
        let parsed: ShareableChannelPack = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "Curated 90s");
        assert_eq!(parsed.feed_mode, "live_24_7");
        assert_eq!(parsed.refresh_mins, 15);
        assert_eq!(parsed.epoch_unix, 1_700_000_000);
        assert_eq!(parsed.stingers.len(), 1);
        assert_eq!(parsed.blocked_ids, vec!["yt:badvideo123"]);
        assert_eq!(parsed.tracks.len(), 2);

        // Remove & ban track updates .m3u and records yt:<id> in blocked_ids
        let dir = std::env::temp_dir().join(format!("victr_ban_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m3u_p = dir.join("curated.m3u");
        let mut spec = MusicVideoChannelSpec::default();
        spec.id = "curated".into();
        spec.name = "Curated".into();
        spec.m3u_path = m3u_p.to_string_lossy().to_string();
        save_m3u_file(&m3u_p, &spec, &tracks[..3]).unwrap();

        let mut st = MusicVideoState::new_offline();
        st.cfg.channels.push(spec);
        st.reload_from_disk();
        assert_eq!(st.channels[0].items().len(), 3);
        let removed = st
            .remove_and_ban_by_url("curated", &tracks[1].youtube_url, None)
            .unwrap();
        assert!(removed.contains("Artist 1"));
        assert_eq!(st.channels[0].items().len(), 2);
        assert!(st.cfg.channels[0].blocked_ids.contains(&"yt:vid00000001".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_24_7_clock_newest_first_and_feed_sync_hot_swap_work() {
        let mk_item = |id: &str, dur: f64, url: &str| MediaItem {
            id: id.into(),
            title: format!("Track {id}"),
            season: None,
            episode: None,
            overview: String::new(),
            runtime_secs: dur,
            played: false,
            resume_secs: 0.0,
            artwork_id: String::new(),
            stream_url: url.into(),
            ..Default::default()
        };
        let items = vec![
            mk_item("t0", 200.0, "https://www.youtube.com/watch?v=vid00000000"),
            mk_item("t1", 300.0, "https://www.youtube.com/watch?v=vid00000001"),
            mk_item("t2", 100.0, "https://www.youtube.com/watch?v=vid00000002"),
        ];
        // Total = 600s. At epoch + 250s -> item 1 at 50.0s.
        assert_eq!(resolve_live_24_7_position(&items, 1000, 1250), Some((1, 50.0)));
        // Full cycle wrap: epoch + 600 + 520 = 2120 -> item 2 at 20.0s.
        assert_eq!(resolve_live_24_7_position(&items, 1000, 2120), Some((2, 20.0)));
        // Before epoch wraps cleanly via rem_euclid: -10s mod 600 = 590s -> item 2 at 90.0s.
        assert_eq!(resolve_live_24_7_position(&items, 1000, 990), Some((2, 90.0)));

        // Newest-first picks unplayed tracks strictly in feed order first, then oldest-played.
        let mut hist = HashMap::new();
        hist.insert("yt:vid00000001".into(), 500);
        hist.insert("yt:vid00000002".into(), 200);
        // t0 is newly added & unplayed -> must be chosen immediately over t1/t2
        assert_eq!(pick_newest_first_index(&items, &hist, Some("t1"), &[], None), Some(0));
        // Once all are played, pick oldest-played (t2=200 over t0=900)
        hist.insert("yt:vid00000000".into(), 900);
        assert_eq!(pick_newest_first_index(&items, &hist, Some("t1"), &[], None), Some(2));

        // Feed sync hot-swap via apply_channel_pack_to_disk preserves local bans & detects changes
        let dir = std::env::temp_dir().join(format!("victr_feed_sync_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m3u_p = dir.join("rss247.m3u");

        let mk_track = |idx: usize, dur: f64| MusicVideoTrack {
            artist: format!("Band {idx}"),
            title: format!("Drop {idx}"),
            album: String::new(),
            year: Some(1995),
            bpm: Some(118),
            duration_secs: dur,
            youtube_url: format!("https://www.youtube.com/watch?v=rss{:08}", idx),
            thumbnail_url: String::new(),
        };

        let mut base_spec = MusicVideoChannelSpec::default();
        base_spec.id = "rss247".into();
        base_spec.name = "24/7 Feed".into();
        base_spec.m3u_path = m3u_p.to_string_lossy().to_string();
        base_spec.feed_mode = "live_24_7".into();
        base_spec.refresh_mins = 10;
        base_spec.epoch_unix = 1_700_000_000;
        base_spec.blocked_ids = vec!["yt:rss00000002".into()];
        save_m3u_file(&m3u_p, &base_spec, &[mk_track(0, 200.0), mk_track(1, 240.0)]).unwrap();

        let pack_v1 = ShareableChannelPack {
            schema: default_pack_schema(),
            name: "24/7 Feed".into(),
            callsign: base_spec.callsign.clone(),
            badge_text: base_spec.badge_text.clone(),
            badge_image: String::new(),
            genre: base_spec.genre.clone(),
            seed_artists: base_spec.seed_artists.clone(),
            year_min: base_spec.year_min,
            year_max: base_spec.year_max,
            bpm_min: base_spec.bpm_min,
            bpm_max: base_spec.bpm_max,
            playlist_url: String::new(),
            feed_mode: "live_24_7".into(),
            refresh_mins: 10,
            epoch_unix: 1_700_000_000,
            stingers: Vec::new(),
            blocked_ids: Vec::new(),
            tracks: vec![mk_track(0, 200.0), mk_track(1, 240.0), mk_track(2, 180.0)],
        };
        // Track 2 is locally banned -> identical effective tracklist => changed == false!
        let applied1 = apply_channel_pack_to_disk(
            pack_v1.clone(),
            "https://example.com/feed.json",
            true,
            Some(&base_spec),
            "\"etag-1\"".into(),
            None,
        )
        .unwrap();
        assert!(!applied1.changed);
        assert_eq!(applied1.total_count, 2);
        assert_eq!(applied1.added_count, 0);
        assert!(applied1.spec.blocked_ids.contains(&"yt:rss00000002".to_string()));

        // Now feed adds track 3 -> changed == true, added_count == 1, local ban still enforced!
        let mut pack_v2 = pack_v1;
        pack_v2.tracks.push(mk_track(3, 210.0));
        let applied2 = apply_channel_pack_to_disk(
            pack_v2,
            "https://example.com/feed.json",
            true,
            Some(&applied1.spec),
            "\"etag-2\"".into(),
            None,
        )
        .unwrap();
        assert!(applied2.changed);
        assert_eq!(applied2.added_count, 1);
        assert_eq!(applied2.total_count, 3);
        assert_eq!(applied2.spec.last_etag, "\"etag-2\"");

        // Verify live_24_7 tune-in + sequential next advance on MusicVideoState
        let mut st = MusicVideoState::new_offline();
        st.cfg.channels.push(applied2.spec);
        st.reload_from_disk();
        let ch = st.channels[0].clone();
        let tune_in = st.take_next_target(&ch, None, None).unwrap();
        assert!(tune_in.is_live_clock);
        let cur_idx = ch.items().iter().position(|i| i.id == tune_in.item.id).unwrap();
        let next_t = st.take_next_target(&ch, Some(&tune_in.item.id), None).unwrap();
        assert_eq!(next_t.item.id, ch.items()[(cur_idx + 1) % ch.items().len()].id);
        assert_eq!(next_t.start_secs, 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_youtube_matching_deezer_artist_verification_and_era_bounds_reject_unrelated_tracks() {
        // 1. Random VEVO Coldplay video MUST be hard-rejected when searching for City Pop
        let coldplay_vevo = YtCandidate {
            id: "cp1".into(),
            title: "Coldplay - Viva La Vida (Official Video)".into(),
            channel: "ColdplayVEVO".into(),
            duration_secs: Some(242.0),
            thumbnail: "https://i.ytimg.com/vi/cp1/hqdefault.jpg".into(),
        };
        assert!(!youtube_matches_artist_and_title(&coldplay_vevo, "Mariya Takeuchi", "Plastic Love"));
        assert_eq!(
            score_youtube_candidate(&coldplay_vevo, "Mariya Takeuchi", "Plastic Love", 242.0),
            -1000
        );

        // Random trap video MUST be rejected when searching for Slowdive
        let trap_vevo = YtCandidate {
            id: "tr1".into(),
            title: "Post Malone - Rockstar ft. 21 Savage (Official Music Video)".into(),
            channel: "PostMaloneVEVO".into(),
            duration_secs: Some(238.0),
            thumbnail: "https://i.ytimg.com/vi/tr1/hqdefault.jpg".into(),
        };
        assert_eq!(
            score_youtube_candidate(&trap_vevo, "Slowdive", "Souvlaki Space Station", 238.0),
            -1000
        );

        // Genuine match with remaster parenthetical & "The" prefix passes cleanly
        let real_city_pop = YtCandidate {
            id: "mt1".into(),
            title: "Mariya Takeuchi - Plastic Love (Official Music Video)".into(),
            channel: "Warner Music Japan".into(),
            duration_secs: Some(309.0),
            thumbnail: "https://i.ytimg.com/vi/mt1/hqdefault.jpg".into(),
        };
        assert!(youtube_matches_artist_and_title(
            &real_city_pop,
            "Mariya Takeuchi",
            "Plastic Love (2019 Remaster)"
        ));
        assert!(score_youtube_candidate(&real_city_pop, "Mariya Takeuchi", "Plastic Love", 309.0) >= 80);

        // 2. Deezer artist name verification blocks ambiguous/mismatched hits
        assert!(deezer_artist_name_matches("T-SQUARE", "T Square"));
        assert!(deezer_artist_name_matches("Pixies", "The Pixies"));
        assert!(!deezer_artist_name_matches("Bread & ButterMasayoshi", "Bread"));
        assert!(!deezer_artist_name_matches("Knoll", "Lil Knoll"));
        assert!(!deezer_artist_name_matches("Post-Punk", "Post Malone"));

        // 3. Strict era & BPM bounds reject out-of-era tracks while allowing seed-graph reissues
        let mut muz_spec = MusicVideoChannelSpec::default();
        muz_spec.year_min = Some(1986);
        muz_spec.year_max = Some(1999);
        muz_spec.bpm_min = Some(95);
        muz_spec.bpm_max = Some(150);

        // 2024 trap album -> rejected even if from seed graph
        assert!(!candidate_passes_strict_bounds(
            Some(2024),
            Some(130),
            "Trap House",
            "Drip Too Hard",
            &muz_spec,
            true
        ));
        // Seed-graph 2003 remaster of a 1991 classic -> allowed!
        assert!(candidate_passes_strict_bounds(
            Some(2003),
            Some(129),
            "Loveless (Remastered)",
            "When You Sleep",
            &muz_spec,
            true
        ));
        // Non-seed-graph 2008 compilation -> still rejected!
        assert!(!candidate_passes_strict_bounds(
            Some(2008),
            Some(120),
            "Best Of Pop",
            "Viva La Vida",
            &muz_spec,
            false
        ));
        // Half-time BPM (70 * 2 = 140 inside 95..=150) allowed; way-out BPM (40 -> 80) rejected
        assert!(candidate_passes_strict_bounds(Some(1994), Some(70), "Souvlaki", "Alison", &muz_spec, true));
        assert!(!candidate_passes_strict_bounds(Some(1994), Some(40), "Slow", "Drone", &muz_spec, true));
    }

    #[test]
    fn youtube_playlist_merge_preserves_metadata_and_tracks_changes() {
        let existing = vec![
            MusicVideoTrack {
                artist: "Pearl Jam".into(),
                title: "Even Flow".into(),
                album: "Ten".into(),
                year: Some(1991),
                bpm: Some(105),
                duration_secs: 294.0,
                youtube_url: "https://www.youtube.com/watch?v=CxKWTolnS6I".into(),
                thumbnail_url: "https://i.ytimg.com/vi/CxKWTolnS6I/hqdefault.jpg".into(),
            },
            MusicVideoTrack {
                artist: "Soundgarden".into(),
                title: "Black Hole Sun".into(),
                album: "Superunknown".into(),
                year: Some(1994),
                bpm: Some(106),
                duration_secs: 318.0,
                youtube_url: "https://www.youtube.com/watch?v=3mbBbFH9fAg".into(),
                thumbnail_url: String::new(),
            },
        ];

        // 1. Unchanged playlist (even with sparse yt-dlp flat metadata) -> changed=false, metadata preserved
        let same_fetch = vec![
            MusicVideoTrack {
                artist: "Pearl Jam".into(),
                title: "Even Flow (Official Video)".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 294.0,
                youtube_url: "https://www.youtube.com/watch?v=CxKWTolnS6I".into(),
                thumbnail_url: String::new(),
            },
            MusicVideoTrack {
                artist: "Soundgarden".into(),
                title: "Black Hole Sun".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 318.0,
                youtube_url: "https://www.youtube.com/watch?v=3mbBbFH9fAg".into(),
                thumbnail_url: String::new(),
            },
        ];
        let (merged, changed, added, new_idx) = merge_youtube_playlist_tracks(same_fetch, &existing, &[]);
        assert!(!changed);
        assert_eq!(added, 0);
        assert!(new_idx.is_empty());
        assert_eq!(merged[0].album, "Ten");
        assert_eq!(merged[0].year, Some(1991));
        assert_eq!(merged[0].bpm, Some(105));
        assert_eq!(merged[0].title, "Even Flow");

        // 2. Addition + removal + duplicate + blocked track
        let updated_fetch = vec![
            MusicVideoTrack {
                artist: "Pearl Jam".into(),
                title: "Even Flow".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 294.0,
                youtube_url: "https://www.youtube.com/watch?v=CxKWTolnS6I".into(),
                thumbnail_url: String::new(),
            },
            // Duplicate of first track -> ignored
            MusicVideoTrack {
                artist: "Pearl Jam".into(),
                title: "Even Flow".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 294.0,
                youtube_url: "https://www.youtube.com/watch?v=CxKWTolnS6I".into(),
                thumbnail_url: String::new(),
            },
            // Blocked track -> filtered out
            MusicVideoTrack {
                artist: "Blocked".into(),
                title: "Nope".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 200.0,
                youtube_url: "https://www.youtube.com/watch?v=BLOCKED1234".into(),
                thumbnail_url: String::new(),
            },
            // Brand new track -> added and flagged for metadata enrichment
            MusicVideoTrack {
                artist: "Alice in Chains".into(),
                title: "Would?".into(),
                album: String::new(),
                year: None,
                bpm: None,
                duration_secs: 208.0,
                youtube_url: "https://www.youtube.com/watch?v=Nco_kh8xJDs".into(),
                thumbnail_url: String::new(),
            },
        ];
        let (merged2, changed2, added2, new_idx2) =
            merge_youtube_playlist_tracks(updated_fetch, &existing, &["yt:BLOCKED1234".to_string()]);
        assert!(changed2);
        assert_eq!(added2, 1);
        assert_eq!(new_idx2, vec![1]);
        assert_eq!(merged2.len(), 2);
        assert_eq!(merged2[0].album, "Ten");
        assert_eq!(merged2[1].title, "Would?");
    }
}
