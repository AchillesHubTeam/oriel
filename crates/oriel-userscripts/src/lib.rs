//! Chroma's built-in userscript engine (Tampermonkey-compatible).
//!
//! This crate is the pure half: metadata-block parsing, Chrome match
//! patterns and Tampermonkey globs, the installed-script store with
//! per-script storage, and generation of the injected GM shim.
//!
//! How injection works (the honest version): Chroma has no isolated
//! world in the CEF adapter it builds on, so granted scripts run in
//! the page's main world inside a closure, with the GM bridge behind
//! a per-injection nonce and payload obfuscation (the page can sniff
//! `postMessage` traffic on its own window, so bridge payloads are
//! XOR+base64 with a key that lives only in the closure and on the
//! host). `@grant none` scripts run raw, exactly like Tampermonkey.
//! Document-start injection is best-effort (the host injects when the
//! load starts / the document becomes available), so a document-start
//! script may observe a document Tampermonkey would have beaten it
//! to; the README documents this rather than hiding it.
//!
//! GM/Tampermonkey surface: metadata macros (`@match`, `@include`,
//! `@exclude`, `@exclude-match`, `@run-at`, `@grant`, `@require`,
//! `@resource`, `@connect`, `@noframes`, `@unwrap`), `GM.*` promise
//! APIs and legacy `GM_*` globals, `GM_addStyle`/`GM_addElement`,
//! `GM_xmlhttpRequest` (enforced against `@connect`, host-side),
//! `GM_download`, `GM_openInTab`, `GM_setClipboard`,
//! `GM_notification`, `GM_registerMenuCommand`, `GM_getResourceText`/
//! `URL`, `GM_getTab`/`saveTab`/`getTabs`, `GM_webRequest` (turned into
//! Network Studio rules owned by the script), `GM_info`, `GM_log`,
//! `unsafeWindow`, per-script persistent storage with value-change
//! listeners, and value storage bounds.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// --------------------------------------------------------------- metadata

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunAt {
    DocumentStart,
    DocumentEnd,
    DocumentIdle,
}

impl Default for RunAt {
    fn default() -> Self {
        RunAt::DocumentEnd
    }
}

impl RunAt {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunAt::DocumentStart => "document-start",
            RunAt::DocumentEnd => "document-end",
            RunAt::DocumentIdle => "document-idle",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metadata {
    pub name: String,
    pub namespace: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub icon: Option<String>,
    pub license: Option<String>,
    pub run_at: RunAt,
    pub matches: Vec<String>,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub grants: Vec<String>,
    pub requires: Vec<String>,
    /// (resource name, URL)
    pub resources: Vec<(String, String)>,
    pub connects: Vec<String>,
    pub noframes: bool,
    pub unwrap: bool,
    /// downloadURL / updateURL when present.
    pub download_url: Option<String>,
    pub update_url: Option<String>,
    /// Unknown/other keys, in order (antifeature, homepageURL, ...).
    pub extras: Vec<(String, String)>,
    /// The raw ==UserScript== block (for GM_info.scriptMetaStr).
    pub meta_str: String,
}

impl Metadata {
    pub fn grant_none(&self) -> bool {
        self.grants.len() == 1 && self.grants[0].eq_ignore_ascii_case("none")
    }
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            "(unnamed script)"
        } else {
            &self.name
        }
    }
}

/// Parse the `// ==UserScript== ... // ==/UserScript==` block.
/// Returns None when the block is absent.
pub fn parse_metadata(source: &str) -> Option<Metadata> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut in_block = false;
    let mut block_lines: Vec<&str> = Vec::new();
    for line in source.lines() {
        if !in_block && line.contains("==UserScript==") {
            in_block = true;
            block_lines.push(line);
            continue;
        }
        if in_block {
            block_lines.push(line);
            if line.contains("==/UserScript==") {
                break;
            }
        }
    }
    if !in_block {
        return None;
    }
    let mut m = Metadata {
        meta_str: block_lines.join("\n"),
        ..Default::default()
    };
    for line in &block_lines {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("//").or_else(|| t.strip_prefix("/*")) else {
            continue;
        };
        let rest = rest.trim().strip_prefix('*').unwrap_or(rest.trim());
        let Some(rest) = rest.strip_prefix('@') else {
            continue;
        };
        // key (possibly localized: name:en) then value.
        let (key_raw, value) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], rest[i..].trim()),
            None => (rest, ""),
        };
        let key_full = key_raw.to_lowercase();
        let key = key_full.split(':').next().unwrap_or("").to_string();
        let localized = key_full.contains(':');
        match key.as_str() {
            "name" => {
                if !localized || m.name.is_empty() {
                    m.name = value.to_string();
                }
            }
            "namespace" => m.namespace = Some(value.to_string()),
            "version" => m.version = Some(value.to_string()),
            "description" => {
                if !localized || m.description.is_none() {
                    m.description = Some(value.to_string());
                }
            }
            "author" => m.author = Some(value.to_string()),
            "icon" => m.icon = Some(value.to_string()),
            "license" => m.license = Some(value.to_string()),
            "match" => m.matches.push(value.to_string()),
            "include" => m.includes.push(value.to_string()),
            "exclude" => m.excludes.push(value.to_string()),
            "exclude-match" => m.exclude_matches.push(value.to_string()),
            "grant" => m.grants.push(value.to_string()),
            "require" => m.requires.push(value.to_string()),
            "resource" => {
                let mut it = value.splitn(2, char::is_whitespace);
                if let (Some(n), Some(u)) = (it.next(), it.next()) {
                    m.resources.push((n.trim().to_string(), u.trim().to_string()));
                }
            }
            "connect" => m.connects.push(value.to_string()),
            "run-at" => {
                m.run_at = match value.to_lowercase().replace('_', "-").as_str() {
                    "document-start" => RunAt::DocumentStart,
                    "document-idle" => RunAt::DocumentIdle,
                    _ => RunAt::DocumentEnd,
                };
            }
            "noframes" => m.noframes = true,
            "unwrap" => m.unwrap = true,
            "downloadurl" => m.download_url = Some(value.to_string()),
            "updateurl" => m.update_url = Some(value.to_string()),
            other => m.extras.push((other.to_string(), value.to_string())),
        }
    }
    Some(m)
}

