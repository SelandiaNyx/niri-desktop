//! Task-page sampling and display-only identities. One request owns its CPU
//! baseline. Nothing here accesses GTK, writes files or authorizes actions.
//! Only the blocking worker sees argv hints. They must never reach search,
//! widget callbacks or the window-wide application catalog.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Duration;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ProcessAppIdentity, ProcessEntry, ProcessSampler, SubprocessRole, classify_subprocess_role,
};

use super::sanitize::sanitize_process_entries;
use crate::domains::DesktopAppIndex;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct TaskSession {
    pub(super) mapped: Cell<bool>,
    pub(super) snapshot: RefCell<Rc<TaskSnapshot>>,
    sampler: RefCell<Option<ProcessSampler>>,
    // The worker gets only a weak reference. Tombstone the previous request
    // before another map so a rapid hide/show cannot resume an old scan.
    permit: RefCell<Option<Arc<()>>>,
    read_again: Cell<bool>,
}

impl TaskSession {
    pub(super) fn start(&self) -> Request {
        let permit = Arc::new(());
        let request = Request {
            active: Arc::downgrade(&permit),
            sampler: self.sampler.take(),
        };
        self.permit.replace(Some(permit));
        request
    }

    pub(super) fn apply(&self, sample: Sample) {
        self.sampler.replace(Some(sample.sampler));
        self.snapshot.replace(Rc::new(sample.snapshot));
        self.permit.take();
    }

    /// A process action may finish while the previous scan still owns
    /// the sampler. Revoke that old scan and coalesce readbacks. The
    /// completion will start just one fresh CPU baseline and sample,
    /// without publishing stale rows or retrying the action itself.
    pub(super) fn request_readback(&self) {
        self.permit.take();
        self.read_again.set(true);
    }

    pub(super) fn take_readback(&self) -> bool {
        self.read_again.replace(false)
    }

    pub(super) fn hide(&self) {
        self.mapped.set(false);
        self.read_again.set(false);
        self.permit.take();
        self.sampler.take();
        self.snapshot.take();
    }
}

pub(super) struct Request {
    active: Weak<()>,
    sampler: Option<ProcessSampler>,
}

pub(super) struct Sample {
    sampler: ProcessSampler,
    snapshot: TaskSnapshot,
}

impl Request {
    pub(super) async fn collect(
        self,
        catalog: Arc<DesktopAppIndex>,
        locale: UiLocale,
    ) -> Result<Sample, String> {
        let unavailable = || {
            tr(
                locale,
                "无法读取进程，请重试。",
                "Cannot read tasks. Try again.",
            )
            .to_owned()
        };
        let active = self.active;
        let mut sampler = if let Some(previous) = self.sampler {
            previous
        } else {
            if active.strong_count() == 0 {
                return Err(unavailable());
            }
            let seed = tokio::task::spawn_blocking(ProcessSampler::new)
                .await
                .map_err(|_| unavailable())?;
            if active.strong_count() == 0 {
                return Err(unavailable());
            }
            // The sampler needs two stat observations at least 20 ms apart.
            // Waiting asynchronously avoids a misleading first frame of zeros
            // and avoids opening cmdline/smaps twice just to seed CPU usage.
            tokio::time::sleep(Duration::from_millis(160)).await;
            seed
        };
        tokio::task::spawn_blocking(move || {
            let mut snapshot = TaskSnapshot::default();
            let mut observations = HashMap::new();
            let rows = sampler.sample_observed_tasks(
                || active.strong_count() != 0,
                |row, observation| {
                    observations.insert(row.pid, observation);
                    snapshot.identify(row, &catalog, locale);
                },
            )?;
            snapshot.observations = Arc::new(observations);
            snapshot.entries = sanitize_process_entries(rows);
            Some(Sample { sampler, snapshot })
        })
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)
    }
}

#[derive(Default)]
pub(in crate::domains::performance_gaming) struct TaskSnapshot {
    pub(in crate::domains::performance_gaming) entries: Vec<ProcessEntry>,
    pub(in crate::domains::performance_gaming) observations: super::super::Observations,
    // PID keys only join rows of this single immutable snapshot. Controls keep
    // the original ProcessTarget in each entry and revalidate it on use.
    labels: HashMap<i32, (Option<ProcessAppIdentity>, Option<SubprocessRole>)>,
}

impl TaskSnapshot {
    fn identify(&mut self, row: &ProcessEntry, catalog: &DesktopAppIndex, locale: UiLocale) {
        let identity = catalog.resolve_process_app_identity(row, locale);
        let role = classify_subprocess_role(row);
        if identity.is_some() || role.is_some() {
            self.labels.insert(row.pid, (identity, role));
        }
    }

    pub(in crate::domains::performance_gaming) fn identity(
        &self,
        pid: i32,
    ) -> Option<&ProcessAppIdentity> {
        self.labels.get(&pid)?.0.as_ref()
    }

    pub(in crate::domains::performance_gaming) fn role(&self, pid: i32) -> Option<SubprocessRole> {
        self.labels.get(&pid)?.1
    }
}
