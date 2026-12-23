//! Background `greetd` worker thread, wakeup pipe helper, and `poll()`-driven Wayland main loop
//! for `wayland_greeter`.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use niridesk_lock::security::{SecretPasswordBuffer, volatile_zeroize};
use niridesk_lock::state_loader::ClockSnapshot;
use niridesk_lock::xkb::XkbKeyboardState;
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use wayland_client::{Connection, EventQueue};

use super::shm_surface::{
    ERROR_BANNER_DURATION, GreeterRunConfig, POWER_CONFIRM_TIMEOUT, WaylandGreeterError,
    WorkerCmd, WorkerEvent,
};
use super::state::GreeterState;
use crate::ipc::{
    AuthFlowOutcome, GreetdClient, cancel_active_session, drive_challenge_response,
    drive_initial_login,
};
use crate::power_badge::probe_battery_status;
use crate::renderer::GreeterFocus;
use crate::session::{DesktopSession, LoginUser};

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
