//! Shared read-only CPUFreq summary for the sampler and the silicon card.
//! Current frequency is weighted by online members of each policy. Lists
//! offered to the whole host contain only values common to every domain.
//! The privileged editor must discover and verify its own targets.

use super::types::{read_trimmed_sysfs, read_u64_sysfs};
use crate::fs_safe::cpufreq::{PolicyPath, policy_paths};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const CPU_ROOT: &str = "/sys/devices/system/cpu";
const GOVERNOR: &str = "scaling_governor";
const PREFERENCE: &str = "energy_performance_preference";

#[derive(Debug, Default, Clone)]
pub(crate) struct Summary {
    pub driver: Option<String>,
    pub governor: Option<String>,
    pub epp: Option<String>,
    pub governors: Vec<String>,
    pub preferences: Vec<String>,
    pub min_mhz: u32,
    pub max_mhz: u32,
    pub current_mhz: u32,
    pub performance_lock: bool,
}

fn valid(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn token(path: &Path, key: &str) -> Option<String> {
    read_trimmed_sysfs(&path.join(key)).filter(|s| valid(s))
}

fn choices(path: &Path, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(value) = read_trimmed_sysfs(&path.join(key)) {
        for name in value.split_ascii_whitespace() {
            if !valid(name) {
                return Vec::new();
            }
            if !out.iter().any(|s| s == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

fn common(initial: &mut Option<String>, value: Option<String>, first: bool) {
    if first {
        *initial = value;
    } else if *initial != value {
        *initial = None;
    }
}

fn intersection(all: &mut Vec<String>, next: Vec<String>, first: bool) {
    if first {
        *all = next;
    } else {
        all.retain(|value| next.contains(value));
    }
}

fn megahertz(khz: u128) -> Option<u32> {
    u32::try_from(khz / 1000).ok().filter(|value| *value > 0)
}

fn limit(path: &Path, live: &str, hardware: &str) -> Option<u32> {
    [live, hardware]
        .into_iter()
        .find_map(|key| megahertz(u128::from(read_u64_sysfs(&path.join(key))?)))
}

fn average(policies: &[PolicyPath]) -> u32 {
    let mut khz = 0u128;
    let mut count = 0u128;
    for policy in policies {
        if let Some(current) = read_u64_sysfs(&policy.directory.join("scaling_cur_freq"))
            && megahertz(current.into()).is_some()
        {
            let weight = policy.cpus.len() as u128;
            khz += u128::from(current) * weight;
            count += weight;
        }
    }
    khz.checked_div(count)
        .and_then(megahertz)
        .unwrap_or_default()
}

impl Summary {
    pub(crate) fn read(root: &Path) -> Self {
        Self::from_paths(&policy_paths(root))
    }

    fn from_paths(policies: &[PolicyPath]) -> Self {
        let mut status = Self::default();
        for (index, policy) in policies.iter().enumerate() {
            let dir = &policy.directory;
            let driver = token(dir, "scaling_driver");
            let governor = token(dir, GOVERNOR);
            let epp = token(dir, PREFERENCE);
            // Report the lock only for a controller actually advertising
            // EPP. Never substitute another governor for this preference.
            if matches!(driver.as_deref(), Some("intel_pstate" | "amd-pstate-epp"))
                && governor.as_deref() == Some("performance")
                && epp.is_some()
            {
                status.performance_lock = true;
            }
            let first = index == 0;
            common(&mut status.driver, driver, first);
            common(&mut status.governor, governor, first);
            common(&mut status.epp, epp, first);
            intersection(
                &mut status.governors,
                choices(dir, "scaling_available_governors"),
                first,
            );
            intersection(
                &mut status.preferences,
                choices(dir, "energy_performance_available_preferences"),
                first,
            );
            if let Some(min) = limit(dir, "scaling_min_freq", "cpuinfo_min_freq")
                && (status.min_mhz == 0 || min < status.min_mhz)
            {
                status.min_mhz = min;
            }
            if let Some(max) = limit(dir, "scaling_max_freq", "cpuinfo_max_freq") {
                status.max_mhz = status.max_mhz.max(max);
            }
        }
        status.current_mhz = average(policies);
        status
    }
}

/// Re-read live clocks on each requested sample. Changes to the online
/// CPU set invalidate the path cache immediately. Driver replacement and
/// new limits are picked up on demand without an idle polling timer.
#[derive(Default)]
pub(super) struct FrequencyCache {
    sampled: Option<Instant>,
    paths: Vec<PolicyPath>,
    status: Summary,
}

impl FrequencyCache {
    pub(super) fn sample(&mut self, changed: bool) -> Summary {
        self.sample_in(Path::new(CPU_ROOT), changed)
    }

    fn sample_in(&mut self, root: &Path, changed: bool) -> Summary {
        if changed
            || self
                .sampled
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.paths = policy_paths(root);
            self.status = Summary::from_paths(&self.paths);
            self.sampled = Some(Instant::now());
        } else {
            self.status.current_mhz = average(&self.paths);
        }
        self.status.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    fn policy(root: &Path, id: u32, cpus: &str, governor: &str, current: &str) {
        let p = root.join(format!("cpufreq/policy{id}"));
        fs::create_dir_all(&p).unwrap();
        for (key, value) in [
            ("affected_cpus", cpus),
            (GOVERNOR, governor),
            ("scaling_cur_freq", current),
            ("cpuinfo_min_freq", "600000"),
            ("scaling_max_freq", "3700000"),
            ("scaling_driver", "intel_pstate"),
            ("scaling_available_governors", "performance powersave"),
            (PREFERENCE, "balance_power"),
            (
                "energy_performance_available_preferences",
                "power balance_power",
            ),
        ] {
            fs::write(p.join(key), format!("{value:4096}")).unwrap();
        }
    }

    #[test]
    fn shared_domains_use_online_weight_and_intersection_in_kernel_order() {
        let root = SocketWorkspace::new().unwrap();
        policy(&root, 3, "6 7 8", "powersave", "1000000");
        policy(&root, 18, "18", "performance", "3000000");
        let p = root.join("cpufreq/policy18");
        fs::write(
            p.join("scaling_available_governors"),
            "ondemand performance",
        )
        .unwrap();
        fs::write(
            p.join("energy_performance_available_preferences"),
            "balance_power power perf",
        )
        .unwrap();
        fs::write(p.join(PREFERENCE), "performance").unwrap();
        fs::write(p.join("scaling_min_freq"), "400000").unwrap();
        let status = Summary::read(&root);
        assert_eq!(
            (status.current_mhz, status.min_mhz, status.max_mhz),
            (1500, 400, 3700)
        );
        assert_eq!(status.driver.as_deref(), Some("intel_pstate"));
        assert!(status.governor.is_none() && status.epp.is_none());
        assert_eq!(status.governors, ["performance"]);
        assert_eq!(status.preferences, ["power", "balance_power"]);
        assert!(status.performance_lock);
    }

    #[test]
    fn hotplug_rebuilds_the_cache_and_missing_epp_does_not_hide_other_values() {
        let root = SocketWorkspace::new().unwrap();
        let mut cache = FrequencyCache::default();
        assert_eq!(cache.sample_in(&root, false).current_mhz, 0);
        policy(&root, 19, "19", "powersave", "1200000");
        let p = root.join("cpufreq/policy19");
        fs::remove_file(p.join("energy_performance_available_preferences")).unwrap();
        fs::remove_file(p.join(PREFERENCE)).unwrap();
        let status = cache.sample_in(&root, true);
        assert_eq!(status.current_mhz, 1200);
        assert!(status.preferences.is_empty());
        assert_eq!(status.governor.as_deref(), Some("powersave"));
        fs::write(p.join("scaling_cur_freq"), "2500000").unwrap();
        assert_eq!(cache.sample_in(&root, false).current_mhz, 2500);
        fs::write(p.join("affected_cpus"), "\n").unwrap();
        assert!(cache.sample_in(&root, true).driver.is_none());
    }
}
