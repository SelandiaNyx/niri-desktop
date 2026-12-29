//! Volatile memory policy for this boot. No disk policy changes or reloads.
//! Keep the inverse and a per-group lock under /run. Changes by other tools
//! must survive even when a later node write or receipt publication fails.

use niridesk_config::{
    history::History,
    memory::{
        Field, Group, kernel,
        live::{Image, LiveRequest, Reading},
    },
    proof::Operation,
};
use niridesk_fs::transaction::Directory;
use std::io::{self, ErrorKind};
use std::path::Path;

#[cfg(test)]
mod tests;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn conflict() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

trait Knobs {
    fn read(&self, field: Field) -> io::Result<Reading>;
    fn change(&self, old: &Reading, new: &Reading) -> io::Result<()>;
    fn snapshot(&self, group: Group) -> Image {
        Image::capture(group, |field| self.read(field))
    }
}

struct Kernel;
impl Knobs for Kernel {
    fn read(&self, field: Field) -> io::Result<Reading> {
        kernel::observe(field)
    }
    fn change(&self, old: &Reading, new: &Reading) -> io::Result<()> {
        kernel::change(old, new)
    }
}

pub(super) fn execute(req: &LiveRequest, actor: u32, body: Option<String>) -> io::Result<String> {
    let root = Directory::open(Path::new("/"), 0)?;
    let state = root
        .child("run".as_ref(), false, false)?
        .child("niridesk-config".as_ref(), true, true)?
        .child(req.group.scope().as_ref(), true, true)?;
    apply(&Kernel, &state, req, actor, body)
}

fn apply(
    knobs: &impl Knobs,
    state: &Directory,
    req: &LiveRequest,
    actor: u32,
    body: Option<String>,
) -> io::Result<String> {
    state.require_private()?;
    let history = History::begin(state, req.group.scope(), actor, &req.base)?;
    let old = knobs.snapshot(req.group);
    if old.version()? != req.base {
        return Err(conflict());
    }
    let text = match (req.operation, body.as_deref()) {
        (Operation::Save, Some(text)) => text,
        (Operation::Undo, None) => history.undo(&req.nonce)?.original().ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let new = Image::decode(req.group, text)?;
    if new.version()? != req.desired {
        return Err(invalid());
    }
    let fields = old.changed_fields(&new)?;
    let backup = history.prepare(req.operation, &req.nonce, Some(&old.encode()?))?;
    state.verify()?;
    commit(knobs, &old, &new, &fields, || {
        state.verify()?;
        backup.complete(&req.desired)
    })?;
    Ok(req.desired.clone())
}

/// Writing virtual kernel files is not a multi-file atomic operation.
/// Recompare the complete expected image around each individual write.
/// Never roll back an attribute we didn't change just because its value
/// happens to equal the proposal.
fn commit(
    knobs: &impl Knobs,
    old: &Image,
    new: &Image,
    fields: &[Field],
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut written = Vec::with_capacity(fields.len());
    let mut expected = old.clone();
    let result = (|| {
        for &field in fields {
            let before = old.get(field).ok_or_else(invalid)?;
            let after = new.get(field).ok_or_else(invalid)?;
            if knobs.snapshot(old.group()) != expected {
                return Err(conflict());
            }
            knobs.change(before, after)?;
            written.push((before, after));
            expected.replace(field, after.value())?;
            if knobs.snapshot(old.group()) != expected {
                return Err(conflict());
            }
        }
        if &expected != new {
            return Err(invalid());
        }
        finish()
    })();
    if let Err(error) = result {
        // A failed compensation must not prevent attempts on other
        // fields. A drifting node always belongs to the external writer.
        let mut recovered = true;
        for (before, after) in written.into_iter().rev() {
            match knobs.read(before.field()) {
                Ok(now) if &now == before => continue,
                Ok(now)
                    if &now == after
                        && knobs.change(after, before).is_ok()
                        && knobs.read(before.field()).is_ok_and(|r| &r == before) =>
                {
                    continue;
                }
                _ => {}
            }
            recovered = false;
        }
        if !recovered || error.kind() == ErrorKind::WriteZero {
            return Err(io::Error::other("check current kernel state"));
        }
        return Err(error);
    }
    Ok(())
}
