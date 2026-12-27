//! Unit tests for pure helpers, copy purity, HTTPS URL hardening, command argv invariants,
//! and symlink-safe persistence contracts of `"pkg-aur-onboarding"`.
//!
//! - **Environment**: pure Rust, zero GTK display init, zero hardcoded host paths, zero
//!   `env::set_var`.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AurHelperChoice, AurHelperPrefs, curated_aur_url_presets, save_paru_conf_in,
    save_yay_config_json_in,
};

use super::helpers::{
    TargetHelper, build_aur_helper_argv, format_aur_helper_tile_copy, format_aur_pref_copy,
    format_aur_status_badge, format_toolchain_chip_state, validate_aur_url_input,
};
use crate::domains::BadgeKind;

type ChipStateCase = (bool, bool, &'static str, &'static str);
type BadgeCase = (Option<&'static str>, UiLocale, &'static str, BadgeKind);

/// Canonical 17 invisible Unicode Bidi override/isolate/mark and format characters.
const CANONICAL_BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Unicode whitespace scalars spanning ASCII controls, NBSP, EM space, and CJK fullwidth space.
const UNICODE_WHITESPACE_SAMPLES: [char; 10] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{3000}',
];

/// ASCII control characters (C0 + DEL) rejected inside URLs.
const CONTROL_CHAR_SAMPLES: [char; 8] = [
    '\u{0000}', '\u{0001}', '\u{0007}', '\u{0008}', '\u{001B}', '\u{001F}', '\u{007F}', '\u{009B}',
];

const _: () = {
    assert!(CANONICAL_BIDI_17.len() == 17);
    assert!(TargetHelper::Paru.as_str().len() == 4);
    assert!(TargetHelper::Yay.as_str().len() == 3);
    assert!(AurHelperChoice::ParuBin.package_name().len() == 8);
    assert!(AurHelperChoice::YayBin.package_name().len() == 7);
    assert!(AurHelperChoice::ParuBin.binary_name().len() == 4);
    assert!(AurHelperChoice::YayBin.binary_name().len() == 3);
};

