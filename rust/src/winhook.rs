//! Window-process side: turns Minimize and Close into "close the window" (the process then exits and the
//! tray process keeps running), and styles the Windows title bar.

use std::sync::OnceLock;

use async_channel::Sender;
use gpui::{App, Window};

use crate::Msg;

static TX: OnceLock<Sender<Msg>> = OnceLock::new();

pub fn init(tx: Sender<Msg>) {
    let _ = TX.set(tx);
}

pub fn send(msg: Msg) {
    if let Some(tx) = TX.get() {
        let _ = tx.try_send(msg);
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicIsize, Ordering};

    use super::send;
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

    const GWLP_WNDPROC: i32 = -4;
    const WM_CLOSE: u32 = 0x0010;
    const WM_SYSCOMMAND: u32 = 0x0112;
    const SC_MINIMIZE: usize = 0xF020;

    static PREV_PROC: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        if msg == WM_CLOSE || (msg == WM_SYSCOMMAND && (wparam & 0xFFF0) == SC_MINIMIZE) {
            send(Msg::CloseWindow);
            return 0;
        }
        // SAFETY: PREV_PROC is the procedure GPUI installed, stored before ours could be called.
        unsafe { CallWindowProcW(PREV_PROC.load(Ordering::Acquire), hwnd, msg, wparam, lparam) }
    }

    /// Wraps the window procedure so Minimize and Close end the window process.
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
}

/// Hooks a new window. On Linux the window's own close button already ends the process.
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
        let _ = (window, cx, theme);
    }
}
