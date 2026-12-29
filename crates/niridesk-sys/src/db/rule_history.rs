//! SQLite is the only writable store for desktop notification rules. A
//! committed revision distinguishes an explicit empty list from a fresh
//! database that may still import legacy JSON. Keep one exact ordered
//! preimage and its receipt in the same transaction as the active list.
//! This module handles serialized rows only, never reads user paths or GTK.

use std::collections::HashSet;
use std::io::ErrorKind;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Sha256Hasher, StateStore, StoreError, has_control_or_bidi, invalid_input};

pub(crate) type Row = (String, String);
const MAX_ROWS: usize = 512;
const ID_LIMIT: usize = 256;
pub(crate) const ROW_LIMIT: usize = 64 * 1024;
const TOTAL_LIMIT: usize = MAX_ROWS * ROW_LIMIT;

/// A newly created database at the same name must not inherit a stale
/// editor's authority. In-memory stores have no filesystem identity.
pub(crate) fn identity(store: &StateStore) -> Result<Option<(u64, u64)>, StoreError> {
    store.verify_database()?;
    Ok(store.db_identity)
}

#[derive(PartialEq, Eq)]
pub(crate) struct Current {
    generation: Option<i64>,
    tag: Option<String>,
    pub(crate) rows: Vec<Row>,
}

impl Current {
    pub(crate) fn legacy_allowed(&self) -> bool {
        self.generation.is_none() && self.rows.is_empty()
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) current: Current,
    pub(crate) undo: Option<Vec<Row>>,
}

