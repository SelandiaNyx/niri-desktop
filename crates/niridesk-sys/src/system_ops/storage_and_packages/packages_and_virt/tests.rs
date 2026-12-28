//! Unit tests for the `packages_and_virt` submodule.
//!
//! - **What this file owns**: Pure-logic and RAII temp-dir unit tests covering pacman `desc`
//!   parsing, DB directory scanning/sorting, package identifier validation, Bidi(17)/controls(65)/
//!   Unicode-ws(18) sanitization & rejection, overflow/byte-cap boundaries, optional tool metadata,
//!   `ufw.conf` parsing, and serde backward compatibility.
//! - **Explicitly does NOT touch**: Never spawns `pacman`, `systemctl`, or modifies host state.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::optional_tools::{OptionalToolInfo, detect_optional_tools};
use crate::aur_onboarding::interactive::validate_arch_package_list;
use super::pacman_db::{
    ArchPackageReport, InstalledPackageInfo, parse_pacman_desc_entry,
    scan_installed_pacman_packages,
};
use super::virt_and_security::{ContainerVirtReport, RemoteSecurityReport, parse_ufw_conf_enabled};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory keyed by PID and monotonic `AtomicU64` sequence.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-pkgvirt-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Canonical 17 Unicode Bidi/invisible format code points.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-ASCII Unicode `White_Space` code points (18 chars excluding ASCII/control whitespace).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 Unicode control characters (`U+0000..=001F`, `U+007F`, `U+0080..=009F`).
fn all_controls_65() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    out.extend('\u{0000}'..='\u{001F}');
    out.push('\u{007F}');
    out.extend('\u{0080}'..='\u{009F}');
    assert_eq!(out.len(), 65);
    out
}

#[test]
fn parse_pacman_desc_entry_handles_reasons_flags_crlf_and_malformed_fields() {
    let foreign = HashSet::from(["yay-bin".to_string()]);
    let orphans = HashSet::from(["libfoo".to_string()]);

    let dep_desc = concat!(
        "%NAME%\r\nlibfoo\r\n\r\n",
        "%VERSION%\r\n1.2.3-1\r\n\r\n",
        "%DESC%\r\nSample library\r\nextra line\r\n\r\n",
        "%SIZE%\r\nnot-a-number\r\n4096\r\n\r\n",
        "%REASON%\r\n1\r\n\r\n",
        "%UNKNOWN%\r\nignored\r\n\r\n",
        "%NAME%\r\nignored-dup\r\n",
    );
    let parsed = parse_pacman_desc_entry(dep_desc, &foreign, &orphans).expect("valid desc");
    assert_eq!(parsed.name, "libfoo");
    assert_eq!(parsed.version, "1.2.3-1");
    assert_eq!(parsed.description, "Sample library");
    assert_eq!(parsed.installed_size_bytes, 4096);
    assert!(!parsed.explicit);
    assert!(!parsed.foreign);
    assert!(parsed.orphan);

    let aur_desc = "%NAME%\nyay-bin\n\n%VERSION%\n12.0.0-1\n\n%REASON%\n0\n";
    let parsed_aur = parse_pacman_desc_entry(aur_desc, &foreign, &orphans).expect("valid aur desc");
    assert!(parsed_aur.explicit);
    assert!(parsed_aur.foreign);
    assert!(!parsed_aur.orphan);

    assert!(parse_pacman_desc_entry("%VERSION%\n1.0\n", &foreign, &orphans).is_none());
    assert!(parse_pacman_desc_entry("%NAME%\n   \n", &foreign, &orphans).is_none());
    assert!(parse_pacman_desc_entry("", &foreign, &orphans).is_none());

    // Malformed section markers without both leading and trailing `%` are ignored.
    let bad_headers = "%NAME\nbad\nNAME%\nbad\n%NAME%\ngood\n";
    let parsed_good = parse_pacman_desc_entry(bad_headers, &foreign, &orphans).expect("good");
    assert_eq!(parsed_good.name, "good");
    assert_eq!(parsed_good.installed_size_bytes, 0);
}

#[test]
fn parse_pacman_desc_entry_handles_u64_size_boundaries_and_overflow() {
    let empty = HashSet::new();

    // `u64::MAX` parses cleanly; `u64::MAX + 1` and negative values are ignored without clobbering.
    let max_desc = format!(
        "%NAME%\nmaxpkg\n\n%SIZE%\n{}\n{}\n-1\n",
        u64::MAX,
        "18446744073709551616"
    );
    let parsed = parse_pacman_desc_entry(&max_desc, &empty, &empty).expect("valid max desc");
    assert_eq!(parsed.installed_size_bytes, u64::MAX);

    // Unlike %NAME%/%VERSION%/%DESC%, a subsequent valid %SIZE% overwrites the earlier value.
    let dup_size = "%NAME%\ndupsize\n\n%SIZE%\n128\n256\n";
    let parsed_dup = parse_pacman_desc_entry(dup_size, &empty, &empty).expect("valid dup");
    assert_eq!(parsed_dup.installed_size_bytes, 256);
}

