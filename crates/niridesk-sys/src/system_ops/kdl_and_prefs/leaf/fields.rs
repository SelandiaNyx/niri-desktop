//! The four structured forms can address only these fields. A shortcut
//! on the appearance page has an even smaller scope: animations only.
//! Source values and writable ranges differ intentionally. For example
//! a custom delay remains visible without being coerced to a slider tick.

use super::super::{kdl_helpers::is_valid_kdl_hex_color, reviewed::Leaf};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Layout,
    Input,
    Overview,
    Gestures,
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Column,
    Gaps,
    Ring,
    Focus,
    Motion,
    Slowdown,
    Keyboard,
    Delay,
    Rate,
    NumLock,
    MouseCurve,
    MouseSpeed,
    MouseNatural,
    HideDelay,
    Warp,
    TouchSpeed,
    Tap,
    DisableWhileTyping,
    TouchNatural,
    TapMap,
    Zoom,
    Backdrop,
    Shadow,
    Corners,
    ViewScroll,
    WorkspaceSwitch,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// No explicit declaration in this leaf. Not a live value.
    Unset,
    On(bool),
    Number(f64),
    Choice(String),
    Keyboard {
        layout: String,
        variant: String,
    },
    /// Top left, top right, bottom left, bottom right (least significant first).
    Corners(u8),
}

pub type Values = BTreeMap<Key, Value>;

impl Group {
    pub(super) fn leaf(self) -> Leaf {
        match self {
            Self::Layout | Self::Overview | Self::Motion => Leaf::Desktop,
            Self::Input | Self::Gestures => Leaf::Input,
        }
    }
    pub fn keys(self) -> &'static [Key] {
        use Key::*;
        match self {
            Self::Layout => &[Column, Gaps, Ring, Focus, Motion, Slowdown],
            Self::Input => &[
                Keyboard,
                Delay,
                Rate,
                NumLock,
                MouseCurve,
                MouseSpeed,
                MouseNatural,
                HideDelay,
                Warp,
                TouchSpeed,
                Tap,
                DisableWhileTyping,
                TouchNatural,
                TapMap,
            ],
            Self::Overview => &[Zoom, Backdrop, Shadow],
            Self::Gestures => &[Corners, ViewScroll, WorkspaceSwitch],
            Self::Motion => &[Motion],
        }
    }
    pub fn catalog(self) -> &'static str {
        self.leaf().id()
    }
    pub fn relative(self) -> &'static str {
        self.leaf().relative()
    }
}

impl Key {
    // The keyboard pair and hot corners represent one logical choice each.
    // Their path below names the parent, not an editable free-form group.
    pub(super) fn path(self) -> &'static [&'static str] {
        match self {
            Self::Column => &["layout", "default-column-width", "proportion"],
            Self::Gaps => &["layout", "gaps"],
            Self::Ring => &["layout", "focus-ring", "width"],
            Self::Focus => &["input", "focus-follows-mouse"],
            Self::Motion => &["animations", "off"],
            Self::Slowdown => &["animations", "slowdown"],
            Self::Keyboard => &["input", "keyboard", "xkb"],
            Self::Delay => &["input", "keyboard", "repeat-delay"],
            Self::Rate => &["input", "keyboard", "repeat-rate"],
            Self::NumLock => &["input", "keyboard", "numlock"],
            Self::MouseCurve => &["input", "mouse", "accel-profile"],
            Self::MouseSpeed => &["input", "mouse", "accel-speed"],
            Self::MouseNatural => &["input", "mouse", "natural-scroll"],
            Self::HideDelay => &["cursor", "hide-after-inactive-ms"],
            Self::Warp => &["input", "warp-mouse-to-focus"],
            Self::TouchSpeed => &["input", "touchpad", "accel-speed"],
            Self::Tap => &["input", "touchpad", "tap"],
            Self::DisableWhileTyping => &["input", "touchpad", "dwt"],
            Self::TouchNatural => &["input", "touchpad", "natural-scroll"],
            Self::TapMap => &["input", "touchpad", "tap-button-map"],
            Self::Zoom => &["overview", "zoom"],
            Self::Backdrop => &["overview", "backdrop-color"],
            Self::Shadow => &["overview", "workspace-shadow"],
            Self::Corners => &["gestures", "hot-corners"],
            Self::ViewScroll => &["gestures", "dnd-edge-view-scroll", "trigger-width"],
            Self::WorkspaceSwitch => &["gestures", "dnd-edge-workspace-switch", "trigger-height"],
        }
    }
    pub fn accepts(self, value: &Value) -> bool {
        use Key::*;
        match (self, value) {
            (
                Zoom | Backdrop | Shadow | HideDelay | Warp | TapMap | ViewScroll | WorkspaceSwitch,
                Value::Unset,
            ) => true,
            (
                Focus | Motion | NumLock | MouseNatural | Tap | DisableWhileTyping | TouchNatural
                | Shadow,
                Value::On(_),
            ) => true,
            (Keyboard, Value::Keyboard { layout, variant }) => matches!(
                (layout.as_str(), variant.as_str()),
                ("us" | "gb" | "de" | "jp", "") | ("us", "intl")
            ),
            (Corners, Value::Corners(mask)) => *mask <= 15,
            (Backdrop, Value::Choice(text)) => is_valid_kdl_hex_color(text),
            (MouseCurve, Value::Choice(text)) => matches!(text.as_str(), "flat" | "adaptive"),
            (TapMap, Value::Choice(text)) => {
                matches!(text.as_str(), "left-right-middle" | "left-middle-right")
            }
            (Warp, Value::Choice(text)) => {
                matches!(text.as_str(), "" | "center-xy" | "center-xy-always")
            }
            (_, Value::Number(n)) if n.is_finite() => self.number(*n),
            _ => false,
        }
    }
    fn number(self, x: f64) -> bool {
        let integer =
            |lo: u32, hi: u32| x.fract() == 0.0 && (f64::from(lo)..=f64::from(hi)).contains(&x);
        match self {
            Self::Column => [0.33333, 0.5, 0.66667, 1.0].contains(&x),
            Self::Gaps => integer(0, 32),
            Self::Ring => integer(1, 4),
            Self::Slowdown => (0.25..=3.).contains(&x),
            Self::Delay => integer(150, 800),
            Self::Rate => integer(15, 80),
            Self::MouseSpeed | Self::TouchSpeed => (-1.0..=1.0).contains(&x),
            Self::HideDelay => [3000., 5000., 10000.].contains(&x),
            Self::Zoom => (0.25..=1.0).contains(&x),
            // The absence of either key inherits a non-zero trigger.
            // The compositor explicitly treats a zero edge as disabled.
            Self::ViewScroll | Self::WorkspaceSwitch => integer(0, 500),
            _ => false,
        }
    }
}
