//! Declarative Spatial Rail status capsule polling worker.
//!
//! Manages the lifecycle of the optional background task that evaluates enabled
//! `niridesk_sys::DeclarativeStatusCapsule` probes and pushes deltas to the GTK4 UI via
//! [`UiEvent::RailCapsulesEvaluated`].
//!
//! ## Boundaries & Invariants
//! - Strictly spawns ZERO background tasks or timers when `ephemeral` is `true` or when no
//!   capsule is enabled.
//! - Always aborts any previous worker handle before starting a replacement or clearing state.
//! - Evaluates probes on `tokio::task::spawn_blocking` so filesystem/systemd I/O never stalls
//!   Tokio worker threads.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::state::UiEvent;

/// Compute the clamped polling interval (in seconds) across all enabled capsules,
/// returning `None` when no capsule is enabled.
pub(super) fn effective_capsule_interval_secs(cfg: &niridesk_sys::RailLayoutConfig) -> Option<u64> {
    cfg.capsules
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.interval_secs)
        .min()
        .map(|min_interval| {
            u64::from(min_interval.clamp(
                niridesk_sys::MIN_CAPSULE_INTERVAL_SECS,
                niridesk_sys::MAX_CAPSULE_INTERVAL_SECS,
            ))
        })
}

/// Start, restart, or stop the declarative Spatial Rail status capsule worker.
///
/// Strictly spawns ZERO background tasks/timers when `ephemeral` or no capsule is enabled.
pub(super) fn spawn_or_stop_rail_capsule_worker(
    cfg: &niridesk_sys::RailLayoutConfig,
    ephemeral: bool,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    slot: &mut Option<JoinHandle<()>>,
) {
    if let Some(prev) = slot.take() {
        prev.abort();
    }
    let clean = cfg.sanitized();
    let Some(interval_secs) = (!ephemeral)
        .then(|| effective_capsule_interval_secs(&clean))
        .flatten()
    else {
        let _ = ui_tx.send(UiEvent::RailCapsulesEvaluated(Vec::new()));
        return;
    };
    let tx = ui_tx.clone();
    *slot = Some(tokio::spawn(async move {
        let mut prev: Vec<niridesk_sys::EvaluatedRailCapsule> = Vec::new();
        loop {
            let cfg_iter = clean.clone();
            let evaluated = tokio::task::spawn_blocking(move || {
                niridesk_sys::evaluate_enabled_capsules(&cfg_iter)
            })
            .await
            .unwrap_or_default();
            if evaluated != prev {
                prev = evaluated.clone();
                if tx.send(UiEvent::RailCapsulesEvaluated(evaluated)).is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(interval_secs)).await;
        }
    }));
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{
        DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_INTERVAL_SECS,
        MIN_CAPSULE_INTERVAL_SECS, RailLayoutConfig,
    };
    use tokio::sync::mpsc;

    use super::{effective_capsule_interval_secs, spawn_or_stop_rail_capsule_worker};
    use crate::state::UiEvent;

    fn sample_capsule(id: &str, enabled: bool, interval_secs: u16) -> DeclarativeStatusCapsule {
        DeclarativeStatusCapsule {
            id: id.to_string(),
            label: id.to_string(),
            enabled,
            interval_secs,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 },
        }
    }

    #[test]
    fn effective_capsule_interval_clamps_enabled_and_ignores_disabled() {
        let mut cfg = RailLayoutConfig::default();
        cfg.capsules.clear();
        assert_eq!(effective_capsule_interval_secs(&cfg), None);

        cfg.capsules.push(sample_capsule("off", false, 5));
        assert_eq!(effective_capsule_interval_secs(&cfg), None);

        cfg.capsules.push(sample_capsule("fast", true, 1));
        assert_eq!(
            effective_capsule_interval_secs(&cfg),
            Some(u64::from(MIN_CAPSULE_INTERVAL_SECS))
        );

        cfg.capsules.clear();
        cfg.capsules.push(sample_capsule("slow", true, 9999));
        assert_eq!(
            effective_capsule_interval_secs(&cfg),
            Some(u64::from(MAX_CAPSULE_INTERVAL_SECS))
        );
    }

    #[test]
    fn spawn_or_stop_suppresses_ephemeral_and_empty_configs_and_clears_slot() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio runtime");
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut cfg = RailLayoutConfig::default();
        cfg.capsules.push(sample_capsule("svc", true, 30));

        rt.block_on(async {
            let mut slot = Some(tokio::spawn(std::future::pending::<()>()));
            spawn_or_stop_rail_capsule_worker(&cfg, true, &ui_tx, &mut slot);
            assert!(slot.is_none());
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::RailCapsulesEvaluated(v)) if v.is_empty()
            ));

            cfg.capsules.clear();
            spawn_or_stop_rail_capsule_worker(&cfg, false, &ui_tx, &mut slot);
            assert!(slot.is_none());
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::RailCapsulesEvaluated(v)) if v.is_empty()
            ));
        });
    }
}
