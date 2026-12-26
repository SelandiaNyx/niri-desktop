//! Unit tests for XDG autostart merging/localization/masking and firewall/maintenance command safety.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::{SystemOpsError, current_unix_ms};

use super::*;

struct TempAutostartDirs {
    root: PathBuf,
    system_dir: PathBuf,
    user_dir: PathBuf,
}

impl TempAutostartDirs {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "niridesk-autostart-test-{label}-{}-{}-{seq}",
            std::process::id(),
            current_unix_ms()
        ));
        let system_dir = root.join("etc/xdg/autostart");
        let user_dir = root.join("home/.config/autostart");
        fs::create_dir_all(&system_dir).unwrap();
        fs::create_dir_all(&user_dir).unwrap();
        Self {
            root,
            system_dir,
            user_dir,
        }
    }
}

impl Drop for TempAutostartDirs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn sample_app(desktop_id: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: desktop_id.into(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{desktop_id}")),
        name_en: "Alacritty".into(),
        name_zh: Some("Alacritty 终端".into()),
        generic_name: Some("Terminal".into()),
        comment_en: Some("GPU accelerated terminal".into()),
        comment_zh: Some("GPU 加速终端".into()),
        icon: Some("Alacritty".into()),
        exec_raw: "alacritty".into(),
        exec_argv: vec!["alacritty".into()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".into()],
        keywords: vec![],
        startup_wm_class: Some("Alacritty".into()),
        prefers_dgpu: false,
    }
}

#[test]
fn desktop_id_validation_rejects_traversal_and_invalid_names() {
    assert!(validate_desktop_id("org.fcitx.Fcitx5.desktop").is_ok());
    assert!(validate_desktop_id("Alacritty.desktop").is_ok());

    for bad in [
        "",
        " ",
        ".desktop",
        "../evil.desktop",
        "sub/evil.desktop",
        "sub\\evil.desktop",
        "foo.txt",
        "foo.desktop ",
        " foo.desktop",
        "evil\n.desktop",
        "evil\0.desktop",
    ] {
        assert!(
            validate_desktop_id(bad).is_err(),
            "expected invalid desktop_id to fail: {bad:?}"
        );
    }
}

#[test]
fn autostart_merge_localization_masking_and_user_lifecycle_work_in_isolated_dirs() {
    let dirs = TempAutostartDirs::new("merge");

    let sys_fcitx = "\
[Desktop Entry]
Type=Application
Name=Fcitx 5
Name[zh_CN]=Fcitx 5 输入法
Comment=Input Method
Comment[zh_CN]=中文输入法守护进程
Icon=org.fcitx.Fcitx5
Exec=/usr/bin/fcitx5
NoDisplay=true

[Desktop Action Config]
Name=Configure
Exec=/usr/bin/fcitx5-configtool
";
    fs::write(dirs.system_dir.join("org.fcitx.Fcitx5.desktop"), sys_fcitx).unwrap();

    let sys_disabled = "\
[Desktop Entry]
Type=Application
Name=Disabled Tool
Exec=/usr/bin/disabled-tool
X-GNOME-Autostart-enabled=false
";
    fs::write(dirs.system_dir.join("disabled.desktop"), sys_disabled).unwrap();

    // User-only entry initially disabled via X-GNOME-Autostart-enabled=false
    let user_custom = "\
[Desktop Entry]
Type=Application
Name=Custom Tray
Name[zh_CN]=自定义托盘
Exec=/usr/bin/custom-tray --minimized
Icon=custom-tray
X-GNOME-Autostart-enabled=false
";
    fs::write(dirs.user_dir.join("custom-tray.desktop"), user_custom).unwrap();

    // Dangling user-only Hidden=true stub without Exec must be ignored gracefully
    fs::write(
        dirs.user_dir.join("removed-pkg.desktop"),
        "[Desktop Entry]\nType=Application\nHidden=true\n",
    )
    .unwrap();

    // 1. Localized scan (zh_CN vs en_US)
    let zh_entries =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    assert_eq!(zh_entries.len(), 3);
    let fcitx_zh = zh_entries
        .iter()
        .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
        .unwrap();
    assert_eq!(fcitx_zh.name, "Fcitx 5 输入法");
    assert_eq!(fcitx_zh.comment, "中文输入法守护进程");
    assert_eq!(fcitx_zh.icon.as_deref(), Some("org.fcitx.Fcitx5"));
    assert_eq!(fcitx_zh.exec, "/usr/bin/fcitx5");
    assert!(fcitx_zh.enabled);
    assert!(fcitx_zh.is_system_provided);
    assert_eq!(fcitx_zh.user_override_path, None);

    let en_entries =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "en_US");
    let fcitx_en = en_entries
        .iter()
        .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
        .unwrap();
    assert_eq!(fcitx_en.name, "Fcitx 5");
    assert_eq!(fcitx_en.comment, "Input Method");

    let sys_dis = zh_entries
        .iter()
        .find(|e| e.desktop_id == "disabled.desktop")
        .unwrap();
    assert!(!sys_dis.enabled);

    // 2. Disable system-provided entry -> writes Hidden=true + X-GNOME-Autostart-enabled=false override
    let res = set_app_autostart_in(
        "org.fcitx.Fcitx5.desktop",
        false,
        None,
        &dirs.system_dir,
        &dirs.user_dir,
    )
    .unwrap();
    assert!(!res);
    let user_override = dirs.user_dir.join("org.fcitx.Fcitx5.desktop");
    assert!(user_override.is_file());
    let override_txt = fs::read_to_string(&user_override).unwrap();
    assert!(override_txt.contains("Hidden=true"));
    assert!(override_txt.contains("X-GNOME-Autostart-enabled=false"));

    let after_disable =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    let fcitx_masked = after_disable
        .iter()
        .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
        .unwrap();
    assert!(!fcitx_masked.enabled);
    assert!(fcitx_masked.is_system_provided);
    assert_eq!(fcitx_masked.name, "Fcitx 5 输入法");
    assert_eq!(
        fcitx_masked.user_override_path.as_deref(),
        Some(user_override.as_path())
    );

    // 3. Re-enable system-provided entry -> removes masking override cleanly
    let res = set_app_autostart_in(
        "org.fcitx.Fcitx5.desktop",
        true,
        None,
        &dirs.system_dir,
        &dirs.user_dir,
    )
    .unwrap();
    assert!(res);
    assert!(!user_override.exists());
    let after_reenable =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    assert!(
        after_reenable
            .iter()
            .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
            .unwrap()
            .enabled
    );

    // 4. Enable system-provided entry that was disabled by default -> creates complete user override
    assert!(
        set_app_autostart_in(
            "disabled.desktop",
            true,
            None,
            &dirs.system_dir,
            &dirs.user_dir
        )
        .unwrap()
    );
    let after_sys_override =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "en_US");
    let dis_enabled = after_sys_override
        .iter()
        .find(|e| e.desktop_id == "disabled.desktop")
        .unwrap();
    assert!(dis_enabled.enabled);
    assert!(dis_enabled.user_override_path.is_some());
    let sys_ov_txt = fs::read_to_string(dirs.user_dir.join("disabled.desktop")).unwrap();
    assert!(sys_ov_txt.contains("Exec=/usr/bin/disabled-tool"));
    assert!(sys_ov_txt.contains("Hidden=false"));
    assert!(sys_ov_txt.contains("X-GNOME-Autostart-enabled=true"));

    // 5. Re-enable existing user-only entry preserves Name/Exec/Icon
    assert!(
        set_app_autostart_in(
            "custom-tray.desktop",
            true,
            None,
            &dirs.system_dir,
            &dirs.user_dir
        )
        .unwrap()
    );
    let custom_txt = fs::read_to_string(dirs.user_dir.join("custom-tray.desktop")).unwrap();
    assert!(custom_txt.contains("Exec=/usr/bin/custom-tray --minimized"));
    assert!(custom_txt.contains("X-GNOME-Autostart-enabled=true"));

    // 6. Enable new DesktopAppEntry & then disable user-only entry (deletes user file)
    let alacritty = sample_app("Alacritty.desktop");
    assert!(
        set_app_autostart_in(
            "Alacritty.desktop",
            true,
            Some(&alacritty),
            &dirs.system_dir,
            &dirs.user_dir
        )
        .unwrap()
    );
    let after_add =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    let ala_entry = after_add
        .iter()
        .find(|e| e.desktop_id == "Alacritty.desktop")
        .unwrap();
    assert!(ala_entry.enabled);
    assert!(!ala_entry.is_system_provided);
    assert_eq!(ala_entry.name, "Alacritty 终端");
    assert_eq!(ala_entry.icon.as_deref(), Some("Alacritty"));

    assert!(
        !set_app_autostart_in(
            "Alacritty.desktop",
            false,
            None,
            &dirs.system_dir,
            &dirs.user_dir
        )
        .unwrap()
    );
    assert!(!dirs.user_dir.join("Alacritty.desktop").exists());
    let after_del =
        scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    assert!(
        after_del
            .iter()
            .all(|e| e.desktop_id != "Alacritty.desktop")
    );
}

