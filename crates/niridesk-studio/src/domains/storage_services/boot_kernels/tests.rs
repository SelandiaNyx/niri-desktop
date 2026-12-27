//! Unit tests for `boot_kernels/` single-language copy, bootloader/snapper label helpers,
//! default kernel resolution, and snapshot description / error sanitization.
//!
//! - **Owns**: Deterministic, display-free pure-Rust edge-case tests with zero hardcoded host
//!   paths, zero `env::set_var`, and no live GTK display requirement.
//! - **Does NOT own**: Live GTK card rendering or Polkit-backed bootloader/Snapper mutations.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootKernelStatus, BootloaderKind, InstalledKernelEntry};

use super::{
    MAX_DEFAULT_KERNEL_CHARS, MAX_SNAPSHOT_DESC_BYTES, MAX_SNAPSHOT_DESC_CHARS, bootloader_label,
    default_snapshot_description, localize_snapper_type, resolve_default_kernel_display,
    sanitize_error_text, sanitize_snapper_display_field, sanitize_snapshot_description,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type BootloaderLabelCase = (BootloaderKind, &'static str, &'static str);
type SnapperTypeCase = (&'static str, &'static str, &'static str);
type CopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Matches `sanitize_error_text` cap in `boot_kernels/mod.rs`.
const MAX_BOOT_ERROR_CHARS: usize = 160;

fn make_kernel_entry(
    id: &str,
    display_name: &str,
    is_running: bool,
    is_default: bool,
) -> InstalledKernelEntry {
    InstalledKernelEntry {
        id: id.to_string(),
        display_name: display_name.to_string(),
        vmlinuz_path: PathBuf::from(format!("boot/vmlinuz-{id}")),
        is_running,
        is_default,
    }
}

fn make_boot_status(
    bootloader: BootloaderKind,
    installed_kernels: Vec<InstalledKernelEntry>,
    grub_default_entry: Option<&str>,
) -> BootKernelStatus {
    BootKernelStatus {
        bootloader,
        running_kernel: "6.12.0-generic".to_string(),
        cmdline: String::new(),
        installed_kernels,
        grub_default_entry: grub_default_entry.map(str::to_string),
        snapper_available: false,
        snapper_configs: Vec::new(),
    }
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control/bidi character in {text:?}"
    );
}

fn assert_clean_single_line_copy(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "localized copy must not be empty ({loc:?})");
    assert_eq!(
        text,
        text.trim(),
        "localized copy has outer whitespace ({loc:?}): {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "copy purity violation ({loc:?}): {text:?}"
    );
}

#[test]
fn boot_kernels_constants_satisfy_compile_time_invariants() {
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(MAX_BOOT_ERROR_CHARS >= 80) };
    const { assert!(MAX_BOOT_ERROR_CHARS <= 512) };
    const { assert!(MAX_DEFAULT_KERNEL_CHARS == 160) };
    const { assert!(MAX_SNAPSHOT_DESC_CHARS == 200) };
    const { assert!(MAX_SNAPSHOT_DESC_BYTES == 800) };
    const { assert!(MAX_SNAPSHOT_DESC_CHARS * 4 <= MAX_SNAPSHOT_DESC_BYTES) };
}

