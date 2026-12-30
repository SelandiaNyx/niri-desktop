//! Stable identity and operation-specific evidence for one local container.
//! Inspect only these fields. A full inspect document would contain environment
//! variables, credentials and mounts and must never reach the UI or diagnostics.

use super::super::common::validate_container_id_or_name;
use super::timestamp::Moment;
use super::{
    ContainerAction as Action, ContainerIssue as Issue, ContainerRuntime, ContainerState as State,
    LiveContainerInfo,
};
use std::collections::{BTreeMap, BTreeSet};

// Time fields are time.Time in Podman and strings in Docker. JSON forces
// the same unambiguous RFC3339 encoding instead of Go's display formatting.

pub(super) const INSPECT: &str = concat!(
    "{{.Id}}\t{{.Name}}\t{{.Image}}\t{{json .Created}}\t{{.State.Status}}\t",
    "{{json .State.StartedAt}}\t{{json .State.FinishedAt}}\t{{.State.Pid}}\t{{.State.Running}}\t{{.State.Paused}}"
);

pub(super) fn full_id(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Instance {
    pub id: String,
    name: String,
    image: String,
    created: Moment,
    status: String,
    started: Moment,
    finished: Moment,
    pub(super) pid: u32,
    running: bool,
    paused: bool,
}

fn timestamp(field: &str) -> Result<Moment, Issue> {
    serde_json::from_str::<String>(field)
        .ok()
        .and_then(|s| Moment::parse(&s))
        .ok_or(Issue::Malformed)
}

impl Instance {
    fn parse(line: &str) -> Result<Self, Issue> {
        let fields = line.split('\t').collect::<Vec<_>>();
        let [
            id,
            name,
            image,
            created,
            status,
            started,
            finished,
            pid,
            running,
            paused,
        ] = fields.as_slice()
        else {
            return Err(Issue::Malformed);
        };
        let name = name.strip_prefix('/').unwrap_or(name);
        let created = timestamp(created)?;
        if !full_id(id)
            || validate_container_id_or_name(name).is_err()
            || created.is_zero()
            || !full_id(image.strip_prefix("sha256:").unwrap_or(image))
            || fields.iter().any(|s| {
                s.is_empty()
                    || s.len() > 1024
                    || s.contains("<no value>")
                    || s.chars().any(char::is_control)
            })
        {
            return Err(Issue::Malformed);
        }
        Ok(Self {
            id: id.to_string(),
            name: name.to_owned(),
            image: image.to_string(),
            created,
            status: status.to_string(),
            started: timestamp(started)?,
            finished: timestamp(finished)?,
            pid: pid.parse().map_err(|_| Issue::Malformed)?,
            running: running.parse().map_err(|_| Issue::Malformed)?,
            paused: paused.parse().map_err(|_| Issue::Malformed)?,
        })
    }

    pub fn matches(&self, row: &LiveContainerInfo) -> bool {
        self.id == row.id
            && self.name == row.name
            && State::from_raw(&self.status) == row.state
            && !row.state_raw.is_empty()
            && State::from_raw(&row.state_raw) == row.state
    }

    pub fn permits(&self, action: Action) -> bool {
        // Paused, restarting, removing, dead and unknown are never "stopped".
        if self.paused {
            return false;
        }
        match action {
            Action::Start => {
                matches!(
                    self.status.as_str(),
                    "created" | "configured" | "exited" | "stopped"
                ) && !self.running
                    && self.pid == 0
            }
            Action::Stop | Action::Restart => {
                self.status == "running" && self.running && self.pid > 0 && !self.started.is_zero()
            }
        }
    }

    pub fn confirmed(&self, action: Action, next: &Self) -> bool {
        if self.id != next.id
            || self.name != next.name
            || self.image != next.image
            || self.created != next.created
        {
            return false;
        }
        match action {
            Action::Start | Action::Restart => {
                next.permits(Action::Stop) && self.started < next.started
            }
            Action::Stop => {
                next.permits(Action::Start)
                    && matches!(next.status.as_str(), "exited" | "stopped")
                    && self.finished < next.finished
                    && self.started <= next.finished
            }
        }
    }
}

// Only unambiguous rows can be isolated. An unsupported image or malformed
// timestamp on one known ID must not disable unrelated containers. Duplicates,
// missing records and unsolicited IDs invalidate the whole batch.
type Inspections = BTreeMap<String, Result<Instance, Issue>>;

pub(super) fn inspections(raw: &str, requested: &[String]) -> Result<Inspections, Issue> {
    let mut result = BTreeMap::new();
    for line in raw.lines().filter(|s| !s.trim().is_empty()) {
        let (id, _) = line.split_once('\t').ok_or(Issue::Malformed)?;
        if !requested.iter().any(|requested| requested == id)
            || result
                .insert(id.to_owned(), Instance::parse(line))
                .is_some()
        {
            return Err(Issue::Ambiguous);
        }
    }
    if result.len() != requested.len() {
        return Err(Issue::Changed);
    }
    Ok(result)
}

pub(super) fn ids(
    runtime: ContainerRuntime,
    rows: &[LiveContainerInfo],
) -> Result<Vec<String>, Issue> {
    let mut seen = BTreeSet::new();
    let mut names = BTreeSet::new();
    for row in rows {
        // Both clients also resolve names. Refuse an ID-shaped alias in this
        // engine, including if the selected object disappears before the call.
        if row.runtime != runtime
            || !full_id(&row.id)
            || !seen.insert(row.id.clone())
            || row.name.split(", ").any(|n| full_id(n) || !names.insert(n))
        {
            return Err(Issue::Ambiguous);
        }
    }
    Ok(seen.into_iter().collect())
}
