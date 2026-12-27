//! What is different when Lightly runs from its Microsoft Store (MSIX) package. The same exe is used everywhere and finds
//! out at run time: a package can't start itself through the registry, so it uses the startup task declared in
//! store/AppxManifest.xml, and it can't run anything on uninstall, so HDR level is not offered there (see hdr_level.rs).

use std::sync::OnceLock;

use windows::ApplicationModel::Activation::ActivationKind;
use windows::ApplicationModel::{AppInstance, StartupTask, StartupTaskState};
use windows::core::{HSTRING, Result};

/// Must match the TaskId in store/AppxManifest.xml.
const TASK: &str = "LightlyStartup";

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32;
}

const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;

pub fn is_packaged() -> bool {
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| {
        let mut len = 0u32;
        // SAFETY: size query only (null buffer).
        unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE }
    })
}

/// Waiting for a WinRT operation is not allowed on a UI thread, so these calls get a thread of their own.
fn off_thread<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Option<T> {
    std::thread::spawn(f).join().ok()?.ok()
}

fn is_on(state: StartupTaskState) -> bool {
    state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy
}

pub fn autostart_enabled() -> bool {
    off_thread(|| StartupTask::GetAsync(&HSTRING::from(TASK))?.join()?.State()).is_some_and(is_on)
}

/// False when Windows refuses, for example because the user turned Lightly off in Settings > Apps > Startup.
pub fn set_autostart(on: bool) -> bool {
    off_thread(move || {
        let task = StartupTask::GetAsync(&HSTRING::from(TASK))?.join()?;
        if on {
            return Ok(is_on(task.RequestEnableAsync()?.join()?));
        }
        task.Disable()?;
        Ok(!is_on(task.State()?))
    })
    .unwrap_or(false)
}

/// Whether Windows started this process at sign-in. A startup task can't pass `--hidden`.
pub fn started_at_sign_in() -> bool {
    is_packaged() && off_thread(|| AppInstance::GetActivatedEventArgs()?.Kind()).is_some_and(|k| k == ActivationKind::StartupTask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_a_package_nothing_changes() {
        // `cargo test` runs without a package, unless the test below is being run by hand.
        if !is_packaged() {
            assert!(!started_at_sign_in());
            assert!(!autostart_enabled());
        }
    }

    /// Needs the package: run the test exe with `--ignored` through Invoke-CommandInDesktopPackage.
    #[test]
    #[ignore]
    fn startup_task_turns_on_and_off() {
        assert!(is_packaged());
        let before = autostart_enabled();
        assert!(set_autostart(true) && autostart_enabled());
        assert!(set_autostart(false) && !autostart_enabled());
        if before {
            assert!(set_autostart(true));
        }
        assert!(!started_at_sign_in());
    }
}