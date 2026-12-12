//! Panels: home, reader, history, bookmarks, downloads, userscripts,
//! network studio, settings, dialogs, toasts, switcher.

use gpui::{
    AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div, px, rgb,
};
use oriel_model::{Look, TabLayout};

use crate::app::{FieldId, HOME_FACTS, Overlay, ChromaRoot};
use crate::fluent::FluentWhen as _;
use crate::chrome::{favicon_el, icon_btn, label, letter_tile};
use crate::downloads::{DlState, fmt_bytes, fmt_speed};
use crate::host::HostAction;
use crate::icons;
use crate::theme::Theme;

// ------------------------------------------------------------ small pieces

fn toggle(
    id: &str,
    on: bool,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_click: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    let track = if on { theme.accent } else { theme.pressed };
    div()
        .id(id.to_string())
        .flex_shrink_0()
        .w(px(36.0))
        .h(px(20.0))
        .rounded(px(10.0))
        .bg(rgb(track))
        .cursor_pointer()
        .relative()
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
        }))
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(if on { 18.0 } else { 2.0 }))
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .bg(rgb(0xFFFFFF)),
        )
        .into_any_element()
}

fn setting_row(
    root: &mut ChromaRoot,
    id: &str,
    name: &str,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    control: AnyElement,
) -> AnyElement {
    let _ = root;
    div()
        .id(format!("set-{id}"))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(7.0))
        .hover(move |s| s.bg(rgb(theme.hover)))
        .child(div().flex_1().child(label(name.to_string(), 13.0, rgb(theme.ink).into())))
        .child(control)
        .into_any_element()
}

fn bool_row(
    root: &mut ChromaRoot,
    id: &str,
    name: &str,
    value: bool,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_click: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    let ctl = toggle(&format!("tog-{id}"), value, theme, cx, on_click);
    setting_row(root, id, name, theme, cx, ctl)
}

fn stepper(
    id: &str,
    value: String,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_dec: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
    on_inc: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(icon_btn(&format!("{id}-dec"), icons::MINUS, 14.0, rgb(theme.ink).into(), true, theme, cx, on_dec))
        .child(div().w(px(52.0)).flex().justify_center().child(label(value, 12.5, rgb(theme.ink).into())))
        .child(icon_btn(&format!("{id}-inc"), icons::PLUS, 14.0, rgb(theme.ink).into(), true, theme, cx, on_inc))
        .into_any_element()
}

fn panel_header(
    root: &mut ChromaRoot,
    title: &str,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    actions: AnyElement,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(14.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(rgb(theme.line))
        .child(div().flex_1().child(label(title.to_string(), 14.0, rgb(theme.ink).into())))
        .child(actions)
        .child(icon_btn("panel-close", icons::CLOSE, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
            this.overlay = Overlay::None;
            cx.notify();
        }))
        .into_any_element()
}

// ------------------------------------------------------------------- home

impl ChromaRoot {
    pub fn render_home(&mut self, tab_id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let fact = HOME_FACTS[self.home_fact_idx % HOME_FACTS.len()];
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.0))
            .bg(rgb(theme.ground))
            .child(icons::icon(icons::LOGO_COLOR, 72.0, rgb(theme.ink).into()))
            .child(
                div()
                    .w(px(560.0))
                    .max_w_full()
                    .child(self.field_el(FieldId::Address(tab_id.to_string()), "", theme, Some(44.0), true, 15.0, cx)),
            )
            .child(label(fact.to_string(), 12.5, rgb(theme.ink_dim).into()))
            .into_any_element()
    }

    pub fn render_reader(&mut self, tab_id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let text = self.tab_ui.get(tab_id).map(|u| u.reader_text.clone()).unwrap_or_default();
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground));
        col = col.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .px(px(14.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(div().flex_1().child(label("Reader", 13.0, rgb(theme.ink).into())))
                .child(icon_btn("reader-close", icons::CLOSE, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, w, cx| {
                    this.toggle_reader(w, cx);
                })),
        );
        let mut body = div()
            .overflow_y_scroll()
            .id("reader-body")
            .flex_1()
            .min_h_0()
            .px(px(48.0))
            .py(px(28.0))
            .flex()
            .flex_col()
            .gap(px(14.0));
        if text.trim().is_empty() {
            body = body.child(label("Nothing to read here.", 13.0, rgb(theme.ink_faint).into()));
        } else {
            for para in text.lines() {
                let p = para.trim();
                if !p.is_empty() {
                    body = body.child(
                        div()
                            .w(px(680.0))
                            .max_w_full()
                            .text_size(px(16.0))
                            .line_height(px(26.0))
                            .text_color(rgb(theme.ink))
                            .child(p.to_string()),
                    );
                }
            }
        }
        col = col.child(body).into_any_element()
    }

    pub fn render_load_error(&mut self, tab_id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (url, code) = match self.tab_ui.get(tab_id) {
            Some(u) => (u.url.clone(), u.load_error.unwrap_or(0)),
            None => (String::new(), 0),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .bg(rgb(theme.ground))
            .child(icons::icon(icons::INFO, 34.0, rgb(theme.ink_faint).into()))
            .child(label("Page failed to load", 15.0, rgb(theme.ink).into()))
            .child(label(format!("{url} · error {code}"), 12.5, rgb(theme.ink_dim).into()))
            .child(
                div()
                    .id("err-reload")
                    .mt(px(6.0))
                    .px(px(16.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.accent))
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener({
                        let tab_id = tab_id.to_string();
                        move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.active_view_cmd(cx, |v, _| {
                                let _ = v.reload();
                            });
                            let _ = &tab_id;
                        }
                    }))
                    .child("Reload"),
            )
            .into_any_element()
    }
}

// --------------------------------------------------------------- history

impl ChromaRoot {
    pub fn render_history(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let query = self.field_text(&FieldId::HistoryQuery);
        let close_all = icon_btn("hist-clear", icons::TRASH, 16.0, rgb(theme.danger).into(), true, theme, cx, |this, _w, cx| {
            this.history.clear();
            this.save_history();
            this.toast("History cleared", "");
            cx.notify();
        });
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "History", theme, cx, close_all))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.field_el(FieldId::HistoryQuery, "", theme, Some(34.0), true, 13.0, cx))),
            );
        let now = crate::downloads::now_ms();
        let day = 86_400_000u64;
        let today_start = now - (now % day);
        let entries: Vec<_> = self.history.search(&query, 500).into_iter().cloned().collect();
        let mut list = div()
            .overflow_y_scroll()
            .id("history-list")
            .flex_1()
            .min_h_0()
            .px(px(14.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(2.0));
        if entries.is_empty() {
            list = list.child(label("No history.", 13.0, rgb(theme.ink_faint).into()));
        }
        let mut section = "";
        for e in &entries {
            let sec = if e.ts_ms >= today_start {
                "Today"
            } else if e.ts_ms >= today_start - day {
                "Yesterday"
            } else {
                "Earlier"
            };
            if sec != section {
                section = sec;
                list = list.child(
                    div()
                        .mt(px(10.0))
                        .mb(px(4.0))
                        .child(label(sec.to_string(), 12.0, rgb(theme.ink_faint).into())),
                );
            }
            let url = e.url.clone();
            let del_url = e.url.clone();
            let when = fmt_time(e.ts_ms, now);
            list = list.child(
                div()
                    .id(format!("hist-{}", e.ts_ms))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                        cx.stop_propagation();
                        this.new_tab(Some(url.clone()), false, window, cx);
                        this.overlay = Overlay::None;
                    }))
                    .child(letter_tile(
                        oriel_model::host_of(&e.url).and_then(|h| h.chars().next()).unwrap_or('•').to_ascii_uppercase(),
                        26.0,
                        theme.hover,
                        rgb(theme.ink_dim).into(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(label(if e.title.is_empty() { e.url.clone() } else { e.title.clone() }, 13.0, rgb(theme.ink).into()))
                            .child(label(e.url.clone(), 11.5, rgb(theme.ink_faint).into())),
                    )
                    .child(label(when, 11.5, rgb(theme.ink_faint).into()))
                    .child(label(format!("{} visits", e.visits), 11.5, rgb(theme.ink_faint).into()))
                    .child(icon_btn("hist-del", icons::TRASH, 14.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                        this.history.delete(&del_url);
                        this.save_history();
                        cx.notify();
                    })),
            );
        }
        col.child(list).into_any_element()
    }
}

