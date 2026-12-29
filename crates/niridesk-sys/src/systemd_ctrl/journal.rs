//! One durable, reversible install snapshot per scope below XDG_STATE_HOME/niridesk/
//! systemd/{user,system}.json. A lock spans revalidation, change and readback.
//! No unit contents, path from disk or argv are replayed. An undo must generate a
//! fresh reviewed plan matching the exact definition and reconstructible link set.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::snapshot::{Snapshot, Target};
use super::{ServiceError, check_service_action};
use crate::db::sha256_hex;
use crate::fs_safe::{ensure_owned_private_dir, resolve_xdg_dir_strict};
use crate::managed_file::{self, DirectoryLock, Image, anchored, open_dir};
use crate::system_ops::SystemdUnitAction;

const LIMIT: usize = 4096;

fn directory() -> Result<PathBuf, ServiceError> {
    resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")
        .map(|root| root.join("niridesk/systemd"))
        .map_err(|_| ServiceError::Snapshot)
}

fn file(user: bool) -> &'static str {
    if user { "user.json" } else { "system.json" }
}

/// Only opaque digests persist. Neither launcher paths nor activation names from
/// a snapshot may be used as authority. The view must rediscover both independently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApplicationProof {
    pub scope: String,
    pub activation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    unit: String,
    user: bool,
    package: Option<String>,
    previously_enabled: bool,
    signature: String,
    #[serde(default)]
    guarded: bool,
    #[serde(default)]
    confirmed_links: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    application: Option<ApplicationProof>,
}

fn signature(view: &Snapshot) -> Result<String, ServiceError> {
    let install = view.install.as_ref().ok_or(ServiceError::Snapshot)?;
    let bytes = serde_json::to_vec(&(&view.fragment, &view.digest, &install.links))
        .map_err(|_| ServiceError::Snapshot)?;
    Ok(sha256_hex(&bytes))
}

impl Record {
    pub fn guarded(&self) -> bool {
        self.guarded
    }
    pub fn application(&self) -> Option<&ApplicationProof> {
        self.confirmed_links.as_ref().and(self.application.as_ref())
    }

    pub fn target(&self) -> Target {
        Target {
            unit: self.unit.clone(),
            user: self.user,
            package: self.package.clone(),
        }
    }

    pub fn action(&self) -> SystemdUnitAction {
        if self.previously_enabled {
            SystemdUnitAction::Enable
        } else {
            SystemdUnitAction::Disable
        }
    }

    pub fn check(&self, snapshot: &Snapshot) -> Result<(), ServiceError> {
        if signature(snapshot)? != self.signature
            || snapshot.install.as_ref().is_none_or(|install| {
                install.enabled == self.previously_enabled
                    || self.confirmed_links.as_ref() != Some(&install.identity)
            })
        {
            return Err(ServiceError::Changed);
        }
        Ok(())
    }

    fn parse(raw: &str, user: bool) -> Result<Self, ServiceError> {
        let record: Self = serde_json::from_str(raw).map_err(|_| ServiceError::Snapshot)?;
        if record.user != user
            || record.signature.len() != 64
            || record.application.as_ref().is_some_and(|app| {
                !record.guarded
                    || record.package.is_none()
                    || !niridesk_config::proof::is_token(&app.scope)
                    || record.unit.ends_with(".timer") != app.activation.is_some()
                    || app
                        .activation
                        .as_deref()
                        .is_some_and(|id| !niridesk_config::proof::is_token(id))
            })
            || record
                .package
                .as_deref()
                .is_some_and(|name| crate::validate_arch_package_name(name).is_err())
        {
            return Err(ServiceError::Snapshot);
        }
        check_service_action(&record.unit, user, record.action())?;
        Ok(record)
    }
}

fn load(root: &Path, user: bool) -> Result<Option<Record>, ServiceError> {
    let dir = match open_dir(root) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|_| ServiceError::Snapshot)?,
    };
    let image =
        Image::read(&anchored(&dir).join(file(user)), LIMIT).map_err(|_| ServiceError::Snapshot)?;
    image
        .map(|image| Record::parse(&image.text, user))
        .transpose()
}

pub(super) fn latest(user: bool) -> Result<Option<Record>, ServiceError> {
    load(&directory()?, user)
}

pub(super) struct Journal {
    dir: DirectoryLock,
    name: &'static str,
    previous: Option<Image>,
    pending: Option<Image>,
    application: Option<ApplicationProof>,
}

impl Journal {
    pub fn acquire(user: bool) -> Result<Self, ServiceError> {
        Self::open(&directory()?, user)
    }

    pub(super) fn open(root: &Path, user: bool) -> Result<Self, ServiceError> {
        ensure_owned_private_dir(root).map_err(|_| ServiceError::Snapshot)?;
        let dir = DirectoryLock::acquire(open_dir(root).map_err(|_| ServiceError::Snapshot)?)
            .map_err(|e| {
                if e.kind() == ErrorKind::WouldBlock {
                    ServiceError::Busy
                } else {
                    ServiceError::Snapshot
                }
            })?;
        let name = file(user);
        let previous =
            Image::read(&anchored(&dir).join(name), LIMIT).map_err(|_| ServiceError::Snapshot)?;
        Ok(Self {
            dir,
            name,
            previous,
            pending: None,
            application: None,
        })
    }

