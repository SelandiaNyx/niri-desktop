//! Serialize rail intent with the wallpaper controller that owns the Full
//! Stage connection. Only startup and explicit reviews read the dedicated
//! preference. Ordinary focus changes use memory and never query the disk.
//! A superseded readback cannot acknowledge a later policy or process.

use niridesk_ipc::{DaemonResponse, protocol::RailPlacementStatus as Status};
use niridesk_sys::{RailPlacement as Choice, RailPlacementDocument as Document};
use tokio::{sync::oneshot, task::JoinHandle};

use super::wallpaper::WallpaperWorker;

struct Receipt(Option<oneshot::Sender<DaemonResponse>>);

impl Receipt {
    fn closed(&self) -> bool {
        self.0.as_ref().is_none_or(oneshot::Sender::is_closed)
    }

    fn finish(&mut self, state: Status) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(DaemonResponse::RailPlacement(state));
        }
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        self.finish(Status::Unconfirmed);
    }
}

async fn read() -> Option<Document> {
    tokio::task::spawn_blocking(|| Document::open_in(&niridesk_sys::state_root_dir()).ok())
        .await
        .ok()
        .flatten()
}

pub(super) struct Placement {
    active: Option<Choice>,
    focus: Option<String>,
    check: Option<JoinHandle<()>>,
}

impl Placement {
    pub(super) async fn load(ephemeral: bool) -> Self {
        // On damaged settings keep a usable default. Only the file owner
        // can repair the preference. Never replace it as a startup side effect.
        let active = if ephemeral {
            None
        } else {
            Some(
                read()
                    .await
                    .map(|doc| doc.value().clone())
                    .unwrap_or_default(),
            )
        };
        Self {
            active,
            focus: None,
            check: None,
        }
    }

    fn supersede(&mut self) {
        if let Some(task) = self.check.take() {
            task.abort();
        }
    }

    pub(super) async fn follow(
        &mut self,
        worker: &WallpaperWorker,
        focus: Option<String>,
        activated: bool,
    ) {
        let changed = self.focus != focus;
        self.focus = focus;
        if !activated && (!changed || self.active != Some(Choice::Focused)) {
            return;
        }
        self.supersede();
        if let Some(choice) = &self.active
            && let Some(probe) = worker.rail_placement_probe(choice, self.focus.as_deref())
        {
            let _ = probe.submit().await;
        }
    }

    pub(super) async fn review(
        &mut self,
        worker: &WallpaperWorker,
        revision: [u8; 32],
        apply: bool,
        reply: oneshot::Sender<DaemonResponse>,
    ) {
        let mut reply = Receipt(Some(reply));
        if reply.closed() {
            return;
        }
        if self.active.is_none() {
            reply.finish(Status::Inactive);
            return;
        }
        let Some(doc) = read().await else { return };
        if doc.revision() != revision {
            reply.finish(Status::Changed);
            return;
        }
        if reply.closed() {
            return;
        }
        if !apply && self.active.as_ref() != Some(doc.value()) {
            reply.finish(Status::NotLoaded);
            return;
        }
        self.supersede();
        if apply {
            // Cache even with the renderer offline. Reattachment must use
            // the saved choice, including an intentionally absent connector.
            self.active = Some(doc.value().clone());
        }
        let Some(probe) = worker.rail_placement_probe(doc.value(), self.focus.as_deref()) else {
            reply.finish(Status::Inactive);
            return;
        };
        // Order all mutations in the command loop. A rejected or uncertain
        // write is never retried behind the user's back.
        if apply && !probe.submit().await {
            return;
        }
        self.check = Some(tokio::spawn(async move {
            if reply.closed() {
                return;
            }
            let result = probe.inspect(apply).await;
            // A slow configure can overlap manual changes to the JSON file.
            // Only acknowledge the exact revision which is still on disk.
            let current = tokio::task::spawn_blocking(move || doc.check_current()).await;
            reply.finish(match current {
                Ok(Ok(())) => result,
                Ok(Err(_)) => Status::Changed,
                Err(_) => Status::Unconfirmed,
            });
        }));
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        self.supersede();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_has_no_persisted_placement_and_a_cancelled_review_never_succeeds() {
        let mut placement = Placement::load(true).await;
        assert!(placement.active.is_none());
        let (tx, rx) = oneshot::channel();
        let mut pending = Receipt(Some(tx));
        placement.check = Some(tokio::spawn(async move {
            std::future::pending::<()>().await;
            pending.finish(Status::Applied);
        }));
        placement.supersede();
        assert_eq!(
            rx.await.unwrap(),
            DaemonResponse::RailPlacement(Status::Unconfirmed)
        );
    }
}
