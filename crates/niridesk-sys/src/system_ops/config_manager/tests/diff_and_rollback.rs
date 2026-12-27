//! Unified diff preview, backup sequencing/pruning, one-click rollback, isolated drop-in
//! lifecycle, and symlink/size bound tests for `ConfigFilesManager`.
//!
//! - **What this file owns**: Save/backup/undo round-trips, read-only `/etc/fstab` rejection,
//!   same-millisecond backup ID uniqueness, bounded large diff fallback, numeric pruning,
//!   isolated Wave drop-in creation/validation/symlink refusal, and `O_NOFOLLOW` backup guards.
//! - **Explicitly does NOT own**: Full-OS catalog discovery, `is_sensitive_etc_path` matrix,
//!   or live host self-validation (`catalog_and_io.rs`).

use std::os::unix::fs::PermissionsExt;

use super::super::backups::prune_old_backups;
use super::super::*;
use crate::system_ops::current_unix_ms;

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