fn fmt_time(ts_ms: u64, now_ms: u64) -> String {
    let diff = now_ms.saturating_sub(ts_ms);
    if diff < 60_000 {
        return "now".to_string();
    }
    if diff < 3_600_000 {
        return format!("{}m", diff / 60_000);
    }
    if diff < 86_400_000 {
        return format!("{}h", diff / 3_600_000);
    }
    format!("{}d", diff / 86_400_000)
}

// ------------------------------------------------------------- bookmarks

impl ChromaRoot {
    pub fn render_bookmarks(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let query = self.field_text(&FieldId::BmSearch);
        let mut header_actions = div().flex().flex_row().items_center().gap(px(4.0));
        header_actions = header_actions.child(icon_btn("bm-bar-toggle", icons::BOOKMARK, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
            this.prefs.bookmarks_bar = !this.prefs.bookmarks_bar;
            this.save_prefs();
            cx.notify();
        }));
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "Bookmarks", theme, cx, header_actions.into_any_element()))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.field_el(FieldId::BmSearch, "", theme, Some(34.0), true, 13.0, cx)))
                    .child(icon_btn("bm-add", icons::PLUS, 16.0, rgb(theme.ink).into(), true, theme, cx, |this, _w, cx| {
                        let t = this.field_text(&FieldId::BmTitle);
                        let u = this.field_text(&FieldId::BmUrl);
                        if !u.trim().is_empty() {
                            let folder = this.bm_folder.clone();
                            this.bookmarks.add(t.trim(), u.trim(), &folder);
                            this.save_bookmarks();
                            this.set_field_text(&FieldId::BmTitle, "", false);
                            this.set_field_text(&FieldId::BmUrl, "", false);
                        }
                        cx.notify();
                    })),
            );
        // Folder tabs
        let mut folders = vec![String::new()];
        for f in self.bookmarks.folders() {
            folders.push(f.to_string());
        }
        let mut row = div().flex_shrink_0().flex().flex_row().gap(px(4.0)).px(px(14.0)).pb(px(8.0));
        for f in &folders {
            let is_sel = self.bm_folder == *f;
            let fv = f.clone();
            row = row.child(
                div()
                    .id(format!("bm-folder-{}", if f.is_empty() { "all" } else { f }))
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(14.0))
                    .cursor_pointer()
                    .bg(rgb(if is_sel { theme.accent } else { theme.hover }))
                    .text_color(if is_sel { rgb(0xFFFFFF).into() } else { rgb(theme.ink).into() })
                    .text_size(px(12.0))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        this.bm_folder = fv.clone();
                        cx.notify();
                    }))
                    .child(if f.is_empty() { "All".to_string() } else { f.clone() }),
            );
        }
        col = col.child(row);

        let mut list = div()
            .overflow_y_scroll()
            .id("bm-list")
            .flex_1()
            .min_h_0()
            .px(px(14.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(2.0));
        let items: Vec<_> = self
            .bookmarks
            .items
            .iter()
            .filter(|b| self.bm_folder.is_empty() || b.folder == self.bm_folder)
            .filter(|b| {
                let q = query.to_lowercase();
                q.is_empty() || b.title.to_lowercase().contains(&q) || b.url.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        if items.is_empty() {
            list = list.child(label("No bookmarks.", 13.0, rgb(theme.ink_faint).into()));
        }
        for b in items {
            if self.bm_editing.as_deref() == Some(b.id.as_str()) {
                let bid = b.id.clone();
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(rgb(theme.raised))
                        .child(div().w(px(180.0)).child(self.field_el(FieldId::BmTitle, "", theme, Some(30.0), false, 12.5, cx)))
                        .child(div().flex_1().child(self.field_el(FieldId::BmUrl, "", theme, Some(30.0), true, 12.5, cx)))
                        .child(icon_btn("bm-save", icons::CHECK, 15.0, rgb(theme.accent).into(), true, theme, cx, move |this, _w, cx| {
                            let t = this.field_text(&FieldId::BmTitle);
                            let u = this.field_text(&FieldId::BmUrl);
                            if let Some(item) = this.bookmarks.items.iter_mut().find(|x| x.id == bid) {
                                if !t.trim().is_empty() {
                                    item.title = t.trim().to_string();
                                }
                                if !u.trim().is_empty() {
                                    item.url = u.trim().to_string();
                                }
                            }
                            this.bm_editing = None;
                            this.save_bookmarks();
                            cx.notify();
                        }))
                        .child(icon_btn("bm-canceledit", icons::CLOSE, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                            this.bm_editing = None;
                            cx.notify();
                        })),
                );
                continue;
            }
            let url = b.url.clone();
            let bid = b.id.clone();
            let del_id = b.id.clone();
            list = list.child(
                div()
                    .id(format!("bm-{bid}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                        cx.stop_propagation();
                        this.new_tab(Some(url.clone()), false, window, cx);
                        this.overlay = Overlay::None;
                    }))
                    .child(letter_tile(
                        b.title.chars().next().unwrap_or('•').to_ascii_uppercase(),
                        26.0,
                        theme.hover,
                        rgb(theme.ink_dim).into(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(label(b.title.clone(), 13.0, rgb(theme.ink).into()))
                            .child(label(b.url.clone(), 11.5, rgb(theme.ink_faint).into())),
                    )
                    .child(label(if b.folder.is_empty() { "Bar".to_string() } else { b.folder.clone() }, 11.5, rgb(theme.ink_faint).into()))
                    .child(icon_btn("bm-edit", icons::EDIT, 14.0, rgb(theme.ink_faint).into(), true, theme, cx, {
                        let bid = b.id.clone();
                        move |this, _w, cx| {
                            this.bm_editing = Some(bid.clone());
                            if let Some(item) = this.bookmarks.items.iter().find(|x| x.id == bid).cloned() {
                                this.set_field_text(&FieldId::BmTitle, &item.title, false);
                                this.set_field_text(&FieldId::BmUrl, &item.url, false);
                            }
                            cx.notify();
                        }
                    }))
                    .child(icon_btn("bm-del", icons::TRASH, 14.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                        this.bookmarks.remove(&del_id);
                        this.save_bookmarks();
                        cx.notify();
                    })),
            );
        }
        col.child(list).into_any_element()
    }
}

// -------------------------------------------------------------- downloads

