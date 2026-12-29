//! Read-only Linux CPUFreq directory layout used by diagnostics and sampling.
//! Prefer canonical policy directories to avoid reading one shared domain N
//! times. The older per-CPU view is only a fallback. These paths, including
//! legacy links, must never be trusted by the privileged writer.

use crate::read_string_bounded_strict;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

// sysfs reports PAGE_SIZE as st_size even for a two-byte flag. The
// shared reader checks this first. Validate the actual token separately.
const ATTRIBUTE_LIMIT: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyPath {
    pub directory: PathBuf,
    /// Online logical CPU numbers. The policy number may be offline itself.
    pub cpus: Vec<u32>,
}

// A kernel-generated index is a canonical unsigned decimal. Don't allocate
// an array using the largest index, especially in restricted containers.
fn index(value: &str) -> Option<u32> {
    let id: u32 = value.parse().ok()?;
    (id.to_string() == value).then_some(id)
}

fn directories(root: &Path, prefix: &str) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut result: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let id = index(entry.file_name().to_str()?.strip_prefix(prefix)?)?;
            entry.file_type().ok()?.is_dir().then(|| (id, entry.path()))
        })
        .collect();
    result.sort_unstable_by_key(|(id, _)| *id);
    result
}

fn affected(directory: &Path, number: u32) -> Option<Vec<u32>> {
    let data = match read_string_bounded_strict(&directory.join("affected_cpus"), 64 * 1024, true) {
        Ok(data) => data,
        // A partial sysfs export may only expose the frequency attributes.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(vec![number]),
        Err(_) => return None,
    };
    let mut members: Vec<_> = data
        .split_ascii_whitespace()
        .map(index)
        .collect::<Option<_>>()?;
    members.sort_unstable();
    // Empty affected_cpus means every CPU in this policy is offline.
    if members.is_empty() || members.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }
    Some(members)
}

/// `root` is the CPU directory below `devices/system`, never a PCI path.
pub fn policy_paths(root: &Path) -> Vec<PolicyPath> {
    let policies = directories(&root.join("cpufreq"), "policy");
    if !policies.is_empty() {
        return policies
            .into_iter()
            .filter_map(|(id, directory)| {
                let cpus = affected(&directory, id)?;
                Some(PolicyPath { directory, cpus })
            })
            .collect();
    }
    directories(root, "cpu")
        .into_iter()
        .filter_map(|(id, cpu)| {
            let directory = cpu.join("cpufreq");
            if !directory.is_dir()
                || read_string_bounded_strict(&cpu.join("online"), ATTRIBUTE_LIMIT, true)
                    .is_ok_and(|state| state.trim() == "0")
            {
                return None;
            }
            Some(PolicyPath {
                directory,
                cpus: vec![id],
            })
        })
        .collect()
}

/// Preserve distinct governor identifiers in diagnostics. A missing or
/// malformed component is not evidence that the remaining mode is global.
pub fn governors(root: &Path) -> Option<String> {
    let mut values = BTreeSet::new();
    for path in policy_paths(root) {
        let data = read_string_bounded_strict(
            &path.directory.join("scaling_governor"),
            ATTRIBUTE_LIMIT,
            true,
        )
        .ok()?;
        let name = data.trim();
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        values.insert(name.to_owned());
    }
    (!values.is_empty()).then(|| values.into_iter().collect::<Vec<_>>().join(" / "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sockets::SocketWorkspace;

    #[test]
    fn canonical_policies_handle_holes_shared_members_and_inactive_domains() {
        let root = SocketWorkspace::new().unwrap();
        for (id, cpus, mode) in [
            ("20", "23 21 20", "powersave"),
            ("4", "5", "schedutil"),
            ("16", "", "ignored"),
            ("02", "2", "ignored"),
            ("13", "13 broken", "ignored"),
            ("14", "14 14", "ignored"),
        ] {
            let path = root.join(format!("cpufreq/policy{id}"));
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("affected_cpus"), cpus).unwrap();
            fs::write(path.join("scaling_governor"), format!("{mode:4096}")).unwrap();
        }
        fs::create_dir_all(root.join("cpu55/cpufreq")).unwrap();
        let paths = policy_paths(&root);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].cpus, [5]);
        assert_eq!(paths[1].cpus, [20, 21, 23]);
        assert_eq!(governors(&root).as_deref(), Some("powersave / schedutil"));
        fs::write(
            paths[1].directory.join("scaling_governor"),
            "unexpected\nvalue",
        )
        .unwrap();
        assert!(governors(&root).is_none());
    }

    #[test]
    fn legacy_layout_needs_no_first_cpu_and_skips_offline_entries() {
        let root = SocketWorkspace::new().unwrap();
        assert!(policy_paths(&root).is_empty());
        for (name, state) in [("cpu7", "0"), ("cpu42", "1"), ("cpu+1", "1")] {
            fs::create_dir_all(root.join(name).join("cpufreq")).unwrap();
            fs::write(root.join(name).join("online"), format!("{state:4096}")).unwrap();
        }
        let paths = policy_paths(&root);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].cpus, [42]);
        assert!(governors(&root).is_none());
    }
}
