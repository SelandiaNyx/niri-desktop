//! Extended pure-Rust edge-case unit tests for portable `.tar.gz` bundle security:
//! allowlist, anti-Tar-Slip (`..`, absolute, duplicate/alias, excluded hardware/secret files),
//! symlink/hardlink/FIFO rejection, manifest integrity, JSONC checks, and destination guards.
//!
//! - **What this file owns**: Pure-Rust crafted `.tar.gz` tests requiring zero external
//!   `tar` or `niri` binaries.
//! - **Explicitly does NOT own**: Mirrorlist or `61-niridesk-user-env.conf` tests
//!   (`mirror_and_env.rs`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::super::bundle_export::{
    PortableBundleFileMeta, PortableBundleManifest, PortableBundleRoots, PortableFileCategory,
    is_allowlisted_parent_dir, is_portable_bundle_allowlisted,
};
use super::super::bundle_import::{
    import_portable_bundle_transactional_in, normalize_bundle_entry_path,
    preview_portable_bundle_in, validate_tar_entry_specs,
};
use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ENTRIES,
    MAX_BUNDLE_SINGLE_FILE_BYTES, USER_ENV_DROPIN_REL_PATH, safe_tar_path_arg,
};
use super::unique_tmp_dir;
use crate::db::sha256_hex;
use crate::system_ops::{SystemOpsError, current_unix_ms};

fn append_raw_tar_entry<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    raw_path: &str,
    entry_type: tar::EntryType,
    link_name: Option<&str>,
    body: &[u8],
) {
    let mut hdr = tar::Header::new_gnu();
    hdr.set_entry_type(entry_type);
    hdr.set_mode(0o600);
    hdr.set_size(body.len() as u64);
    let name_bytes = raw_path.as_bytes();
    assert!(name_bytes.len() <= 100);
    hdr.as_old_mut().name[..name_bytes.len()].copy_from_slice(name_bytes);
    if let Some(target) = link_name {
        let link_bytes = target.as_bytes();
        assert!(link_bytes.len() <= 100);
        hdr.as_old_mut().linkname[..link_bytes.len()].copy_from_slice(link_bytes);
    }
    hdr.set_cksum();
    builder.append(&hdr, body).unwrap();
}

