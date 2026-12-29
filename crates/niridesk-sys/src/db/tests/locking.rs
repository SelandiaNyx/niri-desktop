//! Crossing process boundaries matters here. SQLite's same-process table
//! can mask a lost kernel lock. The child only attempts BEGIN and ROLLBACK
//! on an explicitly identified synthetic WAL store, without changing rows.

use super::super::{StateStore, wal_security};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const PROBE: &str = "NIRIDESK_TEST_SQLITE_WRITER";

pub(super) struct Private(PathBuf);

impl Private {
    pub(super) fn new() -> Self {
        let nonce = niridesk_config::proof::new_nonce().unwrap();
        Self(crate::fs_safe::private_runtime_or_temp_dir(&format!("db-test-{nonce}")).unwrap())
    }

    pub(super) fn path(&self) -> PathBuf {
        self.0.join("probe.db")
    }
}
impl Drop for Private {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn competing_writer() {
    let Some(path) = std::env::var_os(PROBE) else {
        return;
    };
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .unwrap();
    conn.busy_timeout(Duration::ZERO).unwrap();
    let marker: i64 = conn
        .query_row("SELECT n FROM isolated_lock_fixture", [], |r| r.get(0))
        .unwrap();
    assert_eq!(marker, 1);
    match conn.execute_batch("BEGIN IMMEDIATE;") {
        Ok(()) => {
            conn.execute_batch("ROLLBACK;").unwrap();
            println!("SECOND_WRITER_ACQUIRED");
        }
        Err(rusqlite::Error::SqliteFailure(error, _))
            if error.code == rusqlite::ErrorCode::DatabaseBusy =>
        {
            println!("SECOND_WRITER_BLOCKED")
        }
        Err(error) => panic!("unexpected lock test error: {error}"),
    }
}

fn competing_writer_blocked(path: &Path) -> bool {
    let child = Command::new("/usr/bin/timeout")
        .args(["-k", "1s", "8s"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "db::tests::locking::competing_writer",
            "--nocapture",
        ])
        .env_clear()
        .env(PROBE, path)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    let text = String::from_utf8(child.stdout).unwrap();
    let busy = text.contains("SECOND_WRITER_BLOCKED");
    assert_ne!(busy, text.contains("SECOND_WRITER_ACQUIRED"), "{text}");
    busy
}

#[test]
fn checking_permissions_must_not_release_another_connections_write_lock() {
    let root = Private::new();
    let path = root.path();
    // Open through SQLite alone to establish a baseline independent of
    // StateStore's automatic permission checks.
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE isolated_lock_fixture(n INTEGER); INSERT INTO isolated_lock_fixture VALUES (1);").unwrap();
    assert!(!competing_writer_blocked(&path));
    conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
    assert!(competing_writer_blocked(&path));
    // Merely checking or repairing paths used to open and close both the
    // database and its shared-memory file behind SQLite's back.
    let shm = wal_security::append_path_suffix(&path, "-shm");
    fs::set_permissions(&shm, fs::Permissions::from_mode(0o644)).unwrap();
    wal_security::prepare_wal_db_path(&path).unwrap();
    wal_security::tighten_wal_file_modes(&path).unwrap();
    assert_eq!(
        fs::metadata(&shm).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        competing_writer_blocked(&path),
        "permission check released the WAL writer lock"
    );
    conn.execute_batch("COMMIT;").unwrap();
    assert!(!competing_writer_blocked(&path));
}

#[test]
fn a_second_process_cannot_bypass_a_live_state_store_transaction() {
    let root = Private::new();
    let path = root.path();
    let store = StateStore::open_wal(&path).unwrap();
    store.conn.execute_batch("CREATE TABLE isolated_lock_fixture(n INTEGER); INSERT INTO isolated_lock_fixture VALUES (1);").unwrap();
    assert!(!competing_writer_blocked(&path));
    let tx = store.begin_immediate().unwrap();
    assert!(competing_writer_blocked(&path));
    tx.commit().unwrap();
    assert!(!competing_writer_blocked(&path));
}

#[test]
fn refuse_moved_database_unsafe_modes_and_aliases_without_mutating_the_other_inode() {
    let root = Private::new();
    let path = root.path();
    let store = StateStore::open_wal(&path).unwrap();
    let moved = root.0.join("previous");
    fs::rename(&path, &moved).unwrap();
    fs::write(&path, b"new").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(store.verify_database().is_err());
    assert!(store.begin_immediate().is_err());
    assert!(super::super::rule_history::snapshot(&store).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"new");
    fs::rename(&moved, &path).unwrap();
    store.verify_database().unwrap();
    drop(store);

    fs::hard_link(&path, &moved).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(StateStore::open_wal(&path).is_err());
    assert_eq!(
        fs::metadata(&moved).unwrap().permissions().mode() & 0o777,
        0o644
    );
    fs::remove_file(&moved).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(StateStore::open_wal(&path).is_err());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o400
    );
}
