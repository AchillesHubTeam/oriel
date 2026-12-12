//! System tray icon on a dedicated thread with its own hidden window.
//!
//! The driver owns the receiving end: `Show` unhides the main window,
//! `Downloads` unhides and opens the download manager, `Quit` exits.
//! The browser keeps running in the background while hidden (media
//! playback and downloads continue).

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc;

const WM_USER: u32 = 0x0400;
const WM_TRAYICON: u32 = WM_USER + 2;
const WM_DESTROY: u32 = 0x0002;
const WM_COMMAND: u32 = 0x0111;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;

const ID_OPEN: usize = 1001;
const ID_DOWNLOADS: usize = 1002;
const ID_QUIT: usize = 1003;
const TRAY_UID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    Downloads,
    Quit,
}

/// Spawn the tray thread and return the command receiver.
pub fn spawn_tray(icon_path: Option<PathBuf>) -> mpsc::Receiver<TrayCommand> {
    let (tx, rx) = mpsc::channel::<TrayCommand>();
    std::thread::Builder::new()
        .name("chroma-tray".to_string())
        .spawn(move || {
            let _ = run(tx, icon_path.as_deref());
        })
        .ok();
    rx
}

#[allow(clippy::too_many_arguments)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run(tx: mpsc::Sender<TrayCommand>, icon_path: Option<&std::path::Path>) -> windows::core::Result<()> {
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_DESTROY => {
                    remove_tray_icon(hwnd);
                    if let Some(ptr) = take_sender(hwnd) {
                        drop(Box::from_raw(ptr));
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                WM_TRAYICON => {
                    let mouse = lparam.0 as u32;
                    if mouse == WM_LBUTTONDBLCLK {
                        send_cmd(hwnd, TrayCommand::Show);
                    } else if mouse == WM_RBUTTONUP {
                        show_menu(hwnd);
                    }
                    LRESULT(0)
                }
                WM_CONTEXTMENU => {
                    show_menu(hwnd);
                    LRESULT(0)
                }
                WM_COMMAND => {
                    let id = (wparam.0 & 0xFFFF) as usize;
                    let cmd = match id {
                        ID_OPEN => Some(TrayCommand::Show),
                        ID_DOWNLOADS => Some(TrayCommand::Downloads),
                        ID_QUIT => Some(TrayCommand::Quit),
                        _ => None,
                    };
                    if let Some(c) = cmd {
                        send_cmd(hwnd, c);
                    }
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    unsafe fn sender_ptr(hwnd: HWND) -> *mut mpsc::Sender<TrayCommand> {
        use windows::Win32::UI::WindowsAndMessaging::{GWLP_USERDATA, GetWindowLongPtrW};
        GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut mpsc::Sender<TrayCommand>
    }

    unsafe fn take_sender(hwnd: HWND) -> Option<*mut mpsc::Sender<TrayCommand>> {
        let p = sender_ptr(hwnd);
        if p.is_null() { None } else { Some(p) }
    }

    unsafe fn send_cmd(hwnd: HWND, cmd: TrayCommand) {
        let p = sender_ptr(hwnd);
        if !p.is_null() {
            let _ = (*p).send(cmd);
        }
    }

    unsafe fn remove_tray_icon(hwnd: HWND) {
        use windows::Win32::Foundation::HWND as HWNDT;
        use windows::Win32::UI::Shell::{NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = TRAY_UID;
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        let _: HWNDT = hwnd;
    }

    unsafe fn show_menu(hwnd: HWND) {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_STRING, TPM_RIGHTBUTTON,
            TrackPopupMenu,
        };
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, windows::core::PCWSTR(wide("Open Chroma").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, ID_DOWNLOADS, windows::core::PCWSTR(wide("Downloads").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, windows::core::PCWSTR(wide("Quit").as_ptr()));
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd, None);
        let _ = DestroyMenu(menu);
    }

    unsafe {
        let class_name = wide("ChromaTrayWindow");
        let instance = HINSTANCE(std::ptr::null_mut());
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: Default::default(),
            lpszMenuName: windows::core::PCWSTR::null(),
            lpszClassName: windows::core::PCWSTR(class_name.as_ptr()),
        };
        if RegisterClassW(&wc) == 0 {
            return Ok(());
        }
        let title = wide("Chroma");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            windows::core::PCWSTR(class_name.as_ptr()),
            windows::core::PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        );
        let hwnd = match hwnd {
            Ok(h) if !h.0.is_null() => h,
            _ => return Ok(()),
        };

        // Keep the command sender alive in window user data.
        let boxed = Box::new(tx);
        let raw = Box::into_raw(boxed) as *mut c_void;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

        // Icon: bundled chroma.ico if present, else a blank icon.
        let mut icon_handle: Option<windows::Win32::Foundation::HANDLE> = None;
        if let Some(path) = icon_path {
            let p = wide(&path.to_string_lossy());
            if let Ok(h) = LoadImageW(
                None,
                windows::core::PCWSTR(p.as_ptr()),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            ) {
                icon_handle = Some(h);
            }
        }

        use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NOTIFYICONDATAW, Shell_NotifyIconW};
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = TRAY_UID;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_TRAYICON;
        if let Some(h) = icon_handle {
            data.hIcon = std::mem::transmute(h);
        }
        let tip = wide("Chroma");
        for (i, c) in tip.iter().enumerate().take(127) {
            data.szTip[i] = *c;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &data);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}
