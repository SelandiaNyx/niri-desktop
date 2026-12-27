//! Pure-Rust unit tests for `packages_security::repo_upgrade::mirrorlist_card`.
//!
//! - **Owns**: deterministic tests for `MAX_ERROR_DISPLAY_CHARS`, whitespace-first Bidi/control
//!   display sanitization, `MirrorlistGuardState` concurrency/generation invariants, RTT sentinel
//!   normalization, ID-based benchmark merging, verbatim raw-URL RTT preservation, and
//!   `mirrorlist_card`-specific bilingual copy purity.
//! - **Does NOT own**: GTK widget creation, live network probing, Polkit calls, host paths, or
//!   duplicate badge-matrix coverage (already in `repo_upgrade/tests.rs`).

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus};

use super::helpers::{
    MAX_ERROR_DISPLAY_CHARS, MirrorlistGuardState, merge_benchmark_results, normalize_rtt_ms,
    preserve_rtt_across_reload, sanitize_display_text,
};

type SanitizeCase = (&'static str, usize, &'static str);
type RttNormCase = (MirrorProbeStatus, Option<u64>, Option<u64>);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible zero-width format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace characters (plus 6 ASCII + U+0085 = 25 total).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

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

fn probed_entry(
    id: usize,
    url: &str,
    enabled: bool,
    status: MirrorProbeStatus,
    rtt_ms: Option<u64>,
    detail: Option<&str>,
) -> ArchMirrorEntry {
    ArchMirrorEntry {
        id,
        url: url.to_string(),
        enabled,
        region_header: Some("Global".to_string()),
        comment_header: Some("# note".to_string()),
        rtt_ms,
        probe_status: status,
        probe_detail: detail.map(str::to_string),
    }
}

#[test]
fn constants_and_bidi_strip_invariants() {
    const {
        assert!(MAX_ERROR_DISPLAY_CHARS == 200);
        assert!(MAX_ERROR_DISPLAY_CHARS > 0 && MAX_ERROR_DISPLAY_CHARS <= 512);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(UiLocale::ALL.len() == 2);
    }

    let mut hostile = String::from("alpha");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("beta");
    assert_eq!(sanitize_display_text(&hostile, MAX_ERROR_DISPLAY_CHARS), "alphabeta");

    // Non-Bidi neighboring punctuation and spaces remain intact.
    assert_eq!(
        sanitize_display_text("\u{061B}\u{2010}…ok", MAX_ERROR_DISPLAY_CHARS),
        "\u{061B}\u{2010}…ok"
    );

    // Exhaustive per-char check for all 17 Bidi/invisible format code points.
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 32), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "bidi-only {ch:?}");
    }

    // Exhaustive 65 C0/DEL/C1 control characters: whitespace controls collapse to ' ', others drop.
    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 32), expected, "ctrl {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "ctrl-only {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    // Exhaustive 18 non-control non-ASCII Unicode whitespace code points collapse to ASCII ' '.
    const { assert!(ALL_18_UNICODE_WS.len() == 18); }
    for ch in ALL_18_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control() && !ch.is_ascii(), "ws {ch:?}");
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 32), "a b", "ws {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "ws-only {ch:?}");
    }
}

#[test]
fn sanitize_display_text_collapses_unicode_whitespace_and_strips_controls() {
    let cases: [SanitizeCase; 8] = [
        ("", 64, ""),
        ("   \r\n\t\x0b\x0c\u{0085}\u{00A0}\u{3000}\u{202E}\u{FEFF}\x00\x07\x1b\x7f  ", 64, ""),
        // Whitespace (including CR/LF/TAB/VT/FF/NEL and Unicode spaces) collapses before
        // `is_control()` so adjacent tokens never fuse into spoofed words.
        ("  polkit\r\nfailed\t\t\u{00A0}\u{3000}now  ", 64, "polkit failed now"),
        (
            "a\x0bb\x0cc\u{0085}d\u{2003}e\u{2028}f\u{2029}g\u{202F}h\u{205F}i",
            64,
            "a b c d e f g h i",
        ),
        ("err\u{202E}\u{2066}\u{200F}\u{061C}\x1b[31m\x00\x7f\u{009B}:bad", 64, "err[31m:bad"),
        // Trailing space immediately before truncation trims before appending '…'.
        ("alpha beta gamma", 6, "alpha…"),
        ("alpha beta gamma", 7, "alpha…"),
        ("alpha beta gamma", 8, "alpha b…"),
    ];
    for (raw, max_chars, expected) in cases {
        assert_eq!(
            sanitize_display_text(raw, max_chars),
            expected,
            "raw={raw:?} max_chars={max_chars}"
        );
    }
}

