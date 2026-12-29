//! Bundle control generations, translated labels, safe names, narrow layouts,
//! read-only confirmation and cancellation. No file chooser or user files.
use super::{
    copy_and_sanitize::{
        self as copy, BUNDLE_PATH_MAX_CHARS, format_bundle_category_badge,
        format_bundle_preview_summary, sanitize_bundle_display_text,
    },
    dialog,
    preview_and_import::{format_bundle_count_badge, row},
    widgets_and_export::{Gate, controls, ensure_bundle_export_extension},
};
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PortableBundleAction as Action, PortableBundleItem as Item, PortableBundleStatus as Status,
    PortableFileCategory, PortableScope as Scope,
};
use std::path::PathBuf;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn sanitize_bundle_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}niri/\u{2066}config\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   file.kdl  ";
    let clean = sanitize_bundle_display_text(dirty, 160);
    assert_eq!(clean, "niri/config file.kdl");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in ALL_17_BIDI_CHARS {
        assert!(!clean.contains(forbidden));
    }

    // Truncation trims trailing space before '…' and honors max_chars == 0.
    assert_eq!(sanitize_bundle_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_bundle_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_bundle_display_text("hello", 5), "hello");
    assert_eq!(sanitize_bundle_display_text("hello", 0), "");
    assert_eq!(sanitize_bundle_display_text("hello", 1), "…");
    // Bare \r, \n, \t must collapse to ' ' so adjacent words never glue together.
    assert_eq!(
        sanitize_bundle_display_text("line1\nline2\tcol\rend", 160),
        "line1 line2 col end"
    );
}

#[test]
fn sanitize_bundle_display_text_strips_all_17_bidi_and_c0_c1_controls() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("niri/{ch}config.kdl");
        assert_eq!(
            sanitize_bundle_display_text(&wrapped, BUNDLE_PATH_MAX_CHARS),
            "niri/config.kdl",
            "failed to strip {ch:?}"
        );
        assert_eq!(
            sanitize_bundle_display_text(&ch.to_string(), BUNDLE_PATH_MAX_CHARS),
            "",
            "standalone {ch:?} should collapse to empty"
        );
    }

    // VT, FF, NEL, NBSP, and ideographic space must separate tokens before control filtering.
    assert_eq!(
        sanitize_bundle_display_text("a\u{000B}b\u{000C}c\u{0085}d\u{00A0}e\u{3000}f", 64),
        "a b c d e f"
    );
    // Non-whitespace C0/C1 controls (NUL, BEL, ESC, DEL, PAD, APC) are stripped cleanly.
    assert_eq!(
        sanitize_bundle_display_text("ok\x00\x07\x1b\x7f\u{0080}\u{009F}end", 64),
        "okend"
    );
    // Empty, whitespace-only, and invisible-only inputs collapse to "".
    assert_eq!(sanitize_bundle_display_text("", 64), "");
    assert_eq!(
        sanitize_bundle_display_text(" \r\n\t\u{00A0}\u{3000}\u{202E}\u{2066}\u{FEFF}\x07 ", 64),
        ""
    );
}

#[test]
fn sanitize_bundle_display_text_enforces_name_caps_on_multibyte_utf8() {
    // Single-char edge cases: exact fit vs truncation vs trailing space stripped.
    assert_eq!(sanitize_bundle_display_text("a", 1), "a");
    assert_eq!(sanitize_bundle_display_text("a\u{200B} ", 1), "a");
    assert_eq!(sanitize_bundle_display_text("ab", 1), "…");
    assert_eq!(sanitize_bundle_display_text("📦é中", 3), "📦é中");
    assert_eq!(sanitize_bundle_display_text("📦é中!", 3), "📦é…");

    for cap in [BUNDLE_PATH_MAX_CHARS, 240] {
        let exact = "x".repeat(cap);
        assert_eq!(sanitize_bundle_display_text(&exact, cap), exact);

        let over_cjk = "配置".repeat(cap);
        let cut = sanitize_bundle_display_text(&over_cjk, cap);
        assert_eq!(cut.chars().count(), cap);
        assert!(cut.ends_with('…'));

        // Space right before the cut word must be dropped so output never ends with " …".
        let spaced = format!("{} tail words", "p".repeat(cap - 2));
        let cut_spaced = sanitize_bundle_display_text(&spaced, cap);
        assert_eq!(cut_spaced, format!("{}…", "p".repeat(cap - 2)));
        assert!(!cut_spaced.ends_with(" …"));
    }
}

