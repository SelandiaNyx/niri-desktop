//! Mirrorlist parsing/rendering, latency probing, user session env drop-in, URL/header
//! sanitization, and symlink archive rejection tests for `arch_mirrors_bundle`.
//!
//! - **What this file owns**: Mirrorlist lossless toggle/sort/backup/Polkit args, mock HTTP
//!   root fallback & offline probe, `61-niridesk-user-env.conf` `0o600` isolation, bidi/SSRF/
//!   signed-port rejection across URL/headers/env/tar paths, and `O_NOFOLLOW` symlink archive guard.
//! - **Explicitly does NOT own**: End-to-end portable `.tar.gz` export/import round-trips,
//!   duplicate manifest checks, gzip-bomb, or FIFO/symlink-dir tests (`bundle_and_tar.rs`).

use std::fs;
use std::os::unix::fs::PermissionsExt;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::db::sha256_hex;
use crate::system_ops::{command_in_path, current_unix_ms, write_staged_polkit_file};

use super::super::bundle_export::{
    PortableBundleFileMeta, PortableBundleManifest, PortableBundleRoots, PortableFileCategory,
};
use super::super::bundle_import::{
    normalize_bundle_entry_path, preview_portable_bundle_in, validate_tar_entry_specs,
};
use super::super::mirrorlist::{
    ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus, build_mirror_probe_urls,
    build_mirrorlist_polkit_args, parse_mirrorlist, prepare_mirrorlist_save_in, render_mirrorlist,
    sort_mirrors_fastest_first, validate_mirror_url,
};
use super::super::speedtest::probe_mirror_latency;
use super::super::user_env_dropin::{
    UserEnvEntry, load_user_env_vars_at, save_user_env_vars_at, validate_env_value,
    validate_posix_env_key,
};
use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, PACMAN_MIRRORLIST_PATH, SystemOpsError,
};
use super::unique_tmp_dir;