// ---------------------------------------------------------------- matching

/// Wildcard match where `*` matches anything (Tampermonkey include glob).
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

fn split_url(url: &str) -> Option<(String, String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    // Strip port and userinfo from the host part.
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    Some((scheme.to_lowercase(), host.to_lowercase(), path.to_string()))
}

/// Chrome match pattern (`scheme://host/path`, `<all_urls>`, `*://*/*`).
pub fn chrome_match(pattern: &str, url: &str) -> bool {
    let p = pattern.trim();
    if p == "<all_urls>" {
        return url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file://");
    }
    let Some(ps) = p.find("://") else { return false };
    let (pscheme, prest) = (&p[..ps], &p[ps + 3..]);
    let (phost, ppath) = match prest.find('/') {
        Some(i) => (&prest[..i], &prest[i..]),
        None => (prest, "/*"),
    };
    let Some((scheme, host, path)) = split_url(url) else {
        return false;
    };
    if pscheme == "*" {
        if scheme != "http" && scheme != "https" {
            return false;
        }
    } else if !pscheme.eq_ignore_ascii_case(&scheme) {
        return false;
    }
    let ph = phost.to_lowercase();
    let host_ok = if ph == "*" {
        !host.is_empty()
    } else if let Some(suffix) = ph.strip_prefix("*.") {
        host == suffix || host.ends_with(&format!(".{suffix}"))
    } else {
        host == ph
    };
    host_ok && glob_match(ppath, &path)
}

/// Full Tampermonkey include/exclude decision for a URL.
pub fn url_matches(meta: &Metadata, url: &str, is_main_frame: bool) -> bool {
    if meta.noframes && !is_main_frame {
        return false;
    }
    let has_patterns = !meta.matches.is_empty() || !meta.includes.is_empty();
    let included = if !has_patterns {
        // Like Tampermonkey/Violentmonkey: no @match/@include means
        // "everywhere" (web pages; about:blank excluded).
        url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file://")
    } else {
        meta.matches.iter().any(|p| chrome_match(p, url))
            || meta.includes.iter().any(|g| glob_match(g, url))
    };
    if !included {
        return false;
    }
    let excluded = meta.excludes.iter().any(|g| glob_match(g, url))
        || meta.exclude_matches.iter().any(|p| chrome_match(p, url));
    !excluded
}

pub fn host_of(url: &str) -> Option<String> {
    split_url(url).map(|(_, h, _)| h).filter(|h| !h.is_empty())
}

/// GM_xmlhttpRequest `@connect` enforcement (host-side, authoritative).
/// Patterns: `*` (any), `self` (same host as the page), a bare domain
/// (matches it and subdomains), or `*.domain`. No @connect = deny all.
pub fn connect_allowed(connects: &[String], target_url: &str, page_url: &str) -> bool {
    let Some(host) = host_of(target_url) else {
        // data:/blob: fetches are same-origin by construction.
        return target_url.starts_with("data:") || target_url.starts_with("blob:");
    };
    for c in connects {
        let c = c.trim().to_lowercase();
        if c == "*" {
            return true;
        }
        if c == "self" {
            if host_of(page_url).as_deref() == Some(host.as_str()) {
                return true;
            }
            continue;
        }
        let c = c.strip_prefix("*.").unwrap_or(&c);
        if host == c || host.ends_with(&format!(".{c}")) {
            return true;
        }
    }
    false
}

// ------------------------------------------------------------------- store

fn default_true() -> bool {
    true
}

