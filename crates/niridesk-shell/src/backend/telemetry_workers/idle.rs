//! Idle notification worker. Coalesce reloads without blocking the Shell.
//! Use only the scoped power document. A failed read retains the previous
//! watcher and an empty schedule can be enabled again without a restart.

use super::super::launchers::SessionLockerHandle;
use niridesk_sys::{
    LogindManager, NiriClient, PowerTimersDocument, apps_and_store::MigratedPowerState,
};
use niridesk_wayland::{IdleEvent, IdlePowerSchedule, IdleStage, IdleWatcherHandle};
use std::{env, io, path::Path, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

fn load(root: &Path) -> io::Result<IdlePowerSchedule> {
    let document = PowerTimersDocument::open_in(root)?;
    let timers = document.values();
    document.check_current()?;
    Ok(schedule(timers))
}

fn schedule(timers: MigratedPowerState) -> IdlePowerSchedule {
    let minutes = |time: u32| (time != 0).then(|| Duration::from_secs(u64::from(time) * 60));
    IdlePowerSchedule {
        lock_timeout: minutes(timers.lock_minutes),
        dpms_off_timeout: minutes(timers.screen_minutes),
        suspend_timeout: minutes(timers.suspend_minutes),
        lock_ignores_inhibitors: false,
    }
}

fn reconcile<W>(
    slot: &mut Option<W>,
    next: io::Result<IdlePowerSchedule>,
    first: bool,
    update: impl FnOnce(&W, IdlePowerSchedule) -> bool,
    create: impl FnOnce(IdlePowerSchedule) -> Option<W>,
) {
    let value = match next {
        Ok(next) => next,
        Err(_) if first && slot.is_none() => {
            // Broken preferences at login must not turn off session locking.
            // An unknown timeout cannot authorize automatic suspend or DPMS.
            schedule(MigratedPowerState {
                screen_minutes: 0,
                suspend_minutes: 0,
                ..Default::default()
            })
        }
        Err(_) => return,
    };
    if let Some(handle) = slot.as_ref()
        && update(handle, value)
    {
        return;
    }
    if value.to_configs().is_empty() {
        return;
    }
    // Try one new subscription only when absent or a previous worker's
    // channel has closed. Never discard a functioning handle on failure.
    if let Some(handle) = create(value) {
        *slot = Some(handle);
    }
}

pub(super) fn start(
    allowed: bool,
    niri_idle: Option<NiriClient>,
    logind_idle: Option<LogindManager>,
    locker: SessionLockerHandle,
    mut inh_rx: watch::Receiver<niridesk_ipc::SceneAwake>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<watch::Sender<()>> {
    if !allowed || env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    let (port, mut requests) = watch::channel(());
    let (idle_tx, mut idle_rx) = mpsc::unbounded_channel();
    bg_tasks.push(tokio::spawn(async move {
        let mut slot = None;
        let mut first = true;
        loop {
            let events = idle_tx.clone();
            let result = tokio::task::spawn_blocking(move || {
                let next = load(&niridesk_sys::state_root_dir());
                reconcile(
                    &mut slot,
                    next,
                    first,
                    |watcher: &IdleWatcherHandle, value| watcher.update_schedule(value).is_ok(),
                    |value| IdleWatcherHandle::spawn(value, move |ev| events.send(ev).is_ok()).ok(),
                );
                slot
            })
            .await;
            let Ok(current) = result else {
                return;
            };
            slot = current;
            first = false;
            if requests.changed().await.is_err() {
                return;
            }
        }
    }));
    bg_tasks.push(tokio::spawn(async move {
        while let Some(ev) = idle_rx.recv().await {
            if matches!(ev, IdleEvent::Resumed(IdleStage::DpmsOff)) {
                if let Some(ref niri) = niri_idle {
                    let _ = niri.set_monitors_powered(true).await;
                }
                continue;
            }
            if inhibited(*inh_rx.borrow_and_update(), &ev) {
                continue;
            }
            match ev {
                IdleEvent::Idled(IdleStage::Lock) => {
                    locker.spawn_detached();
                }
                IdleEvent::Idled(IdleStage::DpmsOff) => {
                    if let Some(ref niri) = niri_idle {
                        let _ = niri.set_monitors_powered(false).await;
                    }
                }
                IdleEvent::Idled(IdleStage::Suspend) => {
                    if let Some(ref lg) = logind_idle {
                        let _ = lg.suspend().await;
                    }
                }
                _ => {}
            }
        }
    }));
    Some(port)
}

// A stay-awake request is never permission to remove authentication.
// Leave both the automatic locker and wake notifications on their old path.
fn inhibited(owner: niridesk_ipc::SceneAwake, ev: &IdleEvent) -> bool {
    owner != niridesk_ipc::SceneAwake::Available
        && matches!(
            ev,
            IdleEvent::Idled(IdleStage::DpmsOff | IdleStage::Suspend)
        )
}

#[cfg(test)]
mod tests;
