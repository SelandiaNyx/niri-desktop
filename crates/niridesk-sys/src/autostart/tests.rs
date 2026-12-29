//! Unit tests for XDG autostart merging/localization/masking and firewall/maintenance command safety.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::apps_and_store::parse_desktop_entry_str;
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
Hidden=true
X-GNOME-Autostart-enabled=false
";
    fs::write(dirs.system_dir.join("disabled.desktop"), sys_disabled).unwrap();

    // User-only entry disabled in both Niri and GNOME
    let user_custom = "\
[Desktop Entry]
Type=Application
Name=Custom Tray
Name[zh_CN]=自定义托盘
Exec=/usr/bin/custom-tray --minimized
Icon=custom-tray
Hidden=true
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

    // 6. Enable new DesktopAppEntry & then disable user-only entry without removing it
    // The app action reopens the winning launcher. A fabricated descriptor
    // pointing into /usr/share would depend on the host's installed package.
    let launchers = dirs.root.join("applications");
    fs::create_dir(&launchers).unwrap();
    let launcher = launchers.join("Alacritty.desktop");
    let desktop = "[Desktop Entry]\nType=Application\nName=Alacritty\nName[zh_CN]=Alacritty 终端\nIcon=Alacritty\nExec=alacritty\nTerminal=false\n";
    fs::write(&launcher, desktop).unwrap();
    let alacritty = parse_desktop_entry_str("Alacritty.desktop", &launcher, desktop).unwrap();
    fs::remove_file(&launcher).unwrap();
    assert!(matches!(
        set_app_autostart_in(&alacritty.desktop_id, true, Some(&alacritty),
            &dirs.system_dir, &dirs.user_dir),
        Err(SystemOpsError::Validation(reason)) if reason == "autostart-launcher-changed"
    ));
    assert!(!dirs.user_dir.join("Alacritty.desktop").exists());
    fs::write(&launcher, desktop).unwrap();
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
    let after_add = scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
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
    assert!(dirs.user_dir.join("Alacritty.desktop").is_file());
    let after_del = scan_autostart_entries_for_locale_in(&dirs.system_dir, &dirs.user_dir, "zh_CN");
    assert!(
        after_del
            .iter()
            .any(|e| e.desktop_id == "Alacritty.desktop" && !e.enabled && e.can_undo)
    );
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
        set_app_autostart_in(
            "absent.desktop",
            true,
            None,
            &dirs.system_dir,
            &dirs.user_dir
        ),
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
    assert!(
        set_app_autostart_in(
            "scoped.desktop",
            false,
            None,
            &dirs.system_dir,
            &dirs.user_dir
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&victim)?, "keep");
    Ok(())
}
