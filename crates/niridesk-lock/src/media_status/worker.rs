//! Off-thread `LockStatusWorker` running a lightweight `current_thread` Tokio runtime so MPRIS
//! D-Bus queries and transport commands never block Wayland rendering or Linux-PAM unlock.
//!
//! ## Safety & Shutdown Invariant
//! - An `AtomicBool` `stop` flag guarantees immediate post-unlock termination even when the
//!   bounded command queue is full.
//! - `Drop` never blocks indefinitely waiting on a hung D-Bus media player.

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use niridesk_ipc::MediaCommand;
use niridesk_sys::{MprisController, is_excluded_mpris_bus_name};

use super::battery::{BatterySnapshot, probe_system_battery};
use super::mpris_snapshot::NowPlayingSnapshot;

/// Default refresh interval for battery sysfs + MPRIS snapshots while locked.
const STATUS_POLL_INTERVAL: Duration = Duration::from_millis(2500);

/// Immutable snapshot delivered from the background status worker to `LockerState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockStatusSnapshot {
    pub battery: Option<BatterySnapshot>,
    pub media: Option<NowPlayingSnapshot>,
}

enum WorkerCommand {
    Media {
        cmd: MediaCommand,
        target_bus: Option<String>,
    },
    Shutdown,
}

/// Non-blocking background worker polling `/sys/class/power_supply` and (unless hidden)
/// session `org.mpris.MediaPlayer2` strictly off the Wayland/PAM hot paths.
pub struct LockStatusWorker {
    latest: Arc<Mutex<LockStatusSnapshot>>,
    stop: Arc<AtomicBool>,
    cmd_tx: SyncSender<WorkerCommand>,
    join_handle: Option<JoinHandle<()>>,
}

impl LockStatusWorker {
    /// Spawn the background status worker, waking the Wayland `poll()` loop via `wakeup_write`
    /// whenever the aggregated battery or media snapshot changes.
    ///
    /// Returns `None` cleanly if spawning fails so session lock never aborts over optional chrome.
    pub fn spawn(hide_media: bool, wakeup_write: Arc<OwnedFd>) -> Option<Self> {
        // Perform a fast, zero-DBus initial sysfs battery read synchronously so the very first
        // lock frame already shows the laptop battery badge without flickering in 2.5s later.
        let initial_snapshot = LockStatusSnapshot {
            battery: probe_system_battery(),
            media: None,
        };
        let latest = Arc::new(Mutex::new(initial_snapshot));
        let stop = Arc::new(AtomicBool::new(false));
        let latest_worker = Arc::clone(&latest);
        let stop_worker = Arc::clone(&stop);
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<WorkerCommand>(8);

        let join_handle = thread::Builder::new()
            .name("niridesk-lock-status".to_string())
            .spawn(move || {
                run_status_worker_loop(hide_media, stop_worker, latest_worker, cmd_rx, wakeup_write);
            })
            .ok()?;

        Some(Self {
            latest,
            stop,
            cmd_tx,
            join_handle: Some(join_handle),
        })
    }

