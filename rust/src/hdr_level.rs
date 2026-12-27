//! "HDR level": dims everything on a monitor in HDR, for monitors that lock their own brightness then.
//! Windows applies an HDR color profile to the finished picture, so a dimmed copy of the user's own profile (see
//! icc.rs) does the job. The user's profile file is never changed, and it is made active again at 100% and on Quit.
//! `hdrbase.txt` remembers which profile that is, `hdrlevel.txt` the level, one `name<TAB>value` per line.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::ddc::{self, cache};
use crate::hdr::{self, Source};

/// Low enough to be useful at night, high enough that the screen can't go black.
pub const MIN: i32 = 10;

const BASE: &str = "hdrbase.txt";
const LEVEL: &str = "hdrlevel.txt";
const PREFIX: &str = "Lightly HDR ";

const SYSTEM: i32 = 0;
const USER: i32 = 1;
const ICC: i32 = 0;
const HDR_MODE: i32 = 8; // CPST_EXTENDED_DISPLAY_COLOR_MODE

#[link(name = "mscms")]
unsafe extern "system" {
    fn ColorProfileGetDisplayUserScope(adapter: Source, source: u32, scope: *mut i32) -> i32;
    fn ColorProfileGetDisplayDefault(scope: i32, adapter: Source, source: u32, kind: i32, sub: i32, name: *mut *mut u16) -> i32;
    fn ColorProfileSetDisplayDefaultAssociation(scope: i32, name: *const u16, kind: i32, sub: i32, adapter: Source, source: u32) -> i32;
    fn ColorProfileAddDisplayAssociation(scope: i32, name: *const u16, adapter: Source, source: u32, default: i32, hdr: i32) -> i32;
    fn ColorProfileRemoveDisplayAssociation(scope: i32, name: *const u16, adapter: Source, source: u32, hdr: i32) -> i32;
    fn InstallColorProfileW(machine: *const u16, path: *const u16) -> i32;
    fn UninstallColorProfileW(machine: *const u16, name: *const u16, delete: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(p: *mut c_void) -> *mut c_void;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn default_profile(scope: i32, (adapter, source): (Source, u32)) -> Option<String> {
    let mut p: *mut u16 = std::ptr::null_mut();
    // SAFETY: valid out pointer; on success it receives a NUL-terminated string that LocalFree releases.
    unsafe {
        if ColorProfileGetDisplayDefault(scope, adapter, source, ICC, HDR_MODE, &mut p) < 0 || p.is_null() {
            return None;
        }
        let len = (0..32768).take_while(|&i| *p.add(i) != 0).count();
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        LocalFree(p.cast());
        (!name.is_empty()).then_some(name)
    }
}

fn make_default(name: &str, (adapter, source): (Source, u32)) -> bool {
    // SAFETY: valid NUL-terminated name.
    unsafe { ColorProfileSetDisplayDefaultAssociation(USER, wide(name).as_ptr(), ICC, HDR_MODE, adapter, source) >= 0 }
}

/// Removes one of our own copies, if it is there.
fn discard(name: &str, (adapter, source): (Source, u32)) {
    let n = wide(name);
    // SAFETY: valid NUL-terminated name; null machine = this PC. Failing because it doesn't exist is fine.
    unsafe {
        ColorProfileRemoveDisplayAssociation(USER, n.as_ptr(), adapter, source, 1);
        UninstallColorProfileW(std::ptr::null(), n.as_ptr(), 1);
    }
}

fn read_profile(name: &str) -> Option<Vec<u8>> {
    if name.contains(['\\', '/', ':']) {
        return None;
    }
    let path = PathBuf::from(std::env::var_os("SystemRoot")?).join(r"System32\spool\drivers\color").join(name);
    if std::fs::metadata(&path).ok()?.len() > 4 << 20 {
        return None;
    }
    std::fs::read(path).ok()
}

/// Two file names per monitor, used in turn: Windows doesn't notice when the active file itself changes.
fn copies(monitor: &str) -> [String; 2] {
    let hash = monitor.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    ["A", "B"].map(|slot| format!("{PREFIX}{hash:08x} {slot}.icc"))
}

struct Now {
    at: (Source, u32),
    active: Option<String>,
    /// The user's own profile.
    base: String,
}

fn look(id: &str, monitor: &str) -> Option<Now> {
    let at = hdr::find_source(id)?;
    let mut scope = SYSTEM;
    // SAFETY: valid out pointer. Only per-user settings are touched; without them there is nothing to do here.
    if unsafe { ColorProfileGetDisplayUserScope(at.0, at.1, &mut scope) } < 0 || scope != USER {
        return None;
    }
    let active = default_profile(USER, at);
    let own = |n: &String| !n.starts_with(PREFIX);
    let base = match &active {
        Some(a) if own(a) => a.clone(),
        Some(_) => cache::get(BASE, monitor).filter(own).or_else(|| default_profile(SYSTEM, at))?,
        None => default_profile(SYSTEM, at)?,
    };
    Some(Now { at, active, base })
}

fn saved(monitor: &str) -> i32 {
    cache::get(LEVEL, monitor).and_then(|l| l.parse().ok()).unwrap_or(100).clamp(MIN, 100)
}

/// The current level, or None when this monitor has no HDR profile to work from. Call it only while HDR is on.
/// Always None in the Microsoft Store version: a package can't run anything on uninstall, so removing Lightly while it
/// dims would leave the screen dark.
pub fn read(id: &str, monitor: &str) -> Option<i32> {
    if crate::store::is_packaged() {
        return None;
    }
    let now = look(id, monitor)?;
    crate::icc::dim(&read_profile(&now.base)?, 1.0)?;
    Some(if now.active.is_some_and(|a| a.starts_with(PREFIX)) { saved(monitor) } else { 100 })
}

static CHANGING: Mutex<()> = Mutex::new(());

pub fn set(id: &str, monitor: &str, level: i32) -> bool {
    let _one = CHANGING.lock().unwrap();
    let level = level.clamp(MIN, 100);
    let ok = if level == 100 { restore(id, monitor) } else { apply(id, monitor, level).is_some() };
    if ok {
        cache::put(LEVEL, monitor, &level.to_string());
    }
    ok
}

fn apply(id: &str, monitor: &str, level: i32) -> Option<()> {
    let now = look(id, monitor)?;
    let dimmed = crate::icc::dim(&read_profile(&now.base)?, level as f64 / 100.0)?;
    let [a, b] = copies(monitor);
    let name = if now.active.as_ref() == Some(&a) { b } else { a };
    // Saved before switching, so the way back is known whatever happens next.
    if cache::get(BASE, monitor).as_ref() != Some(&now.base) {
        cache::put(BASE, monitor, &now.base);
        if cache::get(BASE, monitor).as_ref() != Some(&now.base) {
            return None;
        }
    }
    discard(&name, now.at);
    let file = crate::schedule::config_dir().join(&name);
    std::fs::write(&file, dimmed).ok()?;
    let (path, n) = (wide(&file.to_string_lossy()), wide(&name));
    // SAFETY: valid NUL-terminated strings; null machine = this PC.
    let ready = unsafe {
        InstallColorProfileW(std::ptr::null(), path.as_ptr()) != 0 && ColorProfileAddDisplayAssociation(USER, n.as_ptr(), now.at.0, now.at.1, 0, 1) >= 0
    };
    let _ = std::fs::remove_file(&file);
    if ready && make_default(&name, now.at) {
        return Some(());
    }
    discard(&name, now.at);
    None
}

/// Makes the user's own profile active again and removes our copies.
fn restore(id: &str, monitor: &str) -> bool {
    let Some(now) = look(id, monitor) else { return false };
    if now.active.is_some_and(|a| a.starts_with(PREFIX)) && !make_default(&now.base, now.at) {
        return false;
    }
    copies(monitor).iter().for_each(|c| discard(c, now.at));
    true
}

/// Monitors that were left dimmed. Reading this file is all it costs when the feature isn't used.
fn dimmed() -> Vec<String> {
    let text = crate::schedule::read_small(&crate::schedule::config_dir().join(LEVEL)).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(name, _)| name.to_string()).filter(|n| saved(n) < 100).collect()
}

fn for_dimmed(f: impl Fn(&str, &str)) {
    let names = dimmed();
    if names.is_empty() {
        return;
    }
    let _one = CHANGING.lock().unwrap();
    for m in &ddc::enumerate().0 {
        if names.contains(&m.name) {
            f(m.id(), &m.name);
        }
    }
}

/// At startup: back to the level that was set before Quit.
pub fn resume() {
    if crate::store::is_packaged() {
        return;
    }
    for_dimmed(|id, name| {
        if look(id, name).is_some_and(|n| !n.active.is_some_and(|a| a.starts_with(PREFIX))) {
            apply(id, name, saved(name));
        }
    });
}

/// On Quit: the user's own profiles again. The levels stay saved for `resume`.
pub fn suspend() {
    for_dimmed(|id, name| {
        restore(id, name);
    });
}