/// RAII temporary directory scoped to one test instance under `std::env::temp_dir()`.
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "niridesk-aur-onboarding-test-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create isolated test temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn aur_onboarding_static_and_formatted_copy_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        for helper in [None, Some("paru"), Some("yay")] {
            let (txt, _) = format_aur_status_badge(helper, loc);
            validate_single_language_copy(loc, &txt)
                .unwrap_or_else(|e| panic!("status badge {txt:?} ({loc}) -> {e}"));
            assert!(!txt.chars().any(is_bidi_format_char));
            assert!(!txt.chars().any(char::is_control));
        }

        for ready in [true, false] {
            for is_repo in [true, false] {
                let chip = format_toolchain_chip_state(ready, is_repo, loc);
                validate_single_language_copy(loc, chip)
                    .unwrap_or_else(|e| panic!("chip {chip:?} ({loc}) -> {e}"));
                assert!(!chip.chars().any(is_bidi_format_char));
                assert!(!chip.chars().any(char::is_control));
            }
        }

        for choice in [AurHelperChoice::ParuBin, AurHelperChoice::YayBin] {
            let (chip, cap, btn) = format_aur_helper_tile_copy(choice, loc);
            for s in [chip, cap, btn] {
                validate_single_language_copy(loc, s)
                    .unwrap_or_else(|e| panic!("tile {s:?} ({loc}) -> {e}"));
                assert!(!s.chars().any(is_bidi_format_char));
                assert!(!s.chars().any(char::is_control));
            }
        }

        for idx in 0..4 {
            let (title, sub) = format_aur_pref_copy(idx, loc);
            validate_single_language_copy(loc, title)
                .unwrap_or_else(|e| panic!("pref title {idx} {title:?} ({loc}) -> {e}"));
            validate_single_language_copy(loc, sub)
                .unwrap_or_else(|e| panic!("pref sub {idx} {sub:?} ({loc}) -> {e}"));
            assert!(!title.chars().any(is_bidi_format_char));
            assert!(!sub.chars().any(is_bidi_format_char));
        }

        for preset in curated_aur_url_presets() {
            let lbl = if loc.is_zh() {
                preset.label_zh
            } else {
                preset.label_en
            };
            validate_single_language_copy(loc, lbl)
                .unwrap_or_else(|e| panic!("preset {lbl:?} ({loc}) -> {e}"));
            assert!(
                validate_aur_url_input(preset.url, loc).is_ok(),
                "curated preset URL must validate: {}",
                preset.url
            );
        }

        let err = validate_aur_url_input("http://insecure.example.com", loc).unwrap_err();
        validate_single_language_copy(loc, &err)
            .unwrap_or_else(|e| panic!("url err {err:?} ({loc}) -> {e}"));

        for static_copy in [
            tr(loc, "AUR 社区软件源助手", "AUR Helper Onboarding"),
            tr(
                loc,
                "安装 paru 或 yay 后即可在软件商店与仓库搜索中直接安装社区软件，无需手动拉取源码与构建。",
                "Install paru or yay to unlock AUR search and builds without manual git clone or makepkg.",
            ),
            tr(loc, "检测中…", "Checking…"),
            tr(loc, "刷新状态", "Refresh"),
            tr(
                loc,
                "重新检测本机 paru / yay 与编译工具链状态",
                "Re-probe local paru / yay and build toolchain status",
            ),
            tr(
                loc,
                "正在后台检测本机 AUR 助手与编译工具链…",
                "Probing local AUR helpers and build toolchain in background...",
            ),
            tr(
                loc,
                "未检测到 paru 或 yay，推荐点击上方一键安装 paru 后即可在仓库搜索中直接构建 AUR 软件。",
                "No paru or yay helper detected; install paru above to build AUR packages directly.",
            ),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "当前配置目标助手", "Target Helper Config"),
            tr(
                loc,
                "系统同时安装了 paru 与 yay，可切换分别编辑各自配置文件",
                "Both paru and yay are installed; choose which config file to edit",
            ),
            tr(loc, "自定义 AUR 镜像源地址", "Custom AUR Endpoint URL"),
            tr(
                loc,
                "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
            ),
            tr(loc, "清空恢复默认", "Clear (Default)"),
            tr(loc, "查看配置文件", "View Config File"),
            tr(
                loc,
                "跳转到全系统配置编辑器查看或微调完整配置文件",
                "Jump to the full configuration editor",
            ),
            tr(loc, "保存助手配置", "Save Helper Options"),
            tr(loc, "保存中…", "Saving…"),
            tr(loc, "打开终端安装", "Open Terminal"),
            tr(
                loc,
                "已启动外部终端安装 AUR 助手，完成后将自动刷新就绪状态。",
                "Launched terminal installer; helper readiness will refresh automatically on exit.",
            ),
            tr(
                loc,
                "启动终端安装失败",
                "Failed launching installer terminal",
            ),
            tr(
                loc,
                "未检测到可用终端模拟器。",
                "No supported terminal emulator detected.",
            ),
            tr(loc, "安装备用 AUR 助手 (yay)", "Install Secondary Helper (yay)"),
            tr(loc, "安装推荐 AUR 助手 (paru)", "Install Recommended Helper (paru)"),
            tr(
                loc,
                "留空使用官方源，或输入 HTTPS 镜像站完整地址",
                "Leave blank for official AUR, or enter https://...",
            ),
        ] {
            validate_single_language_copy(loc, static_copy)
                .unwrap_or_else(|e| panic!("static {static_copy:?} ({loc}) -> {e}"));
            assert!(!static_copy.chars().any(is_bidi_format_char));
            assert!(!static_copy.chars().any(char::is_control));
        }
    }
}

