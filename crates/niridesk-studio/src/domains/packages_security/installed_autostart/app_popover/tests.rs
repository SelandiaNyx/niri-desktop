//! Unit tests for `app_popover` display-text sanitization, desktop ID validation, and sibling
//! autostart / CPU-affinity helper contracts consumed by the popover sections.
//!
//! - **Owns**: Pure deterministic unit tests requiring no GTK display server, host files, or env mutations.
//! - **Does NOT own**: Live Wayland popover rendering or `niridesk-sys` filesystem persistence tests.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, CpuTopologyInfo, is_waydroid_container_desktop_id,
    waydroid_subapp_android_package,
};

use super::super::helpers::{
    CpuPresetKind, autostart_status_caption, build_cpu_presets_for_topology, cpu_preset_label,
    format_compact_cpu_pin_badge, matching_cpu_preset,
};
use super::sanitize::{
    MAX_APP_TITLE_CHARS, MAX_DESKTOP_ID_CHARS, sanitize_display_text,
};
use niridesk_sys::validate_desktop_id as validate_app_desktop_id;
const MAX_ERROR_CHARS: usize = 200;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_autostart_entry(desktop_id: &str, enabled: bool, is_system_provided: bool) -> AutostartEntry {
    AutostartEntry {
        desktop_id: desktop_id.to_string(),
        name: "Sample App".to_string(),
        comment: String::new(),
        icon: None,
        exec: "sample-app".to_string(),
        enabled,
        is_system_provided,
        restriction: None,
        review: None,
        can_undo: false,
        user_override_path: None,
        source_path: PathBuf::from(if is_system_provided {
            "system/sample-app.desktop"
        } else {
            "user/sample-app.desktop"
        }),
    }
}

fn make_hybrid_topology(has_smt: bool) -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Synthetic Hybrid CPU".to_string(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: vec![4, 5, 6, 7],
        ht_thread_ids: if has_smt { vec![8, 9, 10, 11] } else { Vec::new() },
        all_online_ids: if has_smt {
            vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
        } else {
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        },
        is_hybrid: true,
        has_smt,
    }
}

#[test]
fn sanitize_display_text_collapses_controls_strips_bidi_and_trims_before_ellipsis() {
    // CR/LF/TAB and Unicode whitespace runs must collapse to a single space BEFORE is_control(),
    // while Bidi overrides and remaining control characters are stripped cleanly.
    let dirty = "  Alpha\r\n\t\u{202E}Beta\u{0007}\u{2066}  \u{00A0}Gamma\u{061C}\u{200F}\n ";
    assert_eq!(sanitize_display_text(dirty, 64), "Alpha Beta Gamma");

    // Truncation must trim any trailing space immediately before inserting `'…'`.
    assert_eq!(sanitize_display_text("Hello   World", 7), "Hello…");
    assert_eq!(sanitize_display_text("Hi there", 4), "Hi…");

    // Exact fit with trailing whitespace/control/Bidi characters must NOT spuriously truncate.
    assert_eq!(
        sanitize_display_text("Hello World  \r\n\t\u{202E}", 11),
        "Hello World"
    );

    // Degenerate caps behave predictably.
    assert_eq!(sanitize_display_text("Anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_and_c0_c1_controls_exhaustively() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(
            sanitize_display_text(&format!("left{ch}right"), 32),
            "leftright",
            "expected Bidi/invisible char {ch:?} to be stripped"
        );
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 32),
            "",
            "expected standalone Bidi/invisible char {ch:?} to vanish"
        );
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_display_text(&format!("a{ch}b"), 16),
            expected,
            "unexpected control handling for {ch:?}"
        );
    }
    assert_eq!(seen, 65);
}

