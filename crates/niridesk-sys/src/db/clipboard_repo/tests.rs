//! Unit tests for `clipboard_repo` covering external BLOB threshold/permissions (`0o600`),
//! duplicate upsert cleanup and pin preservation, ring-buffer bounds, and escaped `LIKE` queries.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::params;

use super::{ClipboardCategory, ClipboardRow, ClipboardSummary};
use crate::db::{
    EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, MAX_TEXT_PREVIEW_CHARS, StateStore,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-clip-repo-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn external_blob_threshold_enforces_0600_mode_and_cleans_replaced_or_deleted_blobs() {
    let tmp = TempDir::new("ext-blob");
    let db_path = tmp.path.join("shell.db");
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
}

#[test]
fn ring_prune_respects_pinned_overflow_and_unlinks_evicted_blobs() {
    let tmp = TempDir::new("ring-prune");
    let db_path = tmp.path.join("shell.db");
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
}

#[test]
fn search_clipboard_escapes_like_meta_hydrates_blobs_and_overfetches_links() {
    let tmp = TempDir::new("search-like");
    let db_path = tmp.path.join("shell.db");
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
}

#[test]
fn upsert_protects_new_entry_when_pinned_at_or_above_max_and_evicts_prior_unpinned() {
    let tmp = TempDir::new("pinned-saturated");
    let db_path = tmp.path.join("shell.db");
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

#[test]
fn mime_and_hash_reject_all_17_bidi_all_65_controls_and_length_bounds() {
    let store = StateStore::open_in_memory().unwrap();
    let valid_hash = "a".repeat(64);
    assert!(store.upsert_clipboard(&"m".repeat(128), &valid_hash, b"ok", 1).is_ok());
    assert!(store.upsert_clipboard(&"m".repeat(129), &"b".repeat(64), b"x", 2).is_err());
    assert!(store.upsert_clipboard("text/plain", &"c".repeat(128), b"ok2", 3).is_ok());
    assert!(store.upsert_clipboard("text/plain", &"d".repeat(129), b"x", 4).is_err());
    assert!(store.upsert_clipboard("text/plain", "", b"x", 5).is_err());
    assert!(store.upsert_clipboard("", &valid_hash, b"x", 6).is_err());

    for ch in ALL_17_BIDI {
        let bad_mime = format!("text/plain{ch}");
        let bad_hash = format!("{valid_hash}{ch}");
        assert!(store.upsert_clipboard(&bad_mime, &"e".repeat(64), b"x", 7).is_err(), "mime bidi {ch:?}");
        assert!(store.upsert_clipboard("text/plain", &bad_hash, b"x", 8).is_err(), "hash bidi {ch:?}");
    }
    let mut ctrl_count = 0usize;
    for ch in c0_c1_controls() {
        ctrl_count += 1;
        let bad_mime = format!("text/plain{ch}");
        let bad_hash = format!("{valid_hash}{ch}");
        assert!(store.upsert_clipboard(&bad_mime, &"f".repeat(64), b"x", 9).is_err(), "mime ctrl {ch:?}");
        assert!(store.upsert_clipboard("text/plain", &bad_hash, b"x", 10).is_err(), "hash ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);
}

#[test]
fn clear_unpinned_and_wipe_all_manage_external_blobs_and_preserve_or_purge_pinned() {
    let tmp = TempDir::new("clear-wipe");
    let store = StateStore::open_wal(tmp.path.join("shell.db")).unwrap();
    let blob_dir = store.clipboard_blob_dir().unwrap().to_path_buf();

    let big_pin = vec![b'P'; EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 10];
    let big_unpin = vec![b'U'; EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES + 10];
    let id_pin = store.record_clipboard("text/plain", &big_pin, 10).unwrap();
    let id_unpin = store.record_clipboard("text/plain", &big_unpin, 20).unwrap();
    let id_img_unpin = store.record_clipboard("image/png", &[0x11; 32], 30).unwrap();
    assert!(store.set_clipboard_pinned(id_pin, true).unwrap());

    let blob_for = |id: i64| -> PathBuf {
        let name: String = store
            .conn
            .query_row(
                "SELECT blob_file FROM clipboard_entries WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        blob_dir.join(name)
    };
    let pin_blob = blob_for(id_pin);
    let unpin_blob = blob_for(id_unpin);
    let img_blob = blob_for(id_img_unpin);
    assert!(pin_blob.is_file() && unpin_blob.is_file() && img_blob.is_file());

    assert_eq!(store.clear_unpinned_clipboard().unwrap(), 2);
    assert!(pin_blob.is_file());
    assert!(!unpin_blob.exists() && !img_blob.exists());
    assert_eq!(store.recent_clipboard_summaries(10).unwrap().len(), 1);
    assert_eq!(store.clear_unpinned_clipboard().unwrap(), 0);

    assert_eq!(store.wipe_all_clipboard().unwrap(), 1);
    assert!(!pin_blob.exists());
    assert!(store.recent_clipboard_summaries(10).unwrap().is_empty());
    assert_eq!(store.wipe_all_clipboard().unwrap(), 0);
}

#[test]
fn category_matching_dto_dimensions_and_filtered_search_cover_all_variants() {
    let store = StateStore::open_in_memory().unwrap();
    let id_text = store.record_clipboard("text/plain", b"hello 100%_world", 10).unwrap();
    let id_json = store.record_clipboard("application/json", b"{\"k\":1}", 20).unwrap();
    let id_bin = store.record_clipboard("application/octet-stream", &[0xff, 0xfe, 0xfd], 30).unwrap();
    let id_link = store.record_clipboard("text/plain", b"https://example.org/a", 40).unwrap();
    let id_js = store.record_clipboard("text/plain", b"javascript:alert(1)", 50).unwrap();
    let id_img = store.record_clipboard("image/png", &[0x89, b'P', b'N', b'G'], 60).unwrap();
    assert!(store.set_clipboard_pinned(id_json, true).unwrap());

    assert_eq!(store.search_clipboard_summaries_filtered("", ClipboardCategory::All, 0).unwrap().len(), 0);
    assert_eq!(store.search_clipboard_summaries("100%_", 0).unwrap().len(), 0);
    assert_eq!(store.recent_clipboard_summaries(0).unwrap().len(), 0);

    let pinned = store.search_clipboard_summaries_filtered("", ClipboardCategory::Pinned, 10).unwrap();
    assert_eq!(pinned.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json]);
    assert_eq!(store.search_clipboard_summaries_filtered("json", ClipboardCategory::Pinned, 10).unwrap().len(), 1);
    assert_eq!(store.search_clipboard_summaries_filtered("plain", ClipboardCategory::Pinned, 10).unwrap().len(), 0);

    let imgs = store.search_clipboard_summaries_filtered("", ClipboardCategory::Images, 10).unwrap();
    assert_eq!(imgs.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_img]);
    assert_eq!(store.search_clipboard_summaries_filtered("image/", ClipboardCategory::Images, 10).unwrap().len(), 1);

    let links = store.search_clipboard_summaries_filtered("example", ClipboardCategory::Links, 10).unwrap();
    assert_eq!(links.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_link]);
    assert!(store.search_clipboard_summaries_filtered("javascript", ClipboardCategory::Links, 10).unwrap().is_empty());

    let texts = store.search_clipboard_summaries_filtered("", ClipboardCategory::Text, 10).unwrap();
    let text_ids: Vec<i64> = texts.iter().map(|r| r.id).collect();
    assert_eq!(text_ids, vec![id_json, id_js, id_text]);
    assert!(!text_ids.contains(&id_bin) && !text_ids.contains(&id_link) && !text_ids.contains(&id_img));

    // Match binary entry via mime_type when `text_preview` is `None`.
    let bin_hits = store.search_clipboard_summaries("octet-stream", 10).unwrap();
    assert_eq!(bin_hits.len(), 1);
    assert_eq!(bin_hits[0].id, id_bin);
    assert!(bin_hits[0].text_preview.is_none());

    // DTO helpers (`dimensions`, `is_image`, `is_link`, `matches_category`).
    let row = ClipboardRow {
        id: 1, mime_type: "image/png".into(), content_hash: "0".into(), payload: vec![],
        text_preview: None, width: Some(640), height: Some(480), pinned: false, updated_at_ms: 0,
    };
    assert_eq!(row.dimensions(), Some((640, 480)));
    let half = ClipboardSummary {
        id: 2, mime_type: "image/png".into(), content_hash: "1".into(), payload_len: 4,
        text_preview: None, width: Some(640), height: None, pinned: true, updated_at_ms: 0,
    };
    assert_eq!(half.dimensions(), None);
    assert!(half.is_image() && !half.is_link());
    assert!(half.matches_category(ClipboardCategory::Images));
    assert!(half.matches_category(ClipboardCategory::Pinned));
    assert_eq!(ClipboardCategory::ALL.len(), 5);
}

#[test]
fn unicode_whitespace_query_poisoned_urls_and_tie_break_pruning_behave_safely() {
    let store = StateStore::open_in_memory().unwrap();
    let id1 = store.record_clipboard("text/plain", b"first", 100).unwrap();
    let id2 = store.record_clipboard("text/plain", b"second", 100).unwrap();
    let id3 = store.record_clipboard("text/plain", b"third", 100).unwrap();

    // All 18 non-control Unicode whitespace chars count as blank query -> delegates to recent.
    let ws_only: String = ALL_18_UNICODE_WS.iter().copied().collect();
    assert_eq!(ws_only.chars().count(), 18);
    assert!(ws_only.chars().all(|c| c.is_whitespace() && !c.is_control()));
    assert_eq!(store.search_clipboard(&ws_only, 10).unwrap().len(), 3);
    assert_eq!(store.search_clipboard_summaries(&ws_only, 10).unwrap().len(), 3);

    // Same timestamp evicts lowest `id` first (`ORDER BY updated_at_ms ASC, id ASC`).
    assert_eq!(store.prune_clipboard_ring(1).unwrap(), 2);
    assert!(store.get_clipboard_payload(id1).unwrap().is_none());
    assert!(store.get_clipboard_payload(id2).unwrap().is_none());
    assert!(store.get_clipboard_payload(id3).unwrap().is_some());
    assert_eq!(store.prune_clipboard_ring(0).unwrap(), 1);
    assert!(!store.set_clipboard_pinned(999_999, true).unwrap());
    assert!(!store.delete_clipboard_entry(999_999).unwrap());
    assert!(store.get_clipboard_payload(999_999).unwrap().is_none());

    // Bidi-poisoned http(s) URLs must never classify as `Links`, and long queries (>512) do not panic.
    for ch in ALL_17_BIDI {
        let poisoned = format!("https://example.org/{ch}path");
        store.record_clipboard("text/plain", poisoned.as_bytes(), 200).unwrap();
    }
    assert!(
        store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Links, 50)
            .unwrap()
            .is_empty()
    );
    // NOTE: In `query.rs`, `mime_type LIKE 'image/%'` is ASCII case-insensitive in SQLite, while
    // `ClipboardSummary::is_image()` is case-sensitive (`starts_with("image/")`). The Rust filter
    // post-check drops `"IMAGE/PNG"` cleanly, so no false positive leaks through.
    store.record_clipboard("IMAGE/PNG", b"raw", 300).unwrap();
    assert!(
        store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Images, 10)
            .unwrap()
            .is_empty()
    );

    // Overlong query (> MAX_TEXT_PREVIEW_CHARS) is truncated cleanly without panic.
    let huge_query = "x".repeat(MAX_TEXT_PREVIEW_CHARS + 200);
    assert!(store.search_clipboard(&huge_query, 10).unwrap().is_empty());

    // NOTE: `hash_and_media::extract_text_preview` strips the 17 Bidi/invisible chars from non-HTTP
    // previews, but intentionally keeps raw C0/C1 control chars on non-HTTP text while replacing
    // them with U+FFFD on HTTP-like URLs. Verify Bidi stripping + control rejection on URLs.
    let id_ctrl_url = store
        .record_clipboard("text/plain", b"https://evil.example/\x07x", 310)
        .unwrap();
    let ctrl_row = store
        .recent_clipboard_summaries(1)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id_ctrl_url)
        .unwrap();
    assert!(!ctrl_row.is_link());
}
