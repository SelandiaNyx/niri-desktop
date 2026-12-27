//! Pure-Rust unit tests for `configs_audit::config_editor::file_loader`.
//!
//! - **What this file owns**: Deterministic assertions for `format_display_config_path`
//!   (all 17 Unicode Bidi/invisible chars, all 65 C0/C1 controls, Unicode whitespace collapsing,
//!   relative/empty/root resolution, UTF-8/metachar preservation, and idempotence) and
//!   `resolve_editor_access_tier_copy` (tier precedence, `ro_tip` forwarding, `entry_exists`
//!   wording, backup badge kinds/counts, distinct labels, and single-language copy hygiene).
//! - **Explicitly does NOT touch**: No GTK widgets, no D-Bus, no env mutation, and no host paths.

use std::collections::HashSet;
use std::path::Path;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::weak_and_load::{format_display_config_path, resolve_editor_access_tier_copy};
use crate::domains::BadgeKind;
use crate::domains::sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Canonical 18 non-ASCII, non-control Unicode whitespace scalar values (`char::is_whitespace`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn format_display_config_path_strips_bidi_and_control_chars() {
    let clean = format_display_config_path(Path::new("/etc/niri/\u{202E}config\u{0007}.kdl"));
    assert_eq!(clean, "/etc/niri/config.kdl");

    let rel = format_display_config_path(Path::new("conf/input\u{2066}.kdl"));
    assert!(rel.starts_with('/'));
    assert!(rel.ends_with("conf/input.kdl"));
    assert!(!rel.contains('\u{2066}'));
}

#[test]
fn format_display_config_path_strips_all_17_bidi_and_invisible_chars() {
    for ch in ALL_17_BIDI_CHARS {
        let embedded = format!("/etc/niri/cfg{ch}name.kdl");
        let out = format_display_config_path(Path::new(&embedded));
        assert_eq!(out, "/etc/niri/cfgname.kdl", "failed embedded {ch:?}");
        assert!(!out.chars().any(is_bidi_or_invisible_format));

        let standalone = format!("/etc/{ch}/file.kdl");
        let out2 = format_display_config_path(Path::new(&standalone));
        assert_eq!(out2, "/etc//file.kdl", "failed standalone {ch:?}");
    }
}

#[test]
fn format_display_config_path_handles_all_c0_and_c1_controls() {
    let controls = all_65_c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let raw = format!("/etc/niri/a{ch}b.kdl");
        let out = format_display_config_path(Path::new(&raw));
        // All 6 whitespace controls (`\t`, `\n`, VT, FF, `\r`, NEL) collapse to `' '`
        // whitespace-first, matching `niridesk_sys::text_sanitize::sanitize_single_line`.
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "/etc/niri/a b.kdl"
        } else {
            "/etc/niri/ab.kdl"
        };
        assert_eq!(out, expected, "unexpected output for control {ch:?}");
        assert!(!out.chars().any(char::is_control));
    }
}

#[test]
fn format_display_config_path_collapses_all_18_unicode_ws_chars() {
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !c.is_ascii())
    );
    for ws in UNICODE_WS_18 {
        let embedded = format!("/etc/niri/a{ws}b.kdl");
        let out = format_display_config_path(Path::new(&embedded));
        assert_eq!(out, "/etc/niri/a b.kdl", "failed embedded ws {ws:?}");
        assert!(!out.contains(ws));

        let repeated = format!("/etc/niri/a{ws}{ws}b.kdl{ws}");
        assert_eq!(
            format_display_config_path(Path::new(&repeated)),
            "/etc/niri/a b.kdl",
            "failed repeated/trailing ws {ws:?}"
        );

        let after_root = format!("/{ws}a.kdl");
        assert_eq!(
            format_display_config_path(Path::new(&after_root)),
            "/ a.kdl",
            "failed post-root ws {ws:?}"
        );
    }

    let all_ws: String = UNICODE_WS_18.iter().collect();
    let combined = format!("/etc/niri/a{all_ws}b.kdl{all_ws}");
    assert_eq!(format_display_config_path(Path::new(&combined)), "/etc/niri/a b.kdl");
}

