//! KDL keybind/config parsing, atomic validation, snapshots, and EDID selector tests.

use super::super::kdl_keybinds::{extract_binds_from_kdl, Lines};
use super::super::*;
use super::{mk_output, mk_temp_dir};
use std::fs;
use std::path::Path;

#[test]
fn parses_packaged_keybindings_recursively_without_a_live_session() {
    use std::io::{ErrorKind, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    // git archive can mark tracked files as group-writable. Import only the
    // bytes into the private fixture. Never inherit permissions from a checkout
    // or relax the reader's ownership and single-link checks.
    let write = |path: &Path, content: &[u8]| {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(content)
            .unwrap();
    };
    let stage = crate::system_ops::create_unique_stage_dir("niridesk-keybind-test").unwrap();
    let root = &stage.0;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../niri/conf");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root.join("conf/binds"))
        .unwrap();
    let cfg = root.join("config.kdl");
    write(&cfg, b"include \"conf/binds.kdl\"\n");
    for file in ["binds.kdl", "binds/apps.kdl", "binds/windows.kdl",
                 "binds/workspaces.kdl", "binds/media-system.kdl"] {
        write(&root.join("conf").join(file), &fs::read(source.join(file)).unwrap());
    }
    let binds = parse_niri_keybinds(&cfg).expect("parse packaged binds");
    assert!(binds.len() >= 30, "expected >= 30 keybinds across modular binds/*.kdl, got {}", binds.len());
    assert!(binds.iter().any(|b| b.chord == "Mod+Space" && b.action_name() == "desktop-launcher"));
    assert!(binds.iter().all(|b| b.action == b.action_name()));
    assert!(search_keybinds(&binds, "XDG_CONFIG_HOME").is_empty());
    assert!(binds.iter().any(|b| b.chord == "Mod+I"));
    assert!(binds.iter().any(|b| b.category == "recent-windows" && b.chord == "Alt+Tab"));
    assert!(!search_keybinds(&binds, "启动器").is_empty());

    // A real unsafe include must still be rejected, even when tested as root.
    fs::set_permissions(root.join("conf/binds/apps.kdl"), fs::Permissions::from_mode(0o664))
        .unwrap();
    assert!(matches!(
        parse_niri_keybinds(&cfg),
        Err(NiriError::Io(err)) if err.kind() == ErrorKind::PermissionDenied
    ));
}

#[tokio::test]
async fn display_kdl_staging_accepts_valid_and_rejects_invalid_without_publication() {
    let tmp_dir = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let cfg_path = tmp_dir.join("conf/display-settings.kdl");
    let config = tmp_dir.join("config.kdl");
    let leaf = Path::new("conf/display-settings.kdl");
    fs::write(&config, "include optional=true \"conf/display-settings.kdl\"\n").unwrap();
    let tree = includes::Tree::for_display(&config, leaf, None).unwrap();
    let valid_kdl = render_display_settings_kdl(&[DisplayOutputConfig {
        name: "DP-6".into(),
        enabled: true,
        mode: Some("3840x2160@160.000".into()),
        scale: 1.25,
        transform: "normal".into(),
        position: Some((0, 0)),
        vrr_enabled: true,
        vrr_on_demand: true,
        match_selector: None,
        identity_mode: OutputIdentityMode::AutoEdid,
    }]);
    tree.validate_slot(leaf, Some(valid_kdl.clone()))
        .await
        .expect("valid display-settings.kdl passes niri validate -c");
    assert!(!tmp_dir.join("conf").exists());
    fs::create_dir(tmp_dir.join("conf")).unwrap();
    fs::write(&cfg_path, &valid_kdl).unwrap();
    let tree = includes::Tree::for_snapshot(&config).unwrap();
    let broken_kdl = "output \"DP-6\" { completely-invalid-niri-directive 99999\n";
    let res = tree.validate_slot(leaf, Some(broken_kdl.into())).await;
    assert!(res.is_err(), "broken KDL must be rejected by niri validate");
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), valid_kdl);
}