pub const MAX_SCRIPTS: usize = 500;
pub const MAX_STORAGE_KEYS: usize = 2000;
pub const MAX_STORAGE_VALUE_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserScript {
    pub id: String,
    pub source: String,
    pub meta: Metadata,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub origin: String,
    pub installed_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    /// GM storage, authoritative on the host.
    #[serde(default)]
    pub storage: BTreeMap<String, serde_json::Value>,
    /// Fetched @require bodies, keyed by URL (filled by the host).
    #[serde(default)]
    pub requires_cache: BTreeMap<String, String>,
    /// Fetched @resource bodies: name -> (mime-ish text content).
    #[serde(default)]
    pub resources_cache: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptStore {
    pub scripts: Vec<UserScript>,
}

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn new_script_id() -> String {
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("script-{:x}-{n}", now_ms())
}

impl UserScript {
    pub fn from_source(source: &str, origin: &str) -> Result<Self, String> {
        let meta = parse_metadata(source)
            .ok_or_else(|| "No ==UserScript== block found.".to_string())?;
        if meta.name.trim().is_empty() {
            return Err("The script has no @name.".to_string());
        }
        let now = now_ms();
        Ok(UserScript {
            id: new_script_id(),
            source: source.to_string(),
            meta,
            enabled: true,
            origin: origin.to_string(),
            installed_ms: now,
            updated_ms: now,
            last_error: None,
            run_count: 0,
            storage: BTreeMap::new(),
            requires_cache: BTreeMap::new(),
            resources_cache: BTreeMap::new(),
        })
    }
    pub fn identity(&self) -> (String, String) {
        (
            self.meta.namespace.clone().unwrap_or_default(),
            self.meta.name.clone(),
        )
    }
    pub fn matches(&self, url: &str, is_main_frame: bool) -> bool {
        self.enabled && url_matches(&self.meta, url, is_main_frame)
    }
    pub fn set_value(&mut self, key: &str, value: serde_json::Value) -> Result<(), String> {
        if key.is_empty() || key.len() > 512 {
            return Err("value name too long".into());
        }
        let size = serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0);
        if size > MAX_STORAGE_VALUE_BYTES {
            return Err("value too large".into());
        }
        if !self.storage.contains_key(key) && self.storage.len() >= MAX_STORAGE_KEYS {
            return Err("storage is full".into());
        }
        self.storage.insert(key.to_string(), value);
        Ok(())
    }
}

impl ScriptStore {
    /// Install (or update, when namespace+name already exist).
    /// Returns the script id.
    pub fn install(&mut self, source: &str, origin: &str) -> Result<String, String> {
        let mut fresh = UserScript::from_source(source, origin)?;
        let ident = fresh.identity();
        if let Some(existing) = self.scripts.iter_mut().find(|s| s.identity() == ident) {
            let id = existing.id.clone();
            let storage = std::mem::take(&mut existing.storage);
            let enabled = existing.enabled;
            fresh.id = id.clone();
            fresh.storage = storage;
            fresh.enabled = enabled;
            fresh.installed_ms = existing.installed_ms;
            fresh.requires_cache.clear();
            fresh.resources_cache.clear();
            fresh.updated_ms = now_ms();
            *existing = fresh;
            return Ok(id);
        }
        if self.scripts.len() >= MAX_SCRIPTS {
            return Err("Too many scripts.".into());
        }
        let id = fresh.id.clone();
        self.scripts.push(fresh);
        Ok(id)
    }
    pub fn get(&self, id: &str) -> Option<&UserScript> {
        self.scripts.iter().find(|s| s.id == id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut UserScript> {
        self.scripts.iter_mut().find(|s| s.id == id)
    }
    pub fn remove(&mut self, id: &str) {
        self.scripts.retain(|s| s.id != id);
    }
    pub fn matching(&self, url: &str, is_main_frame: bool) -> Vec<&UserScript> {
        self.scripts
            .iter()
            .filter(|s| s.matches(url, is_main_frame))
            .collect()
    }
    pub fn touch_run(&mut self, id: &str) {
        if let Some(s) = self.get_mut(id) {
            s.run_count = s.run_count.saturating_add(1);
            s.last_error = None;
        }
    }
    pub fn record_error(&mut self, id: &str, err: &str) {
        if let Some(s) = self.get_mut(id) {
            let mut e = err.to_string();
            e.truncate(500);
            s.last_error = Some(e);
        }
    }
}

/// Built-in scripts, pre-installed on first run. All deletable.
pub fn builtin_scripts() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Force selectable text",
            r#"// ==UserScript==
// @name         Chroma: Force selectable text
// @namespace   chroma.builtins
// @version     1.0
// @description Let text be selected everywhere. A stand-in for the
// @description same idea in extensions like "Absolute Enable Right Click".
// @match       *://*/*
// @grant       GM_addStyle
// @run-at      document-start
// ==/UserScript==
(function() {
  'use strict';
  GM_addStyle('* { -webkit-user-select: text !important; user-select: text !important; }');
})();
"#,
        ),
        (
            "Dark pages: soften pure white",
            r#"// ==UserScript==
// @name         Chroma: Soften pure-white pages in dark mode
// @namespace   chroma.builtins
// @version     1.0
// @description Only applies on pages without a dark scheme by toning
// @description the background down slightly.
// @match       *://*/*
// @grant       GM_addStyle
// @run-at      document-start
// ==/UserScript==
(function() {
  'use strict';
  if (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches) {
    GM_addStyle('html { filter: brightness(0.92) contrast(0.96); }');
  }
})();
"#,
        ),
        (
            "Spotify: mute ad breaks",
            r#"// ==UserScript==
// @name         Chroma: Spotify ad mute
// @namespace   chroma.builtins
// @version     1.0
// @description  Mutes audio during Spotify ad breaks; music resumes
// @description  unmuted. Best effort: ad markup changes may require
// @description  an update to this script.
// @match       *://open.spotify.com/*
// @grant       none
// @run-at      document-idle
// ==/UserScript==
(function() {
  'use strict';
  var saved = new Map();
  var adOn = false;
  function media() { return document.querySelectorAll('audio'); }
  function isAd() {
    if (document.querySelector('[aria-label="Advertisement" i], [data-testid="ad-title"], [class*="ad-interruption" i]')) return true;
    var t = '';
    try { t = (document.body && document.body.innerText || '').slice(0, 4000); } catch (e) {}
    return /advertisement/i.test(t);
  }
  function apply() {
    var now = isAd();
    if (now === adOn) return;
    adOn = now;
    media().forEach(function(m) {
      if (now) { saved.set(m, m.volume); m.muted = true; }
      else if (saved.has(m)) { m.muted = false; m.volume = saved.get(m); saved.delete(m); }
    });
  }
  setInterval(apply, 300);
  new MutationObserver(apply).observe(document.documentElement, { childList: true, subtree: true });
})();
"#,
        ),
    ]
}

