//! Unit tests for `niridesk_sys::aur_onboarding`.

use super::deprecated_rank::*;
use super::deprecated_rpc::*;
use super::deprecated_scoring::*;
use super::helper_conf::*;
use super::helper_detect::*;
use super::region_mirrors::*;
use crate::app_store_and_netsec::RepoSearchResult;
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

    use crate::arch_mirrors_bundle::{parse_mirrorlist, render_mirrorlist};
    use crate::system_ops::current_unix_ms;
    use std::os::unix::fs::PermissionsExt;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-aur-onboard-{tag}-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn env_probe_detects_helpers_base_devel_repos_and_prefs() {
        let tmp = make_temp_dir("probe");
        let local_db = tmp.join("local");
        fs::create_dir_all(local_db.join("base-devel-1-3")).unwrap();
        fs::create_dir_all(local_db.join("git-2.49.0-1")).unwrap();

        let pacman_conf = tmp.join("pacman.conf");
        fs::write(
            &pacman_conf,
            "[options]\nParallelDownloads = 5\n# [multilib]\n[multilib] # enabled\n#[archlinuxcn]\n",
        )
        .unwrap();

        let paru_conf = tmp.join("paru.conf");
        fs::write(
            &paru_conf,
            "[options]\nBottomUp\n#SudoLoop\nDevel\nAurUrl = https://aur.archlinux.org\n",
        )
        .unwrap();

        let yay_conf = tmp.join("config.json");
        let paths = AurProbePaths {
            pacman_local_db: local_db,
            pacman_conf,
            paru_conf,
            yay_config_json: yay_conf,
        };

        let status = probe_aur_environment_in(&paths, |bin| matches!(bin, "paru" | "git" | "curl"));
        assert!(status.paru_installed);
        assert!(!status.yay_installed);
        assert_eq!(status.active_helper.as_deref(), Some("paru"));
        assert!(status.base_devel_installed);
        assert!(status.git_installed);
        assert!(status.curl_installed);
        assert!(!status.reflector_installed);
        assert!(status.multilib_enabled);
        assert!(!status.archlinuxcn_enabled);
        assert!(status.paru_conf_exists);
        assert!(!status.yay_conf_exists);
        assert!(status.helper_prefs.bottom_up);
        assert!(!status.helper_prefs.sudo_loop);
        assert!(status.helper_prefs.devel);
        assert_eq!(
            status.helper_prefs.aur_url.as_deref(),
            Some("https://aur.archlinux.org")
        );

        // False positive guard: `base-devel-extra-1-1` alone must NOT count as `base-devel`.
        let local_db2 = tmp.join("local2");
        fs::create_dir_all(local_db2.join("base-devel-extra-1-1")).unwrap();
        let paths2 = AurProbePaths {
            pacman_local_db: local_db2,
            ..paths
        };
        let status2 = probe_aur_environment_in(&paths2, |bin| bin == "yay");
        assert_eq!(status2.active_helper.as_deref(), Some("yay"));
        assert!(!status2.base_devel_installed);

        // Fallback check: `makepkg` + `gcc` + `patch` satisfies `base_devel_installed`.
        let status3 =
            probe_aur_environment_in(&paths2, |bin| matches!(bin, "makepkg" | "gcc" | "patch"));
        assert!(status3.base_devel_installed);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn aur_helper_install_command_uses_syu_needed_and_positional_args() {
        let (_prog, paru_args) = build_aur_helper_install_command(AurHelperChoice::ParuBin);
        let script = &paru_args[3];
        assert!(script.contains("sudo pacman -Syu --needed base-devel git"));
        assert!(!script.contains("pacman -Sy "));
        assert!(script.contains("mktemp -d"));
        assert!(script.contains("makepkg -si"));
        assert!(script.contains("rm -rf -- \"$tmpdir\""));
        assert_eq!(paru_args[5], "https://aur.archlinux.org/paru-bin.git");
        assert_eq!(paru_args[6], "paru-bin");

        let (_prog2, yay_args) = build_aur_helper_install_command(AurHelperChoice::YayBin);
        assert_eq!(yay_args[5], "https://aur.archlinux.org/yay-bin.git");
        assert_eq!(yay_args[6], "yay-bin");
    }

    #[test]
    fn mirror_presets_prepend_dedup_and_render_cleanly() {
        let presets = curated_mirror_region_presets();
        assert_eq!(presets.len(), 5);

        let raw = "## Existing\n#Server = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch\nServer = https://example.org/archlinux/$repo/os/$arch\n";
        let doc = parse_mirrorlist(raw);
        let merged = merge_mirror_preset_into_doc(&doc, MirrorRegionPreset::ChinaMainland);

        // 6 China preset mirrors + 1 non-duplicate existing mirror (TUNA deduplicated case-insensitively).
        assert_eq!(merged.len(), 7);
        assert!(merged[0].url.contains("mirrors.ustc.edu.cn"));
        assert!(merged[0].enabled);
        assert!(merged.last().unwrap().url.contains("example.org"));
        assert_eq!(merged.iter().enumerate().filter(|(i, e)| e.id != *i).count(), 0);

        let rendered = render_mirrorlist(&doc, &merged).unwrap();
        assert!(rendered.contains("Server = https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"));
        assert!(rendered.contains("Server = https://example.org/archlinux/$repo/os/$arch"));
    }

    #[test]
    fn aur_url_validation_accepts_https_and_rejects_http_and_injection() {
        assert_eq!(
            validate_aur_url("https://aur.archlinux.org/").unwrap(),
            "https://aur.archlinux.org"
        );
        assert!(validate_aur_url("https://mirror.example.com:8443/aur").is_ok());
        assert!(validate_aur_url("http://aur.archlinux.org").is_err());
        assert!(validate_aur_url("file:///etc/passwd").is_err());
        assert!(validate_aur_url("https://user:pass@aur.archlinux.org").is_err());
        assert!(validate_aur_url("https://aur.archlinux.org;id").is_err());
        assert!(validate_aur_url("https://aur.archlinux.org\nEvil").is_err());
        assert!(validate_aur_url("-o /tmp/pwn").is_err());
        assert!(!curated_aur_url_presets().is_empty());
    }

    #[test]
    fn paru_conf_and_yay_json_roundtrip_and_preserve_unknown_entries() {
        let orig_paru = "# User comment\n[options]\nPgpFetch\n#BottomUp\nSudoLoop\nAurUrl = https://old.example.com\n\n[bin]\nFileManager = yazi\n";
        let prefs = AurHelperPrefs {
            bottom_up: true,
            sudo_loop: false,
            devel: true,
            clean_after: true,
            aur_url: Some("https://aur.archlinux.org".to_string()),
        };
        let patched = patch_paru_conf(orig_paru, &prefs).unwrap();
        assert!(patched.contains("PgpFetch"));
        assert!(patched.contains("FileManager = yazi"));
        assert!(patched.contains("\nBottomUp\n"));
        assert!(patched.contains("\n#SudoLoop\n"));
        assert!(patched.contains("\nDevel\n"));
        assert!(patched.contains("\nCleanAfter\n"));
        assert!(patched.contains("AurUrl = https://aur.archlinux.org"));
        assert_eq!(parse_paru_conf(&patched), prefs);

        // Clearing `aur_url` comments out the previous URL without deleting it.
        let cleared = AurHelperPrefs {
            aur_url: None,
            ..prefs.clone()
        };
        let patched_cleared = patch_paru_conf(&patched, &cleared).unwrap();
        assert!(patched_cleared.contains("#AurUrl = https://aur.archlinux.org"));
        assert_eq!(parse_paru_conf(&patched_cleared).aur_url, None);

        // Yay config.json preserves unrelated keys.
        let orig_yay = r#"{"sortby":"votes","requestsplitn":150,"bottomup":false}"#;
        let patched_yay = patch_yay_config_json(orig_yay, &prefs).unwrap();
        let val: Value = serde_json::from_str(&patched_yay).unwrap();
        assert_eq!(val["sortby"], "votes");
        assert_eq!(val["requestsplitn"], 150);
        assert_eq!(val["bottomup"], true);
        assert_eq!(val["sudoloop"], false);
        assert_eq!(val["devel"], true);
        assert_eq!(val["cleanAfter"], true);
        assert_eq!(val["aururl"], "https://aur.archlinux.org");
        assert_eq!(parse_yay_config_json(&patched_yay).unwrap(), prefs);

        // Atomic backup-backed saves write mode 0o600 and create backup files.
        let tmp = make_temp_dir("save");
        let backups = tmp.join("backups");
        let paru_path = tmp.join("paru.conf");
        let yay_path = tmp.join("config.json");
        fs::write(&paru_path, orig_paru).unwrap();
        fs::write(&yay_path, orig_yay).unwrap();

        let b1 = save_paru_conf_in(&paru_path, &backups, &prefs).unwrap();
        let b2 = save_yay_config_json_in(&yay_path, &backups, &prefs).unwrap();
        assert!(b1.is_some());
        assert!(b2.is_some());
        assert_eq!(
            fs::symlink_metadata(&paru_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::symlink_metadata(&yay_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normalize_stem_strips_variant_suffixes_iteratively_with_min_len() {
        assert_eq!(normalize_package_stem("antigravity-latest-bin"), "antigravity");
        assert_eq!(normalize_package_stem("visual-studio-code-bin"), "visual-studio-code");
        assert_eq!(normalize_package_stem("google-chrome-beta"), "google-chrome");
        assert_eq!(normalize_package_stem("mytool-git-bin"), "mytool");
        assert_eq!(normalize_package_stem("a-bin"), "a-bin");
        assert_eq!(normalize_package_stem("neovim"), "neovim");
    }

    #[test]
    fn aur_rpc_parser_and_health_classifier_handle_all_states() {
        let sample = r#"{
            "version": 5,
            "type": "multiinfo",
            "resultcount": 3,
            "results": [
                {
                    "Name": "healthy-pkg",
                    "Version": "2.0.0-1",
                    "Description": "Active tool",
                    "Maintainer": "alice",
                    "NumVotes": 42,
                    "Popularity": 3.5,
                    "OutOfDate": null,
                    "Provides": ["healthy=2.0"],
                    "Replaces": [],
                    "Conflicts": []
                },
                {
                    "Name": "orphan-pkg",
                    "Version": "1.0.0-1",
                    "Description": "Abandoned",
                    "Maintainer": null,
                    "NumVotes": 5,
                    "Popularity": 0.1,
                    "OutOfDate": null
                },
                {
                    "Name": "stale-pkg",
                    "Version": "0.9-1",
                    "Description": "Flagged old",
                    "Maintainer": "bob",
                    "NumVotes": 10,
                    "Popularity": 1.2,
                    "OutOfDate": 1730000000
                }
            ]
        }"#;

        let parsed = parse_aur_rpc_v5_results(sample).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            classify_foreign_package(Some(&parsed[0])),
            ForeignPackageHealthStatus::Healthy
        );
        assert_eq!(
            classify_foreign_package(Some(&parsed[1])),
            ForeignPackageHealthStatus::Orphaned
        );
        assert_eq!(
            classify_foreign_package(Some(&parsed[2])),
            ForeignPackageHealthStatus::OutOfDate {
                flagged_epoch: 1730000000
            }
        );
        assert_eq!(
            classify_foreign_package(None),
            ForeignPackageHealthStatus::RemovedFromAur
        );

        let err_json = r#"{"version":5,"type":"error","error":"Too many package results."}"#;
        assert!(parse_aur_rpc_v5_results(err_json).is_err());
    }

    #[test]
    fn replacement_ranker_prioritizes_official_then_maintained_aur_and_skips_self() {
        let official = vec![RepoSearchResult {
            repo: "extra".to_string(),
            name: "foo".to_string(),
            version: "3.1.0-1".to_string(),
            description: "Official foo".to_string(),
            installed: false,
            is_aur: false,
        }];
        let aur = vec![
            AurRpcPackageInfo {
                name: "foo-latest-bin".to_string(),
                version: "2.0-1".to_string(),
                description: "Self".to_string(),
                maintainer: None,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-bin".to_string(),
                version: "3.1.0-1".to_string(),
                description: "Maintained bin".to_string(),
                maintainer: Some("carol".to_string()),
                num_votes: 120,
                popularity: 8.5,
                provides: vec!["foo=3.1.0".to_string()],
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-dead-git".to_string(),
                version: "1.0-1".to_string(),
                description: "Orphan git".to_string(),
                maintainer: None,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-next-bin".to_string(),
                version: "3.2.0-1".to_string(),
                description: "Explicit replacement".to_string(),
                maintainer: Some("dave".to_string()),
                num_votes: 30,
                popularity: 4.0,
                replaces: vec!["foo-latest-bin".to_string()],
                ..Default::default()
            },
        ];

        let ranked = rank_replacement_candidates(
            "foo-latest-bin",
            "foo",
            &official,
            &aur,
            &HashSet::new(),
        );
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].name, "foo");
        assert!(ranked[0].is_official);
        assert_eq!(ranked[1].name, "foo-next-bin");
        assert_eq!(ranked[2].name, "foo-bin");
        assert!(!ranked.iter().any(|c| c.name == "foo-latest-bin"));
        assert!(!ranked.iter().any(|c| c.name == "foo-dead-git"));
    }

    #[test]
    fn replacement_ranker_sanitizes_non_finite_popularity() {
        let aur = vec![
            AurRpcPackageInfo {
                name: "bar-nan-bin".to_string(),
                version: "1.0-1".to_string(),
                description: "NaN popularity".to_string(),
                maintainer: Some("alice".to_string()),
                popularity: f64::NAN,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "bar-inf-bin".to_string(),
                version: "1.0-1".to_string(),
                description: "Inf popularity".to_string(),
                maintainer: Some("bob".to_string()),
                popularity: f64::INFINITY,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "bar-neginf-bin".to_string(),
                version: "1.0-1".to_string(),
                description: "Neg inf popularity".to_string(),
                maintainer: Some("carol".to_string()),
                popularity: f64::NEG_INFINITY,
                ..Default::default()
            },
        ];

        let ranked = rank_replacement_candidates("bar-old", "bar", &[], &aur, &HashSet::new());
        assert_eq!(ranked.len(), 3);
        for cand in &ranked {
            assert!(cand.popularity.is_finite());
            assert_eq!(cand.popularity, 0.0);
        }
        assert!(ranked.iter().all(|c| c.score == ranked[0].score));
    }

    #[test]
    fn migration_command_blocks_core_and_injection_and_uses_safe_flags() {
        let off = build_terminal_migrate_package_command("foo-latest-bin", "foo", false).unwrap();
        let off_script = &off[4];
        assert!(off_script.contains("sudo pacman -Syu --needed -- \"$new_pkg\""));
        assert!(off_script.contains("sudo pacman -Rn -- \"$old_pkg\""));
        assert!(!off_script.contains("-Sy "));
        assert!(!off_script.contains("-Rns"));
        assert_eq!(off[6], "foo-latest-bin");
        assert_eq!(off[7], "foo");

        let aur = build_terminal_migrate_package_command("foo-latest-bin", "foo-bin", true).unwrap();
        let aur_script = &aur[4];
        assert!(aur_script.contains("-S -- \"$new_pkg\""));
        assert!(aur_script.contains("sudo pacman -Rn -- \"$old_pkg\""));
        assert!(!aur_script.contains("-Rns"));

        assert!(build_terminal_migrate_package_command("systemd", "foo", false).is_err());
        assert!(build_terminal_migrate_package_command("foo", "foo", false).is_err());
        assert!(build_terminal_migrate_package_command("foo;id", "bar", false).is_err());
        assert!(build_terminal_migrate_package_command("foo", "--noconfirm", false).is_err());
        assert_eq!(
            aur_package_web_url("paru-bin").unwrap(),
            "https://aur.archlinux.org/packages/paru-bin"
        );
        assert!(aur_package_web_url("../evil").is_err());
    }

    #[test]
    fn save_helper_confs_reject_symlink_targets() {
        let dir = make_temp_dir("symlink-reject");
        let real_paru = dir.join("real-paru.conf");
        let real_yay = dir.join("real-yay.json");
        fs::write(&real_paru, "[options]\n").unwrap();
        fs::write(&real_yay, "{}\n").unwrap();
        let sym_paru = dir.join("paru.conf");
        let sym_yay = dir.join("config.json");
        std::os::unix::fs::symlink(&real_paru, &sym_paru).unwrap();
        std::os::unix::fs::symlink(&real_yay, &sym_yay).unwrap();
        let backups = dir.join("backups");
        let prefs = AurHelperPrefs::default();

        assert!(save_paru_conf_in(&sym_paru, &backups, &prefs).is_err());
        assert!(save_yay_config_json_in(&sym_yay, &backups, &prefs).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn aur_url_rejects_bidi_metadata_noncanonical_ipv4_and_signed_port() {
        for bad in [
            "https://aur.example.org/\u{202E}rpc",
            "https://169.254.169.254/latest",
            "https://2852039166/",
            "https://0xa9fea9fe/",
            "https://[::ffff:169.254.169.254]/",
            "https://[fd00:ec2::254]/",
            "https://metadata.google.internal/",
            "https://aur.example.org:+443/",
        ] {
            assert!(validate_aur_url(bad).is_err(), "expected reject for {bad:?}");
        }
    }

    #[test]
    fn aur_rpc_and_qm_sanitize_bidi_invalid_names_and_enforce_caps() {
        let long_desc = "x".repeat(700);
        let many_deps: Vec<String> = (0..80).map(|i| format!("dep-{i}\u{202E}\x07")).collect();
        let mut results = vec![
            serde_json::json!({
                "Name": "--noconfirm",
                "Version": "1.0",
                "Description": "evil flag"
            }),
            serde_json::json!({
                "Name": "bad\u{202E}pkg",
                "Version": "1.0",
                "Description": "bidi name"
            }),
            serde_json::json!({
                "Name": "UpperCase",
                "Version": "1.0",
                "Description": "uppercase rejected"
            }),
            serde_json::json!({
                "Name": "good-pkg",
                "Version": "1.0\u{202E}\t-1\x1b",
                "Description": format!("Fast\t\u{202E}\x07{long_desc}"),
                "Maintainer": "alice\u{2066}\n\x07",
                "NumVotes": 5,
                "Popularity": -3.5,
                "Provides": many_deps,
            }),
        ];
        for i in 0..530 {
            results.push(serde_json::json!({
                "Name": format!("pkg-{i}"),
                "Version": "1.0-1",
            }));
        }
        let payload = serde_json::json!({ "version": 5, "type": "search", "results": results });
        let parsed = parse_aur_rpc_v5_results(&payload.to_string()).unwrap();
        // 3 invalid names are skipped before applying the 512 valid-record cap.
        assert_eq!(parsed.len(), 512);
        let good = &parsed[0];
        assert_eq!(good.name, "good-pkg");
        assert_eq!(good.version, "1.0 -1");
        assert_eq!(good.maintainer.as_deref(), Some("alice"));
        assert_eq!(good.popularity, 0.0);
        assert!(good.description.chars().count() <= 512);
        assert!(!good.description.contains('\u{202E}'));
        assert_eq!(good.provides.len(), 64);
        assert!(good.provides.iter().all(|d| !d.contains('\u{202E}') && !d.contains('\x07')));

        let err_json = r#"{"version":5,"type":"error","error":"bad\u202E\tmsg\u0007"}"#;
        let err_msg = parse_aur_rpc_v5_results(err_json).unwrap_err().to_string();
        assert!(err_msg.contains("bad msg"));
        assert!(!err_msg.contains('\u{202E}'));

        let qm = parse_pacman_qm_output("good-pkg 1.0\u{202E}\x07-1\n");
        assert_eq!(qm.len(), 1);
        assert_eq!(qm[0].version, "1.0-1");
    }

    #[test]
    fn aur_rpc_and_dep_arrays_skip_leading_invalid_rows_beyond_cap() {
        // 520 invalid entries (> MAX_AUR_RPC_RESULTS = 512) before a valid record whose
        // Provides array has 70 invalid/blank entries (> MAX_AUR_DEP_ENTRIES = 64) before a valid dep.
        let mut results: Vec<Value> = (0..520)
            .map(|i| {
                if i % 2 == 0 {
                    Value::Null
                } else {
                    serde_json::json!({"Name": "--bad-flag", "Version": "1.0"})
                }
            })
            .collect();
        let mut provides: Vec<Value> = (0..70)
            .map(|i| {
                if i % 2 == 0 {
                    Value::from(i)
                } else {
                    Value::from("\u{202E}\x07   ")
                }
            })
            .collect();
        provides.push(Value::from("valid-dep=2.0"));
        results.push(serde_json::json!({
            "Name": "after-skip-pkg",
            "Version": "2.0-1",
            "Provides": provides,
        }));
        let payload = serde_json::json!({"version": 5, "type": "search", "results": results});
        let parsed = parse_aur_rpc_v5_results(&payload.to_string()).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "after-skip-pkg");
        assert_eq!(parsed[0].provides, vec!["valid-dep=2.0"]);
    }

    #[test]
    fn out_of_date_package_rejects_downgrades_and_unrelated_companions() {
        let ctx = FlaggedPackageContext {
            name: "antigravity", stem: "antigravity",
            status: &ForeignPackageHealthStatus::OutOfDate { flagged_epoch: 1797638880 },
            installed_version: "2.42.0-1", aur_version: Some("2.42.0-1"), num_votes: 30,
        };
        let aur = vec![
            AurRpcPackageInfo {
                name: "antigravity-appimage".into(), version: "2.31.2-1".into(),
                maintainer: Some("spinualexandru".into()), ..Default::default()
            },
            AurRpcPackageInfo {
                name: "antigravity-ide".into(), version: "2.10.0-1".into(),
                maintainer: Some("kIERO".into()), num_votes: 86, popularity: 2.32, ..Default::default()
            },
            AurRpcPackageInfo {
                name: "antigravity-tools-bin".into(), version: "5.0.8-2".into(),
                maintainer: Some("theorangeguo".into()), num_votes: 6, popularity: 0.48, ..Default::default()
            },
        ];
        assert!(rank_replacement_candidates_with_context(&ctx, &[], &aur, &HashSet::new()).is_empty());

        let mut with_newer = aur;
        with_newer.push(AurRpcPackageInfo {
            name: "antigravity-bin".into(), version: "2.44.0-1".into(),
            maintainer: Some("alice".into()), num_votes: 2, ..Default::default()
        });
        let r1 = rank_replacement_candidates_with_context(&ctx, &[], &with_newer, &HashSet::new());
        assert_eq!(r1.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["antigravity-bin"]);

        let official = vec![RepoSearchResult {
            repo: "extra".into(), name: "antigravity".into(), version: "2.42.0-1".into(),
            description: "Official".into(), installed: false, is_aur: false,
        }];
        let r2 = rank_replacement_candidates_with_context(&ctx, &official, &with_newer, &HashSet::new());
        assert_eq!(r2[0].name, "antigravity");
        assert!(r2[0].is_official);
    }

    #[test]
    fn orphaned_package_prefers_newer_exact_stem_and_drops_zero_vote_downgrade() {
        let ctx = FlaggedPackageContext {
            name: "antigravity-latest-bin", stem: "antigravity",
            status: &ForeignPackageHealthStatus::Orphaned,
            installed_version: "2.40.0-1", aur_version: Some("2.40.0-1"), num_votes: 0,
        };
        let aur = vec![
            AurRpcPackageInfo {
                name: "antigravity".into(), version: "2.42.0-1".into(),
                maintainer: Some("AlphaLynx".into()), num_votes: 30, popularity: 5.6,
                out_of_date: Some(1797638880), ..Default::default()
            },
            AurRpcPackageInfo {
                name: "antigravity-tools-bin".into(), version: "5.0.8-2".into(),
                maintainer: Some("theorangeguo".into()), num_votes: 6, popularity: 0.48, ..Default::default()
            },
            AurRpcPackageInfo {
                name: "antigravity-appimage".into(), version: "2.31.2-1".into(),
                maintainer: Some("spinualexandru".into()), ..Default::default()
            },
        ];
        let ranked = rank_replacement_candidates_with_context(&ctx, &[], &aur, &HashSet::new());
        assert_eq!(ranked[0].name, "antigravity");
        assert!(!ranked.iter().any(|c| c.name == "antigravity-appimage"));
    }
