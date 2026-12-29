//! Compare only fields the shell actually changed. Preserve other JSON values
//! verbatim, including nested extension objects and high precision numbers.
//! No filesystem access. Targets are a closed enum, never caller-supplied paths.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum File {
    Appearance,
    Language,
}

struct Change {
    before: Value,
    after: Value,
}

pub(in crate::daemon) struct Edits {
    pub(super) target: File,
    pub(super) schedule: Option<[u8; 32]>,
    changes: BTreeMap<&'static str, Change>,
    invalid: bool,
}

impl Edits {
    pub(in crate::daemon) fn appearance() -> Self {
        Self::new(File::Appearance)
    }
    pub(in crate::daemon) fn language() -> Self {
        Self::new(File::Language)
    }

    fn new(target: File) -> Self {
        Self {
            target,
            schedule: None,
            changes: BTreeMap::new(),
            invalid: false,
        }
    }

    pub(in crate::daemon) fn set<T: Serialize + PartialEq>(
        &mut self,
        name: &'static str,
        before: T,
        after: T,
    ) {
        if before == after {
            return;
        }
        if let (Ok(before), Ok(after)) = (serde_json::to_value(before), serde_json::to_value(after))
        {
            self.changes.insert(name, Change { before, after });
        } else {
            self.invalid = true;
        }
    }

    /// Capture the actual previous value before mutating the live projection.
    /// This avoids cloning every field (fonts, seeds, etc.) for a single toggle.
    pub(in crate::daemon) fn update<T: Serialize + PartialEq>(
        &mut self,
        name: &'static str,
        field: &mut T,
        after: T,
    ) {
        self.set(name, &*field, &after);
        *field = after;
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.invalid && self.changes.is_empty()
    }

    pub(super) fn can_merge(&self, later: &Self) -> bool {
        self.target == later.target
            && self.schedule == later.schedule
            && !self.invalid
            && !later.invalid
            && later.changes.iter().all(|(key, next)| {
                self.changes
                    .get(key)
                    .is_none_or(|prev| prev.after == next.before)
            })
    }

    pub(super) fn merge(&mut self, later: Self) {
        for (key, next) in later.changes {
            if let Some(prev) = self.changes.get_mut(key) {
                prev.after = next.after;
            } else {
                self.changes.insert(key, next);
            }
        }
    }

    /// Legacy combined ReloadTheme requests can also carry one locale
    /// change. Send this through the exact same typed writer as the CLI.
    pub(super) fn language_edit(
        &self,
    ) -> io::Result<(niridesk_ipc::UiLocale, niridesk_ipc::UiLocale)> {
        use niridesk_ipc::UiLocale;
        let change = self
            .changes
            .get("ui_language")
            .ok_or(ErrorKind::InvalidData)?;
        if self.invalid || self.changes.len() != 1 || self.target != File::Language {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok((
            UiLocale::from_code(change.before.as_str().ok_or(ErrorKind::InvalidData)?),
            UiLocale::try_from_code(change.after.as_str().ok_or(ErrorKind::InvalidData)?)
                .ok_or(ErrorKind::InvalidData)?,
        ))
    }

    pub(super) fn appearance_fields(&self) -> io::Result<Vec<(&str, &Value, &Value)>> {
        if self.invalid || self.target != File::Appearance {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(self
            .changes
            .iter()
            .map(|(&name, change)| (name, &change.before, &change.after))
            .collect())
    }
}
