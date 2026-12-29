//! Multi-timeout Wayland idle watcher (`ext-idle-notify-v1` v2/v1) and surface inhibitor
//! (`zwp-idle-inhibit-v1`).
//!
//! Owns `IdleStage`, `IdleTimeoutConfig`, `IdlePowerSchedule`, `IdleEvent`,
//! `SurfaceIdleInhibitor`, and `IdleWatcher`. Does NOT own the background Tokio bridge thread
//! ([`super::idle_handle`]), gamma LUT control ([`super::gamma`]), or blur regions ([`super::blur`]).

mod publish;

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::time::Duration;

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

use crate::official::ext_idle_notify_v1::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use crate::official::zwp_idle_inhibit_v1::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};

use super::EffectsError;

/// Semantic stage of the multi-timeout session idle pipeline (replaces `swayidle` x2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdleStage {
    /// Lock the session (`niridesk-lock`).
    Lock,
    /// Power off monitors via Niri `PowerOffMonitors` / DPMS (`PowerOnMonitors` on resume).
    DpmsOff,
    /// Suspend system via `org.freedesktop.login1.Manager.Suspend`.
    Suspend,
    /// Custom caller-defined timer slot.
    Custom(u16),
}

/// Configuration for a single `ext_idle_notifier_v1` timeout registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleTimeoutConfig {
    pub stage: IdleStage,
    pub timeout: Duration,
    /// When `true` and the compositor advertises `ext_idle_notifier_v1` >= v2 (verified v2 on Niri 26.04),
    /// registers via `get_input_idle_notification` so app idle inhibitors are bypassed (e.g. mandatory lock).
    pub ignore_inhibitors: bool,
}

/// High-level 3-tier power schedule matching `~/.local/state/niridesk/power.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdlePowerSchedule {
    pub lock_timeout: Option<Duration>,
    pub dpms_off_timeout: Option<Duration>,
    pub suspend_timeout: Option<Duration>,
    pub lock_ignores_inhibitors: bool,
}

impl Default for IdlePowerSchedule {
    fn default() -> Self {
        Self {
            lock_timeout: Some(Duration::from_secs(10 * 60)),
            dpms_off_timeout: Some(Duration::from_secs(15 * 60)),
            suspend_timeout: Some(Duration::from_secs(30 * 60)),
            lock_ignores_inhibitors: false,
        }
    }
}

/// Convert a [`Duration`] to an `ext_idle_notifier_v1` timeout in milliseconds.
///
/// Returns `None` for `Duration::ZERO` (disabled). Non-zero durations round up via ceiling
/// division and clamp to `[1, u32::MAX]` so sub-millisecond values (e.g. `Duration::from_nanos(1)`)
/// never truncate to `0 ms` and fire immediately, and extreme durations (e.g. `Duration::MAX`)
/// saturate cleanly instead of overflowing `u32`.
pub(super) fn duration_to_idle_timeout_ms(d: Duration) -> Option<u32> {
    if d.is_zero() {
        return None;
    }
    let ms = d.as_nanos().div_ceil(1_000_000).clamp(1, u32::MAX as u128);
    Some(ms as u32)
}

impl IdlePowerSchedule {
    /// Expand into concrete `IdleTimeoutConfig` entries (skipping disabled/`0s` tiers and
    /// normalizing non-zero durations to ceiling milliseconds in `[1, u32::MAX]`).
    pub fn to_configs(self) -> Vec<IdleTimeoutConfig> {
        let mut out = Vec::with_capacity(3);
        let tiers = [
            (
                IdleStage::Lock,
                self.lock_timeout,
                self.lock_ignores_inhibitors,
            ),
            (IdleStage::DpmsOff, self.dpms_off_timeout, false),
            (IdleStage::Suspend, self.suspend_timeout, false),
        ];
        for (stage, timeout, ignore_inhibitors) in tiers {
            if let Some(ms) = timeout.and_then(duration_to_idle_timeout_ms) {
                out.push(IdleTimeoutConfig {
                    stage,
                    timeout: Duration::from_millis(u64::from(ms)),
                    ignore_inhibitors,
                });
            }
        }
        out
    }
}

/// Event emitted when a configured idle timeout fires or user input resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    Idled(IdleStage),
    Resumed(IdleStage),
}

pub(super) struct IdleWaylandState {
    seat: Option<wl_seat::WlSeat>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    idle_notifier: Option<ExtIdleNotifierV1>,
    inhibit_manager: Option<ZwpIdleInhibitManagerV1>,
    active_notifications: Vec<ExtIdleNotificationV1>,
    pub(super) events: Vec<IdleEvent>,
}

