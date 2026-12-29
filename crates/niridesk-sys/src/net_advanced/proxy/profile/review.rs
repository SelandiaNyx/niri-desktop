//! Plan only the owned assignments in one immutable proxy revision.
//! Never create a missing alias for an existing key. In particular,
//! adding http_proxy next to HTTP_PROXY could silently redirect curl.
//! A preview exposes only constant key names, never URLs or bypass values.

use super::{
    ALIASES, HEADER, MANAGED, ProxyProfile, Snapshot, SystemOpsError, SystemProxyConfig,
    assignment, invalid, parse, validate_system_proxy_config,
};
use crate::net_advanced::environment_file::patch_assignments;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Impact {
    added: Vec<&'static str>,
    changed: Vec<&'static str>,
    removed: Vec<&'static str>,
    exists: bool,
    enabled: bool,
    credentials: bool,
    bypass_all: bool,
    partial: bool,
}

enum Edit {
    Keep,
    Save(Option<String>),
    Undo,
}

/// A review is consumed exactly once. A second click must obtain a fresh
/// revision. Never derive Debug or Serialize for the retained document.
pub struct ProxyReview {
    snapshot: Snapshot,
    edit: Edit,
    impact: Impact,
}

fn lines(raw: &str) -> BTreeMap<&str, &str> {
    raw.lines()
        .filter_map(|line| {
            let (key, _) = assignment(line)?;
            MANAGED.contains(&key).then_some((key, line))
        })
        .collect()
}

fn fields(cfg: &SystemProxyConfig) -> [&str; 4] {
    [
        &cfg.http_proxy,
        &cfg.https_proxy,
        &cfg.all_proxy,
        &cfg.no_proxy,
    ]
}

fn credentials(cfg: &SystemProxyConfig) -> bool {
    fields(cfg).into_iter().any(|v| v.contains('@'))
}

pub(super) fn partial(raw: &str) -> bool {
    let present = lines(raw);
    ALIASES
        .iter()
        .any(|pair| present.contains_key(pair[0]) != present.contains_key(pair[1]))
}

impl ProxyProfile {
    /// A one-sided key is deliberate until the user explicitly edits the
    /// raw file. Some HTTP clients ignore the upper-case variable entirely.
    pub fn has_single_alias(&self) -> bool {
        self.partial
    }

    pub fn bypasses_all(&self) -> bool {
        self.config.no_proxy.split(',').any(|item| item == "*")
    }

    /// Pure preflight. No manager, network, process environment or other
    /// drop-in can supply defaults for a draft.
    pub fn review(&self, cfg: &SystemProxyConfig) -> Result<ProxyReview, SystemOpsError> {
        let clean = if cfg.enabled {
            validate_system_proxy_config(cfg)?
        } else {
            SystemProxyConfig::default()
        };
        let raw = self.snapshot.text();
        let present = lines(raw);
        let mut changes = Vec::new();
        let mut remove = BTreeSet::new();
        for (pair, (prior, next)) in ALIASES
            .iter()
            .zip(fields(&self.config).into_iter().zip(fields(&clean)))
        {
            let exists = pair.iter().any(|key| present.contains_key(key));
            // A bypass-only file or an explicit empty value is not
            // permission to erase the user's configuration on a no-op.
            if !clean.enabled && !self.config.enabled || clean.enabled && exists && next == prior {
                continue;
            }
            for &key in pair {
                if exists && !present.contains_key(key) {
                    continue;
                }
                if next.is_empty() {
                    if exists {
                        remove.insert(key.to_owned());
                    }
                } else {
                    changes.push((key.to_owned(), next.to_owned()));
                }
            }
        }
        if changes.is_empty() && remove.is_empty() {
            return self.propose(Edit::Keep);
        }
        let next = patch_assignments(raw, HEADER, &changes, &remove)?;
        let actual = parse(next.as_deref().unwrap_or_default())?;
        if actual.enabled != clean.enabled || clean.enabled && clean != actual {
            return Err(invalid());
        }
        self.propose(Edit::Save(next))
    }

    pub fn review_undo(&self) -> Result<ProxyReview, SystemOpsError> {
        self.propose(Edit::Undo)
    }

    fn propose(&self, edit: Edit) -> Result<ProxyReview, SystemOpsError> {
        let snapshot = &self.snapshot;
        let proposed = match &edit {
            Edit::Keep => snapshot.exists().then(|| snapshot.text()),
            Edit::Save(value) => value.as_deref(),
            Edit::Undo => snapshot.undo_text().ok_or_else(invalid)?,
        };
        if !matches!(edit, Edit::Keep) {
            snapshot.validate_proposed(proposed)?;
        }
        let next = parse(proposed.unwrap_or_default())?;
        let old = lines(snapshot.text());
        let new = lines(proposed.unwrap_or_default());
        let mut impact = Impact {
            exists: proposed.is_some(),
            enabled: next.enabled,
            credentials: credentials(&self.config) || credentials(&next),
            bypass_all: next.no_proxy.split(',').any(|v| v == "*"),
            partial: partial(proposed.unwrap_or_default()),
            ..Impact::default()
        };
        for &key in MANAGED {
            match (old.get(key), new.get(key)) {
                (Some(_), None) => impact.removed.push(key),
                (None, Some(_)) => impact.added.push(key),
                (Some(before), Some(after)) if before != after => impact.changed.push(key),
                _ => {}
            }
        }
        Ok(ProxyReview {
            snapshot: snapshot.clone(),
            edit,
            impact,
        })
    }
}

impl ProxyReview {
    pub fn added(&self) -> &[&'static str] {
        &self.impact.added
    }
    pub fn changed(&self) -> &[&'static str] {
        &self.impact.changed
    }
    pub fn removed(&self) -> &[&'static str] {
        &self.impact.removed
    }
    pub fn creates_file(&self) -> bool {
        !self.snapshot.exists() && self.impact.exists
    }
    pub fn removes_file(&self) -> bool {
        self.snapshot.exists() && !self.impact.exists
    }
    pub fn enabled(&self) -> bool {
        self.impact.enabled
    }
    pub fn involves_credentials(&self) -> bool {
        self.impact.credentials
    }
    pub fn bypasses_all(&self) -> bool {
        self.impact.bypass_all
    }
    pub fn has_single_alias(&self) -> bool {
        self.impact.partial
    }
    pub fn unchanged(&self) -> bool {
        matches!(self.edit, Edit::Keep)
    }

    /// Even an unchanged form must re-read the file and history. A no-op
    /// must neither chmod a hand-written file nor consume a valid receipt.
    pub fn commit(self) -> Result<ProxyProfile, SystemOpsError> {
        let refreshed = match self.edit {
            Edit::Keep => self.snapshot.refresh()?,
            Edit::Undo => self.snapshot.undo()?,
            Edit::Save(next) => self.snapshot.save(next)?,
        };
        ProxyProfile::from_snapshot(refreshed)
    }
}
