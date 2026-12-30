//! One state machine for confirmed saves and one-step undo. The caller
//! supplies the immutable document which was shown to the user. No retry
//! against a new baseline, no replay of a filename, no writes on dismissal.
//! All methods here run on a worker, never on the GTK main context.

use std::io::ErrorKind;
use std::path::Path;

use crate::fs_safe::{effective_uid, transaction::Snapshot};
use crate::polkit::PkexecError;
use niridesk_config::{
    history::History,
    proof::{self, Operation, Request},
};

use super::{
    ConfigDocument, ConfigFilesManager, MAX_CONFIG_FILE_BYTES, SystemOpsError,
    backups::create_config_backup_bytes,
    path_guard::{changed, denied},
};

fn readback() -> SystemOpsError {
    SystemOpsError::CommandFailed("config-readback-failed".into())
}

/// Only stable codes reach the UI. Never relay a helper diagnostic, an
/// untrusted process environment or fragments of the submitted file.
fn privileged(error: PkexecError) -> SystemOpsError {
    use SystemOpsError as E;
    match error {
        PkexecError::NotFound => E::PermissionDenied("config-helper-unavailable".into()),
        PkexecError::Dismissed => E::PermissionDenied("config-authorization-cancelled".into()),
        PkexecError::AuthOrExecFailed(_) => {
            E::PermissionDenied("config-authentication-failed".into())
        }
        PkexecError::TimedOut { .. } | PkexecError::CommandFailed { code: 6, .. } => {
            E::Io(ErrorKind::TimedOut.into())
        }
        PkexecError::CommandFailed { code: 4, .. } => changed(),
        PkexecError::CommandFailed { code: 5, .. } => denied(),
        PkexecError::CommandFailed { code: 2, .. } => {
            E::Validation("configuration policy rejected change".into())
        }
        PkexecError::Io(_) => readback(),
        _ => E::CommandFailed("config-write-failed".into()),
    }
}

impl ConfigFilesManager {
    pub(super) async fn commit(
        &self,
        doc: &ConfigDocument,
        desired: Option<&str>,
        undo: bool,
    ) -> Result<ConfigDocument, SystemOpsError> {
        let id = &doc.entry().id;
        if doc.entry().read_only {
            return Err(denied());
        }
        doc.check(&self.open_reviewed(id)?)?;
        // A raw UI review already carries its graph. Also bind non-leaf
        // programmatic edits to the same disposable validation tree so
        // no fallback can publish freshly discovered peers at commit.
        let pinned;
        let doc = if doc.entry().category == super::ConfigCategory::NiriModules
            && doc.niri_leaf().is_none()
            && doc.1.is_none()
        {
            pinned = doc.pin_raw(crate::niri::raw_editor::Plan::capture(self, doc, desired)?);
            &pinned
        } else {
            doc
        };
        self.validate(doc, desired, undo).await?;
        if doc.content() == desired {
            return self.unchanged(doc);
        }
        // Keep the original capability. The re-opened baseline does not
        // know about references introduced by the pending raw proposal.
        self.unchanged(doc)?;
        let installed = if let Some(source) = &doc.0.environment {
            // Use the originally presented environment revision, even when
            // the raw text is identical after a newer structured edit.
            let env = if undo {
                source.undo()?
            } else {
                source.save(desired.map(str::to_owned))?
            };
            if env.exists().then(|| env.text()) != desired {
                return Err(readback());
            }
            None
        } else {
            Some(self.write_reviewed(doc, desired, undo).await?)
        };
        let after = self.open_reviewed(id).map_err(|_| readback())?;
        if after.content() != desired
            || doc.0.scope != after.0.scope
            || installed.as_ref().is_some_and(|v| *v != after.0.version)
            || (!undo && after.undo_text() != Some(doc.content()))
        {
            return Err(readback());
        }

        // The mandatory private inverse was fsynced *before* publication.
        // Old .bak entries serve only the optional archive browser. An
        // unavailable archive must never make a committed change retryable.
        if doc.0.bluetooth.is_none()
            && doc.0.location.target != Some(niridesk_config::SystemTarget::SnapperTimeline)
            && doc.0.login.is_none()
            && doc.0.regional.is_none()
            && doc.0.scx.is_none()
            && let Some(original) = doc.content()
            && create_config_backup_bytes(&self.backups_root, id, original.as_bytes()).is_err()
        {
            tracing::warn!("configuration committed, optional archive unavailable");
        }
        Ok(after)
    }

    fn unchanged(&self, doc: &ConfigDocument) -> Result<ConfigDocument, SystemOpsError> {
        let fresh = self.open_reviewed(&doc.entry().id)?;
        doc.check(&fresh)?;
        Ok(fresh)
    }

