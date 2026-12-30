//! Unit and in-process mock-daemon integration tests for `niridesk_ctl::monkey`.
//!
//! Covers:
//! - Malformed IPC framing fuzzing (all 24 wire probes, including Wave 3A `.reject_trailing_bytes()`
//!   and post-probe `<16ms` `Ping` health checks) plus negative verification against a permissive
//!   fake server that ignores trailing bytes.
//! - `OpenStudioCard` valid/invalid `card_id` IPC fuzzing.
//! - Spatial Glass v2 `RailStyle` × 4-edge `DockEdge` matrix (`FloatingIslands` vs `UnifiedSpine`),
//!   `mapped_surface_namespaces` assertions, and recovery when Stage 1 left `rail_visible == false`.
//! - `mock_daemon` `SetRailStyle` / `show_telemetry` / `mapped_surfaces` parity.
//! - `write_report_atomic` symlink rejection, `0o600` mode, and invalid path guards.
//! - Backward-compatible JSON deserialization of pre-Wave-3B `MonkeySuiteReport` payloads.
//! - `LatencyTracker`, `MonkeyRng`, `build_clipboard_fuzz_corpus`, and `rail-style` CLI parsing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, DockEdge, ErrorCode, FRAME_HEADER_LEN, FRAME_MAGIC, IpcClient,
    IpcError, MAX_FRAME_BYTES, MonkeyAction, PROTOCOL_VERSION, RailStyle, RpcRequestEnvelope,
    RpcResponseEnvelope, UiLocale, WireCodec, bind_unix_listener, decode_frame_from_slice,
    encode_frame_to_vec, read_frame, write_frame,
};
use tokio::io::AsyncReadExt;

use crate::actions::format_response_human;
use crate::cli::parse_cli_request;
use crate::mock_daemon::{FaultInjection, MockShellHarness};

use super::helpers::{connect_client, wait_for_reclaim_settled, write_report_atomic};
use super::malformed_ipc::{
    run_desktop_mode_validation_fuzz, run_malformed_ipc_fuzz, run_studio_card_validation_fuzz,
};
use super::stage4_clipboard::build_clipboard_fuzz_corpus;
use super::stage5_themes_edges::run_stage_5_theme_dock_locale_storm;
use super::types::{LatencyTracker, MonkeyConfig, MonkeyRng, MonkeySuiteReport, MonkeyThresholds};
use super::{compute_rss_delta_kib, initial_latency_capacity};

mod isolation;

fn test_config(socket_path: &Path) -> MonkeyConfig {
    MonkeyConfig {
        socket_path: socket_path.to_path_buf(),
        seed: 0x5E1A_2026_CAFE_BABE,
        rounds: 1,
        warmup_ops: 0,
        jitter_max_ms: 0,
        reclaim_settle_ms: 0,
        dbus_address: None,
        wayland_input: false,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    }
}

#[tokio::test]
async fn malformed_ipc_fuzz_rejects_all_bad_frames_and_keeps_ping_healthy() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let cfg = test_config(&harness.socket_path);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect mock client");
    let mut latency = LatencyTracker::default();

    let out = run_malformed_ipc_fuzz(&cfg, &mut client, &mut latency)
        .await
        .expect("malformed IPC fuzz executes");

    assert!(
        out.failures.is_empty(),
        "malformed IPC fuzz failures: {:?}",
        out.failures
    );
    assert_eq!(out.probes_executed, out.probes_passed);
    assert!(
        out.probes_passed >= 20,
        "expected >= 20 malformed framing probes, got {}",
        out.probes_passed
    );
    assert!(
        latency.summarize().max_us < 16_000,
        "expected post-probe Ping max latency < 16ms, got {:?}",
        latency.summarize()
    );
}

