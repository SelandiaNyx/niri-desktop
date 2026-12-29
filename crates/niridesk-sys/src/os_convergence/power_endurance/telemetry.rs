//! Read-only, on-demand diagnostics independent of the profile action.
//! Report all verified batteries, group observed SATA and CPU policies
//! by actual values, and show sensor readings separately. The historical
//! tmpfiles path is checked for existence only, never parsed or executed.

mod battery;
mod rails;
pub use battery::Battery;
pub use rails::Rail;

use crate::{fs_safe, hardware_control::supply};
use std::{collections::BTreeMap, fs, io, path::Path};

const LEGACY: &str = "/etc/tmpfiles.d/98-niridesk-power-tune.conf";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rule {
    Missing,
    Present,
    #[default]
    Unverified,
}

#[derive(Default)]
pub struct Policies {
    /// Group counts refer to reporting hosts or policies, not disks or cores.
    pub counts: BTreeMap<String, usize>,
    pub partial: bool,
}

#[derive(Default)]
pub struct Diagnostics {
    pub online: Option<bool>,
    pub batteries: Vec<Battery>,
    pub batteries_partial: bool,
    pub rails: Vec<Rail>,
    pub aspm: Option<String>,
    pub sata: Policies,
    pub epp: Policies,
    pub watchdog: Option<bool>,
    pub legacy: Rule,
}

fn text(path: &Path) -> io::Result<String> {
    let text = fs_safe::read_string_bounded_strict(path, 4096, true)?;
    Ok(text.trim().to_owned())
}

fn token(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| n.parse::<u32>().is_ok_and(|v| v.to_string() == n))
}

fn policies(root: &Path, prefix: &str, leaf: &str) -> Policies {
    let mut report = Policies::default();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => {
            report.partial = e.kind() != io::ErrorKind::NotFound;
            return report;
        }
    };
    for (n, entry) in entries.enumerate() {
        if n >= 4096 {
            report.partial = true;
            break;
        }
        let Ok(entry) = entry else {
            report.partial = true;
            continue;
        };
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| numbered(name, prefix))
        {
            continue;
        }
        match text(&entry.path().join(leaf)) {
            Ok(value)
                if token(&value)
                    && (report.counts.len() < 32 || report.counts.contains_key(&value)) =>
            {
                *report.counts.entry(value).or_default() += 1;
            }
            // Many SCSI hosts have no SATA ALPM attribute at all.
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => report.partial = true,
        }
    }
    report
}

fn aspm(input: &str) -> Option<String> {
    let mut active = None;
    for part in input.split_ascii_whitespace() {
        if let Some(current) = part.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            if !token(current) || active.replace(current.to_owned()).is_some() {
                return None;
            }
        } else if !token(part) {
            return None;
        }
    }
    active
}

pub(super) fn sample(sys: &Path, proc: &Path, rule: &Path) -> Diagnostics {
    let root = sys.join("class/power_supply");
    let (sources, batteries_partial) = supply::batteries(&root);
    Diagnostics {
        online: supply::external_online(&root),
        batteries: sources.iter().map(Battery::sample).collect(),
        batteries_partial,
        rails: rails::sample(&sys.join("class/hwmon")),
        aspm: text(&sys.join("module/pcie_aspm/parameters/policy"))
            .ok()
            .and_then(|s| aspm(&s)),
        sata: policies(
            &sys.join("class/scsi_host"),
            "host",
            "link_power_management_policy",
        ),
        epp: policies(
            &sys.join("devices/system/cpu/cpufreq"),
            "policy",
            "energy_performance_preference",
        ),
        watchdog: match text(&proc.join("sys/kernel/nmi_watchdog")).as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        },
        legacy: match fs::symlink_metadata(rule) {
            Ok(_) => Rule::Present,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Rule::Missing,
            Err(_) => Rule::Unverified,
        },
    }
}

pub(super) fn inspect() -> Diagnostics {
    sample(Path::new("/sys"), Path::new("/proc"), Path::new(LEGACY))
}