pub(crate) fn validate(rows: &[Row]) -> Result<(), StoreError> {
    if rows.len() > MAX_ROWS {
        return Err(invalid_input("too many notification rules"));
    }
    let mut ids = HashSet::with_capacity(rows.len());
    let mut remaining = TOTAL_LIMIT;
    for (id, raw) in rows {
        if id.is_empty() || id.len() > ID_LIMIT || has_control_or_bidi(id) || !ids.insert(id) {
            return Err(invalid_input("invalid or duplicate notification rule id"));
        }
        if raw.len() > ROW_LIMIT || raw.len() > remaining {
            return Err(invalid_input("notification rules exceed storage limit"));
        }
        remaining -= raw.len();
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Table {
    Active,
    Previous,
}

impl Table {
    const fn name(self) -> &'static str {
        match self {
            Self::Active => "notification_rules",
            Self::Previous => "notification_rule_undo",
        }
    }

    fn read(self, conn: &Connection) -> Result<Vec<Row>, StoreError> {
        // Both SELECTs observe the same transaction. Check bytes, not Unicode
        // code points (or text up to an embedded NUL), before rusqlite allocates
        // a String. Never pass a caller-supplied identifier into these queries.
        let table = self.name();
        let bounds = format!(
            "SELECT count(*), coalesce(max(n),0), coalesce(sum(n),0), coalesce(max(bad),0)
             FROM (SELECT length(CAST(rule_json AS BLOB)) AS n,
                    (typeof(id)!='text' OR typeof(rule_json)!='text'
                     OR typeof(position)!='integer'
                     OR length(CAST(id AS BLOB)) NOT BETWEEN 1 AND ?1) AS bad
                   FROM {table} LIMIT ?2)"
        );
        let (count, longest, total, invalid): (i64, i64, i64, bool) = conn.query_row(
            &bounds,
            params![ID_LIMIT as i64, MAX_ROWS as i64 + 1],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if invalid
            || count > MAX_ROWS as i64
            || longest > ROW_LIMIT as i64
            || total > TOTAL_LIMIT as i64
        {
            return Err(invalid_input("invalid notification rule row bounds"));
        }
        let mut query = conn.prepare_cached(&format!(
            "SELECT id, rule_json FROM {table} ORDER BY position ASC, id ASC LIMIT ?1"
        ))?;
        let rows = query
            .query_map([MAX_ROWS as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<Row>, _>>()?;
        validate(&rows)?;
        Ok(rows)
    }

    fn replace(self, conn: &Connection, rows: &[Row]) -> Result<(), StoreError> {
        validate(rows)?;
        let table = self.name();
        conn.execute(&format!("DELETE FROM {table}"), [])?;
        let mut stmt = conn.prepare_cached(&format!(
            "INSERT INTO {table} (id, position, rule_json) VALUES (?1, ?2, ?3)"
        ))?;
        for (position, (id, json)) in rows.iter().enumerate() {
            stmt.execute(params![id, position as i64, json])?;
        }
        Ok(())
    }
}

// Bind both ordered images. A manual SQLite edit (even to the previous
// list alone) invalidates Undo without discarding the new active rules.
fn receipt(generation: i64, active: &[Row], previous: &[Row]) -> String {
    let mut digest = Sha256Hasher::new();
    digest.update(b"niridesk.notification-rules.v1");
    digest.update(&generation.to_le_bytes());
    for rows in [active, previous] {
        digest.update(&(rows.len() as u64).to_le_bytes());
        for (id, raw) in rows {
            for part in [id, raw] {
                digest.update(&(part.len() as u64).to_le_bytes());
                digest.update(part.as_bytes());
            }
        }
    }
    digest.finalize_hex()
}

fn read_current(conn: &Connection) -> Result<Current, StoreError> {
    let marker: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT generation, CASE WHEN undo_tag IS NULL THEN NULL
          WHEN length(CAST(undo_tag AS BLOB))=64 THEN undo_tag ELSE 0 END
         FROM notification_rule_revision WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (generation, tag) = match marker {
        Some((n, tag)) if n > 0 => (Some(n), tag),
        Some(_) => return Err(invalid_input("invalid notification revision")),
        None => (None, None),
    };
    Ok(Current {
        generation,
        tag,
        rows: Table::Active.read(conn)?,
    })
}

fn read_snapshot(conn: &Connection) -> Result<Snapshot, StoreError> {
    let current = read_current(conn)?;
    let undo = if let (Some(n), Some(tag)) = (current.generation, &current.tag) {
        let previous = Table::Previous.read(conn)?;
        (receipt(n, &current.rows, &previous) == *tag).then_some(previous)
    } else {
        None
    };
    Ok(Snapshot { current, undo })
}

/// Hot reloads never materialize or hash the previous image.
pub(crate) fn current(store: &StateStore) -> Result<Current, StoreError> {
    store.verify_database()?;
    let tx = store.conn.unchecked_transaction()?;
    let image = read_current(&tx)?;
    super::wal_security::verify_connection(&tx, store.db_path.as_deref(), store.db_identity)?;
    tx.commit()?;
    Ok(image)
}

pub(crate) fn snapshot(store: &StateStore) -> Result<Snapshot, StoreError> {
    store.verify_database()?;
    let tx = store.conn.unchecked_transaction()?;
    let image = read_snapshot(&tx)?;
    super::wal_security::verify_connection(&tx, store.db_path.as_deref(), store.db_identity)?;
    tx.commit()?;
    Ok(image)
}

fn write(
    conn: &Connection,
    current: &Current,
    rows: &[Row],
    previous: Option<&[Row]>,
) -> Result<Snapshot, StoreError> {
    let generation = current
        .generation
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| invalid_input("notification revision exhausted"))?;
    Table::Previous.replace(conn, previous.unwrap_or_default())?;
    Table::Active.replace(conn, rows)?;
    let tag = previous.map(|old| receipt(generation, rows, old));
    conn.execute(
        "INSERT INTO notification_rule_revision (singleton, generation, undo_tag)
         VALUES (1, ?1, ?2) ON CONFLICT(singleton) DO UPDATE SET
           generation=excluded.generation, undo_tag=excluded.undo_tag",
        params![generation, tag],
    )?;
    let installed = read_snapshot(conn)?;
    if installed.current.generation != Some(generation)
        || installed.current.rows != rows
        || installed.current.tag != tag
        || installed.undo.as_deref() != previous
    {
        return Err(invalid_input("notification transaction failed readback"));
    }
    Ok(installed)
}

pub(crate) fn changed() -> StoreError {
    StoreError::Io(ErrorKind::AlreadyExists.into())
}

/// One writer across Studio and shell. No second JSON publication and no
/// implicit retry on a newer version. A failed check drops the transaction.
pub(crate) fn commit(
    store: &mut StateStore,
    expected: &Snapshot,
    legacy: &[Row],
    proposed: Option<&[Row]>,
    check_legacy: impl FnOnce() -> Result<(), StoreError>,
) -> Result<Snapshot, StoreError> {
    store.verify_database()?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let before = read_snapshot(&tx)?;
    if before != *expected {
        return Err(changed());
    }
    let old = if before.current.legacy_allowed() {
        check_legacy()?;
        legacy
    } else {
        &before.current.rows
    };
    let next = if let Some(desired) = proposed {
        if desired == old && !before.current.legacy_allowed() {
            before
        } else {
            // A deliberate empty save still seals legacy import, but no
            // operation should advertise an undo that changes nothing.
            write(
                &tx,
                &before.current,
                desired,
                (desired != old).then_some(old),
            )?
        }
    } else {
        let desired = before.undo.as_deref().ok_or_else(changed)?;
        write(&tx, &before.current, desired, None)?
    };
    super::wal_security::verify_connection(&tx, store.db_path.as_deref(), store.db_identity)?;
    tx.commit()?;
    Ok(next)
}

/// Raw import is confined to ephemeral previews, including boot fixtures.
pub(super) fn import(store: &mut StateStore, rows: &[Row]) -> Result<(), StoreError> {
    if store.db_path.is_some() {
        return Err(invalid_input("raw import requires an isolated preview"));
    }
    validate(rows)?;
    store.verify_database()?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = read_current(&tx)?;
    write(&tx, &current, rows, None)?;
    super::wal_security::verify_connection(&tx, store.db_path.as_deref(), store.db_identity)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
