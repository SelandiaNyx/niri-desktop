//! Integration tests for Chaos Monkey harness, v2 event streaming, and sub-ms IPC budgets.
//!
//! - **Owns**: Tests for full 5-stage Chaos Monkey runs, fault injection detection, PRNG/corpus
//!   reproducibility, latency tracker percentiles, and oneshot RPC latency budgets.
//! - **Does NOT own**: Live compositor/service runs or CLI grammar matrices (`cli_parsing.rs`).
//! - **Safety boundary**: Runs exclusively against `MockShellHarness` and isolated temp sockets.

use std::fs;
use std::path::Path;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, DockEdge, IpcClient, OsdPayload, UiLocale};

use crate::mock_daemon::{FaultInjection, MockShellHarness};
use crate::{
    CliCommand, CliInvocation, MonkeyConfig, MonkeyRng, MonkeySuiteReport, MonkeyThresholds,
    OutputFormat, build_clipboard_fuzz_corpus, execute_invocation, monkey, parse_cli,
    parse_cli_request, run_monkey_suite,
};

#[tokio::test]
async fn v2_commands_locale_toggle_dock_edge_record_ocr_ai_and_event_stream_execute_cleanly() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;

    execute_invocation(CliInvocation {
        socket_path: Some(harness.socket_path.clone()),
        format: OutputFormat::Json,
        command: CliCommand::VolumeSet { percent: 92 },
    })
    .await
    .unwrap();

    execute_invocation(CliInvocation {
        socket_path: Some(harness.socket_path.clone()),
        format: OutputFormat::Human,
        command: CliCommand::BrightnessSet { percent: 44 },
    })
    .await
    .unwrap();

    // Toggle locale ZhCn -> EnUs
    execute_invocation(CliInvocation {
        socket_path: Some(harness.socket_path.clone()),
        format: OutputFormat::Human,
        command: CliCommand::LocaleToggle,
    })
    .await
    .unwrap();

    // Set dock edge -> Top, toggle recording -> true, open AI drawer, trigger OCR
    for cmd_args in [
        vec!["dock-edge", "top"],
        vec!["record", "toggle"],
        vec!["record", "status"],
        vec!["ai"],
        vec!["ocr"],
    ] {
        let mut inv = parse_cli(cmd_args).unwrap();
        inv.socket_path = Some(harness.socket_path.clone());
        execute_invocation(inv).await.unwrap();
    }

    let guard = harness.state.lock().await;
    assert_eq!(guard.snapshot.audio_volume_percent, 92);
    assert_eq!(guard.snapshot.brightness_percent, 44);
    assert_eq!(guard.snapshot.locale, UiLocale::EnUs);
    assert_eq!(guard.snapshot.rail_edge, DockEdge::Top);
    assert!(guard.snapshot.recording_active);
    assert!(guard.snapshot.open_surfaces.iter().any(|s| s == "niridesk-ai"));
    assert!(!guard.clipboard_ring.is_empty());
    drop(guard);

    let sock_for_watcher = harness.socket_path.clone();
    let watcher = tokio::spawn(async move {
        execute_invocation(CliInvocation {
            socket_path: Some(sock_for_watcher),
            format: OutputFormat::Json,
            command: CliCommand::Events { limit: Some(2) },
        })
        .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::PerfCycle).await;
    let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::IdleToggle).await;

    tokio::time::timeout(Duration::from_secs(2), watcher)
        .await
        .expect("events watcher completed in time")
        .expect("join ok")
        .expect("events command ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_5_stage_chaos_monkey_suite_passes_with_sni_tray_4_edges_2_locales_and_18_presets() {
    let harness = MockShellHarness::spawn(true, FaultInjection::default()).await;
    assert!(
        harness.dbus_address.is_some(),
        "private isolated dbus-daemon should start cleanly on Arch host"
    );

    let report_path = harness.temp_dir.join("monkey-report.json");
    let cfg = MonkeyConfig {
        socket_path: harness.socket_path.clone(),
        seed: 0x5E1A_4D1A_C0DE_2026,
        rounds: 1,
        warmup_ops: 50,
        jitter_max_ms: 0,
        reclaim_settle_ms: 0,
        dbus_address: harness.dbus_address.clone(),
        wayland_input: false,
        report_path: Some(report_path.clone()),
        thresholds: MonkeyThresholds::default(),
    };

    let report = run_monkey_suite(cfg).await.expect("monkey suite executed");
    assert!(
        report.passed,
        "expected all 5 monkey stages to pass, failures: {:?}",
        report.failures
    );
    assert_eq!(report.stages.len(), 5);
    assert!(
        report.stages[0].operations >= 600,
        "Stage 1 must run 600+ surface ops"
    );
    assert!(
        report.stages[1].operations >= 300,
        "Stage 2 must run 300+ input/focus ops"
    );
    assert_eq!(
        report.dbus_notifications_sent, 120,
        "Stage 3 must send 120 real zbus D-Bus Notify calls"
    );
    assert!(
        report.dbus_notifications_closed >= 40,
        "Stage 3 must exercise rapid CloseNotification calls"
    );
    assert_eq!(
        report.sni_tray_items_tested, 4,
        "Stage 3 must register & disconnect-prune 4 synthetic SNI + DBusMenu tray items"
    );
    assert!(
        report.stages[3].operations >= 50,
        "Stage 4 must fuzz 50+ clipboard payloads"
    );
    assert!(
        report.stages[4].operations >= 38,
        "Stage 5 must run 38+ theme/dock/locale hot-swaps"
    );
    assert_eq!(
        report.dock_edges_exercised.len(),
        4,
        "all 4 DockEdges (left, right, top, bottom) must be exercised"
    );
    assert_eq!(
        report.rail_styles_exercised.len(),
        2,
        "both RailStyles (floating_islands, unified_spine) must be exercised"
    );
    assert!(
        report.malformed_ipc_probes_passed >= 20,
        "expected >= 20 malformed IPC framing probes passed, got {}",
        report.malformed_ipc_probes_passed
    );
    assert!(
        report.studio_card_probes_passed >= 20,
        "expected >= 20 OpenStudioCard validation probes passed, got {}",
        report.studio_card_probes_passed
    );
    assert_eq!(
        report.locales_exercised.len(),
        2,
        "both en_US and zh_CN locales must be exercised"
    );
    assert_eq!(
        report.presets_exercised.len(),
        19,
        "all 19 WCAG AAA presets must be exercised"
    );
    assert_eq!(
        report.corner_profiles_exercised.len(),
        3,
        "all 3 structural CornerProfiles (ArchitecturalCrisp, SoftTactile, TechnicalChamfer) must be exercised"
    );
    assert!(report.gtk_warnings.is_empty());
    assert!(report.rss_delta_kib <= 24 * 1024);
    assert!(report.fd_delta <= 4);
    assert!(report.overall_latency.p99_us < 16_000);

    let disk_json = fs::read_to_string(&report_path).expect("read monkey-report.json");
    let decoded: MonkeySuiteReport =
        serde_json::from_str(&disk_json).expect("deserialize monkey-report.json");
    assert_eq!(decoded, report);

    assert!(monkey::write_report_atomic(Path::new(""), &report).is_err());
    assert!(monkey::write_report_atomic(Path::new("/"), &report).is_err());
    assert!(monkey::write_report_atomic(Path::new(".."), &report).is_err());
}