#[test]
fn firewall_container_allowlist_and_maintenance_commands_enforce_safety() {
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Ufw, true),
        vec!["pkexec", "ufw", "--force", "enable"]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Ufw, false),
        vec!["pkexec", "ufw", "disable"]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, true),
        vec!["pkexec", "systemctl", "enable", "--now", "firewalld.service"]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, false),
        vec!["pkexec", "systemctl", "disable", "--now", "firewalld.service"]
    );

    // Container unit allowlist rejects arbitrary units before ever touching pkexec
    assert!(control_container_runtime_via_polkit("sshd.service", true).is_err());
    assert!(control_container_runtime_via_polkit("../docker.service", true).is_err());
    assert!(control_container_runtime_via_polkit("docker.service;rm", false).is_err());

    // Orphan cleanup command uses `-Rn --` (NEVER `-Rns`) and rejects flag injection
    assert!(build_terminal_orphan_cleanup_command(&[]).is_err());
    assert!(build_terminal_orphan_cleanup_command(&["--noconfirm".to_string()]).is_err());
    assert!(build_terminal_orphan_cleanup_command(&["foo;rm -rf /".to_string()]).is_err());
    let orphan_cmd = build_terminal_orphan_cleanup_command(&[
        "libfoo".to_string(),
        "libbar".to_string(),
        "libfoo".to_string(),
    ])
    .unwrap();
    assert!(orphan_cmd.contains(&"pacman".to_string()));
    assert!(orphan_cmd.contains(&"-Rn".to_string()));
    assert!(!orphan_cmd.iter().any(|a| a.contains("-Rns")));
    assert_eq!(
        orphan_cmd.iter().filter(|a| a.as_str() == "libfoo").count(),
        1
    );

    let paccache_cmd =
        build_terminal_cache_clean_command_with(vec!["alacritty".into(), "-e".into()], true)
            .unwrap();
    assert_eq!(
        paccache_cmd,
        vec!["alacritty", "-e", "sudo", "paccache", "-rk2"]
    );

    let pacman_sc_cmd =
        build_terminal_cache_clean_command_with(vec!["kitty".into(), "--".into()], false).unwrap();
    assert_eq!(
        pacman_sc_cmd,
        vec!["kitty", "--", "sudo", "pacman", "-Sc"]
    );
    assert!(build_terminal_cache_clean_command().is_ok());
}

