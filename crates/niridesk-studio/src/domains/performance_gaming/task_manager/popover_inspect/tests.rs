//! Unit tests for `task_manager::popover_inspect` pure formatters and preset builders.
//!
//! - **Owns**: Host-independent tests covering `nice` formatting, priority/affinity presets
//!   across hybrid/SMT/empty/inconsistent CPU topologies, all `SocketState` badge mappings,
//!   FD breakdown pills (including `usize::MAX` overflow guards), FD count badges, device
//!   path previews, empty-socket copy, socket endpoint display strings, and Unicode
//!   Bidi(17)/control(65)/whitespace(18) pass-through contracts across both locales.
//! - **Does NOT own**: Live GTK widget tests, `/proc/<pid>` inspection against host PIDs,
//!   or upstream symlink sanitization (owned by `niridesk_sys::resource_io::process_inspect`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, OpenFdBreakdown, ProcNetSocketEntry,
    SocketProtocol, SocketState,
};

use super::formatters::{
    DEVICE_PATH_PREVIEW_LIMIT, build_process_affinity_presets, format_device_paths_preview,
    format_empty_sockets_message, format_fd_breakdown_pills, format_fd_count_badge,
    format_nice_value, format_socket_endpoint, format_socket_state_badge, process_priority_presets,
};
use crate::domains::BadgeKind;

const LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars (ascending).
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-C1 Unicode `White_Space` scalars (U+0085 belongs to C1 controls).
const NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ALL_SOCKET_STATES: [(SocketState, BadgeKind); 13] = [
    (SocketState::Listen, BadgeKind::Accent),
    (SocketState::Bound, BadgeKind::Accent),
    (SocketState::Established, BadgeKind::Ok),
    (SocketState::SynSent, BadgeKind::Warn),
    (SocketState::SynRecv, BadgeKind::Warn),
    (SocketState::TimeWait, BadgeKind::Neutral),
    (SocketState::CloseWait, BadgeKind::Warn),
    (SocketState::FinWait1, BadgeKind::Neutral),
    (SocketState::FinWait2, BadgeKind::Neutral),
    (SocketState::Closing, BadgeKind::Neutral),
    (SocketState::LastAck, BadgeKind::Neutral),
    (SocketState::Close, BadgeKind::Neutral),
    (SocketState::Unknown(0xFF), BadgeKind::Neutral),
];

fn all_65_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn assert_clean_ui_copy(loc: UiLocale, text: &str) {
    assert!(!text.trim().is_empty(), "empty UI copy ({loc:?})");
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "invalid single-language copy ({loc:?}): {text:?}"
    );
    for ch in text.chars() {
        assert!(
            !ch.is_control(),
            "unexpected control char {ch:?} in ({loc:?}): {text:?}"
        );
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "unexpected Bidi/format char {ch:?} in ({loc:?}): {text:?}"
        );
        assert!(
            !NON_ASCII_WS_18.contains(&ch),
            "unexpected non-ASCII whitespace {ch:?} in ({loc:?}): {text:?}"
        );
    }
}

fn make_cpu(cpu_id: u32, class: CpuCoreClass, parent_is_efficiency: bool, online: bool) -> LogicalCpuInfo {
    LogicalCpuInfo {
        cpu_id,
        physical_core_id: cpu_id / 2,
        sibling_primary_cpu: cpu_id & !1,
        class,
        parent_is_efficiency,
        max_freq_khz: Some(4_000_000),
        online,
    }
}

fn make_socket(state: SocketState, local: &str, remote: &str) -> ProcNetSocketEntry {
    ProcNetSocketEntry {
        protocol: SocketProtocol::Tcp,
        local_endpoint: local.into(),
        remote_endpoint: remote.into(),
        state,
        uid: 1000,
        inode: 1,
    }
}

#[test]
fn unicode_test_sets_and_preview_limit_constants_are_exact() {
    const {
        assert!(DEVICE_PATH_PREVIEW_LIMIT == 6);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_ASCII_WS_18.len() == 18);
    }
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        assert!(
            (ALL_17_BIDI_CHARS[i - 1] as u32) < (ALL_17_BIDI_CHARS[i] as u32),
            "ALL_17_BIDI_CHARS must stay strictly ascending"
        );
        i += 1;
    }
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
    assert!(
        NON_ASCII_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_ascii() && !c.is_control())
    );
}

