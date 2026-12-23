//! `LockerState` struct, fail-closed `Drop`, lock-surface binding, rendering, PAM submission,
//! media action dispatch, and keyboard/pointer state methods for `wayland_locker`.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_wayland::official::ext_session_lock_v1::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::ExtSessionLockV1,
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use wayland_client::protocol::{wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm};
use wayland_client::QueueHandle;

use super::shm_surface::{
    ERROR_BANNER_DURATION, LockedOutputSurface, PamResultMsg, SHAKE_DURATION, ShmBufferSlot,
    ZeroizeVecOnDrop, select_free_buffer_slot,
};
use crate::media_status::{
    LockStatusSnapshot, LockStatusWorker, MediaControlAction,
};
use crate::renderer::{
    AuthVisualState, BackdropCache, LockFrameExtras, LockFrameParams, load_wallpaper_pixbuf,
    render_into_shm_buffer_full,
    sanitize_pam_error_message,
};
use crate::security::{SecretPasswordBuffer, authenticate_current_user};
use crate::state_loader::ClockSnapshot;
use crate::xkb::{KeyPressAction, XkbKeyboardState};

pub(super) struct LockerState {
    pub(super) theme: ResolvedTheme,
    pub(super) wallpaper_path: Option<PathBuf>,
    pub(super) decoded_wallpaper: Option<Option<gdk_pixbuf::Pixbuf>>,
    pub(super) username: String,
    pub(super) locale: UiLocale,

    pub(super) compositor: Option<wl_compositor::WlCompositor>,
    pub(super) shm: Option<wl_shm::WlShm>,
    pub(super) seat: Option<wl_seat::WlSeat>,
    pub(super) seat_global_name: Option<u32>,
    pub(super) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(super) pointer: Option<wl_pointer::WlPointer>,
    pub(super) pointer_output: Option<u32>,
    pub(super) pointer_logical_pos: (f64, f64),
    pub(super) hovered_media_btn: Option<MediaControlAction>,
    pub(super) lock_manager: Option<ExtSessionLockManagerV1>,
    pub(super) fractional_manager: Option<WpFractionalScaleManagerV1>,
    pub(super) viewporter: Option<WpViewporter>,

    pub(super) session_lock: Option<ExtSessionLockV1>,
    pub(super) pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(super) outputs: HashMap<u32, LockedOutputSurface>,

    pub(super) xkb: XkbKeyboardState,
    pub(super) password: SecretPasswordBuffer,
    pub(super) caps_lock_active: bool,
    pub(super) active_layout_short: Option<String>,
    pub(super) repeat_rate_hz: i32,
    pub(super) repeat_delay_ms: i32,
    pub(super) held_backspace_key: Option<u32>,
    pub(super) held_backspace_since: Option<Instant>,
    pub(super) last_backspace_repeat: Option<Instant>,

    pub(super) is_locked: bool,
    pub(super) lock_finished: bool,
    pub(super) unlocked_cleanly: bool,
    pub(super) verifying: bool,
    pub(super) verifying_started: Option<Instant>,
    pub(super) verifying_char_count: usize,
    pub(super) failed_attempts: u32,
    pub(super) error_started: Option<Instant>,
    pub(super) last_error_message: Option<String>,
    pub(super) start_instant: Instant,
    pub(super) needs_redraw: bool,

    pub(super) hide_media: bool,
    pub(super) status_snapshot: LockStatusSnapshot,
    pub(super) status_worker: Option<LockStatusWorker>,
    pub(super) pam_tx: mpsc::Sender<PamResultMsg>,
    pub(super) pam_wakeup_write: Arc<OwnedFd>,
}

impl Drop for LockerState {
    fn drop(&mut self) {
        self.password.clear();
        self.decoded_wallpaper = None;
        for (_, out) in self.outputs.drain() {
            drop(out);
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if wayland_client::Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
        }
        if let Some(kbd) = self.keyboard.take()
            && wayland_client::Proxy::version(&kbd) >= 3
        {
            kbd.release();
        }
        if let Some(ptr) = self.pointer.take()
            && wayland_client::Proxy::version(&ptr) >= 3
        {
            ptr.release();
        }
        // Drop status worker before tearing down wakeup pipe refcounts.
        self.status_worker = None;
        if let Some(lock) = self.session_lock.take() {
            // Security invariant: NEVER call `unlock_and_destroy` on Drop/abort when PAM did not
            // authenticate; `destroy()` keeps the compositor session locked until re-locked/reaped.
            lock.destroy();
        }
    }
}


