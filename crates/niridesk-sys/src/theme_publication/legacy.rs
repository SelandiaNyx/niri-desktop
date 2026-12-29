//! Identify the two old stock palettes and prior terminal consent separately.
//! Consent requires three independent facts. A default or
//! malformed preference, inactive import or modified override is not consent.
//! The old Niri import is HOME-relative, never an arbitrary XDG relocation.

use super::{LIMIT, files::Roots};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    terminal_config::{
        ALACRITTY_OVERRIDES_IMPORT_STR, ALACRITTY_THEME_IMPORT_STR, TerminalStudioPrefs,
        render_alacritty_overrides_toml,
    },
};
use std::ffi::OsStr;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Evidence {
    preference: Snapshot,
    config: Snapshot,
    overrides: Snapshot,
}

impl Evidence {
    pub(super) fn read(roots: &Roots) -> Option<Self> {
        if roots.home_config.as_ref() != Some(&roots.config) {
            return None;
        }
        let uid = effective_uid();
        let state = Directory::open(&roots.state, uid).ok()?;
        let preference = state
            .read(OsStr::new("terminal-studio.json"), LIMIT)
            .ok()??;
        let prefs: TerminalStudioPrefs = serde_json::from_slice(&preference.data).ok()?;
        if !prefs.follow_niridesk_theme || prefs.sanitized().ok()? != prefs {
            return None;
        }
        let dir = Directory::open(&roots.config, uid)
            .ok()?
            .child(OsStr::new("alacritty"), false, false)
            .ok()?;
        let config = dir.read(OsStr::new("alacritty.toml"), LIMIT).ok()??;
        let overrides = dir
            .read(OsStr::new("niridesk-overrides.toml"), LIMIT)
            .ok()??;
        if render_alacritty_overrides_toml(&prefs).ok()?.as_bytes() != overrides.data {
            return None;
        }
        let root: toml::Table = toml::from_str(std::str::from_utf8(&config.data).ok()?).ok()?;
        if root.contains_key("import") {
            return None;
        }
        let imports = root.get("general")?.as_table()?.get("import")?.as_array()?;
        let imports = imports
            .iter()
            .map(toml::Value::as_str)
            .collect::<Option<Vec<_>>>()?;
        if !imports.ends_with(&[ALACRITTY_THEME_IMPORT_STR, ALACRITTY_OVERRIDES_IMPORT_STR])
            || imports
                .iter()
                .filter(|&&v| {
                    matches!(
                        v,
                        ALACRITTY_THEME_IMPORT_STR | ALACRITTY_OVERRIDES_IMPORT_STR
                    )
                })
                .count()
                != 2
        {
            return None;
        }
        state.verify().ok()?;
        dir.verify().ok()?;
        Some(Self {
            preference,
            config,
            overrides,
        })
    }
}

/// Shipped Niri resources from c5d7e2d7 predate the extra popup selectors
/// and the updated terminal selection colors. The live checkout can contain
/// user edits, so never embed its bytes or infer authorship from the header.
/// A match only makes a file eligible for review, it grants no subscription.
pub(super) fn stock_palette(target: super::Target, text: &str) -> bool {
    let expected = match target.relative() {
        "niri/theme/theme.kdl" => {
            "8c99617e5210499cc53b53e792029dd83d2d94a480211d9159e48f232670801a"
        }
        "niri/theme/alacritty.toml" => {
            "980152e9b73fdedcc0f4740e00a4c15e9fa64a5d9aca7474c90e4a70d5467ed7"
        }
        _ => return false,
    };
    crate::db::sha256_hex(text.as_bytes()) == expected
}