#[test]
fn sanitize_bundle_display_text_flattens_spoofed_archive_paths() {
    let spoofed = "../../etc/\u{202E}ldk.gif\n\x1b[31mshadow\x00\u{2066}real.kdl\u{2069}";
    let clean = sanitize_bundle_display_text(spoofed, BUNDLE_PATH_MAX_CHARS);
    assert_eq!(clean, "../../etc/ldk.gif [31mshadowreal.kdl");
    assert!(!clean.chars().any(char::is_control));
    assert!(!clean.contains('\u{202E}'));
    assert!(!clean.contains('\u{2066}'));
    assert!(!clean.contains('\u{2069}'));
}

#[test]
fn format_bundle_category_badge_covers_all_variants_and_locales() {
    let cases = [
        (
            Some(PortableFileCategory::NiriConfig),
            "Niri 配置",
            "Niri KDL",
        ),
        (
            Some(PortableFileCategory::DesktopConfig),
            "桌面偏好",
            "Desktop Config",
        ),
        (
            Some(PortableFileCategory::NiriDeskState),
            "系统状态",
            "Studio State",
        ),
        (None, "清单文件", "Manifest"),
    ];
    for (cat, zh_expected, en_expected) in cases {
        let zh = format_bundle_category_badge(cat, UiLocale::ZhCn);
        let en = format_bundle_category_badge(cat, UiLocale::EnUs);
        assert_eq!(zh, zh_expected);
        assert_eq!(en, en_expected);
        validate_single_language_copy(UiLocale::ZhCn, zh).unwrap();
        validate_single_language_copy(UiLocale::EnUs, en).unwrap();
    }
}

#[test]
fn format_bundle_preview_summary_covers_kdl_flag_counts_and_byte_units() {
    let byte_cases = [
        (0_u64, "0B"),
        (1_023, "1023B"),
        (1_024, "1KiB"),
        (1_024 * 1_024, "1.0MiB"),
        (5 * 1_024 * 1_024 / 2, "2.5MiB"),
        (1_024 * 1_024 * 1_024, "1.00GiB"),
        (1_024_u64.pow(4), "1.00TiB"),
    ];

    for loc in UiLocale::ALL {
        for count in [0_usize, 1, 12, 9_999] {
            for (bytes, expected_unit) in byte_cases {
                for has_kdl in [false, true] {
                    let msg = format_bundle_preview_summary(count, bytes, has_kdl, loc);
                    validate_single_language_copy(loc, &msg).unwrap();
                    assert!(msg.contains(&count.to_string()), "missing count in {msg:?}");
                    assert!(
                        msg.contains(expected_unit),
                        "expected {expected_unit} in {msg:?}"
                    );
                    let mentions_kdl = msg.contains("KDL");
                    assert_eq!(mentions_kdl, has_kdl, "has_kdl mismatch in {msg:?}");
                }
            }
        }
    }
}