#[test]
fn sanitize_display_text_handles_empty_unicode_spaces_and_degenerate_caps() {
    for blank in [
        "",
        "   ",
        "\t\r\n\u{000B}\u{000C}\u{0085}",
        "\u{00A0}\u{2003}\u{2028}\u{2029}\u{3000}",
        " \u{202E}\u{2066}\x07\x1b\u{FEFF} ",
    ] {
        assert_eq!(sanitize_display_text(blank, 64), "", "input={blank:?}");
    }

    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀\u{200B} ", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("你好世界!", 4), "你好世…");
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("a b c", 3), "a…");
}

#[test]
fn sanitize_display_text_enforces_popover_char_caps_on_multibyte_inputs() {
    for (cap, label) in [
        (MAX_APP_TITLE_CHARS, "title"),
        (MAX_DESKTOP_ID_CHARS, "desktop_id"),
        (MAX_ERROR_CHARS, "error"),
    ] {
        let exact_cjk = "测".repeat(cap);
        assert_eq!(
            sanitize_display_text(&exact_cjk, cap),
            exact_cjk,
            "{label}: exact-fit CJK must not truncate"
        );

        let exact_with_noise = format!("\u{202E}{exact_cjk}  \r\n\x07\u{FEFF}");
        assert_eq!(
            sanitize_display_text(&exact_with_noise, cap),
            exact_cjk,
            "{label}: exact-fit with trailing noise must not truncate"
        );

        let over_by_one = format!("{exact_cjk}🦀");
        let clipped = sanitize_display_text(&over_by_one, cap);
        assert!(clipped.ends_with('…'), "{label}: expected ellipsis");
        assert_eq!(clipped.chars().count(), cap, "{label}: scalar cap violated");

        let spaced = "应用 ".repeat(cap);
        let clipped_spaced = sanitize_display_text(&spaced, cap);
        assert!(clipped_spaced.ends_with('…'), "{label}: expected ellipsis");
        assert!(
            !clipped_spaced.ends_with(" …"),
            "{label}: trailing space before ellipsis must be trimmed"
        );
        assert!(clipped_spaced.chars().count() <= cap, "{label}: cap exceeded");
    }
}

#[test]
fn validate_app_desktop_id_accepts_valid_and_rejects_traversal_or_control() {
    for valid in [
        "org.mozilla.firefox.desktop",
        "Waydroid.desktop",
        "waydroid.com.bilibili.azurlane.desktop",
    ] {
        assert!(
            validate_app_desktop_id(valid).is_ok(),
            "expected valid desktop_id: {valid:?}"
        );
    }

    for invalid in [
        "",
        ".desktop",
        " leading.desktop",
        "trailing.desktop ",
        "../escape.desktop",
        "sub/app.desktop",
        "sub\\app.desktop",
        "bad\nid.desktop",
        "bad\0id.desktop",
        "not-a-desktop-file.txt",
    ] {
        assert!(
            validate_app_desktop_id(invalid).is_err(),
            "expected invalid desktop_id to be rejected: {invalid:?}"
        );
    }
}

#[test]
fn validate_app_desktop_id_accepts_special_valid_xdg_names() {
    for valid in [
        "a.desktop",
        "my-app_v2+beta.desktop",
        "org.example.App Name.desktop",
        "应用.desktop",
        "waydroid.desktop.desktop",
        "UPPER_CASE.desktop",
    ] {
        assert!(
            validate_app_desktop_id(valid).is_ok(),
            "expected valid XDG desktop_id: {valid:?}"
        );
    }
}

