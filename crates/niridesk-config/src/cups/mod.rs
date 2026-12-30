//! Local CUPS contracts shared by Studio and the installed administrator.
//! Only queue state/default administration can reach Polkit. A user's own
//! cancellation stays unprivileged. No generic IPP, printer discovery,
//! document transfer, stored credentials or caller-selected server.

mod admin;
mod codec;
mod inventory;
mod jobs;
#[cfg(test)]
mod tests;
mod transport;
mod wire;

pub use admin::{Plan, Request, VERSION, apply_admin};
pub use jobs::Cancellation;
use transport::Client;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Unavailable,
    Unsafe,
    Account,
    Denied,
    Timeout,
    Invalid,
    NotFound,
    Changed,
    Unverified,
    Incomplete,
    Busy,
    Stopped,
    Unsupported,
    NoDefault,
}

type Result<T> = std::result::Result<T, Issue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAction {
    Pause,
    Resume,
    SetDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Printing,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Pending,
    Held,
    Printing,
    Stopped,
    Cancelled,
    Aborted,
    Completed,
}

/// Only a verified local scheduler queue is eligible. Identity never
/// comes from a display label, user-typed path, URI or list index.
#[derive(Clone, PartialEq, Eq)]
struct Key {
    number: u32,
    name: String,
    uuid: String,
}

#[derive(Clone)]
pub struct Queue {
    key: Key,
    config: u32,
    changed: u32,
    state: State,
    accepting: bool,
    queued: Option<u32>,
    marker: Option<u8>,
}

impl Queue {
    pub fn name(&self) -> &str {
        &self.key.name
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn accepting(&self) -> bool {
        self.accepting
    }
    pub fn queued(&self) -> Option<u32> {
        self.queued
    }
    pub fn marker(&self) -> Option<u8> {
        self.marker
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Job {
    queue: Key,
    owner: String,
    id: u32,
    uuid: String,
    created: u32,
    state: JobState,
}

impl Job {
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn queue(&self) -> &str {
        &self.queue.name
    }
    pub fn state(&self) -> JobState {
        self.state
    }
}

pub struct Catalog {
    actor: u32,
    server: String,
    queues: Vec<Queue>,
    default: Result<Option<Key>>,
    partial: bool,
    jobs: Vec<Job>,
    job_issue: Option<Issue>,
}

impl Catalog {
    pub fn queues(&self) -> &[Queue] {
        &self.queues
    }
    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }
    pub fn partial(&self) -> bool {
        self.partial
    }
    pub fn job_issue(&self) -> Option<Issue> {
        self.job_issue
    }
    pub fn default_issue(&self) -> Option<Issue> {
        self.default.as_ref().err().copied()
    }
    pub fn is_default(&self, queue: &Queue) -> bool {
        matches!(&self.default,Ok(Some(key)) if *key==queue.key)
    }

    fn target(&self, key: &Key) -> Result<&Queue> {
        self.queues
            .iter()
            .find(|q| q.key == *key)
            .ok_or(Issue::Changed)
    }
}

/// Blocking, bounded local RPC. The Studio facade always dispatches this
/// function and all rechecks to workers, including account resolution.
pub fn inspect() -> Result<Catalog> {
    let mut client = Client::user()?;
    let mut list = client.queues(client.uid())?;
    client.own_jobs(&mut list);
    Ok(list)
}
