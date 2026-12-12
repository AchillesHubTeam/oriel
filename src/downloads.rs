//! Download manager engine.
//!
//! Segmented, multi-connection downloads over CEF URL requests:
//! - A probe (`Range: bytes=0-0`) learns total size, ETag and range
//!   support before any bytes are committed.
//! - Files split into segments; up to N connections fetch 8 MiB range
//!   chunks in parallel and write them at their offsets.
//! - Resume re-probes and validates ETag/size (`If-Range` on every
//!   chunk); a changed resource restarts cleanly.
//! - Per-chunk retry with exponential backoff and jitter.
//! - Queue: at most `max_concurrent` tasks active; order is list order.
//!
//! Servers without Range support fall back to the CEF built-in
//! downloader (driver decides via [`EngineEvent::ProbeNoRange`]),
//! except GM downloads, which use one capped request. See README.

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use cef_rs_gpui::url_request_contracts::{
    UrlRequestMethod, UrlRequestResponse, UrlRequestSpec, UrlRequestTarget,
};
use cef_rs_gpui::{Runtime, UrlRequestState, UrlRequestTicket};
use serde::{Deserialize, Serialize};

pub const CHUNK_MAX: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct DlSettings {
    pub max_concurrent: usize,
    pub connections: usize,
    pub segment_bytes: u64,
    pub max_retries: u32,
    pub retry_base_ms: u64,
    pub speed_limit_bps: u64,
}

impl DlSettings {
    pub fn from_prefs(p: &oriel_model::Prefs) -> Self {
        DlSettings {
            max_concurrent: (p.dl_max_concurrent.clamp(1, 16)) as usize,
            connections: (p.dl_connections.clamp(1, 16)) as usize,
            segment_bytes: (p.dl_segment_mb.clamp(1, 256) as u64) * 1024 * 1024,
            max_retries: p.dl_max_retries.min(50),
            retry_base_ms: (p.dl_retry_base_ms.clamp(100, 60_000)) as u64,
            speed_limit_bps: (p.dl_speed_limit_kbps as u64) * 1024,
        }
    }
}

