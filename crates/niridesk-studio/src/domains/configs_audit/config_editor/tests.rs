//! Focused pure-Rust unit tests for `configs_audit::config_editor::helpers`.
//!
//! Pure Rust, zero GTK display requirement, zero hardcoded host paths, zero `env::set_var`.
//! Covers `const` invariants, async generation/spec gating, exhaustive guard truth tables,
//! undo error classification, canonical 17-Bidi/control/Unicode whitespace sanitization,
//! exact `EDITOR_ERROR_MAX_CHARS` truncation boundaries, and full bilingual save/undo message
//! matrices.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCategory, SystemOpsError};

use super::helpers::{
    EDITOR_ERROR_MAX_CHARS, LiveReloadOutcome, UndoErrorKind, can_edit_editor_buffer,
    can_save_editor_buffer, can_undo_editor_buffer, can_validate_editor_buffer, category_label,
    classify_undo_error, format_backup_count_badge, format_count_badge,
    format_save_success_message, format_undo_success_message, sanitize_editor_display_text,
    should_apply_async_editor_result,
};

type EditGuardTuple = (bool, bool, bool, bool);
type UndoGuardTuple = (bool, bool, bool, bool, usize);
type OutcomeMessage = (bool, String);

/// Exact canonical 17 Unicode Bidi / invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', // ARABIC LETTER MARK
    '\u{200B}', // ZERO WIDTH SPACE
    '\u{200C}', // ZERO WIDTH NON-JOINER
    '\u{200D}', // ZERO WIDTH JOINER
    '\u{200E}', // LEFT-TO-RIGHT MARK
    '\u{200F}', // RIGHT-TO-LEFT MARK
    '\u{202A}', // LEFT-TO-RIGHT EMBEDDING
    '\u{202B}', // RIGHT-TO-LEFT EMBEDDING
    '\u{202C}', // POP DIRECTIONAL FORMATTING
    '\u{202D}', // LEFT-TO-RIGHT OVERRIDE
    '\u{202E}', // RIGHT-TO-LEFT OVERRIDE
    '\u{2060}', // WORD JOINER
    '\u{2066}', // LEFT-TO-RIGHT ISOLATE
    '\u{2067}', // RIGHT-TO-LEFT ISOLATE
    '\u{2068}', // FIRST STRONG ISOLATE
    '\u{2069}', // POP DIRECTIONAL ISOLATE
    '\u{FEFF}', // ZERO WIDTH NO-BREAK SPACE / BOM
];

const ALL_CONFIG_CATEGORIES: [ConfigCategory; 3] = [
    ConfigCategory::NiriModules,
    ConfigCategory::DesktopApps,
    ConfigCategory::ReadOnlySystemEtc,
];

const CONTROL_CHARS: [char; 6] = ['\x00', '\x07', '\x08', '\x1B', '\x1F', '\x7F'];

const UNICODE_WHITESPACE_SAMPLES: [char; 10] = [
    '\r', '\n', '\t', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}',
    '\u{3000}',
];

const _: () = {
    assert!(EDITOR_ERROR_MAX_CHARS == 240);
    assert!(EDITOR_ERROR_MAX_CHARS > 0 && EDITOR_ERROR_MAX_CHARS <= 512);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(ALL_CONFIG_CATEGORIES.len() == 3);
    assert!(UiLocale::ALL.len() == 2);
    assert!(std::mem::size_of::<UndoErrorKind>() > 0);
    assert!(std::mem::size_of::<LiveReloadOutcome>() > 0);
    assert!(std::mem::size_of::<ConfigCategory>() > 0);
};

fn assert_clean_single_line(text: &str) {
    for ch in text.chars() {
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "unexpected Bidi/invisible char {ch:?} in {text:?}"
        );
        assert!(
            !ch.is_control(),
            "unexpected control char {ch:?} in {text:?}"
        );
    }
}

fn contains_han(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c))
}

