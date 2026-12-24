//! The clock on the wall.

/// The time here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// The minutes that this clock is ahead of UTC.
    pub ahead: i64,
}

impl Local {
    /// As `2026-01-31`.
    pub fn day_text(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// As `2026-01-31T23:59:58`.
    pub fn text(&self) -> String {
        let day = self.day_text();
        format!(
            "{day}T{:02}:{:02}:{:02}",
            self.hour, self.minute, self.second
        )
    }
}

#[cfg(unix)]
pub fn local() -> Local {
    // SAFETY: localtime_r writes into `tm` and keeps no pointer.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        ahead: tm.tm_gmtoff as i64 / 60,
    }
}

#[cfg(windows)]
pub fn local() -> Local {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // SAFETY: every pointer is to a value that lives here; a null zone is
    // the one of this computer.
    let (utc, t) = unsafe {
        let mut utc: FILETIME = std::mem::zeroed();
        let (mut then, mut t): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
        GetSystemTimeAsFileTime(&mut utc);
        FileTimeToSystemTime(&utc, &mut then);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &then, &mut t);
        (then, t)
    };
    let minutes = |t: &SYSTEMTIME| {
        days(t.wYear.into(), t.wMonth.into(), t.wDay.into()) * 1440
            + i64::from(t.wHour) * 60
            + i64::from(t.wMinute)
    };
    Local {
        year: t.wYear.into(),
        month: t.wMonth.into(),
        day: t.wDay.into(),
        hour: t.wHour.into(),
        minute: t.wMinute.into(),
        second: t.wSecond.into(),
        ahead: minutes(&t) - minutes(&utc),
    }
}

/// Days since a fixed day, by the calendar of today.
#[cfg_attr(not(windows), allow(dead_code))]
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let month = (month + 9) % 12;
    365 * year + year / 4 - year / 100 + year / 400 + (month * 306 + 5) / 10 + day
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_time_fits_the_time_of_the_world() {
        let l = local();
        let world = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            / 60;
        let here = (days(l.year.into(), l.month.into(), l.day.into()) - days(1970, 1, 1)) * 1440
            + i64::from(l.hour * 60 + l.minute);
        assert!((here - l.ahead - world).abs() <= 1, "{l:?}");
        assert_eq!(days(2024, 3, 1) - days(2024, 2, 28), 2);
        assert_eq!(days(2100, 3, 1) - days(2100, 2, 28), 1);
        assert_eq!(l.text().len(), 19);
    }
}
