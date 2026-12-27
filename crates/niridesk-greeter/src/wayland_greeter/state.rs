//! `GreeterState` struct, fail-closed `Drop`, surface binding, battery polling, and per-output
//! SHM rendering methods for `wayland_greeter`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::load_wallpaper_pixbuf;
use niridesk_lock::security::SecretPasswordBuffer;
use niridesk_lock::state_loader::ClockSnapshot;
use niridesk_lock::xkb::XkbKeyboardState;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};
use wayland_client::{Proxy, QueueHandle};
use wayland_client::protocol::{
    wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;

use super::input_actions::{compute_auth_visual_state, compute_pam_banner};
use super::shm_surface::{
    ActivePamChallenge, BATTERY_POLL_INTERVAL, GreeterOutputSurface,
    POWER_CONFIRM_TIMEOUT, SHAKE_DURATION, ShellSurfaceRole, ShmBufferSlot, WorkerCmd,
    select_free_buffer_slot,
};
use crate::power::PowerAction;
use crate::power_badge::{BatteryStatus, probe_battery_status};
use crate::renderer::{
    GreeterBackdropCache, GreeterFocus, GreeterFrameParams, GreeterHitMap, HoveredTarget,
    render_greeter_into_shm_buffer,
};
use crate::session::{DesktopSession, LoginUser};

pub(super) struct GreeterState {
    pub(super) theme: ResolvedTheme,
    pub(super) wallpaper_path: Option<PathBuf>,
    pub(super) decoded_wallpaper: Option<Option<gdk_pixbuf::Pixbuf>>,
    pub(super) locale: UiLocale,

    pub(super) users: Vec<LoginUser>,
    pub(super) active_user_idx: usize,
    pub(super) username_text: String,
    pub(super) sessions: Vec<DesktopSession>,
    pub(super) active_session_idx: usize,

    pub(super) compositor: Option<wl_compositor::WlCompositor>,
    pub(super) shm: Option<wl_shm::WlShm>,
    pub(super) seat: Option<wl_seat::WlSeat>,
    pub(super) seat_global_name: Option<u32>,
    pub(super) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(super) pointer: Option<wl_pointer::WlPointer>,
    pub(super) cursor_shape_mgr: Option<WpCursorShapeManagerV1>,
    pub(super) cursor_shape_dev: Option<WpCursorShapeDeviceV1>,
    pub(super) layer_shell: Option<ZwlrLayerShellV1>,
    pub(super) xdg_wm_base: Option<XdgWmBase>,
    pub(super) fractional_manager: Option<WpFractionalScaleManagerV1>,
    pub(super) viewporter: Option<WpViewporter>,

    pub(super) pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(super) startup_bound: bool,
    pub(super) outputs: HashMap<u32, GreeterOutputSurface>,

    pub(super) xkb: XkbKeyboardState,
    pub(super) password: SecretPasswordBuffer,
    pub(super) focus: GreeterFocus,
    pub(super) active_challenge: Option<ActivePamChallenge>,
    pub(super) caps_lock_active: bool,
    pub(super) active_layout_short: Option<String>,
    pub(super) battery_status: Option<BatteryStatus>,
    pub(super) last_battery_poll: Instant,
    pub(super) repeat_rate_hz: i32,
    pub(super) repeat_delay_ms: i32,
    pub(super) held_backspace_key: Option<u32>,
    pub(super) held_backspace_since: Option<Instant>,
    pub(super) last_backspace_repeat: Option<Instant>,

    pub(super) pointer_output: Option<u32>,
    pub(super) pointer_logical_pos: (f64, f64),
    pub(super) pointer_enter_serial: u32,
    pub(super) hovered: Option<HoveredTarget>,
    pub(super) last_cursor_shape: Option<Shape>,

    pub(super) verifying: bool,
    pub(super) starting_session: bool,
    pub(super) verifying_started: Option<Instant>,
    pub(super) verifying_char_count: usize,
    pub(super) failed_attempts: u32,
    pub(super) error_started: Option<Instant>,
    pub(super) error_detail: Option<String>,
    pub(super) pending_power_confirm: Option<(PowerAction, Instant)>,

    pub(super) session_started_cleanly: bool,
    pub(super) closed_by_compositor: bool,
    pub(super) start_instant: Instant,
    pub(super) needs_redraw: bool,

    pub(super) worker_tx: mpsc::Sender<WorkerCmd>,
}

impl Drop for GreeterState {
    fn drop(&mut self) {
        self.password.clear();
        let _ = self.worker_tx.send(WorkerCmd::Stop);
        self.decoded_wallpaper = None;
        for (_, mut out) in self.outputs.drain() {
            out.destroy_proxies();
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
        }
        if let Some(dev) = self.cursor_shape_dev.take() {
            dev.destroy();
        }
        if let Some(ptr) = self.pointer.take()
            && Proxy::version(&ptr) >= 3
        {
            ptr.release();
        }
        if let Some(kbd) = self.keyboard.take()
            && Proxy::version(&kbd) >= 3
        {
            kbd.release();
        }
    }
}

fn select_active_session(sessions: &[DesktopSession], active_idx: usize) -> &DesktopSession {
    static FALLBACK: std::sync::LazyLock<DesktopSession> =
        std::sync::LazyLock::new(DesktopSession::default_niri);
    sessions
        .get(active_idx.min(sessions.len().saturating_sub(1)))
        .unwrap_or(&FALLBACK)
}

impl GreeterState {
    pub(super) fn active_session(&self) -> &DesktopSession {
        select_active_session(&self.sessions, self.active_session_idx)
    }

    pub(super) fn bind_layer_surface_for_output(
        &mut self,
        output_name: u32,
        output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&output_name) {
            return;
        }
        let (Some(comp), Some(layer_shell)) = (&self.compositor, &self.layer_shell) else {
            self.pending_outputs.push((output_name, output));
            return;
        };

        let wl_surface = comp.create_surface(qh, ());
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, output_name));

        let layer_surface = layer_shell.get_layer_surface(
            &wl_surface,
            Some(&output),
            Layer::Overlay,
            "niridesk-greeter".to_string(),
            qh,
            output_name,
        );
        layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        wl_surface.commit();

        self.outputs.insert(
            output_name,
            GreeterOutputSurface {
                wl_surface,
                role: ShellSurfaceRole::Layer {
                    output,
                    layer_surface,
                },
                viewport,
                fractional_scale,
                logical_width: 0,
                logical_height: 0,
                buffer_scale_int: 1,
                preferred_scale_120: None,
                configured: false,
                deferred_redraw: false,
                slots: [None, None, None],
                backdrop: None,
                last_hit_map: GreeterHitMap::default(),
                proxies_destroyed: false,
            },
        );
    }

    pub(super) fn bind_xdg_fallback_surface(&mut self, qh: &QueueHandle<Self>) -> bool {
        let (Some(comp), Some(wm_base)) = (&self.compositor, &self.xdg_wm_base) else {
            return false;
        };
        let wl_surface = comp.create_surface(qh, ());
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, 0));

        let xdg_surface = wm_base.get_xdg_surface(&wl_surface, qh, 0);
        let xdg_toplevel = xdg_surface.get_toplevel(qh, 0);
        xdg_toplevel.set_app_id("niridesk-greeter".to_string());
        xdg_toplevel.set_title("NiriDesk".to_string());
        xdg_toplevel.set_fullscreen(None);
        wl_surface.commit();

        self.outputs.insert(
            0,
            GreeterOutputSurface {
                wl_surface,
                role: ShellSurfaceRole::Xdg {
                    xdg_surface,
                    xdg_toplevel,
                    pending_width: 1920,
                    pending_height: 1080,
                },
                viewport,
                fractional_scale,
                logical_width: 1920,
                logical_height: 1080,
                buffer_scale_int: 1,
                preferred_scale_120: None,
                configured: false,
                deferred_redraw: false,
                slots: [None, None, None],
                backdrop: None,
                last_hit_map: GreeterHitMap::default(),
                proxies_destroyed: false,
            },
        );
        true
    }

    pub(super) fn is_animating(&self, now: Instant) -> bool {
        if self.verifying || self.starting_session {
            return !self.theme.reduced_motion;
        }
        if let Some(err_t0) = self.error_started
            && now.saturating_duration_since(err_t0) < SHAKE_DURATION
            && !self.theme.reduced_motion
        {
            return true;
        }
        false
    }

    pub(super) fn active_power_confirm(&self, now: Instant) -> Option<PowerAction> {
        let (action, armed_at) = self.pending_power_confirm?;
        if now.saturating_duration_since(armed_at) < POWER_CONFIRM_TIMEOUT {
            Some(action)
        } else {
            None
        }
    }

    pub(super) fn refresh_battery_with<F>(&mut self, now: Instant, probe: F) -> bool
    where
        F: FnOnce() -> Option<BatteryStatus>,
    {
        if now.saturating_duration_since(self.last_battery_poll) < BATTERY_POLL_INTERVAL {
            return false;
        }
        self.last_battery_poll = now;
        let next = probe();
        if next != self.battery_status {
            self.battery_status = next;
            self.needs_redraw = true;
            true
        } else {
            false
        }
    }

    pub(super) fn refresh_battery_if_due(&mut self, now: Instant) -> bool {
        self.refresh_battery_with(now, probe_battery_status)
    }

    pub(super) fn render_all_configured_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let now = Instant::now();
        if self.active_power_confirm(now).is_none() {
            self.pending_power_confirm = None;
        }
        let clock = ClockSnapshot::now_for_locale(self.locale);
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for name in keys {
            self.render_single_output(name, &shm, qh, &clock, now);
        }
        self.needs_redraw = false;
    }

    pub(super) fn render_single_output(
        &mut self,
        output_name: u32,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        clock: &ClockSnapshot,
        now: Instant,
    ) {
        let (phys_w, phys_h, scale_factor, needs_backdrop) = {
            let Some(out) = self.outputs.get(&output_name) else {
                return;
            };
            if !out.configured || out.logical_width == 0 || out.logical_height == 0 {
                return;
            }
            let (pw, ph, sf) = out.physical_dimensions();
            let rebuild = out
                .backdrop
                .as_ref()
                .is_none_or(|b| b.dimensions() != (pw, ph));
            (pw, ph, sf, rebuild)
        };

        if needs_backdrop {
            if self.decoded_wallpaper.is_none() {
                let pb = self
                    .wallpaper_path
                    .as_deref()
                    .and_then(|p| load_wallpaper_pixbuf(p).ok());
                self.decoded_wallpaper = Some(pb);
            }
            let shared_pb = self.decoded_wallpaper.as_ref().and_then(|o| o.as_ref());
            match GreeterBackdropCache::build_with_pixbuf(
                phys_w,
                phys_h,
                scale_factor,
                &self.theme,
                shared_pb,
            ) {
                Ok(cache) => {
                    if let Some(out) = self.outputs.get_mut(&output_name) {
                        out.backdrop = Some(cache);
                    }
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to build greeter backdrop");
                    return;
                }
            }
        }

        let chosen_idx = {
            let Some(out) = self.outputs.get_mut(&output_name) else {
                return;
            };
            match select_free_buffer_slot(&out.slots) {
                Some(idx) => {
                    out.deferred_redraw = false;
                    idx
                }
                None => {
                    out.deferred_redraw = true;
                    self.needs_redraw = true;
                    return;
                }
            }
        };

        {
            let Some(out) = self.outputs.get_mut(&output_name) else {
                return;
            };
            let needs_alloc = out.slots[chosen_idx]
                .as_ref()
                .is_none_or(|s| s.width != phys_w || s.height != phys_h);
            if needs_alloc {
                match ShmBufferSlot::allocate(shm, qh, output_name, chosen_idx, phys_w, phys_h) {
                    Ok(slot) => out.slots[chosen_idx] = Some(slot),
                    Err(err) => {
                        tracing::error!(error = %err, "failed to allocate Wayland SHM greeter buffer");
                        return;
                    }
                }
            }
        }

        let session = select_active_session(&self.sessions, self.active_session_idx);
        let session_name = session.name.as_str();
        let session_kind = session.kind;
        let auth_visual = compute_auth_visual_state(
            now,
            &self.theme,
            self.starting_session,
            self.verifying,
            self.verifying_started,
            self.verifying_char_count,
            self.active_challenge.as_ref(),
            self.error_started,
            self.failed_attempts,
            self.error_detail.as_deref(),
            &self.password,
            self.start_instant,
        );
        let pam_banner = compute_pam_banner(self.active_challenge.as_ref());
        let pending_power = self.pending_power_confirm.and_then(|(action, armed_at)| {
            (now.saturating_duration_since(armed_at) < POWER_CONFIRM_TIMEOUT).then_some(action)
        });
        let multiple_users = self.users.len() > 1;
        let multiple_sessions = self.sessions.len() > 1;

        let params = GreeterFrameParams {
            theme: &self.theme,
            username: &self.username_text,
            multiple_users,
            session_name,
            session_kind,
            multiple_sessions,
            clock,
            focus: self.focus,
            auth_state: auth_visual,
            pam_banner,
            pending_power_confirm: pending_power,
            hovered: self.hovered,
            caps_lock_active: self.caps_lock_active,
            layout_short_name: self.active_layout_short.as_deref(),
            battery: self.battery_status,
            scale_factor,
            locale: self.locale,
        };

        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };
        let (Some(backdrop), Some(slot)) = (&out.backdrop, &mut out.slots[chosen_idx]) else {
            return;
        };

        match render_greeter_into_shm_buffer(slot.as_mut_slice(), backdrop, &params) {
            Ok(hit_map) => out.last_hit_map = hit_map,
            Err(err) => {
                tracing::error!(error = %err, "failed to paint greeter SHM buffer");
                return;
            }
        }

        if let Some(vp) = &out.viewport {
            vp.set_destination(out.logical_width as i32, out.logical_height as i32);
            out.wl_surface.set_buffer_scale(1);
        } else {
            out.wl_surface
                .set_buffer_scale(out.buffer_scale_int.clamp(1, 4));
        }

        slot.busy = true;
        out.wl_surface.attach(Some(&slot.buffer), 0, 0);
        out.wl_surface.damage_buffer(0, 0, phys_w, phys_h);
        out.wl_surface.commit();
    }

}