#[test]
fn validate_app_desktop_id_rejects_all_bidi_controls_dots_case_and_sanitizes_errors() {
    let mut bad_ids: Vec<String> = vec![
        "foo..bar.desktop".to_string(),
        "app..desktop".to_string(),
        "a/../b.desktop".to_string(),
        "APP.DESKTOP".to_string(),
        "app.Desktop".to_string(),
        "\u{00A0}app.desktop".to_string(),
        "app.desktop\u{00A0}".to_string(),
        "\tapp.desktop".to_string(),
        "app.desktop\n".to_string(),
        "app\r.desktop".to_string(),
        "app\x07.desktop".to_string(),
        "app\x1b[31m.desktop".to_string(),
        "app\u{0085}.desktop".to_string(),
        "app\u{009F}.desktop".to_string(),
        "app\x7f.desktop".to_string(),
    ];
    for ch in ALL_17_BIDI_CHARS {
        bad_ids.push(format!("org.{ch}example.desktop"));
        bad_ids.push(format!("org.example.desktop{ch}"));
    }

    for invalid in bad_ids {
        let err = validate_app_desktop_id(&invalid)
            .expect_err(&format!("expected rejection for {invalid:?}"));
        let clean = sanitize_display_text(&err.to_string(), MAX_ERROR_CHARS);
        assert!(!clean.is_empty(), "sanitized error must remain informative");
        assert!(clean.chars().count() <= MAX_ERROR_CHARS);
        assert!(
            !clean
                .chars()
                .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c)),
            "sanitized error still contains control/Bidi chars: {clean:?}"
        );
    }
}

#[test]
fn waydroid_branch_classifiers_align_with_desktop_id_validation() {
    assert!(validate_app_desktop_id("Waydroid.desktop").is_ok());
    assert!(is_waydroid_container_desktop_id("Waydroid.desktop"));
    assert!(is_waydroid_container_desktop_id("waydroid.desktop"));
    assert_eq!(waydroid_subapp_android_package("Waydroid.desktop"), None);

    let subapp = "waydroid.com.example.Game_01.desktop";
    assert!(validate_app_desktop_id(subapp).is_ok());
    assert!(!is_waydroid_container_desktop_id(subapp));
    assert_eq!(
        waydroid_subapp_android_package(subapp).as_deref(),
        Some("com.example.game_01")
    );

    // Malformed Waydroid-prefixed IDs must not classify as valid Android sub-apps.
    assert_eq!(waydroid_subapp_android_package("waydroid..desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid.a..b.desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid.bad-pkg.desktop"), None);
    assert_eq!(waydroid_subapp_android_package("org.mozilla.firefox.desktop"), None);

    // Double-extension stays non-container and extracts `"desktop"` stem; uppercase suffix fails validator.
    assert!(validate_app_desktop_id("waydroid.desktop.desktop").is_ok());
    assert!(!is_waydroid_container_desktop_id("waydroid.desktop.desktop"));
    assert_eq!(
        waydroid_subapp_android_package("waydroid.desktop.desktop").as_deref(),
        Some("desktop")
    );
    assert!(validate_app_desktop_id("waydroid.com.example.app.DESKTOP").is_err());
}

#[test]
fn autostart_status_caption_distinguishes_all_states_and_passes_i18n() {
    let sys_on = make_autostart_entry("sys-on.desktop", true, true);
    let user_on = make_autostart_entry("user-on.desktop", true, false);
    let sys_masked = make_autostart_entry("sys-off.desktop", false, true);
    let user_off = make_autostart_entry("user-off.desktop", false, false);

    let cases = [
        Some(&sys_on),
        Some(&user_on),
        Some(&sys_masked),
        Some(&user_off),
        None,
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let mut captions = Vec::new();
        for entry in cases {
            let cap = autostart_status_caption(entry, loc);
            assert!(!cap.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, cap),
                Ok(()),
                "autostart caption failed i18n ({loc:?}): {cap:?}"
            );
            assert!(!captions.contains(&cap), "duplicate caption: {cap:?}");
            captions.push(cap);
        }
    }
}

