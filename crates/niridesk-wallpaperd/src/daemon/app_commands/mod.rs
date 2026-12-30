//! `DaemonApp` state struct, layer-surface binding, output management, and IPC command router.
//!
//! - **Submodules**:
//!   - `mod.rs`: `DaemonApp` lifecycle, output binding/teardown, and IPC command routing.
//!   - `standalone.rs`: Global hotplug template and standalone image validation.
//!   - `media_load.rs`: Media path / `hwdec` / crossfade validation and static/video loading
//!     (preserves all 4 EGL/`libmpv` `// SAFETY:` proofs).
//!   - `controls.rs`: Display option clamping (`align_x`/`align_y`/`zoom`) and playback/layer IPC.
//!   - `tests.rs`: Focused unit tests for display clamping, media path, and `hwdec` validation.

mod controls;
pub(super) mod media_load;
mod standalone;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fs::File;
use std::sync::Arc;

use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};
use tokio::sync::broadcast;
use wayland_client::protocol::{wl_compositor, wl_output};
use wayland_client::{Proxy, QueueHandle};

use super::{DaemonConfig, WaylandOutputState};
use crate::crossfade::CrossfadeState;
use crate::fit::{FitDisplayOptions, LAYER_SHELL_NAMESPACE, WallpaperFitMode};
use crate::ipc::{
    DaemonStatus, IpcRequest, IpcResponse, OutputStatus, WallpaperEvent, normalize_output_target,
};
use crate::renderer::EglState;

pub(super) struct DaemonApp {
    pub(super) config: DaemonConfig,
    pub(super) egl: EglState,
    pub(super) wakeup_write: Arc<File>,
    pub(super) event_tx: broadcast::Sender<WallpaperEvent>,

    pub(super) compositor: Option<wl_compositor::WlCompositor>,
    pub(super) layer_shell: Option<ZwlrLayerShellV1>,
    pub(super) fractional_manager: Option<WpFractionalScaleManagerV1>,
    pub(super) viewporter: Option<WpViewporter>,

    pub(super) pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(super) globals_discovered: bool,
    pub(super) outputs: HashMap<u32, WaylandOutputState>,

    /// Standalone global media only. A managed owner must confirm new
    /// monitors before any decoder may reopen the path for them.
    pub(super) default_media: Option<standalone::Template>,
    pub(super) managed: Option<super::managed::Session>,
    pub(super) pending: Option<super::managed::Pending>,
    pub(super) should_shutdown: bool,
}

impl WaylandOutputState {
    /// A first installation can reach EGL swap before another output fails.
    /// Erase the speculative buffer, then follow the layer-shell remap
    /// handshake so a later retry waits for a fresh configure.
    pub(in crate::daemon) fn withdraw_candidate(&mut self) {
        self.configured = false;
        self.wl_surface.attach(None, 0, 0);
        self.wl_surface.commit();
        self.layer_surface
            .set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        self.layer_surface.set_size(0, 0);
        self.layer_surface.set_exclusive_zone(-1);
        self.layer_surface
            .set_keyboard_interactivity(KeyboardInteractivity::None);
        self.wl_surface.commit();
    }
}

impl DaemonApp {
    pub(super) fn new(
        mut config: DaemonConfig,
        egl: EglState,
        wakeup_write: Arc<File>,
        event_tx: broadcast::Sender<WallpaperEvent>,
    ) -> Self {
        let default_media = config
            .initial_wallpaper
            .clone()
            .map(standalone::Template::new);
        Self {
            managed: config
                .managed_parent
                .take()
                .map(super::managed::Session::new),
            pending: None,
            config,
            egl,
            wakeup_write,
            event_tx,
            compositor: None,
            layer_shell: None,
            fractional_manager: None,
            viewporter: None,
            pending_outputs: Vec::new(),
            globals_discovered: false,
            outputs: HashMap::new(),
            default_media,
            should_shutdown: false,
        }
    }

    pub(super) fn bind_layer_surface_for_output(
        &mut self,
        global_name: u32,
        wl_output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&global_name) {
            return;
        }
        let (Some(comp), Some(layer_shell)) = (&self.compositor, &self.layer_shell) else {
            self.pending_outputs.push((global_name, wl_output));
            return;
        };