#[tokio::test]
async fn atomic_kdl_staged_validation_never_touches_live_file_and_snapshot_blocks_traversal() {
    let tmp_dir = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let niri_dir = tmp_dir.join("niri");
    let snaps_dir = tmp_dir.join("snaps");
    fs::create_dir_all(&niri_dir).unwrap();
    let target = niri_dir.join("config.kdl");
    fs::write(&target, "layout { gaps 12; }\n").unwrap();

    let broken = "layout { unknown-niri-directive 123\n";
    let tree = includes::Tree::for_snapshot(&target).unwrap();
    let res = tree.validate_slot(Path::new("config.kdl"), Some(broken.into())).await;
    assert!(res.is_err(), "broken KDL must fail staged validation");
    assert_eq!(fs::read_to_string(&target).unwrap(), "layout { gaps 12; }\n");

    fs::create_dir_all(tmp_dir.join("outside/files")).unwrap();
    fs::write(tmp_dir.join("outside/files/pwn.kdl"), "layout { }\n").unwrap();
    let mgr = NiriSnapshotManager::new(&niri_dir, &snaps_dir);
    assert!(mgr.inspect_snapshot("../outside").is_err());
    assert!(mgr.inspect_snapshot("foo/bar").is_err());
}

#[test]
fn fuzz_niri_keybinds_and_events_never_panics_over_650_inputs() {
    let mut seed: u64 = 0xA24B_AEAD_4809_F001;
    let kdl_tokens = [
        "binds {", "recent-windows {", "include \"missing.kdl\"",
        "include optional=true \"sub/\u{3042}.kdl\"",
        "Mod+Return hotkey-overlay-title=\"\u{65e5}\u{672c}\" { spawn \"kitty\"; }",
        "Mod+Q repeat=false cooldown-ms=9999999999 { close-window; }",
        "// comment\n", "/* /* nested */", "#\"raw \"# ", "\"", "\\", "{", "}", "\n", ";", " ", "\u{1F431}", "\0",
    ];
    let json_tokens = [
        "{", "}", "[", "]", "\"", ":", ",", "\"WorkspacesChanged\"", "\"WindowsChanged\"",
        "\"WindowFocusChanged\"", "\"workspaces\"", "\"id\"", "-1", "18446744073709551615",
        "null", "true", "\\", "\u{1F600}", "\0",
    ];
    for i in 0..650 {
        let mut kdl = String::new();
        let mut json = String::new();
        for _ in 0..((i % 24) + 1) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            kdl.push_str(kdl_tokens[(seed >> 32) as usize % kdl_tokens.len()]);
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            json.push_str(json_tokens[(seed >> 32) as usize % json_tokens.len()]);
        }
        let _ = extract_binds_from_kdl(&kdl, Path::new("fuzz.kdl"));
        let _ = parse_niri_event(&json);
    }
}

#[test]
fn utf8_kdl_line_numbers_and_malformed_niri_events_never_panic() {
    let s = "第一行\n第二行 \"猫猫\"";
    let mut lines = Lines::new(s);
    for offset in 0..=s.len() + 4 {
        assert_eq!(lines.at(offset), if offset > "第一行".len() { 2 } else { 1 });
    }
    assert_eq!(lines.at(0), 1);
    assert!(includes::parse("中文 \"路径.kdl\"").is_ok());
    assert!(includes::parse("未闭合 \"abc").is_err());
    assert!(matches!(parse_niri_event("{}").unwrap(), NiriEvent::Unknown(_)));
    assert!(matches!(parse_niri_event("null").unwrap(), NiriEvent::Unknown(_)));
}

