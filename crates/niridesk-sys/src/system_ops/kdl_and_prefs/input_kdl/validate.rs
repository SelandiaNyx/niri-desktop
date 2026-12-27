//! Range and enum validation for [`InputSettingsKdl`].
//!
//! - **What this file owns**: `InputSettingsKdl::validate_ranges`, ensuring keyboard, pointer,
//!   touchpad, cursor, `warp-mouse-to-focus`, and nested gesture fields stay within safe Niri
//!   bounds before rendering or writing KDL.
//! - **Explicitly does NOT own**: KDL parsing, rendering, or filesystem I/O.
//! - **Safety invariant**: Rejects malformed XKB layout strings and out-of-range numeric values
//!   with `SystemOpsError::Validation` before any file write reaches `niri validate -c`.

use crate::system_ops::SystemOpsError;

use super::super::kdl_helpers::has_control_or_bidi;
use super::InputSettingsKdl;

impl InputSettingsKdl {
    pub fn validate_ranges(&self) -> Result<(), SystemOpsError> {
        if self.xkb_layout.trim().is_empty()
            || self.xkb_layout.len() > 128
            || !self
                .xkb_layout
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-' | '+'))
        {
            return Err(SystemOpsError::Validation("invalid XKB layout string".into()));
        }
        if self.xkb_variant.len() > 128
            || !self
                .xkb_variant
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-' | '+'))
        {
            return Err(SystemOpsError::Validation("invalid XKB variant string".into()));
        }
        if (!self.xkb_options.is_empty() && self.xkb_options.trim().is_empty())
            || self.xkb_options.len() > 256
            || !self
                .xkb_options
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-' | '+' | ':' | ' '))
        {
            return Err(SystemOpsError::Validation("invalid XKB options string".into()));
        }
        if !matches!(self.track_layout.as_str(), "global" | "window") {
            return Err(SystemOpsError::Validation(
                "track-layout must be global or window".into(),
            ));
        }
        if !(100..=2000).contains(&self.repeat_delay_ms) {
            return Err(SystemOpsError::Validation(
                "keyboard repeat-delay must be in 100..=2000 ms".into(),
            ));
        }
        if !(1..=100).contains(&self.repeat_rate) {
            return Err(SystemOpsError::Validation(
                "keyboard repeat-rate must be in 1..=100".into(),
            ));
        }
        if !self.mouse_accel_speed.is_finite()
            || !(-1.0..=1.0).contains(&self.mouse_accel_speed)
            || !self.touchpad_accel_speed.is_finite()
            || !(-1.0..=1.0).contains(&self.touchpad_accel_speed)
        {
            return Err(SystemOpsError::Validation(
                "pointer accel-speed must be in -1.0..=1.0".into(),
            ));
        }
        if !self.mouse_scroll_factor.is_finite()
            || !(0.1..=5.0).contains(&self.mouse_scroll_factor)
        {
            return Err(SystemOpsError::Validation(
                "mouse scroll-factor must be in 0.1..=5.0".into(),
            ));
        }
        if !matches!(self.mouse_accel_profile.as_str(), "flat" | "adaptive")
            || !matches!(self.touchpad_accel_profile.as_str(), "flat" | "adaptive")
        {
            return Err(SystemOpsError::Validation(
                "accel-profile must be flat or adaptive".into(),
            ));
        }
        if !matches!(
            self.touchpad_scroll_method.as_str(),
            "two-finger" | "edge" | "on-button-down" | "no-scroll"
        ) {
            return Err(SystemOpsError::Validation(
                "invalid touchpad scroll-method".into(),
            ));
        }
        if let Some(ref map) = self.touchpad_tap_button_map
            && !matches!(map.as_str(), "left-right-middle" | "left-middle-right")
        {
            return Err(SystemOpsError::Validation(
                "touchpad tap-button-map must be left-right-middle or left-middle-right".into(),
            ));
        }
        if let Some(ms) = self.cursor_hide_after_inactive_ms
            && !(1..=600_000).contains(&ms)
        {
            return Err(SystemOpsError::Validation(
                "cursor hide-after-inactive-ms must be in 1..=600000".into(),
            ));
        }
        if let Some(ref mode) = self.warp_mouse_to_focus
            && !mode.is_empty()
            && !matches!(mode.as_str(), "center-xy" | "center-xy-always")
        {
            return Err(SystemOpsError::Validation(
                "warp-mouse-to-focus mode must be empty, center-xy, or center-xy-always".into(),
            ));
        }
        if self.xcursor_theme.len() > 128
            || self.xcursor_theme.contains("..")
            || has_control_or_bidi(&self.xcursor_theme)
        {
            return Err(SystemOpsError::Validation(
                "invalid xcursor-theme identifier".into(),
            ));
        }
        if !(16..=96).contains(&self.xcursor_size) {
            return Err(SystemOpsError::Validation(
                "xcursor-size must be in 16..=96".into(),
            ));
        }
        self.gestures.validate_ranges()?;
        Ok(())
    }
}
