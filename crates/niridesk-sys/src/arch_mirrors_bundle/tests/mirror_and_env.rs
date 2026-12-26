//! Extended pure-Rust edge-case unit tests for Arch mirrorlist parsing/rendering
//! and isolated `environment.d/61-niridesk-user-env.conf` validation (`0o600`).
//!
//! - **What this file owns**: Boundary and adversarial coverage for CRLF/comment/dedup
//!   mirrorlist round-trips, zero-enabled refusal, IPv6/port URL checks, Polkit staged
//!   file guards, and `61-niridesk-user-env.conf` POSIX key/value and symlink guards.
//! - **Explicitly does NOT own**: `.tar.gz` bundle tests (`bundle_guards.rs`) or live probing.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::super::mirrorlist::{
    ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus, build_mirror_probe_urls,
    build_mirrorlist_polkit_args, parse_mirrorlist, prepare_mirrorlist_save_in,
    probe_pacman_mirrorlist_at, render_mirrorlist, sort_mirrors_fastest_first,
    validate_mirror_url,
};
use super::super::user_env_dropin::{
    UserEnvEntry, curated_user_env_presets, load_user_env_vars_at, parse_user_env_conf,
    render_user_env_conf, save_user_env_vars_at, unquote_systemd_env_value, validate_env_value,
    validate_posix_env_key,
};
use super::super::{MAX_USER_ENV_VALUE_BYTES, MAX_USER_ENV_VARS};
use super::unique_tmp_dir;
use crate::system_ops::SystemOpsError;

fn make_mirror(
    id: usize,
    url: &str,
    enabled: bool,
    region: Option<&str>,
    comment: Option<&str>,
    status: MirrorProbeStatus,
    rtt_ms: Option<u64>,
) -> ArchMirrorEntry {
    ArchMirrorEntry {
        id,
        url: url.into(),
        enabled,
        region_header: region.map(str::to_string),
        comment_header: comment.map(str::to_string),
        rtt_ms,
        probe_status: status,
        probe_detail: None,
    }
}

