//! CEF runtime driver: owns the adapter `Runtime`, drains host actions,
//! capability queues, GM userscript calls, download engine events and
//! URL-request tickets on the GPUI async task.
//!
//! Also owns: tray show/hide/quit flow, graceful shutdown handshake and
//! the GitHub Releases auto-update check (download the installer via
//! the download engine, then relaunch through it silently).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use cef_rs_gpui::contracts::{
    BrowserConfig, BrowserOptions, ProfileConfig, ProfileHandle, ProfileStorage,
    RenderPreference, RuntimeConfig, RuntimeFiles, RuntimeSettings, RuntimeState, ThreadMode,
    TrustedContentPolicy, Viewport,
};
use cef_rs_gpui::find::FindLimits;
use cef_rs_gpui::js_bridge::JsBridgeConfig;
use cef_rs_gpui::ports::CloseMode;
use cef_rs_gpui::runtime::{ShutdownStatus, StartError};
use cef_rs_gpui::dispatcher::{UiWakeReceiver, UiWakeSender};
use cef_rs_gpui::host_capabilities::HostCapabilities;
use cef_rs_gpui::ports::{BrowserEventEnvelope, BrowserEventSink, BrowserHandle, FrameSink, OwnedFrame, PublishResult};
use cef_rs_gpui::url_request_contracts::{UrlRequestMethod, UrlRequestSpec, UrlRequestTarget};
use cef_rs_gpui::{CefBrowser, Runtime, UrlRequestState, UrlRequestTicket};
use gpui::{AsyncApp, WindowHandle};

use crate::app::{ChromaRoot, Overlay, PendingAuth, PendingJs, TabUi};
use crate::downloads::{DlSettings, DlState, EngineEvent, unique_path};
use crate::host::{CapAdapter, GmChannel, GmInbound, HostAction, NetInterceptor, Shared, UrlOutcome};
use crate::tray::TrayCommand;

const UPDATE_TAG: u64 = u64::MAX - 7;
const UPDATE_REPO: &str = "AchillesHubTeam/oriel";
const UPDATE_CHECK_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

struct NoopSink;
impl BrowserEventSink for NoopSink {
    fn publish(&self, _event: BrowserEventEnvelope) -> PublishResult {
        PublishResult::Published
    }
}

struct IgnoreFrame;
impl FrameSink for IgnoreFrame {
    fn publish(&self, _: OwnedFrame) -> PublishResult {
        PublishResult::Published
    }
}

async fn wait(
    cx: &mut AsyncApp,
    receiver: &UiWakeReceiver,
    timeout: Duration,
) -> Result<bool, String> {
    let mut wake = std::pin::pin!(receiver.recv());
    let mut timer = std::pin::pin!(cx.background_executor().timer(timeout));
    std::future::poll_fn(|ctx| {
        if let Poll::Ready(ok) = wake.as_mut().poll(ctx) {
            return Poll::Ready(if ok {
                Ok(true)
            } else {
                Err("wake channel closed".into())
            });
        }
        if timer.as_mut().poll(ctx).is_ready() {
            Poll::Ready(Ok(false))
        } else {
            Poll::Pending
        }
    })
    .await
}

fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim().trim_start_matches('v');
    let mut parts = s.split('.');
    let a: u32 = parts.next()?.parse().ok()?;
    let b: u32 = parts.next()?.parse().ok()?;
    let c: u32 = parts.next()?.trim_matches(|ch: char| !ch.is_ascii_digit()).parse().ok()?;
    Some((a, b, c))
}

