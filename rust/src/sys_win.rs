//! Windows DDC/CI backend: the monitor API in dxva2.dll. Shared logic lives in ddc.rs.

use std::ffi::c_void;

pub type Handle = isize;

/// One physical monitor found by `enumerate`.
pub struct Found {
    pub handle: Handle,
    pub name: String,
    /// GDI device name (e.g. \\.\DISPLAY1); also how the HDR code finds the display-config target.
    pub id: String,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PhysicalMonitor {
    handle: Handle,
    description: [u16; 128],
}

#[repr(C)]
struct MonitorInfoEx {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
    device: [u16; 32],
}

#[repr(C)]
struct DisplayDevice {
    cb: u32,
    device_name: [u16; 32],
    device_string: [u16; 128],
    state_flags: u32,
    device_id: [u16; 128],
    device_key: [u16; 128],
}

type MonitorEnumProc = unsafe extern "system" fn(Handle, Handle, *mut Rect, isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(hdc: Handle, clip: *const Rect, proc_: MonitorEnumProc, data: isize) -> i32;
    fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfoEx) -> i32;
    fn EnumDisplayDevicesW(device: *const u16, num: u32, dd: *mut DisplayDevice, flags: u32) -> i32;
}

#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(monitor: Handle, count: *mut u32) -> i32;
    fn GetPhysicalMonitorsFromHMONITOR(monitor: Handle, count: u32, out: *mut PhysicalMonitor) -> i32;
    fn DestroyPhysicalMonitor(monitor: Handle) -> i32;
    fn GetVCPFeatureAndVCPFeatureReply(monitor: Handle, code: u8, kind: *mut c_void, cur: *mut u32, max: *mut u32) -> i32;
    fn SetVCPFeature(monitor: Handle, code: u8, value: u32) -> i32;
    fn GetCapabilitiesStringLength(monitor: Handle, len: *mut u32) -> i32;
    fn CapabilitiesRequestAndCapabilitiesReply(monitor: Handle, buf: *mut u8, len: u32) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(key: isize, sub: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attrs: *const c_void, owner: i32, name: *const u16) -> isize;
    fn WaitForSingleObject(handle: isize, millis: u32) -> u32;
    fn ReleaseMutex(handle: isize) -> i32;
}

/// Held while talking to a monitor: a named mutex shared by the tray process and the window process,
/// because two processes talking to a display at once make it drop requests.
pub struct ProcessLock(isize);

pub fn process_lock() -> ProcessLock {
    static MUTEX: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let h = *MUTEX.get_or_init(|| {
        let name = to_wide("Local\\Lightly.DdcBus");
        // SAFETY: valid NUL-terminated name; the handle lives as long as the process.
        unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) }
    });
    // Wait at most 10 s so a hung process can't block the other one forever. 0 = acquired, 0x80 = abandoned (still ours).
    // SAFETY: `h` is a valid mutex handle (or 0, which the wait rejects).
    let got = h != 0 && matches!(unsafe { WaitForSingleObject(h, 10_000) }, 0 | 0x80);
    ProcessLock(if got { h } else { 0 })
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: released on the thread that acquired it.
            unsafe { ReleaseMutex(self.0) };
        }
    }
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One attempt to read (current, max).
pub fn get(h: Handle, code: u8) -> Option<(u32, u32)> {
    let (mut cur, mut max) = (0u32, 0u32);
    // SAFETY: valid physical-monitor handle and out pointers.
    (unsafe { GetVCPFeatureAndVCPFeatureReply(h, code, std::ptr::null_mut(), &mut cur, &mut max) } != 0).then_some((cur, max))
}

/// One attempt to write.
pub fn set(h: Handle, code: u8, value: u32) -> bool {
    // SAFETY: valid physical-monitor handle.
    unsafe { SetVCPFeature(h, code, value) != 0 }
}

pub fn capabilities(h: Handle) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: valid handle and out pointer; the buffer is `len` bytes.
    unsafe {
        // The length comes from the monitor: refuse absurd sizes (DDC/CI capability offsets are 16 bits).
        if GetCapabilitiesStringLength(h, &mut len) == 0 || len == 0 || len > 65_536 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if CapabilitiesRequestAndCapabilitiesReply(h, buf.as_mut_ptr(), len) == 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&buf).trim_end_matches('\0').to_string())
    }
}