#[test]
fn format_bundle_preview_summary_handles_rounding_boundaries_and_u64_max() {
    // format_bytes_compact promotes values that would round to 1024KiB cleanly up to "1.0MiB".
    let below_mib = format_bundle_preview_summary(3, 1_024 * 1_024 - 1, false, UiLocale::EnUs);
    assert!(below_mib.contains("1.0MiB"), "got {below_mib:?}");
    validate_single_language_copy(UiLocale::EnUs, &below_mib).unwrap();

    // Exact MiB switches cleanly to MiB units; u64::MAX never panics or wraps.
    let at_mib = format_bundle_preview_summary(3, 1_024 * 1_024, true, UiLocale::EnUs);
    assert!(at_mib.contains("1.0MiB"), "got {at_mib:?}");

    for loc in UiLocale::ALL {
        for boundary in [
            1_024_u64.pow(2) - 1,
            1_024_u64.pow(3) - 1,
            1_024_u64.pow(4) - 1,
            u64::MAX,
        ] {
            let msg = format_bundle_preview_summary(1, boundary, false, loc);
            validate_single_language_copy(loc, &msg).unwrap();
            assert!(!msg.is_empty());
        }
    }
}

#[test]
fn format_bundle_count_badge_handles_english_singular_and_plural() {
    assert_eq!(format_bundle_count_badge(0, UiLocale::EnUs), "0 Files");
    assert_eq!(format_bundle_count_badge(1, UiLocale::EnUs), "1 File");
    assert_eq!(format_bundle_count_badge(2, UiLocale::EnUs), "2 Files");
    assert_eq!(format_bundle_count_badge(1, UiLocale::ZhCn), "1 项文件");
    assert_eq!(format_bundle_count_badge(3, UiLocale::ZhCn), "3 项文件");
    for count in [0, 1, 2, 12] {
        for loc in UiLocale::ALL {
            let badge = format_bundle_count_badge(count, loc);
            validate_single_language_copy(loc, &badge).unwrap();
        }
    }
}

#[test]
fn ensure_bundle_export_extension_is_case_insensitive() {
    for existing in [
        "/tmp/bundle.tar.gz",
        "/tmp/bundle.TAR.GZ",
        "/tmp/bundle.Tar.Gz",
        "/tmp/bundle.tgz",
        "/tmp/bundle.TGZ",
        "/tmp/bundle.TgZ",
    ] {
        let p = PathBuf::from(existing);
        assert_eq!(ensure_bundle_export_extension(p.clone()), p);
    }
    assert_eq!(
        ensure_bundle_export_extension(PathBuf::from("/tmp/bundle")),
        PathBuf::from("/tmp/bundle.tar.gz")
    );
    assert_eq!(
        ensure_bundle_export_extension(PathBuf::from("/tmp/bundle.tar")),
        PathBuf::from("/tmp/bundle.tar.tar.gz")
    );
}

#[test]
fn ensure_bundle_export_extension_handles_dots_unicode_and_suffixes() {
    assert_eq!(
        ensure_bundle_export_extension(PathBuf::from("/tmp/my.backup.v2")),
        PathBuf::from("/tmp/my.backup.v2.tar.gz")
    );
    assert_eq!(
        ensure_bundle_export_extension(PathBuf::from("/tmp/配置包")),
        PathBuf::from("/tmp/配置包.tar.gz")
    );
    assert_eq!(
        ensure_bundle_export_extension(PathBuf::from("/tmp/dir/file.tar.gz.bak")),
        PathBuf::from("/tmp/dir/file.tar.gz.bak.tar.gz")
    );
    let dotfile = PathBuf::from("/tmp/.tar.gz");
    assert_eq!(ensure_bundle_export_extension(dotfile.clone()), dotfile);
}

#[test]
fn format_bundle_count_badge_handles_large_counts_and_purity() {
    for count in [1_000_000_usize, usize::MAX] {
        for loc in UiLocale::ALL {
            let badge = format_bundle_count_badge(count, loc);
            assert!(
                badge.contains(&count.to_string()),
                "missing {count} in {badge:?}"
            );
            validate_single_language_copy(loc, &badge).unwrap();
        }
    }
}

#[test]
fn sanitize_bundle_display_text_handles_all_c0_del_c1_and_emoji_zwj() {
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
    {
        let ch = char::from_u32(code).expect("valid control scalar");
        let input = format!("a{ch}b");
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(
            sanitize_bundle_display_text(&input, BUNDLE_PATH_MAX_CHARS),
            expected,
            "control U+{code:04X} mismatch"
        );
    }
    assert_eq!(
        sanitize_bundle_display_text("Cafe\u{0301}", 32),
        "Cafe\u{0301}"
    );
    assert_eq!(sanitize_bundle_display_text("👩\u{200D}💻", 32), "👩💻");
}

