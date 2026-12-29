//! Event-driven brightness actor for the shell. The fast path only enqueues
//! gestures. A single worker coalesces adjacent requests for the same target
//! and publishes confirmed levels. Idle actors do not poll hardware.
//! A vanished selected monitor never redirects pending shortcuts to another.

use super::{
    discovery::Tree,
    transaction::{self, Change, Driver, Request},
    types::*,
};
use BrightnessError::*;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Debug, Clone)]
pub struct BrightnessFeedback {
    pub result: Result<BrightnessReading>,
    pub announce: bool,
    pub report_errors: bool,
    pub target: Option<BrightnessKey>,
}

impl Default for BrightnessFeedback {
    fn default() -> Self {
        Self {
            result: Err(NotRead),
            announce: false,
            report_errors: false,
            target: None,
        }
    }
}

// A sluggish monitor can take longer than a key repeat. Never play a
// backlog of old gestures minutes after the user has stopped adjusting.
const MAX_QUEUE_AGE: Duration = Duration::from_secs(2);

struct Gesture {
    submitted: Instant,
    target: Option<BrightnessKey>,
    change: Change,
    announce: bool,
}

impl Gesture {
    fn merge(&mut self, next: &Self) -> bool {
        if self.target != next.target || self.submitted.elapsed() > MAX_QUEUE_AGE {
            return false;
        }
        match (&self.change, &next.change) {
            (Change::Read, _) | (_, Change::Read) => return false,
            (_, Change::Set(value)) => self.change = Change::Set(*value),
            (Change::Step(first), Change::Step(more)) if first.signum() == more.signum() => {
                self.change = Change::Step(first.saturating_add(*more));
            }
            // Preserve boundaries: stepping down from a clamped maximum
            // must work even when the previous gesture exceeded that limit.
            _ => return false,
        }
        self.submitted = next.submitted;
        self.announce = next.announce;
        true
    }
}

enum Command {
    Adjust(Gesture),
    Review {
        key: BrightnessKey,
        select: bool,
        reply: oneshot::Sender<Result<()>>,
    },
}

#[derive(Clone)]
pub struct BrightnessController {
    tx: mpsc::Sender<Command>,
    state: watch::Receiver<BrightnessFeedback>,
}

impl BrightnessController {
    pub fn unavailable() -> Self {
        let (tx, _) = mpsc::channel(1);
        let (_, state) = watch::channel(BrightnessFeedback {
            result: Err(Unavailable),
            ..Default::default()
        });
        Self { tx, state }
    }

    /// Launching from GTK is safe. Even the first sysfs scan is deferred.
    pub fn spawn_auto() -> Self {
        Self::start(Tree::system(), Duration::from_millis(55))
    }

    pub(super) fn start(driver: impl Driver, window: Duration) -> Self {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return Self::unavailable();
        };
        let (tx, rx) = mpsc::channel(256);
        let (news, state) = watch::channel(BrightnessFeedback::default());
        let worker = Worker {
            driver: Arc::new(driver),
            news,
            key: None,
            explicit: false,
        };
        handle.spawn(worker.run(rx, window));
        Self { tx, state }
    }

    pub fn subscribe(&self) -> watch::Receiver<BrightnessFeedback> {
        self.state.clone()
    }
    pub fn current(&self) -> BrightnessFeedback {
        self.state.borrow().clone()
    }

    fn send(&self, request: Command) -> Result<()> {
        self.tx.try_send(request).map_err(|e| match e {
            mpsc::error::TrySendError::Closed(_) => Unavailable,
            mpsc::error::TrySendError::Full(_) => Busy,
        })
    }

    pub fn refresh(&self) -> Result<()> {
        self.send(Command::Adjust(Gesture {
            submitted: Instant::now(),
            target: self.state.borrow().target,
            change: Change::Read,
            announce: false,
        }))
    }

    pub fn set(&self, key: Option<BrightnessKey>, percent: u8) -> Result<()> {
        if !(1..=100).contains(&percent) {
            return Err(InvalidLevel);
        }
        self.send(Command::Adjust(Gesture {
            submitted: Instant::now(),
            target: key.or_else(|| self.state.borrow().target),
            change: Change::Set(percent),
            announce: false,
        }))
    }

    pub fn step(&self, key: Option<BrightnessKey>, delta: i16) -> Result<()> {
        self.send(Command::Adjust(Gesture {
            submitted: Instant::now(),
            target: key.or_else(|| self.state.borrow().target),
            change: Change::Step(delta),
            announce: true,
        }))
    }

    /// A Studio selection only takes effect after a fresh shell-side read.
    /// A refresh from another screen can never change the shortcut target.
    pub async fn review(&self, key: BrightnessKey, select: bool) -> Result<()> {
        let (reply, rx) = oneshot::channel();
        self.send(Command::Review { key, select, reply })?;
        rx.await.map_err(|_| Unavailable)?
    }
}

