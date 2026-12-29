//! Typed NiriDesk renderers may express toggles by adding/removing nodes.
//! Only use them when the *entire* target is reproducible byte-for-byte.
//! Never take startup commands, keyboard maps, cursor theme names, device
//! fields or user-specified color text from another computer.

use super::{Fields, Scope, Value, invalid};
use crate::{DesktopSettingsKdl as Desktop, InputSettingsKdl as Input};
use std::io;

fn keys(scope: Scope) -> &'static [&'static str] {
    match scope {
        Scope::Desktop => &[
            "gaps",
            "struts_left",
            "struts_right",
            "struts_top",
            "struts_bottom",
            "focus_ring_enabled",
            "focus_ring_width",
            "focus_ring_explicit",
            "border_enabled",
            "border_width",
            "default_column_width",
            "preset_column_widths",
            "center_focused_column",
            "always_center_single_column",
            "focus_follows_mouse",
            "animations_enabled",
            "animation_slowdown",
        ],
        Scope::Input => &[
            "repeat_delay_ms",
            "repeat_rate",
            "numlock",
            "track_layout",
            "mouse_accel_speed",
            "mouse_accel_profile",
            "mouse_natural_scroll",
            "mouse_left_handed",
            "mouse_scroll_factor",
            "touchpad_tap",
            "touchpad_dwt",
            "touchpad_natural_scroll",
            "touchpad_accel_speed",
            "touchpad_accel_profile",
            "touchpad_scroll_method",
            "touchpad_left_handed",
            "workspace_auto_back_and_forth",
            "xcursor_size",
            "cursor_hide_when_typing",
            "touchpad_tap_button_map",
            "cursor_hide_after_inactive_ms",
            "warp_mouse_to_focus",
        ],
        _ => &[],
    }
}

fn template(scope: Scope, text: Option<&str>) -> io::Result<Value> {
    macro_rules! typed {
        ($ty:ident) => {{
            let local = text.map($ty::parse_kdl).unwrap_or_default();
            if let Some(raw) = text
                && local.render_kdl().map_err(|_| invalid())? != raw
            {
                return Err(invalid());
            }
            serde_json::to_value(local).map_err(|_| invalid())
        }};
    }
    match scope {
        Scope::Desktop => typed!(Desktop),
        Scope::Input => typed!(Input),
        _ => Err(invalid()),
    }
}

fn extract(scope: Scope, local: &Value) -> Fields {
    keys(scope)
        .iter()
        .filter_map(|key| {
            local
                .get(*key)
                .map(|v| (format!("managed.{key}"), v.clone()))
        })
        .collect()
}

pub(super) fn project(scope: Scope, text: &str) -> io::Result<Fields> {
    Ok(extract(scope, &template(scope, Some(text))?))
}

pub(super) fn render(scope: Scope, text: Option<&str>, fields: &Fields) -> io::Result<String> {
    let mut value = template(scope, text)?;
    for (key, v) in fields {
        let key = key
            .strip_prefix("managed.")
            .filter(|k| keys(scope).contains(k))
            .ok_or_else(invalid)?;
        *value.get_mut(key).ok_or_else(invalid)? = v.clone();
    }
    // Validate using the same numeric and enum constraints as the editor.
    // Equal reserialization rejects hidden values in the wire representation.
    macro_rules! typed {
        ($ty:ident) => {{
            let next = serde_json::from_value::<$ty>(value.clone()).map_err(|_| invalid())?;
            if serde_json::to_value(&next)? != value {
                return Err(invalid());
            }
            next.render_kdl().map_err(|_| invalid())
        }};
    }
    match scope {
        Scope::Desktop => typed!(Desktop),
        Scope::Input => typed!(Input),
        _ => Err(invalid()),
    }
}
