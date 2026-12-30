//! FD-hygienic auto-spawn, broadcast subscriber task, subscribe-before-load, and ownership-aware
//! shutdown logic for [`StageSession`].

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use niridesk_ipc::stage::{StageDisplayPrefs, StageEvent, StageRole};

use super::super::{WallpaperError, is_process_alive, remove_stale_non_symlink_socket};
use super::helpers::{runtime_stage_pid_path, write_runtime_stage_pid};
use super::session::{ActiveStageState, StageSession};

const STAGE_READY_TIMEOUT: Duration = Duration::from_millis(2500);
const HAZARDOUS_DAEMON_ENV_VARS: &[&str] = &["LD_PRELOAD", "LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

/// Strictly validate a resolved daemon executable path before spawning without `env_clear()`.
fn validate_daemon_exec_path(path: &Path) -> Result<(), WallpaperError> {
    let raw = path.as_os_str();
    let bytes = raw.as_bytes();
    if bytes.is_empty()
        || !path.is_absolute()
        || bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        || raw
            .to_str()
            .is_some_and(|s| s.chars().any(char::is_control))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(WallpaperError::InvalidConfig(format!(
            "invalid niridesk-stage executable path: {}",
            path.display()
        )));
    }
    let meta = fs::metadata(path).map_err(WallpaperError::Io)?;
    if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
        return Err(WallpaperError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "niridesk-stage executable is not an executable regular file: {}",
                path.display()
            ),
        )));
    }
    Ok(())
}

