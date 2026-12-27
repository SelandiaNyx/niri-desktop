//! Unit tests for `omniray::query_engine` Omni-Ray v5/v6 instant calculators
//! (`vercmp`, `exit`, `oncal`, `ppi`, `mask`, `freq`/`period`, `base`) and
//! clipboard / command-prefix mode-isolation guarantees.

use super::super::*;
use super::{mk_test_desktop_app, mk_test_shell_model};

#[test]
fn omniray_v5_vercmp_ranks_calc_first_and_reports_epoch_ordering() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("vercmp-gui", "Vercmp GUI", "vercmp")]);
    let hits = build_omni_items(&model, OmniMode::Apps, "vercmp 1:2.0-1 2.5-1");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for vercmp query, got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains('>'),
        "expected epoch 1:2.0-1 > 2.5-1 comparison, got: {combined}"
    );

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=vercmp 1:2.0-1 2.5-1"),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=vercmp 1:2.0-1 2.5-1");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v5_exit_203_ranks_systemd_exec_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    for query in ["exit 203", "exitcode 203"] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
        let combined = format!("{} {}", eval.primary_output, eval.subtitle).to_ascii_uppercase();
        assert!(combined.contains("203"), "expected 203 in: {combined}");
        assert!(combined.contains("EXEC"), "expected EXEC in: {combined}");
    }
}

#[test]
fn omniray_v5_exit_137_ranks_sigkill_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    let hits = build_omni_items(&model, OmniMode::Apps, "exit 137");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for 'exit 137', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle).to_ascii_uppercase();
    assert!(combined.contains("137"), "expected 137 in: {combined}");
    assert!(
        combined.contains("SIGKILL") || combined.contains("KILL"),
        "expected SIGKILL/KILL in: {combined}"
    );
}

#[test]
fn omniray_v5_oncal_daily_ranks_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    for query in ["oncal daily", "oncalendar daily"] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
    }
}

#[test]
fn omniray_v5_oncal_weekday_range_ranks_calc_first() {
    let model = mk_test_shell_model(Vec::new());
    let hits = build_omni_items(&model, OmniMode::Apps, "oncal Mon..Fri 09:00");
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for weekday oncal query, got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains("09:00") || combined.contains("9:00"),
        "expected schedule time 09:00 in: {combined}"
    );
}

#[test]
fn omniray_v5_bare_keywords_never_hijack_app_or_studio_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("vercmp", "vercmp", "package"),
        mk_test_desktop_app("exit", "exit", "shell"),
        mk_test_desktop_app("oncal", "oncal", "calendar"),
    ]);

    for bare in ["vercmp", "vercmp ", "exit", "exit ", "oncal", "oncal "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for alias in ["exitcode", "oncalendar"] {
        let hits = build_omni_items(&model, OmniMode::Apps, alias);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare alias '{alias}' must never emit Calc item: {hits:?}"
        );
    }

    for palette_q in ["vercmp", "exit", "oncal", "exitcode", "oncalendar"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v5_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "vercmp 1:2.0-1 2.5-1",
        "exit 203",
        "exit 137",
        "oncal daily",
        "oncal Mon..Fri 09:00",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v5 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}

#[test]
fn omniray_v6_ppi_ranks_calc_first_and_reports_density_and_logical_size() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ppi-tool", "PPI Tool", "ppi")]);
    let query = "ppi 3840x2160 27\"";
    let hits = build_omni_items(&model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty());
    assert!(!eval.subtitle.is_empty());
    assert!(eval.color.is_none());
    let combined = format!("{} {}", eval.primary_output, eval.subtitle);
    assert!(
        combined.contains("163"),
        "expected ~163 PPI for 4K 27\", got: {combined}"
    );
    assert!(
        ["2560", "3072", "2194", "1920"]
            .iter()
            .any(|w| combined.contains(w))
            && ["1440", "1728", "1234", "1080"]
                .iter()
                .any(|h| combined.contains(h)),
        "expected logical viewport dimensions in: {combined}"
    );

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=ppi 3840x2160 27\""),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=ppi 3840x2160 27\"");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v6_mask_converts_between_dotted_quad_and_cidr() {
    let model = mk_test_shell_model(Vec::new());

    let dotted_hits = build_omni_items(&model, OmniMode::Apps, "mask 255.255.255.0");
    let Some(OmniItem::Calc(dotted_eval)) = dotted_hits.first() else {
        panic!("expected top-ranked Calc item for 'mask 255.255.255.0', got {dotted_hits:?}");
    };
    assert!(!dotted_eval.primary_output.is_empty());
    assert!(!dotted_eval.subtitle.is_empty());
    assert!(dotted_eval.color.is_none());
    let dotted_combined = format!("{} {}", dotted_eval.primary_output, dotted_eval.subtitle);
    assert!(
        dotted_combined.contains("/24"),
        "expected /24 in: {dotted_combined}"
    );

    let cidr_hits = build_omni_items(&model, OmniMode::Apps, "mask /24");
    let Some(OmniItem::Calc(cidr_eval)) = cidr_hits.first() else {
        panic!("expected top-ranked Calc item for 'mask /24', got {cidr_hits:?}");
    };
    assert!(!cidr_eval.primary_output.is_empty());
    assert!(!cidr_eval.subtitle.is_empty());
    assert!(cidr_eval.color.is_none());
    let cidr_combined = format!("{} {}", cidr_eval.primary_output, cidr_eval.subtitle);
    assert!(
        cidr_combined.contains("255.255.255.0"),
        "expected 255.255.255.0 in: {cidr_combined}"
    );
}

