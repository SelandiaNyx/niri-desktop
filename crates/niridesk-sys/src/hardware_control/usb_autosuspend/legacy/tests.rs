//! No host rules or reloads. Distinguish historical exact model statements
//! from comments, manual edits, aliases, inaccessible and absent files.

use super::*;
use crate::{fs_safe::effective_uid, system_ops::create_unique_stage_dir};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

#[test]
fn exact_historical_rules_never_imply_live_policy() {
    let prefix = r#"ACTION=="add|change", SUBSYSTEM=="usb", ATTR{idVendor}=="1532", ATTR{idProduct}=="00c5", "#;
    for (field, suffix) in [
        (
            Field::Control,
            r#"ATTR{power/control}="on", ATTR{power/autosuspend}="-1""#,
        ),
        (Field::Wakeup, r#"ATTR{power/wakeup}="disabled""#),
    ] {
        let line = format!("{prefix}{suffix}");
        let rules = Rules::parse(field, &format!("# documentation\n{line}\n"));
        assert_eq!(rules.summary(), Legacy::Present);
        assert_eq!(rules.for_model(Some((0x1532, 0x00c5))), Legacy::Present);
        assert_eq!(rules.for_model(Some((0x1532, 0x00c6))), Legacy::None);
        assert_eq!(rules.for_model(None), Legacy::Unknown);
        assert_eq!(
            Rules::parse(field, &format!(" #{line}")).summary(),
            Legacy::None
        );
        for edited in [
            line.replace("1532", "153"),
            line.replace("00c5", "00C5"),
            format!("{line} # manual edit"),
            format!("{line}\nACTION==\"change\""),
        ] {
            assert_eq!(Rules::parse(field, &edited).summary(), Legacy::Unknown);
        }
    }
    let data = "w- /proc/acpi/wakeup - - - - XHC";
    assert_eq!(acpi_status(data), Legacy::Present);
    assert_eq!(acpi_status(&format!("# {data}")), Legacy::None);
    assert_eq!(acpi_status(&format!("{data};")), Legacy::Unknown);
}

#[test]
fn legacy_read_rejects_aliases_nonpublic_and_oversized_sources() {
    let stage = create_unique_stage_dir("nd-usb-rules").unwrap();
    let etc = Directory::open(&stage.0, effective_uid()).unwrap();
    let gid = fs::metadata(&stage.0).unwrap().gid();
    let path = stage.0.join(CONTROL);
    let load = || read(&etc, gid, CONTROL);
    assert_eq!(load().unwrap(), None);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "# harmless\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(load().unwrap().as_deref(), Some("# harmless\n"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(load().is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&path, vec![b' '; LIMIT + 1]).unwrap();
    assert!(load().is_err());
    fs::write(&path, "other").unwrap();
    let alias = stage.0.join("duplicate");
    fs::hard_link(&path, &alias).unwrap();
    assert!(load().is_err());
    fs::remove_file(&path).unwrap();
    symlink(&alias, &path).unwrap();
    assert!(load().is_err());
    assert_eq!(fs::read(alias).unwrap(), b"other");
}
