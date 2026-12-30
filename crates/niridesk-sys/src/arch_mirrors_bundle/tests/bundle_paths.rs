//! Strict legacy names, destination safety, and textual listing diagnostics.
//! The real archive reader and its raw-header tests live separately.

use crate::fs_safe::transaction::PrivateStage;
use super::super::{
    MAX_BUNDLE_ENTRIES, MAX_BUNDLE_SINGLE_FILE_BYTES, SystemOpsError,
    bundle_export::{
        PortableFileCategory, is_allowlisted_parent_dir, is_portable_bundle_allowlisted,
    },
    bundle_import::{normalize_bundle_entry_path, validate_tar_entry_specs},
};
use std::path::Path;

#[test]
fn bundle_allowlist_parent_dirs_and_secure_export_paths() {
    assert_eq!(
        is_portable_bundle_allowlisted("niri/config.kdl"),
        Some(PortableFileCategory::NiriConfig)
    );
    assert_eq!(
        is_portable_bundle_allowlisted("config/environment.d/61-niridesk-user-env.conf"),
        Some(PortableFileCategory::DesktopConfig)
    );
    assert_eq!(
        is_portable_bundle_allowlisted("state/appearance.json"),
        Some(PortableFileCategory::NiriDeskState)
    );

    for excluded in [
        "niri/monitor.kdl",
        "niri/conf/display-settings.kdl",
        "niri/conf/render-guard.kdl",
        "niri/conf/local.kdl",
        "niri/conf/xe-vrr-matches.conf",
        "config/environment.d/60-niridesk-proxy.conf",
        "state/shell.db",
        "state/state.db",
        "state/ai-workspace.json",
        "state/steam-community-session.json",
        "/etc/passwd",
        "etc/pacman.d/mirrorlist",
    ] {
        assert_eq!(
            is_portable_bundle_allowlisted(excluded),
            None,
            "excluded path unexpectedly allowlisted: {excluded}"
        );
    }

    for ok_dir in [
        "niri",
        "niri/conf",
        "niri/conf/binds",
        "config/environment.d",
        "state",
    ] {
        assert!(
            is_allowlisted_parent_dir(ok_dir),
            "expected parent dir allowed: {ok_dir}"
        );
    }
    for bad_dir in ["", "/", "etc", "niri/conf/extra", "niri/con"] {
        assert!(
            !is_allowlisted_parent_dir(bad_dir),
            "expected parent dir rejected: {bad_dir}"
        );
    }

    use super::super::bundle_export::Destination;
    for path in [
        "",
        "-f",
        "--checkpoint=1",
        "/tmp/a\0b",
        "/tmp/--checkpoint.tgz",
        "some.tar.gz",
    ] {
        assert!(Destination::new(Path::new(path)).is_err());
    }
    let temp_guard = PrivateStage::in_runtime("destination").unwrap();
    let temp = temp_guard.path().to_owned();
    assert!(Destination::new(&temp.join("new $' &.tar.gz")).is_ok());
}

