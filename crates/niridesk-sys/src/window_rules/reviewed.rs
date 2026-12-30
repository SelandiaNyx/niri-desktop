//! Single-rule edits to the active custom-window-rules.kdl leaf. Review
//! exactly one generated change against the shared ConfigDocument. Undo
//! is offered only if the predecessor can reproduce the entire current
//! file using this same operation. No path-based writes or forced reloads.

use super::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER as BEGIN, CUSTOM_WINDOW_RULES_END_MARKER as END,
    CUSTOM_WINDOW_RULES_FILE_HEADER as HEADER, CUSTOM_WINDOW_RULES_REL_PATH as PATH,
    CustomWindowRule as Rule,
    kdl_codec::{
        parse_custom_window_rules_from_kdl as parse, render_custom_window_rules_block as render,
        upsert_custom_window_rules_in_kdl as upsert,
    },
    validate_custom_window_rule,
};
use crate::{
    niri::{
        NiriClient,
        managed_leaf::{self, Edit},
    },
    system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError},
};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

const ID: &str = "niri.custom_window_rules";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Protected,
    Invalid,
    NoChange,
    NoUndo,
    Changed,
    Validation,
    Unverified,
    Privacy,
}

impl From<SystemOpsError> for Issue {
    fn from(e: SystemOpsError) -> Self {
        match e {
            SystemOpsError::Io(err) => match err.kind() {
                ErrorKind::AlreadyExists | ErrorKind::WouldBlock => Self::Changed,
                ErrorKind::PermissionDenied
                | ErrorKind::NotFound
                | ErrorKind::InvalidData
                | ErrorKind::InvalidInput => Self::Protected,
                _ => Self::Unverified,
            },
            SystemOpsError::PermissionDenied(_) => Self::Protected,
            SystemOpsError::Validation(_) | SystemOpsError::Niri(_) => Self::Validation,
            _ => Self::Unverified,
        }
    }
}

/// The caller must distinguish a fresh ID from an existing one. An ID
/// collision at insertion cannot silently replace another application.
pub enum Mutation {
    Add(Rule),
    Update(Rule),
    SetEnabled(String, bool),
    Delete(String),
    Undo,
}

pub struct Snapshot {
    manager: ConfigFilesManager,
    source: ConfigDocument,
    rows: Vec<Rule>,
    inverse: Option<Vec<Rule>>,
}

fn owned(source: &str) -> Result<Vec<Rule>, Issue> {
    parse(source).map_err(|_| Issue::Protected)
}

fn write(previous: Option<&str>, rows: &[Rule]) -> Result<String, Issue> {
    upsert(previous.unwrap_or(HEADER), rows).map_err(|_| Issue::Invalid)
}

fn row_diff<'a>(
    before: &'a [Rule],
    after: &'a [Rule],
) -> Result<(Option<&'a Rule>, Option<&'a Rule>), Issue> {
    let prefix = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let (before, after) = (&before[prefix..], &after[prefix..]);
    let suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    match (
        &before[..before.len() - suffix],
        &after[..after.len() - suffix],
    ) {
        ([], []) => Err(Issue::NoChange),
        ([a], [b]) if a.id == b.id => Ok((Some(a), Some(b))),
        ([a], []) => Ok((Some(a), None)),
        ([], [b]) => Ok((None, Some(b))),
        _ => Err(Issue::Protected),
    }
}

fn inverse(old: Option<&str>, source: &str, rows: &[Rule]) -> Option<Vec<Rule>> {
    let prior = owned(old.unwrap_or_default()).ok()?;
    let (from, to) = row_diff(&prior, rows).ok()?;
    // Add always appends. Reinserting a deleted middle row is supported
    // only as the inverse of an exact deletion, never via a forged add.
    if from.is_none() && rows.last() != to {
        return None;
    }
    (write(old, rows).ok()? == source).then_some(prior)
}

