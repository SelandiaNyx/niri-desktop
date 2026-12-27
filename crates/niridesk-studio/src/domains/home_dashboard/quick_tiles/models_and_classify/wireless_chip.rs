//! Pure wireless peripheral battery summary chip view builder for Home Card 2 (`"home-quick"`).
//!
//! - **Owns**: `WirelessChipView` and `build_wireless_chip_view`.
//! - **Does NOT own**: GTK pill button rendering or display-boundary Bidi sanitization
//!   (`controls_card/wireless_chip.rs`, `controls_card/display_sanitize.rs`), or device probing
//!   (`niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking
//!   paths; returns `None` when no peripheral reports a battery percentage; clamps reported
//!   percentages to `0..=100`; falls back to the localized device-kind label when `name` has no
//!   visible characters after stripping whitespace, controls, and Bidi chars; otherwise preserves
//!   model identity via `raw_device_name` (trimmed of outer whitespace only) so callers apply
//!   `.nd-user-content` and `sanitize_display_text` at the GTK display boundary.

use niridesk_ipc::UiLocale;
use niridesk_sys::WirelessBatteryDevice;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use crate::domains::BadgeKind;
use crate::domains::performance_gaming::wireless_battery::{
    battery_percent_badge_kind, device_kind_fallback_name,
};

/// Compact summary descriptor for the Home Quick-Controls wireless battery status chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WirelessChipView {
    pub icon_name: &'static str,
    pub raw_device_name: Option<String>,
    pub localized_label: Option<String>,
    pub pct: u8,
    pub badge_kind: BadgeKind,
}

/// Returns `true` when `raw` retains at least one visible character after ignoring whitespace,
/// control characters, and the canonical 17 Bidi/invisible format characters.
fn has_visible_name_char(raw: &str) -> bool {
    raw.chars()
        .any(|ch| !ch.is_whitespace() && !ch.is_control() && !is_bidi_or_invisible_format(ch))
}

/// Compute the wireless battery status chip view from detected devices, or `None` when none report `%`.
pub fn build_wireless_chip_view(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> Option<WirelessChipView> {
    let readable: Vec<&WirelessBatteryDevice> =
        devices.iter().filter(|d| d.percent.is_some()).collect();
    let min_dev = readable.iter().copied().min_by_key(|d| d.percent)?;
    let min_pct = min_dev.percent?.min(100);
    let badge_kind = battery_percent_badge_kind(min_pct);

    if readable.len() == 1 {
        let trimmed = min_dev.name.trim();
        let (raw_device_name, localized_label) = if !has_visible_name_char(trimmed) {
            (
                None,
                Some(device_kind_fallback_name(min_dev.kind, loc).to_string()),
            )
        } else {
            (Some(trimmed.to_string()), None)
        };
        Some(WirelessChipView {
            icon_name: min_dev.kind.icon_name(),
            raw_device_name,
            localized_label,
            pct: min_pct,
            badge_kind,
        })
    } else {
        let count = readable.len();
        let summary = match loc {
            UiLocale::ZhCn => format!("{count} 台无线外设 · 最低"),
            UiLocale::EnUs => format!("{count} Wireless · Min"),
        };
        Some(WirelessChipView {
            icon_name: "battery-good-symbolic",
            raw_device_name: None,
            localized_label: Some(summary),
            pct: min_pct,
            badge_kind,
        })
    }
}