#[test]
fn portable_review_unmap_and_revision_revoke_queued_confirmations() {
    use std::sync::atomic::Ordering;
    let gate = Gate::default();
    let first = gate.start();
    let token = gate.token(first).unwrap();
    gate.busy.set(true);
    let second = gate.start();
    assert!(token.load(Ordering::Acquire));
    assert!(!gate.busy.get());
    assert!(gate.token(first).is_none());
    let current = gate.token(second).unwrap();
    gate.invalidate();
    gate.invalidate();
    assert!(current.load(Ordering::Acquire));
    assert!(gate.token(second).is_none());
    let final_token = gate.token(gate.start()).unwrap();
    drop(gate);
    assert!(final_token.load(Ordering::Acquire));
}

fn example(scope: Scope, status: Status) -> Item {
    Item {
        scope: Some(scope),
        legacy: None,
        status,
        details: "- gaps = 12\n+ gaps = 16\n".into(),
        creating: false,
        removing: false,
    }
}

#[test]
fn portable_review_all_reasons_are_localized_without_diagnostics() {
    for l in UiLocale::ALL {
        for &scope in Scope::ALL {
            validate_single_language_copy(l, copy::scope_name(scope, l)).unwrap();
        }
        for status in [
            Status::Ready,
            Status::Same,
            Status::Missing,
            Status::Protected,
            Status::InvalidProfile,
            Status::Location,
            Status::NoFields,
            Status::NoUndo,
            Status::Shape,
            Status::Tree,
            Status::LegacyOnly,
        ] {
            let item = example(Scope::Desktop, status);
            validate_single_language_copy(l, copy::reason(&item, l)).unwrap();
        }
        for action in [Action::Import, Action::Undo, Action::Export] {
            for save in [true, false] {
                let copy = copy::blocked(action, save, l);
                assert!(!copy.contains('/') && !copy.contains('@'));
                validate_single_language_copy(l, copy).unwrap();
            }
        }
        validate_single_language_copy(l, copy::excluded(l)).unwrap();
    }
}

#[test]
fn portable_review_card_and_confirmations_fit_and_never_default_to_apply() {
    crate::run_on_adw_test_thread(|| {
        use gtk4::prelude::*;
        use libadwaita::prelude::*;
        for l in UiLocale::ALL {
            let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            let actions = controls(&panel, l);
            for btn in actions {
                validate_single_language_copy(l, &btn.label().unwrap()).unwrap();
            }
            for &scope in Scope::ALL {
                let item = example(scope, Status::Ready);
                panel.append(&row(&item, l));
                let dialog = dialog::build(Action::Import, &[item], Some(scope), true, l);
                assert!(!dialog.has_response("apply"));
                validate_single_language_copy(l, &dialog.body()).unwrap();
            }
            let width = panel.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 640, "minimum content {width}");
            for status in [
                Status::Ready,
                Status::Protected,
                Status::Tree,
                Status::Missing,
            ] {
                let items = [example(Scope::Desktop, status)];
                for action in [Action::Import, Action::Undo, Action::Export] {
                    for readonly in [true, false] {
                        let scope = (action != Action::Export).then_some(Scope::Desktop);
                        let dialog = dialog::build(action, &items, scope, readonly, l);
                        assert_eq!(
                            dialog.has_response("apply"),
                            !readonly && status == Status::Ready
                        );
                        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                        assert_eq!(dialog.close_response().as_str(), "cancel");
                        assert!(dialog.extra_child().is_some());
                        validate_single_language_copy(l, &dialog.body()).unwrap();
                    }
                }
            }
            eprintln!("PORTABLE_REVIEW_GTK_COMPLETED {l:?} min={width}");
        }
    });
}
