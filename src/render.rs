//! Render implementation: layout shell, page area, overlays.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, Context, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Render,
    Styled as _, Window, div, ease_out_quint, px, rgb,
};

/// Effective layout size of the window in logical pixels.
///
/// The Windows GPUI backend can report the viewport in device pixels
/// on scaled displays (scale factor > 1), which makes every
/// percentage/flex size overflow the physical window: caption buttons
/// fall off the right edge, the sidebar footer drops below the
/// screen and centred content shifts right. Detect that case by
/// comparing against the display's logical visible bounds and
/// divide by the scale factor.
fn corrected_viewport(window: &Window, cx: &gpui::App) -> (f32, f32) {
    let vp = window.viewport_size();
    let (mut w, mut h): (f32, f32) = (vp.width.into(), vp.height.into());
    let scale = window.scale_factor();
    if scale > 1.01 {
        if let Some(d) = cx.primary_display() {
            let vb = d.visible_bounds();
            let (dw, dh): (f32, f32) = (vb.size.width.into(), vb.size.height.into());
            if dw > 0.0 && w > dw + 4.0 {
                w /= scale;
            }
            if dh > 0.0 && h > dh + 4.0 {
                h /= scale;
            }
        }
    }
    (w, h)
}
use oriel_model::TabLayout;

use crate::app::{ChromaRoot, Overlay};
use crate::theme::Theme;

impl Render for ChromaRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme(window);

        // Drop expired toasts (cheap check each frame).
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(6));

        let (eff_w, eff_h) = corrected_viewport(window, cx);
        let mut root = div()
            .id("root")
            .flex()
            .flex_col()
            .w(px(eff_w))
            .h(px(eff_h))
            .bg(rgb(theme.ground))
            .text_color(rgb(theme.ink))
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.on_key_down(event, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _e, _w, cx| {
                if this.menu_open {
                    this.menu_open = false;
                }
                if this.space_menu.is_some() {
                    this.space_menu = None;
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if this.sidebar_dragging {
                    let (wf, _fh) = corrected_viewport(window, cx);
                    let x: f32 = event.position.x.into();
                    let width = if this.prefs.sidebar_right { wf - x } else { x };
                    this.prefs.sidebar_width = width.clamp(176.0, 440.0);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _e, _w, cx| {
                if this.sidebar_dragging {
                    this.sidebar_dragging = false;
                    this.save_prefs();
                    cx.notify();
                }
            }));

        root = root.child(self.render_titlebar(&theme, window, cx));

        let page_col = self.render_main_column(&theme, cx);

        let body = if self.prefs.layout == TabLayout::Side {
            let sidebar = self.render_sidebar(&theme, cx);
            let drag = if !self.sidebar_folded_icons() {
                div()
                    .id("sidebar-drag")
                    .flex_shrink_0()
                    .w(px(6.0))
                    .h_full()
                    .cursor_col_resize()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _e: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.sidebar_dragging = true;
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div().flex_shrink_0().w(px(0.0)).into_any_element()
            };
            if self.prefs.sidebar_right {
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(page_col)
                    .child(drag)
                    .child(sidebar)
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(sidebar)
                    .child(drag)
                    .child(page_col)
            }
        } else {
            div().flex_1().min_w_0().min_h_0().w_full().flex().flex_col().child(page_col)
        };
        root = root.child(body);

        // Overlays (absolute, above page).
        let mut overlay_layer = div().absolute().inset_0();
        overlay_layer = overlay_layer.child(self.render_dialogs(&theme, cx));
        overlay_layer = overlay_layer.child(self.render_auth_dialog(&theme, cx));
        overlay_layer = overlay_layer.child(self.render_cert_dialog(&theme, cx));
        overlay_layer = overlay_layer.child(self.render_switcher(&theme, cx));
        overlay_layer = overlay_layer.child(self.render_toasts(&theme, cx));
        if let Some((line, _)) = &self.status_line {
            if line.is_empty() {
                // nothing
            } else {
                let line = line.clone();
                overlay_layer = overlay_layer.child(
                    div()
                        .absolute()
                        .bottom(px(10.0))
                        .left(px(12.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(rgb(theme.raised))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.ink_dim))
                        .child(line),
                );
            }
        }
        root = root.child(overlay_layer);
        root.into_any_element()
    }
}