impl Snapshot {
    pub async fn open(manager: &ConfigFilesManager) -> Result<Self, Issue> {
        let manager = manager.clone();
        tokio::task::spawn_blocking(move || {
            let source = manager.open_document(ID)?;
            Self::checked(manager, source)
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    fn checked(manager: ConfigFilesManager, source: ConfigDocument) -> Result<Self, Issue> {
        if source.entry().read_only
            || source.entry().id != ID
            || !source
                .niri_leaf()
                .is_some_and(|(_, p)| p == Path::new(PATH))
        {
            return Err(Issue::Protected);
        }
        // Two copies of a managed block can disagree about the effective
        // order and privacy policy. Neither grants replacement authority.
        managed_leaf::siblings(&source, |text| {
            if managed_leaf::block(text, BEGIN, END)?.is_some() {
                return Err(ErrorKind::InvalidData.into());
            }
            Ok(())
        })
        .map_err(|_| Issue::Protected)?;
        let rows = owned(source.text())?;
        let inverse = source
            .undo_text()
            .and_then(|old| inverse(old, source.text(), &rows));
        Ok(Self {
            manager,
            source,
            rows,
            inverse,
        })
    }

    pub fn rows(&self) -> &[Rule] {
        &self.rows
    }
    pub fn can_undo(&self) -> bool {
        self.inverse.is_some()
    }

    pub async fn prepare(&self, mutation: Mutation) -> Result<Change, Issue> {
        let undo = matches!(mutation, Mutation::Undo);
        let mut rows = self.rows.clone();
        let index = |id: &str| {
            self.rows
                .iter()
                .position(|rule| rule.id == id)
                .ok_or(Issue::Changed)
        };
        match mutation {
            Mutation::Add(row) => {
                let clean = validate_custom_window_rule(&row).map_err(|_| Issue::Invalid)?;
                if index(&clean.id).is_ok() {
                    return Err(Issue::Changed);
                }
                rows.push(clean);
            }
            Mutation::Update(row) => {
                let clean = validate_custom_window_rule(&row).map_err(|_| Issue::Invalid)?;
                let idx = index(&clean.id)?;
                rows[idx] = clean;
            }
            Mutation::SetEnabled(id, enabled) => rows[index(&id)?].enabled = enabled,
            Mutation::Delete(id) => {
                rows.remove(index(&id)?);
            }
            Mutation::Undo => rows = self.inverse.clone().ok_or(Issue::NoUndo)?,
        }
        let (old, new) = row_diff(&self.rows, &rows)?;
        let privacy = old.is_some_and(|a| {
            a.enabled
                && a.block_out_from_screencast
                && new.is_none_or(|b| {
                    !b.enabled
                        || !b.block_out_from_screencast
                        || b.app_id_regex != a.app_id_regex
                        || b.title_regex != a.title_regex
                })
        });
        let proposal = if undo {
            None
        } else {
            Some(write(
                self.source.exists().then(|| self.source.text()),
                &rows,
            )?)
        };
        let edit = Edit::new(&self.source, proposal);
        edit.validate(&self.manager).await?;
        // Do not send arbitrary adjacent commands or environment variables
        // to the preview, even as context lines in a small diff.
        fn fragment(rule: Option<&Rule>) -> Result<String, Issue> {
            let Some(row) = rule else {
                return Ok(String::new());
            };
            let block = render(std::slice::from_ref(row)).map_err(|_| Issue::Invalid)?;
            let span = managed_leaf::block(&block, BEGIN, END)
                .map_err(|_| Issue::Invalid)?
                .ok_or(Issue::Invalid)?;
            Ok(block[span.body].to_owned())
        }
        let diff = crate::generate_unified_diff(&fragment(old)?, &fragment(new)?, PATH);
        let removes_rule = new.is_none();
        Ok(Change {
            manager: self.manager.clone(),
            edit,
            rows,
            diff,
            privacy,
            undo,
            removes_rule,
            creates_file: !self.source.exists(),
            path: self.source.entry().path.clone(),
        })
    }
}

pub struct Change {
    manager: ConfigFilesManager,
    edit: Edit,
    rows: Vec<Rule>,
    diff: String,
    privacy: bool,
    undo: bool,
    removes_rule: bool,
    creates_file: bool,
    path: PathBuf,
}

impl Change {
    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn linked_destination(&self) -> Option<PathBuf> {
        self.edit.linked_destination()
    }
    pub fn reduces_privacy(&self) -> bool {
        self.privacy
    }
    pub fn undo(&self) -> bool {
        self.undo
    }
    pub fn removes_rule(&self) -> bool {
        self.removes_rule
    }
    pub fn removes_file(&self) -> bool {
        self.edit.removes_file()
    }
    pub fn creates_file(&self) -> bool {
        self.creates_file
    }

    /// The watcher can report a reload without guaranteeing a particular
    /// window matches the rule. Re-read the complete receipt and exact rows.
    pub async fn apply(
        self,
        client: Option<&NiriClient>,
        privacy_ack: bool,
    ) -> Result<(Snapshot, bool), Issue> {
        if self.privacy && !privacy_ack {
            return Err(Issue::Privacy);
        }
        let (saved, observed) = self.edit.apply(&self.manager, client).await?;
        let next = Snapshot::checked(self.manager, saved).map_err(|_| Issue::Unverified)?;
        if next.rows != self.rows {
            return Err(Issue::Unverified);
        }
        Ok((next, observed))
    }
}