#[test]
fn boot_kernels_copy_and_helpers_pass_single_language_audit() {
    const STATIC_COPY: &[CopyPair] = &[
        ("Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
        (
            "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
            "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
        ),
        ("检测中…", "Probing..."),
        ("刷新快照", "Refresh"),
        ("Snapper 子卷配置", "Snapper configuration"),
        (
            "选择要创建快照的 Snapper 子卷配置",
            "Select the Snapper subvolume configuration",
        ),
        ("立即创建系统快照", "Create Snapshot Now"),
        (
            "输入本次快照说明（留空则使用默认说明）",
            "Snapshot description (optional)",
        ),
        ("快照描述信息", "Snapshot description"),
        (
            "正在检测 Snapper 配置可用性…",
            "Checking Snapper configuration availability...",
        ),
        (
            "正在后台读取 Btrfs 快照时间线…",
            "Probing Btrfs snapshot timeline in the background...",
        ),
        (
            "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
            "Snapper is not configured on this system; snapshot creation is disabled.",
        ),
        (
            "通过 Polkit 鉴权立即创建一份新的 Snapper 系统快照",
            "Create a new Snapper snapshot via Polkit authentication",
        ),
        (
            "创建快照将弹出 Polkit 管理员鉴权窗口，完成后自动刷新下方快照列表。",
            "Creating a snapshot requests Polkit authentication and refreshes the timeline below.",
        ),
        (
            "正在请求 Polkit 鉴权并创建系统快照…",
            "Requesting Polkit authentication to create snapshot...",
        ),
        (
            "已取消管理员鉴权，未创建系统快照。",
            "Polkit authorization cancelled; no snapshot created.",
        ),
        ("未启用", "None"),
        (
            "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
            "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
        ),
        ("内核与开机引导项", "Bootloader & Installed Kernels"),
        (
            "自动探测系统引导器（GRUB 或 systemd-boot）与全部已安装内核，支持安全切换默认开机启动内核。",
            "Detect active bootloader (GRUB or systemd-boot) and installed Arch kernels, and safely set the default boot kernel.",
        ),
        ("刷新内核", "Refresh"),
        ("引导加载器", "Bootloader"),
        ("当前运行内核", "Running Kernel"),
        ("默认启动内核", "Default Boot Kernel"),
        (
            "正在后台读取系统引导器与已安装内核列表…",
            "Probing bootloader and installed kernel entries in the background...",
        ),
        ("未知", "Unknown"),
        ("未指定", "Unspecified"),
        (
            "未扫描到已安装内核条目（若 /boot 权限受限，请检查内核包状态后刷新）。",
            "No installed kernel entries detected (click Refresh to retry).",
        ),
        ("当前运行", "Running"),
        ("默认引导", "Default"),
        ("设为默认启动内核", "Set as Default"),
        ("只读预览模式", "Read-only preview"),
        ("更改默认启动内核？", "Change Default Boot Kernel?"),
        ("鉴权并应用", "Authorize & Apply"),
        (
            "未检测到受支持的 GRUB 或 systemd-boot 引导器，已禁用自动修改。",
            "Unsupported or undetected bootloader; default kernel switching is disabled.",
        ),
        (
            "该内核已是当前默认开机引导项。",
            "This kernel is already the active default boot entry.",
        ),
        (
            "将该内核设为下次开机默认启动内核（需 Polkit 管理员鉴权）",
            "Set this kernel as the default boot entry via Polkit authentication",
        ),
        (
            "正在请求 Polkit 鉴权并更新默认引导配置…",
            "Requesting Polkit authentication to update default boot entry...",
        ),
        (
            "已取消管理员鉴权，默认启动内核保持不变。",
            "Polkit authorization cancelled; default kernel unchanged.",
        ),
        ("探测失败", "Probe Failed"),
        (
            "切换默认启动内核将更新引导器配置并请求 Polkit 管理员鉴权，下次重启生效。",
            "Changing the default boot kernel updates bootloader config via Polkit and takes effect on next reboot.",
        ),
    ];

    for loc in UiLocale::ALL {
        for kind in [
            BootloaderKind::Grub,
            BootloaderKind::SystemdBoot,
            BootloaderKind::Unknown,
        ] {
            assert_clean_single_line_copy(loc, bootloader_label(kind, loc));
        }
        for st in ["pre", "post", "single", "other", ""] {
            assert_clean_single_line_copy(loc, localize_snapper_type(st, loc));
        }
        assert_clean_single_line_copy(loc, default_snapshot_description(loc));
        for &(zh, en) in STATIC_COPY {
            assert_clean_single_line_copy(loc, tr(loc, zh, en));
        }
    }
}

#[test]
fn bootloader_label_returns_exact_labels_per_kind_and_locale() {
    let cases: [BootloaderLabelCase; 3] = [
        (BootloaderKind::Grub, "GRUB", "GRUB"),
        (BootloaderKind::SystemdBoot, "systemd-boot", "systemd-boot"),
        (
            BootloaderKind::Unknown,
            "未检测到或暂不支持",
            "Unsupported / Not Detected",
        ),
    ];
    for (kind, zh_expected, en_expected) in cases {
        assert_eq!(bootloader_label(kind, UiLocale::ZhCn), zh_expected);
        assert_eq!(bootloader_label(kind, UiLocale::EnUs), en_expected);
    }
    assert_ne!(
        bootloader_label(BootloaderKind::Unknown, UiLocale::ZhCn),
        bootloader_label(BootloaderKind::Unknown, UiLocale::EnUs)
    );
}

#[test]
fn localize_snapper_type_handles_whitespace_case_bidi_and_unknown() {
    let cases: [SnapperTypeCase; 9] = [
        ("pre", "变更前", "Pre"),
        ("  pre\t\n", "变更前", "Pre"),
        ("post", "变更后", "Post"),
        ("\u{00A0}post\u{3000}", "变更后", "Post"),
        ("single", "独立快照", "Single"),
        ("PRE", "快照", "Snapshot"),
        ("Single", "快照", "Snapshot"),
        ("pre\u{200B}", "快照", "Snapshot"),
        ("", "快照", "Snapshot"),
    ];
    for (raw, zh_expected, en_expected) in cases {
        let zh = localize_snapper_type(raw, UiLocale::ZhCn);
        let en = localize_snapper_type(raw, UiLocale::EnUs);
        assert_eq!(zh, zh_expected, "raw={raw:?} ZhCn");
        assert_eq!(en, en_expected, "raw={raw:?} EnUs");
        assert_clean_single_line_copy(UiLocale::ZhCn, zh);
        assert_clean_single_line_copy(UiLocale::EnUs, en);
    }
}

#[test]
fn sanitize_snapshot_description_strips_controls_all_17_bidi_and_whitespace() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();

    for loc in UiLocale::ALL {
        let fallback = default_snapshot_description(loc);
        for empty_or_noise in [
            "",
            "   ",
            "\t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{2003}\u{202F}\u{3000}",
            "\0\x07\x1b\x7f\u{0080}\u{009F}",
            all_17.as_str(),
        ] {
            let out = sanitize_snapshot_description(empty_or_noise, loc);
            assert_eq!(out, fallback, "input={empty_or_noise:?}, loc={loc:?}");
            assert_no_control_or_bidi(&out);
        }
        assert_eq!(
            sanitize_snapshot_description(&format!("  \u{202E}{all_17}\x07\u{009F}  "), loc),
            fallback
        );
    }

    // Whitespace (including CR/LF/TAB/VT/FF/NEL and Unicode spaces) collapses to `' '` before
    // control stripping, preventing adjacent words from fusing.
    assert_eq!(
        sanitize_snapshot_description("  pre\nupgrade\tcheck\0 ", UiLocale::EnUs),
        "pre upgrade check"
    );
    assert_eq!(
        sanitize_snapshot_description("a\rb\u{000B}c\u{000C}d\u{0085}e\u{00A0}f", UiLocale::EnUs),
        "a b c d e f"
    );
    assert_eq!(
        sanitize_snapshot_description("\u{3000}更新前 备份\u{00A0}", UiLocale::ZhCn),
        "更新前 备份"
    );
    assert_eq!(
        sanitize_snapshot_description("  v1.2 🎉 快照  ", UiLocale::ZhCn),
        "v1.2 🎉 快照"
    );

    // Exact 200-char / 800-byte backend Polkit caps are respected without truncation.
    let exact_ascii = "a".repeat(MAX_SNAPSHOT_DESC_CHARS);
    assert_eq!(
        sanitize_snapshot_description(&exact_ascii, UiLocale::EnUs),
        exact_ascii
    );
    let exact_emoji = "🎉".repeat(MAX_SNAPSHOT_DESC_CHARS);
    let sanitized_emoji = sanitize_snapshot_description(&exact_emoji, UiLocale::ZhCn);
    assert_eq!(sanitized_emoji.chars().count(), MAX_SNAPSHOT_DESC_CHARS);
    assert_eq!(sanitized_emoji.len(), MAX_SNAPSHOT_DESC_BYTES);
    assert_no_control_or_bidi(&sanitized_emoji);

    // Overlong ASCII and 4-byte emoji inputs truncate to <= 200 chars and <= 800 UTF-8 bytes.
    let overlong = "a".repeat(MAX_SNAPSHOT_DESC_CHARS + 50);
    let sanitized_overlong = sanitize_snapshot_description(&overlong, UiLocale::EnUs);
    assert_eq!(sanitized_overlong.chars().count(), MAX_SNAPSHOT_DESC_CHARS);
    assert!(sanitized_overlong.len() <= MAX_SNAPSHOT_DESC_BYTES);
    assert!(sanitized_overlong.ends_with('…'));
    assert_no_control_or_bidi(&sanitized_overlong);

    let overlong_emoji = "🎉".repeat(MAX_SNAPSHOT_DESC_CHARS + 25);
    let sanitized_overlong_emoji = sanitize_snapshot_description(&overlong_emoji, UiLocale::ZhCn);
    assert_eq!(
        sanitized_overlong_emoji.chars().count(),
        MAX_SNAPSHOT_DESC_CHARS
    );
    assert!(sanitized_overlong_emoji.len() <= MAX_SNAPSHOT_DESC_BYTES);
    assert!(sanitized_overlong_emoji.ends_with('…'));
    assert_no_control_or_bidi(&sanitized_overlong_emoji);
}

