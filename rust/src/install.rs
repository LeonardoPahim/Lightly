//! Gives a downloaded `lightly.exe` a permanent home, so "Start with Windows" keeps working after the download is
//! moved or deleted: a copy in %LOCALAPPDATA%\Programs\Lightly and a Start menu shortcut. Per-user, no admin rights.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};

const EXE: &str = "lightly.exe";

/// The exe to start at login. Copies the running one to the permanent folder first, unless it is already there or
/// was put in place by the installer (which has its own shortcut and uninstaller).
pub fn ensure_installed() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.parent().is_some_and(|d| d.join("unins000.exe").exists()) {
        return Ok(exe);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| p.is_absolute()).ok_or(io::ErrorKind::NotFound)?;
    let target = install_into(&exe, &base.join("Programs").join("Lightly"))?;
    // The shortcut is a convenience: starting at login works without it.
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from).filter(|p| p.is_absolute()) {
        let menu = appdata.join(r"Microsoft\Windows\Start Menu\Programs");
        let _ = std::fs::create_dir_all(&menu);
        create_shortcut(&menu.join("Lightly.lnk"), &target);
    }
    Ok(target)
}

/// Copies `src` to `dir\lightly.exe`, replacing an older copy even while that one is running.
fn install_into(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let target = dir.join(EXE);
    if target.exists() && std::fs::canonicalize(src)? == std::fs::canonicalize(&target)? {
        return Ok(target);
    }
    // Copied under another name first, so an interrupted copy never leaves a broken lightly.exe.
    let (new, old) = (dir.join("lightly.exe.new"), dir.join("lightly.exe.old"));
    std::fs::copy(src, &new)?;
    if std::fs::rename(&new, &target).is_err() {
        // A running exe can't be overwritten, but it can be renamed out of the way.
        let _ = std::fs::remove_file(&old);
        let swapped = std::fs::rename(&target, &old).and_then(|()| {
            std::fs::rename(&new, &target).inspect_err(|_| {
                let _ = std::fs::rename(&old, &target);
            })
        });
        if let Err(e) = swapped {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
    }
    // Fails while the old copy is still running; the next install removes it.
    let _ = std::fs::remove_file(&old);
    Ok(target)
}

// ---------------------------------------------------------------- Start menu shortcut (IShellLinkW)

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const COM_TAIL: [u8; 8] = [0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const CLSID_SHELL_LINK: Guid = Guid(0x0002_1401, 0, 0, COM_TAIL);
const IID_SHELL_LINK_W: Guid = Guid(0x0002_14F9, 0, 0, COM_TAIL);
const IID_PERSIST_FILE: Guid = Guid(0x0000_010B, 0, 0, COM_TAIL);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(class: *const Guid, outer: *const c_void, context: u32, iid: *const Guid, out: *mut *mut c_void) -> i32;
}

type QueryInterface = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
type Release = unsafe extern "system" fn(*mut c_void) -> u32;
type SetText = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;

// Vtable positions, from shobjidl_core.h and objidl.h.
const QUERY_INTERFACE: usize = 0;
const RELEASE: usize = 2;
const LINK_SET_DESCRIPTION: usize = 7;
const LINK_SET_WORKING_DIRECTORY: usize = 9;
const LINK_SET_PATH: usize = 20;
const FILE_SAVE: usize = 6;

/// SAFETY: `obj` must be a live COM object whose vtable has a function of type `F` at `index`.
unsafe fn method<F: Copy>(obj: *mut c_void, index: usize) -> F {
    unsafe {
        let vtable = *obj.cast::<*const *const c_void>();
        std::mem::transmute_copy::<*const c_void, F>(&*vtable.add(index))
    }
}

fn create_shortcut(link: &Path, target: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (link, dir, target) = (wide(link.as_os_str()), wide(target.parent().unwrap_or(target).as_os_str()), wide(target.as_os_str()));
    let description = wide("Monitor brightness, input and schedule".as_ref());
    // On its own thread, so COM is set up the way this needs whatever the UI thread uses.
    std::thread::spawn(move || {
        // SAFETY: standard COM calls; every pointer is valid for the call and each object is released exactly once.
        unsafe {
            // 2 = COINIT_APARTMENTTHREADED
            if CoInitializeEx(std::ptr::null(), 2) < 0 {
                return false;
            }
            let mut ok = false;
            let mut shell: *mut c_void = std::ptr::null_mut();
            // 1 = CLSCTX_INPROC_SERVER
            if CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null(), 1, &IID_SHELL_LINK_W, &mut shell) >= 0 {
                let set = |index, text: &[u16]| method::<SetText>(shell, index)(shell, text.as_ptr()) >= 0;
                if set(LINK_SET_PATH, &target) && set(LINK_SET_WORKING_DIRECTORY, &dir) && set(LINK_SET_DESCRIPTION, &description) {
                    let mut file: *mut c_void = std::ptr::null_mut();
                    if method::<QueryInterface>(shell, QUERY_INTERFACE)(shell, &IID_PERSIST_FILE, &mut file) >= 0 {
                        ok = method::<Save>(file, FILE_SAVE)(file, link.as_ptr(), 1) >= 0;
                        method::<Release>(file, RELEASE)(file);
                    }
                }
                method::<Release>(shell, RELEASE)(shell);
            }
            CoUninitialize();
            ok
        }
    })
    .join()
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lightly-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn installs_updates_and_leaves_no_temporary_files() {
        let base = temp("install-test");
        let (src, dir) = (base.join("download.exe"), base.join("Programs").join("Lightly"));
        for version in ["one", "two"] {
            std::fs::write(&src, version).unwrap();
            let target = install_into(&src, &dir).unwrap();
            assert_eq!(std::fs::read_to_string(&target).unwrap(), version);
            // Installing the installed copy itself must not damage it.
            assert_eq!(install_into(&target, &dir).unwrap(), target);
            assert_eq!(std::fs::read_to_string(&target).unwrap(), version);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn replaces_a_copy_that_is_running() {
        let base = temp("running-test");
        let dir = base.join("Lightly");
        std::fs::create_dir_all(&dir).unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        std::fs::copy(system.join("ping.exe"), dir.join(EXE)).unwrap();
        let mut running = std::process::Command::new(dir.join(EXE)).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let src = base.join("download.exe");
        std::fs::write(&src, "new").unwrap();
        let result = install_into(&src, &dir);
        let still_running = running.try_wait().unwrap().is_none();
        let _ = running.kill();
        let _ = running.wait();
        assert!(still_running);
        assert_eq!(std::fs::read_to_string(result.unwrap()).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shortcut_points_at_the_target() {
        let base = temp("shortcut-test");
        let (link, target) = (base.join("Lightly.lnk"), base.join(EXE));
        std::fs::write(&target, "x").unwrap();
        assert!(create_shortcut(&link, &target));
        let bytes = std::fs::read(&link).unwrap();
        let name: Vec<u8> = EXE.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(bytes.windows(name.len()).any(|w| w == name));
        let _ = std::fs::remove_dir_all(&base);
    }
}