#[test]
fn format_nice_value_covers_standard_and_i32_extremes() {
    assert_eq!(format_nice_value(i32::MIN), "-2147483648");
    assert_eq!(format_nice_value(-20), "-20");
    assert_eq!(format_nice_value(-1), "-1");
    assert_eq!(format_nice_value(0), "0");
    assert_eq!(format_nice_value(1), "+1");
    assert_eq!(format_nice_value(19), "+19");
    assert_eq!(format_nice_value(i32::MAX), "+2147483647");
}

#[test]
fn priority_presets_keep_order_parity_and_clean_single_language_copy() {
    let zh = process_priority_presets(UiLocale::ZhCn);
    let en = process_priority_presets(UiLocale::EnUs);
    let zh_vals: Vec<i32> = zh.iter().map(|(n, _)| *n).collect();
    let en_vals: Vec<i32> = en.iter().map(|(n, _)| *n).collect();
    assert_eq!(zh_vals, vec![-5, 0, 10, 19]);
    assert_eq!(zh_vals, en_vals);
    assert!(zh_vals.windows(2).all(|w| w[0] < w[1]));

    for ((nice, zh_lbl), (_, en_lbl)) in zh.iter().zip(en.iter()) {
        assert_clean_ui_copy(UiLocale::ZhCn, zh_lbl);
        assert_clean_ui_copy(UiLocale::EnUs, en_lbl);
        assert_ne!(zh_lbl, en_lbl, "locales should not share identical label");
        let nice_token = format_nice_value(*nice);
        assert!(zh_lbl.contains(&nice_token), "missing {nice_token} in {zh_lbl:?}");
        assert!(en_lbl.contains(&nice_token), "missing {nice_token} in {en_lbl:?}");
    }
}

