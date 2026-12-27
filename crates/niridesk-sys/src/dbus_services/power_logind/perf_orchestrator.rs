//! 4-stage `PerfOrchestrator` (`Eco`, `Balanced`, `Performance`, `Gaming`) and Auto-Gaming
//! focused-window matcher.
//!
//! - **What this module owns**: `PerfPolicyConfig`, `PerfTransitionOutcome`,
//!   `matches_gaming_window`, and `PerfOrchestrator` coordination across `PowerProfilesClient`,
//!   Niri per-output VRR state (saving/restoring pre-gaming settings), and PipeWire quantum.
//! - **Explicitly does NOT own**: PPD D-Bus wire details (`power_profiles.rs`), `systemd-logind`
//!   session/inhibitor management (`logind.rs`), or wallpaper/DND UI application (callers act on
//!   the returned `PerfTransitionOutcome`).
//! - **Degradation invariant**: Missing `ppd` / `niri` handles or failed external calls degrade
//!   gracefully without aborting mode transitions; Wallpaper Engine (`steam_app_431960`) and
//!   native wallpaper daemons are explicitly excluded from Auto-Gaming detection.

use std::collections::HashMap;

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};

use super::power_profiles::PowerProfilesClient;
use crate::audio::AudioController;
use crate::niri::{NiriClient, NiriWindow};

/// User policy preferences backing `PerfOrchestrator` (compatible with `performance.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfPolicyConfig {
    pub work_mode: PerfMode,
    pub auto_dynamic: bool,
    pub gaming_vrr: bool,
    pub gaming_low_latency_audio: bool,
    pub gaming_auto_dnd: bool,
    pub gaming_mute_wallpaper: bool,
    pub gaming_pause_wallpaper: bool,
    pub custom_game_app_ids: Vec<String>,
}

