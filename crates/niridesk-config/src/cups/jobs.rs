//! Per-user jobs only. Check the kernel-derived account, owner, queue,
//! immutable job UUID, submission time and ID again before cancellation.
//! A vanished job might already have printed. Never turn disappearance
//! into success or offer to resubmit potentially private document data.

use super::{
    Catalog, Client, Issue, Job, JobState, Result,
    codec::Group,
    inventory::{local_uri, uuid},
    wire::*,
};

#[derive(Clone)]
pub struct Cancellation {
    actor: u32,
    server: String,
    job: Job,
    config: u32,
}

fn job(group: &Group, list: &Catalog, user: &str) -> Option<Job> {
    if group.text("job-originating-user-name", NAME)? != user {
        return None;
    }
    let id = group.number("job-id", INTEGER)?;
    if id == 0 || local_uri(group.text("job-uri", URI)?, "jobs")? != id.to_string() {
        return None;
    }
    let name = local_uri(group.text("job-printer-uri", URI)?, "printers")?;
    let queue = list.queues.iter().find(|q| q.name() == name)?.key.clone();
    let state = match group.number("job-state", ENUM)? {
        3 => JobState::Pending,
        4 => JobState::Held,
        5 => JobState::Printing,
        6 => JobState::Stopped,
        7 => JobState::Cancelled,
        8 => JobState::Aborted,
        9 => JobState::Completed,
        _ => return None,
    };
    let owner = crate::proof::content("cups-owner-v1", Some(user));
    let created = group.number("time-at-creation", INTEGER)?;
    if created == 0 {
        return None;
    }
    Some(Job {
        queue,
        id,
        state,
        owner,
        uuid: uuid(group.text("job-uuid", URI)?)?,
        created,
    })
}

fn active(state: JobState) -> bool {
    matches!(
        state,
        JobState::Pending | JobState::Held | JobState::Printing | JobState::Stopped
    )
}

impl Catalog {
    pub fn cancellation(&self, selected: &Job) -> Result<Cancellation> {
        if !active(selected.state) || !self.jobs.iter().any(|j| std::ptr::eq(selected, j)) {
            return Err(Issue::Changed);
        }
        let config = self.target(&selected.queue)?.config;
        if config == 0 {
            return Err(Issue::Incomplete);
        }
        Ok(Cancellation {
            actor: self.actor,
            server: self.server.clone(),
            job: selected.clone(),
            config,
        })
    }
}

impl Client {
    pub(super) fn own_jobs(&mut self, list: &mut Catalog) {
        if self.uid() == 0 || self.uid() != list.actor {
            list.job_issue = Some(Issue::Account);
            return;
        }
        if list.queues.is_empty() {
            return;
        }
        let groups = match self.call(Call::Jobs) {
            Ok(groups) if groups.len() <= MAX_RECORDS => groups,
            Ok(_) => {
                list.job_issue = Some(Issue::Incomplete);
                return;
            }
            Err(issue) => {
                list.job_issue = Some(issue);
                return;
            }
        };
        let jobs: Vec<_> = groups
            .iter()
            .filter_map(|g| job(g, list, self.username()))
            .filter(|j| active(j.state))
            .filter(|j| {
                let ids = groups
                    .iter()
                    .flat_map(|g| g.candidates("job-id"))
                    .filter(|raw| *raw == j.id.to_be_bytes())
                    .count();
                let uuids = groups
                    .iter()
                    .flat_map(|g| g.candidates("job-uuid"))
                    .filter_map(|raw| raw.strip_prefix(b"urn:uuid:"))
                    .filter(|id| id.eq_ignore_ascii_case(j.uuid.as_bytes()))
                    .count();
                ids == 1 && uuids == 1
            })
            .collect();
        if jobs.len() != groups.len() {
            list.job_issue = Some(Issue::Incomplete);
        }
        list.jobs = jobs;
        list.jobs.sort_by_key(|j| j.id);
    }

    fn current_job(&mut self, list: &Catalog, id: u32) -> Result<Job> {
        let records = self.call(Call::Job(id))?;
        let [group] = records.as_slice() else {
            return Err(Issue::Changed);
        };
        job(group, list, self.username()).ok_or(Issue::Changed)
    }
}

impl Cancellation {
    pub fn job(&self) -> &Job {
        &self.job
    }

    fn current(&self, client: &mut Client) -> Result<Catalog> {
        if self.actor == 0 || client.uid() != self.actor {
            return Err(Issue::Account);
        }
        let list = client.inventory(self.actor, false)?;
        if list.server != self.server
            || list.target(&self.job.queue)?.config != self.config
            || client.current_job(&list, self.job.id)? != self.job
        {
            return Err(Issue::Changed);
        }
        Ok(list)
    }

    pub fn recheck(&self) -> Result<()> {
        self.current(&mut Client::user()?).map(|_| ())
    }

    pub fn cancel(&self, expires: std::time::Instant) -> Result<()> {
        self.on(&mut Client::user()?, expires)
    }

    pub(super) fn on(&self, client: &mut Client, expires: std::time::Instant) -> Result<()> {
        let list = self.current(client)?;
        if std::time::Instant::now() >= expires {
            return Err(Issue::Changed);
        }
        client.call(Call::Cancel(self.job.id))?;
        let after = client
            .current_job(&list, self.job.id)
            .map_err(|_| Issue::Unverified)?;
        let mut expected = self.job.clone();
        expected.state = JobState::Cancelled;
        if after != expected {
            return Err(Issue::Unverified);
        }
        Ok(())
    }
}