#[test]
fn format_display_config_path_mixed_hostile_cluster_ansi_and_long_paths() {
    let bidi: String = ALL_17_BIDI_CHARS.iter().collect();
    let ctrls: String = all_65_c0_del_c1_controls().into_iter().collect();
    let ws: String = UNICODE_WS_18.iter().collect();
    let hostile = format!("/etc/niri/{bidi}alpha{ctrls}{ws}beta{bidi}.kdl{ws}{bidi}");
    let out = format_display_config_path(Path::new(&hostile));
    assert_eq!(out, "/etc/niri/alpha beta.kdl");
    assert!(!out.chars().any(char::is_control));
    assert!(!out.chars().any(is_bidi_or_invisible_format));
    assert!(!out.ends_with(' '));

    // ANSI CSI/OSC sequences are stripped cleanly, and VT/FF/NEL between escapes collapse to `' '`.
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/\x1b[31mcfg.kdl")),
        "/etc/niri/cfg.kdl"
    );
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/\x1b]0;title\x07cfg.kdl")),
        "/etc/niri/cfg.kdl"
    );
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/a\x1b[31m\x0b\x0c\u{0085}\x1b[0mb.kdl")),
        "/etc/niri/a b.kdl"
    );

    let ws_rel = format_display_config_path(Path::new("  \t\u{00A0}\u{3000}"));
    assert!(!ws_rel.ends_with(' '));
    assert!(ws_rel.starts_with('/'));

    let long_seg = "x".repeat(4096);
    let long_path = format!("/etc/niri/{long_seg}.kdl");
    let long_out = format_display_config_path(Path::new(&long_path));
    assert_eq!(long_out, long_path);
    assert_eq!(format_display_config_path(Path::new(&long_out)), long_out);
}

#[test]
fn format_display_config_path_collapses_unicode_and_mixed_whitespace() {
    let raw = "/etc/niri/\r\n\t\u{00A0}\u{2003}my\u{2028}dir\u{2029}\u{3000}cfg.kdl \t\r\n\x07\u{202E} ";
    let clean = format_display_config_path(Path::new(raw));
    assert_eq!(clean, "/etc/niri/ my dir cfg.kdl");
    assert!(!clean.ends_with(' '));

    let trailing_only = format_display_config_path(Path::new("/ \t\r\n\u{00A0}\x07\u{202E}\u{FEFF}"));
    assert_eq!(trailing_only, "/");
}

#[test]
fn format_display_config_path_preserves_utf8_and_shell_metacharacters() {
    let raw = "/opt/配置 🦀/app's \"dir\" $HOME & 100% \\a;b`c`.kdl";
    let clean = format_display_config_path(Path::new(raw));
    assert_eq!(clean, raw);
}

#[test]
fn format_display_config_path_resolves_relative_empty_and_root_paths() {
    assert_eq!(format_display_config_path(Path::new("/")), "/");

    let cwd_expected = std::env::current_dir()
        .map(|p| format_display_config_path(&p.join("")))
        .unwrap_or_else(|_| "/".to_string());
    assert_eq!(format_display_config_path(Path::new("")), cwd_expected);

    let rel_plain = format_display_config_path(Path::new("conf/input.kdl"));
    assert!(rel_plain.starts_with('/'));
    assert!(rel_plain.ends_with("/conf/input.kdl") || rel_plain == "/conf/input.kdl");

    let rel_dot = format_display_config_path(Path::new("./sub/a\u{202E}b.kdl"));
    assert!(rel_dot.starts_with('/'));
    assert!(rel_dot.ends_with("/./sub/ab.kdl"));

    let rel_parent = format_display_config_path(Path::new("../other/file\x07.kdl"));
    assert!(rel_parent.starts_with('/'));
    assert!(rel_parent.ends_with("/../other/file.kdl"));
}

