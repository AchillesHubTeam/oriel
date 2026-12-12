//! Modal dialogs, prompt bars, toasts, tab switcher.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, div, px, rgb,
};

use crate::app::{ChromaRoot, FieldId};
use crate::fluent::FluentWhen as _;
use crate::chrome::{favicon_el, icon_btn, label};
use crate::host::HostAction;
use crate::icons;
use crate::panels::dialog_btn;
use crate::theme::Theme;

impl ChromaRoot {
    pub fn render_auth_dialog(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(auth) = self.pending_auth.clone() else {
            return div().into_any_element();
        };
        let host_part = format!("{}:{}", auth.host, auth.port);
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w(px(340.0))
                    .p(px(16.0))
                    .rounded(px(12.0))
                    .bg(rgb(theme.raised))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_lg()
                    .child(label(host_part, 13.0, rgb(theme.ink).into()))
                    .child(self.field_el(FieldId::AuthUser, "", theme, Some(32.0), true, 13.0, cx))
                    .child(self.field_el(FieldId::AuthPass, "", theme, Some(32.0), true, 13.0, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(dialog_btn("auth-cancel", "Cancel", theme, cx, |this, _w, cx| {
                                this.pending_auth = None;
                                this.submit_auth(cx);
                            }))
                            .child(dialog_btn("auth-ok", "Sign in", theme, cx, |this, _w, cx| {
                                this.submit_auth(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    pub fn render_cert_dialog(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(req) = self.pending_cert.front().cloned() else {
            return div().into_any_element();
        };
        let id = req.id;
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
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
                    .child(label("Certificate error", 13.0, rgb(theme.danger).into()))
                    .child(label(req.request_url.clone(), 12.0, rgb(theme.ink_dim).into()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(dialog_btn("cert-cancel", "Cancel", theme, cx, move |this, _w, cx| {
                                this.pending_cert.pop_front();
                                this.enqueue(HostAction::ResolveCertificate {
                                    id,
                                    decision: cef_rs_gpui::host_capabilities::CertificateDecision::Cancel,
                                });
                                cx.notify();
                            }))
                            .child(dialog_btn("cert-ok", "Continue", theme, cx, move |this, _w, cx| {
                                this.pending_cert.pop_front();
                                this.enqueue(HostAction::ResolveCertificate {
                                    id,
                                    decision: cef_rs_gpui::host_capabilities::CertificateDecision::Accept {
                                        certificate_index: Some(0),
                                    },
                                });
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    pub fn render_perm_bar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(req) = self.pending_perm.front().cloned() else {
            return div().into_any_element();
        };
        let id = req.id;
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(8.0))
            .bg(rgb(theme.raised))
            .border_b_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .child(label(format!("{} requests permission", req.requesting_origin), 12.5, rgb(theme.ink).into())),
            )
            .child(dialog_btn("perm-deny", "Block", theme, cx, move |this, _w, cx| {
                this.pending_perm.pop_front();
                this.enqueue(HostAction::ResolvePermission {
                    id,
                    decision: cef_rs_gpui::host_capabilities::PermissionDecision::Deny,
                });
                cx.notify();
            }))
            .child(dialog_btn("perm-allow", "Allow", theme, cx, move |this, _w, cx| {
                this.pending_perm.pop_front();
                this.enqueue(HostAction::ResolvePermission {
                    id,
                    decision: cef_rs_gpui::host_capabilities::PermissionDecision::Allow { media_mask: 0 },
                });
                cx.notify();
            }))
            .into_any_element()
    }

    pub fn render_file_bar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.pending_file.is_empty() {
            return div().into_any_element();
        }
        let title = self.pending_file.front().map(|r| r.title.clone()).unwrap_or_default();
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(8.0))
            .bg(rgb(theme.raised))
            .border_t_1()
            .border_color(rgb(theme.line))
            .child(label(title, 12.5, rgb(theme.ink_dim).into()))
            .child(div().flex_1().child(self.field_el(FieldId::PathPrompt, "", theme, Some(30.0), true, 12.5, cx)))
            .child(dialog_btn("file-ok", "Open", theme, cx, |this, _w, cx| {
                this.submit_file_dialog(cx);
            }))
            .child(icon_btn("file-cancel", icons::CLOSE, 15.0, rgb(theme.ink_dim).into(), true, theme, cx, |this, _w, cx| {
                if let Some(req) = this.pending_file.front().cloned() {
                    this.pending_file.pop_front();
                    this.enqueue(HostAction::ResolveFileDialog {
                        id: req.id,
                        decision: cef_rs_gpui::host_capabilities::FileDialogDecision::Cancel,
                    });
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub fn render_toasts(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut stack = div()
            .absolute()
            .bottom(px(16.0))
            .right(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w(px(320.0));
        let toasts: Vec<_> = self.toasts.iter().cloned().collect();
        for (i, t) in toasts.iter().enumerate() {
            let mut card = div()
                .id(format!("toast-{i}"))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(rgb(theme.raised))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow_lg()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        if i < this.toasts.len() {
                            this.toasts.remove(i);
                        }
                        cx.notify();
                    }),
                )
                .child(label(t.title.clone(), 13.0, rgb(theme.ink).into()));
            if !t.body.is_empty() {
                card = card.child(label(t.body.clone(), 12.0, rgb(theme.ink_dim).into()));
            }
            stack = stack.child(card);
        }
        stack.into_any_element()
    }

    pub fn render_switcher(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if !self.switcher_open {
            return div().into_any_element();
        }
        let ids = self.session.mru_tab_ids();
        let sel = self.switcher_idx.min(ids.len().saturating_sub(1));
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(420.0))
            .p(px(8.0))
            .rounded(px(12.0))
            .bg(rgb(theme.raised))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg();
        for (i, id) in ids.iter().enumerate() {
            let is_sel = i == sel;
            let title = self
                .tab_ui
                .get(id)
                .map(|u| if u.title.is_empty() { u.url.clone() } else { u.title.clone() })
                .unwrap_or_default();
            let tid = id.clone();
            card = card.child(
                div()
                    .id(format!("switcher-{i}"))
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
                        this.switcher_open = false;
                        this.activate_tab(&tid, window, cx);
                    }))
                    .child(favicon_el(self, id, 18.0, theme))
                    .child(div().flex_1().overflow_hidden().child(label(title, 13.0, rgb(theme.ink).into()))),
            );
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(120.0))
            .child(card)
            .into_any_element()
    }
}
