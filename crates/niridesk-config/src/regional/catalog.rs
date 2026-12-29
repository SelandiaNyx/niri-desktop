//! Review identity binds the public config and its available choices. A
//! changed keyboard package, missing font or regenerated language list must
//! invalidate a pending confirmation, without enabling edits to other keys.

use super::{
    Field, Issue, LIMIT, SystemTarget, document, inspect, render,
    resources::{self, Inventory},
};
use crate::proof::{self, Operation};
use niridesk_fs::transaction::{Directory, Snapshot};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub fn read_public(
    etc: &Directory,
    gid: u32,
    target: SystemTarget,
) -> io::Result<Option<Snapshot>> {
    if !matches!(target, SystemTarget::Locale | SystemTarget::Console) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let leaf = Path::new(target.path())
        .file_name()
        .ok_or(ErrorKind::InvalidInput)?;
    let path = Path::new(leaf);
    let stamp = match etc.public_stamp(path, gid, LIMIT) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let file = etc.read(leaf, LIMIT)?.ok_or(ErrorKind::AlreadyExists)?;
    if file.stamp != stamp || etc.public_stamp(path, gid, LIMIT)? != stamp {
        return Err(ErrorKind::AlreadyExists.into());
    }
    etc.verify()?;
    Ok(Some(file))
}

#[derive(Clone, Eq, PartialEq)]
pub struct Context {
    target: SystemTarget,
    sources: [Option<Inventory>; 3],
}

impl Context {
    pub fn observe(root: &Path, uid: u32, gid: u32, target: SystemTarget) -> Option<Self> {
        if !matches!(target, SystemTarget::Locale | SystemTarget::Console) {
            return None;
        }
        let sources = Field::ALL.map(|field| {
            if field.target() != target {
                return None;
            }
            match field {
                Field::Language if root == Path::new("/") => resources::locales().ok(),
                // Alternate roots are for passive fixtures. No command in
                // that root, nor the host's locale tool, may be invoked.
                Field::Language => None,
                _ => resources::console(root, uid, gid, field).ok(),
            }
        });
        Some(Self { target, sources })
    }

    pub fn writable(&self, text: &str) -> bool {
        inspect(self.target, text).is_ok_and(|doc| {
            Field::ALL.into_iter().any(|field| {
                field.target() == self.target && self.available(field, doc.get(field)).is_ok()
            })
        })
    }

    pub fn version(&self, image: Option<&Snapshot>) -> String {
        let base = proof::version(self.target.id(), image);
        let identities = self
            .sources
            .each_ref()
            .map(|i| i.as_ref().map_or("-", |v| v.revision.as_str()));
        proof::content(&format!("regional-v1/{base}"), Some(&identities.join("/")))
    }

    pub fn choices(&self, field: Field) -> &[String] {
        self.sources[field as usize]
            .as_ref()
            .map_or(&[], |v| v.names.as_slice())
    }

    // Never allow a save whose old value would be unsafe to restore.
    pub fn available(&self, field: Field, value: Option<&str>) -> Result<(), Issue> {
        let list = self.choices(field);
        if list.is_empty() {
            return Err(Issue::Unavailable);
        }
        let Some(name) = value.filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        // @kernel is a systemd sentinel, not an installed kbd filename.
        // Preserve an existing one without offering it on older releases.
        if field == Field::Keymap && name == "@kernel" {
            return Ok(());
        }
        let name = if field == Field::Language {
            resources::normalized(name)
        } else {
            name.to_owned()
        };
        list.binary_search(&name)
            .map(|_| ())
            .map_err(|_| Issue::NotInstalled)
    }

    pub fn check(
        &self,
        before: Option<&str>,
        after: Option<&str>,
        op: Operation,
    ) -> Result<Field, Issue> {
        let old = before.unwrap_or_default();
        let new = after.unwrap_or_default();
        let field = document::delta(self.target, old, new)?;
        let source = inspect(self.target, old)?;
        let destination = inspect(self.target, new)?;
        let to = destination.get(field);
        self.available(field, source.get(field))?;
        self.available(field, to)?;
        // A backward edit is only authorized by the privileged history,
        // never by a raw Save carrying a forged prior line or deletion.
        if op == Operation::Save && (after.is_none() || render(old, field, to)? != new) {
            return Err(Issue::Unrelated);
        }
        Ok(field)
    }
}
