//! DDC/CI logic shared by every platform: the VCP tables, the capabilities parser, the write queue and
//! the global bus lock. The per-OS part (talking to the monitor) is the `sys` module.
//! All traffic goes through one global lock: talking to two displays at once makes some of them drop requests,
//! and measured no faster (the graphics driver queues the requests anyway). A read takes about 60 ms, nearly all
//! of it waiting the protocol requires, so the way to be fast is to read less and to read what matters first.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::sys;

/// VCP feature codes the app handles. `SDR_WHITE` and `HDR_LEVEL` are pseudo codes (not real VCP features).
pub mod vcp {
    pub const BRIGHTNESS: u8 = 0x10;
    pub const CONTRAST: u8 = 0x12;
    pub const COLOR_PRESET: u8 = 0x14;
    pub const RED: u8 = 0x16;
    pub const GREEN: u8 = 0x18;
    pub const BLUE: u8 = 0x1A;
    pub const INPUT: u8 = 0x60;
    pub const TECHNOLOGY: u8 = 0xB6;
    pub const PICTURE_MODE: u8 = 0xDC;
    pub const SDR_WHITE: u8 = 0xFF;
    pub const HDR_LEVEL: u8 = 0xFE;

    pub const ALL: [u8; 8] = [BRIGHTNESS, CONTRAST, INPUT, COLOR_PRESET, RED, GREEN, BLUE, PICTURE_MODE];

    pub fn label(code: u8) -> String {
        match code {
            BRIGHTNESS => "Brightness".into(),
            CONTRAST => "Contrast".into(),
            COLOR_PRESET => "Color preset".into(),
            RED => "Red".into(),
            GREEN => "Green".into(),
            BLUE => "Blue".into(),
            INPUT => "Input source".into(),
            PICTURE_MODE => "Picture mode".into(),
            SDR_WHITE => "SDR level".into(),
            HDR_LEVEL => "HDR level".into(),
            c => format!("0x{c:02X}"),
        }
    }

    pub fn input_name(v: u32) -> Option<&'static str> {
        Some(match v {
            0x01 => "VGA 1",
            0x02 => "VGA 2",
            0x03 => "DVI 1",
            0x04 => "DVI 2",
            0x05 => "Composite 1",
            0x06 => "Composite 2",
            0x07 => "S-Video 1",
            0x08 => "S-Video 2",
            0x0C => "Component 1",
            0x0D => "Component 2",
            0x0E => "Component 3",
            0x0F => "DisplayPort 1",
            0x10 => "DisplayPort 2",
            0x11 => "HDMI 1",
            0x12 => "HDMI 2",
            0x1B => "USB-C",
            _ => return None,
        })
    }

    pub const FALLBACK_INPUTS: [u32; 4] = [0x0F, 0x10, 0x11, 0x12];

    pub fn preset_name(v: u32) -> Option<&'static str> {
        Some(match v {
            0x01 => "sRGB",
            0x02 => "Native",
            0x03 => "4000K",
            0x04 => "5000K",
            0x05 => "6500K",
            0x06 => "7500K",
            0x07 => "8200K",
            0x08 => "9300K",
            0x09 => "10000K",
            0x0A => "11500K",
            0x0B => "User 1",
            0x0C => "User 2",
            0x0D => "User 3",
            _ => return None,
        })
    }

    /// Approximate white point (0xRRGGBB) of a color-temperature preset, shown as a dot on its chip.
    pub fn preset_swatch(v: u32) -> Option<u32> {
        Some(match v {
            0x03 => 0xFFC98A,
            0x04 => 0xFFE0BD,
            0x05 => 0xFFF6EC,
            0x06 => 0xEEF2FF,
            0x07 => 0xE0E9FF,
            0x08 => 0xCFDDFF,
            0x09 => 0xC4D5FF,
            0x0A => 0xB8CCFF,
            _ => return None,
        })
    }

    pub fn mode_name(v: u32) -> Option<&'static str> {
        Some(match v {
            0x00 => "Standard",
            0x01 => "Productivity",
            0x02 => "Mixed",
            0x03 => "Movie",
            0x04 => "User",
            0x05 => "Games",
            0x06 => "Sports",
            0x07 => "Professional",
            0x08 => "Standard (mid power)",
            0x09 => "Standard (low power)",
            0x0A => "Demo",
            0xF0 => "Dynamic contrast",
            _ => return None,
        })
    }
}

static DDC_LOCK: Mutex<()> = Mutex::new(());

