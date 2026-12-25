//! Static astronomical & traditional lookup tables for the Chinese Lunar Calendar (1900–2100).
//!
//! ## What This Module Owns
//! - Compressed Hong Kong Observatory / GB/T 33661 `LUNAR_INFO` bitmask table (`1900..=2100`)
//!   and its pure bit-extraction helpers (`leap_month`, `leap_month_days`, `lunar_month_days`,
//!   `lunar_year_days`).
//! - Localized Chinese label arrays for Heavenly Stems (天干), Earthly Branches (地支),
//!   Zodiac animals (生肖), lunar month/day names, and 24 Solar Term names & minute offsets.
//!
//! ## What This Module Does NOT Own
//! - Gregorian civil-date arithmetic (`solar_terms.rs`), festival rules (`convert.rs`),
//!   or formatting `LunarDate` (`mod.rs`).
//!
//! ## Isolation & Degradation Boundary
//! - Callers must validate `lunar_year` is within `1900..=2100` and `month` is within `1..=12`
//!   before indexing into `LUNAR_INFO`.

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

pub(super) const HEAVENLY_STEMS: [&str; 10] =
    ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
pub(super) const EARTHLY_BRANCHES: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];
pub(super) const ZODIAC_ZH: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪",
];

pub(super) const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月",
    "腊月",
];

pub(super) const LUNAR_DAY_NAMES: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
    "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
    "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

pub(super) const SOLAR_TERM_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种",
    "夏至", "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪",
    "大雪", "冬至",
];

/// Mean minutes from `1900-01-06 02:05 UTC` (的小寒 epoch) for each of the 24 solar terms
/// across a tropical year (`31556925974.7 ms`).
pub(super) const SOLAR_TERM_OFFSETS_MIN: [i64; 24] = [
    0, 21208, 42467, 63836, 85337, 107014, 128867, 150921, 173149, 195551, 218072, 240693, 263343,
    285989, 308563, 331033, 353350, 375494, 397447, 419210, 440795, 462224, 483532, 504758,
];

/// Returns the leap month number (`1..=12`) for `lunar_year`, or `0` if none exists.
pub(super) fn leap_month(lunar_year: i32) -> u8 {
    let idx = (lunar_year - 1900) as usize;
    (LUNAR_INFO[idx] & 0x0f) as u8
}

/// Returns the number of days (`29` or `30`) in `lunar_year`'s leap month, or `0` if none.
pub(super) fn leap_month_days(lunar_year: i32) -> i64 {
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

/// Returns the number of days (`29` or `30`) in regular lunar month `month` (`1..=12`).
pub(super) fn lunar_month_days(lunar_year: i32, month: u8) -> i64 {
    let idx = (lunar_year - 1900) as usize;
    let mask = 0x10000_u32 >> u32::from(month);
    if (LUNAR_INFO[idx] & mask) != 0 {
        30
    } else {
        29
    }
}

/// Returns the total number of days in `lunar_year` (12 regular months of 29/30 days plus leap month).
pub(super) fn lunar_year_days(lunar_year: i32) -> i64 {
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
