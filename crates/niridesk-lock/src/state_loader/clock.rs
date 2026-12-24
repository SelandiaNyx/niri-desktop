//! Zero-dependency POSIX wall-clock and strict single-language date formatter.

use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::UiLocale;

/// Formatted local wall-clock & strict single-language date string (`12月08日 星期二` vs `Tue, Dec 08`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockSnapshot {
    pub hh_mm: String,
    pub seconds: u8,
    pub date_subtitle: String,
}

impl ClockSnapshot {
    /// Capture current local wall-clock time formatted in pure Chinese (`UiLocale::ZhCn`).
    pub fn now() -> Self {
        Self::now_for_locale(UiLocale::ZhCn)
    }

    /// Capture current local wall-clock time formatted strictly in `locale`.
    pub fn now_for_locale(locale: UiLocale) -> Self {
        let epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        Self::from_unix_timestamp_for_locale(epoch_secs, locale)
    }

    /// Format an explicit Unix timestamp in local timezone (`UiLocale::ZhCn`).
    pub fn from_unix_timestamp(epoch_secs: libc::time_t) -> Self {
        Self::from_unix_timestamp_for_locale(epoch_secs, UiLocale::ZhCn)
    }

    /// Format an explicit Unix timestamp strictly in `locale` (`ZhCn` = pure Chinese, `EnUs` = pure English).
    pub fn from_unix_timestamp_for_locale(epoch_secs: libc::time_t, locale: UiLocale) -> Self {
        // SAFETY: `libc::tm` is a plain C struct where all-zero bytes are valid before `localtime_r`.
        let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
        // SAFETY: `epoch_secs` and `tm` are valid stack variables for reentrant `localtime_r`.
        let ptr = unsafe { libc::localtime_r(&raw const epoch_secs, &raw mut tm) };
        if ptr.is_null() {
            return Self {
                hh_mm: "00:00".to_string(),
                seconds: 0,
                date_subtitle: match locale {
                    UiLocale::ZhCn => "01月01日 星期四".to_string(),
                    UiLocale::EnUs => "Thu, Jan 01".to_string(),
                },
            };
        }

        let hour = tm.tm_hour.clamp(0, 23);
        let min = tm.tm_min.clamp(0, 59);
        let sec = tm.tm_sec.clamp(0, 59) as u8;
        let month = (tm.tm_mon + 1).clamp(1, 12);
        let mday = tm.tm_mday.clamp(1, 31);
        let wday = tm.tm_wday.clamp(0, 6) as usize;

        const ZH_WDAYS: [&str; 7] = [
            "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
        ];
        const EN_WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const EN_MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];

        let date_subtitle = match locale {
            UiLocale::ZhCn => format!("{month:02}月{mday:02}日 {}", ZH_WDAYS[wday]),
            UiLocale::EnUs => format!(
                "{}, {} {mday:02}",
                EN_WDAYS[wday],
                EN_MONTHS[(month - 1) as usize]
            ),
        };

        Self {
            hh_mm: format!("{hour:02}:{min:02}"),
            seconds: sec,
            date_subtitle,
        }
    }
}
