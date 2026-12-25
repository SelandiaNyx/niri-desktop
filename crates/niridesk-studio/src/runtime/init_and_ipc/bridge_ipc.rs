//! Synchronous full-hydration entrypoint, Tokio-to-GLib `spawn_on_main` bridge,
//! primary output helper, and fire-and-forget `niridesk-shell.sock` IPC sender.
//!
//! - **Owns**: [`StudioRuntime::initialize`],
//!   [`StudioRuntime::resolve_primary_output`],
//!   [`StudioRuntime::build_hydration_future`], [`StudioRuntime::spawn_on_main`],
//!   and [`StudioRuntime::send_daemon_ipc`].
//! - **Does NOT own**: Fast baseline construction (`fast_init.rs`), domain probe
//!   implementations (`hydrate.rs`), or theme file persistence (`sync_persist.rs`).
//! - **Safety & Timeout**: `send_daemon_ipc` is a no-op in `read_only_mode` and
//!   enforces a `500ms` timeout; `spawn_on_main` uses a oneshot channel so Tokio
//!   worker futures never touch GTK objects off the main thread.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, IpcClient};
use niridesk_sys::NiriOutput;

use crate::runtime::hydrate::{hydrate_all_domains_async, primary_niri_output};

use super::{StudioInitialData, StudioRuntime};

impl StudioRuntime {
    /// Construct the runtime AND complete full system hydration (used by `--self-test` and
    /// `--render-screenshots` so every domain renders live hardware, wallpaper, and audit data).
    pub fn initialize(read_only_mode: bool) -> (Self, StudioInitialData) {
        let (runtime, fast) = Self::initialize_fast(read_only_mode);
        let fut = runtime.build_hydration_future(fast);
        let hydrated = runtime.tokio_rt.block_on(fut);

        if let Some(scale) = primary_niri_output(
            &hydrated.niri_outputs,
            hydrated.primary_output_name.as_deref(),
        )
        .and_then(|o| o.logical.as_ref().map(|l| l.scale))
        .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
        {
            runtime.theme_state.borrow_mut().output_scale = scale;
        }
        (runtime, hydrated)
    }

    /// Resolve the focused/active primary output before falling back to alphabetical `first()`.
    pub fn resolve_primary_output<'a>(
        outputs: &'a [NiriOutput],
        preferred_name: Option<&str>,
    ) -> Option<&'a NiriOutput> {
        primary_niri_output(outputs, preferred_name)
    }

    /// Build a `Send + 'static` future that probes all async D-Bus, IPC, PipeWire, `/proc`,
    /// Steam Workshop `431960`, systemd, and 7-Layer Health Audit backends concurrently off the UI thread.
    pub fn build_hydration_future(
        &self,
        baseline: StudioInitialData,
    ) -> impl Future<Output = StudioInitialData> + Send + 'static {
        let socket_path = self.socket_path.clone();
        let niri = self.niri.clone();
        let audio = self.audio.clone();
        let brightness = self.brightness.clone();
        let hw_monitor = Arc::clone(&self.hw_monitor);
        let proc_sampler = Arc::clone(&self.process_sampler);
        let niri_root = self.niri_root_config.clone();
        let snap_mgr = self.snapshot_mgr.clone();

        async move {
            hydrate_all_domains_async(
                baseline,
                &socket_path,
                niri.as_ref(),
                &audio,
                &brightness,
                &hw_monitor,
                &proc_sampler,
                &niri_root,
                &snap_mgr,
            )
            .await
        }
    }

    /// Spawn a background Tokio future and deliver its result onto the GTK main thread.
    pub fn spawn_on_main<T, Fut, F>(&self, fut: Fut, on_done: F)
    where
        T: Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
        F: FnOnce(T) + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<T>();
        self.tokio_rt.spawn(async move {
            let out = fut.await;
            let _ = tx.send(out);
        });
        glib::MainContext::default().spawn_local(async move {
            if let Ok(val) = rx.await {
                on_done(val);
            }
        });
    }

    /// Send a fire-and-forget IPC request to `niridesk-shell.sock` (skipped in `read_only_mode`).
    pub fn send_daemon_ipc(&self, request: DaemonRequest) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        self.tokio_rt.spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, request),
            )
            .await;
        });
    }
}