#[test]
fn affinity_presets_adapt_across_empty_homogeneous_hybrid_and_smt_topologies() {
    let empty = CpuTopologyInfo::default();
    for loc in LOCALES {
        assert!(build_process_affinity_presets(&empty, loc).is_empty());
    }

    // Homogeneous non-SMT: only "All Cores".
    let homo_no_smt = CpuTopologyInfo {
        model_name: "Homo no SMT".into(),
        cpus: Vec::new(),
        p_core_ids: (0..4).collect(),
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..4).collect(),
        is_hybrid: false,
        has_smt: false,
    };
    let presets = build_process_affinity_presets(&homo_no_smt, UiLocale::EnUs);
    assert_eq!(presets.len(), 1);
    assert_eq!(presets[0].1, vec![0, 1, 2, 3]);

    // Homogeneous WITH SMT: "All Cores" + "Physical" (no P/E or P+HT).
    let homo_smt = CpuTopologyInfo {
        model_name: "Homo SMT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 2, 4, 6],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![1, 3, 5, 7],
        all_online_ids: (0..8).collect(),
        is_hybrid: false,
        has_smt: true,
    };
    for loc in LOCALES {
        let presets = build_process_affinity_presets(&homo_smt, loc);
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].1, (0..8).collect::<Vec<_>>());
        assert_eq!(presets[1].1, vec![0, 2, 4, 6]);
        for (lbl, _) in &presets {
            assert_clean_ui_copy(loc, lbl);
        }
    }

    // Inconsistent `has_smt: true` with no HT siblings omits redundant "Physical".
    let smt_redundant = CpuTopologyInfo {
        has_smt: true,
        ..homo_no_smt.clone()
    };
    assert_eq!(
        build_process_affinity_presets(&smt_redundant, UiLocale::EnUs).len(),
        1
    );

    // Hybrid without SMT: both P and E, P-only, E-only.
    let hybrid_both = CpuTopologyInfo {
        model_name: "Hybrid no SMT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: vec![4, 5, 6, 7],
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..8).collect(),
        is_hybrid: true,
        has_smt: false,
    };
    let hybrid_p_only = CpuTopologyInfo {
        e_core_ids: Vec::new(),
        all_online_ids: vec![0, 1, 2, 3],
        ..hybrid_both.clone()
    };
    let hybrid_e_only = CpuTopologyInfo {
        p_core_ids: Vec::new(),
        all_online_ids: vec![4, 5, 6, 7],
        ..hybrid_both.clone()
    };
    assert_eq!(build_process_affinity_presets(&hybrid_both, UiLocale::EnUs).len(), 3);
    assert_eq!(build_process_affinity_presets(&hybrid_p_only, UiLocale::EnUs).len(), 2);
    assert_eq!(build_process_affinity_presets(&hybrid_e_only, UiLocale::EnUs).len(), 2);

    // Hybrid WITH SMT where P has an online HT sibling and an offline HT sibling, plus E cores.
    let hybrid_smt = CpuTopologyInfo {
        model_name: "Hybrid SMT".into(),
        cpus: vec![
            make_cpu(0, CpuCoreClass::Performance, false, true),
            make_cpu(1, CpuCoreClass::HyperThread, false, true),
            make_cpu(2, CpuCoreClass::Performance, false, true),
            make_cpu(3, CpuCoreClass::HyperThread, false, false), // offline HT omitted
            make_cpu(4, CpuCoreClass::Efficiency, true, true),
            make_cpu(5, CpuCoreClass::Efficiency, true, true),
        ],
        p_core_ids: vec![0, 2],
        e_core_ids: vec![4, 5],
        ht_thread_ids: vec![1],
        all_online_ids: vec![0, 1, 2, 4, 5],
        is_hybrid: true,
        has_smt: true,
    };
    for loc in LOCALES {
        let presets = build_process_affinity_presets(&hybrid_smt, loc);
        assert_eq!(presets.len(), 5, "expected All/P/E/Physical/P+HT for {loc:?}");
        assert_eq!(presets[0].1, vec![0, 1, 2, 4, 5]);
        assert_eq!(presets[1].1, vec![0, 2]);
        assert_eq!(presets[2].1, vec![4, 5]);
        assert_eq!(presets[3].1, vec![0, 2, 4, 5]);
        assert_eq!(presets[4].1, vec![0, 1, 2]);
        for (lbl, _) in &presets {
            assert_clean_ui_copy(loc, lbl);
        }
    }

    // Hybrid WITH SMT where P cores have no HT (only E core has HT) omits redundant "P + HT".
    let hybrid_e_ht_only = CpuTopologyInfo {
        model_name: "Hybrid E-HT".into(),
        cpus: vec![
            make_cpu(0, CpuCoreClass::Performance, false, true),
            make_cpu(4, CpuCoreClass::Efficiency, true, true),
            make_cpu(5, CpuCoreClass::HyperThread, true, true),
        ],
        p_core_ids: vec![0],
        e_core_ids: vec![4],
        ht_thread_ids: vec![5],
        all_online_ids: vec![0, 4, 5],
        is_hybrid: true,
        has_smt: true,
    };
    let e_ht_presets = build_process_affinity_presets(&hybrid_e_ht_only, UiLocale::EnUs);
    assert_eq!(e_ht_presets.len(), 4);
    assert!(e_ht_presets.iter().all(|(lbl, _)| lbl != "P + HT"));

    // Hybrid WITH SMT where P+HT equals all_online_ids (no E cores online) omits redundant "P + HT".
    let hybrid_p_ht_equals_all = CpuTopologyInfo {
        model_name: "Hybrid P-HT all".into(),
        cpus: vec![
            make_cpu(0, CpuCoreClass::Performance, false, true),
            make_cpu(1, CpuCoreClass::HyperThread, false, true),
        ],
        p_core_ids: vec![0],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![1],
        all_online_ids: vec![0, 1],
        is_hybrid: true,
        has_smt: true,
    };
    let p_ht_all_presets =
        build_process_affinity_presets(&hybrid_p_ht_equals_all, UiLocale::EnUs);
    assert_eq!(p_ht_all_presets.len(), 3);
    assert!(p_ht_all_presets.iter().all(|(lbl, _)| lbl != "P + HT"));
}

#[test]
fn affinity_presets_with_empty_online_ids_but_populated_p_e_lists() {
    // Inconsistent caller-constructed topology: "All Cores" is skipped while P/E stay emitted.
    let inconsistent = CpuTopologyInfo {
        model_name: "Inconsistent".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0],
        e_core_ids: vec![4],
        ht_thread_ids: Vec::new(),
        all_online_ids: Vec::new(),
        is_hybrid: true,
        has_smt: true,
    };
    let presets = build_process_affinity_presets(&inconsistent, UiLocale::EnUs);
    let labels: Vec<&str> = presets.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(labels, vec!["P-Cores", "E-Cores", "Physical"]);
}