#[test]
fn host_firewall_backend_as_str_serde_and_argv_invariants()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(HostFirewallBackend::Ufw.as_str(), "ufw");
    assert_eq!(HostFirewallBackend::Firewalld.as_str(), "firewalld");
    assert_eq!(serde_json::to_string(&HostFirewallBackend::Ufw)?, "\"ufw\"");
    assert_eq!(
        serde_json::to_string(&HostFirewallBackend::Firewalld)?,
        "\"firewalld\""
    );
    assert_eq!(
        serde_json::from_str::<HostFirewallBackend>("\"ufw\"")?,
        HostFirewallBackend::Ufw
    );
    assert_eq!(
        serde_json::from_str::<HostFirewallBackend>("\"firewalld\"")?,
        HostFirewallBackend::Firewalld
    );
    assert!(serde_json::from_str::<HostFirewallBackend>("\"nftables\"").is_err());

    for backend in [HostFirewallBackend::Ufw, HostFirewallBackend::Firewalld] {
        for enable in [true, false] {
            let argv = build_host_firewall_toggle_command(backend, enable);
            assert_eq!(argv.first().map(String::as_str), Some("pkexec"));
            assert!(argv.iter().all(|a| {
                !a.is_empty()
                    && !a.contains(';')
                    && !a.contains('&')
                    && !a.contains('|')
                    && !a.contains('\0')
                    && !a.contains("-Rns")
            }));
        }
    }
    Ok(())
}