// ---------------------------------------------------------- bridge crypto

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            b'=' => Some(0),
            _ => None,
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        let n = chunk.iter().try_fold(0u32, |acc, &c| val(c).map(|v| (acc << 6) | v))?;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

fn xor_bytes(data: &[u8], key: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return data.to_vec();
    }
    data.iter().enumerate().map(|(i, b)| b ^ key[i % key.len()]).collect()
}

/// Obfuscate a JSON payload for the page-visible postMessage bus.
pub fn obfuscate(json: &str, key: &[u8]) -> String {
    b64_encode(&xor_bytes(json.as_bytes(), key))
}

pub fn deobfuscate(b64: &str, key: &[u8]) -> Option<String> {
    let bytes = b64_decode(b64)?;
    let plain = xor_bytes(&bytes, key);
    String::from_utf8(plain).ok()
}

/// SplitMix64 PRNG stream for per-injection channel material.
pub struct ChannelRng(u64);

impl ChannelRng {
    pub fn new(seed: u64) -> Self {
        ChannelRng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn hex(&mut self, bytes: usize) -> String {
        let mut s = String::with_capacity(bytes * 2);
        let mut need = bytes;
        while need > 0 {
            let mut v = self.next_u64();
            for _ in 0..8 {
                if need == 0 {
                    break;
                }
                s.push_str(&format!("{:02x}", (v & 0xff) as u8));
                v >>= 8;
                need -= 1;
            }
        }
        s
    }
    /// (kid, nonce, key)
    pub fn channel(&mut self) -> (String, String, Vec<u8>) {
        let kid = self.hex(6);
        let nonce = self.hex(16);
        let mut key = Vec::with_capacity(32);
        let mut need = 32;
        while need > 0 {
            let mut v = self.next_u64();
            for _ in 0..8 {
                if need == 0 {
                    break;
                }
                key.push((v & 0xff) as u8);
                v >>= 8;
                need -= 1;
            }
        }
        (kid, nonce, key)
    }
}

// ------------------------------------------------------------- GM shim JS

#[derive(Clone, Debug)]
pub struct InjectContext {
    pub script_id: String,
    pub nonce: String,
    pub kid: String,
    pub key: Vec<u8>,
    /// name -> (text content, mime)
    pub resources: BTreeMap<String, (String, String)>,
    /// The script's current storage snapshot (legacy sync reads).
    pub values: serde_json::Value,
}

/// Build the JS to evaluate in the page. `@grant none` and `@unwrap`
/// run the source raw; everything else gets the GM shim + closure.
pub fn build_injection(source: &str, meta: &Metadata, ctx: &InjectContext) -> String {
    if meta.grant_none() || meta.unwrap {
        return format!("/* Chroma userscript (no GM sandbox) */\n{source}");
    }
    // @require bodies first, in order.
    let mut requires = String::new();
    requires.push_str("/* @require libraries */\n");
    // The host substitutes fetched requires via ctx-independent path:
    // requires are appended by the caller through `requiress` param in
    // effect by prepending them into `source` before calling as needed.
    // Here we only wrap; the caller composes source accordingly.
    let info = gm_info_json(meta, ctx);
    let resources_json = serde_json::json!(ctx
        .resources
        .iter()
        .map(|(n, (text, mime))| (n.clone(), serde_json::json!({"text": text, "mime": mime})))
        .collect::<BTreeMap<_, _>>())
    .to_string();
    let values_json = ctx.values.to_string();
    let key_json = serde_json::json!(ctx.key).to_string();
    let shim = SHIM_JS
        .replace("__ORIEL_NONCE_JSON__", &serde_json::Value::String(ctx.nonce.clone()).to_string())
        .replace("__ORIEL_KID_JSON__", &serde_json::Value::String(ctx.kid.clone()).to_string())
        .replace("__ORIEL_KEY_JSON__", &key_json)
        .replace("__ORIEL_INFO_JSON__", &info)
        .replace("__ORIEL_RESOURCES_JSON__", &resources_json)
        .replace("__ORIEL_VALUES_JSON__", &values_json)
        .replace("__ORIEL_SCRIPT_ID_JSON__", &serde_json::Value::String(ctx.script_id.clone()).to_string());
    format!(
        "{requires}{shim}\ntry {{\n{source}\n}} catch (e) {{ console.error('[Chroma userscript]', e); }}\n"
    )
}

pub fn gm_info_json(meta: &Metadata, ctx: &InjectContext) -> String {
    let mut resource_obj = serde_json::Map::new();
    for (name, url) in &meta.resources {
        resource_obj.insert(name.clone(), serde_json::Value::String(url.clone()));
    }
    serde_json::json!({
        "scriptHandler": "Chroma",
        "version": "0.2.0",
        "injectInto": "page",
        "script": {
            "name": meta.name,
            "namespace": meta.namespace.clone().unwrap_or_default(),
            "version": meta.version.clone().unwrap_or_default(),
            "description": meta.description.clone().unwrap_or_default(),
            "author": meta.author.clone().unwrap_or_default(),
            "icon": meta.icon.clone().unwrap_or_default(),
            "license": meta.license.clone().unwrap_or_default(),
            "includes": meta.includes,
            "matches": meta.matches,
            "excludes": meta.excludes,
            "excludeMatches": meta.exclude_matches,
            "grant": meta.grants,
            "require": meta.requires,
            "resource": resource_obj,
            "run-at": meta.run_at.as_str(),
            "noframes": meta.noframes,
            "id": ctx.script_id,
        },
        "scriptMetaStr": meta.meta_str,
    })
    .to_string()
}

const SHIM_JS: &str = r#"/* Chroma userscript bridge */
(function () {
  var NONCE = __ORIEL_NONCE_JSON__;
  var KID = __ORIEL_KID_JSON__;
  var KEY = __ORIEL_KEY_JSON__;
  var INFO = __ORIEL_INFO_JSON__;
  var RES = __ORIEL_RESOURCES_JSON__;
  var VALUES = __ORIEL_VALUES_JSON__ || {};
  var SCRIPT_ID = __ORIEL_SCRIPT_ID_JSON__;
  var guardKey = '__oriel_injected_' + SCRIPT_ID;
  if (window[guardKey]) return;
  window[guardKey] = true;

  function __xor(bytes) {
    var out = new Uint8Array(bytes.length);
    for (var i = 0; i < bytes.length; i++) out[i] = bytes[i] ^ KEY[i % KEY.length];
    return out;
  }
  function __enc(json) {
    var bytes = new TextEncoder().encode(json);
    var x = __xor(bytes);
    var bin = '';
    for (var i = 0; i < x.length; i++) bin += String.fromCharCode(x[i]);
    return 'ORL1:' + KID + ':' + btoa(bin);
  }
  function __dec(s) {
    var bin = atob(s.slice(s.indexOf(':', 5) + 1));
    var bytes = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return new TextDecoder().decode(__xor(bytes));
  }

  var __pending = new Map();
  var __vcl = new Map();
  var __xhr = new Map();
  var __menu = new Map();
  var __notif = new Map();
  var __seq = 0;
  var __xid = 0;

  function __send(payload) {
    var s = __enc(JSON.stringify(payload));
    try {
      if (window.rustCef && window.rustCef.postMessage) { window.rustCef.postMessage(s); return; }
    } catch (e) {}
    window.postMessage(s, '*');
  }
  function __call(call, args) {
    return new Promise(function (resolve, reject) {
      var id = ++__seq;
      __pending.set(id, { resolve: resolve, reject: reject });
      __send({ __oriel: 1, nonce: NONCE, id: id, call: call, args: args || [] });
      setTimeout(function () {
        if (__pending.has(id)) { __pending.delete(id); reject(new Error('Chroma userscript bridge timed out')); }
      }, 30000);
    });
  }
  function __push(payload) {
    __send(payload);
  }

  window.addEventListener('message', function (e) {
    var d = e.data;
    if (typeof d !== 'string' || d.indexOf('ORL1R:') !== 0) return;
    var m;
    try { m = JSON.parse(__dec(d)); } catch (err) { return; }
    if (!m || m.nonce !== NONCE) return;
    if (m.reply) {
      var p = __pending.get(m.id);
      if (p) {
        __pending.delete(m.id);
        if (m.ok) p.resolve(m.value); else p.reject(new Error(m.error || 'GM error'));
      }
      return;
    }
    if (m.kind === 'valuechange') {
      if (m.newValue === null || m.newValue === undefined) delete VALUES[m.name];
      else VALUES[m.name] = m.newValue;
      var cb = __vcl.get(m.listener);
      if (cb) { try { cb(m.name, m.oldValue, m.newValue, !!m.remote); } catch (err) {} }
    } else if (m.kind === 'xhr' || m.kind === 'download') {
      var x = __xhr.get(m.xid);
      if (x) {
        var h = x.handlers;
        var r = m.response || {};
        if (m.kind === 'download') {
          if (m.event === 'load') { if (h.onload) h.onload(r); if (h.onloadend) h.onloadend(r); }
          else { if (h.onerror) h.onerror(r); if (h.onloadend) h.onloadend(r); }
        } else if (m.event === 'load') {
          if (h.onload) h.onload(r); if (h.onloadend) h.onloadend(r);
        } else if (m.event === 'error') {
          if (h.onerror) h.onerror(r); if (h.onerrorend) h.onerrorend(r);
        } else if (m.event === 'timeout') {
          if (h.ontimeout) h.ontimeout(r); if (h.ontimeoutend) h.ontimeoutend(r);
        } else if (m.event === 'abort') {
          if (h.onabort) h.onabort(r);
        } else if (m.event === 'progress') {
          if (h.onprogress) h.onprogress(r);
        }
        if (m.event === 'load' || m.event === 'error' || m.event === 'timeout' || m.event === 'abort') __xhr.delete(m.xid);
      }
    } else if (m.kind === 'menu') {
      var mcb = __menu.get(m.menuId);
      if (mcb) { try { mcb(); } catch (err) {} }
    } else if (m.kind === 'notification') {
      var ncb = __notif.get(m.notifId);
      if (ncb) { try { ncb(); } catch (err) {} }
      __notif.delete(m.notifId);
    }
  });

  function __getValueAsync(k) { return __call('getValue', [k]).then(function (r) { return r && r.found ? r.value : undefined; }); }
  function __setValue(k, v) {
    if (v === undefined) { delete VALUES[k]; } else { VALUES[k] = v; }
    return __call('setValue', [k, v === undefined ? null : v, v === undefined]);
  }

  var GM = {};
  GM.info = INFO;
  /* storage */
  GM.getValue = function (k) { return __getValueAsync(k); };
  GM.setValue = function (k, v) { return __setValue(k, v); };
  GM.deleteValue = function (k) { return __setValue(k, undefined); };
  GM.listValues = function () { return __call('listValues', []).then(function (r) { return (r && r.keys) || []; }); };
  GM.getValues = function (keys) {
    return __call('getValues', [keys || []]).then(function (r) {
      var out = {};
      if (r) { Object.keys(r).forEach(function (k) { if (r[k] && r[k].found) out[k] = r[k].value; }); }
      return out;
    });
  };
  GM.setValues = function (obj) {
    Object.keys(obj || {}).forEach(function (k) { VALUES[k] = obj[k]; });
    return __call('setValues', [obj || {}]);
  };
  GM.addValueChangeListener = function (name, cb) {
    return __call('addValueChangeListener', [name]).then(function (id) { __vcl.set(id, cb); return id; });
  };
  GM.removeValueChangeListener = function (id) {
    __vcl.delete(id);
    return __call('removeValueChangeListener', [id]);
  };
  /* network */
  GM.xmlHttpRequest = function (details) {
    details = details || {};
    var xid = ++__xid;
    __xhr.set(xid, { handlers: details });
    var payload = {
      method: (details.method || 'GET').toUpperCase(),
      url: String(details.url || ''),
      headers: details.headers || {},
      data: details.data !== undefined && details.data !== null ? String(details.data) : null,
      timeout: details.timeout || 0,
      responseType: details.responseType || 'text',
      anonymous: !!details.anonymous,
      fetch: !!details.fetch,
      user: details.user || '',
      password: details.password || '',
      context: details.context !== undefined ? details.context : null,
      overrideMimeType: details.overrideMimeType || ''
    };
    __call('xmlHttpRequest', [xid, payload]).catch(function (err) {
      var x = __xhr.get(xid);
      if (x && x.handlers.onerror) {
        try { x.handlers.onerror({ status: 0, statusText: String(err && err.message || err), responseText: '', finalUrl: payload.url, context: payload.context }); } catch (e) {}
      }
      __xhr.delete(xid);
    });
    return {
      abort: function () { __call('xmlHttpRequestAbort', [xid]).catch(function () {}); }
    };
  };
  GM.download = function (url, name, cb) {
    var handlers = {};
    if (typeof cb === 'function') handlers.onload = cb;
    else if (cb && typeof cb === 'object') handlers = cb;
    var xid = ++__xid;
    __xhr.set(xid, { handlers: handlers });
    __call('download', [xid, String(url || ''), String(name || '')]).catch(function (err) {
      var x = __xhr.get(xid);
      if (x && x.handlers.onerror) { try { x.handlers.onerror({ status: 0, statusText: String(err && err.message || err) }); } catch (e) {} }
      __xhr.delete(xid);
    });
    return { abort: function () {} };
  };
  /* tabs */
  GM.openInTab = function (url, opts) {
    var active = true;
    if (typeof opts === 'boolean') active = opts;
    else if (opts && typeof opts === 'object' && opts.active === false) active = false;
    return __call('openInTab', [String(url || ''), active]).then(function (id) {
      return { id: id, closed: false, focus: function () {}, close: function () {} };
    });
  };
  GM.getTab = function (id) { return __call('getTab', [id === undefined ? null : id]); };
  GM.saveTab = function (obj) { return __call('saveTab', [obj || {}]); };
  GM.getTabs = function () { return __call('getTabs', []); };
  GM.deleteTab = function () { return __call('deleteTab', []); };
  /* UIrails */
  GM.setClipboard = function (data, info) {
    var type = 'text/plain';
    if (typeof info === 'string') type = info;
    else if (info && info.type) type = info.type;
    return __call('setClipboard', [String(data), type]);
  };
  GM.notification = function (text, title, image, cb) {
    var nid = ++__xid;
    if (typeof image === 'function') { cb = image; }
    if (typeof cb === 'function') __notif.set(nid, cb);
    return __call('notification', [nid, String(text || ''), String(title || '')]);
  };
  GM.registerMenuCommand = function (name, cb, accessKey) {
    return __call('registerMenuCommand', [String(name || ''), accessKey ? String(accessKey) : '']).then(function (id) {
      __menu.set(id, cb);
      return id;
    });
  };
  GM.unregisterMenuCommand = function (id) {
    __menu.delete(id);
    return __call('unregisterMenuCommand', [id]);
  };
  /* resources */
  GM.getResourceText = function (name) {
    var r = RES[name];
    if (!r) throw new Error('No such resource: ' + name);
    return r.text;
  };
  GM.getResourceURL = function (name) {
    var r = RES[name];
    if (!r) throw new Error('No such resource: ' + name);
    var bin = unescape(encodeURIComponent(r.text));
    return 'data:' + (r.mime || 'text/plain') + ';base64,' + btoa(bin);
  };
  /* misc */
  GM.log = function () {
    var parts = Array.prototype.slice.call(arguments).map(function (a) {
      try { return typeof a === 'string' ? a : JSON.stringify(a); } catch (e) { return String(a); }
    });
    console.log('[Chroma userscript]', parts.join(' '));
    return __call('log', [parts.join(' ')]).catch(function () {});
  };
  GM.cookie = function () {
    return Promise.reject(new Error('GM_cookie is not available in Chroma yet'));
  };
  GM.webRequest = function (rules) { return __call('webRequest', [rules || []]); };
  GM.addStyle = function (css) {
    var s = document.createElement('style');
    s.textContent = css;
    (document.head || document.documentElement).appendChild(s);
    return s;
  };
  GM.addElement = function () {
    var tag, attrs, parent;
    if (arguments.length === 1) { tag = arguments[0]; attrs = {}; }
    else if (arguments.length === 2 && typeof arguments[0] === 'string') { tag = arguments[0]; attrs = arguments[1] || {}; }
    else { parent = arguments[0]; tag = arguments[1]; attrs = arguments[2] || {}; }
    var el = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) {
      if (k === 'textContent') el.textContent = attrs[k];
      else if (k === 'innerHTML') el.innerHTML = attrs[k];
      else el.setAttribute(k, attrs[k]);
    });
    (parent || document.body || document.documentElement).appendChild(el);
    return el;
  };

