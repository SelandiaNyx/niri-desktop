//! [`StageSession`] state container, binary resolution, exit polling, and thin IPC wrappers.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use niridesk_ipc::stage::{
    StageDisplayPrefs, StageEvent, StageRailState, StageRequest, StageResponse, StageRole,
    default_stage_socket_path,
};
use tokio::sync::Notify;

use super::super::{WallpaperError, is_executable_file, is_process_alive, resolve_suite_binary};
use super::client::StageClient;
use super::helpers::runtime_stage_pid_path;

pub(crate) struct ActiveStageState {
    pub(crate) pid: u32,
    pub(crate) item_key: String,
    pub(crate) image_path: PathBuf,
    pub(crate) output_name: Option<String>,
}

/// Encapsulated `niridesk-stage` client connection, event subscriber, and child lifecycle state.
pub(crate) struct StageSession {
    pub(super) socket: PathBuf,
    pub(super) binary_override: Option<Option<PathBuf>>,
    pub(super) enabled: bool,
    pub(super) desired_role: StageRole,
    pub(super) desired_edge: String,
    pub(super) active_role: Option<StageRole>,
    pub(super) rail_running: bool,
    pub(super) rail_pid: Option<u32>,
    pub(super) rail_exit_pending: bool,
    pub(crate) spawned_by_self: bool,
    pub(crate) spawned_pid: Option<u32>,
    pub(crate) active: Option<ActiveStageState>,
    pub(super) last_window_adjacent: Option<bool>,
    pub(super) last_theme_req: Option<StageRequest>,
    pub(super) latest_color_field: Arc<Mutex<Option<StageEvent>>>,
    pub(super) color_field_notify: Arc<Notify>,
    pub(super) pending_rail_events: Arc<Mutex<VecDeque<StageEvent>>>,
    pub(super) rail_event_notify: Arc<Notify>,
    pub(super) sub_task: Option<tokio::task::JoinHandle<()>>,
}

impl StageSession {
    pub(crate) fn new() -> Self {
        let disable_rail = env::var("NIRIDESK_DISABLE_STAGE_RAIL")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self {
            socket: default_stage_socket_path(),
            binary_override: None,
            enabled: true,
            desired_role: if disable_rail {
                StageRole::Wallpaper
            } else {
                StageRole::Full
            },
            desired_edge: "left".to_string(),
            active_role: None,
            rail_running: false,
            rail_pid: None,
            rail_exit_pending: false,
            spawned_by_self: false,
            spawned_pid: None,
            active: None,
            last_window_adjacent: None,
            last_theme_req: None,
            latest_color_field: Arc::new(Mutex::new(None)),
            color_field_notify: Arc::new(Notify::new()),
            pending_rail_events: Arc::new(Mutex::new(VecDeque::with_capacity(32))),
            rail_event_notify: Arc::new(Notify::new()),
            sub_task: None,
        }
    }

    pub(crate) fn set_desired_role(&mut self, role: StageRole) {
        self.desired_role = role;
    }

    pub(crate) fn desired_role(&self) -> StageRole {
        self.desired_role
    }

    pub(crate) fn is_rail_active(&self) -> bool {
        self.rail_running
    }