#[test]
fn target_helper_and_formatters_cover_all_variants_and_fallbacks() {
    assert_eq!(TargetHelper::Paru.as_str(), "paru");
    assert_eq!(TargetHelper::Yay.as_str(), "yay");

    let badge_cases: &[BadgeCase] = &[
        (Some("paru"), UiLocale::ZhCn, "已就绪 · paru", BadgeKind::Ok),
        (Some("paru"), UiLocale::EnUs, "Ready · paru", BadgeKind::Ok),
        (Some("yay"), UiLocale::ZhCn, "已就绪 · yay", BadgeKind::Ok),
        (Some("yay"), UiLocale::EnUs, "Ready · yay", BadgeKind::Ok),
        (None, UiLocale::ZhCn, "未安装", BadgeKind::Warn),
        (None, UiLocale::EnUs, "Not Installed", BadgeKind::Warn),
    ];
    for &(helper, loc, exp_txt, exp_kind) in badge_cases {
        assert_eq!(format_aur_status_badge(helper, loc), (exp_txt.to_string(), exp_kind));
    }

    let chip_cases: &[ChipStateCase] = &[
        (true, false, "已就绪", "Ready"),
        (false, false, "缺失", "Missing"),
        (true, true, "已启用", "Enabled"),
        (false, true, "未启用", "Disabled"),
    ];
    for &(ready, is_repo, zh, en) in chip_cases {
        assert_eq!(format_toolchain_chip_state(ready, is_repo, UiLocale::ZhCn), zh);
        assert_eq!(format_toolchain_chip_state(ready, is_repo, UiLocale::EnUs), en);
    }

    for loc in UiLocale::ALL {
        let mut titles = Vec::with_capacity(4);
        let mut subs = Vec::with_capacity(4);
        for idx in 0..4 {
            let (t, s) = format_aur_pref_copy(idx, loc);
            assert!(!titles.contains(&t), "duplicate pref title at idx {idx}");
            assert!(!subs.contains(&s), "duplicate pref subtitle at idx {idx}");
            titles.push(t);
            subs.push(s);
        }
        // Indices >= 3 deterministically map to the CleanAfter fallback copy.
        for oob in [4, 99, usize::MAX] {
            assert_eq!(format_aur_pref_copy(oob, loc), format_aur_pref_copy(3, loc));
        }
    }
}