#[test]
fn sanitize_snapper_display_field_handles_hostile_noise_and_caps() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();

    assert_eq!(sanitize_snapper_display_field("", 64), "-");
    assert_eq!(
        sanitize_snapper_display_field(&format!(" \r\n\t{all_17}\0\x07\x1b "), 64),
        "-"
    );
    assert_eq!(
        sanitize_snapper_display_field(&format!("  \u{202E}42\n\t{all_17}\x07  "), 64),
        "42"
    );
    assert_eq!(
        sanitize_snapper_display_field("root\r\nextra\u{0085}note", 64),
        "root extra note"
    );
    let over = "x".repeat(80);
    let trunc = sanitize_snapper_display_field(&over, 64);
    assert_eq!(trunc.chars().count(), 64);
    assert!(trunc.ends_with('…'));
    assert_no_control_or_bidi(&trunc);
}

#[test]
fn sanitize_snapshot_description_strips_each_canonical_bidi_char_individually() {
    for ch in ALL_17_BIDI_CHARS {
        let solo = ch.to_string();
        assert_eq!(
            sanitize_snapshot_description(&solo, UiLocale::ZhCn),
            default_snapshot_description(UiLocale::ZhCn),
            "solo bidi leaked: {ch:?}"
        );
        let embedded = format!("before{ch}after");
        let cleaned = sanitize_snapshot_description(&embedded, UiLocale::EnUs);
        assert_eq!(cleaned, "beforeafter", "embedded bidi leaked: {ch:?}");
        assert_no_control_or_bidi(&cleaned);
    }
}