    pub(crate) fn rail_event_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.rail_event_notify)
    }

    pub(crate) fn drain_rail_events(&self) -> Vec<StageEvent> {
        self.pending_rail_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn set_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.socket = socket_path.into();
    }

    pub(crate) fn client(&self) -> StageClient {
        StageClient::new(&self.socket)
    }

    pub(crate) fn color_field_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.color_field_notify)
    }

    pub(crate) fn take_latest_color_field(&self) -> Option<StageEvent> {
        self.latest_color_field
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn spawned_by_self(&self) -> bool {
        self.spawned_by_self
    }

    pub(crate) fn active_pid(&self) -> Option<u32> {
        self.active.as_ref().map(|s| s.pid)
    }

    pub(crate) fn active_target(&self) -> Option<(String, Option<String>)> {
        self.active
            .as_ref()
            .map(|s| (s.item_key.clone(), s.output_name.clone()))
    }

    #[cfg(test)]
    pub(crate) fn set_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.binary_override = override_bin;
    }

    pub(crate) fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(ref overridden) = self.binary_override {
            return overridden.clone();
        }
        if let Some(env_bin) = env::var_os("NIRIDESK_STAGE_BIN").filter(|v| !v.is_empty()) {
            let candidate = PathBuf::from(env_bin);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        resolve_suite_binary("niridesk-stage")
    }

    pub(crate) async fn is_available(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let alive = self
            .client()
            .with_timeout(Duration::from_millis(200))
            .ping()
            .await
            .is_ok();
        alive || self.resolve_binary().is_some()
    }

    /// Reap an unexpected `niridesk-stage` exit and return its active image path for GTK fallback.
    pub(crate) fn poll_exited(&mut self) -> Option<PathBuf> {
        let st = self.active.as_ref()?;
        if st.pid <= 1 || is_process_alive(st.pid) {
            return None;
        }
        let old = self.active.take()?;
        if self.rail_running {
            self.rail_running = false;
            self.rail_pid = None;
            self.active_role = None;
            self.rail_exit_pending = true;
        }
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if self.spawned_pid == Some(old.pid) {
            self.spawned_by_self = false;
            self.spawned_pid = None;
            let _ = fs::remove_file(runtime_stage_pid_path());
        }
        Some(old.image_path)
    }

    /// Detect unexpected `niridesk-stage` rail daemon exit even when wallpaper is handled by
    /// `niridesk-wallpaperd` or cleared, signaling `niridesk-shell` to restore GTK4 Rail.
    pub(crate) fn poll_rail_exited(&mut self) -> bool {
        if std::mem::take(&mut self.rail_exit_pending) {
            return true;
        }
        if !self.rail_running {
            return false;
        }
        let pid = self.rail_pid.unwrap_or(0);
        if pid > 1 && is_process_alive(pid) {
            return false;
        }
        self.rail_running = false;
        self.rail_pid = None;
        self.active_role = None;
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if self.spawned_pid == Some(pid) {
            self.spawned_by_self = false;
            self.spawned_pid = None;
            let _ = fs::remove_file(runtime_stage_pid_path());
        }
        true
    }

    pub(crate) async fn set_display_prefs(
        &self,
        display: StageDisplayPrefs,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.is_active() {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .set_display_prefs(display)
            .await
    }

    pub(crate) async fn set_theme(&mut self, req: &StageRequest) -> Result<(), WallpaperError> {
        match req {
            StageRequest::SetTheme { .. } => {
                self.last_theme_req = Some(req.clone());
            }
            StageRequest::SetRailEdge { edge } => {
                if matches!(edge.as_str(), "left" | "right" | "top" | "bottom") {
                    self.desired_edge = edge.clone();
                }
            }
            _ => {}
        }
        if !self.enabled || (!self.is_active() && !self.rail_running) {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .set_theme(req)
            .await
    }

    pub(crate) async fn set_window_adjacent(&mut self, adjacent: bool) {
        self.last_window_adjacent = Some(adjacent);
        if !self.enabled || (!self.is_active() && !self.rail_running) {
            return;
        }
        let _ = self
            .client()
            .with_timeout(Duration::from_millis(450))
            .set_window_adjacent(adjacent)
            .await;
    }

    pub(crate) async fn send_stage_request(&self, req: &StageRequest) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        match self
            .client()
            .with_timeout(Duration::from_millis(450))
            .send_request(req)
            .await?
        {
            StageResponse::Ok { .. } | StageResponse::Pong { .. } | StageResponse::Subscribed => {
                Ok(())
            }
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
        }
    }

    pub(crate) async fn sync_rail_state(
        &self,
        state: &StageRailState,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(450))
            .sync_rail_state(state)
            .await
    }

    pub(crate) async fn upload_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .upload_tray_icon(icon_hash, width, height, rgba_b64)
            .await
    }
}
