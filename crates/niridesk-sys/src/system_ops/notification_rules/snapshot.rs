//! Reviewed notification-rule edits. Legacy JSON is a read-only migration
//! source for a never-written and empty database, never a second target.
//! Carry the ordered raw rows so untouched rules keep their exact spelling
//! and future extension fields, and reject conflicting revisions on save.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::value::{RawValue, to_raw_value};

use super::engine::{NotificationRule, NotificationRuleEngine};
use super::regex_vm::validate_notification_regex;
use super::sanitize::MAX_NOTIFICATION_RULES;
use crate::db::{
    StateStore, StoreError,
    rule_history::{self as db, Row},
};
use crate::system_ops::SystemOpsError;

pub(super) const LEGACY_LIMIT: usize = 512 * 1024;

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("invalid notification rule document".into())
}

fn failure(error: StoreError) -> SystemOpsError {
    match error {
        StoreError::Io(err) if err.kind() == ErrorKind::AlreadyExists => SystemOpsError::Io(err),
        other => other.into(),
    }
}

#[derive(PartialEq, Eq)]
struct Legacy {
    dev: u64,
    ino: u64,
    ctime: (i64, i64),
    bytes: Vec<u8>,
}

fn legacy(path: Option<&Path>) -> std::io::Result<Option<Legacy>> {
    let Some(path) = path else { return Ok(None) };
    match crate::fs_safe::read_bytes_with_metadata_bounded_strict(path, LEGACY_LIMIT, true) {
        Ok((meta, bytes)) => Ok(Some(Legacy {
            dev: meta.dev(),
            ino: meta.ino(),
            ctime: (meta.ctime(), meta.ctime_nsec()),
            bytes,
        })),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn unpack_legacy(input: Option<&Legacy>) -> Result<Vec<Row>, SystemOpsError> {
    let Some(file) = input else { return Ok(vec![]) };
    let entries: Vec<&RawValue> = serde_json::from_slice(&file.bytes)?;
    if entries.len() > MAX_NOTIFICATION_RULES {
        return Err(invalid());
    }
    let mut rows = Vec::with_capacity(entries.len());
    for raw in entries {
        if raw.get().len() > db::ROW_LIMIT {
            return Err(invalid());
        }
        let item: NotificationRule = serde_json::from_str(raw.get())?;
        rows.push((item.id, raw.get().to_owned()));
    }
    db::validate(&rows)?;
    Ok(rows)
}

fn decode(rows: &[Row]) -> Result<Vec<NotificationRule>, SystemOpsError> {
    rows.iter()
        .map(|(id, data)| {
            let item: NotificationRule = serde_json::from_str(data)?;
            if &item.id != id {
                return Err(invalid());
            }
            Ok(item)
        })
        .collect()
}

/// A failed live refresh retains the previous engine. The empty legacy
/// state is legitimate only for an absent file, never for a read failure.
pub(super) fn load_active(
    store: Option<&StateStore>,
    fallback: Option<&Path>,
    startup: bool,
) -> Result<NotificationRuleEngine, SystemOpsError> {
    if let Some(store) = store {
        let active = db::current(store)?;
        if !active.legacy_allowed() {
            if startup {
                // Boot has no earlier engine to retain. Keep independent,
                // valid siblings but never expose this partial view for edits.
                let items = active
                    .rows
                    .into_iter()
                    .filter_map(|(id, raw)| {
                        serde_json::from_str::<NotificationRule>(&raw)
                            .ok()
                            .filter(|row| row.id == id)
                    })
                    .collect();
                return Ok(NotificationRuleEngine::new(items));
            }
            return Ok(NotificationRuleEngine::new(decode(&active.rows)?));
        }
    }
    let rows = unpack_legacy(legacy(fallback)?.as_ref())?;
    Ok(NotificationRuleEngine::new(decode(&rows)?))
}

struct Source {
    database: Option<(u64, u64)>,
    snapshot: db::Snapshot,
    path: Option<PathBuf>,
    legacy: Option<Legacy>,
    imported: Vec<Row>,
    active: Vec<NotificationRule>,
    undo: Option<Vec<NotificationRule>>,
}

/// A cheap clone for a queued edit. No stale GTK handler can substitute a
/// rule vector loaded from a different database or a newer shell silence.
#[derive(Clone)]
pub struct NotificationRulesSnapshot(Arc<Source>);

impl NotificationRulesSnapshot {
    pub fn open(store: &StateStore, fallback: Option<&Path>) -> Result<Self, SystemOpsError> {
        let database = db::identity(store).map_err(failure)?;
        let snapshot = db::snapshot(store)?;
        let legacy = if snapshot.current.legacy_allowed() {
            legacy(fallback)?
        } else {
            None
        };
        Self::build(database, snapshot, fallback.map(Path::to_owned), legacy)
    }

    fn build(
        database: Option<(u64, u64)>,
        snapshot: db::Snapshot,
        path: Option<PathBuf>,
        legacy: Option<Legacy>,
    ) -> Result<Self, SystemOpsError> {
        let imported = unpack_legacy(legacy.as_ref())?;
        let active = decode(if snapshot.current.legacy_allowed() {
            &imported
        } else {
            &snapshot.current.rows
        })?;
        let undo = snapshot.undo.as_deref().map(decode).transpose()?;
        Ok(Self(Arc::new(Source {
            database,
            snapshot,
            path,
            legacy,
            imported,
            active,
            undo,
        })))
    }

    pub fn rules(&self) -> &[NotificationRule] {
        &self.0.active
    }

    pub fn undo_rules(&self) -> Option<&[NotificationRule]> {
        self.0.undo.as_deref()
    }

    pub fn from_legacy_file(&self) -> bool {
        self.0.legacy.is_some()
    }

    pub fn save(
        &self,
        store: &mut StateStore,
        items: &[NotificationRule],
    ) -> Result<Self, SystemOpsError> {
        if items.len() > MAX_NOTIFICATION_RULES {
            return Err(invalid());
        }
        let src = &self.0;
        let old = if src.snapshot.current.legacy_allowed() {
            &src.imported
        } else {
            &src.snapshot.current.rows
        };
        let mut rows = Vec::with_capacity(items.len());
        for item in items {
            let existing = src
                .active
                .iter()
                .position(|r| r.id == item.id)
                .map(|pos| (&src.active[pos], &old[pos].1));
            let json = render(item, existing)?;
            if json.len() > db::ROW_LIMIT {
                return Err(invalid());
            }
            rows.push((item.id.clone(), json));
        }
        db::validate(&rows)?;
        self.commit(store, Some(&rows))
    }

    pub fn undo(&self, store: &mut StateStore) -> Result<Self, SystemOpsError> {
        if self.0.undo.is_none() {
            return Err(failure(db::changed()));
        }
        self.commit(store, None)
    }

    fn commit(
        &self,
        store: &mut StateStore,
        proposed: Option<&[Row]>,
    ) -> Result<Self, SystemOpsError> {
        let src = &self.0;
        if db::identity(store).map_err(failure)? != src.database {
            return Err(failure(db::changed()));
        }
        let next = db::commit(store, &src.snapshot, &src.imported, proposed, || {
            if legacy(src.path.as_deref())? != src.legacy {
                return Err(db::changed());
            }
            Ok(())
        })
        .map_err(failure)?;
        Self::build(src.database, next, None, None)
    }
}

/// An old extension may contain repeated keys that the typed decoder
/// ignores. Never silently collapse them when editing this rule.
fn unique_fields(json: &str) -> Result<BTreeMap<String, Box<RawValue>>, SystemOpsError> {
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = BTreeMap<String, Box<RawValue>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique rule fields")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((name, value)) = map.next_entry::<String, Box<RawValue>>()? {
                if fields.insert(name, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate rule field"));
                }
            }
            Ok(fields)
        }
    }
    let mut input = serde_json::Deserializer::from_str(json);
    let raw = serde::Deserializer::deserialize_map(&mut input, Fields)?;
    input.end()?;
    Ok(raw)
}

/// Keep opaque extension values raw. Reordering or leaving a rule alone
/// returns the complete original row without any reserialization.
fn render(
    item: &NotificationRule,
    old: Option<(&NotificationRule, &String)>,
) -> Result<String, SystemOpsError> {
    if let Some((previous, json)) = old
        && item == previous
    {
        return Ok(json.clone());
    }
    if item.enabled {
        for pat in [
            &item.app_name_regex,
            &item.summary_regex,
            &item.body_regex,
            &item.category_regex,
            &item.desktop_entry_regex,
            &item.urgency_regex,
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        {
            validate_notification_regex(pat).map_err(|_| invalid())?;
        }
    }
    let Some((previous, json)) = old else {
        return Ok(serde_json::to_string(item)?);
    };
    let mut raw = unique_fields(json)?;
    let before = serde_json::to_value(previous)?;
    let after = serde_json::to_value(item)?;
    for (key, value) in after.as_object().ok_or_else(invalid)? {
        if before.get(key) != Some(value) {
            raw.insert(key.to_owned(), to_raw_value(value)?);
        }
    }
    let rendered = serde_json::to_string(&raw)?;
    if serde_json::from_str::<NotificationRule>(&rendered)? != *item {
        return Err(invalid());
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests;