#[test]
fn aur_url_input_validation_accepts_blank_or_https_and_rejects_malformed() {
    assert_eq!(validate_aur_url_input("", UiLocale::ZhCn), Ok(None));
    assert_eq!(validate_aur_url_input("   ", UiLocale::ZhCn), Ok(None));
    let all_ws: String = UNICODE_WHITESPACE_SAMPLES.into_iter().collect();
    assert_eq!(validate_aur_url_input(&all_ws, UiLocale::EnUs), Ok(None));

    // Normalizes trailing slashes and surrounding Unicode whitespace.
    assert_eq!(
        validate_aur_url_input("  \u{3000}https://aur.archlinux.org///\t\n", UiLocale::EnUs),
        Ok(Some("https://aur.archlinux.org".to_string()))
    );
    assert_eq!(
        validate_aur_url_input("https://mirror.example.org:8443/aur/", UiLocale::ZhCn),
        Ok(Some("https://mirror.example.org:8443/aur".to_string()))
    );
    assert_eq!(
        validate_aur_url_input("https://[2001:db8::1]:443/aur/", UiLocale::EnUs),
        Ok(Some("https://[2001:db8::1]:443/aur".to_string()))
    );
    // Both IPv4 and canonical IPv6 loopback stay allowed per `http_client` policy.
    assert_eq!(
        validate_aur_url_input("https://127.0.0.1/aur", UiLocale::EnUs),
        Ok(Some("https://127.0.0.1/aur".to_string()))
    );
    assert_eq!(
        validate_aur_url_input("https://[::1]/aur", UiLocale::EnUs),
        Ok(Some("https://[::1]/aur".to_string()))
    );
    // Unspecified IPv6 `::` stays blocked.
    assert!(validate_aur_url_input("https://[::]/aur", UiLocale::EnUs).is_err());

    // Exact 256-byte ceiling passes; 257 bytes fails.
    let prefix = "https://aur.example.org/";
    let url_256 = format!("{prefix}{}", "a".repeat(256 - prefix.len()));
    let url_257 = format!("{url_256}a");
    assert_eq!(url_256.len(), 256);
    assert_eq!(validate_aur_url_input(&url_256, UiLocale::EnUs), Ok(Some(url_256)));
    assert!(validate_aur_url_input(&url_257, UiLocale::EnUs).is_err());

    let rejected = [
        "http://aur.archlinux.org",
        "ftp://aur.archlinux.org",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "aur.archlinux.org",
        "https://",
        "https:///path",
        "-https://aur.archlinux.org",
        "https://user:pass@aur.archlinux.org",
        "https://aur.archlinux.org:0",
        "https://aur.archlinux.org:65536",
        "https://aur.archlinux.org:abc",
        "https://[2001:db8::1/aur",
        "https://[not-ipv6]/aur",
        "https://[::]/aur",
        "https://[fe80::1]/aur",
        "https://[fd00:ec2::254]/aur",
        "https://[::ffff:169.254.169.254]/aur",
        "https://0.0.0.0/aur",
        "https://100.100.100.200/aur",
        "https://169.254.169.254/latest",
        "https://metadata.google.internal/aur",
        "https://0177.0.0.1/aur",
        "https://127.1/aur",
        "https://0xa9fea9fe/aur",
        "https://.leading.example.org",
        "https://trailing.example.org.",
        "https://aur.archlinux.org?foo=bar",
        "https://aur.archlinux.org#frag",
        "https://aur.archlinux.org/a b",
        "https://aur.archlinux.org;id",
        "https://aur.archlinux.org|cat",
        "https://aur.archlinux.org&bg",
        "https://aur.archlinux.org$(id)",
        "https://aur.archlinux.org`id`",
        "https://aur.archlinux.org\"x",
        "https://aur.archlinux.org'x",
        "https://aur.archlinux.org\\x",
        "https://aur.archlinux.org<x>",
    ];
    for loc in UiLocale::ALL {
        for bad in rejected {
            let err = validate_aur_url_input(bad, loc)
                .expect_err(&format!("expected rejection for {bad:?}"));
            validate_single_language_copy(loc, &err)
                .unwrap_or_else(|e| panic!("error copy for {bad:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn aur_url_input_rejects_all_17_canonical_bidi_controls_and_internal_unicode_ws() {
    for ch in CANONICAL_BIDI_17 {
        assert!(
            is_bidi_format_char(ch),
            "canonical Bidi guard missing for U+{:04X}",
            ch as u32
        );
        for candidate in [
            ch.to_string(),
            format!("{ch}https://aur.archlinux.org"),
            format!("https://aur.archlinux.org/{ch}pkg"),
            format!("https://aur.archlinux.org{ch}"),
        ] {
            assert!(
                validate_aur_url_input(&candidate, UiLocale::EnUs).is_err(),
                "must reject Bidi U+{:04X} in {candidate:?}",
                ch as u32
            );
        }
    }

    for ch in CONTROL_CHAR_SAMPLES {
        let candidate = format!("https://aur.archlinux.org/{ch}x");
        assert!(
            validate_aur_url_input(&candidate, UiLocale::ZhCn).is_err(),
            "must reject control U+{:04X}",
            ch as u32
        );
    }

    for ch in UNICODE_WHITESPACE_SAMPLES {
        let candidate = format!("https://aur.archlinux.org/{ch}mirror");
        assert!(
            validate_aur_url_input(&candidate, UiLocale::EnUs).is_err(),
            "must reject internal whitespace U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn build_aur_helper_argv_preserves_safe_positional_script_invariants() {
    for choice in [AurHelperChoice::ParuBin, AurHelperChoice::YayBin] {
        let argv = build_aur_helper_argv(choice);
        assert!(argv.len() >= 6, "argv too short: {argv:?}");
        let tail = &argv[argv.len() - 6..];
        assert_eq!(tail[0], "bash");
        assert_eq!(tail[1], "-c");
        let script = &tail[2];
        assert_eq!(tail[3], "_");
        assert_eq!(tail[4], choice.aur_git_url());
        assert_eq!(tail[5], choice.package_name());
        assert!(tail[4].starts_with("https://aur.archlinux.org/"));

        assert!(script.contains("pacman -Syu --needed"));
        assert!(!script.contains("pacman -Sy "));
        assert!(!script.contains("pacman -Rns"));
        assert!(script.contains("mktemp -d"));
        assert!(script.contains("trap 'rm -rf -- \"$tmpdir\"' EXIT"));
        assert!(script.contains("git clone --depth 1 -- \"$url\""));
        assert!(!script.contains(choice.aur_git_url()));
        assert!(!script.contains(choice.package_name()));
    }
}

#[test]
fn save_helper_confs_reject_symlink_targets_in_temp_dir() {
    let dir = TempDirGuard::new("symlink");
    let real_paru = dir.path.join("real-paru.conf");
    let real_yay = dir.path.join("real-yay.json");
    let link_paru = dir.path.join("paru.conf");
    let link_yay = dir.path.join("config.json");
    let backups = dir.path.join("backups");

    fs::write(&real_paru, "[options]\n").expect("seed real paru conf");
    fs::write(&real_yay, "{}\n").expect("seed real yay json");
    symlink(&real_paru, &link_paru).expect("create paru symlink");
    symlink(&real_yay, &link_yay).expect("create yay symlink");

    let prefs = AurHelperPrefs {
        bottom_up: true,
        sudo_loop: false,
        devel: false,
        clean_after: true,
        aur_url: Some("https://aur.archlinux.org".to_string()),
    };
    assert!(save_paru_conf_in(&link_paru, &backups, &prefs).is_err());
    assert!(save_yay_config_json_in(&link_yay, &backups, &prefs).is_err());
    assert_eq!(fs::read_to_string(&real_paru).expect("read paru"), "[options]\n");
    assert_eq!(fs::read_to_string(&real_yay).expect("read yay"), "{}\n");
}

#[test]
fn aur_url_input_handles_root_slash_mixed_case_scheme_and_utf8_boundaries() {
    assert_eq!(
        validate_aur_url_input("https://aur.archlinux.org/", UiLocale::EnUs),
        Ok(Some("https://aur.archlinux.org".to_string()))
    );
    assert_eq!(
        validate_aur_url_input("https://aur.archlinux.org////", UiLocale::ZhCn),
        Ok(Some("https://aur.archlinux.org".to_string()))
    );
    // Mixed/uppercase `https://` scheme prefixes are accepted per RFC 3986 case-insensitive scheme.
    for upper in [
        "HTTPS://aur.archlinux.org",
        "Https://aur.archlinux.org",
        "hTTps://aur.archlinux.org",
    ] {
        assert!(
            validate_aur_url_input(upper, UiLocale::EnUs).is_ok(),
            "mixed/upper https scheme should be accepted: {upper:?}"
        );
    }
    // Multibyte UTF-8 in path pushes byte length past 256 while char count is still < 256.
    let prefix = "https://aur.example.org/";
    let utf8_256 = format!("{prefix}{}", "中".repeat((256 - prefix.len()) / 3));
    assert!(utf8_256.len() <= 256);
    let utf8_over = format!("{utf8_256}中");
    assert!(utf8_over.len() > 256);
    assert!(validate_aur_url_input(&utf8_over, UiLocale::ZhCn).is_err());
}

#[test]
fn save_helper_confs_roundtrip_and_reject_directory_targets_in_temp_dir() {
    let dir = TempDirGuard::new("roundtrip");
    let paru_conf = dir.path.join("paru").join("paru.conf");
    let yay_json = dir.path.join("yay").join("config.json");
    let backups = dir.path.join("backups");

    let prefs_with_url = AurHelperPrefs {
        bottom_up: true,
        sudo_loop: true,
        devel: false,
        clean_after: true,
        aur_url: Some("https://aur.archlinux.org".to_string()),
    };
    save_paru_conf_in(&paru_conf, &backups, &prefs_with_url).expect("save paru conf");
    save_yay_config_json_in(&yay_json, &backups, &prefs_with_url).expect("save yay json");

    let paru_text = fs::read_to_string(&paru_conf).expect("read saved paru conf");
    let yay_text = fs::read_to_string(&yay_json).expect("read saved yay json");
    assert!(paru_text.contains("https://aur.archlinux.org"));
    assert!(yay_text.contains("https://aur.archlinux.org"));

    // Second save with `aur_url: None` overwrites cleanly.
    let prefs_no_url = AurHelperPrefs {
        aur_url: None,
        ..prefs_with_url
    };
    save_paru_conf_in(&paru_conf, &backups, &prefs_no_url).expect("resave paru conf");
    save_yay_config_json_in(&yay_json, &backups, &prefs_no_url).expect("resave yay json");

    // Passing a directory as target config file must fail cleanly.
    let target_dir = dir.path.join("not-a-file");
    fs::create_dir_all(&target_dir).expect("create target dir");
    assert!(save_paru_conf_in(&target_dir, &backups, &prefs_no_url).is_err());
    assert!(save_yay_config_json_in(&target_dir, &backups, &prefs_no_url).is_err());
}

#[test]
fn format_aur_status_badge_preserves_custom_and_empty_helper_names() {
    assert_eq!(
        format_aur_status_badge(Some(""), UiLocale::EnUs),
        ("Ready · ".to_string(), BadgeKind::Ok)
    );
    assert_eq!(
        format_aur_status_badge(Some("pikaur"), UiLocale::ZhCn),
        ("已就绪 · pikaur".to_string(), BadgeKind::Ok)
    );
}
