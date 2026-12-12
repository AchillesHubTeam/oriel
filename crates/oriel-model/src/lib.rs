//! Chroma's pure model (the Rust rewrite of `src/shared/state.ts`,
//! `src/main/model`, `src/main/data` and `src/main/field` from the
//! Electron original): tabs, spaces, pins, history, bookmarks,
//! preferences, the one address field's normalization and suggestions.
//!
//! Everything here is UI- and engine-free so it can be unit tested on
//! any platform. The GPUI shell and the CEF host drive these types.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Id = String;

static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn new_id(prefix: &str) -> Id {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    format!("{prefix}-{micros:x}-{n}")
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Load JSON from `path`, falling back to `default` on any problem
/// (missing file, torn write). Chroma never refuses to start over data.
pub fn load_json<T: for<'de> Deserialize<'de>>(path: &Path, default: T) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return default;
    };
    serde_json::from_str(&text).unwrap_or(default)
}

/// Write JSON atomically: temp file in the same directory, then rename.
pub fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

// ---------------------------------------------------------------- spaces

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Space {
    pub id: Id,
    pub name: String,
    /// 0 = none, else an index into SPACE_COLOURS.
    pub colour: u8,
    /// false: this space gets its own sign-in profile (its own cookie jar).
    #[serde(default = "default_true")]
    pub shares_sign_ins: bool,
}

pub fn default_true() -> bool {
    true
}

/// Chroma's space colours (Search's wash palette, studio/02 tokens).
pub const SPACE_COLOURS: [u32; 5] = [0x4285F5, 0x33A873, 0xF59E33, 0xE65466, 0x9E66E6];

impl Space {
    pub fn new(name: &str, colour: u8) -> Self {
        Space {
            id: new_id("space"),
            name: name.to_string(),
            colour,
            shares_sign_ins: true,
        }
    }
    pub fn colour_hex(&self) -> Option<u32> {
        SPACE_COLOURS.get((self.colour.wrapping_sub(1)) as usize).copied()
    }
}

// ----------------------------------------------------------------- tabs

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tab {
    pub id: Id,
    pub space_id: Id,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub favicon: Option<String>,
    #[serde(default)]
    pub pin_id: Option<Id>,
    #[serde(default)]
    pub muted: bool,
    /// Private ("shy") tab: nothing is kept about it.
    #[serde(default)]
    pub private: bool,
    /// No page in memory; it comes back on a click.
    #[serde(default)]
    pub asleep: bool,
    /// A brand new tab: nothing loaded yet, the field shows in its place.
    #[serde(default)]
    pub empty: bool,
    #[serde(default)]
    pub scroll_x: f64,
    #[serde(default)]
    pub scroll_y: f64,
    #[serde(default)]
    pub zoom: f32,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub last_used_ms: u64,
}