    pub fn bind_application(&mut self, proof: Option<&ApplicationProof>) {
        self.application = proof.cloned();
    }

    /// A previously reviewed undo cannot replace a newer receipt belonging to
    /// a different unit in this scope. Compare against the exact bytes saved
    /// by open(), then let the CAS in save() cover edits made after the check.
    pub fn check_undo(
        &self,
        target: &Target,
        action: SystemdUnitAction,
        view: &Snapshot,
        guarded: bool,
    ) -> Result<(), ServiceError> {
        let previous = self.previous.as_ref().ok_or(ServiceError::Changed)?;
        let record = Record::parse(&previous.text, target.user)?;
        if record.target() != *target
            || record.action() != action
            || record.guarded != guarded
            || record.application != self.application
        {
            return Err(ServiceError::Changed);
        }
        record.check(view)
    }

    /// A pending record is a backup only. No grant or helper receipt is
    /// inferred from an unrelated administrator making the same change.
    pub fn save(
        &mut self,
        target: &Target,
        view: &Snapshot,
        guarded: bool,
    ) -> Result<(), ServiceError> {
        let record = Record {
            unit: target.unit.clone(),
            user: target.user,
            package: target.package.clone(),
            previously_enabled: view.install.as_ref().ok_or(ServiceError::Snapshot)?.enabled,
            signature: signature(view)?,
            guarded,
            confirmed_links: None,
            application: self.application.clone(),
        };
        let text = serde_json::to_string(&record).map_err(|_| ServiceError::Snapshot)?;
        let pending = Some(Image { text, mode: 0o600 });
        managed_file::replace(&self.dir, self.name, LIMIT, &self.previous, &pending)
            .map_err(|_| ServiceError::Snapshot)?;
        self.pending = pending;
        Ok(())
    }

    /// Promote only after the exact command and its external readback
    /// both succeeded. Recreating a link at the same name changes identity.
    pub fn complete(&self, after: &Snapshot) -> Result<(), ServiceError> {
        let pending = self.pending.as_ref().ok_or(ServiceError::Snapshot)?;
        let mut record = Record::parse(&pending.text, self.name == file(true))?;
        record.confirmed_links = Some(
            after
                .install
                .as_ref()
                .ok_or(ServiceError::Snapshot)?
                .identity
                .clone(),
        );
        record.check(after)?;
        let text = serde_json::to_string(&record).map_err(|_| ServiceError::Snapshot)?;
        let completed = Some(Image { text, mode: 0o600 });
        managed_file::replace(&self.dir, self.name, LIMIT, &self.pending, &completed)
            .map_err(|_| ServiceError::Snapshot)
    }

    /// Cancellation or a verified no-op must not erase the last working undo.
    pub fn restore_previous(&self) -> Result<(), ServiceError> {
        managed_file::replace(&self.dir, self.name, LIMIT, &self.pending, &self.previous)
            .map_err(|_| ServiceError::Snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn durable_snapshot_survives_restart_and_does_not_replay_stale_data() {
        let ws = SocketWorkspace::new().unwrap();
        let dir = ws.path();
        let target = super::super::tests::transactions::target();
        let mut original = super::super::tests::transactions::installed(false);
        let mut journal = Journal::open(dir, true).unwrap();
        assert!(matches!(Journal::open(dir, true), Err(ServiceError::Busy)));
        journal.save(&target, &original, false).unwrap();
        let after = super::super::tests::transactions::installed(true);
        assert_eq!(
            load(dir, true).unwrap().unwrap().check(&after),
            Err(ServiceError::Changed)
        );
        journal.complete(&after).unwrap();
        drop(journal);
        let record = load(dir, true).unwrap().unwrap();
        assert_eq!(record.target(), target);
        assert_eq!(record.action(), SystemdUnitAction::Disable);
        assert!(load(dir, false).unwrap().is_none());
        assert!(record.check(&original).is_err());
        original.install.as_mut().unwrap().enabled = true;
        record.check(&original).unwrap();
        let mut replaced = original.clone();
        replaced.install.as_mut().unwrap().identity = "another link inode".into();
        assert_eq!(record.check(&replaced), Err(ServiceError::Changed));
        original.digest += "changed";
        assert!(record.check(&original).is_err());
        let metadata = std::fs::metadata(dir.join(file(true))).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let mut next = Journal::open(dir, true).unwrap();
        next.save(&target, &original, false).unwrap();
        next.restore_previous().unwrap();
        assert_eq!(
            load(dir, true).unwrap().unwrap().signature,
            record.signature
        );
    }

    #[test]
    fn rejects_redirected_snapshot() {
        let ws = SocketWorkspace::new().unwrap();
        let dir = ws.path();
        symlink("elsewhere", dir.join(file(true))).unwrap();
        assert!(Journal::open(dir, true).is_err());
        assert!(load(dir, true).is_err());
    }
}
