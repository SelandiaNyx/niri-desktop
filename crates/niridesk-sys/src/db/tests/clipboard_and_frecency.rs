//! Unit tests for `niridesk_sys::db` clipboard ring pruning, lazy payload reads,
//! URL/category filtering, SQL wildcard escaping, and app frecency.

use super::super::*;

#[test]
fn sqlite_wal_dedup_ring_prune_and_notifications_work_cleanly() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-sqlite-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shell.db");
    let mut store = StateStore::open_wal(&path).expect("open WAL db");
    let version = store.sqlite_version().expect("sqlite_version");
    assert!(version.starts_with("3."), "unexpected sqlite version {version}");

    let id1 = store
        .record_clipboard("text/plain;charset=utf-8", "NiriDesk".as_bytes(), 100)
        .unwrap();
    // Duplicate payload with newer timestamp must deduplicate by SHA-256!
    let id1_dup = store
        .record_clipboard("text/plain;charset=utf-8", "NiriDesk".as_bytes(), 150)
        .unwrap();
    assert_eq!(id1, id1_dup);

    let mut png_hdr = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png_hdr.extend_from_slice(&13_u32.to_be_bytes());
    png_hdr.extend_from_slice(b"IHDR");
    png_hdr.extend_from_slice(&640_u32.to_be_bytes());
    png_hdr.extend_from_slice(&360_u32.to_be_bytes());
    store.record_clipboard("image/png", &png_hdr, 200).unwrap();

    let recent = store.recent_clipboard(10).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].mime_type, "image/png");
    assert_eq!(recent[0].dimensions(), Some((640, 360)));
    assert_eq!(recent[1].text_preview.as_deref(), Some("NiriDesk"));

    // Pin id1 and test ring pruning at cap=3
    store.set_clipboard_pinned(id1, true).unwrap();
    store.set_max_clipboard_entries(3);
    for step in 0..5 {
        store
            .record_clipboard(
                "text/plain",
                format!("item-{step}").as_bytes(),
                300 + step,
            )
            .unwrap();
    }
    let after_prune = store.recent_clipboard(10).unwrap();
    assert_eq!(after_prune.len(), 3);
    assert!(after_prune[0].pinned);
    assert_eq!(after_prune[0].id, id1);

    // Notifications CRUD
    let nid = store
        .insert_notification(&NewNotification {
            external_id: Some(42),
            app_name: "Antigravity".into(),
            app_icon: "dialog-information".into(),
            summary: "Build Complete".into(),
            body: "0 warnings".into(),
            category: "dev".into(),
            urgency: 1,
            actions: vec![("default".into(), "打开".into())],
            timestamp_ms: 1_700_000_000_000,
            read: false,
        })
        .unwrap();
    assert_eq!(store.unread_notification_count().unwrap(), 1);
    let notifs = store.list_notifications(10, true).unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].actions[0].1, "打开");
    store.mark_notification_read(nid).unwrap();
    assert_eq!(store.unread_notification_count().unwrap(), 0);

    // App frecency
    store.record_app_launch("Alacritty.desktop", 1_000).unwrap();
    store.record_app_launch("Alacritty.desktop", 2_000).unwrap();
    let frec = store.app_frecencies().unwrap();
    assert_eq!(frec["Alacritty.desktop"].launch_count, 2);

    // Concurrent WAL writers on shared file DB must serialize cleanly with BEGIN IMMEDIATE
    let store_b = StateStore::open_wal(&path).expect("open second WAL handle");
    let t1 = std::thread::spawn({
        let p = path.clone();
        move || {
            let s = StateStore::open_wal(&p).unwrap();
            for i in 0..20 {
                s.record_color_swatch((i * 10) as u8, 100, 200, 255, 1000 + i).unwrap();
            }
        }
    });
    for i in 0..20 {
        store_b.record_clipboard("text/plain", format!("concurrent-{i}").as_bytes(), 2000 + i).unwrap();
    }
    t1.join().unwrap();
    drop(store_b);

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clipboard_summaries_avoid_blobs_and_lazy_payload_loads() {
    let store = StateStore::open_in_memory().unwrap();
    let big_blob = vec![0xAB_u8; 4096];
    let id_text = store
        .record_clipboard("text/plain", b"100% ready_check", 100)
        .unwrap();
    let id_blob = store
        .record_clipboard("application/octet-stream", &big_blob, 200)
        .unwrap();

    let summaries = store.recent_clipboard_summaries(10).unwrap();
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].id, id_blob);
    assert_eq!(summaries[0].payload_len, 4096);
    assert_eq!(summaries[1].id, id_text);
    assert_eq!(summaries[1].payload_len, b"100% ready_check".len());

    // Search escapes `%` and `_` literally rather than matching wildcards
    let pct = store.search_clipboard_summaries("100%", 10).unwrap();
    assert_eq!(pct.len(), 1);
    assert_eq!(pct[0].id, id_text);

    let wildcard_miss = store.search_clipboard_summaries("100__", 10).unwrap();
    assert!(wildcard_miss.is_empty());

    // Blank search delegates to recent summaries
    assert_eq!(store.search_clipboard_summaries("   ", 10).unwrap().len(), 2);

    // Lazy payload lookup returns exact bytes and `None` when absent
    assert_eq!(store.get_clipboard_payload(id_blob).unwrap(), Some(big_blob));
    assert_eq!(store.get_clipboard_payload(999_999).unwrap(), None);

    // Hot queries use covering indexes with zero TEMP B-TREE ORDER BY sorts
    for sql in [
        "EXPLAIN QUERY PLAN SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms FROM clipboard_entries ORDER BY pinned DESC, updated_at_ms DESC, id DESC LIMIT 10",
        "EXPLAIN QUERY PLAN SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read FROM notifications ORDER BY timestamp_ms DESC, id DESC LIMIT 10",
        "EXPLAIN QUERY PLAN SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read FROM notifications WHERE is_read = 0 ORDER BY timestamp_ms DESC, id DESC LIMIT 10",
        "EXPLAIN QUERY PLAN SELECT id, conversation_id, role, content, created_at_ms FROM ai_messages WHERE conversation_id = 'c1' ORDER BY id ASC",
    ] {
        let mut stmt = store.conn.prepare(sql).unwrap();
        let details: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let joined = details.join(" | ");
        assert!(
            joined.contains("USING INDEX") || joined.contains("USING COVERING INDEX"),
            "expected index scan for `{sql}`, got: {joined}"
        );
        assert!(
            !joined.contains("TEMP B-TREE"),
            "unexpected TEMP B-TREE sort for `{sql}`: {joined}"
        );
    }
    store.checkpoint_wal_passive().unwrap();
}

