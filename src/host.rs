//! Host-side services shared between the GPUI chrome (UI thread), the CEF
//! driver task, and the network interceptor (IO threads):
//!
//! - [`NetInterceptor`] decides every request through `oriel-netstudio`
//!   (bundled blocklists fast-path outside the store lock) and installs
//!   streaming response taps / replacements.
//! - [`CapAdapter`] queues every native capability request (downloads,
//!   JS dialogs, permissions, auth, certificates, file dialogs, popups)
//!   for the driver to present in GPUI chrome.
//! - GM userscript bridge channels (`kid -> key/nonce`) minted by the UI
//!   at injection time and consumed by the driver.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use cef_rs_gpui::custom_schemes::{
    InterceptAction, InterceptRequest, ResourceInterceptor, ResponseBodyFilter, ResponseFilterStep,
    validate_intercept_header,
};
use cef_rs_gpui::dispatcher::UiWakeSender;
use cef_rs_gpui::host_capabilities::{
    AuthRequest, AuthService, CertificateErrorRequest, CertificateService,
    ClientCertificateRequest, DownloadProgress, DownloadRequest, DownloadService,
    FileDialogRequest, FileDialogService, HostRequestId, JsDialogRequest, JsDialogService,
    PermissionRequest, PermissionService, PopupRequest, PopupService,
};
use cef_rs_gpui::ports::UiDispatcher as _;
use cef_rs_gpui::url_request_contracts::UrlRequestSpec;
use oriel_netstudio::{InterceptReq, NetStore};
use oriel_userscripts::ScriptStore;

// --------------------------------------------------------------- Net prefs

/// Live toggles the interceptor reads without touching the store lock.
#[derive(Debug)]
pub struct NetPrefs {
    pub use_bundled: AtomicBool,
    pub block_ads: AtomicBool,
    pub block_trackers: AtomicBool,
    pub capture_bodies: AtomicBool,
}

impl Default for NetPrefs {
    fn default() -> Self {
        NetPrefs {
            use_bundled: AtomicBool::new(true),
            block_ads: AtomicBool::new(true),
            block_trackers: AtomicBool::new(true),
            capture_bodies: AtomicBool::new(true),
        }
    }
}

impl NetPrefs {
    pub fn apply(&self, p: &oriel_model::Prefs) {
        self.use_bundled.store(p.use_bundled_blocklist, Ordering::Relaxed);
        self.block_ads.store(p.block_ads, Ordering::Relaxed);
        self.block_trackers.store(p.block_trackers, Ordering::Relaxed);
        self.capture_bodies.store(p.net_capture_bodies, Ordering::Relaxed);
    }
    fn bundled_blocked(&self, url: &str) -> bool {
        if !self.use_bundled.load(Ordering::Relaxed) {
            return false;
        }
        let ads = self.block_ads.load(Ordering::Relaxed);
        let trk = self.block_trackers.load(Ordering::Relaxed);
        if !ads && !trk {
            return false;
        }
        match oriel_netstudio::host_of(url) {
            Some(host) => oriel_netstudio::is_listed_host(&host, ads, trk),
            None => false,
        }
    }
}

// ------------------------------------------------------------ Interceptor

pub struct NetInterceptor {
    pub net: Arc<NetStore>,
    pub prefs: Arc<NetPrefs>,
}

/// Streaming filter: optionally taps a copy of the body for Network
/// Studio and/or performs a find-replace rewrite.
struct StudioFilter {
    url: String,
    method: String,
    net: Arc<NetStore>,
    find: Vec<u8>,
    replace: Vec<u8>,
    pending: Vec<u8>,
    passthrough: bool,
}

impl ResponseBodyFilter for StudioFilter {
    fn init(&mut self) -> bool {
        true
    }

