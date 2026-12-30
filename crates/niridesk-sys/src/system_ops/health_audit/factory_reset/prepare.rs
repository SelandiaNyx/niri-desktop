//! Construct the exact review without touching the live files. Preserve
//! opaque JSON and KDL members and bind edits to the active installation.
//! Never expose startup commands, arbitrary file contents or error text.

use super::{
    Change, DESKTOP, FactoryAction, FactoryIssue, FactoryItem, FactoryReview, FactoryScope,
    FactoryStatus as Status, LIMIT, Tree, invalid, journal, layout, path_key,
};
use crate::{
    fs_safe::{effective_uid, transaction::Directory},
    preference_document::defaults,
};
use niridesk_config::proof;
use std::{
    fmt::Write,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub(super) fn show(undo: bool, diff: &mut String, name: &str, original: &str, default: &str) {
    let (old, new) = if undo {
        (default, original)
    } else {
        (original, default)
    };
    // All keys are static schema names. Values are bounded single-line
    // literals. No unchanged neighbour is copied into the review.
    let _ = writeln!(diff, "- {name} = {old}\n+ {name} = {new}");
}

fn project(scope: FactoryScope, text: &str, undo: bool) -> io::Result<(String, String)> {
    let file = scope.preference().ok_or_else(invalid)?;
    let result = defaults::reset(file, text)?;
    let mut diff = String::new();
    for (key, old, new) in result.fields {
        show(undo, &mut diff, key, &old, &new);
    }
    Ok((result.proposal, diff))
}

impl FactoryReview {
    fn prepare_one(&self, config: &Path, scope: FactoryScope) -> Result<(Change, String), Status> {
        let (root, installation) = if scope == FactoryScope::Layout {
            let (path, stamp) = Tree::installation(config).map_err(read_error)?;
            (path, Some(stamp))
        } else {
            (self.state.clone(), None)
        };
        let mut folder = Directory::open(&root, effective_uid()).map_err(read_error)?;
        if scope == FactoryScope::Layout {
            folder = folder
                .child("conf".as_ref(), false, false)
                .map_err(read_error)?;
        }
        let parent = folder.identity().map_err(read_error)?;
        let before = folder
            .read(scope.leaf(), LIMIT)
            .map_err(read_error)?
            .ok_or(Status::Missing)?;
        if before.stamp.mode & 0o311 != 0o200 {
            return Err(Status::Protected);
        }
        folder.verify().map_err(read_error)?;
        let source = std::str::from_utf8(&before.data).map_err(|_| Status::Protected)?;
        let restore = if self.action == FactoryAction::Undo {
            Some(self.journal.value.receipt(scope).ok_or(Status::NoUndo)?)
        } else {
            None
        };
        // Legacy receipts carried only the canonical path and directory
        // identity. New layout receipts additionally bind the selected root
        // and link itself, including replacement with an identical symlink.
        let key = match &installation {
            Some(stamp) if !restore.is_some_and(|r| layout::legacy(&r.original)) => {
                proof::scope_key(&format!("factory-layout-v2.{stamp}"), &root.join(DESKTOP))
            }
            _ => path_key(&root, scope),
        };
        if let Some(record) = restore
            && (record.key != key
                || record.parent != parent
                || record.version != proof::version(&key, Some(&before)))
        {
            return Err(Status::Superseded);
        }
        let original = restore.map(|r| r.original.as_str());
        let (next, diff, tree, layout_backup) = if let Some(stamp) = installation {
            let tree = Tree::capture(config, Path::new(DESKTOP), &before)
                .map_err(|_| Status::Unverified)?;
            if tree.canonical() != root
                || Tree::installation(config).map_err(read_error)?.1 != stamp
            {
                return Err(Status::Superseded);
            }
            let projection = layout::prepare(source, original)?;
            (
                projection.next,
                projection.diff,
                Some(tree),
                Some(projection.backup),
            )
        } else {
            let input = original.unwrap_or(source);
            let (proposal, diff) =
                project(scope, input, restore.is_some()).map_err(|_| Status::Protected)?;
            if proposal.len() > LIMIT {
                return Err(Status::Protected);
            }
            if proposal == input {
                return Err(Status::Current);
            }
            if diff.is_empty() {
                return Err(Status::Protected);
            }
            let next = if let Some(old) = original {
                if proposal != source {
                    return Err(Status::Superseded);
                }
                old.to_owned()
            } else {
                proposal
            };
            (next, diff, None, None)
        };
        Ok((
            Change {
                scope,
                parent,
                key,
                before,
                next,
                tree,
                layout_backup,
            },
            diff,
        ))
    }

    fn collect(
        config: &Path,
        state: PathBuf,
        action: FactoryAction,
        selection: &[FactoryScope],
    ) -> Result<Self, FactoryIssue> {
        let (state_id, journal) = match Directory::open(&state, effective_uid()) {
            Ok(dir) => {
                let image = journal::Image::read(&dir)?;
                dir.verify()?;
                (Some(dir.identity()?), image)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => (None, Default::default()),
            Err(error) => return Err(error.into()),
        };
        let mut review = Self {
            state,
            state_id,
            journal,
            action,
            changes: Vec::new(),
            items: Vec::new(),
        };
        for scope in FactoryScope::ALL {
            if !selection.contains(&scope) {
                continue;
            }
            let (status, diff) = match review.prepare_one(config, scope) {
                Ok((change, diff)) => {
                    review.changes.push(change);
                    (Status::Change, diff)
                }
                Err(status) => (status, String::new()),
            };
            review.items.push(FactoryItem {
                scope,
                status,
                diff,
            });
        }
        Ok(review)
    }

    pub(in super::super) async fn inspect_in(
        config: PathBuf,
        state: PathBuf,
        action: FactoryAction,
        selection: Vec<FactoryScope>,
    ) -> Result<Self, FactoryIssue> {
        let mut review =
            tokio::task::spawn_blocking(move || Self::collect(&config, state, action, &selection))
                .await
                .map_err(|_| FactoryIssue::Storage)??;
        if let Some(change) = review
            .changes
            .iter()
            .find(|c| c.scope == FactoryScope::Layout)
            && let Some(tree) = &change.tree
            && tree.validate(DESKTOP, change.next.clone()).await.is_err()
        {
            review.changes.retain(|c| c.scope != FactoryScope::Layout);
            for item in &mut review.items {
                if item.scope == FactoryScope::Layout {
                    item.status = Status::Unverified;
                    item.diff.clear();
                }
            }
        }
        Ok(review)
    }
}

fn read_error(error: io::Error) -> Status {
    match error.kind() {
        ErrorKind::NotFound => Status::Missing,
        ErrorKind::AlreadyExists | ErrorKind::WouldBlock => Status::Superseded,
        _ => Status::Protected,
    }
}