#[test]
fn mirrorlist_crlf_indentation_inline_comments_and_non_mirror_lines() {
    let raw = concat!(
        "## Arch Linux repository mirrorlist\r\n",
        "## Generated on 2026-12-26\r\n",
        "## ====================================\r\n",
        "## Japan\r\n",
        "# Orphan note before blank line\r\n",
        "\r\n",
        "  # Server = https://mirror-a.example.org/arch/$repo/os/$arch # fast\r\n",
        "####\r\n",
        "#ServerName = https://ignored.example.org/arch/$repo/os/$arch\r\n",
        "Server = ftp://ignored-scheme.example.org/arch/$repo/os/$arch\r\n",
        "# Attached note\r\n",
        "Server=https://mirror-b.example.org/arch/$repo/os/$arch # inline-b\r\n",
    );

    let doc = parse_mirrorlist(raw);
    assert!(doc.source_exists);
    assert_eq!(doc.entries.len(), 2);
    assert_eq!(doc.raw_lines.len(), doc.line_mirror_ids.len());
    assert!(doc.raw_lines.iter().all(|l| !l.ends_with('\r')));

    assert!(!doc.entries[0].enabled);
    assert_eq!(doc.entries[0].region_header.as_deref(), Some("Japan"));
    // Blank line cleared the orphan comment, so inline `# fast` becomes comment_header.
    assert_eq!(doc.entries[0].comment_header.as_deref(), Some("fast"));

    assert!(doc.entries[1].enabled);
    assert_eq!(doc.entries[1].region_header.as_deref(), Some("Japan"));
    // Pending comment takes precedence over inline comment during parse.
    assert_eq!(doc.entries[1].comment_header.as_deref(), Some("Attached note"));

    // Non-mirror lines keep None in line_mirror_ids.
    assert_eq!(doc.line_mirror_ids[8], None);
    assert_eq!(doc.line_mirror_ids[9], None);

    // Same-order toggle keeps original headers, non-mirror lines, and inline comments verbatim.
    let mut toggled = doc.entries.clone();
    toggled[0].enabled = true;
    toggled[1].enabled = false;
    let rendered = render_mirrorlist(&doc, &toggled).unwrap();
    assert!(!rendered.contains('\r'));
    assert!(rendered.contains("Server = https://mirror-a.example.org/arch/$repo/os/$arch # fast\n"));
    assert!(
        rendered.contains("#Server = https://mirror-b.example.org/arch/$repo/os/$arch # inline-b\n")
    );
    assert!(rendered.contains("# Orphan note before blank line\n"));
    assert!(rendered.contains("#ServerName = https://ignored.example.org/arch/$repo/os/$arch\n"));

    let tmp = unique_tmp_dir("mirror-probe-at");
    let missing = tmp.join("missing.mirrorlist");
    let missing_doc = probe_pacman_mirrorlist_at(&missing);
    assert!(!missing_doc.source_exists);
    assert!(missing_doc.entries.is_empty());

    let present = tmp.join("present.mirrorlist");
    fs::write(&present, raw).unwrap();
    let present_doc = probe_pacman_mirrorlist_at(&present);
    assert!(present_doc.source_exists);
    assert_eq!(present_doc.entries.len(), 2);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn mirrorlist_url_validation_ipv6_ports_length_and_probe_url_variants() {
    assert_eq!(
        validate_mirror_url("  HTTPS://Mirrors.Example.Org/arch/$repo/os/$arch  ").unwrap(),
        "https://Mirrors.Example.Org/arch/$repo/os/$arch"
    );
    assert_eq!(
        validate_mirror_url("https://[::1]:8443/arch/$repo/os/$arch").unwrap(),
        "https://[::1]:8443/arch/$repo/os/$arch"
    );
    assert!(validate_mirror_url("https://[::]:8443/arch/$repo/os/$arch").is_err());
    assert_eq!(
        validate_mirror_url("https://mirrors.example.org:8080/arch/$repo/os/$arch").unwrap(),
        "https://mirrors.example.org:8080/arch/$repo/os/$arch"
    );

    let prefix = "https://a.org/";
    let exact_512 = format!("{prefix}{}", "p".repeat(512 - prefix.len()));
    let over_513 = format!("{prefix}{}", "p".repeat(513 - prefix.len()));
    assert!(validate_mirror_url(&exact_512).is_ok());
    assert!(validate_mirror_url(&over_513).is_err());

    for bad_url in [
        "",
        "   ",
        "-https://mirrors.example.org/$repo/os/$arch",
        "https://",
        "https:///arch",
        "https://.example.org/arch",
        "https://example.org./arch",
        "https://[::1/arch",
        "https://[not::v6]/arch",
        "https://[::1]:0/arch",
        "https://[::1]:65536/arch",
        "https://[::1]:+443/arch",
        "https://mirrors.example.org:0/arch",
        "https://mirrors.example.org:65536/arch",
        "https://mirrors.example.org:abc/arch",
        "https://mirrors.example.org/arch|cat",
        "https://mirrors.example.org/arch`id`",
        "https://mirrors.example.org/arch#frag",
        "https://mirrors.example.org/arch\\win",
        "https://mirrors.example.org/arch\nnext",
    ] {
        assert!(
            validate_mirror_url(bad_url).is_err(),
            "expected validate_mirror_url to reject {bad_url:?}"
        );
    }

    let (p1, r1) =
        build_mirror_probe_urls("http://127.0.0.1:8080/arch/$repo/os/$arch/").unwrap();
    assert_eq!(p1, "http://127.0.0.1:8080/arch/core/os/x86_64/core.db");
    assert_eq!(r1, "http://127.0.0.1:8080/");

    let (p2, r2) =
        build_mirror_probe_urls("https://mirrors.example.org/arch/$repo/os/$arch/core.db")
            .unwrap();
    assert_eq!(p2, "https://mirrors.example.org/arch/core/os/x86_64/core.db");
    assert_eq!(r2, "https://mirrors.example.org/");

    let (p3, _) = build_mirror_probe_urls("https://mirrors.example.org/arch/").unwrap();
    assert_eq!(p3, "https://mirrors.example.org/arch/core/os/x86_64/core.db");

    let (p4, _) =
        build_mirror_probe_urls("https://mirrors.example.org/arch/core/os/x86_64/core.db")
            .unwrap();
    assert_eq!(p4, "https://mirrors.example.org/arch/core/os/x86_64/core.db");
}

#[test]
fn mirrorlist_sort_tiers_dedup_zero_enabled_refusal_and_polkit_mode_guard() {
    let mut list = vec![
        make_mirror(5, "https://unreach.example/$repo/os/$arch", false, None, None, MirrorProbeStatus::Unreachable, None),
        make_mirror(4, "https://reach-none.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Reachable, None),
        make_mirror(3, "https://timeout.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Timeout, None),
        make_mirror(2, "https://untested-off.example/$repo/os/$arch", false, None, None, MirrorProbeStatus::Untested, None),
        make_mirror(6, "https://untested-on-late.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Untested, None),
        make_mirror(1, "https://untested-on-early.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Untested, None),
        make_mirror(0, "https://slow.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Reachable, Some(50)),
        make_mirror(7, "https://fast.example/$repo/os/$arch", true, None, None, MirrorProbeStatus::Reachable, Some(10)),
    ];
    sort_mirrors_fastest_first(&mut list);
    let ordered_ids: Vec<usize> = list.iter().map(|e| e.id).collect();
    assert_eq!(ordered_ids, vec![7, 0, 1, 6, 2, 3, 4, 5]);

    let empty_doc = ArchMirrorlistDocument::default();
    assert!(matches!(
        render_mirrorlist(&empty_doc, &[]),
        Err(SystemOpsError::Validation(_))
    ));

    // Case-insensitive duplicate keeps the FIRST entry; if that entry is disabled, save is refused.
    let dup_first_disabled = vec![
        make_mirror(0, "https://MIRROR.example.org/$repo/os/$arch", false, None, None, MirrorProbeStatus::Untested, None),
        make_mirror(1, "https://mirror.example.org/$repo/os/$arch", true, None, None, MirrorProbeStatus::Untested, None),
    ];
    assert!(matches!(
        render_mirrorlist(&empty_doc, &dup_first_disabled),
        Err(SystemOpsError::Validation(ref msg)) if msg.contains("zero enabled mirrors")
    ));

    // Reordered render with empty doc emits default banner and collapses adjacent regions.
    let grouped = vec![
        make_mirror(0, "https://m1.example.org/$repo/os/$arch", true, Some("Europe"), None, MirrorProbeStatus::Untested, None),
        make_mirror(1, "https://m2.example.org/$repo/os/$arch", true, Some("Europe"), None, MirrorProbeStatus::Untested, None),
    ];
    let rendered = render_mirrorlist(&empty_doc, &grouped).unwrap();
    assert!(rendered.starts_with("# Managed by NiriDesk Studio"));
    assert_eq!(rendered.matches("## Europe\n").count(), 1);

    let invalid_entry = vec![make_mirror(0, "ftp://bad.example.org/arch", true, None, None, MirrorProbeStatus::Untested, None)];
    assert!(render_mirrorlist(&empty_doc, &invalid_entry).is_err());

    let tmp = unique_tmp_dir("mirror-prep-edge");
    let mirror_path = tmp.join("mirrorlist");
    let bak_root = tmp.join("backups");
    let (bak_none, _) = prepare_mirrorlist_save_in(&mirror_path, &bak_root, &empty_doc, &grouped).unwrap();
    assert!(bak_none.is_none());

    fs::write(&mirror_path, "Server = https://orig.example.org/$repo/os/$arch\n").unwrap();
    let all_off = vec![make_mirror(0, "https://orig.example.org/$repo/os/$arch", false, None, None, MirrorProbeStatus::Untested, None)];
    assert!(matches!(
        prepare_mirrorlist_save_in(&mirror_path, &bak_root, &empty_doc, &all_off),
        Err(SystemOpsError::Validation(_))
    ));
    assert!(!bak_root.exists());

    // Polkit staged file guard rejects non-0600 files and symlinks.
    let bad_mode = tmp.join("staged-644");
    fs::write(&bad_mode, "Server = https://orig.example.org/$repo/os/$arch\n").unwrap();
    fs::set_permissions(&bad_mode, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        build_mirrorlist_polkit_args(&bad_mode),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let sym_staged = tmp.join("staged-sym");
    std::os::unix::fs::symlink(&bad_mode, &sym_staged).unwrap();
    assert!(matches!(
        build_mirrorlist_polkit_args(&sym_staged),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn user_env_key_value_boundaries_quoting_roundtrip_and_presets() {
    assert_eq!(validate_posix_env_key("A").unwrap(), "A");
    assert_eq!(validate_posix_env_key("_").unwrap(), "_");
    assert_eq!(validate_posix_env_key("  FOO_2  ").unwrap(), "FOO_2");
    assert!(validate_posix_env_key(&"A".repeat(64)).is_ok());

    for bad_key in ["", "   ", "2VAR", "FOO-BAR", "FOO.BAR", "FOO=BAR", "FOO BAR"] {
        assert!(
            validate_posix_env_key(bad_key).is_err(),
            "expected validate_posix_env_key to reject {bad_key:?}"
        );
    }
    assert!(validate_posix_env_key(&"A".repeat(65)).is_err());

    assert_eq!(validate_env_value("  nvim  ").unwrap(), "nvim");
    assert!(validate_env_value(&"v".repeat(MAX_USER_ENV_VALUE_BYTES)).is_ok());
    assert!(validate_env_value(&"v".repeat(MAX_USER_ENV_VALUE_BYTES + 1)).is_err());
    for bad_val in [
        "nvim\n",
        "a\rb",
        "a\tb",
        "a\x1bb",
        "a\x07b",
        "a\0b",
        "a\u{202E}b",
        "a\u{200B}b",
    ] {
        assert!(
            validate_env_value(bad_val).is_err(),
            "expected validate_env_value to reject {bad_val:?}"
        );
    }

    assert_eq!(unquote_systemd_env_value(r#""a\"b\\c""#), "a\"b\\c");
    assert_eq!(unquote_systemd_env_value(r"'a\b'"), r"a\b");
    assert_eq!(unquote_systemd_env_value("  plain  "), "plain");

    let special_entries = vec![
        UserEnvEntry {
            key: "QUOTE_TEST".into(),
            value: r#"hello "world" # 'note' \ $HOME"#.into(),
        },
        UserEnvEntry {
            key: "HASH_TEST".into(),
            value: "foo#bar".into(),
        },
    ];
    let rendered = render_user_env_conf(&special_entries).unwrap();
    assert!(rendered.contains("# Completely isolated from 60-niridesk-proxy.conf."));
    assert_eq!(parse_user_env_conf(&rendered), special_entries);

    let messy = concat!(
        "\n",
        "# comment\n",
        "NO_EQUALS\n",
        "lower=bad\n",
        "EMPTY=   \n",
        "DUP=first\n",
        "DUP=second\n",
        "OK=value\n",
    );
    assert_eq!(
        parse_user_env_conf(messy),
        vec![
            UserEnvEntry { key: "DUP".into(), value: "first".into() },
            UserEnvEntry { key: "OK".into(), value: "value".into() },
        ]
    );

    // Count ceiling and trimmed duplicate rejection.
    let max_entries: Vec<UserEnvEntry> = (0..MAX_USER_ENV_VARS)
        .map(|i| UserEnvEntry {
            key: format!("VAR_{i}"),
            value: "1".into(),
        })
        .collect();
    assert!(render_user_env_conf(&max_entries).is_ok());
    let mut over_entries = max_entries;
    over_entries.push(UserEnvEntry {
        key: "VAR_OVER".into(),
        value: "1".into(),
    });
    assert!(matches!(
        render_user_env_conf(&over_entries),
        Err(SystemOpsError::Validation(_))
    ));
    let trimmed_dups = vec![
        UserEnvEntry { key: "FOO".into(), value: "1".into() },
        UserEnvEntry { key: " FOO ".into(), value: "2".into() },
    ];
    assert!(matches!(
        render_user_env_conf(&trimmed_dups),
        Err(SystemOpsError::Validation(ref msg)) if msg.contains("duplicate environment variable")
    ));

    let presets = curated_user_env_presets();
    assert!(!presets.is_empty());
    for preset in presets {
        assert!(validate_posix_env_key(preset.key).is_ok());
        assert!(validate_env_value(preset.suggested_value).is_ok());
    }
}

#[test]
fn user_env_0600_overwrite_symlink_parent_and_invalid_save_preservation() {
    let tmp = unique_tmp_dir("user-env-edge");
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    let user_file = env_dir.join("61-niridesk-user-env.conf");

    assert!(load_user_env_vars_at(&user_file).unwrap().is_empty());
    save_user_env_vars_at(&user_file, &[]).unwrap();

    // Symlinked file rejected on load.
    let real_file = tmp.join("real.conf");
    fs::write(&real_file, "EDITOR=vim\n").unwrap();
    let sym_file = env_dir.join("sym-load.conf");
    std::os::unix::fs::symlink(&real_file, &sym_file).unwrap();
    assert!(matches!(
        load_user_env_vars_at(&sym_file),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Symlinked parent directory rejected on save without writing outside.
    let outside_dir = tmp.join("outside-env");
    fs::create_dir_all(&outside_dir).unwrap();
    let sym_parent = tmp.join("sym-environment.d");
    std::os::unix::fs::symlink(&outside_dir, &sym_parent).unwrap();
    let inside_sym_parent = sym_parent.join("61-niridesk-user-env.conf");
    let valid = vec![UserEnvEntry {
        key: "EDITOR".into(),
        value: "nvim".into(),
    }];
    assert!(matches!(
        save_user_env_vars_at(&inside_sym_parent, &valid),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(!outside_dir.join("61-niridesk-user-env.conf").exists());

    // Overwriting an existing 0o644 file enforces strict 0o600 permissions.
    fs::write(&user_file, "OLD=1\n").unwrap();
    fs::set_permissions(&user_file, fs::Permissions::from_mode(0o644)).unwrap();
    save_user_env_vars_at(&user_file, &valid).unwrap();
    let mode = fs::metadata(&user_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let saved_before = fs::read_to_string(&user_file).unwrap();

    // Invalid save fails without clobbering existing valid file.
    let invalid = vec![UserEnvEntry {
        key: "BAD".into(),
        value: "line1\nline2".into(),
    }];
    assert!(matches!(
        save_user_env_vars_at(&user_file, &invalid),
        Err(SystemOpsError::Validation(_))
    ));
    assert_eq!(fs::read_to_string(&user_file).unwrap(), saved_before);
    let _ = fs::remove_dir_all(&tmp);
}
