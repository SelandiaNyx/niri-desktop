//! Notification history with separate view keys, D-Bus IDs and SQLite row IDs.
//! A toast can be dismissed before its INSERT finishes. Its immutable handle is
//! resolved only on the FIFO worker, so a failed insert can never delete a neighbour.
//! GTK renders the accepted edits immediately. The committed projection allows a
//! failed write to be reconciled without dropping successful edits queued after it.

use std::sync::{Arc, OnceLock};

use niridesk_sys::db::{
    MAX_NOTIFICATION_ENTRIES, NewNotification, NotificationRow, PreparedNotification, StateStore,
};

use super::ShellStore;

#[derive(Clone, Copy)]
struct Location {
    view: i64,
    row: i64,
}

#[derive(Clone)]
struct Key {
    view: i64,
    persisted: Arc<OnceLock<Location>>,
}

impl Key {
    fn matches(&self, entry: &Entry) -> bool {
        entry.key.view == self.view
            || self
                .persisted
                .get()
                .is_some_and(|location| location.view == entry.key.view)
    }
}

#[derive(Clone)]
struct Entry {
    key: Key,
    row: Arc<NotificationRow>,
}

#[derive(Clone)]
enum Edit {
    Insert {
        prior: Option<Key>,
        entry: Entry,
        prepared: Arc<PreparedNotification>,
    },
    Remove(Key),
    Read(Key),
    ReadAll,
    Clear,
}

impl Edit {
    fn write(&self, db: &StateStore) -> bool {
        match self {
            Self::Insert {
                prior,
                entry,
                prepared,
            } => {
                let prior = prior.as_ref().and_then(|k| k.persisted.get()).copied();
                let Ok(row) = db.replace_notification(prior.map(|p| p.row), prepared) else {
                    // A -> B -> C may be fully queued when B fails. The transaction
                    // retained A. C must replace that exact row, not append next to A.
                    // Never fall back to a numeric view ID or another sender's row.
                    if let Some(previous) = prior {
                        let _ = entry.key.persisted.set(previous);
                    }
                    return false;
                };
                entry
                    .key
                    .persisted
                    .set(Location {
                        view: entry.key.view,
                        row,
                    })
                    .is_ok()
            }
            Self::Remove(key) => key
                .persisted
                .get()
                .is_some_and(|id| db.delete_notification(id.row).is_ok()),
            Self::Read(key) => key
                .persisted
                .get()
                .is_some_and(|id| db.mark_notification_read(id.row).is_ok()),
            Self::ReadAll => db.mark_all_notifications_read().is_ok(),
            Self::Clear => db.clear_notifications().is_ok(),
        }
    }