#[test]
fn bundle_normalize_and_validate_tar_entry_specs_edge_matrix() {
    assert_eq!(normalize_bundle_entry_path("./", true).unwrap(), "");
    assert_eq!(
        normalize_bundle_entry_path("./niri/conf/", true).unwrap(),
        "niri/conf"
    );
    assert!(normalize_bundle_entry_path("./", false).is_err());
    for dir in ["/", "//", "././", "niri//", "./niri//", ""] {
        assert!(normalize_bundle_entry_path(dir, true).is_err());
    }
    assert!(normalize_bundle_entry_path("", false).is_err());

    for bad_path in [
        "../evil.kdl",
        "niri/../config.kdl",
        "niri/conf/..",
        "/etc/passwd",
        "//niri/config.kdl",
        "niri//config.kdl",
        "niri\\config.kdl",
        "niri/config\0.kdl",
        "niri/config\n.kdl",
        "niri/config\t.kdl",
        "niri/.",
        "./niri/./config.kdl",
    ] {
        assert!(
            normalize_bundle_entry_path(bad_path, false).is_err(),
            "expected normalize_bundle_entry_path to reject {bad_path:?}"
        );
    }

    let ok_tzf = "niri/\nniri/conf/\nniridesk-bundle.json\nniri/config.kdl\n";
    let ok_tzvf = concat!(
        "drwxr-xr-x 0/0 0 2026-12-26 00:00 niri/\n",
        "drwxr-xr-x 0/0 0 2026-12-26 00:00 niri/conf/\n",
        "-rw-r--r-- 0/0 120 2026-12-26 00:00 niridesk-bundle.json\n",
        "-rw-r--r-- 0/0 42 2026-12-26 00:00 niri/config.kdl\n",
    );
    let parsed = validate_tar_entry_specs(ok_tzf, ok_tzvf).unwrap();
    assert_eq!(parsed, vec![("niri/config.kdl".to_string(), 42)]);

    // Oversized total uncompressed bytes across multiple allowlisted files (9 * 4 MiB = 36 MiB).
    let nine_names = [
        "niri/config.kdl",
        "niri/conf/input.kdl",
        "niri/conf/layout.kdl",
        "niri/conf/windows.kdl",
        "niri/conf/workspaces.kdl",
        "niri/conf/binds.kdl",
        "niri/conf/appearance.kdl",
        "niri/conf/animations.kdl",
        "niri/conf/language.kdl",
    ];
    let mut big_tzf = String::from("niridesk-bundle.json\n");
    let mut big_tzvf = String::from("-rw-r--r-- 0/0 100 2026-12-26 00:00 niridesk-bundle.json\n");
    for name in nine_names {
        big_tzf.push_str(name);
        big_tzf.push('\n');
        big_tzvf.push_str(&format!(
            "-rw-r--r-- 0/0 {MAX_BUNDLE_SINGLE_FILE_BYTES} 2026-12-26 00:00 {name}\n"
        ));
    }
    assert!(matches!(
        validate_tar_entry_specs(&big_tzf, &big_tzvf),
        Err(SystemOpsError::Validation(_))
    ));

    let mut too_many_tzf = String::new();
    let mut too_many_tzvf = String::new();
    for i in 0..=MAX_BUNDLE_ENTRIES {
        let line = format!("niri/f{i}.kdl");
        too_many_tzf.push_str(&line);
        too_many_tzf.push('\n');
        too_many_tzvf.push_str(&format!("-rw-r--r-- 0/0 1 2026-12-26 00:00 {line}\n"));
    }
    assert!(matches!(
        validate_tar_entry_specs(&too_many_tzf, &too_many_tzvf),
        Err(SystemOpsError::Validation(_))
    ));

    let m_tzf = "niridesk-bundle.json\n";
    let m_tzvf = "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n";
    let rejection_cases = [
        ("", "", "empty"),
        (
            "niri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/config.kdl\n",
            "missing manifest",
        ),
        (m_tzf, m_tzvf, "manifest only"),
        (
            "niridesk-bundle.json\nniri/config.kdl\nniri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/config.kdl\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/config.kdl\n",
            "duplicate file",
        ),
        (
            "niridesk-bundle.json\n./niri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 ./niri/config.kdl\n",
            "leading dot-slash",
        ),
        (
            "niridesk-bundle.json\nniri\\config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri\\config.kdl\n",
            "backslash",
        ),
        (
            "niridesk-bundle.json\nniri//config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri//config.kdl\n",
            "empty segment",
        ),
        (
            "niridesk-bundle.json\nniri/hard.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\nhrw-r--r-- 0/0 0 2026-12-26 00:00 niri/hard.kdl link to niri/config.kdl\n",
            "hardlink",
        ),
        (
            "niridesk-bundle.json\nniri/fifo\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\nprw-r--r-- 0/0 0 2026-12-26 00:00 niri/fifo\n",
            "fifo",
        ),
        (
            "niridesk-bundle.json\nniri/chr\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\ncrw-r--r-- 0/0 0 2026-12-26 00:00 niri/chr\n",
            "char device",
        ),
        (
            "niridesk-bundle.json\netc/\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\ndrwxr-xr-x 0/0 0 2026-12-26 00:00 etc/\n",
            "non-allowlisted dir",
        ),
        (
            "niridesk-bundle.json\nniri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/config.kdl -> /etc/passwd\n",
            "verbose symlink tail mismatch",
        ),
        (
            "niridesk-bundle.json\nniri/conf/display-settings.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/conf/display-settings.kdl\n",
            "excluded display-settings.kdl",
        ),
        (
            "niridesk-bundle.json\nniri/conf/render-guard.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/conf/render-guard.kdl\n",
            "excluded render-guard.kdl",
        ),
        (
            "niridesk-bundle.json\nconfig/environment.d/60-niridesk-proxy.conf\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 config/environment.d/60-niridesk-proxy.conf\n",
            "excluded proxy config",
        ),
        (
            "niridesk-bundle.json\nstate/ai-workspace.json\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00 state/ai-workspace.json\n",
            "excluded ai-workspace.json",
        ),
        (
            "niridesk-bundle.json\nniri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 notanumber 2026-12-26 00:00 niri/config.kdl\n",
            "non-numeric size",
        ),
        (
            "niridesk-bundle.json\nniri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10\n",
            "missing verbose columns",
        ),
        (
            "niridesk-bundle.json\nniri/config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-26 00:00\n",
            "line mismatch",
        ),
    ];
    for (tzf, tzvf, label) in rejection_cases {
        assert!(
            validate_tar_entry_specs(tzf, tzvf).is_err(),
            "expected validate_tar_entry_specs to reject {label}"
        );
    }

    let oversized_single = MAX_BUNDLE_SINGLE_FILE_BYTES + 1;
    let big_single_tzvf = format!(
        "-rw-r--r-- 0/0 10 2026-12-26 00:00 niridesk-bundle.json\n-rw-r--r-- 0/0 {oversized_single} 2026-12-26 00:00 niri/config.kdl\n"
    );
    assert!(matches!(
        validate_tar_entry_specs("niridesk-bundle.json\nniri/config.kdl\n", &big_single_tzvf),
        Err(SystemOpsError::Validation(_))
    ));
}