impl StageSession {
    /// Probe for an already-running `niridesk-stage` on `self.socket`, or spawn a detached
    /// instance in `self.desired_role` with strict FD hygiene (`close_range(3, u32::MAX, 0)`).
    pub(crate) async fn ensure_running(&mut self) -> Result<u32, WallpaperError> {
        if !self.enabled {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "niridesk-stage integration disabled",
            )));
        }
        let probe_client = self.client().with_timeout(Duration::from_millis(350));
        if let Ok((pid, role)) = probe_client.ping().await {
            self.active_role = Some(role);
            self.rail_pid = Some(pid);
            self.rail_running = role == StageRole::Full;
            return Ok(pid);
        }

        let Some(bin) = self.resolve_binary() else {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "niridesk-stage binary not found in NIRIDESK_STAGE_BIN, sibling dir, or $PATH",
            )));
        };
        validate_daemon_exec_path(&bin)?;

        // Do NOT blind-`env_clear()`: `niridesk-stage` needs Mesa/Vulkan/DRM/Wayland/DBus/XDG/
        // locale env vars for EGL/GLES rendering. Strip hazardous linker/shell vars instead.
        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--role")
            .arg(self.desired_role.as_str())
            .arg("--socket")
            .arg(&self.socket)
            .arg("--edge")
            .arg(&self.desired_edge)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for var in HAZARDOUS_DAEMON_ENV_VARS {
            cmd.env_remove(var);
        }
        // SAFETY: `setsid()`, `close_range()`, and `fcntl()` are async-signal-safe. Setting
        // `CLOSE_RANGE_CLOEXEC` (never immediate close!) keeps Rust std's internal exec-error pipe
        // alive if `execvp` fails, while atomically closing every inherited parent FD `>= 3`
        // (including any `/dev/dri/renderD*` FD) the instant `execvp` succeeds.
        unsafe {
            use std::os::unix::process::CommandExt;
            const CLOSE_RANGE_CLOEXEC_FLAG: libc::c_int = 1 << 2;
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                if libc::close_range(3, u32::MAX, CLOSE_RANGE_CLOEXEC_FLAG) != 0 {
                    for fd in 3..1024 {
                        let flags = libc::fcntl(fd, libc::F_GETFD);
                        if flags >= 0 {
                            let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                        }
                    }
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn()?;
        let spawned_pid = child.id();
        let exited_early = Arc::new(AtomicBool::new(false));
        let exited_flag = Arc::clone(&exited_early);
        let _ = std::thread::Builder::new()
            .name("niridesk-stage-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
                exited_flag.store(true, Ordering::SeqCst);
            });

        let deadline = Instant::now() + STAGE_READY_TIMEOUT;
        let ready_client = self.client().with_timeout(Duration::from_millis(200));
        while Instant::now() < deadline {
            if let Ok((pid, role)) = ready_client.ping().await {
                self.spawned_by_self = true;
                self.spawned_pid = Some(pid);
                self.active_role = Some(role);
                self.rail_pid = Some(pid);
                self.rail_running = role == StageRole::Full;
                write_runtime_stage_pid(pid);
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst) && spawned_pid > 1 {
            // SAFETY: Terminate unresponsive self-spawned `niridesk-stage` cleanly.
            unsafe {
                let _ = libc::kill(spawned_pid as i32, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "niridesk-stage did not answer Ping at {}",
                self.socket.display()
            ),
        )))
    }

    /// Ensure `niridesk-stage` is running with `StageRole::Full` and its
    /// event subscriber is active so `RailAction` / `NeedTrayIcon` events flow cleanly.
    pub(crate) async fn ensure_rail_running(&mut self, edge: &str) -> Result<u32, WallpaperError> {
        if self.desired_role != StageRole::Full {
            return Err(WallpaperError::InvalidConfig(
                "niridesk-stage rail role disabled by configuration".to_string(),
            ));
        }
        if matches!(edge, "left" | "right" | "top" | "bottom") {
            self.desired_edge = edge.to_string();
        }
        let pid = self.ensure_running().await?;
        self.ensure_subscriber().await;
        if !self.rail_running {
            return Err(WallpaperError::InvalidConfig(format!(
                "connected niridesk-stage role {:?} does not host the optical rail",
                self.active_role
            )));
        }
        if let Some(adjacent) = self.last_window_adjacent {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(450))
                .set_window_adjacent(adjacent)
                .await;
        }
        if let Some(ref theme_req) = self.last_theme_req {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(600))
                .set_theme(theme_req)
                .await;
        }
        Ok(pid)
    }

    pub(crate) async fn ensure_subscriber(&mut self) {
        if self
            .sub_task
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let client = self.client().with_timeout(Duration::from_secs(2));
        let Ok(mut subscriber) = client.subscribe().await else {
            return;
        };

        let latest_color_field = Arc::clone(&self.latest_color_field);
        let color_field_notify = Arc::clone(&self.color_field_notify);
        let pending_rail_events = Arc::clone(&self.pending_rail_events);
        let rail_event_notify = Arc::clone(&self.rail_event_notify);

        self.sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                match event {
                    StageEvent::ColorFieldUpdated { .. } => {
                        if let Ok(mut slot) = latest_color_field.lock() {
                            *slot = Some(event);
                        }
                        color_field_notify.notify_one();
                    }
                    StageEvent::RailAction { .. } | StageEvent::NeedTrayIcon { .. } => {
                        if let Ok(mut queue) = pending_rail_events.lock() {
                            if queue.len() >= 128 {
                                queue.pop_front();
                            }
                            queue.push_back(event);
                        }
                        rail_event_notify.notify_one();
                    }
                    StageEvent::WallpaperLoaded { .. } | StageEvent::AdaptiveFadeChanged { .. } => {
                    }
                }
            }
        }));
    }

    /// Ensure `niridesk-stage` and its event subscriber are running, then send `LoadWallpaper`.
    ///
    /// Subscribes **before** `LoadWallpaper` so fast `ColorFieldUpdated` broadcasts are never lost.
    pub(crate) async fn send_load(
        &mut self,
        item_key: &str,
        image_path: &Path,
        output_name: Option<&str>,
        display: StageDisplayPrefs,
    ) -> Result<u32, WallpaperError> {
        let was_spawned_before = self.spawned_by_self;
        let pid = self.ensure_running().await?;
        self.ensure_subscriber().await;

        if let Err(err) = self.client().load_wallpaper(image_path, display).await {
            // Do not leave a freshly auto-spawned wallpaper-only daemon idling with no loaded wallpaper.
            if !was_spawned_before
                && self.spawned_by_self
                && self.active.is_none()
                && !self.rail_running
            {
                self.shutdown(false).await;
            }
            return Err(err);
        }

        if let Some(adjacent) = self.last_window_adjacent {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(450))
                .set_window_adjacent(adjacent)
                .await;
        }

        self.active = Some(ActiveStageState {
            pid,
            item_key: item_key.to_string(),
            image_path: image_path.to_path_buf(),
            output_name: output_name.map(ToOwned::to_owned),
        });
        Ok(pid)
    }

    /// A loaded Stage image has its own handoff below. The initial
    /// procedural texture has no active image record. Retire it only for a
    /// replacement, never for a generic stop, availability check or exit.
    pub(crate) async fn retire_default_for_replacement(&self) {
        if self.enabled
            && self.rail_running
            && self.active_role == Some(StageRole::Full)
            && self.active.is_none()
            && let Some(pid) = self.rail_pid
            && self
                .client()
                .with_timeout(Duration::from_millis(450))
                .retire_default(pid)
                .await
                .is_err()
        {
            // Do not retry against a different peer or launch a replacement
            // Stage. The selected renderer is already the user's fallback.
            tracing::warn!("could not verify the default stage background handoff");
        }
    }

    /// Clear ONLY Stage's wallpaper surface when `StageRole::Full` hosts the live optical rail
    /// (preserving the rail seamlessly across `Static -> Video` or `Static -> SVG` switches), or
    /// fall back to full daemon shutdown when running in legacy `--role wallpaper` mode.
    pub(crate) async fn clear_wallpaper_or_shutdown(&mut self, include_external_active: bool) {
        if self.rail_running {
            if let Some(active) = self.active.take()
                && self.enabled
                && self
                    .client()
                    .with_timeout(Duration::from_millis(450))
                    .retire_image(active.pid, &active.image_path)
                    .await
                    .is_err()
            {
                tracing::warn!("could not verify the stage image handoff");
            }
            return;
        }
        self.shutdown(include_external_active).await;
    }

    pub(crate) async fn shutdown(&mut self, include_external_active: bool) {
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        let spawned_by_self = self.spawned_by_self;
        let spawned_pid = self.spawned_pid;
        let active = self.active.take();
        let was_rail_running = self.rail_running;
        self.rail_running = false;
        self.rail_pid = None;
        self.active_role = None;
        self.rail_exit_pending = false;
        let should_send_shutdown = self.enabled
            && (spawned_by_self
                || (include_external_active && (active.is_some() || was_rail_running)));

        if should_send_shutdown {
            let client = self.client().with_timeout(Duration::from_millis(450));
            let _ = client.shutdown().await;

            if spawned_by_self {
                if let Some(pid) = spawned_pid
                    && pid > 1
                    && pid != std::process::id()
                {
                    let deadline = Instant::now() + Duration::from_millis(350);
                    while Instant::now() < deadline && is_process_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    if is_process_alive(pid) {
                        // Never SIGSTOP `niridesk-stage`; SIGTERM triggers clean EGL teardown.
                        // SAFETY: `pid` is our own self-spawned `niridesk-stage` process (`> 1`, != self).
                        unsafe {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                        let term_deadline = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < term_deadline && is_process_alive(pid) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                    if !is_process_alive(pid) {
                        remove_stale_non_symlink_socket(&self.socket);
                    }
                }
                let _ = fs::remove_file(runtime_stage_pid_path());
            }
        }

        if spawned_by_self {
            self.spawned_by_self = false;
            self.spawned_pid = None;
        }
    }
}