/// Nothing platform-specific to explain on Windows.
pub fn hint() -> Option<String> {
    None
}

pub fn release(h: Handle) {
    // SAFETY: handle came from GetPhysicalMonitorsFromHMONITOR and is released once.
    unsafe { DestroyPhysicalMonitor(h) };
}

pub fn enumerate() -> Vec<Found> {
    let mut list: Vec<Found> = Vec::new();
    unsafe extern "system" fn proc_(h: Handle, _dc: Handle, _r: *mut Rect, data: isize) -> i32 {
        // SAFETY: `data` is the &mut Vec passed below and outlives the enumeration.
        let list = unsafe { &mut *(data as *mut Vec<Found>) };
        add_physical(h, list);
        1
    }
    // SAFETY: the callback only runs during this call.
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), proc_, &mut list as *mut _ as isize) };
    list
}

fn add_physical(hmonitor: Handle, list: &mut Vec<Found>) {
    // SAFETY: plain FFI with correctly sized, zero-initialised structs.
    unsafe {
        let mut info: MonitorInfoEx = std::mem::zeroed();
        info.size = std::mem::size_of::<MonitorInfoEx>() as u32;
        GetMonitorInfoW(hmonitor, &mut info);
        let adapter = wide_to_string(&info.device);

        let mut count = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) == 0 || count == 0 || count > 16 {
            return;
        }
        let mut arr: Vec<PhysicalMonitor> = (0..count).map(|_| std::mem::zeroed()).collect();
        if GetPhysicalMonitorsFromHMONITOR(hmonitor, count, arr.as_mut_ptr()) == 0 {
            return;
        }
        let names = device_names(&adapter);
        for (i, pm) in arr.iter().enumerate() {
            let mut name = names.get(i).cloned().unwrap_or_default();
            if name.is_empty() {
                name = wide_to_string(&pm.description);
            }
            if name.is_empty() {
                name = "Monitor".into();
            }
            list.push(Found { handle: pm.handle, name, id: adapter.clone() });
        }
    }
}

/// Friendly model names (e.g. "VG279QM") for the active monitors on a display adapter output.
fn device_names(adapter: &str) -> Vec<String> {
    let mut names = Vec::new();
    let a = to_wide(adapter);
    for i in 0.. {
        // SAFETY: zero-initialised struct with cb set, as the API requires.
        let mut dd: DisplayDevice = unsafe { std::mem::zeroed() };
        dd.cb = std::mem::size_of::<DisplayDevice>() as u32;
        // 1 = EDD_GET_DEVICE_INTERFACE_NAME
        if unsafe { EnumDisplayDevicesW(a.as_ptr(), i, &mut dd, 1) } == 0 {
            break;
        }
        if dd.state_flags & 1 != 0 {
            let id = wide_to_string(&dd.device_id);
            names.push(edid_name(&id).unwrap_or_else(|| wide_to_string(&dd.device_string)));
        }
    }
    names
}

/// Reads the monitor name descriptor (0xFC) from the EDID Windows stores in the registry.
fn edid_name(device_id: &str) -> Option<String> {
    // \\?\DISPLAY#GSM5B7F#5&abc&0&UID4353#{guid} -> Enum\DISPLAY\GSM5B7F\5&abc&0&UID4353
    let p: Vec<&str> = device_id.split('#').collect();
    if p.len() < 3 {
        return None;
    }
    let path = to_wide(&format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{}\{}\Device Parameters", p[1], p[2]));
    let value = to_wide("EDID");
    let mut buf = [0u8; 512];
    let mut len = buf.len() as u32;
    const HKLM: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
    // SAFETY: buffer and length describe the same allocation.
    let rc = unsafe { RegGetValueW(HKLM, path.as_ptr(), value.as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    if rc != 0 || len < 128 {
        return None;
    }
    crate::ddc::edid_monitor_name(&buf[..len as usize])
}