#[test]
fn async_editor_gating_and_read_error_locks_behave_safely() {
    assert!(should_apply_async_editor_result(4, 4, Some("niri.layout"), "niri.layout"));
    assert!(should_apply_async_editor_result(0, 0, Some("etc.fstab"), "etc.fstab"));
    assert!(should_apply_async_editor_result(
        u64::MAX,
        u64::MAX,
        Some("niri.binds"),
        "niri.binds"
    ));
    assert!(!should_apply_async_editor_result(5, 4, Some("niri.layout"), "niri.layout"));
    assert!(!should_apply_async_editor_result(3, 4, Some("niri.layout"), "niri.layout"));
    assert!(!should_apply_async_editor_result(
        u64::MAX,
        u64::MAX - 1,
        Some("niri.layout"),
        "niri.layout"
    ));
    assert!(!should_apply_async_editor_result(4, 4, Some("etc.fstab"), "niri.layout"));
    assert!(!should_apply_async_editor_result(4, 4, Some("NIRI.LAYOUT"), "niri.layout"));
    assert!(!should_apply_async_editor_result(4, 4, Some("niri.layout\u{200B}"), "niri.layout"));
    assert!(!should_apply_async_editor_result(4, 4, Some("niri.layout "), "niri.layout"));
    assert!(!should_apply_async_editor_result(4, 4, None, "niri.layout"));
    // Empty spec IDs match only when both equal "".
    assert!(should_apply_async_editor_result(1, 1, Some(""), ""));
    assert!(!should_apply_async_editor_result(1, 1, Some(""), "niri.layout"));

    // Read failure or read-only or busy must lock editing, saving, validating, and undoing.
    assert!(can_edit_editor_buffer(false, false, false, false));
    assert!(!can_edit_editor_buffer(true, false, false, false));
    assert!(!can_edit_editor_buffer(false, true, false, false));
    assert!(!can_edit_editor_buffer(false, false, true, false));
    assert!(!can_edit_editor_buffer(false, false, false, true));

    assert!(can_save_editor_buffer(false, false, false, false));
    assert!(!can_save_editor_buffer(true, false, false, false));
    assert!(!can_save_editor_buffer(false, true, false, false));
    assert!(!can_save_editor_buffer(false, false, true, false));
    assert!(!can_save_editor_buffer(false, false, false, true));

    assert!(can_validate_editor_buffer(false, false, false));
    assert!(!can_validate_editor_buffer(true, false, false));
    assert!(!can_validate_editor_buffer(false, true, false));
    assert!(!can_validate_editor_buffer(false, false, true));

    assert!(can_undo_editor_buffer(false, false, false, false, 2));
    assert!(!can_undo_editor_buffer(false, false, false, false, 0));
    assert!(!can_undo_editor_buffer(false, false, true, false, 2));
    assert!(!can_undo_editor_buffer(false, false, false, true, 2));
}

#[test]
fn editor_guard_predicates_match_exhaustive_truth_tables() {
    for mask in 0u8..16 {
        let t: EditGuardTuple = (
            mask & 1 != 0,
            mask & 2 != 0,
            mask & 4 != 0,
            mask & 8 != 0,
        );
        let expected_rw = !t.0 && !t.1 && !t.2 && !t.3;
        assert_eq!(can_edit_editor_buffer(t.0, t.1, t.2, t.3), expected_rw);
        assert_eq!(can_save_editor_buffer(t.0, t.1, t.2, t.3), expected_rw);
        assert_eq!(
            can_edit_editor_buffer(t.0, t.1, t.2, t.3),
            can_save_editor_buffer(t.0, t.1, t.2, t.3)
        );

        let expected_val = !t.0 && !t.2 && !t.3;
        assert_eq!(can_validate_editor_buffer(t.0, t.2, t.3), expected_val);

        for backups in [0usize, 1, 2, usize::MAX] {
            let u: UndoGuardTuple = (t.0, t.1, t.2, t.3, backups);
            assert_eq!(
                can_undo_editor_buffer(u.0, u.1, u.2, u.3, u.4),
                expected_rw && backups > 0
            );
        }
    }
}

