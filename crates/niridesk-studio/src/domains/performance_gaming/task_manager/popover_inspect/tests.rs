//! Unit tests for `task_manager::popover_inspect` pure formatters and preset builders.
//!
//! - **Owns**: Host-independent tests covering `nice` formatting, priority/affinity presets,
//!   all `SocketState` badge mappings, FD breakdown pills, FD count badges, device path
//!   previews, empty-socket copy, and socket endpoint display strings across both locales.
//! - **Does NOT own**: Live GTK widget tests or `/proc/<pid>` inspection against host PIDs.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTopologyInfo, OpenFdBreakdown, ProcNetSocketEntry, SocketProtocol, SocketState,
};

use super::formatters::{
    DEVICE_PATH_PREVIEW_LIMIT, build_process_affinity_presets, format_device_paths_preview,
    format_empty_sockets_message, format_fd_breakdown_pills, format_fd_count_badge,
    format_nice_value, format_socket_endpoint, format_socket_state_badge, process_priority_presets,
};
use crate::domains::BadgeKind;

#[test]
fn format_nice_value_handles_negative_zero_and_positive() {
    assert_eq!(format_nice_value(-20), "-20");
    assert_eq!(format_nice_value(-1), "-1");
    assert_eq!(format_nice_value(0), "0");
    assert_eq!(format_nice_value(1), "+1");
    assert_eq!(format_nice_value(19), "+19");
}

#[test]
fn priority_presets_keep_exact_order_and_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let presets = process_priority_presets(loc);
        let values: Vec<i32> = presets.iter().map(|(n, _)| *n).collect();
        assert_eq!(values, vec![-5, 0, 10, 19]);
        for (_, label) in presets {
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
        }
    }
}

#[test]
fn affinity_presets_adapt_to_empty_hybrid_and_smt_topologies() {
    let empty = CpuTopologyInfo {
        model_name: "Empty".into(),
        cpus: Vec::new(),
        p_core_ids: Vec::new(),
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: Vec::new(),
        is_hybrid: false,
        has_smt: false,
    };
    assert!(build_process_affinity_presets(&empty, UiLocale::EnUs).is_empty());

    let hybrid_no_smt = CpuTopologyInfo {
        model_name: "Hybrid no SMT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: vec![4, 5, 6, 7],
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..8).collect(),
        is_hybrid: true,
        has_smt: false,
    };
    let presets = build_process_affinity_presets(&hybrid_no_smt, UiLocale::EnUs);
    assert_eq!(presets.len(), 3);
    assert_eq!(presets[0].1, (0..8).collect::<Vec<_>>());
    assert_eq!(presets[1].1, vec![0, 1, 2, 3]);
    assert_eq!(presets[2].1, vec![4, 5, 6, 7]);
}

#[test]
fn socket_state_badge_covers_all_variants_and_tones() {
    let expected = [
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

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (state, tone) in expected {
            let (label, got_tone) = format_socket_state_badge(state, loc);
            assert_eq!(got_tone, tone, "unexpected badge tone for {state:?}");
            assert_eq!(
                validate_single_language_copy(loc, label),
                Ok(()),
                "invalid socket badge ({loc:?}): {label}"
            );
        }
    }
}

#[test]
fn fd_breakdown_and_resource_helpers_handle_edge_cases() {
    let basic = OpenFdBreakdown {
        scanned_total: 8,
        regular_files: 3,
        pipes: 1,
        sockets: 2,
        anon_inodes: 1,
        devices: 1,
        ..OpenFdBreakdown::default()
    };
    let detailed = OpenFdBreakdown {
        anon_inodes: 4,
        epoll_count: 2,
        eventfd_count: 1,
        other: 5,
        ..basic.clone()
    };

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let basic_pills = format_fd_breakdown_pills(&basic, loc);
        assert_eq!(basic_pills.len(), 5);
        for pill in &basic_pills {
            assert_eq!(validate_single_language_copy(loc, pill), Ok(()));
        }

        let detailed_pills = format_fd_breakdown_pills(&detailed, loc);
        assert_eq!(detailed_pills.len(), 6);
        assert!(detailed_pills[3].contains('2') && detailed_pills[3].contains('1'));
        assert!(detailed_pills[5].contains('5'));
        for pill in &detailed_pills {
            assert_eq!(validate_single_language_copy(loc, pill), Ok(()));
        }

        let exact_badge = format_fd_count_badge(12, false, loc);
        let trunc_badge = format_fd_count_badge(256, true, loc);
        assert!(exact_badge.contains("12") && !exact_badge.contains('+'));
        assert!(trunc_badge.contains("256+"));
        assert_eq!(validate_single_language_copy(loc, &exact_badge), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &trunc_badge), Ok(()));

        let empty_zero = format_empty_sockets_message(0, loc);
        let empty_local = format_empty_sockets_message(7, loc);
        assert!(empty_local.contains('7'));
        assert_eq!(validate_single_language_copy(loc, &empty_zero), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &empty_local), Ok(()));
    }

    assert_eq!(format_device_paths_preview(&[]), None);
    let paths: Vec<String> = (0..DEVICE_PATH_PREVIEW_LIMIT + 2)
        .map(|i| format!("/dev/video{i}"))
        .collect();
    let Some((preview, tooltip)) = format_device_paths_preview(&paths) else {
        panic!("expected preview for non-empty device paths");
    };
    assert_eq!(preview.split(", ").count(), DEVICE_PATH_PREVIEW_LIMIT);
    assert_eq!(tooltip.lines().count(), DEVICE_PATH_PREVIEW_LIMIT + 2);

    let listen = ProcNetSocketEntry {
        protocol: SocketProtocol::Tcp,
        local_endpoint: "127.0.0.1:8080".into(),
        remote_endpoint: "0.0.0.0:0".into(),
        state: SocketState::Listen,
        uid: 1000,
        inode: 1,
    };
    let established = ProcNetSocketEntry {
        state: SocketState::Established,
        remote_endpoint: "93.184.216.34:443".into(),
        ..listen.clone()
    };
    assert_eq!(format_socket_endpoint(&listen), "127.0.0.1:8080");
    assert_eq!(
        format_socket_endpoint(&established),
        "127.0.0.1:8080 -> 93.184.216.34:443"
    );
}