#[tokio::test]
async fn malformed_ipc_fuzz_catches_permissive_server_accepting_trailing_garbage() {
    // Spawn a deliberately buggy raw Unix server that ignores headers/trailing bytes and replies Pong.
    let temp_dir = std::env::temp_dir().join(format!("niridesk-ctl-permissive-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    let sock_path = temp_dir.join("buggy.sock");
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                // Deliberately permissive handler: valid requests get Pong with matching ID,
                // while malformed frames (including trailing bytes) also wrongly receive Pong!
                let mut buf = [0u8; 512];
                loop {
                    let read_res =
                        tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf))
                            .await;
                    let Ok(Ok(n)) = read_res else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let (request_id, codec) = match niridesk_ipc::decode_frame_from_slice::<
                        RpcRequestEnvelope,
                    >(&buf[..n])
                    {
                        Ok((env, c, _)) => (env.request_id, c),
                        Err(_) => (0, WireCodec::Json),
                    };
                    let reply = RpcResponseEnvelope {
                        request_id,
                        response: DaemonResponse::Pong {
                            pid: std::process::id(),
                            protocol_version: PROTOCOL_VERSION,
                            timestamp_ns: 0,
                        },
                    };
                    if write_frame(&mut stream, codec, &reply).await.is_err() {
                        break;
                    }
                    if request_id == 0 {
                        break;
                    }
                }
            });
        }
    });

    let cfg = test_config(&sock_path);
    let mut client = IpcClient::connect_with_codec(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect buggy server");
    let mut latency = LatencyTracker::default();
    let out = run_malformed_ipc_fuzz(&cfg, &mut client, &mut latency).await.expect("fuzz completes");

    srv.abort();
    let _ = fs::remove_dir_all(&temp_dir);

    assert!(
        !out.failures.is_empty(),
        "malformed IPC fuzz MUST fail against a server returning Pong for bad frames"
    );
    let joined = out.failures.join(" | ");
    assert!(
        joined.contains("bincode_trailing_1_byte"),
        "expected bincode_trailing_1_byte failure, got: {joined}"
    );
}

#[tokio::test]
async fn studio_card_validation_fuzz_enforces_strict_allowlist() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let cfg = test_config(&harness.socket_path);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Json)
        .await
        .expect("connect mock client");
    let mut latency = LatencyTracker::default();

    let out = run_studio_card_validation_fuzz(&cfg, &mut client, &mut latency)
        .await
        .expect("card fuzz executes");
    assert!(
        out.failures.is_empty(),
        "OpenStudioCard fuzz failures: {:?}",
        out.failures
    );
    assert_eq!(out.probes_executed, out.probes_passed);
    assert!(
        out.probes_passed >= 20,
        "expected >= 20 OpenStudioCard probes, got {}",
        out.probes_passed
    );
}

#[tokio::test]
async fn stage5_spatial_glass_v2_matrix_recovers_hidden_rail_and_restores_state() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    // Simulate Stage 1 leaving `rail_visible = false` and an initial `UnifiedSpine` + `Right` config.
    let (initial_snapshot, baseline_health) = {
        let mut guard = harness.state.lock().await;
        guard.snapshot.rail_visible = false;
        guard.snapshot.rail_style = RailStyle::UnifiedSpine;
        guard.snapshot.rail_show_telemetry = false;
        guard.snapshot.rail_edge = DockEdge::Right;
        let snap = guard.snapshot.clone();
        drop(guard);
        let mut tmp_client = IpcClient::connect(&harness.socket_path).await.unwrap();
        let health = match tmp_client
            .call(DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics))
            .await
            .unwrap()
        {
            DaemonResponse::MonkeyReport(r) => r,
            other => panic!("expected HealthMetrics report, got {other:?}"),
        };
        (snap, health)
    };

    let cfg = test_config(&harness.socket_path);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .unwrap();
    let mut rng = MonkeyRng::new(cfg.seed);

    let out = run_stage_5_theme_dock_locale_storm(
        &cfg,
        &mut client,
        &mut rng,
        &initial_snapshot,
        &baseline_health,
    )
    .await
    .expect("Stage 5 executed");

    assert!(
        out.report.passed,
        "Stage 5 island matrix failed: {:?}",
        out.report.failures
    );
    assert_eq!(
        out.rail_styles_seen,
        vec!["floating_islands".to_string(), "unified_spine".to_string()]
    );
    assert_eq!(out.edges_seen.len(), 4);
    assert_eq!(out.locales_seen.len(), 2);
    assert_eq!(out.presets_seen.len(), 19);
    assert_eq!(out.profiles_seen.len(), 3);

    // Verify exact restoration of pre-Stage-5 state.
    let final_snap = harness.state.lock().await.snapshot.clone();
    assert_eq!(final_snap.rail_visible, initial_snapshot.rail_visible);
    assert_eq!(final_snap.rail_style, initial_snapshot.rail_style);
    assert_eq!(final_snap.rail_show_telemetry, initial_snapshot.rail_show_telemetry);
    assert_eq!(final_snap.rail_edge, initial_snapshot.rail_edge);
}

