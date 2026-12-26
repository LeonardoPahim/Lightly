//! File-based signalling from the tray process to an open window: the tray process "notifies" after it
//! changed something (a schedule step was applied, a hotkey moved the brightness, Refresh was chosen) and
//! the window, which polls the stamps every couple of seconds while it is open, re-reads the brightness
//! (`events.txt`) or reloads its monitors completely (`refresh.txt`).
//! A file is enough here and avoids sockets, named pipes and per-OS code.

use std::time::SystemTime;

fn path(file: &str) -> std::path::PathBuf {
    crate::schedule::config_dir().join(file)
}

/// The brightness was changed.
pub fn notify() {
    touch("events.txt");
}

/// "Refresh monitors" was chosen.
pub fn notify_refresh() {
    touch("refresh.txt");
}

fn touch(file: &str) {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let _ = std::fs::create_dir_all(crate::schedule::config_dir());
    let _ = std::fs::write(path(file), nanos.to_string());
}

/// (brightness, refresh) stamps.
pub fn stamps() -> (Option<SystemTime>, Option<SystemTime>) {
    let stamp = |file| std::fs::metadata(path(file)).ok()?.modified().ok();
    (stamp("events.txt"), stamp("refresh.txt"))
}