#[test]
fn undo_error_classification_covers_all_relevant_variants_and_edges() {
    assert_eq!(
        classify_undo_error(&SystemOpsError::PermissionDenied("cancelled".into())),
        UndoErrorKind::CancelledOrDenied
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::PermissionDenied(String::new())),
        UndoErrorKind::CancelledOrDenied
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation(
            "no saved backup found for niri.layout".into()
        )),
        UndoErrorKind::NoBackup
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("no saved backup".into())),
        UndoErrorKind::NoBackup
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("prefix: no saved backup".into())),
        UndoErrorKind::NoBackup
    );
    // Case-sensitive match and Bidi-interrupted string fall back to `Other`.
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("NO SAVED BACKUP".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("no \u{200B}saved backup".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("invalid syntax".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::CommandFailed("helper crashed".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing"
        ))),
        UndoErrorKind::Other
    );
    let json_err = serde_json::from_str::<u8>("{").unwrap_err();
    assert_eq!(
        classify_undo_error(&SystemOpsError::Json(json_err)),
        UndoErrorKind::Other
    );

    // `UndoErrorKind` implements `Copy`, `Eq`, and `Debug`.
    let k = UndoErrorKind::NoBackup;
    let k2 = k;
    assert_eq!(k, k2);
    assert_ne!(UndoErrorKind::CancelledOrDenied, UndoErrorKind::NoBackup);
    assert_ne!(UndoErrorKind::NoBackup, UndoErrorKind::Other);
    assert!(!format!("{k:?}").is_empty());
}

#[test]
fn sanitize_editor_display_text_strips_17_bidi_controls_and_bounds_utf8() {
    let mut hostile = String::from("  \u{202E}err");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{1680}\u{2003}\u{3000}detail");
    for ctrl in CONTROL_CHARS {
        hostile.push(ctrl);
    }
    hostile.push_str("  end  ");
    let clean = sanitize_editor_display_text(&hostile, EDITOR_ERROR_MAX_CHARS);
    assert_eq!(clean, "err detail end");
    assert_clean_single_line(&clean);

    // Every single canonical Bidi char is stripped individually.
    for ch in ALL_17_BIDI_CHARS {
        let s = format!("a{ch}b");
        assert_eq!(
            sanitize_editor_display_text(&s, EDITOR_ERROR_MAX_CHARS),
            "ab",
            "failed to strip {ch:?}"
        );
    }

    // Every Unicode whitespace sample collapses to a single ASCII space separating tokens.
    for ws in UNICODE_WHITESPACE_SAMPLES {
        let s = format!("left{ws}right");
        assert_eq!(
            sanitize_editor_display_text(&s, EDITOR_ERROR_MAX_CHARS),
            "left right",
            "whitespace {ws:?} did not collapse cleanly"
        );
    }

    // Empty / invisible-only / control-only inputs normalize to empty string.
    let all_bidi: String = ALL_17_BIDI_CHARS.iter().copied().collect();
    assert_eq!(sanitize_editor_display_text("", EDITOR_ERROR_MAX_CHARS), "");
    assert_eq!(sanitize_editor_display_text(&all_bidi, EDITOR_ERROR_MAX_CHARS), "");
    assert_eq!(sanitize_editor_display_text(" \r\n\t\x00\x1b\x7f ", EDITOR_ERROR_MAX_CHARS), "");

    // Exact cap boundaries around EDITOR_ERROR_MAX_CHARS for ASCII, 3-byte CJK, and 4-byte emoji.
    for ch in ['e', '错', '⚠'] {
        let exact_minus_1: String = std::iter::repeat_n(ch, EDITOR_ERROR_MAX_CHARS - 1).collect();
        let exact: String = std::iter::repeat_n(ch, EDITOR_ERROR_MAX_CHARS).collect();
        let exact_plus_1: String = std::iter::repeat_n(ch, EDITOR_ERROR_MAX_CHARS + 1).collect();

        assert_eq!(
            sanitize_editor_display_text(&exact_minus_1, EDITOR_ERROR_MAX_CHARS),
            exact_minus_1
        );
        assert_eq!(
            sanitize_editor_display_text(&exact, EDITOR_ERROR_MAX_CHARS),
            exact
        );
        let trunc = sanitize_editor_display_text(&exact_plus_1, EDITOR_ERROR_MAX_CHARS);
        assert!(trunc.ends_with('…'), "expected ellipsis for {ch:?}");
        assert!(trunc.chars().count() <= EDITOR_ERROR_MAX_CHARS);
        assert_clean_single_line(&trunc);
    }

    // Adversarial oversized mixed payload stays strictly bounded and clean.
    let oversized = format!(
        "{}\u{202E}\x1b[31m{}\n\t\u{0000}{}",
        "错误 ".repeat(500),
        "x".repeat(20_000),
        all_bidi
    );
    let bounded = sanitize_editor_display_text(&oversized, EDITOR_ERROR_MAX_CHARS);
    assert!(bounded.ends_with('…'));
    assert!(!bounded.ends_with(" …"));
    assert!(bounded.chars().count() <= EDITOR_ERROR_MAX_CHARS);
    assert_clean_single_line(&bounded);
}

