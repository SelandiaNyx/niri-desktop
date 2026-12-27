//! Unit tests for `configs_audit::backup_reset::portable_bundle`.
//!
//! - **Owns**: Display-free, deterministic edge-case tests covering Bidi/control/whitespace
//!   sanitization, scalar-safe truncation caps, category badges, preview summaries (byte unit
//!   boundaries and KDL notice flag), localized error formatters, `WeakBundleWidgets` torn-down
//!   safety, and `BundleState` sharing semantics.
//! - **Does NOT own**: Live GTK file-dialog tests or archive filesystem I/O (covered in
//!   `niridesk-sys`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PortableBundlePreview, PortableFileCategory};

use super::copy_and_sanitize::{
    BUNDLE_ERROR_MAX_CHARS, BUNDLE_PATH_MAX_CHARS, format_bundle_category_badge,
    format_bundle_export_error, format_bundle_import_error, format_bundle_preview_error,
    format_bundle_preview_summary, sanitize_bundle_display_text,
};
use super::preview_and_import::{clear_imported_preview_state, format_bundle_count_badge};
use super::widgets_and_export::{BundleState, WeakBundleWidgets, ensure_bundle_export_extension};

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
fn sanitize_bundle_display_text_enforces_path_and_error_caps_on_multibyte_utf8() {
    // Single-char edge cases: exact fit vs truncation vs trailing space stripped.
    assert_eq!(sanitize_bundle_display_text("a", 1), "a");
    assert_eq!(sanitize_bundle_display_text("a\u{200B} ", 1), "a");
    assert_eq!(sanitize_bundle_display_text("ab", 1), "…");
    assert_eq!(sanitize_bundle_display_text("📦é中", 3), "📦é中");
    assert_eq!(sanitize_bundle_display_text("📦é中!", 3), "📦é…");

    for cap in [BUNDLE_PATH_MAX_CHARS, BUNDLE_ERROR_MAX_CHARS] {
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
fn bundle_error_and_category_formatters_preserve_single_language_purity() {
    for loc in UiLocale::ALL {
        for cat in [
            Some(PortableFileCategory::NiriConfig),
            Some(PortableFileCategory::DesktopConfig),
            Some(PortableFileCategory::NiriDeskState),
            None,
        ] {
            validate_single_language_copy(loc, format_bundle_category_badge(cat, loc)).unwrap();
        }
        let sample_err = match loc {
            UiLocale::ZhCn => "路径校验失败\u{202E}\n请检查压缩包内容",
            UiLocale::EnUs => "Path check failed\u{202E}\nCheck archive contents",
        };
        for msg in [
            format_bundle_export_error(sample_err, loc),
            format_bundle_preview_error(sample_err, loc),
            format_bundle_import_error(sample_err, loc),
        ] {
            validate_single_language_copy(loc, &msg).unwrap();
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\n'));
            match loc {
                UiLocale::ZhCn => assert!(msg.contains("路径校验失败 请检查压缩包内容")),
                UiLocale::EnUs => assert!(msg.contains("Path check failed Check archive contents")),
            }
        }
    }
}

#[test]
fn bundle_error_formatters_distinguish_prefixes_and_handle_empty_and_invisible_inputs() {
    let invisible_only = " \r\n\t\x07\x1b\u{202E}\u{2066}\u{FEFF} ";
    for loc in UiLocale::ALL {
        let exp_empty = format_bundle_export_error("", loc);
        let prev_empty = format_bundle_preview_error("", loc);
        let imp_empty = format_bundle_import_error("", loc);

        // Distinct prefixes for export, preview, and import.
        assert_ne!(exp_empty, prev_empty);
        assert_ne!(exp_empty, imp_empty);
        assert_ne!(prev_empty, imp_empty);

        for (empty, invis) in [
            (
                &exp_empty,
                format_bundle_export_error(invisible_only, loc),
            ),
            (
                &prev_empty,
                format_bundle_preview_error(invisible_only, loc),
            ),
            (
                &imp_empty,
                format_bundle_import_error(invisible_only, loc),
            ),
        ] {
            validate_single_language_copy(loc, empty).unwrap();
            assert_eq!(empty, &invis);
            assert!(!invis.chars().any(char::is_control));
            for forbidden in ALL_17_BIDI_CHARS {
                assert!(!invis.contains(forbidden));
            }
        }
    }
}

#[test]
fn bundle_error_formatters_bound_overlong_and_space_boundary_errors() {
    let long_err = format!("{} trailing-detail", "e".repeat(BUNDLE_ERROR_MAX_CHARS + 50));
    let space_boundary = format!("{} word", "w".repeat(BUNDLE_ERROR_MAX_CHARS - 2));
    let exact_cap = "z".repeat(BUNDLE_ERROR_MAX_CHARS);
    let over_cjk = "错".repeat(BUNDLE_ERROR_MAX_CHARS + 20);

    for loc in UiLocale::ALL {
        let prefixes = [
            format_bundle_export_error("", loc),
            format_bundle_preview_error("", loc),
            format_bundle_import_error("", loc),
        ];
        let formatters: [fn(&str, UiLocale) -> String; 3] = [
            format_bundle_export_error,
            format_bundle_preview_error,
            format_bundle_import_error,
        ];

        for (prefix, fmt) in prefixes.iter().zip(formatters.iter()) {
            let cut = fmt(&long_err, loc);
            let body = cut.strip_prefix(prefix.as_str()).unwrap();
            assert_eq!(body.chars().count(), BUNDLE_ERROR_MAX_CHARS);
            assert!(body.ends_with('…'));
            assert!(!body.ends_with(" …"));

            let spaced = fmt(&space_boundary, loc);
            let spaced_body = spaced.strip_prefix(prefix.as_str()).unwrap();
            assert_eq!(
                spaced_body,
                format!("{}…", "w".repeat(BUNDLE_ERROR_MAX_CHARS - 2))
            );

            let exact = fmt(&exact_cap, loc);
            let exact_body = exact.strip_prefix(prefix.as_str()).unwrap();
            assert_eq!(exact_body, exact_cap);
            assert!(!exact_body.contains('…'));

            let cjk_cut = fmt(&over_cjk, loc);
            let cjk_body = cjk_cut.strip_prefix(prefix.as_str()).unwrap();
            assert_eq!(cjk_body.chars().count(), BUNDLE_ERROR_MAX_CHARS);
            assert!(cjk_body.ends_with('…'));
            if loc.is_zh() {
                validate_single_language_copy(loc, &cjk_cut).unwrap();
            } else {
                validate_single_language_copy(loc, &cut).unwrap();
            }
        }
    }
}

#[test]
fn weak_bundle_widgets_dropped_handles_are_safe_noops() {
    let empty = WeakBundleWidgets {
        btn_export: glib::WeakRef::new(),
        btn_preview: glib::WeakRef::new(),
        btn_import: glib::WeakRef::new(),
        status_lbl: glib::WeakRef::new(),
        preview_panel: glib::WeakRef::new(),
        prev_path_lbl: glib::WeakRef::new(),
        prev_count_badge: glib::WeakRef::new(),
        prev_list_box: glib::WeakRef::new(),
    };
    let cloned = empty.clone();

    for busy in [false, true] {
        for has_preview in [false, true] {
            for read_only in [false, true] {
                cloned.sync_buttons(busy, has_preview, read_only);
            }
        }
    }
    empty.set_status("ok", false);
    empty.set_status("error\n\u{202E}", true);
    empty.set_status("", false);
}

#[test]
fn bundle_state_clone_shares_busy_and_preview_cells() {
    let state = BundleState {
        busy: Rc::new(Cell::new(false)),
        preview: Rc::new(RefCell::new(None)),
    };
    let alias = state.clone();
    assert!(!alias.busy.get());
    assert!(alias.preview.borrow().is_none());

    state.busy.set(true);
    assert!(alias.busy.get());
    alias.busy.set(false);
    assert!(!state.busy.get());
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
fn clear_imported_preview_state_clears_cached_preview_safely() {
    let state = BundleState {
        busy: Rc::new(Cell::new(false)),
        preview: Rc::new(RefCell::new(Some(PortableBundlePreview {
            archive_path: PathBuf::from("/tmp/test.tar.gz"),
            manifest: None,
            archive_entries: Vec::new(),
            total_uncompressed_bytes: 0,
            has_niri_kdl: false,
        }))),
    };
    let empty_widgets = WeakBundleWidgets {
        btn_export: glib::WeakRef::new(),
        btn_preview: glib::WeakRef::new(),
        btn_import: glib::WeakRef::new(),
        status_lbl: glib::WeakRef::new(),
        preview_panel: glib::WeakRef::new(),
        prev_path_lbl: glib::WeakRef::new(),
        prev_count_badge: glib::WeakRef::new(),
        prev_list_box: glib::WeakRef::new(),
    };
    clear_imported_preview_state(&state, &empty_widgets, false);
    assert!(state.preview.borrow().is_none());
}

#[test]
fn clear_imported_preview_state_is_idempotent_when_empty_or_busy() {
    let state = BundleState {
        busy: Rc::new(Cell::new(true)),
        preview: Rc::new(RefCell::new(None)),
    };
    let empty_widgets = WeakBundleWidgets {
        btn_export: glib::WeakRef::new(),
        btn_preview: glib::WeakRef::new(),
        btn_import: glib::WeakRef::new(),
        status_lbl: glib::WeakRef::new(),
        preview_panel: glib::WeakRef::new(),
        prev_path_lbl: glib::WeakRef::new(),
        prev_count_badge: glib::WeakRef::new(),
        prev_list_box: glib::WeakRef::new(),
    };
    clear_imported_preview_state(&state, &empty_widgets, false);
    clear_imported_preview_state(&state, &empty_widgets, true);
    assert!(state.preview.borrow().is_none());
    assert!(state.busy.get());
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
            assert!(badge.contains(&count.to_string()), "missing {count} in {badge:?}");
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
    assert_eq!(sanitize_bundle_display_text("Cafe\u{0301}", 32), "Cafe\u{0301}");
    assert_eq!(sanitize_bundle_display_text("👩\u{200D}💻", 32), "👩💻");
}