#[test]
fn socket_state_badge_covers_all_variants_groups_and_unknown_values() {
    for loc in LOCALES {
        for (state, tone) in ALL_SOCKET_STATES {
            let (label, got_tone) = format_socket_state_badge(state, loc);
            assert_eq!(got_tone, tone, "unexpected badge tone for {state:?}");
            assert_clean_ui_copy(loc, label);
        }

        // Closing states share a single label and Neutral tone.
        let closing_label = format_socket_state_badge(SocketState::FinWait1, loc).0;
        for st in [SocketState::FinWait2, SocketState::Closing, SocketState::LastAck] {
            assert_eq!(format_socket_state_badge(st, loc), (closing_label, BadgeKind::Neutral));
        }

        // Close and any Unknown(u8) share a single label and Neutral tone.
        let closed_label = format_socket_state_badge(SocketState::Close, loc).0;
        for code in [0x00, 0x0C, 0x7F, 0xFE, 0xFF] {
            assert_eq!(
                format_socket_state_badge(SocketState::Unknown(code), loc),
                (closed_label, BadgeKind::Neutral)
            );
        }
    }
}

#[test]
fn fd_breakdown_pills_cover_default_partial_anon_other_and_usize_max() {
    let empty = OpenFdBreakdown::default();
    let only_epoll = OpenFdBreakdown {
        anon_inodes: 0,
        epoll_count: 3,
        ..empty.clone()
    };
    let only_eventfd = OpenFdBreakdown {
        anon_inodes: 1,
        eventfd_count: 2,
        ..empty.clone()
    };
    let only_other = OpenFdBreakdown {
        other: 9,
        ..empty.clone()
    };
    let maxed = OpenFdBreakdown {
        scanned_total: usize::MAX,
        truncated: true,
        regular_files: usize::MAX,
        pipes: usize::MAX,
        sockets: usize::MAX,
        anon_inodes: usize::MAX,
        epoll_count: usize::MAX,
        eventfd_count: usize::MAX,
        devices: usize::MAX,
        other: usize::MAX,
        ..empty.clone()
    };
    let max_str = usize::MAX.to_string();

    for loc in LOCALES {
        let p_empty = format_fd_breakdown_pills(&empty, loc);
        assert_eq!(p_empty.len(), 5);
        assert!(!p_empty[3].contains("epoll") && !p_empty[3].contains("轮询"));
        p_empty.iter().for_each(|p| assert_clean_ui_copy(loc, p));

        let p_epoll = format_fd_breakdown_pills(&only_epoll, loc);
        assert_eq!(p_epoll.len(), 5);
        assert!(p_epoll[3].contains('3') && p_epoll[3].contains('0'));
        p_epoll.iter().for_each(|p| assert_clean_ui_copy(loc, p));

        let p_eventfd = format_fd_breakdown_pills(&only_eventfd, loc);
        assert_eq!(p_eventfd.len(), 5);
        assert!(p_eventfd[3].contains('2') && p_eventfd[3].contains('0'));
        p_eventfd.iter().for_each(|p| assert_clean_ui_copy(loc, p));

        let p_other = format_fd_breakdown_pills(&only_other, loc);
        assert_eq!(p_other.len(), 6);
        assert!(p_other[5].contains('9'));
        assert!(!p_other[3].contains("epoll") && !p_other[3].contains("轮询"));
        p_other.iter().for_each(|p| assert_clean_ui_copy(loc, p));

        let p_max = format_fd_breakdown_pills(&maxed, loc);
        assert_eq!(p_max.len(), 6);
        for pill in &p_max {
            assert!(pill.contains(&max_str), "missing usize::MAX in {pill:?}");
            assert_clean_ui_copy(loc, pill);
        }
    }
}