#[test]
fn pacman_desc_strips_all_bidi_17_controls_65_and_bounds_utf8_bytes() {
    let empty = HashSet::new();
    let bidi_all: String = BIDI_17.iter().collect();
    let ctrl_non_ws: String = all_controls_65()
        .into_iter()
        .filter(|c| !c.is_whitespace())
        .collect();

    let raw = format!(
        "%NAME%\nya{bidi_all}zi{ctrl_non_ws}\n\n%VERSION%\n1.{bidi_all}0{ctrl_non_ws}\n\n%DESC%\nfast{bidi_all}{ctrl_non_ws} tool\n"
    );
    let pkg = parse_pacman_desc_entry(&raw, &empty, &empty).expect("valid sanitized pkg");
    assert_eq!(pkg.name, "yazi");
    assert_eq!(pkg.version, "1.0");
    assert_eq!(pkg.description, "fast tool");

    // Whitespace controls (`\t`, `\x0B`, `\x0C`, `\u{0085}`) inside `%DESC%` map to `' '`.
    let ws_ctrl_raw = "%NAME%\nyazi\n\n%DESC%\na\tb\x0Bc\x0Cd\u{0085}e\n";
    let ws_pkg = parse_pacman_desc_entry(ws_ctrl_raw, &empty, &empty).expect("valid ws desc");
    assert_eq!(ws_pkg.description, "a b c d e");

    // Name consisting solely of Bidi/control chars (or control-shielded whitespace) degrades to `None`.
    let ghost = format!("%NAME%\n{bidi_all}{ctrl_non_ws}\n");
    assert!(parse_pacman_desc_entry(&ghost, &empty, &empty).is_none());
    for shielded_ws in ["\x07 \x07", "\u{202E} \u{202E}", "\x07\t \x07", "\x07\u{00A0}\x07"] {
        let raw_ws = format!("%NAME%\n{shielded_ws}\n");
        assert!(
            parse_pacman_desc_entry(&raw_ws, &empty, &empty).is_none(),
            "expected control-shielded whitespace %NAME% {shielded_ws:?} to return None"
        );
    }

    // Multi-byte UTF-8 truncation respects char boundaries and field byte caps (128 / 128 / 512).
    let name_cjk = "包".repeat(60); // 180 bytes -> capped <= 128 bytes (42 chars = 126 bytes).
    let ver_cjk = "版".repeat(60);
    let desc_cjk = "述".repeat(220); // 660 bytes -> capped <= 512 bytes (170 chars = 510 bytes).
    let long_raw = format!("%NAME%\n{name_cjk}\n\n%VERSION%\n{ver_cjk}\n\n%DESC%\n{desc_cjk}\n");
    let long_pkg = parse_pacman_desc_entry(&long_raw, &empty, &empty).expect("valid long pkg");
    assert_eq!(long_pkg.name.len(), 126);
    assert_eq!(long_pkg.version.len(), 126);
    assert_eq!(long_pkg.description.len(), 510);
    assert!(long_pkg.name.chars().all(|c| c == '包'));
    assert!(long_pkg.description.chars().all(|c| c == '述'));
}

#[test]
fn scan_installed_pacman_packages_sorts_explicit_first_and_propagates_sets() {
    let dir = TempDir::new("pacman-db");
    let root = dir.path();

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

    let foreign = HashSet::from(["alacritty".to_string()]);
    let orphans = HashSet::from(["zlib".to_string()]);
    let pkgs = scan_installed_pacman_packages(root, &foreign, &orphans);
    let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["alacritty", "bash", "zlib"]);
    assert!(pkgs[0].explicit && pkgs[0].foreign && !pkgs[0].orphan);
    assert!(pkgs[1].explicit && !pkgs[1].foreign && !pkgs[1].orphan);
    assert!(!pkgs[2].explicit && !pkgs[2].foreign && pkgs[2].orphan);

    let missing = root.join("does-not-exist");
    assert!(scan_installed_pacman_packages(&missing, &foreign, &orphans).is_empty());
}

