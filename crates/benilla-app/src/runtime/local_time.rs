//! The wall clock in the player's own time zone, and the log lines' stamp off it.

/// A local wall-clock reading, the fields of the reference's `GetLocalTime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub(crate) year: u32,
    /// 1–12.
    pub(crate) month: u32,
    /// 1–31.
    pub(crate) day: u32,
    pub(crate) hour: u32,
    pub(crate) min: u32,
    pub(crate) sec: u32,
    pub(crate) milli: u32,
}

/// `M/D HH:MM:SS.mmm` of now, local time: the reference's log-line stamp
/// (`"%u/%u %02u:%02u:%02u.%03u  "`, from `GetLocalTime`).
pub(crate) fn stamp() -> String {
    let t = local_now();
    format!(
        "{}/{} {:02}:{:02}:{:02}.{:03}",
        t.month, t.day, t.hour, t.min, t.sec, t.milli
    )
}

/// Now, from the reference's `GetLocalTime`.
#[cfg(windows)]
pub(crate) fn local_now() -> LocalTime {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
    // SAFETY: `GetLocalTime` fully writes the out-param and reads nothing from it; zeroed is
    // valid for a struct of plain integers.
    let t = unsafe {
        let mut t = std::mem::zeroed::<SYSTEMTIME>();
        GetLocalTime(&mut t);
        t
    };
    LocalTime {
        year: t.wYear.into(),
        month: t.wMonth.into(),
        day: t.wDay.into(),
        hour: t.wHour.into(),
        min: t.wMinute.into(),
        sec: t.wSecond.into(),
        milli: t.wMilliseconds.into(),
    }
}

/// Now, in the process's time zone.
#[cfg(unix)]
pub(crate) fn local_now() -> LocalTime {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    LocalTime {
        milli: now.subsec_millis(),
        ..local_fields(now.as_secs() as i64)
    }
}

/// An epoch second's local fields, through `localtime_r`; UTC when that fails, which POSIX allows
/// only on `EOVERFLOW`, a year past `int`.
#[cfg(unix)]
fn local_fields(secs: i64) -> LocalTime {
    let time = secs as libc::time_t;
    // SAFETY: `localtime_r` fully writes the out-param and reads nothing from it; zeroed is valid
    // for its integers and its nullable zone-name pointer.
    let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        let c = benilla_ui::civil::from_unix(secs);
        return LocalTime {
            year: c.year as u32,
            month: c.month,
            day: c.day,
            hour: c.hour,
            min: c.min,
            sec: c.sec,
            milli: 0,
        };
    }
    LocalTime {
        year: (tm.tm_year + 1900) as u32,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        min: tm.tm_min as u32,
        sec: tm.tm_sec as u32,
        milli: 0,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use crate::runtime::local_state::test_env::{EnvGuard, ENV_LOCK};

    extern "C" {
        fn tzset();
    }

    /// Under a zone 5:45 east of UTC, the epoch reads 05:45, and 20:00 UTC is past local midnight.
    #[test]
    fn the_stamp_fields_follow_the_local_zone() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tz = EnvGuard::set("TZ", "NPT-05:45");
        // SAFETY: `tzset` rereads `TZ`; the lock keeps other env tests out.
        unsafe { tzset() };
        let fields = [super::local_fields(0), super::local_fields(72_000)]
            .map(|t| [t.year, t.month, t.day, t.hour, t.min, t.sec]);
        drop(tz);
        unsafe { tzset() };
        assert_eq!(fields, [[1970, 1, 1, 5, 45, 0], [1970, 1, 2, 1, 45, 0]]);
    }
}
