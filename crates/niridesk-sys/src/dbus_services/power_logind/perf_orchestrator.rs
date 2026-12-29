//! Serialized profile requests and temporary game holds for one Shell.
//! Disk preferences are distinct from a running service's active profile.
//! Never set global VRR, audio or scheduler policy, and never replay a
//! preference onto hardware merely because the Shell was restarted.

mod settings;
#[cfg(test)]
mod tests;
mod transaction;

use super::power_profiles::{Observation, PowerHold, PowerProfilesClient};
use crate::niri::NiriWindow;
use niridesk_ipc::{PerfMode, PerformanceReview, PowerProfile};
use serde::{Deserialize, Serialize};
pub(crate) use settings::PerformanceDocument;
pub use settings::PerformanceWallpaper;
use std::io;
#[cfg(test)]
use std::path::PathBuf;

type Result<T> = std::result::Result<T, &'static str>;
const CHANGED: &str = "performance_changed";
const UNAVAILABLE: &str = "performance_unavailable";
const UNKNOWN: &str = "performance_unconfirmed";
const STORAGE: &str = "performance_preferences";

async fn disk<T: Send + 'static>(
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|_| STORAGE)?
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                CHANGED
            } else {
                STORAGE
            }
        })
}

/// A desktop projection after receipt of a real result. This is not an
/// assertion that a saved profile is currently selected by the power service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfTransitionOutcome {
    pub mode: PerfMode,
    pub auto_enabled: bool,
    pub temporary_game: bool,
    pub gaming_dnd: bool,
    pub pause_wallpaper: bool,
    pub mute_wallpaper: bool,
}

/// A focus hint may request an opt-in, user-level power hold. It is not
/// process identity or authorization. A title, substring, .exe suffix or
/// launcher name is insufficient even when a game-like title is displayed.
pub fn matches_gaming_window(window: &NiriWindow, custom: &[String]) -> bool {
    let Some(app) = window.app_id.as_deref() else {
        return false;
    };
    if !window.is_focused
        || app.is_empty()
        || app.len() > 256
        || app.trim() != app
        || app.chars().any(char::is_control)
    {
        return false;
    }
    let lower = app.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "steam"
            | "steam_app_431960"
            | "niridesk-wallpaper"
            | "org.prismlauncher.prismlauncher"
            | "prismlauncher"
    ) || ["wallpaperengine", "niridesk-wallpaperd", "mpvpaper"]
        .iter()
        .any(|s| lower.contains(s))
    {
        return false;
    }
    if let Some(id) = lower.strip_prefix("steam_app_") {
        return app == lower
            && !id.starts_with('0')
            && id.bytes().all(|b| b.is_ascii_digit())
            && id.parse::<u32>().is_ok();
    }
    // A nested compositor may host an editor, launcher or entire desktop.
    // A generic gamescope window needs the user's explicit app-ID rule.
    matches!(
        app,
        "cs2"
            | "dota2"
            | "AzurPromilia.exe"
            | "GenshinImpact.exe"
            | "StarRail.exe"
            | "ZenlessZoneZero.exe"
            | "Minecraft"
    ) || custom.iter().any(|value| value == app)
}

struct Reviewed {
    doc: PerformanceDocument,
    power: Option<Observation>,
    view: PerformanceReview,
}

struct RuntimeUndo {
    doc: PerformanceDocument,
    installed: Observation,
    previous: PowerProfile,
    /// An explicit reapplication can change hardware without changing
    /// the file. Never consume someone else's previous file receipt then.
    only_power: bool,
}

#[derive(Default)]
pub struct PerfOrchestrator {
    ppd: Option<PowerProfilesClient>,
    doc: Option<PerformanceDocument>,
    review: Option<Reviewed>,
    runtime_undo: Option<RuntimeUndo>,
    hold: Option<PowerHold>,
    game_focused: bool,
    #[cfg(test)]
    private_root: Option<PathBuf>,
}