fn extract_json_string<'a>(json: &'a str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let at = json.find(&pat)? + pat.len();
    let rest = &json[at..];
    let start = rest.find('"')? + 1;
    let rest = &rest[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct GmListener {
    script_id: String,
    name: String,
    listener_id: u64,
    kid: String,
}

struct PendingXhr {
    kid: String,
    xid: u64,
    response_type: String,
    context: serde_json::Value,
}

pub async fn drive(
    cx: &mut AsyncApp,
    root: WindowHandle<ChromaRoot>,
    close_requested: Rc<Cell<bool>>,
    allow_close: Rc<Cell<bool>>,
    wake: Arc<UiWakeSender>,
    receiver: UiWakeReceiver,
    shared: Arc<Shared>,
    tray_rx: Receiver<TrayCommand>,
) -> i32 {
    // ---- Snapshot paths/prefs from the UI root.
    let (data_dir, mut prefs) = root
        .update(cx, |r, _, _| (r.data_dir.clone(), r.prefs.clone()))
        .unwrap_or_else(|_| (crate::app::default_data_dir(), Default::default()));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| data_dir.clone());
    // Adapter rule: the default persistent profile directory must be
    // exactly the runtime root cache path.
    let cef_root = data_dir.join("cef-cache");
    let _ = std::fs::create_dir_all(&cef_root);
    let _ = std::fs::create_dir_all(data_dir.join("updates"));

    // Download engine: restore persisted tasks.
    {
        let mut eng = shared.lock_downloads();
        eng.load(&data_dir.join("downloads.json"));
        if prefs.dl_auto_resume {
            for t in eng.snapshot() {
                if matches!(t.state, DlState::Paused | DlState::Failed | DlState::Queued) {
                    eng.resume(&t.id);
                }
            }
        }
    }

    // ---- Start CEF runtime.
    let mut settings = RuntimeSettings::default();
    settings.windowless_rendering_enabled = true;
    let policy = TrustedContentPolicy::allow_all_http_https(true);
    let runtime = match Runtime::start(
        RuntimeConfig {
            files: RuntimeFiles {
                directory: exe_dir.clone(),
                helper_executable: exe_dir.join("cef-rs-helper.exe"),
            },
            root_cache_path: cef_root.clone(),
            thread_mode: ThreadMode::Threaded,
            default_profile: ProfileStorage::Persistent {
                directory: cef_root,
            },
            content_policy: policy,
            settings,
        },
        cef_rs_gpui::RuntimeServices {
            events: Arc::new(NoopSink),
            frames: Arc::new(IgnoreFrame),
            ui: wake.clone(),
        },
    ) {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[chroma] runtime start failed: {e:?}");
            return match e {
                StartError::ProcessExitRequired { exit_code }
                | StartError::InitializeFailed { exit_code } => {
                    exit_code.filter(|c| *c != 0).unwrap_or(1)
                }
                _ => 1,
            };
        }
    };
    let mut rt = runtime;

    // Host services.
    let caps = Arc::new(CapAdapter::new(shared.caps.clone(), wake.clone()));
    let _ = rt.set_resource_interceptor(Some(Arc::new(NetInterceptor {
        net: shared.net.clone(),
        prefs: shared.net_prefs.clone(),
    })));
    let _ = rt.set_host_capabilities(HostCapabilities {
        download: Some(caps.clone()),
        file_dialog: Some(caps.clone()),
        js_dialog: Some(caps.clone()),
        permission: Some(caps.clone()),
        auth: Some(caps.clone()),
        certificate: Some(caps.clone()),
        popup: Some(caps.clone()),
        ..Default::default()
    });
    let _ = rt.set_allow_chrome_internal_urls(true);
    let _ = rt.set_js_bridge_allow_subframes(true);
    let nz = |n: usize| std::num::NonZeroUsize::new(n).unwrap_or(std::num::NonZeroUsize::new(1).unwrap());
    let _ = rt.configure_devtools(nz(64));
    let _ = rt.configure_finds(FindLimits {
        capacity: nz(64),
        max_query_bytes: nz(1024),
    });

    // Poll until Ready (60s budget).
    let ready_deadline = Instant::now() + Duration::from_secs(60);
    while rt.state() != RuntimeState::Ready {
        if Instant::now() > ready_deadline {
            eprintln!("[chroma] runtime not ready in time: {:?}", rt.state());
            return 1;
        }
        if wait(cx, &receiver, Duration::from_millis(50)).await.is_err() {
            return 1;
        }
    }

    // ---- Driver state.
    let mut handles: HashMap<String, BrowserHandle> = HashMap::new();
    let mut profiles: HashMap<String, ProfileHandle> = HashMap::new();
    let mut tickets: HashMap<u64, UrlRequestTicket> = HashMap::new();
    let mut fetch_tags: HashMap<u64, (String, String, String)> = HashMap::new(); // tag -> (script_id, kind:name/url-role, key)
    let mut cef_links: HashMap<String, cef_rs_gpui::host_capabilities::DownloadId> = HashMap::new();
    let mut cef_rev: HashMap<cef_rs_gpui::host_capabilities::DownloadId, String> = HashMap::new();
    let mut gm_links: HashMap<String, (String, u64)> = HashMap::new(); // engine task -> (kid, xid)
    let mut pending_xhr: HashMap<u64, PendingXhr> = HashMap::new();
    let mut listeners: Vec<GmListener> = Vec::new();
    let mut notifs: HashMap<u64, String> = HashMap::new(); // nid -> kid
    let mut tabdata: HashMap<String, serde_json::Value> = HashMap::new();
    let mut auth_backlog: VecDeque<cef_rs_gpui::host_capabilities::AuthRequest> = VecDeque::new();
    let mut next_reg: u64 = 1;
    let mut next_listener: u64 = 1_000_000;
    let mut quitting = false;
    let mut quit_deadline: Option<Instant> = None;
    let mut forced_close_sent = false;
    let mut update_task: Option<String> = None;
    let mut update_pending_manual = false;
    let mut last_update_check: u64 = prefs.last_update_check_ms;
    let mut scripts_dirty = false;

    // Initial browsers for restored, non-asleep tabs.
    let initial_tabs: Vec<(String, String, bool)> = root
        .update(cx, |r, _, _| {
            r.session
                .tabs
                .iter()
                .filter(|t| !t.asleep)
                .map(|t| (t.id.clone(), t.url.clone(), t.private))
                .collect()
        })
        .unwrap_or_default();
    for (tab_id, url, private) in initial_tabs {
        create_tab_browser(
            cx, &root, &mut rt, &shared, &mut handles, &mut profiles, &data_dir, &tab_id, &url,
            private,
        );
    }

    // First auto-update check (respecting the 6h interval).
    if prefs.auto_update && now_ms().saturating_sub(last_update_check) >= UPDATE_CHECK_INTERVAL_MS {
        start_update_check(&mut rt, &mut tickets);
        last_update_check = now_ms();
    }

    // ---- Main loop.
    let mut run_error = false;
    while !run_error {
        let _ = wait(cx, &receiver, Duration::from_millis(50)).await;

        // Refresh prefs snapshot (cheap struct) for engine/settings decisions.
        if let Ok(p) = root.update(cx, |r, _, _| r.prefs.clone()) {
            prefs = p;
        }

        // Tray commands.
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                TrayCommand::Show => set_window_visible(cx, &root, true),
                TrayCommand::Downloads => {
                    set_window_visible(cx, &root, true);
                    let _ = root.update(cx, |r, _, cx| {
                        r.overlay = Overlay::Downloads;
                        cx.notify();
                    });
                }
                TrayCommand::Quit => begin_quit(cx, &root, &mut handles, &mut quitting, &mut quit_deadline, true, &prefs),
            }
        }

        // Window close (caption button handled via HostAction; OS close here).
        if close_requested.get() {
            close_requested.set(false);
            begin_quit(cx, &root, &mut handles, &mut quitting, &mut quit_deadline, false, &prefs);
        }

        // Quit progression.
        if quitting {
            let done = handles.is_empty();
            let past = quit_deadline.map(|d| Instant::now() > d).unwrap_or(false);
            if past && !forced_close_sent {
                forced_close_sent = true;
                for h in handles.values() {
                    let _ = h.request_close(CloseMode::Force);
                }
            }
            if done || (past && forced_close_sent) {
                break;
            }
        }

        // Periodic auto-update check.
        if prefs.auto_update
            && !tickets.contains_key(&UPDATE_TAG)
            && update_task.is_none()
            && now_ms().saturating_sub(last_update_check) >= UPDATE_CHECK_INTERVAL_MS
        {
            start_update_check(&mut rt, &mut tickets);
            last_update_check = now_ms();
        }

        // Host actions.
        let actions: Vec<HostAction> = root
            .update(cx, |r, _, _| r.actions.borrow_mut().drain(..).collect())
            .unwrap_or_default();
        for action in actions {
            handle_action(
                cx, &root, &mut rt, &shared, &mut handles, &mut profiles, &mut tickets, &mut fetch_tags,
                &data_dir, &prefs, action, &mut quitting, &mut quit_deadline, &mut next_reg,
                &mut update_pending_manual, &mut last_update_check,
            );
        }

        // Shortcut events from views.
        let shortcuts: Vec<cef_rs_gpui::contracts::ShortcutId> = shared
            .shortcut_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        if !shortcuts.is_empty() {
            let _ = root.update(cx, |r, window, cx| {
                for id in shortcuts {
                    if let Some(kind) = crate::app::shortcut_from_id(id) {
                        r.handle_shortcut(kind, window, cx);
                    }
                }
            });
        }

        // Capability queues.
        drain_caps(cx, &root, &mut rt, &shared, &prefs, &data_dir, &mut cef_links, &mut cef_rev, &mut auth_backlog);

        // GM userscript calls.
        let gm_msgs: Vec<GmInbound> = root
            .update(cx, |r, _, _| r.gm_inbox.borrow_mut().drain(..).collect())
            .unwrap_or_default();
        for msg in gm_msgs {
            handle_gm(
                cx, &root, &shared, &prefs, &data_dir, msg, &mut tickets, &mut pending_xhr,
                &mut listeners, &mut notifs, &mut tabdata, &mut next_reg, &mut next_listener,
                &mut gm_links, &mut scripts_dirty,
            );
        }
        if scripts_dirty {
            scripts_dirty = false;
            let _ = root.update(cx, |r, _, _| r.save_scripts());
        }

        // Download engine tick + events.
        let dl_settings = DlSettings::from_prefs(&prefs);
        let events = {
            let mut eng = shared.lock_downloads();
            let ev = eng.tick(&rt, &dl_settings, now_ms());
            if eng.take_dirty() {
                let _ = eng.save(&data_dir.join("downloads.json"));
            }
            ev
        };
        for ev in events {
            match ev {
                EngineEvent::ProbeReady { id } => {
                    if let Some(cef_id) = cef_links.remove(&id) {
                        cef_rev.remove(&cef_id);
                        let _ = rt.cancel_download(cef_id);
                    }
                }
                EngineEvent::ProbeNoRange { id } | EngineEvent::ProbeFailed { id, .. } => {
                    if let Some(cef_id) = cef_links.remove(&id) {
                        cef_rev.remove(&cef_id);
                        let (path, name, url) = {
                            let eng = shared.lock_downloads();
                            eng.task(&id)
                                .map(|t| (t.path.clone(), t.name.clone(), t.url.clone()))
                                .unwrap_or_default()
                        };
                        let _ = rt.confirm_download(cef_id, path.clone());
                        let _ = root.update(cx, |r, _, cx| {
                            r.downloads.push(crate::app::DownloadItem {
                                id: cef_id,
                                url,
                                name,
                                received: 0,
                                total: None,
                                state: "downloading".to_string(),
                                path: Some(path),
                                confirmed: true,
                            });
                            cx.notify();
                        });
                        shared.lock_downloads().remove(&id);
                    }
                    // GM tasks: the engine downgrades to a single capped
                    // stream itself; nothing to do here.
                }
                EngineEvent::Completed { id } => {
                    if let Some((kid, xid)) = gm_links.remove(&id) {
                        let resp = serde_json::json!({
                            "status": 200, "statusText": "OK", "responseText": "",
                            "finalUrl": "", "responseHeaders": "", "context": null,
                        });
                        gm_push(cx, &root, &shared, &kid, serde_json::json!({
                            "kind": "download", "xid": xid, "event": "load", "response": resp,
                        }));
                    }
                    if update_task.as_deref() == Some(id.as_str()) {
                        update_task = None;
                        let exe = data_dir.join("updates").join("chroma-setup.exe");
                        launch_update_installer(&exe, &exe_dir);
                        // Quit so the installer can replace our files; the
                        // wrapper relaunches Chroma when done.
                        begin_quit(cx, &root, &mut handles, &mut quitting, &mut quit_deadline, true, &prefs);
                    }
                }
            }
        }

        // URL-request tickets.
        poll_tickets(
            cx, &root, &shared, &mut tickets, &mut fetch_tags, &mut pending_xhr,
            &mut update_pending_manual, &mut update_task, &data_dir, &prefs,
        );

        // Dropped-browser bookkeeping while quitting: views remove
        // themselves via callbacks; handles mirror that.
        if quitting && !handles.is_empty() {
            let alive: std::collections::HashSet<String> = root
                .update(cx, |r, _, _| r.views.keys().cloned().collect())
                .unwrap_or_default();
            handles.retain(|tab_id, _| alive.contains(tab_id) || alive.is_empty());
        }
    }

    // ---- Shutdown handshake.
    allow_close.set(true);
    let deadline = Instant::now() + Duration::from_secs(15);
    let ticket = rt.request_shutdown(CloseMode::Graceful, deadline);
    let code;
    loop {
        match rt.poll_shutdown(&ticket) {
            ShutdownStatus::Ready | ShutdownStatus::Stopped => {
                code = if rt.finish_shutdown().is_ok() { 0 } else { 1 };
                break;
            }
            ShutdownStatus::ProcessExitRequired { exit_code } => {
                code = exit_code.filter(|c| *c != 0).unwrap_or(0);
                break;
            }
            ShutdownStatus::Blocked { .. } | ShutdownStatus::Draining { .. } => {
                if Instant::now() > deadline {
                    eprintln!("[chroma] shutdown blocked past deadline; leaking runtime");
                    std::mem::forget(rt);
                    return 1;
                }
                if wait(cx, &receiver, Duration::from_millis(100)).await.is_err() && Instant::now() > deadline {
                    std::mem::forget(rt);
                    return 1;
                }
            }
            ShutdownStatus::NotRequested => {
                code = 1;
                break;
            }
        }
    }
    code
}

