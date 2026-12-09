//! SQL-esque Smart Channel Query Engine for ViCTR.
//!
//! Lets users define dynamic channels in `channels.json` (`kind: "smart"`) or Channel Manager
//! using concise SQL queries evaluated across all connected libraries (Jellyfin, Plex, Local
//! Folders, Music Videos, Custom Providers).
//!
//! ### Example Queries
//! ```sql
//! SELECT * FROM episodes
//! WHERE NOT played AND (added >= -7d OR aired >= -7d)
//! GROUP BY series PICK MIN(season, episode)
//! ORDER BY newest DESC
//! ```
//! ```sql
//! SELECT * FROM movies
//! WHERE genre CONTAINS 'sci-fi' AND year BETWEEN 1990 AND 1999
//! ORDER BY RANDOM()
//! LIMIT 25
//! ```

use crate::provider::{Channel, ChannelKind, MediaItem};
use std::collections::{HashMap, HashSet};

/// One-click starter Smart Channel templates shown in Channel Manager.
pub struct SmartTemplate {
    pub label: &'static str,
    pub name: &'static str,
    pub callsign: &'static str,
    pub live: bool,
    pub query: &'static str,
}

pub const SMART_TEMPLATES: &[SmartTemplate] = &[
    SmartTemplate {
        label: "New Episodes (7d)",
        name: "New Episodes",
        callsign: "NEW",
        live: false,
        query: "SELECT * FROM episodes\nWHERE NOT played AND (added >= -7d OR aired >= -7d)\nGROUP BY series PICK MIN(season, episode)\nORDER BY newest DESC",
    },
    SmartTemplate {
        label: "Continue Watching",
        name: "Up Next",
        callsign: "NEXT",
        live: false,
        query: "SELECT * FROM episodes\nWHERE in_progress OR next_up\nGROUP BY series PICK MIN(season, episode)\nORDER BY newest DESC",
    },
    SmartTemplate {
        label: "New Movies (30d)",
        name: "New Movies",
        callsign: "NEWMV",
        live: false,
        query: "SELECT * FROM movies\nWHERE NOT played AND added >= -30d\nORDER BY added DESC",
    },
    SmartTemplate {
        label: "90s Sci-Fi Night",
        name: "90s Sci-Fi",
        callsign: "SCIFI",
        live: true,
        query: "SELECT * FROM movies\nWHERE genre CONTAINS 'sci-fi' AND year BETWEEN 1990 AND 1999\nORDER BY RANDOM()",
    },
    SmartTemplate {
        label: "Short Unwatched (<30m)",
        name: "Quick Watch",
        callsign: "QUICK",
        live: false,
        query: "SELECT * FROM episodes\nWHERE NOT played AND NOT special AND runtime <= 30m\nGROUP BY series PICK MIN(season, episode)\nORDER BY RANDOM()\nLIMIT 25",
    },
];

// ------------------------------------------------------------------ Catalog

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Episode,
    Movie,
    Music,
    #[allow(dead_code)]
    Other,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Episode => "episode",
            Self::Movie => "movie",
            Self::Music => "music",
            Self::Other => "other",
        }
    }
}

/// Flattened, enriched row in the unified cross-provider media catalog.
#[derive(Clone, Debug)]
pub struct CatalogRow {
    pub item: MediaItem,
    pub kind: ItemKind,
    pub provider: String,
    pub series_id: String,
    pub series_name: String,
    pub channel_name: String,
    pub channel_art: String,
    pub genres: Vec<String>,
    pub is_favorite: bool,
    pub is_next_up: bool,
}

