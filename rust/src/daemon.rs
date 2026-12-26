//! The always-running part of Lumo: tray icon, global hotkeys and the schedule. It loads no window
//! toolkit and creates no GPU resources, so it stays small. The window is a separate process
//! (`lumo --window`) that this one starts on demand and that exits when the window is closed.

use std::process::{Child, Command};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{ddc, ipc, quick, schedule};

/// The window process, if one is open.
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// Signalled when a window process is started, so the watcher thread stops idling.
static WINDOW_OPENED: Condvar = Condvar::new();

fn alive(child: &mut MutexGuard<Option<Child>>) -> bool {
    match child.as_mut().map(|c| c.try_wait()) {
        Some(Ok(None)) => true,
        _ => {
            **child = None;
            false
        }
    }
}

/// Opens the window, or brings the open one to the front.
fn show() {
    let mut guard = CHILD.lock().unwrap();
    if alive(&mut guard) {
        platform::focus_window();
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(child) = Command::new(exe).arg("--window").spawn() {
            *guard = Some(child);
            WINDOW_OPENED.notify_all();
        }
    }
}

fn quit() {
    if let Some(mut c) = CHILD.lock().unwrap().take() {
        let _ = c.kill();
    }
    platform::quit_loop();
}

/// While a window is open, picks up schedule edits as soon as the window saves them.
/// With no window it sleeps on the condvar and costs nothing.
fn spawn_watcher() {
    thread::spawn(|| {
        let mut seen = schedule::file_stamp();
        loop {
            let mut guard = CHILD.lock().unwrap();
            while !alive(&mut guard) {
                guard = WINDOW_OPENED.wait(guard).unwrap();
            }
            drop(guard);
            loop {
                thread::sleep(Duration::from_secs(1));
                let still_open = alive(&mut CHILD.lock().unwrap());
                let now = schedule::file_stamp();
                if now != seen {
                    seen = now;
                    schedule::reload();
                }
                if !still_open {
                    break;
                }
            }
        }
    });
}

/// Runs the tray process until Quit. `open_window`: also open the window right away (not for `--hidden`).
pub fn run(open_window: bool) {
    if !platform::become_only_instance() {
        // Another tray process is running: just ask it to show the window.
        if open_window {
            platform::ask_running_instance_to_show();
        }
        return;
    }
    schedule::start(ipc::notify);
    let _tray = create_tray();
    // Ctrl+Alt+Up / Down change brightness on every monitor, window or not.
    let _hotkeys = quick::register_hotkeys();
    spawn_watcher();
    if open_window {
        show();
    }
    platform::message_loop();
    if let Some(mut c) = CHILD.lock().unwrap().take() {
        let _ = c.kill();
    }
}

fn create_tray() -> Option<TrayIcon> {
    let menu = Menu::new();
    let show_item = MenuItem::new("Show Lumo", true, None);
    let refresh = MenuItem::new("Refresh monitors", true, None);
    let brighter = MenuItem::new("Brightness +5%  (Ctrl+Alt+Up)", true, None);
    let dimmer = MenuItem::new("Brightness -5%  (Ctrl+Alt+Down)", true, None);
    let quit_item = MenuItem::new("Quit", true, None);
    menu.append_items(&[&show_item, &PredefinedMenuItem::separator(), &brighter, &dimmer, &PredefinedMenuItem::separator(), &refresh, &quit_item]).ok()?;
    let (show_id, refresh_id, quit_id) = (show_item.id().clone(), refresh.id().clone(), quit_item.id().clone());
    let (up_id, down_id) = (brighter.id().clone(), dimmer.id().clone());

    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        if e.id == up_id {
            quick::adjust(5);
        } else if e.id == down_id {
            quick::adjust(-5);
        } else if e.id == show_id {
            show();
        } else if e.id == refresh_id {
            ddc::forget_caps();
            ipc::notify();
        } else if e.id == quit_id {
            quit();
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        // Left click (on release) or double click opens the window; right click opens the menu by itself.
        match e {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => show(),
            _ => {}
        }
    }));

    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Lumo")
        .with_icon(load_icon()?)
        .build()
        .ok()
}

