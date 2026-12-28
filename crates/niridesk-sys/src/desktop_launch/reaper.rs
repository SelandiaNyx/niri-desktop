//! One Linux exit watcher for explicitly launched desktop applications.
//! The client may outlive Studio or the shell, so neither an async runtime
//! dropping nor a probe timeout should terminate it. Never waitpid(-1) or
//! install a process-wide signal handler: Tokio and GLib own other children.
//!
//! Reserve a slot *before* spawning. A resource error can then be reported
//! without leaving a zombie or accidentally asking the user to launch twice.

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    io::{Errno, read, write},
    process::{Pid, PidfdFlags, pidfd_open},
};
use std::{
    io,
    os::fd::OwnedFd,
    process::Child,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

// A kernel may refuse pidfd_open (e.g. a sandbox or temporary fd pressure).
// Only unobservable children need a periodic try_wait, and only until exit.
const RESCAN: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};
const LIMIT: usize = 512;

struct Watched {
    child: Child,
    handle: Option<OwnedFd>,
}

struct Queue {
    wake: OwnedFd,
    incoming: Mutex<Vec<Watched>>,
    count: AtomicUsize,
}

impl Queue {
    fn start() -> io::Result<Arc<Self>> {
        let queue = Arc::new(Self {
            wake: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
            incoming: Mutex::default(),
            count: AtomicUsize::new(0),
        });
        let worker = queue.clone();
        std::thread::Builder::new()
            .name("app-exits".into())
            .stack_size(256 * 1024)
            .spawn(move || worker.monitor())?;
        Ok(queue)
    }

    fn monitor(&self) {
        let mut children = Vec::new();
        loop {
            // Clear the event counter before draining the queue. A concurrent
            // insertion either goes into this batch or leaves the fd readable.
            let mut tick = [0; 8];
            while read(&self.wake, &mut tick[..]) == Err(Errno::INTR) {}
            children.append(&mut self.incoming.lock().unwrap_or_else(|e| e.into_inner()));
            children.retain_mut(|watched| match watched.child.try_wait() {
                Ok(None) => true,
                Err(e) if e.raw_os_error() != Some(libc::ECHILD) => true,
                _ => {
                    self.count.fetch_sub(1, Ordering::Relaxed);
                    false
                }
            });

            let mut fds = Vec::with_capacity(children.len() + 1);
            fds.push(PollFd::new(&self.wake, PollFlags::IN));
            fds.extend(children.iter().filter_map(|watched| {
                watched
                    .handle
                    .as_ref()
                    .map(|fd| PollFd::new(fd, PollFlags::IN))
            }));
            let timeout = (fds.len() <= children.len()).then_some(&RESCAN);
            if let Err(e) = poll(&mut fds, timeout)
                && e != Errno::INTR
            {
                // Never spin at 100% under a lowered RLIMIT_NOFILE.
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

/// The only shared state is process ownership. No GTK, database, per-app
/// settings or executable path survives in this process-wide dispatcher.
pub(super) struct Ticket(Option<Arc<Queue>>);

impl Ticket {
    pub(super) fn reserve() -> io::Result<Self> {
        static WATCHER: Mutex<Option<Arc<Queue>>> = Mutex::new(None);
        let mut slot = WATCHER.lock().unwrap_or_else(|e| e.into_inner());
        let queue = match slot.as_ref() {
            Some(q) => q.clone(),
            None => {
                let q = Queue::start()?;
                *slot = Some(q.clone());
                q
            }
        };
        // WATCHER serializes all reservations. The only concurrent
        // changes are decrements when children exit or a spawn fails.
        if queue.count.load(Ordering::Relaxed) >= LIMIT {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        queue.count.fetch_add(1, Ordering::Relaxed);
        Ok(Self(Some(queue)))
    }

    pub(super) fn watch(mut self, child: Child) {
        let Some(queue) = self.0.take() else { return };
        let handle = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).ok();
        queue
            .incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Watched { child, handle });
        // A full counter (EAGAIN) already guarantees a wakeup.
        while write(&queue.wake, &1_u64.to_ne_bytes()) == Err(Errno::INTR) {}
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(queue) = self.0.take() {
            queue.count.fetch_sub(1, Ordering::Relaxed);
        }
    }
}
