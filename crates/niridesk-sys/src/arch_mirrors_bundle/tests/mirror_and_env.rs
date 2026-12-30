//! Isolated environment drop-in boundaries and symlink rejection. Mirror
//! editor and policy cases live in workspace.rs and niridesk-config.
use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::super::user_env_dropin::{
    UserEnvEntry, curated_user_env_presets, load_user_env_vars_at, parse_user_env_conf,
    render_user_env_conf, save_user_env_vars_at, unquote_systemd_env_value, validate_env_value,
    validate_posix_env_key,
};
use super::super::{MAX_USER_ENV_VALUE_BYTES, MAX_USER_ENV_VARS};
use crate::system_ops::SystemOpsError;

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
    let tmp_guard = PrivateStage::in_runtime("user-env-edge").unwrap();
    let tmp = tmp_guard.path().to_owned();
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
}
