//! Unit tests for `clipboard_repo` covering external BLOB threshold/permissions (`0o600`),
//! duplicate upsert cleanup and pin preservation, ring-buffer bounds, and escaped `LIKE` queries.

use std::path::PathBuf;

use rusqlite::params;

use super::ClipboardCategory;
use crate::db::{EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, StateStore};

fn unique_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-clip-repo-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn external_blob_threshold_enforces_0600_mode_and_cleans_replaced_or_deleted_blobs() {
    let dir = unique_temp_dir("ext-blob");
    let db_path = dir.join("shell.db");
    let store = StateStore::open_wal(&db_path).unwrap();
    let blob_dir = store.clipboard_blob_dir().unwrap().to_path_buf();

    // Exactly at threshold stays inline; threshold + 1 externalizes to a 0o600 file.
    let at_threshold = vec![b'a'; EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES];
    let over_threshold = vec![b'b'; EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 1];

    let id_inline = store
        .record_clipboard("text/plain", &at_threshold, 100)
        .unwrap();
    let id_ext = store
        .record_clipboard("text/plain", &over_threshold, 200)
        .unwrap();

    let (inline_len, inline_blob): (i64, Option<String>) = store
        .conn
        .query_row(
            "SELECT LENGTH(payload), blob_file FROM clipboard_entries WHERE id = ?1",
            params![id_inline],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(inline_len, EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES as i64);
    assert!(inline_blob.is_none());

    let (ext_inline_len, ext_total_len, ext_blob): (i64, i64, Option<String>) = store
        .conn
        .query_row(
            "SELECT LENGTH(payload), payload_len, blob_file FROM clipboard_entries WHERE id = ?1",
            params![id_ext],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(ext_inline_len, 0);
    assert_eq!(
        ext_total_len,
        (EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 1) as i64
    );
    let blob_name = ext_blob.expect("payload above threshold must externalize");
    let blob_path = blob_dir.join(&blob_name);
    assert!(blob_path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&blob_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "external clipboard blob must use 0o600 mode");
    }

    // Re-upserting a pinned external row preserves `pinned` and refreshes timestamp.
    assert!(store.set_clipboard_pinned(id_ext, true).unwrap());
    let dup_id = store
        .record_clipboard("text/plain", &over_threshold, 300)
        .unwrap();
    assert_eq!(dup_id, id_ext);
    let rows = store.recent_clipboard(5).unwrap();
    assert_eq!(rows[0].id, id_ext);
    assert!(rows[0].pinned);
    assert_eq!(rows[0].updated_at_ms, 300);
    assert_eq!(rows[0].payload, over_threshold);

    // Replacing the same content_hash with inline payload unlinks the old external blob.
    let hash: String = store
        .conn
        .query_row(
            "SELECT content_hash FROM clipboard_entries WHERE id = ?1",
            params![id_ext],
            |r| r.get(0),
        )
        .unwrap();
    store
        .upsert_clipboard("text/plain", &hash, b"compact", 400)
        .unwrap();
    assert!(
        !blob_path.exists(),
        "replaced external blob must be removed after commit"
    );
    assert_eq!(
        store.get_clipboard_payload(id_ext).unwrap().as_deref(),
        Some(&b"compact"[..])
    );

    // Re-externalize as image/* and verify single-row delete unlinks the blob.
    let img = vec![0x42_u8; 64];
    let id_img = store.record_clipboard("image/png", &img, 500).unwrap();
    let img_blob: String = store
        .conn
        .query_row(
            "SELECT blob_file FROM clipboard_entries WHERE id = ?1",
            params![id_img],
            |r| r.get(0),
        )
        .unwrap();
    let img_path = blob_dir.join(img_blob);
    assert!(img_path.is_file());
    assert!(store.delete_clipboard_entry(id_img).unwrap());
    assert!(!store.delete_clipboard_entry(id_img).unwrap());
    assert!(!img_path.exists(), "deleted entry must unlink external blob");

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ring_prune_respects_pinned_overflow_and_unlinks_evicted_blobs() {
    let dir = unique_temp_dir("ring-prune");
    let db_path = dir.join("shell.db");
    let mut store = StateStore::open_wal(&db_path).unwrap();
    let blob_dir = store.clipboard_blob_dir().unwrap().to_path_buf();

    let p1 = store.record_clipboard("text/plain", b"pin-1", 10).unwrap();
    let p2 = store.record_clipboard("text/plain", b"pin-2", 20).unwrap();
    let p3 = store.record_clipboard("text/plain", b"pin-3", 30).unwrap();
    for id in [p1, p2, p3] {
        assert!(store.set_clipboard_pinned(id, true).unwrap());
    }
    store.set_max_clipboard_entries(2);
    // Pinned count exceeds max_entries: explicit prune must never evict pinned rows.
    assert_eq!(store.prune_clipboard_ring(2).unwrap(), 0);
    assert_eq!(store.recent_clipboard_summaries(10).unwrap().len(), 3);

    // Unpin p1 and p2, then insert an external blob: ring auto-prunes oldest unpinned (p1, p2).
    let img_bytes = vec![0x99_u8; EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 8];
    assert!(store.set_clipboard_pinned(p1, false).unwrap());
    assert!(store.set_clipboard_pinned(p2, false).unwrap());
    let id_ext = store
        .record_clipboard("application/octet-stream", &img_bytes, 40)
        .unwrap();
    let after_insert = store.recent_clipboard_summaries(10).unwrap();
    assert_eq!(after_insert.len(), 2);
    assert_eq!(after_insert[0].id, p3);
    assert_eq!(after_insert[1].id, id_ext);
    let ext_blob: String = store
        .conn
        .query_row(
            "SELECT blob_file FROM clipboard_entries WHERE id = ?1",
            params![id_ext],
            |r| r.get(0),
        )
        .unwrap();
    let ext_path = blob_dir.join(ext_blob);
    assert!(ext_path.is_file());

    // Lowering cap via explicit prune evicts the remaining unpinned external blob.
    assert_eq!(store.prune_clipboard_ring(1).unwrap(), 1);
    assert!(!ext_path.exists(), "pruned external blob must be unlinked");
    let remaining = store.recent_clipboard_summaries(10).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, p3);

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_clipboard_escapes_like_meta_hydrates_blobs_and_overfetches_links() {
    let dir = unique_temp_dir("search-like");
    let db_path = dir.join("shell.db");
    let store = StateStore::open_wal(&db_path).unwrap();

    // Large text with literal backslash, percent, and underscore to exercise escaping + hydration.
    let mut special = b"path\\to\\100%_item ".to_vec();
    special.resize(EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 64, b'x');
    let id_special = store
        .record_clipboard("text/plain", &special, 100)
        .unwrap();
    let _id_decoy = store
        .record_clipboard("text/plain", b"pathXtoX100ZZitem", 200)
        .unwrap();

    let hits = store.search_clipboard("path\\to\\100%_", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, id_special);
    assert_eq!(hits[0].payload, special);

    // Blank query delegates cleanly to recent_clipboard.
    assert_eq!(store.search_clipboard("   ", 10).unwrap().len(), 2);

    // Over-fetch allows Links filter to skip malformed http/https previews and still fill `limit`.
    let id_valid = store
        .record_clipboard("text/plain", b"https://archlinux.org/", 210)
        .unwrap();
    for step in 0..3 {
        store
            .record_clipboard(
                "text/plain",
                format!("https://bad.example/{step} invalid").as_bytes(),
                220 + step,
            )
            .unwrap();
    }
    let links = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::Links, 1)
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].id, id_valid);

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upsert_protects_new_entry_when_pinned_at_or_above_max_and_evicts_prior_unpinned() {
    let dir = unique_temp_dir("pinned-saturated");
    let db_path = dir.join("shell.db");
    let mut store = StateStore::open_wal(&db_path).unwrap();
    store.set_max_clipboard_entries(2);

    // Case 1: pinned_count == max_clipboard_entries.
    let p1 = store.record_clipboard("text/plain", b"pin-a", 10).unwrap();
    let p2 = store.record_clipboard("text/plain", b"pin-b", 20).unwrap();
    assert!(store.set_clipboard_pinned(p1, true).unwrap());
    assert!(store.set_clipboard_pinned(p2, true).unwrap());

    let u1 = store
        .record_clipboard("text/plain", b"unpin-1", 30)
        .unwrap();
    assert_eq!(
        store.get_clipboard_payload(u1).unwrap().as_deref(),
        Some(&b"unpin-1"[..])
    );
    let rows = store.recent_clipboard_summaries(10).unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![p2, p1, u1]);

    // Subsequent upsert evicts the prior unpinned row (`u1`) while keeping `u2` and both pins.
    let u2 = store
        .record_clipboard("text/plain", b"unpin-2", 40)
        .unwrap();
    assert!(store.get_clipboard_payload(u1).unwrap().is_none());
    assert_eq!(
        store.get_clipboard_payload(u2).unwrap().as_deref(),
        Some(&b"unpin-2"[..])
    );
    let rows = store.recent_clipboard_summaries(10).unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![p2, p1, u2]);

    // Case 2: pinned_count > max_clipboard_entries.
    assert!(store.set_clipboard_pinned(u2, true).unwrap());
    let u3 = store
        .record_clipboard("text/plain", b"unpin-3", 50)
        .unwrap();
    assert_eq!(
        store.get_clipboard_payload(u3).unwrap().as_deref(),
        Some(&b"unpin-3"[..])
    );
    let rows = store.recent_clipboard_summaries(10).unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![u2, p2, p1, u3]);

    // Next upsert evicts `u3` while protecting `u4` and all 3 pinned rows.
    let u4 = store
        .record_clipboard("text/plain", b"unpin-4", 60)
        .unwrap();
    assert!(store.get_clipboard_payload(u3).unwrap().is_none());
    assert_eq!(
        store.get_clipboard_payload(u4).unwrap().as_deref(),
        Some(&b"unpin-4"[..])
    );
    let rows = store.recent_clipboard_summaries(10).unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![u2, p2, p1, u4]);

    // Explicit `prune_clipboard_ring` passes `None` and therefore evicts `u4` too.
    assert_eq!(store.prune_clipboard_ring(2).unwrap(), 1);
    assert!(store.get_clipboard_payload(u4).unwrap().is_none());
    let rows = store.recent_clipboard_summaries(10).unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![u2, p2, p1]);

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clipboard_bounds_reject_bad_inputs_and_handle_usize_max_limits_without_panic_or_wipe() {
    let store = StateStore::open_in_memory().unwrap();
    let id = store
        .record_clipboard("text/plain", b"https://archlinux.org/", 100)
        .unwrap();

    // `usize::MAX` limit must neither panic in `clamp` nor wrap negative in SQLite `LIMIT`.
    assert_eq!(store.prune_clipboard_ring(usize::MAX).unwrap(), 0);
    assert_eq!(store.recent_clipboard(usize::MAX).unwrap().len(), 1);
    assert_eq!(store.recent_clipboard_summaries(usize::MAX).unwrap().len(), 1);
    assert_eq!(
        store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Links, usize::MAX)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .search_clipboard_summaries_filtered("arch", ClipboardCategory::Text, usize::MAX)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store.get_clipboard_payload(id).unwrap().as_deref(),
        Some(&b"https://archlinux.org/"[..])
    );

    // Invalid MIME type, content hash, or zero limits fail safely.
    assert!(store.upsert_clipboard("text/plain\u{202E}", &"a".repeat(64), b"x", 1).is_err());
    assert!(store.upsert_clipboard("", &"a".repeat(64), b"x", 1).is_err());
    assert!(store.upsert_clipboard("text/plain", "bad\nhash", b"x", 1).is_err());
    assert!(store.recent_clipboard(0).unwrap().is_empty());
    assert!(store.search_clipboard("arch", 0).unwrap().is_empty());
}