#[test]
fn format_display_config_path_is_idempotent() {
    let samples = [
        "/etc/niri/\u{202E}config\u{0007}.kdl",
        "/etc/niri/a\r\n\tb\u{00A0}\u{3000}c.kdl   ",
        "/etc/niri/x\u{000B}y\u{000C}z\u{0085}w.kdl",
        "conf/relative\u{2066}\tfile.kdl ",
        "/",
        "",
        "/ \t\n\x07\u{FEFF}",
    ];
    for sample in samples {
        let once = format_display_config_path(Path::new(sample));
        let twice = format_display_config_path(Path::new(&once));
        assert_eq!(twice, once, "not idempotent for {sample:?}");
        assert!(!once.ends_with(' '));
        assert!(!once.chars().any(char::is_control));
        assert!(!once.chars().any(is_bidi_or_invisible_format));
    }
}

#[test]
fn editor_access_tier_badges_and_messages_pass_single_language_audit() {
    let tiers = [
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (false, false, false),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
        for (entry_ro, global_ro, entry_polkit) in tiers {
            for exists in [false, true] {
                for backup_count in [0_usize, 1, 2, 100] {
                    let copy = resolve_editor_access_tier_copy(
                        entry_ro,
                        global_ro,
                        entry_polkit,
                        exists,
                        backup_count,
                        ro_tip,
                        loc,
                    );
                    assert_eq!(validate_single_language_copy(d_loc, copy.ro_label), Ok(()));
                    assert_eq!(validate_single_language_copy(d_loc, copy.save_tooltip), Ok(()));
                    if let Some(tip) = copy.undo_tooltip {
                        assert_eq!(validate_single_language_copy(d_loc, tip), Ok(()));
                    }
                    assert_eq!(validate_single_language_copy(d_loc, &copy.backup_label), Ok(()));
                    assert_eq!(validate_single_language_copy(d_loc, copy.status_text), Ok(()));
                }
            }
        }
    }
}

#[test]
fn editor_access_tier_entry_ro_overrides_all_other_flags() {
    let custom_tip = "CUSTOM_RO_SENTINEL";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let baseline =
            resolve_editor_access_tier_copy(true, false, false, false, 0, custom_tip, loc);
        assert_eq!(baseline.ro_kind, BadgeKind::Warn);
        assert_eq!(baseline.backup_kind, BadgeKind::Neutral);
        assert_eq!(baseline.undo_tooltip, None);
        assert_ne!(baseline.save_tooltip, custom_tip);
        assert_eq!(baseline.backup_label, tr(loc, "只读文件", "Read-Only"));

        for global_ro in [false, true] {
            for entry_polkit in [false, true] {
                for exists in [false, true] {
                    for backups in [0_usize, 1, 7, usize::MAX] {
                        let copy = resolve_editor_access_tier_copy(
                            true,
                            global_ro,
                            entry_polkit,
                            exists,
                            backups,
                            custom_tip,
                            loc,
                        );
                        assert_eq!(copy.ro_kind, BadgeKind::Warn);
                        assert_eq!(copy.ro_label, baseline.ro_label);
                        assert_eq!(copy.save_tooltip, baseline.save_tooltip);
                        assert_eq!(copy.undo_tooltip, None);
                        assert_eq!(copy.backup_kind, BadgeKind::Neutral);
                        assert_eq!(copy.backup_label, baseline.backup_label);
                        assert_eq!(copy.status_text, baseline.status_text);
                    }
                }
            }
        }
    }
}

#[test]
fn editor_access_tier_global_ro_overrides_polkit_and_forwards_ro_tip() {
    let custom_tip = "CUSTOM_GLOBAL_RO_TIP";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let baseline =
            resolve_editor_access_tier_copy(false, true, false, true, 0, custom_tip, loc);
        assert_eq!(baseline.ro_kind, BadgeKind::Warn);
        assert_eq!(baseline.save_tooltip, custom_tip);
        assert_eq!(baseline.undo_tooltip, Some(custom_tip));
        assert_eq!(baseline.backup_kind, BadgeKind::Neutral);

        for entry_polkit in [false, true] {
            for exists in [false, true] {
                for backups in [0_usize, 1, 5, usize::MAX] {
                    let copy = resolve_editor_access_tier_copy(
                        false,
                        true,
                        entry_polkit,
                        exists,
                        backups,
                        custom_tip,
                        loc,
                    );
                    assert_eq!(copy.ro_kind, BadgeKind::Warn);
                    assert_eq!(copy.ro_label, baseline.ro_label);
                    assert_eq!(copy.save_tooltip, custom_tip);
                    assert_eq!(copy.undo_tooltip, Some(custom_tip));
                    // Preview mode keeps backup badge neutral even when backups exist.
                    assert_eq!(copy.backup_kind, BadgeKind::Neutral);
                    assert_eq!(copy.status_text, baseline.status_text);
                    let expected_bak = if loc.is_zh() {
                        format!("{backups} 份备份")
                    } else {
                        format!("{backups} Backups")
                    };
                    assert_eq!(copy.backup_label, expected_bak);
                }
            }
        }
    }
}

