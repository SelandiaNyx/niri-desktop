//! Epoch/byte formatting, independent display-timezone resolution, and Gregorian calendar math.
//!
//! - **What this file owns**: `now_epoch_ms`, `format_bytes_human`, in-process clock timezone
//!   override helpers (`set_clock_timezone_override`, `current_clock_timezone_override`,
//!   `active_display_timezone`, `format_unix_hhmm`, `local_clock_parts`), localized weekday/month
//!   labels, and Sakamoto/42-cell Monday-first calendar grid builders.
//! - **Explicitly does NOT touch**: Never mutates the process `TZ` environment variable so spawned
//!   child applications always inherit the live OS timezone.

use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::UiLocale;
use niridesk_sys::{is_valid_iana_timezone, read_system_timezone};

/// Current UNIX epoch timestamp in milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Format byte size cleanly with attached unit (`412B`, `14.2KiB`, `2.00MiB`)
/// so both `ZhCn` and `EnUs` copy validators treat it as a valid numeric measurement token.
pub fn format_bytes_human(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KiB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.2}MiB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

/// Prepared before GTK startup or by the storage worker. A single rail
/// reflow may read the clock for GTK and Stage several times. Never resolve
/// /etc/localtime or stat zoneinfo files in those projection functions.
#[derive(Clone)]
pub(crate) struct ClockZone {
    pub selected: Option<String>,
    zone: glib::TimeZone,
}

impl ClockZone {
    pub(crate) fn system() -> Self {
        let system = read_system_timezone();
        let zone = if is_valid_iana_timezone(&system) {
            glib::TimeZone::new(Some(&system))
        } else {
            glib::TimeZone::local()
        };
        Self {
            selected: None,
            zone,
        }
    }

    pub(crate) fn custom(name: &str) -> Option<Self> {
        // The validator rejects control characters and invisible whitespace
        // before allowing plain ASCII spaces around an IANA identifier.
        if !is_valid_iana_timezone(name) {
            return None;
        }
        let name = name.trim_matches(' ');
        Some(Self {
            selected: Some(name.to_owned()),
            zone: glib::TimeZone::new(Some(name)),
        })
    }

    pub(crate) fn install(self) -> bool {
        let Ok(mut guard) = clock_tz_slot().write() else {
            return false;
        };
        let changed = guard.as_ref().is_none_or(|previous| {
            previous.selected != self.selected
                || previous.zone.identifier() != self.zone.identifier()
        });
        *guard = Some(self);
        changed
    }
}

static CLOCK_TZ_OVERRIDE: OnceLock<RwLock<Option<ClockZone>>> = OnceLock::new();

fn clock_tz_slot() -> &'static RwLock<Option<ClockZone>> {
    CLOCK_TZ_OVERRIDE.get_or_init(|| RwLock::new(None))
}

/// Update the in-process clock display timezone override (`None` = follow live OS timezone).
/// Does NOT touch the process `TZ` environment variable so spawned child apps always inherit OS time.
pub fn set_clock_timezone_override(tz: Option<String>) {
    tz.as_deref()
        .and_then(ClockZone::custom)
        .unwrap_or_else(ClockZone::system)
        .install();
}

/// Return the active independent clock timezone override, or `None` when synced with OS timezone.
pub fn current_clock_timezone_override() -> Option<String> {
    clock_tz_slot()
        .read()
        .ok()
        .and_then(|g| g.as_ref()?.selected.clone())
}

/// Resolve the active `glib::TimeZone` for status-bar clock, calendar drawer, and notification timestamps.
/// The existing calendar tick refreshes system timezones on the storage
/// worker. Until the first clock projection exists, UTC needs no zone file.
pub fn active_display_timezone() -> glib::TimeZone {
    clock_tz_slot()
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|clock| clock.zone.clone()))
        .unwrap_or_else(glib::TimeZone::utc)
}

/// Format a Unix timestamp in seconds as `HH:MM` in the active desktop clock display timezone.
pub fn format_unix_hhmm(unix_secs: i64) -> Option<String> {
    let utc = glib::DateTime::from_unix_utc(unix_secs).ok()?;
    let tz = active_display_timezone();
    let local = utc.to_timezone(&tz).ok()?;
    Some(format!("{:02}:{:02}", local.hour(), local.minute()))
}

/// Return current display-timezone `(year, month 1..=12, day 1..=31, weekday 1=Mon..=7=Sun, hour 0..=23, minute 0..=59)`.
pub fn local_clock_parts() -> (i32, i32, i32, i32, i32, i32) {
    let tz = active_display_timezone();
    if let Ok(dt) = glib::DateTime::now(&tz) {
        let (y, m, d) = dt.ymd();
        return (y, m, d, dt.day_of_week(), dt.hour(), dt.minute());
    }
    if let Ok(dt) = glib::DateTime::now_local() {
        let (y, m, d) = dt.ymd();
        return (y, m, d, dt.day_of_week(), dt.hour(), dt.minute());
    }
    (2026, 12, 7, 1, 10, 0)
}