/// In-process lock plus the cross-process one (tray process and window process share the bus).
struct DdcGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>, #[allow(dead_code)] sys::ProcessLock);

fn ddc_lock() -> DdcGuard {
    let g = DDC_LOCK.lock().unwrap();
    DdcGuard(g, sys::process_lock())
}

/// Writes waiting for the bus. Reads let them go first, so a slider responds while a page is still loading.
static WAITING_WRITES: AtomicUsize = AtomicUsize::new(0);

fn ddc_lock_for_write() -> DdcGuard {
    WAITING_WRITES.fetch_add(1, Ordering::AcqRel);
    let g = ddc_lock();
    WAITING_WRITES.fetch_sub(1, Ordering::AcqRel);
    g
}

fn ddc_lock_for_read() -> DdcGuard {
    while WAITING_WRITES.load(Ordering::Acquire) > 0 {
        thread::sleep(Duration::from_millis(2));
    }
    ddc_lock()
}

/// One physical monitor. Cheap to clone: clones share the handle and the write queue.
#[derive(Clone)]
pub struct Monitor {
    inner: Arc<Inner>,
    pub name: String,
}

struct Inner {
    handle: Mutex<Option<sys::Handle>>,
    id: String,
    pending: Mutex<BTreeMap<u8, u32>>,
    draining: AtomicBool,
    on_failed: Mutex<Option<Arc<dyn Fn(u8) + Send + Sync>>>,
}

/// On-disk cache of what never changes for a monitor: the capabilities string (`caps.txt`) and the display
/// technology (`tech.txt`), next to the schedule, one `name<TAB>value` per line. `hdrlock.txt` lists the monitors
/// that were seen ignoring brightness changes while HDR is on.
pub mod cache {
    use std::collections::BTreeMap;

    pub const CAPS: &str = "caps.txt";
    pub const TECH: &str = "tech.txt";
    pub const HDR_LOCK: &str = "hdrlock.txt";

    fn path(file: &str) -> std::path::PathBuf {
        crate::schedule::config_dir().join(file)
    }

    fn read(file: &str) -> BTreeMap<String, String> {
        let text = crate::schedule::read_small(&path(file)).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    pub fn get(file: &str, name: &str) -> Option<String> {
        read(file).remove(name)
    }

    pub fn put(file: &str, name: &str, text: &str) {
        let mut all = read(file);
        all.insert(name.to_string(), text.replace(['\t', '\r', '\n'], " "));
        let out: String = all.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
        let _ = std::fs::create_dir_all(crate::schedule::config_dir());
        let _ = std::fs::write(path(file), out);
    }

    pub fn clear() {
        let _ = std::fs::remove_file(path(CAPS));
        let _ = std::fs::remove_file(path(TECH));
        let _ = std::fs::remove_file(path(HDR_LOCK));
    }
}

/// Drops the cached capabilities, technology and HDR lock so the next read asks the monitors again (Refresh button / tray item).
pub fn forget_caps() {
    cache::clear();
}

pub struct Caps {
    /// code -> listed values, from the `vcp(...)` section of the capabilities string.
    pub map: HashMap<u8, Vec<u32>>,
}

impl Monitor {
    /// Platform identifier of the display: the GDI device name on Windows, the DRM connector on Linux.
    pub fn id(&self) -> &str {
        &self.inner.id
    }

    pub fn on_set_failed(&self, f: impl Fn(u8) + Send + Sync + 'static) {
        *self.inner.on_failed.lock().unwrap() = Some(Arc::new(f));
    }

    fn handle(&self) -> Option<sys::Handle> {
        *self.inner.handle.lock().unwrap()
    }

    /// Reads (current, max); retries a few times because DDC reads fail sporadically.
    pub fn get(&self, code: u8) -> Option<(u32, u32)> {
        self.get_tries(code, 3)
    }

    /// `get` with a chosen number of attempts: one is enough for a code the monitor doesn't claim to support.
    pub fn get_tries(&self, code: u8, tries: u32) -> Option<(u32, u32)> {
        let _g = ddc_lock_for_read();
        for i in 0..tries {
            if i > 0 {
                thread::sleep(Duration::from_millis(40));
            }
            if let Some(v) = sys::get(self.handle()?, code) {
                return Some(v);
            }
        }
        None
    }