impl ChromaRoot {
    pub fn render_downloads(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.shared.lock_downloads().snapshot();
        let mut actions = div().flex().flex_row().items_center().gap(px(4.0));
        actions = actions
            .child(icon_btn("dl-pause-all", icons::PAUSE_FILL, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                this.enqueue(HostAction::DlPauseAll);
                cx.notify();
            }))
            .child(icon_btn("dl-resume-all", icons::PLAY_FILL, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                this.enqueue(HostAction::DlResumeAll);
                cx.notify();
            }));
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "Downloads", theme, cx, actions.into_any_element()));
        let mut list = div()
            .overflow_y_scroll()
            .id("dl-list")
            .flex_1()
            .min_h_0()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0));
        if tasks.is_empty() && self.downloads.is_empty() {
            list = list.child(label("No downloads.", 13.0, rgb(theme.ink_faint).into()));
        }
        for t in &tasks {
            list = list.child(self.dl_task_row(t, theme, cx));
        }
        for d in self.downloads.clone() {
            let pct = match d.total {
                Some(total) if total > 0 => (d.received as f64 / total as f64 * 100.0).min(100.0),
                _ => 0.0,
            };
            let did = d.id;
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.surface))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().overflow_hidden().child(label(d.name.clone(), 13.0, rgb(theme.ink).into())))
                            .child(label(d.state.clone(), 11.5, rgb(theme.ink_dim).into()))
                            .child(icon_btn("dl-native-cancel", icons::CLOSE, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                                this.enqueue(HostAction::CancelDownload { id: did });
                                cx.notify();
                            })),
                    )
                    .child(progress_bar(pct, theme))
                    .child(label(
                        format!("{} / {}", fmt_bytes(d.received), d.total.map(fmt_bytes).unwrap_or_else(|| "?".into())),
                        11.5,
                        rgb(theme.ink_faint).into(),
                    )),
            );
        }
        col.child(list).into_any_element()
    }

    fn dl_task_row(&mut self, t: &crate::downloads::DlTaskView, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let pct = if t.total > 0 { (t.done as f64 / t.total as f64 * 100.0).min(100.0) } else { 0.0 };
        let id = t.id.clone();
        let mut row = div()
            .id(format!("dlt-{id}"))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(rgb(theme.surface))
            .border_1()
            .border_color(rgb(theme.line));
        let mut head = div().flex().flex_row().items_center().gap(px(6.0));
        head = head
            .child(div().flex_1().overflow_hidden().child(label(t.name.clone(), 13.0, rgb(theme.ink).into())))
            .child(label(t.state.label().to_string(), 11.5, state_color(&t.state, theme)));
        match t.state {
            DlState::Downloading | DlState::Probing => {
                let id = id.clone();
                head = head.child(icon_btn("dl-pause", icons::PAUSE_FILL, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.enqueue(HostAction::DlPause { id: id.clone() });
                    cx.notify();
                }));
            }
            DlState::Paused | DlState::Queued | DlState::Cancelled => {
                let id = id.clone();
                head = head.child(icon_btn("dl-resume", icons::PLAY_FILL, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.enqueue(HostAction::DlResume { id: id.clone() });
                    cx.notify();
                }));
            }
            DlState::Failed => {
                let id = id.clone();
                head = head.child(icon_btn("dl-retry", icons::RESEND, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.enqueue(HostAction::DlRetry { id: id.clone() });
                    cx.notify();
                }));
            }
            DlState::Complete => {
                let id = id.clone();
                head = head.child(icon_btn("dl-open", icons::EXTERNAL, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.enqueue(HostAction::DlOpenFile { id: id.clone() });
                    cx.notify();
                }));
                let id = id.clone();
                head = head.child(icon_btn("dl-folder", icons::FOLDER, 14.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.enqueue(HostAction::DlOpenFolder { id: id.clone() });
                    cx.notify();
                }));
            }
        }
        {
            let id = id.clone();
            head = head.child(icon_btn("dl-up", icons::CHEV_UP, 13.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                this.enqueue(HostAction::DlMove { id: id.clone(), dir: -1 });
            }));
        }
        {
            let id = id.clone();
            head = head.child(icon_btn("dl-down", icons::CHEV_DOWN, 13.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                this.enqueue(HostAction::DlMove { id: id.clone(), dir: 1 });
            }));
        }
        {
            let id = id.clone();
            head = head.child(icon_btn("dl-cancel", icons::STOP, 13.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                this.enqueue(HostAction::DlCancel { id: id.clone() });
                cx.notify();
            }));
        }
        {
            let id = id.clone();
            head = head.child(icon_btn("dl-remove", icons::TRASH, 14.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                this.enqueue(HostAction::DlRemove { id: id.clone() });
                cx.notify();
            }));
        }
        row = row.child(head);
        if t.state != DlState::Complete || t.total > 0 {
            row = row.child(progress_bar(pct, theme));
        }
        let mut meta = format!("{} / {}", fmt_bytes(t.done), if t.total > 0 { fmt_bytes(t.total) } else { "?".into() });
        if t.speed_bps > 1.0 {
            meta.push_str(&format!(" · {}", fmt_speed(t.speed_bps)));
        }
        if !t.host.is_empty() {
            meta.push_str(&format!(" · {}", t.host));
        }
        row = row.child(label(meta, 11.5, rgb(theme.ink_faint).into()));
        if !t.error.is_empty() && t.state == DlState::Failed {
            row = row.child(label(t.error.clone(), 11.5, rgb(theme.danger).into()));
        }
        row.into_any_element()
    }
}

fn progress_bar(pct: f64, theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .h(px(5.0))
        .rounded(px(3.0))
        .bg(rgb(theme.hover))
        .child(
            div()
                .h_full()
                .w(gpui::DefiniteLength::Fraction((pct / 100.0) as f32))
                .rounded(px(3.0))
                .bg(rgb(theme.accent)),
        )
        .into_any_element()
}

fn state_color(s: &DlState, theme: &Theme) -> Hsla {
    match s {
        DlState::Complete => rgb(theme.ok).into(),
        DlState::Failed => rgb(theme.danger).into(),
        DlState::Downloading => rgb(theme.accent).into(),
        _ => rgb(theme.ink_dim).into(),
    }
}

// --------------------------------------------------------------- scripts

