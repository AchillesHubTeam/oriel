//! Browser chrome: titlebar, sidebar / top strip, toolbar, address
//! suggestions, bookmarks bar, find bar, menus.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
    WindowControlArea, div, px, rgb,
};
use oriel_model::{SuggestionKind, TabLayout};

use crate::app::{FieldId, ChromaRoot, Overlay};
use crate::fluent::FluentWhen as _;
use crate::icons;
use crate::theme::Theme;

// ---------------------------------------------------------------- helpers

pub fn icon_btn(
    id: &str,
    data: &'static [u8],
    size: f32,
    color: Hsla,
    enabled: bool,
    theme: &Theme,
    cx: &mut Context<ChromaRoot>,
    on_click: impl Fn(&mut ChromaRoot, &mut Window, &mut Context<ChromaRoot>) + 'static,
) -> AnyElement {
    let col = if enabled { color } else { rgb(theme.ink_faint).into() };
    let hover = theme.hover;
    div()
        .id(id.to_string())
        .flex_shrink_0()
        .w(px(34.0))
        .h(px(34.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _event, window, cx| {
            cx.stop_propagation();
            if enabled {
                on_click(this, window, cx);
            }
        }))
        .child(icons::icon(data, size, col))
        .into_any_element()
}

fn pin_letter(pin: &oriel_model::Pin) -> char {
    pin.title
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
}

pub fn label(text: impl Into<gpui::SharedString>, size: f32, color: Hsla) -> Div {
    div()
        .text_size(px(size))
        .text_color(color)
        .child(text.into())
}

pub fn letter_tile(letter: char, size: f32, bg: u32, fg: Hsla) -> AnyElement {
    div()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size * 0.22))
        .bg(rgb(bg))
        .text_size(px(size * 0.52))
        .text_color(fg)
        .child(letter.to_string())
        .into_any_element()
}

pub fn favicon_el(root: &ChromaRoot, tab_id: &str, size: f32, theme: &Theme) -> AnyElement {
    if let Some(ui) = root.tab_ui.get(tab_id) {
        if let Some(png) = &ui.favicon_png {
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                png.hash(&mut h);
                h.finish()
            };
            return div()
                .flex_shrink_0()
                .w(px(size))
                .h(px(size))
                .rounded(px(3.0))
                .overflow_hidden()
                .child(
                    gpui::img(gpui::ImageSource::Image(Arc::new(gpui::Image {
                        format: gpui::ImageFormat::Png,
                        bytes: png.clone(),
                        id: hash,
                    })))
                    .w(px(size))
                    .h(px(size)),
                )
                .into_any_element();
        }
    }
    let url = root.session.tab(tab_id).map(|t| t.url.clone()).unwrap_or_default();
    let letter = oriel_model::host_of(&url)
        .and_then(|h| h.chars().next())
        .unwrap_or('O')
        .to_ascii_uppercase();
    letter_tile(letter, size, theme.hover, rgb(theme.ink_dim).into())
}

fn tab_title(root: &ChromaRoot, tab_id: &str) -> String {
    if let Some(ui) = root.tab_ui.get(tab_id) {
        if !ui.title.is_empty() {
            return ui.title.clone();
        }
    }
    match root.session.tab(tab_id) {
        Some(t) => {
            if !t.title.is_empty() {
                t.title.clone()
            } else if t.empty {
                "New tab".to_string()
            } else {
                oriel_model::host_of(&t.url).unwrap_or_else(|| t.url.clone())
            }
        }
        None => "Tab".to_string(),
    }
}

// ---------------------------------------------------------------- titlebar

