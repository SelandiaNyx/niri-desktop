//! The portable format carries typed changes, never a file to install. The
//! immutable IDs below are the only bridge from bundle names to local files.
//! V1 paths outside the table remain visible but cannot get a writable plan.

mod colors;
mod kdl;
mod preferences;
#[cfg(test)]
mod tests;

use super::bundle_export::PortableFileCategory;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
};

pub(super) type Fields = BTreeMap<String, Value>;
pub(super) const LIMIT: usize = 256 * 1024;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

macro_rules! profiles {
    ($($case:ident: $id:literal => $old:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum PortableScope { $($case),+ }
        impl PortableScope {
            pub const ALL: &[Self] = &[$(Self::$case),+];
            pub(super) fn archive(self) -> &'static str {
                match self { $(Self::$case => concat!("profiles/", $id, ".json")),+ }
            }
            pub(super) fn legacy(self) -> &'static str {
                match self { $(Self::$case => $old),+ }
            }
        }
    }
}

profiles! {
    Appearance: "appearance" => "state/appearance.json",
    NightLight: "night-light" => "state/night-light.json",
    Performance: "performance" => "state/performance.json",
    Idle: "idle" => "state/power.json",
    Language: "language" => "state/language.json",
    DayNight: "day-night" => "state/day-night-schedule.json",
    Desktop: "desktop" => "niri/conf/desktop-settings.kdl",
    Input: "input" => "niri/conf/input.kdl",
    Layout: "layout" => "niri/conf/layout.kdl",
    Animation: "animation" => "niri/conf/animations.kdl",
    DisplayColors: "display-colors" => "niri/theme/theme.kdl",
    ThemeTerminal: "theme-terminal" => "niri/theme/alacritty.toml",
    Terminal: "terminal" => "config/alacritty/alacritty.toml",
}

impl PortableScope {
    pub(super) fn of(name: &str, version: u32) -> Option<Self> {
        Self::ALL.iter().copied().find(|p| {
            if version == 1 {
                *p != Self::DayNight && p.legacy() == name
            } else {
                p.archive() == name
            }
        })
    }

    pub fn category(self) -> PortableFileCategory {
        if self.legacy().starts_with("state/") {
            PortableFileCategory::NiriDeskState
        } else if self.legacy().starts_with("config/") {
            PortableFileCategory::DesktopConfig
        } else {
            PortableFileCategory::NiriConfig
        }
    }

    pub(super) fn kdl_path(self) -> Option<&'static str> {
        self.legacy()
            .strip_prefix("niri/")
            .filter(|p| p.ends_with(".kdl"))
    }

    pub(super) fn projection(self, text: &str) -> io::Result<Fields> {
        if text.len() > LIMIT || text.contains('\0') {
            return Err(invalid());
        }
        match self {
            Self::Terminal | Self::ThemeTerminal => colors::project(text),
            _ if self.kdl_path().is_some() => kdl::project(self, text),
            _ => preferences::project(self, text),
        }
    }

    /// Validate v2 without depending on a valid target or an installed
    /// compositor. A complete profile is self-describing and duplicate-free.
    pub(super) fn decode(self, raw: &[u8]) -> io::Result<Fields> {
        if raw.len() > LIMIT {
            return Err(invalid());
        }
        let values: Fields = serde_json::from_slice(raw).map_err(|_| invalid())?;
        if values.is_empty() || values.len() > 128 || serde_json::to_vec(&values)? != raw {
            return Err(invalid());
        }
        match self {
            Self::Terminal | Self::ThemeTerminal => colors::validate(&values)?,
            _ if self.kdl_path().is_some() => kdl::validate(self, &values)?,
            _ => {
                if self.projection(std::str::from_utf8(raw).map_err(|_| invalid())?)? != values {
                    return Err(invalid());
                }
            }
        }
        Ok(values)
    }

    /// Patching the previous bytes must reproduce the new image exactly.
    /// This applies to untrusted on-disk receipt originals as well as imports.
    pub(super) fn patch(self, original: Option<&str>, fields: &Fields) -> io::Result<String> {
        let text = match self {
            Self::Terminal | Self::ThemeTerminal => {
                colors::patch(original.ok_or_else(invalid)?, fields)?
            }
            _ if self.kdl_path().is_some() => {
                kdl::patch(self, original.ok_or_else(invalid)?, fields)?
            }
            _ => preferences::patch(self, original, fields)?,
        };
        let result = self.projection(&text)?;
        if fields.iter().any(|(k, v)| result.get(k) != Some(v)) {
            return Err(invalid());
        }
        Ok(text)
    }
}