impl Default for DlSettings {
    fn default() -> Self {
        DlSettings {
            max_concurrent: 3,
            connections: 4,
            segment_bytes: 8 * 1024 * 1024,
            max_retries: 5,
            retry_base_ms: 1000,
            speed_limit_bps: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DlState {
    Probing,
    Queued,
    Downloading,
    Paused,
    Complete,
    Failed,
    Cancelled,
}

impl DlState {
    pub fn label(&self) -> &'static str {
        match self {
            DlState::Probing => "Probing",
            DlState::Queued => "Queued",
            DlState::Downloading => "Downloading",
            DlState::Paused => "Paused",
            DlState::Complete => "Complete",
            DlState::Failed => "Failed",
            DlState::Cancelled => "Cancelled",
        }
    }
    pub fn is_active(&self) -> bool {
        matches!(self, DlState::Probing | DlState::Downloading)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DlSegment {
    pub start: u64,
    /// Exclusive.
    pub end: u64,
    pub done: u64,
    #[serde(skip)]
    pub ticket: Option<UrlRequestTicket>,
    #[serde(skip)]
    pub req_start: u64,
    #[serde(skip)]
    pub attempts: u32,
    #[serde(skip)]
    pub retry_at_ms: u64,
}

impl DlSegment {
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
    pub fn is_done(&self) -> bool {
        self.done >= self.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DlTask {
    pub id: String,
    pub url: String,
    pub name: String,
    pub path: PathBuf,
    pub state: DlState,
    pub total: u64,
    pub etag: String,
    pub last_modified: String,
    pub segments: Vec<DlSegment>,
    pub single_stream: bool,
    pub error: String,
    pub created_ms: u64,
    #[serde(skip)]
    pub probe_ticket: Option<UrlRequestTicket>,
    #[serde(skip)]
    pub probe_attempts: u32,
    #[serde(skip)]
    pub probe_retry_at_ms: u64,
    #[serde(skip)]
    pub validate_on_resume: bool,
    #[serde(skip)]
    pub speed_bps: f64,
    #[serde(skip)]
    pub sample_ms: u64,
    #[serde(skip)]
    pub sample_bytes: u64,
}

impl DlTask {
    pub fn done_bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.done).sum()
    }
    pub fn host(&self) -> String {
        oriel_model::host_of(&self.url).unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    /// Probe found Range support (or a complete small body). The driver
    /// cancels any linked CEF download.
    ProbeReady { id: String },
    /// Server has no Range support and the file is too large for one
    /// request. Driver falls back to the CEF built-in downloader.
    ProbeNoRange { id: String },
    /// Probe failed after retries. Driver falls back to CEF native.
    ProbeFailed { id: String, error: String },
    Completed { id: String },
}

pub struct DownloadEngine {
    pub tasks: Vec<DlTask>,
    seq: u64,
    dirty: bool,
    allowance: f64,
    last_tick_ms: u64,
}

impl Default for DownloadEngine {
    fn default() -> Self {
        DownloadEngine {
            tasks: Vec::new(),
            seq: 0,
            dirty: false,
            allowance: 0.0,
            last_tick_ms: 0,
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn backoff_ms(base: u64, attempt: u32, seed: u64) -> u64 {
    let shift = (attempt.saturating_sub(1)).min(5);
    let raw = base.saturating_mul(1u64 << shift).min(30_000);
    // jitter 0.75..=1.25
    let j = ((seed.wrapping_mul(2654435761) >> 16) % 1000) as u64;
    raw * (750 + j / 2) / 1000
}

fn header<'a>(resp: &'a UrlRequestResponse, name: &str) -> Option<&'a str> {
    resp.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Parse `bytes <start>-<end>/<total|*>`.
fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes ")?.trim();
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((
        start.trim().parse().ok()?,
        end.trim().parse().ok()?,
        total.trim().parse().ok(),
    ))
}

fn range_spec(url: &str, start: u64, end_incl: u64, etag: &str, max_resp: usize) -> UrlRequestSpec {
    let mut spec = UrlRequestSpec::get(UrlRequestTarget::DefaultProfile, url.to_string());
    spec.method = UrlRequestMethod::Get;
    spec.headers = vec![("Range".to_string(), format!("bytes={start}-{end_incl}"))];
    if !etag.is_empty() {
        spec.headers.push(("If-Range".to_string(), etag.to_string()));
    }
    spec.max_response_bytes = max_resp;
    spec.timeout_ms = 120_000;
    spec
}

impl DownloadEngine {
    pub fn add(&mut self, url: String, name: String, path: PathBuf) -> String {
        self.seq += 1;
        let id = format!("dl-{}-{now}", now_ms(), now = self.seq);
        self.tasks.push(DlTask {
            id: id.clone(),
            url,
            name,
            path,
            state: DlState::Probing,
            total: 0,
            etag: String::new(),
            last_modified: String::new(),
            segments: Vec::new(),
            single_stream: false,
            error: String::new(),
            created_ms: now_ms(),
            probe_ticket: None,
            probe_attempts: 0,
            probe_retry_at_ms: 0,
            validate_on_resume: false,
            speed_bps: 0.0,
            sample_ms: 0,
            sample_bytes: 0,
        });
        self.dirty = true;
        id
    }

    pub fn task(&self, id: &str) -> Option<&DlTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn take_dirty(&mut self) -> bool {
        let d = self.dirty;
        self.dirty = false;
        d
    }

    fn cancel_tickets(task: &mut DlTask) {
        if let Some(t) = task.probe_ticket.take() {
            t.cancel();
        }
        for s in &mut task.segments {
            if let Some(t) = s.ticket.take() {
                t.cancel();
            }
        }
    }

    pub fn pause(&mut self, id: &str) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            if t.state.is_active() || t.state == DlState::Queued {
                Self::cancel_tickets(t);
                t.state = DlState::Paused;
                t.speed_bps = 0.0;
                self.dirty = true;
            }
        }
    }

    pub fn pause_all(&mut self) {
        let ids: Vec<String> = self.tasks.iter().map(|t| t.id.clone()).collect();
        for id in &ids {
            self.pause(id);
        }
    }

    pub fn resume(&mut self, id: &str) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            match t.state {
                DlState::Complete => {}
                DlState::Downloading | DlState::Probing => {}
                _ => {
                    t.state = DlState::Probing;
                    t.validate_on_resume = !t.segments.is_empty();
                    t.error.clear();
                    self.dirty = true;
                }
            }
        }
    }

    pub fn resume_all(&mut self) {
        let ids: Vec<String> = self.tasks.iter().map(|t| t.id.clone()).collect();
        for id in &ids {
            self.resume(id);
        }
    }

    pub fn cancel(&mut self, id: &str) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            if t.state != DlState::Complete {
                Self::cancel_tickets(t);
                t.state = DlState::Cancelled;
                t.speed_bps = 0.0;
                self.dirty = true;
            }
        }
    }