    /// Writes one value now (blocking, with retries). Use `enqueue` for slider drags.
    pub fn set(&self, code: u8, value: u32) -> bool {
        if code == vcp::SDR_WHITE {
            // Goes through the OS, not DDC: no lock and no retries needed.
            return crate::hdr::find(&self.inner.id).is_some_and(|t| crate::hdr::set_percent(&t, value as i32));
        }
        if code == vcp::HDR_LEVEL {
            return crate::hdr_level::set(&self.inner.id, &self.name, value as i32);
        }
        let _g = ddc_lock_for_write();
        for _ in 0..3 {
            let Some(h) = self.handle() else { return false };
            if sys::set(h, code, value) {
                return true;
            }
            thread::sleep(Duration::from_millis(40));
        }
        false
    }

    /// Queues a write; while a slider is dragged only the latest value per code is sent.
    pub fn enqueue(&self, code: u8, value: u32) {
        self.inner.pending.lock().unwrap().insert(code, value);
        if self.inner.draining.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || me.drain());
    }

    fn drain(&self) {
        loop {
            let next = {
                let mut p = self.inner.pending.lock().unwrap();
                match p.pop_first() {
                    Some(e) => e,
                    None => {
                        // Cleared while still holding the queue lock, so a concurrent enqueue either
                        // sees its entry popped here or sees draining == false and starts a new drain.
                        self.inner.draining.store(false, Ordering::Release);
                        return;
                    }
                }
            };
            if !self.set(next.0, next.1) {
                let cb = self.inner.on_failed.lock().unwrap().clone();
                if let Some(cb) = cb {
                    cb(next.0);
                }
            }
        }
    }

    /// The monitor's capabilities. The string never changes for a given monitor but takes seconds to read
    /// over DDC/CI, so it is cached on disk by name; Refresh (`forget_caps`) drops the cache.
    pub fn load_caps(&self) -> Caps {
        if let Some(text) = cache::get(cache::CAPS, &self.name) {
            return Caps { map: parse_vcp(&text) };
        }
        let _g = ddc_lock();
        let text = self.handle().and_then(sys::capabilities).unwrap_or_default();
        let map = parse_vcp(&text);
        if !map.is_empty() {
            cache::put(cache::CAPS, &self.name, &text);
        }
        Caps { map }
    }

    /// Display technology (MCCS VCP 0xB6): 3 TFT, 4 LCD, 5 plasma, 6 OLED, ... None when the monitor does not answer.
    pub fn technology(&self) -> Option<u32> {
        if let Some(t) = cache::get(cache::TECH, &self.name).and_then(|t| t.parse().ok()) {
            return Some(t);
        }
        let t = self.get(vcp::TECHNOLOGY).map(|(cur, _)| cur & 0xFF)?;
        let _g = ddc_lock(); // also keeps the two processes from rewriting the cache file at once
        cache::put(cache::TECH, &self.name, &t.to_string());
        Some(t)
    }

    /// True when this monitor was seen ignoring brightness changes in HDR. Only meaningful while HDR is on.
    pub fn hdr_locks_brightness(&self) -> bool {
        cache::get(cache::HDR_LOCK, &self.name).is_some()
    }

    /// Checks whether a brightness change made in HDR was ignored: the monitor accepts the command without an error
    /// but keeps reporting `before`. Blocks for about a second; remembers a lock it finds.
    pub fn detect_hdr_lock(&self, before: u32, wanted: u32) -> bool {
        for _ in 0..2 {
            // Read twice, apart, so a monitor that is only slow to report the new value isn't called locked.
            thread::sleep(Duration::from_millis(500));
            if !self.get(vcp::BRIGHTNESS).is_some_and(|(now, _)| change_ignored(before, wanted, now)) {
                return false;
            }
        }
        // HDR may have been switched off meanwhile; the lock is only about HDR.
        if self.read_sdr().is_none() {
            return false;
        }
        let _g = ddc_lock();
        cache::put(cache::HDR_LOCK, &self.name, "1");
        true
    }

    /// SDR content brightness (0-100) while HDR is on, or None when this display isn't in HDR.
    pub fn read_sdr(&self) -> Option<i32> {
        let t = crate::hdr::find(&self.inner.id)?;
        if !crate::hdr::is_active(&t) {
            return None;
        }
        let p = crate::hdr::get_percent(&t);
        (p >= 0).then_some(p)
    }

    fn release(&self) {
        let _g = ddc_lock();
        if let Some(h) = self.inner.handle.lock().unwrap().take() {
            sys::release(h);
        }
    }
}

fn change_ignored(before: u32, wanted: u32, now: u32) -> bool {
    wanted != before && now == before
}