impl Default for PerfPolicyConfig {
    fn default() -> Self {
        Self {
            work_mode: PerfMode::Balanced,
            auto_dynamic: true,
            gaming_vrr: true,
            gaming_low_latency_audio: true,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: true,
            gaming_pause_wallpaper: true,
            custom_game_app_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfTransitionOutcome {
    pub mode: PerfMode,
    pub auto_triggered: bool,
    pub ppd_profile: String,
    pub pipewire_force_quantum: Option<u32>,
    pub vrr_touched_outputs: Vec<String>,
    pub recommended_dnd: Option<bool>,
    pub pause_wallpaper: bool,
    pub mute_wallpaper: bool,
}

/// Match whether a focused Niri window is a game eligible for Auto-Gaming mode.
/// Explicitly excludes `steam_app_431960` (Wallpaper Engine) so desktop wallpapers never trigger Gaming mode!
pub fn matches_gaming_window(window: &NiriWindow, custom_app_ids: &[String]) -> bool {
    let app_id = window.app_id.as_deref().unwrap_or("").trim();
    let title = window.title.as_deref().unwrap_or("").trim();
    if app_id.is_empty() && title.is_empty() {
        return false;
    }

    let app_lower = app_id.to_lowercase();
    // Never classify Wallpaper Engine (`steam_app_431960` / `linux-wallpaperengine`),
    // native `niridesk-wallpaperd`, `mpvpaper`, or Steam client UI as an active game!
    if app_lower == "steam"
        || app_lower == "steam_app_431960"
        || app_lower.contains("wallpaperengine")
        || app_lower.contains("niridesk-wallpaperd")
        || app_lower == "niridesk-wallpaper"
        || app_lower.contains("mpvpaper")
    {
        return false;
    }

    if custom_app_ids.iter().any(|rule| {
        let trimmed = rule.trim();
        !trimmed.is_empty() && app_lower.contains(&trimmed.to_lowercase())
    }) {
        return true;
    }

    if app_lower.starts_with("steam_app_")
        || app_lower.starts_with("steam_proton")
        || app_lower == "gamescope"
        || app_lower == "cs2"
        || app_lower == "dota2"
        || app_lower.starts_with("minecraft")
        || app_lower.contains("prismlauncher")
        || app_lower.contains("azurpromilia")
        || app_lower.contains("ntegame")
        || app_lower.contains("client-win64-shipping")
        || app_lower.contains("starrail")
        || app_lower.contains("genshinimpact")
        || app_lower.contains("zenlesszonezero")
        || app_lower.ends_with(".exe")
    {
        return true;
    }

    title.contains("蓝色星原") || title.contains("异环") || title.contains("鸣潮")
}

/// 4-stage `PerfMode` orchestrator coordinating `power-profiles-daemon`, Niri VRR,
/// PipeWire `clock.force-quantum`, and Auto-Gaming window focus transitions.
pub struct PerfOrchestrator {
    ppd: Option<PowerProfilesClient>,
    niri: Option<NiriClient>,
    audio: AudioController,
    current_mode: PerfMode,
    auto_game_active: bool,
    gaming_dnd_activated: bool,
    pre_gaming_vrr: HashMap<String, bool>,
    pub policy: PerfPolicyConfig,
}

impl PerfOrchestrator {
    pub fn new(
        ppd: Option<PowerProfilesClient>,
        niri: Option<NiriClient>,
        audio: AudioController,
        policy: PerfPolicyConfig,
    ) -> Self {
        let initial_mode = policy.work_mode;
        Self {
            ppd,
            niri,
            audio,
            current_mode: initial_mode,
            auto_game_active: false,
            gaming_dnd_activated: false,
            pre_gaming_vrr: HashMap::new(),
            policy,
        }
    }

    pub fn current_mode(&self) -> PerfMode {
        self.current_mode
    }

    pub fn is_auto_enabled(&self) -> bool {
        self.policy.auto_dynamic
    }

    pub fn set_auto_enabled(&mut self, enabled: bool) {
        self.policy.auto_dynamic = enabled;
        if !enabled {
            self.auto_game_active = false;
        }
    }

    /// Explicitly apply one of the 4 stages (`Eco`, `Balanced`, `Performance`, `Gaming`).
    pub async fn apply_mode(
        &mut self,
        mode: PerfMode,
        auto_triggered: bool,
    ) -> PerfTransitionOutcome {
        self.current_mode = mode;
        if !auto_triggered && mode != PerfMode::Gaming {
            self.policy.work_mode = mode;
        }
        self.auto_game_active = auto_triggered && mode == PerfMode::Gaming;

        // 1. PPD (`power-saver` / `balanced` / `performance`)
        let ppd_profile = mode.ppd_profile().to_string();
        if let Some(ref ppd) = self.ppd
            && let Err(err) = ppd.set_active_profile(&ppd_profile).await
        {
            tracing::debug!(?err, ppd_profile, "failed to set PPD profile");
        }

        // 2. PipeWire quantum (`pw-metadata -n settings 0 clock.force-quantum`)
        let force_quantum = match mode {
            PerfMode::Gaming if self.policy.gaming_low_latency_audio => {
                Some(mode.pipewire_quantum())
            }
            PerfMode::Performance => Some(mode.pipewire_quantum()),
            PerfMode::Eco | PerfMode::Balanced | PerfMode::Gaming => None,
        };
        let _ = self.audio.set_pipewire_force_quantum(force_quantum).await;

        // 3. Niri VRR on VRR-capable outputs (use on-demand mode so per-window
        // `variable-refresh-rate false` rules are respected instead of forcing global VRR)
        let mut vrr_touched_outputs = Vec::new();
        if let Some(ref niri) = self.niri
            && let Ok(outputs) = niri.outputs().await
        {
            if mode == PerfMode::Gaming && self.policy.gaming_vrr {
                for (name, out) in outputs {
                    if !out.vrr_supported {
                        continue;
                    }
                    self.pre_gaming_vrr
                        .entry(name.clone())
                        .or_insert(out.vrr_enabled);
                    if niri.set_output_vrr(&name, true, true).await.is_ok() {
                        vrr_touched_outputs.push(name);
                    }
                }
            } else if !self.pre_gaming_vrr.is_empty() {
                let saved = std::mem::take(&mut self.pre_gaming_vrr);
                for (name, prev_en) in saved {
                    if outputs.get(&name).is_some_and(|o| o.vrr_supported)
                        && niri
                            .set_output_vrr(&name, prev_en, prev_en)
                            .await
                            .is_ok()
                    {
                        vrr_touched_outputs.push(name);
                    }
                }
            }
        }

        let in_gaming = mode == PerfMode::Gaming;
        let recommended_dnd = if in_gaming && self.policy.gaming_auto_dnd {
            self.gaming_dnd_activated = true;
            Some(true)
        } else if !in_gaming
            && (self.gaming_dnd_activated || (auto_triggered && self.policy.gaming_auto_dnd))
        {
            self.gaming_dnd_activated = false;
            Some(false)
        } else {
            None
        };

        PerfTransitionOutcome {
            mode,
            auto_triggered,
            ppd_profile,
            pipewire_force_quantum: force_quantum,
            vrr_touched_outputs,
            recommended_dnd,
            pause_wallpaper: in_gaming && self.policy.gaming_pause_wallpaper,
            mute_wallpaper: in_gaming && self.policy.gaming_mute_wallpaper,
        }
    }

    /// Evaluate a newly focused Niri window; when `auto_dynamic` is active, automatically
    /// elevates to `PerfMode::Gaming` on game focus and restores `policy.work_mode` on exit.
    pub async fn on_focused_window_changed(
        &mut self,
        focused: Option<&NiriWindow>,
    ) -> Option<PerfTransitionOutcome> {
        if !self.policy.auto_dynamic {
            self.auto_game_active = false;
            return None;
        }
        let is_game =
            focused.is_some_and(|w| matches_gaming_window(w, &self.policy.custom_game_app_ids));
        if is_game && self.current_mode != PerfMode::Gaming {
            return Some(self.apply_mode(PerfMode::Gaming, true).await);
        }
        if !is_game && self.auto_game_active {
            let restore = self.policy.work_mode;
            return Some(self.apply_mode(restore, true).await);
        }
        None
    }
}
