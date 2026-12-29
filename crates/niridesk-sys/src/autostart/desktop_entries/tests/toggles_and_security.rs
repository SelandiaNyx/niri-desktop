//! Unit tests for `autostart::desktop_entries` covering desktop ID validation,
//! bounded reads, symlink safety, scan/override precedence, and toggle operations.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use super::super::MAX_AUTOSTART_FILE_BYTES;
use super::super::io_and_paths::{
    collect_autostart_desktop_ids, read_bounded_desktop_file,
    validate_desktop_id,
};
use super::super::manager::{scan_autostart_entries_for_locale_in, set_app_autostart_in};
use super::{ALL_17_BIDI_CHARS, TempDir, sample_app};
use crate::system_ops::SystemOpsError;

#[test]
fn validate_desktop_id_rejects_bidi_control_nul_and_traversal() {
    assert!(validate_desktop_id("org.example.App.desktop").is_ok());
    assert!(validate_desktop_id("my-app_1.desktop").is_ok());

    for bad in [
        "",
        " ",
        ".desktop",
        "foo..bar.desktop",
        "../evil.desktop",
        "sub/evil.desktop",
        "sub\\evil.desktop",
        "evil\0.desktop",
        "evil\x07.desktop",
        "evil\x1b.desktop",
        "evil\u{202E}potksed.desktop",
        "evil\u{2066}app.desktop",
        "evil\u{061C}app.desktop",
        "evil\u{200B}app.desktop",
        "\u{FEFF}evil.desktop",
    ] {
        assert!(
            validate_desktop_id(bad).is_err(),
            "expected invalid desktop_id to fail: {bad:?}"
        );
    }
}

#[test]
fn read_bounded_desktop_file_enforces_size_utf8_and_regular_file_checks() {
    let tmp = TempDir::new("bounded");

    let valid = tmp.root.join("ok.desktop");
    fs::write(&valid, "[Desktop Entry]\nType=Application\n").unwrap();
    assert!(read_bounded_desktop_file(&valid).is_ok());

    let oversized = tmp.root.join("big.desktop");
    fs::write(&oversized, vec![b'a'; MAX_AUTOSTART_FILE_BYTES + 1]).unwrap();
    assert!(read_bounded_desktop_file(&oversized).is_err());

    let bad_utf8 = tmp.root.join("bin.desktop");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0x00]).unwrap();
    assert!(read_bounded_desktop_file(&bad_utf8).is_err());

    let subdir = tmp.root.join("dir.desktop");
    fs::create_dir(&subdir).unwrap();
    assert!(read_bounded_desktop_file(&subdir).is_err());

    // Refuse overwriting a symlink target during atomic writes.
    let victim = tmp.root.join("victim.desktop");
    fs::write(&victim, "original").unwrap();
    let link = tmp.root.join("link.desktop");
    symlink(&victim, &link).unwrap();
    let dir = crate::managed_file::open_dir(&tmp.root).unwrap();
    let data = Some(crate::managed_file::Image { text: "changed".into(), mode: 0o644 });
    assert!(crate::managed_file::replace(&dir, "link.desktop", 64, &None, &data).is_err());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
}

#[test]
fn scan_sanitizes_loaded_fields_and_skips_invalid_entries() {
    let tmp = TempDir::new("scan");
    let sys_dir = tmp.root.join("sys");
    let user_dir = tmp.root.join("user");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&user_dir).unwrap();

    fs::write(
        sys_dir.join("dirty.desktop"),
        "[Desktop Entry]\nType=Application\nName=App\u{202E}X\nComment=Hi\u{2066}\x07!\nIcon=ic\u{200B}on\nExec=/usr/bin/app\u{202E} --ok\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("link-type.desktop"),
        "[Desktop Entry]\nType=Link\nName=Link\nExec=/usr/bin/xdg-open\n",
    )
    .unwrap();
    fs::write(
        user_dir.join("empty-exec.desktop"),
        "[Desktop Entry]\nType=Application\nName=Bad\nExec=\u{202E}\x07\n",
    )
    .unwrap();

    let entries = scan_autostart_entries_for_locale_in(&sys_dir, &user_dir, "en_US");
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.name, "AppX");
    assert_eq!(e.comment, "Hi!");
    assert_eq!(e.icon.as_deref(), Some("icon"));
    assert_eq!(e.exec, "/usr/bin/app --ok");

    // Enabling a Bidi-only desktop_id fails validation before touching disk.
    assert!(
        set_app_autostart_in("bad\u{202E}.desktop", true, None, &sys_dir, &user_dir).is_err()
    );
}