fn set_window_visible(cx: &mut AsyncApp, root: &WindowHandle<ChromaRoot>, visible: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow};
    let _ = root.update(cx, |_, window, _| {
        if let Some(hwnd) = cef_rs_gpui::window_hwnd(window) {
            unsafe {
                let _ = ShowWindow(HWND(hwnd.get() as *mut std::ffi::c_void), if visible { SW_SHOW } else { SW_HIDE });
            }
        }
        if visible {
            window.activate_window();
        }
    });
}

fn begin_quit(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    handles: &mut HashMap<String, BrowserHandle>,
    quitting: &mut bool,
    quit_deadline: &mut Option<Instant>,
    force: bool,
    prefs: &oriel_model::Prefs,
) {
    if *quitting {
        return;
    }
    if !force && prefs.tray_on_close {
        set_window_visible(cx, root, false);
        return;
    }
    *quitting = true;
    *quit_deadline = Some(Instant::now() + Duration::from_secs(10));
    for h in handles.values() {
        let _ = h.request_close(CloseMode::Graceful);
    }
}

#[allow(clippy::too_many_arguments)]
fn create_tab_browser(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    rt: &mut Runtime,
    shared: &Arc<Shared>,
    handles: &mut HashMap<String, BrowserHandle>,
    profiles: &mut HashMap<String, ProfileHandle>,
    data_dir: &Path,
    tab_id: &str,
    url: &str,
    private: bool,
) {
    if handles.contains_key(tab_id) {
        return;
    }
    // Profile selection.
    let profile: ProfileHandle = if private {
        let key = format!("private-{tab_id}");
        if let Some(h) = profiles.get(&key) {
            h.clone()
        } else {
            match rt.create_profile(ProfileConfig {
                name: key.clone(),
                storage: ProfileStorage::Memory,
            }) {
                Ok(reg) => {
                    profiles.insert(key, reg.handle.clone());
                    reg.handle
                }
                Err(_) => rt.default_profile_handle(),
            }
        }
    } else {
        // Space isolation: a space with shares_sign_ins=false gets its
        // own persistent profile directory.
        let space_id: Option<String> = root
            .update(cx, |r, _, _| {
                let tab = r.session.tab(tab_id)?;
                let isolated = r
                    .session
                    .spaces
                    .iter()
                    .find(|s| s.id == tab.space_id)
                    .map(|s| !s.shares_sign_ins)
                    .unwrap_or(false);
                if isolated { Some(tab.space_id.clone()) } else { None }
            })
            .ok()
            .flatten();
        match space_id {
            Some(sid) => {
                let key = format!("space-{sid}");
                if let Some(h) = profiles.get(&key) {
                    h.clone()
                } else {
                    let dir = data_dir.join("spaces").join(&sid);
                    let _ = std::fs::create_dir_all(&dir);
                    match rt.create_profile(ProfileConfig {
                        name: key.clone(),
                        storage: ProfileStorage::Persistent { directory: dir },
                    }) {
                        Ok(reg) => {
                            profiles.insert(key, reg.handle.clone());
                            reg.handle
                        }
                        Err(_) => rt.default_profile_handle(),
                    }
                }
            }
            None => rt.default_profile_handle(),
        }
    };

    // Viewport from the current window.
    let viewport = root
        .update(cx, |_, window, _| {
            let size = window.viewport_size();
            let scale = window.scale_factor() as f32;
            Viewport {
                width: (f32::from(size.width) * scale).round().max(1.0) as i32,
                height: (f32::from(size.height) * scale).round().max(1.0) as i32,
                scale,
            }
        })
        .unwrap_or(Viewport { width: 1280, height: 800, scale: 1.0 });

    let options = BrowserOptions::default()
        .with_frame_rate(cef_rs_gpui::recommended_windowless_frame_rate())
        .with_js_bridge(JsBridgeConfig {
            enabled: true,
            allowed_origins: vec!["https://*".into(), "http://*".into()],
            max_message_bytes: 256 * 1024,
            ..Default::default()
        })
        .with_shortcut_filter(crate::app::shortcut_filter());
    let initial = if url.is_empty() { "about:blank" } else { url };
    let handle = match rt.create_browser(BrowserConfig {
        initial_url: initial.to_string(),
        profile: Some(profile),
        render_preference: RenderPreference::D3d11Required,
        viewport,
        options,
    }) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[chroma] create_browser {tab_id} failed: {e:?}");
            return;
        }
    };
    let attachment = match rt.attach_browser(&handle) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[chroma] attach_browser {tab_id} failed: {e:?}");
            return;
        }
    };
    handles.insert(tab_id.to_string(), handle);

    let tab_owned = tab_id.to_string();
    let shared_c = shared.clone();
    let _ = root.update(cx, move |r, window, cx| {
        let weak = cx.weak_entity();
        let inbox = r.gm_inbox.clone();
        let wake = r.wake.clone();
        r.tab_ui
            .entry(tab_owned.clone())
            .or_insert_with(|| TabUi::new(initial));
        match CefBrowser::new(attachment, window, cx) {
            Ok(view) => {
                let tab2 = tab_owned.clone();
                let shared2 = shared_c.clone();
                view.update(cx, |v, _| {
                    crate::callbacks::wire_view(v, &tab2, weak, inbox, wake, shared2);
                });
                r.views.insert(tab_owned, view);
            }
            Err(e) => eprintln!("[chroma] CefBrowser::new {tab_owned} failed: {e:?}"),
        }
    });
}