    /// Read the most recent snapshot without blocking on I/O or D-Bus.
    pub fn snapshot(&self) -> LockStatusSnapshot {
        self.latest
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Queue a non-blocking MPRIS transport command (`Previous` / `PlayPause` / `Next`).
    pub fn send_media_command(&self, cmd: MediaCommand, target_bus: Option<String>) {
        let _ = self.cmd_tx.try_send(WorkerCommand::Media { cmd, target_bus });
    }
}

impl Drop for LockStatusWorker {
    fn drop(&mut self) {
        // Set stop flag BEFORE try_send so a full command queue cannot prevent post-unlock halt.
        self.stop.store(true, Ordering::Release);
        let _ = self.cmd_tx.try_send(WorkerCommand::Shutdown);
        // Never block unlock indefinitely waiting on a hung D-Bus player: detach thread cleanly.
        let _ = self.join_handle.take();
    }
}

fn write_wakeup_byte(fd: &OwnedFd) {
    let one = [1_u8];
    // SAFETY: `fd` is kept alive via `Arc<OwnedFd>`.
    unsafe {
        let _ = libc::write(fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
    }
}

fn publish_snapshot(
    latest: &Arc<Mutex<LockStatusSnapshot>>,
    wakeup_write: &OwnedFd,
    next: LockStatusSnapshot,
) {
    let changed = if let Ok(mut guard) = latest.lock() {
        if *guard != next {
            *guard = next;
            true
        } else {
            false
        }
    } else {
        false
    };
    if changed {
        write_wakeup_byte(wakeup_write);
    }
}

fn run_status_worker_loop(
    hide_media: bool,
    stop: Arc<AtomicBool>,
    latest: Arc<Mutex<LockStatusSnapshot>>,
    cmd_rx: Receiver<WorkerCommand>,
    wakeup_write: Arc<OwnedFd>,
) {
    let rt_opt = if hide_media {
        None
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
    };

    let mut mpris_client: Option<MprisController> = None;

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let battery = probe_system_battery();
        let media = if hide_media {
            None
        } else if let Some(rt) = rt_opt.as_ref() {
            rt.block_on(query_active_mpris(&mut mpris_client))
        } else {
            None
        };

        publish_snapshot(&latest, &wakeup_write, LockStatusSnapshot { battery, media });

        if stop.load(Ordering::Acquire) {
            break;
        }

        match cmd_rx.recv_timeout(STATUS_POLL_INTERVAL) {
            Ok(WorkerCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(WorkerCommand::Media { cmd, target_bus }) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if !hide_media
                    && let Some(rt) = rt_opt.as_ref()
                {
                    rt.block_on(dispatch_mpris_command(
                        &mut mpris_client,
                        cmd,
                        target_bus.as_deref(),
                    ));
                    // Give the player a brief beat to emit updated metadata before immediate refresh.
                    thread::sleep(Duration::from_millis(80));
                }
                // Drain any coalesced extra commands without hanging on shutdown.
                loop {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    match cmd_rx.try_recv() {
                        Ok(WorkerCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                        Ok(WorkerCommand::Media {
                            cmd: extra,
                            target_bus: extra_bus,
                        }) => {
                            if !hide_media
                                && let Some(rt) = rt_opt.as_ref()
                            {
                                rt.block_on(dispatch_mpris_command(
                                    &mut mpris_client,
                                    extra,
                                    extra_bus.as_deref(),
                                ));
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

async fn ensure_mpris_client(slot: &mut Option<MprisController>) -> Option<&MprisController> {
    if slot.is_none() {
        let res = tokio::time::timeout(
            Duration::from_millis(500),
            MprisController::connect_session(),
        )
        .await;
        if let Ok(Ok(client)) = res {
            *slot = Some(client);
        }
    }
    slot.as_ref()
}

async fn query_active_mpris(slot: &mut Option<MprisController>) -> Option<NowPlayingSnapshot> {
    let client = ensure_mpris_client(slot).await?;
    let res = tokio::time::timeout(Duration::from_millis(600), client.active_track()).await;
    match res {
        Ok(Ok(Some(track))) => NowPlayingSnapshot::from_mpris_track(&track),
        Ok(Ok(None)) => None,
        Ok(Err(_)) | Err(_) => {
            // Reset broken session bus client so next tick can reconnect cleanly.
            *slot = None;
            None
        }
    }
}

async fn dispatch_mpris_command(
    slot: &mut Option<MprisController>,
    cmd: MediaCommand,
    target_bus: Option<&str>,
) {
    let Some(client) = ensure_mpris_client(slot).await else {
        return;
    };
    let safe_target = target_bus.filter(|b| !is_excluded_mpris_bus_name(b));
    let res = tokio::time::timeout(
        Duration::from_millis(500),
        client.dispatch(cmd, safe_target),
    )
    .await;
    if !matches!(res, Ok(Ok(()))) {
        *slot = None;
    }
}
