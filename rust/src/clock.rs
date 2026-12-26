//! Local wall-clock time without a date/time dependency.

#[cfg(windows)]
mod imp {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }

    pub fn fields() -> (i32, u32, u32, u32) {
        let mut t = SystemTime::default();
        // SAFETY: valid out pointer.
        unsafe { GetLocalTime(&mut t) };
        (t.year as i32, t.month as u32, t.day as u32, t.hour as u32 * 3600 + t.minute as u32 * 60 + t.second as u32)
    }
}

#[cfg(not(windows))]
mod imp {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
        gmtoff: i64,
        zone: usize,
    }

    unsafe extern "C" {
        fn time(t: *mut i64) -> i64;
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }

    pub fn fields() -> (i32, u32, u32, u32) {
        let mut tm = Tm::default();
        // SAFETY: valid pointers; localtime_r is thread-safe.
        unsafe {
            let t = time(std::ptr::null_mut());
            localtime_r(&t, &mut tm);
        }
        (tm.year + 1900, tm.mon as u32 + 1, tm.mday as u32, (tm.hour * 3600 + tm.min * 60 + tm.sec) as u32)
    }
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = (if m <= 2 { y - 1 } else { y }) as i64;
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (day ordinal, seconds since local midnight)
pub fn local_now() -> (i64, u32) {
    let (y, m, d, secs) = imp::fields();
    (days_from_civil(y, m, d), secs)
}


#[cfg(test)]
mod tests {
    use super::days_from_civil;

    #[test]
    fn epoch_and_neighbours() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
    }

    #[test]
    fn leap_days_and_year_ends() {
        assert_eq!(days_from_civil(2024, 3, 1) - days_from_civil(2024, 2, 28), 2); // 2024 is a leap year
        assert_eq!(days_from_civil(2025, 3, 1) - days_from_civil(2025, 2, 28), 1);
        assert_eq!(days_from_civil(2027, 1, 1) - days_from_civil(2026, 12, 31), 1);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
    }
}
