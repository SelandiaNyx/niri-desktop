//! Native Wayland frontend for `niridesk-greeter`:
//!
//! - Primary shell: `zwlr_layer_shell_v1` (`Layer::Overlay`, `KeyboardInteractivity::Exclusive`,
//!   multi-monitor & hotplug safe, crisp 4K `1.25x` via `wp_fractional_scale_v1` + `wp_viewporter`).
//! - Fallback shell: `xdg_wm_base` / `xdg_toplevel` fullscreen when `zwlr_layer_shell_v1` is absent.
//! - Reuses `niridesk-lock`'s `SecretPasswordBuffer` and `XkbKeyboardState`, adds `wl_pointer`
//!   plus `wp_cursor_shape_v1` interaction, and drives `greetd` IPC asynchronously on a dedicated
//!   worker thread with zero-CPU-idle `poll()`.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::load_wallpaper_pixbuf;
use niridesk_lock::security::{SecretPasswordBuffer, volatile_zeroize};
use niridesk_lock::state_loader::ClockSnapshot;
use niridesk_lock::xkb::{KeyPressAction, XkbKeyboardState};
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport,
    wp_viewporter::WpViewporter,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use thiserror::Error;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

use crate::ipc::{
    AuthFlowOutcome, AuthMessageType, GreetdClient, cancel_active_session,
    drive_challenge_response, drive_initial_login,
};
use crate::power::{PowerAction, execute_power_action};
use crate::power_badge::{BatteryStatus, probe_battery_status};
use crate::renderer::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams, GreeterHitMap,
    HoveredTarget, PamBanner, compute_error_shake_px, render_greeter_into_shm_buffer,
};
use crate::session::{DesktopSession, LoginUser};

const SHAKE_DURATION: Duration = Duration::from_millis(380);
const ERROR_BANNER_DURATION: Duration = Duration::from_millis(4200);
const POWER_CONFIRM_TIMEOUT: Duration = Duration::from_secs(6);
/// Refresh `/sys/class/power_supply` every 30s on idle ticks without spawning a daemon thread
/// or touching the authentication / password hot path.
const BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(30);

const EVDEV_KEY_TAB: u32 = 15;
const EVDEV_KEY_F2: u32 = 60;
const EVDEV_KEY_F3: u32 = 61;
const EVDEV_KEY_F11: u32 = 87;
const EVDEV_KEY_F12: u32 = 88;
const EVDEV_KEY_UP: u32 = 103;
const EVDEV_KEY_DOWN: u32 = 108;
const BTN_LEFT: u32 = 0x110;

/// Startup configuration for the live native Wayland greeter loop.
#[derive(Debug, Clone)]
pub struct GreeterRunConfig {
    pub theme: ResolvedTheme,
    pub wallpaper_path: Option<PathBuf>,
    pub locale: UiLocale,
    pub users: Vec<LoginUser>,
    pub initial_user_idx: usize,
    pub sessions: Vec<DesktopSession>,
    pub initial_session_idx: usize,
    pub greetd_sock_override: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum WaylandGreeterError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("compositor provides neither zwlr_layer_shell_v1 nor xdg_wm_base")]
    MissingShellProtocol,

    #[error("failed to initialize libxkbcommon keyboard context")]
    XkbInitFailed,

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),
}

struct ZeroizeVecOnDrop(Vec<u8>);

impl Drop for ZeroizeVecOnDrop {
    fn drop(&mut self) {
        volatile_zeroize(&mut self.0);
    }
}