impl CatalogRow {
    fn newest_ts(&self) -> Option<i64> {
        match (self.item.added_at, self.item.aired_at) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn effective_year(&self) -> Option<i64> {
        if let Some(y) = self.item.year {
            return Some(y as i64);
        }
        self.item
            .aired_at
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .map(|dt| dt.format("%Y").to_string())
            .and_then(|s| s.parse::<i64>().ok())
    }

    fn group_key(&self, field: &str) -> String {
        match normalize_field(field) {
            "series" | "show" | "series_id" | "channel" => {
                if !self.series_id.is_empty() {
                    format!("{}:{}", self.provider, self.series_id)
                } else if !self.series_name.is_empty() {
                    format!("{}:{}", self.provider, self.series_name.to_ascii_lowercase())
                } else {
                    format!("{}:{}", self.provider, self.channel_name.to_ascii_lowercase())
                }
            }
            "provider" => self.provider.to_ascii_lowercase(),
            "genre" | "genres" => self
                .genres
                .first()
                .map(|g| g.to_ascii_lowercase())
                .unwrap_or_default(),
            "year" => self.effective_year().map(|y| y.to_string()).unwrap_or_default(),
            "season" => self
                .item
                .season
                .map(|s| s.to_string())
                .unwrap_or_default(),
            _ => self.item.id.clone(),
        }
    }
}

/// Builds a deduplicated, cross-provider media catalog from all loaded provider channels
/// plus Jellyfin/Plex recently-added episode feeds.
pub fn build_catalog(
    sources: &[Channel],
    extra_recent: &[(&str, &[(String, MediaItem)])],
) -> Vec<CatalogRow> {
    // Index series metadata (name, favorite, next_up_id, artwork, genres) by (provider, series_id)
    struct SeriesMeta {
        name: String,
        art: String,
        is_favorite: bool,
        next_up_id: Option<String>,
        genres: Vec<String>,
    }
    let mut series_meta: HashMap<(String, String), SeriesMeta> = HashMap::new();
    for ch in sources {
        if let ChannelKind::Series {
            series_id,
            is_favorite,
            episodes,
            next_up_episode_id,
            ..
        } = &ch.kind
        {
            let genres = episodes
                .iter()
                .find(|e| !e.genres.is_empty())
                .map(|e| e.genres.clone())
                .unwrap_or_default();
            series_meta.insert(
                (ch.provider_id.clone(), series_id.clone()),
                SeriesMeta {
                    name: ch.name.clone(),
                    art: ch.artwork_id.clone(),
                    is_favorite: *is_favorite,
                    next_up_id: next_up_episode_id.clone(),
                    genres,
                },
            );
        }
    }

    let mut rows: Vec<CatalogRow> = Vec::new();
    let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();

    let mut push_or_merge = |row: CatalogRow| {
        if row.item.stream_url.trim().is_empty() {
            return;
        }
        // Skip non-video game/web/capture items so video smart channels stay cleanly playable.
        if crate::web_channel::is_web_channel_url(&row.item.stream_url)
            || crate::retro::is_retro_url(&row.item.stream_url)
            || crate::capture::is_capture_url(&row.item.stream_url)
        {
            return;
        }
        let key = (row.provider.clone(), row.item.id.clone());
        if let Some(&idx) = index_by_key.get(&key) {
            let cur = &mut rows[idx];
            if cur.item.added_at.is_none() {
                cur.item.added_at = row.item.added_at;
            }
            if cur.item.aired_at.is_none() {
                cur.item.aired_at = row.item.aired_at;
            }
            if cur.item.year.is_none() {
                cur.item.year = row.item.year;
            }
            if cur.series_name.is_empty() && !row.series_name.is_empty() {
                cur.series_name = row.series_name;
            }
            if cur.channel_art.is_empty() && !row.channel_art.is_empty() {
                cur.channel_art = row.channel_art;
            }
            cur.is_favorite |= row.is_favorite;
            cur.is_next_up |= row.is_next_up;
            cur.item.played |= row.item.played;
            cur.item.resume_secs = cur.item.resume_secs.max(row.item.resume_secs);
            for g in row.genres {
                if !cur.genres.iter().any(|x| x.eq_ignore_ascii_case(&g)) {
                    cur.genres.push(g);
                }
            }
        } else {
            index_by_key.insert(key, rows.len());
            rows.push(row);
        }
    };

    // 1. Walk all loaded provider channels
    for ch in sources {
        if ch.provider_id == "guide" || ch.provider_id == "retro" {
            continue;
        }
        // Don't feed smart channels back into themselves
        if ch.provider_id == "channels" && ch.source_key.starts_with("smart:") {
            continue;
        }
        match &ch.kind {
            ChannelKind::Series {
                series_id,
                is_favorite,
                episodes,
                next_up_episode_id,
                ..
            } => {
                for ep in episodes {
                    let mut item = ep.clone();
                    if item.origin_provider.is_empty() {
                        item.origin_provider = ch.provider_id.clone();
                    }
                    if item.series_name.is_empty() {
                        item.series_name = ch.name.clone();
                    }
                    let genres = item.genres.clone();
                    push_or_merge(CatalogRow {
                        is_next_up: next_up_episode_id.as_deref() == Some(item.id.as_str()),
                        item,
                        kind: ItemKind::Episode,
                        provider: ch.provider_id.clone(),
                        series_id: series_id.clone(),
                        series_name: ch.name.clone(),
                        channel_name: ch.name.clone(),
                        channel_art: ch.artwork_id.clone(),
                        genres,
                        is_favorite: *is_favorite,
                    });
                }
            }
            ChannelKind::MovieGenre { genre, movies } => {
                for mov in movies {
                    let mut item = mov.clone();
                    if item.origin_provider.is_empty() {
                        item.origin_provider = ch.provider_id.clone();
                    }
                    let mut genres = item.genres.clone();
                    if !genre.trim().is_empty() && !genres.iter().any(|g| g.eq_ignore_ascii_case(genre.trim())) {
                        genres.push(genre.trim().to_string());
                    }
                    push_or_merge(CatalogRow {
                        item,
                        kind: ItemKind::Movie,
                        provider: ch.provider_id.clone(),
                        series_id: String::new(),
                        series_name: String::new(),
                        channel_name: ch.name.clone(),
                        channel_art: ch.artwork_id.clone(),
                        genres,
                        is_favorite: false,
                        is_next_up: false,
                    });
                }
            }
            ChannelKind::Block { is_favorite, items, .. } if ch.provider_id == "music_video" => {
                for it in items {
                    let mut item = it.clone();
                    if item.origin_provider.is_empty() {
                        item.origin_provider = "music_video".into();
                    }
                    let genres = item.genres.clone();
                    let artist = item.series_name.clone();
                    push_or_merge(CatalogRow {
                        item,
                        kind: ItemKind::Music,
                        provider: "music_video".into(),
                        series_id: ch.source_key.clone(),
                        series_name: if artist.is_empty() { ch.name.clone() } else { artist },
                        channel_name: ch.name.clone(),
                        channel_art: ch.artwork_id.clone(),
                        genres,
                        is_favorite: *is_favorite,
                        is_next_up: false,
                    });
                }
            }
            _ => {}
        }
    }

    // 2. Merge recently-added episodes from Jellyfin / Plex (covers lazy-loaded shows too!)
    for (prov, recent_list) in extra_recent {
        for (sid, ep) in *recent_list {
            let mut item = ep.clone();
            if item.origin_provider.is_empty() {
                item.origin_provider = (*prov).to_string();
            }
            let meta = series_meta.get(&((*prov).to_string(), sid.clone()));
            let series_name = if !item.series_name.is_empty() {
                item.series_name.clone()
            } else if let Some(m) = meta {
                m.name.clone()
            } else {
                String::new()
            };
            if item.series_name.is_empty() {
                item.series_name = series_name.clone();
            }
            let mut genres = item.genres.clone();
            if genres.is_empty() {
                if let Some(m) = meta {
                    genres = m.genres.clone();
                }
            }
            let channel_art = meta.map(|m| m.art.clone()).unwrap_or_default();
            let is_favorite = meta.map(|m| m.is_favorite).unwrap_or(false);
            let is_next_up = meta.is_some_and(|m| m.next_up_id.as_deref() == Some(item.id.as_str()));
            push_or_merge(CatalogRow {
                item,
                kind: ItemKind::Episode,
                provider: (*prov).to_string(),
                series_id: sid.clone(),
                series_name: series_name.clone(),
                channel_name: series_name,
                channel_art,
                genres,
                is_favorite,
                is_next_up,
            });
        }
    }

    rows
}

// ------------------------------------------------------------------ AST

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Episodes,
    Movies,
    Music,
    Videos,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortKey {
    pub field: String,
    pub dir: SortDir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderSpec {
    Keys(Vec<SortKey>),
    Random,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupSpec {
    pub field: String,
    pub pick_keys: Vec<SortKey>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Literal {
    Str(String),
    Num(f64),
    Bool(bool),
    /// Relative offset in seconds (e.g. `-7d` -> `-604800.0`, `30m` -> `1800.0`).
    DurationSecs { secs: f64, negative: bool },
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    Like,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    BoolField(String),
    Cmp { field: String, op: CmpOp, value: Literal },
    Between { field: String, low: Literal, high: Literal, negated: bool },
    In { field: String, values: Vec<Literal>, negated: bool },
    IsNull { field: String, negated: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartQuery {
    pub source: SourceKind,
    pub filter: Option<Expr>,
    pub group: Option<GroupSpec>,
    pub order: Option<OrderSpec>,
    pub limit: Option<usize>,
}

// ------------------------------------------------------------------ Lexer

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Dur { secs: f64, negative: bool },
    Star,
    Comma,
    LParen,
    RParen,
    Semicolon,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Tilde,
    Minus,
    Plus,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, String> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // SQL line comments `-- ...`
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        match b {
            b'*' => {
                out.push(Tok::Star);
                i += 1;
            }
            b',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b';' => {
                out.push(Tok::Semicolon);
                i += 1;
            }
            b'~' => {
                out.push(Tok::Tilde);
                i += 1;
            }
            b'+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            b'=' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 2;
                } else {
                    i += 1;
                }
                out.push(Tok::Eq);
            }
            b'!' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                out.push(Tok::Ne);
                i += 2;
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Le);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            b'\'' | b'"' => {
                let quote = b;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        s.push(bytes[i] as char);
                        i += 1;
                    } else if c == quote {
                        // SQL escaped quote `''`
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            s.push(quote as char);
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        let ch = input[i..].chars().next().unwrap();
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err("Unterminated string literal".into());
                }
                out.push(Tok::Str(s));
            }
            b'-' | b'0'..=b'9' => {
                let neg = b == b'-';
                if neg && (i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_digit()) {
                    out.push(Tok::Minus);
                    i += 1;
                    continue;
                }
                if neg {
                    i += 1;
                }
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let num_str = &input[start..i];
                let num: f64 = num_str
                    .parse()
                    .map_err(|_| format!("Invalid number '{num_str}'"))?;
                // Check for duration suffix: s, m, h, d, w, y (including compound like 1h30m)
                if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    let u_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let unit = &input[u_start..i];
                    let mult = duration_unit_secs(unit)
                        .ok_or_else(|| format!("Unknown duration unit '{unit}' (use s, m, h, d, w, y)"))?;
                    let mut total = num * mult;
                    // Support compound durations like `1h30m`
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        let s2 = i;
                        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                            i += 1;
                        }
                        let n2: f64 = input[s2..i]
                            .parse()
                            .map_err(|_| format!("Invalid duration number '{}'", &input[s2..i]))?;
                        let u2_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let u2 = &input[u2_start..i];
                        let m2 = duration_unit_secs(u2)
                            .ok_or_else(|| format!("Unknown duration unit '{u2}'"))?;
                        total += n2 * m2;
                    }
                    out.push(Tok::Dur {
                        secs: if neg { -total } else { total },
                        negative: neg,
                    });
                } else {
                    out.push(Tok::Num(if neg { -num } else { num }));
                }
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(input[start..i].to_string()));
            }
            _ => {
                let ch = input[i..].chars().next().unwrap_or('?');
                return Err(format!("Unexpected character '{ch}' at position {i}"));
            }
        }
    }
    Ok(out)
}

