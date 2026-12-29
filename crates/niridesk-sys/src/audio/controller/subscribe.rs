//! Zero-polling native `libpulse` subscription task for [`AudioController`].
//!
//! - **What this file owns**:
//!   - [`AudioController::subscribe`]: spawns a dedicated `niridesk-pulse-sub` OS thread running
//!     `pulse_ops::run_pulse_event_loop` with `50 ms` burst coalescing and exponential backoff
//!     (`500 ms` -> `8 s`).
//!   - Epoch-based supersede and receiver-drop teardown helper (`stop_requested`).
//! - **Explicitly does NOT own**: Mixer mutation methods (`mixer.rs`), on-demand clock helpers
//!   (`quantum/`), or the underlying `pa_context_subscribe` loop (`pulse_ops.rs`).
//! - **Safety & teardown invariants**:
//!   - Every new `subscribe()` bumps `next_sub_epoch` with `AcqRel` and broadcasts on
//!     `sub_epoch_tx`, so the previous task exits immediately rather than leaking a second thread.
//!   - On every cancellation branch, `stop_flag` is stored with `Release` and `worker_handle.join()`
//!     runs before returning, guaranteeing zero orphaned `libpulse` threads.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use super::AudioController;
use crate::audio::{AudioSnapshot, pulse_ops};

/// Wait until the snapshot receiver is dropped or a newer subscription epoch supersedes `my_epoch`.
async fn stop_requested(
    tx: &watch::Sender<AudioSnapshot>,
    epoch_rx: &mut watch::Receiver<u64>,
    my_epoch: u64,
) {
    if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
        return;
    }
    let wait_epoch = async {
        while *epoch_rx.borrow() == my_epoch && epoch_rx.changed().await.is_ok() {}
    };
    tokio::select! {
        _ = tx.closed() => {}
        _ = wait_epoch => {}
    }
}

impl AudioController {
    /// Start a zero-polling native `libpulse` `pa_context_subscribe` task with `50 ms` coalescing.
    /// Superseding or dropping the returned receiver stops the worker cleanly with zero orphans.
    pub fn subscribe(&self) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = watch::channel(AudioSnapshot::default());
        let controller = self.clone();
        let my_epoch = self.next_sub_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let mut epoch_rx = self.sub_epoch_tx.subscribe();
        let _ = self.sub_epoch_tx.send(my_epoch);
        let _ = *epoch_rx.borrow_and_update();

        let handle = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => return,
                res = controller.refresh_snapshot() => {
                    if let Ok(initial) = res {
                        let _ = tx.send(initial);
                    }
                }
            }

            let mut backoff = Duration::from_millis(500);
            while !tx.is_closed() && *epoch_rx.borrow() == my_epoch {
                let stop_flag = Arc::new(AtomicBool::new(false));
                let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
                let flag_worker = Arc::clone(&stop_flag);
                let worker = std::thread::Builder::new()
                    .name("niridesk-pulse-sub".into())
                    .spawn(move || pulse_ops::run_pulse_event_loop(flag_worker, ev_tx));

                let Ok(worker_handle) = worker else {
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                    continue;
                };

                loop {
                    let ev = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        item = ev_rx.recv() => item,
                    };
                    if ev.is_none() {
                        break;
                    }
                    backoff = Duration::from_millis(500);
                    // Coalesce burst events over 50ms before querying a fresh snapshot.
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                    while ev_rx.try_recv().is_ok() {}

                    let snap_res = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        res = controller.refresh_snapshot() => res,
                    };
                    if let Ok(snap) = snap_res {
                        let _ = tx.send(snap);
                    }
                }

                stop_flag.store(true, Ordering::Release);
                let _ = worker_handle.join();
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
        let wait_task =
            tokio::spawn(async move { stop_requested(&tx2, &mut epoch_rx2, 1).await });
        tokio::task::yield_now().await;
        let _ = epoch_tx.send(2);
        let res = tokio::time::timeout(Duration::from_millis(200), wait_task).await;
        assert!(matches!(res, Ok(Ok(()))), "stop_requested did not wake on epoch bump: {res:?}");
    }
}
