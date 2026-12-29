//! One independent event-driven worker owns power policy, service calls
//! and the current temporary hold. Focus and disk notices coalesce.
//! A queued IPC call can expire before starting. Once a write starts the
//! worker completes readback and compensation even if the client leaves.

use crate::state::{PerformanceOp, PerformanceRequest, UiEvent};
use niridesk_ipc::{DaemonResponse, PerformanceAction};
use niridesk_sys::{NiriWindow, PerfOrchestrator, PerfTransitionOutcome, PowerProfilesClient};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, mpsc, watch},
    task::JoinHandle,
};

pub(super) struct Port {
    tx: mpsc::Sender<PerformanceRequest>,
    focus: watch::Sender<Option<NiriWindow>>,
    reload: watch::Sender<()>,
}

struct Worker {
    policy: PerfOrchestrator,
    rx: mpsc::Receiver<PerformanceRequest>,
    focus: watch::Receiver<Option<NiriWindow>>,
    reload: watch::Receiver<()>,
    ui: mpsc::UnboundedSender<UiEvent>,
    wallpaper: watch::Sender<Option<PerfTransitionOutcome>>,
    last: Option<PerfTransitionOutcome>,
}

impl Port {
    pub(super) fn start(
        ephemeral: bool,
        ppd: Option<PowerProfilesClient>,
        ui: &mpsc::UnboundedSender<UiEvent>,
        tasks: &mut Vec<JoinHandle<()>>,
    ) -> (Self, watch::Receiver<Option<PerfTransitionOutcome>>) {
        let (tx, rx) = mpsc::channel(4);
        let (focus, focus_rx) = watch::channel(None);
        let (reload, reload_rx) = watch::channel(());
        let (wallpaper, results) = watch::channel(None);
        if !ephemeral {
            let worker = Worker {
                policy: PerfOrchestrator::new(ppd),
                rx,
                focus: focus_rx,
                reload: reload_rx,
                ui: ui.clone(),
                wallpaper,
                last: None,
            };
            tasks.push(tokio::spawn(worker.run()));
        }
        (Self { tx, focus, reload }, results)
    }

    pub(super) fn submit(&self, request: PerformanceRequest, ui: &mpsc::UnboundedSender<UiEvent>) {
        if let Err(error) = self.tx.try_send(request) {
            let request = error.into_inner();
            if request.reply.is_none() && request.announce {
                let _ = ui.send(UiEvent::PerfUnavailable);
            }
            request.reject();
        }
    }

    pub(super) fn focus(&self, window: Option<&NiriWindow>) {
        // Never forward window titles. The hint authorizes no process
        // operation. The controller only matches focused exact app IDs.
        let limited =
            window.filter(|w| w.is_focused && w.app_id.as_ref().is_some_and(|id| id.len() <= 256));
        self.focus.send_replace(limited.map(|w| NiriWindow {
            id: w.id,
            app_id: w.app_id.clone(),
            title: None,
            pid: None,
            workspace_id: None,
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: Default::default(),
            focus_timestamp: None,
        }));
    }

    pub(super) fn reload(&self) {
        let _ = self.reload.send(());
    }
}

impl Worker {
    async fn run(mut self) {
        if self.policy.reload().await.is_ok() {
            self.publish(false, false, false).await;
        }
        loop {
            tokio::select! {
                lost = self.policy.notice() => self.policy.service_changed(lost).await,
                result = self.focus.changed() => {
                    if result.is_err() { return; }
                    let latest = self.focus.borrow_and_update().clone();
                    self.policy.focus(latest.as_ref()).await;
                    // A pending change supersedes an incomplete focus
                    // transition. Never present a stale game on the rail.
                    if self.focus.has_changed().unwrap_or(false) { continue; }
                }
                result = self.reload.changed() => {
                    if result.is_err() { return; }
                    let _ = self.policy.reload().await;
                }
                request = self.rx.recv() => {
                    let Some(request) = request else { return; };
                    self.request(request).await;
                    continue;
                }
            }
            self.publish(false, false, false).await;
        }
    }

