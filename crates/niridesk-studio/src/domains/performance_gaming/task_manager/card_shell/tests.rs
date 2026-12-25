//! Focused unit tests for `task_manager::card_shell` sanitization, numeric clamping, and
//! monotonic refresh generation guards.

use std::cell::Cell;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::ProcessEntry;

use super::sanitize::{
    MAX_PROCESS_CPU_PERCENT, MAX_PROCESS_MEM_KIB, begin_refresh_ticket, format_refresh_error,
    sanitize_display_text, sanitize_process_entries, should_apply_refresh_result,
};

#[test]
fn sanitize_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let raw = " \t\nline1\r\n\u{00A0}\u{2003}line2\u{202E}\u{2066}\x07\u{0085} \u{200F}\u{061C}end \t ";
    assert_eq!(sanitize_display_text(raw, 80), "line1 line2 end");

    // Trailing space immediately before the truncation point must be trimmed before `'…'`.
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("hello", 0), "");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let fallback = format_refresh_error(loc, "\u{202E}\x07\r\n\t");
        assert_eq!(
            validate_single_language_copy(loc, &fallback),
            Ok(()),
            "invalid empty-error fallback ({loc:?}): {fallback}"
        );
        let msg = format_refresh_error(loc, "join\nerror\u{202E}!");
        assert!(!msg.contains('\n') && !msg.contains('\u{202E}'));
    }
}

#[test]
fn sanitize_process_entries_and_refresh_tickets_guard_corrupt_or_stale_updates() {
    let mk = |cpu: f32, rss: u64, pss: Option<u64>| ProcessEntry {
        pid: 42,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: "app".into(),
        cmdline: "app --flag".into(),
        cpu_percent: cpu,
        rss_kib: rss,
        pss_kib: pss,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    };

    let cleaned = sanitize_process_entries(vec![
        mk(f32::NAN, u64::MAX, Some(u64::MAX)),
        mk(f32::INFINITY, 2048, Some(1024)),
        mk(f32::NEG_INFINITY, 512, None),
        mk(-4.5, 100, Some(90)),
        mk(500_000.0, 100, Some(90)),
        mk(12.5, 256, Some(128)),
    ]);

    assert_eq!(cleaned[0].cpu_percent, 0.0);
    assert_eq!(cleaned[0].rss_kib, MAX_PROCESS_MEM_KIB);
    assert_eq!(cleaned[0].pss_kib, Some(MAX_PROCESS_MEM_KIB));
    assert_eq!(cleaned[1].cpu_percent, 0.0);
    assert_eq!(cleaned[2].cpu_percent, 0.0);
    assert_eq!(cleaned[3].cpu_percent, 0.0);
    assert_eq!(cleaned[4].cpu_percent, MAX_PROCESS_CPU_PERCENT);
    assert_eq!(cleaned[5].cpu_percent, 12.5);
    assert_eq!(cleaned[5].rss_kib, 256);
    assert_eq!(cleaned[5].pss_kib, Some(128));

    let in_flight = Cell::new(false);
    let refresh_gen = Cell::new(0);
    let t1 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t1, Some(1));
    assert_eq!(begin_refresh_ticket(&in_flight, &refresh_gen), None);
    in_flight.set(false);
    let t2 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t2, Some(2));
    assert!(!should_apply_refresh_result(1, refresh_gen.get()));
    assert!(should_apply_refresh_result(2, refresh_gen.get()));
}
