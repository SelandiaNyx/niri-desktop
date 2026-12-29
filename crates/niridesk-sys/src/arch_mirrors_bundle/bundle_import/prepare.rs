//! Build safe details on the worker. Reject ambiguous and incomplete file
//! layouts instead of replacing the user's whole document. Never format
//! source text, a parser diagnostic or a local pathname into a UI item.

use super::{
    super::{PortableBundleRoots as Roots, PortableScope as Scope, profile::Fields},
    location::{Anchor, Target},
    staged_apply::PortableBundleStatus as Status,
    transaction::{self, Change},
};
use std::{
    collections::BTreeSet,
    fmt::Write,
    io::{self, ErrorKind},
};

fn source_error(e: io::Error) -> Status {
    if e.kind() == ErrorKind::PermissionDenied {
        Status::Location
    } else {
        Status::InvalidProfile
    }
}
fn file_error(e: io::Error) -> Status {
    if e.kind() == ErrorKind::NotFound {
        Status::Missing
    } else {
        Status::Protected
    }
}
fn encode(scope: Scope, fields: &Fields) -> Result<Vec<u8>, Status> {
    if fields.is_empty() {
        return Err(Status::NoFields);
    }
    let bytes = serde_json::to_vec(fields).map_err(|_| Status::InvalidProfile)?;
    scope.decode(&bytes).map_err(source_error)?;
    Ok(bytes)
}

fn report(before: &Fields, after: &Fields) -> String {
    let mut out = String::new();
    let keys = before.keys().chain(after.keys()).collect::<BTreeSet<_>>();
    for key in keys {
        if before.get(key) == after.get(key) {
            continue;
        }
        if let Some(old) = before.get(key) {
            let _ = writeln!(out, "- {key} = {old}");
        }
        if let Some(new) = after.get(key) {
            let _ = writeln!(out, "+ {key} = {new}");
        }
    }
    out
}

pub(super) struct Export {
    pub target: Target,
    pub payload: Vec<u8>,
}

pub(super) fn export(roots: &Roots, scope: Scope) -> Result<(Export, String), Status> {
    let target = Target::read(roots, scope).map_err(file_error)?;
    let text = target.text().map_err(file_error)?.ok_or(Status::Missing)?;
    let fields = scope.projection(text).map_err(source_error)?;
    let payload = encode(scope, &fields)?;
    if scope.patch(Some(text), &fields).as_deref().ok() != Some(text) {
        return Err(Status::Shape);
    }
    Ok((Export { target, payload }, report(&Fields::new(), &fields)))
}

pub(super) fn change(
    roots: &Roots,
    scope: Scope,
    incoming: Option<(u32, &[u8])>,
) -> Result<(Change, String), Status> {
    let supplied = incoming
        .map(|(version, raw)| {
            if version == 1 {
                let source = std::str::from_utf8(raw).map_err(|_| Status::InvalidProfile)?;
                let projection = scope.projection(source).map_err(source_error)?;
                encode(scope, &projection)?;
                Ok(projection)
            } else {
                scope.decode(raw).map_err(source_error)
            }
        })
        .transpose()?;
    let mut target = Target::read(roots, scope).map_err(file_error)?;
    let root = Anchor::new(&roots.state_dir, true).map_err(file_error)?;
    let current = target.text().map_err(file_error)?;
    let old = current
        .map(|text| scope.projection(text))
        .transpose()
        .map_err(source_error)?
        .unwrap_or_default();
    let (next, receipt) = if let Some(fields) = supplied {
        if current.is_none() && !scope.legacy().starts_with("state/") {
            return Err(Status::Missing);
        }
        let proposed = scope.patch(current, &fields).map_err(|_| Status::Shape)?;
        if Some(proposed.as_str()) == current {
            return Err(Status::Same);
        }
        (Some(proposed), None)
    } else {
        let receipt = transaction::last(&root, &target)
            .map_err(|_| Status::Protected)?
            .ok_or(Status::NoUndo)?;
        // A locally planted receipt is not authority to change an extension,
        // program, command, include or arbitrary prior value. The saved
        // original must produce today's complete bytes with just this profile.
        encode(scope, &old)?;
        let replay = scope
            .patch(receipt.original(), &old)
            .map_err(|_| Status::Protected)?;
        if Some(replay.as_str()) != current {
            return Err(Status::Protected);
        }
        (receipt.original().map(ToOwned::to_owned), Some(receipt))
    };
    let new = next
        .as_deref()
        .map(|text| scope.projection(text))
        .transpose()
        .map_err(source_error)?
        .unwrap_or_default();
    let diff = report(&old, &new);
    if diff.is_empty() {
        return Err(Status::Same);
    }
    target.bind_tree().map_err(|_| Status::Tree)?;
    Ok((
        Change {
            target,
            root,
            next,
            receipt,
        },
        diff,
    ))
}