#[test]
fn sanitize_error_text_collapses_whitespace_strips_bidi_and_truncates_at_160_chars() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();

    assert_eq!(sanitize_error_text(""), "");
    assert_eq!(
        sanitize_error_text(&format!("  \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}{all_17}\0\x07\x1b\x7f  ")),
        ""
    );
    assert_eq!(
        sanitize_error_text(&format!("  \u{202E}boom\r\n{all_17}\x07fail  ")),
        "boom fail"
    );
    assert_eq!(
        sanitize_error_text("line1\n\tline2\u{0085}line3\u{00A0}\u{3000}line4\x1b[0m"),
        "line1 line2 line3 line4[0m"
    );

    // Exact 160-scalar boundary stays untruncated.
    let exact_ascii = "e".repeat(MAX_BOOT_ERROR_CHARS);
    assert_eq!(sanitize_error_text(&exact_ascii), exact_ascii);

    // 161-scalar ASCII and CJK inputs truncate scalar-safely with trailing ellipsis.
    let over_ascii = "e".repeat(MAX_BOOT_ERROR_CHARS + 15);
    let truncated_ascii = sanitize_error_text(&over_ascii);
    assert_eq!(truncated_ascii.chars().count(), MAX_BOOT_ERROR_CHARS);
    assert!(truncated_ascii.ends_with('…'));
    assert_no_control_or_bidi(&truncated_ascii);

    let over_cjk = "错".repeat(MAX_BOOT_ERROR_CHARS + 20);
    let truncated_cjk = sanitize_error_text(&over_cjk);
    assert_eq!(truncated_cjk.chars().count(), MAX_BOOT_ERROR_CHARS);
    assert!(truncated_cjk.ends_with('…'));
    assert_no_control_or_bidi(&truncated_cjk);

    // Trailing space immediately before the truncation point is trimmed before `'…'`.
    let spaced = format!("{} tail words", "x".repeat(MAX_BOOT_ERROR_CHARS - 1));
    let truncated_spaced = sanitize_error_text(&spaced);
    assert!(truncated_spaced.ends_with('…'));
    assert!(!truncated_spaced.ends_with(" …"));
    assert!(truncated_spaced.chars().count() <= MAX_BOOT_ERROR_CHARS);
}