        let wl_surface = comp.create_surface(qh, ());
        // Empty input region so wallpaper never intercepts desktop pointer clicks.
        let empty_region = comp.create_region(qh, ());
        wl_surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, global_name));

        let layer = self.config.default_layer;
        let layer_surface = layer_shell.get_layer_surface(
            &wl_surface,
            Some(&wl_output),
            crate::fit::to_wlr_layer(layer),
            LAYER_SHELL_NAMESPACE.to_string(),
            qh,
            global_name,
        );
        layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        wl_surface.commit();

        let has_default = self.default_media.is_some();
        self.outputs.insert(
            global_name,
            WaylandOutputState {
                output_name: format!("output-{global_name}"),
                named: false,
                wl_output,
                wl_surface,
                layer_surface,
                viewport,
                fractional_scale,
                frames: Default::default(),
                logical_width: 0,
                logical_height: 0,
                integer_scale: 1,
                preferred_scale_120: None,
                configured: false,
                announced: false,
                closed: false,
                layer,
                display: FitDisplayOptions::default(),
                active_path: None,
                fallback_image: None,
                media_kind: None,
                media_dims: None,
                effective_fit_mode: WallpaperFitMode::Contain,
                paused: false,
                muted: false,
                volume: 100,
                speed: 1.0,
                finite_playback: false,
                at_eof: false,
                requested_hwdec: self.config.default_hwdec.clone(),
                crossfade: CrossfadeState::new(),
                renderer: None,
                mpv: None,
                needs_redraw: false,
                pending_initial_load: has_default,
                color_sampled_for_current: false,
            },
        );
    }

    pub(super) fn flush_pending_outputs(&mut self, qh: &QueueHandle<Self>) {
        if self.compositor.is_none() || self.layer_shell.is_none() {
            return;
        }
        // After the first complete registry roundtrip, an absent optional
        // viewporter must not leave future hotplug events queued forever.
        self.globals_discovered = true;
        let queued = std::mem::take(&mut self.pending_outputs);
        for (name, out) in queued {
            self.bind_layer_surface_for_output(name, out, qh);
        }
    }

    pub(super) fn remove_output(&mut self, global_name: u32) {
        self.cancel_for_output(global_name);
        self.disarm_audio(global_name);
        if let Some(index) = self
            .pending_outputs
            .iter()
            .position(|(key, _)| *key == global_name)
        {
            let (_, output) = self.pending_outputs.swap_remove(index);
            if output.version() >= 3 {
                output.release();
            }
        }
        if let Some(mut out) = self.outputs.remove(&global_name) {
            let name = out.output_name.clone();
            out.teardown(&mut self.egl);
            let _ = self
                .event_tx
                .send(WallpaperEvent::OutputRemoved { output: name });
        }
        self.retire_empty_orphan();
    }

    pub(super) fn matching_output_keys(&self, target: Option<&str>) -> Vec<u32> {
        let norm = normalize_output_target(target);
        match norm {
            None => self.outputs.keys().copied().collect(),
            Some(wanted) => self
                .outputs
                .iter()
                .filter(|(_, o)| o.output_name.eq_ignore_ascii_case(&wanted))
                .map(|(&k, _)| k)
                .collect(),
        }
    }

    pub(super) fn handle_ipc_command(
        &mut self,
        req: IpcRequest,
        caller: Option<&niridesk_ipc::renderer::RendererPeer>,
    ) -> IpcResponse {
        // The pidfd and a new claim may wake this queue in the same turn.
        // Retire old media before testing the caller against the new role.
        self.check_owner_exit();
        if self.should_shutdown || !self.allow_command(&req, caller) {
            return super::managed::refused();
        }
        match req {
            IpcRequest::Ping => IpcResponse::Pong {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::Status => IpcResponse::Status(self.build_status(caller)),
            IpcRequest::Shutdown => {
                self.should_shutdown = true;
                let _ = self.event_tx.send(WallpaperEvent::ShuttingDown);
                IpcResponse::Ok {
                    message: "shutting down".to_string(),
                }
            }
            IpcRequest::Load(load) => self.handle_load(load),
            IpcRequest::SetPaused { paused, output } => {
                self.handle_set_paused(paused, output.as_deref())
            }
            IpcRequest::SetAudio {
                muted,
                volume,
                output,
            } => self.handle_set_audio(muted, volume, output.as_deref()),
            IpcRequest::SetSpeed { speed, output } => {
                self.handle_set_speed(speed, output.as_deref())
            }
            IpcRequest::SetFitMode(fit_req) => self.handle_set_fit_mode(fit_req),
            IpcRequest::SetLayer { layer, output } => {
                self.handle_set_layer(layer, output.as_deref())
            }
            IpcRequest::Managed { request } => self.manage(request, caller),
            IpcRequest::Subscribe => IpcResponse::Subscribed,
        }
    }

    fn build_status(&self, caller: Option<&niridesk_ipc::renderer::RendererPeer>) -> DaemonStatus {
        let mut outputs: Vec<OutputStatus> = self
            .outputs
            .iter()
            .map(|(&key, output)| {
                let mut status = self
                    .installed_status(key, caller)
                    .unwrap_or_else(|| output.to_status());
                if self.managed.is_some() && !output.named {
                    // Keep the generated fallback label for local bookkeeping.
                    // A managed client must see no selectable identity here.
                    status.name.clear();
                }
                status
            })
            .collect();
        outputs.sort_by(|a, b| a.name.cmp(&b.name));
        DaemonStatus {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            socket_path: self.config.socket_path.display().to_string(),
            headless: false,
            default_hwdec: self.config.default_hwdec.clone(),
            default_layer: self.config.default_layer,
            crossfade_ms: self.config.default_crossfade_ms,
            outputs,
        }
    }
}
