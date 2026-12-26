//! Shared pure single-language Gregorian + Chinese lunar clock formatting for
//! GTK4 `SpatialRailSurface` and `niridesk-stage`.
//!
//! - **Does NOT own**: Config persistence (`config.rs`) or timezone lookup (`niridesk-shell`).
//! - **Purity invariant**: `ZhCn` output contains zero stray Latin letters; `EnUs` output is
//!   pure ASCII.

use niridesk_ipc::UiLocale;

use crate::lunar_calendar::gregorian_to_lunar;

use super::config::RailClockFormat;

/// Formatted clock strings shared between GTK4 `SpatialRailSurface` and `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedRailClock {
    pub stacked_hh: String,
    pub stacked_mm: String,
    pub stacked_sub: Option<String>,
    pub inline_text: String,
    pub stage_primary: String,
    pub stage_secondary: Option<String>,
    pub tooltip_date: String,
}

const fn weekday_short_local(iso_dow: i32, locale: UiLocale) -> &'static str {
    match (iso_dow, locale) {
        (1, UiLocale::ZhCn) => "周一",
        (2, UiLocale::ZhCn) => "周二",
        (3, UiLocale::ZhCn) => "周三",
        (4, UiLocale::ZhCn) => "周四",
        (5, UiLocale::ZhCn) => "周五",
        (6, UiLocale::ZhCn) => "周六",
        (_, UiLocale::ZhCn) => "周日",
        (1, UiLocale::EnUs) => "Mon",
        (2, UiLocale::EnUs) => "Tue",
        (3, UiLocale::EnUs) => "Wed",
        (4, UiLocale::EnUs) => "Thu",
        (5, UiLocale::EnUs) => "Fri",
        (6, UiLocale::EnUs) => "Sat",
        (_, UiLocale::EnUs) => "Sun",
    }
}

const fn month_en_short_local(month: i32) -> &'static str {
    match month {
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

/// Format Gregorian date/time into stacked/inline/stage-ready pure single-language clock strings.
// Public stateless formatter taking explicit calendar/time fields; called across `niridesk-shell`.
#[allow(clippy::too_many_arguments)]
pub fn format_rail_clock(
    year: i32,
    month: i32,
    day: i32,
    iso_dow: i32,
    hour: i32,
    minute: i32,
    locale: UiLocale,
    format: RailClockFormat,
    show_lunar: bool,
) -> FormattedRailClock {
    let h24 = hour.rem_euclid(24);
    let min = minute.rem_euclid(60);
    let wd = weekday_short_local(iso_dow, locale);

    let lunar = if show_lunar {
        gregorian_to_lunar(year, month, day)
    } else {
        None
    };
    let lunar_compact = lunar.as_ref().map(|l| match locale {
        UiLocale::ZhCn => l.cell_short_label().0.to_string(),
        UiLocale::EnUs => format!("L{}/{}", l.lunar_month, l.lunar_day),
    });
    let lunar_inline = lunar.as_ref().map(|l| match locale {
        UiLocale::ZhCn => format!("{}{}", l.month_name, l.day_name),
        UiLocale::EnUs => format!("L{}/{}", l.lunar_month, l.lunar_day),
    });

    let base_date_tip = match locale {
        UiLocale::ZhCn => format!("{month:02}月{day:02}日 · {wd}"),
        UiLocale::EnUs => format!("{wd}, {} {day:02}", month_en_short_local(month)),
    };
    let tooltip_date = match (&lunar_inline, locale) {
        (Some(l_txt), UiLocale::ZhCn) => format!("{base_date_tip} · 农历{l_txt}"),
        (Some(l_txt), UiLocale::EnUs) => format!("{base_date_tip} · {l_txt}"),
        (None, _) => base_date_tip,
    };

    match format {
        RailClockFormat::Standard24 => {
            let hh = format!("{h24:02}");
            let mm = format!("{min:02}");
            let stage_primary = format!("{hh}:{mm}");
            let stacked_sub = lunar_compact.clone().or_else(|| Some(wd.to_string()));
            let inline_text = match &lunar_inline {
                Some(l_txt) => format!("{stage_primary} · {wd} · {l_txt}"),
                None => format!("{stage_primary} · {wd}"),
            };
            let stage_secondary = match &lunar_compact {
                Some(l_s) => Some(format!("{wd}·{l_s}")),
                None => Some(wd.to_string()),
            };
            FormattedRailClock {
                stacked_hh: hh,
                stacked_mm: mm,
                stacked_sub,
                inline_text,
                stage_primary,
                stage_secondary,
                tooltip_date,
            }
        }
        RailClockFormat::Clock12h => {
            let is_pm = h24 >= 12;
            let h12 = match h24 % 12 {
                0 => 12,
                v => v,
            };
            let meridiem = match (is_pm, locale) {
                (false, UiLocale::ZhCn) => "上午",
                (true, UiLocale::ZhCn) => "下午",
                (false, UiLocale::EnUs) => "AM",
                (true, UiLocale::EnUs) => "PM",
            };
            let hh = format!("{h12:02}");
            let mm = format!("{min:02}");
            let stage_primary = format!("{hh}:{mm}");
            let stacked_sub = lunar_compact.clone().or_else(|| Some(meridiem.to_string()));
            let inline_text = match (locale, &lunar_inline) {
                (UiLocale::ZhCn, Some(l_txt)) => format!("{meridiem}{hh}:{mm} · {l_txt}"),
                (UiLocale::ZhCn, None) => format!("{meridiem}{hh}:{mm} · {wd}"),
                (UiLocale::EnUs, Some(l_txt)) => format!("{hh}:{mm} {meridiem} · {l_txt}"),
                (UiLocale::EnUs, None) => format!("{hh}:{mm} {meridiem} · {wd}"),
            };
            let stage_secondary = match &lunar_compact {
                Some(l_s) => Some(format!("{meridiem}·{l_s}")),
                None => Some(meridiem.to_string()),
            };
            FormattedRailClock {
                stacked_hh: hh,
                stacked_mm: mm,
                stacked_sub,
                inline_text,
                stage_primary,
                stage_secondary,
                tooltip_date,
            }
        }
        RailClockFormat::Date24 => {
            let hh = format!("{h24:02}");
            let mm = format!("{min:02}");
            let md = format!("{month:02}/{day:02}");
            let stage_primary = format!("{hh}:{mm}");
            let stacked_sub = lunar_compact.clone().or_else(|| Some(md.clone()));
            let inline_text = match &lunar_inline {
                Some(l_txt) => format!("{md} {stage_primary} · {l_txt}"),
                None => format!("{md} {stage_primary}"),
            };
            let stage_secondary = match &lunar_compact {
                Some(l_s) => Some(format!("{md}·{l_s}")),
                None => Some(md),
            };
            FormattedRailClock {
                stacked_hh: hh,
                stacked_mm: mm,
                stacked_sub,
                inline_text,
                stage_primary,
                stage_secondary,
                tooltip_date,
            }
        }
        RailClockFormat::Compact24 => {
            let hh = format!("{h24:02}");
            let mm = format!("{min:02}");
            let stage_primary = format!("{hh}:{mm}");
            let inline_text = match &lunar_inline {
                Some(l_txt) => format!("{stage_primary} · {l_txt}"),
                None => stage_primary.clone(),
            };
            FormattedRailClock {
                stacked_hh: hh,
                stacked_mm: mm,
                stacked_sub: lunar_compact.clone(),
                inline_text,
                stage_primary,
                stage_secondary: lunar_compact,
                tooltip_date,
            }
        }
    }
}
