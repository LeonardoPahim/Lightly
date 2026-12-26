//! Colors. On Windows they follow the light/dark setting and the system accent color; elsewhere the
//! light/dark hint comes from the window (GPUI reports the desktop's appearance) and the accent is fixed.

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(key: isize, sub: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
    }

    const HKCU: isize = 0x8000_0001u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    const RRF_RT_REG_BINARY: u32 = 0x8;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn reg_dword(path: &str, name: &str) -> Option<u32> {
        let (p, n) = (wide(path), wide(name));
        let mut v = 0u32;
        let mut len = 4u32;
        // SAFETY: the buffer is a u32 and `len` says so.
        let rc = unsafe { RegGetValueW(HKCU, p.as_ptr(), n.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut v as *mut u32).cast(), &mut len) };
        (rc == 0).then_some(v)
    }

    fn reg_binary(path: &str, name: &str) -> Option<Vec<u8>> {
        let (p, n) = (wide(path), wide(name));
        let mut buf = vec![0u8; 256];
        let mut len = buf.len() as u32;
        // SAFETY: buffer and length describe the same allocation.
        let rc = unsafe { RegGetValueW(HKCU, p.as_ptr(), n.as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if rc != 0 {
            return None;
        }
        buf.truncate(len as usize);
        Some(buf)
    }

    /// Apps' light/dark setting, if readable.
    pub fn dark() -> Option<bool> {
        reg_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme").map(|v| v == 0)
    }

    /// The system accent color as 0xRRGGBB: the lighter shade for dark backgrounds, the darker for light ones.
    pub fn accent(dark: bool) -> Option<u32> {
        let index = if dark { 1 } else { 4 };
        reg_binary(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent", "AccentPalette")
            .filter(|p| p.len() >= 32)
            .map(|p| ((p[index * 4] as u32) << 16) | ((p[index * 4 + 1] as u32) << 8) | p[index * 4 + 2] as u32)
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn dark() -> Option<bool> {
        None
    }
    pub fn accent(_dark: bool) -> Option<u32> {
        None
    }
}

/// Colors as 0xRRGGBB.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub back: u32,
    pub card: u32,
    pub border: u32,
    pub text: u32,
    pub sub_text: u32,
    pub track: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub on_accent: u32,
    pub chip: u32,
    pub chip_hover: u32,
    pub thumb: u32,
    pub red: u32,
    pub green: u32,
    pub blue: u32,
}

pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn saturation_and_lightness(c: u32) -> (f32, f32) {
    let (r, g, b) = (((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    let s = if mx == mn { 0.0 } else { (mx - mn) / (1.0 - (2.0 * l - 1.0).abs()) };
    (s, l)
}

impl Theme {
    /// `dark_hint` is used where the OS setting can't be read directly (everything but Windows).
    pub fn load(dark_hint: bool) -> Theme {
        let dark = sys::dark().unwrap_or(dark_hint);
        let mut t = if dark {
            Theme {
                dark,
                back: 0x202020,
                card: 0x2B2B2B,
                border: 0x3A3A3A,
                text: 0xFFFFFF,
                sub_text: 0xA8A8A8,
                track: 0x505050,
                chip: 0x343434,
                chip_hover: 0x3F3F3F,
                thumb: 0x454545,
                on_accent: 0x000000,
                red: 0xFF6B6B,
                green: 0x4CC38A,
                blue: 0x5EA2FF,
                accent: 0,
                accent_soft: 0,
            }
        } else {
            Theme {
                dark,
                back: 0xF3F3F3,
                card: 0xFFFFFF,
                border: 0xE5E5E5,
                text: 0x1B1B1B,
                sub_text: 0x5F5F5F,
                track: 0xD4D4D4,
                chip: 0xF7F7F7,
                chip_hover: 0xEDEDED,
                thumb: 0xFFFFFF,
                on_accent: 0xFFFFFF,
                red: 0xE5484D,
                green: 0x2F9E64,
                blue: 0x2F7FE0,
                accent: 0,
                accent_soft: 0,
            }
        };
        let fallback = if dark { 0x60CDFF } else { 0x005FB8 };
        let mut accent = sys::accent(dark).unwrap_or(fallback);
        // A gray/black system accent makes everything look disabled; use the default blue instead.
        let (s, l) = saturation_and_lightness(accent);
        if s < 0.25 || (l - 0.5).abs() > 0.4 {
            accent = fallback;
        }
        t.accent = accent;
        t.accent_soft = mix(t.card, accent, if dark { 0.22 } else { 0.12 });
        t
    }
}