struct Worker<D> {
    driver: Arc<D>,
    news: watch::Sender<BrightnessFeedback>,
    key: Option<BrightnessKey>,
    // An unbound shortcut enqueued before the first probe must never
    // follow a selection made while it sat in the queue.
    explicit: bool,
}

impl<D: Driver> Worker<D> {
    async fn choose(&mut self) -> Result<BrightnessDevice> {
        let driver = self.driver.clone();
        let item = tokio::task::spawn_blocking(move || driver.catalog().single().cloned())
            .await
            .map_err(|_| Unavailable)??;
        self.key = Some(item.key);
        Ok(item)
    }

    async fn initial(&mut self) -> Result<BrightnessReading> {
        let device = self.choose().await?;
        // Opening a shell, resuming an idle desktop or querying status
        // must never initiate a monitor DDC exchange.
        if device.is_external() {
            return Err(NotRead);
        }
        transaction::execute(self.driver.clone(), Request::read(device.key)).await
    }

    fn publish(&self, result: Result<BrightnessReading>, announce: bool, report_errors: bool) {
        self.news.send_replace(BrightnessFeedback {
            result,
            announce,
            report_errors,
            target: self.key,
        });
    }

    async fn change(&mut self, gesture: &Gesture) -> Result<BrightnessReading> {
        let key = match self.key {
            Some(key) => key,
            None if gesture.change == Change::Read => self.choose().await?.key,
            None => {
                return Err(self
                    .news
                    .borrow()
                    .result
                    .as_ref()
                    .err()
                    .copied()
                    .unwrap_or(NotRead));
            }
        };
        if gesture.target.is_some_and(|old| old != key) {
            return Err(Changed);
        }
        let request = Request {
            key,
            expected: None,
            change: gesture.change.clone(),
        };
        transaction::execute(self.driver.clone(), request).await
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Command>, window: Duration) {
        let initial = self.initial().await;
        self.publish(initial, false, false);
        let mut pending = None;
        loop {
            let cmd = match pending.take() {
                Some(cmd) => cmd,
                None => match rx.recv().await {
                    Some(c) => c,
                    None => return,
                },
            };
            if rx.is_closed() {
                return;
            }
            match cmd {
                Command::Review { key, select, reply } => {
                    if reply.is_closed() {
                        continue;
                    }
                    if !select && self.key != Some(key) {
                        let _ = reply.send(Err(Changed));
                        continue;
                    }
                    let result =
                        transaction::execute(self.driver.clone(), Request::read(key)).await;
                    if reply.is_closed() || rx.is_closed() {
                        continue;
                    }
                    match result {
                        Ok(value) => {
                            self.key = Some(key);
                            self.explicit |= select;
                            self.publish(Ok(value), false, false);
                            let _ = reply.send(Ok(()));
                        }
                        Err(issue) => {
                            if self.key == Some(key) {
                                self.publish(Err(issue), false, false);
                            }
                            let _ = reply.send(Err(issue));
                        }
                    }
                }
                Command::Adjust(mut gesture) => {
                    if gesture.change != Change::Read {
                        // Fixed window, not a reset-on-input timer. Continuous
                        // dragging cannot starve the next hardware update.
                        tokio::time::sleep(window).await;
                        for _ in 0..255 {
                            let Ok(cmd) = rx.try_recv() else { break };
                            if !matches!(&cmd,Command::Adjust(next) if gesture.merge(next)) {
                                pending = Some(cmd);
                                break;
                            }
                        }
                    }
                    if rx.is_closed() {
                        return;
                    }
                    if gesture.target != self.key && (gesture.target.is_some() || self.explicit) {
                        // A gesture queued before the switch cannot erase
                        // the new display's confirmed state.
                        continue;
                    }
                    if gesture.submitted.elapsed() > MAX_QUEUE_AGE {
                        // Expiry performs no I/O. Report it only for a
                        // requested write, never on an automatic refresh.
                        if gesture.change != Change::Read {
                            self.publish(Err(Busy), false, true);
                        }
                        continue;
                    }
                    let result = self.change(&gesture).await;
                    self.publish(result, gesture.announce, gesture.change != Change::Read);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_steps_are_not_replayed_when_fresh_input_arrives() {
        let fresh = Gesture {
            submitted: Instant::now(),
            target: Some([1; 32]),
            change: Change::Step(5),
            announce: true,
        };
        let mut expired = Gesture {
            submitted: fresh.submitted - MAX_QUEUE_AGE - Duration::from_secs(1),
            target: fresh.target,
            change: Change::Step(25),
            announce: true,
        };
        assert!(!expired.merge(&fresh));
        assert_eq!(fresh.change, Change::Step(5));
    }
}