#[test]
fn mirrorlist_parser_validator_lossless_render_and_zero_enabled_guard() {
    let sample = "\
##
## Arch Linux repository mirrorlist
## Generated on 2026-12-01
##

## China
# USTC mirror
#Server = https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch
Server = https://mirrors.nju.edu.cn/archlinux/$repo/os/$arch
# Not a server: Server = ftp://bad.example.com/$repo/os/$arch

## Germany
Server = https://mirror.hetzner.de/archlinux/$repo/os/$arch
";

    let doc = parse_mirrorlist(sample);
    assert_eq!(doc.entries.len(), 3);
    assert!(!doc.entries[0].enabled);
    assert_eq!(
        doc.entries[0].url,
        "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"
    );
    assert_eq!(doc.entries[0].region_header.as_deref(), Some("China"));
    assert_eq!(doc.entries[0].comment_header.as_deref(), Some("USTC mirror"));
    assert!(doc.entries[1].enabled);
    assert!(doc.entries[2].enabled);
    assert_eq!(doc.entries[2].region_header.as_deref(), Some("Germany"));

    // Lossless in-place toggle keeps all comments & headers verbatim
    let mut toggled = doc.entries.clone();
    toggled[0].enabled = true;
    toggled[1].enabled = false;
    let rendered_same_order = render_mirrorlist(&doc, &toggled).unwrap();
    assert!(rendered_same_order.contains("# USTC mirror\nServer = https://mirrors.ustc.edu.cn"));
    assert!(rendered_same_order.contains("#Server = https://mirrors.nju.edu.cn"));
    assert!(rendered_same_order.contains("# Not a server: Server = ftp://bad.example.com"));

    // Fastest-first sort & reordered render preserves preamble and refuses 0 enabled mirrors
    let mut reordered = toggled.clone();
    reordered[0].probe_status = MirrorProbeStatus::Reachable;
    reordered[0].rtt_ms = Some(120);
    reordered[2].probe_status = MirrorProbeStatus::Reachable;
    reordered[2].rtt_ms = Some(28);
    reordered[1].probe_status = MirrorProbeStatus::Timeout;
    sort_mirrors_fastest_first(&mut reordered);
    assert_eq!(
        reordered[0].url,
        "https://mirror.hetzner.de/archlinux/$repo/os/$arch"
    );
    assert_eq!(
        reordered[1].url,
        "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"
    );

    let rendered_reordered = render_mirrorlist(&doc, &reordered).unwrap();
    assert!(rendered_reordered.contains("## Germany\nServer = https://mirror.hetzner.de"));
    assert!(rendered_reordered.contains("## China\n# USTC mirror\nServer = https://mirrors.ustc.edu.cn"));

    // Refuse zero enabled mirrors
    let mut all_disabled = reordered.clone();
    for m in &mut all_disabled {
        m.enabled = false;
    }
    assert!(matches!(
        render_mirrorlist(&doc, &all_disabled),
        Err(SystemOpsError::Validation(_))
    ));

    // Reject invalid URLs & verify probe URL derivation
    assert!(validate_mirror_url("ftp://mirrors.example.com/arch").is_err());
    assert!(validate_mirror_url("https://bad host/arch").is_err());
    assert!(validate_mirror_url("https://user:pass@evil.example/arch").is_err());
    assert!(validate_mirror_url("https://mirrors.example.com/$repo/os/$arch;rm").is_err());
    let (p_url, r_url) =
        build_mirror_probe_urls("https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch").unwrap();
    assert_eq!(
        p_url,
        "https://mirrors.ustc.edu.cn/archlinux/core/os/x86_64/core.db"
    );
    assert_eq!(r_url, "https://mirrors.ustc.edu.cn/");

    // Verify backup creation and pkexec install args
    let tmp = unique_tmp_dir("mirror-bak");
    let mirror_f = tmp.join("mirrorlist");
    let bak_dir = tmp.join("config-backups");
    fs::write(&mirror_f, sample).unwrap();
    let (bak_meta, _) = prepare_mirrorlist_save_in(&mirror_f, &bak_dir, &doc, &reordered).unwrap();
    assert!(bak_meta.unwrap().backup_path.is_file());
    let staged = write_staged_polkit_file(rendered_reordered.as_bytes()).unwrap();
    let args = build_mirrorlist_polkit_args(&staged.file_path).unwrap();
    assert_eq!(args[0], "install");
    assert_eq!(args[1], "-Dm0644");
    assert_eq!(args[3], PACMAN_MIRRORLIST_PATH);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn mirror_latency_probe_handles_local_http_root_fallback_and_offline_gracefully() {
    // Offline / closed-port unreachable probe must never panic or return Err
    let offline =
        probe_mirror_latency("http://127.0.0.1:9/archlinux/$repo/os/$arch").await;
    assert_eq!(offline.status, MirrorProbeStatus::Unreachable);
    assert!(offline.rtt_ms.is_none());

    if !command_in_path("curl") {
        return;
    }

    // Local mock HTTP mirror serving 404 on core.db and 200 OK on root `/`
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0_u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.contains("core.db") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{}/archlinux/$repo/os/$arch", addr.port());
    let outcome = probe_mirror_latency(&base_url).await;
    assert_eq!(outcome.status, MirrorProbeStatus::Reachable);
    assert!(outcome.used_root_fallback);
    assert!(outcome.rtt_ms.is_some());

    server.abort();
}

#[test]
fn user_session_env_validates_keys_values_atomic_0600_and_isolates_proxy_file() {
    let tmp = unique_tmp_dir("user-env");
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

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn bundle_import_rejects_symlink_archive_via_nofollow() {
    let tmp = unique_tmp_dir("bundle-symlink");
    let dst_roots = PortableBundleRoots {
        niri_dir: tmp.join("dst/niri"),
        xdg_config_dir: tmp.join("dst/config"),
        state_dir: tmp.join("dst/state"),
        backups_root: tmp.join("dst/state/config-backups"),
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
    let _ = fs::remove_dir_all(&tmp);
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
            validate_mirror_url(bad_url).is_err(),
            "expected validate_mirror_url to reject {bad_url:?}"
        );
    }

    let doc = ArchMirrorlistDocument::default();
    let entries = vec![ArchMirrorEntry {
        id: 0,
        url: "https://mirrors.example.org/archlinux/$repo/os/$arch".into(),
        enabled: true,
        region_header: Some("China\u{202E}\t\x1bRegion".into()),
        comment_header: Some("Fast\u{200B}\x07\tMirror".into()),
        rtt_ms: None,
        probe_status: MirrorProbeStatus::Untested,
        probe_detail: None,
    }];
    let rendered = render_mirrorlist(&doc, &entries).unwrap();
    assert!(rendered.contains("## China Region\n"));
    assert!(rendered.contains("# Fast Mirror\n"));
    assert!(!rendered.chars().any(crate::http_client::is_bidi_format_char));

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
