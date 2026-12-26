//! File-based signalling from the tray process to an open window: the tray process "notifies" after it
//! changed something (a schedule step was applied, a hotkey moved the brightness, Refresh was chosen) and
//! the window, which polls the stamp every couple of seconds while it is open, reloads its monitors.
//! A file is enough here and avoids sockets, named pipes and per-OS code.

use std::time::SystemTime;

fn path() -> std::path::PathBuf {
    crate::schedule::config_dir().join("events.txt")
}

pub fn notify() {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let _ = std::fs::create_dir_all(crate::schedule::config_dir());
    let _ = std::fs::write(path(), nanos.to_string());
}

pub fn stamp() -> Option<SystemTime> {
    std::fs::metadata(path()).ok()?.modified().ok()
}