#[test]
fn edid_three_state_selector_handles_unique_placeholder_duplicate_and_missing() {
    let a = mk_output("DP-1", "Dell", "U2723QE", Some("SN-AAA111"));
    let r1 = a.resolve_kdl_selector(&[&a], OutputIdentityMode::AutoEdid);
    assert_eq!(r1.selector, "Dell U2723QE SN-AAA111");
    assert!(r1.uses_edid);
    assert_eq!(r1.fallback_reason, None);

    let b = mk_output("DP-6", "Hubei", "P275MV PLUS", Some("0000000000000"));
    let r2 = b.resolve_kdl_selector(&[&a, &b], OutputIdentityMode::AutoEdid);
    assert_eq!(r2.selector, "Hubei P275MV PLUS 0000000000000");
    assert!(r2.uses_edid);
    assert_eq!(r2.fallback_reason, Some(EdidFallbackReason::PlaceholderSerial));

    let c1 = mk_output("DP-2", "LG", "27GP950", Some("Unknown"));
    let c2 = mk_output("DP-3", "LG", "27GP950", None);
    let r3 = c1.resolve_kdl_selector(&[&c1, &c2], OutputIdentityMode::AutoEdid);
    assert_eq!(r3.selector, "DP-2");
    assert!(!r3.uses_edid);
    assert_eq!(r3.fallback_reason, Some(EdidFallbackReason::DuplicateModelWithoutSerial));

    let d = mk_output("HDMI-A-1", "", "", None);
    let r4 = d.resolve_kdl_selector(&[&d], OutputIdentityMode::AutoEdid);
    assert_eq!(r4.selector, "HDMI-A-1");
    assert!(!r4.uses_edid);
    assert_eq!(r4.fallback_reason, Some(EdidFallbackReason::MissingEdid));

    let r5 = a.resolve_kdl_selector(&[&a], OutputIdentityMode::Connector);
    assert_eq!(r5.selector, "DP-1");
    assert!(!r5.uses_edid);
    assert_eq!(r5.fallback_reason, None);
}