#[tokio::test]
async fn wait_for_reclaim_settled_waits_for_delayed_fd_reclamation() {
    let harness = MockShellHarness::spawn(
        false,
        FaultInjection {
            steal_focus_on_osd: false,
            emit_css_warning: false,
            synthetic_rss_leak_kib: 8 * 1024,
            synthetic_fd_leak: 6,
        },
    )
    .await;
    let state_ref = std::sync::Arc::clone(&harness.state);
    let reclaimer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(35)).await;
        let mut guard = state_ref.lock().await;
        guard.faults.synthetic_rss_leak_kib = 0;
        guard.faults.synthetic_fd_leak = 0;
    });

    let mut client = connect_client(&harness.socket_path, WireCodec::Bincode)
        .await
        .unwrap();
    let settled = wait_for_reclaim_settled(&mut client, &harness.socket_path, 20)
        .await
        .expect("reclaim settle succeeds");
    let _ = reclaimer.await;

    let baseline = {
        let mut c2 = connect_client(&harness.socket_path, WireCodec::Bincode)
            .await
            .unwrap();
        wait_for_reclaim_settled(&mut c2, &harness.socket_path, 0)
            .await
            .unwrap()
    };
    assert_eq!(settled.open_fds, baseline.open_fds);
    assert_eq!(settled.rss_kib, baseline.rss_kib);
}

#[tokio::test]
async fn mock_daemon_rail_style_mirrors_island_namespaces_and_cli_formatting() {
    assert_eq!(
        parse_cli_request(["rail-style", "unified_spine", "--no-telemetry"]).unwrap(),
        DaemonRequest::SetRailStyle {
            style: RailStyle::UnifiedSpine,
            show_telemetry: Some(false),
        }
    );
    assert_eq!(
        parse_cli_request(["bar-style", "islands", "--telemetry"]).unwrap(),
        DaemonRequest::SetRailStyle {
            style: RailStyle::FloatingIslands,
            show_telemetry: Some(true),
        }
    );
    assert!(parse_cli_request(["rail-style"]).is_err());
    assert!(parse_cli_request(["rail-style", "invalid"]).is_err());
    assert!(parse_cli_request(["rail-style", "floating_islands", "--bogus"]).is_err());

    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let mut client = IpcClient::connect(&harness.socket_path).await.unwrap();

    // FloatingIslands (default) with telemetry=true exposes core trio + telemetry island.
    let rep_floating = match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport, got {other:?}"),
    };
    assert!(rep_floating.mapped_surfaces.iter().any(|s| s == "niridesk-rail"));
    assert!(rep_floating.mapped_surfaces.iter().any(|s| s == "niridesk-rail-center"));
    assert!(rep_floating.mapped_surfaces.iter().any(|s| s == "niridesk-rail-end"));
    assert!(rep_floating.mapped_surfaces.iter().any(|s| s == "niridesk-rail-telemetry"));
    assert!(!rep_floating.mapped_surfaces.iter().any(|s| s == "niridesk-rail-apps"));

    // Turning off telemetry with 0 tray items hides `niridesk-rail-telemetry`.
    let ack = client
        .call(DaemonRequest::SetRailStyle {
            style: RailStyle::FloatingIslands,
            show_telemetry: Some(false),
        })
        .await
        .unwrap();
    if let DaemonResponse::Ack { ref message } = ack {
        let rendered_zh = format_response_human(&ack, UiLocale::ZhCn, Duration::from_millis(1));
        assert!(rendered_zh.contains("多段悬浮岛"), "got {rendered_zh}");
        assert!(rendered_zh.contains("关闭"), "got {rendered_zh}");
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &rendered_zh).is_ok(),
            "zh ack failed purity check for '{message}': {rendered_zh}"
        );
    } else {
        panic!("expected Ack, got {ack:?}");
    }
    let rep_no_telem = match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport, got {other:?}"),
    };
    assert!(!rep_no_telem.mapped_surfaces.iter().any(|s| s == "niridesk-rail-telemetry"));

    // UnifiedSpine collapses to `niridesk-rail` only.
    let _ = client
        .call(DaemonRequest::SetRailStyle {
            style: RailStyle::UnifiedSpine,
            show_telemetry: Some(true),
        })
        .await
        .unwrap();
    let rep_spine = match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport, got {other:?}"),
    };
    assert!(rep_spine.mapped_surfaces.iter().any(|s| s == "niridesk-rail"));
    for forbidden in [
        "niridesk-rail-apps",
        "niridesk-rail-center",
        "niridesk-rail-telemetry",
        "niridesk-rail-end",
    ] {
        assert!(
            !rep_spine.mapped_surfaces.iter().any(|s| s == forbidden),
            "unexpected {forbidden} in UnifiedSpine: {:?}",
            rep_spine.mapped_surfaces
        );
    }

    // Island namespaces localize cleanly in both `zh_CN` and `en_US`.
    for ns in [
        "niridesk-rail-apps",
        "niridesk-rail-center",
        "niridesk-rail-telemetry",
        "niridesk-rail-end",
    ] {
        let resp = DaemonResponse::SurfaceState {
            surface: ns.to_string(),
            visible: true,
        };
        let zh = format_response_human(&resp, UiLocale::ZhCn, Duration::from_micros(250));
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(), "got {zh}");
        let en = format_response_human(&resp, UiLocale::EnUs, Duration::from_micros(250));
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok(), "got {en}");
    }
}