#[test]
fn clipboard_category_filters_and_pin_sorting_survive_clear_unpinned() {
    let store = StateStore::open_in_memory().unwrap();
    let id_text = store
        .record_clipboard("text/plain;charset=utf-8", b"hello world", 100)
        .unwrap();
    let id_html = store
        .record_clipboard("text/html", b"<p>Rich text</p>", 150)
        .unwrap();
    let id_link = store
        .record_clipboard("text/plain", b"https://archlinux.org/packages/", 200)
        .unwrap();
    let id_bad_link = store
        .record_clipboard("text/plain", b"javascript:alert(1)", 220)
        .unwrap();
    let id_img = store
        .record_clipboard("image/png", b"\x89PNG\r\n\x1a\nfake", 250)
        .unwrap();
    let id_bin = store
        .record_clipboard("application/octet-stream", &[0xff, 0x00, 0xfe], 280)
        .unwrap();

    // Pin the oldest text entry and verify it floats cleanly to the top everywhere
    assert!(store.set_clipboard_pinned(id_text, true).unwrap());
    let all = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::All, 20)
        .unwrap();
    assert_eq!(all.len(), 6);
    assert_eq!(all[0].id, id_text);
    assert!(all[0].pinned);

    let pinned = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::Pinned, 20)
        .unwrap();
    assert_eq!(pinned.len(), 1);
    assert_eq!(pinned[0].id, id_text);

    let links = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::Links, 20)
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].id, id_link);

    let images = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::Images, 20)
        .unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].id, id_img);

    let texts = store
        .search_clipboard_summaries_filtered("", ClipboardCategory::Text, 20)
        .unwrap();
    let text_ids: Vec<i64> = texts.iter().map(|r| r.id).collect();
    assert_eq!(text_ids, vec![id_text, id_bad_link, id_html]);
    assert!(!text_ids.contains(&id_link));
    assert!(!text_ids.contains(&id_img));
    assert!(!text_ids.contains(&id_bin));

    // Combined query + category predicate
    let q_link = store
        .search_clipboard_summaries_filtered("archlinux", ClipboardCategory::Links, 20)
        .unwrap();
    assert_eq!(q_link.len(), 1);
    assert_eq!(q_link[0].id, id_link);
    assert!(
        store
            .search_clipboard_summaries_filtered("archlinux", ClipboardCategory::Images, 20)
            .unwrap()
            .is_empty()
    );

    // Clear unpinned preserves pinned items while full wipe removes everything
    assert_eq!(store.clear_unpinned_clipboard().unwrap(), 5);
    let after_clear_unpinned = store.recent_clipboard_summaries(20).unwrap();
    assert_eq!(after_clear_unpinned.len(), 1);
    assert_eq!(after_clear_unpinned[0].id, id_text);

    assert_eq!(store.wipe_all_clipboard().unwrap(), 1);
    assert!(store.recent_clipboard_summaries(20).unwrap().is_empty());
}

