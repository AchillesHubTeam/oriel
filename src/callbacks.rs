//! CEF view callbacks: wire a freshly attached `CefBrowser` to the
//! root entity, keep the model mirrors in sync, and inject userscripts
//! at the right document phase.

use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc};

use gpui::{App, Context, Entity, WeakEntity};
use oriel_userscripts::RunAt;

use cef_rs_gpui::CefBrowser;
use cef_rs_gpui::contracts::ShortcutId;
use cef_rs_gpui::dispatcher::UiWakeSender;
use cef_rs_gpui::events::{
    BeforeUnloadInfo, ConsoleMessageInfo, LoadEndInfo, LoadErrorInfo, LoadStartInfo,
    LoadingStateChange,
};
use cef_rs_gpui::{EvalCompletedCallback, JsMessageCallback};
use cef_rs_gpui::ports::UiDispatcher as _;
use cef_rs_gpui::js_bridge::{EvalOutcome, EvalRequestId, JsFrameScope};

use crate::app::ChromaRoot;
use crate::host::{GmChannel, GmInbound};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Start,
    End,
    Idle,
}

fn mime_for_url(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".css") {
        "text/css"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "text/javascript"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "text/plain"
    }
}

impl ChromaRoot {
    /// Inject every enabled script matching the tab's current URL for
    /// this document phase. Assets (@require/@resource) must be cached;
    /// missing ones are fetched by the driver and injection retried.
    pub fn inject_scripts(&mut self, tab_id: &str, phase: Phase, cx: &mut Context<Self>) {
        if !self.prefs.userscripts_enabled {
            return;
        }
        let Some(view) = self.views.get(tab_id).cloned() else {
            return;
        };
        let url = self
            .session
            .tab(tab_id)
            .map(|t| t.url.clone())
            .filter(|u| !u.is_empty())
            .or_else(|| self.tab_ui.get(tab_id).map(|u| u.url.clone()))
            .unwrap_or_default();
        if url.is_empty() || url == "about:blank" {
            return;
        }
        // Collect matching scripts under the lock, then drop it.
        struct Todo {
            id: String,
            source: String,
            meta: oriel_userscripts::Metadata,
            requires: Vec<String>,
            resources: std::collections::BTreeMap<String, (String, String)>,
            values: serde_json::Value,
            ready: bool,
        }
        let todos: Vec<Todo> = {
            let store = self.shared.lock_scripts();
            let mut out = Vec::new();
            for script in store.matching(&url, true) {
                if !script.enabled {
                    continue;
                }
                let want = match phase {
                    Phase::Start => script.meta.run_at == RunAt::DocumentStart,
                    Phase::End => script.meta.run_at != RunAt::DocumentIdle,
                    Phase::Idle => script.meta.run_at == RunAt::DocumentIdle,
                };
                if !want {
                    continue;
                }
                let ready = script
                    .meta
                    .requires
                    .iter()
                    .all(|u| script.requires_cache.contains_key(u))
                    && script
                        .meta
                        .resources
                        .iter()
                        .all(|(n, _)| script.resources_cache.contains_key(n));
                let mut composed = String::new();
                for u in &script.meta.requires {
                    if let Some(body) = script.requires_cache.get(u) {
                        composed.push_str(body);
                        composed.push_str("\n;\n");
                    }
                }
                composed.push_str(&script.source);
                let resources = script
                    .meta
                    .resources
                    .iter()
                    .filter_map(|(name, u)| {
                        script
                            .resources_cache
                            .get(name)
                            .map(|text| (name.clone(), (text.clone(), mime_for_url(u).to_string())))
                    })
                    .collect();
                let values =
                    serde_json::Value::Object(script.storage.clone().into_iter().collect());
                out.push(Todo {
                    id: script.id.clone(),
                    source: composed,
                    meta: script.meta.clone(),
                    requires: script.meta.requires.clone(),
                    resources,
                    values,
                    ready,
                });
            }
            out
        };
        for todo in todos {
            if !todo.ready {
                if !self
                    .deferred_inject
                    .iter()
                    .any(|(t, s)| t == tab_id && s == &todo.id)
                {
                    self.deferred_inject.push((tab_id.to_string(), todo.id.clone()));
                }
                self.enqueue(crate::host::HostAction::FetchAssets {
                    script_id: todo.id.clone(),
                });
                continue;
            }
            let (kid, nonce, key) = {
                let mut rng = self.shared.rng.lock().unwrap_or_else(|e| e.into_inner());
                rng.channel()
            };
            self.shared.lock_channels().insert(
                kid.clone(),
                GmChannel {
                    tab_id: tab_id.to_string(),
                    script_id: todo.id.clone(),
                    nonce: nonce.clone(),
                    key: key.clone(),
                    page_url: url.clone(),
                },
            );
            let ctx = oriel_userscripts::InjectContext {
                script_id: todo.id.clone(),
                nonce,
                kid,
                key,
                resources: todo.resources,
                values: todo.values,
            };
            let js = oriel_userscripts::build_injection(&todo.source, &todo.meta, &ctx);
            let _ = view.update(cx, |v, _| {
                v.evaluate_script(js, JsFrameScope::MainFrame, 10_000)
            });
            let mut store = self.shared.lock_scripts();
            store.touch_run(&todo.id);
        }
    }