#[test]
fn fd_count_badge_and_empty_sockets_message_handle_boundaries_and_max() {
    let max_str = usize::MAX.to_string();
    for loc in LOCALES {
        for (count, trunc, expected_sub) in [
            (0, false, "0"),
            (0, true, "0+"),
            (1, false, "1"),
            (256, true, "256+"),
            (usize::MAX, false, max_str.as_str()),
            (usize::MAX, true, &format!("{max_str}+")),
        ] {
            let badge = format_fd_count_badge(count, trunc, loc);
            assert!(badge.contains(expected_sub), "got {badge:?}");
            if !trunc {
                assert!(!badge.contains('+'), "unexpected '+' in {badge:?}");
            }
            assert_clean_ui_copy(loc, &badge);
        }

        let zero_msg = format_empty_sockets_message(0, loc);
        let one_msg = format_empty_sockets_message(1, loc);
        let max_msg = format_empty_sockets_message(usize::MAX, loc);
        assert!(!zero_msg.contains('0'));
        assert!(one_msg.contains('1'));
        assert!(max_msg.contains(&max_str));
        for msg in [zero_msg, one_msg, max_msg] {
            assert_clean_ui_copy(loc, &msg);
        }
    }
}

#[test]
fn device_paths_preview_covers_exact_limit_overflow_and_hostile_strings() {
    assert_eq!(format_device_paths_preview(&[]), None);

    let single = vec!["/dev/dri/renderD128".to_string()];
    assert_eq!(
        format_device_paths_preview(&single),
        Some(("/dev/dri/renderD128".into(), "/dev/dri/renderD128".into()))
    );

    let exact: Vec<String> = (0..DEVICE_PATH_PREVIEW_LIMIT)
        .map(|i| format!("/dev/video{i}"))
        .collect();
    let (exact_preview, exact_tooltip) = format_device_paths_preview(&exact).unwrap();
    assert_eq!(exact_preview, exact.join(", "));
    assert_eq!(exact_tooltip, exact.join("\n"));

    let over: Vec<String> = (0..DEVICE_PATH_PREVIEW_LIMIT + 3)
        .map(|i| format!("/dev/hidraw{i}"))
        .collect();
    let (over_preview, over_tooltip) = format_device_paths_preview(&over).unwrap();
    assert_eq!(over_preview.split(", ").count(), DEVICE_PATH_PREVIEW_LIMIT);
    assert!(!over_preview.contains("hidraw6"));
    assert_eq!(over_tooltip.lines().count(), DEVICE_PATH_PREVIEW_LIMIT + 3);
    assert!(over_tooltip.contains("hidraw8"));

    // NOTE: `format_device_paths_preview` is a pure lossless formatter relying on upstream
    // `niridesk_sys::resource_io::process_inspect` sanitization (`sanitize_single_line`).
    // Callers passing unsanitized in-memory strings get them back verbatim.
    let mut hostile = String::from("/dev/a, b 'c' ");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(all_65_controls());
    hostile.extend(NON_ASCII_WS_18);
    let (preview, tooltip) = format_device_paths_preview(std::slice::from_ref(&hostile)).unwrap();
    assert_eq!(preview, hostile);
    assert_eq!(tooltip, hostile);
}

#[test]
fn socket_endpoint_covers_all_states_ipv6_empty_and_hostile_strings() {
    for (state, _) in ALL_SOCKET_STATES {
        let entry = make_socket(state, "[::1]:8080", "2001:db8::1:443");
        let got = format_socket_endpoint(&entry);
        if matches!(state, SocketState::Listen | SocketState::Bound) {
            assert_eq!(got, "[::1]:8080", "state {state:?} must omit remote");
        } else {
            assert_eq!(
                got, "[::1]:8080 -> 2001:db8::1:443",
                "state {state:?} must include remote"
            );
        }
    }

    assert_eq!(format_socket_endpoint(&make_socket(SocketState::Listen, "", "1.2.3.4:9")), "");
    assert_eq!(
        format_socket_endpoint(&make_socket(SocketState::Established, "", "")),
        " -> "
    );

    let mut hostile_local = String::from("loc");
    hostile_local.extend(ALL_17_BIDI_CHARS);
    let mut hostile_remote = String::from("rem");
    hostile_remote.extend(all_65_controls());
    hostile_remote.extend(NON_ASCII_WS_18);
    // Pure lossless pass-through contract (UI marks `ep_lbl` with `.nd-user-content`).
    let entry = make_socket(SocketState::Unknown(0x42), &hostile_local, &hostile_remote);
    assert_eq!(
        format_socket_endpoint(&entry),
        format!("{hostile_local} -> {hostile_remote}")
    );
}
