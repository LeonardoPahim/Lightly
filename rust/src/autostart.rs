//! "Start with Windows / at login": launches the app into the tray (`--hidden`).
//! Windows: a value under HKCU\...\Run, pointing at a permanent copy of the app (see install.rs), or the package's startup task in the
//! Microsoft Store version (see store.rs). Linux: an XDG autostart entry in ~/.config/autostart.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(key: isize, sub: *const u16, options: u32, sam: u32, out: *mut isize) -> i32;
        fn RegSetValueExW(key: isize, name: *const u16, reserved: u32, kind: u32, data: *const u8, len: u32) -> i32;
        fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
        fn RegGetValueW(key: isize, sub: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }

    const HKCU: isize = 0x8000_0001u32 as i32 as isize;
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "Lightly";
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 0x2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Shown when set_enabled fails.
    pub fn failure_hint() -> &'static str {
        if crate::store::is_packaged() {
            "Windows didn't allow this. Change it in Settings > Apps > Startup."
        } else {
            "Couldn't change the startup setting."
        }
    }

    pub fn is_enabled() -> bool {
        if crate::store::is_packaged() {
            return crate::store::autostart_enabled();
        }
        let (p, n) = (wide(RUN), wide(VALUE));
        let mut len = 0u32;
        // SAFETY: size query only (null data pointer).
        unsafe { RegGetValueW(HKCU, p.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) == 0 }
    }

    pub fn set_enabled(on: bool) -> bool {
        if crate::store::is_packaged() {
            return crate::store::set_autostart(on);
        }
        let (p, n) = (wide(RUN), wide(VALUE));
        let mut key = 0isize;
        // SAFETY: plain registry calls with valid, NUL-terminated wide strings.
        unsafe {
            if RegOpenKeyExW(HKCU, p.as_ptr(), 0, KEY_SET_VALUE, &mut key) != 0 {
                return false;
            }
            let ok = if on {
                // If the copy can't be made, start the app from where it is now.
                let Ok(exe) = crate::install::ensure_installed().or_else(|_| std::env::current_exe()) else {
                    RegCloseKey(key);
                    return false;
                };
                let cmd = wide(&format!("\"{}\" --hidden", exe.display()));
                let bytes = std::slice::from_raw_parts(cmd.as_ptr().cast::<u8>(), cmd.len() * 2);
                RegSetValueExW(key, n.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32) == 0
            } else {
                // Deleting a value that isn't there (2 = not found) is fine.
                matches!(RegDeleteValueW(key, n.as_ptr()), 0 | 2)
            };
            RegCloseKey(key);
            ok
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    fn entry_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_default();
        base.join("autostart").join("lightly.desktop")
    }

    pub fn failure_hint() -> &'static str {
        "Couldn't change the startup setting."
    }

    pub fn is_enabled() -> bool {
        entry_path().exists()
    }

    pub fn set_enabled(on: bool) -> bool {
        let path = entry_path();
        if !on {
            return match std::fs::remove_file(&path) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
        }
        let Ok(exe) = std::env::current_exe() else { return false };
        // Desktop Entry quoting: inside a quoted Exec argument `"`, `` ` ``, `$` and `\` are backslash-escaped, then the
        // whole value is a string in which a backslash must be doubled; `%` starts a field code, so it is doubled.
        let quoted: String = exe
            .display()
            .to_string()
            .chars()
            .flat_map(|c| match c {
                '"' | '`' | '$' => vec!['\\', '\\', c],
                '\\' => vec!['\\'; 4],
                '%' => vec!['%', '%'],
                '\n' | '\r' => vec![' '],
                c => vec![c],
            })
            .collect();
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Lightly\nComment=Monitor brightness and input control\nExec=\"{quoted}\" --hidden\nIcon=lightly\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, text).is_ok()
    }
}

pub use imp::{failure_hint, is_enabled, set_enabled};