#[test]
fn omniray_v6_freq_and_period_convert_cleanly() {
    let model = mk_test_shell_model(Vec::new());

    let freq_hits = build_omni_items(&model, OmniMode::Apps, "freq 240hz");
    let Some(OmniItem::Calc(freq_eval)) = freq_hits.first() else {
        panic!("expected top-ranked Calc item for 'freq 240hz', got {freq_hits:?}");
    };
    assert!(!freq_eval.primary_output.is_empty());
    assert!(!freq_eval.subtitle.is_empty());
    assert!(freq_eval.color.is_none());
    let freq_combined = format!("{} {}", freq_eval.primary_output, freq_eval.subtitle);
    assert!(
        freq_combined.contains("4.16") || freq_combined.contains("4.17"),
        "expected ~4.167 ms period for 240hz, got: {freq_combined}"
    );

    let period_hits = build_omni_items(&model, OmniMode::Apps, "period 16.667ms");
    let Some(OmniItem::Calc(period_eval)) = period_hits.first() else {
        panic!("expected top-ranked Calc item for 'period 16.667ms', got {period_hits:?}");
    };
    assert!(!period_eval.primary_output.is_empty());
    assert!(!period_eval.subtitle.is_empty());
    assert!(period_eval.color.is_none());
    let period_combined = format!("{} {}", period_eval.primary_output, period_eval.subtitle);
    assert!(
        period_combined.contains("60") || period_combined.contains("59.99"),
        "expected ~60 Hz for 16.667ms, got: {period_combined}"
    );
}

#[test]
fn omniray_v6_base_converts_hex_and_octal_literals() {
    let model = mk_test_shell_model(Vec::new());

    for (query, expected) in [("base 0xff", "255"), ("base 0o755", "493")] {
        let hits = build_omni_items(&model, OmniMode::Apps, query);
        let Some(OmniItem::Calc(eval)) = hits.first() else {
            panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
        };
        assert!(!eval.primary_output.is_empty());
        assert!(!eval.subtitle.is_empty());
        assert!(eval.color.is_none());
        let combined = format!("{} {}", eval.primary_output, eval.subtitle);
        assert!(
            combined.contains(expected),
            "expected '{expected}' for '{query}', got: {combined}"
        );
    }
}

#[test]
fn omniray_v6_bare_keywords_never_hijack_app_or_studio_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("ppi", "ppi", "display"),
        mk_test_desktop_app("dpi", "dpi", "display"),
        mk_test_desktop_app("mask", "mask", "network"),
        mk_test_desktop_app("netmask", "netmask", "network"),
        mk_test_desktop_app("freq", "freq", "timing"),
        mk_test_desktop_app("period", "period", "timing"),
        mk_test_desktop_app("base", "base", "radix"),
        mk_test_desktop_app("radix", "radix", "radix"),
    ]);

    for bare in [
        "ppi", "ppi ", "dpi", "mask", "mask ", "netmask", "freq", "freq ", "period", "base",
        "base ", "radix",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in [
        "ppi", "dpi", "mask", "netmask", "freq", "period", "base", "radix",
    ] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v6_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "ppi 3840x2160 27\"",
        "mask 255.255.255.0",
        "mask /24",
        "freq 240hz",
        "period 16.667ms",
        "base 0xff",
        "base 0o755",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v6 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}
