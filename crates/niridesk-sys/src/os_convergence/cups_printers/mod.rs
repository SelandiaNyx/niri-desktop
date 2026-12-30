//! Studio facade for the fixed local CUPS client. A displayed name or
//! numeric job ID can never directly trigger a write. Selection retains
//! an opaque target, preflight precedes review, and commit rechecks it.
//! All local account, Unix socket and Polkit work runs off the GTK thread.

mod client;
#[cfg(test)]
mod tests;

use niridesk_config::cups::{Cancellation, Catalog, Plan};
pub use niridesk_config::cups::{
    Issue as CupsIssue, Job as CupsJob, JobState as PrintJobState, Queue as CupsQueue,
    QueueAction as CupsAction, State as PrinterState,
};
use std::time::Instant;

pub use client::probe_cups_snapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintError {
    Service(CupsIssue),
    MissingHelper,
    Dismissed,
    Authorization,
    InProgress,
}

impl From<CupsIssue> for PrintError {
    fn from(issue: CupsIssue) -> Self {
        Self::Service(issue)
    }
}

type Result<T> = std::result::Result<T, PrintError>;

pub struct CupsSnapshot {
    data: Catalog,
    admin: bool,
}

impl CupsSnapshot {
    pub fn printers(&self) -> &[CupsQueue] {
        self.data.queues()
    }
    pub fn jobs(&self) -> &[CupsJob] {
        self.data.jobs()
    }
    pub fn partial(&self) -> bool {
        self.data.partial()
    }
    pub fn is_default(&self, queue: &CupsQueue) -> bool {
        self.data.is_default(queue)
    }
    pub fn default_issue(&self) -> Option<CupsIssue> {
        self.data.default_issue()
    }
    pub fn jobs_issue(&self) -> Option<CupsIssue> {
        self.data.job_issue()
    }
    pub fn helper_available(&self) -> bool {
        self.admin
    }

    pub fn queue_request(&self, queue: &CupsQueue, action: CupsAction) -> Result<PrintRequest> {
        let plan = self.data.plan(queue, action)?;
        if !self.admin {
            return Err(PrintError::MissingHelper);
        }
        Ok(PrintRequest(Intent::Queue(Box::new(plan))))
    }

    pub fn cancel_request(&self, job: &CupsJob) -> Result<PrintRequest> {
        Ok(PrintRequest(Intent::Cancel(self.data.cancellation(job)?)))
    }
}

#[derive(Clone)]
enum Intent {
    Queue(Box<Plan>),
    Cancel(Cancellation),
}

#[derive(Clone)]
pub struct PrintRequest(Intent);

impl PrintRequest {
    pub fn action(&self) -> Option<CupsAction> {
        match &self.0 {
            Intent::Queue(plan) => Some(plan.action()),
            Intent::Cancel(_) => None,
        }
    }

    pub fn name(&self) -> &str {
        match &self.0 {
            Intent::Queue(plan) => plan.queue().name(),
            Intent::Cancel(cancel) => cancel.job().queue(),
        }
    }

    pub fn job(&self) -> Option<&CupsJob> {
        match &self.0 {
            Intent::Cancel(cancel) => Some(cancel.job()),
            _ => None,
        }
    }

    pub fn previous_default(&self) -> Option<&str> {
        match &self.0 {
            Intent::Queue(plan) => plan.previous().map(CupsQueue::name),
            _ => None,
        }
    }

    pub fn default_restorable(&self) -> bool {
        matches!(&self.0,Intent::Queue(plan) if plan.can_restore_default())
    }

    pub fn undo_valid(&self, current: &CupsSnapshot) -> bool {
        current.admin
            && matches!(&self.0,Intent::Queue(plan) if plan.validate(&current.data).is_ok())
    }
}

/// Deliberately not cloneable. A queue inverse is another fresh request
/// and a cancelled job can never be resubmitted from this application.
pub struct PrintReview {
    request: PrintRequest,
    reviewed: Instant,
}

impl PrintReview {
    pub fn request(&self) -> &PrintRequest {
        &self.request
    }
}

pub struct PrintReceipt {
    inverse: Option<PrintRequest>,
}

impl PrintReceipt {
    pub fn undo(self) -> Option<PrintRequest> {
        self.inverse
    }
}
