//! Checked session proxy editor. Never project colliding uppercase/lowercase
//! values into a single switch, expose credentials in an error, or delete
//! hand-written assignments outside the eight keys this card owns.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::{
    SystemOpsError, SystemProxyConfig, parse_proxy_environment_d_conf,
    render_proxy_environment_d_conf, unquote_env_value, validate_system_proxy_config,
};
use crate::net_advanced::environment_file::{
    Kind, Snapshot, assignment, check_document, patch_assignments,
};

pub(super) const HEADER: &str = "# Managed by NiriDesk Studio · Isolated User-Session System Proxy Drop-in\n\
    # Safe to remove independently without affecting any sibling environment.d files.\n";

const MANAGED: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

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

    pub(super) fn at(path: &Path) -> Result<Self, SystemOpsError> {
        Self::from_snapshot(Snapshot::at(Kind::Proxy, path)?)
    }

    fn from_snapshot(snapshot: Snapshot) -> Result<Self, SystemOpsError> {
        Ok(Self {
            config: parse(snapshot.text())?,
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
        let rendered = if cfg.enabled {
            render_proxy_environment_d_conf(cfg)?
        } else {
            String::new()
        };
        let desired = rendered
            .lines()
            .filter_map(assignment)
            .collect::<BTreeMap<_, _>>();
        let old = self
            .snapshot
            .text()
            .lines()
            .filter_map(assignment)
            .collect::<BTreeMap<_, _>>();
        let mut changes = Vec::new();
        let mut remove = BTreeSet::new();
        for key in MANAGED.iter().copied() {
            match desired.get(key) {
                Some(value)
                    if old
                        .get(key)
                        .is_none_or(|was| unquote_env_value(was) != *value) =>
                {
                    changes.push((key.to_owned(), (*value).to_owned()));
                }
                None if old.contains_key(key) => {
                    remove.insert(key.to_owned());
                }
                _ => {}
            }
        }
        if changes.is_empty() && remove.is_empty() && !cfg.enabled {
            return Self::from_snapshot(self.snapshot.refresh()?);
        }
        let next = patch_assignments(self.snapshot.text(), HEADER, &changes, &remove)?;
        let preview = parse(next.as_deref().unwrap_or(""))?;
        if preview.enabled != cfg.enabled
            || cfg.enabled && preview != validate_system_proxy_config(cfg)?
        {
            return Err(invalid());
        }
        Self::from_snapshot(self.snapshot.save(next)?)
    }

    pub fn undo(&self) -> Result<Self, SystemOpsError> {
        Self::from_snapshot(self.snapshot.undo()?)
    }
}
