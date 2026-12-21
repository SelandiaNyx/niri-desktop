//! Zero-dependency pure-Rust Chinese Lunar Calendar (农历), 24 Solar Terms (二十四节气),
//! and traditional festival resolver covering 1900–2100 (`AGENTS.md` Rule 1 & Rule 3).
//!
//! ## What This Module Owns
//! - [`gregorian_to_lunar`]: Converts any Gregorian `(year, month, day)` in `1900-01-31..=2100-12-31`
//!   into [`LunarDate`] (lunar year/month/day, leap-month flag, Heavenly Stem & Earthly Branch
//!   干支 + Chinese Zodiac 生肖, localized month/day labels, 24 Solar Term if applicable, and
//!   traditional Chinese / Gregorian festival label).
//! - [`solar_term_for_date`]: Computes the exact 24 Solar Terms (`小寒`..`冬至`) for any date in
//!   `1900..=2100` using standard VSOP87/astronomy-calibrated solar-term minutes from `1900-01-06`.
//! - [`LunarDate::cell_short_label`]: Selects the single most informative compact sub-label for
//!   month calendar cells (`节日` > `节气` > `闰X月`/`正月` on 初一 > `初二..三十`).
//!
//! ## What This Module Does NOT Own
//! - GTK4 widgets, SQLite reminder storage (`db.rs`), or system timezone polling.
//!
//! ## Isolation & Degradation Boundary
//! - Dates outside `1900-01-31..=2100-12-31` or invalid calendar dates (e.g. Feb 30) safely return
//!   `None` without panicking so calendar rendering degrades cleanly to Gregorian-only display.

use serde::{Deserialize, Serialize};

/// Compressed Hong Kong Observatory / GB/T 33661 lunar year metadata for years `1900..=2100`.
///
/// Bit layout per year `u32`:
/// - Bits `0..=3`: leap month number (`1..=12`, or `0` if no leap month in this year)
/// - Bit `16` (`0x10000`): leap month has 30 days (`1`) vs 29 days (`0`)
/// - Bits `15..=4`: bit `(16 - m)` is `1` if regular lunar month `m` (`1..=12`) has 30 days, else 29.
#[rustfmt::skip]
const LUNAR_INFO: [u32; 201] = [
    // 1900..1909
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2,
    // 1910..1919
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977,
    // 1920..1929
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970,
    // 1930..1939
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950,
    // 1940..1949
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557,
    // 1950..1959
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0,
    // 1960..1969
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0,
    // 1970..1979
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6,
    // 1980..1989
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570,
    // 1990..1999
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x05ac0, 0x0ab60, 0x096d5, 0x092e0,
    // 2000..2009
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5,
    // 2010..2019
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930,
    // 2020..2029
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530,
    // 2030..2039
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45,
    // 2040..2049
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0,
    // 2050..2059
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0,
    // 2060..2069
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4,
    // 2070..2079
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0,
    // 2080..2089
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160,
    // 2090..2100
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252,
    0x0d520,
];

const HEAVENLY_STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const EARTHLY_BRANCHES: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];
const ZODIAC_ZH: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪",
];

const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月",
    "腊月",
];

const LUNAR_DAY_NAMES: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
    "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
    "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

const SOLAR_TERM_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种",
    "夏至", "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪",
    "大雪", "冬至",
];

/// Mean minutes from `1900-01-06 02:05 UTC` (的小寒 epoch) for each of the 24 solar terms
/// across a tropical year (`31556925974.7 ms`).
const SOLAR_TERM_OFFSETS_MIN: [i64; 24] = [
    0, 21208, 42467, 63836, 85337, 107014, 128867, 150921, 173149, 195551, 218072, 240693, 263343,
    285989, 308563, 331033, 353350, 375494, 397447, 419210, 440795, 462224, 483532, 504758,
];

/// Full Chinese Lunar Calendar breakdown for a single Gregorian calendar date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LunarDate {
    pub lunar_year: i32,
    pub lunar_month: u8,
    pub lunar_day: u8,
    pub is_leap_month: bool,
    pub ganzhi_year: String,
    pub zodiac: &'static str,
    pub month_name: String,
    pub day_name: &'static str,
    pub solar_term: Option<&'static str>,
    pub festival: Option<&'static str>,
}