fn downloads_dir(prefs: &oriel_model::Prefs) -> PathBuf {
    if prefs.downloads_dir.trim().is_empty() {
        if let Ok(base) = std::env::var("USERPROFILE") {
            return PathBuf::from(base).join("Downloads");
        }
        return PathBuf::from(".");
    }
    PathBuf::from(&prefs.downloads_dir)
}

fn start_update_check(rt: &mut Runtime, tickets: &mut HashMap<u64, UrlRequestTicket>) {
    if tickets.contains_key(&UPDATE_TAG) {
        return;
    }
    let mut spec = UrlRequestSpec::get(
        UrlRequestTarget::DefaultProfile,
        format!("https://api.github.com/repos/{UPDATE_REPO}/releases/latest"),
    );
    spec.headers = vec![
        ("Accept".into(), "application/vnd.github+json".into()),
        ("User-Agent".into(), format!("Chroma/{CURRENT_VERSION}")),
    ];
    spec.max_response_bytes = 1024 * 1024;
    spec.timeout_ms = 20_000;
    if let Ok(t) = rt.start_url_request(spec) {
        tickets.insert(UPDATE_TAG, t);
    }
}

fn launch_update_installer(setup_exe: &Path, exe_dir: &Path) {
    // Detached wrapper: wait for this process to release file locks,
    // run the installer silently, then relaunch the installed app.
    let setup = setup_exe.to_string_lossy().replace('\'', "''");
    let app = exe_dir.join("chroma.exe").to_string_lossy().replace('\'', "''");
    let installed = std::env::var_os("LOCALAPPDATA")
        .map(|v| PathBuf::from(v).join("Programs").join("Chroma").join("chroma.exe"))
        .unwrap_or_default()
        .to_string_lossy()
        .replace('\'', "''");
    let cmd = format!(
        "Start-Sleep -Seconds 2; Start-Process -FilePath '{setup}' -ArgumentList '/S' -Wait; $p = '{installed}'; if (-not (Test-Path $p)) {{ $p = '{app}' }}; if (Test-Path $p) {{ Start-Process -FilePath $p }}"
    );
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &cmd])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

#[allow(clippy::too_many_arguments)]
fn handle_action(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    rt: &mut Runtime,
    shared: &Arc<Shared>,
    handles: &mut HashMap<String, BrowserHandle>,
    profiles: &mut HashMap<String, ProfileHandle>,
    tickets: &mut HashMap<u64, UrlRequestTicket>,
    fetch_tags: &mut HashMap<u64, (String, String, String)>,
    data_dir: &Path,
    prefs: &oriel_model::Prefs,
    action: HostAction,
    quitting: &mut bool,
    quit_deadline: &mut Option<Instant>,
    next_reg: &mut u64,
    update_pending_manual: &mut bool,
    last_update_check: &mut u64,
) {
    let _ = next_reg;
    match action {
        HostAction::CreateBrowser { tab_id, url, private } => {
            create_tab_browser(cx, root, rt, shared, handles, profiles, data_dir, &tab_id, &url, private);
        }
        HostAction::CloseBrowser { tab_id } => {
            if let Some(h) = handles.remove(&tab_id) {
                let _ = h.request_close(CloseMode::Graceful);
            }
            // Drop GM channels for this tab.
            shared
                .channels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, ch| ch.tab_id != tab_id);
            let _ = root.update(cx, |r, _, cx| {
                r.views.remove(&tab_id);
                cx.notify();
            });
        }
        HostAction::FetchAssets { script_id } => fetch_script_assets(rt, shared, tickets, fetch_tags, &script_id),
        HostAction::ResolveJsDialog { id, decision } => {
            let _ = rt.resolve_js_dialog(id, decision);
        }
        HostAction::ResolvePermission { id, decision } => {
            let _ = rt.resolve_permission(id, decision);
        }
        HostAction::ResolveAuth { id, decision } => {
            let _ = rt.resolve_auth(id, decision);
        }
        HostAction::ResolveCertificate { id, decision } => {
            let _ = rt.resolve_certificate(id, decision);
        }
        HostAction::ResolveFileDialog { id, decision } => {
            let _ = rt.resolve_file_dialog(id, decision);
        }
        HostAction::ConfirmDownload { id, path } => {
            let _ = rt.confirm_download(id, path);
        }
        HostAction::CancelDownload { id } => {
            let _ = rt.cancel_download(id);
        }
        HostAction::OpenDevTools { tab_id } => {
            if let Some(h) = handles.get(&tab_id) {
                let _ = rt.open_devtools(h.snapshot().browser);
            }
        }
        HostAction::CloseDevTools { tab_id: _ } => {
            // Adapter has no close_devtools API; DevTools window is
            // toggled only by the native F12/Ctrl+Shift+I accelerator.
        }
        HostAction::StartUrlRequest { tag, spec } => {
            if let Ok(t) = rt.start_url_request(spec) {
                tickets.insert(tag, t);
            } else {
                let _ = root.update(cx, |r, _, cx| {
                    r.on_url_done(tag, UrlOutcome::Failed("request failed to start".into()), cx);
                });
            }
        }
        HostAction::CancelUrlRequest { tag } => {
            if let Some(t) = tickets.remove(&tag) {
                t.cancel();
            }
        }
        HostAction::GmMenuInvoke { reg } => {
            let mirror = root
                .update(cx, |r, _, _| r.gm_menus.iter().find(|m| m.reg == reg).map(|m| (m.script_id.clone(), m.reg)))
                .ok()
                .flatten();
            if let Some((script_id, reg)) = mirror {
                if let Some(kid) = find_kid_for_script(shared, &script_id) {
                    gm_push(cx, root, shared, &kid, serde_json::json!({"kind": "menu", "menuId": reg}));
                }
            }
        }
        HostAction::GmNotificationClick { reg } => {
            let _ = reg;
        }
        HostAction::DlPause { id } => shared.lock_downloads().pause(&id),
        HostAction::DlResume { id } => shared.lock_downloads().resume(&id),
        HostAction::DlCancel { id } => shared.lock_downloads().cancel(&id),
        HostAction::DlRemove { id } => shared.lock_downloads().remove(&id),
        HostAction::DlRetry { id } => shared.lock_downloads().retry(&id),
        HostAction::DlMove { id, dir } => shared.lock_downloads().move_task(&id, dir),
        HostAction::DlPauseAll => shared.lock_downloads().pause_all(),
        HostAction::DlResumeAll => shared.lock_downloads().resume_all(),
        HostAction::DlOpenFile { id } => {
            let path = shared.lock_downloads().task(&id).map(|t| t.path.clone());
            if let Some(p) = path {
                if p.exists() {
                    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
                }
            }
        }
        HostAction::DlOpenFolder { id } => {
            let path = shared.lock_downloads().task(&id).map(|t| t.path.clone());
            if let Some(p) = path {
                if let Some(dir) = p.parent() {
                    let _ = std::process::Command::new("explorer").arg(dir.as_os_str()).spawn();
                }
            }
        }
        HostAction::WindowCloseRequest => {
            begin_quit(cx, root, handles, quitting, quit_deadline, false, prefs);
        }
        HostAction::TrayShow => set_window_visible(cx, root, true),
        HostAction::CheckUpdates { manual } => {
            *update_pending_manual = manual;
            tickets.remove(&UPDATE_TAG);
            start_update_check(rt, tickets);
            *last_update_check = now_ms();
            let _ = root.update(cx, |r, _, _| {
                r.prefs.last_update_check_ms = *last_update_check;
                r.save_prefs();
            });
        }
    }
}