fn load_icon() -> Option<Icon> {
    let dir = ico::IconDir::read(std::io::Cursor::new(include_bytes!("../assets/lumo.ico").as_slice())).ok()?;
    // Prefer the 32px image (crisp at 100-150% scaling); otherwise the first one.
    let entry = dir.entries().iter().find(|e| e.width() == 32).or_else(|| dir.entries().first())?;
    let img = entry.decode().ok()?;
    Icon::from_rgba(img.rgba_data().to_vec(), img.width(), img.height()).ok()
}

// ---------------------------------------------------------------- per-OS pieces

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicU32, Ordering};

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
        private: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostThreadMessageW(thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn FindWindowW(class: *const u16, title: *const u16) -> isize;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn CreateMutexW(attrs: *const std::ffi::c_void, owner: i32, name: *const u16) -> isize;
        fn GetLastError() -> u32;
    }

    const WM_QUIT: u32 = 0x0012;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;

    static LOOP_THREAD: AtomicU32 = AtomicU32::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// False when another tray process already holds the mutex.
    pub fn become_only_instance() -> bool {
        let name = wide("Local\\Lumo.TrayProcess");
        // SAFETY: plain Win32 calls; the mutex handle is kept for the life of the process.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            h != 0 && GetLastError() != ERROR_ALREADY_EXISTS
        }
    }

    /// Simulates a left click on the running tray icon (the same message the shell sends), which opens the window.
    pub fn ask_running_instance_to_show() {
        let class = wide("tray_icon_app");
        // SAFETY: FindWindowW/PostMessageW with valid wide strings and no pointers to our memory.
        unsafe {
            let h = FindWindowW(class.as_ptr(), std::ptr::null());
            if h != 0 {
                PostMessageW(h, 6002, 1, 0x0202);
            }
        }
    }

    pub fn focus_window() {
        let title = wide("Lumo");
        // SAFETY: as above.
        unsafe {
            let h = FindWindowW(std::ptr::null(), title.as_ptr());
            if h != 0 {
                ShowWindow(h, SW_RESTORE);
                SetForegroundWindow(h);
            }
        }
    }

    /// The tray icon and hotkeys need a message loop on the thread that created them.
    pub fn message_loop() {
        // SAFETY: standard message pump; `msg` is a valid MSG-shaped buffer.
        unsafe {
            LOOP_THREAD.store(GetCurrentThreadId(), Ordering::Release);
            let mut msg = std::mem::zeroed::<Msg>();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn quit_loop() {
        // SAFETY: posting WM_QUIT to the pump's thread ends GetMessageW there.
        unsafe { PostThreadMessageW(LOOP_THREAD.load(Ordering::Acquire), WM_QUIT, 0, 0) };
    }
}

#[cfg(not(windows))]
mod platform {
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }

    /// False when another tray process holds the lock file.
    pub fn become_only_instance() -> bool {
        // Never in a shared directory like /tmp (another user could pre-create the file as a symlink).
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(crate::schedule::config_dir);
        let _ = std::fs::create_dir_all(&dir);
        let Ok(file) = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(dir.join("lumo.lock")) else { return true };
        // LOCK_EX | LOCK_NB
        // SAFETY: flock on a descriptor we own; the file is leaked so the lock lasts as long as the process.
        let got = unsafe { flock(file.as_raw_fd(), 2 | 4) } == 0;
        std::mem::forget(file);
        got
    }

    /// No way to reach the running tray process here, so the second launch opens the window itself.
    pub fn ask_running_instance_to_show() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--window").spawn();
        }
    }

    pub fn focus_window() {}

    pub fn message_loop() {
        loop {
            std::thread::park();
        }
    }

    pub fn quit_loop() {
        std::process::exit(0);
    }
}