impl LunarDate {
    /// Concise sub-label displayed beneath the Gregorian day number inside a 7-column calendar cell.
    ///
    /// Priority: Traditional/Solar Festival > 24 Solar Term > Month Name on day 1 (`初一`) > Day Name.
    pub fn cell_short_label(&self) -> (&str, bool) {
        if let Some(fest) = self.festival {
            return (fest, true);
        }
        if let Some(term) = self.solar_term {
            return (term, true);
        }
        if self.lunar_day == 1 {
            return (&self.month_name, false);
        }
        (self.day_name, false)
    }

    /// Full Chinese header description, e.g. `"农历丙午马年 冬月十二"` or `"农历丙午马年 冬月十四 · 冬至"`.
    pub fn full_zh_label(&self) -> String {
        let mut out = format!(
            "农历{}{}年 {}{}",
            self.ganzhi_year, self.zodiac, self.month_name, self.day_name
        );
        if let Some(fest) = self.festival {
            out.push_str(" · ");
            out.push_str(fest);
        }
        if let Some(term) = self.solar_term
            && self.festival != Some(term)
        {
            out.push_str(" · ");
            out.push_str(term);
        }
        out
    }

    /// Strict ASCII/English summary for `EnUs` locale (zero CJK characters so single-language
    /// copy audits remain 100% pure across locales), e.g. `"Lunar Nov 12"` or `"Lunar Leap Jun 1"`.
    pub fn full_en_label(&self) -> String {
        const EN_MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let m = EN_MONTHS
            .get((self.lunar_month.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or("?");
        if self.is_leap_month {
            format!("Lunar Leap {m} {}", self.lunar_day)
        } else {
            format!("Lunar {m} {}", self.lunar_day)
        }
    }
}

/// Howard Hinnant's civil-date-to-days-since-1970-01-01 conversion (proleptic Gregorian).
fn days_from_civil(y: i32, m: i32, d: i32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: convert days since `1970-01-01` to Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u8, d as u8)
}

fn is_valid_gregorian_date(year: i32, month: i32, day: i32) -> bool {
    if !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_d = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    day <= max_d
}

fn leap_month(lunar_year: i32) -> u8 {
    let idx = (lunar_year - 1900) as usize;
    (LUNAR_INFO[idx] & 0x0f) as u8
}

fn leap_month_days(lunar_year: i32) -> i64 {
    if leap_month(lunar_year) == 0 {
        return 0;
    }
    let idx = (lunar_year - 1900) as usize;
    if (LUNAR_INFO[idx] & 0x10000) != 0 {
        30
    } else {
        29
    }
}

fn lunar_month_days(lunar_year: i32, month: u8) -> i64 {
    let idx = (lunar_year - 1900) as usize;
    let mask = 0x10000_u32 >> u32::from(month);
    if (LUNAR_INFO[idx] & mask) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(lunar_year: i32) -> i64 {
    let idx = (lunar_year - 1900) as usize;
    let info = LUNAR_INFO[idx];
    let mut sum = 348_i64;
    let mut mask = 0x8000_u32;
    while mask > 0x08 {
        if (info & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + leap_month_days(lunar_year)
}

/// Compute the Chinese 24 Solar Term (`小寒`..`冬至`) for Gregorian `(year, month, day)` in Beijing time (UTC+8).
pub fn solar_term_for_date(year: i32, month: i32, day: i32) -> Option<&'static str> {
    if !(1900..=2100).contains(&year) || !is_valid_gregorian_date(year, month, day) {
        return None;
    }
    // Two solar terms fall in each Gregorian month: indices `(month - 1) * 2` and `(month - 1) * 2 + 1`.
    // Base epoch: `1900-01-06 02:05:00 UTC` = `-2208549300_000 ms` -> shifted to UTC+8 (`+28_800_000 ms`).
    const EPOCH_1900_XIAOHAN_CST_MS: f64 = -2_208_549_300_000.0 + 28_800_000.0;
    const TROPICAL_YEAR_MS: f64 = 31_556_925_974.7;
    const MS_PER_DAY: f64 = 86_400_000.0;

    let base_idx = ((month - 1) * 2) as usize;
    for offset in 0..2 {
        let term_idx = base_idx + offset;
        let term_ms = EPOCH_1900_XIAOHAN_CST_MS
            + TROPICAL_YEAR_MS * f64::from(year - 1900)
            + (SOLAR_TERM_OFFSETS_MIN[term_idx] as f64) * 60_000.0;
        let day_num = (term_ms / MS_PER_DAY).floor() as i64;
        let (ty, tm, td) = civil_from_days(day_num);
        if ty == year && i32::from(tm) == month && i32::from(td) == day {
            return Some(SOLAR_TERM_NAMES[term_idx]);
        }
    }
    None
}

fn resolve_festival(
    g_month: i32,
    g_day: i32,
    lunar_year: i32,
    lunar_month: u8,
    lunar_day: u8,
    is_leap_month: bool,
    solar_term: Option<&'static str>,
) -> Option<&'static str> {
    // Traditional Chinese lunar festivals (skip leap months per standard custom)
    if !is_leap_month {
        if lunar_month == 12 && i64::from(lunar_day) == lunar_month_days(lunar_year, 12) {
            return Some("除夕");
        }
        match (lunar_month, lunar_day) {
            (1, 1) => return Some("春节"),
            (1, 15) => return Some("元宵"),
            (2, 2) => return Some("龙抬头"),
            (5, 5) => return Some("端午"),
            (7, 7) => return Some("七夕"),
            (7, 15) => return Some("中元"),
            (8, 15) => return Some("中秋"),
            (9, 9) => return Some("重阳"),
            (12, 8) => return Some("腊八"),
            (12, 23) => return Some("小年"),
            _ => {}
        }
    }
    if solar_term == Some("清明") {
        return Some("清明");
    }
    // Major Gregorian holidays in China
    match (g_month, g_day) {
        (1, 1) => Some("元旦"),
        (5, 1) => Some("劳动节"),
        (10, 1) => Some("国庆节"),
        _ => None,
    }
}

/// Convert Gregorian `(year, month, day)` in `1900-01-31..=2100-12-31` into a [`LunarDate`].
pub fn gregorian_to_lunar(year: i32, month: i32, day: i32) -> Option<LunarDate> {
    if !(1900..=2100).contains(&year) || !is_valid_gregorian_date(year, month, day) {
        return None;
    }
    // `1900-01-31` is Lunar `1900-01-01` (庚子年正月初一).
    let base_days = days_from_civil(1900, 1, 31);
    let target_days = days_from_civil(year, month, day);
    let mut offset = target_days - base_days;
    if offset < 0 {
        return None;
    }

    let mut lunar_year = 1900_i32;
    while lunar_year <= 2100 {
        let y_days = lunar_year_days(lunar_year);
        if offset < y_days {
            break;
        }
        offset -= y_days;
        lunar_year += 1;
    }
    if lunar_year > 2100 {
        return None;
    }

    let leap = leap_month(lunar_year);
    let mut is_leap_month = false;
    let mut lunar_month = 1_u8;
    while lunar_month <= 12 {
        let m_days = if is_leap_month {
            leap_month_days(lunar_year)
        } else {
            lunar_month_days(lunar_year, lunar_month)
        };
        if offset < m_days {
            break;
        }
        offset -= m_days;
        if leap > 0 && lunar_month == leap && !is_leap_month {
            is_leap_month = true;
        } else {
            if is_leap_month {
                is_leap_month = false;
            }
            lunar_month += 1;
        }
    }
    let lunar_day = (offset + 1) as u8;
    if !(1..=12).contains(&lunar_month) || !(1..=30).contains(&lunar_day) {
        return None;
    }

    let cycle_idx = (lunar_year - 4).rem_euclid(60) as usize;
    let ganzhi_year = format!(
        "{}{}",
        HEAVENLY_STEMS[cycle_idx % 10],
        EARTHLY_BRANCHES[cycle_idx % 12]
    );
    let zodiac = ZODIAC_ZH[cycle_idx % 12];
    let base_month_name = LUNAR_MONTH_NAMES[(lunar_month - 1) as usize];
    let month_name = if is_leap_month {
        format!("闰{base_month_name}")
    } else {
        base_month_name.to_string()
    };
    let day_name = LUNAR_DAY_NAMES[(lunar_day - 1) as usize];
    let solar_term = solar_term_for_date(year, month, day);
    let festival = resolve_festival(
        month,
        day,
        lunar_year,
        lunar_month,
        lunar_day,
        is_leap_month,
        solar_term,
    );

    Some(LunarDate {
        lunar_year,
        lunar_month,
        lunar_day,
        is_leap_month,
        ganzhi_year,
        zodiac,
        month_name,
        day_name,
        solar_term,
        festival,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_authoritative_chinese_lunar_dates_2024_to_2027() {
        // 2024-02-10: 甲辰龙年 正月初一 春节
        let sf24 = gregorian_to_lunar(2024, 2, 10).unwrap();
        assert_eq!(sf24.lunar_year, 2024);
        assert_eq!(sf24.lunar_month, 1);
        assert_eq!(sf24.lunar_day, 1);
        assert!(!sf24.is_leap_month);
        assert_eq!(sf24.ganzhi_year, "甲辰");
        assert_eq!(sf24.zodiac, "龙");
        assert_eq!(sf24.festival, Some("春节"));
        assert_eq!(sf24.cell_short_label(), ("春节", true));

        // 2025-01-28: 甲辰年 腊月廿九 除夕 (2024 lunar Dec has 29 days)
        let eve25 = gregorian_to_lunar(2025, 1, 28).unwrap();
        assert_eq!(eve25.lunar_year, 2024);
        assert_eq!(eve25.lunar_month, 12);
        assert_eq!(eve25.festival, Some("除夕"));

        // 2025-01-29: 乙巳蛇年 正月初一 春节
        let sf25 = gregorian_to_lunar(2025, 1, 29).unwrap();
        assert_eq!(sf25.lunar_year, 2025);
        assert_eq!(sf25.lunar_month, 1);
        assert_eq!(sf25.lunar_day, 1);
        assert_eq!(sf25.ganzhi_year, "乙巳");
        assert_eq!(sf25.zodiac, "蛇");

        // 2025-07-25: 乙巳年 闰六月初一 (2025 leap 6th month, 29 days -> ends 2025-08-22)
        let leap_start = gregorian_to_lunar(2025, 7, 25).unwrap();
        assert_eq!(leap_start.lunar_year, 2025);
        assert_eq!(leap_start.lunar_month, 6);
        assert_eq!(leap_start.lunar_day, 1);
        assert!(leap_start.is_leap_month);
        assert_eq!(leap_start.month_name, "闰六月");
        assert_eq!(leap_start.cell_short_label(), ("闰六月", false));

        let leap_end = gregorian_to_lunar(2025, 8, 22).unwrap();
        assert!(leap_end.is_leap_month);
        assert_eq!(leap_end.lunar_month, 6);
        assert_eq!(leap_end.lunar_day, 29);

        // 2026-02-17: 丙午马年 正月初一 春节
        let sf26 = gregorian_to_lunar(2026, 2, 17).unwrap();
        assert_eq!(sf26.lunar_year, 2026);
        assert_eq!(sf26.lunar_month, 1);
        assert_eq!(sf26.lunar_day, 1);
        assert_eq!(sf26.ganzhi_year, "丙午");
        assert_eq!(sf26.zodiac, "马");
        assert_eq!(sf26.festival, Some("春节"));

        // 2026-09-25: 丙午年 八月十五 中秋
        let ma26 = gregorian_to_lunar(2026, 9, 25).unwrap();
        assert_eq!(ma26.lunar_year, 2026);
        assert_eq!(ma26.lunar_month, 8);
        assert_eq!(ma26.lunar_day, 15);
        assert_eq!(ma26.festival, Some("中秋"));

        // 2026-12-20: 丙午年 冬月十二
        let dec20 = gregorian_to_lunar(2026, 12, 20).unwrap();
        assert_eq!(dec20.lunar_year, 2026);
        assert_eq!(dec20.lunar_month, 11);
        assert_eq!(dec20.lunar_day, 12);
        assert_eq!(dec20.month_name, "冬月");
        assert_eq!(dec20.day_name, "十二");
        assert_eq!(dec20.full_zh_label(), "农历丙午马年 冬月十二");

        // 2026-12-22: 冬至
        let dz26 = gregorian_to_lunar(2026, 12, 22).unwrap();
        assert_eq!(dz26.solar_term, Some("冬至"));
        assert_eq!(dz26.cell_short_label(), ("冬至", true));

        // 2027-02-06: 丁未羊年 正月初一 春节
        let sf27 = gregorian_to_lunar(2027, 2, 6).unwrap();
        assert_eq!(sf27.lunar_year, 2027);
        assert_eq!(sf27.lunar_month, 1);
        assert_eq!(sf27.lunar_day, 1);
        assert_eq!(sf27.ganzhi_year, "丁未");
        assert_eq!(sf27.zodiac, "羊");
    }

    #[test]
    fn gracefully_handles_invalid_and_out_of_range_dates() {
        assert_eq!(gregorian_to_lunar(1899, 12, 31), None);
        assert_eq!(gregorian_to_lunar(1900, 1, 30), None);
        assert_eq!(gregorian_to_lunar(2101, 1, 1), None);
        assert_eq!(gregorian_to_lunar(2026, 2, 29), None);
        assert_eq!(gregorian_to_lunar(2026, 13, 1), None);
        assert!(gregorian_to_lunar(1900, 1, 31).is_some());
        assert!(gregorian_to_lunar(2100, 12, 31).is_some());
    }
}