#[test]
fn category_labels_and_badges_are_distinct_and_locale_pure() {
    for loc in UiLocale::ALL {
        let labels: Vec<&str> = ALL_CONFIG_CATEGORIES
            .iter()
            .map(|&cat| category_label(cat, loc))
            .collect();
        for &lbl in &labels {
            assert!(!lbl.is_empty());
            assert_clean_single_line(lbl);
            validate_single_language_copy(loc, lbl).unwrap();
            if loc == UiLocale::EnUs {
                assert!(!contains_han(lbl), "Han char leaked in EnUs label: {lbl:?}");
            }
        }
        assert_ne!(labels[0], labels[1]);
        assert_ne!(labels[1], labels[2]);
        assert_ne!(labels[0], labels[2]);

        for count in [0usize, 1, 42, 10_000, usize::MAX] {
            let items = format_count_badge(count, loc);
            let backups = format_backup_count_badge(count, loc);
            let count_str = count.to_string();
            assert!(items.contains(&count_str));
            assert!(backups.contains(&count_str));
            assert_clean_single_line(&items);
            assert_clean_single_line(&backups);
            validate_single_language_copy(loc, &items).unwrap();
            validate_single_language_copy(loc, &backups).unwrap();
            if loc == UiLocale::EnUs {
                assert!(!contains_han(&items), "Han char leaked in EnUs badge: {items:?}");
                assert!(!contains_han(&backups), "Han char leaked in EnUs badge: {backups:?}");
            }
        }
    }
}

