//! Authentication and retirement of opt-in native video renderers. Manual
//! daemons keep their old interface and never receive a load or a shutdown.
//! A stale session does not gain authority by observing a replacement PID.

mod present;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::Duration;

use niridesk_ipc::wallpaper::{
    IpcError, ManagedPhase, ManagedRequest, ManagedState, WallpaperdClient,
};
use tokio::time::{Instant, sleep, timeout};

use super::super::WallpaperError;
use super::super::instance::{RendererInstance, missing_socket};
use super::sanitize::{
    WALLPAPERD_PROBE_TIMEOUT, WALLPAPERD_SHUTDOWN_TIMEOUT, validate_runtime_socket_path,
};
use super::session::WallpaperdSession;

impl WallpaperdSession {
    fn forget(&mut self) {
        self.instance = None;
        self.managed = None;
        self.reset_events();
        self.active = None;
    }

    fn forget_exited(&mut self) {
        if self
            .instance
            .as_ref()
            .is_some_and(|instance| instance.peer().exited())
        {
            self.forget();
        }
    }

    fn probe(&self) -> WallpaperdClient {
        self.client().with_timeout(WALLPAPERD_PROBE_TIMEOUT)
    }

    /// Caller must already have pinned this exact daemon via Ping. The
    /// server verifies the previous owner's pidfd, the connecting process
    /// and the complete expected state in one turn of its Wayland loop.
    async fn acquire(&mut self) -> Result<ManagedState, WallpaperError> {
        let client = self.probe();
        let state = client
            .manage(ManagedRequest::Inspect)
            .await
            .map_err(|_| WallpaperError::RendererBusy)?;
        if state.pending() || state.phase == ManagedPhase::Retired {
            return Err(WallpaperError::RendererBusy);
        }
        if let Some(known) = self.managed {
            // A lost Abort reply may subsequently be observed as a failure
            // of the same reservation. Never accept somebody else's commit.
            if state == known
                || (known.pending()
                    && known.revision == state.revision
                    && known.installed == state.installed
                    && matches!(
                        state.phase,
                        ManagedPhase::Failed | ManagedPhase::Unconfirmed
                    ))
            {
                self.managed = Some(state);
                return Ok(state);
            }
            return Err(WallpaperError::RendererBusy);
        }
        let Some(instance) = self.instance.as_mut() else {
            return Err(WallpaperError::RendererBusy);
        };
        // Once the daemon confirms the managed contract, even a denied
        // claim must not trigger an unconditional signal on drop.
        instance.disarm_signals();
        let owned = client
            .manage(ManagedRequest::Claim { expected: state })
            .await
            .map_err(|_| WallpaperError::RendererBusy)?;
        self.managed = Some(owned);
        Ok(owned)
    }

    /// Preflight before another renderer starts. A missing daemon is fine.
    /// The later conditional operation checks the exact state again.
    pub(crate) async fn check_handoff(&mut self) -> Result<(), WallpaperError> {
        validate_runtime_socket_path(&self.socket)?;
        self.forget_exited();
        if self.instance.is_none() {
            match self.probe().ping_peer().await {
                Ok((peer, _)) => self.instance = Some(RendererInstance::attached(peer)),
                Err(IpcError::Io(err)) if missing_socket(&err) => return Ok(()),
                Err(_) => return Err(WallpaperError::RendererBusy),
            }
        }
        if let Err(error) = self.acquire().await {
            if self.managed.is_none() && self.active.is_none() {
                self.forget();
            }
            return Err(error);
        }
        Ok(())
    }

    /// Live controls target only our committed media. In particular an old
    /// Shell event cannot pause a replacement using the same socket.
    pub(in crate::wallpaper_engine::wallpaperd_client) async fn can_control(&self) -> bool {
        let (Some(active), Some(known), Some(_)) = (&self.active, self.managed, &self.instance)
        else {
            return false;
        };
        if known.installed.is_none()
            || known.pending()
            || validate_runtime_socket_path(&self.socket).is_err()
        {
            return false;
        }
        let client = self.probe();
        if client.manage(ManagedRequest::Inspect).await.ok() != Some(known) {
            return false;
        }
        let Ok(status) = client.status().await else {
            return false;
        };
        let mut playing = false;
        for output in &status.outputs {
            let Some(path) = output.active_path.as_deref() else {
                continue;
            };
            if active.pid != status.pid
                || active.video_path != Path::new(path)
                || active
                    .output_name
                    .as_ref()
                    .is_some_and(|name| name != &output.name)
            {
                return false;
            }
            playing = true;
        }
        playing
    }

    async fn retire(&self) -> bool {
        let (Some(expected), Some(instance)) = (self.managed, &self.instance) else {
            return false;
        };
        if expected.pending() || validate_runtime_socket_path(&self.socket).is_err() {
            return false;
        }
        let peer = instance.peer();
        if !peer.exited() {
            let client = self.probe();
            let receipt = client.manage(ManagedRequest::Retire { expected }).await;
            if matches!(receipt, Err(IpcError::DaemonError(_))) {
                return false;
            }
            // The response only acknowledges the request. Wait for real
            // teardown before handing the layer to another renderer.
            let until = Instant::now() + WALLPAPERD_SHUTDOWN_TIMEOUT;
            while !peer.exited() && Instant::now() < until {
                sleep(Duration::from_millis(15)).await;
            }
        }
        peer.exited()
    }

    async fn absent(&self) -> bool {
        // An unbound read-only probe catches a different server that took
        // over the socket while the old daemon was shutting down.
        let client = WallpaperdClient::new(&self.socket).with_timeout(WALLPAPERD_PROBE_TIMEOUT);
        matches!(client.ping_peer().await, Err(IpcError::Io(err)) if missing_socket(&err))
    }

    pub(crate) async fn shutdown(&mut self, replacing: bool) -> bool {
        self.forget_exited();
        if self.instance.is_none() {
            return !replacing
                || (validate_runtime_socket_path(&self.socket).is_ok() && self.absent().await);
        }
        let retired = timeout(WALLPAPERD_SHUTDOWN_TIMEOUT, self.retire())
            .await
            .unwrap_or(false);
        if retired || !replacing {
            self.forget();
        }
        retired && (!replacing || self.absent().await)
    }
}
