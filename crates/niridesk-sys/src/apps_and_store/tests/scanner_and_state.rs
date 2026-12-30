//! Unit tests for XDG `.desktop` scanning, Freedesktop filtering (`TryExec`/`OnlyShowIn`/`NotShowIn`),
//! bilingual fuzzy + frecency ranking, legacy JSON state migration, and SQLite WAL clipboard/notification
//! retention roundtrips.
//!
//! - **What this file owns**: Tests exercising `desktop_scanner`, `frecency_rank`, `state_store`,
//!   and `StateStore` WAL integration.
//! - **Explicitly does NOT own**: GPU/CPU-pinned process launching (`launch_and_gpu.rs`) or pure
//!   calculator fuzzing (`omniray_and_colors.rs`).

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use crate::db::{AppFrecency, MAX_NOTIFICATION_ENTRIES, NewNotification, StateStore};

use super::TempTestDir;
use super::super::desktop_scanner::{
    MAX_DESKTOP_FILE_BYTES, parse_desktop_entry_str, parse_desktop_entry_with_path,
    scan_desktop_apps_in,
};
use super::super::frecency_rank::rank_desktop_apps;
use super::super::omniray_eval::eval_omni_expression;
use super::super::state_store::load_and_migrate_legacy_state;

#[test]
fn desktop_parser_and_bilingual_fuzzy_ranking_with_frecency_work() {
    let sample = "\
[Desktop Entry]
Type=Application
Name=Alacritty
Name[zh_CN]=Alacritty 终端
Comment=A fast, cross-platform, OpenGL terminal emulator
Comment[zh_CN]=极速 GPU 加速终端模拟器
Exec=alacritty %F
Icon=Alacritty
Terminal=false
Categories=System;TerminalEmulator;
Keywords=shell;prompt;command;终端;

[Desktop Action New]
Name=New Terminal
Exec=alacritty msg create-window
";
    let entry = parse_desktop_entry_str(
        "Alacritty.desktop",
        Path::new("/usr/share/applications/Alacritty.desktop"),
        sample,
    )
    .expect("parse Alacritty.desktop");
    assert_eq!(entry.name_en, "Alacritty");
    assert_eq!(entry.name_zh.as_deref(), Some("Alacritty 终端"));
    assert_eq!(entry.exec_argv, vec!["alacritty".to_string()]);
    assert_eq!(entry.localized_name("zh_CN"), "Alacritty 终端");

    let mut frec = HashMap::new();
    frec.insert(
        "Alacritty.desktop".to_string(),
        AppFrecency {
            launch_count: 15,
            last_launched_ms: 1_000_000,
        },
    );
    let hits_zh = rank_desktop_apps(std::slice::from_ref(&entry), "终端", &frec, 1_010_000, 5);
    assert_eq!(hits_zh.len(), 1);
    let hits_en = rank_desktop_apps(&[entry], "alcr", &frec, 1_010_000, 5);
    assert_eq!(hits_en.len(), 1);

    // A minimal system may have no launchers installed. Exercise both states
    // without inspecting the current user's XDG directories or launching apps.
    let tmp = TempTestDir::new("niridesk-desktop-rank");
    let dirs = [tmp.path().to_path_buf()];
    assert!(scan_desktop_apps_in(&dirs).is_empty());
    fs::write(tmp.path().join("Alacritty.desktop"), sample).unwrap();
    let apps = scan_desktop_apps_in(&dirs);
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].desktop_id, "Alacritty.desktop");
    assert_eq!(apps[0].localized_name("zh_CN"), "Alacritty 终端");
}

#[test]
fn migrates_fixture_state_once_without_modifying_legacy_files() {
    let tmp = TempTestDir::new("niridesk-desktop-migration");
    let dir = tmp.path();
    let power = r#"{"lock_minutes":42}"#;
    let history = r#"[{"id":7,"app_name":"Fixture","summary":"Original"}]"#;
    fs::write(dir.join("power.json"), power).unwrap();
    fs::write(dir.join("notification_history.json"), history).unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let (state, first) = load_and_migrate_legacy_state(dir, &store).unwrap();
    assert_eq!(state.language.ui_language, "zh_CN");
    assert_eq!(state.power.lock_minutes, 42);
    assert_eq!(first, 1);

    let (_, second) = load_and_migrate_legacy_state(dir, &store).unwrap();
    assert_eq!(second, 0);
    let stored = store.list_notifications(500, false).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].summary, "Original");
    assert_eq!(fs::read_to_string(dir.join("power.json")).unwrap(), power);
    assert_eq!(
        fs::read_to_string(dir.join("notification_history.json")).unwrap(),
        history
    );
}

