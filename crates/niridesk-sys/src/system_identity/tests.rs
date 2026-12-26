//! Unit and integration tests for `system_identity` (identity parsing, RFC-1123 validation,
//! KDL custom-keybind injection resistance, transactional persistence, and legacy migration).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::keybinds_codec::CUSTOM_BINDS_FILE_HEADER;
use super::*;
use crate::niri::parse_niri_keybinds;

fn unique_test_dir(prefix: &str) -> PathBuf {
    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rfc1123_hostname_validation_accepts_valid_and_rejects_invalid() {
    assert_eq!(
        validate_rfc1123_hostname("arch-niridesk").unwrap(),
        "arch-niridesk"
    );
    assert_eq!(validate_rfc1123_hostname("  node01  ").unwrap(), "node01");
    assert_eq!(validate_rfc1123_hostname("A").unwrap(), "A");
    assert_eq!(
        validate_rfc1123_hostname(&"a".repeat(63)).unwrap().len(),
        63
    );

    for bad in [
        "",
        "   ",
        "-leading",
        "trailing-",
        "has space",
        "has_underscore",
        "fqdn.example",
        "bad/slash",
        "bad;semi",
        "bad\nline",
        "bad\0nul",
        &"a".repeat(64),
    ] {
        assert!(
            validate_rfc1123_hostname(bad).is_err(),
            "expected invalid hostname to fail: {bad:?}"
        );
    }

    let (prog, args) = build_set_hostname_invocation("my-arch-rig").unwrap();
    assert_eq!(prog, "hostnamectl");
    assert_eq!(args, vec!["set-hostname", "my-arch-rig"]);
    assert_eq!(
        build_set_ntp_invocation(true),
        ("timedatectl", vec!["set-ntp".to_string(), "true".to_string()])
    );
    assert_eq!(
        build_set_ntp_invocation(false),
        ("timedatectl", vec!["set-ntp".to_string(), "false".to_string()])
    );
}

#[test]
fn parses_os_release_locale_conf_and_timedatectl_show_ntp_gracefully() {
    let arch = r#"
NAME="Arch Linux"
PRETTY_NAME="Arch Linux"
ID=arch
"#;
    assert_eq!(parse_os_release_pretty_name(arch), "Arch Linux");

    let cachy = "NAME='CachyOS'\nPRETTY_NAME='CachyOS Linux'\n";
    assert_eq!(parse_os_release_pretty_name(cachy), "CachyOS Linux");

    let fallback_name = "NAME=\"EndeavourOS\"\nPRETTY_NAME=\"\"\n";
    assert_eq!(parse_os_release_pretty_name(fallback_name), "EndeavourOS");
    assert_eq!(parse_os_release_pretty_name(""), "Linux");

    assert_eq!(
        parse_timedatectl_show_ntp("NTP=yes\nNTPSynchronized=yes\n"),
        (Some(true), Some(true))
    );
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=no\r\nNTPSynchronized=no\r\n"),
        (Some(false), Some(false))
    );
    assert_eq!(
        parse_timedatectl_show_ntp("NTP=n/a\n"),
        (None, None)
    );
    assert_eq!(parse_timedatectl_show_ntp(""), (None, None));

    assert_eq!(parse_locale_conf("LANG=zh_CN.UTF-8\n"), "zh_CN.UTF-8");
    assert_eq!(
        parse_locale_conf("LANG=\"en_US.UTF-8\"\nLC_ALL=\"C.UTF-8\"\n"),
        "C.UTF-8"
    );
}

#[test]
fn custom_keybind_chord_and_command_validation_rejects_injection() {
    for good in [
        "Mod+Shift+T",
        "Ctrl+Alt+Delete",
        "Print",
        "XF86AudioRaiseVolume",
        "Mod+Page_Up",
        "Mod+1",
    ] {
        assert_eq!(validate_custom_keybind_chord(good).unwrap(), good);
    }

    for bad in [
        "",
        "Mod + T",
        " Mod+T",
        "Mod+T\n",
        "Mod+T\0",
        "Mod+\"T\"",
        "Mod+T{quit;}",
        "Mod+T;exec",
        "Mod++T",
        "+T",
        "Mod+",
        "Mod+'T'",
        "Mod+T//comment",
    ] {
        assert!(
            validate_custom_keybind_chord(bad).is_err(),
            "expected invalid chord to be rejected: {bad:?}"
        );
    }

    assert_eq!(
        split_command_args("alacritty --title \"My Term\"").unwrap(),
        vec!["alacritty", "--title", "My Term"]
    );
    assert!(split_command_args("").is_err());
    assert!(split_command_args("alacritty \"unclosed").is_err());
}

