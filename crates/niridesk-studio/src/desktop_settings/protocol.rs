//! A single fixed schema/key per request. Native variants are reconstructed
//! only after validating the key's type and the declared GNOME schema range.
//! Values never contain a command, path to a file, arbitrary schema or key.

use niridesk_sys::{
    format_gtk_font_name, split_gtk_font_name, validate_cursor_size, validate_theme_id,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Key {
    Font,
    Mono,
    Icons,
    Cursor,
    Size,
    Animations,
    Contrast,
    TextScale,
    Reduced,
}

impl Key {
    pub(crate) fn schema(self) -> &'static str {
        match self {
            Self::Contrast | Self::Reduced => "org.gnome.desktop.a11y.interface",
            _ => "org.gnome.desktop.interface",
        }
    }
    pub(super) fn path(self) -> &'static str {
        match self {
            Self::Contrast | Self::Reduced => "/org/gnome/desktop/a11y/interface/",
            _ => "/org/gnome/desktop/interface/",
        }
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Font => "font-name",
            Self::Mono => "monospace-font-name",
            Self::Icons => "icon-theme",
            Self::Cursor => "cursor-theme",
            Self::Size => "cursor-size",
            Self::Animations => "enable-animations",
            Self::Contrast => "high-contrast",
            Self::TextScale => "text-scaling-factor",
            Self::Reduced => "reduced-motion",
        }
    }

    pub(super) fn signature(self) -> &'static str {
        match self {
            Self::Font | Self::Mono | Self::Icons | Self::Cursor | Self::Reduced => "s",
            Self::Contrast | Self::Animations => "b",
            Self::Size => "i",
            Self::TextScale => "d",
        }
    }

    /// Preserve installed custom values when replacing them would be
    /// irreversible. The editor offers a narrower range than some schemas.
    pub(super) fn accepts(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Font | Self::Mono, Value::Name(s)) => {
                let (family, pt) = split_gtk_font_name(s);
                pt.and_then(|size| format_gtk_font_name(&family, size).ok())
                    .as_ref()
                    == Some(s)
            }
            (Self::Icons | Self::Cursor, Value::Name(s)) => {
                validate_theme_id(s).is_ok_and(|v| &v == s)
            }
            (Self::Reduced, Value::Name(s)) => matches!(s.as_str(), "reduce" | "no-preference"),
            (Self::Size, Value::Size(n)) => {
                u32::try_from(*n).is_ok_and(|n| validate_cursor_size(n).is_ok())
            }
            (Self::Animations | Self::Contrast, Value::Flag(_)) => true,
            (Self::TextScale, Value::Scale(n)) => (0.5..=3.0).contains(&f64::from_bits(*n)),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Value {
    Name(String),
    Size(i32),
    Flag(bool),
    /// Exact bits avoid rounding the user's prior scale during JSON transport.
    Scale(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    pub key: Key,
    pub current: Value,
    pub default: Value,
    pub user: Option<Value>,
    pub writable: bool,
    pub(super) bus: String,
}

impl State {
    #[cfg(test)]
    pub(crate) fn fixture(key: Key, current: Value) -> Self {
        Self {
            key,
            current: current.clone(),
            default: current,
            user: None,
            writable: true,
            bus: "fixture".into(),
        }
    }
    pub(crate) fn validate(&self, next: &Option<Value>) -> Result<(), Issue> {
        if !self.writable {
            return Err(Issue::Locked);
        }
        if self.user.as_ref().is_some_and(|old| !self.key.accepts(old))
            || next.as_ref().is_some_and(|new| !self.key.accepts(new))
        {
            return Err(Issue::Unsupported);
        }
        if self.user.as_ref().unwrap_or(&self.default) != &self.current {
            return Err(Issue::Changed);
        }
        Ok(())
    }

    pub(crate) fn expected(&self, next: Option<Value>) -> Self {
        Self {
            current: next.as_ref().unwrap_or(&self.default).clone(),
            user: next,
            ..self.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Issue {
    Offline,
    Backend,
    Missing,
    Locked,
    Unsupported,
    Changed,
    Unverified,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Request {
    Inspect(Key),
    Change { prior: State, next: Option<Value> },
}
