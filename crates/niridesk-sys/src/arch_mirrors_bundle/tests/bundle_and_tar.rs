//! Portable `.tar.gz` bundle export/preview/import round-trip and archive hardening tests.
//!
//! - **What this file owns**: End-to-end export -> preview -> transactional import -> backup
//!   verification, tar-slip allowlist rejection matrix, duplicate manifest entry rejection,
//!   gzip-bomb bound enforcement, FIFO archive rejection, byte-length/env checks, and symlinked
//!   directory skipping during export.
//! - **Explicitly does NOT own**: Mirrorlist/probe/user-env tests or symlink archive guard
//!   (`mirrors_and_probe.rs`).

use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::path::PathBuf;

use crate::db::sha256_hex;
use crate::system_ops::current_unix_ms;

use super::super::bundle_export::{
    PortableBundleFileMeta, PortableBundleManifest, PortableBundleRoots, PortableFileCategory,
    export_portable_bundle_from,
};
use super::super::bundle_import::{
    normalize_bundle_entry_path, preview_portable_bundle_in, validate_tar_entry_specs,
};
use super::super::{BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, SystemOpsError};
use super::super::{
    PortableBundleAction as Action, PortableBundlePreview as Preview,
    PortableBundleStatus as Status, PortableScope as Scope,
};

