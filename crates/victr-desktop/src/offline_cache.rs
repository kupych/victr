//! Offline Pre-Cache ("Download for Flight") for Jellyfin & Plex streams:
//! - Background sequential download queue with live byte/percent progress & instant cancel
//! - Atomic `.part` -> final file writes into `<config_dir>/victr/offline_cache/`
//! - Transparent local-file override when tuning any cached item (even while connected)
//! - Automatic virtual Offline Channels in the TV Guide when Jellyfin/Plex is unreachable (Airplane Mode)

use crate::provider::{Channel, ChannelKind, MediaItem, make_callsign};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedMediaEntry {
    pub item_id: String,
    pub provider_id: String,
    pub channel_name: String,
    pub title: String,
    #[serde(default)]
    pub season: Option<u32>,
    #[serde(default)]
    pub episode: Option<u32>,
    #[serde(default)]
    pub runtime_secs: f64,
    pub file_name: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub downloaded_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OfflineCacheIndex {
    #[serde(default)]
    pub auto_delete_watched: bool,
    #[serde(default)]
    pub entries: BTreeMap<String, CachedMediaEntry>,
}

#[derive(Clone, Debug)]
pub struct CacheJob {
    pub item_id: String,
    pub provider_id: String,
    pub channel_name: String,
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub runtime_secs: f64,
    pub download_url: String,
    pub quality: String,
    pub ext: String,
}

pub struct ActiveDownload {
    pub job: CacheJob,
    pub bytes: Arc<AtomicU64>,
    pub total: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
}

enum CacheEvent {
    Completed(CachedMediaEntry),
    Failed { title: String, err: String },
    Cancelled,
}

pub fn default_cache_dir() -> Option<PathBuf> {
    crate::settings::presets_dir().and_then(|d| d.parent().map(|p| p.join("offline_cache")))
}

fn sanitize_id(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if out.is_empty() {
        out = "item".into();
    }
    if out.len() > 80 {
        out.truncate(80);
    }
    out
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.2} GB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub struct OfflineCacheState {
    dir: Option<PathBuf>,
    pub index: OfflineCacheIndex,
    pub queue: VecDeque<CacheJob>,
    pub active: Option<ActiveDownload>,
    pub status: String,
    tx: Sender<CacheEvent>,
    rx: Receiver<CacheEvent>,
}

impl OfflineCacheState {
    pub fn new() -> Self {
        Self::with_dir(default_cache_dir())
    }

    pub fn with_dir(dir: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        let mut st = Self {
            dir,
            index: OfflineCacheIndex::default(),
            queue: VecDeque::new(),
            active: None,
            status: String::new(),
            tx,
            rx,
        };
        st.load_and_prune();
        st
    }

    fn index_path(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("index.json"))
    }

    fn load_and_prune(&mut self) {
        let Some(dir) = self.dir.clone() else { return };
        // Clean up any stale `.part` temp files from interrupted downloads
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("part") {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let Some(idx_path) = self.index_path() else { return };
        let Ok(text) = std::fs::read_to_string(&idx_path) else { return };
        let Ok(mut idx) = serde_json::from_str::<OfflineCacheIndex>(&text) else { return };
        let before = idx.entries.len();
        idx.entries.retain(|_, e| dir.join(&e.file_name).is_file());
        self.index = idx;
        if self.index.entries.len() != before {
            self.save_index();
        }
    }

    pub fn save_index(&self) {
        let Some(dir) = &self.dir else { return };
        let Some(idx_path) = self.index_path() else { return };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.index) {
            let tmp = dir.join("index.json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &idx_path);
            }
        }
    }

    /// Returns the local cached file path if `item_id` is fully downloaded and exists on disk.
    pub fn local_path_for(&self, item_id: &str) -> Option<PathBuf> {
        let dir = self.dir.as_ref()?;
        let ent = self.index.entries.get(item_id)?;
        let p = dir.join(&ent.file_name);
        p.is_file().then_some(p)
    }

    pub fn is_cached(&self, item_id: &str) -> bool {
        self.local_path_for(item_id).is_some()
    }

    pub fn is_queued_or_active(&self, item_id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.job.item_id == item_id)
            || self.queue.iter().any(|j| j.item_id == item_id)
    }

    pub fn total_bytes(&self) -> u64 {
        self.index.entries.values().map(|e| e.size_bytes).sum()
    }

    pub fn cached_count(&self) -> usize {
        self.index.entries.len()
    }

    /// Queues an item for offline download. Returns `true` if newly queued.
    pub fn enqueue(&mut self, job: CacheJob) -> bool {
        if job.item_id.trim().is_empty() || job.download_url.trim().is_empty() {
            return false;
        }
        if self.is_cached(&job.item_id) || self.is_queued_or_active(&job.item_id) {
            return false;
        }
        let title = job.title.clone();
        self.queue.push_back(job);
        if self.active.is_none() {
            self.start_next();
        } else {
            self.status = format!("Queued {} ({} pending)", title, self.queue.len());
        }
        true
    }

    /// Cancels the active download (if any) and clears all pending queued downloads.
    pub fn cancel_all(&mut self) {
        self.queue.clear();
        if let Some(a) = &self.active {
            a.cancel.store(true, Ordering::SeqCst);
        }
        self.status = "Cancelling offline downloads…".into();
    }

    /// Removes one cached item from disk and the index. Returns `true` if removed.
    pub fn remove(&mut self, item_id: &str) -> bool {
        if let Some(ent) = self.index.entries.remove(item_id) {
            if let Some(dir) = &self.dir {
                let _ = std::fs::remove_file(dir.join(&ent.file_name));
            }
            self.save_index();
            self.status = format!("Removed {} from offline cache.", ent.title);
            return true;
        }
        false
    }

    /// Removes every cached video from disk and clears the index.
    pub fn clear_all(&mut self) {
        self.cancel_all();
        if let Some(dir) = &self.dir {
            for ent in self.index.entries.values() {
                let _ = std::fs::remove_file(dir.join(&ent.file_name));
            }
        }
        self.index.entries.clear();
        self.save_index();
        self.status = "Cleared offline cache.".into();
    }

    /// Hook called when an item is marked watched; deletes its local file if `auto_delete_watched` is on.
    pub fn on_item_marked_watched(&mut self, item_id: &str) -> bool {
        if self.index.auto_delete_watched {
            self.remove(item_id)
        } else {
            false
        }
    }

    fn start_next(&mut self) {
        let Some(dir) = self.dir.clone() else {
            self.queue.clear();
            self.status = "Offline cache unavailable (no config directory).".into();
            return;
        };
        let Some(job) = self.queue.pop_front() else {
            return;
        };
        let bytes = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));

        let bytes_c = bytes.clone();
        let total_c = total.clone();
        let cancel_c = cancel.clone();
        let tx = self.tx.clone();
        let job_bg = job.clone();

        self.status = format!("Caching {}…", job.title);
        self.active = Some(ActiveDownload {
            job,
            bytes,
            total,
            cancel,
        });

        std::thread::Builder::new()
            .name("victr-offline-dl".into())
            .spawn(move || {
                download_worker(dir, job_bg, bytes_c, total_c, cancel_c, tx);
            })
            .ok();
    }

    /// Polls background download completion events. Returns `true` if cached entries changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                CacheEvent::Completed(ent) => {
                    let msg = format!("Cached {} ({})", ent.title, format_bytes(ent.size_bytes));
                    self.index.entries.insert(ent.item_id.clone(), ent);
                    self.save_index();
                    self.active = None;
                    self.status = msg;
                    changed = true;
                    self.start_next();
                }
                CacheEvent::Failed { title, err } => {
                    self.active = None;
                    self.status = format!("Cache failed ({title}): {err}");
                    self.start_next();
                }
                CacheEvent::Cancelled => {
                    self.active = None;
                    if self.queue.is_empty() {
                        self.status = "Offline download cancelled.".into();
                    } else {
                        self.start_next();
                    }
                }
            }
        }
        changed
    }

    /// Returns `(title, bytes_downloaded, total_bytes_opt, queued_after_this)` for the active download.
    pub fn active_progress(&self) -> Option<(&str, u64, Option<u64>, usize)> {
        let a = self.active.as_ref()?;
        let got = a.bytes.load(Ordering::Relaxed);
        let tot = a.total.load(Ordering::Relaxed);
        Some((&a.job.title, got, (tot > 0).then_some(tot), self.queue.len()))
    }

    /// Builds virtual Offline Channels for any cached items whose origin provider isn't currently
    /// connected (e.g. full Airplane Mode), grouped by show/channel name and sorted by S/E order.
    pub fn build_offline_channels(&self, online_providers: &[&str]) -> Vec<Channel> {
        let Some(dir) = &self.dir else { return Vec::new() };
        let mut grouped: BTreeMap<String, Vec<&CachedMediaEntry>> = BTreeMap::new();
        for ent in self.index.entries.values() {
            if online_providers.iter().any(|&p| p == ent.provider_id) {
                continue;
            }
            if !dir.join(&ent.file_name).is_file() {
                continue;
            }
            let ch_name = if ent.channel_name.trim().is_empty() {
                "Offline Cached".to_string()
            } else {
                ent.channel_name.clone()
            };
            grouped.entry(ch_name).or_default().push(ent);
        }
        let mut channels = Vec::new();
        for (ch_name, mut list) in grouped {
            list.sort_by(|a, b| {
                a.season
                    .unwrap_or(u32::MAX)
                    .cmp(&b.season.unwrap_or(u32::MAX))
                    .then_with(|| a.episode.unwrap_or(u32::MAX).cmp(&b.episode.unwrap_or(u32::MAX)))
                    .then_with(|| a.title.cmp(&b.title))
            });
            let episodes: Vec<MediaItem> = list
                .iter()
                .map(|e| MediaItem {
                    id: e.item_id.clone(),
                    title: e.title.clone(),
                    season: e.season,
                    episode: e.episode,
                    overview: format!("Cached offline ({})", format_bytes(e.size_bytes)),
                    runtime_secs: if e.runtime_secs > 10.0 { e.runtime_secs } else { 1800.0 },
                    played: false,
                    resume_secs: 0.0,
                    artwork_id: String::new(),
                    stream_url: dir.join(&e.file_name).to_string_lossy().into_owned(),
                    series_name: ch_name.clone(),
                    origin_provider: "offline".into(),
                    ..Default::default()
                })
                .collect();
            let slug = sanitize_id(&ch_name.to_ascii_lowercase());
            let first_id = episodes.first().map(|e| e.id.clone());
            channels.push(Channel {
                number: 0,
                provider_id: "offline".into(),
                source_key: format!("offline:{slug}"),
                callsign: make_callsign(&ch_name),
                name: format!("{ch_name} (Offline)"),
                artwork_id: String::new(),
                channel_type: "series".into(),
                profile_override: None,
                badge: None,
                kind: ChannelKind::Series {
                    series_id: format!("offline:{slug}"),
                    overview: format!("{} cached offline episode(s).", episodes.len()),
                    is_favorite: false,
                    is_continue: false,
                    episodes,
                    next_up_episode_id: first_id,
                    loaded_episodes: true,
                },
            });
        }
        channels
    }
}