impl ChromaRoot {
    pub fn render_titlebar(&mut self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if window.is_fullscreen() {
            return div().into_any_element();
        }
        let ink = rgb(theme.ink).into();
        let mut bar = div()
            .id("titlebar")
            .flex_shrink_0()
            .h(px(44.0))
            .flex()
            .flex_row()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .bg(rgb(theme.surface))
            .border_b_1()
            .border_color(rgb(theme.line))
            .text_color(rgb(theme.ink))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    if event.click_count == 2 {
                        this.toggle_maximize(window);
                    }
                }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .pl(px(14.0))
                    .child(icons::logo_img(20.0))
                    .child(label("Chroma", 13.0, ink)),
            )
            .child(div().flex_1());
        // Window controls (caption buttons, Chrome/Brave style).
        bar = bar.child(self.wc_button("wc-min", WindowControlArea::Min, theme, cx, |_, window, _| {
            window.minimize_window();
        }));
        bar = bar.child(self.wc_max_button(theme, cx));
        bar = bar.child(self.wc_button("wc-close", WindowControlArea::Close, theme, cx, |this, _w, _cx| {
            this.enqueue(crate::host::HostAction::WindowCloseRequest);
        }));
        bar.into_any_element()
    }

    fn wc_button(
        &mut self,
        id: &str,
        area: WindowControlArea,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let is_close = id == "wc-close";
        let hover_bg = if is_close { 0xE81123 } else { theme.hover };
        let hover_fg: Hsla = if is_close { rgb(0xFFFFFF).into() } else { rgb(theme.ink).into() };
        let glyph: AnyElement = if is_close {
            icons::icon(icons::CLOSE, 15.0, rgb(theme.ink_dim).into()).into_any_element()
        } else {
            div().w(px(10.0)).h(px(2.0)).rounded(px(1.0)).bg(rgb(theme.ink_dim)).into_any_element()
        };
        div()
            .id(id.to_string())
            .flex_shrink_0()
            .w(px(48.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_default()
            .window_control_area(area)
            .hover(move |s| s.bg(rgb(hover_bg)).text_color(hover_fg))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(glyph)
            .into_any_element()
    }

    fn wc_max_button(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hover = theme.hover;
        // Maximize glyph: small square outline. Restored state uses the
        // same glyph; the OS tracks the real state via zoom_window().
        div()
            .id("wc-max")
            .flex_shrink_0()
            .w(px(48.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_default()
            .window_control_area(WindowControlArea::Max)
            .hover(move |s| s.bg(rgb(hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _e, window, _cx| {
                _cx.stop_propagation();
                this.toggle_maximize(window);
            }))
            .child(
                div()
                    .w(px(10.0))
                    .h(px(10.0))
                    .border_1()
                    .border_color(rgb(theme.ink_dim)),
            )
            .into_any_element()
    }

    pub fn toggle_maximize(&mut self, window: &mut Window) {
        let now = std::time::Instant::now();
        if let Some(t) = self.last_max_toggle {
            if now.duration_since(t) < std::time::Duration::from_millis(300) {
                return;
            }
        }
        self.last_max_toggle = Some(now);
        window.zoom_window();
    }
}

// ----------------------------------------------------------------- sidebar

impl ChromaRoot {
    fn narrow(&self) -> bool {
        self.prefs.sidebar_folded || self.prefs.sidebar_icons
    }

    pub fn render_sidebar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.narrow();
        let width = if narrow { 54.0 } else { self.prefs.sidebar_width };
        let active_space = self.session.active_space.clone();

        let mut col = div()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(theme.surface))
            .text_color(rgb(theme.ink));

        let mut spaces_row = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(if narrow { 0.0 } else { 6.0 }))
            .px(px(if narrow { 8.0 } else { 12.0 }))
            .pt(px(10.0))
            .pb(px(4.0));
        for sp in self.session.spaces.clone().iter() {
            let colour = theme.space_colour(sp.colour);
            let is_active = sp.id == active_space;
            let sid = sp.id.clone();
            let mut chip = div()
                .id(format!("space-{sid}"))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .px(px(if narrow { 5.0 } else { 9.0 }))
                .py(px(5.0))
                .rounded(px(16.0))
                .cursor_pointer()
                .when(is_active, |d| d.bg(rgb(theme.raised)).border_1().border_color(rgb(theme.line_strong)))
                .on_mouse_down(MouseButton::Left, cx.listener({
                    let sid = sid.clone();
                    move |this, _e, window, cx| {
                        cx.stop_propagation();
                        this.switch_space(&sid, window, cx);
                    }
                }))
                .on_mouse_down(MouseButton::Right, cx.listener({
                    let sid = sid.clone();
                    move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        this.space_menu = Some(sid.clone());
                        cx.notify();
                    }
                }))
                .child(div().flex_shrink_0().w(px(11.0)).h(px(11.0)).rounded(px(6.0)).bg(rgb(colour)));
            if !narrow {
                chip = chip.child(label(sp.name.clone(), 12.5, rgb(theme.ink).into()));
            }
            spaces_row = spaces_row.child(chip);
        }
        if !narrow {
            spaces_row = spaces_row.child(
                div()
                    .id("space-add")
                    .flex_shrink_0()
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(13.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        this.adding_space = true;
                        this.editing_space = None;
                        this.set_field_text(&FieldId::SpaceName, "", false);
                        this.space_menu = None;
                        cx.notify();
                    }))
                    .child(icons::icon(icons::PLUS, 14.0, rgb(theme.ink_dim).into())),
            );
        }
        col = col.child(spaces_row);

        if self.adding_space || self.editing_space.is_some() {
            let is_new = self.adding_space;
            let mut row = div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .child(self.field_el(FieldId::SpaceName, "", theme, Some(28.0), true, 12.5, cx)),
                )
                .child(icon_btn("space-save", icons::CHECK, 15.0, rgb(theme.accent).into(), true, theme, cx, move |this, _w, cx| {
                    let name = this.field_text(&FieldId::SpaceName);
                    let name = if name.trim().is_empty() { "Space".to_string() } else { name.trim().to_string() };
                    if is_new {
                        let colour = this.session.spaces.len() as u8 % 5;
                        this.session.add_space(&name, colour);
                    } else if let Some(id) = this.editing_space.clone() {
                        if let Some(sp) = this.session.spaces.iter_mut().find(|s| s.id == id) {
                            sp.name = name;
                        }
                    }
                    this.adding_space = false;
                    this.editing_space = None;
                    this.space_menu = None;
                    this.save_session();
                    cx.notify();
                }))
                .child(icon_btn("space-cancel", icons::CLOSE, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, move |this, _w, cx| {
                    this.adding_space = false;
                    this.editing_space = None;
                    this.space_menu = None;
                    cx.notify();
                }));
            let _ = &mut row;
            col = col.child(row);
        }

        if let Some(sid) = self.space_menu.clone() {
            if let Some(sp) = self.session.space(&sid).cloned() {
                let shared_txt = if sp.shares_sign_ins { "Sign-ins shared" } else { "Own sign-in profile" };
                let sid2 = sid.clone();
                let body = div()
                    .flex_shrink_0()
                    .mx(px(10.0))
                    .my(px(4.0))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.raised))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(label(format!("{} · {}", sp.name, shared_txt), 11.5, rgb(theme.ink_dim).into()))
                    .child(self.menu_row("space-rename", "Rename", theme, cx, {
                        let sid2 = sid2.clone();
                        move |this, _w, cx| {
                            this.editing_space = Some(sid2.clone());
                            this.adding_space = false;
                            this.space_menu = None;
                            let name = this.session.space(&sid2).map(|s| s.name.clone()).unwrap_or_default();
                            this.set_field_text(&FieldId::SpaceName, &name, true);
                            cx.notify();
                        }
                    }))
                    .child(self.menu_row(
                        "space-share",
                        if sp.shares_sign_ins { "Use own sign-in profile" } else { "Share sign-ins" },
                        theme,
                        cx,
                        {
                            let sid2 = sid.clone();
                            move |this, _w, cx| {
                                if let Some(s) = this.session.spaces.iter_mut().find(|s| s.id == sid2) {
                                    s.shares_sign_ins = !s.shares_sign_ins;
                                }
                                this.space_menu = None;
                                this.save_session();
                                this.toast("Space updated", "");
                                cx.notify();
                            }
                        },
                    ));
                col = col.child(body);
            }
        }

        if narrow {
            col = col.child(self.sidebar_bottom(theme, cx, true));
            return col.into_any_element();
        }

        let pins: Vec<oriel_model::Pin> = self.session.pins_for_space(&active_space).into_iter().cloned().collect();
        let global_pins: Vec<oriel_model::Pin> = self.session.pins.iter().filter(|p| p.space_id.is_none()).cloned().collect();
        let square_pins: Vec<_> = pins.iter().chain(global_pins.iter()).filter(|p| !p.listed).collect();
        let listed_pins: Vec<_> = pins.iter().chain(global_pins.iter()).filter(|p| p.listed).collect();
        if !square_pins.is_empty() || !listed_pins.is_empty() {
            let mut pin_box = div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(4.0));
            if !square_pins.is_empty() {
                let mut row = div().flex().flex_row().flex_wrap().gap(px(6.0));
                for pin in &square_pins {
                    row = row.child(self.pin_tile(pin, theme, cx));
                }
                pin_box = pin_box.child(row);
            }
            for pin in &listed_pins {
                pin_box = pin_box.child(self.pin_row(pin, theme, cx));
            }
            col = col.child(pin_box);
        }

        let tab_ids: Vec<String> = self.session.space_tabs(&active_space).iter().map(|t| t.id.clone()).collect();
        let mut tab_list = div()
            .id(format!("tabs-{active_space}"))
            .flex_1()
            .overflow_y_scroll()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(8.0))
            .pt(px(6.0))
            .pb(px(56.0));
        for tid in &tab_ids {
            if let Some(tab) = self.session.tab(tid).cloned() {
                tab_list = tab_list.child(self.tab_row(&tab, theme, cx));
            }
        }
        col = col.child(tab_list);
        col = col.child(self.sidebar_bottom(theme, cx, false));
        col.into_any_element()
    }

    fn pin_tile(&mut self, pin: &oriel_model::Pin, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let home = pin.home.clone();
        let pid = pin.id.clone();
        let letter = pin_letter(pin);
        div()
            .id(format!("pin-{pid}"))
            .flex_shrink_0()
            .w(px(36.0))
            .h(px(36.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.0))
            .bg(rgb(theme.raised))
            .border_1()
            .border_color(rgb(theme.line))
            .text_size(px(15.0))
            .text_color(rgb(theme.ink))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(theme.hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if e.modifiers.shift {
                    this.new_tab(Some(home.clone()), false, window, cx);
                } else {
                    this.open_pin_home(&home, window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener({
                let pid = pid.clone();
                move |this, _e, _w, cx| {
                    cx.stop_propagation();
                    this.session.pins.retain(|p| p.id != pid);
                    this.save_session();
                    this.toast("Unpinned", "");
                    cx.notify();
                }
            }))
            .child(letter.to_string())
            .into_any_element()
    }

    fn pin_row(&mut self, pin: &oriel_model::Pin, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let home = pin.home.clone();
        let pid = pin.id.clone();
        div()
            .id(format!("pinrow-{pid}"))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(theme.hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                cx.stop_propagation();
                this.open_pin_home(&home, window, cx);
            }))
            .child(letter_tile(pin_letter(pin), 18.0, theme.hover, rgb(theme.ink_dim).into()))
            .child(div().flex_1().overflow_hidden().child(label(pin.title.clone(), 12.5, rgb(theme.ink).into())))
            .into_any_element()
    }

    pub fn open_pin_home(&mut self, home: &str, window: &mut Window, cx: &mut Context<Self>) {
        let empty_active = self
            .active_tab_id()
            .and_then(|id| self.session.tab(&id).cloned())
            .map(|t| t.empty)
            .unwrap_or(false);
        if empty_active {
            if let Some(id) = self.active_tab_id() {
                self.navigate_tab(&id, home, cx);
            }
        } else {
            self.new_tab(Some(home.to_string()), false, window, cx);
        }
    }

    fn tab_row(&mut self, tab: &oriel_model::Tab, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let tab_id = tab.id.clone();
        let is_active = self.active_tab_id().as_deref() == Some(tab.id.as_str());
        let title = tab_title(self, &tab.id);
        let hover = theme.hover;
        let title_col = if tab.asleep {
            theme.ink_faint
        } else if is_active {
            theme.ink
        } else {
            theme.ink_dim
        };
        let mut row = div()
            .id(format!("tabrow-{tab_id}"))
            .flex_shrink_0()
            .h(px(34.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .when(is_active, |d| d.bg(rgb(theme.raised)).border_1().border_color(rgb(theme.line_strong)))
            .hover(move |s| s.bg(rgb(hover)))
            .on_mouse_down(MouseButton::Left, cx.listener({
                let tab_id = tab_id.clone();
                move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if e.modifiers.control && e.click_count == 1 {
                        // Ctrl+click: close (matches Ctrl+W semantics).
                        this.close_tab(&tab_id, window, cx);
                    } else if e.click_count == 2 {
                        this.tab_context(tab_id.clone(), cx);
                    } else {
                        this.activate_tab(&tab_id, window, cx);
                    }
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener({
                let tab_id = tab_id.clone();
                move |this, _e, _w, cx| {
                    cx.stop_propagation();
                    this.tab_context(tab_id.clone(), cx);
                }
            }))
            .child(favicon_el(self, &tab.id, 16.0, theme))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_size(px(12.5))
                    .text_color(rgb(title_col))
                    .child(title),
            );
        if tab.private {
            row = row.child(icons::icon(icons::USER_OFF, 13.0, rgb(theme.ink_dim).into()));
        }
        if tab.asleep {
            row = row.child(icons::icon(icons::MOON, 12.0, rgb(theme.ink_faint).into()));
        }
        let close_id = tab_id.clone();
        row = row.child(
            div()
                .id(format!("tabclose-{close_id}"))
                .flex_shrink_0()
                .w(px(20.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(theme.pressed)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                    cx.stop_propagation();
                    this.close_tab(&close_id, window, cx);
                }))
                .child(icons::icon(icons::CLOSE, 12.0, rgb(theme.ink_dim).into())),
        );
        row.into_any_element()
    }

    fn sidebar_bottom(&mut self, theme: &Theme, cx: &mut Context<Self>, narrow: bool) -> AnyElement {
        let mut row = div()
            .absolute()
            .bottom(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .px(px(10.0))
            .py(px(9.0))
            .bg(rgb(theme.surface))
            .border_t_1()
            .border_color(rgb(theme.line));
        if narrow {
            row = row.flex_col();
        }
        row = row
            .child(self.side_tool("side-bookmarks", icons::BOOKMARK, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::Bookmarks;
                cx.notify();
            }))
            .child(self.side_tool("side-history", icons::CLOCK, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::History;
                cx.notify();
            }))
            .child(self.side_tool("side-downloads", icons::DOWNLOAD, theme, cx, {
                let active = this_active_downloads(self);
                let _ = active;
                |this, _w, cx| {
                    this.overlay = Overlay::Downloads;
                    cx.notify();
                }
            }))
            .child(self.side_tool("side-scripts", icons::FILECODE, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::Scripts;
                cx.notify();
            }))
            .child(self.side_tool("side-studio", icons::ACTIVITY, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::Studio;
                cx.notify();
            }))
            .child(div().flex_1())
            .child(self.side_tool("side-private", icons::USER_OFF, theme, cx, |this, w, cx| {
                this.new_tab(None, true, w, cx);
            }))
            .child(self.side_tool("side-settings", icons::SETTINGS, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::Settings;
                cx.notify();
            }));
        row.into_any_element()
    }

    fn side_tool(
        &mut self,
        id: &str,
        data: &'static [u8],
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let hover = theme.hover;
        div()
            .id(id.to_string())
            .flex_shrink_0()
            .w(px(32.0))
            .h(px(32.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(icons::icon(data, 17.0, rgb(theme.ink_dim).into()))
            .into_any_element()
    }

    pub fn tab_context(&mut self, tab_id: String, cx: &mut Context<Self>) {
        let pinned = self.session.tab(&tab_id).map(|t| t.pin_id.is_some()).unwrap_or(false);
        if pinned {
            let pin_id = self.session.tab(&tab_id).and_then(|t| t.pin_id.clone());
            if let Some(pid) = pin_id {
                self.session.pins.retain(|p| p.id != pid);
                if let Some(t) = self.session.tab_mut(&tab_id) {
                    t.pin_id = None;
                }
                self.save_session();
                self.toast("Unpinned", "");
            }
        } else if let Some(t) = self.session.tab(&tab_id).cloned() {
            let pin = oriel_model::Pin {
                id: oriel_model::new_id("pin"),
                title: if t.title.is_empty() { t.url.clone() } else { t.title.clone() },
                home: t.url.clone(),
                favicon: t.favicon.clone(),
                space_id: Some(t.space_id.clone()),
                listed: false,
            };
            self.session.pins.push(pin.clone());
            if let Some(tt) = self.session.tab_mut(&tab_id) {
                tt.pin_id = Some(pin.id);
            }
            self.save_session();
            self.toast("Pinned", "");
        }
        cx.notify();
    }

    pub fn menu_row(
        &mut self,
        id: &str,
        text: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let hover = theme.hover;
        div()
            .id(id.to_string())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(label(text.to_string(), 12.5, rgb(theme.ink).into()))
            .into_any_element()
    }
}

fn this_active_downloads(root: &ChromaRoot) -> bool {
    root.downloads.iter().any(|d| d.state == "InProgress")
}

// ------------------------------------------------------------------- top

impl ChromaRoot {
    pub fn render_top_strip(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let active_space = self.session.active_space.clone();
        let mut strip = div()
            .flex_shrink_0()
            .h(px(48.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .bg(rgb(theme.surface))
            .border_b_1()
            .border_color(rgb(theme.line));
        for sp in self.session.spaces.clone().iter() {
            let colour = theme.space_colour(sp.colour);
            let is_active = sp.id == active_space;
            let sid = sp.id.clone();
            strip = strip.child(
                div()
                    .id(format!("topspace-{sid}"))
                    .flex_shrink_0()
                    .w(px(11.0))
                    .h(px(11.0))
                    .rounded(px(6.0))
                    .mx(px(3.0))
                    .cursor_pointer()
                    .bg(rgb(colour))
                    .when(is_active, |d| d.border_2().border_color(rgb(theme.ink)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                        cx.stop_propagation();
                        this.switch_space(&sid, window, cx);
                    })),
            );
        }
        let tabs = self.session.space_tabs(&active_space);
        let active_tab = self.active_tab_id();
        for tab in &tabs {
            let tab_id = tab.id.clone();
            let is_active = active_tab.as_deref() == Some(tab.id.as_str());
            let hover = theme.hover;
            strip = strip.child(
                div()
                    .id(format!("toptab-{tab_id}"))
                    .flex_shrink_0()
                    .w(px(184.0))
                    .h(px(34.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .rounded(px(10.0))
                    .cursor_pointer()
                    .when(is_active, |d| d.bg(rgb(theme.raised)).border_1().border_color(rgb(theme.line_strong)))
                    .hover(move |s| s.bg(rgb(hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener({
                        let tab_id = tab_id.clone();
                        move |this, _e, window, cx| {
                            cx.stop_propagation();
                            this.activate_tab(&tab_id, window, cx);
                        }
                    }))
                    .child(favicon_el(self, &tab.id, 15.0, theme))
                    .child(div().flex_1().overflow_hidden().text_size(px(12.5)).text_color(rgb(theme.ink)).child(tab_title(self, &tab.id)))
                    .child(
                        div()
                            .id(format!("toptabclose-{tab_id}"))
                            .flex_shrink_0()
                            .w(px(19.0))
                            .h(px(19.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(theme.pressed)))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(&tab_id, window, cx);
                            }))
                            .child(icons::icon(icons::CLOSE, 11.0, rgb(theme.ink_dim).into())),
                    ),
            );
        }
        strip = strip.child(
            div()
                .id("top-newtab")
                .flex_shrink_0()
                .w(px(30.0))
                .h(px(30.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.0))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(theme.hover)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                    cx.stop_propagation();
                    this.new_tab(None, false, window, cx);
                }))
                .child(icons::icon(icons::PLUS, 16.0, rgb(theme.ink_dim).into())),
        );
        strip.into_any_element()
    }
}