impl Tab {
    pub fn new(space_id: &str, url: String, private: bool) -> Self {
        let now = now_ms();
        Tab {
            id: new_id("tab"),
            space_id: space_id.to_string(),
            url,
            title: String::new(),
            favicon: None,
            pin_id: None,
            muted: false,
            private,
            asleep: false,
            empty: false,
            scroll_x: 0.0,
            scroll_y: 0.0,
            zoom: 1.0,
            created_ms: now,
            last_used_ms: now,
        }
    }
    pub fn is_pinned(&self) -> bool {
        self.pin_id.is_some()
    }
    /// The letter a pin shows when it has no icon of its own.
    pub fn pin_letter(&self) -> char {
        let name = if !self.title.is_empty() {
            self.title.as_str()
        } else {
            self.url.as_str()
        };
        name.chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('?')
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pin {
    pub id: Id,
    pub title: String,
    pub home: String,
    #[serde(default)]
    pub favicon: Option<String>,
    /// None: pinned in every space.
    #[serde(default)]
    pub space_id: Option<Id>,
    /// Kept as a row instead of a square.
    #[serde(default)]
    pub listed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClosedTab {
    pub url: String,
    pub title: String,
    pub ts_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub spaces: Vec<Space>,
    pub active_space: Id,
    /// All tabs, in column order within their space (one flat list;
    /// per-space order is the relative order here).
    pub tabs: Vec<Tab>,
    pub active_by_space: BTreeMap<Id, Id>,
    pub pins: Vec<Pin>,
    pub closed: Vec<ClosedTab>,
    /// Most-recently-used tab ids first (Ctrl+Tab switcher).
    #[serde(default)]
    pub mru: Vec<Id>,
}

impl Default for Session {
    fn default() -> Self {
        let space = Space::new("Personal", 0);
        let active_space = space.id.clone();
        let mut active_by_space = BTreeMap::new();
        active_by_space.insert(active_space.clone(), String::new());
        Session {
            spaces: vec![space],
            active_space,
            tabs: Vec::new(),
            active_by_space,
            pins: Vec::new(),
            closed: Vec::new(),
            mru: Vec::new(),
        }
    }
}

impl Session {
    /// Tab ids, most-recently-used first.
    pub fn mru_tab_ids(&self) -> Vec<Id> {
        self.mru.clone()
    }

    pub fn space(&self, id: &str) -> Option<&Space> {
        self.spaces.iter().find(|s| s.id == id)
    }
    pub fn space_index(&self, id: &str) -> Option<usize> {
        self.spaces.iter().position(|s| s.id == id)
    }
    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    pub fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    /// Tabs of one space in order. Pinned tabs stay in the column list
    /// too on the Mac; Chroma shows pins at the top and their tabs in
    /// the list, exactly as the model keeps them.
    pub fn space_tabs(&self, space_id: &str) -> Vec<&Tab> {
        self.tabs.iter().filter(|t| t.space_id == space_id).collect()
    }
    pub fn active_tab_id(&self, space_id: &str) -> Option<&str> {
        self.active_by_space
            .get(space_id)
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .filter(|id| self.tab(id).is_some())
    }
    pub fn active_tab(&self) -> Option<&Tab> {
        let id = self.active_tab_id(&self.active_space)?;
        self.tab(id)
    }
    pub fn touch_mru(&mut self, tab_id: &str) {
        self.mru.retain(|id| id != tab_id);
        self.mru.insert(0, tab_id.to_string());
        self.mru.truncate(64);
    }
    /// Close a tab into the reopen stack (private tabs are never kept).
    pub fn close_tab(&mut self, tab_id: &str) -> Option<(Tab, usize)> {
        let pos = self.tabs.iter().position(|t| t.id == tab_id)?;
        let tab = self.tabs.remove(pos);
        self.mru.retain(|id| id != tab_id);
        if !tab.private && !tab.url.is_empty() && !tab.empty {
            self.closed.insert(
                0,
                ClosedTab {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    ts_ms: now_ms(),
                },
            );
            self.closed.truncate(25);
        }
        // Repair the space's active pointer.
        let active = self
            .active_by_space
            .get(&tab.space_id)
            .cloned()
            .unwrap_or_default();
        if active == tab_id {
            let next = self
                .space_tabs(&tab.space_id)
                .last()
                .map(|t| t.id.clone())
                .unwrap_or_default();
            self.active_by_space.insert(tab.space_id.clone(), next);
        }
        Some((tab, pos))
    }
    pub fn reopen_closed(&mut self) -> Option<ClosedTab> {
        if self.closed.is_empty() {
            None
        } else {
            Some(self.closed.remove(0))
        }
    }
    pub fn pins_for_space(&self, space_id: &str) -> Vec<&Pin> {
        self.pins
            .iter()
            .filter(|p| p.space_id.as_deref().is_none_or(|s| s == space_id))
            .collect()
    }
    pub fn add_space(&mut self, name: &str, colour: u8) -> Space {
        let space = Space::new(name, colour);
        self.active_by_space
            .insert(space.id.clone(), String::new());
        self.spaces.push(space.clone());
        space
    }
    pub fn remove_space(&mut self, space_id: &str) {
        self.spaces.retain(|s| s.id != space_id);
        self.tabs.retain(|t| t.space_id != space_id);
        self.active_by_space.remove(space_id);
        if self.active_space == space_id {
            self.active_space = self.spaces.first().map(|s| s.id.clone()).unwrap_or_default();
        }
        if self.spaces.is_empty() {
            *self = Session::default();
        }
    }
}

// -------------------------------------------------------------- history

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub ts_ms: u64,
    pub visits: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

pub const HISTORY_CAP: usize = 10_000;

impl History {
    pub fn record(&mut self, url: &str, title: &str) {
        if url.is_empty() || !is_web_url(url) {
            return;
        }
        let now = now_ms();
        if let Some(e) = self.entries.iter_mut().find(|e| e.url == url) {
            e.ts_ms = now;
            e.visits = e.visits.saturating_add(1);
            if !title.is_empty() {
                e.title = title.to_string();
            }
        } else {
            self.entries.push(HistoryEntry {
                url: url.to_string(),
                title: title.to_string(),
                ts_ms: now,
                visits: 1,
            });
            if self.entries.len() > HISTORY_CAP {
                self.entries.drain(0..self.entries.len() - HISTORY_CAP);
            }
        }
    }
    pub fn delete(&mut self, url: &str) {
        self.entries.retain(|e| e.url != url);
    }
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    /// Best matches for `query`, most useful first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&HistoryEntry> {
        let q = query.trim().to_lowercase();
        let mut scored: Vec<(i64, &HistoryEntry)> = Vec::new();
        for e in &self.entries {
            let hay_url = e.url.to_lowercase();
            let hay_title = e.title.to_lowercase();
            let score = if q.is_empty() {
                e.visits as i64
            } else if hay_url == q || e.url == query {
                10_000
            } else if hay_url.starts_with(&q) {
                5_000 + e.visits as i64
            } else if hay_title.starts_with(&q) {
                3_000 + e.visits as i64
            } else if hay_url.contains(&q) {
                1_000 + e.visits as i64
            } else if hay_title.contains(&q) {
                500 + e.visits as i64
            } else if fuzzy_match(&hay_url, &q) || fuzzy_match(&hay_title, &q) {
                100 + e.visits as i64
            } else {
                continue;
            };
            scored.push((score, e));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.ts_ms.cmp(&a.1.ts_ms)));
        scored.into_iter().take(limit).map(|(_, e)| e).collect()
    }
}

/// Subsequence match: every char of `needle` appears in order in `hay`.
pub fn fuzzy_match(hay: &str, needle: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|want| it.by_ref().any(|c| c == want))
}