impl IdleWaylandState {
    fn new() -> Self {
        Self {
            seat: None,
            compositor: None,
            shm: None,
            idle_notifier: None,
            inhibit_manager: None,
            active_notifications: Vec::new(),
            events: Vec::new(),
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for IdleWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(8), qh, ()));
                }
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
                "ext_idle_notifier_v1" if state.idle_notifier.is_none() => {
                    state.idle_notifier = Some(registry.bind::<ExtIdleNotifierV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                "zwp_idle_inhibit_manager_v1" if state.inhibit_manager.is_none() => {
                    state.inhibit_manager = Some(registry.bind::<ZwpIdleInhibitManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(IdleWaylandState: ignore wl_seat::WlSeat);
delegate_noop!(IdleWaylandState: wl_compositor::WlCompositor);
delegate_noop!(IdleWaylandState: ignore wl_shm::WlShm);
delegate_noop!(IdleWaylandState: wl_shm_pool::WlShmPool);
delegate_noop!(IdleWaylandState: ignore wl_buffer::WlBuffer);
delegate_noop!(IdleWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(IdleWaylandState: ExtIdleNotifierV1);
delegate_noop!(IdleWaylandState: ZwpIdleInhibitManagerV1);
delegate_noop!(IdleWaylandState: ZwpIdleInhibitorV1);

impl Dispatch<ExtIdleNotificationV1, IdleStage> for IdleWaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        stage: &IdleStage,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // An old registration may already have queued an event when the
        // schedule changed. Its stage name alone is not a current identity.
        if !state
            .active_notifications
            .iter()
            .any(|item| item.id() == proxy.id())
        {
            return;
        }
        match event {
            ext_idle_notification_v1::Event::Idled => state.events.push(IdleEvent::Idled(*stage)),
            ext_idle_notification_v1::Event::Resumed => {
                state.events.push(IdleEvent::Resumed(*stage));
            }
            _ => {}
        }
    }
}

/// RAII handle wrapping a `ZwpIdleInhibitorV1` bound to a specific `WlSurface`.
pub struct SurfaceIdleInhibitor {
    inhibitor: ZwpIdleInhibitorV1,
}

impl SurfaceIdleInhibitor {
    /// Create a Wayland idle inhibitor on `surface` using `manager`.
    pub fn new<S>(
        manager: &ZwpIdleInhibitManagerV1,
        surface: &wl_surface::WlSurface,
        qh: &QueueHandle<S>,
    ) -> Self
    where
        S: Dispatch<ZwpIdleInhibitorV1, ()> + 'static,
    {
        let inhibitor = manager.create_inhibitor(surface, qh, ());
        Self { inhibitor }
    }

    pub fn raw(&self) -> &ZwpIdleInhibitorV1 {
        &self.inhibitor
    }
}

impl Drop for SurfaceIdleInhibitor {
    fn drop(&mut self) {
        self.inhibitor.destroy();
    }
}

/// Multi-timeout Wayland idle watcher (`ext_idle_notifier_v1` v2/v1) + optional Stay-Awake surface inhibitor.
pub struct IdleWatcher {
    pub(super) conn: Connection,
    pub(super) event_queue: EventQueue<IdleWaylandState>,
    qh: QueueHandle<IdleWaylandState>,
    pub(super) state: IdleWaylandState,
    notifier_version: u32,
    inhibitor_surface: Option<wl_surface::WlSurface>,
    inhibitor_shm_pool: Option<wl_shm_pool::WlShmPool>,
    inhibitor_buffer: Option<wl_buffer::WlBuffer>,
    inhibitor: Option<SurfaceIdleInhibitor>,
}

impl IdleWatcher {
    /// Connect to Wayland and configure initial idle timeout stages.
    pub fn connect(configs: &[IdleTimeoutConfig]) -> Result<Self, EffectsError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn, configs)
    }

    /// Initialize `IdleWatcher` over an existing Wayland `Connection`.
    pub fn from_connection(
        conn: Connection,
        configs: &[IdleTimeoutConfig],
    ) -> Result<Self, EffectsError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = IdleWaylandState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.seat.is_none() {
            return Err(EffectsError::MissingGlobal("wl_seat"));
        }
        let notifier_version = state
            .idle_notifier
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("ext_idle_notifier_v1"))?
            .version();

        let mut watcher = Self {
            conn,
            event_queue,
            qh,
            state,
            notifier_version,
            inhibitor_surface: None,
            inhibitor_shm_pool: None,
            inhibitor_buffer: None,
            inhibitor: None,
        };
        watcher.set_timeouts(configs)?;
        Ok(watcher)
    }

    /// Negotiated `ext_idle_notifier_v1` version (`2` supports `get_input_idle_notification`).
    pub const fn notifier_version(&self) -> u32 {
        self.notifier_version
    }

    /// Borrow the underlying Wayland socket FD.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.conn.as_fd()
    }

    /// Publish a replacement only after queuing all the new subscriptions.
    pub fn set_timeouts(&mut self, configs: &[IdleTimeoutConfig]) -> Result<(), EffectsError> {
        let mut next = Vec::with_capacity(configs.len());
        let seat = self
            .state
            .seat
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("wl_seat"))?;
        let notifier = self
            .state
            .idle_notifier
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("ext_idle_notifier_v1"))?;

        for cfg in configs {
            let Some(ms) = duration_to_idle_timeout_ms(cfg.timeout) else {
                continue;
            };
            let notif = if cfg.ignore_inhibitors && self.notifier_version >= 2 {
                notifier.get_input_idle_notification(ms, seat, &self.qh, cfg.stage)
            } else {
                notifier.get_idle_notification(ms, seat, &self.qh, cfg.stage)
            };
            next.push(notif);
        }
        publish::replace(
            &mut self.state.active_notifications,
            next,
            || self.conn.flush().map_err(EffectsError::from),
            |old| old.destroy(),
        )
    }

    /// Create an inhibitor handle bound to a caller-owned `wl_surface` (e.g. Spatial Rail surface).
    pub fn create_surface_inhibitor(
        &self,
        surface: &wl_surface::WlSurface,
    ) -> Result<SurfaceIdleInhibitor, EffectsError> {
        let mgr = self
            .state
            .inhibit_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwp_idle_inhibit_manager_v1"))?;
        let handle = SurfaceIdleInhibitor::new(mgr, surface, &self.qh);
        let _ = self.conn.flush();
        Ok(handle)
    }

    /// Toggle an internal Stay-Awake inhibitor on `surface` (or on an internal Wayland surface).
    pub fn set_inhibited_on_surface(
        &mut self,
        surface: Option<&wl_surface::WlSurface>,
        active: bool,
    ) -> Result<bool, EffectsError> {
        if !active {
            self.inhibitor = None;
            if let Some(buf) = self.inhibitor_buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = self.inhibitor_shm_pool.take() {
                pool.destroy();
            }
            if let Some(surf) = self.inhibitor_surface.take() {
                surf.destroy();
            }
            self.conn.flush()?;
            return Ok(false);
        }

        if self.inhibitor.is_some() {
            return Ok(true);
        }

        let mgr = self
            .state
            .inhibit_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwp_idle_inhibit_manager_v1"))?;

        let target_surface = if let Some(ext_surf) = surface {
            ext_surf.clone()
        } else {
            // Per `idle-inhibit-unstable-v1`, an inhibitor only takes effect on a mapped visible
            // surface on an output. Do not silently claim inhibition succeeded with a dead surface.
            return Err(EffectsError::InvalidState(
                "zwp_idle_inhibit_manager_v1 requires an active mapped wl_surface",
            ));
        };

        self.inhibitor = Some(SurfaceIdleInhibitor::new(mgr, &target_surface, &self.qh));
        self.conn.flush()?;
        Ok(true)
    }

    /// Poll and dispatch pending `IdleEvent`s.
    pub fn dispatch_timeout(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Vec<IdleEvent>, EffectsError> {
        self.conn.flush()?;
        if let Some(guard) = self.event_queue.prepare_read() {
            let timeout_ms = match timeout {
                None => -1,
                Some(d) => d.as_millis().min(i32::MAX as u128) as i32,
            };
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` references the live Wayland socket FD.
            let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    drop(guard);
                    return Ok(Vec::new());
                }
                return Err(EffectsError::Io(err));
            }
            if rc > 0 {
                if (pfd.revents & libc::POLLNVAL) != 0 {
                    drop(guard);
                    return Err(EffectsError::Io(io::Error::from_raw_os_error(libc::EBADF)));
                }
                if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                    match guard.read() {
                        Ok(_) => {}
                        Err(wayland_client::backend::WaylandError::Io(err))
                            if err.kind() == io::ErrorKind::WouldBlock => {}
                        Err(err) => return Err(EffectsError::Backend(err)),
                    }
                }
            }
        }
        self.event_queue.dispatch_pending(&mut self.state)?;
        Ok(std::mem::take(&mut self.state.events))
    }
}

impl Drop for IdleWatcher {
    fn drop(&mut self) {
        self.inhibitor = None;
        if let Some(buf) = self.inhibitor_buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.inhibitor_shm_pool.take() {
            pool.destroy();
        }
        if let Some(surf) = self.inhibitor_surface.take() {
            surf.destroy();
        }
        for notif in self.state.active_notifications.drain(..) {
            notif.destroy();
        }
        let _ = self.conn.flush();
    }
}