impl LockerState {
    pub(super) fn bind_lock_surface_for_output(
        &mut self,
        output_name: u32,
        output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&output_name) {
            return;
        }
        let (Some(comp), Some(session_lock)) = (&self.compositor, &self.session_lock) else {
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

        // Note per `ext-session-lock-v1`: NEVER commit `wl_surface` before `ack_configure`!
        let lock_surface = session_lock.get_lock_surface(&wl_surface, &output, qh, output_name);

        self.outputs.insert(
            output_name,
            LockedOutputSurface {
                output,
                wl_surface,
                lock_surface,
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
                media_hit_targets: None,
                proxies_destroyed: false,
            },
        );
    }

    pub(super) fn current_auth_visual_state(&self, now: Instant) -> AuthVisualState {
        if self.verifying {
            let phase = if self.theme.reduced_motion {
                0.5
            } else {
                self.verifying_started
                    .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                    .unwrap_or(0.0)
                    .fract()
            };
            return AuthVisualState::Verifying {
                char_count: self.verifying_char_count,
                spinner_phase: phase,
            };
        }

        if let Some(err_t0) = self.error_started {
            let elapsed = now.saturating_duration_since(err_t0);
            if elapsed < ERROR_BANNER_DURATION {
                let shake = crate::renderer::error_shake_offset_px(
                    elapsed.as_secs_f64(),
                    SHAKE_DURATION.as_secs_f64(),
                    self.theme.reduced_motion,
                );
                return AuthVisualState::Error {
                    failed_attempts: self.failed_attempts,
                    shake_offset_px: shake,
                };
            }
        }

        if !self.password.is_empty() {
            AuthVisualState::Typing {
                char_count: self.password.char_count(),
            }
        } else {
            let breath = if self.theme.reduced_motion {
                0.25
            } else {
                (now.saturating_duration_since(self.start_instant).as_secs_f64() / 3.8).fract()
            };
            AuthVisualState::Idle {
                breath_phase: breath,
            }
        }
    }

    pub(super) fn is_animating(&self, now: Instant) -> bool {
        if self.verifying {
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

    pub(super) fn render_all_configured_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let now = Instant::now();
        let clock = ClockSnapshot::now_for_locale(self.locale);
        let auth_visual = self.current_auth_visual_state(now);

        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for name in keys {
            self.render_single_output(name, &shm, qh, &clock, &auth_visual);
        }
        self.needs_redraw = false;
    }

    pub(super) fn render_single_output(
        &mut self,
        output_name: u32,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        clock: &ClockSnapshot,
        auth_visual: &AuthVisualState,
    ) {
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };
        if !out.configured || out.logical_width == 0 || out.logical_height == 0 {
            return;
        }

        let (phys_w, phys_h, scale_factor) = out.physical_dimensions();

        // Rebuild cached wallpaper backdrop only if physical output resolution changed,
        // sharing the decoded source `Pixbuf` across all configured outputs.
        let needs_backdrop = out
            .backdrop
            .as_ref()
            .is_none_or(|b| b.dimensions() != (phys_w, phys_h));
        if needs_backdrop {
            if self.decoded_wallpaper.is_none() {
                let pb = self
                    .wallpaper_path
                    .as_deref()
                    .and_then(|p| load_wallpaper_pixbuf(p).ok());
                self.decoded_wallpaper = Some(pb);
            }
            let shared_pb = self.decoded_wallpaper.as_ref().and_then(|o| o.as_ref());
            let Some(out) = self.outputs.get_mut(&output_name) else {
                return;
            };
            match BackdropCache::build_with_pixbuf(
                phys_w,
                phys_h,
                scale_factor,
                &self.theme,
                shared_pb,
            ) {
                Ok(cache) => out.backdrop = Some(cache),
                Err(err) => {
                    tracing::error!(error = %err, "failed to build lockscreen backdrop");
                    return;
                }
            }
        }
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };

        // Pick a free triple-buffer slot (`0`, `1`, or `2`). If all 3 buffers are still held by
        // the compositor, never overwrite/destroy busy slot 0; defer redraw until `wl_buffer.release`.
        let Some(chosen_idx) = select_free_buffer_slot(&out.slots) else {
            out.deferred_redraw = true;
            self.needs_redraw = true;
            return;
        };
        out.deferred_redraw = false;

        let needs_alloc = out.slots[chosen_idx]
            .as_ref()
            .is_none_or(|s| s.width != phys_w || s.height != phys_h);
        if needs_alloc {
            match ShmBufferSlot::allocate(shm, qh, output_name, chosen_idx, phys_w, phys_h) {
                Ok(slot) => out.slots[chosen_idx] = Some(slot),
                Err(err) => {
                    tracing::error!(error = %err, "failed to allocate Wayland SHM lock buffer");
                    return;
                }
            }
        }

        let (Some(backdrop), Some(slot)) = (&out.backdrop, &mut out.slots[chosen_idx]) else {
            return;
        };

        let params = LockFrameParams {
            theme: &self.theme,
            username: &self.username,
            clock,
            auth_state: auth_visual.clone(),
            caps_lock_active: self.caps_lock_active,
            layout_short_name: self.active_layout_short.as_deref(),
            scale_factor,
            locale: self.locale,
        };
        let active_media = if self.hide_media {
            None
        } else {
            self.status_snapshot.media.as_ref()
        };
        let extras = LockFrameExtras {
            battery: self.status_snapshot.battery.as_ref(),
            media: active_media,
            hovered_media_btn: if self.pointer_output == Some(output_name) {
                self.hovered_media_btn
            } else {
                None
            },
        };

        let targets = match render_into_shm_buffer_full(
            slot.as_mut_slice(),
            backdrop,
            &params,
            self.last_error_message.as_deref(),
            extras,
        ) {
            Ok(t) => t,
            Err(err) => {
                tracing::error!(error = %err, "failed to paint lockscreen SHM buffer");
                return;
            }
        };
        out.media_hit_targets = targets;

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

    pub(super) fn submit_password(&mut self) {
        if self.verifying || self.password.is_empty() {
            return;
        }
        let char_count = self.password.char_count();
        let mut secret_guard = ZeroizeVecOnDrop(self.password.take_secret_bytes());
        self.error_started = None;
        self.last_error_message = None;
        self.verifying = true;
        self.verifying_started = Some(Instant::now());
        self.verifying_char_count = char_count;
        self.needs_redraw = true;

        let tx = self.pam_tx.clone();
        let wake_fd = Arc::clone(&self.pam_wakeup_write);
        if let Err(err) = thread::Builder::new()
            .name("niridesk-lock-pam".to_string())
            .spawn(move || {
                let res = match authenticate_current_user(&mut secret_guard.0) {
                    Ok(()) => PamResultMsg::Authenticated,
                    Err(err) => PamResultMsg::Rejected(err),
                };
                drop(secret_guard);
                let _ = tx.send(res);
                let one = [1_u8];
                // SAFETY: `wake_fd` is ref-counted via `Arc<OwnedFd>` so it stays valid until after write.
                unsafe {
                    let _ = libc::write(wake_fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
                }
            })
        {
            // Recover immediately so a thread-spawn failure (e.g., EAGAIN / RLIMIT_NPROC) NEVER
            // leaves `self.verifying = true` forever (permanent lockscreen wedge). Note that
            // `secret_guard` was moved into the closure or dropped on `Err`; if spawn failed it
            // stays owned by this scope and is zeroized immediately on return.
            tracing::error!(error = %err, "failed to spawn PAM verification worker thread");
            self.recover_from_pam_spawn_failure(&err);
        }
    }

    /// Reset verifying state and surface a sanitized, single-language error when the PAM worker
    /// thread cannot be spawned so the user can retry unlocking without restarting the session.
    pub(super) fn recover_from_pam_spawn_failure(&mut self, err: &io::Error) {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        self.error_started = Some(Instant::now());
        let raw = format!("failed to spawn niridesk-lock-pam thread: {}", err.kind());
        self.last_error_message = sanitize_pam_error_message(self.locale, &raw);
        self.needs_redraw = true;
    }

    /// Apply a completed PAM worker result to `LockerState`, returning `true` when authenticated.
    pub(super) fn apply_pam_result(&mut self, msg: PamResultMsg) -> bool {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        match msg {
            PamResultMsg::Authenticated => {
                self.password.clear();
                self.last_error_message = None;
                true
            }
            PamResultMsg::Rejected(err) => {
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.error_started = Some(Instant::now());
                self.last_error_message =
                    sanitize_pam_error_message(self.locale, &err.to_string());
                self.needs_redraw = true;
                false
            }
        }
    }
}


impl LockerState {
    pub(super) fn sync_status_snapshot(&mut self) {
        let Some(worker) = self.status_worker.as_ref() else {
            return;
        };
        let next = worker.snapshot();
        if next != self.status_snapshot {
            self.status_snapshot = next;
            if self.status_snapshot.media.is_none() && self.hovered_media_btn.is_some() {
                self.hovered_media_btn = None;
            }
            self.needs_redraw = true;
        }
    }