#[test]
fn desktop_parser_enforces_try_exec_only_show_in_and_not_show_in() {
    let tmp = TempTestDir::new("niridesk-desktop-filter");

    let helper_bin = tmp.path().join("my-existing-helper");
    fs::write(&helper_bin, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&helper_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let search = tmp.path().to_string_lossy().into_owned();
    let p = Path::new("/usr/share/applications/test.desktop");

    // 1. TryExec missing or non-executable -> rejected; existing executable -> accepted
    let missing_try =
        "[Desktop Entry]\nType=Application\nName=Foo\nTryExec=does-not-exist-xyz\nExec=foo\n";
    assert!(parse_desktop_entry_with_path("foo.desktop", p, missing_try, Some(&search)).is_none());

    let ok_try =
        "[Desktop Entry]\nType=Application\nName=Foo\nTryExec=my-existing-helper\nExec=foo\n";
    assert!(parse_desktop_entry_with_path("foo.desktop", p, ok_try, Some(&search)).is_some());

    // 2. OnlyShowIn filters out GNOME/KDE/XFCE-only tools, keeps Niri/wlroots/universal
    for desktop in ["GNOME;", "KDE;", "XFCE;"] {
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Tool\nOnlyShowIn={desktop}\nExec=tool\n"
        );
        assert!(
            parse_desktop_entry_with_path("tool.desktop", p, &content, Some(&search)).is_none(),
            "expected OnlyShowIn={desktop} to be filtered"
        );
    }
    for desktop in ["Niri;", "wlroots;", "GNOME;Niri;"] {
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Tool\nOnlyShowIn={desktop}\nExec=tool\n"
        );
        assert!(
            parse_desktop_entry_with_path("tool.desktop", p, &content, Some(&search)).is_some(),
            "expected OnlyShowIn={desktop} to be kept"
        );
    }

    // 3. NotShowIn rejects Niri/wlroots while keeping KDE-excluded tools
    for desktop in ["Niri;", "wlroots;"] {
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Hidden\nNotShowIn={desktop}\nExec=hid\n"
        );
        assert!(
            parse_desktop_entry_with_path("hid.desktop", p, &content, Some(&search)).is_none(),
            "expected NotShowIn={desktop} to be filtered"
        );
    }
    let kde_excl = "[Desktop Entry]\nType=Application\nName=Ok\nNotShowIn=KDE;\nExec=ok\n";
    assert!(parse_desktop_entry_with_path("ok.desktop", p, kde_excl, Some(&search)).is_some());
}

#[test]
fn desktop_scanner_survives_symlink_cycles_broken_links_and_oversized_files() {
    let tmp = TempTestDir::new("niridesk-desktop-cycle");
    let dir = tmp.path();

    fs::write(
        dir.join("valid.desktop"),
        "[Desktop Entry]\nType=Application\nName=Valid App\nExec=sh\n",
    )
    .unwrap();
    // Cyclic directory symlink pointing back to root
    symlink(dir, dir.join("loop")).unwrap();
    // Broken symlink `.desktop`
    symlink(dir.join("missing.desktop"), dir.join("broken.desktop")).unwrap();
    // Oversized > 256 KiB `.desktop`
    let giant = vec![b'#'; MAX_DESKTOP_FILE_BYTES + 1024];
    fs::write(dir.join("giant.desktop"), giant).unwrap();

    let apps = scan_desktop_apps_in(&[dir.to_path_buf()]);
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].desktop_id, "valid.desktop");
}

