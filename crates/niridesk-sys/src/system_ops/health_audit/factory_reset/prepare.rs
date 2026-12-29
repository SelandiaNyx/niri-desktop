//! Construct the exact review without touching the live files. Preserve
//! opaque JSON members and refuse KDL not emitted by the current writer.
//! Never expose startup commands, arbitrary file contents or error text.

use super::{
    Change, DESKTOP, FactoryAction, FactoryIssue, FactoryItem, FactoryReview, FactoryScope,
    FactoryStatus as Status, LIMIT, Tree, invalid, journal, path_key,
};
use crate::{
    DesktopSettingsKdl,
    fs_safe::{effective_uid, transaction::Directory},
    preference_document::defaults,
};
use niridesk_config::proof;
use std::{
    fmt::Write,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

fn show(undo: bool, diff: &mut String, name: &str, original: &str, default: &str) {
    let (old, new) = if undo {
        (default, original)
    } else {
        (original, default)
    };
    // All keys are static schema names. Values are bounded single-line
    // literals. No unchanged neighbour is copied into the review.
    let _ = writeln!(diff, "- {name} = {old}\n+ {name} = {new}");
}

fn layout(text: &str, undo: bool) -> io::Result<(String, String)> {
    let original = DesktopSettingsKdl::parse_kdl(text);
    if original.render_kdl().map_err(|_| invalid())? != text {
        return Err(invalid());
    }
    // Layout settings do not own commands, which can contain credentials.
    // Even a stale or forged receipt cannot reintroduce a removed command:
    // the full current bytes must be reproducible with these same commands.
    let default = DesktopSettingsKdl {
        startup_commands: original.startup_commands.clone(),
        ..Default::default()
    };
    let proposal = default.render_kdl().map_err(|_| invalid())?;
    let before = serde_json::to_value(original)?;
    let after = serde_json::to_value(default)?;
    let mut diff = String::new();
    for (name, value) in before.as_object().ok_or_else(invalid)? {
        if value != &after[name] {
            if name == "startup_commands" {
                return Err(invalid());
            }
            show(
                undo,
                &mut diff,
                name,
                &value.to_string(),
                &after[name].to_string(),
            );
        }
    }
    Ok((proposal, diff))
}

fn project(scope: FactoryScope, text: &str, undo: bool) -> io::Result<(String, String)> {
    let Some(file) = scope.preference() else {
        return layout(text, undo);
    };
    let result = defaults::reset(file, text)?;
    let mut diff = String::new();
    for (key, old, new) in result.fields {
        show(undo, &mut diff, key, &old, &new);
    }
    Ok((result.proposal, diff))
}

impl FactoryReview {
    fn prepare_one(&self, config: &Path, scope: FactoryScope) -> Result<(Change, String), Status> {
        let root = if scope == FactoryScope::Layout {
            Tree::resolve(config).map_err(read_error)?
        } else {
            self.state.clone()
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
        let key = path_key(&root, scope);
        let source = std::str::from_utf8(&before.data).map_err(|_| Status::Protected)?;
        let undo = self.action == FactoryAction::Undo;
        let original = if undo {
            let record = self.journal.value.receipt(scope).ok_or(Status::NoUndo)?;
            if record.key != key
                || record.parent != parent
                || record.version != proof::version(&key, Some(&before))
            {
                return Err(Status::Superseded);
            }
            &record.original
        } else {
            source
        };
        let (proposal, diff) = project(scope, original, undo).map_err(|_| Status::Protected)?;
        if proposal.len() > LIMIT {
            return Err(Status::Protected);
        }
        if proposal == original {
            return Err(Status::Current);
        }
        if diff.is_empty() {
            return Err(Status::Protected);
        }
        let next = if undo {
            if proposal != source {
                return Err(Status::Superseded);
            }
            original.to_owned()
        } else {
            proposal
        };
        let tree = if scope == FactoryScope::Layout {
            let tree = Tree::capture(config, Path::new(DESKTOP), &before)
                .map_err(|_| Status::Unverified)?;
            if tree.canonical() != root {
                return Err(Status::Superseded);
            }
            Some(tree)
        } else {
            None
        };
        Ok((
            Change {
                scope,
                parent,
                key,
                before,
                next,
                tree,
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