    fn project(&self, rows: &mut Vec<Entry>) {
        match self {
            Self::Insert { prior, entry, .. } => {
                if let Some(key) = prior {
                    rows.retain(|r| !key.matches(r));
                }
                // Match SQLite's descending (timestamp_ms, id) even across wall-clock
                // adjustments. Session keys are strictly increasing for equal times.
                let index = rows.partition_point(|r| r.row.timestamp_ms > entry.row.timestamp_ms);
                rows.insert(index, entry.clone());
                rows.truncate(MAX_NOTIFICATION_ENTRIES);
            }
            Self::Remove(key) => rows.retain(|r| !key.matches(r)),
            Self::Read(key) => {
                if let Some(r) = rows.iter_mut().find(|r| key.matches(r)) {
                    Arc::make_mut(&mut r.row).read = true;
                }
            }
            Self::ReadAll => {
                for r in rows.iter_mut().filter(|r| !r.row.read) {
                    Arc::make_mut(&mut r.row).read = true;
                }
            }
            Self::Clear => rows.clear(),
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    current: Vec<Entry>,
    committed: Vec<Entry>,
    last_key: i64,
    outstanding: usize,
    failed: bool,
}

impl History {
    pub(super) fn load(db: &StateStore) -> Self {
        let mut history = Self::default();
        for mut row in db
            .list_notifications(MAX_NOTIFICATION_ENTRIES, false)
            .unwrap_or_default()
        {
            // D-Bus ownership is session-scoped. After a restart, old action keys
            // must not be sent to a different application that reused the same ID.
            row.external_id = None;
            row.actions.clear();
            history.last_key = history.last_key.max(row.id);
            history.current.push(Entry {
                key: Key {
                    view: row.id,
                    persisted: Arc::new(OnceLock::from(Location {
                        view: row.id,
                        row: row.id,
                    })),
                },
                row: Arc::new(row),
            });
        }
        history.committed.clone_from(&history.current);
        history
    }

    fn find(&self, view: i64) -> Option<Key> {
        self.current
            .iter()
            .find(|r| r.key.view == view)
            .map(|r| r.key.clone())
    }

    fn acknowledge(&mut self, edit: Edit, ok: bool) -> bool {
        if ok {
            edit.project(&mut self.committed);
        } else {
            self.failed = true;
        }
        self.outstanding -= 1;
        if self.outstanding == 0 && std::mem::take(&mut self.failed) {
            self.current.clone_from(&self.committed);
            return true;
        }
        false
    }
}

impl ShellStore {
    fn edit_history(&mut self, edit: Edit) -> bool {
        if self.port.offline() {
            // Static renderers and pure UI fixtures have no persistent sink.
            edit.project(&mut self.history.current);
            return true;
        }
        let pending = edit.clone();
        let bytes = if matches!(edit, Edit::Insert { .. }) {
            96 * 1024
        } else {
            128
        };
        if !self.port.submit(
            bytes,
            move |worker| {
                let ok = pending.write(&worker.db);
                (pending, ok)
            },
            |coord, (edit, saved)| {
                let mut guard = coord.borrow_mut();
                if guard.model.store.history.acknowledge(edit, saved) {
                    guard.reconcile_notifications();
                }
            },
        ) {
            return false;
        }
        self.history.outstanding += 1;
        edit.project(&mut self.history.current);
        true
    }

    pub(crate) fn replace_notification(
        &mut self,
        previous: Option<i64>,
        new: &NewNotification,
    ) -> Option<i64> {
        let view = self.history.last_key.checked_add(1)?;
        let prepared = Arc::new(new.prepare(view).ok()?);
        let entry = Entry {
            key: Key {
                view,
                persisted: Arc::default(),
            },
            row: Arc::new(prepared.row().clone()),
        };
        let prior = previous.and_then(|key| self.history.find(key));
        if !self.edit_history(Edit::Insert {
            prior,
            entry,
            prepared,
        }) {
            return None;
        }
        self.history.last_key = view;
        Some(view)
    }

    pub(crate) fn delete_notification(&mut self, view: i64) -> bool {
        self.history
            .find(view)
            .is_none_or(|key| self.edit_history(Edit::Remove(key)))
    }

    pub(crate) fn mark_notification_read(&mut self, view: i64) -> bool {
        self.history
            .find(view)
            .is_none_or(|key| self.edit_history(Edit::Read(key)))
    }

    pub(crate) fn mark_all_notifications_read(&mut self) -> bool {
        self.edit_history(Edit::ReadAll)
    }

    pub(crate) fn clear_notifications(&mut self) -> bool {
        self.edit_history(Edit::Clear)
    }

    pub(crate) fn unread_notification_count(&self) -> u32 {
        self.history.current.iter().filter(|r| !r.row.read).count() as u32
    }

    pub(crate) fn notifications(&self) -> impl Iterator<Item = &NotificationRow> {
        self.history.current.iter().map(|r| r.row.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(text: &str) -> NewNotification {
        NewNotification {
            external_id: Some(6),
            app_name: "fixture".into(),
            app_icon: String::new(),
            summary: text.into(),
            body: String::new(),
            category: String::new(),
            urgency: 1,
            actions: vec![("open".into(), "view".into())],
            timestamp_ms: 9,
            read: false,
        }
    }

    fn insert(view: i64, prior: Option<Key>, text: &str) -> (Edit, Key) {
        let prepared = Arc::new(notice(text).prepare(view).unwrap());
        let key = Key {
            view,
            persisted: Arc::default(),
        };
        let entry = Entry {
            key: key.clone(),
            row: Arc::new(prepared.row().clone()),
        };
        (
            Edit::Insert {
                prior,
                entry,
                prepared,
            },
            key,
        )
    }

    #[test]
    fn replace_read_and_dismiss_before_first_ack_never_use_a_view_key_as_a_row_id() {
        let db = StateStore::open_in_memory().unwrap();
        for _ in 0..7 {
            db.insert_notification(&notice("removed")).unwrap();
        }
        db.clear_notifications().unwrap();
        let mut history = History::load(&db);
        let (first, key) = insert(1, None, "first");
        let (second, new) = insert(2, Some(key), "second");
        let (other, _) = insert(3, None, "neighbour");
        let queue = [
            first,
            other,
            second,
            Edit::Read(new.clone()),
            Edit::Remove(new.clone()),
        ];
        for edit in &queue {
            edit.project(&mut history.current);
            history.outstanding += 1;
        }
        assert_eq!(history.current.len(), 1);
        assert_eq!(history.current[0].row.summary, "neighbour");
        for (index, edit) in queue.into_iter().enumerate() {
            assert!(edit.write(&db));
            assert!(!history.acknowledge(edit, true));
            if index == 3 {
                assert!(new.persisted.get().unwrap().row > 7);
                assert_eq!(db.unread_notification_count().unwrap(), 1);
            }
        }
        let restarted = History::load(&db);
        assert_eq!(restarted.current.len(), 1);
        let row = &restarted.current[0].row;
        assert_eq!(row.summary, "neighbour");
        assert!(row.external_id.is_none() && row.actions.is_empty());
        assert_eq!(history.committed.len(), 1);
    }

    #[test]
    fn failed_edit_reconciles_at_end_of_burst_without_losing_later_successes() {
        let db = StateStore::open_in_memory().unwrap();
        db.insert_notification(&notice("retained")).unwrap();
        let mut history = History::load(&db);
        let (failed, key) = insert(2, None, "disk full");
        let (saved, _) = insert(3, None, "saved");
        history.outstanding = 3;
        let delete = Edit::Remove(key);
        for edit in [&failed, &delete, &saved] {
            edit.project(&mut history.current);
        }
        assert!(!history.acknowledge(failed, false));
        assert!(!delete.write(&db));
        assert!(!history.acknowledge(delete, false));
        assert!(saved.write(&db));
        assert!(history.acknowledge(saved, true));
        let rows = history
            .current
            .iter()
            .map(|r| r.row.summary.as_str())
            .collect::<Vec<_>>();
        assert_eq!(rows, ["saved", "retained"]);
        assert_eq!(db.unread_notification_count().unwrap(), 2);
    }
}
