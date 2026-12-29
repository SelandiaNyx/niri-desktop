//! Regression tests for preserving login commands, per-entry undo and shadowing.
//! Fixtures are isolated from the real XDG directories. No application is launched.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::super::{
    AutostartRestriction, manager, scan_autostart_entries_for_locale_in, set_app_autostart_in,
    undo_app_autostart_in,
};
use super::{TempDir, sample_app};

const ID: &str = "sample.desktop";
const CUSTOM: &str = "# Keep my arguments\r\n[Desktop Entry]\r\nType=Application\r\n\
    Name=Mine\r\nExec=example --session \"two words\"\r\n\tX-Extra=foo\tbar\r\n\
    OnlyShowIn=niri;\r\n[Desktop Action Test]\r\nHidden=false\r\nExec=test\r\n";

#[test]
fn disabling_and_reenabling_keeps_custom_commands_and_actions() {
    for has_system in [false, true] {
        let tmp = TempDir::new("preserve");
        let (sys, user) = (tmp.root.join("sys"), tmp.root.join("user"));
        fs::create_dir_all(&sys).unwrap();
        fs::create_dir_all(&user).unwrap();
        if has_system {
            fs::write(
                sys.join(ID),
                "[Desktop Entry]\nType=Application\nExec=generic\n",
            )
            .unwrap();
        }
        let path = user.join(ID);
        fs::write(&path, CUSTOM).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        for want in [false, true] {
            assert_eq!(
                set_app_autostart_in(ID, want, None, &sys, &user).unwrap(),
                want
            );
            let content =
                fs::read_to_string(&path).expect("disabling must not delete a login file");
            assert!(
                content.contains("Exec=example --session \"two words\"\r\n\tX-Extra=foo\tbar\r\n")
            );
            assert!(content.ends_with("[Desktop Action Test]\r\nHidden=false\r\nExec=test\r\n"));
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let rows = scan_autostart_entries_for_locale_in(&sys, &user, "en_US");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].enabled, want);
            assert_eq!(rows[0].exec, "example --session \"two words\"");
        }
    }
}