#[test]
fn custom_keybinds_kdl_round_trip_preserves_render_guard_and_cleans_up_empty() {
    let existing = r#"// NiriDesk · Machine-Local Overrides

// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD

// User custom rule outside managed block
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;

    let entries = vec![
        CustomKeybindEntry {
            chord: "Mod+Shift+T".into(),
            command: vec!["alacritty".into(), "--title".into(), "Dev \"Shell\"".into()],
            allow_when_locked: true,
            title: "Custom \"Dev\" Terminal".into(),
        },
        CustomKeybindEntry {
            chord: "Mod+Alt+F".into(),
            command: vec!["firefox".into()],
            allow_when_locked: false,
            title: String::new(),
        },
    ];

    let updated = upsert_custom_keybinds_in_local_kdl(existing, &entries).unwrap();
    assert!(updated.contains("// BEGIN NIRIDESK-RENDER-GUARD"));
    assert!(updated.contains("// END NIRIDESK-RENDER-GUARD"));
    assert!(updated.contains("match app-id=\"^firefox$\""));
    assert!(updated.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(updated.contains(CUSTOM_BINDS_END_MARKER));

    let parsed = parse_custom_keybinds_from_local_kdl(&updated);
    assert_eq!(parsed, entries);

    // Second upsert replaces block cleanly without duplicating markers or touching render guard
    let updated_2 = upsert_custom_keybinds_in_local_kdl(&updated, &entries[..1]).unwrap();
    assert_eq!(updated_2.matches(CUSTOM_BINDS_BEGIN_MARKER).count(), 1);
    assert_eq!(parse_custom_keybinds_from_local_kdl(&updated_2), entries[..1]);
    assert!(updated_2.contains("// BEGIN NIRIDESK-RENDER-GUARD"));

    // Empty list cleanly removes marker block while keeping everything outside intact
    let cleaned = upsert_custom_keybinds_in_local_kdl(&updated_2, &[]).unwrap();
    assert!(!cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!cleaned.contains(CUSTOM_BINDS_END_MARKER));
    assert!(parse_custom_keybinds_from_local_kdl(&cleaned).is_empty());
    assert_eq!(cleaned, existing);
}

#[tokio::test]
async fn save_custom_keybinds_validated_isolates_custom_binds_from_render_guard_and_local() {
    let dir = unique_test_dir("niridesk-custom-binds-io");
    let niri_dir = dir.join("niri");
    let conf_dir = niri_dir.join("conf");
    fs::create_dir_all(&conf_dir).unwrap();

    let root_kdl = concat!(
        "include optional=true \"conf/render-guard.kdl\"\n",
        "include optional=true \"conf/custom-binds.kdl\"\n",
        "include optional=true \"conf/local.kdl\"\n",
    );
    fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

    let initial_guard = r#"// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD
"#;
    let initial_local = r#"// Pure user manual overrides
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
    fs::write(conf_dir.join("render-guard.kdl"), initial_guard).unwrap();
    fs::write(conf_dir.join("local.kdl"), initial_local).unwrap();

    let entries = vec![CustomKeybindEntry {
        chord: "Mod+Shift+Y".into(),
        command: vec!["alacritty".into(), "-e".into(), "yazi".into()],
        allow_when_locked: true,
        title: "Launch Yazi".into(),
    }];

    save_custom_keybinds_validated(&niri_dir, &entries)
        .await
        .expect("valid custom keybinds pass niri validate and atomic write");

    let loaded = load_custom_keybinds(&niri_dir);
    assert_eq!(loaded, entries);

    let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(custom_raw.contains("Mod+Shift+Y"));
    assert_eq!(
        fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
        initial_guard
    );
    assert_eq!(
        fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
        initial_local
    );

    let all_binds = parse_niri_keybinds(niri_dir.join("config.kdl")).unwrap();
    assert!(all_binds.iter().any(|b| {
        b.chord == "Mod+Shift+Y"
            && b.allow_when_locked
            && b.title.as_deref() == Some("Launch Yazi")
    }));

    // Invalid entry must fail without modifying disk
    let bad = vec![CustomKeybindEntry {
        chord: "Mod+T { bad; }".into(),
        command: vec!["alacritty".into()],
        allow_when_locked: false,
        title: String::new(),
    }];
    assert!(save_custom_keybinds_validated(&niri_dir, &bad).await.is_err());
    assert_eq!(load_custom_keybinds(&niri_dir), entries);

    // Cleaning up removes marker block from custom-binds.kdl and keeps render-guard & local intact
    save_custom_keybinds_validated(&niri_dir, &[])
        .await
        .expect("cleanup save succeeds");
    assert!(load_custom_keybinds(&niri_dir).is_empty());
    let final_custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(!final_custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!final_custom_raw.contains(CUSTOM_BINDS_END_MARKER));
    assert_eq!(
        fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
        initial_guard
    );
    assert_eq!(
        fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
        initial_local
    );

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn legacy_local_kdl_custom_binds_fallback_and_migration_strips_only_custom_block() {
    let dir = unique_test_dir("niridesk-custom-binds-migrate");
    let niri_dir = dir.join("niri");
    let conf_dir = niri_dir.join("conf");
    fs::create_dir_all(&conf_dir).unwrap();

    let root_kdl = concat!(
        "include optional=true \"conf/render-guard.kdl\"\n",
        "include optional=true \"conf/custom-binds.kdl\"\n",
        "include optional=true \"conf/local.kdl\"\n",
    );
    fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

    let legacy_local = r#"// NiriDesk · Machine-Local Overrides

// BEGIN NIRIDESK-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END NIRIDESK-RENDER-GUARD

// BEGIN NIRIDESK-CUSTOM-BINDS
binds {
    Mod+Shift+Y allow-when-locked=true hotkey-overlay-title="Legacy Yazi" { spawn "alacritty" "-e" "yazi"; }
}
// END NIRIDESK-CUSTOM-BINDS

window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
    fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
    // Also verify fallback works when custom-binds.kdl exists as header-only template.
    fs::write(conf_dir.join("custom-binds.kdl"), CUSTOM_BINDS_FILE_HEADER).unwrap();

    let fallback_loaded = load_custom_keybinds(&niri_dir);
    assert_eq!(fallback_loaded.len(), 1);
    assert_eq!(fallback_loaded[0].chord, "Mod+Shift+Y");
    assert_eq!(fallback_loaded[0].title, "Legacy Yazi");

    let migrated_entries = vec![CustomKeybindEntry {
        chord: "Mod+Shift+U".into(),
        command: vec!["alacritty".into()],
        allow_when_locked: false,
        title: "Migrated Term".into(),
    }];
    save_custom_keybinds_validated(&niri_dir, &migrated_entries)
        .await
        .expect("migration save succeeds");

    assert_eq!(load_custom_keybinds(&niri_dir), migrated_entries);
    let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
    assert!(custom_raw.contains("Mod+Shift+U"));

    // Legacy NIRIDESK-CUSTOM-BINDS block must be stripped from conf/local.kdl,
    // while NIRIDESK-RENDER-GUARD and user window-rule stay 100% preserved.
    let local_after = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
    assert!(!local_after.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(!local_after.contains(CUSTOM_BINDS_END_MARKER));
    assert!(local_after.contains("// BEGIN NIRIDESK-RENDER-GUARD"));
    assert!(local_after.contains("match app-id=\"^firefox$\""));

    // Deleting all custom binds when only legacy local.kdl has a block also strips it cleanly.
    fs::remove_file(conf_dir.join("custom-binds.kdl")).unwrap();
    fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
    save_custom_keybinds_validated(&niri_dir, &[])
        .await
        .expect("empty save strips legacy block from local.kdl");
    assert!(!conf_dir.join("custom-binds.kdl").exists());
    let local_cleaned = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
    assert!(!local_cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
    assert!(local_cleaned.contains("match app-id=\"^firefox$\""));

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn probe_system_identity_returns_populated_universal_fields() {
    let info = probe_system_identity().await;
    assert!(!info.hostname.is_empty());
    assert!(!info.os_pretty_name.is_empty());
    assert!(!info.kernel_release.is_empty());
    assert_eq!(info.arch, env::consts::ARCH);
    assert!(!info.system_locale.is_empty());
}

#[test]
fn read_first_nonempty_skips_oversized_non_proc_file_and_falls_back() {
    let dir = unique_test_dir("niridesk-identity-oversized");
    let oversized = dir.join("oversized-os-release");
    let fallback = dir.join("fallback-os-release");

    let mut huge = String::from("PRETTY_NAME=\"Too Big\"\n# ");
    huge.push_str(&"a".repeat(64 * 1024 + 1));
    fs::write(&oversized, huge).unwrap();
    fs::write(&fallback, "Arch Fallback\n").unwrap();

    let oversized_s = oversized.to_str().unwrap();
    let fallback_s = fallback.to_str().unwrap();

    assert_eq!(
        super::identity_probe::read_first_nonempty(&[oversized_s]),
        None
    );
    assert_eq!(
        super::identity_probe::read_first_nonempty(&[oversized_s, fallback_s]).as_deref(),
        Some("Arch Fallback")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn identity_parsers_and_hostname_sanitize_bidi_and_controls() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        parse_os_release_pretty_name(&format!("PRETTY_NAME=\"Arch\t{bidi_all}Linux\x07\"\n")),
        "Arch Linux"
    );
    assert_eq!(
        parse_locale_conf(&format!("LANG=\"en_US{bidi_all}.UTF-8\x1b\"\n")),
        "en_US.UTF-8"
    );
    assert!(validate_rfc1123_hostname("node01\n").is_err());
    assert!(validate_rfc1123_hostname("node\u{202E}01").is_err());
}