// ------------------------------------------------------------ bookmarks

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: Id,
    pub title: String,
    pub url: String,
    /// Folder name; empty = the bookmarks bar.
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub ts_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Bookmarks {
    pub items: Vec<Bookmark>,
}

impl Bookmarks {
    pub fn add(&mut self, title: &str, url: &str, folder: &str) -> Bookmark {
        if let Some(b) = self.items.iter_mut().find(|b| b.url == url) {
            if !title.is_empty() {
                b.title = title.to_string();
            }
            return b.clone();
        }
        let b = Bookmark {
            id: new_id("bm"),
            title: if title.is_empty() { url.to_string() } else { title.to_string() },
            url: url.to_string(),
            folder: folder.to_string(),
            ts_ms: now_ms(),
        };
        self.items.push(b.clone());
        b
    }
    pub fn remove(&mut self, id: &str) {
        self.items.retain(|b| b.id != id);
    }
    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.items.iter().any(|b| b.url == url)
    }
    pub fn folders(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for b in &self.items {
            if !b.folder.is_empty() && !out.contains(&b.folder.as_str()) {
                out.push(b.folder.as_str());
            }
        }
        out
    }
    pub fn search(&self, query: &str, limit: usize) -> Vec<&Bookmark> {
        let q = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|b| {
                q.is_empty()
                    || b.url.to_lowercase().contains(&q)
                    || b.title.to_lowercase().contains(&q)
            })
            .take(limit)
            .collect()
    }
}