#[test]
fn scan_installed_pacman_packages_enforces_size_cap_rejects_symlinks_and_bad_utf8() {
    let dir = TempDir::new("pacman-db-bounds");
    let root = dir.path();

    // Exactly at 256 KiB cap -> accepted.
    let prefix = "%NAME%\nexact\n\n%VERSION%\n1.0-1\n\n%DESC%\n";
    let exact_desc = format!("{prefix}{}", "a".repeat(256 * 1024 - prefix.len()));
    assert_eq!(exact_desc.len(), 256 * 1024);
    fs::create_dir_all(root.join("exact-1.0-1")).expect("mkdir exact");
    fs::write(root.join("exact-1.0-1/desc"), exact_desc).expect("write exact desc");

    // 256 KiB + 1 -> skipped.
    let huge_desc = format!("%NAME%\nhuge\n\n%VERSION%\n1.0-1\n\n%DESC%\n{}", "x".repeat(256 * 1024));
    assert!(huge_desc.len() > 256 * 1024);
    fs::create_dir_all(root.join("huge-1.0-1")).expect("mkdir huge");
    fs::write(root.join("huge-1.0-1/desc"), huge_desc).expect("write huge desc");

    // Invalid UTF-8 -> skipped.
    fs::create_dir_all(root.join("badutf8-1.0-1")).expect("mkdir badutf8");
    fs::write(root.join("badutf8-1.0-1/desc"), [0xFF_u8, 0xFE, 0x00]).expect("write badutf8");

    // Symlinked desc -> skipped (`read_string_bounded_strict(..., true)`).
    let target = dir.path().join("outside-desc");
    fs::write(&target, "%NAME%\nlinked\n\n%VERSION%\n1.0-1\n").expect("write target");
    fs::create_dir_all(root.join("linked-1.0-1")).expect("mkdir linked");
    std::os::unix::fs::symlink(&target, root.join("linked-1.0-1/desc")).expect("symlink desc");

    let pkgs = scan_installed_pacman_packages(root, &HashSet::new(), &HashSet::new());
    let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["exact"]);
}

#[test]
fn validate_arch_package_list_deduplicates_and_enforces_exact_caps() {
    let valid = validate_arch_package_list(&[" yazi ", "gtk4", "yazi", "libstdc++", "foo_1.2-bar"])
        .expect("valid list");
    assert_eq!(valid, vec!["yazi", "gtk4", "libstdc++", "foo_1.2-bar"]);

    // Exact name length boundary: 128 OK, 129 Err.
    let len_128 = "a".repeat(128);
    assert_eq!(validate_arch_package_list(&[len_128.as_str()]).unwrap(), vec![len_128]);
    let len_129 = "a".repeat(129);
    assert!(validate_arch_package_list(&[len_129.as_str()]).is_err());

    // Exact argument count boundary: 256 OK, 257 Err.
    let exactly_256: Vec<String> = (0..256).map(|i| format!("pkg{i}")).collect();
    let refs_256: Vec<&str> = exactly_256.iter().map(String::as_str).collect();
    assert_eq!(validate_arch_package_list(&refs_256).unwrap().len(), 256);

    let too_many: Vec<&str> = vec!["yazi"; 257];
    assert!(validate_arch_package_list(&too_many).is_err());
}

#[test]
fn validate_arch_package_list_blocks_injection_bidi_17_controls_65_and_unicode_ws_18() {
    for bad in [
        &[][..],
        &[""],
        &["   "],
        &["-Sy"],
        &["--noconfirm"],
        &["pkg;rm"],
        &["pkg&id"],
        &["pkg|cat"],
        &["$(id)"],
        &["`id`"],
        &["pkg name"],
        &["../etc/passwd"],
        &["pkg\\slash"],
        &["pkg'quote"],
        &["pkg\"quote"],
        &["pkg中文"],
    ] {
        assert!(
            validate_arch_package_list(bad).is_err(),
            "expected validation error for {bad:?}"
        );
    }

    // All 17 canonical Bidi/invisible format chars rejected and stripped from error message.
    for ch in BIDI_17 {
        let candidate = format!("pkg{ch}name");
        let err = validate_arch_package_list(&[candidate.as_str()]).unwrap_err().to_string();
        assert!(!err.contains(ch), "error leaked Bidi char U+{:04X}: {err:?}", ch as u32);
    }

    // All 65 Unicode control chars rejected and stripped from error message.
    for ch in all_controls_65() {
        let candidate = format!("pkg{ch}name");
        let err = validate_arch_package_list(&[candidate.as_str()]).unwrap_err().to_string();
        assert!(!err.contains(ch), "error leaked control char U+{:04X}: {err:?}", ch as u32);
    }

    // All 18 non-ASCII Unicode whitespace chars rejected (embedded and standalone).
    for ws in UNICODE_WS_18 {
        let embedded = format!("pkg{ws}name");
        assert!(validate_arch_package_list(&[embedded.as_str()]).is_err());
        let solo = ws.to_string();
        assert!(validate_arch_package_list(&[solo.as_str()]).is_err());
    }
}

