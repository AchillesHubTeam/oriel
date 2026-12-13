//! ChromaRoot: the GPUI chrome entity. Owns the session/prefs/history/
//! bookmarks mirrors, every text field, the live CEF view entities, and
//! all overlay/panel state. The CEF Runtime itself lives in the driver
//! task (`driver.rs`); this entity talks to it through `HostAction`.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Point, ScrollHandle, Styled as _, UTF16Selection, Window, div, px,
};
use oriel_model::{
    Bookmarks, History, Look, Pin, Prefs, Session, Space, Suggestion, Tab, TabLayout, new_id,
    normalize_address, suggestions as build_suggestions,
};

use cef_rs_gpui::CefBrowser;
use cef_rs_gpui::contracts::ShortcutId;
use cef_rs_gpui::dispatcher::UiWakeSender;
use cef_rs_gpui::ports::UiDispatcher as _;
use cef_rs_gpui::host_capabilities::{
    CertificateErrorRequest, ClientCertificateRequest, DownloadId, DownloadRequest,
    FileDialogKind, FileDialogRequest, HostRequestId, JsDialogKind, JsDialogRequest,
    PermissionRequest,
};
use cef_rs_gpui::js_bridge::{EvalOutcome, EvalRequestId, JsFrameScope};
use cef_rs_gpui::ports::RequestId as BeforeUnloadRequestId;

use crate::host::{GmInbound, HostAction, Shared, UrlOutcome};
use crate::text_input::{
    KeyEditOutcome, TextFieldLayoutCache, TextFieldRenderSpec, apply_editor_key_down_masked,
    ensure_parent_window_win32_focus, mask_display_text, plain_to_masked_offset,
    render_text_field_box,
};
use crate::textbuf::TextBuffer;
use crate::theme::Theme;

// ------------------------------------------------------------------ types

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FieldId {
    Address(String),
    Find(String),
    JsPrompt,
    AuthUser,
    AuthPass,
    PathPrompt,
    StudioFilter,
    StudioReqUrl,
    StudioReqBody,
    StudioRuleFind,
    StudioRuleReplace,
    StudioRuleStatus,
    StudioRuleMime,
    StudioRuleBody,
    ScriptStorageKey,
    ScriptEditor,
    ScriptImport,
    ScriptQuery,
    SpaceName,
    SettingsDir,
    HistoryQuery,
    BmSearch,
    BmTitle,
    BmUrl,
}

impl FieldId {
    pub fn multiline(&self) -> bool {
        matches!(
            self,
            FieldId::ScriptEditor | FieldId::StudioReqBody | FieldId::StudioRuleBody
        )
    }
    pub fn masked(&self) -> bool {
        matches!(self, FieldId::AuthPass)
    }
}

pub struct FieldState {
    pub buf: TextBuffer,
    pub cache: Rc<RefCell<TextFieldLayoutCache>>,
}

impl Default for FieldState {
    fn default() -> Self {
        FieldState {
            buf: TextBuffer::new(""),
            cache: Rc::new(RefCell::new(TextFieldLayoutCache::default())),
        }
    }
}