// ---------------------------------------------------------------- toolbar

impl ChromaRoot {
    pub fn render_toolbar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let active = self.active_tab_id();
        let (can_back, can_fwd, loading, secure) = match &active {
            Some(id) => self
                .tab_ui
                .get(id)
                .map(|u| (u.can_back, u.can_fwd, u.loading, u.secure))
                .unwrap_or((false, false, false, false)),
            None => (false, false, false, false),
        };
        let ink = rgb(theme.ink).into();
        let mut bar = div()
            .flex_shrink_0()
            .h(px(52.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .px(px(10.0))
            .bg(rgb(theme.surface))
            .border_b_1()
            .border_color(rgb(theme.line));

        bar = bar.child(icon_btn("nav-back", icons::BACK, 19.0, ink, can_back, theme, cx, |this, _w, cx| {
            this.active_view_cmd(cx, |v, _| {
                let _ = v.go_back();
            });
        }));
        bar = bar.child(icon_btn("nav-fwd", icons::FORWARD, 19.0, ink, can_fwd, theme, cx, |this, _w, cx| {
            this.active_view_cmd(cx, |v, _| {
                let _ = v.go_forward();
            });
        }));
        if loading {
            bar = bar.child(icon_btn("nav-stop", icons::STOP, 15.0, rgb(theme.danger).into(), true, theme, cx, |this, _w, cx| {
                this.active_view_cmd(cx, |v, _| {
                    let _ = v.stop_loading();
                });
            }));
        } else {
            bar = bar.child(icon_btn("nav-reload", icons::RELOAD, 17.0, ink, true, theme, cx, |this, _w, cx| {
                this.active_view_cmd(cx, |v, _| {
                    let _ = v.reload();
                });
            }));
        }
        bar = bar.child(icon_btn("nav-home", icons::HOME, 18.0, ink, true, theme, cx, |this, _w, cx| {
            if let Some(id) = this.active_tab_id() {
                this.navigate_tab(&id, "chroma://home", cx);
            }
        }));

        if let Some(tab_id) = active.clone() {
            let fid = FieldId::Address(tab_id.clone());
            let focused = self.active_field.as_ref() == Some(&fid);
            let bookmarked = self.session.tab(&tab_id).map(|t| self.bookmarks.is_bookmarked(&t.url)).unwrap_or(false);
            let pill_bg = if focused {
                theme.raised
            } else if theme.dark {
                theme.ground
            } else {
                theme.raised
            };
            let mut addr_wrap = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(36.0))
                .px(px(11.0))
                .rounded(px(10.0))
                .bg(rgb(pill_bg))
                .border_2()
                .border_color(rgb(if focused { theme.accent } else { theme.line }));
            addr_wrap = addr_wrap.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener({
                        let tab_id = tab_id.clone();
                        move |this, _e, _w, cx| {
                            cx.stop_propagation();
                            if let Some(ui) = this.tab_ui.get(&tab_id) {
                                let url = ui.url.clone();
                                this.toast("Connection", &url);
                            }
                            cx.notify();
                        }
                    }))
                    .child(icons::icon(
                        if secure { icons::LOCK } else { icons::GLOBE },
                        15.0,
                        if secure { rgb(theme.ok).into() } else { rgb(theme.ink_faint).into() },
                    )),
            );
            addr_wrap = addr_wrap.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .child(self.field_el_styled(fid.clone(), "", theme, None, true, 13.5, 2.0, 6.0, true, cx))
                    .when(focused && (!self.suggestions.is_empty() || !self.remote_suggestions.is_empty()), |d| {
                        d.child(self.render_suggestions(theme, cx))
                    }),
            );
            bar = bar.child(addr_wrap);

            bar = bar.child(icon_btn(
                "nav-bookmark",
                if bookmarked { icons::STAR_FILL } else { icons::STAR },
                18.0,
                if bookmarked { rgb(theme.accent).into() } else { ink },
                true,
                theme,
                cx,
                move |this, _w, cx| {
                    let _ = this.handle_shortcut(crate::app::ShortcutKind::BookmarkToggle, _w, cx);
                },
            ));
            bar = bar.child(icon_btn("nav-shield", icons::SHIELD, 18.0, ink, true, theme, cx, |this, _w, cx| {
                this.overlay = Overlay::Studio;
                cx.notify();
            }));
            let reader_on = self.tab_ui.get(&tab_id).map(|u| u.reader_open).unwrap_or(false);
            bar = bar.child(icon_btn(
                "nav-reader",
                icons::BOOK,
                18.0,
                if reader_on { rgb(theme.accent).into() } else { ink },
                true,
                theme,
                cx,
                move |this, w, cx| {
                    this.toggle_reader(w, cx);
                },
            ));
            let dt_open = self.tab_ui.get(&tab_id).map(|u| u.devtools_open).unwrap_or(false);
            bar = bar.child(icon_btn(
                "nav-devtools",
                icons::CODE,
                18.0,
                if dt_open { rgb(theme.accent).into() } else { ink },
                true,
                theme,
                cx,
                move |this, _w, cx| {
                    this.toggle_devtools(cx);
                },
            ));
        }

        if self.prefs.layout == TabLayout::Side {
            bar = bar.child(icon_btn("nav-newtab", icons::PLUS, 18.0, ink, true, theme, cx, |this, w, cx| {
                this.new_tab(None, false, w, cx);
            }));
            bar = bar.child(icon_btn("nav-switcher", icons::TABS, 18.0, ink, true, theme, cx, |this, _w, cx| {
                this.switcher_open = true;
                this.switcher_idx = 0;
                cx.notify();
            }));
        }

        let mut menu_wrap = div().relative().flex_shrink_0();
        menu_wrap = menu_wrap.child(icon_btn("nav-menu", icons::KEBAB, 18.0, ink, true, theme, cx, |this, _w, cx| {
            this.menu_open = !this.menu_open;
            cx.notify();
        }));
        if self.menu_open {
            menu_wrap = menu_wrap.child(self.render_app_menu(theme, cx));
        }
        bar = bar.child(menu_wrap);
        bar.into_any_element()
    }

    fn render_suggestions(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .absolute()
            .top(px(38.0))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .p(px(6.0))
            .rounded(px(12.0))
            .bg(rgb(theme.raised))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg();
        let local = self.suggestions.clone();
        let remote = self.remote_suggestions.clone();
        let sel = self.sugg_sel;
        let mut idx = 0usize;
        for s in local.iter().chain(remote.iter()) {
            let is_sel = idx == sel;
            let icon_data = match s.kind {
                SuggestionKind::Tab => icons::TABS,
                SuggestionKind::Bookmark => icons::BOOKMARK,
                SuggestionKind::History => icons::CLOCK,
                SuggestionKind::Search => icons::SEARCH,
                SuggestionKind::Url => icons::GLOBE,
            };
            let url = s.url.clone();
            let switch_to = s.tab_id.clone();
            let row = div()
                .id(format!("sugg-{idx}"))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .when(is_sel, |d| d.bg(rgb(theme.hover)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, window, cx| {
                    cx.stop_propagation();
                    if let Some(other) = &switch_to {
                        this.activate_tab(other, window, cx);
                    } else {
                        this.navigate_active(&url, cx);
                        this.focus_browser(window, cx);
                    }
                    this.suggestions.clear();
                    this.remote_suggestions.clear();
                    this.sugg_for = None;
                    cx.notify();
                }))
                .child(icons::icon(icon_data, 15.0, rgb(theme.ink_dim).into()))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(label(s.title.clone(), 13.0, rgb(theme.ink).into()))
                        .when(!s.detail.is_empty(), |d| d.child(label(s.detail.clone(), 11.5, rgb(theme.ink_faint).into()))),
                );
            card = card.child(row);
            idx += 1;
        }
        card.into_any_element()
    }

    fn render_app_menu(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .absolute()
            .top(px(40.0))
            .right_0()
            .w(px(256.0))
            .flex()
            .flex_col()
            .p(px(8.0))
            .rounded(px(12.0))
            .bg(rgb(theme.raised))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg();
        card = card
            .child(self.menu_row("m-new", "New tab", theme, cx, |this, w, cx| {
                this.menu_open = false;
                this.new_tab(None, false, w, cx);
            }))
            .child(self.menu_row("m-private", "Private tab", theme, cx, |this, w, cx| {
                this.menu_open = false;
                this.new_tab(None, true, w, cx);
            }))
            .child(self.menu_row("m-reopen", "Reopen closed tab", theme, cx, |this, w, cx| {
                this.menu_open = false;
                if let Some(c) = this.session.reopen_closed() {
                    this.new_tab(Some(c.url), false, w, cx);
                }
            }))
            .child(self.menu_row("m-find", "Find", theme, cx, |this, w, cx| {
                this.menu_open = false;
                let _ = this.handle_shortcut(crate::app::ShortcutKind::Find, w, cx);
            }))
            .child(self.menu_row("m-bookmarks", "Bookmarks", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::Bookmarks;
                cx.notify();
            }))
            .child(self.menu_row("m-history", "History", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::History;
                cx.notify();
            }))
            .child(self.menu_row("m-downloads", "Downloads", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::Downloads;
                cx.notify();
            }))
            .child(self.menu_row("m-scripts", "Userscripts", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::Scripts;
                cx.notify();
            }))
            .child(self.menu_row("m-studio", "Network Studio", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::Studio;
                cx.notify();
            }))
            .child(self.menu_row("m-devtools", "Developer console", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.toggle_devtools(cx);
            }))
            .child(self.menu_row("m-zoom", "Zoom in", theme, cx, |this, w, cx| {
                this.menu_open = false;
                this.step_zoom(1, w, cx);
            }))
            .child(self.menu_row("m-fullscreen", "Fullscreen", theme, cx, |this, w, cx| {
                this.menu_open = false;
                w.toggle_fullscreen();
                cx.notify();
            }))
            .child(self.menu_row("m-settings", "Settings", theme, cx, |this, _w, cx| {
                this.menu_open = false;
                this.overlay = Overlay::Settings;
                cx.notify();
            }));
        if !self.gm_menus.is_empty() {
            card = card.child(div().h(px(1.0)).my(px(6.0)).bg(rgb(theme.line)));
            card = card.child(div().px(px(10.0)).pb(px(2.0)).child(label("Userscripts", 11.0, rgb(theme.ink_faint).into())));
            for m in self.gm_menus.clone() {
                let reg = m.reg;
                card = card.child(self.menu_row(&format!("gm-menu-{reg}"), &m.name, theme, cx, move |this, _w, cx| {
                    this.menu_open = false;
                    this.enqueue(crate::host::HostAction::GmMenuInvoke { reg });
                    cx.notify();
                }));
            }
        }
        card.into_any_element()
    }

    pub fn render_bookmarks_bar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = div()
            .flex_shrink_0()
            .h(px(32.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .px(px(10.0))
            .bg(rgb(theme.ground))
            .border_b_1()
            .border_color(rgb(theme.line))
            .overflow_hidden();
        let tops: Vec<_> = self.bookmarks.items.iter().filter(|b| b.folder.is_empty()).take(14).cloned().collect();
        for b in tops {
            let url = b.url.clone();
            let bid = b.id.clone();
            bar = bar.child(
                div()
                    .id(format!("bmbar-{bid}"))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if e.modifiers.control || e.click_count == 2 {
                            this.new_tab(Some(url.clone()), false, window, cx);
                        } else {
                            this.navigate_active(&url, cx);
                            this.focus_browser(window, cx);
                        }
                    }))
                    .child(letter_tile(
                        b.title.chars().next().unwrap_or('•').to_ascii_uppercase(),
                        16.0,
                        theme.hover,
                        rgb(theme.ink_dim).into(),
                    ))
                    .child(label(b.title.clone(), 12.0, rgb(theme.ink).into())),
            );
        }
        bar.into_any_element()
    }

    pub fn render_find_bar(&mut self, tab_id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let status = self.tab_ui.get(tab_id).map(|u| u.find_status.clone()).unwrap_or_default();
        let tid = tab_id.to_string();
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .py(px(8.0))
            .bg(rgb(theme.raised))
            .border_t_1()
            .border_color(rgb(theme.line))
            .child(div().w(px(240.0)).child(self.field_el(FieldId::Find(tab_id.to_string()), "", theme, Some(30.0), false, 12.5, cx)))
            .child(label(status, 12.0, rgb(theme.ink_dim).into()))
            .child(icon_btn("find-prev", icons::CHEV_UP, 16.0, rgb(theme.ink).into(), true, theme, cx, {
                let tid = tid.clone();
                move |this, _w, cx| this.find_step(&tid, true, cx)
            }))
            .child(icon_btn("find-next", icons::CHEV_DOWN, 16.0, rgb(theme.ink).into(), true, theme, cx, {
                let tid = tid.clone();
                move |this, _w, cx| this.find_step(&tid, false, cx)
            }))
            .child(icon_btn("find-close", icons::CLOSE, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, {
                let tid = tid.clone();
                move |this, w, cx| {
                    if let Some(ui) = this.tab_ui.get_mut(&tid) {
                        ui.find_open = false;
                    }
                    this.focus_browser(w, cx);
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}