fn fetch_script_assets(
    rt: &mut Runtime,
    shared: &Arc<Shared>,
    tickets: &mut HashMap<u64, UrlRequestTicket>,
    fetch_tags: &mut HashMap<u64, (String, String, String)>,
    script_id: &str,
) {
    let missing: Vec<(String, String, String)> = {
        let store = shared.lock_scripts();
        let Some(script) = store.get(script_id) else { return };
        let mut out = Vec::new();
        for url in &script.meta.requires {
            if !script.requires_cache.contains_key(url) {
                out.push((url.clone(), "require".to_string(), url.clone()));
            }
        }
        for (name, url) in &script.meta.resources {
            if !script.resources_cache.contains_key(name) {
                out.push((url.clone(), "resource".to_string(), name.clone()));
            }
        }
        out
    };
    for (url, kind, key) in missing {
        let tag = shared.next_tag.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut spec = UrlRequestSpec::get(UrlRequestTarget::DefaultProfile, url);
        spec.max_response_bytes = 16 * 1024 * 1024;
        spec.timeout_ms = 30_000;
        if let Ok(t) = rt.start_url_request(spec) {
            tickets.insert(tag, t);
            fetch_tags.insert(tag, (script_id.to_string(), kind, key));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_caps(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    rt: &mut Runtime,
    shared: &Arc<Shared>,
    prefs: &oriel_model::Prefs,
    _data_dir: &Path,
    cef_links: &mut HashMap<String, cef_rs_gpui::host_capabilities::DownloadId>,
    cef_rev: &mut HashMap<cef_rs_gpui::host_capabilities::DownloadId, String>,
    auth_backlog: &mut VecDeque<cef_rs_gpui::host_capabilities::AuthRequest>,
) {
    use cef_rs_gpui::host_capabilities::DownloadState;
    let caps = &shared.caps;

    // Downloads: manager-first when enabled; CEF native fallback.
    let downloads: Vec<_> = caps
        .downloads
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect();
    for req in downloads {
        let dir = downloads_dir(prefs);
        let _ = std::fs::create_dir_all(&dir);
        let name = if req.suggested_name.trim().is_empty() {
            "download".to_string()
        } else {
            req.suggested_name.clone()
        };
        let use_manager = prefs.dl_manager_enabled && !req.url.starts_with("file://");
        if use_manager {
            let path = unique_path(&dir, &name);
            let tid = shared.lock_downloads().add(req.url.clone(), name, path);
            cef_rev.insert(req.id, tid.clone());
            cef_links.insert(tid, req.id);
        } else {
            let path = unique_path(&dir, &name);
            let _ = rt.confirm_download(req.id, path.clone());
            let _ = root.update(cx, |r, _, cx| {
                r.downloads.push(crate::app::DownloadItem {
                    id: req.id,
                    url: req.url.clone(),
                    name,
                    received: 0,
                    total: req.total_bytes,
                    state: "downloading".to_string(),
                    path: Some(path),
                    confirmed: true,
                });
                cx.notify();
            });
        }
    }

    // Native download progress (engine-linked ids are ignored: the
    // engine snapshot drives those rows).
    let progress: Vec<_> = caps
        .progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect();
    if !progress.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            for p in progress {
                if cef_rev.contains_key(&p.id) {
                    continue;
                }
                if let Some(item) = r.downloads.iter_mut().find(|d| d.id == p.id) {
                    item.received = p.received_bytes;
                    item.total = p.total_bytes;
                    item.state = match p.state {
                        DownloadState::Complete => "done".to_string(),
                        DownloadState::Canceled => "canceled".to_string(),
                        DownloadState::Interrupted => "failed".to_string(),
                        DownloadState::InProgress => "downloading".to_string(),
                    };
                    if p.full_path.is_some() {
                        item.path = p.full_path.clone();
                    }
                }
            }
            cx.notify();
        });
    }

    // JS dialogs.
    let js: Vec<_> = caps.js_dialogs.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    if !js.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            for d in js {
                r.pending_js.push_back(PendingJs {
                    id: d.id,
                    kind: d.kind,
                    origin: d.origin_url,
                    message: d.message_text,
                });
            }
            cx.notify();
        });
    }
    // Permissions.
    let perms: Vec<_> = caps.permissions.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    if !perms.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            for p in perms {
                r.pending_perm.push_back(p);
            }
            cx.notify();
        });
    }

    // Auth: one at a time in the UI; backlog the rest.
    let auths: Vec<_> = caps.auths.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    auth_backlog.extend(auths);
    if !auth_backlog.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            if r.pending_auth.is_none() {
                if let Some(a) = auth_backlog.pop_front() {
                    r.pending_auth = Some(PendingAuth {
                        id: a.id,
                        origin: a.origin_url,
                        host: a.host,
                        realm: a.realm,
                        is_proxy: a.is_proxy,
                    });
                }
            }
            cx.notify();
        });
    }

    // Certificates.
    let certs: Vec<_> = caps.cert_errors.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    let ccerts: Vec<_> = caps.client_certs.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    if !certs.is_empty() || !ccerts.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            r.pending_cert.extend(certs);
            r.pending_client_cert.extend(ccerts);
            cx.notify();
        });
    }

    // File dialogs.
    let files: Vec<_> = caps.file_dialogs.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    if !files.is_empty() {
        let _ = root.update(cx, |r, _, cx| {
            r.pending_file.extend(files);
            cx.notify();
        });
    }

    // Popups -> new tabs.
    let popups: Vec<_> = caps.popups.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    for p in popups {
        if !p.policy_allowed {
            continue;
        }
        let url = p.target_url.clone();
        let _ = root.update(cx, |r, window, cx| {
            r.new_tab(Some(url), false, window, cx);
        });
    }

    // Cancellations: prune pending UI state.
    let js_c: Vec<_> = caps.js_dialog_cancellations.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    let perm_c: Vec<_> = caps.permission_cancellations.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    let auth_c: Vec<_> = caps.auth_cancellations.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    let cert_c: Vec<_> = caps.cert_cancellations.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    let file_c: Vec<_> = caps.file_dialog_cancellations.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    if !js_c.is_empty() || !perm_c.is_empty() || !auth_c.is_empty() || !cert_c.is_empty() || !file_c.is_empty() {
        auth_backlog.retain(|a| !auth_c.contains(&a.id));
        let _ = root.update(cx, |r, _, cx| {
            r.pending_js.retain(|d| !js_c.contains(&d.id));
            r.pending_perm.retain(|d| !perm_c.contains(&d.id));
            if r.pending_auth.as_ref().map(|a| auth_c.contains(&a.id)).unwrap_or(false) {
                r.pending_auth = None;
            }
            r.pending_cert.retain(|d| !cert_c.contains(&d.id));
            r.pending_file.retain(|d| !file_c.contains(&d.id));
            cx.notify();
        });
    }
}