    fn filter(&mut self, input: &[u8], output: &mut [u8]) -> (usize, usize, ResponseFilterStep) {
        if self.passthrough {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            if !input.is_empty() {
                self.net.tap_body(&self.url, &self.method, &input[..n]);
            }
            let done = n == input.len();
            return (n, n, if done { ResponseFilterStep::Done } else { ResponseFilterStep::NeedMoreData });
        }
        // End of stream: CEF signals it with an empty input; flush the
        // retained tail (running the replacement scan over it first).
        if input.is_empty() {
            let mut out: Vec<u8> = Vec::with_capacity(self.pending.len());
            loop {
                if let Some(pos) = find_subslice(&self.pending, &self.find) {
                    out.extend_from_slice(&self.pending[..pos]);
                    out.extend_from_slice(&self.replace);
                    self.pending.drain(..pos + self.find.len());
                } else {
                    break;
                }
            }
            out.extend_from_slice(&self.pending);
            self.pending.clear();
            self.net.tap_body(&self.url, &self.method, &out);
            let n = out.len().min(output.len());
            output[..n].copy_from_slice(&out[..n]);
            if n < out.len() {
                self.pending = out[n..].to_vec();
                return (0, n, ResponseFilterStep::NeedMoreData);
            }
            return (0, n, ResponseFilterStep::Done);
        }
        // Find/replace with a tail-retention window so matches split
        // across chunks are still caught.
        self.pending.extend_from_slice(input);
        let mut out: Vec<u8> = Vec::with_capacity(output.len());
        let keep = self.find.len().saturating_sub(1);
        loop {
            if let Some(pos) = find_subslice(&self.pending, &self.find) {
                out.extend_from_slice(&self.pending[..pos]);
                out.extend_from_slice(&self.replace);
                self.pending.drain(..pos + self.find.len());
            } else {
                break;
            }
        }
        let flushable = self.pending.len().saturating_sub(keep);
        out.extend_from_slice(&self.pending[..flushable]);
        self.pending.drain(..flushable);
        self.net.tap_body(&self.url, &self.method, &out);
        let n = out.len().min(output.len());
        output[..n].copy_from_slice(&out[..n]);
        // Whatever did not fit stays buffered; CEF calls again with an
        // empty input in that case on most builds, and Done only when
        // the input is drained and nothing remains beyond the keep-tail.
        if n < out.len() {
            // Prepend remainder back for the next call.
            let mut rest = out[n..].to_vec();
            rest.extend_from_slice(&self.pending);
            self.pending = rest;
            return (input.len(), n, ResponseFilterStep::NeedMoreData);
        }
        (input.len(), n, ResponseFilterStep::NeedMoreData)
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

impl ResourceInterceptor for NetInterceptor {
    fn intercept(&self, request: &InterceptRequest) -> InterceptAction {
        let bundled = self.prefs.bundled_blocked(&request.url);
        let decision = self.net.decide(
            &InterceptReq {
                url: request.url.clone(),
                method: request.method.clone(),
                is_main_frame: request.is_main_frame,
                post_body: request.post_body.clone(),
            },
            bundled,
        );
        match decision {
            oriel_netstudio::Decision::Continue => InterceptAction::Continue,
            oriel_netstudio::Decision::Cancel => InterceptAction::Cancel,
            oriel_netstudio::Decision::AddHeaders(headers) => {
                let ok: Vec<(String, String)> = headers
                    .into_iter()
                    .filter(|(n, v)| validate_intercept_header(n, v))
                    .collect();
                if ok.is_empty() {
                    InterceptAction::Continue
                } else {
                    InterceptAction::AddHeaders(ok)
                }
            }
            oriel_netstudio::Decision::Respond {
                status_code,
                mime_type,
                headers,
                body,
            } => InterceptAction::Respond {
                status_code,
                mime_type,
                headers: headers
                    .into_iter()
                    .filter(|(n, v)| validate_intercept_header(n, v))
                    .collect(),
                body,
            },
        }
    }

    fn response_filter(
        &self,
        info: &cef_rs_gpui::contracts::ResourceResponseInfo,
    ) -> Option<Box<dyn ResponseBodyFilter>> {
        let transform = self.net.response_transform_for(&info.url);
        let tap = self.prefs.capture_bodies.load(Ordering::Relaxed)
            && self.net.tap_enabled(&info.mime_type);
        if transform.is_none() && !tap {
            return None;
        }
        let passthrough = transform.is_none();
        let (find, replace) = transform.unwrap_or_default();
        Some(Box::new(StudioFilter {
            url: info.url.clone(),
            method: info.method.clone(),
            net: self.net.clone(),
            find: find.into_bytes(),
            replace: replace.into_bytes(),
            pending: Vec::new(),
            passthrough,
        }))
    }

    fn on_resource_response(&self, info: &cef_rs_gpui::contracts::ResourceResponseInfo) {
        // Tab identity is unknown on the IO thread; the UI cannot link
        // by tab either, so entries stay tab-less (Studio filters by
        // URL/host). Response tap filters link by URL+method.
        self.net
            .on_response(None, &info.url, &info.method, info.status_code, &info.mime_type);
    }

    fn on_resource_load_complete(
        &self,
        info: &cef_rs_gpui::contracts::ResourceLoadCompleteInfo,
    ) {
        self.net.on_load_complete(
            &info.url,
            &info.method,
            info.status_code,
            info.received_content_length,
            info.ok,
        );
    }
}

// ------------------------------------------------------- Capability queues

#[derive(Default)]
pub struct CapQueues {
    pub downloads: Mutex<VecDeque<DownloadRequest>>,
    pub progress: Mutex<VecDeque<DownloadProgress>>,
    pub file_dialogs: Mutex<VecDeque<FileDialogRequest>>,
    pub file_dialog_cancellations: Mutex<VecDeque<HostRequestId>>,
    pub js_dialogs: Mutex<VecDeque<JsDialogRequest>>,
    pub js_dialog_cancellations: Mutex<VecDeque<HostRequestId>>,
    pub permissions: Mutex<VecDeque<PermissionRequest>>,
    pub permission_cancellations: Mutex<VecDeque<HostRequestId>>,
    pub auths: Mutex<VecDeque<AuthRequest>>,
    pub auth_cancellations: Mutex<VecDeque<HostRequestId>>,
    pub cert_errors: Mutex<VecDeque<CertificateErrorRequest>>,
    pub client_certs: Mutex<VecDeque<ClientCertificateRequest>>,
    pub cert_cancellations: Mutex<VecDeque<HostRequestId>>,
    pub popups: Mutex<VecDeque<PopupRequest>>,
}

pub struct CapAdapter {
    pub queues: Arc<CapQueues>,
    wake: Arc<UiWakeSender>,
}

impl CapAdapter {
    pub fn new(queues: Arc<CapQueues>, wake: Arc<UiWakeSender>) -> Self {
        CapAdapter { queues, wake }
    }
}

fn push_queue<T>(queue: &Mutex<VecDeque<T>>, wake: &UiWakeSender, item: T) {
    queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(item);
    let _ = wake.wake();
}

impl DownloadService for CapAdapter {
    fn on_before_download(&self, request: DownloadRequest) {
        push_queue(&self.queues.downloads, &self.wake, request);
    }
    fn on_download_updated(&self, progress: DownloadProgress) {
        push_queue(&self.queues.progress, &self.wake, progress);
    }
}

impl FileDialogService for CapAdapter {
    fn on_file_dialog(&self, request: FileDialogRequest) {
        push_queue(&self.queues.file_dialogs, &self.wake, request);
    }
    fn on_file_dialog_cancelled(&self, id: HostRequestId) {
        push_queue(&self.queues.file_dialog_cancellations, &self.wake, id);
    }
}

impl JsDialogService for CapAdapter {
    fn on_js_dialog(&self, request: JsDialogRequest) {
        push_queue(&self.queues.js_dialogs, &self.wake, request);
    }
    fn on_js_dialog_cancelled(&self, id: HostRequestId) {
        push_queue(&self.queues.js_dialog_cancellations, &self.wake, id);
    }
}

impl PermissionService for CapAdapter {
    fn on_permission_request(&self, request: PermissionRequest) {
        push_queue(&self.queues.permissions, &self.wake, request);
    }
    fn on_permission_cancelled(&self, id: HostRequestId) {
        push_queue(&self.queues.permission_cancellations, &self.wake, id);
    }
}

impl PopupService for CapAdapter {
    fn on_popup_request(&self, request: PopupRequest) {
        push_queue(&self.queues.popups, &self.wake, request);
    }
}

impl AuthService for CapAdapter {
    fn on_auth_credentials(&self, request: AuthRequest) {
        push_queue(&self.queues.auths, &self.wake, request);
    }
    fn on_auth_cancelled(&self, id: HostRequestId) {
        push_queue(&self.queues.auth_cancellations, &self.wake, id);
    }
}

impl CertificateService for CapAdapter {
    fn on_certificate_error(&self, request: CertificateErrorRequest) {
        push_queue(&self.queues.cert_errors, &self.wake, request);
    }
    fn on_select_client_certificate(&self, request: ClientCertificateRequest) {
        push_queue(&self.queues.client_certs, &self.wake, request);
    }
    fn on_certificate_cancelled(&self, id: HostRequestId) {
        push_queue(&self.queues.cert_cancellations, &self.wake, id);
    }
}

// ---------------------------------------------------------- GM bridge state

/// One injected shim instance (survives until its tab's document dies;
/// stale entries are harmless because kid+nonce are unguessable).
#[derive(Clone)]
pub struct GmChannel {
    pub tab_id: String,
    pub script_id: String,
    pub nonce: String,
    pub key: Vec<u8>,
    pub page_url: String,
}

/// Inbound bridge message from a page (already unwrapped to the
/// `ORL1:<kid>:<b64>` string by the UI callback).
pub struct GmInbound {
    pub tab_id: String,
    pub origin: String,
    pub payload: String,
}

/// Result of a driver-owned URL request, delivered to the UI thread.
#[derive(Clone)]
pub enum UrlOutcome {
    Completed {
        status: Option<i32>,
        final_url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    Failed(String),
}

// ------------------------------------------------------------- Host actions

/// UI -> driver commands.
pub enum HostAction {
    CreateBrowser {
        tab_id: String,
        url: String,
        private: bool,
    },
    CloseBrowser {
        tab_id: String,
    },
    FetchAssets {
        script_id: String,
    },
    ResolveJsDialog {
        id: HostRequestId,
        decision: cef_rs_gpui::host_capabilities::JsDialogDecision,
    },
    ResolvePermission {
        id: HostRequestId,
        decision: cef_rs_gpui::host_capabilities::PermissionDecision,
    },
    ResolveAuth {
        id: HostRequestId,
        decision: cef_rs_gpui::host_capabilities::AuthDecision,
    },
    ResolveCertificate {
        id: HostRequestId,
        decision: cef_rs_gpui::host_capabilities::CertificateDecision,
    },
    ResolveFileDialog {
        id: HostRequestId,
        decision: cef_rs_gpui::host_capabilities::FileDialogDecision,
    },
    ConfirmDownload {
        id: cef_rs_gpui::host_capabilities::DownloadId,
        path: PathBuf,
    },
    CancelDownload {
        id: cef_rs_gpui::host_capabilities::DownloadId,
    },
    OpenDevTools {
        tab_id: String,
    },
    CloseDevTools {
        tab_id: String,
    },
    /// Generic URL request; completion returns via `on_url_done`.
    StartUrlRequest {
        tag: u64,
        spec: UrlRequestSpec,
    },
    CancelUrlRequest {
        tag: u64,
    },
    GmMenuInvoke {
        reg: u64,
    },
    DlPause {
        id: String,
    },
    DlResume {
        id: String,
    },
    DlCancel {
        id: String,
    },
    DlRemove {
        id: String,
    },
    DlRetry {
        id: String,
    },
    DlMove {
        id: String,
        dir: i32,
    },
    DlPauseAll,
    DlResumeAll,
    DlOpenFile {
        id: String,
    },
    DlOpenFolder {
        id: String,
    },
    GmNotificationClick {
        reg: u64,
    },
    /// Custom caption Close button. Driver decides tray vs quit.
    WindowCloseRequest,
    /// Tray icon: show the window.
    TrayShow,
    /// Check GitHub Releases for a newer Chroma (settings button).
    CheckUpdates {
        manual: bool,
    },
}

// ------------------------------------------------------------------ Shared

pub struct Shared {
    pub net: Arc<NetStore>,
    pub net_prefs: Arc<NetPrefs>,
    pub downloads: Mutex<crate::downloads::DownloadEngine>,
    pub scripts: Arc<Mutex<ScriptStore>>,
    pub caps: Arc<CapQueues>,
    pub wake: Arc<UiWakeSender>,
    pub channels: Mutex<HashMap<String, GmChannel>>,
    pub rng: Mutex<oriel_userscripts::ChannelRng>,
    pub next_tag: AtomicU64,
    pub shortcut_events: Mutex<VecDeque<cef_rs_gpui::contracts::ShortcutId>>,
}

impl Shared {
    pub fn new(wake: Arc<UiWakeSender>) -> Self {
        Shared {
            net: Arc::new(NetStore::new()),
            net_prefs: Arc::new(NetPrefs::default()),
            downloads: Mutex::new(crate::downloads::DownloadEngine::default()),
            scripts: Arc::new(Mutex::new(ScriptStore::default())),
            caps: Arc::new(CapQueues::default()),
            wake,
            channels: Mutex::new(HashMap::new()),
            rng: Mutex::new(oriel_userscripts::ChannelRng::new(
                (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0x51ab))
                    ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9),
            )),
            next_tag: AtomicU64::new(1),
            shortcut_events: Mutex::new(VecDeque::new()),
        }
    }

    pub fn alloc_tag(&self) -> u64 {
        self.next_tag.fetch_add(1, Ordering::Relaxed)
    }

    pub fn lock_downloads(&self) -> std::sync::MutexGuard<'_, crate::downloads::DownloadEngine> {
        self.downloads.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn lock_scripts(&self) -> std::sync::MutexGuard<'_, ScriptStore> {
        self.scripts.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn lock_channels(&self) -> std::sync::MutexGuard<'_, HashMap<String, GmChannel>> {
        self.channels.lock().unwrap_or_else(|e| e.into_inner())
    }
}
