//! Civil-time slots for the local schedule. Work from wall-clock minutes,
//! not a repeating 24-hour duration. A suspended machine never wakes for a
//! backup. At resume only the latest missed slot can become due.

use super::manager::invalid;
use crate::{SnapshotFrequency, SnapshotSchedule};
use std::{
    io,
    mem::MaybeUninit,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn now() -> io::Result<i64> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid())?
            .as_secs(),
    )
    .map_err(|_| invalid())
}

pub(super) struct Window {
    pub last: i64,
    pub next: i64,
    // An autumn clock change can produce one wall minute twice.
    pub key: i64,
}

fn local(at: i64) -> io::Result<libc::tm> {
    let mut result = MaybeUninit::<libc::tm>::uninit();
    // SAFETY: at is a live time_t and result is writable for exactly one tm.
    if unsafe { libc::localtime_r(&at, result.as_mut_ptr()) }.is_null() {
        return Err(invalid());
    }
    // SAFETY: localtime_r returned a non-null pointer into our initialized tm.
    Ok(unsafe { result.assume_init() })
}

fn instant(mut clock: libc::tm, delta: i64) -> io::Result<i64> {
    clock.tm_sec = 0;
    clock.tm_min += i32::try_from(delta).map_err(|_| invalid())?;
    // Let libc normalize dates and determine daylight saving time at the
    // target civil minute, which may differ from the current UTC offset.
    clock.tm_isdst = -1;
    // SAFETY: localtime_r supplied all fields. mktime normalizes excess
    // minutes on this private value and retains no borrow of its argument.
    let result = unsafe { libc::mktime(&mut clock) };
    if result < 0 {
        return Err(invalid());
    }
    Ok(result)
}

impl SnapshotSchedule {
    fn period(self) -> Option<(i64, i64)> {
        let daily = i64::from(self.hour) * 60 + i64::from(self.minute);
        match self.frequency {
            SnapshotFrequency::Disabled => None,
            SnapshotFrequency::Hourly => Some((60, i64::from(self.minute))),
            SnapshotFrequency::Daily => Some((1440, daily)),
            // 1970-01-01 was Thursday, ISO weekday four.
            SnapshotFrequency::Weekly => {
                Some((7 * 1440, (i64::from(self.weekday) - 4) * 1440 + daily))
            }
        }
    }

    pub(super) fn window(self, at: i64) -> io::Result<Option<Window>> {
        if !self.valid() {
            return Err(invalid());
        }
        let Some((period, offset)) = self.period() else {
            return Ok(None);
        };
        let current = local(at)?;
        let civil = at
            .checked_add(current.tm_gmtoff)
            .ok_or_else(invalid)?
            .div_euclid(60);
        let back = (civil - offset).rem_euclid(period);
        let mut key = civil - back;
        let mut last = instant(current, -back)?;
        let mut next = instant(current, period - back)?;
        // When a nominal time falls in the spring gap, some time zones
        // normalize it to a later minute. Never run it ahead of that time.
        if last > at {
            next = last;
            key -= period;
            last = instant(current, -back - period)?;
        }
        if next <= at {
            // The first occurrence of a repeated hour may already be past.
            // Skip that duplicate rather than returning an already-fired timer.
            next = instant(current, 2 * period - back)?;
        }
        if next <= at || last > at {
            return Err(invalid());
        }
        Ok(Some(Window { last, next, key }))
    }

    /// For Studio's local clock display. No I/O from the UI thread.
    pub fn next_run(&self) -> io::Result<Option<i64>> {
        Ok(self.window(now()?)?.map(|w| w.next))
    }
}
