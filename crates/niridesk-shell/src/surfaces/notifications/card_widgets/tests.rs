//! Pure-Rust unit tests for `notifications::card_widgets` text sanitization, icon path/name
//! security guards, symlink/size-bounded icon reads, and single-language UI copy purity.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;

use super::sanitize_and_icon::{MAX_NOTIF_ICON_BYTES, sanitize_notification_text};
use crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-control non-ASCII Unicode whitespace scalar values (`is_whitespace() && !is_control()`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_del_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-card-widgets-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn sanitize_notification_text_strips_bidi_controls_and_caps_action_labels() {
    let dirty = "  Alert\u{202E}\u{0000}\n\tPopup\u{2066}   OK\u{061C}  ";
    assert_eq!(sanitize_notification_text(dirty, 32), "Alert Popup OK");

    let long_label: String = "X".repeat(120);
    let capped = sanitize_notification_text(&long_label, 32);
    assert_eq!(capped.chars().count(), 32);
    assert!(!capped.contains('…'));
}

#[test]
fn notification_icon_path_validation_rejects_traversal_devices_and_oversized_names() {
    assert!(is_safe_absolute_icon_file("/dev/zero").is_none());
    assert!(is_safe_absolute_icon_file("/tmp/../etc/passwd.png").is_none());
    assert!(is_safe_absolute_icon_file("/tmp/script.sh").is_none());
    assert!(is_safe_absolute_icon_file("relative/icon.png").is_none());

    assert!(!is_safe_icon_lookup_name("../bad"));
    assert!(!is_safe_icon_lookup_name("foo/bar"));
    assert!(!is_safe_icon_lookup_name("icon\nname"));
    let huge = "a".repeat(256);
    assert!(!is_safe_icon_lookup_name(&huge));
    assert!(is_safe_icon_lookup_name("dialog-information-symbolic"));
}

#[test]
fn sanitize_notification_text_strips_all_17_canonical_bidi_and_invisible_format_chars() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_notification_text(&wrapped, 16), "ab", "bidi {ch:?}");
        let solo = ch.to_string();
        assert_eq!(sanitize_notification_text(&solo, 16), "", "solo {ch:?}");
    }

    // Neighboring non-Bidi code points must remain untouched.
    for safe in ['\u{061B}', '\u{200A}', '\u{2061}', 'é', '中', '🦀'] {
        let wrapped = format!("x{safe}y");
        let expected = if safe.is_whitespace() {
            "x y".to_string()
        } else {
            wrapped.clone()
        };
        assert_eq!(sanitize_notification_text(&wrapped, 16), expected, "safe {safe:?}");
    }
}

#[test]
fn sanitize_notification_text_collapses_crlf_tab_and_unicode_ws_and_strips_other_controls() {
    // `\r`, `\n`, `\t`, and non-control Unicode whitespace collapse to `' '` before `is_control()`,
    // while remaining C0/DEL/C1 controls (including `\x0B`, `\x0C`, `\u{0085}`, and `\0`) are stripped.
    let mut count = 0_usize;
    for ch in all_c0_del_c1_controls() {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(ch, '\r' | '\n' | '\t') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_notification_text(&wrapped, 16),
            expected,
            "ctrl {ch:?}"
        );
    }
    assert_eq!(count, 65);

    // Exhaustively verify all 18 non-control non-ASCII Unicode whitespace chars collapse to `' '`
    // internally and trim at edges.
    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    for ws in ALL_18_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws={ws:?}");
        assert_eq!(sanitize_notification_text(&ws.to_string(), 16), "", "solo {ws:?}");
        assert_eq!(
            sanitize_notification_text(&format!("{ws}alpha{ws}"), 16),
            "alpha",
            "outer {ws:?}"
        );
        assert_eq!(
            sanitize_notification_text(&format!("a{ws}b"), 16),
            "a b",
            "inner {ws:?}"
        );
        assert_eq!(
            sanitize_notification_text(&format!("a{ws}\r\n\t\u{202E}\x00{ws}b"), 16),
            "a b",
            "mixed {ws:?}"
        );
    }

    assert_eq!(sanitize_notification_text("a\x0Bb\x0Cc\u{0085}d\0e", 32), "abcde");
    assert_eq!(
        sanitize_notification_text("\t\n\ra\r\n\tb\tc\r\u{00A0}d\n", 32),
        "a b c d"
    );
    assert_eq!(sanitize_notification_text("a\u{202E}\n\t\x00b", 32), "a b");

    // Non-control Unicode whitespace still collapses to a single ASCII space and trims edges.
    assert_eq!(
        sanitize_notification_text("  \u{00A0}alpha\u{2003}\u{3000}\u{2028}beta\u{2029}  ", 32),
        "alpha beta"
    );
    assert_eq!(
        sanitize_notification_text(" \u{00A0}\u{2003}\u{3000}\t\r\n\x07\u{202E} ", 32),
        ""
    );
}