#[test]
fn cpu_presets_and_badges_handle_hybrid_uniform_single_core_and_unsorted_slices() {
    // 1. Hybrid with SMT exposes all 4 presets; unsorted/duplicated slices match cleanly.
    let hybrid_smt = make_hybrid_topology(true);
    let kinds: Vec<CpuPresetKind> = build_cpu_presets_for_topology(&hybrid_smt)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        kinds,
        vec![
            CpuPresetKind::Auto,
            CpuPresetKind::PCores,
            CpuPresetKind::ECores,
            CpuPresetKind::Physical,
        ]
    );
    assert_eq!(
        matching_cpu_preset(Some(&[3, 1, 1, 0, 2]), &hybrid_smt),
        Some(CpuPresetKind::PCores)
    );
    assert_eq!(
        matching_cpu_preset(Some(&[7, 5, 4, 6, 4]), &hybrid_smt),
        Some(CpuPresetKind::ECores)
    );
    assert_eq!(
        matching_cpu_preset(Some(&[7, 0, 6, 1, 5, 2, 4, 3]), &hybrid_smt),
        Some(CpuPresetKind::Physical)
    );
    assert_eq!(
        matching_cpu_preset(
            Some(&[11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 0]),
            &hybrid_smt
        ),
        Some(CpuPresetKind::Auto)
    );
    assert_eq!(matching_cpu_preset(Some(&[0, 5]), &hybrid_smt), None);
    assert_eq!(
        format_compact_cpu_pin_badge(&[5, 0, 5], &hybrid_smt, UiLocale::ZhCn),
        "2 核"
    );
    assert_eq!(
        format_compact_cpu_pin_badge(&[5, 0, 5], &hybrid_smt, UiLocale::EnUs),
        "2 CPUs"
    );

    // 2. Hybrid without SMT omits Physical preset.
    let hybrid_no_smt = make_hybrid_topology(false);
    let kinds_no_smt: Vec<CpuPresetKind> = build_cpu_presets_for_topology(&hybrid_no_smt)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        kinds_no_smt,
        vec![CpuPresetKind::Auto, CpuPresetKind::PCores, CpuPresetKind::ECores]
    );

    // 3. Uniform non-SMT, single-core, and empty topologies expose only Auto without panicking.
    for topo in [
        CpuTopologyInfo {
            model_name: "Uniform 4C".to_string(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0, 1, 2, 3],
            is_hybrid: false,
            has_smt: false,
        },
        CpuTopologyInfo {
            model_name: "Single Core".to_string(),
            cpus: Vec::new(),
            p_core_ids: vec![0],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0],
            is_hybrid: false,
            has_smt: false,
        },
        CpuTopologyInfo {
            model_name: "Empty".to_string(),
            cpus: Vec::new(),
            p_core_ids: Vec::new(),
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: Vec::new(),
            is_hybrid: false,
            has_smt: false,
        },
    ] {
        let presets = build_cpu_presets_for_topology(&topo);
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0], (CpuPresetKind::Auto, None));
        assert_eq!(matching_cpu_preset(None, &topo), Some(CpuPresetKind::Auto));
        assert_eq!(matching_cpu_preset(Some(&[]), &topo), Some(CpuPresetKind::Auto));
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let empty_badge = format_compact_cpu_pin_badge(&[], &topo, loc);
            assert_eq!(validate_single_language_copy(loc, &empty_badge), Ok(()));
        }
    }

    for kind in [
        CpuPresetKind::Auto,
        CpuPresetKind::PCores,
        CpuPresetKind::ECores,
        CpuPresetKind::Physical,
    ] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let lbl = cpu_preset_label(kind, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
    }
}

