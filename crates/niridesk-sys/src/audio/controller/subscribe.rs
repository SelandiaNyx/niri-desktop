//! Native Pulse subscriptions without a timer while connected. Coalesce
//! topology bursts and back off on failure. A new subscriber supersedes
//! the previous one. Receiver drop and task cancellation both wake the
//! blocking worker without ever joining a native thread on the executor.

use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

use super::AudioController;
use crate::audio::{AudioError, AudioSnapshot, pulse_ops};

struct StopOnDrop(SyncSender<()>);
type Worker = fn(
    SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
    mpsc::Sender<()>,
    std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> Result<(), AudioError>;
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        // The worker is either waiting, handling a disconnect or finishing
        // a bounded connect/subscribe. A queued stop covers all three cases.
        let _ = self.0.try_send(());
    }
}
/// Wait until the snapshot receiver is dropped or a newer subscription epoch supersedes `my_epoch`.
async fn stop_requested(
    tx: &watch::Sender<AudioSnapshot>,
    epoch_rx: &mut watch::Receiver<u64>,
    my_epoch: u64,
) {
    if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
        return;
    }
    let wait_epoch =
        async { while *epoch_rx.borrow() == my_epoch && epoch_rx.changed().await.is_ok() {} };
    tokio::select! {
        _ = tx.closed() => {}
        _ = wait_epoch => {}
    }
}

impl AudioController {
    /// Keep at most one active subscription per controller. Epoch allocation
    /// and publication happen in one watch write to prevent a slow older
    /// caller from overwriting a newer registration.
    pub fn subscribe(&self) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        self.subscribe_with(pulse_ops::run_pulse_event_loop)
    }

    pub(in crate::audio) fn subscribe_with(
        &self,
        run: Worker,
    ) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = watch::channel(AudioSnapshot::default());
        let controller = self.clone();
        let mut epoch_rx = self.sub_epoch_tx.subscribe();
        let mut my_epoch = 0;
        self.sub_epoch_tx.send_modify(|epoch| {
            *epoch = epoch.wrapping_add(1);
            my_epoch = *epoch;
        });

        let handle = tokio::spawn(async move {
            let minimum = Duration::from_millis(500);
            let mut backoff = minimum;
            while !tx.is_closed() && *epoch_rx.borrow() == my_epoch {
                let (wake, stopped) = sync_channel(1);
                let stop = StopOnDrop(wake.clone());
                let (ev_tx, mut ev_rx) = mpsc::channel(1);
                let cards = controller.profiles.revision.clone();
                // Dropping the handle detaches the thread. StopOnDrop remains
                // owned by this task even across cancellation at any await.
                let _worker = std::thread::Builder::new()
                    .name("niridesk-pulse-sub".into())
                    .spawn(move || run(wake, stopped, ev_tx, cards));
                // On spawn failure ev_tx is dropped too, taking the same path
                // as a disconnected server (including bounded reconnect).
                let mut first = true;
                loop {
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => return,
                        item = ev_rx.recv() => if item.is_none() { break; },
                    };
                    if !first {
                        tokio::select! {
                            biased;
                            _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => return,
                            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                    first = false;
                    // Capacity is exactly one. Never spin draining a producer.
                    let _ = ev_rx.try_recv();
                    let snapshot = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => return,
                        res = controller.refresh_snapshot() => res,
                    };
                    let Ok(snapshot) = snapshot else {
                        break;
                    };
                    backoff = minimum;
                    if tx.send(snapshot).is_err() {
                        return;
                    }
                }
                drop(stop);
                if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
                    return;
                }
                // Do not leave the last device's controls active while the
                // native subscription is disconnected.
                let _ = controller
                    .publish(
                        controller.next_revision(),
                        Err(AudioError::CommandFailed("audio disconnected".into())),
                    )
                    .await;
                let _ = tx.send(controller.cached_snapshot().await);
                tokio::select! {
                    biased;
                    _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(8));
            }
        });

        (rx, handle)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_wakes_a_parked_worker() {
        let (wake, stopped) = sync_channel(1);
        let guard = StopOnDrop(wake);
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        task.abort();
        assert!(task.await.is_err());
        assert_eq!(stopped.try_recv(), Ok(()));
    }

    #[tokio::test]
    async fn stop_requested_unblocks_on_receiver_drop_and_epoch_advance() {
        // Case 1: receiver dropped while epoch is unchanged.
        let (tx, rx) = watch::channel(AudioSnapshot::default());
        let (epoch_tx, mut epoch_rx) = watch::channel(1_u64);
        drop(rx);
        let dropped_res = tokio::time::timeout(
            Duration::from_millis(200),
            stop_requested(&tx, &mut epoch_rx, 1),
        )
        .await;
        assert!(
            dropped_res.is_ok(),
            "stop_requested did not return when receiver was dropped"
        );

        // Case 2: epoch advances while receiver is still alive.
        let (tx2, _rx2) = watch::channel(AudioSnapshot::default());
        let mut epoch_rx2 = epoch_tx.subscribe();
        let wait_task = tokio::spawn(async move { stop_requested(&tx2, &mut epoch_rx2, 1).await });
        tokio::task::yield_now().await;
        let _ = epoch_tx.send(2);
        let res = tokio::time::timeout(Duration::from_millis(200), wait_task).await;
        assert!(
            matches!(res, Ok(Ok(()))),
            "stop_requested did not wake on epoch bump: {res:?}"
        );
    }
}
