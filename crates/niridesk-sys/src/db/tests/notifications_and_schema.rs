//! Unit tests for `niridesk_sys::db` hashing, image header sniffing, notification pruning,
//! WAL blob migration/security, calendar reminders, and repository Bidi/bounds hardening.

use rusqlite::params;

use super::super::*;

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

    // Compare identical schemas, before and after moving the payload. New
    // independent tables also consume pages in a fresh legacy upgrade. A
    // comparison against the original two-row, one-table file misses this.
    let before = std::fs::metadata(&bak_path).unwrap().len();
    let migrated_size = std::fs::metadata(&db_path).unwrap().len();
    assert!(before >= legacy_size);
    assert!(
        migrated_size + ((legacy_img.len() / 2) as u64) < before,
        "VACUUM must recover at least half the externalized image ({migrated_size} vs {before})"
    );
    let snapshot = Connection::open_with_flags(
        &bak_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW
    ).unwrap();
    let recovered: Vec<u8> = snapshot.query_row(
        "SELECT payload FROM clipboard_entries WHERE content_hash=?1 AND blob_file IS NULL",
        params![&legacy_hash], |r| r.get(0)
    ).unwrap();
    assert_eq!(recovered,legacy_img);
    drop(snapshot);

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

#[test]
fn failed_replacement_rolls_back_the_deletion_and_preserves_read_state() {
    let store = StateStore::open_in_memory().unwrap();
    let mut entry = NewNotification {
        external_id: Some(7), app_name: "fixture".into(), app_icon: String::new(),
        summary: "before".into(), body: "original".into(), category: String::new(),
        urgency: 1, actions: vec![], timestamp_ms: 11, read: true,
    };
    let id = store.insert_notification(&entry).unwrap();
    store.conn.execute_batch(
        "CREATE TEMP TRIGGER refuse_insert BEFORE INSERT ON notifications
         BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
    ).unwrap();
    entry.summary = "after".into();
    entry.read = false;
    assert!(store.replace_notification(Some(id), &entry.prepare(39).unwrap()).is_err());
    let rows = store.list_notifications(5, false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, rows[0].summary.as_str(), rows[0].read), (id, "before", true));
    store.conn.execute_batch("DROP TRIGGER refuse_insert").unwrap();
    let next = store.replace_notification(Some(id), &entry.prepare(39).unwrap()).unwrap();
    assert_ne!(next, id);
    assert_eq!(store.unread_notification_count().unwrap(), 1);
}