    async fn publish(&mut self, announce: bool, confirm: bool, preserve_quiet: bool) -> bool {
        let outcome = self.policy.outcome();
        if !announce && !confirm && self.last == Some(outcome) {
            return true;
        }
        if self.last != Some(outcome) {
            self.wallpaper.send_replace(Some(outcome));
        }
        // The main actor must see the new snapshot before a correlated
        // client can request a dependent snapshot. Never block GTK or
        // the common backend loop waiting on power-profile operations.
        let applied = confirm.then(|| Arc::new(Notify::new()));
        if self
            .ui
            .send(UiEvent::PerfOutcomeApplied {
                outcome,
                announce,
                preserve_quiet,
                applied: applied.clone(),
            })
            .is_err()
        {
            return false;
        }
        if let Some(done) = applied
            && tokio::time::timeout(Duration::from_millis(650), done.notified())
                .await
                .is_err()
        {
            self.last = None;
            return false;
        }
        self.last = Some(outcome);
        true
    }

    async fn request(&mut self, request: PerformanceRequest) {
        if request.expired() {
            if request.reply.is_none() && request.announce {
                let _ = self.ui.send(UiEvent::PerfUnavailable);
            }
            request.reject();
            return;
        }
        let result = execute(&mut self.policy, &request).await;
        // Inspection never publishes wallpaper or DND changes. A
        // confirmed scene handles its own DND transition independently.
        let scene = matches!(
            request.operation,
            PerformanceOp::Scene { .. } | PerformanceOp::SceneUndo { .. }
        );
        let confirmed = request.operation == PerformanceOp::SceneInspect
            || scene && result.is_err()
            || self
                .publish(
                    request.announce && result.is_ok(),
                    request.reply.is_some(),
                    scene,
                )
                .await;
        if let Some(tx) = request.reply {
            let response = if confirmed {
                result.unwrap_or_else(PerformanceRequest::error)
            } else {
                PerformanceRequest::error("performance_unconfirmed")
            };
            let _ = tx.send(response);
        } else if !confirmed || (result.is_err() && request.announce) {
            let _ = self.ui.send(UiEvent::PerfUnavailable);
        }
    }
}