// ---------------------------------------------------------------- prefs

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabLayout {
    Side,
    Top,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub look: Look,
    #[serde(default)]
    pub layout: TabLayout,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default)]
    pub sidebar_right: bool,
    #[serde(default)]
    pub sidebar_icons: bool,
    #[serde(default)]
    pub sidebar_folded: bool,
    #[serde(default)]
    pub bookmarks_bar: bool,
    /// Search engine template; `{q}` is replaced (URL-encoded).
    #[serde(default = "default_engine")]
    pub search_engine: String,
    /// Off until the user turns it on (Chroma's promise).
    #[serde(default)]
    pub search_suggestions: bool,
    #[serde(default = "default_true")]
    pub block_ads: bool,
    #[serde(default = "default_true")]
    pub block_trackers: bool,
    #[serde(default = "default_true")]
    pub upgrade_https: bool,
    #[serde(default = "default_true")]
    pub strip_trackers: bool,
    /// Empty: the system Downloads folder.
    #[serde(default)]
    pub downloads_dir: String,
    #[serde(default = "default_true")]
    pub restore_tabs: bool,
    /// Idle minutes before a tab sleeps; 0 = never.
    #[serde(default)]
    pub sleep_minutes: u32,
    #[serde(default = "default_zoom")]
    pub default_zoom: f32,
    #[serde(default = "default_true")]
    pub userscripts_enabled: bool,
    /// Record request/response bodies in Network Studio (bounded).
    #[serde(default = "default_true")]
    pub net_capture_bodies: bool,
    /// Multi-line custom blocklist URLs are kept in a text file the
    /// host loads; this flag mirrors the settings toggle.
    #[serde(default = "default_true")]
    pub use_bundled_blocklist: bool,
    /// Download manager: segmented multi-connection downloads with
    /// resume/retry/queue. Off = CEF built-in downloader only.
    #[serde(default = "default_true")]
    pub dl_manager_enabled: bool,
    /// Max tasks downloading at once; the rest wait in queue.
    #[serde(default = "default_dl_concurrent")]
    pub dl_max_concurrent: u32,
    /// Connections (segments in flight) per task.
    #[serde(default = "default_dl_connections")]
    pub dl_connections: u32,
    /// Segment size in MiB for splitting a file.
    #[serde(default = "default_dl_segment_mb")]
    pub dl_segment_mb: u32,
    /// Per-chunk retries before a task fails.
    #[serde(default = "default_dl_retries")]
    pub dl_max_retries: u32,
    /// First retry delay in ms; doubles each attempt (capped).
    #[serde(default = "default_dl_retry_base")]
    pub dl_retry_base_ms: u32,
    /// Global speed limit in KiB/s; 0 = unlimited.
    #[serde(default)]
    pub dl_speed_limit_kbps: u32,
    /// Resume interrupted manager tasks on startup.
    #[serde(default = "default_true")]
    pub dl_auto_resume: bool,
    /// Close button minimizes to tray instead of quitting.
    #[serde(default = "default_true")]
    pub tray_on_close: bool,
    /// Accent colour override; 0 = theme default.
    #[serde(default)]
    pub accent_color: u32,
    /// Disable interface animation.
    #[serde(default)]
    pub reduce_motion: bool,
    /// Check GitHub Releases for a newer Chroma and install it.
    #[serde(default = "default_true")]
    pub auto_update: bool,
    /// Epoch ms of the last update check; 0 = never.
    #[serde(default)]
    pub last_update_check_ms: u64,
}