#[test]
fn validate_desktop_id_covers_all_17_bidi_c1_unicode_ws_and_valid_edge_cases() {
    for ok in [
        ".hidden.desktop",
        "app.desktop.desktop",
        "桌面应用.desktop",
        "a+b_1.2.desktop",
    ] {
        assert!(validate_desktop_id(ok).is_ok(), "expected valid id: {ok:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        let stem = format!("app{ch}x.desktop");
        let prefix = format!("{ch}app.desktop");
        assert!(
            matches!(validate_desktop_id(&stem), Err(SystemOpsError::Validation(_))),
            "expected Bidi char in stem rejected: {ch:?}"
        );
        assert!(
            matches!(
                validate_desktop_id(&prefix),
                Err(SystemOpsError::Validation(_))
            ),
            "expected Bidi char in prefix rejected: {ch:?}"
        );
    }

    for bad in [
        "\u{00A0}app.desktop",
        "app.desktop\u{3000}",
        "\u{2003}app.desktop",
        "app.desktop\t",
        "\napp.desktop",
        "app\r.desktop",
        "app\x7f.desktop",
        "app\u{0085}.desktop",
        "app\u{009F}.desktop",
        "app.DESKTOP",
        "app.Desktop",
        "..desktop",
        "a..b.desktop",
        "app.desktop/",
    ] {
        assert!(
            matches!(validate_desktop_id(bad), Err(SystemOpsError::Validation(_))),
            "expected invalid id rejected: {bad:?}"
        );
    }
}

#[test]
fn read_bounded_exact_limit_symlinks_and_collect_desktop_ids_edge_cases()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new("exact-symlink");
    let exact = tmp.root.join("exact.desktop");
    fs::write(&exact, vec![b'x'; MAX_AUTOSTART_FILE_BYTES])?;
    let loaded = read_bounded_desktop_file(&exact)?.1;
    assert_eq!(loaded.len(), MAX_AUTOSTART_FILE_BYTES);

    let over = tmp.root.join("over.desktop");
    fs::write(&over, vec![b'x'; MAX_AUTOSTART_FILE_BYTES + 1])?;
    assert!(read_bounded_desktop_file(&over).is_err());

    let scan_dir = tmp.root.join("scan");
    let target_dir = tmp.root.join("targets");
    fs::create_dir_all(&scan_dir)?;
    fs::create_dir_all(&target_dir)?;

    let real_target = target_dir.join("real.desktop");
    fs::write(&real_target, "[Desktop Entry]\nType=Application\nExec=ok\n")?;
    let good_link = scan_dir.join("linked.desktop");
    symlink(&real_target, &good_link)?;
    let loaded_link =
        read_bounded_desktop_file(&good_link)?.1;
    assert!(loaded_link.contains("Exec=ok"));

    let dangling_link = scan_dir.join("dangling.desktop");
    symlink(target_dir.join("missing.desktop"), &dangling_link)?;
    assert!(read_bounded_desktop_file(&dangling_link).is_err());

    fs::create_dir(scan_dir.join("subdir.desktop"))?;
    fs::write(scan_dir.join("notes.txt"), "skip")?;
    fs::write(scan_dir.join(".desktop"), "skip")?;
    fs::write(scan_dir.join("bad\u{202E}.desktop"), "skip")?;
    fs::write(scan_dir.join("regular.desktop"), "ok")?;

    let mut ids = BTreeSet::new();
    collect_autostart_desktop_ids(Path::new(""), &mut ids);
    collect_autostart_desktop_ids(&tmp.root.join("does-not-exist"), &mut ids);
    assert!(ids.is_empty());

    collect_autostart_desktop_ids(&scan_dir, &mut ids);
    let expected: BTreeSet<String> = ["linked.desktop", "regular.desktop"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(ids, expected);
    Ok(())
}

#[test]
fn scan_autostart_merge_override_sorting_locale_and_symlink_safety()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new("merge-edge");
    let sys_dir = tmp.root.join("sys");
    let user_dir = tmp.root.join("user");
    let pkg_dir = tmp.root.join("pkg");
    fs::create_dir_all(&sys_dir)?;
    fs::create_dir_all(&user_dir)?;
    fs::create_dir_all(&pkg_dir)?;

    // System entry overridden with custom Exec/Name and empty Icon clears inherited Icon.
    fs::write(
        sys_dir.join("override.desktop"),
        "[Desktop Entry]\nType=Application\nName=SysName\nName[zh_CN]=系统名\nIcon=sys-icon\nExec=/usr/bin/sys\n",
    )?;
    fs::write(
        user_dir.join("override.desktop"),
        "[Desktop Entry]\nName=CustomName\nIcon=\nExec=/usr/bin/custom --x\n",
    )?;

    // User override changing Type=Link or clearing Exec hides the system entry.
    fs::write(
        sys_dir.join("masked-type.desktop"),
        "[Desktop Entry]\nType=Application\nName=MT\nExec=/usr/bin/mt\n",
    )?;
    fs::write(user_dir.join("masked-type.desktop"), "[Desktop Entry]\nType=Link\n")?;
    fs::write(
        sys_dir.join("masked-exec.desktop"),
        "[Desktop Entry]\nType=Application\nName=ME\nExec=/usr/bin/me\n",
    )?;
    fs::write(
        user_dir.join("masked-exec.desktop"),
        "[Desktop Entry]\nExec=\u{202E}\x07\n",
    )?;

    // Omitted Type and trimmed Type= Application are kept; lowercase Type=application is skipped.
    fs::write(
        sys_dir.join("no-type.desktop"),
        "[Desktop Entry]\nName=\u{202E}\nOnlyShowIn=GNOME;\nNotShowIn=Niri;\nExec=/usr/bin/nt\n",
    )?;
    fs::write(
        sys_dir.join("spaced-type.desktop"),
        "[Desktop Entry]\nType= Application \nName=beta\nExec=/usr/bin/b\n",
    )?;
    fs::write(
        sys_dir.join("lower-type.desktop"),
        "[Desktop Entry]\nType=application\nName=Skip\nExec=/usr/bin/skip\n",
    )?;

    // Case-insensitive sort tie-broken by desktop_id, plus valid symlink in system_dir.
    let pkg_link_target = pkg_dir.join("alpha.desktop");
    fs::write(
        &pkg_link_target,
        "[Desktop Entry]\nType=Application\nName=Beta\nExec=/usr/bin/alpha\n",
    )?;
    symlink(&pkg_link_target, sys_dir.join("alpha.desktop"))?;

    let zh_entries = scan_autostart_entries_for_locale_in(&sys_dir, &user_dir, "  ZH_TW.UTF-8 ");
    let ids: Vec<&str> = zh_entries.iter().map(|e| e.desktop_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "alpha.desktop",
            "spaced-type.desktop",
            "override.desktop",
            "no-type.desktop",
        ]
    );

    let ov = zh_entries
        .iter()
        .find(|e| e.desktop_id == "override.desktop")
        .ok_or("missing override.desktop")?;
    assert_eq!(ov.name, "CustomName");
    assert_eq!(ov.exec, "/usr/bin/custom --x");
    assert_eq!(ov.icon, None);
    assert!(ov.is_system_provided);
    assert_eq!(ov.source_path, sys_dir.join("override.desktop"));
    assert_eq!(ov.user_override_path, Some(user_dir.join("override.desktop")));

    let nt = zh_entries
        .iter()
        .find(|e| e.desktop_id == "no-type.desktop")
        .ok_or("missing no-type.desktop")?;
    assert_eq!(nt.name, "no-type");

    // Empty user_dir skips user overrides cleanly.
    let sys_only = scan_autostart_entries_for_locale_in(&sys_dir, Path::new(""), "C");
    assert!(sys_only.iter().any(|e| e.desktop_id == "masked-type.desktop"));
    let sys_ov = sys_only
        .iter()
        .find(|e| e.desktop_id == "override.desktop")
        .ok_or("missing system override.desktop")?;
    assert_eq!(sys_ov.name, "SysName");
    assert_eq!(sys_ov.icon.as_deref(), Some("sys-icon"));
    assert_eq!(sys_ov.user_override_path, None);

    // System entry enabled by default + no user file -> Ok(true) without creating user file.
    assert!(set_app_autostart_in("alpha.desktop", true, None, &sys_dir, &user_dir)?);
    assert!(!user_dir.join("alpha.desktop").exists());

    // System entry enabled by default + custom user Exec -> preserves override and sets enabled flags.
    assert!(set_app_autostart_in("override.desktop", true, None, &sys_dir, &user_dir)?);
    let ov_after = fs::read_to_string(user_dir.join("override.desktop"))?;
    assert!(ov_after.contains("Exec=/usr/bin/custom --x"));
    assert!(ov_after.contains("Hidden=false"));
    assert!(ov_after.contains("X-GNOME-Autostart-enabled=true"));

    // System entry disabled by default -> creates user override with private 0o600 mode.
    fs::write(
        sys_dir.join("off.desktop"),
        "[Desktop Entry]\nType=Application\nName=Off\nExec=/usr/bin/off\nHidden=true\n",
    )?;
    assert!(set_app_autostart_in("off.desktop", true, None, &sys_dir, &user_dir)?);
    let off_mode = fs::metadata(user_dir.join("off.desktop"))?.permissions().mode() & 0o777;
    assert_eq!(off_mode, 0o600);

    // Neither override nor standalone symlinks may be replaced or unlinked.
    let victim = tmp.root.join("victim.desktop");
    fs::write(&victim, "untouched")?;
    let sys_link = user_dir.join("alpha.desktop");
    symlink(&victim, &sys_link)?;
    assert!(set_app_autostart_in("alpha.desktop", false, None, &sys_dir, &user_dir).is_err());
    assert_eq!(fs::read_to_string(&victim)?, "untouched");

    let user_link = user_dir.join("user-only-link.desktop");
    symlink(&victim, &user_link)?;
    assert!(set_app_autostart_in(
        "user-only-link.desktop",
        false,
        None,
        &sys_dir,
        &user_dir
    ).is_err());
    assert!(user_link.is_symlink());
    assert_eq!(fs::read_to_string(&victim)?, "untouched");

    // Never synthesize a command over a malformed hand-written file.
    fs::write(
        user_dir.join("broken.desktop"),
        "[Desktop Entry]\nType=Application\nName=Broken\nExec=\u{202E}\x07\n",
    )?;
    assert!(matches!(
        set_app_autostart_in("broken.desktop", true, None, &sys_dir, &user_dir),
        Err(SystemOpsError::Validation(_))
    ));
    let mut app = sample_app("Repaired", "/usr/bin/repaired");
    app.desktop_id = "broken.desktop".into();
    app.desktop_path = user_dir.join("broken.desktop");
    assert!(set_app_autostart_in(
        "broken.desktop",
        true,
        Some(&app),
        &sys_dir,
        &user_dir
    ).is_err());
    assert!(fs::read_to_string(user_dir.join("broken.desktop"))?.contains("Name=Broken"));
    Ok(())
}
