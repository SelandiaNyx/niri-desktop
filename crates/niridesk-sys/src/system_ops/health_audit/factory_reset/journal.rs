//! Worker-only, bounded transaction record under the private state root.
//! A pending original is never authority to write. Only the exact version
//! observed in the replace callback, plus forward replay, enables undo after
//! restart. Each scope retains its own last receipt across unrelated edits.

use super::{Change, FactoryAction, FactoryScope, LIMIT, changed, invalid};
use crate::fs_safe::transaction::{Directory, Lock, Snapshot};
use niridesk_config::proof;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
};

const STORE: &str = "factory-recovery-v1";
const FILE: &str = "review.json";
const MAX_LOG: usize = 8 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub scope: FactoryScope,
    pub parent: (u64, u64),
    pub key: String,
    pub version: String,
    pub original: String,
}

impl Record {
    fn before(change: &Change) -> io::Result<Self> {
        Ok(Self {
            scope: change.scope,
            parent: change.parent,
            key: change.key.clone(),
            version: change.version(&change.before),
            original: change.original()?.to_owned(),
        })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub saved: Vec<Record>,
    pub pending: Vec<Record>,
}

impl Journal {
    fn validate(&self) -> io::Result<()> {
        for list in [&self.pending, &self.saved] {
            if list.len() > FactoryScope::ALL.len() {
                return Err(invalid());
            }
            for (index, row) in list.iter().enumerate() {
                if row.original.len() > LIMIT
                    || !proof::is_token(&row.key)
                    || !proof::is_token(&row.version)
                    || list[..index].iter().any(|other| other.scope == row.scope)
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    pub fn receipt(&self, scope: FactoryScope) -> Option<&Record> {
        self.saved.iter().find(|row| row.scope == scope)
    }

    pub fn begin(&mut self, changes: &[Change]) -> io::Result<()> {
        // Preserve interrupted, unrelated scopes. Entries left over after
        // interruption are evidence only; they must never authorize replay.
        self.pending
            .retain(|row| !changes.iter().any(|c| c.scope == row.scope));
        for change in changes {
            self.pending.push(Record::before(change)?);
        }
        Ok(())
    }

    fn replace(&mut self, scope: FactoryScope, record: Option<Record>) {
        self.saved.retain(|row| row.scope != scope);
        if let Some(row) = record {
            self.saved.push(row);
        }
    }

    pub fn installed(
        &mut self,
        action: FactoryAction,
        change: &Change,
        image: &Snapshot,
    ) -> io::Result<()> {
        let receipt = match action {
            FactoryAction::Reset => {
                let mut row = Record::before(change)?;
                row.version = change.version(image);
                Some(row)
            }
            FactoryAction::Undo => None,
        };
        self.replace(change.scope, receipt);
        Ok(())
    }

    pub fn compensated(&mut self, prior: &Self, change: &Change, restored: &Snapshot) {
        let mut original = prior.receipt(change.scope).cloned();
        if let Some(row) = original.as_mut()
            && row.version == change.version(&change.before)
            && row.parent == change.parent
            && row.key == change.key
        {
            // An undo that failed later can be retried after exact rollback.
            // Never refresh an already-stale authorization.
            row.version = change.version(restored);
        }
        self.replace(change.scope, original);
    }

    pub fn finish(&mut self, changes: &[Change]) {
        self.pending
            .retain(|row| !changes.iter().any(|c| c.scope == row.scope));
    }
}

#[derive(Default)]
pub(super) struct Image {
    pub value: Journal,
    id: Option<(u64, u64)>,
    source: Option<Snapshot>,
}

impl Image {
    pub fn read(state: &Directory) -> io::Result<Self> {
        let store = match state.child(OsStr::new(STORE), false, true) {
            Ok(store) => store,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let source = store.read(OsStr::new(FILE), MAX_LOG)?;
        let value: Journal = if let Some(raw) = source.as_ref() {
            if raw.stamp.mode != 0o600 {
                return Err(invalid());
            }
            serde_json::from_slice(&raw.data).map_err(|_| invalid())?
        } else {
            Journal::default()
        };
        value.validate()?;
        store.verify()?;
        Ok(Self {
            value,
            id: Some(store.identity()?),
            source,
        })
    }

    pub fn store(&self, state: &Directory) -> io::Result<Directory> {
        let store = state.child(OsStr::new(STORE), self.id.is_none(), true)?;
        if let Some(expected) = self.id
            && expected != store.identity()?
        {
            return Err(changed());
        }
        Ok(store)
    }

    pub fn verify(&self, store: &Directory) -> io::Result<()> {
        store.verify()?;
        store.require_private()?;
        if store.read(OsStr::new(FILE), MAX_LOG)? != self.source {
            return Err(changed());
        }
        Ok(())
    }

    pub fn save(&mut self, lock: &Lock<'_>, next: Journal) -> io::Result<()> {
        next.validate()?;
        let bytes = serde_json::to_vec(&next)?;
        self.source = lock.replace(
            OsStr::new(FILE),
            MAX_LOG,
            self.source.as_ref(),
            Some((&bytes, 0o600)),
            |_| Ok(()),
        )?;
        self.value = next;
        Ok(())
    }
}