  window.GM = GM;
  window.GM_info = INFO;
  window.unsafeWindow = window;
  /* legacy globals (Tampermonkey returns promises for most; value reads
     are served from the injected snapshot for synchronous scripts) */
  window.GM_getValue = function (k, def) {
    if (Object.prototype.hasOwnProperty.call(VALUES, k)) return VALUES[k];
    __getValueAsync(k).then(function (v) { if (v !== undefined) VALUES[k] = v; }).catch(function () {});
    return def;
  };
  window.GM_setValue = function (k, v) { return __setValue(k, v); };
  window.GM_deleteValue = function (k) { return __setValue(k, undefined); };
  window.GM_listValues = function () { return GM.listValues(); };
  window.GM_getValues = function (keys) { return GM.getValues(keys); };
  window.GM_setValues = function (obj) { return GM.setValues(obj); };
  window.GM_addValueChangeListener = function (n, cb) { return GM.addValueChangeListener(n, cb); };
  window.GM_removeValueChangeListener = function (id) { return GM.removeValueChangeListener(id); };
  window.GM_xmlhttpRequest = function (d) { return GM.xmlHttpRequest(d); };
  window.GM_download = function (u, n, cb) { return GM.download(u, n, cb); };
  window.GM_openInTab = function (u, o) { return GM.openInTab(u, o); };
  window.GM_getTab = function (id) { return GM.getTab(id); };
  window.GM_saveTab = function (o) { return GM.saveTab(o); };
  window.GM_getTabs = function () { return GM.getTabs(); };
  window.GM_setClipboard = function (d, i) { return GM.setClipboard(d, i); };
  window.GM_notification = function (t, ti, im, cb) { return GM.notification(t, ti, im, cb); };
  window.GM_registerMenuCommand = function (n, cb, k) { return GM.registerMenuCommand(n, cb, k); };
  window.GM_unregisterMenuCommand = function (id) { return GM.unregisterMenuCommand(id); };
  window.GM_getResourceText = function (n) { return GM.getResourceText(n); };
  window.GM_getResourceURL = function (n) { return GM.getResourceURL(n); };
  window.GM_addStyle = function (css) { return GM.addStyle(css); };
  window.GM_addElement = function () { return GM.addElement.apply(null, arguments); };
  window.GM_log = function () { return GM.log.apply(null, arguments); };
  window.GM_cookie = function () { return GM.cookie.apply(null, arguments); };
  window.GM_webRequest = function (r) { return GM.webRequest(r); };
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"// ==UserScript==
// @name        Test Script
// @namespace   example.test
// @version     1.2
// @description Does things
// @match       https://*.example.com/*
// @include     *://legacy.example.org/*
// @exclude     *://example.com/private*
// @grant       GM_setValue
// @grant       GM_xmlhttpRequest
// @require     https://cdn.example.com/lib.js
// @resource    css https://example.com/s.css
// @connect     api.example.com
// @run-at      document-idle
// ==/UserScript==
console.log('hi');
"#;

