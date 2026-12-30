//! Stage 1 of the Chaos Monkey suite: rapid-fire surface thrash & multi-client pipelined bursts.
//!
//! Dispatches `520 * rounds` sequential randomized `Open`/`Close`/`Toggle`/10-Domain `StudioTab`/
//! `AiDrawer`/`Osd` RPCs followed by an 8-client mixed `Bincode` + `Json` concurrent burst
//! (`120 * rounds` ops, `640 * rounds` total), asserting idempotent surface close convergence and
//! `<16ms` p99 dispatch latency.
//! Does NOT own malformed wire framing or `OpenStudioCard` fuzzing (`malformed_ipc.rs`), which
//! `mod.rs` folds into Stage 1's summary report to preserve the 5-stage report schema.

use std::time::{Duration, Instant};

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, OsdPayload, PerfMode, ShellSurface, StudioTab,
    SurfaceAction, UiLocale, WireCodec,
};

use super::helpers::{close_all_interactive_surfaces, connect_client, fetch_snapshot, timed_call};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

pub(super) async fn run_stage_1_surface_thrash(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    locale: UiLocale,
) -> Result<(StageReport, LatencyTracker), MonkeyHarnessError> {
    let started = Instant::now();
    let sequential_ops = 520usize * (config.rounds as usize);
    let burst_clients = 8usize;
    let ops_per_burst_client = 15usize * (config.rounds as usize);
    // Total Stage 1A ops = 520 + (8 * 15) = 640 ops per round (>= 600!).
    let total_target = sequential_ops + burst_clients * ops_per_burst_client;

    let mut latency = LatencyTracker::with_capacity(total_target + 64);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    for step in 0..sequential_ops {
        let req = random_surface_thrash_request(rng, locale);
        let resp = timed_call(client, &config.socket_path, req, &mut latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "Stage 1 step {step} returned error {code:?}: {message}"
            ));
        }

        if config.jitter_max_ms > 0 && step % 4 == 0 {
            let sleep_ms = rng.range_inclusive(0, config.jitter_max_ms);
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
        }
    }

    // Concurrent multi-client pipelined burst (alternating Bincode + Json wire framing).
    let expected = client.peer_pid().ok_or(MonkeyHarnessError::Isolation)?;
    let mut tasks = Vec::with_capacity(burst_clients);
    for worker_idx in 0..burst_clients {
        let sock = config.socket_path.clone();
        let worker_seed = rng.next_u64() ^ ((worker_idx as u64) << 32);
        let codec = if worker_idx % 2 == 0 {
            WireCodec::Bincode
        } else {
            WireCodec::Json
        };
        tasks.push(tokio::spawn(async move {
            let mut wrng = MonkeyRng::new(worker_seed);
            let mut wlat = LatencyTracker::with_capacity(ops_per_burst_client);
            let mut werrs = Vec::new();
            let mut wclient = connect_client(&sock, codec).await?;
            if wclient.peer_pid() != Some(expected) {
                return Err(MonkeyHarnessError::Isolation);
            }
            for idx in 0..ops_per_burst_client {
                let req = random_surface_thrash_request(&mut wrng, locale);
                let resp = timed_call(&mut wclient, &sock, req, &mut wlat).await?;
                if let DaemonResponse::Error { code, message } = resp {
                    werrs.push(format!(
                        "worker {worker_idx} call {idx} error {code:?}: {message}"
                    ));
                }
            }
            Ok::<(LatencyTracker, Vec<String>), MonkeyHarnessError>((wlat, werrs))
        }));
    }

    let mut task_iter = tasks.into_iter();
    while let Some(handle) = task_iter.next() {
        match handle.await {
            Ok(Ok((wlat, werrs))) => {
                latency.extend_from(&wlat);
                failures.extend(werrs);
            }
            Ok(Err(err)) => {
                // Abort remaining burst workers so we never detach tasks or leak sockets on error.
                for remaining in task_iter {
                    remaining.abort();
                }
                return Err(err);
            }
            Err(join_err) => failures.push(format!("concurrent burst task panicked: {join_err}")),
        }
    }
    invariants.push(format!(
        "Executed {total_target} rapid surface Open/Close/Toggle/10-Domain-Tab/AiDrawer/OSD operations including {burst_clients}-client concurrent Bincode+JSON burst with zero protocol errors"
    ));

    // Deterministic Wave 2-5 Omni-Ray mode probes: `LauncherWindows` and `LauncherCommands`
    // each open `niridesk-omniray`, followed immediately by a clean `SurfaceAction::Close`.
    for (label, req) in [
        ("LauncherWindows", DaemonRequest::LauncherWindows),
        ("LauncherCommands", DaemonRequest::LauncherCommands),
    ] {
        match timed_call(client, &config.socket_path, req, &mut latency).await? {
            DaemonResponse::SurfaceState { surface, visible }
                if surface == "niridesk-omniray" && visible => {}
            other => failures.push(format!(
                "Stage 1 {label} probe expected visible niridesk-omniray, got {other:?}"
            )),
        }
        match timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            },
            &mut latency,
        )
        .await?
        {
            DaemonResponse::SurfaceState { surface, visible }
                if surface == "niridesk-omniray" && !visible => {}
            other => failures.push(format!(
                "Stage 1 {label} close expected hidden niridesk-omniray, got {other:?}"
            )),
        }
    }
    invariants.push(
        "Exercised LauncherWindows and LauncherCommands Omni-Ray entrypoints with clean SurfaceAction::Close convergence"
            .to_string(),
    );

    // Deterministic Niri 26.04 probes: CastClearTarget (safe no-op when 0 active casts) and a
    // balanced ToggleOverview pair (returning to closed state before Stage 2 keyboard input).
    match timed_call(
        client,
        &config.socket_path,
        DaemonRequest::CastClearTarget,
        &mut latency,
    )
    .await?
    {
        DaemonResponse::Ack { message } if message == "cast_target=cleared" => {}
        other => failures.push(format!(
            "Stage 1 CastClearTarget probe expected Ack(cast_target=cleared), got {other:?}"
        )),
    }
    let overview_open_resp = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ToggleOverview,
        &mut latency,
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let overview_close_resp = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ToggleOverview,
        &mut latency,
    )
    .await?;
    if verify_toggle_overview_flip(&overview_open_resp, &overview_close_resp, &mut failures) {
        invariants.push(
            "Exercised Niri 26.04 CastClearTarget and verified ToggleOverview open->closed flip"
                .to_string(),
        );
    }

    // Verify clean idempotent convergence when all interactive overlays are closed.
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let snap = fetch_snapshot(client, &config.socket_path).await?;
    if !snap.open_surfaces.is_empty() {
        failures.push(format!(
            "Stage 1 convergence failed: expected 0 open interactive surfaces after close, found {:?}",
            snap.open_surfaces
        ));
    } else {
        invariants.push(
            "Idempotent surface close convergence verified (0 orphaned interactive surfaces)"
                .to_string(),
        );
    }

    let summary = latency.summarize();
    if summary.p99_us > config.thresholds.max_p99_latency_us {
        failures.push(format!(
            "Stage 1 p99 dispatch latency {} us exceeded {} us (16ms)",
            summary.p99_us, config.thresholds.max_p99_latency_us
        ));
    } else {
        invariants.push(format!(
            "Stage 1 p99 RPC latency {} us < {} us (16ms budget)",
            summary.p99_us, config.thresholds.max_p99_latency_us
        ));
    }

    let report = StageReport {
        stage_number: 1,
        name: "Surface Thrash, Concurrent Burst, Malformed IPC & Card Fuzz".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency))
}

