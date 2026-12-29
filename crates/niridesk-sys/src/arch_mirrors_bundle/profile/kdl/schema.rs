//! Exact declarative KDL selectors, independent of hardware IDs. A change can
//! only address existing literal values. Unknown nodes, compositor commands,
//! output geometry, arguments, include names and XKB options are never copied.

use super::{Scope, Value};

fn color(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s == "transparent"
            || s.strip_prefix('#').is_some_and(|rgb| {
                matches!(rgb.len(), 6 | 8) && rgb.bytes().all(|b| b.is_ascii_hexdigit())
            })
    })
}

pub(super) fn allowed(scope: Scope, address: &str, value: &Value) -> bool {
    let int = |lo, hi| value.as_i64().is_some_and(|v| (lo..=hi).contains(&v));
    let number = |lo, hi| value.as_f64().is_some_and(|v| (lo..=hi).contains(&v));
    match scope {
        Scope::Input => match address {
            "input/keyboard/repeat-delay" => int(100, 2000),
            "input/keyboard/repeat-rate" => int(1, 100),
            "input/keyboard/track-layout" => matches!(value.as_str(), Some("window" | "global")),
            "input/mouse/accel-profile" | "input/touchpad/accel-profile" => {
                matches!(value.as_str(), Some("flat" | "adaptive"))
            }
            "input/mouse/accel-speed" | "input/touchpad/accel-speed" => number(-1., 1.),
            "input/mouse/scroll-factor" => number(0.1, 5.),
            "input/touchpad/scroll-method" => matches!(value.as_str(), Some("two-finger" | "edge")),
            "input/touchpad/tap-button-map" => matches!(
                value.as_str(),
                Some("left-right-middle" | "left-middle-right")
            ),
            "cursor/xcursor-size" => int(12, 96),
            "cursor/hide-after-inactive-ms" => int(100, 60000),
            _ => false,
        },
        Scope::Animation => {
            let Some((kind, field)) = address
                .strip_prefix("animations/")
                .and_then(|s| s.split_once('/'))
            else {
                return false;
            };
            if !matches!(
                kind,
                "workspace-switch"
                    | "horizontal-view-movement"
                    | "window-movement"
                    | "window-resize"
                    | "overview-open-close"
                    | "config-notification-open-close"
                    | "screenshot-ui-open"
                    | "window-open"
                    | "window-close"
            ) {
                return false;
            }
            match field {
                "spring.damping-ratio" => number(0.1, 5.),
                "spring.stiffness" => int(10, 5000),
                "spring.epsilon" => number(0.00001, 0.1),
                "duration-ms" => int(0, 2000),
                "curve" => matches!(
                    value.as_str(),
                    Some("ease-out-expo" | "ease-out-cubic" | "ease-out-quad")
                ),
                _ => false,
            }
        }
        Scope::Desktop | Scope::Layout | Scope::DisplayColors => {
            let Some((section, field)) = address.rsplit_once('/') else {
                return false;
            };
            if scope == Scope::DisplayColors {
                return match section {
                    "layout" if field == "background-color" => color(value),
                    "overview" if field == "backdrop-color" => color(value),
                    "layout/shadow" if field == "color" => color(value),
                    "layout/focus-ring"
                    | "layout/tab-indicator"
                    | "layout/insert-hint"
                    | "recent-windows/highlight" => match field {
                        "active-color"
                        | "inactive-color"
                        | "urgent-color"
                        | "active-gradient.from"
                        | "active-gradient.to"
                        | "gradient.from"
                        | "gradient.to" => color(value),
                        "active-gradient.angle" | "gradient.angle" => int(0, 360),
                        _ => false,
                    },
                    _ => false,
                };
            }
            match (section, field) {
                ("layout", "gaps") => int(0, 128),
                ("layout", "center-focused-column") => {
                    matches!(value.as_str(), Some("never" | "always" | "on-overflow"))
                }
                ("layout/default-column-width", "proportion") => number(0.15, 1.0),
                ("layout/preset-column-widths", f)
                    if f.strip_prefix("proportion#")
                        .and_then(|k| k.parse::<u8>().ok())
                        .is_some_and(|n| n < 32) =>
                {
                    number(0.1, 1.0)
                }
                ("layout/struts", "left" | "right" | "top" | "bottom") => int(-256, 512),
                ("layout/focus-ring" | "layout/border" | "layout/tab-indicator", "width") => {
                    int(1, 16)
                }
                ("layout/shadow", "softness" | "spread") => int(0, 64),
                ("layout/shadow", "offset.x" | "offset.y") => int(-64, 64),
                ("layout/tab-indicator", "gap" | "gaps-between-tabs" | "corner-radius") => {
                    int(0, 32)
                }
                ("layout/tab-indicator", "length.total-proportion") => number(0.05, 1.),
                ("layout/tab-indicator", "position") => {
                    matches!(value.as_str(), Some("top" | "bottom" | "left" | "right"))
                }
                ("overview", "zoom") => number(0.1, 1.),
                ("animations", "slowdown") => number(0.1, 5.),
                _ => false,
            }
        }
        _ => false,
    }
}
