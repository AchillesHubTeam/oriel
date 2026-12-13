//! Chroma: Chromium page engine (CEF) with GPUI-drawn browser chrome.
//!
//! The GPUI application owns every pixel of UI. The CEF runtime runs
//! on its own threads; `driver` bridges capability requests, userscript
//! calls and downloads between the two.

#![windows_subsystem = "windows"]

mod app;
mod assets;
mod callbacks;
mod chrome;
mod dialogs;
mod driver;
mod downloads;
mod fluent;
mod host;
mod icons;
mod panels;
mod render;
mod text_input;
mod textbuf;
mod theme;
mod tray;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use cef_rs_gpui::dispatcher;
use cef_rs_gpui::ports::UiDispatcher as _;
use gpui::AppContext as _;
use gpui::{AsyncApp, Bounds, WindowBounds, WindowOptions, px, size};

use app::ChromaRoot;
use host::{GmInbound, HostAction, Shared};

fn main() -> std::process::ExitCode {
    let result: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));
    let final_result = result.clone();

    gpui_platform::application().run(move |cx| {
        let (sender, receiver) = dispatcher::channel();
        let wake = Arc::new(sender);
        let shared = Arc::new(Shared::new(wake.clone()));
        let actions: Rc<RefCell<VecDeque<HostAction>>> = Rc::new(RefCell::new(VecDeque::new()));
        let gm_inbox: Rc<RefCell<VecDeque<GmInbound>>> = Rc::new(RefCell::new(VecDeque::new()));
        let close = Rc::new(Cell::new(false));
        let allow_close = Rc::new(Cell::new(false));

        // Tray thread (icon next to the executable when packaged).
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default();
        let ico = exe_dir.join("chroma.ico");
        let tray_rx = tray::spawn_tray(if ico.exists() { Some(ico) } else { None });

        let requested = close.clone();
        let can_close = allow_close.clone();
        let wake_close = wake.clone();
        let wake_root = wake.clone();
        let (shared_root, actions_root, gm_root) = (shared.clone(), actions.clone(), gm_inbox.clone());

        let root = match cx.open_window(
            WindowOptions {
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(820.0)),
                    cx,
                ))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Chroma".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                window.on_window_should_close(cx, move |_, _| {
                    if can_close.get() {
                        return true;
                    }
                    requested.set(true);
                    let _ = wake_close.wake();
                    false
                });
                cx.new(|cx| ChromaRoot::new(shared_root, actions_root, gm_root, wake_root, window, cx))
            },
        ) {
            Ok(root) => root,
            Err(e) => {
                eprintln!("chroma window: {e}");
                *final_result.borrow_mut() = Some(1);
                cx.quit();
                return;
            }
        };

        let allow2 = allow_close.clone();
        let result2 = final_result.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let code = driver::drive(cx, root, close, allow2.clone(), wake, receiver, shared, tray_rx).await;
            *result2.borrow_mut() = Some(code);
            allow2.set(true);
            cx.update(|app: &mut gpui::App| app.quit());
        })
        .detach();
    });

    std::process::ExitCode::from(result.take().unwrap_or(1) as u8)
}