#[tokio::test]
async fn portable_bundle_export_preview_import_excludes_machine_files_and_blocks_tarslip() {
    // 1. Pure tar-slip / allowlist rejection matrix
    assert!(validate_tar_entry_specs("niridesk-bundle.json\nniri/config.kdl\n", "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 20 2026-12-18 10:00 niri/config.kdl\n").is_ok());

    for (bad_tzf, bad_tzvf, reason) in [
        (
            "niridesk-bundle.json\n/etc/passwd\n",
            "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 /etc/passwd\n",
            "absolute path",
        ),
        (
            "niridesk-bundle.json\nniri/../../evil.kdl\n",
            "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 niri/../../evil.kdl\n",
            "parent traversal",
        ),
        (
            "niridesk-bundle.json\nniri/sym.kdl\n",
            "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\nlrwxrwxrwx 0/0 0 2026-12-18 10:00 niri/sym.kdl -> /etc/shadow\n",
            "symlink",
        ),
        (
            "niridesk-bundle.json\nniri/monitor.kdl\n",
            "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 niri/monitor.kdl\n",
            "machine-specific monitor.kdl",
        ),
        (
            "niridesk-bundle.json\nstate/shell.db\n",
            "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 state/shell.db\n",
            "state/shell.db secret",
        ),
    ] {
        assert!(
            validate_tar_entry_specs(bad_tzf, bad_tzvf).is_err(),
            "expected tar-slip validator to reject {reason}"
        );
    }

    // 2. End-to-end export -> preview -> transactional import -> backup verification
    let tmp_guard = PrivateStage::in_runtime("portable-bundle").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let src_roots = PortableBundleRoots {
        niri_dir: tmp.join("src/niri"),
        xdg_config_dir: tmp.join("src/config"),
        state_dir: tmp.join("src/state"),
    };
    fs::create_dir_all(src_roots.niri_dir.join("conf")).unwrap();
    fs::create_dir_all(src_roots.xdg_config_dir.join("environment.d")).unwrap();
    fs::create_dir_all(&src_roots.state_dir).unwrap();

    // Populate portable files + machine-specific & secret files that MUST be excluded
    fs::write(
        src_roots.niri_dir.join("config.kdl"),
        "include optional=true \"conf/display-settings.kdl\"\ninclude \"conf/input.kdl\"\n",
    )
    .unwrap();
    fs::write(
        src_roots.niri_dir.join("conf/input.kdl"),
        "input {\n    keyboard {\n        repeat-rate 42\n        numlock\n    }\n}\n",
    )
    .unwrap();
    fs::write(
        src_roots.niri_dir.join("monitor.kdl"),
        "output \"DP-9\" {}\n",
    )
    .unwrap();
    fs::write(
        src_roots.niri_dir.join("conf/display-settings.kdl"),
        "output \"HDMI-A-1\" {}\n",
    )
    .unwrap();
    fs::write(
        src_roots.niri_dir.join("conf/render-guard.kdl"),
        "// PCI guard\n",
    )
    .unwrap();
    fs::write(
        src_roots
            .xdg_config_dir
            .join("environment.d/61-niridesk-user-env.conf"),
        "EDITOR=nvim\nPROTON_ENABLE_WAYLAND=1\n",
    )
    .unwrap();
    fs::write(
        src_roots
            .xdg_config_dir
            .join("environment.d/60-niridesk-proxy.conf"),
        "HTTP_PROXY=http://127.0.0.1:7890\n",
    )
    .unwrap();
    fs::write(
        src_roots.state_dir.join("appearance.json"),
        r#"{"preset":"miku_blueprint","private":"source-secret","custom_theme":"hidden"}"#,
    )
    .unwrap();
    fs::write(
        src_roots.state_dir.join("ai-workspace.json"),
        r#"{"api_key":"sk-secret"}"#,
    )
    .unwrap();
    fs::write(src_roots.state_dir.join("shell.db"), b"sqlite-secret").unwrap();

    let bundle_path = tmp.join("niridesk-test-bundle.tar.gz");
    let exported = export_portable_bundle_from(&src_roots, &bundle_path)
        .await
        .unwrap();
    assert!(bundle_path.is_file());
    let exported_paths: Vec<&str> = exported
        .manifest
        .files
        .iter()
        .map(|f| f.archive_path.as_str())
        .collect();
    assert_eq!(exported.manifest.format_version, BUNDLE_FORMAT_VERSION);
    assert_eq!(
        exported_paths,
        ["profiles/appearance.json", "profiles/input.json"]
    );
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        fs::File::open(&bundle_path).unwrap(),
    ));
    for member in archive.entries().unwrap() {
        use std::io::Read;
        let mut body = String::new();
        member.unwrap().read_to_string(&mut body).unwrap();
        for secret in [
            "source-secret",
            "sk-secret",
            "EDITOR=",
            "sqlite-secret",
            "7890",
            "HDMI-A",
            "monitor.kdl",
        ] {
            assert!(!body.contains(secret));
        }
    }
    let dst_roots = PortableBundleRoots {
        state_dir: tmp.join("dst/state"),
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
    };
    fs::create_dir_all(&dst_roots.state_dir).unwrap();
    let file = dst_roots.state_dir.join("appearance.json");
    let initial = "{\"preset\": \"sora\", \"user\": {\"x\": 8888888888888888888888888}}\n";
    fs::write(&file, initial).unwrap();
    let preview = preview_portable_bundle_in(&dst_roots, &bundle_path)
        .await
        .unwrap();
    assert_eq!(preview.version(), 2);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    assert!(
        preview
            .items()
            .iter()
            .any(|i| i.scope == Some(Scope::Input) && i.status == Status::Missing)
    );
    assert!(
        preview
            .apply(Scope::Input, Default::default())
            .await
            .is_err()
    );
    preview
        .apply(Scope::Appearance, Default::default())
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        initial.replace("sora", "miku_blueprint")
    );
    assert!(!dst_roots.niri_dir.exists());
    assert!(!dst_roots.xdg_config_dir.exists());
    assert!(
        preview
            .apply(Scope::Appearance, Default::default())
            .await
            .is_err()
    );
    let undo = Preview::local(&dst_roots, Action::Undo, &bundle_path)
        .await
        .unwrap();
    undo.apply(Scope::Appearance, Default::default())
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    assert!(
        undo.apply(Scope::Appearance, Default::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn bundle_import_rejects_duplicate_manifest_entries_and_curdir_paths() {
    assert!(normalize_bundle_entry_path("niri/./config.kdl", false).is_err());
    assert!(normalize_bundle_entry_path("././niri/config.kdl", false).is_err());
    assert_eq!(
        normalize_bundle_entry_path("./niri/config.kdl", false).unwrap(),
        "niri/config.kdl"
    );

    let tmp_guard = PrivateStage::in_runtime("bundle-dup-manifest").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = PortableBundleRoots {
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
        state_dir: tmp.join("dst/state"),
    };
    let dup_tar = tmp.join("dup.tar.gz");
    {
        let f = fs::File::create(&dup_tar).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut builder = tar::Builder::new(gz);
        let data = b"{\"preset_id\":\"ok\"}";
        let good_sha = sha256_hex(data);
        let manifest = PortableBundleManifest {
            format_version: 1,
            created_at_ms: current_unix_ms(),
            niridesk_version: "0.1.0".into(),
            files: vec![
                PortableBundleFileMeta {
                    archive_path: "state/appearance.json".into(),
                    category: PortableFileCategory::NiriDeskState,
                    byte_len: data.len() as u64,
                    sha256: "0000".repeat(16),
                },
                PortableBundleFileMeta {
                    archive_path: "state/appearance.json".into(),
                    category: PortableFileCategory::NiriDeskState,
                    byte_len: data.len() as u64,
                    sha256: good_sha,
                },
            ],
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

    let err = preview_portable_bundle_in(&dst_roots, &dup_tar)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SystemOpsError::Validation(ref msg) if msg.contains("duplicate manifest entry")),
        "expected duplicate manifest Validation error, got {err:?}"
    );
}

#[tokio::test]
async fn bundle_import_rejects_gzip_bomb_before_unbounded_decompression() {
    use std::io::Write;

    let tmp_guard = PrivateStage::in_runtime("bundle-gzip-bomb").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = PortableBundleRoots {
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
        state_dir: tmp.join("dst/state"),
    };
    let bomb_tar = tmp.join("bomb.tar.gz");
    {
        let f = fs::File::create(&bomb_tar).unwrap();
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let chunk = vec![0_u8; 1024 * 1024];
        for _ in 0..38 {
            gz.write_all(&chunk).unwrap();
        }
        gz.finish().unwrap();
    }

    let err = preview_portable_bundle_in(&dst_roots, &bomb_tar)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SystemOpsError::Validation(_)),
        "expected Validation error for gzip bomb, got {err:?}"
    );
}