#[test]
fn desktop_scanner_folds_renamed_shadows_while_preserving_distinct_apps() {
    let tmp = TempTestDir::new("niridesk-desktop-semantic-dedup");
    let user_dir = tmp.path().join("user");
    let sys_dir = tmp.path().join("sys");
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&sys_dir).unwrap();

    // 1. Same-root duplicate: stale orphan `antigravity.desktop` + active backed `antigravity-app.desktop`.
    let shadow_entry = "\
[Desktop Entry]
Type=Application
Name=Antigravity
Comment=Experience liftoff
Exec=/usr/bin/antigravity --remote-debugging-port=0 %U
Icon=antigravity
StartupWMClass=Antigravity
";
    fs::write(user_dir.join("antigravity.desktop"), shadow_entry).unwrap();
    fs::write(user_dir.join("antigravity-app.desktop"), shadow_entry).unwrap();
    fs::write(
        sys_dir.join("antigravity-app.desktop"),
        "[Desktop Entry]\nType=Application\nName=Antigravity\nExec=/usr/bin/antigravity %U\nIcon=antigravity\nStartupWMClass=Antigravity\n",
    )
    .unwrap();

    // 2. Cross-root renamed user override with extra flags beats system entry without duplicating.
    fs::write(
        user_dir.join("code-legacy.desktop"),
        "[Desktop Entry]\nType=Application\nName=Code\nExec=/usr/bin/code --enable-wayland-ime %F\nIcon=code\nStartupWMClass=Code\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("visual-studio-code.desktop"),
        "[Desktop Entry]\nType=Application\nName=Code\nExec=/usr/bin/code %F\nIcon=code\nStartupWMClass=Code\n",
    )
    .unwrap();

    // 3. Native vs. Flatpak with identical display Name MUST remain distinct (different binaries).
    fs::write(
        sys_dir.join("firefox.desktop"),
        "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox %u\nIcon=firefox\nStartupWMClass=firefox\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("org.mozilla.firefox.desktop"),
        "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/flatpak run org.mozilla.firefox %u\nIcon=org.mozilla.firefox\nStartupWMClass=firefox\n",
    )
    .unwrap();

    // 4. Same binary without StartupWMClass but distinct profile flags MUST remain distinct.
    fs::write(
        sys_dir.join("tool-a.desktop"),
        "[Desktop Entry]\nType=Application\nName=MyTool\nExec=/usr/bin/mytool --profile a\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("tool-b.desktop"),
        "[Desktop Entry]\nType=Application\nName=MyTool\nExec=/usr/bin/mytool --profile b\n",
    )
    .unwrap();

    // 5. User NoDisplay=true still hides exact matching system desktop_id.
    fs::write(
        user_dir.join("hidden-app.desktop"),
        "[Desktop Entry]\nType=Application\nName=Hidden\nExec=/usr/bin/hidden\nNoDisplay=true\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("hidden-app.desktop"),
        "[Desktop Entry]\nType=Application\nName=Hidden\nExec=/usr/bin/hidden\n",
    )
    .unwrap();

    let apps = scan_desktop_apps_in(&[user_dir, sys_dir]);

    let ag: Vec<_> = apps.iter().filter(|a| a.name_en == "Antigravity").collect();
    assert_eq!(ag.len(), 1, "Antigravity shadow duplicate must fold to 1");
    assert_eq!(
        ag[0].desktop_id, "antigravity-app.desktop",
        "backed system desktop_id must win over orphaned shadow"
    );
    assert!(
        ag[0].exec_argv.iter().any(|arg| arg == "--remote-debugging-port=0"),
        "user override Exec flags must be preserved"
    );

    let code: Vec<_> = apps.iter().filter(|a| a.name_en == "Code").collect();
    assert_eq!(code.len(), 1, "renamed user override must fold with system entry");
    assert_eq!(code[0].desktop_id, "code-legacy.desktop");
    assert!(code[0].exec_argv.iter().any(|arg| arg == "--enable-wayland-ime"));

    let ff: Vec<_> = apps.iter().filter(|a| a.name_en == "Firefox").collect();
    assert_eq!(ff.len(), 2, "native and Flatpak installs must stay separate");

    let tools: Vec<_> = apps.iter().filter(|a| a.name_en == "MyTool").collect();
    assert_eq!(tools.len(), 2, "distinct CLI profiles must stay separate");

    assert!(
        !apps.iter().any(|a| a.desktop_id == "hidden-app.desktop"),
        "user NoDisplay=true must continue suppressing system entry"
    );
}

