//! Unit tests for `performance_gaming::gaming_affinity::cpu_affinity_popover`.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;

use super::formatters::{
    format_core_count_freq_badge, format_cpu_binding_button_label, format_cpu_topology_badge,
    format_ht_group_badge, format_selection_badge, format_waydroid_container_note,
};
use super::sanitize::{
    filter_online_selection, grid_position, initial_online_selection, sanitize_cpu_display_text,
};

#[test]
fn sanitize_cpu_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}Intel\u{2066}Core\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   Ultra\t9\nCPU  ";
    let clean = sanitize_cpu_display_text(dirty, 120);
    assert_eq!(clean, "IntelCore Ultra 9 CPU");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        assert!(!clean.contains(forbidden));
    }

    // Bare \r, \n, \t must collapse to ' ' before is_control() strips them.
    assert_eq!(
        sanitize_cpu_display_text("line1\nline2\tcol\rend", 64),
        "line1 line2 col end"
    );
    // Truncation trims trailing space immediately before '…' and honors edge limits.
    assert_eq!(sanitize_cpu_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_cpu_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_cpu_display_text("hello", 5), "hello");
    assert_eq!(sanitize_cpu_display_text("hello", 1), "…");
    assert_eq!(sanitize_cpu_display_text("hello", 0), "");
    // Clean CJK and ASCII app titles pass through untouched.
    assert_eq!(sanitize_cpu_display_text("Firefox 浏览器", 120), "Firefox 浏览器");
}

#[test]
fn dynamic_topology_online_filter_grid_bounds_and_badge_labels() {
    // Unsorted / non-contiguous online IDs simulate heterogeneous or hot-plugged hosts.
    let topo = CpuTopologyInfo {
        model_name: "Generic Dynamic CPU".into(),
        cpus: Vec::new(),
        p_core_ids: vec![6, 0, 4, 2],
        e_core_ids: vec![12, 8, 10],
        ht_thread_ids: vec![7, 1, 5, 3],
        all_online_ids: vec![12, 7, 10, 6, 8, 5, 4, 3, 2, 1, 0],
        is_hybrid: true,
        has_smt: true,
    };
    let online: HashSet<u32> = topo.all_online_ids.iter().copied().collect();

    // Stale offline IDs are dropped so selected count never exceeds online CPUs.
    let mixed = initial_online_selection(Some(&[0, 2, 99, 128]), &online, &topo.all_online_ids);
    assert_eq!(mixed, HashSet::from([0, 2]));
    // All-offline stale prefs fall back cleanly to the full online set.
    let all_stale = initial_online_selection(Some(&[64, 99]), &online, &topo.all_online_ids);
    assert_eq!(all_stale, online);
    // Explicit empty "Clear" stays empty under filter_online_selection.
    assert!(filter_online_selection(&[], &online).is_empty());
    assert_eq!(filter_online_selection(&[0, 77], &online), HashSet::from([0]));

    // Safe grid coordinate math never panics or wraps on extreme bounds.
    assert_eq!(grid_position(0, 4), Some((0, 0)));
    assert_eq!(grid_position(5, 4), Some((1, 1)));
    assert_eq!(grid_position(5, 0), None);
    assert_eq!(grid_position(usize::MAX, 4), None);

    // Order-independent preset matching and strict single-language purity across locales.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for lbl in [
            format_cpu_topology_badge(&topo, loc),
            format_cpu_binding_button_label(Some(&[0, 2, 4, 6]), &topo, loc),
            format_cpu_binding_button_label(Some(&[8, 10, 12]), &topo, loc),
            format_cpu_binding_button_label(Some(&[1, 3, 5, 7]), &topo, loc),
            format_cpu_binding_button_label(Some(&topo.all_online_ids), &topo, loc),
            format_selection_badge(4, online.len(), loc),
            format_core_count_freq_badge(4, Some(5_200_000), loc),
            format_core_count_freq_badge(3, None, loc),
            format_ht_group_badge(4, loc),
            format_waydroid_container_note(Some("0-3,8"), loc),
            format_waydroid_container_note(None, loc),
        ] {
            assert!(
                validate_single_language_copy(loc, &lbl).is_ok(),
                "invalid copy ({loc:?}): {lbl}"
            );
        }
        assert_eq!(
            format_cpu_binding_button_label(Some(&topo.all_online_ids), &topo, loc),
            format_cpu_binding_button_label(None, &topo, loc)
        );
    }
}
