//! Single-owner SQLite executor for the desktop shell. Only the worker receives StateStore.
//! GTK never waits for SQLite, even on saturation. One reservation spans input, work *and*
//! the pending UI reply so a slow GTK frame cannot turn results into an unbounded BLOB queue.
//! The service has no timer or polling loop. Its final fence runs after GTK exits.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use niridesk_sys::StateStore;
use tokio::sync::mpsc::UnboundedSender;

use crate::daemon::ShellCoordinator;
use crate::state::UiEvent;

const MAX_JOBS: usize = 512;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

type Apply = Box<dyn FnOnce(&Rc<RefCell<ShellCoordinator>>) + Send>;
type Task = Box<dyn FnOnce(&mut Database) -> Apply + Send>;

pub(crate) struct Database {
    pub db: StateStore,
}

#[derive(Default)]
struct Budget {
    jobs: AtomicUsize,
    bytes: AtomicUsize,
}

struct Ticket {
    budget: Arc<Budget>,
    bytes: usize,
}

// The workspace MSRV predates AtomicUsize::try_update. Avoid both depending
// on that API and suppressing the deprecation of its predecessor.
fn reserve(counter: &AtomicUsize, amount: usize, limit: usize) -> Option<()> {
    let mut seen = counter.load(Ordering::Relaxed);
    loop {
        let next = seen.checked_add(amount).filter(|n| *n <= limit)?;
        match counter.compare_exchange_weak(seen, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(()),
            Err(now) => seen = now,
        }
    }
}

impl Budget {
    fn reserve(self: &Arc<Self>, bytes: usize) -> Option<Ticket> {
        // No cross-thread data is published by the counters. The channel establishes
        // the happens-before relation. Give back the job even on a byte-limit refusal.
        reserve(&self.jobs, 1, MAX_JOBS)?;
        let mut ticket = Ticket {
            budget: Arc::clone(self),
            bytes: 0,
        };
        reserve(&self.bytes, bytes, MAX_BYTES)?;
        ticket.bytes = bytes;
        Some(ticket)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.budget.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
        self.budget.jobs.fetch_sub(1, Ordering::Relaxed);
    }
}

enum Request {
    Run(Ticket, Task),
    Stop,
}

struct Reply {
    ticket: Ticket,
    apply: Apply,
}

struct Connection {
    tx: SyncSender<Request>,
    replies: Receiver<Reply>,
    budget: Arc<Budget>,
}

/// Offline mode is used by the static renderer and fixtures. It owns no I/O handle.
#[derive(Default)]
pub(crate) struct Port(Option<Connection>);

impl Port {
    pub(super) fn offline(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn submit<T: Send + 'static>(
        &self,
        bytes: usize,
        run: impl FnOnce(&mut Database) -> T + Send + 'static,
        apply: impl FnOnce(&Rc<RefCell<ShellCoordinator>>, T) + Send + 'static,
    ) -> bool {
        let Some(link) = &self.0 else { return false };
        let Some(ticket) = link.budget.reserve(bytes) else {
            tracing::warn!("shell storage queue capacity reached");
            return false;
        };
        let task = Box::new(move |db: &mut Database| {
            let result = run(db);
            Box::new(move |coord: &Rc<RefCell<ShellCoordinator>>| apply(coord, result)) as Apply
        });
        if link.tx.try_send(Request::Run(ticket, task)).is_err() {
            tracing::error!("shell storage worker unavailable");
            return false;
        }
        true
    }

    pub(crate) fn dispatch(coord: &Rc<RefCell<ShellCoordinator>>) {
        // A callback may submit a follow-up, refresh a layer or change selection.
        // Release both the immutable model borrow and queue credit before entering it.
        let reply = coord
            .borrow()
            .model
            .store
            .port
            .0
            .as_ref()
            .and_then(|link| link.replies.try_recv().ok());
        if let Some(Reply { ticket, apply }) = reply {
            drop(ticket);
            apply(coord);
        }
    }

    pub(crate) fn checkpoint(&self) {
        self.submit(
            0,
            |worker| worker.db.checkpoint_wal_passive(),
            |_, result| {
                if result.is_err() {
                    tracing::warn!("passive SQLite WAL checkpoint failed");
                }
            },
        );
    }
}