impl ChromaRoot {
    pub fn render_scripts(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(sel) = self.script_sel.clone() {
            return self.render_script_editor(&sel, theme, cx);
        }
        let query = self.field_text(&FieldId::ScriptQuery).to_lowercase();
        let enabled_all = self.prefs.userscripts_enabled;
        let mut head_actions = div().flex().flex_row().items_center().gap(px(4.0));
        head_actions = head_actions.child(toggle("scripts-enabled", enabled_all, theme, cx, |this, _w, cx| {
            this.prefs.userscripts_enabled = !this.prefs.userscripts_enabled;
            this.save_prefs();
            cx.notify();
        }));
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "Userscripts", theme, cx, head_actions.into_any_element()))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.field_el(FieldId::ScriptQuery, "", theme, Some(34.0), true, 13.0, cx))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .pb(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.field_el(FieldId::ScriptImport, "", theme, Some(34.0), true, 12.5, cx)))
                    .child(
                        div()
                            .id("script-install")
                            .flex_shrink_0()
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(rgb(theme.accent))
                            .text_color(rgb(0xFFFFFF))
                            .text_size(px(13.0))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                                cx.stop_propagation();
                                let src = this.field_text(&FieldId::ScriptImport);
                                if src.trim().is_empty() {
                                    return;
                                }
                                match this.shared.lock_scripts().install(&src, "paste") {
                                    Ok(id) => {
                                        this.save_scripts();
                                        this.set_field_text(&FieldId::ScriptImport, "", false);
                                        this.script_sel = Some(id);
                                        this.toast("Installed", "");
                                    }
                                    Err(e) => this.toast("Install failed", &e),
                                }
                                cx.notify();
                            }))
                            .child("Install"),
                    ),
            );
        let scripts: Vec<_> = self.shared.lock_scripts().scripts.iter().cloned().collect();
        let mut list = div()
            .overflow_y_scroll()
            .id("script-list")
            .flex_1()
            .min_h_0()
            .px(px(14.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(4.0));
        if scripts.is_empty() {
            list = list.child(label("No userscripts. Paste one above.", 13.0, rgb(theme.ink_faint).into()));
        }
        for s in &scripts {
            if !query.is_empty() && !s.meta.name.to_lowercase().contains(&query) {
                continue;
            }
            let sid = s.id.clone();
            let matches = s.meta.matches.first().cloned().unwrap_or_default();
            list = list.child(
                div()
                    .id(format!("script-{sid}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.surface))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .cursor_pointer()
                    .hover(move |st| st.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener({
                        let sid = sid.clone();
                        move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.script_sel = Some(sid.clone());
                            if let Some(sc) = this.shared.lock_scripts().get(&sid).cloned() {
                                this.set_field_text(&FieldId::ScriptEditor, &sc.source, false);
                            }
                            cx.notify();
                        }
                    }))
                    .child(icons::icon(icons::FILECODE, 18.0, rgb(theme.ink_dim).into()))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(label(s.meta.name.clone(), 13.0, rgb(theme.ink).into()))
                            .child(label(
                                format!(
                                    "{} · {} runs · {}",
                                    s.meta.version.clone().unwrap_or_default(),
                                    s.run_count,
                                    matches
                                ),
                                11.5,
                                rgb(theme.ink_faint).into(),
                            )),
                    )
                    .child(toggle("script-tog", s.enabled, theme, cx, {
                        let sid = sid.clone();
                        move |this, _w, cx| {
                            let mut store = this.shared.lock_scripts();
                            if let Some(sc) = store.get_mut(&sid) {
                                sc.enabled = !sc.enabled;
                            }
                            drop(store);
                            this.save_scripts();
                            cx.notify();
                        }
                    }))
                    .child(icon_btn("script-del", icons::TRASH, 15.0, rgb(theme.ink_faint).into(), true, theme, cx, {
                        let sid = sid.clone();
                        move |this, _w, cx| {
                            this.shared.lock_scripts().remove(&sid);
                            this.save_scripts();
                            this.share_remove_script_rules(&sid);
                            cx.notify();
                        }
                    })),
            );
        }
        col.child(list).into_any_element()
    }

    fn share_remove_script_rules(&mut self, script_id: &str) {
        self.shared.net.remove_rules_by_owner(&format!("script:{script_id}"));
    }

    fn render_script_editor(&mut self, script_id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let script = self.shared.lock_scripts().get(script_id).cloned();
        let Some(script) = script else {
            self.script_sel = None;
            return self.render_scripts(theme, cx);
        };
        let storage_keys: Vec<String> = script.storage.keys().cloned().collect();
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground));
        let mut head = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(14.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(rgb(theme.line))
            .child(icon_btn("script-back", icons::BACK, 16.0, rgb(theme.ink).into(), true, theme, cx, |this, _w, cx| {
                this.script_sel = None;
                cx.notify();
            }))
            .child(div().flex_1().child(label(script.meta.name.clone(), 14.0, rgb(theme.ink).into())))
            .child(toggle("script-ed-tog", script.enabled, theme, cx, {
                let sid = script_id.to_string();
                move |this, _w, cx| {
                    let mut store = this.shared.lock_scripts();
                    if let Some(sc) = store.get_mut(&sid) {
                        sc.enabled = !sc.enabled;
                    }
                    drop(store);
                    this.save_scripts();
                    cx.notify();
                }
            }))
            .child(icon_btn("script-save", icons::SAVE, 16.0, rgb(theme.accent).into(), true, theme, cx, {
                let sid = script_id.to_string();
                move |this, _w, cx| {
                    let src = this.field_text(&FieldId::ScriptEditor);
                    match this.shared.lock_scripts().install(&src, "edit") {
                        Ok(_) => {
                            this.save_scripts();
                            this.toast("Saved", "");
                        }
                        Err(e) => this.toast("Save failed", &e),
                    }
                    let _ = &sid;
                    cx.notify();
                }
            }));
        if let Some(url) = &script.meta.update_url.clone() {
            let u = url.clone();
            head = head.child(icon_btn("script-update", icons::RELOAD, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                let tag = this.shared.alloc_tag();
                this.enqueue(HostAction::StartUrlRequest {
                    tag,
                    spec: cef_rs_gpui::url_request_contracts::UrlRequestSpec::get(
                        cef_rs_gpui::url_request_contracts::UrlRequestTarget::DefaultProfile,
                        u.clone(),
                    ),
                });
                this.toast("Updating", "");
                cx.notify();
            }));
        }
        col = col.child(head);
        if let Some(desc) = &script.meta.description {
            col = col.child(div().flex_shrink_0().px(px(14.0)).pt(px(8.0)).child(label(desc.clone(), 12.5, rgb(theme.ink_dim).into())));
        }
        col = col.child(
            div()
                .flex_1()
                .min_h_0()
                .px(px(14.0))
                .py(px(10.0))
                .child(self.field_el(FieldId::ScriptEditor, "", theme, None, true, 12.5, cx)),
        );
        // Storage
        col = col.child(div().flex_shrink_0().h(px(1.0)).bg(rgb(theme.line)));
        let mut store_box = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(14.0))
            .py(px(10.0));
        store_box = store_box.child(label(format!("Storage ({} keys)", storage_keys.len()), 12.5, rgb(theme.ink_dim).into()));
        let mut srow = div().flex().flex_row().items_center().gap(px(6.0));
        srow = srow
            .child(div().w(px(200.0)).child(self.field_el(FieldId::ScriptStorageKey, "", theme, Some(28.0), false, 12.5, cx)))
            .child(icon_btn("storage-del", icons::TRASH, 14.0, rgb(theme.danger).into(), true, theme, cx, {
                let sid = script_id.to_string();
                move |this, _w, cx| {
                    let key = this.field_text(&FieldId::ScriptStorageKey);
                    let mut store = this.shared.lock_scripts();
                    if let Some(sc) = store.get_mut(&sid) {
                        sc.storage.remove(key.trim());
                    }
                    drop(store);
                    this.save_scripts();
                    cx.notify();
                }
            }));
        store_box = store_box.child(srow);
        if !storage_keys.is_empty() {
            let mut keys_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
            for k in &storage_keys {
                keys_row = keys_row.child(
                    div()
                        .id(format!("storage-key-{k}"))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(10.0))
                        .bg(rgb(theme.hover))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.ink))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, cx.listener({
                            let k = k.clone();
                            move |this, _e, _w, cx| {
                                cx.stop_propagation();
                                this.set_field_text(&FieldId::ScriptStorageKey, &k, false);
                                cx.notify();
                            }
                        }))
                        .child(k.clone()),
                );
            }
            store_box = store_box.child(keys_row);
        }
        if let Some(err) = &script.last_error {
            store_box = store_box.child(label(err.clone(), 11.5, rgb(theme.danger).into()));
        }
        col.child(store_box).into_any_element()
    }
}

// ----------------------------------------------------------------- studio