impl PerfOrchestrator {
    /// Shell workers own this state. Test builds never open a system bus
    /// or resolve a real state directory through this constructor.
    pub fn new(ppd: Option<PowerProfilesClient>) -> Self {
        Self {
            ppd,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(in super::super) fn fixture(root: PathBuf, ppd: Option<PowerProfilesClient>) -> Self {
        Self {
            ppd,
            private_root: Some(root),
            ..Self::default()
        }
    }

    async fn read(&self) -> Result<PerformanceDocument> {
        #[cfg(test)]
        let root = self.private_root.clone().ok_or(STORAGE)?;
        disk(move || {
            #[cfg(not(test))]
            let root = crate::db::state_root_dir();
            PerformanceDocument::open_in(&root)
        })
        .await
    }

    async fn observe(&mut self) -> Option<Observation> {
        #[cfg(not(test))]
        if self.ppd.is_none() {
            self.ppd = PowerProfilesClient::connect_system().await.ok();
        }
        let sample = self.ppd.as_ref()?.observation().await.ok();
        #[cfg(not(test))]
        if sample.is_none() {
            self.ppd = None;
        }
        sample
    }

    async fn release(&mut self) {
        if let Some(hold) = self.hold.take() {
            hold.release().await;
        }
    }

    /// Disk reloads can relinquish a temporary hold. They cannot request
    /// one, or apply a new manual mode to a machine on startup.
    pub async fn reload(&mut self) -> Result<()> {
        let next = match self.read().await {
            Err(err) => {
                self.release().await;
                // Keep the previous saved display on a malformed edit.
                // It carries no write or hold authority after a failure.
                self.review = None;
                self.runtime_undo = None;
                return Err(err);
            }
            Ok(doc) => doc,
        };
        if self.doc.as_ref().is_none_or(|old| !old.same(&next)) {
            self.review = None;
            self.runtime_undo = None;
        }
        if self.doc.as_ref().is_some_and(|old| {
            old.saved() != next.saved()
                || old.data.custom_game_app_ids != next.data.custom_game_app_ids
        }) {
            self.release().await;
        }
        self.doc = Some(next);
        Ok(())
    }

    pub fn outcome(&self) -> PerfTransitionOutcome {
        let doc = self.doc.as_ref();
        let temporary_game = self.hold.is_some();
        let mode = if temporary_game {
            PerfMode::Gaming
        } else {
            doc.map_or(PerfMode::Balanced, |d| d.saved().mode)
        };
        let gaming = doc.filter(|_| mode == PerfMode::Gaming);
        PerfTransitionOutcome {
            mode,
            auto_enabled: doc.is_some_and(|d| d.saved().auto_enabled),
            temporary_game,
            gaming_dnd: gaming.is_some_and(|d| d.data.gaming_auto_dnd),
            pause_wallpaper: gaming.is_some_and(|d| d.data.gaming_pause_wallpaper),
            mute_wallpaper: gaming.is_some_and(|d| d.data.gaming_mute_wallpaper),
        }
    }

    /// A game-to-game focus change cannot reacquire a released hold.
    /// After a user's manual change wait for a non-game focus first.
    pub async fn focus(&mut self, window: Option<&NiriWindow>) {
        // No disk access during ordinary focus changes. Reload notices
        // refresh explicit settings and every candidate is revalidated
        // before a hold. A missing initial read is retried only on a
        // profile interaction or an explicit reload.
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        let game = window.is_some_and(|w| matches_gaming_window(w, &doc.data.custom_game_app_ids));
        let was_game = std::mem::replace(&mut self.game_focused, game);
        if !game {
            self.release().await;
            return;
        }
        let saved = doc.saved();
        if was_game || !saved.auto_enabled || saved.mode == PerfMode::Gaming {
            return;
        }
        if self.reload().await.is_err() {
            return;
        }
        let Some(doc) = self.doc.clone() else {
            return;
        };
        if doc.saved() != saved
            || !window.is_some_and(|w| matches_gaming_window(w, &doc.data.custom_game_app_ids))
        {
            return;
        }
        let Some(before) = self.observe().await else {
            return;
        };
        if before.status.active != PowerProfile::for_mode(saved.mode)
            || before.status.held_elsewhere
            || !before.status.performance
        {
            return;
        }
        if let Some(client) = &self.ppd
            && let Ok(hold) = client.hold(&before).await
        {
            if disk(move || doc.check_current()).await.is_ok() {
                self.hold = Some(hold);
            } else {
                hold.release().await;
            }
        }
    }

    /// This future is cancellation-safe inside a select. It only dequeues
    /// signals; verification and disconnect run separately after selection.
    pub async fn notice(&mut self) -> bool {
        match &mut self.hold {
            Some(hold) => hold.lost().await,
            None => std::future::pending().await,
        }
    }

    pub async fn service_changed(&mut self, lost: bool) {
        if !lost
            && let Some(sample) = self.observe().await
            && self
                .hold
                .as_ref()
                .is_some_and(|hold| hold.verified(&sample))
        {
            return;
        }
        // Disconnect rather than releasing a possibly invalid cookie.
        // A competing application keeps full control of its own hold.
        if let Some(hold) = self.hold.take() {
            hold.disconnect().await;
        }
        self.review = None;
        self.runtime_undo = None;
    }
}
