//! Raw malformed IPC framing fuzzing & `OpenStudioCard` `card_id` validation fuzzing.
//!
//! Directly tests `niridesk-ipc`'s wire framing invariants (including Wave 3A's
//! `.reject_trailing_bytes()` check on Bincode payloads) and `niridesk-shell`'s `card_id`
//! allowlist (`^[a-z0-9_-]{1,64}$`) against a live or mock Unix domain socket.
//! Does NOT own stage orchestration (`mod.rs`) or normal surface thrashing (`stage1_surfaces.rs`).
//! Safety invariants: never allocates oversized payloads on the wire (only writes rogue 8-byte
//! headers claiming `> MAX_FRAME_BYTES`), bounds every raw socket read/write to `2s`, and verifies
//! daemon `Ping` stays healthy and responds within `config.thresholds.max_p99_latency_us`
//! (default `<16ms`) right after every probe.

use std::time::{Duration, Instant};

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, ErrorCode, FRAME_HEADER_LEN, FRAME_MAGIC, IpcClient, IpcError,
    MAX_FRAME_BYTES, PROTOCOL_VERSION, RpcRequestEnvelope, RpcResponseEnvelope, StudioTab,
    WireCodec, encode_payload, read_frame,
};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

use super::helpers::timed_call;
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

const PROBE_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Aggregated result returned by malformed IPC framing fuzz and `OpenStudioCard` validation fuzz.
#[derive(Debug, Default)]
pub(super) struct FuzzOutcome {
    pub probes_executed: usize,
    pub probes_passed: usize,
    pub invariants: Vec<String>,
    pub failures: Vec<String>,
}

enum ExpectedReject {
    /// Strict protocol/decode error: daemon MUST return `Error { code: InvalidArgument, .. }`.
    InvalidArgumentError,
    /// Abrupt client EOF / truncated wire frame: daemon may return `InvalidArgument` OR close cleanly.
    InvalidArgumentOrEof,
}

struct RawFrameProbe {
    label: &'static str,
    bytes: Vec<u8>,
    expect: ExpectedReject,
}

fn build_raw_header(magic: [u8; 2], version: u8, codec: u8, payload_len: u32) -> [u8; FRAME_HEADER_LEN] {
    let len = payload_len.to_le_bytes();
    [magic[0], magic[1], version, codec, len[0], len[1], len[2], len[3]]
}

fn wrap_frame(codec: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    out.extend_from_slice(&build_raw_header(
        FRAME_MAGIC,
        PROTOCOL_VERSION,
        codec,
        payload.len() as u32,
    ));
    out.extend_from_slice(payload);
    out
}