impl ChromaRoot {
    fn sidebar_folded_icons(&self) -> bool {
        self.prefs.sidebar_folded || self.prefs.sidebar_icons
    }

    fn render_main_column(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex_1().min_w_0().min_h_0().flex().flex_col();
        if self.prefs.layout == TabLayout::Top {
            col = col.child(self.render_top_strip(theme, cx));
        }
        col = col.child(self.render_toolbar(theme, cx));
        if self.prefs.bookmarks_bar {
            col = col.child(self.render_bookmarks_bar(theme, cx));
        }
        col = col.child(self.render_perm_bar(theme, cx));

        // Page area.
        let mut page = div().flex_1().min_w_0().min_h_0().w_full().relative().flex().flex_col();
        let active = self.active_tab_id();
        if self.overlay != Overlay::None {
            page = page.child(self.render_overlay_panel(theme, cx));
        } else if let Some(tab_id) = &active {
            let (empty, reader, load_err, has_view) = match self.session.tab(tab_id) {
                Some(t) => {
                    let ui = self.tab_ui.get(tab_id);
                    (
                        t.empty,
                        ui.map(|u| u.reader_open).unwrap_or(false),
                        ui.and_then(|u| u.load_error).is_some(),
                        self.views.contains_key(tab_id),
                    )
                }
                None => (true, false, false, false),
            };
            if reader {
                page = page.child(self.render_reader(tab_id, theme, cx));
            } else if empty {
                page = page.child(self.render_home(tab_id, theme, cx));
            } else if load_err && !has_view {
                page = page.child(self.render_load_error(tab_id, theme, cx));
            } else if has_view {
                if let Some(view) = self.views.get(tab_id).cloned() {
                    page = page.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .child(view),
                    );
                }
            } else if empty {
                page = page.child(self.render_home(tab_id, theme, cx));
            } else {
                page = page.child(div().flex_1().bg(rgb(theme.ground)));
            }
            if self.tab_ui.get(tab_id).map(|u| u.find_open).unwrap_or(false) {
                page = page.child(self.render_find_bar(tab_id, theme, cx));
            }
        } else {
            page = page.child(div().flex_1().bg(rgb(theme.ground)));
        }
        col = col.child(page);
        col = col.child(self.render_file_bar(theme, cx));
        col.into_any_element()
    }

    fn render_overlay_panel(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let panel: AnyElement = match self.overlay {
            Overlay::History => self.render_history(theme, cx),
            Overlay::Bookmarks => self.render_bookmarks(theme, cx),
            Overlay::Downloads => self.render_downloads(theme, cx),
            Overlay::Scripts => self.render_scripts(theme, cx),
            Overlay::Studio => self.render_studio(theme, cx),
            Overlay::Settings => self.render_settings(theme, cx),
            Overlay::None => return div().into_any_element(),
        };
        if self.prefs.reduce_motion {
            panel
        } else {
            div()
                .id("overlay-anim")
                .child(panel)
                .with_animation(
                    gpui::ElementId::Name(format!("overlay-in-{}", overlay_key(&self.overlay)).into()),
                    Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                )
                .into_any_element()
        }
    }
}

fn overlay_key(o: &Overlay) -> &'static str {
    match o {
        Overlay::None => "none",
        Overlay::History => "history",
        Overlay::Bookmarks => "bookmarks",
        Overlay::Downloads => "downloads",
        Overlay::Scripts => "scripts",
        Overlay::Studio => "studio",
        Overlay::Settings => "settings",
    }
}