#[test]
fn omni_ray_sqlite_clipboard_and_notification_pruning_roundtrip() {
    let tmp = TempTestDir::new("niridesk-omni-sqlite-roundtrip");
    let db_path = tmp.path().join("state.db");

    let store = StateStore::open_wal(&db_path).expect("open WAL store");

    // 1. Insert pinned + unpinned clipboard rows (UTF-8 text + PNG header payloads)
    let mut png_a = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png_a.extend_from_slice(&13_u32.to_be_bytes());
    png_a.extend_from_slice(b"IHDR");
    png_a.extend_from_slice(&3840_u32.to_be_bytes());
    png_a.extend_from_slice(&2160_u32.to_be_bytes());
    png_a.extend_from_slice(b"pinned-frame");

    let mut png_b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png_b.extend_from_slice(&13_u32.to_be_bytes());
    png_b.extend_from_slice(b"IHDR");
    png_b.extend_from_slice(&1920_u32.to_be_bytes());
    png_b.extend_from_slice(&1080_u32.to_be_bytes());
    png_b.extend_from_slice(b"transient-frame");

    let id_pinned_text = store
        .record_clipboard("text/plain;charset=utf-8", b"pinned-secret-note", 100)
        .unwrap();
    assert!(store.set_clipboard_pinned(id_pinned_text, true).unwrap());

    let id_pinned_png = store.record_clipboard("image/png", &png_a, 200).unwrap();
    assert!(store.set_clipboard_pinned(id_pinned_png, true).unwrap());

    let id_unpinned_text = store
        .record_clipboard("text/plain;charset=utf-8", b"transient-scratch-100%", 300)
        .unwrap();
    let id_unpinned_png = store.record_clipboard("image/png", &png_b, 400).unwrap();

    let summaries = store.recent_clipboard_summaries(10).unwrap();
    assert_eq!(summaries.len(), 4);
    assert_eq!(
        store.search_clipboard_summaries("100%", 10).unwrap()[0].id,
        id_unpinned_text
    );
    let pinned_png_summary = summaries.iter().find(|s| s.id == id_pinned_png).unwrap();
    assert_eq!(pinned_png_summary.dimensions(), Some((3840, 2160)));
    assert_eq!(pinned_png_summary.payload_len, png_a.len());

    // 2. Lazy payload fetch returns exact bytes without inflating summary scans
    assert_eq!(
        store.get_clipboard_payload(id_pinned_png).unwrap().as_deref(),
        Some(png_a.as_slice())
    );
    assert_eq!(
        store
            .get_clipboard_payload(id_unpinned_text)
            .unwrap()
            .as_deref(),
        Some(b"transient-scratch-100%".as_slice())
    );

    // 3. Clearing unpinned preserves pinned text + pinned PNG while purging transient rows
    assert_eq!(store.clear_unpinned_clipboard().unwrap(), 2);
    let remaining = store.recent_clipboard_summaries(10).unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|s| s.pinned));
    assert!(remaining.iter().any(|s| s.id == id_pinned_text));
    assert!(remaining.iter().any(|s| s.id == id_pinned_png));
    assert!(store.get_clipboard_payload(id_unpinned_png).unwrap().is_none());

    // 4. Evaluate chained math + unit + CSS-color Omni-Ray expressions
    let chained_px = eval_omni_expression("((24 * 2) + 12) px in rem").unwrap();
    assert_eq!(chained_px.primary_output, "3.75 rem");
    let chained_vram = eval_omni_expression("(1024 * 2 + 512) MiB in GiB").unwrap();
    assert_eq!(chained_vram.primary_output, "2.5 GiB");
    let chained_hz = eval_omni_expression("sqrt(144) * 20 hz in ms").unwrap();
    assert_eq!(chained_hz.primary_output, "4.1667 ms");
    let pow_mem = eval_omni_expression("2 ** 10 KiB in MiB").unwrap();
    assert_eq!(pow_mem.primary_output, "1 MiB");

    let css_hex = eval_omni_expression("#39c5bb").unwrap();
    assert_eq!(css_hex.primary_output, "#39C5BB");
    assert!(css_hex.subtitle.contains("RGB(57, 197, 187)"));
    assert!(css_hex.subtitle.contains("OKLCH("));
    let css_rgb = eval_omni_expression("rgb(57, 197, 187)").unwrap();
    assert_eq!(css_rgb.primary_output, "#39C5BB");
    let css_hsl = eval_omni_expression("hsl(180, 100%, 50%)").unwrap();
    assert_eq!(css_hsl.primary_output, "#00FFFF");

    // 5. Burst-insert 600 notifications -> exact 500-entry retention cap + clean WAL checkpoint
    for i in 0..600_i64 {
        store
            .insert_notification(&NewNotification {
                external_id: Some(i as u32),
                app_name: "niridesk-test".into(),
                app_icon: "dialog-information".into(),
                summary: format!("notif-{i}"),
                body: "roundtrip".into(),
                category: "system".into(),
                urgency: 1,
                actions: Vec::new(),
                timestamp_ms: 10_000 + i,
                read: i % 2 == 0,
            })
            .unwrap();
    }
    let stored_notifs = store.list_notifications(1_000, false).unwrap();
    assert_eq!(stored_notifs.len(), MAX_NOTIFICATION_ENTRIES);
    assert_eq!(stored_notifs[0].summary, "notif-599");
    assert_eq!(stored_notifs[MAX_NOTIFICATION_ENTRIES - 1].summary, "notif-100");
    assert_eq!(store.unread_notification_count().unwrap(), 250);

    store.checkpoint_wal_passive().expect("clean passive WAL checkpoint");
}

#[test]
fn frecency_rank_handles_case_expanding_unicode_without_panic() {
    let content = "\
[Desktop Entry]
Type=Application
Name=İnterface App
Exec=iface-app
";
    let entry = parse_desktop_entry_str(
        "iface.desktop",
        Path::new("/usr/share/applications/iface.desktop"),
        content,
    )
    .expect("parse unicode desktop entry");
    let frec = HashMap::new();
    let apps = [entry];

    assert_eq!(rank_desktop_apps(&apps, "face", &frec, 0, 5).len(), 1);
    assert_eq!(rank_desktop_apps(&apps, "app", &frec, 0, 5).len(), 1);
    assert_eq!(rank_desktop_apps(&apps, "İnter", &frec, 0, 5).len(), 1);
}
