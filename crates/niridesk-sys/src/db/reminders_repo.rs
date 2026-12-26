//! Calendar timed reminders repository (`calendar_reminders`) with atomic due-reminder claiming.
//!
//! Does NOT own lunar/solar date math (`lunar_calendar.rs`) or desktop toast dispatching.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{StateStore, StoreError, invalid_input, sanitize_single_line_text};

const MAX_REMINDER_TITLE_CHARS: usize = 120;

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Strictly validate `YYYY-MM-DD` using ASCII digits only and calendar day bounds.
fn parse_strict_date_ymd(raw: &str) -> Option<String> {
    let t = raw.trim();
    let b = t.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, &ch)| i == 4 || i == 7 || ch.is_ascii_digit())
    {
        return None;
    }
    let year: i32 = t[0..4].parse().ok()?;
    let month: u8 = t[5..7].parse().ok()?;
    let day: u8 = t[8..10].parse().ok()?;
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Strictly validate `HH:MM` (24-hour) using ASCII digits only (rejecting `"+5:+0"`).
fn parse_strict_time_hhmm(raw: &str) -> Option<String> {
    let t = raw.trim();
    let b = t.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, &ch)| i == 2 || ch.is_ascii_digit())
    {
        return None;
    }
    let hh: u8 = t[0..2].parse().ok()?;
    let mm: u8 = t[3..5].parse().ok()?;
    if hh < 24 && mm < 60 {
        Some(format!("{hh:02}:{mm:02}"))
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarReminderRow {
    pub id: i64,
    /// Calendar date in `YYYY-MM-DD` format.
    pub date_ymd: String,
    /// Optional local reminder time in `HH:MM` 24-hour format (`None` = all-day task).
    pub time_hhmm: Option<String>,
    pub title: String,
    pub done: bool,
    pub notified: bool,
    pub created_at_ms: i64,
}

impl StateStore {
    /// Insert a new calendar reminder for `date_ymd` (`YYYY-MM-DD`) and optional `HH:MM` time.
    pub fn add_calendar_reminder(
        &self,
        date_ymd: &str,
        time_hhmm: Option<&str>,
        title: &str,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let clean_date = parse_strict_date_ymd(date_ymd)
            .ok_or_else(|| invalid_input("reminder date must be valid YYYY-MM-DD"))?;
        let clean_title = sanitize_single_line_text(title, MAX_REMINDER_TITLE_CHARS);
        if clean_title.is_empty() {
            return Err(invalid_input("reminder title cannot be empty"));
        }
        let clean_time = time_hhmm.and_then(parse_strict_time_hhmm);
        self.conn.execute(
            "INSERT INTO calendar_reminders (date_ymd, time_hhmm, title, done, notified, created_at_ms)
             VALUES (?1, ?2, ?3, 0, 0, ?4)",
            params![clean_date, clean_time, clean_title, now_ms],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// List all reminders for a single date (`YYYY-MM-DD`), undone first then chronological.
    pub fn list_calendar_reminders_for_date(
        &self,
        date_ymd: &str,
    ) -> Result<Vec<CalendarReminderRow>, StoreError> {
        let Some(clean_date) = parse_strict_date_ymd(date_ymd) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, date_ymd, time_hhmm, title, done, notified, created_at_ms
             FROM calendar_reminders
             WHERE date_ymd = ?1
             ORDER BY done ASC, COALESCE(time_hhmm, '99:99') ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![clean_date], |row| {
            Ok(CalendarReminderRow {
                id: row.get(0)?,
                date_ymd: row.get(1)?,
                time_hhmm: row.get(2)?,
                title: row.get(3)?,
                done: row.get::<_, i64>(4)? != 0,
                notified: row.get::<_, i64>(5)? != 0,
                created_at_ms: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Summarize reminder counts per day-of-month (`day -> (pending_count, total_count)`) for `year`/`month`.
    pub fn list_calendar_reminder_counts_for_month(
        &self,
        year: i32,
        month: i32,
    ) -> Result<HashMap<u8, (usize, usize)>, StoreError> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return Ok(HashMap::new());
        }
        let prefix = format!("{year:04}-{month:02}-%");
        let mut stmt = self.conn.prepare_cached(
            "SELECT date_ymd,
                    SUM(CASE WHEN done = 0 THEN 1 ELSE 0 END),
                    COUNT(*)
             FROM calendar_reminders
             WHERE date_ymd LIKE ?1
             GROUP BY date_ymd",
        )?;
        let mut map = HashMap::new();
        let mut rows = stmt.query(params![prefix])?;
        while let Some(row) = rows.next()? {
            let ymd: String = row.get(0)?;
            if let Some(day_str) = ymd.rsplit('-').next()
                && let Ok(day) = day_str.parse::<u8>()
            {
                let pending = usize::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0);
                let total = usize::try_from(row.get::<_, i64>(2)?.max(0)).unwrap_or(0);
                map.insert(day, (pending, total));
            }
        }
        Ok(map)
    }

    /// Toggle completion state for calendar reminder `id`; returns the new `done` state.
    pub fn toggle_calendar_reminder_done(&self, id: i64) -> Result<Option<bool>, StoreError> {
        let current: Option<i64> = self
            .conn
            .query_row(
                "SELECT done FROM calendar_reminders WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cur) = current else {
            return Ok(None);
        };
        let next = if cur == 0 { 1_i64 } else { 0_i64 };
        self.conn.execute(
            "UPDATE calendar_reminders SET done = ?1 WHERE id = ?2",
            params![next, id],
        )?;
        Ok(Some(next != 0))
    }

    /// Delete a calendar reminder by SQLite `id`.
    pub fn delete_calendar_reminder(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM calendar_reminders WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Atomically claim unnotified, incomplete reminders due on `today_ymd` at or before `now_hhmm`
    /// (timed reminders trigger when `time_hhmm <= now_hhmm`; all-day reminders trigger from `09:00`).
    pub fn claim_due_calendar_reminders(
        &self,
        today_ymd: &str,
        now_hhmm: &str,
    ) -> Result<Vec<CalendarReminderRow>, StoreError> {
        let clean_date = parse_strict_date_ymd(today_ymd)
            .ok_or_else(|| invalid_input("today_ymd must be valid YYYY-MM-DD"))?;
        let clean_time = parse_strict_time_hhmm(now_hhmm)
            .ok_or_else(|| invalid_input("now_hhmm must be valid HH:MM"))?;
        let tx = self.begin_immediate()?;
        let due: Vec<CalendarReminderRow> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, date_ymd, time_hhmm, title, done, notified, created_at_ms
                 FROM calendar_reminders
                 WHERE date_ymd = ?1
                   AND done = 0
                   AND notified = 0
                   AND (
                       (time_hhmm IS NOT NULL AND time_hhmm <= ?2)
                       OR (time_hhmm IS NULL AND ?2 >= '09:00')
                   )
                 ORDER BY COALESCE(time_hhmm, '09:00') ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![clean_date, clean_time], |row| {
                Ok(CalendarReminderRow {
                    id: row.get(0)?,
                    date_ymd: row.get(1)?,
                    time_hhmm: row.get(2)?,
                    title: row.get(3)?,
                    done: row.get::<_, i64>(4)? != 0,
                    notified: row.get::<_, i64>(5)? != 0,
                    created_at_ms: row.get(6)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for item in &due {
            self.conn.execute(
                "UPDATE calendar_reminders SET notified = 1 WHERE id = ?1",
                params![item.id],
            )?;
        }
        tx.commit()?;
        Ok(due)
    }


}
