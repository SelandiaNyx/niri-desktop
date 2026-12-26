//! Unit tests for the `packages_and_virt` submodule.
//!
//! - **What this file owns**: Focused pure-logic and temp-directory unit tests covering pacman
//!   `desc` parsing, DB directory scanning/sorting, package identifier validation, safe terminal
//!   install/uninstall argv invariants, optional tool metadata, `ufw.conf` parsing, and serde
//!   backward compatibility.
//! - **Explicitly does NOT touch**: Never spawns `pacman`, `systemctl`, or modifies host state.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::PathBuf;

use crate::system_ops::current_unix_ms;

use super::optional_tools::{OptionalToolInfo, detect_optional_tools};
use super::pacman_cmds::validate_arch_package_list;
use super::pacman_db::{ArchPackageReport, parse_pacman_desc_entry, scan_installed_pacman_packages};
use super::virt_and_security::{ContainerVirtReport, RemoteSecurityReport, parse_ufw_conf_enabled};

fn unique_temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "niridesk-pkgvirt-{label}-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn parse_pacman_desc_entry_handles_reasons_flags_and_malformed_fields() {
    let foreign = HashSet::from(["yay-bin".to_string()]);
    let orphans = HashSet::from(["libfoo".to_string()]);

    let dep_desc = "%NAME%\nlibfoo\n\n%VERSION%\n1.2.3-1\n\n%DESC%\nSample library\nextra line\n\n%SIZE%\nnot-a-number\n4096\n\n%REASON%\n1\n\n%NAME%\nignored-dup\n";
    let parsed = parse_pacman_desc_entry(dep_desc, &foreign, &orphans).expect("valid desc");
    assert_eq!(parsed.name, "libfoo");
    assert_eq!(parsed.version, "1.2.3-1");
    assert_eq!(parsed.description, "Sample library");
    assert_eq!(parsed.installed_size_bytes, 4096);
    assert!(!parsed.explicit);
    assert!(!parsed.foreign);
    assert!(parsed.orphan);

    let aur_desc = "%NAME%\nyay-bin\n\n%VERSION%\n12.0.0-1\n";
    let parsed_aur = parse_pacman_desc_entry(aur_desc, &foreign, &orphans).expect("valid aur desc");
    assert!(parsed_aur.explicit);
    assert!(parsed_aur.foreign);
    assert!(!parsed_aur.orphan);

    assert!(parse_pacman_desc_entry("%VERSION%\n1.0\n", &foreign, &orphans).is_none());
    assert!(parse_pacman_desc_entry("", &foreign, &orphans).is_none());
}

#[test]
fn scan_installed_pacman_packages_sorts_explicit_first_and_skips_invalid_entries() {
    let root = unique_temp_dir("pacman-db");
    fs::create_dir_all(root.join("zlib-1.3-1")).expect("mkdir");
    fs::write(
        root.join("zlib-1.3-1/desc"),
        "%NAME%\nzlib\n\n%VERSION%\n1.3-1\n\n%REASON%\n1\n",
    )
    .expect("write desc");
    fs::create_dir_all(root.join("bash-5.2-1")).expect("mkdir");
    fs::write(
        root.join("bash-5.2-1/desc"),
        "%NAME%\nbash\n\n%VERSION%\n5.2-1\n",
    )
    .expect("write desc");
    fs::create_dir_all(root.join("alacritty-0.15-1")).expect("mkdir");
    fs::write(
        root.join("alacritty-0.15-1/desc"),
        "%NAME%\nalacritty\n\n%VERSION%\n0.15-1\n",
    )
    .expect("write desc");
    fs::create_dir_all(root.join("empty-pkg")).expect("mkdir");
    fs::write(root.join("stray-file"), "ignored").expect("write stray file");

    let pkgs = scan_installed_pacman_packages(&root, &HashSet::new(), &HashSet::new());
    let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["alacritty", "bash", "zlib"]);
    assert!(pkgs[0].explicit && pkgs[1].explicit && !pkgs[2].explicit);

    let _ = fs::remove_dir_all(&root);
    assert!(
        scan_installed_pacman_packages(&root, &HashSet::new(), &HashSet::new()).is_empty(),
        "missing DB root degrades to empty list"
    );
}