#[test]
fn sanitize_notification_text_respects_unicode_scalar_caps_without_ellipsis() {
    assert_eq!(sanitize_notification_text("", 0), "");
    assert_eq!(sanitize_notification_text("abc", 0), "");
    assert_eq!(sanitize_notification_text("\x07\u{202E}", 0), "");

    // Truncates at exact scalar count with no trailing ellipsis.
    assert_eq!(sanitize_notification_text("你好世界测试", 4), "你好世界");
    assert_eq!(sanitize_notification_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_notification_text("🦀é你a", 3), "🦀é你");
    assert_eq!(sanitize_notification_text("🦀", 1), "🦀");
    assert_eq!(sanitize_notification_text("🦀a", 1), "🦀");

    // Pending collapsed space that lands on the cap boundary is suppressed cleanly.
    assert_eq!(sanitize_notification_text("a   b", 2), "a");
    assert_eq!(sanitize_notification_text("a\r\nb", 2), "a");
    assert_eq!(sanitize_notification_text("a\r\nb", 3), "a b");
    assert_eq!(sanitize_notification_text("🦀é 你好", 4), "🦀é 你");
    assert_eq!(sanitize_notification_text("🦀é 你好", 3), "🦀é");
    assert_eq!(sanitize_notification_text("a\u{200B} ", 2), "a");
    assert_eq!(sanitize_notification_text("a b", 3), "a b");
    assert_eq!(sanitize_notification_text("a b", usize::MAX), "a b");
    assert_eq!(sanitize_notification_text("a b", 1), "a");
    assert_eq!(sanitize_notification_text("  a  ", 1), "a");
    assert_eq!(sanitize_notification_text("\u{202E}ab", 1), "a");
    assert_eq!(sanitize_notification_text("\u{0085}ab", 1), "a");
    assert_eq!(sanitize_notification_text("e\u{0301}x", 2), "e\u{0301}");
    assert_eq!(sanitize_notification_text("", 16), "");
    assert_eq!(sanitize_notification_text(&"\u{202E}\x07".repeat(20), 4), "");

    // Card field caps used in `group_header.rs` and `notif_card.rs`: 32, 48, 120, 160.
    for cap in [32_usize, 48, 120, 160] {
        let input = "界".repeat(cap + 25);
        let out = sanitize_notification_text(&input, cap);
        assert_eq!(out.chars().count(), cap);
        assert!(!out.contains('…'));
    }
}