fn build_malformed_ipc_probes(
    socket: &std::path::Path,
) -> Result<Vec<RawFrameProbe>, MonkeyHarnessError> {
    let encode = |codec, env: &RpcRequestEnvelope| {
        encode_payload(codec, env).map_err(|source| MonkeyHarnessError::Ipc {
            socket: socket.to_path_buf(),
            source,
        })
    };
    let ping_env = RpcRequestEnvelope {
        request_id: 9001,
        request: DaemonRequest::Ping,
    };

    let mut bincode_plus_1 = encode(WireCodec::Bincode, &ping_env)?;
    bincode_plus_1.push(0xAA);

    let mut bincode_plus_4 = encode(WireCodec::Bincode, &ping_env)?;
    bincode_plus_4.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    let mut json_plus_garbage = encode(WireCodec::Json, &ping_env)?;
    json_plus_garbage.extend_from_slice(b" garbage");

    let mut json_plus_obj = encode(WireCodec::Json, &ping_env)?;
    json_plus_obj.extend_from_slice(b"{}");

    let mut eof_mid_small = build_raw_header(FRAME_MAGIC, PROTOCOL_VERSION, WireCodec::Bincode as u8, 1024).to_vec();
    eof_mid_small.extend_from_slice(&[0x01, 0x02, 0x03]);

    // Claims > 64 KiB initial buffer cap followed by only 16 bytes + EOF to verify incremental growth.
    let mut eof_mid_large =
        build_raw_header(FRAME_MAGIC, PROTOCOL_VERSION, WireCodec::Json as u8, 96 * 1024).to_vec();
    eof_mid_large.extend_from_slice(&[b'{'; 16]);

    let mut truncated_bincode = encode(WireCodec::Bincode, &ping_env)?;
    truncated_bincode.truncate(truncated_bincode.len().saturating_sub(2));

    let oversized_plus_one = (MAX_FRAME_BYTES as u32).saturating_add(1);

    Ok(vec![
        // 1. Empty abrupt EOF connection (0 bytes).
        RawFrameProbe {
            label: "abrupt_eof_0_bytes",
            bytes: Vec::new(),
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        // 2. Truncated 8-byte frame headers (1, 2, 3, and 7 bytes).
        RawFrameProbe {
            label: "truncated_header_1_byte",
            bytes: b"S".to_vec(),
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        RawFrameProbe {
            label: "truncated_header_2_bytes",
            bytes: b"ND".to_vec(),
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        RawFrameProbe {
            label: "truncated_header_3_bytes",
            bytes: b"SN\x01".to_vec(),
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        RawFrameProbe {
            label: "truncated_header_7_bytes",
            bytes: b"SN\x01\x01\x04\x00\x00".to_vec(),
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        // 3. Invalid magic bytes.
        RawFrameProbe {
            label: "bad_magic_xx",
            bytes: build_raw_header(*b"XX", PROTOCOL_VERSION, WireCodec::Bincode as u8, 0).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "bad_magic_lowercase",
            bytes: build_raw_header(*b"sn", PROTOCOL_VERSION, WireCodec::Json as u8, 2).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "bad_magic_zero",
            bytes: build_raw_header([0, 0], PROTOCOL_VERSION, WireCodec::Bincode as u8, 0).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        // 4. Unsupported protocol versions & unknown wire codec tags.
        RawFrameProbe {
            label: "bad_version_0",
            bytes: build_raw_header(FRAME_MAGIC, 0, WireCodec::Bincode as u8, 0).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "bad_version_99",
            bytes: build_raw_header(FRAME_MAGIC, 99, WireCodec::Json as u8, 2).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "unknown_codec_0",
            bytes: build_raw_header(FRAME_MAGIC, PROTOCOL_VERSION, 0, 0).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "unknown_codec_255",
            bytes: build_raw_header(FRAME_MAGIC, PROTOCOL_VERSION, 255, 4).to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        // 5. Oversized length headers (must fail closed without allocating > MAX_FRAME_BYTES).
        RawFrameProbe {
            label: "oversized_len_max_plus_1",
            bytes: build_raw_header(
                FRAME_MAGIC,
                PROTOCOL_VERSION,
                WireCodec::Bincode as u8,
                oversized_plus_one,
            )
            .to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "oversized_len_u32_max",
            bytes: build_raw_header(
                FRAME_MAGIC,
                PROTOCOL_VERSION,
                WireCodec::Json as u8,
                u32::MAX,
            )
            .to_vec(),
            expect: ExpectedReject::InvalidArgumentError,
        },
        // 6. Abrupt EOF mid-payload (small & >64 KiB claimed length).
        RawFrameProbe {
            label: "abrupt_eof_mid_payload_1k",
            bytes: eof_mid_small,
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        RawFrameProbe {
            label: "abrupt_eof_mid_payload_96k",
            bytes: eof_mid_large,
            expect: ExpectedReject::InvalidArgumentOrEof,
        },
        // 7. Trailing garbage bytes inside length-prefixed payload (Wave 3A `.reject_trailing_bytes()`).
        RawFrameProbe {
            label: "bincode_trailing_1_byte",
            bytes: wrap_frame(WireCodec::Bincode as u8, &bincode_plus_1),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "bincode_trailing_4_bytes",
            bytes: wrap_frame(WireCodec::Bincode as u8, &bincode_plus_4),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "json_trailing_garbage",
            bytes: wrap_frame(WireCodec::Json as u8, &json_plus_garbage),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "json_trailing_object",
            bytes: wrap_frame(WireCodec::Json as u8, &json_plus_obj),
            expect: ExpectedReject::InvalidArgumentError,
        },
        // 8. Corrupt, empty, and truncated payloads with valid framing headers.
        RawFrameProbe {
            label: "bincode_empty_payload",
            bytes: wrap_frame(WireCodec::Bincode as u8, &[]),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "bincode_truncated_payload",
            bytes: wrap_frame(WireCodec::Bincode as u8, &truncated_bincode),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "json_empty_payload",
            bytes: wrap_frame(WireCodec::Json as u8, &[]),
            expect: ExpectedReject::InvalidArgumentError,
        },
        RawFrameProbe {
            label: "json_syntax_error",
            bytes: wrap_frame(WireCodec::Json as u8, b"{\"request_id\":"),
            expect: ExpectedReject::InvalidArgumentError,
        },
    ])
}

/// Returns the caller-configured post-probe `Ping` latency budget without hard clamping.
pub(super) fn post_probe_ping_budget_us(config: &MonkeyConfig) -> u64 {
    config.thresholds.max_p99_latency_us
}

/// True when the peer closed early on an invalid frame before the full write completed.
pub(super) fn is_early_disconnect(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
    )
}

/// Send malformed raw wire frames over dedicated connections and verify the daemon rejects every
/// one cleanly while remaining responsive to `Ping` within `config.thresholds.max_p99_latency_us`.
pub(super) async fn run_malformed_ipc_fuzz(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
) -> Result<FuzzOutcome, MonkeyHarnessError> {
    let probes = build_malformed_ipc_probes(&config.socket_path)?;
    let mut out = FuzzOutcome::default();
    let ping_budget_us = post_probe_ping_budget_us(config);

    for probe in probes {
        out.probes_executed += 1;
        let probe_err = execute_raw_probe(&config.socket_path, &probe, client.peer_pid()).await;
        if let Some(reason) = probe_err {
            out.failures.push(format!(
                "Malformed IPC probe '{}' failed: {reason}",
                probe.label
            ));
        } else {
            // Confirm daemon stayed healthy and within `ping_budget_us` after the malformed frame.
            let ping_started = Instant::now();
            let ping_res = timed_call(client, &config.socket_path, DaemonRequest::Ping, latency).await;
            let ping_us = u64::try_from(ping_started.elapsed().as_micros()).unwrap_or(u64::MAX);
            match ping_res {
                Ok(DaemonResponse::Pong { .. }) if ping_us < ping_budget_us => {
                    out.probes_passed += 1;
                }
                Ok(DaemonResponse::Pong { .. }) => {
                    out.failures.push(format!(
                        "Malformed IPC probe '{}' degraded post-probe Ping latency: {ping_us} us >= {ping_budget_us} us",
                        probe.label
                    ));
                }
                Ok(other) => {
                    out.failures.push(format!(
                        "Malformed IPC probe '{}' corrupted subsequent Ping response: {other:?}",
                        probe.label
                    ));
                }
                Err(err) => {
                    out.failures.push(format!(
                        "Malformed IPC probe '{}' broke daemon IPC socket: {err}",
                        probe.label
                    ));
                    return Err(err);
                }
            }
        }
    }

    if out.failures.is_empty() {
        out.invariants.push(format!(
            "Rejected all {} malformed IPC framing probes (truncated headers, bad magic/version/codec, oversized len, abrupt EOF, Bincode/JSON trailing garbage bytes) with post-probe Ping < {} us",
            out.probes_passed, ping_budget_us
        ));
    }
    Ok(out)
}

async fn execute_raw_probe(
    sock: &std::path::Path,
    probe: &RawFrameProbe,
    expected: Option<u32>,
) -> Option<String> {
    let mut stream = match tokio::time::timeout(PROBE_IO_TIMEOUT, UnixStream::connect(sock)).await {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => return Some(format!("connect failed: {err}")),
        Err(_) => return Some("connect timed out".to_string()),
    };

    // Sending a valid frame first would invalidate the malformed-first-frame
    // check. Bind each raw stream to the already authenticated client PID.
    if !stream.peer_cred().is_ok_and(|cred| {
        cred.uid() == niridesk_fs::real_uid()
            && expected.is_some()
            && cred.pid().and_then(|n| u32::try_from(n).ok()) == expected
    }) {
        return Some("IPC peer changed before malformed frame".into());
    }
    if !probe.bytes.is_empty() {
        match tokio::time::timeout(PROBE_IO_TIMEOUT, stream.write_all(&probe.bytes)).await {
            Err(_) => return Some("write timed out".to_string()),
            // Server closing immediately on an oversized/bad header is valid rejection on some races.
            Ok(Err(err)) if is_early_disconnect(err.kind()) => {}
            Ok(Err(err)) => return Some(format!("write error: {err}")),
            Ok(Ok(())) => {}
        }
    }

    // Half-close write side (`SHUT_WR`) so abrupt-EOF probes trigger EOF while still letting the
    // daemon send back a structured JSON error envelope on the read half if it chooses to.
    let _ = stream.shutdown().await;

    let reply = tokio::time::timeout(
        PROBE_IO_TIMEOUT,
        read_frame::<_, RpcResponseEnvelope>(&mut stream),
    )
    .await;

    match (reply, &probe.expect) {
        (Err(_), _) => Some("daemon hung (read_frame timed out)".to_string()),
        (
            Ok(Ok(Some((env, _codec)))),
            ExpectedReject::InvalidArgumentError | ExpectedReject::InvalidArgumentOrEof,
        ) => match env.response {
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            } => None,
            other => Some(format!(
                "expected Error(InvalidArgument), daemon returned {other:?}"
            )),
        },
        (Ok(Ok(None)), ExpectedReject::InvalidArgumentOrEof) => None,
        (Ok(Err(IpcError::UnexpectedEof)), ExpectedReject::InvalidArgumentOrEof) => None,
        (Ok(Err(IpcError::Io(err))), ExpectedReject::InvalidArgumentOrEof)
            if err.kind() == std::io::ErrorKind::ConnectionReset =>
        {
            None
        }
        (Ok(Ok(None)), ExpectedReject::InvalidArgumentError) => {
            Some("expected Error(InvalidArgument), daemon closed silently with EOF".to_string())
        }
        (Ok(Err(err)), _) => Some(format!("unexpected framing error reading reply: {err}")),
    }
}

/// Exercise valid and hostile `OpenStudioCard` `card_id`s across the live/mock IPC socket.
pub(super) async fn run_studio_card_validation_fuzz(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
) -> Result<FuzzOutcome, MonkeyHarnessError> {
    let mut out = FuzzOutcome::default();
    let max_valid_id = "a".repeat(64);
    let over_64_id = "x".repeat(65);
    let over_512_id = "z".repeat(512);

    let valid_cases: Vec<(StudioTab, &str)> = vec![
        (StudioTab::Home, "a"),
        (StudioTab::Home, "home-overview"),
        (StudioTab::DisplayInput, "display-overview-gestures"),
        (StudioTab::DisplayInput, "display-named-workspaces"),
        (StudioTab::AudioCapture, "capture-dynamic-cast"),
        (StudioTab::PackagesSecurity, "pkg-passkey-vault"),
        (StudioTab::StorageServices, "storage-snapper-coredump"),
        (StudioTab::AudioCapture, "audio-privacy-shield"),
        (StudioTab::PerformanceGaming, "perf-wakeup-sources"),
        (StudioTab::Appearance, "appearance-accessibility"),
        (StudioTab::Appearance, "appearance-rail-modules"),
        (StudioTab::PerformanceGaming, "perf-power-endurance"),
        (StudioTab::PerformanceGaming, "perf-scx-silicon"),
        (StudioTab::ConfigsAudit, "system-audit"),
        (StudioTab::Appearance, "foo_bar_09"),
        (StudioTab::ConfigsAudit, max_valid_id.as_str()),
    ];

    for (tab, card_id) in valid_cases {
        out.probes_executed += 1;
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::OpenStudioCard {
                tab,
                card_id: card_id.to_string(),
            },
            latency,
        )
        .await?;
        match resp {
            DaemonResponse::SurfaceState { surface, visible }
                if surface == "niridesk-studio" && visible =>
            {
                out.probes_passed += 1;
            }
            DaemonResponse::Error { code, message } => {
                out.failures.push(format!(
                    "Valid OpenStudioCard({tab:?}, '{card_id}') rejected with {code:?}: {message}"
                ));
            }
            other => {
                out.failures.push(format!(
                    "Valid OpenStudioCard({tab:?}, '{card_id}') returned unexpected response {other:?}"
                ));
            }
        }
    }

    let invalid_ids: Vec<&str> = vec![
        "",
        "../etc/passwd",
        "../../secret",
        "bad/path",
        "bad\\path",
        "card;rm -rf /",
        "$(whoami)",
        "`id`",
        "card|cat /etc/shadow",
        "card&&echo",
        "card name",
        "card\nline",
        "card\0nul",
        "BadUpper",
        "空间卡片",
        over_64_id.as_str(),
        over_512_id.as_str(),
    ];

    for bad_id in invalid_ids {
        out.probes_executed += 1;
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::Home,
                card_id: bad_id.to_string(),
            },
            latency,
        )
        .await?;
        match resp {
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            } => {
                out.probes_passed += 1;
            }
            other => {
                out.failures.push(format!(
                    "Invalid OpenStudioCard card_id {:?} was NOT rejected as InvalidArgument (got {other:?})",
                    bad_id
                ));
            }
        }
    }

    if out.failures.is_empty() {
        out.invariants.push(format!(
            "Verified all {} OpenStudioCard IPC validation probes (valid 1..=64 char IDs accepted; empty, traversal, shell metachar, NUL, uppercase, Unicode, and >64 char IDs rejected)",
            out.probes_passed
        ));
    }
    Ok(out)
}

/// Exercise hostile/invalid `DesktopMode` actions across the live/mock IPC socket and confirm
/// every unknown or malformed action returns `Error(InvalidArgument)` without crashing the daemon.
pub(super) async fn run_desktop_mode_validation_fuzz(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
) -> Result<FuzzOutcome, MonkeyHarnessError> {
    let mut out = FuzzOutcome::default();
    let long_action = "x".repeat(128);
    let invalid_actions: Vec<&str> = vec![
        "",
        "   ",
        "invalid",
        "turbo_mode",
        "../etc/passwd",
        "focus;rm -rf /",
        "focus\0nul",
        "focus\nundo",
        "空间模式",
        long_action.as_str(),
    ];

    let ping_budget_us = post_probe_ping_budget_us(config);
    for action in invalid_actions {
        out.probes_executed += 1;
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DesktopMode {
                action: action.to_string(),
            },
            latency,
        )
        .await?;
        match resp {
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            } => {
                // Verify the daemon stayed responsive immediately after rejecting the bad mode.
                let ping_started = Instant::now();
                let ping_resp =
                    timed_call(client, &config.socket_path, DaemonRequest::Ping, latency).await?;
                let ping_us =
                    u64::try_from(ping_started.elapsed().as_micros()).unwrap_or(u64::MAX);
                match ping_resp {
                    DaemonResponse::Pong { .. } if ping_us < ping_budget_us => {
                        out.probes_passed += 1;
                    }
                    DaemonResponse::Pong { .. } => {
                        out.failures.push(format!(
                            "Invalid DesktopMode {action:?} degraded post-probe Ping latency: {ping_us} us >= {ping_budget_us} us"
                        ));
                    }
                    other => {
                        out.failures.push(format!(
                            "Invalid DesktopMode {action:?} corrupted post-probe Ping response: {other:?}"
                        ));
                    }
                }
            }
            other => {
                out.failures.push(format!(
                    "Invalid DesktopMode action {action:?} was NOT rejected as InvalidArgument (got {other:?})"
                ));
            }
        }
    }

    if out.failures.is_empty() {
        out.invariants.push(format!(
            "Rejected all {} invalid/fuzz DesktopMode actions with Error(InvalidArgument) and post-probe Ping < {} us",
            out.probes_passed, ping_budget_us
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monkey::types::MonkeyThresholds;
    use std::io::ErrorKind;
    use std::path::PathBuf;

    #[test]
    fn post_probe_ping_budget_respects_caller_threshold_without_clamping() {
        let mut cfg = MonkeyConfig {
            socket_path: PathBuf::from("/nonexistent.sock"),
            seed: 1,
            rounds: 1,
            warmup_ops: 0,
            jitter_max_ms: 0,
            reclaim_settle_ms: 0,
            dbus_address: None,
            wayland_input: false,
            report_path: None,
            thresholds: MonkeyThresholds {
                max_p99_latency_us: 32_000,
                ..MonkeyThresholds::default()
            },
        };
        assert_eq!(post_probe_ping_budget_us(&cfg), 32_000);
        cfg.thresholds.max_p99_latency_us = 9_500;
        assert_eq!(post_probe_ping_budget_us(&cfg), 9_500);
    }

    #[test]
    fn early_disconnect_matches_exact_io_error_kinds() {
        assert!(is_early_disconnect(ErrorKind::BrokenPipe));
        assert!(is_early_disconnect(ErrorKind::ConnectionReset));
        assert!(!is_early_disconnect(ErrorKind::PermissionDenied));
        assert!(!is_early_disconnect(ErrorKind::TimedOut));
    }
}
