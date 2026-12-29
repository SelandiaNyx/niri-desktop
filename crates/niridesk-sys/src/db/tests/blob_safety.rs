//! Isolated multi-connection regression tests. All database files, journal
//! sidecars, synthetic payloads and backup paths live under a fresh user root.

use rusqlite::{Connection, OpenFlags, params};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

use super::super::{
    StateStore,
    blob_storage::{blob_filename_for_payload, clipboard_blob_dir_for_db},
    sha256_hex,
    wal_security::append_path_suffix,
};
use super::locking::Private;

const IMAGE: &[u8] = b"test synthetic clipboard bytes";

fn legacy(store: &StateStore) -> i64 {
    store
        .conn
        .execute(
            "INSERT INTO clipboard_entries(mime_type,content_hash,payload,pinned,updated_at_ms)
         VALUES ('image/png',?1,?2,0,1)",
            params![sha256_hex(IMAGE), IMAGE],
        )
        .unwrap();
    store.conn.last_insert_rowid()
}

#[test]
fn a_wal_only_row_is_backed_up_while_an_old_reader_holds_a_snapshot() {
    let dir = Private::new();
    let path = dir.path();
    let store = StateStore::open_wal(&path).unwrap();
    let reader = Connection::open(&path).unwrap();
    reader
        .execute_batch("BEGIN; SELECT id FROM clipboard_entries;")
        .unwrap();
    let id = legacy(&store);
    let stale: i64 = reader
        .query_row("SELECT count(*) FROM clipboard_entries", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stale, 0);
    // Committed data is newer than the main file. Copying the main inode
    // after a busy checkpoint cannot satisfy this assertion.
    store.migrate_inline_clipboard_blobs().unwrap();
    let backup = append_path_suffix(&path, ".pre-phase0.bak");
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let bytes: Vec<u8> = saved
        .query_row(
            "SELECT payload FROM clipboard_entries WHERE id=?1 AND blob_file IS NULL",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bytes, IMAGE);
    assert!(
        store
            .clipboard_blob_dir()
            .unwrap()
            .join(blob_filename_for_payload(IMAGE))
            .exists()
    );
    assert_eq!(store.get_clipboard_payload(id).unwrap().unwrap(), IMAGE);
    reader.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn a_preexisting_backup_or_an_unrelated_link_never_authorizes_a_migration() {
    for link in [false, true] {
        let dir = Private::new();
        let path = dir.path();
        let store = StateStore::open_wal(&path).unwrap();
        let id = legacy(&store);
        drop(store);
        let backup = append_path_suffix(&path, ".pre-phase0.bak");
        let target = path.with_file_name("original");
        fs::write(&target, b"untouched").unwrap();
        if link {
            symlink(&target, &backup).unwrap();
        } else {
            fs::write(&backup, b"untouched").unwrap();
        }
        let reopened = StateStore::open_wal(&path).unwrap();
        assert_eq!(reopened.get_clipboard_payload(id).unwrap().unwrap(), IMAGE);
        let inline: bool = reopened
            .conn
            .query_row(
                "SELECT blob_file IS NULL FROM clipboard_entries WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(inline);
        assert_eq!(fs::read(&backup).unwrap(), b"untouched");
        assert_eq!(fs::read(&target).unwrap(), b"untouched");
        assert_eq!(fs::symlink_metadata(&backup).unwrap().is_symlink(), link);
    }
}

#[test]
fn cleanup_never_deletes_another_connections_staged_payload_or_a_reused_name() {
    let dir = Private::new();
    let path = dir.path();
    let first = StateStore::open_wal(&path).unwrap();
    let second = StateStore::open_wal(&path).unwrap();
    second.conn.busy_timeout(Duration::ZERO).unwrap();
    let tx = first.begin_immediate().unwrap();
    let name = blob_filename_for_payload(IMAGE);
    let file = first.clipboard_blob_dir().unwrap().join(&name);
    first.write_external_blob(&name, IMAGE).unwrap();
    second.gc_orphan_blobs();
    second.remove_unreferenced_blobs(std::slice::from_ref(&name));
    assert!(file.exists());
    tx.commit().unwrap();
    let id = second.record_clipboard("image/png", IMAGE, 5).unwrap();
    first.remove_unreferenced_blobs(std::slice::from_ref(&name));
    assert_eq!(first.get_clipboard_payload(id).unwrap().unwrap(), IMAGE);
    assert!(second.delete_clipboard_entry(id).unwrap());
    assert!(!file.exists());
}

#[test]
fn same_length_corruption_is_never_reused_and_healthy_rows_stay_visible() {
    let dir = Private::new();
    let store = StateStore::open_wal(dir.path()).unwrap();
    let text = store.record_clipboard("text/plain", b"healthy", 1).unwrap();
    let id = store.record_clipboard("image/png", IMAGE, 2).unwrap();
    let file = store
        .clipboard_blob_dir()
        .unwrap()
        .join(blob_filename_for_payload(IMAGE));
    fs::write(&file, vec![0; IMAGE.len()]).unwrap();
    assert!(store.get_clipboard_payload(id).is_err());
    assert!(store.record_clipboard("image/png", IMAGE, 3).is_err());
    let healthy = store.recent_clipboard(10).unwrap();
    assert_eq!(healthy.len(), 1);
    assert_eq!(healthy[0].id, text);
    assert_eq!(fs::read(&file).unwrap(), vec![0; IMAGE.len()]);
}

#[test]
fn unknown_logical_keys_never_alias_payload_names_or_other_databases() {
    let dir = Private::new();
    let first = dir
        .path()
        .with_file_name(OsString::from_vec(vec![b'a', 0xff]));
    let second = dir
        .path()
        .with_file_name(OsString::from_vec(vec![b'a', 0xfe]));
    assert_ne!(
        clipboard_blob_dir_for_db(&first),
        clipboard_blob_dir_for_db(&second)
    );
    let store = StateStore::open_wal(dir.path()).unwrap();
    let key = "f".repeat(64);
    let original = store
        .upsert_clipboard("image/png", &key, b"abc", 1)
        .unwrap();
    let id = store
        .upsert_clipboard("image/png", &key, b"xyz", 2)
        .unwrap();
    assert_eq!(original, id);
    assert_eq!(store.get_clipboard_payload(id).unwrap().unwrap(), b"xyz");
    let root = store.clipboard_blob_dir().unwrap();
    assert!(!root.join(format!("{key}.blob")).exists());
    assert!(!root.join(blob_filename_for_payload(b"abc")).exists());
    assert!(root.join(blob_filename_for_payload(b"xyz")).exists());
}

#[test]
fn a_broken_reference_disables_cleanup_and_raw_import_cannot_write_a_live_store() {
    let dir = Private::new();
    let mut store = StateStore::open_wal(dir.path()).unwrap();
    let id = store.record_clipboard("image/png", IMAGE, 1).unwrap();
    let file = store
        .clipboard_blob_dir()
        .unwrap()
        .join(blob_filename_for_payload(IMAGE));
    store
        .conn
        .execute(
            "UPDATE clipboard_entries SET blob_file=CAST(blob_file AS BLOB) WHERE id=?1",
            [id],
        )
        .unwrap();
    store.gc_orphan_blobs();
    assert!(file.exists());
    assert!(store.seed_preview_notification_rules(&[]).is_err());
}