fn write_raw_tar_gz(path: &Path, entries: &[(&str, tar::EntryType, Option<&str>, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let gz = GzEncoder::new(file, Compression::default());
    let mut builder = tar::Builder::new(gz);
    for &(raw_path, entry_type, link_name, body) in entries {
        append_raw_tar_entry(&mut builder, raw_path, entry_type, link_name, body);
    }
    builder.into_inner().unwrap().finish().unwrap();
}

fn manifest_bytes_for(version: u32, files: &[(&str, PortableFileCategory, &[u8])]) -> Vec<u8> {
    let manifest = PortableBundleManifest {
        format_version: version,
        created_at_ms: current_unix_ms(),
        niridesk_version: "0.2.0".into(),
        files: files
            .iter()
            .map(|&(rel, category, body)| PortableBundleFileMeta {
                archive_path: rel.into(),
                category,
                byte_len: body.len() as u64,
                sha256: sha256_hex(body),
            })
            .collect(),
        excluded_note: String::new(),
    };
    serde_json::to_vec(&manifest).unwrap()
}

fn make_roots(base: &Path) -> PortableBundleRoots {
    PortableBundleRoots {
        niri_dir: base.join("niri"),
        xdg_config_dir: base.join("config"),
        state_dir: base.join("state"),
        backups_root: base.join("state/config-backups"),
    }
}

#[test]
fn bundle_allowlist_parent_dirs_and_safe_tar_path_arg() {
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

    for ok_dir in ["niri", "niri/conf", "niri/conf/binds", "config/environment.d", "state"] {
        assert!(is_allowlisted_parent_dir(ok_dir), "expected parent dir allowed: {ok_dir}");
    }
    for bad_dir in ["", "/", "etc", "niri/conf/extra", "niri/con"] {
        assert!(
            !is_allowlisted_parent_dir(bad_dir),
            "expected parent dir rejected: {bad_dir}"
        );
    }

    assert!(safe_tar_path_arg(Path::new("")).is_err());
    assert!(safe_tar_path_arg(Path::new("-f")).is_err());
    assert!(safe_tar_path_arg(Path::new("--checkpoint=1")).is_err());
    assert!(safe_tar_path_arg(Path::new("/tmp/a\0b")).is_err());
    assert_eq!(
        safe_tar_path_arg(Path::new("/tmp/bundle.tar.gz")).unwrap(),
        "/tmp/bundle.tar.gz"
    );
}

#[test]
fn bundle_normalize_and_validate_tar_entry_specs_edge_matrix() {
    assert_eq!(normalize_bundle_entry_path("./", true).unwrap(), "");
    assert_eq!(normalize_bundle_entry_path("./niri/conf/", true).unwrap(), "niri/conf");
    assert!(normalize_bundle_entry_path("./", false).is_err());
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
        ("niri/config.kdl\n", "-rw-r--r-- 0/0 10 2026-12-26 00:00 niri/config.kdl\n", "missing manifest"),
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

#[tokio::test]
async fn bundle_raw_tar_rejects_traversal_absolute_duplicate_excluded_and_link_types() {
    let tmp = unique_tmp_dir("bundle-raw-tarslip");
    let dst_roots = make_roots(&tmp.join("dst"));
    let body = b"{}";
    let m_bytes = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[("state/appearance.json", PortableFileCategory::NiriDeskState, body)],
    );

    let permission_cases: &[(&str, &str, tar::EntryType, Option<&str>)] = &[
        ("parent-traversal", "niri/../../evil.kdl", tar::EntryType::Regular, None),
        ("absolute-path", "/etc/passwd", tar::EntryType::Regular, None),
        ("backslash", "niri\\config.kdl", tar::EntryType::Regular, None),
        ("symlink", "niri/config.kdl", tar::EntryType::Symlink, Some("/etc/shadow")),
        ("hardlink", "niri/config.kdl", tar::EntryType::Link, Some("niri/conf/input.kdl")),
        ("fifo", "niri/config.kdl", tar::EntryType::Fifo, None),
        ("excluded-dir", "etc/", tar::EntryType::Directory, None),
        ("traversal-dir", "niri/../etc/", tar::EntryType::Directory, None),
        ("excl-monitor", "niri/monitor.kdl", tar::EntryType::Regular, None),
        ("excl-display", "niri/conf/display-settings.kdl", tar::EntryType::Regular, None),
        ("excl-render-guard", "niri/conf/render-guard.kdl", tar::EntryType::Regular, None),
        ("excl-local", "niri/conf/local.kdl", tar::EntryType::Regular, None),
        ("excl-proxy", "config/environment.d/60-niridesk-proxy.conf", tar::EntryType::Regular, None),
        ("excl-shell-db", "state/shell.db", tar::EntryType::Regular, None),
        ("excl-ai-secrets", "state/ai-workspace.json", tar::EntryType::Regular, None),
        ("excl-steam-sess", "state/steam-community-session.json", tar::EntryType::Regular, None),
    ];

    for &(tag, bad_path, entry_type, link_name) in permission_cases {
        let tar_path = tmp.join(format!("{tag}.tar.gz"));
        let payload: &[u8] = if entry_type.is_file() { body } else { &[] };
        write_raw_tar_gz(
            &tar_path,
            &[
                (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &m_bytes),
                (bad_path, entry_type, link_name, payload),
            ],
        );
        let err = preview_portable_bundle_in(&dst_roots, &tar_path)
            .await
            .unwrap_err();
        assert!(
            matches!(err, SystemOpsError::PermissionDenied(_)),
            "expected PermissionDenied for {tag} ({bad_path}), got {err:?}"
        );
    }

    // Exact duplicate and `./` normalized duplicate alias must both fail with Validation.
    for (tag, second_path) in [
        ("dup-exact", "state/appearance.json"),
        ("dup-dotslash-alias", "./state/appearance.json"),
    ] {
        let tar_path = tmp.join(format!("{tag}.tar.gz"));
        write_raw_tar_gz(
            &tar_path,
            &[
                (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &m_bytes),
                ("state/appearance.json", tar::EntryType::Regular, None, body),
                (second_path, tar::EntryType::Regular, None, body),
            ],
        );
        let err = preview_portable_bundle_in(&dst_roots, &tar_path)
            .await
            .unwrap_err();
        assert!(
            matches!(err, SystemOpsError::Validation(ref msg) if msg.contains("duplicate member")),
            "expected duplicate Validation error for {tag}, got {err:?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn bundle_manifest_integrity_jsonc_and_dst_symlink_guards() {
    let tmp = unique_tmp_dir("bundle-manifest-edge");
    let dst_roots = make_roots(&tmp.join("dst"));
    let ok_json = br#"{"preset_id":"ok"}"#;
    let ok_env = b"EDITOR=nvim\n";

    // 1. Unsupported format version.
    let bad_ver_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION + 98,
        &[("state/appearance.json", PortableFileCategory::NiriDeskState, ok_json)],
    );
    let bad_ver_tar = tmp.join("bad-ver.tar.gz");
    write_raw_tar_gz(
        &bad_ver_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &bad_ver_m),
            ("state/appearance.json", tar::EntryType::Regular, None, ok_json),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_ver_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("unsupported portable bundle version")
    ));

    // 2. Missing manifest & manifest-only archive.
    let no_manifest_tar = tmp.join("no-manifest.tar.gz");
    write_raw_tar_gz(
        &no_manifest_tar,
        &[("state/appearance.json", tar::EntryType::Regular, None, ok_json)],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &no_manifest_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing niridesk-bundle.json")
    ));

    let empty_m = manifest_bytes_for(BUNDLE_FORMAT_VERSION, &[]);
    let manifest_only_tar = tmp.join("manifest-only.tar.gz");
    write_raw_tar_gz(
        &manifest_only_tar,
        &[(BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &empty_m)],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &manifest_only_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("zero portable configuration files")
    ));

    // 3. Orphan manifest entry (declared in manifest, absent from tar).
    let orphan_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[
            ("state/appearance.json", PortableFileCategory::NiriDeskState, ok_json),
            ("state/language.json", PortableFileCategory::NiriDeskState, ok_json),
        ],
    );
    let orphan_tar = tmp.join("orphan.tar.gz");
    write_raw_tar_gz(
        &orphan_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &orphan_m),
            ("state/appearance.json", tar::EntryType::Regular, None, ok_json),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &orphan_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing from archive payload")
    ));

    // 4. Unlisted archive member (present in tar, absent from manifest).
    let partial_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[("state/appearance.json", PortableFileCategory::NiriDeskState, ok_json)],
    );
    let unlisted_tar = tmp.join("unlisted.tar.gz");
    write_raw_tar_gz(
        &unlisted_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &partial_m),
            ("state/appearance.json", tar::EntryType::Regular, None, ok_json),
            ("state/language.json", tar::EntryType::Regular, None, ok_json),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &unlisted_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing from manifest.files")
    ));

    // 5. Same byte length, mismatched SHA-256.
    let bad_sha_body = br#"{"preset_id":"xx"}"#;
    assert_eq!(bad_sha_body.len(), ok_json.len());
    let bad_sha_tar = tmp.join("bad-sha.tar.gz");
    write_raw_tar_gz(
        &bad_sha_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &partial_m),
            ("state/appearance.json", tar::EntryType::Regular, None, bad_sha_body),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_sha_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("SHA-256 checksum mismatch")
    ));

    // 6. Invalid JSON & valid/invalid JSONC.
    let bad_json = b"{not-json";
    let bad_json_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[("state/appearance.json", PortableFileCategory::NiriDeskState, bad_json)],
    );
    let bad_json_tar = tmp.join("bad-json.tar.gz");
    write_raw_tar_gz(
        &bad_json_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &bad_json_m),
            ("state/appearance.json", tar::EntryType::Regular, None, bad_json),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_json_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("invalid JSON")
    ));

    let good_jsonc = b"// Zed comment\n{\"editor\": \"nvim\"}\n";
    let good_jsonc_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[("config/zed/settings.json", PortableFileCategory::DesktopConfig, good_jsonc)],
    );
    let good_jsonc_tar = tmp.join("good-jsonc.tar.gz");
    write_raw_tar_gz(
        &good_jsonc_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &good_jsonc_m),
            ("config/zed/settings.json", tar::EntryType::Regular, None, good_jsonc),
        ],
    );
    assert!(preview_portable_bundle_in(&dst_roots, &good_jsonc_tar).await.is_ok());

    let bad_jsonc = b"// Zed comment\n{\"editor\": \n";
    let bad_jsonc_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[("config/zed/settings.json", PortableFileCategory::DesktopConfig, bad_jsonc)],
    );
    let bad_jsonc_tar = tmp.join("bad-jsonc.tar.gz");
    write_raw_tar_gz(
        &bad_jsonc_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &bad_jsonc_m),
            ("config/zed/settings.json", tar::EntryType::Regular, None, bad_jsonc),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_jsonc_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("invalid JSONC")
    ));

    // 7. Import rejects symlinked target file and symlinked parent dir, and sets 0o600 on clean env import.
    let valid_env_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION,
        &[
            ("state/appearance.json", PortableFileCategory::NiriDeskState, ok_json),
            (
                "config/environment.d/61-niridesk-user-env.conf",
                PortableFileCategory::DesktopConfig,
                ok_env,
            ),
        ],
    );
    let valid_tar = tmp.join("valid-env.tar.gz");
    write_raw_tar_gz(
        &valid_tar,
        &[
            (BUNDLE_MANIFEST_FILENAME, tar::EntryType::Regular, None, &valid_env_m),
            ("state/appearance.json", tar::EntryType::Regular, None, ok_json),
            (
                "config/environment.d/61-niridesk-user-env.conf",
                tar::EntryType::Regular,
                None,
                ok_env,
            ),
        ],
    );

    let sym_file_roots = make_roots(&tmp.join("dst-sym-file"));
    let outside_target = tmp.join("outside-target.json");
    fs::create_dir_all(&sym_file_roots.state_dir).unwrap();
    fs::write(&outside_target, "keep-me").unwrap();
    std::os::unix::fs::symlink(
        &outside_target,
        sym_file_roots.state_dir.join("appearance.json"),
    )
    .unwrap();
    assert!(matches!(
        import_portable_bundle_transactional_in(&sym_file_roots, &valid_tar).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert_eq!(fs::read_to_string(&outside_target).unwrap(), "keep-me");

    let sym_dir_roots = make_roots(&tmp.join("dst-sym-dir"));
    let outside_env_dir = tmp.join("outside-env-dir");
    fs::create_dir_all(&sym_dir_roots.xdg_config_dir).unwrap();
    fs::create_dir_all(&outside_env_dir).unwrap();
    std::os::unix::fs::symlink(
        &outside_env_dir,
        sym_dir_roots.xdg_config_dir.join("environment.d"),
    )
    .unwrap();
    assert!(matches!(
        import_portable_bundle_transactional_in(&sym_dir_roots, &valid_tar).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(!outside_env_dir.join("61-niridesk-user-env.conf").exists());

    let clean_roots = make_roots(&tmp.join("dst-clean"));
    let outcome = import_portable_bundle_transactional_in(&clean_roots, &valid_tar)
        .await
        .unwrap();
    assert_eq!(outcome.imported_files.len(), 2);
    let env_out = clean_roots.xdg_config_dir.join(USER_ENV_DROPIN_REL_PATH);
    let env_mode = fs::metadata(&env_out).unwrap().permissions().mode() & 0o777;
    assert_eq!(env_mode, 0o600);
    let state_out = clean_roots.state_dir.join("appearance.json");
    let state_mode = fs::metadata(&state_out).unwrap().permissions().mode() & 0o777;
    assert_eq!(state_mode, 0o600);

    let _ = fs::remove_dir_all(&tmp);
}