fn channel_for_kid(shared: &Arc<Shared>, kid: &str) -> Option<GmChannel> {
    shared
        .channels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(kid)
        .cloned()
}

fn find_kid_for_script(shared: &Arc<Shared>, script_id: &str) -> Option<String> {
    shared
        .channels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(_, ch)| ch.script_id == script_id)
        .map(|(kid, _)| kid.clone())
}

fn gm_send_raw(cx: &mut AsyncApp, root: &WindowHandle<ChromaRoot>, shared: &Arc<Shared>, kid: &str, msg: serde_json::Value) {
    let Some(ch) = channel_for_kid(shared, kid) else { return };
    let mut msg = msg;
    msg["nonce"] = serde_json::Value::String(ch.nonce.clone());
    let Ok(json) = serde_json::to_string(&msg) else { return };
    let enc = format!("ORL1R:{kid}:{}", oriel_userscripts::obfuscate(&json, &ch.key));
    let Ok(data) = serde_json::to_string(&enc) else { return };
    let js = format!("window.dispatchEvent(new MessageEvent('message',{{data:{data}}}))");
    let tab_id = ch.tab_id.clone();
    let _ = root.update(cx, |r, _, cx| {
        if let Some(view) = r.views.get(&tab_id).cloned() {
            view.update(cx, |v, _| {
                let _ = v.evaluate_script(js, cef_rs_gpui::js_bridge::JsFrameScope::MainFrame, 5_000);
            });
        }
    });
}

fn gm_push(cx: &mut AsyncApp, root: &WindowHandle<ChromaRoot>, shared: &Arc<Shared>, kid: &str, msg: serde_json::Value) {
    gm_send_raw(cx, root, shared, kid, msg);
}

fn gm_reply(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    shared: &Arc<Shared>,
    kid: &str,
    id: u64,
    ok: bool,
    value: serde_json::Value,
    error: Option<String>,
) {
    let mut msg = serde_json::json!({"reply": true, "id": id, "ok": ok, "value": value});
    if let Some(e) = error {
        msg["error"] = serde_json::Value::String(e);
    }
    gm_send_raw(cx, root, shared, kid, msg);
}