#[test]
fn resolve_default_kernel_display_follows_priority_and_fallback_rules() {
    let entries = vec![
        make_kernel_entry("linux", "Linux Generic", true, false),
        make_kernel_entry("linux-lts", "Linux LTS", false, true),
        make_kernel_entry("linux-alt", "Linux Alt", false, true),
    ];
    let with_default = make_boot_status(BootloaderKind::SystemdBoot, entries, Some("grub-fallback"));
    // First `is_default` entry wins over both running kernel and `grub_default_entry`.
    assert_eq!(
        resolve_default_kernel_display(&with_default, UiLocale::EnUs),
        "Linux LTS"
    );

    // No `is_default` entry falls back to trimmed `grub_default_entry`.
    let no_default = make_boot_status(
        BootloaderKind::Grub,
        vec![make_kernel_entry("linux", "Linux Generic", true, false)],
        Some("  0>2  "),
    );
    assert_eq!(
        resolve_default_kernel_display(&no_default, UiLocale::ZhCn),
        "0>2"
    );

    // Empty/whitespace `grub_default_entry` or `None` falls back to localized `"Unspecified"`.
    for raw_grub in [None, Some(""), Some("   \t\n  ")] {
        let status = make_boot_status(BootloaderKind::Unknown, Vec::new(), raw_grub);
        for loc in UiLocale::ALL {
            let resolved = resolve_default_kernel_display(&status, loc);
            let expected = tr(loc, "未指定", "Unspecified");
            assert_eq!(resolved, expected);
            assert_clean_single_line_copy(loc, &resolved);
        }
    }

    // Empty/invisible-only `display_name` on the first `is_default` entry falls back to
    // sanitized `grub_default_entry`, or localized `"Unspecified"` when that is also blank/noise.
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();
    for blank in ["", "   \t\n  ", "\u{202E}\u{200B}\x07\u{FEFF}", all_17.as_str()] {
        let blank_default_name = make_boot_status(
            BootloaderKind::Grub,
            vec![make_kernel_entry("linux-blank", blank, false, true)],
            Some(&format!("  \u{202E}saved\r\nentry{all_17}\x07\t0  ")),
        );
        let fallback_resolved =
            resolve_default_kernel_display(&blank_default_name, UiLocale::EnUs);
        assert_eq!(fallback_resolved, "saved entry 0");
        assert_no_control_or_bidi(&fallback_resolved);

        let all_blank = make_boot_status(
            BootloaderKind::Grub,
            vec![make_kernel_entry("linux-blank", blank, false, true)],
            Some(&format!(" {all_17}\x07 ")),
        );
        for loc in UiLocale::ALL {
            let resolved = resolve_default_kernel_display(&all_blank, loc);
            assert_eq!(resolved, tr(loc, "未指定", "Unspecified"));
            assert_clean_single_line_copy(loc, &resolved);
        }
    }

    // Outer AND interior whitespace/newlines/controls/17-char Bidi collapse cleanly.
    let noisy_default = make_boot_status(
        BootloaderKind::SystemdBoot,
        vec![make_kernel_entry(
            "linux",
            &format!(" \u{202E}Linux\r\nLTS\t6.12\u{0085}\u{00A0}\u{3000}x{all_17}\x07y\n "),
            false,
            true,
        )],
        Some("fallback"),
    );
    let collapsed = resolve_default_kernel_display(&noisy_default, UiLocale::EnUs);
    assert_eq!(collapsed, "Linux LTS 6.12 xy");
    assert_no_control_or_bidi(&collapsed);

    // Each canonical Bidi/invisible char embedded inside `display_name` is stripped.
    for ch in ALL_17_BIDI_CHARS {
        let status = make_boot_status(
            BootloaderKind::SystemdBoot,
            vec![make_kernel_entry(
                "linux-bidi",
                &format!("Arch{ch}Linux"),
                false,
                true,
            )],
            Some("fallback"),
        );
        let resolved = resolve_default_kernel_display(&status, UiLocale::EnUs);
        assert_eq!(resolved, "ArchLinux", "embedded bidi leaked: {ch:?}");
        assert_no_control_or_bidi(&resolved);
    }

    // Overlong `display_name` truncates scalar-safely to `MAX_DEFAULT_KERNEL_CHARS` with `'…'`.
    let overlong = make_boot_status(
        BootloaderKind::Grub,
        vec![make_kernel_entry(
            "linux-long",
            &"k".repeat(MAX_DEFAULT_KERNEL_CHARS + 25),
            false,
            true,
        )],
        Some("fallback"),
    );
    let truncated = resolve_default_kernel_display(&overlong, UiLocale::EnUs);
    assert_eq!(truncated.chars().count(), MAX_DEFAULT_KERNEL_CHARS);
    assert!(truncated.ends_with('…'));
    assert_no_control_or_bidi(&truncated);
}