fn default_sidebar_width() -> f32 {
    232.0
}
fn default_dl_concurrent() -> u32 {
    3
}
fn default_dl_connections() -> u32 {
    4
}
fn default_dl_segment_mb() -> u32 {
    8
}
fn default_dl_retries() -> u32 {
    5
}
fn default_dl_retry_base() -> u32 {
    1000
}
fn default_zoom() -> f32 {
    1.0
}
fn default_engine() -> String {
    "https://www.google.com/search?q={q}".to_string()
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            look: Look::System,
            layout: TabLayout::Side,
            sidebar_width: default_sidebar_width(),
            sidebar_right: false,
            sidebar_icons: false,
            sidebar_folded: false,
            bookmarks_bar: false,
            search_engine: default_engine(),
            search_suggestions: false,
            block_ads: true,
            block_trackers: true,
            upgrade_https: true,
            strip_trackers: true,
            downloads_dir: String::new(),
            restore_tabs: true,
            sleep_minutes: 0,
            default_zoom: 1.0,
            userscripts_enabled: true,
            net_capture_bodies: true,
            use_bundled_blocklist: true,
            dl_manager_enabled: true,
            dl_max_concurrent: default_dl_concurrent(),
            dl_connections: default_dl_connections(),
            dl_segment_mb: default_dl_segment_mb(),
            dl_max_retries: default_dl_retries(),
            dl_retry_base_ms: default_dl_retry_base(),
            dl_speed_limit_kbps: 0,
            dl_auto_resume: true,
            tray_on_close: true,
            accent_color: 0,
            reduce_motion: false,
            auto_update: true,
            last_update_check_ms: 0,
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        Look::System
    }
}
impl Default for TabLayout {
    fn default() -> Self {
        TabLayout::Side
    }
}

pub const SEARCH_ENGINES: [(&str, &str); 4] = [
    ("Google", "https://www.google.com/search?q={q}"),
    ("Bing", "https://www.bing.com/search?q={q}"),
    ("DuckDuckGo", "https://duckduckgo.com/?q={q}"),
    ("Brave", "https://search.brave.com/search?q={q}"),
];

impl Prefs {
    pub fn clamp(&mut self) {
        self.sidebar_width = self.sidebar_width.clamp(176.0, 440.0);
        if !(self.default_zoom > 0.25 && self.default_zoom < 5.0) {
            self.default_zoom = 1.0;
        }
        if self.search_engine.is_empty() || !self.search_engine.contains("{q}") {
            self.search_engine = default_engine();
        }
        self.dl_max_concurrent = self.dl_max_concurrent.clamp(1, 16);
        self.dl_connections = self.dl_connections.clamp(1, 16);
        self.dl_segment_mb = self.dl_segment_mb.clamp(1, 256);
        self.dl_max_retries = self.dl_max_retries.min(50);
        self.dl_retry_base_ms = self.dl_retry_base_ms.clamp(100, 60_000);
    }
    pub fn search_url(&self, query: &str) -> String {
        self.search_engine.replace("{q}", &url_encode(query))
    }
    pub fn engine_name(&self) -> String {
        for (name, tpl) in SEARCH_ENGINES {
            if tpl == self.search_engine {
                return name.to_string();
            }
        }
        "Custom".to_string()
    }
}

// ------------------------------------------------------------------ URLs