#[test]
fn save_and_undo_messages_cover_full_matrix_and_sanitize_hostile_errors() {
    let all_bidi: String = ALL_17_BIDI_CHARS.iter().copied().collect();
    let hostile_err = format!(
        "ipc{all_bidi}\r\n\t\x1b[31mdown\x00\u{3000}{}",
        "boom ".repeat(120)
    );
    let outcomes = [
        LiveReloadOutcome::NotApplicable,
        LiveReloadOutcome::Succeeded,
        LiveReloadOutcome::MissingTool("fcitx5-remote"),
        LiveReloadOutcome::MissingTool("fcitx5\u{202E}\r\n\x1b[31m-remote"),
        LiveReloadOutcome::Failed("ipc down".into()),
        LiveReloadOutcome::Failed(hostile_err),
        LiveReloadOutcome::Failed(all_bidi.clone()),
    ];

    for loc in UiLocale::ALL {
        for is_polkit in [false, true] {
            for outcome in &outcomes {
                let (warn, msg): OutcomeMessage =
                    format_save_success_message(is_polkit, outcome, loc);
                let is_fail = matches!(outcome, LiveReloadOutcome::Failed(_));
                assert_eq!(warn, is_fail);
                assert!(!msg.is_empty());
                assert_clean_single_line(&msg);

                match outcome {
                    LiveReloadOutcome::Failed(raw) => {
                        if raw == "ipc down" {
                            assert!(msg.contains("ipc down"));
                        }
                        if raw.chars().count() > EDITOR_ERROR_MAX_CHARS {
                            assert!(msg.contains('…'));
                        }
                        // Hostile detail must never blow up message length.
                        assert!(msg.chars().count() <= EDITOR_ERROR_MAX_CHARS + 80);
                    }
                    LiveReloadOutcome::MissingTool(tool) => {
                        if *tool == "fcitx5-remote" {
                            assert!(msg.contains(tool));
                            if is_polkit {
                                match loc {
                                    UiLocale::ZhCn => assert!(msg.contains("管理员鉴权")),
                                    UiLocale::EnUs => assert!(msg.contains("Polkit")),
                                }
                            }
                        } else {
                            assert!(msg.contains("fcitx5 [31m-remote"));
                        }
                        if loc == UiLocale::EnUs {
                            assert!(!contains_han(&msg), "Han leak in EnUs msg: {msg:?}");
                        } else {
                            assert!(msg.contains("未检测到"));
                        }
                    }
                    LiveReloadOutcome::Succeeded | LiveReloadOutcome::NotApplicable => {
                        validate_single_language_copy(loc, &msg).unwrap();
                        if loc == UiLocale::EnUs {
                            assert!(!contains_han(&msg), "Han leak in EnUs msg: {msg:?}");
                        }
                    }
                }
            }
        }

        for outcome in &outcomes {
            let (warn, msg): OutcomeMessage = format_undo_success_message(outcome, loc);
            let is_fail = matches!(outcome, LiveReloadOutcome::Failed(_));
            assert_eq!(warn, is_fail);
            assert!(!msg.is_empty());
            assert_clean_single_line(&msg);

            match outcome {
                LiveReloadOutcome::Failed(raw) => {
                    if raw == "ipc down" {
                        assert!(msg.contains("ipc down"));
                    }
                    if raw.chars().count() > EDITOR_ERROR_MAX_CHARS {
                        assert!(msg.contains('…'));
                    }
                    assert!(msg.chars().count() <= EDITOR_ERROR_MAX_CHARS + 80);
                }
                LiveReloadOutcome::MissingTool(tool) => {
                    if *tool == "fcitx5-remote" {
                        assert!(msg.contains(tool));
                    } else {
                        assert!(msg.contains("fcitx5 [31m-remote"));
                    }
                    if loc == UiLocale::EnUs {
                        assert!(!contains_han(&msg), "Han leak in EnUs msg: {msg:?}");
                    } else {
                        assert!(msg.contains("未检测到"));
                    }
                }
                LiveReloadOutcome::Succeeded | LiveReloadOutcome::NotApplicable => {
                    validate_single_language_copy(loc, &msg).unwrap();
                    if loc == UiLocale::EnUs {
                        assert!(!contains_han(&msg), "Han leak in EnUs msg: {msg:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn sanitize_editor_display_text_small_caps_and_c1_controls() {
    assert_eq!(sanitize_editor_display_text("hello", 0), "");
    assert_eq!(sanitize_editor_display_text("hello", 1), "…");
    assert_eq!(sanitize_editor_display_text("a", 1), "a");
    assert_eq!(sanitize_editor_display_text("ab", 2), "ab");
    assert_eq!(sanitize_editor_display_text("abc", 2), "a…");
    assert_eq!(sanitize_editor_display_text("a bc", 3), "a…");

    // C1 control range (0x80..=0x9F) must never survive sanitization.
    let mut c1_payload = String::from("head");
    for code in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(code) {
            c1_payload.push(ch);
        }
    }
    c1_payload.push_str("tail");
    let cleaned = sanitize_editor_display_text(&c1_payload, EDITOR_ERROR_MAX_CHARS);
    assert_clean_single_line(&cleaned);
    assert!(cleaned.starts_with("head") && cleaned.ends_with("tail"));

    // Trailing spaces and invisible chars around the truncation point must not produce " …".
    let spaced = "a ".repeat(EDITOR_ERROR_MAX_CHARS);
    let trunc = sanitize_editor_display_text(&spaced, EDITOR_ERROR_MAX_CHARS);
    assert!(trunc.ends_with('…'));
    assert!(!trunc.ends_with(" …"));
    assert!(trunc.chars().count() <= EDITOR_ERROR_MAX_CHARS);
    assert_clean_single_line(&trunc);
}

#[test]
fn guard_predicates_are_monotone_and_async_gating_rejects_control_chars() {
    for ch in ['\x00', '\n', '\r', '\t', '\x1b', '\u{0085}', '\u{202E}'] {
        let dirty = format!("niri.layout{ch}");
        assert!(!should_apply_async_editor_result(
            7,
            7,
            Some(&dirty),
            "niri.layout"
        ));
    }
    assert!(!should_apply_async_editor_result(0, 1, Some("a"), "a"));
    assert!(!should_apply_async_editor_result(1, 0, Some("a"), "a"));

    // Flipping any guard lock from false -> true can never turn a false predicate into true.
    for mask in 0u8..16 {
        let (a, b, c, d) = (
            mask & 1 != 0,
            mask & 2 != 0,
            mask & 4 != 0,
            mask & 8 != 0,
        );
        let base_edit = can_edit_editor_buffer(a, b, c, d);
        let base_save = can_save_editor_buffer(a, b, c, d);
        assert!(base_edit || !can_edit_editor_buffer(true, b, c, d));
        assert!(base_edit || !can_edit_editor_buffer(a, true, c, d));
        assert!(base_edit || !can_edit_editor_buffer(a, b, true, d));
        assert!(base_edit || !can_edit_editor_buffer(a, b, c, true));
        assert!(base_save || !can_save_editor_buffer(true, b, c, d));
        assert!(base_save || !can_save_editor_buffer(a, true, c, d));
        assert!(base_save || !can_save_editor_buffer(a, b, true, d));
        assert!(base_save || !can_save_editor_buffer(a, b, c, true));
    }
}

#[test]
fn save_and_undo_messages_handle_empty_missing_tool_and_exact_error_bounds() {
    let exact_ok: String = std::iter::repeat_n('错', EDITOR_ERROR_MAX_CHARS).collect();
    let exact_over: String = std::iter::repeat_n('错', EDITOR_ERROR_MAX_CHARS + 1).collect();
    let outcomes = [
        LiveReloadOutcome::MissingTool(""),
        LiveReloadOutcome::MissingTool("\u{202E}\u{0080}\t"),
        LiveReloadOutcome::Failed(exact_ok),
        LiveReloadOutcome::Failed(exact_over),
    ];
    for loc in UiLocale::ALL {
        for outcome in &outcomes {
            for is_polkit in [false, true] {
                let (warn, msg) = format_save_success_message(is_polkit, outcome, loc);
                assert_eq!(warn, matches!(outcome, LiveReloadOutcome::Failed(_)));
                assert!(!msg.is_empty());
                assert_clean_single_line(&msg);
            }
            let (warn, msg) = format_undo_success_message(outcome, loc);
            assert_eq!(warn, matches!(outcome, LiveReloadOutcome::Failed(_)));
            assert!(!msg.is_empty());
            assert_clean_single_line(&msg);
        }
    }
}