#[test]
fn scan_installed_pacman_packages_skips_oversized_desc_entry() {
    let root = unique_temp_dir("pacman-db-oversized");
    fs::create_dir_all(root.join("huge-1.0-1")).expect("mkdir huge");
    let mut huge_desc = String::from("%NAME%\nhuge\n\n%VERSION%\n1.0-1\n\n%DESC%\n");
    huge_desc.push_str(&"x".repeat(256 * 1024 + 1));
    fs::write(root.join("huge-1.0-1/desc"), huge_desc).expect("write huge desc");

    fs::create_dir_all(root.join("okpkg-1.0-1")).expect("mkdir okpkg");
    fs::write(
        root.join("okpkg-1.0-1/desc"),
        "%NAME%\nokpkg\n\n%VERSION%\n1.0-1\n",
    )
    .expect("write okpkg desc");

    let pkgs = scan_installed_pacman_packages(&root, &HashSet::new(), &HashSet::new());
    let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["okpkg"]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn validate_arch_package_list_deduplicates_and_blocks_injection() {
    let valid = validate_arch_package_list(&[" yazi ", "gtk4", "yazi", "libstdc++", "foo_1.2-bar"])
        .expect("valid list");
    assert_eq!(valid, vec!["yazi", "gtk4", "libstdc++", "foo_1.2-bar"]);

    for bad in [
        &[][..],
        &[""],
        &["   "],
        &["-Sy"],
        &["--noconfirm"],
        &["pkg;rm"],
        &["pkg name"],
        &["../etc/passwd"],
    ] {
        assert!(
            validate_arch_package_list(bad).is_err(),
            "expected validation error for {bad:?}"
        );
    }
}

#[test]
fn optional_tools_have_unique_names_and_bilingual_labels() {
    let sample = OptionalToolInfo {
        package_name: "yazi".into(),
        binary_or_asset: "yazi".into(),
        installed: true,
        is_aur: false,
        label_zh: "中文".into(),
        label_en: "English".into(),
    };
    assert_eq!(sample.label(true), "中文");
    assert_eq!(sample.label(false), "English");

    let tools = detect_optional_tools();
    let mut seen = HashSet::new();
    for tool in &tools {
        assert!(seen.insert(tool.package_name.as_str()));
        assert!(!tool.label_zh.is_empty());
        assert!(!tool.label_en.is_empty());
        assert!(!tool.binary_or_asset.is_empty());
    }
    assert!(seen.contains("yazi"));
    assert!(seen.contains("tesseract-data-chi_sim"));
}

#[test]
fn parse_ufw_conf_enabled_handles_quotes_comments_case_and_missing_files() {
    let root = unique_temp_dir("ufw");
    let conf = root.join("ufw.conf");

    fs::write(&conf, "# comment\nenabled = \"YES\" # inline\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(true));

    fs::write(&conf, "ENABLED='no'\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(false));

    fs::write(&conf, "ENABLED=yes\nENABLED=invalid\nENABLED=no\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(false));

    fs::write(&conf, "LOGLEVEL=low\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), None);

    let _ = fs::remove_dir_all(&root);
    assert_eq!(parse_ufw_conf_enabled(&conf), None);
}

#[test]
fn parse_ufw_conf_enabled_returns_none_for_oversized_file() {
    let root = unique_temp_dir("ufw-oversized");
    let conf = root.join("ufw.conf");
    let mut huge = String::from("ENABLED=yes\n# ");
    huge.push_str(&"z".repeat(64 * 1024 + 1));
    fs::write(&conf, huge).expect("write oversized ufw.conf");
    assert_eq!(parse_ufw_conf_enabled(&conf), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn reports_serde_defaults_remain_backward_compatible() {
    let pkg_json = r#"{
        "installed_count": 0,
        "orphan_packages": [],
        "pacman_cache_bytes": 0,
        "pending_repo_updates": [],
        "aur_helper": null,
        "optional_tools": []
    }"#;
    let parsed: ArchPackageReport = serde_json::from_str(pkg_json).expect("deserialize");
    assert!(parsed.installed_packages.is_empty());

    let virt = ContainerVirtReport::default();
    let virt_round = serde_json::to_string(&virt).expect("serialize");
    assert_eq!(serde_json::from_str::<ContainerVirtReport>(&virt_round).expect("deser"), virt);

    let sec = RemoteSecurityReport::default();
    let sec_round = serde_json::to_string(&sec).expect("serialize");
    assert_eq!(serde_json::from_str::<RemoteSecurityReport>(&sec_round).expect("deser"), sec);
}

#[test]
fn pacman_desc_sanitizes_bidi_and_validate_caps_counts_and_lengths() {
    let bidi = "\u{202E}\u{200B}\u{061C}\u{FEFF}";
    let raw = format!("%NAME%\nyazi{bidi}\n\n%VERSION%\n1.0{bidi}\n\n%DESC%\nfast{bidi}\x07 tool\n");
    let pkg = parse_pacman_desc_entry(&raw, &HashSet::new(), &HashSet::new()).expect("valid");
    assert_eq!(pkg.name, "yazi");
    assert_eq!(pkg.version, "1.0");
    assert_eq!(pkg.description, "fast tool");

    let long_pkg = "a".repeat(129);
    assert!(validate_arch_package_list(&[long_pkg.as_str()]).is_err());
    let too_many: Vec<&str> = vec!["yazi"; 257];
    assert!(validate_arch_package_list(&too_many).is_err());
}
