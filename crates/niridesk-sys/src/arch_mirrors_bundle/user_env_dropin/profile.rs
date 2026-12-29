//! Editable view of 61-niridesk-user-env.conf. Explicit edits preserve all
//! untouched records, including custom formatting and unsupported assignments.
//! Proxy bindings in a later environment.d file could override the proxy card,
//! so they are never created, changed or silently removed by this editor.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    MAX_USER_ENV_VARS, SystemOpsError, UserEnvEntry, format_systemd_env_value,
    unquote_systemd_env_value, validate_env_value, validate_posix_env_key,
};
use crate::net_advanced::environment_file::{
    Kind, Snapshot, assignment, check_document, patch_assignments, proxy_key,
};

pub(super) const HEADER: &str = "# Managed by NiriDesk Studio · Isolated User Session Environment Variables\n\
    # Completely isolated from 60-niridesk-proxy.conf.\n";

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("conflicting, reserved or invalid environment assignment".into())
}

/// Opaque revision and displayable rows for the Studio environment card.
/// No Debug implementation: some values can be credentials.
#[derive(Clone)]
pub struct UserEnvironment {
    snapshot: Snapshot,
    entries: Vec<UserEnvEntry>,
    protected: BTreeSet<String>,
    has_proxy: bool,
}

fn parse(raw: &str) -> Result<(Vec<UserEnvEntry>, BTreeSet<String>, bool), SystemOpsError> {
    check_document(raw)?;
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut protected = BTreeSet::new();
    let mut has_proxy = false;
    for (key, value) in raw.lines().filter_map(assignment) {
        if proxy_key(key) {
            has_proxy = true;
            continue;
        }
        let Ok(key) = validate_posix_env_key(key) else {
            continue;
        };
        if !seen.insert(key.clone()) {
            return Err(invalid());
        }
        let unquoted = unquote_systemd_env_value(value);
        let Ok(value) = validate_env_value(&unquoted) else {
            protected.insert(key);
            continue;
        };
        if entries.len() >= MAX_USER_ENV_VARS {
            return Err(invalid());
        }
        entries.push(UserEnvEntry { key, value });
    }
    Ok((entries, protected, has_proxy))
}

impl UserEnvironment {
    pub(crate) fn validate_text(raw: &str) -> Result<(), SystemOpsError> {
        parse(raw).map(|_| ())
    }

    pub(crate) fn owns_assignment(key: &str, raw_value: &str) -> bool {
        !proxy_key(key)
            && validate_posix_env_key(key).is_ok()
            && validate_env_value(&unquote_systemd_env_value(raw_value)).is_ok()
    }

    pub fn load() -> Result<Self, SystemOpsError> {
        Self::from_snapshot(Snapshot::load(Kind::Variables)?)
    }
    pub(super) fn at(path: &Path) -> Result<Self, SystemOpsError> {
        Self::from_snapshot(Snapshot::at(Kind::Variables, path)?)
    }

    fn from_snapshot(snapshot: Snapshot) -> Result<Self, SystemOpsError> {
        let (entries, protected, has_proxy) = parse(snapshot.text())?;
        Ok(Self {
            snapshot,
            entries,
            protected,
            has_proxy,
        })
    }

    pub fn entries(&self) -> &[UserEnvEntry] {
        &self.entries
    }
    pub fn path(&self) -> PathBuf {
        self.snapshot.path()
    }
    pub fn can_undo(&self) -> bool {
        self.snapshot.can_undo()
    }
    pub fn has_proxy_overrides(&self) -> bool {
        self.has_proxy
    }
    pub fn reserved(key: &str) -> bool {
        proxy_key(key)
    }

    // Legacy callers pass only a list, with no original revision indicating
    // which absent rows they meant to delete. Only infer removal when the
    // previous generated file and its undo record still match byte for byte.
    pub(super) fn save_list(&self, entries: &[UserEnvEntry]) -> Result<Self, SystemOpsError> {
        if self.can_undo()
            && super::render_user_env_conf(&self.entries)
                .is_ok_and(|raw| raw == self.snapshot.text())
        {
            return self.save(entries);
        }
        let mut merged = entries.to_vec();
        for old in &self.entries {
            if !entries.iter().any(|e| e.key.trim() == old.key) {
                merged.push(old.clone());
            }
        }
        self.save(&merged)
    }

    /// Commit the rows edited from this particular view. Omitting an editable
    /// row is an explicit deletion. All uneditable lines remain untouched.
    pub fn save(&self, entries: &[UserEnvEntry]) -> Result<Self, SystemOpsError> {
        if entries.len() > MAX_USER_ENV_VARS {
            return Err(invalid());
        }
        let mut desired = BTreeMap::new();
        let mut changes = Vec::new();
        for entry in entries {
            let key = validate_posix_env_key(&entry.key)?;
            if proxy_key(&key) || self.protected.contains(&key) {
                return Err(invalid());
            }
            let value = validate_env_value(&entry.value)?;
            if desired.insert(key.clone(), value.clone()).is_some() {
                return Err(invalid());
            }
            if !self
                .entries
                .iter()
                .any(|e| e.key == key && e.value == value)
            {
                changes.push((key, format_systemd_env_value(&value)));
            }
        }
        let remove: BTreeSet<_> = self
            .entries
            .iter()
            .filter(|e| !desired.contains_key(&e.key))
            .map(|e| e.key.clone())
            .collect();
        if changes.is_empty() && remove.is_empty() {
            return Self::from_snapshot(self.snapshot.refresh()?);
        }
        let next = patch_assignments(self.snapshot.text(), HEADER, &changes, &remove)?;
        let (preview, _, _) = parse(next.as_deref().unwrap_or(""))?;
        if preview.len() != desired.len()
            || preview
                .iter()
                .any(|e| desired.get(&e.key) != Some(&e.value))
        {
            return Err(invalid());
        }
        Self::from_snapshot(self.snapshot.save(next)?)
    }

    pub fn undo(&self) -> Result<Self, SystemOpsError> {
        Self::from_snapshot(self.snapshot.undo()?)
    }
}
