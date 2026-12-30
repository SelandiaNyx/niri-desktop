//! Extended pure-Rust edge-case unit tests for portable `.tar.gz` bundle security:
//! allowlist, anti-Tar-Slip (`..`, absolute, duplicate/alias, excluded hardware/secret files),
//! symlink/hardlink/FIFO rejection, manifest integrity, JSONC checks, and destination guards.
//!
//! - **What this file owns**: Pure-Rust crafted `.tar.gz` tests requiring zero external
//!   `tar` or `niri` binaries.
//! - **Explicitly does NOT own**: Mirrorlist or `61-niridesk-user-env.conf` tests
//!   (`mirror_and_env.rs`).

use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::super::bundle_export::{
    PortableBundleFileMeta, PortableBundleManifest, PortableBundleRoots, PortableFileCategory,
};
use super::super::bundle_import::preview_portable_bundle_in;
use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, PortableBundleStatus as Status,
    PortableScope as Scope, USER_ENV_DROPIN_REL_PATH,
};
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
    }
}

#[tokio::test]
async fn bundle_raw_tar_rejects_traversal_absolute_duplicate_excluded_and_link_types() {
    let tmp_guard = PrivateStage::in_runtime("bundle-raw-tarslip").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = make_roots(&tmp.join("dst"));
    let body = b"{}";
    let m_bytes = manifest_bytes_for(
        1,
        &[(
            "state/appearance.json",
            PortableFileCategory::NiriDeskState,
            body,
        )],
    );

    let permission_cases: &[(&str, &str, tar::EntryType, Option<&str>)] = &[
        (
            "parent-traversal",
            "niri/../../evil.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "absolute-path",
            "/etc/passwd",
            tar::EntryType::Regular,
            None,
        ),
        (
            "backslash",
            "niri\\config.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "symlink",
            "niri/config.kdl",
            tar::EntryType::Symlink,
            Some("/etc/shadow"),
        ),
        (
            "hardlink",
            "niri/config.kdl",
            tar::EntryType::Link,
            Some("niri/conf/input.kdl"),
        ),
        ("fifo", "niri/config.kdl", tar::EntryType::Fifo, None),
        ("excluded-dir", "etc/", tar::EntryType::Directory, None),
        (
            "traversal-dir",
            "niri/../etc/",
            tar::EntryType::Directory,
            None,
        ),
        (
            "excl-monitor",
            "niri/monitor.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-display",
            "niri/conf/display-settings.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-render-guard",
            "niri/conf/render-guard.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-local",
            "niri/conf/local.kdl",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-proxy",
            "config/environment.d/60-niridesk-proxy.conf",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-shell-db",
            "state/shell.db",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-ai-secrets",
            "state/ai-workspace.json",
            tar::EntryType::Regular,
            None,
        ),
        (
            "excl-steam-sess",
            "state/steam-community-session.json",
            tar::EntryType::Regular,
            None,
        ),
    ];

    for &(tag, bad_path, entry_type, link_name) in permission_cases {
        let tar_path = tmp.join(format!("{tag}.tar.gz"));
        let payload: &[u8] = if entry_type.is_file() { body } else { &[] };
        write_raw_tar_gz(
            &tar_path,
            &[
                (
                    BUNDLE_MANIFEST_FILENAME,
                    tar::EntryType::Regular,
                    None,
                    &m_bytes,
                ),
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
                (
                    BUNDLE_MANIFEST_FILENAME,
                    tar::EntryType::Regular,
                    None,
                    &m_bytes,
                ),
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
}

#[tokio::test]
async fn bundle_manifest_integrity_jsonc_and_dst_symlink_guards() {
    let tmp_guard = PrivateStage::in_runtime("bundle-manifest-edge").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = make_roots(&tmp.join("dst"));
    let ok_json = br#"{"preset":"sora"}"#;
    let ok_env = b"EDITOR=nvim\n";

    // 1. Unsupported format version.
    let bad_ver_m = manifest_bytes_for(
        BUNDLE_FORMAT_VERSION + 98,
        &[(
            "state/appearance.json",
            PortableFileCategory::NiriDeskState,
            ok_json,
        )],
    );
    let bad_ver_tar = tmp.join("bad-ver.tar.gz");
    write_raw_tar_gz(
        &bad_ver_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &bad_ver_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                ok_json,
            ),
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
        &[(
            "state/appearance.json",
            tar::EntryType::Regular,
            None,
            ok_json,
        )],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &no_manifest_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing niridesk-bundle.json")
    ));

    let empty_m = manifest_bytes_for(1, &[]);
    let manifest_only_tar = tmp.join("manifest-only.tar.gz");
    write_raw_tar_gz(
        &manifest_only_tar,
        &[(
            BUNDLE_MANIFEST_FILENAME,
            tar::EntryType::Regular,
            None,
            &empty_m,
        )],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &manifest_only_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("zero portable configuration files")
    ));

    // 3. Orphan manifest entry (declared in manifest, absent from tar).
    let orphan_m = manifest_bytes_for(
        1,
        &[
            (
                "state/appearance.json",
                PortableFileCategory::NiriDeskState,
                ok_json,
            ),
            (
                "state/language.json",
                PortableFileCategory::NiriDeskState,
                ok_json,
            ),
        ],
    );
    let orphan_tar = tmp.join("orphan.tar.gz");
    write_raw_tar_gz(
        &orphan_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &orphan_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                ok_json,
            ),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &orphan_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing from archive payload")
    ));

    // 4. Unlisted archive member (present in tar, absent from manifest).
    let partial_m = manifest_bytes_for(
        1,
        &[(
            "state/appearance.json",
            PortableFileCategory::NiriDeskState,
            ok_json,
        )],
    );
    let unlisted_tar = tmp.join("unlisted.tar.gz");
    write_raw_tar_gz(
        &unlisted_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &partial_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                ok_json,
            ),
            (
                "state/language.json",
                tar::EntryType::Regular,
                None,
                ok_json,
            ),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &unlisted_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("missing from manifest.files")
    ));

    // 5. Same byte length, mismatched SHA-256.
    let bad_sha_body = br#"{"preset":"mint"}"#;
    assert_eq!(bad_sha_body.len(), ok_json.len());
    let bad_sha_tar = tmp.join("bad-sha.tar.gz");
    write_raw_tar_gz(
        &bad_sha_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &partial_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                bad_sha_body,
            ),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_sha_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("SHA-256 checksum mismatch")
    ));

    // 6. Invalid JSON & valid/invalid JSONC.
    let bad_json = b"{not-json";
    let bad_json_m = manifest_bytes_for(
        1,
        &[(
            "state/appearance.json",
            PortableFileCategory::NiriDeskState,
            bad_json,
        )],
    );
    let bad_json_tar = tmp.join("bad-json.tar.gz");
    write_raw_tar_gz(
        &bad_json_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &bad_json_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                bad_json,
            ),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_json_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("invalid JSON")
    ));

    let good_jsonc = b"// Zed comment\n{\"editor\": \"nvim\"}\n";
    let good_jsonc_m = manifest_bytes_for(
        1,
        &[(
            "config/zed/settings.json",
            PortableFileCategory::DesktopConfig,
            good_jsonc,
        )],
    );
    let good_jsonc_tar = tmp.join("good-jsonc.tar.gz");
    write_raw_tar_gz(
        &good_jsonc_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &good_jsonc_m,
            ),
            (
                "config/zed/settings.json",
                tar::EntryType::Regular,
                None,
                good_jsonc,
            ),
        ],
    );
    assert!(
        preview_portable_bundle_in(&dst_roots, &good_jsonc_tar)
            .await
            .is_ok()
    );

    let bad_jsonc = b"// Zed comment\n{\"editor\": \n";
    let bad_jsonc_m = manifest_bytes_for(
        1,
        &[(
            "config/zed/settings.json",
            PortableFileCategory::DesktopConfig,
            bad_jsonc,
        )],
    );
    let bad_jsonc_tar = tmp.join("bad-jsonc.tar.gz");
    write_raw_tar_gz(
        &bad_jsonc_tar,
        &[
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &bad_jsonc_m,
            ),
            (
                "config/zed/settings.json",
                tar::EntryType::Regular,
                None,
                bad_jsonc,
            ),
        ],
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bad_jsonc_tar).await,
        Err(SystemOpsError::Validation(ref m)) if m.contains("invalid JSONC")
    ));

    // 7. Import rejects symlinked target file and symlinked parent dir, and never imports raw environment variables.
    let valid_env_m = manifest_bytes_for(
        1,
        &[
            (
                "state/appearance.json",
                PortableFileCategory::NiriDeskState,
                ok_json,
            ),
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
            (
                BUNDLE_MANIFEST_FILENAME,
                tar::EntryType::Regular,
                None,
                &valid_env_m,
            ),
            (
                "state/appearance.json",
                tar::EntryType::Regular,
                None,
                ok_json,
            ),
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
    let unsafe_target = preview_portable_bundle_in(&sym_file_roots, &valid_tar)
        .await
        .unwrap();
    assert!(
        unsafe_target
            .apply(Scope::Appearance, Default::default())
            .await
            .is_err()
    );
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
    let plan = preview_portable_bundle_in(&sym_dir_roots, &valid_tar)
        .await
        .unwrap();
    assert!(plan.items().iter().any(|i| i.status == Status::LegacyOnly));
    assert!(!outside_env_dir.join("61-niridesk-user-env.conf").exists());

    let clean_roots = make_roots(&tmp.join("dst-clean"));
    let plan = preview_portable_bundle_in(&clean_roots, &valid_tar)
        .await
        .unwrap();
    plan.apply(Scope::Appearance, Default::default())
        .await
        .unwrap();
    assert!(
        !clean_roots
            .xdg_config_dir
            .join(USER_ENV_DROPIN_REL_PATH)
            .exists()
    );
    let state_out = clean_roots.state_dir.join("appearance.json");
    let state_mode = fs::metadata(&state_out).unwrap().permissions().mode() & 0o777;
    assert_eq!(state_mode, 0o600);
}