#[allow(clippy::too_many_arguments)]
fn handle_gm(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    shared: &Arc<Shared>,
    prefs: &oriel_model::Prefs,
    _data_dir: &Path,
    msg: GmInbound,
    tickets: &mut HashMap<u64, UrlRequestTicket>,
    pending_xhr: &mut HashMap<u64, PendingXhr>,
    listeners: &mut Vec<GmListener>,
    notifs: &mut HashMap<u64, String>,
    tabdata: &mut HashMap<String, serde_json::Value>,
    next_reg: &mut u64,
    next_listener: &mut u64,
    gm_links: &mut HashMap<String, (String, u64)>,
    scripts_dirty: &mut bool,
) {
    let payload = &msg.payload;
    let Some(rest) = payload.strip_prefix("ORL1:") else { return };
    let Some((kid, b64)) = rest.split_once(':') else { return };
    let Some(ch) = channel_for_kid(shared, kid) else { return };
    let Some(json) = oriel_userscripts::deobfuscate(b64, &ch.key) else { return };
    let Ok(call_msg) = serde_json::from_str::<serde_json::Value>(&json) else { return };
    if call_msg.get("nonce").and_then(|v| v.as_str()) != Some(ch.nonce.as_str()) {
        return;
    }
    let id = call_msg.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
    let call = call_msg.get("call").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let args = call_msg.get("args").cloned().unwrap_or(serde_json::json!([]));
    let arg = |i: usize| args.get(i).cloned().unwrap_or(serde_json::Value::Null);
    let script_id = ch.script_id.clone();
    let tab_id = ch.tab_id.clone();
    let kid_s = kid.to_string();

    let reply_ok = |cx: &mut AsyncApp, v: serde_json::Value| gm_reply(cx, root, shared, &kid_s, id, true, v, None);
    let reply_err = |cx: &mut AsyncApp, e: &str| {
        gm_reply(cx, root, shared, &kid_s, id, false, serde_json::Value::Null, Some(e.to_string()))
    };

    match call.as_str() {
        "getValue" => {
            let key = arg(0).as_str().unwrap_or("").to_string();
            let found = {
                let store = shared.lock_scripts();
                store
                    .get(&script_id)
                    .and_then(|s| s.storage.get(&key).cloned())
                    .map(|v| serde_json::json!({"found": true, "value": v}))
                    .unwrap_or_else(|| serde_json::json!({"found": false, "value": null}))
            };
            reply_ok(cx, found);
        }
        "setValue" => {
            let key = arg(0).as_str().unwrap_or("").to_string();
            let value = arg(1);
            let deleted = arg(2).as_bool().unwrap_or(false);
            let mut old = serde_json::Value::Null;
            let mut failed: Option<String> = None;
            {
                let mut store = shared.lock_scripts();
                if let Some(s) = store.get_mut(&script_id) {
                    old = s.storage.get(&key).cloned().unwrap_or(serde_json::Value::Null);
                    if deleted {
                        s.storage.remove(&key);
                    } else if let Err(e) = s.set_value(&key, value.clone()) {
                        failed = Some(e);
                    }
                }
            }
            if let Some(e) = failed {
                reply_err(cx, &e);
                return;
            }
            *scripts_dirty = true;
            broadcast_value_change(cx, root, shared, listeners, &script_id, &tab_id, &key, old, value.clone(), deleted);
            reply_ok(cx, serde_json::Value::Null);
        }
        "deleteValue" => {
            let key = arg(0).as_str().unwrap_or("").to_string();
            let mut old = serde_json::Value::Null;
            {
                let mut store = shared.lock_scripts();
                if let Some(s) = store.get_mut(&script_id) {
                    old = s.storage.remove(&key).unwrap_or(serde_json::Value::Null);
                }
            }
            *scripts_dirty = true;
            broadcast_value_change(cx, root, shared, listeners, &script_id, &tab_id, &key, old, serde_json::Value::Null, true);
            reply_ok(cx, serde_json::Value::Null);
        }
        "getValues" => {
            let map = {
                let store = shared.lock_scripts();
                let mut m = serde_json::Map::new();
                if let Some(s) = store.get(&script_id) {
                    for (k, v) in &s.storage {
                        m.insert(k.clone(), serde_json::json!({"found": true, "value": v}));
                    }
                }
                serde_json::Value::Object(m)
            };
            reply_ok(cx, map);
        }
        "setValues" => {
            let obj = arg(0);
            let mut changes: Vec<(String, serde_json::Value, serde_json::Value)> = Vec::new();
            if let Some(map) = obj.as_object() {
                let mut store = shared.lock_scripts();
                if let Some(s) = store.get_mut(&script_id) {
                    for (k, v) in map {
                        let old = s.storage.get(k).cloned().unwrap_or(serde_json::Value::Null);
                        if s.set_value(k, v.clone()).is_ok() {
                            changes.push((k.clone(), old, v.clone()));
                        }
                    }
                }
            }
            *scripts_dirty = true;
            for (k, old, new) in changes {
                broadcast_value_change(cx, root, shared, listeners, &script_id, &tab_id, &k, old, new, false);
            }
            reply_ok(cx, serde_json::Value::Null);
        }
        "listValues" => {
            let keys = {
                let store = shared.lock_scripts();
                store
                    .get(&script_id)
                    .map(|s| s.storage.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
            };
            reply_ok(cx, serde_json::json!(keys));
        }
        "addValueChangeListener" => {
            let name = arg(0).as_str().unwrap_or("").to_string();
            let lid = *next_listener;
            *next_listener += 1;
            listeners.push(GmListener {
                script_id: script_id.clone(),
                name,
                listener_id: lid,
                kid: kid_s.clone(),
            });
            reply_ok(cx, serde_json::json!(lid));
        }
        "removeValueChangeListener" => {
            let lid = arg(0).as_u64().unwrap_or(0);
            listeners.retain(|l| l.listener_id != lid);
            reply_ok(cx, serde_json::json!(true));
        }
        "xmlHttpRequest" => {
            let xid = arg(0).as_u64().unwrap_or(0);
            let details = arg(1);
            let url = details.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
            // @connect gate.
            let allowed = {
                let store = shared.lock_scripts();
                store
                    .get(&script_id)
                    .map(|s| oriel_userscripts::connect_allowed(&s.meta.connects, &url, &ch.page_url))
                    .unwrap_or(false)
            };
            if !allowed {
                reply_err(cx, "GM_xmlhttpRequest: host not allowed by @connect");
                return;
            }
            let method_s = details.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_uppercase();
            let method = match method_s.as_str() {
                "POST" => UrlRequestMethod::Post,
                "PUT" => UrlRequestMethod::Put,
                "DELETE" => UrlRequestMethod::Delete,
                "HEAD" => UrlRequestMethod::Head,
                _ => UrlRequestMethod::Get,
            };
            let mut spec = UrlRequestSpec::get(UrlRequestTarget::DefaultProfile, url.clone());
            spec.method = method;
            if let Some(h) = details.get("headers").and_then(|v| v.as_object()) {
                spec.headers = h
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect();
            }
            if let Some(data) = details.get("data").and_then(|v| v.as_str()) {
                spec.upload_body = Some(data.as_bytes().to_vec());
            }
            spec.timeout_ms = details.get("timeout").and_then(|v| v.as_u64()).unwrap_or(30_000);
            if spec.timeout_ms == 0 {
                spec.timeout_ms = 30_000;
            }
            spec.max_response_bytes = 16 * 1024 * 1024;
            let rtype = details
                .get("responseType")
                .and_then(|v| v.as_str())
                .unwrap_or("text")
                .to_string();
            let context = details.get("context").cloned().unwrap_or(serde_json::Value::Null);
            reply_ok(cx, serde_json::Value::Null);
            // Start via a tagged ticket; completion pushes xhr events.
            // We cannot call rt here (not passed), so route through the
            // root action queue.
            let tag = shared.next_tag.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            pending_xhr.insert(
                tag,
                PendingXhr {
                    kid: kid_s.clone(),
                    xid,
                    response_type: rtype,
                    context,
                },
            );
            let _ = root.update(cx, |r, _, _| {
                r.enqueue(HostAction::StartUrlRequest { tag, spec });
            });
            let _ = tickets;
        }
        "xmlHttpRequestAbort" => {
            let xid = arg(0).as_u64().unwrap_or(0);
            let tags: Vec<u64> = pending_xhr
                .iter()
                .filter(|(_, p)| p.xid == xid && p.kid == kid_s)
                .map(|(t, _)| *t)
                .collect();
            for t in tags {
                if let Some(p) = pending_xhr.remove(&t) {
                    if let Some(ticket) = tickets.remove(&t) {
                        ticket.cancel();
                    }
                    gm_push(cx, root, shared, &kid_s, serde_json::json!({
                        "kind": "xhr", "xid": p.xid, "event": "abort",
                        "response": {"status": 0, "statusText": "", "responseText": "", "finalUrl": "", "context": p.context},
                    }));
                }
            }
            reply_ok(cx, serde_json::json!(true));
        }
        "download" => {
            let xid = arg(0).as_u64().unwrap_or(0);
            let url = arg(1).as_str().unwrap_or("").to_string();
            let name = arg(2).as_str().unwrap_or("").to_string();
            let dir = downloads_dir(prefs);
            let _ = std::fs::create_dir_all(&dir);
            let file_name = if name.trim().is_empty() {
                url.rsplit('/').next().and_then(|s| s.split('?').next()).filter(|s| !s.is_empty()).unwrap_or("download").to_string()
            } else {
                name
            };
            let path = unique_path(&dir, &file_name);
            let tid = shared.lock_downloads().add(url, file_name, path);
            gm_links.insert(tid, (kid_s.clone(), xid));
            reply_ok(cx, serde_json::Value::Null);
        }
        "openInTab" => {
            let url = arg(0).as_str().unwrap_or("about:blank").to_string();
            let new_id = root
                .update(cx, |r, window, cx| {
                    let before: std::collections::HashSet<String> =
                        r.session.tabs.iter().map(|t| t.id.clone()).collect();
                    r.new_tab(Some(url), false, window, cx);
                    r.session
                        .tabs
                        .iter()
                        .find(|t| !before.contains(&t.id))
                        .map(|t| t.id.clone())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            reply_ok(cx, serde_json::json!(new_id));
        }
        "getTab" => {
            let key = arg(0)
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| tab_id.clone());
            let v = tabdata.get(&key).cloned().unwrap_or_else(|| serde_json::json!({}));
            reply_ok(cx, v);
        }
        "saveTab" => {
            tabdata.insert(tab_id.clone(), arg(0));
            reply_ok(cx, serde_json::Value::Null);
        }
        "getTabs" => {
            let mut m = serde_json::Map::new();
            for (k, v) in tabdata.iter() {
                m.insert(k.clone(), v.clone());
            }
            reply_ok(cx, serde_json::Value::Object(m));
        }
        "deleteTab" => {
            tabdata.remove(&tab_id);
            reply_ok(cx, serde_json::Value::Null);
        }
        "setClipboard" => {
            let text = arg(0).as_str().unwrap_or("").to_string();
            let _ = root.update(cx, |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            });
            reply_ok(cx, serde_json::json!(true));
        }
        "notification" => {
            let nid = arg(0).as_u64().unwrap_or(0);
            let text = arg(1).as_str().unwrap_or("").to_string();
            let title = arg(2).as_str().unwrap_or("").to_string();
            notifs.insert(nid, kid_s.clone());
            let script_name = {
                let store = shared.lock_scripts();
                store.get(&script_id).map(|s| s.meta.name.clone()).unwrap_or_default()
            };
            let heading = if title.trim().is_empty() { script_name } else { title };
            let _ = root.update(cx, |r, _, cx| {
                r.toast(&heading, &text);
                cx.notify();
            });
            reply_ok(cx, serde_json::json!(true));
        }
        "registerMenuCommand" => {
            let name = arg(0).as_str().unwrap_or("").to_string();
            let reg = *next_reg;
            *next_reg += 1;
            let _ = root.update(cx, |r, _, cx| {
                r.gm_menus.push(crate::app::GmMenuMirror {
                    reg,
                    name,
                    script_id: script_id.clone(),
                });
                cx.notify();
            });
            reply_ok(cx, serde_json::json!(reg));
        }
        "unregisterMenuCommand" => {
            let reg = arg(0).as_u64().unwrap_or(0);
            let _ = root.update(cx, |r, _, cx| {
                r.gm_menus.retain(|m| m.reg != reg);
                cx.notify();
            });
            reply_ok(cx, serde_json::json!(true));
        }
        "webRequest" => {
            let rules = arg(0);
            if let Some(arr) = rules.as_array() {
                let mut store = shared.net.clone();
                for rule in arr {
                    let from = rule
                        .get("from")
                        .or_else(|| rule.get("url"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if from.is_empty() {
                        continue;
                    }
                    let kind = if from.contains('*') {
                        oriel_netstudio::RuleKind::BlockGlob(from)
                    } else {
                        oriel_netstudio::RuleKind::BlockContains(from)
                    };
                    store.add_rule(oriel_netstudio::Rule {
                        id: 0,
                        kind,
                        enabled: true,
                        owner: format!("script:{script_id}"),
                        comment: String::new(),
                    });
                }
            }
            reply_ok(cx, serde_json::json!(true));
        }
        "log" | "info" | "warn" | "error" => {
            eprintln!("[gm:{script_id}] {args}");
            reply_ok(cx, serde_json::Value::Null);
        }
        _ => {
            reply_err(cx, &format!("Unsupported GM call: {call}"));
        }
    }
    let _ = tickets;
}

fn broadcast_value_change(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    shared: &Arc<Shared>,
    listeners: &[GmListener],
    script_id: &str,
    origin_tab: &str,
    key: &str,
    old: serde_json::Value,
    new: serde_json::Value,
    deleted: bool,
) {
    for l in listeners {
        if l.script_id != script_id || l.name != key {
            continue;
        }
        let Some(ch) = channel_for_kid(shared, &l.kid) else { continue };
        let remote = ch.tab_id != origin_tab;
        gm_push(cx, root, shared, &l.kid, serde_json::json!({
            "kind": "valuechange",
            "listener": l.listener_id,
            "name": key,
            "oldValue": old,
            "newValue": if deleted { serde_json::Value::Null } else { new.clone() },
            "remote": remote,
        }));
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_tickets(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    shared: &Arc<Shared>,
    tickets: &mut HashMap<u64, UrlRequestTicket>,
    fetch_tags: &mut HashMap<u64, (String, String, String)>,
    pending_xhr: &mut HashMap<u64, PendingXhr>,
    update_pending_manual: &mut bool,
    update_task: &mut Option<String>,
    data_dir: &Path,
    prefs: &oriel_model::Prefs,
) {
    let tags: Vec<u64> = tickets.keys().copied().collect();
    for tag in tags {
        let state = tickets.get(&tag).map(|t| t.poll());
        let Some(state) = state else { continue };
        match state {
            UrlRequestState::Pending(_) => {}
            UrlRequestState::Completed(resp) => {
                tickets.remove(&tag);
                let outcome = UrlOutcome::Completed {
                    status: resp.http_status,
                    final_url: resp.final_url.clone(),
                    headers: resp.headers.clone(),
                    body: resp.body.clone(),
                };
                if tag == UPDATE_TAG {
                    handle_update_response(cx, root, shared, resp.body.as_slice(), *update_pending_manual, update_task, data_dir, prefs);
                    *update_pending_manual = false;
                    continue;
                }
                if let Some((script_id, kind, key)) = fetch_tags.remove(&tag) {
                    let text = String::from_utf8_lossy(&resp.body).to_string();
                    {
                        let mut store = shared.lock_scripts();
                        if let Some(s) = store.get_mut(&script_id) {
                            if kind == "require" {
                                s.requires_cache.insert(key, text);
                            } else {
                                s.resources_cache.insert(key, text);
                            }
                        }
                    }
                    let _ = root.update(cx, |r, _, cx| {
                        r.save_scripts();
                        r.retry_deferred_injections(cx);
                    });
                    continue;
                }
                if let Some(p) = pending_xhr.remove(&tag) {
                    let status = resp.http_status.unwrap_or(0);
                    let headers = resp
                        .headers
                        .iter()
                        .map(|(k, v)| format!("{k}: {v}"))
                        .collect::<Vec<_>>()
                        .join("\r\n");
                    let text = if p.response_type == "arraybuffer" || p.response_type == "blob" {
                        // Text shim expects responseText; lossy is the
                        // documented best effort for binary payloads.
                        String::from_utf8_lossy(&resp.body).to_string()
                    } else {
                        String::from_utf8_lossy(&resp.body).to_string()
                    };
                    gm_push(cx, root, shared, &p.kid, serde_json::json!({
                        "kind": "xhr", "xid": p.xid, "event": "load",
                        "response": {
                            "status": status, "statusText": "", "responseText": text,
                            "finalUrl": resp.final_url, "responseHeaders": headers,
                            "context": p.context,
                        },
                    }));
                    continue;
                }
                let _ = root.update(cx, |r, _, cx| r.on_url_done(tag, outcome, cx));
            }
            UrlRequestState::Failed(err) => {
                tickets.remove(&tag);
                let msg = format!("{err:?}");
                if tag == UPDATE_TAG {
                    if *update_pending_manual {
                        let _ = root.update(cx, |r, _, cx| {
                            r.toast("Update check failed", "");
                            cx.notify();
                        });
                    }
                    *update_pending_manual = false;
                    continue;
                }
                if fetch_tags.remove(&tag).is_some() {
                    continue;
                }
                if let Some(p) = pending_xhr.remove(&tag) {
                    gm_push(cx, root, shared, &p.kid, serde_json::json!({
                        "kind": "xhr", "xid": p.xid, "event": "error",
                        "response": {"status": 0, "statusText": msg, "responseText": "", "finalUrl": "", "context": p.context},
                    }));
                    continue;
                }
                let _ = root.update(cx, |r, _, cx| {
                    r.on_url_done(tag, UrlOutcome::Failed(msg), cx);
                });
            }
        }
    }
}

fn handle_update_response(
    cx: &mut AsyncApp,
    root: &WindowHandle<ChromaRoot>,
    shared: &Arc<Shared>,
    body: &[u8],
    manual: bool,
    update_task: &mut Option<String>,
    data_dir: &Path,
    prefs: &oriel_model::Prefs,
) {
    let text = String::from_utf8_lossy(body);
    let Some(tag_name) = extract_json_string(&text, "tag_name") else {
        if manual {
            let _ = root.update(cx, |r, _, cx| {
                r.toast("Update check failed", "");
                cx.notify();
            });
        }
        return;
    };
    let latest = parse_version(&tag_name);
    let current = parse_version(CURRENT_VERSION);
    let is_newer = match (latest, current) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    };
    if !is_newer {
        if manual {
            let _ = root.update(cx, |r, _, cx| {
                r.toast("Chroma is up to date", "");
                cx.notify();
            });
        }
        return;
    }
    // Find the setup asset URL.
    let mut setup_url: Option<String> = None;
    let mut rest = text.as_ref() as &str;
    while let Some(at) = rest.find("\"browser_download_url\"") {
        let after = &rest[at..];
        if let Some(u) = extract_json_string(after, "browser_download_url") {
            if u.ends_with(".exe") && u.contains("setup") {
                setup_url = Some(u);
                break;
            }
            if setup_url.is_none() && u.ends_with(".exe") {
                setup_url = Some(u);
            }
        }
        rest = &after[1..];
    }
    let Some(url) = setup_url else {
        if manual {
            let _ = root.update(cx, |r, _, cx| {
                r.toast("Update found, installer missing", &tag_name);
                cx.notify();
            });
        }
        return;
    };
    let dir = data_dir.join("updates");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("chroma-setup.exe");
    let _ = std::fs::remove_file(&path);
    let _ = prefs;
    let tid = shared
        .lock_downloads()
        .add(url, "chroma-setup.exe".to_string(), path);
    *update_task = Some(tid);
    let _ = root.update(cx, |r, _, cx| {
        r.toast("Updating Chroma", &format!("{tag_name} — downloading installer"));
        cx.notify();
    });
}