    #[test]
    fn parse_sample() {
        let m = parse_metadata(SAMPLE).expect("meta");
        assert_eq!(m.name, "Test Script");
        assert_eq!(m.matches, vec!["https://*.example.com/*"]);
        assert_eq!(m.requires.len(), 1);
        assert_eq!(m.resources[0].0, "css");
        assert_eq!(m.run_at, RunAt::DocumentIdle);
        assert!(!m.grant_none());
    }

    #[test]
    fn matches_patterns() {
        let m = parse_metadata(SAMPLE).unwrap();
        assert!(url_matches(&m, "https://sub.example.com/page", true));
        assert!(url_matches(&m, "https://example.com/page", true));
        assert!(!url_matches(&m, "https://other.com/page", true));
        assert!(url_matches(&m, "http://legacy.example.org/x", false));
        assert!(!url_matches(&m, "https://example.com/private/1", true));
    }

    #[test]
    fn chrome_match_basics() {
        assert!(chrome_match("*://*/*", "https://a.b/c"));
        assert!(!chrome_match("*://*/*", "about:blank"));
        assert!(chrome_match("<all_urls>", "file:///tmp/x"));
        assert!(chrome_match("https://example.com/a*", "https://example.com/abc"));
        assert!(!chrome_match("https://example.com/a*", "https://example.com/b"));
    }