#[test]
fn sanitize_display_text_handles_scalar_bounds_max_error_cap_and_usize_max() {
    assert_eq!(sanitize_display_text("alpha  \n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");

    // Multi-byte CJK and emoji truncation never splits UTF-8 code points or panics.
    assert_eq!(sanitize_display_text("镜像站测速失败原因", 5), "镜像站测…");
    assert_eq!(sanitize_display_text("🦀🦀🦀🦀", 3), "🦀🦀…");

    // Exact MAX_ERROR_DISPLAY_CHARS fits verbatim; overflow truncates with trailing '…' and no " …".
    let exact = "e".repeat(MAX_ERROR_DISPLAY_CHARS);
    assert_eq!(sanitize_display_text(&exact, MAX_ERROR_DISPLAY_CHARS), exact);
    let spaced_long = "错误 ".repeat(MAX_ERROR_DISPLAY_CHARS);
    let clean = sanitize_display_text(&spaced_long, MAX_ERROR_DISPLAY_CHARS);
    assert!(clean.ends_with('…'));
    assert!(!clean.ends_with(" …"));
    assert!(clean.chars().count() <= MAX_ERROR_DISPLAY_CHARS);

    // `usize::MAX` cap must not overflow capacity calculations.
    assert_eq!(sanitize_display_text("  safe\ttext  ", usize::MAX), "safe text");
}

#[test]
fn guard_state_enforces_exclusion_clone_sharing_and_stale_generation_rejection() {
    let guard = MirrorlistGuardState::new();
    let cloned = guard.clone();
    assert_eq!(guard.current_gen(), 0);
    assert!(!guard.is_busy());
    assert!(!guard.busy_cell().get());

    // Overlapping loads are blocked; external preset/sort bump supersedes in-flight load.
    let load1 = guard.try_begin_load();
    assert_eq!(load1, Some(1));
    assert_eq!(cloned.current_gen(), 1);
    assert_eq!(cloned.try_begin_load(), None);
    assert_eq!(cloned.bump_gen(), 2);
    assert_eq!(guard.finish_load(1), (false, false));

    // Busy lock supersedes an earlier in-flight load and blocks both loads and nested busy ops.
    let load2 = guard.try_begin_load();
    assert_eq!(load2, Some(3));
    let busy_gen = cloned.try_begin_busy();
    assert_eq!(busy_gen, Some(4));
    assert!(guard.is_busy());
    assert!(guard.busy_cell().get());
    assert_eq!(guard.try_begin_load(), None);
    assert_eq!(guard.try_begin_busy(), None);
    assert_eq!(guard.finish_load(3), (false, true));
    assert!(cloned.finish_busy(4));
    assert!(!guard.is_busy());

    // `finish_busy` always releases `busy`, even when generation was superseded or mismatched.
    let busy2 = guard.try_begin_busy().unwrap();
    assert_eq!(busy2, 5);
    assert_eq!(guard.bump_gen(), 6);
    assert!(!guard.finish_busy(busy2));
    assert!(!guard.is_busy());

    // Repeated cycles stay strictly monotonic and never stall at zero.
    let mut prev = guard.current_gen();
    for _ in 0..32 {
        let g = guard.try_begin_load().unwrap();
        assert!(g > prev);
        prev = g;
        assert_eq!(guard.finish_load(g), (true, false));
    }
}

#[test]
fn normalize_rtt_ms_filters_sentinel_and_non_reachable_statuses() {
    let cases: [RttNormCase; 16] = [
        (MirrorProbeStatus::Reachable, Some(0), Some(0)),
        (MirrorProbeStatus::Reachable, Some(42), Some(42)),
        (MirrorProbeStatus::Reachable, Some(u64::MAX - 1), Some(u64::MAX - 1)),
        (MirrorProbeStatus::Reachable, Some(u64::MAX), None),
        (MirrorProbeStatus::Reachable, None, None),
        (MirrorProbeStatus::Timeout, Some(0), None),
        (MirrorProbeStatus::Timeout, Some(12), None),
        (MirrorProbeStatus::Timeout, Some(u64::MAX), None),
        (MirrorProbeStatus::Timeout, None, None),
        (MirrorProbeStatus::Unreachable, Some(1), None),
        (MirrorProbeStatus::Unreachable, Some(u64::MAX), None),
        (MirrorProbeStatus::Unreachable, None, None),
        (MirrorProbeStatus::Untested, Some(5), None),
        (MirrorProbeStatus::Untested, Some(u64::MAX), None),
        (MirrorProbeStatus::Untested, None, None),
        (MirrorProbeStatus::Reachable, Some(250), Some(250)),
    ];
    for (status, raw_rtt, expected) in cases {
        assert_eq!(
            normalize_rtt_ms(status, raw_rtt),
            expected,
            "status={status:?} raw_rtt={raw_rtt:?}"
        );
    }
}

#[test]
fn merge_benchmark_results_preserves_order_and_raw_urls_with_edge_cases() {
    let mut empty = Vec::new();
    assert_eq!(merge_benchmark_results(&mut empty, Vec::new()), (0, None, 0));
    assert_eq!(
        merge_benchmark_results(
            &mut empty,
            vec![probed_entry(1, "https://ignored.example.org/", true, MirrorProbeStatus::Reachable, Some(5), None)],
        ),
        (0, None, 0)
    );

    let raw_url_a = "https://mirrors.example.org/arch/$repo/os/$arch";
    let raw_url_b = "https://slow.example.org/arch/$repo/os/$arch?note=\tkept";
    let raw_url_c = "https://untouched.example.org/arch/$repo/os/$arch";
    let mut current = vec![
        probed_entry(2, raw_url_b, true, MirrorProbeStatus::Untested, None, Some("old-detail")),
        sample_entry(1, raw_url_a, false),
        probed_entry(3, raw_url_c, true, MirrorProbeStatus::Reachable, Some(90), Some("kept")),
    ];

    let benchmarked = vec![
        // Duplicate id 2: last entry wins (37ms, detail cleared to None).
        probed_entry(2, "https://ignored-a.example.org/", false, MirrorProbeStatus::Timeout, Some(1), Some("stale")),
        probed_entry(2, "https://ignored-b.example.org/", false, MirrorProbeStatus::Reachable, Some(37), None),
        // Reachable with sentinel `u64::MAX` counts as reachable with `rtt_ms == None`.
        probed_entry(1, "https://ignored-c.example.org/", true, MirrorProbeStatus::Reachable, Some(u64::MAX), Some("bad-rtt")),
        // Unknown id 999 must be ignored and never appended.
        probed_entry(999, "https://unknown.example.org/", true, MirrorProbeStatus::Reachable, Some(1), None),
    ];

    let (reachable, fastest_ms, total) = merge_benchmark_results(&mut current, benchmarked);
    assert_eq!((reachable, fastest_ms, total), (3, Some(37), 3));

    // Order, enabled flags, headers, and raw URLs remain intact; unmatched id 3 stays untouched.
    assert_eq!(current[0].id, 2);
    assert_eq!(current[0].url, raw_url_b);
    assert!(current[0].enabled);
    assert_eq!(current[0].rtt_ms, Some(37));
    assert_eq!(current[0].probe_detail, None);
    assert_eq!(current[0].region_header.as_deref(), Some("Global"));

    assert_eq!(current[1].id, 1);
    assert_eq!(current[1].url, raw_url_a);
    assert!(!current[1].enabled);
    assert_eq!(current[1].rtt_ms, None);
    assert_eq!(current[1].probe_status, MirrorProbeStatus::Reachable);
    assert_eq!(current[1].probe_detail.as_deref(), Some("bad-rtt"));

    assert_eq!(current[2].id, 3);
    assert_eq!(current[2].url, raw_url_c);
    assert_eq!(current[2].rtt_ms, Some(90));
    assert_eq!(current[2].probe_detail.as_deref(), Some("kept"));

    // Valid `Some(0)` beats larger RTT; non-reachable bogus RTTs are ignored.
    let mut zero_case = vec![sample_entry(1, raw_url_a, true), sample_entry(2, raw_url_b, true)];
    let got = merge_benchmark_results(
        &mut zero_case,
        vec![
            probed_entry(1, raw_url_a, true, MirrorProbeStatus::Reachable, Some(0), None),
            probed_entry(2, raw_url_b, true, MirrorProbeStatus::Unreachable, Some(0), None),
        ],
    );
    assert_eq!(got, (1, Some(0), 2));
    assert_eq!(zero_case[1].rtt_ms, None);
}

#[test]
fn preserve_rtt_across_reload_matches_verbatim_raw_urls_only() {
    let url_a = "https://mirrors.example.org/arch/$repo/os/$arch";
    let url_b = "https://slow.example.org/arch/$repo/os/$arch?note=\tkept";
    let url_b_diff_ws = "https://slow.example.org/arch/$repo/os/$arch?note= kept";
    let url_c = "https://zero.example.org/arch/$repo/os/$arch";

    let current = vec![
        probed_entry(1, url_b, true, MirrorProbeStatus::Timeout, Some(9), Some("old")),
        probed_entry(2, url_b, true, MirrorProbeStatus::Reachable, Some(37), Some("winner")),
        probed_entry(3, url_a, false, MirrorProbeStatus::Reachable, Some(u64::MAX), None),
        probed_entry(4, url_c, true, MirrorProbeStatus::Reachable, Some(0), None),
    ];
    let mut reloaded = vec![
        // Different IDs and enabled flags still match strictly by raw URL.
        probed_entry(10, url_b, false, MirrorProbeStatus::Untested, None, Some("keep-reload-detail")),
        sample_entry(11, url_b_diff_ws, true),
        sample_entry(12, url_a, true),
        // Same id as `current[0]` but different URL must NOT inherit RTT/status.
        probed_entry(1, "https://other.example.org/", true, MirrorProbeStatus::Timeout, Some(15), None),
        sample_entry(14, url_c, true),
    ];

    preserve_rtt_across_reload(&current, &mut reloaded);

    assert_eq!(reloaded[0].id, 10);
    assert!(!reloaded[0].enabled);
    assert_eq!(reloaded[0].rtt_ms, Some(37));
    assert_eq!(reloaded[0].probe_status, MirrorProbeStatus::Reachable);
    assert_eq!(reloaded[0].probe_detail.as_deref(), Some("keep-reload-detail"));

    assert_eq!(reloaded[1].rtt_ms, None);
    assert_eq!(reloaded[1].probe_status, MirrorProbeStatus::Untested);

    assert_eq!(reloaded[2].rtt_ms, None);
    assert_eq!(reloaded[2].probe_status, MirrorProbeStatus::Reachable);

    assert_eq!(reloaded[3].rtt_ms, Some(15));
    assert_eq!(reloaded[3].probe_status, MirrorProbeStatus::Timeout);

    assert_eq!(reloaded[4].rtt_ms, Some(0));
    assert_eq!(reloaded[4].probe_status, MirrorProbeStatus::Reachable);

    // Empty slices are safe no-ops.
    preserve_rtt_across_reload(&[], &mut reloaded);
    let mut empty: Vec<ArchMirrorEntry> = Vec::new();
    preserve_rtt_across_reload(&current, &mut empty);
    assert!(empty.is_empty());

    // Duplicate raw URLs in `current` preserve the earlier `Reachable` measurement (and copy
    // `probe_detail`) instead of letting a trailing `Untested` duplicate overwrite it.
    let dup_url = "https://dup.example.org/arch/$repo/os/$arch";
    let dup_current = vec![
        probed_entry(1, dup_url, true, MirrorProbeStatus::Reachable, Some(15), Some("ok")),
        probed_entry(2, dup_url, false, MirrorProbeStatus::Untested, None, None),
    ];
    let mut dup_reloaded = vec![sample_entry(99, dup_url, true)];
    preserve_rtt_across_reload(&dup_current, &mut dup_reloaded);
    assert_eq!(dup_reloaded[0].probe_status, MirrorProbeStatus::Reachable);
    assert_eq!(dup_reloaded[0].rtt_ms, Some(15));
    assert_eq!(dup_reloaded[0].probe_detail.as_deref(), Some("ok"));
}

#[test]
fn card_specific_status_and_error_copy_passes_single_language_audit() {
    let hostile_err = sanitize_display_text("  io\r\nerror\u{202E}\x1b[31m  ", MAX_ERROR_DISPLAY_CHARS);
    assert_eq!(hostile_err, "io error[31m");

    for loc in UiLocale::ALL {
        let count = 5_usize;
        let enabled = 3_usize;
        let loaded = if loc.is_zh() {
            format!("已读取 /etc/pacman.d/mirrorlist（共 {count} 条镜像，已启用 {enabled} 条）。")
        } else {
            format!("Loaded {count} mirrors from /etc/pacman.d/mirrorlist ({enabled} enabled).")
        };
        let load_err = match loc {
            UiLocale::ZhCn => "读取 mirrorlist 失败：读写异常".to_string(),
            UiLocale::EnUs => format!("Failed reading mirrorlist: {hostile_err}"),
        };
        let save_err = match loc {
            UiLocale::ZhCn => "保存 Mirrorlist 失败：权限异常".to_string(),
            UiLocale::EnUs => format!("Failed saving mirrorlist: {hostile_err}"),
        };
        let save_body = if loc.is_zh() {
            format!(
                "将把 {enabled} 个已启用镜像与当前排序写入 /etc/pacman.d/mirrorlist（写入前自动创建配置备份并请求 Polkit 授权）。是否继续？"
            )
        } else {
            format!(
                "Write {enabled} enabled mirrors in current order to /etc/pacman.d/mirrorlist via Polkit? Existing file will be backed up to config-backups first."
            )
        };
        for msg in [
            loaded.as_str(),
            load_err.as_str(),
            save_err.as_str(),
            save_body.as_str(),
            tr(
                loc,
                "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                "Refused save: at least one enabled mirror is required.",
            ),
            tr(loc, "保存 Arch Mirrorlist", "Save Arch Mirrorlist"),
            tr(loc, "鉴权并保存", "Authorize & Save"),
            tr(
                loc,
                "未检测到 /etc/pacman.d/mirrorlist 中的镜像配置。",
                "No mirrors found in /etc/pacman.d/mirrorlist.",
            ),
            tr(loc, "当前暂无可供测速的镜像条目。", "No mirrors available to benchmark."),
            tr(
                loc,
                "正在并发测速所有镜像站 RTT 延迟（每站上限 3s）…",
                "Benchmarking live mirror RTT latencies (3s max per mirror)...",
            ),
            tr(
                loc,
                "已按最快 RTT 延迟排序镜像列表，点击「保存 Mirrorlist」即可应用。",
                "Sorted mirrors fastest-first; click Save Mirrorlist to apply.",
            ),
            tr(
                loc,
                "镜像列表在确认期间已发生变化，请重新确认后再保存。",
                "Mirrorlist changed while the confirmation dialog was open; please review and save again.",
            ),
            tr(
                loc,
                "正在备份并请求 Polkit 鉴权保存 /etc/pacman.d/mirrorlist…",
                "Backing up and requesting Polkit authorization to save /etc/pacman.d/mirrorlist...",
            ),
            tr(
                loc,
                "已备份并成功更新 /etc/pacman.d/mirrorlist。",
                "Backed up and saved /etc/pacman.d/mirrorlist.",
            ),
            tr(
                loc,
                "已取消管理员鉴权，Mirrorlist 配置保持不变。",
                "Polkit authentication cancelled; mirrorlist unchanged.",
            ),
        ] {
            validate_single_language_copy(loc, msg).unwrap();
        }
    }
}