#[test]
fn label_truncation_is_independent_of_identity_and_unicode_whitespace_checks() {
    let suffix = ".desktop";
    let exact_len_id = format!("{}{suffix}", "a".repeat(MAX_DESKTOP_ID_CHARS - suffix.len()));
    assert_eq!(exact_len_id.chars().count(), MAX_DESKTOP_ID_CHARS);
    assert!(
        validate_app_desktop_id(&exact_len_id).is_ok(),
        "exact MAX_DESKTOP_ID_CHARS desktop_id should be accepted"
    );

    let over_len_id = format!("a{exact_len_id}");
    assert_eq!(over_len_id.chars().count(), MAX_DESKTOP_ID_CHARS + 1);
    assert!(validate_app_desktop_id(&over_len_id).is_ok());
    assert_eq!(sanitize_display_text(&over_len_id,MAX_DESKTOP_ID_CHARS).chars().count(),MAX_DESKTOP_ID_CHARS);

    for ws in [
        '\u{1680}', '\u{2000}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ] {
        assert!(
            validate_app_desktop_id(&format!("{ws}app.desktop")).is_err(),
            "leading Unicode whitespace {ws:?} must be rejected"
        );
        assert!(
            validate_app_desktop_id(&format!("app.desktop{ws}")).is_err(),
            "trailing Unicode whitespace {ws:?} must be rejected"
        );
    }

    for traversal in ["./app.desktop", "app/..desktop", "..desktop"] {
        assert!(
            validate_app_desktop_id(traversal).is_err(),
            "traversal-like desktop_id {traversal:?} must be rejected"
        );
    }
}

#[test]
fn sanitize_display_text_handles_combining_marks_and_boundary_whitespace_runs() {
    // Bidi/invisible chars wedged inside whitespace must collapse to a single space.
    assert_eq!(
        sanitize_display_text("Alpha \u{200B} \u{202E} \t Beta", 64),
        "Alpha Beta"
    );
    // Combining marks are printable Unicode scalars and must stay intact.
    assert_eq!(sanitize_display_text("Cafe\u{0301} na\u{00EF}ve", 64), "Cafe\u{0301} na\u{00EF}ve");
    assert_eq!(sanitize_display_text("a\u{0308}b", 64), "a\u{0308}b");

    // Tight caps with leading noise and space right at truncation boundary.
    assert_eq!(sanitize_display_text("\u{FEFF}  ab cd", 2), "a…");
    assert_eq!(sanitize_display_text("\u{202E}ab cd", 3), "ab…");
    assert_eq!(sanitize_display_text("🦀 🦀", 2), "🦀…");
    assert_eq!(sanitize_display_text("🦀 🦀", 3), "🦀 🦀");
}

#[test]
fn cpu_presets_handle_sparse_ids_and_uniform_smt_topology() {
    let uniform_smt = CpuTopologyInfo {
        model_name: "Uniform 4C/8T".to_string(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![4, 5, 6, 7],
        all_online_ids: vec![0, 1, 2, 3, 4, 5, 6, 7],
        is_hybrid: false,
        has_smt: true,
    };
    let kinds: Vec<CpuPresetKind> = build_cpu_presets_for_topology(&uniform_smt)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(kinds, vec![CpuPresetKind::Auto, CpuPresetKind::Physical]);
    assert_eq!(
        matching_cpu_preset(Some(&[3, 2, 1, 0]), &uniform_smt),
        Some(CpuPresetKind::Physical)
    );

    let sparse = CpuTopologyInfo {
        model_name: "Sparse Hybrid".to_string(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 4, 8],
        e_core_ids: vec![12, 16],
        ht_thread_ids: vec![20, 24],
        all_online_ids: vec![0, 4, 8, 12, 16, 20, 24],
        is_hybrid: true,
        has_smt: true,
    };
    assert_eq!(
        matching_cpu_preset(Some(&[8, 0, 4, 4]), &sparse),
        Some(CpuPresetKind::PCores)
    );
    assert_eq!(
        matching_cpu_preset(Some(&[16, 12, 16]), &sparse),
        Some(CpuPresetKind::ECores)
    );
    assert_eq!(
        format_compact_cpu_pin_badge(&[16, 0, 16, 8], &sparse, UiLocale::EnUs),
        "3 CPUs"
    );
    assert_eq!(
        format_compact_cpu_pin_badge(&[16, 0, 16, 8], &sparse, UiLocale::ZhCn),
        "3 核"
    );
}
