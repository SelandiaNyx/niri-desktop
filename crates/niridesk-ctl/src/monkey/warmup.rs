//! Warm up lazy surfaces before measuring the steady-state resource baseline.
//! Report the slowest startup dispatch separately. No sleeps, filtering or latency
//! exemptions are applied to any request in the five measured stages.

use std::time::{Duration, Instant};

use niridesk_ipc::{
    DaemonRequest, IpcClient, MonkeyAction, OsdPayload, ShellSurface, StudioTab, SurfaceAction,
};

use super::helpers::fetch_tree_untimed;
use super::types::{MonkeyConfig, MonkeyHarnessError};

/// A successful IPC response only schedules a map. Closing before the first paint
/// cancels deferred icon work and miscounts the decoder's persistent descriptors
/// as a Stage 2 leak. Allow each family to paint on its first appearance only.
fn first_map_budget(step: u32, settle_ms: u64) -> u64 {
    match step {
        1 => settle_ms.min(600),
        2..=6 => settle_ms.min(180),
        _ => 0,
    }
}

pub(super) async fn prepare(
    client: &mut IpcClient,
    config: &MonkeyConfig,
) -> Result<u128, MonkeyHarnessError> {
    let mut peak_us = 0;
    let ipc_error = |source| MonkeyHarnessError::Ipc {
        socket: config.socket_path.clone(),
        source,
    };
    for step in 0..config.warmup_ops {
        let req = match step % 10 {
            0 => DaemonRequest::Ping,
            1 => DaemonRequest::Launcher,
            2 => DaemonRequest::Clipboard,
            3 => DaemonRequest::QuickDeck,
            4 => DaemonRequest::AiDrawer,
            5 => DaemonRequest::Notifications,
            6 => DaemonRequest::PowerMenu,
            7 => DaemonRequest::Studio(Some(StudioTab::Appearance)),
            8 => DaemonRequest::GetStateSnapshot,
            _ => DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
        };
        let start = Instant::now();
        client.call(req).await.map_err(ipc_error)?;
        peak_us = peak_us.max(start.elapsed().as_micros());

        let budget = first_map_budget(step, config.reclaim_settle_ms);
        if budget > 0 {
            let start = Instant::now();
            fetch_tree_untimed(client, &config.socket_path).await?;
            peak_us = peak_us.max(start.elapsed().as_micros());
            tokio::time::sleep(Duration::from_millis(budget)).await;
        }
    }
    if config.warmup_ops > 0 && config.reclaim_settle_ms > 0 {
        for action in [SurfaceAction::Open, SurfaceAction::Close] {
            let start = Instant::now();
            client
                .call(DaemonRequest::Surface {
                    surface: ShellSurface::Osd(OsdPayload::Volume {
                        percent: 50,
                        muted: false,
                        device_label: None,
                    }),
                    action,
                })
                .await
                .map_err(ipc_error)?;
            peak_us = peak_us.max(start.elapsed().as_micros());
        }
    }
    Ok(peak_us)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grace_is_only_for_first_maps_and_never_extends_mock_runs() {
        for step in 0..50 {
            assert_eq!(first_map_budget(step, 0), 0);
            assert!(first_map_budget(step, 12) <= 12);
            assert_eq!(
                first_map_budget(step, u64::MAX) > 0,
                (1..=6).contains(&step)
            );
        }
        assert_eq!(
            (0..50).map(|i| first_map_budget(i, u64::MAX)).sum::<u64>(),
            1500
        );
    }
}
