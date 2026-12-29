//! Observe a bounded controller set and change one pinned profile file.
//! The global ACPI façade only exposes the intersection across drivers
//! and writes through to all of them. It is deliberately read-only even
//! on kernels where a single provider appears likely.

mod class;
#[cfg(test)]
mod tests;

use super::{Block, Device, Inventory, Key, Legacy, Reading, protocol, selectable};
use crate::{
    power_policy::{self, Domain, Issue},
    proof,
    sysfs::{Identity, Sysfs, bytes, changed, denied, identity},
};
use class::Controller;
use std::{
    fs::File,
    io::{self, ErrorKind, Write},
};

type Policy = Result<String, Issue>;

struct Class<'a> {
    kernel: &'a Sysfs,
    entries: File,
}

fn approve() -> Policy {
    power_policy::inspect(Domain::Platform)
}

fn legacy(kernel: &Sysfs) -> Option<Legacy> {
    let one = |name| kernel.node(&kernel.sys, name, false);
    let current = one("firmware/acpi/platform_profile");
    let choices = one("firmware/acpi/platform_profile_choices");
    let absent = |value: &io::Result<File>| {
        value
            .as_ref()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    if absent(&current) && absent(&choices) {
        return None;
    }
    Some(Legacy {
        current: current
            .ok()
            .and_then(|f| bytes(&f).ok())
            .filter(|s| protocol::token(s)),
        choices: choices
            .ok()
            .and_then(|f| bytes(&f).ok())
            .and_then(|s| protocol::choices(&s))
            .unwrap_or_default(),
    })
}

struct Review {
    class: Identity,
    sleep: [Option<u64>; 2],
    members: Vec<Controller>,
    partial: bool,
    policy: Policy,
}

impl Review {
    fn reading(&self, target: &Controller) -> Result<Reading, Block> {
        let current = target.current.as_deref().ok_or(Block::Unverified)?;
        let choices = target.choices.as_ref().ok_or(Block::Unverified)?;
        if !selectable(current) || !choices.iter().any(|s| s == current) {
            return Err(Block::NoRestore);
        }
        if !choices.iter().any(|s| s != current && selectable(s)) {
            return Err(Block::NoAlternative);
        }
        if !target.stamp.writable {
            return Err(Block::ReadOnly);
        }
        if self.partial || self.sleep[0].is_none() {
            return Err(Block::Unverified);
        }
        let policy = self.policy.as_ref().map_err(|e| Block::Policy(*e))?;
        if !proof::is_token(policy) {
            return Err(Block::Unverified);
        }

        // A sibling must be a genuinely separate controller. Capture its
        // current setting too, so coupling or simultaneous changes do not
        // appear as a verified success or permit a speculative rollback.
        let mut context = format!("{policy}/{:?}/{:?}", self.class, self.sleep);
        for item in &self.members {
            if item.current.is_none() || item.choices.is_none() {
                return Err(Block::Unverified);
            }
            let other = (item.key != target.key).then_some(item.current.as_deref());
            context.push_str(&format!(
                "/{item_key:?}/{:?}/{:?}/{:?}/{other:?}",
                item.name,
                item.stamp,
                item.choices,
                item_key = item.key
            ));
        }
        let digest = proof::content(&target.key.scope(), Some(&context));
        Reading::from_identity(target.key, digest, &choices.join(" "), current)
            .ok_or(Block::Unverified)
    }

    fn inventory(&self, kernel: &Sysfs) -> Inventory {
        let devices = self
            .members
            .iter()
            .map(|item| Device {
                key: item.key,
                name: item.name.clone(),
                current: item.current.clone(),
                choices: item.choices.clone().unwrap_or_default(),
                action: self.reading(item),
            })
            .collect();
        Inventory {
            devices,
            partial: self.partial,
            legacy: self.members.is_empty().then(|| legacy(kernel)).flatten(),
        }
    }
}

impl Class<'_> {
    fn review(&self, check: impl FnOnce() -> Policy) -> io::Result<Review> {
        let class = identity(&self.entries)?;
        let sleep = self.kernel.sleep_counters();
        let (keys, mut partial) = self.keys()?;
        let mut members = Vec::<Controller>::new();
        for key in &keys {
            let Ok(item) = self.controller(*key) else {
                partial = true;
                continue;
            };
            if item.current.is_none()
                || item.choices.is_none()
                || members.iter().any(|earlier| {
                    earlier.stamp.parent == item.stamp.parent
                        || earlier.stamp.dir == item.stamp.dir
                        || earlier.stamp.profile == item.stamp.profile
                })
            {
                partial = true;
            }
            members.push(item);
        }
        // Do not query the manager on absent, incomplete or read-only
        // installations. Leave the check until all drivers have reported.
        let policy = if members.is_empty() || partial || sleep[0].is_none() || !self.kernel.writable
        {
            Err(Issue::Unavailable)
        } else {
            check()
        };
        let fresh = Class::open(self.kernel)?;
        let (latest, incomplete) = fresh.keys()?;
        partial |= incomplete
            || latest != keys
            || class != identity(&fresh.entries)?
            || sleep != self.kernel.sleep_counters();
        Ok(Review {
            class,
            sleep,
            members,
            partial,
            policy,
        })
    }

    fn observe(&self, key: Key, check: impl FnOnce() -> Policy) -> io::Result<(Reading, Identity)> {
        let review = self.review(check)?;
        let target = review
            .members
            .iter()
            .find(|item| item.key == key)
            .ok_or_else(changed)?;
        let value = review.reading(target).map_err(|_| changed())?;
        // A policy lookup may itself take time. After that lookup,
        // re-read siblings then the selected endpoint last. Holding an
        // open writer alone does not protect against an independent
        // change to the same firmware control.
        for item in review
            .members
            .iter()
            .filter(|item| item.key != key)
            .chain(std::iter::once(target))
        {
            if self.controller(item.key).as_ref().ok() != Some(item) {
                return Err(changed());
            }
        }
        if self.kernel.sleep_counters() != review.sleep {
            return Err(changed());
        }
        Ok((value, target.stamp.profile))
    }

    fn change(
        &self,
        old: &Reading,
        next: &Reading,
        check: impl FnOnce() -> Policy,
    ) -> io::Result<()> {
        if old.change(next.current()).as_ref() != Some(next) {
            return Err(denied());
        }
        let key = old.key();
        let (dir, _) = self.locate(key)?;
        let mut pinned = self.kernel.node(&dir, "profile", true)?;
        let (live, endpoint) = self.observe(key, check)?;
        if live != *old || identity(&pinned)? != endpoint {
            return Err(changed());
        }
        // Use one syscall on this exact open instance. There is no kernel
        // compare-and-set and a short write may already have had an effect.
        let body = format!("{}\n", next.current());
        if pinned.write(body.as_bytes())? != body.len() {
            return Err(ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

fn inventory(kernel: &Sysfs, check: impl FnOnce() -> Policy) -> io::Result<Inventory> {
    match Class::open(kernel) {
        Ok(class) => Ok(class.review(check)?.inventory(kernel)),
        Err(e) => Ok(Inventory {
            devices: Vec::new(),
            partial: e.kind() != ErrorKind::NotFound,
            legacy: legacy(kernel),
        }),
    }
}

pub fn scan() -> io::Result<Inventory> {
    inventory(&Sysfs::system()?, approve)
}

pub fn observe(key: Key) -> io::Result<Reading> {
    Class::open(&Sysfs::system()?)?
        .observe(key, approve)
        .map(|(reading, _)| reading)
}

pub fn change(old: &Reading, next: &Reading) -> io::Result<()> {
    Class::open(&Sysfs::system()?)?.change(old, next, approve)
}