/// Owns the handles of one enumeration; releases them on drop.
pub struct MonitorSet(pub Vec<Monitor>);

impl Drop for MonitorSet {
    fn drop(&mut self) {
        for m in &self.0 {
            m.release();
        }
    }
}

/// Parses "vcp(10 12 14(05 06 08) 60(0F 11 12))". Some monitors omit spaces ("vcp(021012...)"),
/// so every hex token is read as 2-digit pairs.
pub fn parse_vcp(caps: &str) -> HashMap<u8, Vec<u32>> {
    let mut map: HashMap<u8, Vec<u32>> = HashMap::new();
    let lower = caps.to_ascii_lowercase();
    let Some(start) = lower.find("vcp(") else { return map };
    let b = caps.as_bytes();
    let (mut i, mut depth, mut last): (usize, i32, Option<u8>) = (start + 4, 1, None);
    while i < b.len() && depth > 0 {
        let c = b[i];
        if c == b'(' {
            depth += 1;
            i += 1;
        } else if c == b')' {
            depth -= 1;
            i += 1;
        } else if !c.is_ascii_hexdigit() {
            i += 1;
        } else {
            let s = i;
            while i < b.len() && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            let mut p = s;
            while p + 1 < i {
                let v = u8::from_str_radix(&caps[p..p + 2], 16).unwrap_or(0);
                if depth == 1 {
                    last = Some(v);
                    map.entry(v).or_default();
                } else if depth == 2 {
                    if let Some(l) = last {
                        let list = map.entry(l).or_default();
                        if !list.contains(&(v as u32)) {
                            list.push(v as u32);
                        }
                    }
                }
                p += 2;
            }
        }
    }
    map
}

