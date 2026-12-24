//! Domain 1 Sub-tab 4 (`"identity"`) — System Identity, Hostname, NTP Sync & Dual Timezones
//! (`"appearance-timezone"`) and User Account, Login Shell (`chsh`) & `greetd` Greeter Wallpaper
//! Sync (`"appearance-user-account"`).
//!
//! - **Owns**: Shared timezone constants/formatters (`QUICK_TIMEZONES`, `localized_timezone_label`,
//!   `format_live_clock_preview`) and thin re-exports of the card builders in `timezone_card`,
//!   `user_account_card`, and `greeter_wallpaper`.
//! - **Does NOT own**: Theme presets (`themes_presets.rs`), rail/language/motion (`shell_layout.rs`),
//!   or fonts/icons/cursors/ecosystem sync (`fonts_sync.rs`).
//! - **Fault-isolation & safety boundaries**: Polkit actions confirm destructive changes where
//!   appropriate and skip mutations cleanly when `runtime.read_only_mode` is set.

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

mod greeter_wallpaper;
mod timezone_card;
mod timezone_controls;
mod user_account_card;

#[cfg(test)]
pub(super) use greeter_wallpaper::resolve_active_greeter_wallpaper_image;
pub(super) use timezone_card::build_timezone_card;
pub(super) use user_account_card::build_user_account_card;

pub(super) const QUICK_TIMEZONES: &[(&str, &str, &str)] = &[
    ("Asia/Shanghai", "中国上海", "Shanghai"),
    ("America/New_York", "美国纽约", "New York"),
    ("America/Los_Angeles", "美国洛杉矶", "Los Angeles"),
    ("Asia/Tokyo", "日本东京", "Tokyo"),
    ("Asia/Singapore", "新加坡", "Singapore"),
    ("Asia/Hong_Kong", "中国香港", "Hong Kong"),
    ("Europe/London", "英国伦敦", "London"),
    ("UTC", "协调世界时", "UTC"),
];

pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

pub(super) fn localized_timezone_label(tz_id: &str, loc: UiLocale) -> String {
    for &(iana, zh, en) in QUICK_TIMEZONES {
        if iana == tz_id {
            return match loc {
                UiLocale::ZhCn => format!("{zh} ({iana})"),
                UiLocale::EnUs => format!("{en} ({iana})"),
            };
        }
    }
    tz_id.to_string()
}

pub(super) fn format_live_clock_preview(tz_id: &str, loc: UiLocale) -> String {
    let tz = gtk4::glib::TimeZone::new(Some(tz_id));
    if let Ok(dt) = gtk4::glib::DateTime::now(&tz) {
        let (_, m, d) = dt.ymd();
        let hh = dt.hour();
        let mm = dt.minute();
        let ss = dt.second();
        let offset_secs = dt.utc_offset().as_seconds();
        let sign = if offset_secs >= 0 { '+' } else { '-' };
        let abs_secs = offset_secs.unsigned_abs();
        let off_h = abs_secs / 3600;
        let off_m = (abs_secs % 3600) / 60;
        let utc_str = if off_m == 0 {
            format!("UTC{sign}{off_h}")
        } else {
            format!("UTC{sign}{off_h}:{off_m:02}")
        };
        return match loc {
            UiLocale::ZhCn => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}月{d:02}日 · {utc_str}"),
            UiLocale::EnUs => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}-{d:02} · {utc_str}"),
        };
    }
    "--:--:--".to_string()
}
