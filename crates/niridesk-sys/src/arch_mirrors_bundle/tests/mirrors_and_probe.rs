//! Session isolation, rejected URLs and symlink archive guards. Mirror
//! transactions and mocked response checks live in workspace.rs.
use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::db::sha256_hex;
use crate::system_ops::current_unix_ms;

use super::super::bundle_export::{
    PortableBundleFileMeta, PortableBundleManifest, PortableBundleRoots, PortableFileCategory,
};
use super::super::bundle_import::{
    normalize_bundle_entry_path, preview_portable_bundle_in, validate_tar_entry_specs,
};
use super::super::user_env_dropin::{
    UserEnvEntry, load_user_env_vars_at, save_user_env_vars_at, validate_env_value,
    validate_posix_env_key,
};
use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, SystemOpsError,
};

#[test]
fn user_session_env_validates_keys_values_atomic_0600_and_isolates_proxy_file() {
    let tmp_guard = PrivateStage::in_runtime("user-env").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    let proxy_file = env_dir.join("60-niridesk-proxy.conf");
    let user_file = env_dir.join("61-niridesk-user-env.conf");
    let proxy_orig = "HTTP_PROXY=http://127.0.0.1:7890\n";
    fs::write(&proxy_file, proxy_orig).unwrap();

    // Key & value validation
    assert!(validate_posix_env_key("EDITOR").is_ok());
    assert!(validate_posix_env_key("_JAVA_AWT_WM_NONREPARENTING").is_ok());
    assert!(validate_posix_env_key("lower_case").is_err());
    assert!(validate_posix_env_key("1BAD").is_err());
    assert!(validate_posix_env_key("BAD-KEY").is_err());
    assert!(validate_posix_env_key(&"A".repeat(65)).is_err());
    assert!(validate_env_value("wayland;xcb").is_ok());
    assert!(validate_env_value("bad\nline").is_err());
    assert!(validate_env_value("bad\0nul").is_err());
    assert!(validate_env_value("   ").is_err());

    let entries = vec![
        UserEnvEntry {
            key: "EDITOR".into(),
            value: "nvim".into(),
        },
        UserEnvEntry {
            key: "MAKEFLAGS".into(),
            value: "-j8 --output-sync".into(),
        },
        UserEnvEntry {
            key: "PROTON_ENABLE_WAYLAND".into(),
            value: "1".into(),
        },
    ];
    save_user_env_vars_at(&user_file, &entries).unwrap();
    let mode = fs::metadata(&user_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let loaded = load_user_env_vars_at(&user_file).unwrap();
    assert_eq!(loaded, entries);
    assert_eq!(fs::read_to_string(&proxy_file).unwrap(), proxy_orig);

    // Symlink refusal
    let sym_env = env_dir.join("sym.conf");
    std::os::unix::fs::symlink(&proxy_file, &sym_env).unwrap();
    assert!(matches!(
        save_user_env_vars_at(&sym_env, &entries),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Clearing removes ONLY 61-niridesk-user-env.conf and leaves 60-niridesk-proxy.conf intact
    save_user_env_vars_at(&user_file, &[]).unwrap();
    assert!(!user_file.exists());
    assert_eq!(fs::read_to_string(&proxy_file).unwrap(), proxy_orig);
}

#[tokio::test]
async fn bundle_import_rejects_symlink_archive_via_nofollow() {
    let tmp_guard = PrivateStage::in_runtime("bundle-symlink").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = PortableBundleRoots {
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
        state_dir: tmp.join("dst/state"),
    };
    let real_tar = tmp.join("real.tar.gz");
    {
        let f = fs::File::create(&real_tar).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut builder = tar::Builder::new(gz);
        let data = b"{\"preset_id\":\"ok\"}";
        let manifest = PortableBundleManifest {
            format_version: BUNDLE_FORMAT_VERSION,
            created_at_ms: current_unix_ms(),
            niridesk_version: "0.1.0".into(),
            files: vec![PortableBundleFileMeta {
                archive_path: "state/appearance.json".into(),
                category: PortableFileCategory::NiriDeskState,
                byte_len: data.len() as u64,
                sha256: sha256_hex(data),
            }],
            excluded_note: String::new(),
        };
        let m_bytes = serde_json::to_vec(&manifest).unwrap();
        for (rel, body) in [
            (BUNDLE_MANIFEST_FILENAME, m_bytes.as_slice()),
            ("state/appearance.json", data.as_slice()),
        ] {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(body.len() as u64);
            hdr.set_mode(0o600);
            hdr.set_cksum();
            builder.append_data(&mut hdr, rel, body).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }
    let link_tar = tmp.join("link.tar.gz");
    std::os::unix::fs::symlink(&real_tar, &link_tar).unwrap();

    let err = preview_portable_bundle_in(&dst_roots, &link_tar)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SystemOpsError::PermissionDenied(_)),
        "expected PermissionDenied for symlink archive, got {err:?}"
    );
}

#[test]
fn mirror_url_headers_env_and_tar_paths_reject_bidi_ssrf_and_signed_ports() {
    for bad_url in [
        "https://mirrors.example.org/arch\u{202E}linux/$repo/os/$arch",
        "https://mirrors.example.org/$repo/os/$arch?x=1",
        "https://169.254.169.254/$repo/os/$arch",
        "https://2852039166/$repo/os/$arch",
        "https://0xa9fea9fe/$repo/os/$arch",
        "https://[::ffff:169.254.169.254]/$repo/os/$arch",
        "https://metadata.google.internal/$repo/os/$arch",
        "https://mirrors.example.org:+443/$repo/os/$arch",
    ] {
        assert!(
            niridesk_config::pacman::Layout::parse(&format!("Server = {bad_url}")).servers().is_empty(),
            "expected policy to reject {bad_url:?}"
        );
    }

    assert!(validate_env_value("ok\u{202E}val").is_err());
    assert!(validate_env_value("ok\u{200B}val").is_err());
    assert!(normalize_bundle_entry_path("niri/\u{202E}config.kdl", false).is_err());
    assert!(
        validate_tar_entry_specs(
            "niridesk-bundle.json\nniri/\u{202E}config.kdl\n",
            "-rw-r--r-- 0/0 10 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 niri/\u{202E}config.kdl\n",
        )
        .is_err()
    );
}