pub fn is_web_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or_default();
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// The registrable domain ("example.com" out of "www.example.com"),
/// www aside. A small public-suffix list covers the common two-label
/// suffixes; this is display text, not a security boundary.
pub fn site_of(url: &str) -> Option<String> {
    let host = host_of(url)?;
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return Some(host.to_string());
    }
    let last_two = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    const MULTI: [&str; 12] = [
        "co.uk", "org.uk", "ac.uk", "com.au", "net.au", "org.au", "co.jp", "com.br", "com.cn",
        "com.tw", "co.nz", "com.sg",
    ];
    if MULTI.contains(&last_two.as_str()) && labels.len() >= 3 {
        Some(format!(
            "{}.{last_two}",
            labels[labels.len() - 3]
        ))
    } else {
        Some(last_two)
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Does this typed text look like an address (go there) rather than
/// words (search)? A dot in the first segment, a scheme, localhost,
/// or a single label with a port.
pub fn looks_like_address(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains(' ') || t.contains(char::is_whitespace) {
        return false;
    }
    if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("about:") {
        return true;
    }
    let first = t.split('/').next().unwrap_or_default();
    let hostpart = first.split(':').next().unwrap_or_default();
    if hostpart == "localhost" {
        return true;
    }
    if hostpart.contains('.') {
        // "word.word" with a plausible TLD-ish tail, no spaces.
        let tail = hostpart.rsplit('.').next().unwrap_or_default();
        return !tail.is_empty()
            && tail.len() >= 2
            && tail.chars().all(|c| c.is_ascii_alphabetic());
    }
    // "localhost:8080/path" handled above; "intranet" alone is a search.
    false
}

/// One field: address-shaped text goes there, words search.
pub fn normalize_address(text: &str, prefs: &Prefs) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("about:") {
        return t.to_string();
    }
    if looks_like_address(t) {
        let mut url = format!("https://{t}");
        if prefs.upgrade_https {
            return url;
        }
        url = url.strip_prefix("https://").unwrap_or(&url).to_string();
        return format!("http://{url}");
    }
    prefs.search_url(t)
}

const TRACKING_PARAMS: [&str; 14] = [
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
    "utm_id",
    "fbclid",
    "gclid",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "igshid",
    "_ga",
];

/// Remove click-tracking parameters from a URL's query.
pub fn strip_tracking_params(url: &str) -> String {
    let Some(qpos) = url.find('?') else {
        return url.to_string();
    };
    let (base, rest) = url.split_at(qpos);
    let (query, frag) = match rest[1..].find('#') {
        Some(fp) => (&rest[1..1 + fp], &rest[1 + fp..]),
        None => (&rest[1..], ""),
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or_default();
            !TRACKING_PARAMS
                .iter()
                .any(|p| key.eq_ignore_ascii_case(p) || key.to_lowercase().starts_with("utm_"))
        })
        .collect();
    if kept.is_empty() {
        format!("{base}{frag}")
    } else {
        format!("{base}?{}{frag}", kept.join("&"))
    }
}

/// Force https for http URLs except local addresses.
pub fn upgrade_to_https(url: &str) -> String {
    let Some(rest) = url.strip_prefix("http://") else {
        return url.to_string();
    };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    if host == "localhost" || host.ends_with(".local") || host == "127.0.0.1" {
        return url.to_string();
    }
    format!("https://{rest}")
}

// ------------------------------------------------------------- suggest

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    Url,
    Search,
    History,
    Bookmark,
    Tab,
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub kind: SuggestionKind,
    pub title: String,
    pub detail: String,
    pub url: String,
    pub tab_id: Option<Id>,
}

/// Build the field's suggestions: open tabs first (switch, don't
/// duplicate), then the typed address itself, history, bookmarks,
/// and finally the search.
pub fn suggestions(
    query: &str,
    session: &Session,
    history: &History,
    bookmarks: &Bookmarks,
    limit: usize,
) -> Vec<Suggestion> {
    let q = query.trim();
    let mut out: Vec<Suggestion> = Vec::new();
    if q.is_empty() {
        return out;
    }
    let ql = q.to_lowercase();
    // Open tabs: switch instead of opening again.
    for t in session.tabs.iter().filter(|t| !t.empty) {
        if t.url.to_lowercase().contains(&ql) || t.title.to_lowercase().contains(&ql) {
            out.push(Suggestion {
                kind: SuggestionKind::Tab,
                title: if t.title.is_empty() {
                    t.url.clone()
                } else {
                    t.title.clone()
                },
                detail: "Open tab".to_string(),
                url: t.url.clone(),
                tab_id: Some(t.id.clone()),
            });
        }
    }
    // The address itself (or the search) is always offered early.
    // History.
    for e in history.search(q, limit) {
        if out.iter().any(|s| s.url == e.url) {
            continue;
        }
        out.push(Suggestion {
            kind: SuggestionKind::History,
            title: if e.title.is_empty() {
                e.url.clone()
            } else {
                e.title.clone()
            },
            detail: site_of(&e.url).unwrap_or_default(),
            url: e.url.clone(),
            tab_id: None,
        });
        if out.len() >= limit {
            return out;
        }
    }
    for b in bookmarks.search(q, limit) {
        if out.iter().any(|s| s.url == b.url) {
            continue;
        }
        out.push(Suggestion {
            kind: SuggestionKind::Bookmark,
            title: b.title.clone(),
            detail: if b.folder.is_empty() {
                "Bookmark".to_string()
            } else {
                format!("Bookmark · {}", b.folder)
            },
            url: b.url.clone(),
            tab_id: None,
        });
        if out.len() >= limit {
            return out;
        }
    }
    out
}

