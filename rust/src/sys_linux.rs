//! Linux DDC/CI backend: the DDC/CI wire protocol over the kernel's i2c-dev interface (/dev/i2c-N).
//! Displays are found through /sys/class/drm (each connector with a DDC channel links to its i2c bus).
//!
//! Needs the `i2c-dev` kernel module and read/write access to /dev/i2c-* (usually membership of the `i2c` group,
//! or a udev rule). Shared logic lives in ddc.rs. NOTE: written against the DDC/CI and MCCS specifications;
//! it has only been compile-checked, not run against hardware.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::path::Path;
use std::thread;
use std::time::Duration;

pub type Handle = isize;

/// One physical monitor found by `enumerate`.
pub struct Found {
    pub handle: Handle,
    pub name: String,
    /// DRM connector name, e.g. "card1-DP-1".
    pub id: String,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: usize, ...) -> i32;
}

const I2C_SLAVE: usize = 0x0703;
const DDC_ADDR: usize = 0x37;
/// Destination address byte of a write (0x37 << 1), the start value of request checksums.
const HOST_TO_DISPLAY: u8 = 0x6E;
/// Source address byte the display answers with (0x50 is the virtual host address), the start of reply checksums.
const REPLY_CHECKSUM_SEED: u8 = 0x50;

unsafe extern "C" {
    fn flock(fd: i32, op: i32) -> i32;
}

/// Held while talking to a monitor: an exclusive lock on a file shared by the tray process and the window
/// process, because two processes talking to a display at once make it drop requests.
pub struct ProcessLock(#[allow(dead_code)] Option<File>);

pub fn process_lock() -> ProcessLock {
    // Never in a shared directory like /tmp (another user could pre-create the file as a symlink).
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(crate::schedule::config_dir);
    let _ = std::fs::create_dir_all(&dir);
    let file = OpenOptions::new().create(true).write(true).truncate(false).open(dir.join("lightly-ddc.lock")).ok();
    if let Some(f) = &file {
        // LOCK_EX (blocking). SAFETY: flock on a descriptor we own; closing the file (drop) releases it.
        unsafe { flock(f.as_raw_fd(), 2) };
    }
    ProcessLock(file)
}

/// Borrows the fd as a File without closing it afterwards.
fn file(h: Handle) -> ManuallyDrop<File> {
    // SAFETY: `h` is an open fd owned by a Monitor until `release`.
    ManuallyDrop::new(unsafe { File::from_raw_fd(h as i32) })
}

fn xor(seed: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(seed, |a, b| a ^ b)
}

/// Sends one DDC/CI message (source 0x51, length byte, payload, checksum).
fn send(h: Handle, payload: &[u8]) -> bool {
    let mut msg = vec![0x51, 0x80 | payload.len() as u8];
    msg.extend_from_slice(payload);
    let chk = xor(HOST_TO_DISPLAY, &msg);
    msg.push(chk);
    file(h).write_all(&msg).is_ok()
}

/// Reads one reply and returns its payload (after the length byte), checking the checksum.
fn receive(h: Handle, want: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; want];
    let n = file(h).read(&mut buf).ok()?;
    if n < 3 {
        return None;
    }
    let len = (buf[1] & 0x7F) as usize;
    if 3 + len > n || len == 0 {
        return None;
    }
    // buf: [source, 0x80|len, payload (len bytes), checksum]
    if xor(REPLY_CHECKSUM_SEED, &buf[..2 + len]) != buf[2 + len] {
        return None;
    }
    Some(buf[2..2 + len].to_vec())
}

/// One attempt to read (current, max).
pub fn get(h: Handle, code: u8) -> Option<(u32, u32)> {
    if !send(h, &[0x01, code]) {
        return None;
    }
    thread::sleep(Duration::from_millis(40)); // the spec's minimum wait before the reply
    let p = receive(h, 11)?;
    // [0x02, result, code, type, maxH, maxL, curH, curL]
    if p.len() < 8 || p[0] != 0x02 || p[1] != 0x00 || p[2] != code {
        return None;
    }
    Some((((p[6] as u32) << 8) | p[7] as u32, ((p[4] as u32) << 8) | p[5] as u32))
}

/// One attempt to write.
pub fn set(h: Handle, code: u8, value: u32) -> bool {
    let ok = send(h, &[0x03, code, (value >> 8) as u8, value as u8]);
    thread::sleep(Duration::from_millis(50)); // the display needs time before the next command
    ok
}

pub fn capabilities(h: Handle) -> Option<String> {
    let mut text: Vec<u8> = Vec::new();
    let mut offset: u16 = 0;
    while text.len() < 4096 {
        if !send(h, &[0xF3, (offset >> 8) as u8, offset as u8]) {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
        let p = receive(h, 38)?;
        // [0xE3, offH, offL, data...]
        if p.len() < 3 || p[0] != 0xE3 {
            return None;
        }
        let data = &p[3..];
        if data.is_empty() {
            break;
        }
        text.extend_from_slice(data);
        offset += data.len() as u16;
    }
    Some(String::from_utf8_lossy(&text).trim_end_matches('\0').to_string())
}

pub fn release(h: Handle) {
    // SAFETY: the fd is closed exactly once, by dropping the File that owns it.
    drop(unsafe { File::from_raw_fd(h as i32) });
}

/// Why no monitor could be opened, when /dev/i2c-* exists but isn't accessible. For the status line.
pub fn hint() -> Option<String> {
    let mut any = false;
    for e in std::fs::read_dir("/dev").ok()?.flatten() {
        if e.file_name().to_string_lossy().starts_with("i2c-") {
            any = true;
            if OpenOptions::new().read(true).write(true).open(e.path()).is_ok() {
                return None;
            }
        }
    }
    Some(if any {
        "Can't open /dev/i2c-*: add your user to the 'i2c' group (then log in again) or add a udev rule.".into()
    } else {
        "No /dev/i2c-* devices: load the i2c-dev kernel module (sudo modprobe i2c-dev).".into()
    })
}

pub fn enumerate() -> Vec<Found> {
    let mut list = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return list };
    let mut entries: Vec<_> = dir.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let conn = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        // Connectors look like "card1-DP-1"; "card1" and "renderD128" have no status file.
        if std::fs::read_to_string(path.join("status")).map(|s| s.trim() != "connected").unwrap_or(true) {
            continue;
        }
        // The `ddc` link points at the i2c adapter of this connector (".../i2c-5").
        let Ok(target) = std::fs::read_link(path.join("ddc")) else { continue };
        let Some(bus) = target.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| n.starts_with("i2c-")) else { continue };
        let Ok(f) = OpenOptions::new().read(true).write(true).open(Path::new("/dev").join(&bus)) else { continue };
        // SAFETY: valid fd; selects the DDC/CI slave address for read/write on this fd.
        if unsafe { ioctl(f.as_raw_fd(), I2C_SLAVE, DDC_ADDR) } < 0 {
            continue;
        }
        let name = std::fs::read(path.join("edid")).ok().and_then(|b| crate::ddc::edid_monitor_name(&b)).unwrap_or_else(|| conn.clone());
        list.push(Found { handle: f.into_raw_fd() as isize, name, id: conn });
    }
    list
}