#[tokio::test]
async fn bundle_import_rejects_fifo_len_mismatch_and_bad_env_and_export_skips_symlink_dir() {
    use std::os::unix::ffi::OsStrExt;

    let tmp_guard = PrivateStage::in_runtime("bundle-sec-extra").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let dst_roots = PortableBundleRoots {
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
        state_dir: tmp.join("dst/state"),
    };

    // 1. FIFO archive must fail immediately via O_NONBLOCK + !is_file() without hanging.
    let fifo_path = tmp.join("pipe.tar.gz");
    let c_fifo = std::ffi::CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path pointer for a new file in `tmp`.
    let mk_rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(mk_rc, 0);
    let fifo_err = preview_portable_bundle_in(&dst_roots, &fifo_path)
        .await
        .unwrap_err();
    assert!(matches!(fifo_err, SystemOpsError::PermissionDenied(_)));

    let write_bundle = |path: &PathBuf, rel: &str, body: &[u8], declared_len: u64| {
        let f = fs::File::create(path).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut builder = tar::Builder::new(gz);
        let manifest = PortableBundleManifest {
            format_version: 1,
            created_at_ms: current_unix_ms(),
            niridesk_version: "0.1.0".into(),
            files: vec![PortableBundleFileMeta {
                archive_path: rel.into(),
                category: PortableFileCategory::DesktopConfig,
                byte_len: declared_len,
                sha256: sha256_hex(body),
            }],
            excluded_note: String::new(),
        };
        let m_bytes = serde_json::to_vec(&manifest).unwrap();
        for (name, bytes) in [(BUNDLE_MANIFEST_FILENAME, m_bytes.as_slice()), (rel, body)] {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(bytes.len() as u64);
            hdr.set_mode(0o600);
            hdr.set_cksum();
            builder.append_data(&mut hdr, name, bytes).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    };

    // 2. byte_len mismatch rejected even when SHA-256 matches.
    let len_tar = tmp.join("bad-len.tar.gz");
    let ok_body = b"{\"preset_id\":\"ok\"}";
    write_bundle(
        &len_tar,
        "state/appearance.json",
        ok_body,
        ok_body.len() as u64 + 1,
    );
    let len_err = preview_portable_bundle_in(&dst_roots, &len_tar)
        .await
        .unwrap_err();
    assert!(matches!(len_err, SystemOpsError::Validation(ref m) if m.contains("byte length")));

    // 3. Duplicate key or Bidi char in imported 61-niridesk-user-env.conf rejected.
    let dup_env_tar = tmp.join("dup-env.tar.gz");
    let dup_env = b"EDITOR=nvim\nEDITOR=vim\n";
    write_bundle(
        &dup_env_tar,
        "config/environment.d/61-niridesk-user-env.conf",
        dup_env,
        dup_env.len() as u64,
    );
    let dup_err = preview_portable_bundle_in(&dst_roots, &dup_env_tar)
        .await
        .unwrap_err();
    assert!(matches!(dup_err, SystemOpsError::Validation(ref m) if m.contains("duplicate key")));

    let bidi_env_tar = tmp.join("bidi-env.tar.gz");
    let bidi_env = "EDITOR=nvim\u{202E}\n".as_bytes();
    write_bundle(
        &bidi_env_tar,
        "config/environment.d/61-niridesk-user-env.conf",
        bidi_env,
        bidi_env.len() as u64,
    );
    assert!(matches!(
        preview_portable_bundle_in(&dst_roots, &bidi_env_tar).await,
        Err(SystemOpsError::Validation(_))
    ));

    // 4. Export skips files under a symlinked intermediate directory under niri_dir.
    let src_roots = PortableBundleRoots {
        niri_dir: tmp.join("src/niri"),
        xdg_config_dir: tmp.join("src/config"),
        state_dir: tmp.join("src/state"),
    };
    let real_conf = tmp.join("outside_conf");
    fs::create_dir_all(&src_roots.niri_dir).unwrap();
    fs::create_dir_all(&real_conf).unwrap();
    fs::write(src_roots.niri_dir.join("config.kdl"), "// ok\n").unwrap();
    fs::write(
        real_conf.join("input.kdl"),
        "input { keyboard { repeat-rate 42; }; }\n",
    )
    .unwrap();
    fs::create_dir_all(&src_roots.state_dir).unwrap();
    fs::write(
        src_roots.state_dir.join("power.json"),
        r#"{"lock_minutes":10}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&real_conf, src_roots.niri_dir.join("conf")).unwrap();
    let out_tar = tmp.join("exported.tar.gz");
    let exported = export_portable_bundle_from(&src_roots, &out_tar)
        .await
        .unwrap();
    assert_eq!(exported.manifest.files.len(), 1);
    assert_eq!(
        exported.manifest.files[0].archive_path,
        Scope::Idle.archive()
    );
}