fn download_worker(
    dir: PathBuf,
    job: CacheJob,
    bytes: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    tx: Sender<CacheEvent>,
) {
    if let Err(e) = std::fs::create_dir_all(&dir) {
        let _ = tx.send(CacheEvent::Failed {
            title: job.title,
            err: format!("Couldn't create cache folder: {e}"),
        });
        return;
    }

    let ext = if job.ext.trim().is_empty() { "mkv" } else { job.ext.trim() };
    let file_name = format!("{}.{}", sanitize_id(&job.item_id), ext);
    let final_path = dir.join(&file_name);
    let part_path = dir.join(format!("{file_name}.part"));

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(12))
        .timeout_read(std::time::Duration::from_secs(60))
        .build();

    let resp = match agent.get(&job.download_url).call() {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(CacheEvent::Failed {
                title: job.title,
                err: e.to_string(),
            });
            return;
        }
    };

    if let Some(cl) = resp.header("Content-Length").and_then(|s| s.trim().parse::<u64>().ok()) {
        total.store(cl, Ordering::Relaxed);
    }

    let mut reader = resp.into_reader();
    let mut file = match std::fs::File::create(&part_path) {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(CacheEvent::Failed {
                title: job.title,
                err: format!("Couldn't create temp file: {e}"),
            });
            return;
        }
    };

    let mut buf = vec![0u8; 64 * 1024];
    let mut written: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            let _ = tx.send(CacheEvent::Cancelled);
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = std::fs::remove_file(&part_path);
                    let _ = tx.send(CacheEvent::Failed {
                        title: job.title,
                        err: format!("Disk write failed: {e}"),
                    });
                    return;
                }
                written += n as u64;
                bytes.store(written, Ordering::Relaxed);
            }
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&part_path);
                let _ = tx.send(CacheEvent::Failed {
                    title: job.title,
                    err: format!("Download interrupted: {e}"),
                });
                return;
            }
        }
    }

    if let Err(e) = file.flush() {
        drop(file);
        let _ = std::fs::remove_file(&part_path);
        let _ = tx.send(CacheEvent::Failed {
            title: job.title,
            err: format!("Flush failed: {e}"),
        });
        return;
    }
    drop(file);

    if written < 4096 {
        let _ = std::fs::remove_file(&part_path);
        let _ = tx.send(CacheEvent::Failed {
            title: job.title,
            err: format!("Downloaded file too small ({written} bytes) — check server URL/API key"),
        });
        return;
    }

    if let Err(e) = std::fs::rename(&part_path, &final_path) {
        let _ = std::fs::remove_file(&part_path);
        let _ = tx.send(CacheEvent::Failed {
            title: job.title,
            err: format!("Couldn't finalize file: {e}"),
        });
        return;
    }

    let entry = CachedMediaEntry {
        item_id: job.item_id,
        provider_id: job.provider_id,
        channel_name: job.channel_name,
        title: job.title,
        season: job.season,
        episode: job.episode,
        runtime_secs: job.runtime_secs,
        file_name,
        size_bytes: written,
        quality: job.quality,
        downloaded_at: chrono::Utc::now().timestamp(),
    };
    let _ = tx.send(CacheEvent::Completed(entry));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn downloads_caches_overrides_offline_channels_and_auto_deletes() {
        let tmp = std::env::temp_dir().join(format!("victr_offline_cache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Seed a stale `.part` file to verify startup cleanup
        std::fs::write(tmp.join("stale.mkv.part"), b"partial").unwrap();

        let payload = vec![0x42u8; 16 * 1024];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = payload.clone();
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 512];
                let _ = stream.read(&mut req_buf);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let mut cache = OfflineCacheState::with_dir(Some(tmp.clone()));
        assert!(!tmp.join("stale.mkv.part").exists(), "stale .part should be pruned on startup");

        let queued = cache.enqueue(CacheJob {
            item_id: "ep_s03e20".into(),
            provider_id: "jellyfin".into(),
            channel_name: "The Simpsons".into(),
            title: "Colonel Homer".into(),
            season: Some(3),
            episode: Some(20),
            runtime_secs: 1380.0,
            download_url: format!("http://{addr}/Videos/ep_s03e20/stream.mkv"),
            quality: "480p_800k".into(),
            ext: "mkv".into(),
        });
        assert!(queued);
        // Duplicate enqueue while active is ignored
        assert!(!cache.enqueue(CacheJob {
            item_id: "ep_s03e20".into(),
            provider_id: "jellyfin".into(),
            channel_name: "The Simpsons".into(),
            title: "Colonel Homer".into(),
            season: Some(3),
            episode: Some(20),
            runtime_secs: 1380.0,
            download_url: format!("http://{addr}/Videos/ep_s03e20/stream.mkv"),
            quality: "480p_800k".into(),
            ext: "mkv".into(),
        }));

        let t0 = std::time::Instant::now();
        while !cache.is_cached("ep_s03e20") && t0.elapsed() < std::time::Duration::from_secs(5) {
            cache.poll();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let _ = srv.join();

        let local = cache.local_path_for("ep_s03e20").expect("episode should be cached");
        assert_eq!(std::fs::read(&local).unwrap().len(), payload.len());
        assert_eq!(cache.total_bytes(), payload.len() as u64);

        // Persists across reload
        let mut reloaded = OfflineCacheState::with_dir(Some(tmp.clone()));
        assert!(reloaded.is_cached("ep_s03e20"));

        // Hidden as duplicate when jellyfin is online; exposed as Offline channel when offline!
        assert!(reloaded.build_offline_channels(&["jellyfin"]).is_empty());
        let offline_chs = reloaded.build_offline_channels(&[]);
        assert_eq!(offline_chs.len(), 1);
        assert_eq!(offline_chs[0].name, "The Simpsons (Offline)");
        assert_eq!(offline_chs[0].items().len(), 1);
        assert_eq!(offline_chs[0].items()[0].stream_url, local.to_string_lossy());

        // Auto-delete after watched
        reloaded.index.auto_delete_watched = true;
        assert!(reloaded.on_item_marked_watched("ep_s03e20"));
        assert!(!reloaded.is_cached("ep_s03e20"));
        assert!(!local.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