#[test]
fn icon_lookup_name_enforces_255_byte_limit_separators_controls_and_bidi() {
    for bad in [
        "",
        ".",
        "..",
        "..hidden",
        "a..b",
        "foo..png",
        "/",
        "\\",
        "a/b",
        "a\\b",
        "/dialog-information",
    ] {
        assert!(!is_safe_icon_lookup_name(bad), "expected reject for {bad:?}");
    }

    for ch in ALL_17_BIDI {
        let bad = format!("icon{ch}name");
        assert!(!is_safe_icon_lookup_name(&bad), "bidi {ch:?}");
    }

    for ch in all_c0_del_c1_controls() {
        let bad = format!("icon{ch}name");
        assert!(!is_safe_icon_lookup_name(&bad), "ctrl {ch:?}");
    }

    // NOTE: `is_safe_icon_lookup_name` only rejects NUL, `is_control()`, and `is_bidi_format_char()`,
    // so non-control non-ASCII Unicode whitespace chars currently pass when <= 255 UTF-8 bytes.
    for ws in ALL_18_UNICODE_WS {
        let with_ws = format!("icon{ws}name");
        assert!(is_safe_icon_lookup_name(&with_ws), "ws={ws:?}");
    }

    // Length cap is enforced in UTF-8 bytes (255 allowed, 256+ rejected).
    let ascii_255 = "a".repeat(255);
    let ascii_256 = "a".repeat(256);
    assert!(is_safe_icon_lookup_name(&ascii_255));
    assert!(!is_safe_icon_lookup_name(&ascii_256));

    let two_byte_ok = "é".repeat(127);
    let two_byte_over = "é".repeat(128);
    assert_eq!(two_byte_ok.len(), 254);
    assert_eq!(two_byte_over.len(), 256);
    assert!(is_safe_icon_lookup_name(&two_byte_ok));
    assert!(!is_safe_icon_lookup_name(&two_byte_over));

    let cjk_255_bytes = "中".repeat(85);
    let cjk_258_bytes = "中".repeat(86);
    assert_eq!(cjk_255_bytes.len(), 255);
    assert_eq!(cjk_258_bytes.len(), 258);
    assert!(is_safe_icon_lookup_name(&cjk_255_bytes));
    assert!(!is_safe_icon_lookup_name(&cjk_258_bytes));

    let emoji_ok = "🦀".repeat(63);
    let emoji_over = "🦀".repeat(64);
    assert_eq!(emoji_ok.len(), 252);
    assert_eq!(emoji_over.len(), 256);
    assert!(is_safe_icon_lookup_name(&emoji_ok));
    assert!(!is_safe_icon_lookup_name(&emoji_over));

    for ok in [
        "dialog-information-symbolic",
        "preferences-system-notifications-symbolic",
        "org.fcitx.Fcitx5",
        "a.b",
        ".hidden",
    ] {
        assert!(is_safe_icon_lookup_name(ok), "expected accept for {ok:?}");
    }
}

#[test]
fn icon_absolute_file_accepts_allowed_extensions_and_rejects_traversal_and_non_files() {
    let dir = TempDir::new("ext-and-traversal");
    let sub = dir.path.join("sub");
    fs::create_dir_all(&sub).expect("create sub dir");

    for ext in ["svg", "SvG", "png", "PNG", "xpm", "ico", "webp", "jpg", "jpeg"] {
        let file = dir.path.join(format!("sample.{ext}"));
        fs::write(&file, b"icon-bytes").expect("write icon file");
        let s = file.to_str().expect("utf8 path");
        assert_eq!(
            is_safe_absolute_icon_file(s),
            Some(file.as_path()),
            "expected accept for .{ext}"
        );
    }

    for ext in ["sh", "gif", "bmp", "txt", "desktop", "png.sh"] {
        let file = dir.path.join(format!("bad.{ext}"));
        fs::write(&file, b"nope").expect("write disallowed file");
        assert!(
            is_safe_absolute_icon_file(file.to_str().expect("utf8 path")).is_none(),
            "expected reject for .{ext}"
        );
    }
    let no_ext = dir.path.join("icon_no_ext");
    fs::write(&no_ext, b"nope").expect("write no-ext file");
    assert!(is_safe_absolute_icon_file(no_ext.to_str().expect("utf8 path")).is_none());

    // Directory masquerading as image, nonexistent file, and device nodes must be rejected.
    let fake_dir = dir.path.join("folder.png");
    fs::create_dir_all(&fake_dir).expect("create fake dir");
    assert!(is_safe_absolute_icon_file(fake_dir.to_str().expect("utf8 path")).is_none());

    let missing = dir.path.join("missing.png");
    assert!(is_safe_absolute_icon_file(missing.to_str().expect("utf8 path")).is_none());
    assert!(is_safe_absolute_icon_file("/dev/null").is_none());
    assert!(is_safe_absolute_icon_file("/dev/zero").is_none());

    // Traversal, embedded NUL, empty string, and relative paths must be rejected.
    let real_png = dir.path.join("sample.png");
    let traversal = format!("{}/sub/../sample.png", dir.path.display());
    assert!(is_safe_absolute_icon_file(&traversal).is_none());
    assert!(is_safe_absolute_icon_file("").is_none());
    let nul_path = format!("{}\0.png", real_png.display());
    assert!(is_safe_absolute_icon_file(&nul_path).is_none());
    for rel in ["icon.png", "./icon.png", "sub/icon.png"] {
        assert!(is_safe_absolute_icon_file(rel).is_none());
    }

    // Double dots inside a filename component (no `ParentDir` component) remain accepted.
    let double_dot_name = dir.path.join("app..icon.png");
    fs::write(&double_dot_name, b"ok").expect("write double-dot file");
    assert_eq!(
        is_safe_absolute_icon_file(double_dot_name.to_str().expect("utf8 path")),
        Some(double_dot_name.as_path())
    );
}

