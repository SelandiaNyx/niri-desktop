//! Passive checks for direct CPU or firmware controls. The caller and
//! the administrator repeat the same short, local-only observation. A
//! live profile owner, another known writer or an incomplete answer
//! blocks the edit. This does not start, stop or reconfigure any service.

mod bus;
use crate::bounded_command as process;
#[cfg(test)]
mod tests;

use crate::{proof, services};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    Cpu,
    Platform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Unavailable,
    /// The profile API actually has an owner. Use the existing PPD UI.
    Ppd,
    /// A unit or job can race this domain, even if it has no bus API.
    Manager(&'static str),
}

type Result<T> = std::result::Result<T, Issue>;

const COMMON: &[&str] = &[
    "power-profiles-daemon.service",
    "tuned.service",
    "tuned-ppd.service",
    "tlp.service",
    "tlp-pd.service",
    "tlp-sleep.service",
    "system76-power.service",
    "tccd.service",
];
const CPU: &[&str] = &[
    "auto-cpufreq.service",
    "cpupower.service",
    "cpufrequtils.service",
    "laptop-mode.service",
];
const PLATFORM: &[&str] = &["asusd.service", "legiond.service"];
const PPD: [&str; 2] = [
    "org.freedesktop.UPower.PowerProfiles",
    "net.hadess.PowerProfiles",
];

impl Domain {
    fn units(self) -> Vec<&'static str> {
        COMMON
            .iter()
            .chain(match self {
                Self::Cpu => CPU,
                Self::Platform => PLATFORM,
            })
            .copied()
            .collect()
    }
}

// org.freedesktop.systemd1.Manager.ListUnitsByPatterns returns
// a(ssssssouso). Ignore localized descriptions, never journal or expose
// them, and never ask the manager to LoadUnit when an item is absent.
#[derive(serde::Deserialize)]
struct Unit(
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    u32,
    String,
    String,
);

fn inactive(domain: Domain, rows: Vec<Unit>) -> Result<BTreeMap<&'static str, String>> {
    let expected = domain.units();
    let mut states = BTreeMap::new();
    for Unit(unit, _description, load, active, sub, follows, path, job, kind, job_path) in rows {
        let id = expected
            .iter()
            .copied()
            .find(|name| *name == unit)
            .ok_or(Issue::Unavailable)?;
        if job != 0 || !kind.is_empty() || active != "inactive" {
            return Err(Issue::Manager(id));
        }
        // Older managers use the unit's object path as the no-job
        // placeholder. A nonzero id, nonempty type or other job path
        // must never be mistaken for a quiet unit.
        if !matches!(load.as_str(), "loaded" | "not-found" | "masked")
            || sub != "dead"
            || !follows.is_empty()
            || !path.starts_with("/org/freedesktop/systemd1/unit/")
            || (job_path != "/" && job_path != path)
            || states.insert(id, load).is_some()
        {
            return Err(Issue::Unavailable);
        }
    }
    Ok(states)
}

trait Probe {
    fn id(&mut self) -> Result<String>;
    fn manager(&mut self) -> Result<String>;
    fn units(&mut self, domain: Domain) -> Result<Vec<Unit>>;
    fn owned(&mut self, name: &'static str) -> Result<bool>;
}

fn check(domain: Domain, program: &str, probe: &mut impl Probe) -> Result<String> {
    let id = probe.id()?;
    let manager = probe.manager()?;
    let rows = probe.units(domain)?;
    // Only the bus itself receives these exact ownership checks. In
    // particular no PPD getter is called to test whether it is present.
    for name in PPD {
        if probe.owned(name)? {
            return Err(Issue::Ppd);
        }
    }
    if probe.owned("com.redhat.tuned")? {
        return Err(Issue::Manager("tuned.service"));
    }
    let states = inactive(domain, rows)?;
    if probe.manager()? != manager || probe.id()? != id {
        return Err(Issue::Unavailable);
    }
    // Bind only relevant evidence. Unrelated services and the short-lived
    // bus connections made by this check must not invalidate a review.
    let evidence = format!("{domain:?}/{program}/{id}/{manager}/{states:?}");
    Ok(proof::content("power-policy-v1", Some(&evidence)))
}

/// Blocking, bounded observation for a worker or the one-shot helper.
/// Recheck after authorization and just before changing the reviewed
/// resource. External drivers have no shared lock with these callers.
pub fn inspect(domain: Domain) -> Result<String> {
    let identify = || services::fixed_identity(bus::TOOL).map_err(|_| Issue::Unavailable);
    let tool = identify()?;
    let token = check(domain, &tool, &mut bus::Local::new())?;
    if identify()? != tool {
        return Err(Issue::Unavailable);
    }
    Ok(token)
}