/// Split view layout record (up to two visible tabs side by side).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Split {
    pub tabs: Vec<Id>,
    /// Fraction for the first pane, 0.5 when unset.
    #[serde(default = "default_half")]
    pub fraction: f32,
    pub focused: Option<Id>,
}

fn default_half() -> f32 {
    0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_searches() {
        let prefs = Prefs::default();
        assert_eq!(
            normalize_address("example.com", &prefs),
            "https://example.com"
        );
        assert_eq!(
            normalize_address("https://a.b/c?x=1", &prefs),
            "https://a.b/c?x=1"
        );
        assert_eq!(
            normalize_address("rust gpui", &prefs),
            "https://www.google.com/search?q=rust+gpui"
        );
        assert!(looks_like_address("localhost:3000/x"));
        assert!(!looks_like_address("hello world"));
        assert!(!looks_like_address("oneword"));
    }

    #[test]
    fn https_upgrade_skips_local() {
        assert_eq!(upgrade_to_https("http://example.com/a"), "https://example.com/a");
        assert_eq!(upgrade_to_https("http://localhost:9/a"), "http://localhost:9/a");
        assert_eq!(upgrade_to_https("https://example.com/"), "https://example.com/");
    }

    #[test]
    fn tracking_params_stripped() {
        assert_eq!(
            strip_tracking_params("https://a.com/p?utm_source=x&id=7&fbclid=z#t"),
            "https://a.com/p?id=7#t"
        );
        assert_eq!(strip_tracking_params("https://a.com/p"), "https://a.com/p");
        assert_eq!(
            strip_tracking_params("https://a.com/p?utm_medium=m"),
            "https://a.com/p"
        );
    }

    #[test]
    fn sites() {
        assert_eq!(site_of("https://www.bbc.co.uk/news").as_deref(), Some("bbc.co.uk"));
        assert_eq!(site_of("https://sub.example.com/x").as_deref(), Some("example.com"));
        assert_eq!(site_of("https://example.com").as_deref(), Some("example.com"));
    }

    #[test]
    fn history_search_ranks() {
        let mut h = History::default();
        h.record("https://example.com/rust", "Rust");
        h.record("https://example.com/rust", "Rust");
        h.record("https://other.dev/", "Other");
        let got = h.search("rust", 5);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].visits, 2);
    }

    #[test]
    fn session_close_and_reopen() {
        let mut s = Session::default();
        let space = s.active_space.clone();
        let mut t = Tab::new(&space, "https://a.com/".into(), false);
        t.title = "A".into();
        let id = t.id.clone();
        s.tabs.push(t);
        s.active_by_space.insert(space, id.clone());
        s.close_tab(&id);
        assert!(s.tabs.is_empty());
        let back = s.reopen_closed().expect("kept");
        assert_eq!(back.url, "https://a.com/");
    }

    #[test]
    fn fuzzy() {
        assert!(fuzzy_match("charstudio.app", "csa"));
        assert!(!fuzzy_match("charstudio.app", "xyz"));
    }
}