#[test]
fn optional_tools_have_unique_names_bilingual_labels_and_serde_roundtrip() {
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

    let json = serde_json::to_string(&sample).expect("serialize OptionalToolInfo");
    assert_eq!(serde_json::from_str::<OptionalToolInfo>(&json).expect("deser"), sample);

    let tools = detect_optional_tools();
    let mut seen = HashSet::new();
    for tool in &tools {
        assert!(seen.insert(tool.package_name.as_str()));
        assert!(!tool.label_zh.is_empty());
        assert!(!tool.label_en.is_empty());
        assert!(!tool.binary_or_asset.is_empty());
    }
    for expected in [
        "yazi",
        "zed",
        "btop",
        "nvtop",
        "lazygit",
        "scx-scheds",
        "ffmpeg",
        "tesseract",
        "tesseract-data-chi_sim",
        "doggo",
    ] {
        assert!(seen.contains(expected), "missing optional tool {expected}");
    }
}

#[test]
fn parse_ufw_conf_enabled_handles_quotes_comments_case_boundaries_and_missing_files() {
    let dir = TempDir::new("ufw");
    let conf = dir.path().join("ufw.conf");

    fs::write(&conf, "# comment\nenabled = \"YES\" # inline\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(true));

    fs::write(&conf, "ENABLED='no'\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(false));

    fs::write(&conf, "ENABLED=yes\nENABLED=invalid\nENABLED=no\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(false));

    // Mismatched or single-sided quotes must be rejected rather than partially stripped.
    for bad in [
        "ENABLED=\"yes'\n",
        "ENABLED='no\"\n",
        "ENABLED=\"yes\n",
        "ENABLED=yes'\n",
        "ENABLED=\"\"yes\"\"\n",
    ] {
        fs::write(&conf, bad).expect("write bad quotes");
        assert_eq!(parse_ufw_conf_enabled(&conf), None, "must reject {bad:?}");
    }
    fs::write(&conf, "ENABLED=yes\nENABLED=\"no'\n").expect("write valid then bad");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(true));

    fs::write(&conf, "LOGLEVEL=low\n").expect("write");
    assert_eq!(parse_ufw_conf_enabled(&conf), None);

    // Invalid UTF-8 returns None.
    fs::write(&conf, [0xFF_u8, 0xFE]).expect("write invalid utf8");
    assert_eq!(parse_ufw_conf_enabled(&conf), None);

    // Exact 64 KiB boundary accepted; 64 KiB + 1 rejected.
    let prefix = "ENABLED=yes\n# ";
    let exact = format!("{prefix}{}", "z".repeat(64 * 1024 - prefix.len()));
    assert_eq!(exact.len(), 64 * 1024);
    fs::write(&conf, exact).expect("write exact ufw.conf");
    assert_eq!(parse_ufw_conf_enabled(&conf), Some(true));

    let oversized = format!("ENABLED=yes\n# {}", "z".repeat(64 * 1024));
    fs::write(&conf, oversized).expect("write oversized ufw.conf");
    assert_eq!(parse_ufw_conf_enabled(&conf), None);

    // Directory path and missing path return None.
    assert_eq!(parse_ufw_conf_enabled(dir.path()), None);
    assert_eq!(parse_ufw_conf_enabled(&dir.path().join("missing.conf")), None);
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

    let info = InstalledPackageInfo {
        name: "gtk4".into(),
        version: "4.16.0-1".into(),
        description: "GObject-based multi-platform GUI toolkit".into(),
        installed_size_bytes: 123_456,
        explicit: true,
        foreign: false,
        orphan: false,
    };
    let info_json = serde_json::to_string(&info).expect("serialize InstalledPackageInfo");
    assert_eq!(serde_json::from_str::<InstalledPackageInfo>(&info_json).expect("deser"), info);

    let virt = ContainerVirtReport::default();
    let virt_round = serde_json::to_string(&virt).expect("serialize");
    assert_eq!(
        serde_json::from_str::<ContainerVirtReport>(&virt_round).expect("deser"),
        virt
    );

    let sec = RemoteSecurityReport::default();
    let sec_round = serde_json::to_string(&sec).expect("serialize");
    assert_eq!(
        serde_json::from_str::<RemoteSecurityReport>(&sec_round).expect("deser"),
        sec
    );

    // Legacy `RemoteSecurityReport` JSON without `keyring_audit` defaults cleanly.
    let legacy_sec = r#"{
        "tailscale_installed": false,
        "tailscale_active": false,
        "sshd_active": false,
        "ssh_agent_socket_present": false,
        "ufw_service_active": false,
        "ufw_conf_enabled": null,
        "firewalld_active": false,
        "keyring_active": false
    }"#;
    let parsed_sec: RemoteSecurityReport =
        serde_json::from_str(legacy_sec).expect("deserialize legacy RemoteSecurityReport");
    assert_eq!(parsed_sec, RemoteSecurityReport::default());
}