    pub fn retry_deferred_injections(&mut self, cx: &mut Context<Self>) {
        let pending = std::mem::take(&mut self.deferred_inject);
        for (tab_id, script_id) in pending {
            let still = self
                .shared
                .lock_scripts()
                .get(&script_id)
                .map(|s| s.enabled)
                .unwrap_or(false);
            if still && self.views.contains_key(&tab_id) {
                self.inject_scripts(&tab_id, Phase::End, cx);
            }
        }
    }

    pub fn on_title_changed(&mut self, tab_id: &str, title: String, cx: &mut Context<Self>) {
        let mut changed = false;
        if !title.is_empty() {
            if let Some(t) = self.session.tab_mut(tab_id) {
                if t.title != title {
                    t.title = title.clone();
                    changed = true;
                }
            }
            if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                ui.title = title;
            }
        }
        if changed {
            self.save_session();
        }
        cx.notify();
    }

    pub fn on_address_changed(&mut self, tab_id: &str, addr: String, cx: &mut Context<Self>) {
        let private = self.session.tab(tab_id).map(|t| t.private).unwrap_or(false);
        if let Some(t) = self.session.tab_mut(tab_id) {
            if t.url != addr {
                t.url = addr.clone();
                t.empty = addr == "about:blank";
            }
        }
        let editing = self.active_tab_id().as_deref() == Some(tab_id)
            && matches!(self.active_field, Some(crate::app::FieldId::Address(_)));
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            let navigated = ui.url != addr;
            ui.url = addr.clone();
            ui.secure = addr.starts_with("https://");
            if navigated {
                ui.reader_open = false;
                ui.load_error = None;
            }
            if !editing {
                let shown = if addr == "about:blank" {
                    String::new()
                } else {
                    addr.clone()
                };
                ui.addr.set_from_external(&shown);
            }
        }
        let _ = private;
        self.save_session();
        cx.notify();
    }

    pub fn on_loading_state(&mut self, tab_id: &str, state: LoadingStateChange, cx: &mut Context<Self>) {
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.loading = state.is_loading;
            ui.can_back = state.can_go_back;
            ui.can_fwd = state.can_go_forward;
        }
        cx.notify();
    }

    pub fn on_load_started(&mut self, tab_id: &str, info: LoadStartInfo, cx: &mut Context<Self>) {
        if info.is_main_frame {
            if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                ui.loading = true;
                ui.load_error = None;
            }
            self.inject_scripts(tab_id, Phase::Start, cx);
        }
        cx.notify();
    }

    pub fn on_document_available(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.inject_scripts(tab_id, Phase::End, cx);
        cx.notify();
    }

    pub fn on_load_finished(&mut self, tab_id: &str, info: LoadEndInfo, cx: &mut Context<Self>) {
        if !info.is_main_frame {
            return;
        }
        let (url, title, private) = match self.session.tab(tab_id) {
            Some(t) => (t.url.clone(), t.title.clone(), t.private),
            None => return,
        };
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.loading = false;
            ui.http_status = Some(info.http_status_code);
        }
        if !private && (url.starts_with("http://") || url.starts_with("https://")) {
            self.history.record(&url, &title);
            self.save_history();
        }
        self.inject_scripts(tab_id, Phase::Idle, cx);
        cx.notify();
    }

    pub fn on_load_error(&mut self, tab_id: &str, info: LoadErrorInfo, cx: &mut Context<Self>) {
        if info.is_main_frame && !info.cancelled {
            if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                ui.load_error = Some(info.error_code);
                ui.loading = false;
            }
        }
        cx.notify();
    }

    pub fn on_favicon_urls(&mut self, tab_id: &str, urls: Vec<String>, cx: &mut Context<Self>) {
        if let Some(first) = urls.into_iter().next() {
            if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                ui.favicon_url = Some(first.clone());
            }
            if let Some(t) = self.session.tab_mut(tab_id) {
                if !t.private {
                    t.favicon = Some(first.clone());
                }
            }
            self.save_session();
            // Fetch the icon bytes through the driver (no reqwest here).
            let tag = self.shared.alloc_tag();
            self.favicon_tags.insert(tag, tab_id.to_string());
            self.enqueue(crate::host::HostAction::StartUrlRequest {
                tag,
                spec: cef_rs_gpui::url_request_contracts::UrlRequestSpec::get(
                    cef_rs_gpui::url_request_contracts::UrlRequestTarget::DefaultProfile,
                    first,
                ),
            });
        }
        cx.notify();
    }

    pub fn on_zoom_changed(&mut self, tab_id: &str, level: f64, cx: &mut Context<Self>) {
        let factor = 1.2f64.powf(level) as f32;
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.zoom = factor;
        }
        if let Some(t) = self.session.tab_mut(tab_id) {
            t.zoom = factor;
        }
        cx.notify();
    }

    pub fn on_muted_changed(&mut self, tab_id: &str, muted: bool, cx: &mut Context<Self>) {
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.muted = muted;
        }
        cx.notify();
    }

    pub fn on_before_unload(&mut self, tab_id: &str, info: BeforeUnloadInfo, cx: &mut Context<Self>) {
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.pending_beforeunload = Some((info.request, info.is_reload));
        }
        if self.active_tab_id().as_deref() != Some(tab_id) {
            let title = self
                .session
                .tab(tab_id)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            self.toast("Page wants to stay", &title);
        }
        cx.notify();
    }

    pub fn on_eval_completed(&mut self, eval_id: EvalRequestId, outcome: EvalOutcome, cx: &mut Context<Self>) {
        if Some(eval_id.sequence) == self.reader_eval.map(|e| e.sequence) {
            self.reader_eval = None;
            if let EvalOutcome::Value(v) = outcome {
                let text = extract_reader_text(&v);
                if let Some(tab) = self.active_tab_id() {
                    if let Some(ui) = self.tab_ui.get_mut(&tab) {
                        ui.reader_text = text;
                        ui.reader_open = true;
                    }
                }
            }
        } else if Some(eval_id.sequence) == self.find_eval.map(|e| e.sequence) {
            self.find_eval = None;
            let found = matches!(outcome, EvalOutcome::Value(ref v) if v == "true");
            if let Some(tab) = self.active_tab_id() {
                if let Some(ui) = self.tab_ui.get_mut(&tab) {
                    ui.find_status = if found { "Found".into() } else { "Not found".into() };
                }
            }
        }
        cx.notify();
    }
}

