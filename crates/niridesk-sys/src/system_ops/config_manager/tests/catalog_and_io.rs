//! Catalog discovery, syntax validation, security classification, and Polkit argv tests
//! for `ConfigFilesManager`.
//!
//! - **What this file owns**: TOML/INI validation, full-OS dynamic discovery with symlink
//!   escape guards, `is_sensitive_etc_path` coverage, Polkit `install -Dm0644` staging/argv
//!   checks, Zed JSONC validation, and read-only live host catalog self-validation.
//! - **Explicitly does NOT own**: Backup sequencing/pruning, isolated Wave drop-in lifecycle,
//!   or undo/rollback tests (`diff_and_rollback.rs`).

use super::super::*;
use crate::system_ops::current_unix_ms;

#[test]
fn strict_toml_and_ini_validation_catches_malformed_syntax() {
    assert!(validate_toml_or_ini("[window]\nopacity = 0.95\n", true).is_ok());
    assert!(validate_toml_or_ini("[window]\nopacity = \"0.95\n", true).is_err());
    assert!(validate_toml_or_ini("===\n", true).is_err());
    assert!(validate_toml_or_ini("[unclosed\n", false).is_err());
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
    std::os::unix::fs::symlink(&outside_file, etc_dir.join("sysctl.d/99-escape.conf")).unwrap();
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
    assert!(
        cat.iter().any(|e| {
            e.id == "etc.sysctl.50-custom-net.conf" && !e.requires_polkit && e.read_only
        })
    );
    assert!(cat.iter().any(|e| {
        e.id == "etc.udev.65-niridesk-rgb.rules" && !e.requires_polkit && e.read_only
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
    // Fish and the Lua compiler are optional. Their absence must disable
    // only that format, never bypass validation or fail other formats.
    for (id, tool, text) in [
        ("app.fish", "fish", "if test -n \"$HOME\"; echo hi; end\n"),
        ("app.nvim", "luac", "local x = { a = 1 }; return x\n"),
    ] {
        let result = mgr.validate_proposed_content(id, text).await;
        if crate::cmd_env::resolve_polkit_target(tool).is_some() {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(SystemOpsError::Validation(e)) if e == "syntax validator unavailable"));
        }
    }
    mgr.validate_proposed_content("app.bashrc", "if [[ -f ~/.bashrc ]]; then echo ok; fi\n")
        .await
        .unwrap();
    assert!(
        mgr.validate_proposed_content("app.zed", "{bad json")
            .await
            .is_err()
    );
    assert!(
        mgr.validate_proposed_content("app.bashrc", "bad\0nul")
            .await
            .is_err()
    );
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
        mgr.fixture_undo("etc.fstab").await,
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

    // 8. Legacy staging for other dedicated subsystems remains private.
    let staged = write_staged_polkit_file(b"vm.swappiness = 60\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        let stage_parent = staged.file_path.parent().unwrap();
        assert_eq!(
            fs::symlink_metadata(stage_parent)
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
        assert_eq!(
            fs::symlink_metadata(&staged.file_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::read(&staged.file_path).unwrap(),
            b"vm.swappiness = 60\n"
        );
    }
    let staged_path_copy = staged.file_path.clone();
    let sysctl_entry = mgr.find_entry("etc.sysctl.50-custom-net.conf").unwrap();
    assert!(sysctl_entry.read_only && !sysctl_entry.requires_polkit);
    let mut forged = mgr.find_entry("etc.sysctl_studio").unwrap();
    forged.path = etc_dir.join("shadow");
    assert!(matches!(
        mgr.verify_safe_entry_path(&forged),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    forged.path = etc_dir.join("sysctl.d/50-custom-net.conf");
    assert!(matches!(
        mgr.verify_safe_entry_path(&forged),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    drop(staged);
    assert!(!staged_path_copy.exists());

    // 9. Backup creation & pruning works identically for /etc spec IDs
    let meta = create_config_backup_bytes(&bak_dir, "etc.pacman", b"[options]\nColor\n").unwrap();
    assert!(meta.backup_path.is_file());
    assert_eq!(mgr.list_backups("etc.pacman").len(), 1);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn zed_jsonc_and_isolated_catalog_validate_cleanly() {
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
        .fixture_save("app.zed", zed_jsonc)
        .await
        .expect("saving Zed JSONC must succeed");
    assert!(saved_bak.is_none(), "initial creation has no prior backup");
    let updated = "// updated\n{\n  \"ui_font_size\": 15,\n}\n";
    let bak2 = mgr
        .fixture_save("app.zed", updated)
        .await
        .expect("updating Zed JSONC must succeed");
    assert!(bak2.is_some());
    assert_eq!(mgr.read_config_text("app.zed").unwrap(), updated);
    mgr.fixture_undo("app.zed").await.unwrap();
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

    // Validate deterministic fixtures, never the developer's own dotfiles.
    let isolated = mgr.with_etc_root(tmp.join("etc")).with_home_dir(&tmp);
    for entry in isolated
        .catalog()
        .into_iter()
        .filter(|e| e.exists && !e.read_only)
    {
        let doc = isolated.open_document(&entry.id).unwrap();
        isolated
            .validate_proposed_content(&entry.id, doc.text())
            .await
            .unwrap();
    }
    let _ = fs::remove_dir_all(&tmp);
}
