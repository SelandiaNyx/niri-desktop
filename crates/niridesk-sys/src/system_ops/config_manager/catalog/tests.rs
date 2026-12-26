//! Unit tests for `config_manager::catalog` symlink-escape and deterministic capping guards.

use std::env;
use std::fs;

use super::system_etc::MAX_DYNAMIC_ETC_ENTRIES_PER_DIR;
use crate::system_ops::config_manager::ConfigFilesManager;
use crate::system_ops::current_unix_ms;

#[test]
fn catalog_rejects_escaped_etc_subdir_symlink_and_escaped_xe_psr_symlink() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-cfg-cat-esc-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let niri_dir = tmp.join("niri");
    let xdg_dir = tmp.join("xdg");
    let bak_dir = tmp.join("backups");
    let etc_dir = tmp.join("etc");
    let outside_dir = tmp.join("outside_sysctl");
    let outside_xe = tmp.join("outside_xe.conf");

    fs::create_dir_all(&niri_dir).unwrap();
    fs::create_dir_all(&xdg_dir).unwrap();
    fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(outside_dir.join("99-escaped.conf"), "vm.swappiness = 10\n").unwrap();
    fs::write(&outside_xe, "options xe enable_psr=0\n").unwrap();

    std::os::unix::fs::symlink(&outside_dir, etc_dir.join("sysctl.d")).unwrap();
    std::os::unix::fs::symlink(
        &outside_xe,
        etc_dir.join("modprobe.d/xe-display-stability.conf"),
    )
    .unwrap();

    let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir).with_etc_root(&etc_dir);
    let cat = mgr.catalog();

    assert!(!cat.iter().any(|e| e.id == "etc.xe_psr"));
    assert!(!cat.iter().any(|e| e.id == "etc.sysctl.99-escaped.conf"));

    // A symlinked drop-in dir pointing into a sensitive subdir inside `etc_dir` must also be skipped.
    let sens_dir = etc_dir.join("sudoers.d");
    fs::create_dir_all(&sens_dir).unwrap();
    fs::write(sens_dir.join("99-rule.conf"), "k = 1\n").unwrap();
    std::os::unix::fs::symlink(&sens_dir, etc_dir.join("tmpfiles.d")).unwrap();
    let cat2 = mgr.catalog();
    assert!(!cat2.iter().any(|e| e.id == "etc.tmpfiles.99-rule.conf"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn catalog_caps_dynamic_etc_dropins_deterministically_per_directory() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-cfg-cat-cap-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let niri_dir = tmp.join("niri");
    let xdg_dir = tmp.join("xdg");
    let bak_dir = tmp.join("backups");
    let etc_dir = tmp.join("etc");
    let sysctl_dir = etc_dir.join("sysctl.d");

    fs::create_dir_all(&niri_dir).unwrap();
    fs::create_dir_all(&xdg_dir).unwrap();
    fs::create_dir_all(&sysctl_dir).unwrap();

    for idx in 0..(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR + 15) {
        fs::write(sysctl_dir.join(format!("{idx:03}-rule.conf")), "k = 1\n").unwrap();
    }

    let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir).with_etc_root(&etc_dir);
    let dynamic_sysctl: Vec<String> = mgr
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id)
        .collect();

    assert_eq!(dynamic_sysctl.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert_eq!(dynamic_sysctl.first().map(String::as_str), Some("etc.sysctl.000-rule.conf"));
    assert_eq!(
        dynamic_sysctl.last().map(String::as_str),
        Some("etc.sysctl.127-rule.conf")
    );

    let _ = fs::remove_dir_all(&tmp);
}
