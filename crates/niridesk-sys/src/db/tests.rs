//! Unit tests for `niridesk_sys::db` (WAL schema, external blob GC, notifications, AI, reminders).

use super::*;
use super::clipboard_repo::*;
use super::hash_and_media::*;
use super::notifications_repo::*;
use rusqlite::params;
use std::path::PathBuf;


    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn sniffs_png_webp_jpeg_dimensions_and_survives_corrupt_headers() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&3840_u32.to_be_bytes());
        png.extend_from_slice(&2160_u32.to_be_bytes());
        assert_eq!(sniff_image_dimensions("image/png", &png), Some((3840, 2160)));

        // Truncated/corrupt headers must never panic
        assert_eq!(sniff_image_dimensions("image/png", &png[..10]), None);
        assert_eq!(sniff_image_dimensions("image/jpeg", &[0xff, 0xd8, 0xff]), None);

        // Minimal JPEG with SOF0 (1920x1080)
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x04,
            0x38, 0x07, 0x80, 0x01, 0x01, 0x11, 0x00,
        ];
        assert_eq!(sniff_image_dimensions("image/jpeg", &jpeg), Some((1920, 1080)));
    }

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
    fn db_notification_pruning_and_wal_pragmas_stay_bounded() {
        let store = StateStore::open_in_memory().unwrap();
        let cache_size: i64 = store
            .conn
            .query_row("PRAGMA cache_size;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cache_size, -1024);
        let wal_auto: i64 = store
            .conn
            .query_row("PRAGMA wal_autocheckpoint;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(wal_auto, 1000);

        for i in 0..520_i64 {
            store
                .insert_notification(&NewNotification {
                    external_id: Some(i as u32),
                    app_name: "notify-send".into(),
                    app_icon: String::new(),
                    summary: format!("s-{i}"),
                    body: "b".into(),
                    category: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    timestamp_ms: 1000 + i,
                    read: false,
                })
                .unwrap();
        }
        let total: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, MAX_NOTIFICATION_ENTRIES as i64);
        let latest = store.list_notifications(1, false).unwrap();
        assert_eq!(latest[0].summary, "s-519");
    }

    #[test]
    fn wal_clipboard_blob_migration_creates_backup_preserves_not_null_and_cleans_blobs() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-blob-mig-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("shell.db");

        // 1. Seed a legacy pre-Phase-0 SQLite database with inline large image & text blobs.
        let mut legacy_img = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        legacy_img.extend_from_slice(&13_u32.to_be_bytes());
        legacy_img.extend_from_slice(b"IHDR");
        legacy_img.extend_from_slice(&1920_u32.to_be_bytes());
        legacy_img.extend_from_slice(&1080_u32.to_be_bytes());
        legacy_img.resize(128 * 1024, 0x5A);
        let legacy_hash = sha256_hex(&legacy_img);
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE clipboard_entries (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     mime_type TEXT NOT NULL,
                     content_hash TEXT NOT NULL UNIQUE,
                     payload BLOB NOT NULL,
                     text_preview TEXT,
                     width INTEGER,
                     height INTEGER,
                     pinned INTEGER NOT NULL DEFAULT 0,
                     updated_at_ms INTEGER NOT NULL
                 );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clipboard_entries
                     (mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms)
                 VALUES ('image/png', ?1, ?2, NULL, 1920, 1080, 0, 1000)",
                params![&legacy_hash, &legacy_img],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clipboard_entries
                     (mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms)
                 VALUES ('text/plain', ?1, ?2, 'hello', NULL, NULL, 1, 900)",
                params![sha256_hex(b"hello"), &b"hello"[..]],
            )
            .unwrap();
        }
        let legacy_size = std::fs::metadata(&db_path).unwrap().len();

        // 2. Opening with StateStore::open_wal must back up, externalize, preserve NOT NULL, and VACUUM.
        let store = StateStore::open_wal(&db_path).expect("open & migrate WAL db");
        let bak_path = PathBuf::from(format!("{}.pre-phase0.bak", db_path.display()));
        assert!(bak_path.is_file(), "pre-phase0 backup must be created");
        let blob_dir = store.clipboard_blob_dir().unwrap().to_path_buf();
        let expected_blob = blob_dir.join(format!("{legacy_hash}.blob"));
        assert!(expected_blob.is_file(), "migrated image blob must exist on disk");

        // Verify inline payload column is empty BLOB (NOT NULL) and file shrank markedly.
        let (inline_len, stored_len, is_null): (i64, i64, i64) = store
            .conn
            .query_row(
                "SELECT LENGTH(payload), payload_len, payload IS NULL FROM clipboard_entries WHERE content_hash = ?1",
                params![&legacy_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(is_null, 0, "payload column must remain NOT NULL");
        assert_eq!(inline_len, 0, "externalized row must clear inline payload bytes");
        assert_eq!(stored_len, legacy_img.len() as i64);

        let migrated_size = std::fs::metadata(&db_path).unwrap().len();
        assert!(
            migrated_size < legacy_size,
            "VACUUM must shrink migrated db ({migrated_size} < {legacy_size})"
        );

        // API compatibility: summary payload_len and lazy payload read return original bytes.
        let summaries = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(summaries.len(), 2);
        let img_summary = summaries
            .iter()
            .find(|s| s.content_hash == legacy_hash)
            .unwrap();
        assert_eq!(img_summary.payload_len, legacy_img.len());
        assert_eq!(
            store.get_clipboard_payload(img_summary.id).unwrap().as_deref(),
            Some(legacy_img.as_slice())
        );

        // 3. Clearing unpinned must unlink the unpinned image blob while keeping pinned text.
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 1);
        assert!(
            !expected_blob.exists(),
            "cleared unpinned clipboard entry must unlink its external blob file"
        );

        // 4. Plant an orphan blob file and verify reopening triggers orphan GC cleanly.
        let orphan_hash = sha256_hex(b"orphan-blob");
        let orphan_path = blob_dir.join(format!("{orphan_hash}.blob"));
        std::fs::write(&orphan_path, b"stale").unwrap();
        assert!(orphan_path.is_file());
        drop(store);

        let _reopened = StateStore::open_wal(&db_path).unwrap();
        assert!(!orphan_path.exists(), "orphan blob must be GC'd on reopen");
        drop(_reopened);

        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn calendar_reminders_crud_month_counts_and_due_claiming() {
        let store = StateStore::open_in_memory().unwrap();
        let id1 = store
            .add_calendar_reminder("2026-12-20", Some("08:30"), "妈妈农历生日", 1_000)
            .unwrap();
        let id2 = store
            .add_calendar_reminder("2026-12-20", Some("19:00"), "晚间健身", 2_000)
            .unwrap();
        let id3 = store
            .add_calendar_reminder("2026-12-20", None, "买鲜花", 3_000)
            .unwrap();
        assert!(store.add_calendar_reminder("2026-12-20", None, "   ", 4_000).is_err());

        let day_list = store.list_calendar_reminders_for_date("2026-12-20").unwrap();
        assert_eq!(day_list.len(), 3);
        assert_eq!(day_list[0].id, id1);
        assert_eq!(day_list[1].id, id2);
        assert_eq!(day_list[2].id, id3);

        let counts = store.list_calendar_reminder_counts_for_month(2026, 12).unwrap();
        assert_eq!(counts.get(&20), Some(&(3, 3)));

        // At 08:45 only 08:30 timed reminder is due (all-day starts at 09:00).
        let due1 = store.claim_due_calendar_reminders("2026-12-20", "08:45").unwrap();
        assert_eq!(due1.len(), 1);
        assert_eq!(due1[0].id, id1);
        // Second call at same minute must NOT re-fire.
        assert!(store.claim_due_calendar_reminders("2026-12-20", "08:45").unwrap().is_empty());

        // At 09:05 the all-day reminder fires; 19:00 still waits.
        let due2 = store.claim_due_calendar_reminders("2026-12-20", "09:05").unwrap();
        assert_eq!(due2.len(), 1);
        assert_eq!(due2[0].id, id3);

        // Toggle done updates month pending count.
        assert_eq!(store.toggle_calendar_reminder_done(id2).unwrap(), Some(true));
        let counts2 = store.list_calendar_reminder_counts_for_month(2026, 12).unwrap();
        assert_eq!(counts2.get(&20), Some(&(2, 3)));

        // Delete works cleanly.
        assert!(store.delete_calendar_reminder(id1).unwrap());
        assert_eq!(store.list_calendar_reminders_for_date("2026-12-20").unwrap().len(), 2);
    }

    #[test]
    fn read_external_blob_rejects_symlink_targets() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-db-blob-sym-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("shell.db");
        let store = StateStore::open_wal(&db_path).expect("open WAL db");
        let blob_dir = store.blob_dir.clone().expect("file-backed blob dir");
        std::fs::create_dir_all(&blob_dir).unwrap();

        let real = dir.join("secret.bin");
        std::fs::write(&real, b"outside-secret").unwrap();
        // Invalid extension is ignored before touching the filesystem.
        let bad_ext = format!("{}.bin", "a".repeat(64));
        std::os::unix::fs::symlink(&real, blob_dir.join(&bad_ext)).unwrap();
        assert!(store.read_external_blob(&bad_ext).unwrap().is_none());

        // Valid `.blob` symlink must fail closed with PermissionDenied (O_NOFOLLOW).
        let blob_name = format!("{}.blob", "b".repeat(64));
        std::os::unix::fs::symlink(&real, blob_dir.join(&blob_name)).unwrap();
        let err = store
            .read_external_blob(&blob_name)
            .expect_err("symlinked .blob must fail closed");
        assert!(matches!(
            err,
            StoreError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_enforces_private_modes_rejects_symlinks_and_tightens_widened_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "niridesk-wal-sec-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let db_path = dir.join("shell.db");

        // Opening tightens parent dir to 0o700 and DB/WAL/SHM to 0o600.
        let store = StateStore::open_wal(&db_path).expect("open WAL db");
        store.set_meta("k", "v").unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        for candidate in [
            db_path.clone(),
            wal_security::append_path_suffix(&db_path, "-wal"),
            wal_security::append_path_suffix(&db_path, "-shm"),
        ] {
            if candidate.exists() {
                assert_eq!(
                    std::fs::metadata(&candidate).unwrap().permissions().mode() & 0o777,
                    0o600,
                    "expected 0o600 on {}",
                    candidate.display()
                );
            }
        }
        let trusted: i64 = store
            .conn
            .query_row("PRAGMA trusted_schema;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(trusted, 0);
        let secure_del: i64 = store
            .conn
            .query_row("PRAGMA secure_delete;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secure_del, 1);
        drop(store);

        // Widened existing DB/WAL files must be re-tightened to 0o600 on reopen.
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let reopened = StateStore::open_wal(&db_path).unwrap();
        assert_eq!(std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777, 0o600);
        drop(reopened);

        // Symlinked DB target and symlinked WAL sidecar must both be refused.
        let real = dir.join("real.db");
        std::fs::write(&real, b"").unwrap();
        let sym_db = dir.join("sym.db");
        std::os::unix::fs::symlink(&real, &sym_db).unwrap();
        assert!(StateStore::open_wal(&sym_db).is_err());

        let wal_sym_db = dir.join("walsym.db");
        let wal_sym = wal_security::append_path_suffix(&wal_sym_db, "-wal");
        std::os::unix::fs::symlink(&real, &wal_sym).unwrap();
        assert!(StateStore::open_wal(&wal_sym_db).is_err());

        // Symlinked parent directory must be refused.
        let sym_dir = std::env::temp_dir().join(format!("niridesk-wal-symdir-{}", std::process::id()));
        let _ = std::fs::remove_file(&sym_dir);
        std::os::unix::fs::symlink(&dir, &sym_dir).unwrap();
        assert!(StateStore::open_wal(sym_dir.join("shell.db")).is_err());
        let _ = std::fs::remove_file(&sym_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repos_enforce_bidi_sanitization_strict_dates_roles_and_overflow_safe_bounds() {
        let store = StateStore::open_in_memory().unwrap();

        // URL validator and text preview reject canonical 17-char Bidi without mutating payload.
        for bad_url in [
            "https://example.com/\u{202E}txt.exe",
            "https://bank.com\u{200B}.evil.com",
            "https://example.com\u{2066}",
            "\u{FEFF}https://example.com",
            "https://example.com/\u{FFFD}",
        ] {
            assert_eq!(extract_safe_http_url(bad_url), None, "must reject {bad_url:?}");
        }
        let poisoned = "https://example.com/\u{202E}spoof";
        let cid = store
            .record_clipboard("text/plain", poisoned.as_bytes(), 10)
            .unwrap();
        assert_eq!(
            store.get_clipboard_payload(cid).unwrap().as_deref(),
            Some(poisoned.as_bytes()),
            "raw clipboard payload must remain untouched"
        );
        let summary = store.recent_clipboard_summaries(1).unwrap();
        assert!(!summary[0].is_link(), "poisoned URL must not become Links");
        assert!(
            !summary[0]
                .text_preview
                .as_deref()
                .unwrap_or("")
                .contains('\u{202E}')
        );

        // Notifications: overflow-safe prune/list and Bidi stripping + bounds.
        store
            .insert_notification(&NewNotification {
                external_id: Some(1),
                app_name: "App\u{202E}\u{0007}Name".into(),
                app_icon: "icon\u{2066}".into(),
                summary: "Sum\u{200B}mary".into(),
                body: "line1\nline2\u{202E}\x07".into(),
                category: "cat\u{061C}".into(),
                urgency: 1,
                actions: vec![("k\u{202E}".into(), "Label\u{FEFF}".into())],
                timestamp_ms: 100,
                read: false,
            })
            .unwrap();
        assert_eq!(store.prune_notifications(usize::MAX).unwrap(), 0);
        let listed = store.list_notifications(usize::MAX, false).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].app_name, "AppName");
        assert_eq!(listed[0].body, "line1\nline2");
        assert_eq!(listed[0].actions[0], ("k".into(), "Label".into()));

        // Reminders: strict YYYY-MM-DD, leap year check, reject "+5:+0", strip Bidi.
        assert!(store.add_calendar_reminder("2026-02-29", None, "bad leap", 1).is_err());
        assert!(store.add_calendar_reminder("2024-02-29", Some("+5:+0"), "leap\u{202E}day", 1).is_ok());
        let leap = store.list_calendar_reminders_for_date("2024-02-29").unwrap();
        assert_eq!(leap[0].title, "leapday");
        assert_eq!(leap[0].time_hhmm, None);
        assert!(store.claim_due_calendar_reminders("2024-02-29", "+9:+0").is_err());
        assert!(store.list_calendar_reminder_counts_for_month(2024, 99).unwrap().is_empty());

        // AI chat & meta validation + overflow-safe limit.
        assert!(store.set_meta("bad\u{202E}key", "v").is_err());
        assert!(store.set_meta("ok", &"x".repeat(65 * 1024)).is_err());
        store
            .upsert_ai_conversation(&AiConversationRow {
                id: "conv-1".into(),
                profile_id: "p\u{202E}".into(),
                title: "Title\u{2066}".into(),
                model: "m\u{FEFF}".into(),
                system_prompt: "s\n1\u{200B}".into(),
                created_at_ms: 1,
                updated_at_ms: 1,
            })
            .unwrap();
        assert!(store.append_ai_message("conv-1", "root", "hi", 2).is_err());
        assert!(store.append_ai_message("conv-1", "user", &"a".repeat(512 * 1024 + 1), 2).is_err());
        assert_eq!(store.list_ai_conversations(None, usize::MAX).unwrap().len(), 1);
    }
