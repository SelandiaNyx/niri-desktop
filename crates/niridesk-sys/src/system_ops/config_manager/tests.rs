use std::os::unix::fs::PermissionsExt;

use crate::system_ops::current_unix_ms;
use super::backups::prune_old_backups;
use super::*;

#[tokio::test]
async fn config_manager_diff_backup_and_undo_reject_read_only_targets() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-cfgmgr-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let state_dir = tmp.join("state");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
        )
        .unwrap();
        let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
        let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
        fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
        fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
        fs::write(
            niri_dir.join("conf/desktop-settings.kdl"),
            "layout {\n    gaps 28\n}\n",
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, state_dir.join("config-backups"));
        let diff = mgr
            .preview_diff("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .unwrap();
        assert!(diff.contains("-    gaps 28"));
        assert!(diff.contains("+    gaps 12"));

        // Read-only `/etc` entries (such as `/etc/fstab`) must strictly reject saves!
        assert!(matches!(
            mgr.save_config_with_backup("etc.fstab", "UUID=deadbeef / btrfs defaults 0 0\n")
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Save with backup + one-click undo
        let bak = mgr
            .save_config_with_backup("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .await
            .unwrap();
        assert!(bak.is_some());
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 12")
        );

        mgr.undo_last_change("niri.desktop_settings")
            .await
            .expect("one-click undo");
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 28")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn strict_toml_and_ini_validation_catches_malformed_syntax() {
        assert!(validate_toml_or_ini("[window]\nopacity = 0.95\n", true).is_ok());
        assert!(validate_toml_or_ini("[window]\nopacity = \"0.95\n", true).is_err());
        assert!(validate_toml_or_ini("===\n", true).is_err());
        assert!(validate_toml_or_ini("[unclosed\n", false).is_err());
    }

    #[tokio::test]
    async fn same_ms_config_backups_never_collide_and_large_diff_bounds_output() {
        let tmp = env::temp_dir().join(format!("niridesk-backup-seq-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let bak_dir = tmp.join("backups");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir);

        let pac = xdg_dir.join("alacritty/alacritty.toml");
        fs::create_dir_all(pac.parent().unwrap()).unwrap();
        fs::write(&pac, "[window]\nopacity = 0.8\n").unwrap();

        // Two consecutive saves inside the same millisecond must keep distinct backup IDs
        let b1 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 0.9\n")
            .await
            .unwrap()
            .unwrap();
        let b2 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 1.0\n")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(b1.backup_id, b2.backup_id);
        assert!(b2.created_at_ms > b1.created_at_ms);
        assert_eq!(mgr.list_backups("app.alacritty").len(), 2);

        mgr.undo_last_change("app.alacritty").await.unwrap();
        assert_eq!(
            fs::read_to_string(&pac).unwrap(),
            "[window]\nopacity = 0.9\n"
        );

        // Large diff (> 2500 lines) triggers bounded fallback without huge allocation
        let big_a: String = (0..2500).map(|i| format!("old-{i}\n")).collect();
        let big_b: String = (0..2500).map(|i| format!("new-{i}\n")).collect();
        let diff = generate_unified_diff(&big_a, &big_b, "big.conf");
        assert!(diff.contains("500 more removed lines truncated"));
        assert!(diff.contains("500 more added lines truncated"));

        // Numerical backup pruning across digit boundaries (e.g. 999 vs 1000) keeps newest
        let prune_dir = tmp.join("prune-digits");
        fs::create_dir_all(&prune_dir).unwrap();
        for name in ["999.bak", "1000.bak", "1001.bak"] {
            fs::write(prune_dir.join(name), b"x").unwrap();
        }
        prune_old_backups(&prune_dir, 2);
        assert!(!prune_dir.join("999.bak").exists());
        assert!(prune_dir.join("1000.bak").exists());
        assert!(prune_dir.join("1001.bak").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn full_os_config_discovery_security_guards_validation_and_polkit_args() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-fullos-cfg-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("home/.config");
        let home_dir = tmp.join("home");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside_file = tmp.join("outside-secret.conf");

        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(xdg_dir.join("fish")).unwrap();
        fs::create_dir_all(xdg_dir.join("nvim")).unwrap();
        fs::create_dir_all(xdg_dir.join("zed")).unwrap();
        fs::create_dir_all(etc_dir.join("sysctl.d")).unwrap();
        fs::create_dir_all(etc_dir.join("tmpfiles.d")).unwrap();
        fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
        fs::create_dir_all(etc_dir.join("udev/rules.d")).unwrap();
        fs::create_dir_all(etc_dir.join("sudoers.d")).unwrap();

        fs::write(niri_dir.join("conf/render-guard.kdl"), "// render guard\n").unwrap();
        fs::write(niri_dir.join("conf/custom-binds.kdl"), "// custom binds\n").unwrap();
        fs::write(
            niri_dir.join("conf/custom-window-rules.kdl"),
            "// custom window rules\n",
        )
        .unwrap();
        fs::write(niri_dir.join("conf/local.kdl"), "// local overrides\n").unwrap();
        fs::write(
            xdg_dir.join("fish/config.fish"),
            "set -gx EDITOR nvim; echo ok\n",
        )
        .unwrap();
        fs::write(xdg_dir.join("nvim/init.lua"), "vim.opt.number = true\n").unwrap();
        fs::write(xdg_dir.join("zed/settings.json"), "{\"theme\":\"Ayu\"}\n").unwrap();
        fs::write(home_dir.join(".bashrc"), "[[ $- != *i* ]] && return\n").unwrap();

        // Curated & dynamically discovered /etc files + forbidden/escaping targets
        fs::write(
            etc_dir.join("pacman.conf"),
            "[options]\nColor\nParallelDownloads = 10\n",
        )
        .unwrap();
        fs::write(etc_dir.join("fstab"), "UUID=1234 / btrfs rw 0 1\n").unwrap();
        fs::write(
            etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
            "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
            "vm.swappiness = 60\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/50-custom-net.conf"),
            "net.ipv4.tcp_fastopen = 3\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("udev/rules.d/65-niridesk-rgb.rules"),
            "SUBSYSTEM==\"hidraw\", MODE=\"0660\", TAG+=\"uaccess\"\n",
        )
        .unwrap();
        fs::write(etc_dir.join("shadow"), "root:*:19000:0:99999:7:::\n").unwrap();
        fs::write(&outside_file, "secret=1\n").unwrap();
        std::os::unix::fs::symlink(
            &outside_file,
            etc_dir.join("sysctl.d/99-escape.conf"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            etc_dir.join("shadow"),
            etc_dir.join("modprobe.d/shadow.conf"),
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir)
            .with_home_dir(&home_dir)
            .with_etc_root(&etc_dir);
        let cat = mgr.catalog();

        // 1. Niri includes isolated render-guard, custom-binds, conf/local.kdl & GPU-agnostic env description
        assert!(cat.iter().any(|e| {
            e.id == "niri.render_guard"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/render-guard.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| {
            e.id == "niri.custom_binds"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/custom-binds.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| {
            e.id == "niri.custom_window_rules"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/custom-window-rules.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| e.id == "niri.local" && e.exists));
        let env_entry = cat.iter().find(|e| e.id == "niri.environment").unwrap();
        assert!(!env_entry.description_en.contains("Arc B580"));
        assert!(!env_entry.description_zh.contains("Arc B580"));

        // 2. DesktopApps dotfiles discovered with exists=true/false accurately
        assert!(cat.iter().any(|e| e.id == "app.fish" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.nvim" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.bashrc" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.zed" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.yazi" && !e.exists));

        // 3. No Intel-only xe-display-stability.conf when absent; curated not duplicated by scan
        assert!(!cat.iter().any(|e| e.id == "etc.xe_psr"));
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"))
                .count(),
            1
        );
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("sysctl.d/99-niridesk-studio.conf"))
                .count(),
            1
        );

        // 4. Dynamic /etc discovery finds safe files, skips escaping/sensitive symlinks
        assert!(cat.iter().any(|e| {
            e.id == "etc.sysctl.50-custom-net.conf" && e.requires_polkit && !e.read_only
        }));
        assert!(cat.iter().any(|e| {
            e.id == "etc.udev.65-niridesk-rgb.rules" && e.requires_polkit && !e.read_only
        }));
        assert!(!cat.iter().any(|e| e.id.contains("escape")));
        assert!(!cat.iter().any(|e| e.id.contains("shadow")));

        // 5. Conditional xe-display-stability.conf appears ONLY when file exists (and is deduplicated)
        fs::write(
            etc_dir.join("modprobe.d/xe-display-stability.conf"),
            "options xe enable_psr=0\n",
        )
        .unwrap();
        let cat_with_xe = mgr.catalog();
        assert_eq!(
            cat_with_xe
                .iter()
                .filter(|e| e.path == etc_dir.join("modprobe.d/xe-display-stability.conf"))
                .count(),
            1
        );

        // 6. PlainText / Shell / Lua / JSON / Size validation
        mgr.validate_proposed_content("app.fish", "if test -n \"$HOME\"; echo hi; end\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.nvim", "local x = { a = 1 }; return x\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.bashrc", "if [[ -f ~/.bashrc ]]; then echo ok; fi\n")
            .await
            .unwrap();
        assert!(mgr.validate_proposed_content("app.zed", "{bad json").await.is_err());
        assert!(mgr.validate_proposed_content("app.bashrc", "bad\0nul").await.is_err());
        let oversized = "a".repeat(MAX_CONFIG_FILE_BYTES + 1);
        assert!(
            mgr.validate_proposed_content("app.bashrc", &oversized)
                .await
                .is_err()
        );

        // 7. Read-only /etc/fstab rejects validation & undo
        assert!(matches!(
            mgr.validate_proposed_content("etc.fstab", "x").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.undo_last_change("etc.fstab").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Verify expanded `is_sensitive_etc_path` coverage for auth, boot, and key material.
        for sensitive in [
            "/etc/pam.d/system-auth",
            "/etc/pam.d/system-auth.pacnew",
            "/etc/security/faillock.conf",
            "/etc/ssh/sshd_config",
            "/etc/ssh/sshd_config.d/10-custom.conf",
            "/etc/systemd/system/sshd.service",
            "/etc/opasswd",
            "/etc/fstab",
            "/etc/fstab.pacnew",
            "/etc/nsswitch.conf",
            "/etc/shells",
            "/etc/locale.gen",
            "/etc/machine-id",
            "/etc/ssl/private/host.p12",
            "/etc/ssl/private/host.pfx",
            "/etc/ssl/private/store.jks",
            "/etc/ssh/id_ecdsa",
            "/etc/ssh/id_dsa",
        ] {
            assert!(
                is_sensitive_etc_path(Path::new(sensitive)),
                "expected {sensitive} to be classified as sensitive"
            );
        }
        assert!(!is_sensitive_etc_path(Path::new("/etc/pacman.conf")));
        assert!(!is_sensitive_etc_path(Path::new(
            "/etc/sysctl.d/99-niridesk-studio.conf"
        )));

        // 8. Polkit staged payload + argv builder (strictly direct `install -Dm0644`, no shell, blocks sensitive paths)
        let staged = write_staged_polkit_file(b"vm.swappiness = 60\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let stage_parent = staged.file_path.parent().unwrap();
            assert_eq!(
                fs::symlink_metadata(stage_parent).unwrap().permissions().mode() & 0o077,
                0
            );
            assert_eq!(
                fs::symlink_metadata(&staged.file_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read(&staged.file_path).unwrap(), b"vm.swappiness = 60\n");
        }
        let staged_path_copy = staged.file_path.clone();
        let sysctl_entry = mgr.find_entry("etc.sysctl.50-custom-net.conf").unwrap();
        let argv = mgr
            .build_polkit_install_args(&staged.file_path, &sysctl_entry)
            .unwrap();
        assert_eq!(
            argv,
            vec![
                "install".to_string(),
                "-Dm0644".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
                sysctl_entry.path.to_string_lossy().into_owned(),
            ]
        );

        // Forged entry targeting shadow must be rejected!
        let mut forged = sysctl_entry.clone();
        forged.path = etc_dir.join("shadow");
        assert!(matches!(
            mgr.build_polkit_install_args(&staged.file_path, &forged),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        drop(staged);
        assert!(!staged_path_copy.exists());

        // 9. Backup creation & pruning works identically for /etc spec IDs
        let meta =
            create_config_backup_bytes(&bak_dir, "etc.pacman", b"[options]\nColor\n").unwrap();
        assert!(meta.backup_path.is_file());
        assert_eq!(mgr.list_backups("etc.pacman").len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn isolated_wave_dropins_discovery_parent_creation_backup_symlinks_and_validation() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-wave-dropins-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside = tmp.join("outside");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&etc_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir).with_etc_root(&etc_dir);

        // 1. All 5 Wave 1-6 isolated drop-ins are registered cleanly even before creation
        let initial_cat = mgr.catalog();
        for (id, cat, polkit, rel) in [
            (
                "app.niridesk_proxy",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
            ),
            (
                "app.niridesk_user_env",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
            ),
            (
                "app.pipewire_echo_cancel",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf"),
            ),
            (
                "etc.modules_load_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                true,
                etc_dir.join("modules-load.d/99-niridesk-studio.conf"),
            ),
            (
                "etc.modprobe_blacklist_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                true,
                etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
            ),
        ] {
            let entry = initial_cat
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("missing catalog entry {id}"));
            assert_eq!(entry.category, cat);
            assert_eq!(entry.requires_polkit, polkit);
            assert!(!entry.read_only);
            assert!(!entry.exists);
            assert_eq!(entry.path, rel);
            assert_eq!(mgr.read_config_text(id).unwrap(), "");
            assert!(mgr.preview_diff(id, "# test\n").unwrap().contains("+# test"));
        }

        // 2. First write creates missing parent dirs (`environment.d/`, `pipewire/pipewire.conf.d/`)
        //    with strict 0600 permissions for proxy/user-env, and backs up before subsequent overwrite!
        let proxy_v1 = "HTTP_PROXY=http://127.0.0.1:7890\nNO_PROXY=localhost,127.0.0.1,::1\n";
        let proxy_v2 = "HTTP_PROXY=http://127.0.0.1:7891\nNO_PROXY=localhost,127.0.0.1,::1\n";
        assert!(
            mgr.save_config_with_backup("app.niridesk_proxy", proxy_v1)
                .await
                .unwrap()
                .is_none()
        );
        let proxy_path = xdg_dir.join("environment.d/60-niridesk-proxy.conf");
        assert_eq!(
            fs::metadata(&proxy_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let proxy_bak = mgr
            .save_config_with_backup("app.niridesk_proxy", proxy_v2)
            .await
            .unwrap();
        assert!(proxy_bak.is_some());
        mgr.undo_last_change("app.niridesk_proxy").await.unwrap();
        assert_eq!(fs::read_to_string(&proxy_path).unwrap(), proxy_v1);
        assert_eq!(
            fs::metadata(&proxy_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let user_env_v1 = "# User env\nEDITOR=nvim\nQT_QPA_PLATFORM=\"wayland;xcb\"\n";
        assert!(
            mgr.save_config_with_backup("app.niridesk_user_env", user_env_v1)
                .await
                .unwrap()
                .is_none()
        );
        let user_env_path = xdg_dir.join("environment.d/61-niridesk-user-env.conf");
        assert_eq!(
            fs::metadata(&user_env_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let echo_conf = crate::audio_profiles::render_echo_cancel_conf(
            &crate::audio_profiles::EchoCancelOptions::default(),
        );
        assert!(
            mgr.save_config_with_backup("app.pipewire_echo_cancel", &echo_conf)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            xdg_dir
                .join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf")
                .is_file()
        );

        // 3. Domain-specific safety validators catch bad inputs while permitting valid syntax
        assert!(
            mgr.validate_proposed_content("app.niridesk_proxy", "HTTP_PROXY=not-a-url\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_proxy", "BAD_LINE_WITHOUT_EQUALS\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_user_env", "bad_lower=1\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_user_env", "EMPTY=\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content(
                "app.pipewire_echo_cancel",
                "context.modules = [\n  { name = libpipewire-module-echo-cancel\n"
            )
            .await
            .is_err()
        );
        mgr.validate_proposed_content("etc.modules_load_niridesk", "# boot\nntsync\ntcp_bbr\n")
            .await
            .unwrap();
        assert!(
            mgr.validate_proposed_content("etc.modules_load_niridesk", "bad;rm -rf /\n")
                .await
                .is_err()
        );
        mgr.validate_proposed_content("etc.modprobe_blacklist_niridesk", "blacklist pcspkr\n")
            .await
            .unwrap();
        assert!(matches!(
            mgr.validate_proposed_content("etc.modprobe_blacklist_niridesk", "blacklist nvme_core\n")
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.validate_proposed_content(
                "etc.modprobe_blacklist_niridesk",
                "install btrfs /bin/false\n"
            )
            .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // 4. Polkit argv validation for `/etc` drop-ins & no duplication with modprobe.d scan
        let staged = write_staged_polkit_file(b"blacklist pcspkr\n").unwrap();
        let ml_entry = mgr.find_entry("etc.modules_load_niridesk").unwrap();
        let bl_entry = mgr.find_entry("etc.modprobe_blacklist_niridesk").unwrap();
        let ml_args = mgr
            .build_polkit_install_args(&staged.file_path, &ml_entry)
            .unwrap();
        assert_eq!(ml_args[0], "install");
        assert_eq!(ml_args[1], "-Dm0644");
        assert_eq!(
            ml_args[3],
            etc_dir
                .join("modules-load.d/99-niridesk-studio.conf")
                .to_string_lossy()
        );
        let bl_args = mgr
            .build_polkit_install_args(&staged.file_path, &bl_entry)
            .unwrap();
        assert_eq!(
            bl_args[3],
            etc_dir
                .join("modprobe.d/99-niridesk-blacklist.conf")
                .to_string_lossy()
        );

        fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
        fs::write(
            etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
            "blacklist pcspkr\n",
        )
        .unwrap();
        let cat_after_etc = mgr.catalog();
        assert_eq!(
            cat_after_etc
                .iter()
                .filter(|e| e.path == etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"))
                .count(),
            1
        );

        // 5. Symlink validators block symlinked isolated user drop-ins AND escaping /etc symlinks
        fs::write(outside.join("leak.conf"), "SECRET=1\n").unwrap();
        let echo_path = xdg_dir.join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf");
        fs::remove_file(&echo_path).unwrap();
        std::os::unix::fs::symlink(outside.join("leak.conf"), &echo_path).unwrap();
        assert!(matches!(
            mgr.read_config_text("app.pipewire_echo_cancel"),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.save_config_with_backup("app.pipewire_echo_cancel", &echo_conf)
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        fs::remove_file(etc_dir.join("modprobe.d/99-niridesk-blacklist.conf")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("leak.conf"),
            etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
        )
        .unwrap();
        assert!(matches!(
            mgr.build_polkit_install_args(&staged.file_path, &bl_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.read_config_text("etc.modprobe_blacklist_niridesk"),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        drop(staged);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn zed_jsonc_and_live_host_catalog_validate_cleanly() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-zed-jsonc-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let bak_dir = tmp.join("backups");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(xdg_dir.join("zed")).unwrap();

        let zed_jsonc = r#"// Zed settings (JSONC with comments & trailing commas)
{
  /* block comment
     spanning lines */
  "theme": "One Dark",
  "url": "https://zed.dev/docs // keep inside string",
  "languages": {
    "Rust": { "format_on_save": "on", },
  },
}
"#;
        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir);
        mgr.validate_proposed_content("app.zed", zed_jsonc)
            .await
            .expect("valid Zed JSONC must pass validation");
        let saved_bak = mgr
            .save_config_with_backup("app.zed", zed_jsonc)
            .await
            .expect("saving Zed JSONC must succeed");
        assert!(saved_bak.is_none(), "initial creation has no prior backup");
        let updated = "// updated\n{\n  \"ui_font_size\": 15,\n}\n";
        let bak2 = mgr
            .save_config_with_backup("app.zed", updated)
            .await
            .expect("updating Zed JSONC must succeed");
        assert!(bak2.is_some());
        assert_eq!(mgr.read_config_text("app.zed").unwrap(), updated);
        mgr.undo_last_change("app.zed").await.unwrap();
        assert_eq!(mgr.read_config_text("app.zed").unwrap(), zed_jsonc);

        // Broken JSONC (unclosed block comment or invalid syntax) must still fail!
        assert!(
            mgr.validate_proposed_content("app.zed", "{ /* unclosed\n\"a\": 1 }")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.zed", "{ \"a\": }")
                .await
                .is_err()
        );

        let _ = fs::remove_dir_all(&tmp);

        // Non-destructive read-only validation of EVERY existing readable non-read-only config on this host!
        let live_mgr = ConfigFilesManager::from_default_paths();
        for entry in live_mgr.catalog() {
            if entry.read_only || !entry.exists {
                continue;
            }
            if let Ok(text) = live_mgr.read_config_text(&entry.id) {
                live_mgr
                    .validate_proposed_content(&entry.id, &text)
                    .await
                    .unwrap_or_else(|err| {
                        panic!(
                            "live host config {} ({}) failed self-validation: {err}",
                            entry.id,
                            entry.path.display()
                        )
                    });
            }
        }
    }

    #[tokio::test]
    async fn config_manager_rejects_oversized_reads_and_symlinked_backups() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-cfg-mgr-bounds-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_cfg = tmp.join("config");
        let backups_dir = tmp.join("backups");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(xdg_cfg.join("alacritty")).unwrap();
        fs::create_dir_all(&backups_dir).unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_cfg, &backups_dir);

        let huge_path = xdg_cfg.join("alacritty/alacritty.toml");
        fs::write(&huge_path, vec![b'a'; MAX_CONFIG_FILE_BYTES + 1]).unwrap();
        assert!(
            mgr.read_config_text("app.alacritty").is_err(),
            "read_config_text must reject files exceeding MAX_CONFIG_FILE_BYTES"
        );

        let spec_bak_dir = backups_dir.join("app_alacritty");
        fs::create_dir_all(&spec_bak_dir).unwrap();
        let victim = tmp.join("victim.toml");
        fs::write(&victim, "[window]\nopacity = 0.5\n").unwrap();
        std::os::unix::fs::symlink(&victim, spec_bak_dir.join("9999999999999.bak")).unwrap();
        let undo_res = mgr.undo_last_change("app.alacritty").await;
        assert!(
            matches!(undo_res, Err(SystemOpsError::PermissionDenied(_))),
            "undo_last_change must reject symlinked backup files via O_NOFOLLOW, got {undo_res:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
