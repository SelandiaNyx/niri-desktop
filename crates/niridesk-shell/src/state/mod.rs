//! Central shell domain types, UI action bus, calendar math, wallpaper catalog,
//! theme resolution helpers, and live desktop state snapshot facade (`state/`).
//!
//! Decomposed into cohesive leaf modules:
//! - `events`: `SecretBytes` (zeroized on drop), `QuickDeckSection`, `OmniMode`,
//!   `PowerActionKind`, `UiEvent`, and `BackendCommand`.
//! - `time_calendar`: epoch/byte formatters, display-timezone override helpers, and Gregorian
//!   calendar grid math.
//! - `theme_catalog`: wallpaper catalog discovery, brand SVG lookup, archetype cycling, and
//!   dynamic OKLCH theme pair resolution.
//! - `model`: GTK4 main-thread `ShellModel` state container and initialization.
//! - `storage`: single-owner SQLite worker and UI read models.
//! - `tests`: pure unit tests covering calendar math, `SecretBytes`, and theme resolution.
//!
//! - **Backward compatibility**: Re-exports every previously public symbol from `crate::state::*`.
//! - **Explicitly does NOT touch**: Never performs GTK widget construction or blocking D-Bus I/O.

mod wifi;
pub(crate) use wifi::{WifiCache, wifi_review_label};
mod brightness;
pub(crate) use brightness::brightness_issue;
mod clipboard_queue;
pub(crate) use clipboard_queue::ClipboardBudget;
pub use clipboard_queue::{ClipboardIntent, ClipboardPacket};
mod events;
mod model;
mod paste;
mod stage_tray;
pub use stage_tray::TrayPublication;
pub use paste::PasteTarget;
pub(crate) mod storage;
mod theme_catalog;
mod time_calendar;
mod tray;
pub use tray::{TrayDestination, TrayMenuRequest};
#[cfg(test)]
mod tests;

pub use events::{
    WorkspaceEdit, WallpaperChoice,
    BackendCommand, OmniMode, PerformanceOp, PerformanceRequest, PowerActionKind, QuickDeckSection, SecretBytes, UiEvent,
};
pub use model::ShellModel;
pub(crate) use time_calendar::ClockZone;
pub use theme_catalog::{
    clamp_chroma_scale, clamp_hue_nudge_deg, discover_wallpaper_catalog,
    is_supported_raster_image, next_archetype_preset_id, resolve_brand_svg_path,
    resolve_dynamic_theme_pair_with_tuning, resolve_initial_theme,
};
pub use theme_catalog::resolve_theme_pair_from_appearance;
pub use time_calendar::{
    CalendarCell, active_display_timezone, build_month_calendar_grid,
    current_clock_timezone_override, days_in_month, format_bytes_human, format_unix_hhmm,
    iso_weekday, local_clock_parts, month_en_short, now_epoch_ms, set_clock_timezone_override,
    step_calendar_day, step_year_month, weekday_en_short, weekday_short, weekday_zh_short,
};