impl ChromaRoot {
    pub fn render_studio(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.shared.net.entries();
        let filter = self.field_text(&FieldId::StudioFilter).to_lowercase();
        let mut head_actions = div().flex().flex_row().items_center().gap(px(4.0));
        head_actions = head_actions
            .child(icon_btn("studio-rules", icons::LIST, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                this.studio_rules_open = !this.studio_rules_open;
                cx.notify();
            }))
            .child(icon_btn("studio-clear", icons::TRASH, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                this.shared.net.clear();
                this.studio_sel = None;
                cx.notify();
            }))
            .child(icon_btn("studio-export", icons::SAVE, 16.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                let har = this.shared.net.to_har();
                let path = this.data_dir.join("network.har");
                let _ = std::fs::write(&path, &har);
                this.toast("HAR saved", &path.display().to_string());
                cx.notify();
            }));
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "Network Studio", theme, cx, head_actions.into_any_element()))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.field_el(FieldId::StudioFilter, "", theme, Some(34.0), true, 13.0, cx))),
            );
        if self.studio_rules_open {
            col = col.child(self.render_studio_rules(theme, cx));
        }
        let mut body = div().flex_1().min_h_0().flex().flex_row();
        // Entry list
        let mut list = div()
            .id("studio-list")
            .w(px(340.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(theme.line))
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .gap(px(2.0));
        let mut shown = 0usize;
        for e in entries.iter().rev() {
            if !filter.is_empty() && !e.url.to_lowercase().contains(&filter) && !e.method.to_lowercase().contains(&filter) {
                continue;
            }
            shown += 1;
            if shown > 400 {
                break;
            }
            let eid = e.id;
            let is_sel = self.studio_sel == Some(eid);
            let status = e.status.map(|s| s.to_string()).unwrap_or_else(|| "…".into());
            let size = e.received_len.map(|n| fmt_bytes(n.max(0) as u64)).unwrap_or_default();
            list = list.child(
                div()
                    .id(format!("net-{eid}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(rgb(theme.hover)))
                    .hover(move |s| s.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        this.studio_sel = Some(eid);
                        if let Some(ent) = this.shared.net.entries().into_iter().find(|x| x.id == eid) {
                            this.set_field_text(&FieldId::StudioReqUrl, &ent.url, false);
                            this.set_field_text(&FieldId::StudioReqBody, &ent.post_text(), false);
                        }
                        cx.notify();
                    }))
                    .child(label(e.method.clone(), 11.5, rgb(theme.accent).into()))
                    .child(label(status, 11.5, status_color(e.status, theme)))
                    .child(div().flex_1().overflow_hidden().child(label(e.url.clone(), 12.0, rgb(theme.ink).into())))
                    .child(label(size, 11.0, rgb(theme.ink_faint).into())),
            );
        }
        if shown == 0 {
            list = list.child(label("No requests.", 12.5, rgb(theme.ink_faint).into()));
        }
        body = body.child(list);
        body = body.child(self.render_studio_detail(theme, cx));
        col.child(body).into_any_element()
    }

    fn render_studio_detail(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(sel) = self.studio_sel else {
            return div().flex_1().flex().items_center().justify_center().child(label("Select a request", 12.5, rgb(theme.ink_faint).into())).into_any_element();
        };
        let entry = self.shared.net.entries().into_iter().find(|e| e.id == sel);
        let Some(e) = entry else {
            return div().flex_1().into_any_element();
        };
        let mut col = div().flex_1().min_h_0().flex().flex_col().px(px(14.0)).py(px(10.0));
        let mut meta_row = div().flex().flex_row().items_center().gap(px(8.0));
        meta_row = meta_row
            .child(label(e.method.clone(), 12.5, rgb(theme.accent).into()))
            .child(label(format!("{:?}", e.state), 11.5, rgb(theme.ink_dim).into()))
            .child(div().flex_1())
            .child(label(format!("{} ms", e.duration_ms.unwrap_or(0)), 11.5, rgb(theme.ink_faint).into()));
        if e.state == oriel_netstudio::EntryState::Held {
            meta_row = meta_row.child(icon_btn("net-send-held", icons::PLAY_FILL, 15.0, rgb(theme.ok).into(), true, theme, cx, move |this, _w, cx| {
                this.shared.net.mark_sent(sel);
                cx.notify();
            }));
            meta_row = meta_row.child(icon_btn("net-drop-held", icons::CLOSE, 15.0, rgb(theme.danger).into(), true, theme, cx, move |this, _w, cx| {
                this.shared.net.drop_entry(sel);
                cx.notify();
            }));
        }
        col = col.child(meta_row);
        col = col.child(div().h(px(8.0)));
        col = col.child(label("Request", 12.0, rgb(theme.ink_faint).into()));
        col = col.child(self.field_el(FieldId::StudioReqUrl, "", theme, Some(32.0), true, 12.5, cx));
        col = col.child(div().h(px(6.0)));
        col = col.child(self.field_el(FieldId::StudioReqBody, "", theme, Some(110.0), true, 12.5, cx));
        let mut act = div().flex().flex_row().items_center().gap(px(6.0)).py(px(8.0));
        act = act
            .child(studio_btn("net-resend", "Resend", icons::RESEND, theme, cx, move |this, _w, cx| {
                this.studio_resend(sel);
                cx.notify();
            }))
            .child(studio_btn("net-curl", "Copy cURL", icons::COPY, theme, cx, move |this, _w, cx| {
                if let Some(ent) = this.shared.net.entries().into_iter().find(|x| x.id == sel) {
                    let spec = oriel_netstudio::ResendSpec {
                        method: ent.method.clone(),
                        url: ent.url.clone(),
                        headers: Vec::new(),
                        body: ent.post_body.clone().unwrap_or_default(),
                    };
                    let curl = oriel_netstudio::curl_command(&spec);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(curl));
                    this.toast("Copied", "");
                }
                cx.notify();
            }))
            .child(studio_btn("net-block-host", "Block host", icons::BAN, theme, cx, move |this, _w, cx| {
                if let Some(ent) = this.shared.net.entries().into_iter().find(|x| x.id == sel) {
                    let host = ent.host();
                    if !host.is_empty() {
                        this.shared.net.add_rule(oriel_netstudio::Rule {
                            id: 0,
                            kind: oriel_netstudio::RuleKind::BlockHost(host),
                            enabled: true,
                            owner: "user".into(),
                            comment: String::new(),
                        });
                        this.toast("Host blocked", "");
                    }
                }
                cx.notify();
            }));
        col = col.child(act);
        // Response
        col = col.child(label("Response", 12.0, rgb(theme.ink_faint).into()));
        let resp_headers: Vec<String> = e.resp_headers.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        col = col.child(label(format!("{} {}", e.status.map(|s| s.to_string()).unwrap_or_else(|| "?".into()), e.mime.clone().unwrap_or_default()), 12.0, rgb(theme.ink_dim).into()));
        if !resp_headers.is_empty() {
            col = col.child(label(resp_headers.join("\n"), 11.5, rgb(theme.ink_dim).into()));
        }
        let body_text = e.resp_text();
        if !body_text.is_empty() {
            col = col.child(
                div()
                    .id("studio-resp")
                    .mt(px(6.0))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(label(body_text, 11.5, rgb(theme.ink).into())),
            );
        }
        col.into_any_element()
    }

    fn studio_resend(&mut self, sel: u64) {
        let Some(ent) = self.shared.net.entries().into_iter().find(|e| e.id == sel) else { return };
        let url = self.field_text(&FieldId::StudioReqUrl);
        let body = self.field_text(&FieldId::StudioReqBody);
        let spec = oriel_netstudio::ResendSpec {
            method: ent.method.clone(),
            url: if url.trim().is_empty() { ent.url.clone() } else { url },
            headers: Vec::new(),
            body: body.into_bytes(),
        };
        let mut wspec = cef_rs_gpui::url_request_contracts::UrlRequestSpec::get(
            cef_rs_gpui::url_request_contracts::UrlRequestTarget::DefaultProfile,
            spec.url.clone(),
        );
        if let Ok(m) = cef_rs_gpui::url_request_contracts::UrlRequestMethod::parse_allowlisted(&spec.method) {
            wspec.method = m;
        }
        if !spec.body.is_empty() {
            wspec.upload_body = Some(spec.body.clone());
        }
        let tag = self.shared.alloc_tag();
        self.studio_tags.insert(tag, (spec, "resend".to_string()));
        self.enqueue(HostAction::StartUrlRequest { tag, spec: wspec });
    }

    fn render_studio_rules(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let rules = self.shared.net.rules();
        let mut col = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(14.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(rgb(theme.line));
        let mut add_row = div().flex().flex_row().items_center().gap(px(6.0));
        add_row = add_row
            .child(div().w(px(300.0)).child(self.field_el(FieldId::StudioRuleFind, "", theme, Some(28.0), false, 12.0, cx)))
            .child(studio_btn("rule-add-block", "Block URL contains", icons::BAN, theme, cx, |this, _w, cx| {
                let v = this.field_text(&FieldId::StudioRuleFind);
                if !v.trim().is_empty() {
                    this.shared.net.add_rule(oriel_netstudio::Rule {
                        id: 0,
                        kind: oriel_netstudio::RuleKind::BlockContains(v.trim().to_string()),
                        enabled: true,
                        owner: "user".into(),
                        comment: String::new(),
                    });
                }
                cx.notify();
            }))
            .child(studio_btn("rule-add-glob", "Block glob", icons::BAN, theme, cx, |this, _w, cx| {
                let v = this.field_text(&FieldId::StudioRuleFind);
                if !v.trim().is_empty() {
                    this.shared.net.add_rule(oriel_netstudio::Rule {
                        id: 0,
                        kind: oriel_netstudio::RuleKind::BlockGlob(v.trim().to_string()),
                        enabled: true,
                        owner: "user".into(),
                        comment: String::new(),
                    });
                }
                cx.notify();
            }));
        col = col.child(add_row);
        let mut over_row = div().flex().flex_row().items_center().gap(px(6.0));
        over_row = over_row
            .child(div().w(px(90.0)).child(self.field_el(FieldId::StudioRuleStatus, "", theme, Some(28.0), false, 12.0, cx)))
            .child(div().w(px(160.0)).child(self.field_el(FieldId::StudioRuleMime, "", theme, Some(28.0), false, 12.0, cx)))
            .child(div().w(px(260.0)).child(self.field_el(FieldId::StudioRuleBody, "", theme, Some(28.0), false, 12.0, cx)))
            .child(studio_btn("rule-add-override", "Override matching URL", icons::EDIT, theme, cx, |this, _w, cx| {
                let glob = this.field_text(&FieldId::StudioRuleFind);
                let status: u16 = this.field_text(&FieldId::StudioRuleStatus).trim().parse().unwrap_or(200);
                let mime = this.field_text(&FieldId::StudioRuleMime);
                let body = this.field_text(&FieldId::StudioRuleBody);
                if !glob.trim().is_empty() {
                    this.shared.net.add_rule(oriel_netstudio::Rule {
                        id: 0,
                        kind: oriel_netstudio::RuleKind::Override {
                            glob: glob.trim().to_string(),
                            status_code: status,
                            mime_type: if mime.trim().is_empty() { "text/plain".into() } else { mime.trim().to_string() },
                            headers: Vec::new(),
                            body,
                        },
                        enabled: true,
                        owner: "user".into(),
                        comment: String::new(),
                    });
                }
                cx.notify();
            }));
        col = col.child(over_row);
        let mut rep_row = div().flex().flex_row().items_center().gap(px(6.0));
        rep_row = rep_row
            .child(div().w(px(200.0)).child(self.field_el(FieldId::StudioRuleReplace, "", theme, Some(28.0), false, 12.0, cx)))
            .child(studio_btn("rule-add-replace", "Replace in response", icons::EDIT, theme, cx, |this, _w, cx| {
                let glob = this.field_text(&FieldId::StudioRuleBody);
                let find = this.field_text(&FieldId::StudioRuleFind);
                let replace = this.field_text(&FieldId::StudioRuleReplace);
                if !glob.trim().is_empty() && !find.is_empty() {
                    this.shared.net.add_rule(oriel_netstudio::Rule {
                        id: 0,
                        kind: oriel_netstudio::RuleKind::ReplaceInResponse {
                            glob: glob.trim().to_string(),
                            find,
                            replace,
                        },
                        enabled: true,
                        owner: "user".into(),
                        comment: String::new(),
                    });
                }
                cx.notify();
            }));
        col = col.child(rep_row);
        for r in &rules {
            let rid = r.id;
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(toggle("rule-tog", r.enabled, theme, cx, move |this, _w, cx| {
                        let cur = this.shared.net.rules().into_iter().find(|x| x.id == rid).map(|x| x.enabled).unwrap_or(false);
                        this.shared.net.set_rule_enabled(rid, !cur);
                        cx.notify();
                    }))
                    .child(div().flex_1().overflow_hidden().child(label(r.describe(), 12.0, rgb(theme.ink).into())))
                    .child(label(r.owner.clone(), 11.0, rgb(theme.ink_faint).into()))
                    .child(icon_btn("rule-del", icons::TRASH, 14.0, rgb(theme.ink_faint).into(), true, theme, cx, move |this, _w, cx| {
                        this.shared.net.remove_rule(rid);
                        cx.notify();
                    })),
            );
        }
        col.into_any_element()
    }
}