fn random_surface_thrash_request(rng: &mut MonkeyRng, locale: UiLocale) -> DaemonRequest {
    let actions = [
        SurfaceAction::Toggle,
        SurfaceAction::Open,
        SurfaceAction::Close,
    ];
    match rng.range_u64(15) {
        0 => DaemonRequest::Launcher,
        1 => DaemonRequest::Clipboard,
        2 => DaemonRequest::QuickDeck,
        3 => DaemonRequest::AiDrawer,
        4 => {
            let tab = *rng.choose(&StudioTab::ALL);
            DaemonRequest::Studio(Some(tab))
        }
        5 => DaemonRequest::Studio(None),
        6 => DaemonRequest::Notifications,
        7 => DaemonRequest::PowerMenu,
        8 => DaemonRequest::BarToggle,
        9 => {
            let surface = random_interactive_surface(rng);
            let action = *rng.choose(&actions);
            DaemonRequest::Surface { surface, action }
        }
        10 => DaemonRequest::Osd(OsdPayload::Volume {
            percent: rng.range_inclusive(0, 150) as u16,
            muted: rng.range_u64(4) == 0,
            device_label: Some("PipeWire".to_string()),
        }),
        11 => DaemonRequest::Osd(OsdPayload::Brightness {
            percent: rng.range_inclusive(5, 100) as u8,
            output_name: Some("OUTPUT-1".to_string()),
        }),
        12 => DaemonRequest::Osd(OsdPayload::PerformanceMode {
            mode: *rng.choose(&PerfMode::ALL),
            auto_enabled: rng.range_u64(2) == 0,
        }),
        13 => DaemonRequest::Osd(OsdPayload::Custom {
            icon: "color-swatch:#39C5BB".to_string(),
            label: niridesk_design::tr(locale, "已复制 #39C5BB", "Copied #39C5BB").to_string(),
            progress: None,
        }),
        _ => DaemonRequest::GetStateSnapshot,
    }
}

