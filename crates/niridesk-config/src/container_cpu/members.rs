//! A leaf can contain a monitor, injected host jobs or another container.
//! Require one private PID namespace and a complete tree rooted at the
//! selected init. A narrower mask on even one thread disables core changes.
//! Quota is independent, but cannot promise limits on realtime tasks.

use super::{
    Key, changed, denied,
    identity::{self, Birth, Monitor, item, text},
    unavailable,
    values::{Mask, number},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
};

const MAX_TASKS: usize = 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Thread {
    leader: i32,
    inside: i32,
    birth: Birth,
    custom: Option<String>,
    policy: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Members {
    pub monitor: Monitor,
    parents: BTreeMap<i32, i32>,
    threads: BTreeMap<i32, Thread>,
}

impl Members {
    #[cfg(test)]
    pub(super) fn fixture(
        monitor: Monitor,
        init: u64,
        extra: bool,
        custom: bool,
        policy: u32,
    ) -> Self {
        let mut threads = BTreeMap::new();
        for id in 23..=if extra { 24 } else { 23 } {
            threads.insert(
                id,
                Thread {
                    leader: 23,
                    inside: id - 22,
                    birth: Birth {
                        pidfs: init + id as u64,
                        started: 20,
                    },
                    custom: custom.then_some("override".into()),
                    policy,
                },
            );
        }
        Self {
            monitor,
            parents: BTreeMap::from([(23, 14)]),
            threads,
        }
    }
    pub fn count(&self) -> (usize, usize) {
        (self.parents.len(), self.threads.len())
    }
    pub fn uniform(&self) -> bool {
        self.threads.values().all(|t| t.custom.is_none())
    }
    pub fn fair(&self) -> bool {
        // cpu.max applies to the fair class only. Be conservative about
        // deadline, realtime and extensible scheduler classes.
        self.threads.values().all(|t| matches!(t.policy, 0 | 3 | 5))
    }
    pub fn birth(&self, init: i32) -> Option<Birth> {
        self.threads.get(&init).map(|t| t.birth)
    }
}

pub(super) fn ids(raw: &str) -> io::Result<BTreeSet<i32>> {
    let mut found = BTreeSet::new();
    for line in raw.lines() {
        let id = number(line).filter(|id| *id > 1).ok_or_else(denied)?;
        // Duplicate observations can mean a move during enumeration.
        if !found.insert(id) || found.len() > MAX_TASKS {
            return Err(unavailable());
        }
    }
    if found.is_empty() {
        return Err(changed());
    }
    Ok(found)
}

fn inside(status: &str, host: i32) -> io::Result<i32> {
    let mut ids = item(status, "NSpid:")?.split_ascii_whitespace();
    if ids.next().and_then(number) != Some(host) {
        return Err(denied());
    }
    let inner = ids
        .next()
        .and_then(number)
        .filter(|id| *id > 0)
        .ok_or_else(denied)?;
    if ids.next().is_some() {
        return Err(denied());
    }
    Ok(inner)
}

fn namespace(pid: i32) -> io::Result<(u64, u64)> {
    let meta = fs::metadata(format!("/proc/{pid}/ns/pid"))?;
    Ok((meta.dev(), meta.ino()))
}

fn tree(parents: &BTreeMap<i32, i32>, init: i32) -> bool {
    parents
        .get(&init)
        .is_some_and(|p| *p > 1 && !parents.contains_key(p))
        && parents.keys().all(|&id| {
            let mut current = id;
            for _ in 0..parents.len() {
                if current == init {
                    return true;
                }
                let Some(&parent) = parents.get(&current) else {
                    return false;
                };
                current = parent;
            }
            false
        })
}

pub(super) fn inspect(
    key: &Key,
    path: &str,
    leaders: &BTreeSet<i32>,
    tids: &BTreeSet<i32>,
    effective: &Mask,
) -> io::Result<Members> {
    if !leaders.contains(&key.init) || !leaders.is_subset(tids) {
        return Err(denied());
    }
    let ns = identity::writer_access(key)
        .then(|| namespace(key.init))
        .transpose()?;
    if let Some(guest) = ns {
        // Reading PID 1's namespace is privileged even on a fully delegated
        // user slice. Compare with our own single-level host PID namespace.
        let host = rustix::process::getpid().as_raw_nonzero().get();
        if guest == namespace(host)? || item(&text(host, "status")?, "NSpid:")? != host.to_string()
        {
            return Err(denied());
        }
    }
    let mut parents = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut threads = BTreeMap::new();
    // cgroup.threads covers every TID, even if a process races enumeration.
    // Re-read both membership files after scanning to detect churn.
    for &id in tids {
        let leader = leaders.contains(&id);
        let (birth, policy) = identity::task(id, !leader)?;
        let status = text(id, "status")?;
        let group = number(item(&status, "Tgid:")?).ok_or_else(denied)?;
        let guest = inside(&status, id)?;
        if (leader != (group == id))
            || !leaders.contains(&group)
            || !seen.insert(guest)
            || (guest == 1) != (id == key.init)
            || text(id, "cgroup")? != format!("0::{path}\n")
            || (ns.is_some() && Some(namespace(id)?) != ns)
            || !matches!(
                item(&status, "State:")?.as_bytes().first(),
                Some(b'R' | b'S' | b'D' | b'I')
            )
        {
            return Err(denied());
        }
        if leader {
            let parent = number(item(&status, "PPid:")?).ok_or_else(denied)?;
            parents.insert(id, parent);
        }
        let mask = item(&status, "Cpus_allowed_list:")?;
        if identity::task(id, !leader)?.0 != birth {
            return Err(changed());
        }
        // Normalise only the all-allowed case. The effective set itself is
        // independently bound to the review and exact post-write readback.
        // Never retain a fully expanded mask per thread. For a quota-only
        // change a digest is enough to detect drift in custom affinities.
        let custom = if mask == effective.text {
            None
        } else {
            if !Mask::parse(mask).is_some_and(|m| m.within(effective)) {
                return Err(changed());
            }
            Some(crate::proof::content("container-thread", Some(mask)))
        };
        threads.insert(
            id,
            Thread {
                leader: group,
                inside: guest,
                birth,
                custom,
                policy,
            },
        );
    }
    if !tree(&parents, key.init) {
        return Err(denied());
    }
    let monitor = identity::monitor(key, *parents.get(&key.init).ok_or_else(denied)?)?;
    Ok(Members {
        monitor,
        parents,
        threads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_one_private_init_no_host_tasks_other_trees_or_nested_namespaces() {
        assert!(tree(&BTreeMap::from([(25, 20), (26, 25), (40, 26)]), 25));
        for parents in [
            vec![(25, 20), (26, 1)],
            vec![(25, 20), (26, 27), (27, 26)],
            vec![(26, 25)],
            vec![(25, 25)],
        ] {
            assert!(!tree(&parents.into_iter().collect(), 25));
        }
        assert_eq!(inside("NSpid:\t25\t1\n", 25).unwrap(), 1);
        for text in [
            "NSpid: 25\n",
            "NSpid: 55 1",
            "NSpid: 25 26 1",
            "NSpid: 25 1\nNSpid: 25 1\n",
        ] {
            assert!(inside(text, 25).is_err());
        }
        for list in ["", "1\n", "25\n25\n", "-2\n", "26 27\n"] {
            assert!(ids(list).is_err());
        }
    }
}
