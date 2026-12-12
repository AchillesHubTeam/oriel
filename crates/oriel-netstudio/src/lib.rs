//! Chroma Network Studio core.
//!
//! The CEF host's resource interceptor (which runs on Chromium's IO
//! callbacks, after the trusted-content policy has approved a request)
//! funnels every request through this store. The design rules here are
//! about not making the browser slow or stuck, because that is where
//! naive interceptors usually fall over:
//!
//! * The fast path is a hash-set host lookup for the bundled blocklist
//!   plus, only when the user has rules, a short locked scan. No disk,
//!   no network, no regex engine on the IO thread.
//! * Capture is bounded: a ring of at most [`MAX_ENTRIES`] entries,
//!   bodies capped at [`MAX_BODY_BYTES`]. Media/font/image bodies are
//!   never copied (a tap filter is only installed for text-like types).
//! * "Hold" never blocks the IO thread waiting for a human. A held
//!   request is cancelled at once and parked, complete, in the store;
//!   the user edits it here and sends it (the host replays it through
//!   CEF's URL-request stack, in the browser profile, with cookies).
//! * Response editing is a streaming find/replace filter or a full
//!   synthetic response (`Respond`), both decided before the body
//!   flows, never by pausing a stream.
//!
//! Header caveat, honestly: the interceptor surface this builds on
//! exposes URL, method, main-frame flag and post body for requests
//! (no request headers), and URL/method/status/mime for responses
//! (no response headers). Captured entries therefore carry exactly
//! what the engine exposes; *sent* requests (resends and
//! GM_xmlhttpRequest) fully support editable headers because they go
//! through the URL-request API, and their responses come back with
//! headers. The Studio UI says so where it matters.

use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_ENTRIES: usize = 2_000;
pub const MAX_BODY_BYTES: usize = 512 * 1024;
pub const MAX_POST_BYTES: usize = 512 * 1024;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A request as the interceptor sees it.
#[derive(Clone, Debug)]
pub struct InterceptReq {
    pub url: String,
    pub method: String,
    pub is_main_frame: bool,
    pub post_body: Option<Vec<u8>>,
}