    #[test]
    fn connect_rules() {
        let connects = vec!["api.example.com".to_string(), "self".to_string()];
        assert!(connect_allowed(&connects, "https://api.example.com/v1", "https://site.com/"));
        assert!(connect_allowed(&connects, "https://deep.api.example.com/v1", "https://site.com/"));
        assert!(connect_allowed(&connects, "https://site.com/x", "https://site.com/"));
        assert!(!connect_allowed(&connects, "https://evil.com/", "https://site.com/"));
        assert!(!connect_allowed(&[], "https://api.example.com/", "https://site.com/"));
        assert!(connect_allowed(&[], "data:text/plain,hi", "https://site.com/"));
    }

    #[test]
    fn store_install_updates_by_identity() {
        let mut store = ScriptStore::default();
        let id1 = store.install(SAMPLE, "paste").unwrap();
        store.get_mut(&id1).unwrap().set_value("k", serde_json::json!(42)).unwrap();
        let id2 = store.install(SAMPLE, "paste").unwrap();
        assert_eq!(id1, id2);
        assert_eq!(store.scripts.len(), 1);
        assert_eq!(store.get(&id1).unwrap().storage["k"], serde_json::json!(42));
    }

    #[test]
    fn crypto_roundtrip() {
        let mut rng = ChannelRng::new(12345);
        let (kid, nonce, key) = rng.channel();
        assert_eq!(kid.len(), 12);
        assert_eq!(nonce.len(), 32);
        assert_eq!(key.len(), 32);
        let json = r#"{"__oriel":1,"nonce":"x","args":[1,"héllo"]}"#;
        let enc = obfuscate(json, &key);
        assert_eq!(deobfuscate(&enc, &key).as_deref(), Some(json));
        let other = vec![9u8; 32];
        assert_ne!(deobfuscate(&enc, &other).as_deref(), Some(json));
    }

    #[test]
    fn injection_shapes() {
        let m = parse_metadata(SAMPLE).unwrap();
        let mut rng = ChannelRng::new(7);
        let (kid, nonce, key) = rng.channel();
        let ctx = InjectContext {
            script_id: "s1".into(),
            nonce,
            kid,
            key,
            resources: BTreeMap::new(),
            values: serde_json::json!({}),
        };
        let js = build_injection("console.log(1);", &m, &ctx);
        assert!(js.contains("GM_xmlhttpRequest"));
        assert!(js.contains("window.GM_info"));
        // grant none -> raw
        let mut m2 = m.clone();
        m2.grants = vec!["none".into()];
        let raw = build_injection("RAW();", &m2, &ctx);
        assert!(raw.contains("RAW();") && !raw.contains("GM_xmlhttpRequest"));
    }

    #[test]
    fn b64_vectors() {
        assert_eq!(b64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(b64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_decode("").unwrap(), b"");
    }
}
