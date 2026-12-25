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

mod convert;
mod solar_terms;
mod tables;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use convert::gregorian_to_lunar;
pub use solar_terms::solar_term_for_date;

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