fn extract_reader_text(v: &str) -> String {
    // The reader extractor returns a JSON string containing an array.
    let inner: String = serde_json::from_str(v)
        .ok()
        .and_then(|val| match val {
            serde_json::Value::String(s) => Some(s),
            other => Some(other.to_string()),
        })
        .unwrap_or_else(|| v.to_string());
    if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&inner) {
        let parts: Vec<String> = items
            .iter()
            .filter_map(|i| i.as_str().map(|s| s.to_string()))
            .collect();
        parts.join("\n\n")
    } else {
        inner
    }
}

/// Wire all view callbacks for a freshly attached browser.
pub fn wire_view(
    view: &mut CefBrowser,
    tab_id: &str,
    weak: WeakEntity<ChromaRoot>,
    gm_inbox: Rc<RefCell<VecDeque<GmInbound>>>,
    wake: Arc<UiWakeSender>,
    shared: Arc<crate::host::Shared>,
) {
    let tab = tab_id.to_string();

    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_title_changed(Some(Box::new(move |title, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_title_changed(&t, title.clone(), cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_address_changed(Some(Box::new(move |addr, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_address_changed(&t, addr.clone(), cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_loading_state_changed(Some(Box::new(move |state, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_loading_state(&t, state, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_load_started(Some(Box::new(move |info, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_load_started(&t, info, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_document_available_in_main_frame(Some(Box::new(move |(), _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_document_available(&t, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_load_finished(Some(Box::new(move |info, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_load_finished(&t, info, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_load_error(Some(Box::new(move |info, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_load_error(&t, info, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_favicon_urls_changed(Some(Box::new(move |urls, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_favicon_urls(&t, urls.clone(), cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_zoom_level_changed(Some(Box::new(move |level, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_zoom_changed(&t, level, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_audio_muted_changed(Some(Box::new(move |muted, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_muted_changed(&t, muted, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_before_unload(Some(Box::new(move |info, _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_before_unload(&t, info, cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_console_message(Some(Box::new(move |info: ConsoleMessageInfo, _, _, _app| {
            eprintln!("[chroma console tab={t}] {:?}: {}", info.severity, info.message);
        })));
    }
    {
        // Shortcuts need &mut Window, which only the driver-side
        // WindowHandle update can supply: queue + wake, driver drains.
        let shared2 = shared.clone();
        let wake2 = wake.clone();
        view.set_on_shortcut(Some(Box::new(move |id: ShortcutId, _, _, _app| {
            shared2
                .shortcut_events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_back(id);
            let _ = wake2.wake();
        })));
    }
    {
        let inbox = gm_inbox.clone();
        let wake2 = wake.clone();
        let t = tab.clone();
        view.set_on_js_message(Some(Box::new(move |origin, payload, _, _, _app| {
            let inner = unwrap_js_payload(&payload);
            if inner.starts_with("ORL1:") {
                inbox.borrow_mut().push_back(GmInbound {
                    tab_id: t.clone(),
                    origin,
                    payload: inner,
                });
                let _ = wake2.wake();
            }
        })));
    }
    {
        let rw = weak.clone();
        view.set_on_eval_completed(Some(Box::new(move |eval_id, outcome, _, _, app| {
            let rw = rw.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| root.on_eval_completed(eval_id, outcome.clone(), cx));
            });
        })));
    }
    {
        let rw = weak.clone();
        let t = tab.clone();
        view.set_on_close_cancelled(Some(Box::new(move |(), _, _, app| {
            let rw = rw.clone();
            let t = t.clone();
            app.defer(move |app| {
                let _ = rw.update(app, |root, cx| {
                    if let Some(ui) = root.tab_ui.get_mut(&t) {
                        ui.closing = false;
                    }
                    root.toast("Close prevented", "The page cancelled closing this tab.");
                    cx.notify();
                });
            });
        })));
    }
}

fn unwrap_js_payload(payload: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(serde_json::Value::String(s)) => s,
        _ => payload.to_string(),
    }
}

// Keep App referenced for the callback signatures.
#[allow(dead_code)]
fn _app_marker(_: &App) {}
