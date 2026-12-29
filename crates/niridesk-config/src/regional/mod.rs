//! Review one system language or virtual-console assignment at a time.
//! The same grammar, installed choices and file identity checks run without
//! privileges in Studio and again inside the fixed-target administrator.
//! Never source shell text, change the XKB layout or invoke setfont/loadkeys.

mod catalog;
mod document;
mod resources;
#[cfg(test)]
mod tests;

use crate::SystemTarget;
pub use catalog::{Context, read_public};
pub use document::{Settings, inspect, render, validate_change};

pub const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Language,
    Keymap,
    Font,
}

impl Field {
    pub const ALL: [Self; 3] = [Self::Language, Self::Keymap, Self::Font];

    /// The list shows the same UTF-8 spelling as localed. Keep an existing
    /// spelling byte-for-byte when it already denotes the selected language.
    pub fn is_choice(self, current: Option<&str>, value: &str) -> bool {
        current.is_some_and(|s| {
            s == value
                || (self == Self::Language
                    && resources::normalized(s) == resources::normalized(value))
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Language => "LANG",
            Self::Keymap => "KEYMAP",
            Self::Font => "FONT",
        }
    }

    pub const fn target(self) -> SystemTarget {
        match self {
            Self::Language => SystemTarget::Locale,
            Self::Keymap | Self::Font => SystemTarget::Console,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unsupported,
    Duplicate,
    Unavailable,
    NotInstalled,
    Unrelated,
    Unchanged,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // No user text or filename is part of a protocol error.
        f.write_str(match self {
            Self::Unsupported => "unsupported assignment",
            Self::Duplicate => "duplicate assignment",
            Self::Unavailable => "installed choices unavailable",
            Self::NotInstalled => "choice not installed",
            Self::Unrelated => "one regional setting per edit",
            Self::Unchanged => "unchanged setting",
        })
    }
}
impl std::error::Error for Issue {}
