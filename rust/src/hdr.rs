//! HDR state and Windows' "SDR content brightness" (the SDR white level) via the display-config API.
//! While HDR is on, many monitors lock their own brightness, so this is the level that matters then.
//! The setter uses an undocumented packet type (the one Windows Settings uses), so every call is guarded.

use std::ffi::c_void;

const MIN_NITS: i32 = 80;
const NITS_PER_PERCENT: i32 = 4; // Windows maps its 0-100 slider to 80-480 nits

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
    fn QueryDisplayConfig(flags: u32, paths: *mut u32, path_info: *mut u8, modes: *mut u32, mode_info: *mut u8, topology: *mut c_void) -> i32;
    fn DisplayConfigGetDeviceInfo(packet: *mut u8) -> i32;
    fn DisplayConfigSetDeviceInfo(packet: *mut u8) -> i32;
}

/// The display-config target (adapter LUID + id) of one active display.
#[derive(Clone, Copy)]
pub struct Target {
    low: u32,
    high: i32,
    id: u32,
}

/// An adapter LUID as the color-profile functions take it (by value); goes with a source id.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Source {
    low: u32,
    high: i32,
}

/// A packet starts with a header: type, size, adapter LUID (low, high), id. Zeroed beyond that.
fn packet(kind: u32, size: usize, low: u32, high: i32, id: u32) -> Vec<u8> {
    let mut p = vec![0u8; size];
    p[0..4].copy_from_slice(&kind.to_le_bytes());
    p[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    p[8..12].copy_from_slice(&low.to_le_bytes());
    p[12..16].copy_from_slice(&high.to_le_bytes());
    p[16..20].copy_from_slice(&id.to_le_bytes());
    p
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// Finds the active display-config path whose GDI name (e.g. \\.\DISPLAY1) matches.
pub fn find(gdi_device: &str) -> Option<Target> {
    find_path(gdi_device).map(|(_, t)| t)
}

/// The source side (adapter + source id) of the same path, which is what color profiles are attached to.
pub fn find_source(gdi_device: &str) -> Option<(Source, u32)> {
    find_path(gdi_device).map(|(s, _)| s)
}

fn find_path(gdi_device: &str) -> Option<((Source, u32), Target)> {
    if gdi_device.is_empty() {
        return None;
    }
    for _ in 0..2 {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: out pointers are valid; 2 = QDC_ONLY_ACTIVE_PATHS.
        if unsafe { GetDisplayConfigBufferSizes(2, &mut np, &mut nm) } != 0 {
            return None;
        }
        // DISPLAYCONFIG_PATH_INFO is 72 bytes, DISPLAYCONFIG_MODE_INFO is 64.
        let mut paths = vec![0u8; np as usize * 72];
        let mut modes = vec![0u8; nm as usize * 64];
        let rc = unsafe { QueryDisplayConfig(2, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()) };
        if rc == 122 {
            continue; // ERROR_INSUFFICIENT_BUFFER: the topology changed, ask again
        }
        if rc != 0 {
            return None;
        }
        for i in 0..np as usize {
            let o = i * 72; // source (adapter, id) first, target from offset 20
            let mut p = packet(1 /* GET_SOURCE_NAME */, 84, u32_at(&paths, o), u32_at(&paths, o + 4) as i32, u32_at(&paths, o + 8));
            // SAFETY: the packet is `size` bytes as its header says.
            if unsafe { DisplayConfigGetDeviceInfo(p.as_mut_ptr()) } != 0 {
                continue;
            }
            let name: Vec<u16> = p[20..84].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            if String::from_utf16_lossy(&name).eq_ignore_ascii_case(gdi_device) {
                let source = (Source { low: u32_at(&paths, o), high: u32_at(&paths, o + 4) as i32 }, u32_at(&paths, o + 8));
                return Some((source, Target { low: u32_at(&paths, o + 20), high: u32_at(&paths, o + 24) as i32, id: u32_at(&paths, o + 28) }));
            }
        }
        return None;
    }
    None
}

pub fn is_active(t: &Target) -> bool {
    // Windows 11 24H2+: reports the active color mode directly (0 SDR, 1 WCG, 2 HDR).
    let mut p = packet(15, 36, t.low, t.high, t.id);
    // SAFETY: sized packet as above.
    if unsafe { DisplayConfigGetDeviceInfo(p.as_mut_ptr()) } == 0 {
        return u32_at(&p, 32) == 2;
    }
    // Older: the "advanced color enabled" bit.
    let mut p = packet(9, 32, t.low, t.high, t.id);
    if unsafe { DisplayConfigGetDeviceInfo(p.as_mut_ptr()) } == 0 {
        return u32_at(&p, 20) & 2 != 0;
    }
    false
}

/// SDR content brightness as 0-100, or -1 when unavailable.
pub fn get_percent(t: &Target) -> i32 {
    let mut p = packet(11 /* GET_SDR_WHITE_LEVEL */, 24, t.low, t.high, t.id);
    // SAFETY: sized packet.
    if unsafe { DisplayConfigGetDeviceInfo(p.as_mut_ptr()) } != 0 {
        return -1;
    }
    let nits = u32_at(&p, 20) as f64 * 80.0 / 1000.0; // 1000 = 80 nits
    (((nits - MIN_NITS as f64) / NITS_PER_PERCENT as f64).round() as i32).clamp(0, 100)
}

pub fn set_percent(t: &Target, percent: i32) -> bool {
    let percent = percent.clamp(0, 100);
    let level = ((MIN_NITS + percent * NITS_PER_PERCENT) * 1000 / 80) as u32;
    let mut p = packet(0xFFFF_FFEE /* SET_SDR_WHITE_LEVEL */, 28, t.low, t.high, t.id);
    p[20..24].copy_from_slice(&level.to_le_bytes());
    p[24] = 1; // finalValue: apply rather than preview
    // SAFETY: sized packet.
    unsafe { DisplayConfigSetDeviceInfo(p.as_mut_ptr()) == 0 }
}
