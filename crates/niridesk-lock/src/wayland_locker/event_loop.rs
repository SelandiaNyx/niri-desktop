//! Public entrypoints and `poll()`-driven Wayland event loop for `wayland_locker`.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use wayland_client::{Connection, EventQueue};

use super::shm_surface::{ERROR_BANNER_DURATION, PamResultMsg, SessionLockError};
use super::state::LockerState;
use crate::media_status::LockStatusWorker;
use crate::security::SecretPasswordBuffer;
use crate::state_loader::{ClockSnapshot, load_visual_config};
use crate::xkb::XkbKeyboardState;

/// Run the live native `ext-session-lock-v1` Wayland session locker until PAM authentication succeeds.
pub fn run_wayland_session_locker(
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    username: String,
) -> Result<(), SessionLockError> {
    let locale = load_visual_config(None, None, None).locale;
    run_wayland_session_locker_with_locale(theme, wallpaper_path, username, locale)
}

/// Run the live native `ext-session-lock-v1` Wayland session locker with an explicit `UiLocale`.
pub fn run_wayland_session_locker_with_locale(
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    username: String,
    locale: UiLocale,
) -> Result<(), SessionLockError> {
    let xkb = XkbKeyboardState::new().ok_or(SessionLockError::XkbInitFailed)?;
    let (pam_wakeup_read, pam_wakeup_write) = create_nonblocking_pipe()?;
    let (pam_tx, pam_rx) = mpsc::channel::<PamResultMsg>();
    let wakeup_arc = Arc::new(pam_wakeup_write);
    let hide_media = load_visual_config(None, None, None).hide_media;
    let status_worker = LockStatusWorker::spawn(hide_media, Arc::clone(&wakeup_arc));
    let initial_status = status_worker
        .as_ref()
        .map(LockStatusWorker::snapshot)
        .unwrap_or_default();

    let conn = Connection::connect_to_env()?;
    let mut event_queue: EventQueue<LockerState> = conn.new_event_queue();
    let qh = event_queue.handle();

    let mut state = LockerState {
        theme,
        wallpaper_path,
        decoded_wallpaper: None,
        username,
        locale,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: None,
        keyboard: None,
        pointer: None,
        pointer_output: None,
        pointer_logical_pos: (0.0, 0.0),
        hovered_media_btn: None,
        lock_manager: None,
        fractional_manager: None,
        viewporter: None,
        session_lock: None,
        pending_outputs: Vec::new(),
        outputs: HashMap::new(),
        xkb,
        password: SecretPasswordBuffer::new(),
        caps_lock_active: false,
        active_layout_short: None,
        repeat_rate_hz: 35,
        repeat_delay_ms: 250,
        held_backspace_key: None,
        held_backspace_since: None,
        last_backspace_repeat: None,
        is_locked: false,
        lock_finished: false,
        unlocked_cleanly: false,
        verifying: false,
        verifying_started: None,
        verifying_char_count: 0,
        failed_attempts: 0,
        error_started: None,
        last_error_message: None,
        start_instant: Instant::now(),
        needs_redraw: false,
        hide_media,
        status_snapshot: initial_status,
        status_worker,
        pam_tx,
        pam_wakeup_write: wakeup_arc,
    };

    let _registry = conn.display().get_registry(&qh, ());
    event_queue.roundtrip(&mut state)?;

    if state.compositor.is_none() {
        return Err(SessionLockError::MissingGlobal("wl_compositor"));
    }
    if state.shm.is_none() {
        return Err(SessionLockError::MissingGlobal("wl_shm"));
    }
    let lock_mgr = state
        .lock_manager
        .as_ref()
        .ok_or(SessionLockError::MissingGlobal(
            "ext_session_lock_manager_v1",
        ))?
        .clone();

    // Acquire session lock and immediately create lock surfaces for all connected outputs!
    let session_lock = lock_mgr.lock(&qh, ());
    state.session_lock = Some(session_lock);

    let initial_outputs = std::mem::take(&mut state.pending_outputs);
    for (out_name, wl_out) in initial_outputs {
        state.bind_lock_surface_for_output(out_name, wl_out, &qh);
    }

    // Roundtrip to receive `configure` (and `preferred_scale`), render 4K buffers, and receive `locked`.
    event_queue.roundtrip(&mut state)?;
    if state.needs_redraw {
        state.render_all_configured_outputs(&qh);
        event_queue.roundtrip(&mut state)?;
    }

    if state.lock_finished && !state.is_locked {
        return Err(SessionLockError::LockRejectedByCompositor);
    }

    let mut pam_authenticated_pending_unlock = false;
    let mut last_rendered_minute = ClockSnapshot::now_for_locale(state.locale).hh_mm;
    let mut drain_buf = [0_u8; 64];

    loop {
        // 1. Check PAM background worker completion.
        while let Ok(msg) = pam_rx.try_recv() {
            if state.apply_pam_result(msg) {
                pam_authenticated_pending_unlock = true;
            }
        }

        // 1b. Pull latest off-thread battery & MPRIS status snapshot (non-blocking).
        state.sync_status_snapshot();

        // Per `ext_session_lock_v1` spec: `unlock_and_destroy` MUST ONLY be called after `locked` event!
        if pam_authenticated_pending_unlock && state.is_locked {
            if let Some(lock) = state.session_lock.take() {
                lock.unlock_and_destroy();
            }
            state.unlocked_cleanly = true;
            // Synchronize cleanly with compositor before tearing down surfaces and exiting!
            event_queue.roundtrip(&mut state)?;
            for (_, out) in state.outputs.drain() {
                out.destroy_all();
            }
            if let Some(kbd) = state.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
            if let Some(ptr) = state.pointer.take()
                && wayland_client::Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
            state.status_worker = None;
            let _ = conn.flush();
            return Ok(());
        }

        if state.lock_finished && !state.unlocked_cleanly {
            return Err(SessionLockError::LockRejectedByCompositor);
        }

        // 2. Handle held Backspace auto-repeat.
        let now = Instant::now();
        if let Some(held_t0) = state.held_backspace_since
            && !state.verifying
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
                    if state.password.pop_char() {
                        state.needs_redraw = true;
                    }
                }
            }
        }

        // 3. Check wall-clock minute rollover, expired auth error banner, or active animation frame.
        if let Some(err_t0) = state.error_started
            && now.saturating_duration_since(err_t0) >= ERROR_BANNER_DURATION
        {
            state.error_started = None;
            state.last_error_message = None;
            state.needs_redraw = true;
        }
        let cur_clock = ClockSnapshot::now_for_locale(state.locale);
        if cur_clock.hh_mm != last_rendered_minute {
            last_rendered_minute = cur_clock.hh_mm.clone();
            state.needs_redraw = true;
        }
        if state.is_animating(now) {
            state.needs_redraw = true;
        }

        if state.needs_redraw {
            state.render_all_configured_outputs(&qh);
        }

        conn.flush()?;

        // 4. Compute optimal `poll` timeout (`16ms` during active shake/spinner, `35ms` when
        // holding Backspace, otherwise sleep ~1000ms for 0.0% idle CPU!).
        let poll_timeout_ms = if state.is_animating(now) {
            16
        } else if state.held_backspace_since.is_some() {
            30
        } else if let Some(err_t0) = state.error_started
            && now.saturating_duration_since(err_t0) < ERROR_BANNER_DURATION
        {
            250
        } else {
            1000
        };

        // Drain already-buffered Wayland events before `prepare_read()` so we never block in `poll`
        // while events are waiting in the client queue.
        let Some(guard) = event_queue.prepare_read() else {
            event_queue.dispatch_pending(&mut state)?;
            continue;
        };
        let mut pfds = [
            libc::pollfd {
                fd: conn.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pam_wakeup_read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: Both `conn` and `pam_wakeup_read` are valid open file descriptors.
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, poll_timeout_ms) };
        if prc < 0 {
            drop(guard);
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(SessionLockError::Io(err));
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            // SAFETY: `pam_wakeup_read` is a valid non-blocking owned pipe fd, and `drain_buf`
            // is a valid writable stack slice of `drain_buf.len()` bytes.
            unsafe {
                while libc::read(
                    pam_wakeup_read.as_raw_fd(),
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
                Err(err) => return Err(SessionLockError::Backend(err)),
            }
        } else {
            drop(guard);
        }

        event_queue.dispatch_pending(&mut state)?;
    }
}