enum WorkerCmd {
    BeginLogin {
        username: String,
        secret: ZeroizeVecOnDrop,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    AnswerChallenge {
        secret: ZeroizeVecOnDrop,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    Cancel,
    Stop,
}

enum WorkerEvent {
    NeedsPrompt {
        prompt_type: AuthMessageType,
        prompt: String,
        banner: Option<String>,
    },
    SessionStarted,
    Failed {
        description: String,
    },
}

struct ActivePamChallenge {
    prompt_type: AuthMessageType,
    prompt: String,
    banner: Option<String>,
    visible_text: String,
}

struct ShmBufferSlot {
    width: i32,
    height: i32,
    byte_len: usize,
    mmap_ptr: *mut u8,
    _fd: OwnedFd,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    busy: bool,
}

impl ShmBufferSlot {
    fn allocate(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<GreeterState>,
        output_name: u32,
        slot_idx: usize,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM stride overflow"))?;
        let byte_len = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM size overflow"))?;

        // SAFETY: `memfd_create` creates an anonymous RAM-backed file with `MFD_CLOEXEC` and
        // `MFD_ALLOW_SEALING` so buffer size is sealed against `SIGBUS`.
        let raw_fd = unsafe {
            libc::memfd_create(
                c"niridesk-greeter-shm".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_fd` is a fresh owned descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: Size anonymous SHM file to exact `byte_len`.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), byte_len as libc::off_t) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // Seal against shrink/grow (never `F_SEAL_WRITE` because we repaint into this writable
        // `MAP_SHARED` triple-buffer slot without reallocating on every redraw).
        // SAFETY: `fd` was created with `MFD_ALLOW_SEALING` and is not resized after `ftruncate`.
        if unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: Map writable shared memory for zero-copy Cairo ARGB8888 rendering.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                byte_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return Err(io::Error::last_os_error());
        }

        let pool = shm.create_pool(fd.as_fd(), byte_len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            qh,
            (output_name, slot_idx),
        );

        Ok(Self {
            width,
            height,
            byte_len,
            mmap_ptr: ptr.cast::<u8>(),
            _fd: fd,
            pool,
            buffer,
            busy: false,
        })
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `self.mmap_ptr` is mapped `PROT_READ | PROT_WRITE` for `self.byte_len` bytes,
        // and we only mutate slots whose `self.busy == false`.
        unsafe { std::slice::from_raw_parts_mut(self.mmap_ptr, self.byte_len) }
    }
}

impl Drop for ShmBufferSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        if !self.mmap_ptr.is_null() && self.byte_len > 0 {
            // SAFETY: `mmap_ptr` and `byte_len` came from `libc::mmap` in `allocate`.
            unsafe {
                let _ = libc::munmap(self.mmap_ptr.cast::<libc::c_void>(), self.byte_len);
            }
            self.mmap_ptr = ptr::null_mut();
        }
    }
}

enum ShellSurfaceRole {
    Layer {
        output: wl_output::WlOutput,
        layer_surface: ZwlrLayerSurfaceV1,
    },
    Xdg {
        xdg_surface: XdgSurface,
        xdg_toplevel: XdgToplevel,
        pending_width: u32,
        pending_height: u32,
    },
}

struct GreeterOutputSurface {
    wl_surface: wl_surface::WlSurface,
    role: ShellSurfaceRole,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    logical_width: u32,
    logical_height: u32,
    buffer_scale_int: i32,
    preferred_scale_120: Option<u32>,
    configured: bool,
    deferred_redraw: bool,
    slots: [Option<ShmBufferSlot>; 3],
    backdrop: Option<GreeterBackdropCache>,
    last_hit_map: GreeterHitMap,
    proxies_destroyed: bool,
}

impl GreeterOutputSurface {
    fn physical_dimensions(&self) -> (i32, i32, f64) {
        let lw = self.logical_width.max(1);
        let lh = self.logical_height.max(1);

        if let (Some(scale_120), Some(_)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
        {
            let pw = ((u64::from(lw) * u64::from(scale_120) + 60) / 120).max(1) as i32;
            let ph = ((u64::from(lh) * u64::from(scale_120) + 60) / 120).max(1) as i32;
            let factor = f64::from(scale_120) / 120.0;
            return (pw, ph, factor);
        }

        let s = self.buffer_scale_int.clamp(1, 4);
        ((lw as i32) * s, (lh as i32) * s, f64::from(s))
    }

    fn logical_to_physical(&self, lx: f64, ly: f64) -> (f64, f64) {
        let (pw, ph, _) = self.physical_dimensions();
        let lw = f64::from(self.logical_width.max(1));
        let lh = f64::from(self.logical_height.max(1));
        (lx * (f64::from(pw) / lw), ly * (f64::from(ph) / lh))
    }

    fn destroy_proxies(&mut self) {
        if self.proxies_destroyed {
            return;
        }
        self.proxies_destroyed = true;
        self.slots = [None, None, None];
        self.backdrop = None;
        match &self.role {
            ShellSurfaceRole::Layer {
                output,
                layer_surface,
            } => {
                layer_surface.destroy();
                if Proxy::version(output) >= 3 {
                    output.release();
                }
            }
            ShellSurfaceRole::Xdg {
                xdg_surface,
                xdg_toplevel,
                ..
            } => {
                xdg_toplevel.destroy();
                xdg_surface.destroy();
            }
        }
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.wl_surface.destroy();
    }
}

impl Drop for GreeterOutputSurface {
    fn drop(&mut self) {
        self.destroy_proxies();
    }
}

struct GreeterState {
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    decoded_wallpaper: Option<Option<gdk_pixbuf::Pixbuf>>,
    locale: UiLocale,

    users: Vec<LoginUser>,
    active_user_idx: usize,
    username_text: String,
    sessions: Vec<DesktopSession>,
    active_session_idx: usize,

    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    seat_global_name: Option<u32>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_shape_mgr: Option<WpCursorShapeManagerV1>,
    cursor_shape_dev: Option<WpCursorShapeDeviceV1>,
    layer_shell: Option<ZwlrLayerShellV1>,
    xdg_wm_base: Option<XdgWmBase>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,

    pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    startup_bound: bool,
    outputs: HashMap<u32, GreeterOutputSurface>,

    xkb: XkbKeyboardState,
    password: SecretPasswordBuffer,
    focus: GreeterFocus,
    active_challenge: Option<ActivePamChallenge>,
    caps_lock_active: bool,
    active_layout_short: Option<String>,
    battery_status: Option<BatteryStatus>,
    last_battery_poll: Instant,
    repeat_rate_hz: i32,
    repeat_delay_ms: i32,
    held_backspace_key: Option<u32>,
    held_backspace_since: Option<Instant>,
    last_backspace_repeat: Option<Instant>,

    pointer_output: Option<u32>,
    pointer_logical_pos: (f64, f64),
    pointer_enter_serial: u32,
    hovered: Option<HoveredTarget>,
    last_cursor_shape: Option<Shape>,

    verifying: bool,
    starting_session: bool,
    verifying_started: Option<Instant>,
    verifying_char_count: usize,
    failed_attempts: u32,
    error_started: Option<Instant>,
    error_detail: Option<String>,
    pending_power_confirm: Option<(PowerAction, Instant)>,

    session_started_cleanly: bool,
    closed_by_compositor: bool,
    start_instant: Instant,
    needs_redraw: bool,

    worker_tx: mpsc::Sender<WorkerCmd>,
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

impl GreeterState {
    fn active_session(&self) -> &DesktopSession {
        &self.sessions[self.active_session_idx.min(self.sessions.len().saturating_sub(1))]
    }

    fn bind_layer_surface_for_output(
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

    fn bind_xdg_fallback_surface(&mut self, qh: &QueueHandle<Self>) -> bool {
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

    fn is_animating(&self, now: Instant) -> bool {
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

    fn active_power_confirm(&self, now: Instant) -> Option<PowerAction> {
        let (action, armed_at) = self.pending_power_confirm?;
        if now.saturating_duration_since(armed_at) < POWER_CONFIRM_TIMEOUT {
            Some(action)
        } else {
            None
        }
    }

    fn refresh_battery_with<F>(&mut self, now: Instant, probe: F) -> bool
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

    fn refresh_battery_if_due(&mut self, now: Instant) -> bool {
        self.refresh_battery_with(now, probe_battery_status)
    }

    fn render_all_configured_outputs(&mut self, qh: &QueueHandle<Self>) {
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

    fn render_single_output(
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

        let session =
            &self.sessions[self.active_session_idx.min(self.sessions.len().saturating_sub(1))];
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

    fn cycle_session(&mut self) {
        if self.verifying || self.starting_session || self.sessions.len() <= 1 {
            return;
        }
        self.pending_power_confirm = None;
        self.active_session_idx = (self.active_session_idx + 1) % self.sessions.len();
        self.needs_redraw = true;
    }

    fn cycle_user(&mut self, delta: isize) {
        if self.verifying || self.starting_session {
            return;
        }
        self.cancel_challenge_if_active();
        self.pending_power_confirm = None;
        if self.users.len() > 1 {
            let len = self.users.len() as isize;
            let next = ((self.active_user_idx as isize + delta).rem_euclid(len)) as usize;
            self.active_user_idx = next;
            self.username_text = self.users[next].username.clone();
            self.password.clear();
            self.error_started = None;
            self.needs_redraw = true;
        } else {
            // Single account on host -> toggle inline custom username editing cleanly!
            self.focus = match self.focus {
                GreeterFocus::Password => GreeterFocus::Username,
                GreeterFocus::Username => GreeterFocus::Password,
            };
            self.needs_redraw = true;
        }
    }

    fn toggle_username_focus(&mut self) {
        if self.verifying || self.starting_session || self.active_challenge.is_some() {
            return;
        }
        self.pending_power_confirm = None;
        self.focus = match self.focus {
            GreeterFocus::Password => GreeterFocus::Username,
            GreeterFocus::Username => {
                if self.username_text.trim().is_empty()
                    && let Some(u) = self.users.get(self.active_user_idx)
                {
                    self.username_text = u.username.clone();
                }
                GreeterFocus::Password
            }
        };
        self.needs_redraw = true;
    }

    fn arm_or_execute_power(&mut self, action: PowerAction) {
        if self.verifying || self.starting_session {
            return;
        }
        let now = Instant::now();
        if self.active_power_confirm(now) == Some(action) {
            self.pending_power_confirm = None;
            if let Err(err) = execute_power_action(action) {
                self.error_detail = Some(err.to_string());
                self.error_started = Some(now);
            }
        } else {
            self.pending_power_confirm = Some((action, now));
        }
        self.needs_redraw = true;
    }

    fn cancel_challenge_if_active(&mut self) {
        if self.active_challenge.take().is_some() {
            let _ = self.worker_tx.send(WorkerCmd::Cancel);
            self.password.clear();
            self.needs_redraw = true;
        }
    }

    fn submit_credentials(&mut self) {
        if self.verifying || self.starting_session {
            return;
        }
        let session = self.active_session();
        let cmd = session.command.clone();
        let env = session.session_env();

        if let Some(mut challenge) = self.active_challenge.take() {
            let secret_bytes = match challenge.prompt_type {
                AuthMessageType::Visible => {
                    let bytes = challenge.visible_text.as_bytes().to_vec();
                    // SAFETY: Zeroize bytes before drop.
                    unsafe {
                        volatile_zeroize(challenge.visible_text.as_bytes_mut());
                    }
                    bytes
                }
                _ => self.password.take_secret_bytes(),
            };
            self.error_started = None;
            self.error_detail = None;
            self.verifying = true;
            self.verifying_started = Some(Instant::now());
            self.verifying_char_count = secret_bytes.len();
            self.needs_redraw = true;
            let _ = self.worker_tx.send(WorkerCmd::AnswerChallenge {
                secret: ZeroizeVecOnDrop(secret_bytes),
                cmd,
                env,
            });
            return;
        }

        let username = self.username_text.trim().to_string();
        if username.is_empty() {
            self.focus = GreeterFocus::Username;
            self.needs_redraw = true;
            return;
        }

        let char_count = self.password.char_count();
        let secret_bytes = self.password.take_secret_bytes();
        self.error_started = None;
        self.error_detail = None;
        self.verifying = true;
        self.verifying_started = Some(Instant::now());
        self.verifying_char_count = char_count;
        self.needs_redraw = true;

        let _ = self.worker_tx.send(WorkerCmd::BeginLogin {
            username,
            secret: ZeroizeVecOnDrop(secret_bytes),
            cmd,
            env,
        });
    }

    fn apply_worker_event(&mut self, event: WorkerEvent) {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();

        match event {
            WorkerEvent::SessionStarted => {
                self.password.clear();
                self.active_challenge = None;
                self.starting_session = true;
                self.session_started_cleanly = true;
                self.needs_redraw = true;
            }
            WorkerEvent::NeedsPrompt {
                prompt_type,
                prompt,
                banner,
            } => {
                self.focus = GreeterFocus::Password;
                self.active_challenge = Some(ActivePamChallenge {
                    prompt_type,
                    prompt,
                    banner,
                    visible_text: String::new(),
                });
                self.needs_redraw = true;
            }
            WorkerEvent::Failed { description } => {
                self.active_challenge = None;
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.error_started = Some(Instant::now());
                self.error_detail = (!description.trim().is_empty()).then_some(description);
                self.needs_redraw = true;
            }
        }
    }

    fn handle_key_event(&mut self, key: u32, pressed: bool) {
        if !pressed {
            if self.held_backspace_key == Some(key) || self.xkb.is_backspace_key(key) {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
            }
            return;
        }
        if self.verifying || self.starting_session {
            return;
        }

        // Handle greeter navigation & system hotkeys when no Ctrl/Alt/Super chord is held.
        if !self.xkb.is_ctrl_active() && !self.xkb.is_alt_or_super_active() {
            match key {
                EVDEV_KEY_F2 => {
                    self.cycle_session();
                    return;
                }
                EVDEV_KEY_F3 => {
                    self.cycle_user(1);
                    return;
                }
                EVDEV_KEY_TAB => {
                    self.toggle_username_focus();
                    return;
                }
                EVDEV_KEY_UP if self.focus == GreeterFocus::Username && self.users.len() > 1 => {
                    self.cycle_user(-1);
                    return;
                }
                EVDEV_KEY_DOWN if self.focus == GreeterFocus::Username && self.users.len() > 1 => {
                    self.cycle_user(1);
                    return;
                }
                EVDEV_KEY_F11 => {
                    self.arm_or_execute_power(PowerAction::Reboot);
                    return;
                }
                EVDEV_KEY_F12 => {
                    self.arm_or_execute_power(PowerAction::PowerOff);
                    return;
                }
                _ => {}
            }
        }

        match self.xkb.translate_key_press(key) {
            KeyPressAction::Submit => {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                let now = Instant::now();
                if let Some(action) = self.active_power_confirm(now) {
                    self.arm_or_execute_power(action);
                    return;
                }
                if self.focus == GreeterFocus::Username {
                    if self.username_text.trim().is_empty()
                        && let Some(u) = self.users.get(self.active_user_idx)
                    {
                        self.username_text = u.username.clone();
                    }
                    self.focus = GreeterFocus::Password;
                    self.needs_redraw = true;
                    return;
                }
                self.submit_credentials();
            }
            KeyPressAction::Clear => {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.xkb.reset_compose();
                if self.pending_power_confirm.take().is_some() {
                    self.needs_redraw = true;
                    return;
                }
                if self.focus == GreeterFocus::Username {
                    if let Some(u) = self.users.get(self.active_user_idx) {
                        self.username_text = u.username.clone();
                    }
                    self.focus = GreeterFocus::Password;
                    self.needs_redraw = true;
                    return;
                }
                if self.active_challenge.is_some() {
                    self.cancel_challenge_if_active();
                    return;
                }
                self.error_started = None;
                self.error_detail = None;
                self.password.clear();
                self.needs_redraw = true;
            }
            KeyPressAction::Backspace => {
                self.pending_power_confirm = None;
                self.error_started = None;
                self.held_backspace_key = Some(key);
                self.held_backspace_since = Some(Instant::now());
                self.last_backspace_repeat = None;
                self.pop_active_input_char();
            }
            KeyPressAction::InsertText(mut text) => {
                self.pending_power_confirm = None;
                self.error_started = None;
                let changed = if self.focus == GreeterFocus::Username {
                    let mut pushed = false;
                    for ch in text.chars() {
                        if !ch.is_control() && !ch.is_whitespace() && self.username_text.len() < 64
                        {
                            self.username_text.push(ch);
                            pushed = true;
                        }
                    }
                    pushed
                } else if let Some(ch) = self.active_challenge.as_mut()
                    && ch.prompt_type == AuthMessageType::Visible
                {
                    let mut pushed = false;
                    for c in text.chars() {
                        if !c.is_control() && ch.visible_text.len() < 256 {
                            ch.visible_text.push(c);
                            pushed = true;
                        }
                    }
                    pushed
                } else {
                    self.password.push_utf8(&text)
                };
                // SAFETY: Zeroing UTF-8 bytes yields valid NUL UTF-8 bytes before drop.
                unsafe {
                    volatile_zeroize(text.as_bytes_mut());
                }
                if changed {
                    self.needs_redraw = true;
                }
            }
            KeyPressAction::NoOp => {}
        }
    }

    fn pop_active_input_char(&mut self) -> bool {
        let changed = if self.focus == GreeterFocus::Username {
            self.username_text.pop().is_some()
        } else if let Some(ch) = self.active_challenge.as_mut()
            && ch.prompt_type == AuthMessageType::Visible
        {
            ch.visible_text.pop().is_some()
        } else {
            self.password.pop_char()
        };
        if changed {
            self.needs_redraw = true;
        }
        changed
    }

    fn update_pointer_hover(&mut self) {
        let next_hover = self.pointer_output.and_then(|out_id| {
            let out = self.outputs.get(&out_id)?;
            let (px, py) = out.logical_to_physical(
                self.pointer_logical_pos.0,
                self.pointer_logical_pos.1,
            );
            out.last_hit_map.hit_test(px, py)
        });

        if next_hover != self.hovered {
            self.hovered = next_hover;
            self.needs_redraw = true;
        }

        let desired_shape = match self.hovered {
            Some(
                HoveredTarget::UserPill
                | HoveredTarget::SessionPill
                | HoveredTarget::SubmitButton
                | HoveredTarget::RebootPill
                | HoveredTarget::PowerOffPill,
            ) => Shape::Pointer,
            Some(HoveredTarget::InputCapsule) => Shape::Text,
            None => Shape::Default,
        };
        if self.last_cursor_shape != Some(desired_shape)
            && let Some(dev) = &self.cursor_shape_dev
            && self.pointer_enter_serial != 0
        {
            dev.set_shape(self.pointer_enter_serial, desired_shape);
            self.last_cursor_shape = Some(desired_shape);
        }
    }

    fn handle_pointer_click(&mut self) {
        self.update_pointer_hover();
        let Some(target) = self.hovered else {
            return;
        };
        match target {
            HoveredTarget::UserPill => self.cycle_user(1),
            HoveredTarget::SessionPill => self.cycle_session(),
            HoveredTarget::InputCapsule => {
                self.pending_power_confirm = None;
                self.focus = GreeterFocus::Password;
                self.needs_redraw = true;
            }
            HoveredTarget::SubmitButton => {
                self.pending_power_confirm = None;
                self.submit_credentials();
            }
            HoveredTarget::RebootPill => self.arm_or_execute_power(PowerAction::Reboot),
            HoveredTarget::PowerOffPill => self.arm_or_execute_power(PowerAction::PowerOff),
        }
    }

    fn handle_global_remove(&mut self, name: u32) {
        self.pending_outputs.retain(|(n, _)| *n != name);
        if let Some(mut removed) = self.outputs.remove(&name) {
            removed.destroy_proxies();
        }
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            self.hovered = None;
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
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
}

fn spawn_greetd_worker(
    sock_override: Option<PathBuf>,
    event_tx: mpsc::Sender<WorkerEvent>,
    wakeup_write: Arc<OwnedFd>,
) -> io::Result<(mpsc::Sender<WorkerCmd>, JoinHandle<()>)> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let handle = thread::Builder::new()
        .name("niridesk-greeter-ipc".to_string())
        .spawn(move || {
            let mut active_client: Option<GreetdClient> = None;
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    WorkerCmd::Stop => {
                        if let Some(c) = active_client.take() {
                            cancel_active_session(c);
                        }
                        break;
                    }
                    WorkerCmd::Cancel => {
                        if let Some(c) = active_client.take() {
                            cancel_active_session(c);
                        }
                    }
                    WorkerCmd::BeginLogin {
                        username,
                        mut secret,
                        cmd,
                        env,
                    } => {
                        if let Some(c) = active_client.take() {
                            cancel_active_session(c);
                        }
                        let sock_res = match &sock_override {
                            Some(p) => Ok(p.clone()),
                            None => GreetdClient::socket_path_from_env(),
                        };
                        let ev = match sock_res {
                            Ok(sock_path) => match drive_initial_login(
                                &sock_path,
                                &username,
                                &mut secret.0,
                                cmd,
                                env,
                            ) {
                                Ok(AuthFlowOutcome::SessionStarted) => WorkerEvent::SessionStarted,
                                Ok(AuthFlowOutcome::NeedsPrompt {
                                    client,
                                    prompt_type,
                                    prompt,
                                    banner,
                                }) => {
                                    active_client = Some(client);
                                    WorkerEvent::NeedsPrompt {
                                        prompt_type,
                                        prompt,
                                        banner,
                                    }
                                }
                                Ok(AuthFlowOutcome::Failed { description, .. }) => {
                                    WorkerEvent::Failed { description }
                                }
                                Err(err) => WorkerEvent::Failed {
                                    description: err.to_string(),
                                },
                            },
                            Err(err) => {
                                volatile_zeroize(&mut secret.0);
                                WorkerEvent::Failed {
                                    description: err.to_string(),
                                }
                            }
                        };
                        drop(secret);
                        let _ = event_tx.send(ev);
                        wake_pipe(&wakeup_write);
                    }
                    WorkerCmd::AnswerChallenge {
                        mut secret,
                        cmd,
                        env,
                    } => {
                        let ev = match active_client.take() {
                            Some(client) => match drive_challenge_response(
                                client,
                                &mut secret.0,
                                cmd,
                                env,
                            ) {
                                Ok(AuthFlowOutcome::SessionStarted) => WorkerEvent::SessionStarted,
                                Ok(AuthFlowOutcome::NeedsPrompt {
                                    client,
                                    prompt_type,
                                    prompt,
                                    banner,
                                }) => {
                                    active_client = Some(client);
                                    WorkerEvent::NeedsPrompt {
                                        prompt_type,
                                        prompt,
                                        banner,
                                    }
                                }
                                Ok(AuthFlowOutcome::Failed { description, .. }) => {
                                    WorkerEvent::Failed { description }
                                }
                                Err(err) => WorkerEvent::Failed {
                                    description: err.to_string(),
                                },
                            },
                            None => {
                                volatile_zeroize(&mut secret.0);
                                WorkerEvent::Failed {
                                    description: "no active PAM challenge session".to_string(),
                                }
                            }
                        };
                        drop(secret);
                        let _ = event_tx.send(ev);
                        wake_pipe(&wakeup_write);
                    }
                }
            }
        })?;

    Ok((cmd_tx, handle))
}

fn wake_pipe(fd: &OwnedFd) {
    let one = [1_u8];
    // SAFETY: `fd` is a live open non-blocking pipe write end.
    unsafe {
        let _ = libc::write(fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
    }
}

/// Run the live native Wayland `niridesk-greeter` event loop until `greetd` starts the user's
/// desktop session cleanly (returns `Ok(())`) or the compositor closes the greeter.
pub fn run_wayland_greeter(cfg: GreeterRunConfig) -> Result<(), WaylandGreeterError> {
    let xkb = XkbKeyboardState::new().ok_or(WaylandGreeterError::XkbInitFailed)?;
    let (wakeup_read, wakeup_write) = create_nonblocking_pipe()?;
    let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
    let (worker_tx, worker_handle) =
        spawn_greetd_worker(cfg.greetd_sock_override, event_tx, Arc::new(wakeup_write)).map_err(
            |err| {
                io::Error::new(
                    err.kind(),
                    format!("failed to spawn greetd IPC worker thread: {err}"),
                )
            },
        )?;

    let conn = Connection::connect_to_env()?;
    let mut event_queue: EventQueue<GreeterState> = conn.new_event_queue();
    let qh = event_queue.handle();

    let users = if cfg.users.is_empty() {
        vec![LoginUser {
            username: crate::session::DEFAULT_GREETER_USER.to_string(),
            display_name: None,
            uid: None,
        }]
    } else {
        cfg.users
    };
    let active_user_idx = cfg.initial_user_idx.min(users.len() - 1);
    let initial_username = users[active_user_idx].username.clone();
    let initial_focus = if initial_username.trim().is_empty() {
        GreeterFocus::Username
    } else {
        GreeterFocus::Password
    };

    let sessions = if cfg.sessions.is_empty() {
        vec![DesktopSession::default_niri()]
    } else {
        cfg.sessions
    };
    let active_session_idx = cfg.initial_session_idx.min(sessions.len() - 1);

    let mut state = GreeterState {
        theme: cfg.theme,
        wallpaper_path: cfg.wallpaper_path,
        decoded_wallpaper: None,
        locale: cfg.locale,
        users,
        active_user_idx,
        username_text: initial_username,
        sessions,
        active_session_idx,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: None,
        keyboard: None,
        pointer: None,
        cursor_shape_mgr: None,
        cursor_shape_dev: None,
        layer_shell: None,
        xdg_wm_base: None,
        fractional_manager: None,
        viewporter: None,
        pending_outputs: Vec::new(),
        startup_bound: false,
        outputs: HashMap::new(),
        xkb,
        password: SecretPasswordBuffer::new(),
        focus: initial_focus,
        active_challenge: None,
        caps_lock_active: false,
        active_layout_short: None,
        battery_status: probe_battery_status(),
        last_battery_poll: Instant::now(),
        repeat_rate_hz: 35,
        repeat_delay_ms: 250,
        held_backspace_key: None,
        held_backspace_since: None,
        last_backspace_repeat: None,
        pointer_output: None,
        pointer_logical_pos: (0.0, 0.0),
        pointer_enter_serial: 0,
        hovered: None,
        last_cursor_shape: None,
        verifying: false,
        starting_session: false,
        verifying_started: None,
        verifying_char_count: 0,
        failed_attempts: 0,
        error_started: None,
        error_detail: None,
        pending_power_confirm: None,
        session_started_cleanly: false,
        closed_by_compositor: false,
        start_instant: Instant::now(),
        needs_redraw: false,
        worker_tx,
    };

    let _registry = conn.display().get_registry(&qh, ());
    event_queue.roundtrip(&mut state)?;

    if state.compositor.is_none() {
        return Err(WaylandGreeterError::MissingGlobal("wl_compositor"));
    }
    if state.shm.is_none() {
        return Err(WaylandGreeterError::MissingGlobal("wl_shm"));
    }

    if state.layer_shell.is_some() {
        let initial_outputs = std::mem::take(&mut state.pending_outputs);
        for (out_name, wl_out) in initial_outputs {
            state.bind_layer_surface_for_output(out_name, wl_out, &qh);
        }
        state.startup_bound = true;
    } else if state.xdg_wm_base.is_some() {
        let _ = state.bind_xdg_fallback_surface(&qh);
    } else {
        return Err(WaylandGreeterError::MissingShellProtocol);
    }

    event_queue.roundtrip(&mut state)?;
    if state.needs_redraw {
        state.render_all_configured_outputs(&qh);
        event_queue.roundtrip(&mut state)?;
    }

    let mut last_rendered_minute = ClockSnapshot::now_for_locale(state.locale).hh_mm;
    let mut drain_buf = [0_u8; 64];

    let run_result: Result<(), WaylandGreeterError> = loop {
        while let Ok(ev) = event_rx.try_recv() {
            state.apply_worker_event(ev);
        }

        if state.session_started_cleanly || state.closed_by_compositor {
            let _ = conn.flush();
            break Ok(());
        }

        // Held Backspace auto-repeat.
        let now = Instant::now();
        if let Some(held_t0) = state.held_backspace_since
            && !state.verifying
            && !state.starting_session
            && state.repeat_rate_hz > 0
        {
            let delay = Duration::from_millis(state.repeat_delay_ms.max(120) as u64);
            if now.saturating_duration_since(held_t0) >= delay {
                let interval =
                    Duration::from_micros((1_000_000 / state.repeat_rate_hz.max(1)) as u64);
                let due = state
                    .last_backspace_repeat
                    .is_none_or(|last| now.saturating_duration_since(last) >= interval);
                if due {
                    state.last_backspace_repeat = Some(now);
                    state.pop_active_input_char();
                }
            }
        }

        if let Some((_, armed_at)) = state.pending_power_confirm
            && now.saturating_duration_since(armed_at) >= POWER_CONFIRM_TIMEOUT
        {
            state.pending_power_confirm = None;
            state.needs_redraw = true;
        }
        if let Some(err_t0) = state.error_started
            && now.saturating_duration_since(err_t0) >= ERROR_BANNER_DURATION
        {
            state.error_started = None;
            state.error_detail = None;
            state.needs_redraw = true;
        }

        let cur_clock = ClockSnapshot::now_for_locale(state.locale);
        if cur_clock.hh_mm != last_rendered_minute {
            last_rendered_minute = cur_clock.hh_mm.clone();
            state.needs_redraw = true;
        }
        state.refresh_battery_if_due(now);
        if state.is_animating(now) {
            state.needs_redraw = true;
        }

        if state.needs_redraw {
            state.render_all_configured_outputs(&qh);
        }

        if let Err(err) = conn.flush() {
            break Err(WaylandGreeterError::Backend(err));
        }

        let poll_timeout_ms = if state.is_animating(now) {
            16
        } else if state.held_backspace_since.is_some() {
            30
        } else if state.pending_power_confirm.is_some()
            || state
                .error_started
                .is_some_and(|t0| now.saturating_duration_since(t0) < ERROR_BANNER_DURATION)
        {
            250
        } else {
            1000
        };

        let Some(guard) = event_queue.prepare_read() else {
            if let Err(err) = event_queue.dispatch_pending(&mut state) {
                break Err(WaylandGreeterError::Dispatch(err));
            }
            continue;
        };
        let mut pfds = [
            libc::pollfd {
                fd: conn.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wakeup_read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: Both `conn` and `wakeup_read` are valid open file descriptors.
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, poll_timeout_ms) };
        if prc < 0 {
            drop(guard);
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break Err(WaylandGreeterError::Io(err));
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            // SAFETY: Drain non-blocking wakeup pipe.
            unsafe {
                while libc::read(
                    wakeup_read.as_raw_fd(),
                    drain_buf.as_mut_ptr().cast::<libc::c_void>(),
                    drain_buf.len(),
                ) > 0
                {}
            }
        }

        if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(err))
                    if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => break Err(WaylandGreeterError::Backend(err)),
            }
        } else {
            drop(guard);
        }

        if let Err(err) = event_queue.dispatch_pending(&mut state) {
            break Err(WaylandGreeterError::Dispatch(err));
        }
    };

    drop(state);
    let _ = worker_handle.join();
    run_result
}

impl Dispatch<wl_registry::WlRegistry, ()> for GreeterState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat_global_name = Some(name);
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(8), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell = Some(registry.bind::<ZwlrLayerShellV1, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "xdg_wm_base" if state.xdg_wm_base.is_none() => {
                    state.xdg_wm_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(5), qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_manager.is_none() => {
                    state.fractional_manager =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter =
                        Some(registry.bind::<WpViewporter, _, _>(name, version.min(1), qh, ()));
                }
                "wp_cursor_shape_manager_v1" if state.cursor_shape_mgr.is_none() => {
                    let mgr = registry.bind::<WpCursorShapeManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    if let Some(ptr) = &state.pointer
                        && state.cursor_shape_dev.is_none()
                    {
                        state.cursor_shape_dev = Some(mgr.get_pointer(ptr, qh, ()));
                    }
                    state.cursor_shape_mgr = Some(mgr);
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    if state.layer_shell.is_some() && state.startup_bound {
                        state.bind_layer_surface_for_output(name, output, qh);
                    } else {
                        state.pending_outputs.push((name, output));
                    }
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.handle_global_remove(name);
            }
            _ => {}
        }
    }
}

delegate_noop!(GreeterState: wl_compositor::WlCompositor);
delegate_noop!(GreeterState: ignore wl_shm::WlShm);
delegate_noop!(GreeterState: wl_shm_pool::WlShmPool);
delegate_noop!(GreeterState: ignore wl_surface::WlSurface);
delegate_noop!(GreeterState: ZwlrLayerShellV1);
delegate_noop!(GreeterState: WpFractionalScaleManagerV1);
delegate_noop!(GreeterState: WpViewporter);
delegate_noop!(GreeterState: WpViewport);
delegate_noop!(GreeterState: WpCursorShapeManagerV1);
delegate_noop!(GreeterState: WpCursorShapeDeviceV1);

impl Dispatch<wl_output::WlOutput, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.buffer_scale_int = factor.max(1);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, (u32, usize)> for GreeterState {
    fn event(
        state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        &(output_name, slot_idx): &(u32, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && let Some(out) = state.outputs.get_mut(&output_name)
        {
            if let Some(slot) = out.slots.get_mut(slot_idx).and_then(Option::as_mut) {
                slot.busy = false;
            }
            if out.deferred_redraw {
                out.deferred_redraw = false;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for GreeterState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                if let Some(out) = state.outputs.get_mut(output_name) {
                    if width > 0 {
                        out.logical_width = width;
                    }
                    if height > 0 {
                        out.logical_height = height;
                    }
                    out.configured = true;
                }
                if let Some(shm) = state.shm.clone() {
                    let clock = ClockSnapshot::now_for_locale(state.locale);
                    state.render_single_output(*output_name, &shm, qh, &clock, Instant::now());
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(mut out) = state.outputs.remove(output_name) {
                    out.destroy_proxies();
                }
                if state.outputs.is_empty() {
                    state.closed_by_compositor = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for GreeterState {
    fn event(
        _state: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, u32> for GreeterState {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if let Some(out) = state.outputs.get_mut(output_name) {
                if let ShellSurfaceRole::Xdg {
                    pending_width,
                    pending_height,
                    ..
                } = out.role
                {
                    out.logical_width = pending_width.max(1);
                    out.logical_height = pending_height.max(1);
                }
                out.configured = true;
            }
            if let Some(shm) = state.shm.clone() {
                let clock = ClockSnapshot::now_for_locale(state.locale);
                state.render_single_output(*output_name, &shm, qh, &clock, Instant::now());
            }
        }
    }
}

impl Dispatch<XdgToplevel, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if let Some(out) = state.outputs.get_mut(output_name)
                    && let ShellSurfaceRole::Xdg {
                        pending_width,
                        pending_height,
                        ..
                    } = &mut out.role
                {
                    if width > 0 {
                        *pending_width = width as u32;
                    }
                    if height > 0 {
                        *pending_height = height as u32;
                    }
                }
            }
            xdg_toplevel::Event::Close => {
                state.closed_by_compositor = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for GreeterState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            let has_kbd = caps.contains(wl_seat::Capability::Keyboard);
            if has_kbd && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            } else if !has_kbd
                && let Some(kbd) = state.keyboard.take()
                && Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }

            let has_ptr = caps.contains(wl_seat::Capability::Pointer);
            if has_ptr && state.pointer.is_none() {
                let ptr = seat.get_pointer(qh, ());
                if let Some(mgr) = &state.cursor_shape_mgr {
                    state.cursor_shape_dev = Some(mgr.get_pointer(&ptr, qh, ()));
                }
                state.pointer = Some(ptr);
            } else if !has_ptr {
                if let Some(dev) = state.cursor_shape_dev.take() {
                    dev.destroy();
                }
                if let Some(ptr) = state.pointer.take()
                    && Proxy::version(&ptr) >= 3
                {
                    ptr.release();
                }
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for GreeterState {
    fn event(
        state: &mut Self,
        _kbd: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                let _ = state.xkb.load_keymap_from_fd(fd.as_fd(), size);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                state
                    .xkb
                    .update_modifiers(mods_depressed, mods_latched, mods_locked, group);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat_rate_hz = rate.clamp(0, 100);
                state.repeat_delay_ms = delay.clamp(100, 2000);
            }
            wl_keyboard::Event::Leave { .. } => {
                state.held_backspace_key = None;
                state.held_backspace_since = None;
                state.last_backspace_repeat = None;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => match key_state {
                wl_keyboard::KeyState::Released => state.handle_key_event(key, false),
                wl_keyboard::KeyState::Pressed => state.handle_key_event(key, true),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for GreeterState {
    fn event(
        state: &mut Self,
        _ptr: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                let target_id = surface.id();
                state.pointer_output = state
                    .outputs
                    .iter()
                    .find(|(_, out)| out.wl_surface.id() == target_id)
                    .map(|(&name, _)| name);
                state.pointer_enter_serial = serial;
                state.pointer_logical_pos = (surface_x, surface_y);
                state.last_cursor_shape = None;
                state.update_pointer_hover();
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_output = None;
                state.last_cursor_shape = None;
                if state.hovered.take().is_some() {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(btn_state),
                ..
            } if button == BTN_LEFT && btn_state == wl_pointer::ButtonState::Released => {
                state.handle_pointer_click();
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_auth_visual_state<'a>(
    now: Instant,
    theme: &ResolvedTheme,
    starting_session: bool,
    verifying: bool,
    verifying_started: Option<Instant>,
    verifying_char_count: usize,
    active_challenge: Option<&'a ActivePamChallenge>,
    error_started: Option<Instant>,
    failed_attempts: u32,
    error_detail: Option<&'a str>,
    password: &SecretPasswordBuffer,
    start_instant: Instant,
) -> GreeterAuthVisualState<'a> {
    if starting_session {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::StartingSession {
            spinner_phase: phase,
        };
    }

    if verifying {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::Verifying {
            char_count: verifying_char_count,
            spinner_phase: phase,
        };
    }

    if let Some(challenge) = active_challenge
        && challenge.prompt_type == AuthMessageType::Visible
    {
        return GreeterAuthVisualState::TypingVisible {
            prompt: &challenge.prompt,
            text: &challenge.visible_text,
        };
    }

    if let Some(err_t0) = error_started {
        let elapsed = now.saturating_duration_since(err_t0);
        if elapsed < ERROR_BANNER_DURATION {
            let shake = compute_error_shake_px(
                elapsed.as_secs_f64(),
                SHAKE_DURATION.as_secs_f64(),
                theme.reduced_motion,
            );
            return GreeterAuthVisualState::Error {
                failed_attempts,
                shake_offset_px: shake,
                detail: error_detail,
            };
        }
    }

    if !password.is_empty() {
        GreeterAuthVisualState::TypingSecret {
            char_count: password.char_count(),
        }
    } else {
        let breath = if theme.reduced_motion {
            0.25
        } else {
            (now.saturating_duration_since(start_instant).as_secs_f64() / 3.8).fract()
        };
        GreeterAuthVisualState::Idle {
            breath_phase: breath,
        }
    }
}

fn compute_pam_banner(active_challenge: Option<&ActivePamChallenge>) -> Option<PamBanner<'_>> {
    let challenge = active_challenge?;
    if let Some(banner) = challenge.banner.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(PamBanner {
            kind: AuthMessageType::Info,
            message: banner,
        });
    }
    if !challenge.prompt.trim().is_empty() {
        return Some(PamBanner {
            kind: challenge.prompt_type,
            message: &challenge.prompt,
        });
    }
    None
}

fn select_free_buffer_slot(slots: &[Option<ShmBufferSlot>; 3]) -> Option<usize> {
    slots
        .iter()
        .position(|slot| !slot.as_ref().is_some_and(|b| b.busy))
}

#[cfg(test)]
mod tests {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    use super::*;

    fn make_test_state() -> (GreeterState, mpsc::Receiver<WorkerCmd>) {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (worker_tx, worker_rx) = mpsc::channel();
        let state = GreeterState {
            theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
            wallpaper_path: None,
            decoded_wallpaper: None,
            locale: UiLocale::ZhCn,
            users: vec![
                LoginUser {
                    username: "alice".to_string(),
                    display_name: None,
                    uid: Some(1000),
                },
                LoginUser {
                    username: "guest".to_string(),
                    display_name: None,
                    uid: Some(1001),
                },
            ],
            active_user_idx: 0,
            username_text: "alice".to_string(),
            sessions: vec![
                DesktopSession::default_niri(),
                DesktopSession {
                    id: "sway".to_string(),
                    name: "Sway".to_string(),
                    exec_raw: "sway".to_string(),
                    command: vec!["sway".to_string()],
                    desktop_names: vec!["sway".to_string()],
                    kind: crate::session::SessionKind::Wayland,
                    source_path: None,
                },
            ],
            active_session_idx: 0,
            compositor: None,
            shm: None,
            seat: None,
            seat_global_name: None,
            keyboard: None,
            pointer: None,
            cursor_shape_mgr: None,
            cursor_shape_dev: None,
            layer_shell: None,
            xdg_wm_base: None,
            fractional_manager: None,
            viewporter: None,
            pending_outputs: Vec::new(),
            startup_bound: false,
            outputs: HashMap::new(),
            xkb,
            password: SecretPasswordBuffer::new(),
            focus: GreeterFocus::Password,
            active_challenge: None,
            caps_lock_active: false,
            active_layout_short: None,
            battery_status: None,
            last_battery_poll: Instant::now(),
            repeat_rate_hz: 35,
            repeat_delay_ms: 250,
            held_backspace_key: None,
            held_backspace_since: None,
            last_backspace_repeat: None,
            pointer_output: None,
            pointer_logical_pos: (0.0, 0.0),
            pointer_enter_serial: 0,
            hovered: None,
            last_cursor_shape: None,
            verifying: false,
            starting_session: false,
            verifying_started: None,
            verifying_char_count: 0,
            failed_attempts: 0,
            error_started: None,
            error_detail: None,
            pending_power_confirm: None,
            session_started_cleanly: false,
            closed_by_compositor: false,
            start_instant: Instant::now(),
            needs_redraw: false,
            worker_tx,
        };
        (state, worker_rx)
    }

    #[test]
    fn keyboard_f2_session_switch_f3_user_switch_tab_edit_and_power_confirm_work() {
        let (mut state, worker_rx) = make_test_state();

        // F2 switches Niri -> Sway -> Niri
        assert_eq!(state.active_session().name, "Niri");
        state.handle_key_event(EVDEV_KEY_F2, true);
        assert_eq!(state.active_session().name, "Sway");
        state.handle_key_event(EVDEV_KEY_F2, true);
        assert_eq!(state.active_session().name, "Niri");

        // F3 cycles users alice -> guest -> alice
        state.handle_key_event(EVDEV_KEY_F3, true);
        assert_eq!(state.username_text, "guest");
        state.handle_key_event(EVDEV_KEY_F3, true);
        assert_eq!(state.username_text, "alice");

        // Tab enters username edit mode, Enter confirms back to password
        state.handle_key_event(EVDEV_KEY_TAB, true);
        assert_eq!(state.focus, GreeterFocus::Username);
        state.handle_key_event(28, true); // Enter
        assert_eq!(state.focus, GreeterFocus::Password);

        // F11 arms reboot confirmation; Escape dismisses without executing
        state.handle_key_event(EVDEV_KEY_F11, true);
        assert_eq!(
            state.active_power_confirm(Instant::now()),
            Some(PowerAction::Reboot)
        );
        state.handle_key_event(1, true); // Esc
        assert_eq!(state.active_power_confirm(Instant::now()), None);

        // Type 'a' + Return -> dispatches BeginLogin command to worker!
        state.handle_key_event(30, true);
        assert_eq!(state.password.char_count(), 1);
        state.handle_key_event(28, true);
        assert!(state.verifying);
        assert!(state.password.is_empty());

        match worker_rx.try_recv().expect("BeginLogin must be sent") {
            WorkerCmd::BeginLogin {
                username,
                secret,
                cmd,
                ..
            } => {
                assert_eq!(username, "alice");
                assert_eq!(secret.0, b"a");
                assert_eq!(cmd, vec!["niri-session"]);
            }
            _ => panic!("expected BeginLogin"),
        }

        // Simulate auth failure -> resets verifying & increments failed_attempts
        state.apply_worker_event(WorkerEvent::Failed {
            description: "Authentication failure".to_string(),
        });
        assert!(!state.verifying);
        assert_eq!(state.failed_attempts, 1);
        assert!(state.error_started.is_some());
    }

    #[test]
    fn battery_refresh_respects_30s_interval_and_marks_redraw_only_on_change() {
        let (mut state, _worker_rx) = make_test_state();
        let t0 = state.last_battery_poll;
        state.needs_redraw = false;

        // Before 30s elapsed: must NOT probe or schedule redraw.
        let mut called = false;
        assert!(!state.refresh_battery_with(t0 + Duration::from_secs(10), || {
            called = true;
            Some(BatteryStatus::from_percent(50, false))
        }));
        assert!(!called);
        assert!(!state.needs_redraw);

        // At 30s elapsed with a new battery value: updates state & requests redraw.
        let b1 = Some(BatteryStatus::from_percent(85, true));
        assert!(state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL, || b1));
        assert_eq!(state.battery_status, b1);
        assert!(state.needs_redraw);

        // Another 30s later with identical reading: polls cleanly but skips redundant redraw.
        state.needs_redraw = false;
        assert!(!state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL * 2, || b1));
        assert!(!state.needs_redraw);
    }
}