    pub(super) fn hit_test_pointer_media_button(&self) -> Option<MediaControlAction> {
        if self.hide_media || self.status_snapshot.media.is_none() {
            return None;
        }
        let out_name = self.pointer_output?;
        let out = self.outputs.get(&out_name)?;
        let targets = out.media_hit_targets?;
        let (lx, ly) = self.pointer_logical_pos;
        let (px, py) = out.logical_to_physical_point(lx, ly);
        targets.hit_test(px, py)
    }

    pub(super) fn update_pointer_hover(&mut self) {
        let next = self.hit_test_pointer_media_button();
        if next != self.hovered_media_btn {
            self.hovered_media_btn = next;
            self.needs_redraw = true;
        }
    }

    pub(super) fn dispatch_media_action(&mut self, action: MediaControlAction) {
        if self.hide_media || self.verifying {
            return;
        }
        let target_bus = self
            .status_snapshot
            .media
            .as_ref()
            .map(|m| m.bus_name.clone());
        if let Some(worker) = self.status_worker.as_ref() {
            worker.send_media_command(action.to_media_command(), target_bus);
        }
    }

    pub(super) fn handle_global_remove(&mut self, name: u32) {
        self.pending_outputs.retain(|(n, _)| *n != name);
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            self.hovered_media_btn = None;
        }
        if let Some(removed) = self.outputs.remove(&name) {
            removed.destroy_all();
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
            self.pointer_output = None;
            self.hovered_media_btn = None;
            if let Some(kbd) = self.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
            if let Some(ptr) = self.pointer.take()
                && wayland_client::Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
        }
    }

    pub(super) fn handle_key_event(&mut self, key: u32, pressed: bool) {
        if !pressed {
            if self.held_backspace_key == Some(key) || self.xkb.is_backspace_key(key) {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
            }
            return;
        }
        if self.verifying {
            return;
        }

        // Hardware media keys (`XF86AudioPlay`/`Pause`/`Next`/`Prev`) never mutate the password
        // buffer or clear error banners.
        if let Some(media_cmd) = self.xkb.media_key_command(key) {
            if !self.hide_media
                && let Some(worker) = self.status_worker.as_ref()
            {
                let target_bus = self
                    .status_snapshot
                    .media
                    .as_ref()
                    .map(|m| m.bus_name.clone());
                worker.send_media_command(media_cmd, target_bus);
            }
            return;
        }

        match self.xkb.translate_key_press(key) {
            KeyPressAction::Submit => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.submit_password();
            }
            KeyPressAction::Clear => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.xkb.reset_compose();
                self.password.clear();
                self.needs_redraw = true;
            }
            KeyPressAction::Backspace => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = Some(key);
                self.held_backspace_since = Some(Instant::now());
                self.last_backspace_repeat = None;
                let _ = self.password.pop_char();
                self.needs_redraw = true;
            }
            KeyPressAction::InsertText(mut text) => {
                self.error_started = None;
                self.last_error_message = None;
                let changed = self.password.push_utf8(&text);
                // Zeroize temporary decoded UTF-8 string immediately.
                // SAFETY: Zeroing valid UTF-8 bytes yields valid NUL UTF-8 bytes.
                unsafe {
                    crate::security::volatile_zeroize(text.as_bytes_mut());
                }
                if changed {
                    self.needs_redraw = true;
                }
            }
            KeyPressAction::NoOp => {}
        }
    }
}

