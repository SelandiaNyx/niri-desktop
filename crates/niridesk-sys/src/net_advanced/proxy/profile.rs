//! Checked session proxy editor. Never project colliding uppercase/lowercase
//! values into a single switch, expose credentials in an error, or delete
//! hand-written assignments outside the eight keys this card owns.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::{
    SystemOpsError, SystemProxyConfig, parse_proxy_environment_d_conf, unquote_env_value,
    validate_system_proxy_config,
};
use crate::net_advanced::environment_file::{Kind, Snapshot, assignment, check_document};

mod review;
pub use review::ProxyReview;
#[cfg(test)]
mod tests;

pub(super) const HEADER: &str = "# Managed by NiriDesk Studio · Isolated User-Session System Proxy Drop-in\n\
    # Safe to remove independently without affecting any sibling environment.d files.\n";

const ALIASES: [[&str; 2]; 4] = [
    ["HTTP_PROXY", "http_proxy"],
    ["HTTPS_PROXY", "https_proxy"],
    ["ALL_PROXY", "all_proxy"],
    ["NO_PROXY", "no_proxy"],
];
const MANAGED: &[&str] = ALIASES.as_flattened();

pub(super) fn empty() -> SystemProxyConfig {
    SystemProxyConfig {
        no_proxy: "localhost,127.0.0.1,::1".into(),
        ..Default::default()
    }
}

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("invalid or conflicting proxy environment assignments".into())
}

fn parse(raw: &str) -> Result<SystemProxyConfig, SystemOpsError> {
    check_document(raw)?;
    let mut keys = BTreeSet::new();
    let mut values = BTreeMap::new();
    for (key, raw_value) in raw.lines().filter_map(assignment) {
        if !MANAGED.contains(&key) {
            // Some clients fold mixed-case aliases. Editing the same
            // logical key while ignoring one such value is ambiguous.
            if MANAGED.iter().any(|known| key.eq_ignore_ascii_case(known)) {
                return Err(invalid());
            }
            continue;
        }
        if !keys.insert(key)
            || raw_value
                .chars()
                .any(|c| c.is_control() || crate::http_client::is_bidi_format_char(c))
        {
            return Err(invalid());
        }
        let value = unquote_env_value(raw_value);
        if let Some(other) = values.insert(key.to_ascii_uppercase(), value.clone())
            && other != value
        {
            return Err(invalid());
        }
    }
    if keys.is_empty() {
        return Ok(empty());
    }
    validate_system_proxy_config(&parse_proxy_environment_d_conf(raw)).map_err(|_| invalid())
}

/// Contains the exact state seen by this card. Callers may edit a copy of
/// config, but only the opaque file snapshot can authorize a save or undo.
#[derive(Clone)]
pub struct ProxyProfile {
    pub(super) config: SystemProxyConfig,
    snapshot: Snapshot,
    partial: bool,
}

impl ProxyProfile {
    pub(crate) fn validate_text(raw: &str) -> Result<(), SystemOpsError> {
        parse(raw).map(|_| ())
    }

    pub(crate) fn owns_key(key: &str) -> bool {
        MANAGED.contains(&key)
    }

    pub fn load() -> Result<Self, SystemOpsError> {
        Self::from_snapshot(Snapshot::load(Kind::Proxy)?)
    }

    /// Inspect just the saved drop-in on a worker. No environment lookup
    /// beyond the config path, no undo, probing of applications or network.
    /// Absence is distinct from an empty file and from an unreadable file.
    pub fn read_saved() -> Result<Option<SystemProxyConfig>, SystemOpsError> {
        let root = crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?;
        Self::read_saved_at(&root)
    }

    pub(crate) fn read_saved_at(root: &Path) -> Result<Option<SystemProxyConfig>, SystemOpsError> {
        let Some(raw) = Snapshot::saved_proxy_text(root)? else {
            return Ok(None);
        };
        // Keep the existing audit's syntax checks for unrelated assignments,
        // but never echo a malformed line or address back to a passive caller.
        crate::system_ops::config_manager::validate_proxy_env_dropin_text(&raw)
            .map_err(|_| invalid())?;
        parse(&raw).map(Some)
    }

    pub(super) fn at(path: &Path) -> Result<Self, SystemOpsError> {
        Self::from_snapshot(Snapshot::at(Kind::Proxy, path)?)
    }

    fn from_snapshot(snapshot: Snapshot) -> Result<Self, SystemOpsError> {
        Ok(Self {
            config: parse(snapshot.text())?,
            partial: review::partial(snapshot.text()),
            snapshot,
        })
    }

    pub fn config(&self) -> &SystemProxyConfig {
        &self.config
    }
    pub fn can_undo(&self) -> bool {
        self.snapshot.can_undo()
    }

    pub fn save(&self, cfg: &SystemProxyConfig) -> Result<Self, SystemOpsError> {
        self.review(cfg)?.commit()
    }

    pub fn undo(&self) -> Result<Self, SystemOpsError> {
        self.review_undo()?.commit()
    }
}