#[tokio::test]
async fn monkey_suite_catches_osd_focus_steal_css_warnings_and_resource_leaks() {
    let faults = FaultInjection {
        steal_focus_on_osd: true,
        emit_css_warning: true,
        synthetic_rss_leak_kib: 0,
        synthetic_fd_leak: 0,
    };
    let harness = MockShellHarness::spawn(true, faults).await;

    let state_ref = std::sync::Arc::clone(&harness.state);
    let leak_injector = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let mut guard = state_ref.lock().await;
        guard.faults.synthetic_rss_leak_kib = 30 * 1024;
        guard.faults.synthetic_fd_leak = 8;
    });

    let cfg = MonkeyConfig {
        socket_path: harness.socket_path.clone(),
        seed: 42,
        rounds: 1,
        warmup_ops: 10,
        jitter_max_ms: 1,
        reclaim_settle_ms: 0,
        // Negative tests must not inject notification traffic into the login bus.
        dbus_address: Some(harness.dbus_address.clone().expect("private test bus")),
        wayland_input: false,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    };

    let report = run_monkey_suite(cfg)
        .await
        .expect("faulty monkey run completed");
    let _ = leak_injector.await;

    assert!(!report.passed, "faulty daemon MUST fail monkey suite");
    let joined_failures = report.failures.join(" | ");
    assert!(
        joined_failures.contains("FOCUS STEAL") || joined_failures.contains("focused_app_id"),
        "must detect OSD focus steal: {joined_failures}"
    );
    assert!(
        joined_failures.contains("warning"),
        "must detect GTK CSS warning: {joined_failures}"
    );
    assert!(
        joined_failures.contains("RSS delta"),
        "must detect >24 MiB RSS leak: {joined_failures}"
    );
    assert!(
        joined_failures.contains("FD delta"),
        "must detect >+4 FD leak: {joined_failures}"
    );
}