/// The monitor name descriptor (tag 0xFC) of an EDID block, e.g. "VG279QM".
pub fn edid_monitor_name(edid: &[u8]) -> Option<String> {
    if edid.len() < 128 {
        return None;
    }
    for o in [54usize, 72, 90, 108] {
        if edid[o] != 0 || edid[o + 1] != 0 || edid[o + 3] != 0xFC {
            continue;
        }
        let s: String = edid[o + 5..o + 18].iter().take_while(|&&c| c != b'\n').map(|&c| c as char).collect();
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

/// Monitor names come from the monitor itself (EDID) and become keys in the config files and labels in the UI:
/// drop control characters (a tab or line break would corrupt the files) and cap the length.
fn sanitize_name(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(64).collect();
    let t = t.trim();
    if t.is_empty() { "Monitor".into() } else { t.to_string() }
}

/// Why no monitor could be opened (Linux: missing i2c permissions / module), for the status line.
pub fn hint() -> Option<String> {
    sys::hint()
}

/// Opens every physical monitor. On Windows the first handles a process opens can be dead for some displays
/// (seen on the Gigabyte M34WQ); opening and closing one set first avoids that.
pub fn enumerate() -> MonitorSet {
    static WARMED: AtomicBool = AtomicBool::new(false);
    if !WARMED.swap(true, Ordering::AcqRel) {
        drop(build_set());
    }
    build_set()
}

fn build_set() -> MonitorSet {
    let mut list: Vec<Monitor> = sys::enumerate()
        .into_iter()
        .map(|f| Monitor {
            name: sanitize_name(&f.name),
            inner: Arc::new(Inner {
                handle: Mutex::new(Some(f.handle)),
                id: f.id,
                pending: Mutex::new(BTreeMap::new()),
                draining: AtomicBool::new(false),
                on_failed: Mutex::new(None),
            }),
        })
        .collect();

    // Two identical models get numbered so they can be told apart.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for m in &list {
        *seen.entry(m.name.clone()).or_default() += 1;
    }
    let mut n: HashMap<String, usize> = HashMap::new();
    for m in &mut list {
        if seen[&m.name] < 2 {
            continue;
        }
        let base = m.name.clone();
        let k = n.entry(base.clone()).or_default();
        *k += 1;
        m.name = format!("{base} ({k})");
    }
    MonitorSet(list)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_capabilities_string() {
        let m = parse_vcp("(prot(monitor)type(lcd)model(X)cmds(01 02)vcp(10 12 14(05 06 08) 60(0F 11 12))mccs_ver(2.2))");
        assert!(m.contains_key(&0x10) && m.contains_key(&0x12));
        assert_eq!(m[&0x14], vec![5, 6, 8]);
        assert_eq!(m[&0x60], vec![0x0F, 0x11, 0x12]);
    }

    #[test]
    fn parses_a_string_without_spaces() {
        let m = parse_vcp("vcp(021012 14(0508))");
        assert!(m.contains_key(&0x02) && m.contains_key(&0x10) && m.contains_key(&0x12));
        assert_eq!(m[&0x14], vec![5, 8]);
    }

    #[test]
    fn only_an_unchanged_reading_counts_as_ignored() {
        assert!(change_ignored(75, 30, 75));
        assert!(!change_ignored(75, 30, 30));
        assert!(!change_ignored(75, 30, 40)); // rounded or still moving
        assert!(!change_ignored(75, 75, 75)); // nothing was asked for
    }

    #[test]
    fn no_vcp_section_gives_an_empty_map() {
        assert!(parse_vcp("(prot(monitor))").is_empty());
    }

    #[test]
    fn reads_the_monitor_name_from_an_edid() {
        let mut edid = vec![0u8; 128];
        edid[54..59].copy_from_slice(&[0, 0, 0, 0xFC, 0]);
        edid[59..66].copy_from_slice(b"VG279QM");
        edid[66] = b'\n';
        assert_eq!(edid_monitor_name(&edid).as_deref(), Some("VG279QM"));
        assert_eq!(edid_monitor_name(&[0u8; 64]), None);
    }
}

/// Hostile-input tests: everything below is data a monitor, a dock or a file could hand us.
#[cfg(test)]
mod hostile_input_tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn capabilities_parser_survives_random_and_adversarial_strings() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        // Random bytes interpreted lossily (includes multi-byte UTF-8, NULs, huge digits).
        for _ in 0..20_000 {
            let len = (rng.next() % 300) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let _ = parse_vcp(&String::from_utf8_lossy(&bytes));
        }
        // Strings built from the parser's own alphabet reach the interesting branches far more often.
        let alphabet = b"vcp()0123456789abcdefABCDEF \n\xff";
        for _ in 0..20_000 {
            let len = (rng.next() % 400) as usize;
            let mut s: Vec<u8> = b"vcp(".to_vec();
            s.extend((0..len).map(|_| alphabet[(rng.next() % alphabet.len() as u64) as usize]));
            let _ = parse_vcp(&String::from_utf8_lossy(&s));
        }
        // Deep nesting and one enormous hex run.
        let _ = parse_vcp(&format!("vcp({}", "(".repeat(200_000)));
        let _ = parse_vcp(&format!("vcp({})", "AB".repeat(200_000)));
        let _ = parse_vcp("vcp(");
        let _ = parse_vcp("vcp(é10ü(é))");
    }

    #[test]
    fn capabilities_parser_output_is_bounded() {
        let big = format!("vcp({})", (0..=255u32).map(|i| format!("{i:02X}({})", "01 02 03 FF ")).collect::<Vec<_>>().join(" "));
        let m = parse_vcp(&big);
        assert!(m.len() <= 256);
        assert!(m.values().all(|v| v.len() <= 256));
    }

    #[test]
    fn edid_parser_survives_random_blocks() {
        let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
        for _ in 0..50_000 {
            let len = (rng.next() % 400) as usize;
            let mut edid: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            // Plant name descriptors at the real offsets so the name branch runs.
            if len >= 128 {
                for o in [54usize, 72, 90, 108] {
                    if rng.next() % 2 == 0 {
                        edid[o..o + 4].copy_from_slice(&[0, 0, 0, 0xFC]);
                    }
                }
            }
            let _ = edid_monitor_name(&edid);
        }
    }

    #[test]
    fn hostile_monitor_names_cannot_inject_into_config_files() {
        assert_eq!(sanitize_name("VG279QM"), "VG279QM");
        assert_eq!(sanitize_name("AW\t3426\nDW\r\u{0}\u{7f}"), "AW3426DW");
        assert_eq!(sanitize_name("\t\n"), "Monitor");
        assert_eq!(sanitize_name(&"A".repeat(10_000)).len(), 64);
        let mut edid = vec![0u8; 128];
        edid[54..59].copy_from_slice(&[0, 0, 0, 0xFC, 0]);
        let payload = b"X\tvcp(10)\ty\r\0\0\0\0";
        edid[59..72].copy_from_slice(&payload[..13]);
        let name = sanitize_name(&edid_monitor_name(&edid).unwrap_or_default());
        assert!(!name.contains(['\t', '\n', '\r', '\0']));
    }
}