#[test]
fn icon_absolute_file_and_bounded_read_handle_symlinks_and_size_cap() {
    let dir = TempDir::new("symlinks-and-cap");
    let sub = dir.path.join("subdir");
    fs::create_dir_all(&sub).expect("create subdir");

    let real_png = dir.path.join("real.png");
    let payload = b"fake-png-payload";
    fs::write(&real_png, payload).expect("write real icon");

    let plain_txt = dir.path.join("plain.txt");
    fs::write(&plain_txt, b"plain-text").expect("write plain txt");

    let link_png = dir.path.join("link.png");
    symlink(&real_png, &link_png).expect("create valid symlink");

    let masked_png = dir.path.join("masked.png");
    symlink(&plain_txt, &masked_png).expect("create masked symlink");

    let dangling_png = dir.path.join("dangling.png");
    symlink(dir.path.join("does-not-exist.png"), &dangling_png).expect("create dangling symlink");

    let dir_link_png = dir.path.join("dir_link.png");
    symlink(&sub, &dir_link_png).expect("create dir symlink");

    let target_svg = dir.path.join("target.svg");
    fs::write(&target_svg, b"<svg/>").expect("write target svg");
    let cross_ext_png = dir.path.join("cross_ext.png");
    symlink(&target_svg, &cross_ext_png).expect("create cross-extension symlink");
    let chain_png = dir.path.join("chain.png");
    symlink(&cross_ext_png, &chain_png).expect("create chained symlink");
    let evil_ext_link = dir.path.join("evil.sh");
    symlink(&real_png, &evil_ext_link).expect("create bad-ext symlink");
    let bad_chain_png = dir.path.join("bad_chain.png");
    symlink(&masked_png, &bad_chain_png).expect("create bad chained symlink");

    // Dangling, directory, disallowed-extension, and bad-target symlink chains are rejected;
    // valid image-to-image symlink chains pass.
    assert!(is_safe_absolute_icon_file(dangling_png.to_str().expect("utf8 path")).is_none());
    assert!(is_safe_absolute_icon_file(dir_link_png.to_str().expect("utf8 path")).is_none());
    assert!(is_safe_absolute_icon_file(evil_ext_link.to_str().expect("utf8 path")).is_none());
    assert!(is_safe_absolute_icon_file(bad_chain_png.to_str().expect("utf8 path")).is_none());
    assert_eq!(
        is_safe_absolute_icon_file(cross_ext_png.to_str().expect("utf8 path")),
        Some(cross_ext_png.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(chain_png.to_str().expect("utf8 path")),
        Some(chain_png.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(link_png.to_str().expect("utf8 path")),
        Some(link_png.as_path())
    );
    // Symlinks whose resolved target does not carry a recognized image extension are rejected.
    assert!(is_safe_absolute_icon_file(masked_png.to_str().expect("utf8 path")).is_none());

    // Bounded reader matches `resolve_group_app_icon` (`reject_symlink = false`) and also enforces
    // strict symlink rejection when callers pass `reject_symlink = true`.
    assert_eq!(
        read_bytes_bounded_strict(&real_png, MAX_NOTIF_ICON_BYTES, false).expect("read real"),
        payload
    );
    assert_eq!(
        read_bytes_bounded_strict(&link_png, MAX_NOTIF_ICON_BYTES, false).expect("follow symlink"),
        payload
    );
    let err_sym =
        read_bytes_bounded_strict(&link_png, MAX_NOTIF_ICON_BYTES, true).expect_err("reject symlink");
    assert_eq!(err_sym.kind(), ErrorKind::PermissionDenied);

    // Exact byte limit passes; `limit - 1` and `MAX_NOTIF_ICON_BYTES + 1` fail with `InvalidData`.
    assert_eq!(
        read_bytes_bounded_strict(&real_png, payload.len(), false).expect("exact limit"),
        payload
    );
    let err_small =
        read_bytes_bounded_strict(&real_png, payload.len() - 1, false).expect_err("over small cap");
    assert_eq!(err_small.kind(), ErrorKind::InvalidData);

    let huge_png = dir.path.join("huge.png");
    let huge_file = fs::File::create(&huge_png).expect("create sparse file");
    huge_file
        .set_len((MAX_NOTIF_ICON_BYTES as u64) + 1)
        .expect("set sparse len");
    let err_huge =
        read_bytes_bounded_strict(&huge_png, MAX_NOTIF_ICON_BYTES, false).expect_err("over max cap");
    assert_eq!(err_huge.kind(), ErrorKind::InvalidData);

    // Zero-byte file and zero-byte cap boundary.
    let empty_png = dir.path.join("empty.png");
    fs::write(&empty_png, b"").expect("write empty file");
    assert_eq!(
        read_bytes_bounded_strict(&empty_png, 0, true).expect("empty file fits 0 cap"),
        Vec::<u8>::new()
    );
    let err_zero =
        read_bytes_bounded_strict(&real_png, 0, false).expect_err("non-empty exceeds 0 cap");
    assert_eq!(err_zero.kind(), ErrorKind::InvalidData);
}

#[test]
fn card_widget_single_language_copy_passes_validator_for_both_locales() {
    let pairs: &[(&str, &str)] = &[
        ("无匹配通知", "No matching notifications"),
        (
            "试试更换关键词或按 Esc 清空筛选",
            "Try a different keyword or press Esc to clear filter",
        ),
        ("暂无通知记录", "No notifications"),
        (
            "新收到的桌面提醒会汇总显示在这里",
            "Incoming desktop alerts will appear here",
        ),
        ("系统通知", "System"),
        ("刚刚", "Now"),
        ("静默此应用弹窗", "Silence popups from this app"),
        ("清空此组通知", "Clear notification group"),
        ("折叠此应用通知组", "Collapse notification group"),
        ("展开此应用通知组", "Expand notification group"),
        ("移除通知", "Dismiss"),
        ("操作", "Action"),
    ];

    for &(zh, en) in pairs {
        let zh_out = tr(UiLocale::ZhCn, zh, en);
        let en_out = tr(UiLocale::EnUs, zh, en);
        assert_eq!(zh_out, zh);
        assert_eq!(en_out, en);
        assert_ne!(zh_out, en_out);
        assert!(contains_cjk(zh_out), "zh missing CJK: {zh_out:?}");
        assert!(!contains_cjk(en_out), "en contains CJK: {en_out:?}");
        for copy in [zh_out, en_out] {
            assert!(
                !copy.chars().any(|c| c.is_control() || ALL_17_BIDI.contains(&c)),
                "copy contains control/bidi: {copy:?}"
            );
            assert_eq!(sanitize_notification_text(copy, 120), copy);
        }
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, zh_out).is_ok(),
            "zh copy failed validator: {zh_out:?}"
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, en_out).is_ok(),
            "en copy failed validator: {en_out:?}"
        );
    }
}