#[test]
fn write_report_atomic_enforces_0600_rejects_symlinks_and_supports_legacy_json() {
    let temp_dir = std::env::temp_dir().join(format!("niridesk-ctl-report-sec-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    // Legacy JSON lacking Wave 3B additive fields MUST still deserialize cleanly.
    let legacy_json = r#"{"passed":true,"seed":1,"rounds":1,"daemon_pid_initial":100,"daemon_pid_final":100,"baseline_rss_kib":1024,"final_rss_kib":1024,"rss_delta_kib":0,"baseline_open_fds":10,"final_open_fds":10,"fd_delta":0,"total_operations":5,"total_duration_ms":1,"overall_latency":{"count":5,"min_us":10,"mean_us":20,"p50_us":20,"p95_us":30,"p99_us":40,"max_us":40},"dbus_notifications_sent":0,"dbus_notifications_closed":0,"presets_exercised":[],"corner_profiles_exercised":[],"gtk_warnings":[],"thresholds":{"max_rss_delta_kib":24576,"max_fd_delta":4,"max_p95_latency_us":8000,"max_p99_latency_us":16000,"max_single_stall_us":50000},"stages":[],"failures":[]}"#;
    let decoded: MonkeySuiteReport =
        serde_json::from_str(legacy_json).expect("legacy report deserializes cleanly");
    assert!(decoded.rail_styles_exercised.is_empty());
    assert_eq!(decoded.malformed_ipc_probes_passed, 0);
    assert_eq!(decoded.studio_card_probes_passed, 0);

    // Atomic report file is written with 0o600 owner-only permissions.
    let report_path = temp_dir.join("report.json");
    write_report_atomic(&report_path, &decoded).expect("write report");
    let mode = fs::metadata(&report_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Symlink target is rejected explicitly.
    let symlink_path = temp_dir.join("link.json");
    std::os::unix::fs::symlink(&report_path, &symlink_path).unwrap();
    assert!(write_report_atomic(&symlink_path, &decoded).is_err());

    // Sanity-check seed reproducibility via modularized helpers.
    let mut rng_a = MonkeyRng::new(0xCAFE_1234);
    let mut rng_b = MonkeyRng::new(0xCAFE_1234);
    assert_eq!(
        build_clipboard_fuzz_corpus(&mut rng_a, 1),
        build_clipboard_fuzz_corpus(&mut rng_b, 1)
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn desktop_mode_validation_fuzz_rejects_invalid_actions_and_keeps_ping_healthy() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let cfg = test_config(&harness.socket_path);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect mock client");
    let mut latency = LatencyTracker::default();

    let out = run_desktop_mode_validation_fuzz(&cfg, &mut client, &mut latency)
        .await
        .expect("desktop mode fuzz executes");
    assert!(
        out.failures.is_empty(),
        "DesktopMode validation fuzz failures: {:?}",
        out.failures
    );
    assert_eq!(out.probes_executed, out.probes_passed);
    assert!(out.probes_passed >= 8);
}

#[test]
fn decode_frame_from_slice_enforces_exact_header_and_size_bounds() {
    let make_header = |magic: [u8; 2], version: u8, codec: u8, len: u32| -> [u8; FRAME_HEADER_LEN] {
        let le = len.to_le_bytes();
        [magic[0], magic[1], version, codec, le[0], le[1], le[2], le[3]]
    };

    // Sub-header lengths (0..FRAME_HEADER_LEN) always fail with UnexpectedEof.
    for trunc_len in [0usize, 1, 2, FRAME_HEADER_LEN - 1] {
        let buf = vec![0u8; trunc_len];
        assert!(matches!(
            decode_frame_from_slice::<RpcRequestEnvelope>(&buf),
            Err(IpcError::UnexpectedEof)
        ));
    }

    // Invalid magic, unsupported protocol version, and unknown codec tags fail closed.
    let bad_magic = make_header(*b"XX", PROTOCOL_VERSION, WireCodec::Bincode as u8, 0);
    assert!(matches!(
        decode_frame_from_slice::<RpcRequestEnvelope>(&bad_magic),
        Err(IpcError::InvalidMagic([b'X', b'X']))
    ));
    let bad_ver = make_header(
        FRAME_MAGIC,
        PROTOCOL_VERSION.wrapping_add(1),
        WireCodec::Json as u8,
        0,
    );
    assert!(matches!(
        decode_frame_from_slice::<RpcRequestEnvelope>(&bad_ver),
        Err(IpcError::UnsupportedVersion { .. })
    ));
    for bad_codec in [0u8, 3u8, 255u8] {
        let hdr = make_header(FRAME_MAGIC, PROTOCOL_VERSION, bad_codec, 0);
        assert!(matches!(
            decode_frame_from_slice::<RpcRequestEnvelope>(&hdr),
            Err(IpcError::UnknownCodec(c)) if c == bad_codec
        ));
    }

    // Exact MAX_FRAME_BYTES passes the header bound check (yields UnexpectedEof without body);
    // MAX_FRAME_BYTES + 1 and u32::MAX fail immediately with FrameTooLarge.
    let exact_max = make_header(
        FRAME_MAGIC,
        PROTOCOL_VERSION,
        WireCodec::Bincode as u8,
        MAX_FRAME_BYTES as u32,
    );
    assert!(matches!(
        decode_frame_from_slice::<RpcRequestEnvelope>(&exact_max),
        Err(IpcError::UnexpectedEof)
    ));
    for over in [(MAX_FRAME_BYTES as u32).saturating_add(1), u32::MAX] {
        let hdr = make_header(FRAME_MAGIC, PROTOCOL_VERSION, WireCodec::Json as u8, over);
        assert!(matches!(
            decode_frame_from_slice::<RpcRequestEnvelope>(&hdr),
            Err(IpcError::FrameTooLarge { size }) if size == over as usize
        ));
    }

    // Valid header claiming 0 payload bytes rejects empty Bincode and JSON payloads.
    let empty_bin = make_header(FRAME_MAGIC, PROTOCOL_VERSION, WireCodec::Bincode as u8, 0);
    assert!(matches!(
        decode_frame_from_slice::<RpcRequestEnvelope>(&empty_bin),
        Err(IpcError::Bincode(_))
    ));
    let empty_json = make_header(FRAME_MAGIC, PROTOCOL_VERSION, WireCodec::Json as u8, 0);
    assert!(matches!(
        decode_frame_from_slice::<RpcRequestEnvelope>(&empty_json),
        Err(IpcError::Json(_))
    ));

    // Valid Ping round-trips cleanly; bumping header length to include 1 trailing byte rejects.
    let env = RpcRequestEnvelope {
        request_id: 77,
        request: DaemonRequest::Ping,
    };
    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let mut frame = encode_frame_to_vec(codec, &env).expect("encode Ping frame");
        let (decoded, got_codec, consumed) =
            decode_frame_from_slice::<RpcRequestEnvelope>(&frame).expect("decode exact frame");
        assert_eq!(decoded.request_id, 77);
        assert_eq!(got_codec, codec);
        assert_eq!(consumed, frame.len());

        let bumped_len = ((frame.len() - FRAME_HEADER_LEN) + 1) as u32;
        frame[4..8].copy_from_slice(&bumped_len.to_le_bytes());
        frame.push(0xAA);
        assert!(
            decode_frame_from_slice::<RpcRequestEnvelope>(&frame).is_err(),
            "trailing payload byte must fail closed for {codec:?}"
        );
    }
}

#[tokio::test]
async fn malformed_ipc_fuzz_flags_silent_eof_on_oversized_header() {
    let temp_dir = std::env::temp_dir().join(format!("niridesk-ctl-silent-eof-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    let sock_path = temp_dir.join("silent.sock");
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                loop {
                    match read_frame::<_, RpcRequestEnvelope>(&mut stream).await {
                        Ok(Some((env, codec))) => {
                            let reply = RpcResponseEnvelope {
                                request_id: env.request_id,
                                response: DaemonResponse::Pong {
                                    pid: std::process::id(),
                                    protocol_version: PROTOCOL_VERSION,
                                    timestamp_ns: 0,
                                },
                            };
                            if write_frame(&mut stream, codec, &reply).await.is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        // Deliberate defect: silently close on MAX_FRAME_BYTES + 1 instead of
                        // returning Error(InvalidArgument).
                        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES.saturating_add(1) => {
                            break;
                        }
                        Err(_) => {
                            let reply = RpcResponseEnvelope {
                                request_id: 0,
                                response: DaemonResponse::Error {
                                    code: ErrorCode::InvalidArgument,
                                    message: "rejected".to_string(),
                                },
                            };
                            let _ = write_frame(&mut stream, WireCodec::Json, &reply).await;
                            break;
                        }
                    }
                }
            });
        }
    });

    let cfg = test_config(&sock_path);
    let mut client = IpcClient::connect_with_codec(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect silent-eof server");
    let mut latency = LatencyTracker::default();
    let out = run_malformed_ipc_fuzz(&cfg, &mut client, &mut latency).await.expect("fuzz completes");

    srv.abort();
    let _ = fs::remove_dir_all(&temp_dir);

    assert!(
        !out.failures.is_empty(),
        "malformed IPC fuzz MUST fail when server silently closes on oversized header"
    );
    let joined = out.failures.join(" | ");
    assert!(
        joined.contains("oversized_len_max_plus_1")
            && joined.contains("closed silently with EOF"),
        "expected silent EOF failure on oversized_len_max_plus_1, got: {joined}"
    );
}

#[test]
fn compute_rss_delta_kib_clamps_extreme_u64_boundaries() {
    let cases = [
        (0, 0, 0), (100, 250, 150), (250, 100, -150),
        (0, i64::MAX as u64, i64::MAX), (0, (i64::MAX as u64) + 1, i64::MAX),
        (0, u64::MAX, i64::MAX), (i64::MAX as u64, 0, -i64::MAX),
        ((i64::MAX as u64) + 1, 0, i64::MIN), (u64::MAX, 0, i64::MIN),
        (u64::MAX, u64::MAX, 0), (u64::MAX, i64::MAX as u64, i64::MIN),
        (u64::MAX, (i64::MAX as u64) - 1, i64::MIN), (i64::MAX as u64, u64::MAX, i64::MAX),
        (u64::MAX - 1, u64::MAX, 1), (u64::MAX, u64::MAX - 1, -1),
    ];
    for (baseline, final_rss, expected) in cases {
        assert_eq!(compute_rss_delta_kib(baseline, final_rss), expected);
    }
}

#[test]
fn initial_latency_capacity_uses_saturating_mul() {
    assert_eq!(initial_latency_capacity(0), 0);
    assert_eq!(initial_latency_capacity(1), 2048);
    assert_eq!(initial_latency_capacity(4), 8192);
    assert_eq!(initial_latency_capacity(u32::MAX), 2048usize.saturating_mul(u32::MAX as usize));
    for (cap, exp) in [(0, 0), (16, 16), (1_048_576, 1_048_576), (1_048_577, 1_048_576), (usize::MAX, 1_048_576)] { assert_eq!(LatencyTracker::with_capacity(cap).capacity(), exp); }
}