#[tokio::test]
async fn oneshot_hotkey_rpc_executes_within_sub_millisecond_budget() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::Ping)
        .await
        .unwrap();

    let mut samples_us = Vec::with_capacity(50);
    for step in 0..50u32 {
        let args = match step % 6 {
            0 => ["launcher"],
            1 => ["ai"],
            2 => ["quick"],
            3 => ["perf-cycle"],
            4 => ["bar-toggle"],
            _ => ["appearance"],
        };
        let t0 = std::time::Instant::now();
        let req = parse_cli_request(args).unwrap();
        let _ = IpcClient::send_oneshot(&harness.socket_path, req)
            .await
            .unwrap();
        samples_us.push(u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    samples_us.sort_unstable();
    let median_us = samples_us[samples_us.len() / 2];
    let budget_us = if cfg!(debug_assertions) { 2_000 } else { 500 };
    assert!(
        median_us < budget_us,
        "expected median oneshot CLI+IPC dispatch < {budget_us} us, got {median_us} us"
    );
}

#[test]
fn deterministic_prng_and_clipboard_corpus_are_seed_reproducible() {
    let mut rng_a = MonkeyRng::new(0x1234_5678_9ABC_DEF0);
    let mut rng_b = MonkeyRng::new(0x1234_5678_9ABC_DEF0);
    let corpus_a = build_clipboard_fuzz_corpus(&mut rng_a, 1);
    let corpus_b = build_clipboard_fuzz_corpus(&mut rng_b, 1);
    assert_eq!(corpus_a.len(), 56);
    assert_eq!(corpus_a, corpus_b);
    assert!(
        corpus_a.iter().any(|(_, b)| b.len() == 2 * 1024 * 1024),
        "corpus must include 2 MiB blob"
    );
    assert!(
        corpus_a
            .iter()
            .any(|(m, b)| m == "image/png" && b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() > 50),
        "corpus must include valid miniature PNG"
    );
}

#[test]
fn cli_command_builders_monkey_percentiles_and_report_validation_work() {
    use monkey::{LatencyTracker, write_report_atomic};

    // 1. LatencyTracker exact percentile / edge-case aggregation
    let empty = LatencyTracker::default().summarize();
    assert_eq!(empty.count, 0);
    assert_eq!(empty.p95_us, 0);
    assert_eq!(empty.p99_us, 0);

    let mut single = LatencyTracker::with_capacity(1);
    single.record_us(420);
    let s1 = single.summarize();
    assert_eq!(
        (s1.count, s1.min_us, s1.p50_us, s1.p95_us, s1.p99_us, s1.max_us),
        (1, 420, 420, 420, 420, 420)
    );

    let mut tracker = LatencyTracker::with_capacity(100);
    for v in 1..=100_u64 {
        tracker.record_us(v * 10);
    }
    let summary = tracker.summarize();
    assert_eq!(summary.count, 100);
    assert_eq!(summary.min_us, 10);
    assert_eq!(summary.mean_us, 505);
    assert_eq!(summary.p50_us, 500);
    assert_eq!(summary.p95_us, 950);
    assert_eq!(summary.p99_us, 990);
    assert_eq!(summary.max_us, 1000);

    // 2. CLI parser builders for events, dock-edge, osd, and studio tabs + invalid paths
    assert_eq!(
        parse_cli(["events", "--count", "25"]).unwrap().command,
        CliCommand::Events { limit: Some(25) }
    );
    assert!(parse_cli(["events", "--count", "bad"]).is_err());
    assert_eq!(
        parse_cli_request(["dock-edge", "bottom"]).unwrap(),
        DaemonRequest::SetDockEdge {
            edge: DockEdge::Bottom
        }
    );
    assert_eq!(
        parse_cli_request(["osd", "volume", "72"]).unwrap(),
        DaemonRequest::Osd(OsdPayload::Volume {
            percent: 72,
            muted: false,
            device_label: None,
        })
    );
    assert_eq!(
        parse_cli_request(["record"]).unwrap(),
        DaemonRequest::ScreenRecordToggle
    );
    assert_eq!(
        parse_cli_request(["ocr"]).unwrap(),
        DaemonRequest::OcrCapture
    );

    // 3. write_report_atomic rejects empty/root filename cleanly
    let dummy_rep = MonkeySuiteReport {
        passed: true,
        seed: 1,
        rounds: 1,
        daemon_pid_initial: 1,
        daemon_pid_final: 1,
        baseline_rss_kib: 0,
        final_rss_kib: 0,
        rss_delta_kib: 0,
        baseline_open_fds: 0,
        final_open_fds: 0,
        fd_delta: 0,
        total_operations: 0,
        total_duration_ms: 0,
        overall_latency: summary,
        dbus_notifications_sent: 0,
        dbus_notifications_closed: 0,
        sni_tray_items_tested: 0,
        wayland_keyboard_gate_verified: false,
        dock_edges_exercised: Vec::new(),
        rail_styles_exercised: Vec::new(),
        locales_exercised: Vec::new(),
        presets_exercised: Vec::new(),
        corner_profiles_exercised: Vec::new(),
        malformed_ipc_probes_passed: 0,
        studio_card_probes_passed: 0,
        gtk_warnings: Vec::new(),
        thresholds: MonkeyThresholds::default(),
        stages: Vec::new(),
        failures: Vec::new(),
    };
    assert!(write_report_atomic(std::path::Path::new(""), &dummy_rep).is_err());
    assert!(write_report_atomic(std::path::Path::new("/"), &dummy_rep).is_err());
}

/// A legacy or mismatched peer cannot substitute the CLI process locale
/// for the actual desktop locale. Verify that no mutating RPC follows.
#[tokio::test]
async fn locale_toggle_stops_on_an_unexpected_snapshot_response() {
    use niridesk_ipc::{DaemonResponse, RpcRequestEnvelope, RpcResponseEnvelope, read_frame, write_frame};
    let temp = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
    let path = temp.path().join("locale.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let client = execute_invocation(CliInvocation {
        socket_path: Some(path), format: OutputFormat::Json, command: CliCommand::LocaleToggle,
    });
    let server = async {
        let (mut wire, _) = listener.accept().await.unwrap();
        let (read, codec) = read_frame::<_, RpcRequestEnvelope>(&mut wire).await.unwrap().unwrap();
        assert_eq!(read.request, DaemonRequest::GetStateSnapshot);
        write_frame(&mut wire, codec, &RpcResponseEnvelope {
            request_id: read.request_id, response: DaemonResponse::Ack { message: "unexpected".into() },
        }).await.unwrap();
        assert!(read_frame::<_, RpcRequestEnvelope>(&mut wire).await.unwrap().is_none());
    };
    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(client, server)
    }).await.unwrap();
    assert!(outcome.is_err());
}
