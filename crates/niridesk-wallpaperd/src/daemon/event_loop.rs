//! Blocking `libc::poll` Wayland + Tokio IPC bridge main loop for `niridesk-wallpaperd`.

use std::ffi::c_void;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::Arc;
use std::thread;

use tokio::sync::{broadcast, mpsc, watch};
use wayland_client::{Connection, EventQueue};

use crate::ipc::{
    IncomingIpcCommand, IpcError, WallpaperEvent, bind_private_socket, run_ipc_server,
};
use crate::renderer::EglState;

use super::{DaemonApp, DaemonConfig, DaemonError, create_wakeup_pipe, drain_wakeup_pipe};

/// Run the full native Wayland + libmpv + EGL/GLES 3.2 + NDJSON IPC wallpaper daemon.
pub fn run_daemon(config: DaemonConfig) -> Result<(), DaemonError> {
    if config.managed_parent.is_some() && config.initial_wallpaper.is_some() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    let conn = Connection::connect_to_env()?;
    let wl_display_ptr = conn.backend().display_ptr().cast::<c_void>();

    // SAFETY: `conn` outlives `egl` for the entire lifetime of `run_daemon`.
    let egl = unsafe { EglState::new_wayland(wl_display_ptr)? };

    let (wakeup_read, wakeup_write) = create_wakeup_pipe()?;
    let wakeup_write = Arc::new(std::fs::File::from(wakeup_write));
    let ipc_wakeup = Arc::clone(&wakeup_write);

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<IncomingIpcCommand>(32);
    let (event_tx, _event_rx) = broadcast::channel::<WallpaperEvent>(128);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Spawn dedicated Tokio runtime for the Unix-socket NDJSON IPC server & POSIX signals.
    let ipc_socket_path = config.socket_path.clone();
    let ipc_event_tx = event_tx.clone();
    let ipc_shutdown_tx = shutdown_tx.clone();
    let ipc_ready_tx = std::sync::mpsc::sync_channel::<Result<(), IpcError>>(1);
    let (ready_sender, ready_receiver) = ipc_ready_tx;

    let ipc_thread = thread::Builder::new()
        .name("wallpaperd-ipc".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = ready_sender.send(Err(IpcError::Io(err)));
                    return;
                }
            };

            rt.block_on(async move {
                let listener = match bind_private_socket(&ipc_socket_path).await {
                    Ok(l) => {
                        let _ = ready_sender.send(Ok(()));
                        l
                    }
                    Err(err) => {
                        let _ = ready_sender.send(Err(err));
                        return;
                    }
                };

                // Graceful SIGTERM / SIGINT bridge into daemon wakeup pipe.
                let sig_shutdown = ipc_shutdown_tx.clone();
                let signal_wakeup = Arc::clone(&ipc_wakeup);
                tokio::spawn(async move {
                    let mut sigterm =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                            .ok();
                    let mut sigint =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
                            .ok();
                    tokio::select! {
                        _ = async {
                            if let Some(ref mut s) = sigterm {
                                let _ = s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                        _ = async {
                            if let Some(ref mut s) = sigint {
                                let _ = s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                    }
                    // Signal shutdown out of band so even a saturated command
                    // queue can never discard SIGTERM. Publish before waking.
                    let _ = sig_shutdown.send(true);
                    let _ = (&*signal_wakeup).write(&[1]);
                });

                run_ipc_server(
                    listener,
                    ipc_socket_path,
                    cmd_tx,
                    ipc_event_tx,
                    shutdown_rx,
                    Some(ipc_wakeup),
                )
                .await;
            });
        })?;

    match ready_receiver.recv() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(DaemonError::Ipc(err)),
        Err(_) => {
            return Err(DaemonError::Io(io::Error::other(
                "IPC thread terminated before binding socket",
            )));
        }
    }

    let mut event_queue: EventQueue<DaemonApp> = conn.new_event_queue();
    let qh = event_queue.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());

    let mut app = DaemonApp::new(config, egl, Arc::clone(&wakeup_write), event_tx);

    // Initial roundtrip discovers compositor, layer-shell, viewporter, fractional-scale, and outputs.
    if let Err(err) = event_queue.roundtrip(&mut app) {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(err.into());
    }
    if app.compositor.is_none() {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(DaemonError::MissingGlobal("wl_compositor"));
    }
    if app.layer_shell.is_none() {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(DaemonError::MissingGlobal("zwlr_layer_shell_v1"));
    }
    // Now that optional globals (`wp_viewporter`, `wp_fractional_scale_manager_v1`) have arrived,
    // bind all startup `wl_output`s into layer surfaces before the second roundtrip.
    app.flush_pending_outputs(&qh);
    // Second roundtrip receives initial wl_output names & zwlr_layer_surface_v1 configures.
    if let Err(err) = event_queue.roundtrip(&mut app) {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(err.into());
    }

    let wl_fd = conn.as_fd().as_raw_fd();
    let wake_fd = wakeup_read.as_raw_fd();

    let mut loop_err: Option<DaemonError> = None;
    while !app.should_shutdown && !*shutdown_tx.borrow() {
        app.expire_reservation();
        app.expire_crossfades();
        if app.should_shutdown {
            break;
        }
        // 1. Limit each batch so sustained traffic cannot starve Wayland.
        // An abandoned command that timed out in the queue must not apply.
        for _ in 0..32 {
            let Ok(cmd) = cmd_rx.try_recv() else { break };
            if cmd.reply_tx.is_closed() {
                continue;
            }
            let resp = app.handle_ipc_command(cmd.request, cmd.caller.as_ref());
            let _ = cmd.reply_tx.send(resp);
            if app.should_shutdown || *shutdown_tx.borrow() {
                break;
            }
        }
        if app.should_shutdown || *shutdown_tx.borrow() {
            break;
        }

        // 2. Drain libmpv events (EOF, dimension reconfig, errors) before rendering.
        app.advance_reservation(&qh);
        app.process_mpv_events();

        // 3. Render ready outputs (paused/static settled outputs skip frame callbacks for ~0% load).
        app.render_ready_outputs(&qh);

        // 4. Dispatch pending Wayland events and flush outgoing requests.
        if let Err(err) = event_queue.dispatch_pending(&mut app) {
            loop_err = Some(err.into());
            break;
        }
        let _ = conn.flush();

        if app.should_shutdown {
            break;
        }

        // Drain any Wayland events already buffered in libwayland (e.g. by `eglSwapBuffers`)
        // BEFORE blocking in `poll(2)`, preventing lost-event deadlocks.
        let read_guard = {
            let mut g = None;
            let mut dispatch_err = None;
            for _ in 0..8 {
                if let Some(guard) = event_queue.prepare_read() {
                    g = Some(guard);
                    break;
                }
                if let Err(err) = event_queue.dispatch_pending(&mut app) {
                    dispatch_err = Some(err);
                    break;
                }
            }
            if let Some(err) = dispatch_err {
                loop_err = Some(err.into());
                break;
            }
            if g.is_none() {
                continue;
            }
            g
        };

        // 5. Block cleanly in `poll(2)` until Wayland, IPC, or libmpv wakes us.
        let timeout_ms = app.managed_timeout(app.compute_poll_timeout_ms());
        let mut pfds = [
            libc::pollfd {
                fd: wl_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                // poll ignores a negative descriptor for standalone
                // daemons and already frozen, unclaimed sessions.
                fd: app.owner_fd().map_or(-1, |fd| fd.as_raw_fd()),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: pfds is a writable array. The app owns the optional
        // pidfd through this call. No command can replace it concurrently.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            drop(read_guard);
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            loop_err = Some(DaemonError::Io(err));
            break;
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            drain_wakeup_pipe(wake_fd);
        }

        if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP)) != 0 {
            drop(read_guard);
            tracing::info!("Wayland display closed; shutting down niridesk-wallpaperd");
            break;
        }

        if pfds[2].revents != 0 {
            // Discard the Wayland read guard before any EGL cleanup.
            // The queued socket events are still readable on the next turn.
            drop(read_guard);
            if let Err(err) = app.owner_woke(pfds[2].revents) {
                loop_err = Some(DaemonError::Io(err));
                break;
            }
            continue;
        }

        if (pfds[0].revents & libc::POLLIN) != 0 {
            if let Some(guard) = read_guard
                && let Err(err) = guard.read()
            {
                tracing::warn!("Wayland read error: {err}");
                break;
            }
            if let Err(err) = event_queue.dispatch_pending(&mut app) {
                loop_err = Some(err.into());
                break;
            }
        } else {
            drop(read_guard);
        }
    }

    app.teardown_all();
    let _ = shutdown_tx.send(true);
    // Keep `wakeup_write` alive until IPC server exits on ALL exit paths (prevents FD UAF).
    let _ = ipc_thread.join();
    drop(wakeup_write);
    drop(wakeup_read);
    if let Some(err) = loop_err {
        return Err(err);
    }
    Ok(())
}
