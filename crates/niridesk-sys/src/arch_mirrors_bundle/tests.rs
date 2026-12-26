//! Unit tests for `niridesk_sys::arch_mirrors_bundle`.

mod bundle_guards;
mod mirror_and_env;

use super::*;
use super::bundle_export::*;
use super::bundle_import::*;
use super::mirrorlist::*;
use super::speedtest::*;
use super::user_env_dropin::*;
use crate::db::sha256_hex;
use crate::system_ops::{command_in_path, current_unix_ms, write_staged_polkit_file};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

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

        if !command_in_path("tar") {
            return;
        }

        // 2. End-to-end export -> preview -> transactional import -> backup verification
        let tmp = unique_tmp_dir("portable-bundle");
        let src_roots = PortableBundleRoots {
            niri_dir: tmp.join("src/niri"),
            xdg_config_dir: tmp.join("src/config"),
            state_dir: tmp.join("src/state"),
            backups_root: tmp.join("src/state/config-backups"),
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
            "input {\n    keyboard {\n        numlock\n    }\n}\n",
        )
        .unwrap();
        fs::write(src_roots.niri_dir.join("monitor.kdl"), "output \"DP-9\" {}\n").unwrap();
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
            src_roots.xdg_config_dir.join("environment.d/61-niridesk-user-env.conf"),
            "EDITOR=nvim\nPROTON_ENABLE_WAYLAND=1\n",
        )
        .unwrap();
        fs::write(
            src_roots.xdg_config_dir.join("environment.d/60-niridesk-proxy.conf"),
            "HTTP_PROXY=http://127.0.0.1:7890\n",
        )
        .unwrap();
        fs::write(
            src_roots.state_dir.join("appearance.json"),
            r#"{"preset_id":"miku-teal"}"#,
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
        assert!(exported_paths.contains(&"niri/config.kdl"));
        assert!(exported_paths.contains(&"niri/conf/input.kdl"));
        assert!(exported_paths.contains(&"config/environment.d/61-niridesk-user-env.conf"));
        assert!(exported_paths.contains(&"state/appearance.json"));
        assert!(!exported_paths.iter().any(|p| p.contains("monitor.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("display-settings.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("render-guard.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("60-niridesk-proxy")));
        assert!(!exported_paths.iter().any(|p| p.contains("ai-workspace")));
        assert!(!exported_paths.iter().any(|p| p.contains("shell.db")));

        // Target machine has its own display-settings.kdl + existing appearance.json
        let dst_roots = PortableBundleRoots {
            niri_dir: tmp.join("dst/niri"),
            xdg_config_dir: tmp.join("dst/config"),
            state_dir: tmp.join("dst/state"),
            backups_root: tmp.join("dst/state/config-backups"),
        };
        fs::create_dir_all(dst_roots.niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&dst_roots.state_dir).unwrap();
        fs::write(
            dst_roots.niri_dir.join("conf/display-settings.kdl"),
            "output \"eDP-1\" { scale 1.5; }\n",
        )
        .unwrap();
        fs::write(
            dst_roots.state_dir.join("appearance.json"),
            r#"{"preset_id":"old-theme"}"#,
        )
        .unwrap();

        let preview = preview_portable_bundle_in(&dst_roots, &bundle_path)
            .await
            .unwrap();
        assert!(preview.has_niri_kdl);
        assert!(
            preview
                .archive_entries
                .iter()
                .any(|e| e.archive_path == "state/appearance.json"
                    && e.existing_target_will_overwrite)
        );

        let imported = import_portable_bundle_transactional_in(&dst_roots, &bundle_path)
            .await
            .unwrap();
        assert!(imported.backup_count >= 1);
        assert_eq!(
            fs::read_to_string(dst_roots.niri_dir.join("conf/display-settings.kdl")).unwrap(),
            "output \"eDP-1\" { scale 1.5; }\n"
        );
        assert_eq!(
            fs::read_to_string(dst_roots.state_dir.join("appearance.json")).unwrap(),
            r#"{"preset_id":"miku-teal"}"#
        );
        assert_eq!(
            fs::read_to_string(
                dst_roots
                    .xdg_config_dir
                    .join("environment.d/61-niridesk-user-env.conf")
            )
            .unwrap(),
            "EDITOR=nvim\nPROTON_ENABLE_WAYLAND=1\n"
        );
        let bak_list = crate::list_all_config_backups_in(&dst_roots.backups_root, 10);
        assert!(!bak_list.is_empty());

        // 3. Invalid KDL in a crafted bundle must be rejected BEFORE mutating dst_roots
        if command_in_path("niri") {
            let bad_src = tmp.join("bad_stage");
            fs::create_dir_all(bad_src.join("niri/conf")).unwrap();
            let bad_kdl = b"input { invalid-kdl-directive-xyz {{{";
            fs::write(bad_src.join("niri/conf/input.kdl"), bad_kdl).unwrap();
            let bad_manifest = PortableBundleManifest {
                format_version: BUNDLE_FORMAT_VERSION,
                created_at_ms: current_unix_ms(),
                niridesk_version: "0.1.0".into(),
                files: vec![PortableBundleFileMeta {
                    archive_path: "niri/conf/input.kdl".into(),
                    category: PortableFileCategory::NiriConfig,
                    byte_len: bad_kdl.len() as u64,
                    sha256: sha256_hex(bad_kdl),
                }],
                excluded_note: String::new(),
            };
            fs::write(
                bad_src.join(BUNDLE_MANIFEST_FILENAME),
                serde_json::to_vec(&bad_manifest).unwrap(),
            )
            .unwrap();
            let bad_tar = tmp.join("bad-kdl.tar.gz");
            {
                let out_file = fs::File::create(&bad_tar).unwrap();
                let gz = flate2::write::GzEncoder::new(out_file, flate2::Compression::default());
                let mut builder = tar::Builder::new(gz);
                for rel in [BUNDLE_MANIFEST_FILENAME, "niri/conf/input.kdl"] {
                    let data = fs::read(bad_src.join(rel)).unwrap();
                    let mut hdr = tar::Header::new_gnu();
                    hdr.set_size(data.len() as u64);
                    hdr.set_mode(0o600);
                    hdr.set_cksum();
                    builder.append_data(&mut hdr, rel, &data[..]).unwrap();
                }
                let gz = builder.into_inner().unwrap();
                gz.finish().unwrap();
            }
            let import_bad = import_portable_bundle_transactional_in(&dst_roots, &bad_tar).await;
            assert!(import_bad.is_err());
            assert!(
                fs::read_to_string(dst_roots.niri_dir.join("conf/input.kdl"))
                    .unwrap()
                    .contains("numlock")
            );
        }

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

    #[tokio::test]
    async fn bundle_import_rejects_duplicate_manifest_entries_and_curdir_paths() {
        assert!(normalize_bundle_entry_path("niri/./config.kdl", false).is_err());
        assert!(normalize_bundle_entry_path("././niri/config.kdl", false).is_err());
        assert_eq!(
            normalize_bundle_entry_path("./niri/config.kdl", false).unwrap(),
            "niri/config.kdl"
        );

        let tmp = unique_tmp_dir("bundle-dup-manifest");
        let dst_roots = PortableBundleRoots {
            niri_dir: tmp.join("dst/niri"),
            xdg_config_dir: tmp.join("dst/config"),
            state_dir: tmp.join("dst/state"),
            backups_root: tmp.join("dst/state/config-backups"),
        };
        let dup_tar = tmp.join("dup.tar.gz");
        {
            let f = fs::File::create(&dup_tar).unwrap();
            let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut builder = tar::Builder::new(gz);
            let data = b"{\"preset_id\":\"ok\"}";
            let good_sha = sha256_hex(data);
            let manifest = PortableBundleManifest {
                format_version: BUNDLE_FORMAT_VERSION,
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
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn bundle_import_rejects_gzip_bomb_before_unbounded_decompression() {
        use std::io::Write;

        let tmp = unique_tmp_dir("bundle-gzip-bomb");
        let dst_roots = PortableBundleRoots {
            niri_dir: tmp.join("dst/niri"),
            xdg_config_dir: tmp.join("dst/config"),
            state_dir: tmp.join("dst/state"),
            backups_root: tmp.join("dst/state/config-backups"),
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

    #[tokio::test]
    async fn bundle_import_rejects_fifo_len_mismatch_and_bad_env_and_export_skips_symlink_dir() {
        use std::os::unix::ffi::OsStrExt;

        let tmp = unique_tmp_dir("bundle-sec-extra");
        let dst_roots = PortableBundleRoots {
            niri_dir: tmp.join("dst/niri"),
            xdg_config_dir: tmp.join("dst/config"),
            state_dir: tmp.join("dst/state"),
            backups_root: tmp.join("dst/state/config-backups"),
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
                format_version: BUNDLE_FORMAT_VERSION,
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
        write_bundle(&len_tar, "state/appearance.json", ok_body, ok_body.len() as u64 + 1);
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
            backups_root: tmp.join("src/state/config-backups"),
        };
        let real_conf = tmp.join("outside_conf");
        fs::create_dir_all(&src_roots.niri_dir).unwrap();
        fs::create_dir_all(&real_conf).unwrap();
        fs::write(src_roots.niri_dir.join("config.kdl"), "// ok\n").unwrap();
        fs::write(real_conf.join("input.kdl"), "// outside\n").unwrap();
        std::os::unix::fs::symlink(&real_conf, src_roots.niri_dir.join("conf")).unwrap();
        let out_tar = tmp.join("exported.tar.gz");
        let exported = export_portable_bundle_from(&src_roots, &out_tar)
            .await
            .unwrap();
        assert!(exported.manifest.files.iter().any(|f| f.archive_path == "niri/config.kdl"));
        assert!(!exported.manifest.files.iter().any(|f| f.archive_path == "niri/conf/input.kdl"));

        let _ = fs::remove_dir_all(&tmp);
    }
