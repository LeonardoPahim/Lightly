//! Tray icon next to the clock, and the window hooks that turn Close (and on Windows Minimize) into
//! "destroy the window".
//!
//! The window is destroyed (not just hidden) when it goes to the tray, so its GPU resources are freed;
//! the tray click opens a new one. GPUI has no tray API, so the tray is the `tray-icon` crate
//! (Win32 notification area on Windows, StatusNotifierItem over D-Bus on Linux).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use async_channel::Sender;
use gpui::{App, Window};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::Msg;

static QUITTING: AtomicBool = AtomicBool::new(false);
static TX: OnceLock<Sender<Msg>> = OnceLock::new();

pub fn begin_quit() {
    QUITTING.store(true, Ordering::Release);
}

pub fn send(msg: Msg) {
    if let Some(tx) = TX.get() {
        let _ = tx.try_send(msg);
    }
}

pub fn init(tx: Sender<Msg>) {
    let _ = TX.set(tx);
}

// ---------------------------------------------------------------- window hooks

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicIsize, Ordering};

    use super::{QUITTING, send};
    use crate::Msg;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        fn CallWindowProcW(prev: isize, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const std::ffi::c_void, size: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessWorkingSetSize(process: isize, min: usize, max: usize) -> i32;
    }

    const GWLP_WNDPROC: i32 = -4;
    const WM_CLOSE: u32 = 0x0010;
    const WM_SYSCOMMAND: u32 = 0x0112;
    const SC_MINIMIZE: usize = 0xF020;

    static PREV_PROC: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        let to_tray = !QUITTING.load(Ordering::Acquire) && (msg == WM_CLOSE || (msg == WM_SYSCOMMAND && (wparam & 0xFFF0) == SC_MINIMIZE));
        if to_tray {
            send(Msg::CloseWindow);
            return 0;
        }
        // SAFETY: PREV_PROC is the procedure GPUI installed, stored before ours could be called.
        unsafe { CallWindowProcW(PREV_PROC.load(Ordering::Acquire), hwnd, msg, wparam, lparam) }
    }

    /// Wraps a new window's procedure so Minimize and Close go to the tray instead.
    pub fn hook(hwnd: isize) {
        // SAFETY: standard subclassing; the previous procedure is saved before ours can be called.
        unsafe {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as usize as isize);
            PREV_PROC.store(prev, Ordering::Release);
        }
    }

    /// Matches the title bar to the window: dark-mode flag, caption and text colors (Windows 11).
    pub fn style(hwnd: isize, dark: bool, back: u32, text: u32) {
        let bgr = |c: u32| ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
        let (d, cap, txt) = (dark as i32, bgr(back), bgr(text));
        // SAFETY: each value is a 4-byte integer, as the attributes require.
        unsafe {
            DwmSetWindowAttribute(hwnd, 20, (&d as *const i32).cast(), 4);
            DwmSetWindowAttribute(hwnd, 35, (&cap as *const u32).cast(), 4);
            DwmSetWindowAttribute(hwnd, 36, (&txt as *const u32).cast(), 4);
        }
    }

    pub fn trim_memory() {
        // SAFETY: (-1, -1) is the documented "empty the working set" request for the current process.
        unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
    }
}

/// Makes Close (and on Windows Minimize) of a new window go to the tray, and styles its title bar.
pub fn attach_window(window: &mut Window, cx: &mut App, theme: &crate::theme::Theme) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let _ = &cx;
        if let Ok(h) = window.window_handle() {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                win::hook(w.hwnd.get());
                win::style(w.hwnd.get(), theme.dark, theme.back, theme.text);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = theme;
        window.on_window_should_close(cx, |_, _| {
            if QUITTING.load(Ordering::Acquire) {
                return true;
            }
            send(Msg::CloseWindow);
            false
        });
    }
}

/// Gives back memory the process isn't using right now.
pub fn trim_memory() {
    #[cfg(windows)]
    win::trim_memory();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc call with no preconditions.
        unsafe { malloc_trim(0) };
    }
}

// ---------------------------------------------------------------- the tray icon

/// Creates the tray icon. Must run on the thread that pumps messages (GPUI's main thread).
/// The returned value has to stay alive for the icon to stay in the tray.
pub fn create() -> Option<TrayIcon> {
    let menu = Menu::new();
    let show = MenuItem::new("Show Nitwise", true, None);
    let refresh = MenuItem::new("Refresh monitors", true, None);
    let brighter = MenuItem::new("Brightness +5%  (Ctrl+Alt+Up)", true, None);
    let dimmer = MenuItem::new("Brightness -5%  (Ctrl+Alt+Down)", true, None);
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[&show, &PredefinedMenuItem::separator(), &brighter, &dimmer, &PredefinedMenuItem::separator(), &refresh, &quit]).ok()?;
    let (show_id, refresh_id, quit_id) = (show.id().clone(), refresh.id().clone(), quit.id().clone());
    let (up_id, down_id) = (brighter.id().clone(), dimmer.id().clone());

    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        if e.id == up_id {
            crate::quick::adjust(5);
        } else if e.id == down_id {
            crate::quick::adjust(-5);
        } else if e.id == show_id {
            send(Msg::Show);
        } else if e.id == refresh_id {
            crate::ddc::forget_caps();
            send(Msg::Refresh);
        } else if e.id == quit_id {
            send(Msg::Quit);
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        // Left click (on release) or double click opens the window; right click opens the menu by itself.
        match e {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => send(Msg::Show),
            _ => {}
        }
    }));

    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Nitwise")
        .with_icon(load_icon()?)
        .build()
        .ok()
}

fn load_icon() -> Option<Icon> {
    let dir = ico::IconDir::read(std::io::Cursor::new(include_bytes!("../assets/nitwise.ico").as_slice())).ok()?;
    // Prefer the 32px image (crisp at 100-150% scaling); otherwise the first one.
    let entry = dir.entries().iter().find(|e| e.width() == 32).or_else(|| dir.entries().first())?;
    let img = entry.decode().ok()?;
    Icon::from_rgba(img.rgba_data().to_vec(), img.width(), img.height()).ok()
}