    pub fn remove(&mut self, id: &str) {
        if let Some(pos) = self.tasks.iter().position(|t| t.id == id) {
            Self::cancel_tickets(&mut self.tasks[pos]);
            self.tasks.remove(pos);
            self.dirty = true;
        }
    }

    pub fn retry(&mut self, id: &str) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            Self::cancel_tickets(t);
            for s in &mut t.segments {
                s.attempts = 0;
                s.retry_at_ms = 0;
            }
            t.probe_attempts = 0;
            t.probe_retry_at_ms = 0;
            t.state = DlState::Probing;
            t.validate_on_resume = !t.segments.is_empty();
            t.error.clear();
            t.speed_bps = 0.0;
            self.dirty = true;
        }
    }

    pub fn move_task(&mut self, id: &str, dir: i32) {
        if let Some(pos) = self.tasks.iter().position(|t| t.id == id) {
            let npos = (pos as i32 + dir).clamp(0, self.tasks.len() as i32 - 1).max(0) as usize;
            if npos != pos {
                let t = self.tasks.remove(pos);
                self.tasks.insert(npos, t);
                self.dirty = true;
            }
        }
    }

    pub fn cancel_all_tickets(&mut self) {
        for t in &mut self.tasks {
            Self::cancel_tickets(t);
        }
    }

    fn build_segments(task: &mut DlTask, settings: &DlSettings) {
        task.segments.clear();
        if task.total == 0 {
            return;
        }
        let seg = settings.segment_bytes.max(1024 * 1024);
        let mut start = 0u64;
        while start < task.total {
            let end = (start + seg).min(task.total);
            task.segments.push(DlSegment {
                start,
                end,
                done: 0,
                ticket: None,
                req_start: 0,
                attempts: 0,
                retry_at_ms: 0,
            });
            start = end;
        }
    }

    fn prepare_file(task: &DlTask) -> Result<(), String> {
        if let Some(parent) = task.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create folder: {e}"))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(&task.path)
            .map_err(|e| format!("open file: {e}"))?;
        if !task.single_stream && task.total > 0 {
            f.set_len(task.total)
                .map_err(|e| format!("size file: {e}"))?;
        }
        Ok(())
    }

    fn write_at(task: &DlTask, offset: u64, body: &[u8]) -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&task.path)
            .map_err(|e| format!("open file: {e}"))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek: {e}"))?;
        f.write_all(body).map_err(|e| format!("write: {e}"))?;
        Ok(())
    }

    /// One engine step. Called from the driver loop.
    pub fn tick(&mut self, rt: &Runtime, settings: &DlSettings, now: u64) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        if rt.state() != cef_rs_gpui::contracts::RuntimeState::Ready {
            return events;
        }
        if self.last_tick_ms == 0 {
            self.last_tick_ms = now;
        }
        let dt_ms = now.saturating_sub(self.last_tick_ms).max(1);
        self.last_tick_ms = now;
        if settings.speed_limit_bps > 0 {
            self.allowance += settings.speed_limit_bps as f64 * (dt_ms as f64 / 1000.0);
            let cap = (settings.speed_limit_bps as f64) * 2.0;
            if self.allowance > cap {
                self.allowance = cap;
            }
        } else {
            self.allowance = f64::INFINITY;
        }

        // Promote queued tasks while slots are free.
        let mut active = self.tasks.iter().filter(|t| t.state.is_active()).count();
        for t in &mut self.tasks {
            if active >= settings.max_concurrent {
                break;
            }
            if t.state == DlState::Queued {
                t.state = DlState::Probing;
                active += 1;
                self.dirty = true;
            }
        }

        for ti in 0..self.tasks.len() {
            self.tick_task(rt, settings, now, ti, &mut events);
        }
        events
    }

    fn tick_task(
        &mut self,
        rt: &Runtime,
        settings: &DlSettings,
        now: u64,
        ti: usize,
        events: &mut Vec<EngineEvent>,
    ) {
        // Probe phase.
        if self.tasks[ti].state == DlState::Probing {
            self.tick_probe(rt, settings, now, ti, events);
            if self.tasks[ti].state == DlState::Probing {
                return;
            }
        }
        if self.tasks[ti].state != DlState::Downloading {
            return;
        }

        // Poll in-flight chunk tickets.
        let mut task_failed: Option<String> = None;
        let mut all_done = true;
        for si in 0..self.tasks[ti].segments.len() {
            let seg_done = {
                let s = &self.tasks[ti].segments[si];
                s.is_done()
            };
            if seg_done {
                continue;
            }
            all_done = false;
            let ticket = self.tasks[ti].segments[si].ticket.clone();
            let Some(ticket) = ticket else { continue };
            match ticket.poll() {
                UrlRequestState::Pending(_) => {}
                UrlRequestState::Completed(resp) => {
                    self.tasks[ti].segments[si].ticket = None;
                    match self.on_chunk_done(ti, si, &resp, now) {
                        Ok(()) => {
                            self.tasks[ti].segments[si].attempts = 0;
                            self.dirty = true;
                        }
                        Err(msg) => {
                            if task_failed.is_none() {
                                task_failed = Some(msg);
                            }
                        }
                    }
                }
                UrlRequestState::Failed(err) => {
                    self.tasks[ti].segments[si].ticket = None;
                    let attempt = {
                        let s = &mut self.tasks[ti].segments[si];
                        s.attempts += 1;
                        s.attempts
                    };
                    if attempt > settings.max_retries {
                        if task_failed.is_none() {
                            task_failed = Some(format!("{err:?}"));
                        }
                    } else {
                        let delay = backoff_ms(settings.retry_base_ms, attempt, now ^ (si as u64));
                        self.tasks[ti].segments[si].retry_at_ms = now + delay;
                    }
                }
            }
        }

        if let Some(msg) = task_failed {
            let t = &mut self.tasks[ti];
            Self::cancel_tickets(t);
            t.state = DlState::Failed;
            t.error = msg;
            t.speed_bps = 0.0;
            self.dirty = true;
            return;
        }

        if all_done && !self.tasks[ti].segments.is_empty() {
            let t = &mut self.tasks[ti];
            t.state = DlState::Complete;
            t.speed_bps = 0.0;
            self.dirty = true;
            events.push(EngineEvent::Completed { id: t.id.clone() });
            return;
        }

        // Speed sampling.
        {
            let t = &mut self.tasks[ti];
            if t.sample_ms == 0 {
                t.sample_ms = now;
                t.sample_bytes = t.done_bytes();
            } else if now > t.sample_ms {
                let inst = (t.done_bytes().saturating_sub(t.sample_bytes)) as f64
                    / ((now - t.sample_ms) as f64 / 1000.0);
                t.speed_bps = t.speed_bps * 0.7 + inst * 0.3;
                t.sample_ms = now;
                t.sample_bytes = t.done_bytes();
            }
        }

        // Issue new chunk requests.
        let inflight = self.tasks[ti].segments.iter().filter(|s| s.ticket.is_some()).count();
        if inflight >= settings.connections {
            return;
        }
        let mut issued = inflight;
        for si in 0..self.tasks[ti].segments.len() {
            if issued >= settings.connections {
                break;
            }
            if self.tasks[ti].segments[si].ticket.is_some() || self.tasks[ti].segments[si].is_done() {
                continue;
            }
            if now < self.tasks[ti].segments[si].retry_at_ms {
                continue;
            }
            let s = &self.tasks[ti].segments[si];
            let remaining = s.len() - s.done;
            let mut want = remaining.min(CHUNK_MAX);
            if settings.speed_limit_bps > 0 {
                if self.allowance < 64.0 * 1024.0 {
                    break;
                }
                let mut allowed = self.allowance as u64;
                allowed -= allowed % (64 * 1024);
                want = want.min(allowed.max(64 * 1024));
            }
            let single = self.tasks[ti].single_stream;
            let url = self.tasks[ti].url.clone();
            let etag = self.tasks[ti].etag.clone();
            let req_start = if single { 0 } else { s.start + s.done };
            let spec = if single {
                let mut sp = UrlRequestSpec::get(UrlRequestTarget::DefaultProfile, url);
                sp.max_response_bytes = 16 * 1024 * 1024;
                sp.timeout_ms = 120_000;
                sp
            } else {
                let end_incl = req_start + want - 1;
                range_spec(&url, req_start, end_incl, &etag, want as usize)
            };
            match rt.start_url_request(spec) {
                Ok(ticket) => {
                    if settings.speed_limit_bps > 0 {
                        self.allowance -= want as f64;
                    }
                    let seg = &mut self.tasks[ti].segments[si];
                    seg.ticket = Some(ticket);
                    seg.req_start = req_start;
                    issued += 1;
                }
                Err(e) => {
                    let seg = &mut self.tasks[ti].segments[si];
                    seg.attempts += 1;
                    let attempt = seg.attempts;
                    if attempt > settings.max_retries {
                        let t = &mut self.tasks[ti];
                        Self::cancel_tickets(t);
                        t.state = DlState::Failed;
                        t.error = format!("{e:?}");
                        t.speed_bps = 0.0;
                        self.dirty = true;
                    } else {
                        seg.retry_at_ms = now + backoff_ms(settings.retry_base_ms, attempt, now);
                    }
                    break;
                }
            }
        }
    }

    fn on_chunk_done(&mut self, ti: usize, si: usize, resp: &UrlRequestResponse, now: u64) -> Result<(), String> {
        let _ = now;
        let status = resp.http_status.unwrap_or(0);
        let single = self.tasks[ti].single_stream;
        if single {
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            if resp.body.is_empty() && self.tasks[ti].total > 0 {
                return Err("empty response".to_string());
            }
            let path_task = self.tasks[ti].clone_path();
            Self::write_at(path_task, 0, &resp.body)?;
            let t = &mut self.tasks[ti];
            t.total = resp.body.len() as u64;
            if !t.segments.is_empty() {
                t.segments[0].end = t.total;
                t.segments[0].done = t.total;
            }
            return Ok(());
        }
        if status == 200 {
            return Err("server stopped honoring Range".to_string());
        }
        if status != 206 {
            return Err(format!("HTTP {status}"));
        }
        let req_start = self.tasks[ti].segments[si].req_start;
        if let Some(cr) = header(resp, "Content-Range") {
            if let Some((start, _, _)) = parse_content_range(cr) {
                if start != req_start {
                    return Err("range mismatch".to_string());
                }
            }
        }
        let seg = &self.tasks[ti].segments[si];
        if seg.done + (resp.body.len() as u64) > seg.len() {
            return Err("segment overflow".to_string());
        }
        let path_task = self.tasks[ti].clone_path();
        Self::write_at(path_task, req_start, &resp.body)?;
        self.tasks[ti].segments[si].done += resp.body.len() as u64;
        Ok(())
    }

    fn tick_probe(
        &mut self,
        rt: &Runtime,
        settings: &DlSettings,
        now: u64,
        ti: usize,
        events: &mut Vec<EngineEvent>,
    ) {
        let task = &mut self.tasks[ti];
        if task.probe_ticket.is_none() {
            if now < task.probe_retry_at_ms {
                return;
            }
            if task.single_stream {
                // GM single-stream: no probe needed.
                task.state = DlState::Downloading;
                task.segments = vec![DlSegment {
                    start: 0,
                    end: u64::MAX / 2,
                    done: 0,
                    ticket: None,
                    req_start: 0,
                    attempts: 0,
                    retry_at_ms: 0,
                }];
                let id = task.id.clone();
                events.push(EngineEvent::ProbeReady { id });
                return;
            }
            let etag = if task.validate_on_resume { task.etag.clone() } else { String::new() };
            let spec = range_spec(&task.url, 0, 0, &etag, 1024 * 1024);
            match rt.start_url_request(spec) {
                Ok(ticket) => {
                    self.tasks[ti].probe_ticket = Some(ticket);
                }
                Err(e) => {
                    self.probe_failed(ti, settings, now, events, format!("{e:?}"));
                }
            }
            return;
        }
        let ticket = self.tasks[ti].probe_ticket.clone().expect("checked");
        match ticket.poll() {
            UrlRequestState::Pending(_) => {}
            UrlRequestState::Failed(err) => {
                self.tasks[ti].probe_ticket = None;
                if matches!(err, cef_rs_gpui::url_request_contracts::UrlRequestError::ResponseTooLarge) {
                    // No Range support and file exceeds the probe cap.
                    let id = self.tasks[ti].id.clone();
                    let t = &mut self.tasks[ti];
                    t.state = DlState::Failed;
                    t.error = "server does not support Range".to_string();
                    self.dirty = true;
                    events.push(EngineEvent::ProbeNoRange { id });
                } else {
                    self.probe_failed(ti, settings, now, events, format!("{err:?}"));
                }
            }
            UrlRequestState::Completed(resp) => {
                self.tasks[ti].probe_ticket = None;
                self.on_probe_done(ti, settings, &resp, events);
            }
        }
    }

    fn probe_failed(&mut self, ti: usize, settings: &DlSettings, now: u64, events: &mut Vec<EngineEvent>, msg: String) {
        let attempt = {
            let t = &mut self.tasks[ti];
            t.probe_attempts += 1;
            t.probe_attempts
        };
        if attempt > settings.max_retries {
            let t = &mut self.tasks[ti];
            t.state = DlState::Failed;
            t.error = msg.clone();
            t.speed_bps = 0.0;
            self.dirty = true;
            let id = t.id.clone();
            events.push(EngineEvent::ProbeFailed { id, error: msg });
        } else {
            self.tasks[ti].probe_retry_at_ms =
                now + backoff_ms(settings.retry_base_ms, attempt, now ^ 0xD10);
        }
    }

    fn on_probe_done(&mut self, ti: usize, settings: &DlSettings, resp: &UrlRequestResponse, events: &mut Vec<EngineEvent>) {
        let status = resp.http_status.unwrap_or(0);
        let etag = header(resp, "ETag").unwrap_or("").to_string();
        let last_mod = header(resp, "Last-Modified").unwrap_or("").to_string();
        let cr_total = header(resp, "Content-Range")
            .and_then(parse_content_range)
            .and_then(|(_, _, total)| total);

        if status == 206 {
            let Some(total) = cr_total else {
                // Range accepted but total unknown: treat as no-range.
                let id = self.tasks[ti].id.clone();
                let t = &mut self.tasks[ti];
                t.state = DlState::Failed;
                t.error = "unknown size".to_string();
                self.dirty = true;
                events.push(EngineEvent::ProbeNoRange { id });
                return;
            };
            let t = &mut self.tasks[ti];
            let changed = t.validate_on_resume
                && !t.segments.is_empty()
                && (t.total != total
                    || (!etag.is_empty() && !t.etag.is_empty() && t.etag != etag)
                    || (etag.is_empty()
                        && !last_mod.is_empty()
                        && !t.last_modified.is_empty()
                        && t.last_modified != last_mod));
            t.total = total;
            if !etag.is_empty() {
                t.etag = etag;
            }
            if !last_mod.is_empty() {
                t.last_modified = last_mod;
            }
            t.probe_attempts = 0;
            t.validate_on_resume = false;
            if t.segments.is_empty() || changed {
                Self::build_segments(t, settings);
            }
            if let Err(e) = Self::prepare_file(t) {
                t.state = DlState::Failed;
                t.error = e;
                self.dirty = true;
                return;
            }
            t.state = DlState::Downloading;
            t.error.clear();
            t.sample_ms = 0;
            self.dirty = true;
            let id = t.id.clone();
            events.push(EngineEvent::ProbeReady { id });
            return;
        }

        if status == 200 {
            // Range ignored. If the whole body arrived, it is complete.
            let clen = header(resp, "Content-Length")
                .and_then(|v| v.trim().parse::<u64>().ok());
            if Some(resp.body.len() as u64) == clen || clen.is_none() && !resp.body.is_empty() {
                let t = &mut self.tasks[ti];
                t.single_stream = true;
                t.total = resp.body.len() as u64;
                t.segments = vec![DlSegment {
                    start: 0,
                    end: t.total,
                    done: t.total,
                    ticket: None,
                    req_start: 0,
                    attempts: 0,
                    retry_at_ms: 0,
                }];
                if let Err(e) = Self::prepare_file(t) {
                    t.state = DlState::Failed;
                    t.error = e;
                    self.dirty = true;
                    return;
                }
                let path_task = t.clone_path();
                if let Err(e) = Self::write_at(path_task, 0, &resp.body) {
                    t.state = DlState::Failed;
                    t.error = e;
                    self.dirty = true;
                    return;
                }
                t.state = DlState::Complete;
                t.probe_attempts = 0;
                self.dirty = true;
                let id = t.id.clone();
                events.push(EngineEvent::ProbeReady { id: id.clone() });
                events.push(EngineEvent::Completed { id });
                return;
            }
            let id = self.tasks[ti].id.clone();
            let t = &mut self.tasks[ti];
            t.state = DlState::Failed;
            t.error = "server does not support Range".to_string();
            self.dirty = true;
            events.push(EngineEvent::ProbeNoRange { id });
            return;
        }

        // HTTP errors on probe: retry engine, then fail.
        let msg = format!("HTTP {status}");
        self.probe_failed(ti, settings, now_ms(), events, msg);
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(&self.tasks).unwrap_or_else(|_| "[]".to_string());
        std::fs::write(path, json)
    }

    pub fn load(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(mut tasks) = serde_json::from_str::<Vec<DlTask>>(&text) else { return };
        for t in &mut tasks {
            if t.state.is_active() {
                t.state = DlState::Paused;
            }
            t.probe_ticket = None;
            t.speed_bps = 0.0;
            t.sample_ms = 0;
            for s in &mut t.segments {
                s.ticket = None;
                s.retry_at_ms = 0;
            }
        }
        self.tasks = tasks;
        self.seq = self.tasks.len() as u64;
    }
}

