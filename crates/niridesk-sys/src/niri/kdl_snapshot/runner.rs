//! One-shot Linux event sources for the non-ephemeral shell. Watch the
//! policy's directory so an atomic replacement wakes us. A disabled policy
//! has no running clock or polling loop. All storage stays on blocking workers.

use super::{calendar::now, manager::NiriSnapshotManager};
use crate::SnapshotScheduleDocument;
use rustix::{
    fs::inotify::{self, CreateFlags, Reader, WatchFlags},
    time::{self, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec},
};
use std::{io, mem::MaybeUninit, os::fd::OwnedFd, path::Path, time::Duration};
use tokio::io::{Interest, unix::AsyncFd};

fn register(fd: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: only freshly created, nonblocking inotify and timer descriptors
    // reach here. AsyncFd owns the sole handle for its full registration.
    // We never replace it, duplicate it or retain a raw fd after destruction.
    unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }
        .map_err(|error| error.into_parts().1)
}

fn watch(root: &Path) -> io::Result<OwnedFd> {
    let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    inotify::add_watch(
        &fd,
        root,
        WatchFlags::ONLYDIR
            | WatchFlags::DONT_FOLLOW
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO
            | WatchFlags::MOVED_FROM
            | WatchFlags::DELETE
            | WatchFlags::MOVE_SELF
            | WatchFlags::DELETE_SELF,
    )?;
    Ok(fd)
}

async fn changed(watcher: &AsyncFd<OwnedFd>) -> io::Result<()> {
    loop {
        let relevant = watcher
            .async_io(Interest::READABLE, |fd| {
                let mut buffer = [MaybeUninit::uninit(); 8192];
                let mut reader = Reader::new(fd, &mut buffer);
                loop {
                    let event = reader.next()?;
                    // Overflow or a replaced directory requires a fresh watch.
                    if event.file_name().is_none_or(|v| {
                        v.to_bytes() == SnapshotScheduleDocument::FILENAME.as_bytes()
                    }) {
                        return Ok(true);
                    }
                    if reader.is_buffer_empty() {
                        return Ok(false);
                    }
                }
            })
            .await?;
        if relevant {
            return Ok(());
        }
    }
}

async fn deadline(next: Option<i64>) -> io::Result<()> {
    let Some(at) = next else {
        return std::future::pending().await;
    };
    let fd = time::timerfd_create(
        TimerfdClockId::Realtime,
        TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
    )?;
    // Unlike a monotonic sleep, CLOCK_REALTIME counts suspend time without
    // waking the machine. Discontinuous clock changes signal a recalculation.
    time::timerfd_settime(
        &fd,
        TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET,
        &Itimerspec {
            it_interval: Timespec::default(),
            it_value: Timespec {
                tv_sec: at,
                tv_nsec: 0,
            },
        },
    )?;
    let timer = register(fd)?;
    // Both normal expiry and cancellation invalidate this one-shot fd.
    drop(timer.readable().await?);
    Ok(())
}

impl NiriSnapshotManager {
    async fn schedule_wait(&self) -> io::Result<()> {
        let manager = self.clone();
        let (watcher, plan) = tokio::task::spawn_blocking(move || -> io::Result<_> {
            // Arm before reading: a change during a long capture or between
            // the read and async registration must remain in the kernel queue.
            let watcher = watch(manager.state_root()?)?;
            let plan = manager.service_at(now()?);
            Ok((watcher, plan))
        })
        .await??;
        let watcher = register(watcher)?;
        let next = match plan {
            Ok(next) => next,
            Err(e) => {
                tracing::warn!(reason=?e.kind(),"Local snapshot schedule deferred");
                // Keep listening to corrections even on an unreadable policy.
                // A lock conflict can be retried, with no tight error loop.
                return tokio::select! {
                    event=changed(&watcher)=>event,
                    _=tokio::time::sleep(Duration::from_secs(300))=>Ok(()),
                };
            }
        };
        tokio::select! {
            event=changed(&watcher)=>event,
            event=deadline(next)=>event,
        }
    }

    /// Lifetime is owned by the Shell worker. A watcher failure is local to
    /// scheduled backups and must not stop interactive backups or the shell.
    pub async fn run_snapshot_schedule() {
        loop {
            let manager = Self::from_default_paths();
            if let Err(e) = manager.schedule_wait().await {
                tracing::warn!(reason=?e.kind(),"Local snapshot events unavailable");
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;

    #[tokio::test]
    async fn atomic_policy_publish_wakes_only_the_right_watcher() {
        let root = SocketWorkspace::new().unwrap();
        let watcher = register(watch(&root).unwrap()).unwrap();
        let tmp = root.join("unrelated.json");
        std::fs::write(&tmp, b"{}").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(30), changed(&watcher))
                .await
                .is_err()
        );
        std::fs::rename(tmp, root.join(SnapshotScheduleDocument::FILENAME)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), changed(&watcher))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn missed_deadline_is_immediately_readable_without_polling() {
        tokio::time::timeout(Duration::from_secs(2), deadline(Some(now().unwrap() - 1)))
            .await
            .unwrap()
            .unwrap();
    }
}
