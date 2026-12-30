//! Accept only unambiguous local, configured destinations. CUPS names
//! compare case-insensitively, so reject aliases even when a sibling
//! record is malformed. An unreadable default does not hide other queues.

use super::{Catalog, Client, Issue, Key, Queue, Result, State, codec::Group, wire::*};

pub(super) fn local_uri<'a>(value: &'a str, kind: &str) -> Option<&'a str> {
    // Deliberately no generic URL parser: no credentials, redirects,
    // alternate ports, escaping, queries, classes or remote authorities.
    [
        "ipp://localhost/",
        "ipp://localhost:631/",
        "ipps://localhost/",
        "ipps://localhost:631/",
    ]
    .into_iter()
    .find_map(|head| value.strip_prefix(head))?
    .strip_prefix(kind)?
    .strip_prefix('/')
}

pub(super) fn uuid(value: &str) -> Option<String> {
    let id = value.strip_prefix("urn:uuid:")?;
    if id.len() != 36
        || id.bytes().enumerate().any(|(offset, c)| {
            if matches!(offset, 8 | 13 | 18 | 23) {
                c != b'-'
            } else {
                !c.is_ascii_hexdigit()
            }
        })
        || id.bytes().all(|b| matches!(b, b'-' | b'0'))
    {
        return None;
    }
    Some(id.to_ascii_lowercase())
}

fn key(group: &Group) -> Option<Key> {
    let name = group.text("printer-name", NAME)?;
    if !valid_name(name)
        || group.boolean("printer-is-temporary")?
        || group.number("printer-type", ENUM)? & EXCLUDED != 0
        || local_uri(group.text("printer-uri-supported", URI)?, "printers")? != name
    {
        return None;
    }
    // A queue can be deleted and recreated with the same advertised
    // UUID (for example, when it fronts the same physical printer).
    // Require the scheduler's own positive printer ID as well.
    let number = group.number("printer-id", INTEGER)?;
    if number == 0 {
        return None;
    }
    let uuid = uuid(group.text("printer-uuid", URI)?)?;
    Some(Key {
        number,
        name: name.into(),
        uuid,
    })
}

fn queue(group: &Group) -> Option<Queue> {
    let key = key(group)?;
    let state = match group.number("printer-state", ENUM)? {
        3 => State::Idle,
        4 => State::Printing,
        // Do not "resume" an error, authentication hold or mixed fault.
        5 if group.text("printer-state-reasons", KEYWORD) == Some("paused") => State::Paused,
        5 => State::Stopped,
        _ => return None,
    };
    Some(Queue {
        key,
        state,
        config: group.number("printer-config-change-time", INTEGER)?,
        changed: group.number("printer-state-change-time", INTEGER)?,
        accepting: group.boolean("printer-is-accepting-jobs")?,
        queued: group.number("queued-job-count", INTEGER),
        marker: group.lowest_marker(),
    })
}

fn unique(record: &Queue, all: &[Group]) -> bool {
    let name = all
        .iter()
        .flat_map(|g| g.candidates("printer-name"))
        .filter(|n| n.eq_ignore_ascii_case(record.key.name.as_bytes()))
        .count();
    let id = all
        .iter()
        .flat_map(|g| g.candidates("printer-uuid"))
        .filter_map(|raw| raw.strip_prefix(b"urn:uuid:"))
        .filter(|n| n.eq_ignore_ascii_case(record.key.uuid.as_bytes()))
        .count();
    let number = all
        .iter()
        .flat_map(|g| g.candidates("printer-id"))
        .filter(|n| *n == record.key.number.to_be_bytes())
        .count();
    name == 1 && id == 1 && number == 1
}

impl Client {
    fn default_key(&mut self, queues: &[Queue]) -> Result<Option<Key>> {
        let response = match self.call(Call::Default) {
            Ok(groups) => groups,
            Err(Issue::NotFound) => return Ok(None),
            Err(other) => return Err(other),
        };
        let [group] = response.as_slice() else {
            return Err(Issue::Incomplete);
        };
        let selected = key(group).ok_or(Issue::Incomplete)?;
        if !queues.iter().any(|q| q.key == selected) {
            return Err(Issue::Incomplete);
        }
        Ok(Some(selected))
    }

    pub(super) fn queues(&mut self, actor: u32) -> Result<Catalog> {
        self.inventory(actor, true)
    }

    /// An unrelated default lookup may stall while new jobs arrive.
    /// Recheck a pause/resume immediately before dispatch, with no
    /// unrelated round trip between the empty-queue test and command.
    pub(super) fn inventory(&mut self, actor: u32, need_default: bool) -> Result<Catalog> {
        if actor == 0 || actor == u32::MAX {
            return Err(Issue::Account);
        }
        let records = match self.call(Call::Queues) {
            Ok(groups) => groups,
            Err(Issue::NotFound) => Vec::new(),
            Err(issue) => return Err(issue),
        };
        if records.len() > MAX_RECORDS {
            return Err(Issue::Incomplete);
        }
        let mut queues: Vec<_> = records
            .iter()
            .filter_map(queue)
            .filter(|q| unique(q, &records))
            .collect();
        let partial = queues.len() != records.len();
        let default = if need_default {
            self.default_key(&queues)
        } else {
            Err(Issue::NoDefault)
        };
        queues.sort_by_key(|q| {
            (
                !matches!(&default,Ok(Some(k)) if *k==q.key),
                q.name().to_ascii_lowercase(),
            )
        });
        Ok(Catalog {
            actor,
            server: self.server()?.into(),
            queues,
            default,
            partial,
            jobs: Vec::new(),
            job_issue: None,
        })
    }
}