#[test]
fn container_runtime_allowlist_rejects_exact_mismatch_whitespace_bidi_and_injection() {
    assert_eq!(
        ALLOWED_CONTAINER_RUNTIME_UNITS,
        &[
            "docker.service",
            "podman.socket",
            "waydroid-container.service",
            "libvirtd.service",
        ]
    );

    for bad in [
        "",
        " ",
        " docker.service",
        "docker.service ",
        "DOCKER.SERVICE",
        "docker",
        "podman.service",
        "libvirtd.socket",
        "waydroid.service",
        "docker@.service",
        "docker.service\n",
        "docker.service\0",
        "docker.service\u{202E}",
        "docker.service;id",
        "../docker.service",
        "--version",
        "sshd.service",
        "containerd.service",
    ] {
        for start in [true, false] {
            assert!(
                matches!(
                    control_container_runtime_via_polkit(bad, start),
                    Err(SystemOpsError::Validation(_))
                ),
                "expected allowlist rejection for {bad:?} (start={start})"
            );
        }
    }
}

#[test]
fn orphan_cleanup_validates_trims_dedups_and_uses_safe_pacman_flags()
-> Result<(), Box<dyn std::error::Error>> {
    for bad_list in [
        vec!["   ".to_string(), "\t\n".to_string()],
        vec!["  --noconfirm  ".to_string()],
        vec!["-Syu".to_string()],
        vec!["-r".to_string()],
        vec!["foo bar".to_string()],
        vec!["foo/bar".to_string()],
        vec!["foo\\bar".to_string()],
        vec!["foo$(id)".to_string()],
        vec!["foo\0bar".to_string()],
        vec!["foo\u{202E}bar".to_string()],
        vec!["foo:bar".to_string()],
        vec!["foo=1".to_string()],
        vec!["foo@1".to_string()],
        vec!["foo*".to_string()],
        vec!["包名".to_string()],
    ] {
        assert!(
            matches!(
                build_terminal_orphan_cleanup_command(&bad_list),
                Err(SystemOpsError::Validation(_))
            ),
            "expected invalid package list rejected: {bad_list:?}"
        );
    }

    let pkgs = [
        "  z-pkg  ",
        "a-pkg",
        "\tz-pkg\n",
        "lib32-gcc-libs",
        "g++",
        "foo_bar.1+git",
    ]
    .map(String::from);
    let cmd = build_terminal_orphan_cleanup_command(&pkgs)?;
    let expected_tail = [
        "sudo",
        "pacman",
        "-Rn",
        "--",
        "z-pkg",
        "a-pkg",
        "lib32-gcc-libs",
        "g++",
        "foo_bar.1+git",
    ]
    .map(String::from);
    assert!(
        cmd.ends_with(&expected_tail),
        "unexpected orphan cleanup tail: {cmd:?}"
    );
    assert!(
        cmd.iter()
            .all(|a| !a.contains("-Rns") && !a.contains("-Sy") && !a.contains("-Scc"))
    );
    Ok(())
}