fn duration_unit_secs(unit: &str) -> Option<f64> {
    match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60.0),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600.0),
        "d" | "day" | "days" => Some(86400.0),
        "w" | "wk" | "wks" | "week" | "weeks" => Some(7.0 * 86400.0),
        "mo" | "month" | "months" => Some(30.0 * 86400.0),
        "y" | "yr" | "yrs" | "year" | "years" => Some(365.0 * 86400.0),
        _ => None,
    }
}

// ------------------------------------------------------------------ Parser

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn peek_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.peek_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, String> {
        match self.next() {
            Some(Tok::Ident(s)) => Ok(s),
            other => Err(format!("Expected {what}, got {other:?}")),
        }
    }

    fn parse_query(&mut self) -> Result<SmartQuery, String> {
        // Optional `SELECT *`
        if self.eat_kw("SELECT") {
            match self.peek() {
                Some(Tok::Star) => {
                    self.pos += 1;
                }
                Some(Tok::Ident(s)) if !s.eq_ignore_ascii_case("FROM") => {
                    // Accept `SELECT episodes` or simple projection list before FROM
                    while let Some(t) = self.peek() {
                        if matches!(t, Tok::Ident(w) if w.eq_ignore_ascii_case("FROM")) {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                _ => {}
            }
        }

        if !self.eat_kw("FROM") {
            return Err("Query must include `FROM episodes` (or `movies`, `music`, `videos`, `all`)".into());
        }
        let src_ident = self.expect_ident("source name (episodes, movies, music, videos, all)")?;
        let source = match src_ident.to_ascii_lowercase().as_str() {
            "episodes" | "episode" | "tv" | "shows" | "series" => SourceKind::Episodes,
            "movies" | "movie" | "film" | "films" => SourceKind::Movies,
            "music" | "music_videos" | "music_video" | "songs" => SourceKind::Music,
            "videos" | "video" => SourceKind::Videos,
            "all" | "library" | "media" | "items" => SourceKind::All,
            other => {
                return Err(format!(
                    "Unknown source '{other}' — use episodes, movies, music, videos, or all"
                ));
            }
        };

        let mut filter = None;
        let mut group = None;
        let mut order = None;
        let mut limit = None;

        while let Some(tok) = self.peek().cloned() {
            if matches!(tok, Tok::Semicolon) {
                self.pos += 1;
                continue;
            }
            if self.eat_kw("WHERE") {
                if filter.is_some() {
                    return Err("Duplicate WHERE clause".into());
                }
                filter = Some(self.parse_or()?);
            } else if self.eat_kw("GROUP") {
                if !self.eat_kw("BY") {
                    return Err("Expected BY after GROUP".into());
                }
                group = Some(self.parse_group_body()?);
            } else if self.eat_kw("ONE") {
                if !self.eat_kw("PER") {
                    return Err("Expected PER after ONE (e.g. `ONE PER series BY season ASC, episode ASC`)".into());
                }
                group = Some(self.parse_group_body()?);
            } else if self.eat_kw("DEDUP") {
                let _ = self.eat_kw("BY");
                group = Some(self.parse_group_body()?);
            } else if self.eat_kw("ORDER") {
                if !self.eat_kw("BY") {
                    return Err("Expected BY after ORDER".into());
                }
                order = Some(self.parse_order_body()?);
            } else if self.eat_kw("LIMIT") {
                match self.next() {
                    Some(Tok::Num(n)) if n >= 1.0 => limit = Some(n.round() as usize),
                    other => return Err(format!("Expected positive integer after LIMIT, got {other:?}")),
                }
            } else {
                return Err(format!("Unexpected token {tok:?} in query"));
            }
        }

        Ok(SmartQuery {
            source,
            filter,
            group,
            order,
            limit,
        })
    }

    fn parse_group_body(&mut self) -> Result<GroupSpec, String> {
        let field = self.expect_ident("group field (e.g. series)")?;
        validate_field(&field)?;
        let mut pick_keys = Vec::new();
        if self.eat_kw("PICK") {
            if self.eat_kw("MIN") {
                pick_keys = self.parse_func_sort_fields(SortDir::Asc)?;
            } else if self.eat_kw("MAX") {
                pick_keys = self.parse_func_sort_fields(SortDir::Desc)?;
            } else if self.eat_kw("FIRST") {
                let _ = self.eat_kw("BY");
                pick_keys = self.parse_sort_list(SortDir::Asc)?;
            } else if self.eat_kw("LAST") {
                let _ = self.eat_kw("BY");
                pick_keys = self.parse_sort_list(SortDir::Desc)?;
            } else {
                pick_keys = self.parse_sort_list(SortDir::Asc)?;
            }
        } else if self.eat_kw("BY") {
            pick_keys = self.parse_sort_list(SortDir::Asc)?;
        }
        if pick_keys.is_empty() {
            // Default pick for `GROUP BY series`: earliest episode (`season ASC, episode ASC`)
            pick_keys.push(SortKey { field: "season".into(), dir: SortDir::Asc });
            pick_keys.push(SortKey { field: "episode".into(), dir: SortDir::Asc });
        }
        Ok(GroupSpec { field, pick_keys })
    }

    fn parse_func_sort_fields(&mut self, dir: SortDir) -> Result<Vec<SortKey>, String> {
        if !matches!(self.next(), Some(Tok::LParen)) {
            return Err("Expected '(' after MIN/MAX".into());
        }
        let mut keys = Vec::new();
        loop {
            let f = self.expect_ident("field name inside MIN/MAX")?;
            validate_field(&f)?;
            keys.push(SortKey { field: f, dir });
            if matches!(self.peek(), Some(Tok::Comma)) {
                self.pos += 1;
            } else {
                break;
            }
        }
        if !matches!(self.next(), Some(Tok::RParen)) {
            return Err("Expected ')' after MIN/MAX fields".into());
        }
        Ok(keys)
    }

    fn parse_order_body(&mut self) -> Result<OrderSpec, String> {
        if self.eat_kw("RANDOM") || self.eat_kw("RAND") || self.eat_kw("SHUFFLE") {
            if matches!(self.peek(), Some(Tok::LParen)) {
                self.pos += 1;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    return Err("Expected ')' after RANDOM(".into());
                }
            }
            return Ok(OrderSpec::Random);
        }
        let keys = self.parse_sort_list(SortDir::Asc)?;
        if keys.is_empty() {
            return Err("ORDER BY requires at least one field or RANDOM()".into());
        }
        Ok(OrderSpec::Keys(keys))
    }

    fn parse_sort_list(&mut self, default_dir: SortDir) -> Result<Vec<SortKey>, String> {
        let mut keys = Vec::new();
        loop {
            let f = self.expect_ident("sort field")?;
            validate_field(&f)?;
            let dir = if self.eat_kw("ASC") {
                SortDir::Asc
            } else if self.eat_kw("DESC") {
                SortDir::Desc
            } else {
                default_dir
            };
            keys.push(SortKey { field: f, dir });
            if matches!(self.peek(), Some(Tok::Comma)) {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(keys)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        while self.eat_kw("OR") {
            let right = self.parse_and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_not()?;
        while self.eat_kw("AND") {
            let right = self.parse_not()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        if self.eat_kw("NOT") {
            let inner = self.parse_not()?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        if matches!(self.peek(), Some(Tok::LParen)) {
            self.pos += 1;
            let inner = self.parse_or()?;
            if !matches!(self.next(), Some(Tok::RParen)) {
                return Err("Expected closing ')'".into());
            }
            return Ok(inner);
        }
        let field = self.expect_ident("field name")?;
        validate_field(&field)?;

        // Check IS [NOT] NULL
        if self.eat_kw("IS") {
            let negated = self.eat_kw("NOT");
            if !self.eat_kw("NULL") {
                return Err("Expected NULL after IS".into());
            }
            return Ok(Expr::IsNull { field, negated });
        }

        // Check optional NOT before IN / BETWEEN / LIKE / CONTAINS
        let negated_op = if self.peek_kw("NOT") {
            self.pos += 1;
            true
        } else {
            false
        };

        if self.eat_kw("BETWEEN") {
            let low = self.parse_literal()?;
            if !self.eat_kw("AND") {
                return Err("Expected AND in BETWEEN expression".into());
            }
            let high = self.parse_literal()?;
            return Ok(Expr::Between {
                field,
                low,
                high,
                negated: negated_op,
            });
        }

        if self.eat_kw("IN") {
            if !matches!(self.next(), Some(Tok::LParen)) {
                return Err("Expected '(' after IN".into());
            }
            let mut values = Vec::new();
            loop {
                values.push(self.parse_literal()?);
                if matches!(self.peek(), Some(Tok::Comma)) {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if !matches!(self.next(), Some(Tok::RParen)) {
                return Err("Expected ')' after IN (...)".into());
            }
            return Ok(Expr::In {
                field,
                values,
                negated: negated_op,
            });
        }

        if self.eat_kw("CONTAINS") {
            let value = self.parse_literal()?;
            let cmp = Expr::Cmp {
                field,
                op: CmpOp::Contains,
                value,
            };
            return Ok(if negated_op { Expr::Not(Box::new(cmp)) } else { cmp });
        }

        if self.eat_kw("LIKE") || self.eat_kw("ILIKE") {
            let value = self.parse_literal()?;
            let cmp = Expr::Cmp {
                field,
                op: CmpOp::Like,
                value,
            };
            return Ok(if negated_op { Expr::Not(Box::new(cmp)) } else { cmp });
        }

        if negated_op {
            return Err(format!("Unexpected NOT after field '{field}' (use `NOT {field}` or `{field} != ...`)"));
        }

        let op = match self.peek() {
            Some(Tok::Eq) => Some(CmpOp::Eq),
            Some(Tok::Ne) => Some(CmpOp::Ne),
            Some(Tok::Lt) => Some(CmpOp::Lt),
            Some(Tok::Le) => Some(CmpOp::Le),
            Some(Tok::Gt) => Some(CmpOp::Gt),
            Some(Tok::Ge) => Some(CmpOp::Ge),
            Some(Tok::Tilde) => Some(CmpOp::Contains),
            _ => None,
        };
        if let Some(op) = op {
            self.pos += 1;
            let value = self.parse_literal()?;
            return Ok(Expr::Cmp { field, op, value });
        }

        // Bare boolean field (e.g. `WHERE played`, `WHERE NOT played`, `WHERE favorite`)
        Ok(Expr::BoolField(field))
    }

    fn parse_literal(&mut self) -> Result<Literal, String> {
        // Support `NOW() - 7d` or `NOW()`
        if self.eat_kw("NOW") {
            if matches!(self.peek(), Some(Tok::LParen)) {
                self.pos += 1;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    return Err("Expected ')' after NOW(".into());
                }
            }
            if matches!(self.peek(), Some(Tok::Minus)) {
                self.pos += 1;
                match self.next() {
                    Some(Tok::Dur { secs, .. }) => {
                        return Ok(Literal::DurationSecs {
                            secs: -secs.abs(),
                            negative: true,
                        });
                    }
                    other => return Err(format!("Expected duration like 7d after NOW() -, got {other:?}")),
                }
            }
            if matches!(self.peek(), Some(Tok::Plus)) {
                self.pos += 1;
                match self.next() {
                    Some(Tok::Dur { secs, .. }) => {
                        return Ok(Literal::DurationSecs {
                            secs: secs.abs(),
                            negative: false,
                        });
                    }
                    other => return Err(format!("Expected duration after NOW() +, got {other:?}")),
                }
            }
            return Ok(Literal::DurationSecs { secs: 0.0, negative: false });
        }

        match self.next() {
            Some(Tok::Str(s)) => Ok(Literal::Str(s)),
            Some(Tok::Num(n)) => Ok(Literal::Num(n)),
            Some(Tok::Dur { secs, negative }) => Ok(Literal::DurationSecs { secs, negative }),
            Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("true") => Ok(Literal::Bool(true)),
            Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("false") => Ok(Literal::Bool(false)),
            Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("null") => Ok(Literal::Null),
            other => Err(format!("Expected literal value, got {other:?}")),
        }
    }
}

pub fn parse_query(input: &str) -> Result<SmartQuery, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Query is empty".into());
    }
    let toks = tokenize(trimmed)?;
    let mut p = Parser { toks, pos: 0 };
    p.parse_query()
}

fn normalize_field(f: &str) -> &str {
    match f.trim() {
        s if s.eq_ignore_ascii_case("played") || s.eq_ignore_ascii_case("watched") => "played",
        s if s.eq_ignore_ascii_case("unwatched") => "unwatched",
        s if s.eq_ignore_ascii_case("in_progress") || s.eq_ignore_ascii_case("inprogress") || s.eq_ignore_ascii_case("resume") => "in_progress",
        s if s.eq_ignore_ascii_case("resume_secs") => "resume_secs",
        s if s.eq_ignore_ascii_case("favorite") || s.eq_ignore_ascii_case("fav") => "favorite",
        s if s.eq_ignore_ascii_case("next_up") || s.eq_ignore_ascii_case("nextup") => "next_up",
        s if s.eq_ignore_ascii_case("special") => "special",
        s if s.eq_ignore_ascii_case("added") || s.eq_ignore_ascii_case("added_at") || s.eq_ignore_ascii_case("created") => "added",
        s if s.eq_ignore_ascii_case("aired") || s.eq_ignore_ascii_case("aired_at") || s.eq_ignore_ascii_case("premiered") || s.eq_ignore_ascii_case("released") => "aired",
        s if s.eq_ignore_ascii_case("newest") || s.eq_ignore_ascii_case("recent") => "newest",
        s if s.eq_ignore_ascii_case("year") => "year",
        s if s.eq_ignore_ascii_case("season") => "season",
        s if s.eq_ignore_ascii_case("episode") => "episode",
        s if s.eq_ignore_ascii_case("runtime") || s.eq_ignore_ascii_case("duration") => "runtime",
        s if s.eq_ignore_ascii_case("runtime_mins") => "runtime_mins",
        s if s.eq_ignore_ascii_case("title") || s.eq_ignore_ascii_case("name") => "title",
        s if s.eq_ignore_ascii_case("overview") || s.eq_ignore_ascii_case("description") => "overview",
        s if s.eq_ignore_ascii_case("series") || s.eq_ignore_ascii_case("show") => "series",
        s if s.eq_ignore_ascii_case("series_id") => "series_id",
        s if s.eq_ignore_ascii_case("channel") => "channel",
        s if s.eq_ignore_ascii_case("genre") || s.eq_ignore_ascii_case("genres") => "genre",
        s if s.eq_ignore_ascii_case("provider") || s.eq_ignore_ascii_case("source") => "provider",
        s if s.eq_ignore_ascii_case("kind") || s.eq_ignore_ascii_case("type") => "kind",
        _ => "",
    }
}

fn validate_field(f: &str) -> Result<(), String> {
    if normalize_field(f).is_empty() {
        return Err(format!(
            "Unknown field '{f}'. Valid fields: played, unwatched, in_progress, favorite, next_up, special, added, aired, newest, year, season, episode, runtime, title, series, channel, genre, provider, kind, overview"
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ Evaluator

fn literal_as_timestamp(lit: &Literal, now_unix: i64) -> Option<i64> {
    match lit {
        Literal::DurationSecs { secs, .. } => {
            // Both `-7d` and `7d` (if user wrote `NOW() - 7d` or `-7d`) are signed seconds relative to now
            let delta = if *secs > 0.0 { -(*secs as i64) } else { *secs as i64 };
            Some(now_unix + delta)
        }
        Literal::Num(n) => Some(*n as i64),
        Literal::Str(s) => {
            let t = s.trim();
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(t) {
                return Some(dt.timestamp());
            }
            if t.len() >= 10 {
                if let Ok(d) = chrono::NaiveDate::parse_from_str(&t[..10], "%Y-%m-%d") {
                    return d.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc().timestamp());
                }
            }
            None
        }
        _ => None,
    }
}

fn literal_as_f64(lit: &Literal) -> Option<f64> {
    match lit {
        Literal::Num(n) => Some(*n),
        Literal::DurationSecs { secs, .. } => Some(secs.abs()),
        Literal::Str(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn literal_as_bool(lit: &Literal) -> Option<bool> {
    match lit {
        Literal::Bool(b) => Some(*b),
        Literal::Num(n) => Some(*n != 0.0),
        Literal::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn sql_like_match(haystack: &str, pattern: &str) -> bool {
    let h: Vec<char> = haystack.to_ascii_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    // If pattern has no SQL wildcards, treat like substring CONTAINS for ergonomics.
    if !p.contains(&'%') && !p.contains(&'_') {
        return haystack.to_ascii_lowercase().contains(&pattern.to_ascii_lowercase());
    }
    let (m, n) = (h.len(), p.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[0][0] = true;
    for j in 1..=n {
        if p[j - 1] == '%' {
            dp[0][j] = dp[0][j - 1];
        }
    }
    for i in 1..=m {
        for j in 1..=n {
            dp[i][j] = if p[j - 1] == '%' {
                dp[i][j - 1] || dp[i - 1][j]
            } else if p[j - 1] == '_' || p[j - 1] == h[i - 1] {
                dp[i - 1][j - 1]
            } else {
                false
            };
        }
    }
    dp[m][n]
}

fn cmp_f64(lhs: f64, op: CmpOp, rhs: f64) -> bool {
    match op {
        CmpOp::Eq => (lhs - rhs).abs() < 1e-6,
        CmpOp::Ne => (lhs - rhs).abs() >= 1e-6,
        CmpOp::Lt => lhs < rhs,
        CmpOp::Le => lhs <= rhs,
        CmpOp::Gt => lhs > rhs,
        CmpOp::Ge => lhs >= rhs,
        CmpOp::Contains | CmpOp::Like => (lhs - rhs).abs() < 1e-6,
    }
}

fn cmp_str(lhs: &str, op: CmpOp, rhs: &str) -> bool {
    let l = lhs.to_ascii_lowercase();
    let r = rhs.to_ascii_lowercase();
    match op {
        CmpOp::Eq => l == r,
        CmpOp::Ne => l != r,
        CmpOp::Lt => l < r,
        CmpOp::Le => l <= r,
        CmpOp::Gt => l > r,
        CmpOp::Ge => l >= r,
        CmpOp::Contains => l.contains(&r),
        CmpOp::Like => sql_like_match(&l, &r),
    }
}

fn eval_bool_field(row: &CatalogRow, field: &str) -> bool {
    match normalize_field(field) {
        "played" => row.item.played,
        "unwatched" => !row.item.played,
        "in_progress" => !row.item.played && row.item.resume_secs > 15.0,
        "favorite" => row.is_favorite,
        "next_up" => row.is_next_up,
        "special" => row.item.season == Some(0),
        "added" => row.item.added_at.is_some(),
        "aired" => row.item.aired_at.is_some(),
        "newest" => row.newest_ts().is_some(),
        "year" => row.effective_year().is_some(),
        "season" => row.item.season.is_some(),
        "episode" => row.item.episode.is_some(),
        "title" => !row.item.title.is_empty(),
        "series" => !row.series_name.is_empty(),
        "genre" => !row.genres.is_empty(),
        _ => false,
    }
}

fn eval_is_null(row: &CatalogRow, field: &str) -> bool {
    match normalize_field(field) {
        "added" => row.item.added_at.is_none(),
        "aired" => row.item.aired_at.is_none(),
        "newest" => row.newest_ts().is_none(),
        "year" => row.effective_year().is_none(),
        "season" => row.item.season.is_none(),
        "episode" => row.item.episode.is_none(),
        "series" => row.series_name.is_empty(),
        "genre" => row.genres.is_empty(),
        "overview" => row.item.overview.is_empty(),
        _ => false,
    }
}

fn eval_cmp(row: &CatalogRow, field: &str, op: CmpOp, value: &Literal, now_unix: i64) -> bool {
    match normalize_field(field) {
        // Boolean columns
        "played" | "unwatched" | "in_progress" | "favorite" | "next_up" | "special" => {
            let lhs = eval_bool_field(row, field);
            let Some(rhs) = literal_as_bool(value) else { return false };
            match op {
                CmpOp::Eq => lhs == rhs,
                CmpOp::Ne => lhs != rhs,
                _ => false,
            }
        }
        // Timestamp columns
        "added" | "aired" | "newest" => {
            let lhs = match normalize_field(field) {
                "added" => row.item.added_at,
                "aired" => row.item.aired_at,
                _ => row.newest_ts(),
            };
            let (Some(l), Some(r)) = (lhs, literal_as_timestamp(value, now_unix)) else {
                return false;
            };
            cmp_f64(l as f64, op, r as f64)
        }
        // Numeric columns
        "year" | "season" | "episode" | "runtime" | "runtime_mins" | "resume_secs" => {
            let lhs = match normalize_field(field) {
                "year" => row.effective_year().map(|v| v as f64),
                "season" => row.item.season.map(|v| v as f64),
                "episode" => row.item.episode.map(|v| v as f64),
                "runtime" => Some(row.item.runtime_secs),
                "runtime_mins" => Some(row.item.runtime_secs / 60.0),
                "resume_secs" => Some(row.item.resume_secs),
                _ => None,
            };
            let (Some(l), Some(r)) = (lhs, literal_as_f64(value)) else {
                return false;
            };
            cmp_f64(l, op, r)
        }
        // Multi-value genre column
        "genre" => {
            let rhs = match value {
                Literal::Str(s) => s.as_str(),
                _ => return false,
            };
            match op {
                CmpOp::Ne => row.genres.iter().all(|g| !g.eq_ignore_ascii_case(rhs)),
                _ => row.genres.iter().any(|g| cmp_str(g, op, rhs)),
            }
        }
        // String columns
        "title" | "overview" | "series" | "series_id" | "channel" | "provider" | "kind" => {
            let rhs = match value {
                Literal::Str(s) => s.as_str(),
                Literal::Num(n) => return cmp_str(&n.to_string(), op, ""),
                _ => return false,
            };
            let lhs = match normalize_field(field) {
                "title" => row.item.title.as_str(),
                "overview" => row.item.overview.as_str(),
                "series" => row.series_name.as_str(),
                "series_id" => row.series_id.as_str(),
                "channel" => row.channel_name.as_str(),
                "provider" => row.provider.as_str(),
                "kind" => row.kind.as_str(),
                _ => "",
            };
            cmp_str(lhs, op, rhs)
        }
        _ => false,
    }
}

fn eval_expr(row: &CatalogRow, expr: &Expr, now_unix: i64) -> bool {
    match expr {
        Expr::And(a, b) => eval_expr(row, a, now_unix) && eval_expr(row, b, now_unix),
        Expr::Or(a, b) => eval_expr(row, a, now_unix) || eval_expr(row, b, now_unix),
        Expr::Not(a) => !eval_expr(row, a, now_unix),
        Expr::BoolField(f) => eval_bool_field(row, f),
        Expr::Cmp { field, op, value } => eval_cmp(row, field, *op, value, now_unix),
        Expr::Between { field, low, high, negated } => {
            let inside =
                eval_cmp(row, field, CmpOp::Ge, low, now_unix) && eval_cmp(row, field, CmpOp::Le, high, now_unix);
            if *negated { !inside } else { inside }
        }
        Expr::In { field, values, negated } => {
            let hit = values.iter().any(|v| eval_cmp(row, field, CmpOp::Eq, v, now_unix));
            if *negated { !hit } else { hit }
        }
        Expr::IsNull { field, negated } => {
            let is_null = eval_is_null(row, field);
            if *negated { !is_null } else { is_null }
        }
    }
}

fn compare_rows_by_key(a: &CatalogRow, b: &CatalogRow, key: &SortKey) -> std::cmp::Ordering {
    let ord = match normalize_field(&key.field) {
        "season" => {
            // Put Season 0 specials & unnumbered after regular seasons for ASC ordering
            let sa = match a.item.season {
                Some(0) => u32::MAX - 1,
                Some(n) => n,
                None => u32::MAX,
            };
            let sb = match b.item.season {
                Some(0) => u32::MAX - 1,
                Some(n) => n,
                None => u32::MAX,
            };
            sa.cmp(&sb)
        }
        "episode" => {
            let ea = a.item.episode.unwrap_or(u32::MAX);
            let eb = b.item.episode.unwrap_or(u32::MAX);
            ea.cmp(&eb)
        }
        "added" => a.item.added_at.unwrap_or(i64::MIN).cmp(&b.item.added_at.unwrap_or(i64::MIN)),
        "aired" => a.item.aired_at.unwrap_or(i64::MIN).cmp(&b.item.aired_at.unwrap_or(i64::MIN)),
        "newest" => a.newest_ts().unwrap_or(i64::MIN).cmp(&b.newest_ts().unwrap_or(i64::MIN)),
        "year" => a.effective_year().unwrap_or(0).cmp(&b.effective_year().unwrap_or(0)),
        "runtime" | "runtime_mins" => a
            .item
            .runtime_secs
            .partial_cmp(&b.item.runtime_secs)
            .unwrap_or(std::cmp::Ordering::Equal),
        "resume_secs" => a
            .item
            .resume_secs
            .partial_cmp(&b.item.resume_secs)
            .unwrap_or(std::cmp::Ordering::Equal),
        "played" => a.item.played.cmp(&b.item.played),
        "unwatched" => (!a.item.played).cmp(&(!b.item.played)),
        "favorite" => a.is_favorite.cmp(&b.is_favorite),
        "next_up" => a.is_next_up.cmp(&b.is_next_up),
        "series" | "show" | "channel" => a
            .series_name
            .to_ascii_lowercase()
            .cmp(&b.series_name.to_ascii_lowercase()),
        "title" => a
            .item
            .title
            .to_ascii_lowercase()
            .cmp(&b.item.title.to_ascii_lowercase()),
        "provider" => a.provider.cmp(&b.provider),
        _ => std::cmp::Ordering::Equal,
    };
    match key.dir {
        SortDir::Asc => ord,
        SortDir::Desc => ord.reverse(),
    }
}

fn compare_rows_by_keys(a: &CatalogRow, b: &CatalogRow, keys: &[SortKey]) -> std::cmp::Ordering {
    for k in keys {
        let ord = compare_rows_by_key(a, b, k);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.item.id.cmp(&b.item.id)
}

fn deterministic_hash(seed: u64, s: &str) -> u64 {
    let mut h = seed ^ 0xcbf29ce484222325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h
}

/// Evaluates a parsed `SmartQuery` against `catalog` at `now_unix`, returning matching rows in final order.
pub fn evaluate_query(query: &SmartQuery, catalog: &[CatalogRow], now_unix: i64, shuffle_seed: u64) -> Vec<CatalogRow> {
    let mut rows: Vec<CatalogRow> = catalog
        .iter()
        .filter(|r| match query.source {
            SourceKind::Episodes => r.kind == ItemKind::Episode,
            SourceKind::Movies => r.kind == ItemKind::Movie,
            SourceKind::Music => r.kind == ItemKind::Music,
            SourceKind::Videos => matches!(r.kind, ItemKind::Episode | ItemKind::Movie | ItemKind::Other),
            SourceKind::All => true,
        })
        .filter(|r| query.filter.as_ref().is_none_or(|e| eval_expr(r, e, now_unix)))
        .cloned()
        .collect();

    // Optional GROUP BY / ONE PER deduplication
    if let Some(group) = &query.group {
        let mut by_group: HashMap<String, Vec<CatalogRow>> = HashMap::new();
        let mut group_order: Vec<String> = Vec::new();
        for r in rows {
            let k = r.group_key(&group.field);
            if !by_group.contains_key(&k) {
                group_order.push(k.clone());
            }
            by_group.entry(k).or_default().push(r);
        }
        let mut picked = Vec::with_capacity(group_order.len());
        for k in group_order {
            if let Some(mut bucket) = by_group.remove(&k) {
                bucket.sort_by(|a, b| compare_rows_by_keys(a, b, &group.pick_keys));
                if let Some(best) = bucket.into_iter().next() {
                    picked.push(best);
                }
            }
        }
        rows = picked;
    }

    // Optional ORDER BY
    match &query.order {
        Some(OrderSpec::Keys(keys)) => {
            rows.sort_by(|a, b| compare_rows_by_keys(a, b, keys));
        }
        Some(OrderSpec::Random) => {
            rows.sort_by_key(|r| deterministic_hash(shuffle_seed, &r.item.id));
        }
        None => {}
    }

    if let Some(lim) = query.limit {
        rows.truncate(lim);
    }

    rows
}

/// Converts evaluated `CatalogRow`s into display-ready `MediaItem`s (prefixing show name on
/// multi-show episode feeds so the 90s Cable Guide, OSD, and Episode Picker clearly show the show).
pub fn rows_to_media_items(rows: &[CatalogRow]) -> Vec<MediaItem> {
    let distinct_shows: HashSet<String> = rows
        .iter()
        .filter(|r| !r.series_name.is_empty())
        .map(|r| r.series_name.to_ascii_lowercase())
        .collect();
    let prefix_show = distinct_shows.len() > 1
        || rows.iter().any(|r| r.kind == ItemKind::Episode && !r.series_name.is_empty());

    rows.iter()
        .map(|r| {
            let mut item = r.item.clone();
            if item.origin_provider.is_empty() {
                item.origin_provider = r.provider.clone();
            }
            if item.artwork_id.is_empty() && !r.channel_art.is_empty() {
                item.artwork_id = r.channel_art.clone();
            }
            if prefix_show && r.kind == ItemKind::Episode && !r.series_name.is_empty() {
                let ep_label = item.short_label();
                if !ep_label
                    .to_ascii_lowercase()
                    .starts_with(&r.series_name.to_ascii_lowercase())
                {
                    item.title = format!("{} · {}", r.series_name, ep_label);
                    // Clear season/episode on the formatted display item so `short_label()` doesn't
                    // duplicate `S02E07` in front of `Show · S02E07 Title`.
                    item.season = None;
                    item.episode = None;
                }
            }
            item
        })
        .collect()
}

/// Parses and evaluates a raw query string in one call (used for both lineup building and live UI preview).
pub fn run_query(
    query_str: &str,
    catalog: &[CatalogRow],
    now_unix: i64,
    shuffle_seed: u64,
) -> Result<Vec<CatalogRow>, String> {
    let parsed = parse_query(query_str)?;
    Ok(evaluate_query(&parsed, catalog, now_unix, shuffle_seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ep(
        id: &str,
        series_id: &str,
        series_name: &str,
        season: u32,
        episode: u32,
        played: bool,
        added_at: Option<i64>,
        aired_at: Option<i64>,
        genres: &[&str],
    ) -> CatalogRow {
        CatalogRow {
            item: MediaItem {
                id: id.into(),
                title: format!("Ep {episode}"),
                season: Some(season),
                episode: Some(episode),
                runtime_secs: 1800.0,
                played,
                stream_url: format!("http://jf/{id}"),
                added_at,
                aired_at,
                series_name: series_name.into(),
                genres: genres.iter().map(|s| s.to_string()).collect(),
                origin_provider: "jellyfin".into(),
                ..Default::default()
            },
            kind: ItemKind::Episode,
            provider: "jellyfin".into(),
            series_id: series_id.into(),
            series_name: series_name.into(),
            channel_name: series_name.into(),
            channel_art: series_id.into(),
            genres: genres.iter().map(|s| s.to_string()).collect(),
            is_favorite: false,
            is_next_up: false,
        }
    }

    #[test]
    fn new_episodes_last_week_picks_earliest_unwatched_one_per_series() {
        let now = 1_765_200_000i64;
        let day = 86_400i64;
        let catalog = vec![
            // Show A: E04 watched 2d ago, E05 added 3d ago (unwatched), E06 added 1d ago (unwatched) -> should pick E05!
            mk_ep("a4", "sa", "Severance", 2, 4, true, Some(now - 2 * day), Some(now - 10 * day), &["Sci-Fi"]),
            mk_ep("a5", "sa", "Severance", 2, 5, false, Some(now - 3 * day), Some(now - 3 * day), &["Sci-Fi"]),
            mk_ep("a6", "sa", "Severance", 2, 6, false, Some(now - 1 * day), Some(now - 1 * day), &["Sci-Fi"]),
            // Show B: E01 aired 2d ago (added 20d ago somehow) -> matches aired >= -7d!
            mk_ep("b1", "sb", "The Bear", 3, 1, false, Some(now - 20 * day), Some(now - 2 * day), &["Drama"]),
            // Show C: added 10d ago, aired 12d ago -> too old, excluded!
            mk_ep("c1", "sc", "Old Show", 1, 1, false, Some(now - 10 * day), Some(now - 12 * day), &["Comedy"]),
            // Show D: Season 0 special added today + S01E01 added 4d ago -> should pick S01E01 (not Season 0 special)!
            mk_ep("d0", "sd", "Andor", 0, 1, false, Some(now - 1 * day), Some(now - 1 * day), &["Sci-Fi"]),
            mk_ep("d1", "sd", "Andor", 1, 1, false, Some(now - 4 * day), Some(now - 4 * day), &["Sci-Fi"]),
        ];

        let q = "SELECT * FROM episodes
                 WHERE NOT played AND (added >= -7d OR aired >= -7d)
                 GROUP BY series PICK MIN(season, episode)
                 ORDER BY newest DESC";
        let res = run_query(q, &catalog, now, 42).expect("query parses");
        let ids: Vec<&str> = res.iter().map(|r| r.item.id.as_str()).collect();
        // Ordered by newest DESC: b1 (2d ago), a5 (3d ago), d1 (4d ago)
        assert_eq!(ids, vec!["b1", "a5", "d1"]);

        // Equivalent `ONE PER` syntax produces identical results
        let q2 = "FROM episodes WHERE played = false AND (added >= NOW() - 7d OR aired >= NOW() - 7d)
                  ONE PER series BY season ASC, episode ASC ORDER BY newest DESC";
        let res2 = run_query(q2, &catalog, now, 42).expect("alt syntax parses");
        let ids2: Vec<&str> = res2.iter().map(|r| r.item.id.as_str()).collect();
        assert_eq!(ids2, ids);

        // Display items prefix show name without duplicating SxxExx
        let display = rows_to_media_items(&res);
        assert_eq!(display[0].short_label(), "The Bear · S03E01 Ep 1");
        assert_eq!(display[1].short_label(), "Severance · S02E05 Ep 5");
    }

    #[test]
    fn movie_year_genre_between_like_in_and_limit_work() {
        let now = 1_765_200_000i64;
        let mk_mov = |id: &str, title: &str, year: u16, genres: &[&str], runtime: f64| CatalogRow {
            item: MediaItem {
                id: id.into(),
                title: title.into(),
                runtime_secs: runtime,
                year: Some(year),
                stream_url: format!("http://jf/{id}"),
                genres: genres.iter().map(|s| s.to_string()).collect(),
                origin_provider: "jellyfin".into(),
                ..Default::default()
            },
            kind: ItemKind::Movie,
            provider: "jellyfin".into(),
            series_id: String::new(),
            series_name: String::new(),
            channel_name: "Movies".into(),
            channel_art: id.into(),
            genres: genres.iter().map(|s| s.to_string()).collect(),
            is_favorite: false,
            is_next_up: false,
        };
        let catalog = vec![
            mk_mov("m1", "The Matrix", 1999, &["Sci-Fi", "Action"], 8160.0),
            mk_mov("m2", "Total Recall", 1990, &["Sci-Fi"], 6780.0),
            mk_mov("m3", "Blade Runner", 1982, &["Sci-Fi"], 7020.0),
            mk_mov("m4", "Pulp Fiction", 1994, &["Crime"], 9240.0),
        ];

        let q = "SELECT * FROM movies
                 WHERE genre CONTAINS 'sci-fi' AND year BETWEEN 1990 AND 1999 AND runtime <= 2h30m
                 ORDER BY year DESC LIMIT 1";
        let res = run_query(q, &catalog, now, 1).expect("movie query parses");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].item.id, "m1");

        let q_like = "SELECT * FROM movies WHERE title LIKE '%matrix%' OR provider IN ('plex')";
        let res_like = run_query(q_like, &catalog, now, 1).expect("like query parses");
        assert_eq!(res_like.len(), 1);
        assert_eq!(res_like[0].item.id, "m1");
    }

    #[test]
    fn all_builtin_smart_templates_parse_cleanly() {
        for tmpl in SMART_TEMPLATES {
            parse_query(tmpl.query).unwrap_or_else(|e| panic!("Template '{}' failed: {e}", tmpl.label));
        }
    }
}
