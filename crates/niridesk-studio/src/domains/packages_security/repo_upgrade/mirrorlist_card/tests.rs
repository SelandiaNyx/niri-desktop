//! Unit tests for `packages_security::repo_upgrade::mirrorlist_card` helpers and guards.
//!
//! - **Owns**: focused unit tests verifying whitespace-first Bidi/control sanitization and
//!   monotonic load/busy generation guards + RTT sentinel handling + raw URL preservation.
//! - **Does NOT own**: GTK widget creation or live network/Polkit calls.

use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus};

use super::helpers::{
    MirrorlistGuardState, merge_benchmark_results, normalize_rtt_ms, preserve_rtt_across_reload,
    sanitize_display_text,
};

fn sample_entry(id: usize, url: &str, enabled: bool) -> ArchMirrorEntry {
    ArchMirrorEntry {
        id,
        url: url.to_string(),
        enabled,
        region_header: None,
        comment_header: None,
        rtt_ms: None,
        probe_status: MirrorProbeStatus::Untested,
        probe_detail: None,
    }
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_trims_before_ellipsis() {
    // Line breaks, tabs, and non-control Unicode whitespace must collapse into a single ASCII space
    // before `is_control()` runs, never gluing tokens together.
    assert_eq!(
        sanitize_display_text("  polkit\r\nfailed\t\t\u{00A0}\u{3000}now  ", 64),
        "polkit failed now"
    );
    // Bidi overrides and C0/DEL/ANSI controls must be stripped cleanly.
    assert_eq!(
        sanitize_display_text("err\u{202E}\u{2066}\u{200F}\u{061C}\x1b[31m\x00\x7f:bad", 64),
        "err[31m:bad"
    );
    // Trailing space immediately before truncation must be trimmed before appending '…', and
    // output length stays strictly bounded by `max_chars`.
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 8), "alpha b…");
    assert_eq!(sanitize_display_text("alpha  \n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");
}

#[test]
fn guard_state_and_rtt_helpers_drop_stale_loads_preserve_raw_urls_and_reject_sentinels() {
    let guard = MirrorlistGuardState::new();
    assert!(!guard.is_busy());
    assert!(!guard.busy_cell().get());

    // Overlapping loads are blocked; external preset/sort bump supersedes in-flight load.
    let load1 = guard.try_begin_load();
    assert_eq!(load1, Some(1));
    assert_eq!(guard.try_begin_load(), None);
    assert_eq!(guard.bump_gen(), 2);
    assert_eq!(guard.finish_load(1), (false, false));

    // Busy lock blocks loads and supersedes an earlier in-flight load while reporting `is_busy`.
    let load2 = guard.try_begin_load();
    assert_eq!(load2, Some(3));
    let busy_gen = guard.try_begin_busy();
    assert_eq!(busy_gen, Some(4));
    assert!(guard.is_busy());
    assert!(guard.busy_cell().get());
    assert_eq!(guard.try_begin_load(), None);
    assert_eq!(guard.try_begin_busy(), None);
    assert_eq!(guard.finish_load(3), (false, true));
    assert!(guard.finish_busy(4));
    assert!(!guard.is_busy());

    // RTT sentinel & non-reachable statuses must be filtered without mutating raw mirror URLs.
    assert_eq!(normalize_rtt_ms(MirrorProbeStatus::Reachable, Some(42)), Some(42));
    assert_eq!(normalize_rtt_ms(MirrorProbeStatus::Reachable, Some(u64::MAX)), None);
    assert_eq!(normalize_rtt_ms(MirrorProbeStatus::Timeout, Some(12)), None);

    let raw_url_a = "https://mirrors.example.org/arch/$repo/os/$arch";
    let raw_url_b = "https://slow.example.org/arch/$repo/os/$arch?note=\tkept";
    let mut current = vec![
        sample_entry(2, raw_url_b, true),
        sample_entry(1, raw_url_a, false),
    ];
    let mut b1 = sample_entry(1, "https://ignored.example.org/", true);
    b1.probe_status = MirrorProbeStatus::Reachable;
    b1.rtt_ms = Some(u64::MAX);
    let mut b2 = sample_entry(2, "https://ignored2.example.org/", false);
    b2.probe_status = MirrorProbeStatus::Reachable;
    b2.rtt_ms = Some(37);

    let (reachable, fastest_ms, total) = merge_benchmark_results(&mut current, vec![b1, b2]);
    assert_eq!((reachable, fastest_ms, total), (2, Some(37), 2));
    // User ordering, enabled flags, and raw URLs stay intact.
    assert_eq!(current[0].id, 2);
    assert_eq!(current[0].url, raw_url_b);
    assert!(current[0].enabled);
    assert_eq!(current[0].rtt_ms, Some(37));
    assert_eq!(current[1].id, 1);
    assert_eq!(current[1].url, raw_url_a);
    assert!(!current[1].enabled);
    assert_eq!(current[1].rtt_ms, None);

    let mut reloaded = vec![sample_entry(10, raw_url_b, true), sample_entry(11, raw_url_a, false)];
    preserve_rtt_across_reload(&current, &mut reloaded);
    assert_eq!(reloaded[0].rtt_ms, Some(37));
    assert_eq!(reloaded[0].probe_status, MirrorProbeStatus::Reachable);
    assert_eq!(reloaded[1].rtt_ms, None);
    assert_eq!(reloaded[1].probe_status, MirrorProbeStatus::Reachable);
}
