//! Quick brightness steps for every monitor at once, from the tray menu and the global hotkeys
//! (Ctrl+Alt+Up / Ctrl+Alt+Down). Works without the window being open.

use std::sync::atomic::{AtomicBool, Ordering};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::ddc::{self, vcp};

static BUSY: AtomicBool = AtomicBool::new(false);

/// Raises or lowers brightness by `delta` percent on every monitor (and the SDR level where HDR is on).
/// Runs on its own thread; key repeat while one pass is still running is dropped instead of queued.
pub fn adjust(delta: i32) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let set = ddc::enumerate();
        for m in &set.0 {
            if let Some((cur, max)) = m.get(vcp::BRIGHTNESS) {
                m.set(vcp::BRIGHTNESS, stepped(cur, max, delta));
            }
            if let Some(s) = m.read_sdr() {
                m.set(vcp::SDR_WHITE, (s + delta).clamp(0, 100) as u32);
            }
        }
        drop(set);
        BUSY.store(false, Ordering::Release);
        crate::ipc::notify();
    });
}

/// `cur` moved by `delta` percent of `max`, kept within 0..=max. `cur` and `max` come from the monitor, which
/// may report anything (a glitch, a faulty KVM or a hostile device), so this must never overflow or panic.
fn stepped(cur: u32, max: u32, delta: i32) -> u32 {
    let max = max.max(1) as i64;
    (cur as i64 + delta as i64 * max / 100).clamp(0, max) as u32
}

#[cfg(test)]
mod tests {
    use super::stepped;

    #[test]
    fn normal_steps() {
        assert_eq!(stepped(75, 100, 5), 80);
        assert_eq!(stepped(98, 100, 5), 100);
        assert_eq!(stepped(2, 100, -5), 0);
        assert_eq!(stepped(50, 255, 10), 75);
    }

    #[test]
    fn hostile_monitor_values_never_panic_or_overflow() {
        for &max in &[0, 1, 100, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF] {
            for &cur in &[0, 1, 100, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF] {
                for &delta in &[-100, -5, 0, 5, 100] {
                    assert!(stepped(cur, max, delta) as i64 <= max.max(1) as i64);
                }
            }
        }
    }
}

/// Registers the hotkeys. The manager must stay alive; returns None when the OS refuses
/// (for example Wayland has no global hotkeys, or another app owns the combination).
pub fn register_hotkeys() -> Option<GlobalHotKeyManager> {
    let manager = GlobalHotKeyManager::new().ok()?;
    let up = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::ArrowUp);
    let down = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::ArrowDown);
    manager.register(up).ok()?;
    manager.register(down).ok()?;
    let (up_id, down_id) = (up.id(), down.id());
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state != HotKeyState::Pressed {
            return;
        }
        if e.id == up_id {
            adjust(5);
        } else if e.id == down_id {
            adjust(-5);
        }
    }));
    Some(manager)
}