#[test]
fn cache_clean_command_with_rejects_empty_prefix_and_preserves_multi_arg_terminal()
-> Result<(), Box<dyn std::error::Error>> {
    for has_paccache in [true, false] {
        assert!(matches!(
            build_terminal_cache_clean_command_with(vec![], has_paccache),
            Err(SystemOpsError::Validation(_))
        ));
    }

    let prefix = ["wezterm", "start", "--"].map(String::from).to_vec();
    let with_paccache = build_terminal_cache_clean_command_with(prefix.clone(), true)?;
    assert_eq!(
        with_paccache,
        ["wezterm", "start", "--", "sudo", "paccache", "-rk2"]
    );
    let without_paccache = build_terminal_cache_clean_command_with(prefix, false)?;
    assert_eq!(
        without_paccache,
        ["wezterm", "start", "--", "sudo", "pacman", "-Sc"]
    );
    assert!(
        with_paccache
            .iter()
            .chain(without_paccache.iter())
            .all(|a| !a.contains("-Scc") && !a.contains("-Rns"))
    );
    Ok(())
}

#[test]
fn autostart_reexports_roundtrip_symlink_and_only_show_in_preservation()
-> Result<(), Box<dyn std::error::Error>> {
    let dirs = TempAutostartDirs::new("facade");
    let sys_file = dirs.system_dir.join("scoped.desktop");
    fs::write(
        &sys_file,
        "[Desktop Entry]\nType=Application\nName=Scoped\nOnlyShowIn=GNOME;\nNotShowIn=KDE;\nExec=/usr/bin/scoped\n",
    )?;

    // Idempotent disable on absent entry and validation error on enable without DesktopAppEntry.
    assert!(!set_app_autostart_in(
        "absent.desktop",
        false,
        None,
        &dirs.system_dir,
        &dirs.user_dir
    )?);
    assert!(matches!(
        set_app_autostart_in("absent.desktop", true, None, &dirs.system_dir, &dirs.user_dir),
        Err(SystemOpsError::Validation(_))
    ));
    for bad in [
        "bad\u{202E}.desktop",
        "foo..bar.desktop",
        "\u{00A0}app.desktop",
    ] {
        assert!(matches!(
            validate_desktop_id(bad),
            Err(SystemOpsError::Validation(_))
        ));
    }

    // `autostart` preserves OnlyShowIn/NotShowIn without filtering them out.
    let initial = scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "en_US");
    assert_eq!(initial.len(), 1);
    assert!(initial[0].enabled);

    // Custom user override keeps OnlyShowIn/NotShowIn and custom Exec across re-enable.
    let user_file = dirs.user_dir.join("scoped.desktop");
    fs::write(
        &user_file,
        "[Desktop Entry]\nOnlyShowIn=GNOME;\nNotShowIn=KDE;\nExec=/usr/bin/scoped --custom\nHidden=true\n",
    )?;
    assert!(set_app_autostart_in(
        "scoped.desktop",
        true,
        None,
        &dirs.system_dir,
        &dirs.user_dir
    )?);
    let updated = fs::read_to_string(&user_file)?;
    assert!(updated.contains("OnlyShowIn=GNOME;"));
    assert!(updated.contains("NotShowIn=KDE;"));
    assert!(updated.contains("Exec=/usr/bin/scoped --custom"));
    assert!(updated.contains("Hidden=false"));
    assert!(updated.contains("X-GNOME-Autostart-enabled=true"));

    // Symlink target protection prevents masking override from overwriting another file.
    let victim = dirs.root.join("victim.desktop");
    fs::write(&victim, "keep")?;
    fs::remove_file(&user_file)?;
    symlink(&victim, &user_file)?;
    assert!(set_app_autostart_in(
        "scoped.desktop",
        false,
        None,
        &dirs.system_dir,
        &dirs.user_dir
    )
    .is_err());
    assert_eq!(fs::read_to_string(&victim)?, "keep");
    Ok(())
}