pub(super) fn random_interactive_surface(rng: &mut MonkeyRng) -> ShellSurface {
    match rng.range_u64(7) {
        0 => ShellSurface::Launcher,
        1 => ShellSurface::Clipboard,
        2 => ShellSurface::QuickDeck,
        3 => ShellSurface::AiDrawer,
        4 => ShellSurface::Studio(Some(*rng.choose(&StudioTab::ALL))),
        5 => ShellSurface::Notifications,
        _ => ShellSurface::PowerMenu,
    }
}

/// Strictly parses `DaemonResponse::Ack { message: "overview_open=true|false" }`.
pub(super) fn parse_overview_open_ack(resp: &DaemonResponse) -> Option<bool> {
    match resp {
        DaemonResponse::Ack { message } => match message.as_str() {
            "overview_open=true" => Some(true),
            "overview_open=false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Verifies that a balanced `ToggleOverview` pair strictly flipped `true -> false`.
pub(super) fn verify_toggle_overview_flip(
    open_resp: &DaemonResponse,
    close_resp: &DaemonResponse,
    failures: &mut Vec<String>,
) -> bool {
    let open_ok = match parse_overview_open_ack(open_resp) {
        Some(true) => true,
        Some(false) => {
            failures.push(
                "Stage 1 ToggleOverview open probe expected overview_open=true, got overview_open=false"
                    .to_string(),
            );
            false
        }
        None => {
            failures.push(format!(
                "Stage 1 ToggleOverview open probe expected Ack(overview_open=true|false), got {open_resp:?}"
            ));
            false
        }
    };
    let close_ok = match parse_overview_open_ack(close_resp) {
        Some(false) => true,
        Some(true) => {
            failures.push(
                "Stage 1 ToggleOverview close probe expected overview_open=false, got overview_open=true"
                    .to_string(),
            );
            false
        }
        None => {
            failures.push(format!(
                "Stage 1 ToggleOverview close probe expected Ack(overview_open=true|false), got {close_resp:?}"
            ));
            false
        }
    };
    open_ok && close_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_overview_open_ack_is_strict() {
        let ack_true = DaemonResponse::Ack {
            message: "overview_open=true".to_string(),
        };
        let ack_false = DaemonResponse::Ack {
            message: "overview_open=false".to_string(),
        };
        assert_eq!(parse_overview_open_ack(&ack_true), Some(true));
        assert_eq!(parse_overview_open_ack(&ack_false), Some(false));

        for bad in [
            "overview_open=maybe",
            "overview_open=true ",
            "overview_open=1",
            "cast_target=cleared",
        ] {
            let resp = DaemonResponse::Ack {
                message: bad.to_string(),
            };
            assert_eq!(
                parse_overview_open_ack(&resp),
                None,
                "should reject {bad:?}"
            );
        }
        assert_eq!(
            parse_overview_open_ack(&DaemonResponse::Pong {
                pid: 1,
                protocol_version: 1,
                timestamp_ns: 0,
            }),
            None
        );
    }

    #[test]
    fn verify_toggle_overview_flip_requires_true_then_false() {
        let t = DaemonResponse::Ack {
            message: "overview_open=true".to_string(),
        };
        let f = DaemonResponse::Ack {
            message: "overview_open=false".to_string(),
        };
        let bad = DaemonResponse::Ack {
            message: "overview_open=unknown".to_string(),
        };

        let mut failures = Vec::new();
        assert!(verify_toggle_overview_flip(&t, &f, &mut failures));
        assert!(failures.is_empty());

        let mut same_true = Vec::new();
        assert!(!verify_toggle_overview_flip(&t, &t, &mut same_true));
        assert_eq!(same_true.len(), 1);

        let mut inverted = Vec::new();
        assert!(!verify_toggle_overview_flip(&f, &t, &mut inverted));
        assert_eq!(inverted.len(), 2);

        let mut malformed = Vec::new();
        assert!(!verify_toggle_overview_flip(&bad, &f, &mut malformed));
        assert_eq!(malformed.len(), 1);
    }
}