/// Localized Chinese weekday short label (`周一`..`周日`).
pub const fn weekday_zh_short(iso_dow_1_to_7: i32) -> &'static str {
    match iso_dow_1_to_7 {
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        6 => "周六",
        _ => "周日",
    }
}

/// Localized English weekday short label (`Mon`..`Sun`).
pub const fn weekday_en_short(iso_dow_1_to_7: i32) -> &'static str {
    match iso_dow_1_to_7 {
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        6 => "Sat",
        _ => "Sun",
    }
}

/// Strict single-language weekday short label for `locale`.
pub const fn weekday_short(iso_dow_1_to_7: i32, locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => weekday_zh_short(iso_dow_1_to_7),
        UiLocale::EnUs => weekday_en_short(iso_dow_1_to_7),
    }
}

/// Localized English month short label (`Jan`..`Dec`).
pub const fn month_en_short(month_1_to_12: i32) -> &'static str {
    match month_1_to_12 {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

/// Number of days in Gregorian `(year, month)` where `month` is `1..=12`.
pub const fn days_in_month(year: i32, month: i32) -> u8 {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 30,
    }
}

/// Sakamoto's algorithm returning ISO weekday `1` (`Mon`) .. `7` (`Sun`) for any Gregorian date.
pub const fn iso_weekday(year: i32, month: i32, day: i32) -> u8 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let m = if month < 1 {
        1
    } else if month > 12 {
        12
    } else {
        month
    };
    let y = if m < 3 { year - 1 } else { year };
    let sun0 = (y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + day).rem_euclid(7);
    if sun0 == 0 { 7 } else { sun0 as u8 }
}

/// Step `(year, month)` by `delta_months` (`-1` or `+1`).
pub const fn step_year_month(year: i32, month: i32, delta_months: i32) -> (i32, i32) {
    let total = year * 12 + (month - 1) + delta_months;
    let new_year = total.div_euclid(12);
    let new_month = total.rem_euclid(12) + 1;
    (new_year, new_month)
}

/// Step `(year, month, day)` by `delta_days` (`-1` or `+1`) across month boundaries cleanly.
pub fn step_calendar_day(year: i32, month: i32, day: u8, delta_days: i32) -> (i32, i32, u8) {
    let cur_max = days_in_month(year, month);
    let clamped_d = i32::from(day.clamp(1, cur_max));
    let next = clamped_d + delta_days;
    if next >= 1 && next <= i32::from(cur_max) {
        (year, month, next as u8)
    } else if next < 1 {
        let (py, pm) = step_year_month(year, month, -1);
        let pmax = days_in_month(py, pm);
        let pd = (i32::from(pmax) + next).clamp(1, i32::from(pmax)) as u8;
        (py, pm, pd)
    } else {
        let (ny, nm) = step_year_month(year, month, 1);
        let nmax = days_in_month(ny, nm);
        let nd = (next - i32::from(cur_max)).clamp(1, i32::from(nmax)) as u8;
        (ny, nm, nd)
    }
}

/// Cell descriptor for a 6×7 (42-cell) Monday-first monthly calendar grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarCell {
    pub year: i32,
    pub month: i32,
    pub day: u8,
    pub in_current_month: bool,
}

/// Build a 42-day Monday-first calendar grid for `(year, month)`.
pub fn build_month_calendar_grid(year: i32, month: i32) -> [CalendarCell; 42] {
    let first_dow = iso_weekday(year, month, 1);
    let leading_prev = (first_dow - 1) as usize;
    let (prev_y, prev_m) = step_year_month(year, month, -1);
    let (next_y, next_m) = step_year_month(year, month, 1);
    let prev_days = days_in_month(prev_y, prev_m);
    let cur_days = days_in_month(year, month);

    let mut cells = [CalendarCell {
        year,
        month,
        day: 1,
        in_current_month: true,
    }; 42];

    for (idx, cell) in cells.iter_mut().enumerate() {
        if idx < leading_prev {
            let d = prev_days - (leading_prev - 1 - idx) as u8;
            *cell = CalendarCell {
                year: prev_y,
                month: prev_m,
                day: d,
                in_current_month: false,
            };
        } else if idx < leading_prev + (cur_days as usize) {
            let d = (idx - leading_prev + 1) as u8;
            *cell = CalendarCell {
                year,
                month,
                day: d,
                in_current_month: true,
            };
        } else {
            let d = (idx - leading_prev - (cur_days as usize) + 1) as u8;
            *cell = CalendarCell {
                year: next_y,
                month: next_m,
                day: d,
                in_current_month: false,
            };
        }
    }

    cells
}