async fn execute(
    policy: &mut PerfOrchestrator,
    request: &PerformanceRequest,
) -> Result<DaemonResponse, &'static str> {
    use PerformanceOp::*;
    // Do not run reload or manual profile requests over a temporary game
    // hold. An explicit scene is limited to the saved stable profile.
    if matches!(
        request.operation,
        SceneInspect | Scene { .. } | SceneUndo { .. }
    ) && policy.outcome().temporary_game
    {
        return Err("performance_held");
    }
    match request.operation {
        SceneInspect => policy
            .inspect()
            .await
            .map(DaemonResponse::PerformanceReview),
        SceneUndo { revision } => policy
            .request(PerformanceAction::Undo { revision }, None)
            .await
            .map(DaemonResponse::PerformanceReview),
        Reload => {
            policy.reload().await?;
            Ok(DaemonResponse::Ack {
                message: "performance_reloaded".into(),
            })
        }
        Scene {
            revision,
            mode,
            auto_enabled,
        } => {
            // Reuse the exact review nonce, never re-snapshot and rebase
            // to an unreviewed profile after the confirmation dialog.
            let view = policy
                .request(
                    PerformanceAction::SetMode { revision, mode },
                    Some(auto_enabled),
                )
                .await?;
            Ok(DaemonResponse::PerformanceReview(view))
        }
        Review(action) => {
            let view = policy.request(action, None).await?;
            Ok(DaemonResponse::PerformanceReview(view))
        }
        legacy => {
            let view = policy.inspect().await?;
            if request.expired() {
                return Err("performance_busy");
            }
            let revision = view.revision;
            let (action, auto) = match legacy {
                Set(mode, auto) => (PerformanceAction::SetMode { revision, mode }, auto),
                Cycle => (
                    PerformanceAction::SetMode {
                        revision,
                        mode: view.saved.mode.next(),
                    },
                    None,
                ),
                Auto(enabled) => (
                    PerformanceAction::SetAuto {
                        revision,
                        enabled: enabled.unwrap_or(!view.saved.auto_enabled),
                    },
                    None,
                ),
                _ => return Err("performance_unavailable"),
            };
            let after = policy.request(action, auto).await?;
            Ok(DaemonResponse::PerfState {
                mode: after.effective_mode(),
                auto_enabled: after.saved.auto_enabled,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn ephemeral_worker_has_no_guarded_io_and_refuses_real_receipts() {
        let (ui, mut rx) = mpsc::unbounded_channel();
        let mut tasks = Vec::new();
        let (port, _) = Port::start(true, None, &ui, &mut tasks);
        assert!(tasks.is_empty());
        let (tx, reply) = oneshot::channel();
        port.submit(
            PerformanceRequest::new(PerformanceOp::Cycle, Some(tx), true),
            &ui,
        );
        assert!(matches!(reply.await.unwrap(), DaemonResponse::Error { .. }));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn busy_queue_and_abandoned_caller_cannot_apply_late() {
        let (ui, mut rx) = mpsc::unbounded_channel();
        let (tx, _queue) = mpsc::channel(1);
        let port = Port {
            tx,
            focus: watch::channel(None).0,
            reload: watch::channel(()).0,
        };
        let (tx, reply) = oneshot::channel();
        drop(reply);
        let abandoned = PerformanceRequest::new(PerformanceOp::Cycle, Some(tx), true);
        assert!(abandoned.expired());
        port.submit(abandoned, &ui);
        port.submit(
            PerformanceRequest::new(PerformanceOp::Cycle, None, true),
            &ui,
        );
        assert!(matches!(rx.try_recv(), Ok(UiEvent::PerfUnavailable)));
    }

    #[tokio::test]
    async fn correlated_results_wait_for_the_matching_projection_even_after_a_reload() {
        let (ui, mut events) = mpsc::unbounded_channel();
        let (wallpaper, _) = watch::channel(None);
        let mut worker = Worker {
            policy: PerfOrchestrator::new(None),
            rx: mpsc::channel(1).1,
            focus: watch::channel(None).1,
            reload: watch::channel(()).1,
            ui,
            wallpaper,
            last: None,
        };
        // Publish only. The synthetic state has no service and this
        // test never calls reload(), inspect() or a filesystem method.
        assert!(worker.publish(false, false, false).await);
        assert!(matches!(
            events.try_recv(),
            Ok(UiEvent::PerfOutcomeApplied { applied: None, .. })
        ));
        let publish = worker.publish(false, true, false);
        tokio::pin!(publish);
        let event = tokio::select! {
            _=&mut publish=>panic!("premature confirmation"),
            event=events.recv()=>event,
        };
        let Some(UiEvent::PerfOutcomeApplied {
            applied: Some(applied),
            ..
        }) = event
        else {
            panic!("no result")
        };
        tokio::select! {
            _=&mut publish=>panic!("unrelated work must not confirm a pending projection"),
            _=tokio::task::yield_now()=>{}
        };
        applied.notify_one();
        assert!(publish.await);
    }

    #[test]
    fn only_performance_operations_use_this_queue() {
        use niridesk_ipc::{DaemonRequest, PerfMode};
        for (input, expected) in [
            (
                DaemonRequest::PerfSet {
                    mode: PerfMode::Eco,
                    auto_enabled: Some(false),
                },
                PerformanceOp::Set(PerfMode::Eco, Some(false)),
            ),
            (
                DaemonRequest::PerfSetAuto { enabled: true },
                PerformanceOp::Auto(Some(true)),
            ),
            (DaemonRequest::PerfToggleAuto, PerformanceOp::Auto(None)),
            (DaemonRequest::PerfCycle, PerformanceOp::Cycle),
            (
                DaemonRequest::ReloadPerformancePolicy,
                PerformanceOp::Reload,
            ),
            (
                DaemonRequest::Performance(PerformanceAction::Inspect),
                PerformanceOp::Review(PerformanceAction::Inspect),
            ),
        ] {
            assert_eq!(PerformanceOp::from_ipc(&input), Some(expected));
        }
        for input in [
            DaemonRequest::Ping,
            DaemonRequest::ReloadLanguage,
            DaemonRequest::ReloadNightLight,
            DaemonRequest::VolumeMuteToggle,
        ] {
            assert!(PerformanceOp::from_ipc(&input).is_none());
        }
    }
}