#[test]
fn editor_access_tier_polkit_tracks_exists_and_backup_count() {
    let custom_tip = "UNUSED_RO_TIP";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let exists_copy =
            resolve_editor_access_tier_copy(false, false, true, true, 0, custom_tip, loc);
        let missing_copy =
            resolve_editor_access_tier_copy(false, false, true, false, 0, custom_tip, loc);

        assert_eq!(exists_copy.ro_kind, BadgeKind::Warn);
        assert_eq!(missing_copy.ro_kind, BadgeKind::Warn);
        assert_eq!(exists_copy.ro_label, missing_copy.ro_label);
        assert_ne!(exists_copy.save_tooltip, custom_tip);
        assert!(exists_copy.undo_tooltip.is_some());
        assert_ne!(exists_copy.undo_tooltip, Some(custom_tip));
        assert_eq!(exists_copy.backup_kind, BadgeKind::Neutral);
        assert_ne!(exists_copy.status_text, missing_copy.status_text);

        for exists in [false, true] {
            for backups in [1_usize, 3, usize::MAX] {
                let copy = resolve_editor_access_tier_copy(
                    false, false, true, exists, backups, custom_tip, loc,
                );
                assert_eq!(copy.backup_kind, BadgeKind::Ok);
                let expected_bak = if loc.is_zh() {
                    format!("{backups} 份备份")
                } else {
                    format!("{backups} Backups")
                };
                assert_eq!(copy.backup_label, expected_bak);
            }
        }
    }
}

#[test]
fn editor_access_tier_editable_tracks_exists_and_backup_count() {
    let custom_tip = "UNUSED_RO_TIP";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let exists_copy =
            resolve_editor_access_tier_copy(false, false, false, true, 0, custom_tip, loc);
        let missing_copy =
            resolve_editor_access_tier_copy(false, false, false, false, 0, custom_tip, loc);
        let polkit_copy =
            resolve_editor_access_tier_copy(false, false, true, true, 0, custom_tip, loc);

        assert_eq!(exists_copy.ro_kind, BadgeKind::Accent);
        assert_eq!(missing_copy.ro_kind, BadgeKind::Accent);
        assert_eq!(exists_copy.ro_label, missing_copy.ro_label);
        assert_eq!(exists_copy.undo_tooltip, None);
        assert_ne!(exists_copy.save_tooltip, custom_tip);
        assert_ne!(exists_copy.save_tooltip, polkit_copy.save_tooltip);
        assert_eq!(exists_copy.backup_kind, BadgeKind::Neutral);
        assert_ne!(exists_copy.status_text, missing_copy.status_text);

        for exists in [false, true] {
            for backups in [1_usize, 42, usize::MAX] {
                let copy = resolve_editor_access_tier_copy(
                    false, false, false, exists, backups, custom_tip, loc,
                );
                assert_eq!(copy.backup_kind, BadgeKind::Ok);
                let expected_bak = if loc.is_zh() {
                    format!("{backups} 份备份")
                } else {
                    format!("{backups} Backups")
                };
                assert_eq!(copy.backup_label, expected_bak);
            }
        }
    }
}