#[test]
fn parse_niri_keybinds_rejects_oversized_kdl_file() {
    let dir = env::temp_dir().join(format!("niridesk-kdl-oversize-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let big_kdl = dir.join("config.kdl");
    fs::write(&big_kdl, vec![b' '; 520 * 1024]).unwrap();
    assert!(parse_niri_keybinds(&big_kdl).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn render_display_settings_kdl_escapes_injection_and_guards_scale() {
    let all_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let kdl = render_display_settings_kdl(&[DisplayOutputConfig {
        name: "DP-1".into(),
        enabled: true,
        mode: Some(format!("1920x1080\r\n\t\\\"\x07\x1b{all_bidi}")),
        scale: f64::NAN,
        transform: "normal\"\n}\nspawn \"id\"".into(),
        position: Some((0, 0)),
        vrr_enabled: false,
        vrr_on_demand: false,
        match_selector: Some(format!("Dell\n\\\"{all_bidi}\u{009B}")),
        identity_mode: OutputIdentityMode::AutoEdid,
    }]);
    assert!(kdl.contains("scale 1.00"));
    assert!(kdl.contains("transform \"normal\\\"\\n}\\nspawn \\\"id\\\"\""));
    assert!(kdl.contains("output \"Dell\\n\\\\\\\"\""));
    assert!(kdl.contains("mode \"1920x1080\\r\\n\\t\\\\\\\"\""));
    assert!(!kdl.chars().any(is_bidi_or_format_char));
    assert!(!kdl.contains('\x07') && !kdl.contains('\x1b') && !kdl.contains('\u{009B}'));

    let clamped = render_display_settings_kdl(&[DisplayOutputConfig {
        name: "DP-1".into(),
        enabled: true,
        mode: None,
        scale: 1e308,
        transform: "normal".into(),
        position: None,
        vrr_enabled: false,
        vrr_on_demand: false,
        match_selector: None,
        identity_mode: OutputIdentityMode::Connector,
    }]);
    assert!(clamped.contains("scale 16.00"));
}

#[test]
fn keybinds_block_traversal_and_snapshot_skips_symlink_dir_loop() {
    let base = env::temp_dir().join(format!("niridesk-sec-kdl-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let niri_dir = base.join("niri");
    let snaps_dir = base.join("snaps");
    fs::create_dir_all(&niri_dir).unwrap();
    fs::write(base.join("outside.kdl"), "binds { Mod+P { spawn \"pwned\"; } }\n").unwrap();
    let cfg = niri_dir.join("config.kdl");
    fs::write(&cfg, "include \"../outside.kdl\"\ninclude \"/etc/passwd\"\nbinds { Mod+A { spawn \"ok\"; } }\n").unwrap();
    assert!(parse_niri_keybinds(&cfg).is_err());
    fs::write(&cfg,"binds {\n    Mod+A { spawn \"ok\"; }\n}\n").unwrap();
    let binds = parse_niri_keybinds(&cfg).unwrap();
    assert_eq!(binds.len(), 1);
    assert_eq!(binds[0].chord, "Mod+A");

    let _ = std::os::unix::fs::symlink(&niri_dir, niri_dir.join("loop"));
    let meta = NiriSnapshotManager::new(&niri_dir, &snaps_dir).prepare_backup().unwrap().save("safe").unwrap();
    assert_eq!(meta.meta().file_count, 1);
    assert_eq!(meta.skipped_links(), 1);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn edid_selector_placeholder_matrix_collisions_and_partial_fields() {
    for placeholder in [
        None, Some(""), Some("   "), Some("0000"), Some("0-0-0"), Some("----"),
        Some("FFFF"), Some("ffFf"), Some("Unknown"), Some("NONE"), Some("n/a"),
        Some("NA"), Some("null"), Some("0x0"), Some("default"), Some("Serial"),
        Some("123456789"), Some("1234567890"),
    ] {
        assert!(is_placeholder_edid_serial(placeholder), "expected placeholder: {placeholder:?}");
    }
    for real in [Some("SN-123"), Some("F1"), Some("0A0"), Some("CN0X1234")] {
        assert!(!is_placeholder_edid_serial(real), "expected real serial: {real:?}");
    }

    // Duplicate (make, model) + duplicate non-placeholder serial (case-insensitive & trimmed) -> connector fallback.
    let dup1 = mk_output("DP-1", "Dell", "U2723QE", Some(" SN-DUP "));
    let dup2 = mk_output("DP-2", "  dell ", " u2723qe ", Some("sn-dup"));
    let r_dup = dup1.resolve_kdl_selector(&[&dup1, &dup2], OutputIdentityMode::AutoEdid);
    assert_eq!(r_dup, OutputSelectorResolution {
        selector: "DP-1".into(),
        uses_edid: false,
        fallback_reason: Some(EdidFallbackReason::DuplicateModelWithoutSerial),
    });

    // Duplicate model where one monitor has a real serial and the peer has a placeholder serial.
    let uniq = mk_output("DP-1", "Dell", "U2723QE", Some("SN-UNIQUE"));
    let ph = mk_output("DP-2", "dell", "u2723qe", Some("0000"));
    assert_eq!(
        uniq.resolve_kdl_selector(&[&uniq, &ph], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "Dell U2723QE SN-UNIQUE".into(), uses_edid: true, fallback_reason: None }
    );
    assert_eq!(
        ph.resolve_kdl_selector(&[&uniq, &ph], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution {
            selector: "DP-2".into(),
            uses_edid: false,
            fallback_reason: Some(EdidFallbackReason::DuplicateModelWithoutSerial),
        }
    );

    // Partial EDID (make-only, model-only) and whitespace-only missing EDID.
    let make_only = mk_output("DP-3", "Dell", "   ", None);
    assert_eq!(
        make_only.resolve_kdl_selector(&[&make_only], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution {
            selector: "DP-3".into(),
            uses_edid: false,
            fallback_reason: Some(EdidFallbackReason::MissingEdid),
        }
    );
    let model_only = mk_output("DP-4", " ", "U2723QE", Some("SN-9"));
    assert_eq!(
        model_only.resolve_kdl_selector(&[&model_only], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "DP-4".into(), uses_edid: false, fallback_reason: Some(EdidFallbackReason::MissingEdid) }
    );
    let blank_mm = mk_output("HDMI-A-2", "  ", "\t", Some("REAL-SN"));
    assert_eq!(
        blank_mm.resolve_kdl_selector(&[&blank_mm], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution {
            selector: "HDMI-A-2".into(),
            uses_edid: false,
            fallback_reason: Some(EdidFallbackReason::MissingEdid),
        }
    );
}

#[tokio::test]
async fn kdl_comments_keybind_includes_render_modes_and_snapshot_guards() {
    // 1. Active AST nodes preserve titles, escaped text, nested comments and lines.
    let raw_kdl = concat!(
        "binds {\n",
        "    /* outer /* inner\n",
        "       still commented */ end */\n",
        "    Mod+1 hotkey-overlay-title=\"a // b /* c */\" allow-when-locked=true repeat=false cooldown-ms=150 { spawn \"sh\" \"-c\" \"echo \\\"binds { Mod+X { quit; } }\\\"\"; }\n",
        "    Mod+2 hotkey-overlay-title=null repeat=true { spawn r#\"// keep\"#; }\n",
        "}\n",
        "recent-windows {\n",
        "    binds { Alt+Tab { next-window; }; }\n",
        "}\n",
    );
    let extracted = extract_binds_from_kdl(raw_kdl, Path::new("k.kdl")).unwrap();
    assert_eq!(extracted.len(), 3);
    assert_eq!(extracted[0].chord, "Mod+1");
    assert_eq!(extracted[0].line, 4);
    assert_eq!(extracted[0].action, "spawn");
    assert!(search_keybinds(&extracted,"echo").is_empty());
    assert_eq!(extracted[0].title.as_deref(), Some("a // b /* c */"));
    assert!(extracted[0].allow_when_locked);
    assert_eq!(extracted[0].repeat, Some(false));
    assert_eq!(extracted[0].cooldown_ms, Some(150));
    assert_eq!(extracted[1].chord, "Mod+2");
    assert_eq!(extracted[1].title, None);
    assert_eq!(extracted[1].repeat, Some(true));
    assert_eq!(extracted[2].category, "recent-windows");
    assert_eq!(extracted[2].chord, "Alt+Tab");

    // 2. Unsafe or cyclic includes invalidate the inventory instead of silently
    // reporting an incomplete set of shortcuts as available.
    let base = mk_temp_dir("kdl-inc");
    let a_path = base.join("config.kdl");
    let b_path = base.join("b.kdl");
    fs::write(&a_path, "include optional=true \"sub\u{202E}.kdl\"\n").unwrap();
    assert!(parse_niri_keybinds(&a_path).is_err());
    fs::write(&a_path, "include optional=true \"nope.kdl\"\ninclude \"b.kdl\"\nbinds { Mod+A { spawn \"a\"; }; }\n").unwrap();
    fs::write(&b_path, "include \"config.kdl\"\nbinds { Mod+B { spawn \"b\"; }; }\n").unwrap();
    assert!(parse_niri_keybinds(&a_path).is_err());
    fs::write(&b_path, "binds { Mod+B { spawn \"b\"; }; }\n").unwrap();
    let cyc = parse_niri_keybinds(&a_path).unwrap();
    assert_eq!(cyc.len(), 2);
    assert_eq!(search_keybinds(&cyc, "   ").len(), 2);
    assert_eq!(search_keybinds(&cyc, "RECENT").len(), 0);
    assert!(search_keybinds(&cyc, "SPAWN \"B\"").is_empty());
    fs::write(&a_path, "include \"missing-required.kdl\"\n").unwrap();
    assert!(parse_niri_keybinds(&a_path).is_err());

    // 3. render_display_settings_kdl disabled, VRR always-on vs on-demand, and blank selector fallback.
    let rendered = render_display_settings_kdl(&[
        DisplayOutputConfig {
            name: "DP-1".into(), enabled: false, mode: Some("3840x2160@60".into()),
            scale: 1.5, transform: "90".into(), position: Some((10, 20)),
            vrr_enabled: true, vrr_on_demand: true, match_selector: Some("   ".into()),
            identity_mode: OutputIdentityMode::AutoEdid,
        },
        DisplayOutputConfig {
            name: "DP-2".into(), enabled: true, mode: None,
            scale: 1.0, transform: "normal".into(), position: None,
            vrr_enabled: true, vrr_on_demand: false, match_selector: None,
            identity_mode: OutputIdentityMode::Connector,
        },
    ]);
    assert!(rendered.contains("output \"DP-1\" {\n    off\n}"));
    assert!(!rendered.contains("3840x2160@60"));
    assert!(rendered.contains("output \"DP-2\" {\n    scale 1.00\n    transform \"normal\"\n    variable-refresh-rate\n}"));
    assert!(!rendered.contains("on-demand=true"));

    // 4. Snapshot manager: missing root, slug sanitization, invalid restore IDs.
    let niri_dir = base.join("niri");
    let snaps_dir = base.join("snaps");
    fs::create_dir_all(&niri_dir).unwrap();
    fs::write(niri_dir.join("config.kdl"), "binds {}\n").unwrap();
    let mgr = NiriSnapshotManager::new(&niri_dir, &snaps_dir);
    assert!(mgr.backups().unwrap().entries.is_empty());
    let row = mgr.prepare_backup().unwrap().save("!!!").unwrap();
    let meta = row.meta();
    assert!(meta.id.starts_with("snap-") && !meta.id.ends_with('-'));
    assert_eq!(mgr.backups().unwrap().entries.len(), 1);
    for bad_id in ["", "a\\b", "a\0b", ".", ".."] {
        assert!(mgr.inspect_snapshot(bad_id).is_err());
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn edid_selector_partial_make_model_boundary_combinations() {
    let make_real = mk_output("DP-1", "  Dell ", "   ", Some(" SN-M "));
    assert_eq!(
        make_real.resolve_kdl_selector(&[&make_real], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "DP-1".into(), uses_edid: false, fallback_reason: Some(EdidFallbackReason::MissingEdid) }
    );
    let make_ph = mk_output("DP-2", "Dell", "", Some("0000"));
    let make_with_model = mk_output("DP-3", "Dell", "U2723QE", Some("0000"));
    assert_eq!(
        make_ph.resolve_kdl_selector(&[&make_ph, &make_with_model], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "DP-2".into(), uses_edid: false, fallback_reason: Some(EdidFallbackReason::MissingEdid) }
    );
    let model_ph1 = mk_output("DP-4", "", "PG27UCDM", None);
    let model_ph2 = mk_output("DP-5", "  ", " pg27ucdm ", Some("FFFF"));
    assert_eq!(
        model_ph1.resolve_kdl_selector(&[&model_ph1, &model_ph2], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "DP-4".into(), uses_edid: false, fallback_reason: Some(EdidFallbackReason::DuplicateModelWithoutSerial) }
    );
    let missing = mk_output("HDMI-A-1", " ", "", None);
    assert_eq!(
        missing.resolve_kdl_selector(&[&missing], OutputIdentityMode::Connector),
        OutputSelectorResolution { selector: "HDMI-A-1".into(), uses_edid: false, fallback_reason: None }
    );
    assert_eq!(
        make_real.resolve_kdl_selector(&[&make_real, &make_real], OutputIdentityMode::AutoEdid),
        OutputSelectorResolution { selector: "DP-1".into(), uses_edid: false, fallback_reason: Some(EdidFallbackReason::MissingEdid) }
    );
}