#[test]
fn safe_http_url_classifier_allows_only_strict_http_and_https() {
    assert_eq!(
        extract_safe_http_url("  https://wiki.archlinux.org/title/Niri  "),
        Some("https://wiki.archlinux.org/title/Niri".to_string())
    );
    assert_eq!(
        extract_safe_http_url("http://127.0.0.1:8080/status?ok=1#top"),
        Some("http://127.0.0.1:8080/status?ok=1#top".to_string())
    );
    assert!(is_safe_http_url("HTTPS://example.com"));
    assert!(is_safe_http_url("http://[::1]:3000/"));

    for bad in [
        "",
        "   ",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "ftp://example.com/file",
        "mailto:test@example.com",
        "https://",
        "https:///missing-host",
        "https://\\evil.com",
        "https://example.com\nhttps://evil.com",
        "https://example.com path",
        "https://example.com\0",
        "not a url",
        "example.com",
        "你好世界",
        "日本語テスト",
        "🚀🔥✨",
    ] {
        assert_eq!(extract_safe_http_url(bad), None, "expected reject for {bad:?}");
    }
}

#[test]
fn clipboard_category_metadata_predicates_classify_binary_empty_and_mixed_mime_entries() {
    let mk = |mime: &str, preview: Option<&str>, pinned: bool| ClipboardSummary {
        id: 1,
        mime_type: mime.to_string(),
        content_hash: "a".repeat(64),
        payload_len: 16,
        text_preview: preview.map(str::to_string),
        width: None,
        height: None,
        pinned,
        updated_at_ms: 1,
    };
    let webp = mk("image/webp", None, true);
    assert!(webp.is_image());
    assert!(!webp.is_link());
    assert!(webp.matches_category(ClipboardCategory::All));
    assert!(webp.matches_category(ClipboardCategory::Pinned));
    assert!(webp.matches_category(ClipboardCategory::Images));
    assert!(!webp.matches_category(ClipboardCategory::Text));
    assert!(!webp.matches_category(ClipboardCategory::Links));

    let url_pinned = mk("text/plain;charset=utf-8", Some("https://example.org"), true);
    assert!(url_pinned.is_link());
    assert!(url_pinned.matches_category(ClipboardCategory::Links));
    assert!(url_pinned.matches_category(ClipboardCategory::Pinned));
    assert!(!url_pinned.matches_category(ClipboardCategory::Text));

    let bin = mk("application/octet-stream", None, false);
    assert!(bin.matches_category(ClipboardCategory::All));
    assert!(!bin.matches_category(ClipboardCategory::Text));
    assert!(!bin.matches_category(ClipboardCategory::Links));
    assert!(!bin.matches_category(ClipboardCategory::Images));
    assert!(!bin.matches_category(ClipboardCategory::Pinned));
}

#[test]
fn search_clipboard_summaries_filtered_escapes_sql_wildcards() {
    let store = StateStore::open_in_memory().unwrap();
    let id_pct = store
        .record_clipboard("text/plain", b"discount 50% off", 100)
        .unwrap();
    let _id_other = store
        .record_clipboard("text/plain", b"discount 500 off", 200)
        .unwrap();
    let hits = store
        .search_clipboard_summaries_filtered("50%", ClipboardCategory::Text, 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, id_pct);
    assert!(
        store
            .search_clipboard_summaries_filtered("50%", ClipboardCategory::Links, 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_clipboard_summaries_filtered("50%", ClipboardCategory::Text, 0)
            .unwrap()
            .is_empty()
    );
}
