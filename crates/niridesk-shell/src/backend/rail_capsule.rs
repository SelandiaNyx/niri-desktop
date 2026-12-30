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

use crate::state::UiEvent;
use niridesk_sys::{DeclarativeStatusCapsule, EvaluatedRailCapsule, RailLayoutConfig};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

// Each deadline belongs to exactly one sanitized, enabled capsule. At most
// four entries share one sleeper. A five-second temperature probe must not
// make a five-minute service probe contact systemd at the same frequency.
struct Watch {
    capsule: DeclarativeStatusCapsule,
    due: Instant,
    last: Option<EvaluatedRailCapsule>,
}

struct Schedule(Vec<Watch>);

impl Schedule {
    fn new(config: &RailLayoutConfig, now: Instant) -> Self {
        Self(
            config
                .sanitized()
                .capsules
                .into_iter()
                .filter(|item| item.enabled)
                .map(|capsule| Watch {
                    capsule,
                    due: now,
                    last: None,
                })
                .collect(),
        )
    }

    fn deadline(&self) -> Option<Instant> {
        self.0.iter().map(|item| item.due).min()
    }

    fn batch(&self, started: Instant) -> RailLayoutConfig {
        RailLayoutConfig {
            capsules: self
                .0
                .iter()
                .filter(|w| w.due <= started)
                .map(|w| w.capsule.clone())
                .collect(),
            ..Default::default()
        }
    }

    fn complete(
        &mut self,
        started: Instant,
        finished: Instant,
        readings: &[EvaluatedRailCapsule],
    ) -> Vec<EvaluatedRailCapsule> {
        for item in &mut self.0 {
            if item.due <= started {
                // A hidden inactive entry is intentionally absent. Forget
                // the old result, while preserving all unpolled entries.
                item.last = readings.iter().find(|v| v.id == item.capsule.id).cloned();
                item.due = finished + Duration::from_secs(u64::from(item.capsule.interval_secs));
            }
        }
        self.0.iter().filter_map(|item| item.last.clone()).collect()
    }
}

/// Start, restart, or stop the declarative Spatial Rail status capsule worker.
///
/// Strictly spawns ZERO background tasks/timers when `ephemeral` or no capsule is enabled.
pub(super) fn spawn_or_stop_rail_capsule_worker(
    generation: u64,
    cfg: &niridesk_sys::RailLayoutConfig,
    ephemeral: bool,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    slot: &mut Option<JoinHandle<()>>,
) {
    if let Some(prev) = slot.take() {
        prev.abort();
    }
    let mut schedule = Schedule::new(cfg, Instant::now());
    if ephemeral || schedule.deadline().is_none() {
        let _ = ui_tx.send(UiEvent::RailCapsulesEvaluated(generation, Vec::new()));
        return;
    }
    let tx = ui_tx.clone();
    *slot = Some(tokio::spawn(async move {
        let mut prev: Vec<niridesk_sys::EvaluatedRailCapsule> = Vec::new();
        while let Some(deadline) = schedule.deadline() {
            tokio::time::sleep_until(deadline).await;
            let started = Instant::now();
            let cfg_iter = schedule.batch(started);
            let readings = tokio::task::spawn_blocking(move || {
                niridesk_sys::evaluate_enabled_capsules(&cfg_iter)
            })
            .await
            .unwrap_or_default();
            let evaluated = schedule.complete(started, Instant::now(), &readings);
            if evaluated != prev {
                prev = evaluated.clone();
                if tx
                    .send(UiEvent::RailCapsulesEvaluated(generation, evaluated))
                    .is_err()
                {
                    break;
                }
            }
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

    use super::{Duration, Instant, Schedule, spawn_or_stop_rail_capsule_worker};

    fn effective_capsule_interval_secs(cfg: &RailLayoutConfig) -> Option<u64> {
        let now = Instant::now();
        let mut schedule = Schedule::new(cfg, now);
        schedule.complete(now, now, &[]);
        schedule.deadline().map(|d| (d - now).as_secs())
    }

    #[test]
    fn independent_deadlines_preserve_order_and_skip_missed_ticks() {
        let clock = Instant::now();
        let cfg = RailLayoutConfig {
            capsules: vec![
                sample_capsule("slow", true, 300),
                sample_capsule("fast", true, 5),
                sample_capsule("off", false, 30),
            ],
            ..Default::default()
        };
        let mut plan = Schedule::new(&cfg, clock);
        let reading = |id: &str| niridesk_sys::EvaluatedRailCapsule {
            id: id.into(),
            label: id.into(),
            text: "ok".into(),
            active: true,
            warn: false,
            detail: niridesk_sys::RailProbeDetail::File(None),
        };
        assert_eq!(plan.batch(clock).capsules.len(), 2);
        let slow = reading("slow");
        let fast = reading("fast");
        assert_eq!(
            plan.complete(clock, clock, &[fast.clone(), slow.clone()]),
            [slow.clone(), fast]
        );
        let next = clock + Duration::from_secs(5);
        assert_eq!(plan.deadline(), Some(next));
        let due = plan.batch(next);
        assert_eq!(due.capsules.len(), 1);
        assert_eq!(due.capsules[0].id, "fast");
        let late = clock + Duration::from_secs(25);
        assert_eq!(plan.complete(next, late, &[]), [slow]);
        assert_eq!(plan.deadline(), Some(late + Duration::from_secs(5)));
        assert_eq!(
            plan.batch(clock + Duration::from_secs(300)).capsules.len(),
            2
        );
    }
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
            spawn_or_stop_rail_capsule_worker(7, &cfg, true, &ui_tx, &mut slot);
            assert!(slot.is_none());
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::RailCapsulesEvaluated(7,v)) if v.is_empty()
            ));

            cfg.capsules.clear();
            spawn_or_stop_rail_capsule_worker(7, &cfg, false, &ui_tx, &mut slot);
            assert!(slot.is_none());
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::RailCapsulesEvaluated(7,v)) if v.is_empty()
            ));
        });
    }
}
