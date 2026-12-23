//! Pure `zbus` async clients for `net.hadess.PowerProfiles` / `PerfOrchestrator`
//! and `org.freedesktop.login1.Manager` (session lock, suspend, inhibit guards).

use std::collections::HashMap;
use std::env;

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zbus::{Connection, OwnedFd, OwnedObjectPath, OwnedVariant, Proxy};

use crate::audio::AudioController;
use crate::niri::{NiriClient, NiriWindow};
use super::{DbusServiceError, next_stream_item, variant_as_str};

// ============================================================================
// 3. PowerProfiles & 4-Stage PerfOrchestrator (`Eco`, `Balanced`, `Performance`, `Gaming`)
// ============================================================================

#[derive(Clone)]
pub struct PowerProfilesClient {
    conn: Connection,
}

impl PowerProfilesClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn ppd_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        // Primary freedesktop interface (`power-profiles-daemon >= 0.20`), fallback `net.hadess.PowerProfiles`.
        let primary = Proxy::new(
            &self.conn,
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
        )
        .await?;
        if primary.get_property::<String>("ActiveProfile").await.is_ok() {
            return Ok(primary);
        }
        Ok(Proxy::new(
            &self.conn,
            "net.hadess.PowerProfiles",
            "/net/hadess/PowerProfiles",
            "net.hadess.PowerProfiles",
        )
        .await?)
    }

    pub async fn active_profile(&self) -> Result<String, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        Ok(proxy.get_property("ActiveProfile").await?)
    }

    pub async fn set_active_profile(&self, profile: &str) -> Result<(), DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        proxy.set_property("ActiveProfile", profile).await?;
        Ok(())
    }

    pub async fn available_profiles(&self) -> Result<Vec<String>, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        let rows: Vec<HashMap<String, OwnedVariant>> = proxy.get_property("Profiles").await?;
        let mut names = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(p) = row.get("Profile").and_then(variant_as_str) {
                names.push(p);
            }
        }
        Ok(names)
    }
}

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

    let app_lower = app_id.to_ascii_lowercase();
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

    if custom_app_ids
        .iter()
        .any(|rule| !rule.is_empty() && app_lower.contains(&rule.to_ascii_lowercase()))
    {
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


// ============================================================================
// 5. LogindManager (`org.freedesktop.login1.Manager`, System Bus)
// ============================================================================

/// RAII file-descriptor guard holding a `systemd-logind` inhibitor lock (`idle:sleep` or `sleep`).
/// Dropping `InhibitGuard` closes the underlying Unix FD and immediately releases the inhibitor.
#[derive(Debug)]
pub struct InhibitGuard {
    _fd: OwnedFd,
    what: String,
}

impl InhibitGuard {
    pub fn what(&self) -> &str {
        &self.what
    }
}

#[derive(Clone)]
pub struct LogindManager {
    conn: Connection,
}

impl LogindManager {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn manager_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        Ok(Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?)
    }

    /// Acquire a `block` inhibitor on `"idle:sleep"` (Stay-Awake / Caffeine mode).
    pub async fn inhibit_idle_sleep(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("idle:sleep", who, why, "block").await
    }

    /// Acquire a `delay` inhibitor on `"sleep"` so `niridesk-shell` can lock the screen before suspend.
    pub async fn inhibit_sleep_delay(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("sleep", who, why, "delay").await
    }

    pub async fn inhibit_raw(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        let fd: OwnedFd = proxy.call("Inhibit", &(what, who, why, mode)).await?;
        Ok(InhibitGuard {
            _fd: fd,
            what: what.to_string(),
        })
    }

    /// Subscribe to `org.freedesktop.login1.Manager.PrepareForSleep(bool)` signals
    /// (`true` right before system sleep, `false` upon resume).
    pub async fn subscribe_prepare_for_sleep(
        &self,
    ) -> Result<(mpsc::Receiver<bool>, tokio::task::JoinHandle<()>), DbusServiceError> {
        let proxy = Proxy::new_owned(
            self.conn.clone(),
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        let mut sig_stream = proxy.receive_signal("PrepareForSleep").await?;
        let (tx, rx) = mpsc::channel(16);

        let handle = tokio::spawn(async move {
            while let Some(msg) = next_stream_item(&mut sig_stream).await {
                if let Ok(going_to_sleep) = msg.body().deserialize::<bool>()
                    && tx.send(going_to_sleep).await.is_err()
                {
                    break;
                }
            }
        });

        Ok((rx, handle))
    }

    pub async fn suspend(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Suspend", &(true,)).await?;
        Ok(())
    }

    pub async fn reboot(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Reboot", &(true,)).await?;
        Ok(())
    }

    pub async fn power_off(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("PowerOff", &(true,)).await?;
        Ok(())
    }

    /// Resolve current logind session object path (via `$XDG_SESSION_ID` or `GetSessionByPID`).
    pub async fn current_session_path(&self) -> Result<OwnedObjectPath, DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
            && let Ok(path) = proxy.call::<_, _, OwnedObjectPath>("GetSession", &(sid.as_str(),)).await
        {
            return Ok(path);
        }
        Ok(proxy
            .call("GetSessionByPID", &(std::process::id(),))
            .await?)
    }

    pub async fn terminate_current_session(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
        {
            proxy
                .call::<_, _, ()>("TerminateSession", &(sid.as_str(),))
                .await?;
            return Ok(());
        }
        let session_path = self.current_session_path().await?;
        let session_proxy = Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            session_path.as_str(),
            "org.freedesktop.login1.Session",
        )
        .await?;
        session_proxy.call::<_, _, ()>("Terminate", &()).await?;
        Ok(())
    }

    pub async fn set_locked_hint(&self, locked: bool) -> Result<(), DbusServiceError> {
        let session_path = self.current_session_path().await?;
        let session_proxy = Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            session_path.as_str(),
            "org.freedesktop.login1.Session",
        )
        .await?;
        session_proxy
            .call::<_, _, ()>("SetLockedHint", &(locked,))
            .await?;
        Ok(())
    }
}