    async fn write_reviewed(
        &self,
        doc: &ConfigDocument,
        desired: Option<&str>,
        undo: bool,
    ) -> Result<String, SystemOpsError> {
        let base = &doc.0;
        let op = if undo {
            Operation::Undo
        } else {
            Operation::Save
        };
        // Display previews retain the root lock through the final Niri
        // acknowledgement. Fail before creating a history or conf folder.
        let niri = base.location.niri_root()?;
        let root_lock = niri
            .as_ref()
            .map(crate::fs_safe::transaction::Directory::lock)
            .transpose()
            .map_err(|e| {
                if e.kind() == ErrorKind::WouldBlock {
                    changed()
                } else {
                    SystemOpsError::Io(e)
                }
            })?;
        if let Some(plan) = &doc.1 {
            plan.verify().map_err(|_| changed())?;
        }
        let store = self.journal(&base.key, true)?.ok_or_else(denied)?;
        let history = History::begin(&store, &base.scope, effective_uid(), &base.version)?;
        let nonce = if undo {
            let nonce = base.undo.as_ref().ok_or_else(changed)?.nonce();
            if history.undo(nonce).map_err(|_| changed())?.original() != desired {
                return Err(changed());
            }
            nonce.to_owned()
        } else {
            proof::new_nonce()?
        };
        let prepared = history.prepare(op, &nonce, doc.content())?;
        if let Some(target) = base.location.target {
            // Never elevate for a fixture, symlink, forged catalog entry,
            // unapproved alternate /etc or a user-controlled path.
            if self.etc_dir != Path::new("/etc")
                || base.location.path != Path::new(target.path())
                || !doc.entry().requires_polkit
            {
                return Err(denied());
            }
            let request = Request {
                target,
                operation: op,
                base: base.version.clone(),
                desired: proof::content(target.id(), desired),
                nonce,
            };
            // Undo submits only a nonce and the reviewed digest. The helper
            // chooses the old bytes from its own root-owned receipt.
            let body = if undo { None } else { desired };
            let installed = if base.bluetooth.is_some() {
                crate::polkit::apply_config_checked(
                    &request,
                    body,
                    super::bluez_experimental::verified(doc),
                )
                .await
            } else {
                crate::polkit::apply_config(&request, body).await
            }
            .map_err(privileged)?;
            let actual = self
                .open_reviewed(&doc.entry().id)
                .map_err(|_| readback())?;
            if actual.0.version != installed || actual.content() != desired {
                return Err(readback());
            }
            prepared.complete(&installed).map_err(|_| readback())?;
            return Ok(installed);
        }

        // A user file keeps its existing mode. A new file starts private.
        // No inherited permissions, implicit deletion or zero-length
        // approximation of "absent" on undo of first creation.
        let dir = base.location.directory(true)?.ok_or_else(changed)?;
        // An independently opened descriptor must not try to lock a root
        // already held for this same transaction. Verify identity, not text.
        let nested;
        let lock = if let (Some(root), Some(lock)) = (&niri, &root_lock)
            && root.identity()? == dir.identity()?
        {
            lock
        } else {
            nested = dir.lock()?;
            &nested
        };
        let verify = |replacement: Option<Option<&Snapshot>>| -> std::io::Result<()> {
            base.location
                .verify_member(replacement.unwrap_or(base.image.as_ref()))?;
            if let Some((tree, leaf)) = doc.niri_leaf() {
                tree.verify_slot(replacement.map(|image| (leaf, image)))?;
            }
            if let Some(plan) = &doc.1 {
                plan.verify()?;
            }
            Ok(())
        };
        // The directory lock protects cooperating writers. Check every
        // other included file before and during the atomic replacement.
        // A failed second check aborts the receipt and rolls back the
        // replacement while its exchanged predecessor still exists.
        verify(None).map_err(|_| changed())?;
        let mode = base.image.as_ref().map_or(0o600, |image| image.stamp.mode);
        let next = lock
            .replace(
                base.location.leaf()?,
                MAX_CONFIG_FILE_BYTES,
                base.image.as_ref(),
                desired.map(|s| (s.as_bytes(), mode)),
                |next| {
                    verify(Some(next))?;
                    prepared.complete(&proof::version(&base.scope, next))
                },
            )
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists | ErrorKind::WouldBlock => changed(),
                ErrorKind::PermissionDenied => denied(),
                ErrorKind::Other => readback(),
                _ => SystemOpsError::Io(error),
            })?;
        Ok(proof::version(&base.scope, next.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auth_errors_do_not_repeat_tool_diagnostics() {
        for code in [1, 2, 4, 5, 6, 126, 127] {
            let e = privileged(PkexecError::from_exit(code, "private configuration"));
            assert!(!e.to_string().contains("private configuration"));
            match code {
                4 => assert!(
                    matches!(e,SystemOpsError::Io(ref err) if err.kind()==ErrorKind::AlreadyExists)
                ),
                6 => assert!(
                    matches!(e,SystemOpsError::Io(ref err) if err.kind()==ErrorKind::TimedOut)
                ),
                126 => assert!(
                    matches!(e,SystemOpsError::PermissionDenied(ref s) if s=="config-authorization-cancelled")
                ),
                127 => assert!(
                    matches!(e,SystemOpsError::PermissionDenied(ref s) if s=="config-authentication-failed")
                ),
                _ => {}
            }
        }
    }
}