/// What the host should do with a request.
#[derive(Clone, Debug)]
pub enum Decision {
    Continue,
    Cancel,
    AddHeaders(Vec<(String, String)>),
    Respond {
        status_code: u16,
        mime_type: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryState {
    Pending,
    Complete,
    Blocked,
    Held,
    Dropped,
    Sent,
    Synthetic,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub id: u64,
    pub ts_ms: u64,
    pub tab_id: Option<String>,
    pub url: String,
    pub method: String,
    pub is_main_frame: bool,
    pub post_body: Option<Vec<u8>>,
    pub status: Option<i32>,
    pub mime: Option<String>,
    pub received_len: Option<i64>,
    pub duration_ms: Option<u64>,
    pub resp_body: Option<Vec<u8>>,
    pub resp_truncated: bool,
    pub state: EntryState,
    /// "live" (page traffic), "resend" (sent from the Studio),
    /// "gm" (a userscript's GM_xmlhttpRequest), "override".
    pub source: String,
    /// Response headers, when the entry came from a sent request.
    pub resp_headers: Vec<(String, String)>,
    pub final_url: Option<String>,
}

impl Entry {
    pub fn host(&self) -> String {
        host_of(&self.url).unwrap_or_default()
    }
    pub fn post_text(&self) -> String {
        self.post_body
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }
    pub fn resp_text(&self) -> String {
        self.resp_body
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }
    pub fn size(&self) -> i64 {
        self.received_len
            .unwrap_or_else(|| self.resp_body.as_ref().map(|b| b.len() as i64).unwrap_or(0))
    }
    pub fn resource_type(&self) -> &'static str {
        let mime = self.mime.as_deref().unwrap_or("");
        let url = self.url.to_lowercase();
        let path = url.split(['?', '#']).next().unwrap_or("");
        if self.is_main_frame {
            "Document"
        } else if mime.starts_with("image/") || [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico"].iter().any(|ext| path.ends_with(ext)) {
            "Image"
        } else if mime.contains("javascript") || [".js", ".mjs"].iter().any(|ext| path.ends_with(ext)) {
            "Script"
        } else if mime.contains("css") || path.ends_with(".css") {
            "Stylesheet"
        } else if mime.contains("font") || [".woff", ".woff2", ".ttf", ".otf"].iter().any(|ext| path.ends_with(ext)) {
            "Font"
        } else if mime.contains("json") || path.ends_with(".json") {
            "XHR/Fetch"
        } else if mime.starts_with("text/") {
            "Other"
        } else {
            "Other"
        }
    }
}

pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// Wildcard match where `*` matches anything (the only meta character).
/// Iterative two-pointer glob match, no allocation, no backtracking blowup
/// beyond the classic fallback pointer.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut retry) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = pi;
            retry = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            retry += 1;
            ti = retry;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn glob_match_ci(pattern: &str, text: &str) -> bool {
    glob_match(&pattern.to_lowercase(), &text.to_lowercase())
}

// ----------------------------------------------------------------- rules

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RuleKind {
    /// Block when the host equals or is under this domain.
    BlockHost(String),
    /// Block when the URL contains this substring (case-insensitive).
    BlockContains(String),
    /// Block when the URL matches this glob (case-insensitive).
    BlockGlob(String),
    /// Block matching requests with this method.
    BlockMethod { method: String, glob: String },
    /// Answer matching requests with a synthetic response.
    Override {
        glob: String,
        status_code: u16,
        mime_type: String,
        headers: Vec<(String, String)>,
        body: String,
    },
    /// Stream-replace text in matching responses.
    ReplaceInResponse {
        glob: String,
        find: String,
        replace: String,
    },
    /// Add headers to matching requests (subject to engine-safe names:
    /// the host validates; hop-by-hop and Sec-* names are refused there).
    AddHeaders {
        glob: String,
        headers: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub id: u64,
    pub kind: RuleKind,
    pub enabled: bool,
    /// Who made it: "user", "script:<script-id>", "blocklist".
    pub owner: String,
    pub comment: String,
}

impl Rule {
    pub fn describe(&self) -> String {
        match &self.kind {
            RuleKind::BlockHost(h) => format!("Block host {h}"),
            RuleKind::BlockContains(s) => format!("Block URL containing {s}"),
            RuleKind::BlockGlob(g) => format!("Block URL matching {g}"),
            RuleKind::BlockMethod { method, glob } => format!("Block {method} {glob}"),
            RuleKind::Override { glob, status_code, mime_type, .. } => {
                format!("Override {glob} -> {status_code} {mime_type}")
            }
            RuleKind::ReplaceInResponse { glob, find, .. } => {
                format!("Replace \"{find}\" in {glob}")
            }
            RuleKind::AddHeaders { glob, .. } => format!("Add headers on {glob}"),
        }
    }
    fn matches(&self, req: &InterceptReq) -> bool {
        if !self.enabled {
            return false;
        }
        match &self.kind {
            RuleKind::BlockHost(h) => host_suffix_match(&req.url, h),
            RuleKind::BlockContains(s) => req.url.to_lowercase().contains(&s.to_lowercase()),
            RuleKind::BlockGlob(g) => glob_match_ci(g, &req.url),
            RuleKind::BlockMethod { method, glob } => {
                req.method.eq_ignore_ascii_case(method) && glob_match_ci(glob, &req.url)
            }
            RuleKind::Override { glob, .. } => glob_match_ci(glob, &req.url),
            RuleKind::ReplaceInResponse { glob, .. } => glob_match_ci(glob, &req.url),
            RuleKind::AddHeaders { glob, .. } => glob_match_ci(glob, &req.url),
        }
    }
}

pub fn host_suffix_match(url: &str, domain: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    let d = domain.trim().trim_start_matches('.').to_lowercase();
    host == d || host.ends_with(&format!(".{d}"))
}

// ------------------------------------------------------------ blocklists

pub const AD_HOSTS: &[&str] = &[
    "doubleclick.net", "googlesyndication.com", "googleadservices.com", "adservice.google.com",
    "ads.youtube.com", "amazon-adsystem.com", "advertising.com", "adnxs.com", "adsrvr.org",
    "criteo.com", "criteo.net", "taboola.com", "outbrain.com", "smartadserver.com", "pubmatic.com",
    "rubiconproject.com", "openx.net", "adform.net", "adsafeprotected.com", "moatads.com",
    "scorecardresearch.com", "quantserve.com", "googletagservices.com", "amazonaws.com", "ads.amazon.com",
    "sovrn.com", "sharethrough.com", "nativo.com", "revcontent.com", "mgid.com", "exoclick.com",
    "popads.net", "propellerads.com", "adsterra.com", "richads.com", "hilltopads.net", "trafficjunky.com",
    "juicyads.com", "adsco.re", "adnimation.com", "setupad.com", "playwire.com", "freestar.com",
    "medianet.net", "yieldmo.com", "gumgum.com", "teads.tv", "loopme.com", "inmobi.com", "vungle.com",
    "applovin.com", "unityads.unity3d.com", "ads.vungle.com", "adnxs-simple.com", "casalemedia.com",
    "contextweb.com", "lijit.com", "smaato.net", "adota.com", "adplayer.com", "adoptez.com",
    "ads.spotify.com",
];

pub const TRACKER_HOSTS: &[&str] = &[
    "google-analytics.com", "googletagmanager.com", "analytics.google.com", "stats.g.doubleclick.net",
    "connect.facebook.net", "facebook.com", "tr.snapchat.com", "sc-static.net", "ads-twitter.com",
    "analytics.twitter.com", "bat.bing.com", "c.bing.com", "c.clarity.ms", "clarity.ms",
    "hotjar.com", "static.hotjar.com", "mixpanel.com", "api.mixpanel.com", "segment.com", "api.segment.io",
    "amplitude.com", "api.amplitude.com", "cdn.amplitude.com", "heap.io", "heapanalytics.com",
    "fullstory.com", "rs.fullstory.com", "logrocket.com", "cdn.lr-in.com", "mouseflow.com",
    "smartlook.com", "matomo.cloud", "piwik.pro", "dev.visualwebsiteoptimizer.com", "cdn.optimizely.com",
    "optimizely.com", "split.io", "cdn.split.io", "launchdarkly.com", "app.launchdarkly.com",
    "pendo.io", "cdn.pendo.io", "intercom.io", "widget.intercom.io", "crisp.chat", "client.crisp.chat",
    "tawk.to", "embed.tawk.to", "olark.com", "zopim.com", "static.zopim.com", "zoominfo.com",
    "leadspicker.com", "outreach.io", "salesloft.com", "drift.com", "js.driftt.com", "hubspot.com",
    "js.hubspot.com", "track.hubspot.com", "hs-scripts.com", "buildwithparallel.com", "parsely.com",
    "chartbeat.com", "comscore.com", "scorecardresearch.com", "imrworldwide.com", "nielsen.com",
    "quantcast.com", "quantserve.com", "statcounter.com", "counter.statcounter.com", "tiktokcdn.com",
    "analytics.tiktok.com", "px.ads.linkedin.com", "snap.licdn.com", "ads.pinterest.com", "ct.pinterest.com",
    "w3counter.com", "woopra.com", "clicky.com", "static.clicky.com", "getsentry-cdn.com", "browser.sentry-cdn.com",
];

fn host_set(list: &'static [&'static str]) -> &'static HashSet<&'static str> {
    // One set per list, built once. Using a leaked box per distinct
    // list pointer keeps this simple and allocation-free afterwards.
    use std::sync::Mutex as M;
    static CACHE: OnceLock<M<Vec<(usize, HashSet<&'static str>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| M::new(Vec::new()));
    let key = list.as_ptr() as usize;
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
        let leaked: &'static HashSet<&'static str> =
            unsafe { &*(&guard[pos].1 as *const HashSet<&'static str>) };
        return leaked;
    }
    let set: HashSet<&'static str> = list.iter().copied().collect();
    guard.push((key, set));
    let pos = guard.len() - 1;
    unsafe { &*(&guard[pos].1 as *const HashSet<&'static str>) }
}

/// Is this host on a bundled list? Checks every parent suffix, so
/// `a.b.doubleclick.net` matches `doubleclick.net` in O(labels).
pub fn is_listed_host(host: &str, ads: bool, trackers: bool) -> bool {
    let host = host.to_lowercase();
    for set in [
        ads.then(|| host_set(AD_HOSTS)),
        trackers.then(|| host_set(TRACKER_HOSTS)),
    ]
    .into_iter()
    .flatten()
    {
        let mut cur = host.as_str();
        loop {
            if set.contains(cur) {
                return true;
            }
            match cur.find('.') {
                Some(i) => cur = &cur[i + 1..],
                None => break,
            }
        }
    }
    false
}

// ----------------------------------------------------------------- store

#[derive(Clone, Debug)]
pub struct ResendSpec {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

struct Inner {
    entries: VecDeque<Entry>,
    next_id: u64,
    rules: Vec<Rule>,
    hold_patterns: Vec<String>,
    hold_all: bool,
    capture_enabled: bool,
    capture_bodies: bool,
    paused: bool,
}

pub struct NetStore {
    inner: Mutex<Inner>,
}

impl NetStore {
    pub fn new() -> Self {
        NetStore {
            inner: Mutex::new(Inner {
                entries: VecDeque::new(),
                next_id: 1,
                rules: Vec::new(),
                hold_patterns: Vec::new(),
                hold_all: false,
                capture_enabled: true,
                capture_bodies: true,
                paused: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_capture(&self, enabled: bool, bodies: bool) {
        let mut g = self.lock();
        g.capture_enabled = enabled;
        g.capture_bodies = bodies;
    }
    pub fn set_paused(&self, paused: bool) {
        self.lock().paused = paused;
    }
    pub fn is_paused(&self) -> bool {
        self.lock().paused
    }
    pub fn set_hold(&self, patterns: Vec<String>, all: bool) {
        let mut g = self.lock();
        g.hold_patterns = patterns;
        g.hold_all = all;
    }
    pub fn hold_active(&self) -> bool {
        let g = self.lock();
        g.hold_all || !g.hold_patterns.is_empty()
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.lock().rules.clone()
    }
    pub fn add_rule(&self, rule: Rule) -> u64 {
        let mut g = self.lock();
        let id = g.next_id;
        g.next_id += 1;
        let mut rule = rule;
        rule.id = id;
        g.rules.push(rule);
        id
    }
    pub fn remove_rule(&self, id: u64) {
        self.lock().rules.retain(|r| r.id != id);
    }
    pub fn remove_rules_by_owner(&self, owner: &str) {
        self.lock().rules.retain(|r| r.owner != owner);
    }
    pub fn set_rule_enabled(&self, id: u64, enabled: bool) {
        if let Some(r) = self.lock().rules.iter_mut().find(|r| r.id == id) {
            r.enabled = enabled;
        }
    }

    /// The interceptor's one entry point. Records the request (when
    /// capturing), applies hold breakpoints, then user/script rules.
    /// `bundled_blocked` is decided by the caller with the lock-free
    /// host-set fast path.
    pub fn decide(&self, req: &InterceptReq, bundled_blocked: bool) -> Decision {
        let mut g = self.lock();
        let capturing = g.capture_enabled && !g.paused;
        let entry_id = if capturing {
            let mut e = Entry {
                id: g.next_id,
                ts_ms: now_ms(),
                tab_id: req_tab_placeholder(),
                url: req.url.clone(),
                method: req.method.clone(),
                is_main_frame: req.is_main_frame,
                post_body: req.post_body.clone().map(|b| cap_vec(b, MAX_POST_BYTES)),
                status: None,
                mime: None,
                received_len: None,
                duration_ms: None,
                resp_body: None,
                resp_truncated: false,
                state: EntryState::Pending,
                source: "live".to_string(),
                resp_headers: Vec::new(),
                final_url: None,
            };
            g.next_id += 1;
            let id = e.id;
            if g.entries.len() >= MAX_ENTRIES {
                g.entries.pop_front();
            }
            g.entries.push_back(e);
            Some(id)
        } else {
            None
        };

        if bundled_blocked {
            if let Some(id) = entry_id {
                self.mark_locked(&mut g, id, EntryState::Blocked);
            }
            return Decision::Cancel;
        }

        // Hold breakpoints: park the request, fail it fast in the page.
        let held = g.hold_all
            || g.hold_patterns.iter().any(|p| glob_match_ci(p, &req.url));
        if held && entry_id.is_some() {
            self.mark_locked(&mut g, entry_id.unwrap(), EntryState::Held);
            return Decision::Cancel;
        }

        for rule in g.rules.clone() {
            if !rule.enabled {
                continue;
            }
            match &rule.kind {
                RuleKind::BlockHost(_)
                | RuleKind::BlockContains(_)
                | RuleKind::BlockGlob(_)
                | RuleKind::BlockMethod { .. } => {
                    if rule.matches(req) {
                        if let Some(id) = entry_id {
                            self.mark_locked(&mut g, id, EntryState::Blocked);
                        }
                        return Decision::Cancel;
                    }
                }
                RuleKind::Override { status_code, mime_type, headers, body, .. } => {
                    if rule.matches(req) {
                        if let Some(id) = entry_id {
                            let e = find_entry_mut(&mut g, id);
                            e.state = EntryState::Synthetic;
                            e.status = Some(*status_code as i32);
                            e.mime = Some(mime_type.clone());
                            e.resp_body = Some(cap_vec(body.as_bytes().to_vec(), MAX_BODY_BYTES));
                        }
                        return Decision::Respond {
                            status_code: *status_code,
                            mime_type: mime_type.clone(),
                            headers: headers.clone(),
                            body: body.as_bytes().to_vec(),
                        };
                    }
                }
                RuleKind::AddHeaders { headers, .. } => {
                    if rule.matches(req) {
                        return Decision::AddHeaders(headers.clone());
                    }
                }
                RuleKind::ReplaceInResponse { .. } => {
                    // Handled by the response filter, decided in
                    // `response_transform_for`.
                }
            }
        }
        Decision::Continue
    }

    fn mark_locked(&self, g: &mut Inner, id: u64, state: EntryState) {
        if let Some(e) = g.entries.iter_mut().find(|e| e.id == id) {
            e.state = state;
        }
    }

    /// Response arrived: link to the oldest still-pending entry with
    /// the same URL+method (the engine gives us no request id here).
    pub fn on_response(
        &self,
        tab_id: Option<&str>,
        url: &str,
        method: &str,
        status: i32,
        mime: &str,
    ) {
        let mut g = self.lock();
        if let Some(e) = find_pending(&mut g, url, method) {
            e.status = Some(status);
            e.mime = Some(mime.to_string());
            if tab_id.is_some() {
                e.tab_id = tab_id.map(str::to_string);
            }
        }
    }

    pub fn on_load_complete(
        &self,
        url: &str,
        method: &str,
        status: i32,
        received_len: i64,
        ok: bool,
    ) {
        let mut g = self.lock();
        if let Some(e) = find_pending(&mut g, url, method) {
            if e.status.is_none() {
                e.status = Some(status);
            }
            if received_len >= 0 {
                e.received_len = Some(received_len);
            }
            let now = now_ms();
            e.duration_ms = Some(now.saturating_sub(e.ts_ms));
            if ok && e.state == EntryState::Pending {
                e.state = EntryState::Complete;
            }
        }
    }

    /// Should a copy-tap response filter be installed for this response?
    pub fn tap_enabled(&self, mime: &str) -> bool {
        let g = self.lock();
        if !(g.capture_enabled && g.capture_bodies && !g.paused) {
            return false;
        }
        is_text_mime(mime)
    }

    /// Append tapped response bytes to the matching pending entry.
    pub fn tap_body(&self, url: &str, method: &str, bytes: &[u8]) {
        let mut g = self.lock();
        if let Some(e) = find_pending(&mut g, url, method) {
            let cur = e.resp_body.get_or_insert_with(Vec::new);
            if cur.len() < MAX_BODY_BYTES {
                let room = MAX_BODY_BYTES - cur.len();
                let take = room.min(bytes.len());
                cur.extend_from_slice(&bytes[..take]);
                if take < bytes.len() {
                    e.resp_truncated = true;
                }
            } else {
                e.resp_truncated = true;
            }
        }
    }

    /// First enabled find/replace rule matching this response URL.
    pub fn response_transform_for(&self, url: &str) -> Option<(String, String)> {
        // Reuse rule matching with a synthetic request view.
        let req = InterceptReq {
            url: url.to_string(),
            method: "GET".to_string(),
            is_main_frame: false,
            post_body: None,
        };
        for rule in self.lock().rules.iter() {
            if let RuleKind::ReplaceInResponse { find, replace, .. } = &rule.kind {
                if rule.matches(&req) {
                    return Some((find.clone(), replace.clone()));
                }
            }
        }
        None
    }

    /// Record a request sent from the Studio / a userscript.
    pub fn record_sent(
        &self,
        source: &str,
        spec: &ResendSpec,
        resp: &SentResponse,
    ) -> u64 {
        let mut g = self.lock();
        let id = g.next_id;
        g.next_id += 1;
        let e = Entry {
            id,
            ts_ms: now_ms(),
            tab_id: None,
            url: spec.url.clone(),
            method: spec.method.clone(),
            is_main_frame: false,
            post_body: if spec.body.is_empty() {
                None
            } else {
                Some(cap_vec(spec.body.clone(), MAX_POST_BYTES))
            },
            status: resp.status,
            mime: resp.mime.clone(),
            received_len: Some(resp.body.len() as i64),
            duration_ms: resp.duration_ms,
            resp_body: Some(cap_vec(resp.body.clone(), MAX_BODY_BYTES)),
            resp_truncated: resp.body.len() > MAX_BODY_BYTES,
            state: EntryState::Sent,
            source: source.to_string(),
            resp_headers: resp.headers.clone(),
            final_url: resp.final_url.clone(),
        };
        if g.entries.len() >= MAX_ENTRIES {
            g.entries.pop_front();
        }
        g.entries.push_back(e);
        id
    }

    pub fn mark_sent(&self, id: u64) {
        let mut g = self.lock();
        if let Some(e) = find_entry_mut_opt(&mut g, id) {
            e.state = EntryState::Sent;
        }
    }
    pub fn drop_entry(&self, id: u64) {
        let mut g = self.lock();
        if let Some(e) = find_entry_mut_opt(&mut g, id) {
            e.state = EntryState::Dropped;
        }
    }
    pub fn clear(&self) {
        self.lock().entries.clear();
    }
    pub fn entries(&self) -> Vec<Entry> {
        self.lock().entries.iter().rev().cloned().collect()
    }
    pub fn entry(&self, id: u64) -> Option<Entry> {
        self.lock().entries.iter().find(|e| e.id == id).cloned()
    }
    pub fn held_entries(&self) -> Vec<Entry> {
        self.lock()
            .entries
            .iter()
            .filter(|e| e.state == EntryState::Held)
            .cloned()
            .collect()
    }
    pub fn count(&self) -> usize {
        self.lock().entries.len()
    }

    /// HAR 1.2 export of the current capture (bounded by the store).
    pub fn to_har(&self) -> String {
        let entries = self.entries();
        let items: Vec<serde_json::Value> = entries
            .iter()
            .map(|e| {
                serde_json::json!({
                    "startedDateTime": iso_from_ms(e.ts_ms),
                    "time": e.duration_ms.unwrap_or(0),
                    "request": {
                        "method": e.method,
                        "url": e.url,
                        "httpVersion": "HTTP/1.1",
                        "cookies": [],
                        "headers": [],
                        "queryString": [],
                        "postData": if e.post_body.is_some() {
                            serde_json::json!({"mimeType": "application/octet-stream", "text": e.post_text()})
                        } else { serde_json::Value::Null },
                        "headersSize": -1,
                        "bodySize": e.post_body.as_ref().map(|b| b.len() as i64).unwrap_or(0),
                    },
                    "response": {
                        "status": e.status.unwrap_or(0),
                        "statusText": "",
                        "httpVersion": "HTTP/1.1",
                        "cookies": [],
                        "headers": e.resp_headers.iter().map(|(n, v)| {
                            serde_json::json!({"name": n, "value": v})
                        }).collect::<Vec<_>>(),
                        "content": {
                            "size": e.size(),
                            "mimeType": e.mime.clone().unwrap_or_default(),
                            "text": e.resp_text(),
                        },
                        "redirectURL": "",
                        "headersSize": -1,
                        "bodySize": e.size(),
                    },
                    "cache": {},
                    "timings": {"send": 0, "wait": e.duration_ms.unwrap_or(0), "receive": 0},
                    "pageref": e.source,
                })
            })
            .collect();
        serde_json::json!({
            "log": {
                "version": "1.2",
                "creator": {"name": "Chroma Network Studio", "version": "0.2.0"},
                "entries": items,
            }
        })
        .to_string()
    }
}

impl Default for NetStore {
    fn default() -> Self {
        Self::new()
    }
}

fn req_tab_placeholder() -> Option<String> {
    None
}

fn cap_vec(mut b: Vec<u8>, cap: usize) -> Vec<u8> {
    b.truncate(cap);
    b
}

fn find_entry_mut<'a>(g: &'a mut Inner, id: u64) -> &'a mut Entry {
    g.entries
        .iter_mut()
        .find(|e| e.id == id)
        .expect("entry just recorded")
}

fn find_entry_mut_opt<'a>(g: &'a mut Inner, id: u64) -> Option<&'a mut Entry> {
    g.entries.iter_mut().find(|e| e.id == id)
}

fn find_pending<'a>(g: &'a mut Inner, url: &str, method: &str) -> Option<&'a mut Entry> {
    let matches = |e: &Entry| e.url == url && e.method.eq_ignore_ascii_case(method);
    let idx = g
        .entries
        .iter()
        .position(|e| {
            (e.state == EntryState::Pending
                || (e.status.is_none() && e.state == EntryState::Complete))
                && matches(e)
        })
        .or_else(|| g.entries.iter().position(|e| matches(e)));
    idx.and_then(|i| g.entries.get_mut(i))
}

pub fn is_text_mime(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim().to_lowercase();
    m.starts_with("text/")
        || m.contains("json")
        || m.contains("javascript")
        || m.contains("xml")
        || m.contains("css")
        || m == "application/octet-stream" && false
}

#[derive(Clone, Debug, Default)]
pub struct SentResponse {
    pub status: Option<i32>,
    pub mime: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub final_url: Option<String>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
}

/// Shell-quote one token for POSIX sh (curl snippets).
pub fn shell_quote(s: &str) -> String {
    if !s.contains([' ', '\'', '"', '$', '`', '\\', '\n', '\t']) && !s.is_empty() {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn curl_command(spec: &ResendSpec) -> String {
    let mut out = format!(
        "curl -X {} {}",
        spec.method.to_uppercase(),
        shell_quote(&spec.url)
    );
    for (n, v) in &spec.headers {
        out.push_str(&format!(" -H {}", shell_quote(&format!("{n}: {v}"))));
    }
    if !spec.body.is_empty() {
        out.push_str(&format!(
            " --data-binary {}",
            shell_quote(&String::from_utf8_lossy(&spec.body))
        ));
    }
    out
}

pub fn fetch_snippet(spec: &ResendSpec) -> String {
    let headers: Vec<String> = spec
        .headers
        .iter()
        .map(|(n, v)| format!("    {}: {},", json_str(n), json_str(v)))
        .collect();
    let mut s = format!(
        "fetch({}, {{\n  method: {},",
        json_str(&spec.url),
        json_str(&spec.method.to_uppercase())
    );
    if !headers.is_empty() {
        s.push_str(&format!("\n  headers: {{\n{}\n  }},", headers.join("\n")));
    }
    if !spec.body.is_empty() {
        s.push_str(&format!(
            "\n  body: {},",
            json_str(&String::from_utf8_lossy(&spec.body))
        ));
    }
    s.push_str("\n})");
    s
}

fn json_str(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

pub fn iso_from_ms(ms: u64) -> String {
    // Civil-date conversion without a chrono dependency; the capture
    // timestamps only need to be plausible HAR times.
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        tod / 3600,
        (tod / 60) % 60,
        tod % 60,
        ms % 1000
    )
}

fn civil_from_days(z_in: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm, epoch 1970-01-01.
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 16);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(url: &str) -> InterceptReq {
        InterceptReq {
            url: url.to_string(),
            method: "GET".into(),
            is_main_frame: false,
            post_body: None,
        }
    }

    #[test]
    fn glob() {
        assert!(glob_match("*://*.example.com/*", "https://a.example.com/x"));
        assert!(glob_match("https://example.com/*", "https://example.com/"));
        assert!(!glob_match("https://example.com/*", "https://other.com/"));
        assert!(glob_match("*", "anything"));
    }

    #[test]
    fn blocklist_suffixes() {
        assert!(is_listed_host("a.b.doubleclick.net", true, false));
        assert!(!is_listed_host("doubleclick.net.evil.com", true, false));
        assert!(!is_listed_host("example.com", true, true));
        assert!(is_listed_host("www.google-analytics.com", false, true));
    }

    #[test]
    fn rules_decide() {
        let store = NetStore::new();
        store.add_rule(Rule {
            id: 0,
            kind: RuleKind::BlockHost("ads.example.com".into()),
            enabled: true,
            owner: "user".into(),
            comment: String::new(),
        });
        match store.decide(&req("https://x.ads.example.com/pixel"), false) {
            Decision::Cancel => {}
            other => panic!("expected cancel, got {other:?}"),
        }
        match store.decide(&req("https://example.com/"), false) {
            Decision::Continue => {}
            other => panic!("expected continue, got {other:?}"),
        }
        // Bundled block wins regardless of rules.
        match store.decide(&req("https://example.com/"), true) {
            Decision::Cancel => {}
            other => panic!("expected bundled cancel, got {other:?}"),
        }
    }

    #[test]
    fn hold_parks_request() {
        let store = NetStore::new();
        store.set_hold(vec!["*://*/api/*".into()], false);
        let r = InterceptReq {
            url: "https://a.com/api/items".into(),
            method: "POST".into(),
            is_main_frame: false,
            post_body: Some(b"{\"x\":1}".to_vec()),
        };
        assert!(matches!(store.decide(&r, false), Decision::Cancel));
        let held = store.held_entries();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].post_text(), "{\"x\":1}");
    }

    #[test]
    fn override_responds() {
        let store = NetStore::new();
        store.add_rule(Rule {
            id: 0,
            kind: RuleKind::Override {
                glob: "*://*mock*".into(),
                status_code: 418,
                mime_type: "text/plain".into(),
                headers: vec![],
                body: "teapot".into(),
            },
            enabled: true,
            owner: "user".into(),
            comment: String::new(),
        });
        match store.decide(&req("https://mock.test/"), false) {
            Decision::Respond { status_code: 418, body, .. } => {
                assert_eq!(body, b"teapot")
            }
            other => panic!("expected respond, got {other:?}"),
        }
    }

    #[test]
    fn response_linking() {
        let store = NetStore::new();
        store.decide(&req("https://a.com/x.json"), false);
        store.on_response(None, "https://a.com/x.json", "GET", 200, "application/json");
        store.tap_body("https://a.com/x.json", "GET", b"{\"ok\":true}");
        store.on_load_complete("https://a.com/x.json", "GET", 200, 11, true);
        let e = store.entries()[0].clone();
        assert_eq!(e.status, Some(200));
        assert_eq!(e.resp_text(), "{\"ok\":true}");
        assert_eq!(e.state, EntryState::Complete);
    }

    #[test]
    fn curl_escapes() {
        let spec = ResendSpec {
            method: "POST".into(),
            url: "https://a.com/b c".into(),
            headers: vec![("X-Test".into(), "o'clock".into())],
            body: b"a'b".to_vec(),
        };
        let c = curl_command(&spec);
        assert!(c.contains("--data-binary 'a'\\''b'"), "{c}");
        assert!(c.contains("'https://a.com/b c'"), "{c}");
    }
}