#[test]
fn editor_access_tier_labels_and_statuses_are_distinct_across_tiers() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
        let entry_ro = resolve_editor_access_tier_copy(true, false, false, true, 2, ro_tip, loc);
        let global_ro = resolve_editor_access_tier_copy(false, true, false, true, 2, ro_tip, loc);
        let polkit_yes = resolve_editor_access_tier_copy(false, false, true, true, 2, ro_tip, loc);
        let polkit_no = resolve_editor_access_tier_copy(false, false, true, false, 2, ro_tip, loc);
        let edit_yes = resolve_editor_access_tier_copy(false, false, false, true, 2, ro_tip, loc);
        let edit_no = resolve_editor_access_tier_copy(false, false, false, false, 2, ro_tip, loc);

        let labels: HashSet<&str> = [
            entry_ro.ro_label,
            global_ro.ro_label,
            polkit_yes.ro_label,
            edit_yes.ro_label,
        ]
        .into_iter()
        .collect();
        assert_eq!(labels.len(), 4, "tier badges must be pairwise distinct");

        let statuses: HashSet<&str> = [
            entry_ro.status_text,
            global_ro.status_text,
            polkit_yes.status_text,
            polkit_no.status_text,
            edit_yes.status_text,
            edit_no.status_text,
        ]
        .into_iter()
        .collect();
        assert_eq!(statuses.len(), 6, "all 6 tier/existence statuses must be distinct");
    }
}

#[test]
fn format_display_config_path_handles_repeated_slashes_and_trailing_controls() {
    assert_eq!(format_display_config_path(Path::new("//etc///niri//config.kdl")), "//etc///niri//config.kdl");
    assert_eq!(format_display_config_path(Path::new("/etc/niri/\u{0000}\u{001F}\u{007F}\u{009F}")), "/etc/niri/");
    assert_eq!(format_display_config_path(Path::new("/etc/niri/dir/\t\n\u{00A0}\u{3000}")), "/etc/niri/dir/");
    assert_eq!(format_display_config_path(Path::new("/.\u{202E}/..\u{200B}/cfg.kdl")), "/./../cfg.kdl");
}

#[test]
fn format_display_config_path_preserves_scripts_combining_marks_and_strips_bidi() {
    let raw = "/etc/配置/cafe\u{0301}/مرحبا\u{202E}שלום/👩\u{200D}💻.kdl";
    let clean = format_display_config_path(Path::new(raw));
    assert!(!clean.chars().any(is_bidi_or_invisible_format));
    assert!(clean.contains("配置"));
    assert!(clean.contains("cafe\u{0301}"));
    assert!(clean.contains("مرحبا"));
    assert!(clean.contains("שלום"));
    assert_eq!(format_display_config_path(Path::new(&clean)), clean);
}

#[test]
fn format_display_config_path_lone_esc_and_unterminated_csi_osc() {
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/\x1bcfg.kdl")),
        "/etc/niri/cfg.kdl"
    );
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/a\x1b[31;1")),
        "/etc/niri/a"
    );
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/a\x1b]0;unterminated")),
        "/etc/niri/a"
    );
    assert_eq!(
        format_display_config_path(Path::new("/etc/niri/a\x1b[31;1mb\x1b[0mc.kdl")),
        "/etc/niri/abc.kdl"
    );
}

#[test]
fn editor_access_tier_empty_ro_tip_and_backup_zero_vs_one() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let global_ro = resolve_editor_access_tier_copy(false, true, false, true, 0, "", loc);
        assert_eq!(global_ro.save_tooltip, "");
        assert_eq!(global_ro.undo_tooltip, Some(""));
        assert_eq!(global_ro.backup_kind, BadgeKind::Neutral);
        assert_eq!(global_ro.backup_label, if loc.is_zh() { "0 份备份" } else { "0 Backups" });

        let editable_one = resolve_editor_access_tier_copy(false, false, false, true, 1, "", loc);
        assert_eq!(editable_one.backup_kind, BadgeKind::Ok);
        assert_eq!(editable_one.backup_label, if loc.is_zh() { "1 份备份" } else { "1 Backups" });

        let polkit_zero = resolve_editor_access_tier_copy(false, false, true, true, 0, "", loc);
        assert_eq!(polkit_zero.backup_kind, BadgeKind::Neutral);
        assert_eq!(polkit_zero.backup_label, if loc.is_zh() { "0 份备份" } else { "0 Backups" });
    }
}
