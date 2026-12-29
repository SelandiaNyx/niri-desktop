//! Wayland thread delivering idle events to a nonblocking consumer callback.
//!
//! Spawns a dedicated `niridesk-wl-idle` thread woken by a non-blocking pipe so idle schedule
//! updates and shutdown never busy-poll or block the event consumer. Does NOT own Wayland protocol
//! dispatch ([`super::idle_watcher`]).

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::mpsc::{self as std_mpsc, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::clipboard::create_nonblocking_pipe;

use super::EffectsError;
use super::idle_watcher::{IdleEvent, IdlePowerSchedule, IdleTimeoutConfig, IdleWatcher};

enum IdleCommand {
    UpdateSchedule(Vec<IdleTimeoutConfig>),
    Shutdown,
}

/// Wayland thread delivering idle events to a nonblocking consumer callback.
pub struct IdleWatcherHandle {
    cmd_tx: std_mpsc::Sender<IdleCommand>,
    wakeup_write: OwnedFd,
    join_handle: Option<JoinHandle<()>>,
}

impl IdleWatcherHandle {
    /// The sink runs on the dedicated watcher thread. It must not block.
    /// Returning false terminates the loop when its consumer is gone.
    pub fn spawn(
        schedule: IdlePowerSchedule,
        mut deliver: impl FnMut(IdleEvent) -> bool + Send + 'static,
    ) -> Result<Self, EffectsError> {
        let configs = schedule.to_configs();
        let (wakeup_read, wakeup_write) = create_nonblocking_pipe()?;
        let (cmd_tx, cmd_rx) = std_mpsc::channel::<IdleCommand>();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), EffectsError>>(1);

        let join_handle = thread::Builder::new()
            .name("niridesk-wl-idle".to_string())
            .spawn(move || {
                let mut watcher = match IdleWatcher::connect(&configs) {
                    Ok(w) => {
                        let _ = init_tx.send(Ok(()));
                        w
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let mut installed = configs;
                let mut drain_buf = [0_u8; 64];
                let mut prepare_spin_streak = 0_u32;
                loop {
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(IdleCommand::UpdateSchedule(next_cfgs)) => {
                                // A generic refresh may send unchanged timers.
                                // Re-registering them would restart an idle countdown.
                                if next_cfgs != installed {
                                    match watcher.set_timeouts(&next_cfgs) {
                                        Ok(()) => installed = next_cfgs,
                                        Err(err) => tracing::warn!(error = %err, "failed to update Wayland idle timeouts"),
                                    }
                                }
                            }
                            Ok(IdleCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                            Err(TryRecvError::Empty) => break,
                        }
                    }

                    // Drain buffered Wayland events before `prepare_read()`, and only `poll()` when `Some(guard)`.
                    if watcher
                        .event_queue
                        .dispatch_pending(&mut watcher.state)
                        .is_err()
                    {
                        break;
                    }
                    for ev in std::mem::take(&mut watcher.state.events) {
                        if !deliver(ev) {
                            return;
                        }
                    }

                    let _ = watcher.conn.flush();
                    let Some(read_guard) = watcher.event_queue.prepare_read() else {
                        // Back off briefly if `prepare_read()` repeatedly yields `None` to avoid CPU spin.
                        prepare_spin_streak = prepare_spin_streak.saturating_add(1);
                        if prepare_spin_streak >= 8 {
                            thread::sleep(Duration::from_millis(1));
                        }
                        continue;
                    };
                    prepare_spin_streak = 0;
                    let mut pfds = [
                        libc::pollfd {
                            fd: read_guard.connection_fd().as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wakeup_read.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];

                    // SAFETY: Both FDs in `pfds` are valid open descriptors.
                    let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
                    if prc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if ((pfds[0].revents | pfds[1].revents) & libc::POLLNVAL) != 0 {
                        break;
                    }

                    if (pfds[1].revents & libc::POLLIN) != 0 {
                        // SAFETY: `wakeup_read` is valid and `drain_buf` is writable stack memory.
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
                        match read_guard.read() {
                            Ok(_) => {}
                            Err(wayland_client::backend::WaylandError::Io(err))
                                if err.kind() == io::ErrorKind::WouldBlock => {}
                            Err(_) => break,
                        }
                    }

                    if watcher
                        .event_queue
                        .dispatch_pending(&mut watcher.state)
                        .is_err()
                    {
                        break;
                    }
                    for ev in std::mem::take(&mut watcher.state.events) {
                        if !deliver(ev) {
                            return;
                        }
                    }
                }
            })?;

        init_rx.recv().map_err(|_| EffectsError::ChannelClosed)??;

        Ok(Self {
            cmd_tx,
            wakeup_write,
            join_handle: Some(join_handle),
        })
    }

    /// Dynamically hot-update the lock/DPMS/suspend idle schedule without restarting the daemon.
    pub fn update_schedule(&self, schedule: IdlePowerSchedule) -> Result<(), EffectsError> {
        self.cmd_tx
            .send(IdleCommand::UpdateSchedule(schedule.to_configs()))
            .map_err(|_| EffectsError::ChannelClosed)?;
        self.poke();
        Ok(())
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(IdleCommand::Shutdown);
        self.poke();
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }

    fn poke(&self) {
        let b = [1_u8];
        loop {
            // SAFETY: `wakeup_write` is a valid non-blocking pipe FD.
            let rc = unsafe { libc::write(self.wakeup_write.as_raw_fd(), b.as_ptr().cast(), 1) };
            if rc < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
    }
}

impl Drop for IdleWatcherHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