fn status_color(status: Option<i32>, theme: &Theme) -> Hsla {
    match status {
        Some(200..=299) => rgb(theme.ok).into(),
        Some(400..=599) => rgb(theme.danger).into(),
        Some(_) => rgb(theme.ink_dim).into(),
        None => rgb(theme.ink_faint).into(),
    }
}

fn studio_btn(
    id: &str,
    text: &str,
    data: &'static [u8],
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_click: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    div()
        .id(id.to_string())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(rgb(theme.hover))
        .text_size(px(12.0))
        .text_color(rgb(theme.ink))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
        }))
        .child(icons::icon(data, 13.0, rgb(theme.ink_dim).into()))
        .child(text.to_string())
        .into_any_element()
}

// --------------------------------------------------------------- settings

fn section(title: &str, theme: &Theme, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(label(title.to_string(), 12.0, rgb(theme.ink_faint).into()))
        .child(body)
        .into_any_element()
}

impl ChromaRoot {
    pub fn render_settings(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.ground))
            .child(panel_header(self, "Settings", theme, cx, div().into_any_element()));
        let mut body = div()
            .overflow_y_scroll()
            .id("settings-body")
            .flex_1()
            .min_h_0()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(18.0));

        // Appearance
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            let mut look_row = div().flex().flex_row().items_center().gap(px(4.0));
            for (name, look) in [("System", Look::System), ("Light", Look::Light), ("Dark", Look::Dark)] {
                let is_sel = self.prefs.look == look;
                look_row = look_row.child(
                    div()
                        .id(format!("look-{name}"))
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .bg(rgb(if is_sel { theme.accent } else { theme.hover }))
                        .text_color(if is_sel { rgb(0xFFFFFF).into() } else { rgb(theme.ink).into() })
                        .text_size(px(12.5))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.prefs.look = look;
                            this.save_prefs();
                            cx.notify();
                        }))
                        .child(name.to_string()),
                );
            }
            s = s.child(setting_row(self, "look", "Theme", theme, cx, look_row.into_any_element()));
            // Accent swatches
            let accents: [(u32, &str); 6] = [
                (0, "Default"),
                (0x7A4CFF, "Purple"),
                (0x3568FF, "Blue"),
                (0x0E9F6E, "Green"),
                (0xE65466, "Red"),
                (0xF59E33, "Amber"),
            ];
            let mut sw = div().flex().flex_row().items_center().gap(px(6.0));
            for (val, name) in accents {
                let is_sel = self.prefs.accent_color == val;
                let colr = if val == 0 { theme.accent } else { val };
                sw = sw.child(
                    div()
                        .id(format!("accent-{name}"))
                        .flex_shrink_0()
                        .w(px(22.0))
                        .h(px(22.0))
                        .rounded(px(11.0))
                        .cursor_pointer()
                        .bg(rgb(colr))
                        .when(is_sel, |d| d.border_2().border_color(rgb(theme.ink)))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.prefs.accent_color = val;
                            this.save_prefs();
                            cx.notify();
                        })),
                );
            }
            s = s.child(setting_row(self, "accent", "Accent colour", theme, cx, sw.into_any_element()));
            s = s.child(bool_row(self, "motion", "Reduce motion", self.prefs.reduce_motion, theme, cx, |this, _w, cx| {
                this.prefs.reduce_motion = !this.prefs.reduce_motion;
                this.save_prefs();
                cx.notify();
            }));
            body = body.child(section("Appearance", theme, s.into_any_element()));
        }

        // Tabs and sidebar
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            let mut layout_row = div().flex().flex_row().items_center().gap(px(4.0));
            for (name, layout) in [("Sidebar", TabLayout::Side), ("Tabs on top", TabLayout::Top)] {
                let is_sel = self.prefs.layout == layout;
                layout_row = layout_row.child(
                    div()
                        .id(format!("layout-{name}"))
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .bg(rgb(if is_sel { theme.accent } else { theme.hover }))
                        .text_color(if is_sel { rgb(0xFFFFFF).into() } else { rgb(theme.ink).into() })
                        .text_size(px(12.5))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.prefs.layout = layout;
                            this.save_prefs();
                            cx.notify();
                        }))
                        .child(name.to_string()),
                );
            }
            s = s.child(setting_row(self, "layout", "Tab layout", theme, cx, layout_row.into_any_element()));
            s = s.child(setting_row(
                self,
                "sidewidth",
                "Sidebar width",
                theme,
                cx,
                stepper(
                    "sidewidth",
                    format!("{}", self.prefs.sidebar_width as i32),
                    theme,
                    cx,
                    |this, _w, cx| {
                        this.prefs.sidebar_width = (this.prefs.sidebar_width - 16.0).clamp(176.0, 440.0);
                        this.save_prefs();
                        cx.notify();
                    },
                    |this, _w, cx| {
                        this.prefs.sidebar_width = (this.prefs.sidebar_width + 16.0).clamp(176.0, 440.0);
                        this.save_prefs();
                        cx.notify();
                    },
                ),
            ));
            s = s.child(bool_row(self, "sideicons", "Sidebar icons only", self.prefs.sidebar_icons, theme, cx, |this, _w, cx| {
                this.prefs.sidebar_icons = !this.prefs.sidebar_icons;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "sidefold", "Fold sidebar", self.prefs.sidebar_folded, theme, cx, |this, _w, cx| {
                this.prefs.sidebar_folded = !this.prefs.sidebar_folded;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "sideright", "Sidebar on right", self.prefs.sidebar_right, theme, cx, |this, _w, cx| {
                this.prefs.sidebar_right = !this.prefs.sidebar_right;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "bmbar", "Bookmarks bar", self.prefs.bookmarks_bar, theme, cx, |this, _w, cx| {
                this.prefs.bookmarks_bar = !this.prefs.bookmarks_bar;
                this.save_prefs();
                cx.notify();
            }));
            body = body.child(section("Tabs", theme, s.into_any_element()));
        }

        // Privacy
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            s = s.child(bool_row(self, "ads", "Block ads", self.prefs.block_ads, theme, cx, |this, _w, cx| {
                this.prefs.block_ads = !this.prefs.block_ads;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "trackers", "Block trackers", self.prefs.block_trackers, theme, cx, |this, _w, cx| {
                this.prefs.block_trackers = !this.prefs.block_trackers;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "https", "Upgrade to HTTPS", self.prefs.upgrade_https, theme, cx, |this, _w, cx| {
                this.prefs.upgrade_https = !this.prefs.upgrade_https;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "striptrack", "Strip tracking parameters", self.prefs.strip_trackers, theme, cx, |this, _w, cx| {
                this.prefs.strip_trackers = !this.prefs.strip_trackers;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "suggestions", "Search suggestions", self.prefs.search_suggestions, theme, cx, |this, _w, cx| {
                this.prefs.search_suggestions = !this.prefs.search_suggestions;
                this.save_prefs();
                cx.notify();
            }));
            let mut engines = div().flex().flex_row().items_center().gap(px(4.0)).flex_wrap();
            for (name, tpl) in oriel_model::SEARCH_ENGINES {
                let is_sel = self.prefs.search_engine == tpl;
                let tpl = tpl.to_string();
                engines = engines.child(
                    div()
                        .id(format!("engine-{name}"))
                        .flex_shrink_0()
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .bg(rgb(if is_sel { theme.accent } else { theme.hover }))
                        .text_color(if is_sel { rgb(0xFFFFFF).into() } else { rgb(theme.ink).into() })
                        .text_size(px(12.5))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            this.prefs.search_engine = tpl.clone();
                            this.save_prefs();
                            cx.notify();
                        }))
                        .child(name.to_string()),
                );
            }
            s = s.child(setting_row(self, "engine", "Search engine", theme, cx, engines.into_any_element()));
            body = body.child(section("Privacy", theme, s.into_any_element()));
        }

        // Downloads
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            s = s.child(bool_row(self, "dlmgr", "Download manager", self.prefs.dl_manager_enabled, theme, cx, |this, _w, cx| {
                this.prefs.dl_manager_enabled = !this.prefs.dl_manager_enabled;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(setting_row(self, "dlconc", "Simultaneous downloads", theme, cx, stepper("dlconc", format!("{}", self.prefs.dl_max_concurrent), theme, cx, |this, _w, cx| {
                this.prefs.dl_max_concurrent = this.prefs.dl_max_concurrent.saturating_sub(1).max(1);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.dl_max_concurrent = (this.prefs.dl_max_concurrent + 1).min(16);
                this.save_prefs();
                cx.notify();
            })));
            s = s.child(setting_row(self, "dlconn", "Connections per download", theme, cx, stepper("dlconn", format!("{}", self.prefs.dl_connections), theme, cx, |this, _w, cx| {
                this.prefs.dl_connections = this.prefs.dl_connections.saturating_sub(1).max(1);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.dl_connections = (this.prefs.dl_connections + 1).min(16);
                this.save_prefs();
                cx.notify();
            })));
            s = s.child(setting_row(self, "dlseg", "Segment size (MiB)", theme, cx, stepper("dlseg", format!("{}", self.prefs.dl_segment_mb), theme, cx, |this, _w, cx| {
                this.prefs.dl_segment_mb = this.prefs.dl_segment_mb.saturating_sub(1).max(1);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.dl_segment_mb = (this.prefs.dl_segment_mb + 4).min(256);
                this.save_prefs();
                cx.notify();
            })));
            s = s.child(setting_row(self, "dlretry", "Retries per chunk", theme, cx, stepper("dlretry", format!("{}", self.prefs.dl_max_retries), theme, cx, |this, _w, cx| {
                this.prefs.dl_max_retries = this.prefs.dl_max_retries.saturating_sub(1);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.dl_max_retries = (this.prefs.dl_max_retries + 1).min(50);
                this.save_prefs();
                cx.notify();
            })));
            let cur = self.prefs.dl_speed_limit_kbps;
            s = s.child(setting_row(self, "dlspeed", "Speed limit (KiB/s, 0 = none)", theme, cx, stepper("dlspeed", format!("{cur}"), theme, cx, move |this, _w, cx| {
                this.prefs.dl_speed_limit_kbps = match cur {
                    0 => 0,
                    v if v <= 512 => 0,
                    v => v - 512,
                };
                this.save_prefs();
                cx.notify();
            }, move |this, _w, cx| {
                this.prefs.dl_speed_limit_kbps = if cur == 0 { 512 } else { (cur + 512).min(102_400) };
                this.save_prefs();
                cx.notify();
            })));
            s = s.child(bool_row(self, "dlauto", "Resume interrupted downloads", self.prefs.dl_auto_resume, theme, cx, |this, _w, cx| {
                this.prefs.dl_auto_resume = !this.prefs.dl_auto_resume;
                this.save_prefs();
                cx.notify();
            }));
            let mut dir_row = div().flex().flex_row().items_center().gap(px(6.0));
            dir_row = dir_row
                .child(div().w(px(300.0)).child(self.field_el(FieldId::SettingsDir, "", theme, Some(30.0), false, 12.5, cx)))
                .child(studio_btn("dl-dir-set", "Set", icons::CHECK, theme, cx, |this, _w, cx| {
                    this.prefs.downloads_dir = this.field_text(&FieldId::SettingsDir);
                    this.save_prefs();
                    this.toast("Downloads folder set", "");
                    cx.notify();
                }));
            s = s.child(setting_row(self, "dldir", "Downloads folder", theme, cx, dir_row.into_any_element()));
            body = body.child(section("Downloads", theme, s.into_any_element()));
        }

        // Network and scripts
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            s = s.child(bool_row(self, "netbodies", "Capture bodies (Network Studio)", self.prefs.net_capture_bodies, theme, cx, |this, _w, cx| {
                this.prefs.net_capture_bodies = !this.prefs.net_capture_bodies;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "bundled", "Bundled blocklists", self.prefs.use_bundled_blocklist, theme, cx, |this, _w, cx| {
                this.prefs.use_bundled_blocklist = !this.prefs.use_bundled_blocklist;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "scripts", "Userscripts enabled", self.prefs.userscripts_enabled, theme, cx, |this, _w, cx| {
                this.prefs.userscripts_enabled = !this.prefs.userscripts_enabled;
                this.save_prefs();
                cx.notify();
            }));
            body = body.child(section("Network", theme, s.into_any_element()));
        }

        // General
        {
            let mut s = div().flex().flex_col().gap(px(2.0));
            s = s.child(bool_row(self, "restore", "Restore tabs on startup", self.prefs.restore_tabs, theme, cx, |this, _w, cx| {
                this.prefs.restore_tabs = !this.prefs.restore_tabs;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "tray", "Close minimizes to tray", self.prefs.tray_on_close, theme, cx, |this, _w, cx| {
                this.prefs.tray_on_close = !this.prefs.tray_on_close;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(bool_row(self, "autoupdate", "Automatic updates", self.prefs.auto_update, theme, cx, |this, _w, cx| {
                this.prefs.auto_update = !this.prefs.auto_update;
                this.save_prefs();
                cx.notify();
            }));
            s = s.child(setting_row(self, "updatecheck", "Check for updates", theme, cx, icon_btn("update-check", icons::RELOAD, 15.0, rgb(theme.ink).into(), true, theme, cx, |this, _w, cx| {
                this.enqueue(HostAction::CheckUpdates { manual: true });
                cx.notify();
            })));
            s = s.child(setting_row(self, "sleep", "Sleep idle tabs (minutes, 0 = never)", theme, cx, stepper("sleep", format!("{}", self.prefs.sleep_minutes), theme, cx, |this, _w, cx| {
                this.prefs.sleep_minutes = this.prefs.sleep_minutes.saturating_sub(5);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.sleep_minutes = (this.prefs.sleep_minutes + 5).min(120);
                this.save_prefs();
                cx.notify();
            })));
            let zoom_pct = (self.prefs.default_zoom * 100.0) as i32;
            s = s.child(setting_row(self, "zoom", "Default zoom (%)", theme, cx, stepper("zoom", format!("{zoom_pct}"), theme, cx, |this, _w, cx| {
                this.prefs.default_zoom = (this.prefs.default_zoom - 0.1).max(0.25);
                this.save_prefs();
                cx.notify();
            }, |this, _w, cx| {
                this.prefs.default_zoom = (this.prefs.default_zoom + 0.1).min(5.0);
                this.save_prefs();
                cx.notify();
            })));
            body = body.child(section("General", theme, s.into_any_element()));
        }

        col.child(body).into_any_element()
    }
}

// --------------------------------------------------------------- dialogs

impl ChromaRoot {
    pub fn render_dialogs(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        // JS dialogs + auth (modal cards), permission prompt (top bar),
        // file dialog path prompt (bottom bar).
        let mut outer = div();
        if let Some(js) = self.pending_js.front().cloned() {
            let is_prompt = js.kind == cef_rs_gpui::host_capabilities::JsDialogKind::Prompt;
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w(px(380.0))
                .p(px(16.0))
                .rounded(px(12.0))
                .bg(rgb(theme.raised))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow_lg()
                .child(label(js.origin.clone(), 11.5, rgb(theme.ink_faint).into()))
                .child(label(js.message.clone(), 13.0, rgb(theme.ink).into()));
            if is_prompt {
                card = card.child(self.field_el(FieldId::JsPrompt, "", theme, Some(32.0), true, 13.0, cx));
            }
            let id = js.id;
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(6.0))
                    .pt(px(4.0))
                    .child(dialog_btn("js-cancel", "Cancel", theme, cx, move |this, _w, cx| {
                        let _ = id;
                        this.submit_js_dialog(false, cx);
                    }))
                    .child(dialog_btn("js-ok", "OK", theme, cx, move |this, _w, cx| {
                        let _ = id;
                        let _ = is_prompt;
                        this.submit_js_dialog(true, cx);
                    })),
            );
            outer = outer.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(theme.ground))
                    .opacity(0.0)
                    .child(card),
            );
            // invisible scrim handled by caller sheet; card is centered instead
            let _ = &outer;
            return div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element();
        }
        div().into_any_element()
    }
}

pub(crate) fn dialog_btn(
    id: &str,
    text: &str,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_click: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    div()
        .id(id.to_string())
        .px(px(14.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(rgb(theme.accent))
        .text_color(rgb(0xFFFFFF))
        .text_size(px(12.5))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
        }))
        .child(text.to_string())
        .into_any_element()
}