/// Kept outside GTK objects so tearing down an application cannot form an Rc cycle.
pub(crate) struct Service {
    stop: SyncSender<Request>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Service {
    pub(crate) fn start(
        db: StateStore,
        ui: UnboundedSender<UiEvent>,
    ) -> std::io::Result<(Port, Self)> {
        // One slot is exclusively reserved for shutdown. No further submissions occur
        // after app.run returns. Every previously accepted mutation precedes Stop.
        let (tx, input) = mpsc::sync_channel(MAX_JOBS + 1);
        let (response, replies) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("shell-store".into())
            .spawn(move || {
                let mut worker = Database { db };
                while let Ok(Request::Run(ticket, task)) = input.recv() {
                    let apply = task(&mut worker);
                    if response.send(Reply { ticket, apply }).is_ok() {
                        let _ = ui.send(UiEvent::StorageReady);
                    }
                }
                // StateStore::drop performs a final passive checkpoint on this thread.
                drop(worker);
                let _ = finished.send(());
            })?;
        let service = Self {
            stop: tx.clone(),
            done,
            thread: Some(thread),
        };
        let link = Connection {
            tx,
            replies,
            budget: Arc::default(),
        };
        Ok((Port(Some(link)), service))
    }

    pub(crate) fn shutdown(mut self) -> Result<(), &'static str> {
        let _ = self.stop.try_send(Request::Stop);
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        match self.done.recv_timeout(DRAIN_TIMEOUT) {
            Ok(()) => thread.join().map_err(|_| "shell storage worker failed"),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("shell storage worker failed"),
            Err(mpsc::RecvTimeoutError::Timeout) => Err("shell storage drain timed out"),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.stop.try_send(Request::Stop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_work_drains_in_order_after_the_view_is_dropped() {
        let (ui, events) = tokio::sync::mpsc::unbounded_channel();
        let (port, service) = Service::start(StateStore::open_in_memory().unwrap(), ui).unwrap();
        let (unlock, gate) = mpsc::channel::<()>();
        let (observed, output) = mpsc::channel::<usize>();
        assert!(port.submit(
            0,
            move |_| gate.recv_timeout(DRAIN_TIMEOUT).unwrap(),
            |_, ()| {}
        ));
        for n in 1..MAX_JOBS {
            let tx = observed.clone();
            assert!(port.submit(1, move |_| tx.send(n).unwrap(), |_, ()| {}));
        }
        assert!(!port.submit(0, |_| (), |_, ()| {}));
        drop(events);
        drop(port);
        drop(observed);
        unlock.send(()).unwrap();
        service.shutdown().unwrap();
        assert!(output.into_iter().eq(1..MAX_JOBS));
    }

    #[test]
    fn unread_result_retains_its_credit_and_overflow_leaks_no_slots() {
        let (ui, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (port, service) = Service::start(StateStore::open_in_memory().unwrap(), ui).unwrap();
        let link = port.0.as_ref().unwrap();
        assert!(!port.submit(usize::MAX, |_| (), |_, ()| {}));
        assert!(port.submit(MAX_BYTES, |_| 42usize, |_, _| {}));
        assert!(matches!(
            events.blocking_recv(),
            Some(UiEvent::StorageReady)
        ));
        assert!(!port.submit(1, |_| (), |_, ()| {}));
        assert!(!port.submit(usize::MAX, |_| (), |_, ()| {}));
        assert_eq!(link.budget.jobs.load(Ordering::Relaxed), 1);
        drop(link.replies.try_recv().unwrap());
        assert_eq!(link.budget.bytes.load(Ordering::Relaxed), 0);
        assert!(port.submit(MAX_BYTES, |_| (), |_, ()| {}));
        service.shutdown().unwrap();
        drop(link.replies.try_recv().unwrap());
        assert_eq!(link.budget.jobs.load(Ordering::Relaxed), 0);
        assert_eq!(link.budget.bytes.load(Ordering::Relaxed), 0);
    }
}
