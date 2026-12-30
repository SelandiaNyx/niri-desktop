//! Event-driven recovery for managed mirrors and per-display layouts.
//! A burst of connector notifications is coalesced by the telemetry worker.
//! The player's physical identifiers, not Niri names alone, bind a retry.
//! Never advance a playlist, rewrite preferences or acquire another player.

use super::{WallpaperEnv, WallpaperWorker};
use crate::state::UiEvent;
use niridesk_sys::wallpaper_engine::{OutputChange, OutputRefresh, RuntimeLayout};

#[derive(Default)]
pub(super) struct Recovery {
    // Use the existing 1 Hz health clock only for transient disagreement.
    // A permanent failure waits for an explicit retry or a different layout.
    remaining: u8,
    attempted: Option<OutputChange>,
    pub(super) pending_boot: bool,
}

impl Recovery {
    fn arm(&mut self) {
        self.remaining = 3;
    }

    fn wait(&mut self) -> bool {
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }

    /// Invalid or unavailable names consume no playback permission. Do
    /// not rearm on each tick. A real output event grants another bounded
    /// round even if the compositor was empty for the entire first round.
    pub(super) fn ready_for_boot(&mut self, connected: &[String]) -> bool {
        let mut sorted = connected.to_vec();
        sorted.sort_unstable();
        if super::review::matches_outputs(&sorted, connected) {
            return true;
        }
        self.defer_boot();
        false
    }

    pub(super) fn defer_boot(&mut self) {
        if !self.pending_boot {
            self.pending_boot = true;
            self.arm();
        }
    }

    pub(super) fn installed(&mut self) {
        self.remaining = 0;
        self.attempted = None;
        self.pending_boot = false;
    }
}

impl WallpaperWorker {
    pub(in crate::backend) fn awaiting_topology(&self) -> bool {
        self.topology.remaining > 0
    }

    pub(in crate::backend) fn topology_changed(&mut self) {
        if self.controller.is_using_wallpaperd() || self.topology.pending_boot {
            self.topology.arm();
        }
    }

    /// Losing all screens is valid. Never use a primary-output fallback or
    /// silently broadcast on invalid, unnamed or duplicated connectors.
    pub(super) async fn recover_outputs(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral || !self.topology.wait() {
            return;
        }
        if self.topology.pending_boot {
            if self.topology.ready_for_boot(&env.connected) {
                self.boot_saved(env).await;
            }
            return;
        }
        let change = match self.controller.output_refresh(&env.connected).await {
            Ok(OutputRefresh::Inactive) => {
                self.topology.installed();
                return;
            }
            Ok(OutputRefresh::Current) => {
                // A compositor can publish an updated connector list just
                // before wl_registry reports a same-name replacement. Keep
                // the other bounded checks, without issuing a second load.
                return;
            }
            Ok(OutputRefresh::Waiting) | Err(_) => return,
            Ok(OutputRefresh::Reapply(change)) => change,
        };
        if self.topology.attempted.as_ref() == Some(&change) {
            self.topology.remaining = 0;
            return;
        }
        // A temporarily unavailable document did not submit any work.
        // Leave the bounded probe armed until a coherent read succeeds.
        let Ok(document) = self.controller.read_preferences().await else {
            return;
        };
        self.topology.remaining = 0;
        self.topology.attempted = Some(change.clone());
        let items = self.library.read().await.items.clone();
        match self
            .controller
            .reapply_outputs(&change, &document, &items)
            .await
        {
            Ok(_) => self.topology.installed(),
            Err(_) => tracing::warn!("wallpaper output recovery not confirmed"),
        }
    }

    /// A batch owns all physical backgrounds once it has presented. Retire
    /// GTK only then. No single path can represent independent wallpapers.
    pub(super) fn publish_layout(&mut self, layout: &RuntimeLayout) {
        self.topology.installed();
        self.boot_retry_left = 0;
        self.boot_done = true;
        let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
            image_path: None,
            external_active: true,
            fallback_notice: None,
        });
        if layout.needs_reapply {
            self.topology_changed();
        }
    }


}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_events_share_a_bounded_budget_without_idle_polling() {
        let mut recovery = Recovery::default();
        assert!(!recovery.wait());
        for _ in 0..100 {
            recovery.arm();
        }
        assert_eq!((0..10).filter(|_| recovery.wait()).count(), 3);
        recovery.arm();
        recovery.pending_boot = true;
        recovery.installed();
        assert!(!recovery.wait());
        assert!(!recovery.pending_boot);
    }
}