impl FieldState {
    pub fn new(text: &str) -> Self {
        FieldState {
            buf: TextBuffer::new(text),
            cache: Rc::new(RefCell::new(TextFieldLayoutCache::default())),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay {
    None,
    History,
    Bookmarks,
    Settings,
    Downloads,
    Scripts,
    Studio,
}

/// Rotated on the home tab each time it is opened.
pub const HOME_FACTS: &[&str] = &[
    "Did you know? The first web browser was created by Tim Berners-Lee in 1990.",
    "Chroma runs on Chromium 156 with GPUI-native chrome: no web UI, no webview.",
    "Tip: hold Alt and press 1-9 to switch spaces.",
    "Tip: Ctrl+Shift+N opens a private tab. Nothing is kept about it.",
    "Tip: right-click a tab to pin it to its space.",
    "Chroma blocks ads and trackers by default. Settings > Privacy.",
    "Tip: F12 opens the developer console with Network Studio.",
    "Network Studio can hold, edit and resend requests. F12 > Network Studio.",
    "Tip: Ctrl+Tab cycles tabs; Ctrl+W on a pinned tab puts it to sleep.",
    "Userscripts run built in. Open the Manager from the sidebar.",
    "Tip: downloads are segmented and resumable. Settings > Downloads.",
    "The first website, info.cern.ch, is still online.",
    "Tip: Settings > Appearance sets theme, accent colour and tabs layout.",
    "Tip: close Chroma to the tray and media and downloads keep running.",
    "HTML was proposed in 1989; the web opened to the public in 1991.",
    "Tip: middle-click a bookmark to open it in a new tab.",
];

pub struct TabUi {
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub can_back: bool,
    pub can_fwd: bool,
    pub favicon_url: Option<String>,
    pub zoom: f32,
    pub muted: bool,
    pub secure: bool,
    pub http_status: Option<i32>,
    pub addr: TextBuffer,
    pub addr_cache: Rc<RefCell<TextFieldLayoutCache>>,
    pub find_open: bool,
    pub find: TextBuffer,
    pub find_cache: Rc<RefCell<TextFieldLayoutCache>>,
    pub find_status: String,
    pub devtools_open: bool,
    pub reader_open: bool,
    pub reader_text: String,
    pub pending_beforeunload: Option<(BeforeUnloadRequestId, bool)>,
    pub closing: bool,
    pub favicon_png: Option<Vec<u8>>,
    pub load_error: Option<i32>,
}

impl TabUi {
    pub(crate) fn new(url: &str) -> Self {
        TabUi {
            title: String::new(),
            url: url.to_string(),
            loading: false,
            can_back: false,
            can_fwd: false,
            favicon_url: None,
            zoom: 1.0,
            muted: false,
            secure: url.starts_with("https://"),
            http_status: None,
            addr: TextBuffer::new(url),
            addr_cache: Rc::new(RefCell::new(TextFieldLayoutCache::default())),
            find_open: false,
            find: TextBuffer::new(""),
            find_cache: Rc::new(RefCell::new(TextFieldLayoutCache::default())),
            find_status: String::new(),
            devtools_open: false,
            reader_open: false,
            reader_text: String::new(),
            pending_beforeunload: None,
            closing: false,
            favicon_png: None,
            load_error: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DownloadItem {
    pub id: DownloadId,
    pub url: String,
    pub name: String,
    pub received: u64,
    pub total: Option<u64>,
    pub state: String,
    pub path: Option<PathBuf>,
    pub confirmed: bool,
}

#[derive(Clone)]
pub struct PendingJs {
    pub id: HostRequestId,
    pub kind: JsDialogKind,
    pub origin: String,
    pub message: String,
}

#[derive(Clone)]
pub struct GmMenuMirror {
    pub reg: u64,
    pub name: String,
    pub script_id: String,
}

#[derive(Clone)]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub gm_reg: Option<u64>,
    pub script_id: Option<String>,
    pub at: Instant,
}

#[derive(Clone)]
pub struct PendingAuth {
    pub id: HostRequestId,
    pub origin: String,
    pub host: String,
    pub realm: String,
    pub is_proxy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShortcutKind {
    NewTab,
    CloseTabOrWindow,
    FocusAddress,
    Find,
    Reload,
    Reader,
    ReopenTab,
    PrivateTab,
    DevTools,
    TabByIndex(usize),
    SpaceByIndex(usize),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Back,
    Forward,
    Fullscreen,
    Switcher,
    History,
    Downloads,
    ScriptsManager,
    NetworkStudio,
    Settings,
    Print,
    Mute,
    BookmarkToggle,
}

// -------------------------------------------------------------------- root

pub struct ChromaRoot {
    pub shared: Arc<Shared>,
    pub actions: Rc<RefCell<VecDeque<HostAction>>>,
    pub gm_inbox: Rc<RefCell<VecDeque<GmInbound>>>,
    pub wake: Arc<UiWakeSender>,

    pub data_dir: PathBuf,
    pub session: Session,
    pub prefs: Prefs,
    pub history: History,
    pub bookmarks: Bookmarks,

    pub views: HashMap<String, Entity<CefBrowser>>,
    pub tab_ui: HashMap<String, TabUi>,

    pub focus: FocusHandle,
    pub active_field: Option<FieldId>,
    pub fields: HashMap<FieldId, FieldState>,

    pub suggestions: Vec<Suggestion>,
    pub sugg_sel: usize,
    pub sugg_for: Option<String>,

    pub overlay: Overlay,
    pub toasts: Vec<Toast>,
    pub downloads: Vec<DownloadItem>,
    pub pending_js: VecDeque<PendingJs>,
    pub pending_perm: VecDeque<PermissionRequest>,
    pub pending_auth: Option<PendingAuth>,
    pub pending_cert: VecDeque<CertificateErrorRequest>,
    pub pending_client_cert: VecDeque<ClientCertificateRequest>,
    pub pending_file: VecDeque<FileDialogRequest>,
    pub cancellations: HashSet<u64>,

    pub script_sel: Option<String>,
    pub studio_sel: Option<u64>,
    pub studio_tab: usize, // 0 headers, 1 body, 2 response
    pub studio_rules_open: bool,

    pub menu_open: bool,
    pub space_menu: Option<String>,
    pub editing_space: Option<String>,
    pub adding_space: bool,
    pub bm_editing: Option<String>,
    pub bm_folder: String,
    pub home_fact_idx: usize,
    pub last_max_toggle: Option<std::time::Instant>,
    pub switcher_open: bool,
    pub switcher_idx: usize,
    pub sidebar_dragging: bool,
    pub scrolls: HashMap<String, ScrollHandle>,
    pub gm_menus: Vec<GmMenuMirror>,
    pub deferred_inject: Vec<(String, String)>,
    pub reader_eval: Option<EvalRequestId>,
    pub find_eval: Option<EvalRequestId>,
    pub status_line: Option<(String, Instant)>,
    pub favicon_tags: HashMap<u64, String>,
    pub sugg_tag: Option<u64>,
    pub remote_suggestions: Vec<Suggestion>,
    pub studio_tags: HashMap<u64, (oriel_netstudio::ResendSpec, String)>,
}

pub fn default_data_dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("Chroma");
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ChromaData")
}

impl ChromaRoot {
    pub fn new(
        shared: Arc<Shared>,
        actions: Rc<RefCell<VecDeque<HostAction>>>,
        gm_inbox: Rc<RefCell<VecDeque<GmInbound>>>,
        wake: Arc<UiWakeSender>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let data_dir = default_data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut session: Session =
            oriel_model::load_json(&data_dir.join("session.json"), Session::default());
        let mut prefs: Prefs =
            oriel_model::load_json(&data_dir.join("prefs.json"), Prefs::default());
        prefs.clamp();
        let history: History =
            oriel_model::load_json(&data_dir.join("history.json"), History::default());
        let bookmarks: Bookmarks =
            oriel_model::load_json(&data_dir.join("bookmarks.json"), Bookmarks::default());
        {
            let store: oriel_userscripts::ScriptStore = oriel_model::load_json(
                &data_dir.join("scripts.json"),
                oriel_userscripts::ScriptStore::default(),
            );
            let mut cur = shared.lock_scripts();
            cur.scripts = store.scripts;
            if cur.scripts.is_empty() {
                for (name, src) in oriel_userscripts::builtin_scripts() {
                    let _ = name;
                    let _ = cur.install(src, "builtin");
                }
            }
        }
        shared.net_prefs.apply(&prefs);
        shared
            .net
            .set_capture(true, prefs.net_capture_bodies);

        if !prefs.restore_tabs {
            session = Session::default();
        }
        if session.spaces.is_empty() {
            session = Session::default();
        }
        if !session.spaces.iter().any(|s| s.id == session.active_space) {
            session.active_space = session.spaces[0].id.clone();
        }
        // Tabs past the lazy-restore budget start asleep.
        let active_ids: HashSet<String> = session
            .active_by_space
            .values()
            .filter(|v| !v.is_empty())
            .cloned()
            .collect();
        let eager = session.tabs.len() <= 8;
        for t in session.tabs.iter_mut() {
            if !eager && !active_ids.contains(&t.id) {
                t.asleep = true;
            }
        }

        let focus = cx.focus_handle();
        let focus2 = focus.clone();
        cx.on_focus_out(&focus2, window, |this: &mut Self, _, _, _cx| {
            this.active_field = None;
        })
        .detach();

        ChromaRoot {
            shared,
            actions,
            gm_inbox,
            wake,
            data_dir,
            session,
            prefs,
            history,
            bookmarks,
            views: HashMap::new(),
            tab_ui: HashMap::new(),
            focus,
            active_field: None,
            fields: HashMap::new(),
            suggestions: Vec::new(),
            sugg_sel: 0,
            sugg_for: None,
            overlay: Overlay::None,
            toasts: Vec::new(),
            downloads: Vec::new(),
            pending_js: VecDeque::new(),
            pending_perm: VecDeque::new(),
            pending_auth: None,
            pending_cert: VecDeque::new(),
            pending_client_cert: VecDeque::new(),
            pending_file: VecDeque::new(),
            cancellations: HashSet::new(),
            script_sel: None,
            studio_sel: None,
            studio_tab: 0,
            studio_rules_open: false,
            menu_open: false,
            space_menu: None,
            editing_space: None,
            adding_space: false,
            bm_editing: None,
            bm_folder: String::new(),
            home_fact_idx: 0,
            last_max_toggle: None,
            switcher_open: false,
            switcher_idx: 0,
            sidebar_dragging: false,
            scrolls: HashMap::new(),
            gm_menus: Vec::new(),
            deferred_inject: Vec::new(),
            reader_eval: None,
            find_eval: None,
            status_line: None,
            favicon_tags: HashMap::new(),
            sugg_tag: None,
            remote_suggestions: Vec::new(),
            studio_tags: HashMap::new(),
        }
    }

    // ------------------------------------------------------------ plumbing

    pub fn enqueue(&self, action: HostAction) {
        self.actions.borrow_mut().push_back(action);
        let _ = self.wake.wake();
    }

    pub fn theme(&self, window: &Window) -> Theme {
        let mut t = Theme::for_look(self.prefs.look, window);
        if self.prefs.accent_color != 0 {
            t.accent = self.prefs.accent_color;
        }
        t
    }

    pub fn save_session(&self) {
        let _ = oriel_model::save_json(&self.data_dir.join("session.json"), &self.session);
    }
    pub fn save_prefs(&self) {
        let _ = oriel_model::save_json(&self.data_dir.join("prefs.json"), &self.prefs);
        self.shared.net_prefs.apply(&self.prefs);
        self.shared.net.set_capture(true, self.prefs.net_capture_bodies);
    }
    pub fn save_history(&self) {
        let _ = oriel_model::save_json(&self.data_dir.join("history.json"), &self.history);
    }
    pub fn save_bookmarks(&self) {
        let _ = oriel_model::save_json(&self.data_dir.join("bookmarks.json"), &self.bookmarks);
    }
    pub fn save_scripts(&self) {
        let store = self.shared.lock_scripts().clone();
        let _ = oriel_model::save_json(&self.data_dir.join("scripts.json"), &store);
    }

    pub fn downloads_dir(&self) -> PathBuf {
        if self.prefs.downloads_dir.trim().is_empty() {
            if let Some(u) = std::env::var_os("USERPROFILE") {
                return PathBuf::from(u).join("Downloads");
            }
            return self.data_dir.join("Downloads");
        }
        PathBuf::from(&self.prefs.downloads_dir)
    }

    pub fn toast(&mut self, title: &str, body: &str) {
        self.toasts.push(Toast {
            title: title.to_string(),
            body: body.to_string(),
            gm_reg: None,
            script_id: None,
            at: Instant::now(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn set_status(&mut self, msg: &str) {
        self.status_line = Some((msg.to_string(), Instant::now()));
    }

    pub fn scroll_handle(&mut self, key: &str) -> ScrollHandle {
        self.scrolls
            .entry(key.to_string())
            .or_insert_with(ScrollHandle::new)
            .clone()
    }

    // ------------------------------------------------------------- fields

    pub fn field_state(&mut self, id: &FieldId) -> &mut FieldState {
        self.fields.entry(id.clone()).or_insert_with(FieldState::default)
    }

    pub fn field_text(&mut self, id: &FieldId) -> String {
        self.field_state(id).buf.text.clone()
    }

    pub fn set_field_text(&mut self, id: &FieldId, text: &str, select_all: bool) {
        let st = self.field_state(id);
        st.buf.set_from_external(text);
        if select_all {
            st.buf.focus_select_all();
        }
        st.cache.borrow_mut().reset_scroll();
        st.buf.scroll_x = 0.0;
        st.buf.scroll_y = 0.0;
    }

    /// (buffer, cache, masked, multiline) for the active field.
    fn active_parts(&mut self) -> Option<(&mut TextBuffer, Rc<RefCell<TextFieldLayoutCache>>, bool, bool)> {
        let id = self.active_field.clone()?;
        let (masked, multiline) = (id.masked(), id.multiline());
        match &id {
            FieldId::Address(tab) | FieldId::Find(tab) => {
                let tab = tab.clone();
                let is_addr = matches!(id, FieldId::Address(_));
                if is_addr {
                    let ui = self.tab_ui.get_mut(&tab)?;
                    Some((&mut ui.addr, ui.addr_cache.clone(), masked, multiline))
                } else {
                    let ui = self.tab_ui.get_mut(&tab)?;
                    Some((&mut ui.find, ui.find_cache.clone(), masked, multiline))
                }
            }
            _ => {
                let st = self.fields.entry(id).or_insert_with(FieldState::default);
                Some((&mut st.buf, st.cache.clone(), masked, multiline))
            }
        }
    }

    fn active_buffer(&mut self) -> Option<&mut TextBuffer> {
        self.active_parts().map(|(b, _, _, _)| b)
    }

    fn active_cache(&self) -> Option<Rc<RefCell<TextFieldLayoutCache>>> {
        let id = self.active_field.as_ref()?;
        match id {
            FieldId::Address(tab) => self.tab_ui.get(tab).map(|u| u.addr_cache.clone()),
            FieldId::Find(tab) => self.tab_ui.get(tab).map(|u| u.find_cache.clone()),
            other => self.fields.get(other).map(|f| f.cache.clone()),
        }
    }

    pub fn focus_field(&mut self, id: FieldId, window: &mut Window, cx: &mut Context<Self>) {
        self.active_field = Some(id);
        ensure_parent_window_win32_focus(window);
        let handle = self.focus.clone();
        window.focus(&handle, cx);
        window.notify_text_input_changed(&handle);
        cx.notify();
    }

    pub fn blur_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_field = None;
        let handle = self.focus.clone();
        window.notify_text_input_changed(&handle);
        cx.notify();
    }

    /// Render one field box. `id` must stay valid for the call.
    pub fn field_el(
        &mut self,
        id: FieldId,
        placeholder: &str,
        theme: &Theme,
        height: Option<f32>,
        flex_1: bool,
        font_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.field_el_styled(id, placeholder, theme, height, flex_1, font_size, 10.0, 6.0, false, cx)
    }

    /// Field box with explicit padding, corner radius and optional bare
    /// (chromeless) rendering for fields hosted inside a custom pill.
    #[allow(clippy::too_many_arguments)]
    pub fn field_el_styled(
        &mut self,
        id: FieldId,
        placeholder: &str,
        theme: &Theme,
        height: Option<f32>,
        flex_1: bool,
        font_size: f32,
        pad_x: f32,
        rounded: f32,
        bare: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.active_field.as_ref() == Some(&id);
        let focus_handle = self.focus.clone();
        let (buffer, cache) = self.parts_for(&id);
        let mut ft = theme.field_theme();
        ft.bare = bare;
        let spec = TextFieldRenderSpec {
            id: intern_field_id(&id),
            host: cx.entity(),
            focus_handle,
            buffer,
            cache,
            placeholder,
            focused,
            multiline: id.multiline(),
            font_size_px: font_size,
            pad_x_px: pad_x,
            pad_y_px: 5.0,
            height_px: height,
            rounded_px: rounded,
            flex_1,
            theme: ft,
        };
        let id2 = id.clone();
        render_text_field_box(
            spec,
            move |this, event, window, cx| {
                this.focus_field(id2.clone(), window, cx);
                // Let the canvas also process the click (caret placement,
                // drag selection) by re-dispatching through the focused
                // handler path: the canvas itself receives the event
                // because it is the registered input handler target.
                let _ = event;
            },
            cx,
        )
    }

    fn parts_for(&mut self, id: &FieldId) -> (&TextBuffer, Rc<RefCell<TextFieldLayoutCache>>) {
        // SAFETY of the borrow dance: fields are separate heap entries;
        // we must return a reference tied to &mut self while also
        // cloning the cache Rc. Split via entry API in each branch.
        match id {
            FieldId::Address(tab) | FieldId::Find(tab) => {
                let is_addr = matches!(id, FieldId::Address(_));
                let tab = tab.clone();
                let ui = self.tab_ui.entry(tab).or_insert_with(|| TabUi::new(""));
                if is_addr {
                    (&ui.addr, ui.addr_cache.clone())
                } else {
                    (&ui.find, ui.find_cache.clone())
                }
            }
            other => {
                let st = self.fields.entry(other.clone()).or_insert_with(FieldState::default);
                (&st.buf, st.cache.clone())
            }
        }
    }

    // ----------------------------------------------------------- keyboard

    pub fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let mods = &keystroke.modifiers;
        let ctrl = mods.control || mods.platform;

        if self.switcher_open {
            match key {
                "escape" => {
                    self.switcher_open = false;
                    cx.notify();
                }
                "tab" => {
                    self.cycle_switcher(true);
                    cx.notify();
                }
                "enter" => {
                    self.confirm_switcher(window, cx);
                    cx.notify();
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // Suggestion navigation while the address field is active.
        if matches!(self.active_field, Some(FieldId::Address(_))) && !self.suggestions.is_empty() {
            match key {
                "down" => {
                    if self.sugg_sel + 1 < self.suggestions.len() {
                        self.sugg_sel += 1;
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" => {
                    self.sugg_sel = self.sugg_sel.saturating_sub(1);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Enter / Escape semantics per field, before generic editing.
        if key == "enter" && self.active_field.is_some() {
            let fid = self.active_field.clone().unwrap();
            if !fid.multiline() {
                self.field_enter(&fid, window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if key == "escape" {
            if self.overlay != Overlay::None {
                self.overlay = Overlay::None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.active_field.is_some() {
                // Find bar closes with Esc (browser convention).
                if let Some(FieldId::Find(tab)) = self.active_field.clone() {
                    if let Some(ui) = self.tab_ui.get_mut(&tab) {
                        ui.find_open = false;
                    }
                    self.active_field = None;
                    self.focus_browser(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                self.blur_field(window, cx);
                cx.stop_propagation();
                return;
            }
        }

        // Text editing for the active field.
        if self.active_field.is_some() {
            let (outcome_text_changed, outcome) = {
                let Some(cache_rc) = self.active_cache() else {
                    return;
                };
                let cache = cache_rc.borrow();
                let (buf, _c, masked, multiline) = match self.active_parts() {
                    Some(p) => p,
                    None => return,
                };
                buf.scroll_x = cache.scroll_x;
                buf.scroll_y = cache.scroll_y;
                let out = apply_editor_key_down_masked(buf, &cache, event, multiline, masked, cx);
                (matches!(out, KeyEditOutcome::HandledChanged), out)
            };
            match outcome {
                KeyEditOutcome::HandledChanged => {
                    if let Some(FieldId::Address(tab)) = self.active_field.clone() {
                        self.refresh_suggestions(&tab, cx);
                    }
                    if let Some(FieldId::Find(tab)) = self.active_field.clone() {
                        self.run_find(&tab, cx);
                    }
                    let handle = self.focus.clone();
                    window.notify_text_input_changed(&handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                KeyEditOutcome::HandledNoChange => {
                    let handle = self.focus.clone();
                    window.notify_text_selection_changed(&handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                KeyEditOutcome::NotHandled => {
                    let _ = outcome_text_changed;
                    // Fall through to shortcuts for unhandled combos.
                }
            }
        }

        if let Some(kind) = shortcut_from_keystroke(keystroke) {
            if self.handle_shortcut(kind, window, cx) {
                cx.stop_propagation();
                return;
            }
        }
        if ctrl && !mods.alt {
            // Swallow stray Ctrl combos we do not own so the page does
            // not see half-handled input.
            cx.stop_propagation();
        }
    }

    fn field_enter(&mut self, id: &FieldId, window: &mut Window, cx: &mut Context<Self>) {
        match id.clone() {
            FieldId::Address(tab) => {
                let chosen = if !self.suggestions.is_empty() {
                    self.suggestions
                        .get(self.sugg_sel)
                        .map(|s| (s.url.clone(), s.tab_id.clone()))
                } else {
                    None
                };
                match chosen {
                    Some((url, Some(other_tab))) if Some(&other_tab) != Some(&tab) => {
                        self.activate_tab(&other_tab, window, cx);
                    }
                    Some((url, _)) => {
                        self.navigate_tab(&tab, &url, cx);
                    }
                    None => {
                        let text = self
                            .tab_ui
                            .get(&tab)
                            .map(|u| u.addr.text.clone())
                            .unwrap_or_default();
                        let url = normalize_address(&text, &self.prefs);
                        self.navigate_tab(&tab, &url, cx);
                    }
                }
                self.suggestions.clear();
                self.sugg_for = None;
                self.blur_field(window, cx);
                self.focus_browser(window, cx);
            }
            FieldId::Find(tab) => {
                self.run_find(&tab, cx);
            }
            FieldId::AuthUser | FieldId::AuthPass => {
                self.submit_auth(cx);
            }
            FieldId::PathPrompt => {
                self.submit_file_dialog(cx);
            }
            FieldId::JsPrompt => {
                self.submit_js_dialog(true, cx);
            }
            FieldId::StudioFilter | FieldId::ScriptQuery | FieldId::HistoryQuery => {
                // live-filtered; nothing extra
                cx.notify();
            }
            _ => {
                cx.notify();
            }
        }
    }

    pub fn refresh_suggestions(&mut self, tab_id: &str, _cx: &mut Context<Self>) {
        let text = self
            .tab_ui
            .get(tab_id)
            .map(|u| u.addr.text.clone())
            .unwrap_or_default();
        self.suggestions = build_suggestions(&text, &self.session, &self.history, &self.bookmarks, 8);
        self.sugg_sel = 0;
        self.sugg_for = Some(text.clone());
        crate::assets::kick_search_suggestions(self, &text);
    }

    // ----------------------------------------------------------- shortcuts

    pub fn handle_shortcut(&mut self, kind: ShortcutKind, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match kind {
            ShortcutKind::NewTab => {
                self.new_tab(None, false, window, cx);
            }
            ShortcutKind::PrivateTab => {
                self.new_tab(None, true, window, cx);
            }
            ShortcutKind::CloseTabOrWindow => {
                if let Some(active) = self.session.active_tab_id(&self.session.active_space.clone()) {
                    let id = active.to_string();
                    self.close_tab(&id, window, cx);
                }
            }
            ShortcutKind::FocusAddress => {
                if let Some(tab) = self.active_tab_id() {
                    let id = FieldId::Address(tab);
                    self.focus_field(id, window, cx);
                    if let Some(st) = self
                        .tab_ui
                        .get_mut(self.active_tab_id().as_ref().unwrap())
                    {
                        st.addr.focus_select_all();
                    }
                    self.refresh_suggestions(&self.active_tab_id().unwrap(), cx);
                }
            }
            ShortcutKind::Find => {
                if let Some(tab) = self.active_tab_id() {
                    if let Some(ui) = self.tab_ui.get_mut(&tab) {
                        ui.find_open = true;
                        // Pre-fill with current selection if any.
                        let sel = ui.addr.selected_text().to_string();
                        if !sel.is_empty() && ui.find.text.is_empty() {
                            ui.find.set_from_external(&sel);
                        }
                    }
                    self.focus_field(FieldId::Find(tab.clone()), window, cx);
                    if let Some(ui) = self.tab_ui.get_mut(&tab) {
                        ui.find.focus_select_all();
                    }
                    self.run_find(&tab, cx);
                }
            }
            ShortcutKind::Reload => {
                self.active_view_cmd(cx, |v, _| {
                    let _ = v.reload();
                });
            }
            ShortcutKind::Reader => {
                self.toggle_reader(window, cx);
            }
            ShortcutKind::ReopenTab => {
                if let Some(closed) = self.session.reopen_closed() {
                    let url = closed.url.clone();
                    self.new_tab(Some(url), false, window, cx);
                }
            }
            ShortcutKind::DevTools => {
                self.toggle_devtools(cx);
            }
            ShortcutKind::TabByIndex(i) => {
                let space = self.session.active_space.clone();
                let tabs = self.session.space_tabs(&space);
                let idx = if i == 8 { tabs.len().saturating_sub(1) } else { i };
                if let Some(t) = tabs.get(idx) {
                    let id = t.id.clone();
                    self.activate_tab(&id, window, cx);
                }
            }
            ShortcutKind::SpaceByIndex(i) => {
                if let Some(sp) = self.session.spaces.get(i).cloned() {
                    self.switch_space(&sp.id, window, cx);
                }
            }
            ShortcutKind::ZoomIn => self.step_zoom(1, window, cx),
            ShortcutKind::ZoomOut => self.step_zoom(-1, window, cx),
            ShortcutKind::ZoomReset => self.reset_zoom(window, cx),
            ShortcutKind::Back => self.active_view_cmd(cx, |v, _| {
                let _ = v.go_back();
            }),
            ShortcutKind::Forward => self.active_view_cmd(cx, |v, _| {
                let _ = v.go_forward();
            }),
            ShortcutKind::Fullscreen => {
                window.toggle_fullscreen();
            }
            ShortcutKind::Switcher => {
                self.switcher_open = true;
                self.switcher_idx = 0;
            }
            ShortcutKind::History => {
                self.overlay = if self.overlay == Overlay::History {
                    Overlay::None
                } else {
                    Overlay::History
                };
            }
            ShortcutKind::Downloads => {
                self.overlay = if self.overlay == Overlay::Downloads {
                    Overlay::None
                } else {
                    Overlay::Downloads
                };
            }
            ShortcutKind::ScriptsManager => {
                self.overlay = if self.overlay == Overlay::Scripts {
                    Overlay::None
                } else {
                    Overlay::Scripts
                };
            }
            ShortcutKind::NetworkStudio => {
                self.overlay = if self.overlay == Overlay::Studio {
                    Overlay::None
                } else {
                    Overlay::Studio
                };
            }
            ShortcutKind::Settings => {
                self.overlay = if self.overlay == Overlay::Settings {
                    Overlay::None
                } else {
                    Overlay::Settings
                };
            }
            ShortcutKind::Print => {
                self.active_view_cmd(cx, |v, _| {
                    let _ = v.evaluate_script("window.print()", JsFrameScope::MainFrame, 5000);
                });
            }
            ShortcutKind::BookmarkToggle => {
                if let Some(tab) = self.active_tab_id() {
                    let (url, title) = self
                        .session
                        .tab(&tab)
                        .map(|t| (t.url.clone(), t.title.clone()))
                        .unwrap_or_default();
                    if !url.is_empty() && url != "about:blank" {
                        if self.bookmarks.is_bookmarked(&url) {
                            if let Some(b) = self
                                .bookmarks
                                .items
                                .iter()
                                .find(|b| b.url == url)
                                .cloned()
                            {
                                self.bookmarks.remove(&b.id);
                            }
                            self.toast("Bookmark removed", &url);
                        } else {
                            self.bookmarks.add(&title, &url, "");
                            self.toast("Bookmarked", &url);
                        }
                        self.save_bookmarks();
                    }
                }
            }
            ShortcutKind::Mute => {
                if let Some(tab) = self.active_tab_id() {
                    let muted = self
                        .session
                        .tab_mut(&tab)
                        .map(|t| {
                            t.muted = !t.muted;
                            t.muted
                        })
                        .unwrap_or(false);
                    if let Some(v) = self.views.get(&tab).cloned() {
                        v.update(cx, |view, _| {
                            let _ = view.set_audio_muted(muted);
                        });
                    }
                    self.save_session();
                }
            }
        }
        cx.notify();
        true
    }

    // --------------------------------------------------------------- tabs

    pub fn active_tab_id(&self) -> Option<String> {
        self.session
            .active_tab_id(&self.session.active_space.clone())
            .map(|s| s.to_string())
    }

    pub fn active_view_cmd<F: FnOnce(&mut CefBrowser, &mut Context<CefBrowser>)>(&self, cx: &mut Context<Self>, f: F) {
        if let Some(tab) = self.active_tab_id() {
            if let Some(view) = self.views.get(&tab).cloned() {
                view.update(cx, f);
            }
        }
    }

    pub fn focus_browser(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_id() {
            if let Some(view) = self.views.get(&tab).cloned() {
                let handle = view.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                return;
            }
        }
        window.focus(&self.focus, cx);
    }

    pub fn new_tab(&mut self, url: Option<String>, private: bool, window: &mut Window, cx: &mut Context<Self>) {
        let space_id = self.session.active_space.clone();
        let (url, empty) = match url {
            Some(u) if !u.trim().is_empty() && u != "about:blank" => (u, false),
            _ => ("about:blank".to_string(), true),
        };
        let mut tab = Tab::new(&space_id, url.clone(), private);
        tab.empty = empty;
        let tab_id = tab.id.clone();
        self.session.tabs.push(tab);
        self.session.touch_mru(&tab_id);
        self.session
            .active_by_space
            .insert(space_id.clone(), tab_id.clone());
        self.tab_ui.insert(tab_id.clone(), TabUi::new(&url));
        self.enqueue(HostAction::CreateBrowser {
            tab_id: tab_id.clone(),
            url,
            private,
        });
        self.save_session();
        self.activate_tab(&tab_id, window, cx);
    }

    pub fn close_tab(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.session.tab(tab_id).cloned() else {
            return;
        };
        let was_active = self.active_tab_id().as_deref() == Some(tab_id);
        let was_last_in_space = self
            .session
            .space_tabs(&tab.space_id)
            .iter()
            .filter(|t| t.id != tab_id)
            .count()
            == 0;
        if let Some((_, _)) = self.session.close_tab(tab_id) {
            // keep model
        }
        if was_last_in_space {
            // Keep the space alive with a fresh empty tab.
            let mut nt = Tab::new(&tab.space_id, "about:blank".to_string(), tab.private);
            nt.empty = true;
            let nt_id = nt.id.clone();
            self.session.tabs.push(nt);
            self.tab_ui.insert(nt_id.clone(), TabUi::new("about:blank"));
            self.enqueue(HostAction::CreateBrowser {
                tab_id: nt_id.clone(),
                url: "about:blank".to_string(),
                private: tab.private,
            });
            self.session
                .active_by_space
                .insert(tab.space_id.clone(), nt_id);
        } else if was_active {
            if let Some(next) = self.session.active_tab_id(&tab.space_id).map(|s| s.to_string()) {
                self.session.touch_mru(&next);
            }
        }
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.closing = true;
        }
        self.views.remove(tab_id);
        self.tab_ui.remove(tab_id);
        self.enqueue(HostAction::CloseBrowser {
            tab_id: tab_id.to_string(),
        });
        self.save_session();
        if was_active {
            self.focus_browser(window, cx);
        }
        cx.notify();
    }

    pub fn activate_tab(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.session.tab(tab_id).cloned() else {
            return;
        };
        if tab.space_id != self.session.active_space {
            self.session.active_space = tab.space_id.clone();
        }
        self.session
            .active_by_space
            .insert(tab.space_id.clone(), tab_id.to_string());
        self.session.touch_mru(tab_id);
        if tab.empty {
            self.home_fact_idx = (self.home_fact_idx + 1) % HOME_FACTS.len();
        }
        // Wake a sleeping tab: materialize its browser now.
        let needs_wake = tab.asleep && !self.views.contains_key(tab_id);
        if needs_wake {
            if let Some(t) = self.session.tab_mut(tab_id) {
                t.asleep = false;
            }
            self.enqueue(HostAction::CreateBrowser {
                tab_id: tab_id.to_string(),
                url: tab.url.clone(),
                private: tab.private,
            });
        }
        // Refresh the address buffer from the tab.
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            let shown = if tab.empty && tab.url == "about:blank" {
                String::new()
            } else {
                tab.url.clone()
            };
            if ui.addr.text != shown {
                ui.addr.set_from_external(&shown);
                ui.addr_cache.borrow_mut().reset_scroll();
            }
        }
        self.suggestions.clear();
        self.sugg_for = None;
        self.save_session();
        self.focus_browser(window, cx);
        cx.notify();
    }

    pub fn switch_space(&mut self, space_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.spaces.iter().any(|s| s.id == space_id) {
            return;
        }
        self.session.active_space = space_id.to_string();
        let active = self.session.active_tab_id(space_id).map(|s| s.to_string());
        match active {
            Some(id) => {
                self.activate_tab(&id, window, cx);
            }
            None => {
                self.new_tab(None, false, window, cx);
            }
        }
        self.save_session();
        cx.notify();
    }

    pub fn navigate_tab(&mut self, tab_id: &str, url: &str, cx: &mut Context<Self>) {
        let url = oriel_model::strip_tracking_params(url);
        let url = if self.prefs.upgrade_https {
            oriel_model::upgrade_to_https(&url)
        } else {
            url
        };
        if let Some(t) = self.session.tab_mut(tab_id) {
            t.url = url.clone();
            t.empty = false;
            t.asleep = false;
            t.last_used_ms = oriel_model::now_ms();
        }
        if let Some(ui) = self.tab_ui.get_mut(tab_id) {
            ui.url = url.clone();
            ui.reader_open = false;
            ui.secure = url.starts_with("https://");
            ui.addr.set_from_external(&url);
        }
        if let Some(view) = self.views.get(tab_id).cloned() {
            view.update(cx, |v, _| {
                let _ = v.load_url(url.clone());
            });
        } else {
            // Browser not materialized (asleep); create at this URL.
            let private = self.session.tab(tab_id).map(|t| t.private).unwrap_or(false);
            self.enqueue(HostAction::CreateBrowser {
                tab_id: tab_id.to_string(),
                url,
                private,
            });
        }
        self.save_session();
        cx.notify();
    }

    pub fn navigate_active(&mut self, raw: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_id() {
            let url = normalize_address(raw, &self.prefs);
            self.navigate_tab(&tab, &url, cx);
        }
    }

    pub fn step_zoom(&mut self, steps: i32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_id() {
            if let Some(view) = self.views.get(&tab).cloned() {
                view.update(cx, |v, vc| {
                    v.step_zoom(steps, window, vc);
                });
            }
        }
    }

    pub fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_id() {
            if let Some(view) = self.views.get(&tab).cloned() {
                view.update(cx, |v, vc| {
                    v.reset_zoom(window, vc);
                });
            }
            if let Some(ui) = self.tab_ui.get_mut(&tab) {
                ui.zoom = self.prefs.default_zoom;
            }
            if let Some(t) = self.session.tab_mut(&tab) {
                t.zoom = self.prefs.default_zoom;
            }
        }
        self.save_session();
    }

    pub fn toggle_devtools(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_id() {
            let open = self
                .tab_ui
                .get_mut(&tab)
                .map(|u| {
                    u.devtools_open = !u.devtools_open;
                    u.devtools_open
                })
                .unwrap_or(false);
            if open {
                self.enqueue(HostAction::OpenDevTools { tab_id: tab });
            } else {
                self.enqueue(HostAction::CloseDevTools { tab_id: tab });
            }
        }
        cx.notify();
    }

    pub fn toggle_reader(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_id() else { return };
        let close = self
            .tab_ui
            .get(&tab)
            .map(|u| u.reader_open)
            .unwrap_or(false);
        if close {
            if let Some(ui) = self.tab_ui.get_mut(&tab) {
                ui.reader_open = false;
            }
            cx.notify();
            return;
        }
        let script = "(()=>{const junk=document.querySelectorAll('script,style,noscript,nav,footer,header,aside,form,iframe');junk.forEach(e=>e.remove());const els=[...document.querySelectorAll('article,p,h1,h2,h3,li,blockquote')];const seen=new Set();const out=[];for(const el of els){const t=(el.innerText||'').trim();if(t.length<40||seen.has(t))continue;seen.add(t);out.push(t);}return JSON.stringify(out.slice(0,400));})()";
        if let Some(view) = self.views.get(&tab).cloned() {
            match view.update(cx, |v, _| {
                v.evaluate_script(script, JsFrameScope::MainFrame, 5000)
            }) {
                Ok(id) => {
                    self.reader_eval = Some(id);
                }
                Err(_) => {
                    self.toast("Reader", "Could not extract this page's text.");
                }
            }
        }
        cx.notify();
    }

    pub fn run_find(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.find_step(tab_id, false, cx);
    }

    pub fn find_step(&mut self, tab_id: &str, backwards: bool, cx: &mut Context<Self>) {
        let (query, backwards) = match self.tab_ui.get(tab_id) {
            Some(ui) => (ui.find.text.clone(), backwards),
            None => return,
        };
        if query.is_empty() {
            if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                ui.find_status = String::new();
            }
            cx.notify();
            return;
        }
        if let Some(view) = self.views.get(tab_id).cloned() {
            let script = format!(
                "window.find({}, false, {}, true, false, true, false)",
                serde_json::to_string(&query).unwrap_or_else(|_| "\"\"".into()),
                backwards
            );
            if let Ok(id) = view.update(cx, |v, _| {
                v.evaluate_script(script, JsFrameScope::MainFrame, 5000)
            }) {
                self.find_eval = Some(id);
                if let Some(ui) = self.tab_ui.get_mut(tab_id) {
                    ui.find_status = "…".to_string();
                }
            }
        }
    }

    pub fn cycle_switcher(&mut self, _forward: bool) {
        let ids: Vec<String> = self.session.mru.clone();
        let n = ids.len().max(1);
        self.switcher_idx = (self.switcher_idx + 1) % n;
    }

    pub fn confirm_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switcher_open = false;
        let ids: Vec<String> = self.session.mru.clone();
        if let Some(id) = ids.get(self.switcher_idx).cloned() {
            self.activate_tab(&id, window, cx);
        }
    }

    // ------------------------------------------------------- caps (driver)

    pub fn on_url_done(&mut self, tag: u64, outcome: UrlOutcome, cx: &mut Context<Self>) {
        crate::assets::handle_url_done(self, tag, outcome, cx);
    }

    pub fn submit_js_dialog(&mut self, accept_prompt: bool, cx: &mut Context<Self>) {
        let Some(front) = self.pending_js.front().cloned() else {
            return;
        };
        self.pending_js.pop_front();
        let decision = match front.kind {
            JsDialogKind::Alert => {
                cef_rs_gpui::host_capabilities::JsDialogDecision::Accept { prompt_input: None }
            }
            JsDialogKind::Confirm => {
                cef_rs_gpui::host_capabilities::JsDialogDecision::Accept { prompt_input: None }
            }
            JsDialogKind::Prompt => {
                if accept_prompt {
                    let text = self.field_text(&FieldId::JsPrompt);
                    cef_rs_gpui::host_capabilities::JsDialogDecision::Accept {
                        prompt_input: Some(text),
                    }
                } else {
                    cef_rs_gpui::host_capabilities::JsDialogDecision::Cancel
                }
            }
        };
        self.enqueue(HostAction::ResolveJsDialog {
            id: front.id,
            decision,
        });
        if self.active_field.as_ref() == Some(&FieldId::JsPrompt) {
            self.active_field = None;
        }
        cx.notify();
    }

    pub fn submit_auth(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = self.pending_auth.take() else {
            return;
        };
        let user = self.field_text(&FieldId::AuthUser);
        let pass = self.field_text(&FieldId::AuthPass);
        self.fields.remove(&FieldId::AuthPass);
        self.active_field = None;
        let decision = if user.is_empty() && pass.is_empty() {
            cef_rs_gpui::host_capabilities::AuthDecision::Cancel
        } else {
            cef_rs_gpui::host_capabilities::AuthDecision::Continue(
                cef_rs_gpui::host_capabilities::AuthCredentials {
                    username: cef_rs_gpui::host_capabilities::RedactedSecret::new(user),
                    password: cef_rs_gpui::host_capabilities::RedactedSecret::new(pass),
                },
            )
        };
        self.enqueue(HostAction::ResolveAuth {
            id: auth.id,
            decision,
        });
        cx.notify();
    }

    pub fn submit_file_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(req) = self.pending_file.front().cloned() else {
            return;
        };
        self.pending_file.pop_front();
        let raw = self.field_text(&FieldId::PathPrompt);
        let decision = match req.mode {
            FileDialogKind::Save => {
                let p = raw.trim();
                if p.is_empty() {
                    cef_rs_gpui::host_capabilities::FileDialogDecision::Cancel
                } else {
                    cef_rs_gpui::host_capabilities::FileDialogDecision::Accept(vec![
                        PathBuf::from(p),
                    ])
                }
            }
            _ => {
                let p = raw.trim();
                if p.is_empty() {
                    cef_rs_gpui::host_capabilities::FileDialogDecision::Cancel
                } else {
                    cef_rs_gpui::host_capabilities::FileDialogDecision::Accept(vec![
                        PathBuf::from(p),
                    ])
                }
            }
        };
        self.enqueue(HostAction::ResolveFileDialog {
            id: req.id,
            decision,
        });
        if self.active_field.as_ref() == Some(&FieldId::PathPrompt) {
            self.active_field = None;
        }
        cx.notify();
    }

    // ------------------------------------------------------------ dialogs

    pub fn has_blocking_beforeunload(&mut self) -> Option<String> {
        for (tab_id, ui) in self.tab_ui.iter() {
            if ui.pending_beforeunload.is_some() {
                return Some(tab_id.clone());
            }
        }
        None
    }

    pub fn resolve_beforeunload(&mut self, tab_id: &str, allow: bool, cx: &mut Context<Self>) {
        let pending = self
            .tab_ui
            .get_mut(tab_id)
            .and_then(|ui| ui.pending_beforeunload.take());
        if let (Some((req, _)), Some(view)) = (pending, self.views.get(tab_id).cloned()) {
            view.update(cx, |v, _| {
                let _ = v.resolve_before_unload(req, allow);
            });
        }
        cx.notify();
    }
}

// ------------------------------------------------------------ EntityInputHandler

impl EntityInputHandler for ChromaRoot {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let masked = self.active_field.as_ref().is_some_and(|f| f.masked());
        let buf = self.active_buffer()?;
        let range = buf.range_from_utf16(&range_utf16);
        adjusted_range.replace(buf.range_to_utf16(&range));
        let slice = &buf.text[range];
        if masked {
            Some(mask_display_text(slice))
        } else {
            Some(slice.to_owned())
        }
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let buf = self.active_buffer()?;
        Some(UTF16Selection {
            range: buf.range_to_utf16(&buf.selected_range),
            reversed: buf.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        // active_buffer needs &mut; replicate read-only access.
        let id = self.active_field.as_ref()?;
        let buf: &TextBuffer = match id {
            FieldId::Address(tab) => &self.tab_ui.get(tab)?.addr,
            FieldId::Find(tab) => &self.tab_ui.get(tab)?.find,
            other => &self.fields.get(other)?.buf,
        };
        buf.marked_range.as_ref().map(|r| buf.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        if let Some(buf) = self.active_buffer() {
            buf.unmark();
        }
        window.notify_text_input_changed(&focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let multiline = self.active_field.as_ref().is_some_and(|f| f.multiline());
        let fid = self.active_field.clone();
        let focus = self.focus.clone();
        if let Some(buf) = self.active_buffer() {
            buf.replace_in_utf16_range(range, text, multiline);
        }
        window.notify_text_input_changed(&focus);
        if let Some(FieldId::Find(tab)) = &fid {
            self.run_find(tab, cx);
        }
        if let Some(FieldId::Address(tab)) = &fid {
            self.refresh_suggestions(&tab, cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let multiline = self.active_field.as_ref().is_some_and(|f| f.multiline());
        let fid = self.active_field.clone();
        let focus = self.focus.clone();
        let mut has_marked = false;
        if let Some(buf) = self.active_buffer() {
            buf.replace_and_mark_in_utf16_range(range, new_text, new_selected_range, multiline);
            has_marked = buf.marked_range.is_some();
        }
        window.notify_text_input_changed(&focus);
        if let Some(FieldId::Find(tab)) = &fid {
            if !has_marked {
                self.run_find(tab, cx);
            }
        }
        if let Some(FieldId::Address(tab)) = &fid {
            self.refresh_suggestions(&tab, cx);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: gpui::Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        let cache = self.active_cache()?;
        let id = self.active_field.as_ref()?;
        let masked = id.masked();
        let buf = self.active_buffer()?;
        let utf8 = buf.range_from_utf16(&range_utf16);
        let cache_range = if masked {
            plain_to_masked_offset(&buf.text, utf8.start)
                ..plain_to_masked_offset(&buf.text, utf8.end)
        } else {
            utf8
        };
        cache.borrow().bounds_for_utf8_range(cache_range)
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: gpui::Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let id = self.active_field.as_ref()?;
        let multiline = id.multiline();
        let cache = self.active_cache()?;
        let buf = self.active_buffer()?;
        let text = &buf.text;
        let utf8 = cache.borrow().index_for_point(text, point, multiline);
        Some(buf.offset_to_utf16(utf8))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus.clone();
        if let Some(buf) = self.active_buffer() {
            let utf8 = buf.range_from_utf16(&range_utf16);
            buf.selected_range = utf8;
            buf.selection_reversed = false;
            buf.touch();
        }
        window.notify_text_selection_changed(&focus);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.active_buffer().map(|b| b.text_len_utf16())
    }
}

// --------------------------------------------------------------- shortcuts

pub fn shortcut_from_keystroke(ks: &gpui::Keystroke) -> Option<ShortcutKind> {
    let mods = &ks.modifiers;
    let ctrl = mods.control || mods.platform;
    let key = ks.key.to_ascii_lowercase();
    match key.as_str() {
        "f12" => return Some(ShortcutKind::DevTools),
        "f11" => return Some(ShortcutKind::Fullscreen),
        _ => {}
    }
    if ks.key == "tab" && ctrl {
        return Some(ShortcutKind::Switcher);
    }
    if mods.alt && !ctrl {
        if let Some(d) = key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) {
            return Some(ShortcutKind::SpaceByIndex(d - 1));
        }
        return None;
    }
    if !ctrl {
        return None;
    }
    match key.as_str() {
        "t" if mods.shift => Some(ShortcutKind::ReopenTab),
        "n" if mods.shift => Some(ShortcutKind::PrivateTab),
        "r" if mods.shift => Some(ShortcutKind::Reader),
        "i" if mods.shift => Some(ShortcutKind::DevTools),
        "w" if mods.shift => Some(ShortcutKind::CloseTabOrWindow),
        "t" => Some(ShortcutKind::NewTab),
        "w" => Some(ShortcutKind::CloseTabOrWindow),
        "l" => Some(ShortcutKind::FocusAddress),
        "f" => Some(ShortcutKind::Find),
        "d" => Some(ShortcutKind::BookmarkToggle),
        "r" => Some(ShortcutKind::Reload),
        "=" | "+" => Some(ShortcutKind::ZoomIn),
        "-" => Some(ShortcutKind::ZoomOut),
        "0" => Some(ShortcutKind::ZoomReset),
        "[" => Some(ShortcutKind::Back),
        "]" => Some(ShortcutKind::Forward),
        _ => {
            if let Ok(n) = key.parse::<usize>() {
                if (1..=9).contains(&n) {
                    return Some(ShortcutKind::TabByIndex(n - 1));
                }
            }
            None
        }
    }
}

pub fn shortcut_filter() -> cef_rs_gpui::contracts::ShortcutFilter {
    use cef_rs_gpui::contracts::{ShortcutFilter, ShortcutRule};
    let rule = |id: ShortcutKind, vk: i32, shift: bool, control: bool, alt: bool| ShortcutRule {
        id: ShortcutId(shortcut_id_code(&id)),
        windows_key_code: vk,
        shift,
        control,
        alt,
        platform: false,
    };
    ShortcutFilter::new(vec![
        rule(ShortcutKind::NewTab, 0x54, false, true, false),
        rule(ShortcutKind::ReopenTab, 0x54, true, true, false),
        rule(ShortcutKind::PrivateTab, 0x4E, true, true, false),
        rule(ShortcutKind::CloseTabOrWindow, 0x57, false, true, false),
        rule(ShortcutKind::FocusAddress, 0x4C, false, true, false),
        rule(ShortcutKind::Find, 0x46, false, true, false),
        rule(ShortcutKind::Reload, 0x52, false, true, false),
        rule(ShortcutKind::Reader, 0x52, true, true, false),
        rule(ShortcutKind::DevTools, 0x7B, false, false, false), // F12
        rule(ShortcutKind::DevTools, 0x49, true, true, false),   // Ctrl+Shift+I
        rule(ShortcutKind::ZoomIn, 0xBB, false, true, false),
        rule(ShortcutKind::ZoomIn, 0x6B, false, true, false),
        rule(ShortcutKind::ZoomOut, 0xBD, false, true, false),
        rule(ShortcutKind::ZoomOut, 0x6D, false, true, false),
        rule(ShortcutKind::ZoomReset, 0x30, false, true, false),
        rule(ShortcutKind::Back, 0xDB, false, true, false),
        rule(ShortcutKind::Forward, 0xDD, false, true, false),
        rule(ShortcutKind::Switcher, 0x09, false, true, false),
        rule(ShortcutKind::Fullscreen, 0x7A, false, false, false), // F11
        rule(ShortcutKind::Print, 0x50, false, true, false),
        rule(ShortcutKind::BookmarkToggle, 0x44, false, true, false),
        rule(ShortcutKind::Mute, 0x4D, false, true, false),
    ])
    .expect("valid shortcut rules")
}

pub fn shortcut_id_code(kind: &ShortcutKind) -> u32 {
    match kind {
        ShortcutKind::NewTab => 1,
        ShortcutKind::CloseTabOrWindow => 2,
        ShortcutKind::FocusAddress => 3,
        ShortcutKind::Find => 4,
        ShortcutKind::Reload => 5,
        ShortcutKind::Reader => 6,
        ShortcutKind::ReopenTab => 7,
        ShortcutKind::PrivateTab => 8,
        ShortcutKind::DevTools => 9,
        ShortcutKind::TabByIndex(i) => 100 + *i as u32,
        ShortcutKind::SpaceByIndex(i) => 200 + *i as u32,
        ShortcutKind::ZoomIn => 10,
        ShortcutKind::ZoomOut => 11,
        ShortcutKind::ZoomReset => 12,
        ShortcutKind::Back => 13,
        ShortcutKind::Forward => 14,
        ShortcutKind::Fullscreen => 15,
        ShortcutKind::Switcher => 16,
        ShortcutKind::History => 17,
        ShortcutKind::Downloads => 18,
        ShortcutKind::ScriptsManager => 19,
        ShortcutKind::NetworkStudio => 20,
        ShortcutKind::Settings => 21,
        ShortcutKind::Print => 22,
        ShortcutKind::Mute => 23,
        ShortcutKind::BookmarkToggle => 24,
    }
}

pub fn shortcut_from_id(id: ShortcutId) -> Option<ShortcutKind> {
    Some(match id.0 {
        1 => ShortcutKind::NewTab,
        2 => ShortcutKind::CloseTabOrWindow,
        3 => ShortcutKind::FocusAddress,
        4 => ShortcutKind::Find,
        5 => ShortcutKind::Reload,
        6 => ShortcutKind::Reader,
        7 => ShortcutKind::ReopenTab,
        8 => ShortcutKind::PrivateTab,
        9 => ShortcutKind::DevTools,
        10 => ShortcutKind::ZoomIn,
        11 => ShortcutKind::ZoomOut,
        12 => ShortcutKind::ZoomReset,
        13 => ShortcutKind::Back,
        14 => ShortcutKind::Forward,
        15 => ShortcutKind::Fullscreen,
        16 => ShortcutKind::Switcher,
        17 => ShortcutKind::History,
        18 => ShortcutKind::Downloads,
        19 => ShortcutKind::ScriptsManager,
        20 => ShortcutKind::NetworkStudio,
        21 => ShortcutKind::Settings,
        22 => ShortcutKind::Print,
        23 => ShortcutKind::Mute,
        24 => ShortcutKind::BookmarkToggle,
        100..=108 => ShortcutKind::TabByIndex((id.0 - 100) as usize),
        200..=208 => ShortcutKind::SpaceByIndex((id.0 - 200) as usize),
        _ => return None,
    })
}

// ------------------------------------------------------------------ misc

pub fn fmt_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let clean: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        "download".to_string()
    } else {
        clean.chars().take(180).collect()
    }
}

/// Intern a stable `&'static str` id per field (the text-field widget
/// wants a static element id; leaking once per distinct field is fine).
fn intern_field_id(id: &FieldId) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let key = match id {
        FieldId::Address(t) => format!("addr-{t}"),
        FieldId::Find(t) => format!("find-{t}"),
        FieldId::JsPrompt => "js-prompt".into(),
        FieldId::AuthUser => "auth-user".into(),
        FieldId::AuthPass => "auth-pass".into(),
        FieldId::PathPrompt => "path-prompt".into(),
        FieldId::StudioFilter => "studio-filter".into(),
        FieldId::StudioReqUrl => "studio-req-url".into(),
        FieldId::StudioReqBody => "studio-req-body".into(),
        FieldId::StudioRuleFind => "studio-rule-find".into(),
        FieldId::StudioRuleReplace => "studio-rule-replace".into(),
        FieldId::StudioRuleStatus => "studio-rule-status".into(),
        FieldId::StudioRuleMime => "studio-rule-mime".into(),
        FieldId::StudioRuleBody => "studio-rule-body".into(),
        FieldId::ScriptStorageKey => "script-storage-key".into(),
        FieldId::ScriptEditor => "script-editor".into(),
        FieldId::ScriptImport => "script-import".into(),
        FieldId::ScriptQuery => "script-query".into(),
        FieldId::SpaceName => "space-name".into(),
        FieldId::SettingsDir => "settings-dir".into(),
        FieldId::HistoryQuery => "history-query".into(),
        FieldId::BmSearch => "bm-search".into(),
        FieldId::BmTitle => "bm-title".into(),
        FieldId::BmUrl => "bm-url".into(),
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = g.get(&key) {
        return s;
    }
    let leaked: &'static str = Box::leak(key.clone().into_boxed_str());
    g.insert(key, leaked);
    leaked
}