impl DlTask {
    fn clone_path(&self) -> &DlTask {
        self
    }
}

#[derive(Clone, Debug)]
pub struct DlTaskView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub host: String,
    pub path: PathBuf,
    pub state: DlState,
    pub total: u64,
    pub done: u64,
    pub speed_bps: f64,
    pub error: String,
}

impl DownloadEngine {
    pub fn snapshot(&self) -> Vec<DlTaskView> {
        self.tasks
            .iter()
            .map(|t| DlTaskView {
                id: t.id.clone(),
                name: t.name.clone(),
                url: t.url.clone(),
                host: t.host(),
                path: t.path.clone(),
                state: t.state.clone(),
                total: t.total,
                done: t.done_bytes(),
                speed_bps: t.speed_bps,
                error: t.error.clone(),
            })
            .collect()
    }

    pub fn active_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.state == DlState::Downloading).count()
    }
}

/// Pick a non-conflicting path for `name` inside `dir`.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    let safe = safe.trim().trim_matches('.').to_string();
    let safe = if safe.is_empty() { "download".to_string() } else { safe };
    let candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 10 => (s.to_string(), format!(".{e}")),
        _ => (safe.clone(), String::new()),
    };
    for i in 1..1000 {
        let c = dir.join(format!("{stem} ({i}){ext}"));
        if !c.exists() {
            return c;
        }
    }
    candidate
}

pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn fmt_speed(bps: f64) -> String {
    if bps < 1.0 {
        return "0 B/s".to_string();
    }
    format!("{}/s", fmt_bytes(bps as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_parse() {
        assert_eq!(parse_content_range("bytes 0-0/1234"), Some((0, 0, Some(1234))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, 9, None)));
    }

    #[test]
    fn segments_cover_total() {
        let s = DlSettings { segment_bytes: 10, ..Default::default() };
        let mut e = DownloadEngine::default();
        let id = e.add("https://x.test/f".into(), "f".into(), PathBuf::from("f.bin"));
        let t = e.tasks.iter_mut().find(|t| t.id == id).unwrap();
        t.total = 25;
        DownloadEngine::build_segments(t, &s);
        assert_eq!(t.segments.len(), 3);
        assert_eq!(t.segments.iter().map(|x| x.len()).sum::<u64>(), 25);
    }
}