#[test]
fn unreadable_or_invalid_entry_is_neither_overwritten_nor_removed() {
    let tmp = TempDir::new("malformed");
    let (sys, user) = (tmp.root.join("sys"), tmp.root.join("user"));
    fs::create_dir_all(&user).unwrap();
    let path = user.join(ID);
    let mut app = sample_app("Sample", "app");
    app.desktop_path = tmp.root.join(ID);
    for bytes in [
        vec![0xff],
        vec![b'x'; super::super::MAX_AUTOSTART_FILE_BYTES + 1],
        b"[Desktop Entry]\nType=Link\nURL=example\n".to_vec(),
        b"[Desktop Entry]\nExec=mine\n[Desktop Entry]\nExec=other\n".to_vec(),
        b"[Desktop Entry]\nExec=mine\0x\n".to_vec(),
        b"[Desktop Entry]\nExec=one\nExec=two\n".to_vec(),
    ] {
        fs::write(&path, &bytes).unwrap();
        for want in [true, false] {
            assert!(set_app_autostart_in(ID, want, Some(&app), &sys, &user).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
    fs::remove_file(&path).unwrap();
    symlink(tmp.root.join("missing"), &path).unwrap();
    assert!(set_app_autostart_in(ID, false, None, &sys, &user).is_err());
    assert!(path.is_symlink());
}

#[test]
fn undo_is_exact_private_isolated_and_never_clobbers_intervening_edits() {
    let tmp = TempDir::new("undo");
    let (sys, user) = (tmp.root.join("sys"), tmp.root.join("user"));
    fs::create_dir_all(&user).unwrap();
    let path = user.join(ID);
    fs::write(&path, CUSTOM).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let can_undo = || {
        scan_autostart_entries_for_locale_in(&sys, &user, "en_US")
            .iter()
            .find(|r| r.desktop_id == ID)
            .unwrap()
            .can_undo
    };
    let disable = || set_app_autostart_in(ID, false, None, &sys, &user).unwrap();
    assert!(!can_undo());
    disable();
    disable(); // No-op must not consume Undo.
    assert!(can_undo());
    let backup = user.join(".niridesk-undo");
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(backup.join("sample.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    fs::write(user.join("other.desktop"), CUSTOM).unwrap();
    set_app_autostart_in("other.desktop", false, None, &sys, &user).unwrap();
    undo_app_autostart_in(ID, &sys, &user).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), CUSTOM);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(!can_undo());
    assert!(
        fs::read_to_string(user.join("other.desktop"))
            .unwrap()
            .contains("Hidden=true")
    );
    disable();
    fs::write(&path, format!("{CUSTOM}# changed\n")).unwrap();
    assert!(!can_undo());
    assert!(undo_app_autostart_in(ID, &sys, &user).is_err());
    assert!(fs::read_to_string(&path).unwrap().ends_with("# changed\n"));
    assert!(undo_app_autostart_in("../other.desktop", &sys, &user).is_err());
}

#[test]
fn undo_creation_and_system_mask_removal_restore_absence_and_exact_mask() {
    let tmp = TempDir::new("absent");
    let (sys, user) = (tmp.root.join("sys"), tmp.root.join("user"));
    let path = user.join(ID);
    let launcher = tmp.root.join(ID);
    let text = "[Desktop Entry]\nType=Application\nName=Test\nExec=app\n";
    fs::write(&launcher, text).unwrap();
    let app = crate::apps_and_store::parse_desktop_entry_str(ID, &launcher, text).unwrap();
    assert!(set_app_autostart_in("mismatch.desktop", true, Some(&app), &sys, &user).is_err());
    set_app_autostart_in(ID, true, Some(&app), &sys, &user).unwrap();
    undo_app_autostart_in(ID, &sys, &user).unwrap();
    assert!(!path.exists());

    fs::create_dir_all(&sys).unwrap();
    fs::write(sys.join(ID), CUSTOM).unwrap();
    set_app_autostart_in(ID, false, None, &sys, &user).unwrap();
    let mask = fs::read(&path).unwrap();
    set_app_autostart_in(ID, true, None, &sys, &user).unwrap();
    assert!(!path.exists());
    assert!(scan_autostart_entries_for_locale_in(&sys, &user, "en_US")[0].can_undo);
    undo_app_autostart_in(ID, &sys, &user).unwrap();
    assert_eq!(fs::read(&path).unwrap(), mask);
    assert_eq!(fs::read_to_string(sys.join(ID)).unwrap(), CUSTOM);
}

#[test]
fn custom_masks_and_linked_backup_or_parent_fail_closed() {
    let tmp = TempDir::new("linked");
    let (sys, user) = (tmp.root.join("sys"), tmp.root.join("user"));
    fs::create_dir_all(&sys).unwrap();
    fs::create_dir_all(&user).unwrap();
    fs::write(sys.join(ID), CUSTOM).unwrap();
    let mask = "[Desktop Entry]\nHidden=true\n# keep this\nX-Custom=thing\n";
    let path = user.join(ID);
    fs::write(&path, mask).unwrap();
    assert!(set_app_autostart_in(ID, true, None, &sys, &user).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), mask);
    fs::write(&path, CUSTOM).unwrap();
    symlink(&sys, user.join(".niridesk-undo")).unwrap();
    assert!(set_app_autostart_in(ID, false, None, &sys, &user).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), CUSTOM);
    assert!(!sys.join("sample.json").exists());
    let link = tmp.root.join("link");
    symlink(&sys, &link).unwrap();
    assert!(set_app_autostart_in(ID, false, None, &sys, &link).is_err());
    assert_eq!(fs::read_to_string(sys.join(ID)).unwrap(), CUSTOM);
}

#[test]
fn xdg_precedence_is_whole_file_and_conditions_are_observable() {
    let tmp = TempDir::new("precedence");
    let (first, second, user) = (
        tmp.root.join("a"),
        tmp.root.join("b"),
        tmp.root.join("user"),
    );
    let dirs = [first.clone(), second.clone()];
    for dir in [&first, &second, &user] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        first.join(ID),
        "[Desktop Entry]\nType=Application\nHidden=true\nExec=first\n",
    )
    .unwrap();
    fs::write(second.join(ID), CUSTOM).unwrap();
    let rows = || manager::scan(&dirs, &user, "en_US");
    assert!(!rows()[0].enabled);
    assert_eq!(rows()[0].exec, "first");
    fs::write(user.join(ID), CUSTOM).unwrap();
    assert!(rows()[0].enabled);
    fs::write(user.join(ID), "[Desktop Entry]\nName=NoCommand\n").unwrap();
    assert!(rows().is_empty());
    fs::write(user.join(ID), [0xff]).unwrap();
    assert!(rows().is_empty());
    fs::remove_file(user.join(ID)).unwrap();
    fs::write(first.join(ID), "invalid").unwrap();
    assert!(rows().is_empty());

    use AutostartRestriction::*;
    for (key, value, reason) in [
        ("OnlyShowIn", "GNOME;KDE;", Some(OtherDesktop)),
        ("OnlyShowIn", "niri;KDE;", None),
        ("NotShowIn", "wlroots;", Some(OtherDesktop)),
        ("TryExec", "./missing", Some(MissingExecutable)),
        ("X-systemd-skip", "true", Some(SkippedByGenerator)),
    ] {
        let fields = [
            ("Type".into(), "Application".into()),
            (key.into(), value.into()),
        ]
        .into();
        assert_eq!(manager::login_restriction(&fields, "niri:wlroots"), reason);
    }
}
