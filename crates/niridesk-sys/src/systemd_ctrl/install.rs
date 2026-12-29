//! Bound the blast radius of permanent enable/disable changes.
//! "disable" removes arbitrary links, including custom aliases and Also= siblings.
//! Read systemd's own dry-run removal set via is-enabled --full, then compare it
//! with precisely the links the current install rules can recreate. Never use
//! --force, --now, direct edits or inferred state from an instance's template.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{ServiceError, is_valid_systemd_unit_name, units::protects_session};
use crate::system_ops::SystemdUnitAction;

/// This proof records only relative install paths, never the unit definition or secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallProof {
    pub enabled: bool,
    pub links: BTreeSet<PathBuf>,
}

fn link_report(raw: &str) -> Result<(bool, BTreeSet<PathBuf>), ServiceError> {
    let mut lines = raw.lines();
    let enabled = match lines.next() {
        Some("enabled") => true,
        Some("disabled") => false,
        Some("masked" | "masked-runtime") => return Err(ServiceError::Masked),
        Some("enabled-runtime" | "linked" | "linked-runtime") => return Err(ServiceError::Linked),
        Some(_) => return Err(ServiceError::Fixed),
        None => return Err(ServiceError::Incomplete),
    };
    let mut links = BTreeSet::new();
    for line in lines {
        let raw = line.strip_prefix("  ").ok_or(ServiceError::Incomplete)?;
        let path = Path::new(raw);
        if !path.is_absolute() || raw.chars().any(char::is_control) || links.len() >= 256 {
            return Err(ServiceError::Linked);
        }
        links.insert(path.to_owned());
    }
    Ok((enabled, links))
}

/// Handle continuation and empty-list assignment explicitly. Only direct, literal
/// destinations can be round-tripped without guessing local specifier expansion.
fn rules(text: &str) -> Result<BTreeMap<String, Vec<String>>, ServiceError> {
    let mut install = false;
    let mut rules = BTreeMap::<String, Vec<String>>::new();
    let mut logical = String::new();
    for physical in text.lines() {
        let line = physical.trim_start_matches('\u{feff}').trim();
        if line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(cont) = line.strip_suffix('\\') {
            logical.push_str(cont);
            logical.push(' ');
            continue;
        }
        logical.push_str(line);
        let complete = std::mem::take(&mut logical);
        let line = complete.trim();
        if line.starts_with('[') {
            install = line == "[Install]";
            continue;
        }
        if !install || line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(ServiceError::Linked)?;
        let key = key.trim();
        if key == "DefaultInstance" {
            continue;
        } // templates are never mutated
        if !matches!(
            key,
            "WantedBy" | "RequiredBy" | "UpheldBy" | "Alias" | "Also"
        ) {
            return Err(ServiceError::Linked);
        }
        let entries = rules.entry(key.to_owned()).or_default();
        if value.trim().is_empty() {
            // Unlike the strv parser used by WantedBy and Alias, systemd queues
            // each Also= unit immediately. A later empty assignment cannot unqueue it.
            if key != "Also" {
                entries.clear();
            }
        } else {
            entries.extend(value.split_ascii_whitespace().map(str::to_owned));
        }
    }
    if !logical.is_empty() {
        return Err(ServiceError::Linked);
    }
    Ok(rules)
}

fn expected_links(
    unit: &str,
    user: bool,
    definition: &str,
) -> Result<BTreeSet<PathBuf>, ServiceError> {
    let mut expected = BTreeSet::new();
    for (key, values) in rules(definition)? {
        for name in values {
            if !is_valid_systemd_unit_name(&name) || !name.contains('.') || expected.len() >= 256 {
                return Err(ServiceError::Linked);
            }
            let path = match key.as_str() {
                "Alias" => {
                    if protects_session(&name, user, SystemdUnitAction::Disable)
                        || name.rsplit('.').next() != unit.rsplit('.').next()
                        || name == unit
                    {
                        return Err(ServiceError::Protected);
                    }
                    PathBuf::from(name)
                }
                "Also" if name == unit => continue,
                "Also" => return Err(ServiceError::Linked),
                "WantedBy" => PathBuf::from(format!("{name}.wants")).join(unit),
                "RequiredBy" => PathBuf::from(format!("{name}.requires")).join(unit),
                "UpheldBy" => PathBuf::from(format!("{name}.upholds")).join(unit),
                _ => return Err(ServiceError::Linked),
            };
            expected.insert(path);
        }
    }
    if expected.is_empty() {
        return Err(ServiceError::Fixed);
    }
    Ok(expected)
}

fn check_directory(path: &Path) -> Result<(), ServiceError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(ServiceError::Linked),
    }
}

fn verify_paths(
    dir: &Path,
    expected: BTreeSet<PathBuf>,
    fragment: &Path,
    output: &str,
) -> Result<InstallProof, ServiceError> {
    let (enabled, reported) = link_report(output)?;
    let intended: BTreeSet<_> = expected.iter().map(|path| dir.join(path)).collect();
    if (enabled && reported != intended) || (!enabled && !reported.is_empty()) {
        return Err(ServiceError::Linked);
    }
    check_directory(dir)?;
    for path in intended {
        check_directory(path.parent().ok_or(ServiceError::Linked)?)?;
        // A conflicting file can be overwritten by systemd's dependency link
        // creation even without --force. Check for broken symlinks as well.
        match fs::symlink_metadata(&path) {
            Err(e) if !enabled && e.kind() == ErrorKind::NotFound => {}
            Ok(m)
                if enabled
                    && m.is_symlink()
                    && fs::read_link(&path).is_ok_and(|target| target == fragment) => {}
            _ => return Err(ServiceError::Linked),
        }
    }
    Ok(InstallProof {
        enabled,
        links: expected,
    })
}

pub(super) fn prove(
    unit: &str,
    user: bool,
    fragment: &Path,
    definition: &str,
    output: &str,
) -> Result<InstallProof, ServiceError> {
    let dir = if user {
        crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
            .map_err(|_| ServiceError::Identity)?
            .join("systemd/user")
    } else {
        PathBuf::from("/etc/systemd/system")
    };
    let expected = expected_links(unit, user, definition)?;
    // An alias at a higher-priority config root can shadow a real vendor unit
    // even when the destination itself is currently absent. Such an installation
    // is not a reversible one-unit change.
    let vendor = if user {
        "systemd/user"
    } else {
        "systemd/system"
    };
    for alias in expected
        .iter()
        .filter(|path| path.components().count() == 1)
    {
        for base in ["/usr/lib", "/usr/local/lib", "/run", "/etc"] {
            let parent = Path::new(base).join(vendor);
            if parent != dir
                && !matches!(fs::symlink_metadata(parent.join(alias)),Err(e) if e.kind()==ErrorKind::NotFound)
            {
                return Err(ServiceError::Linked);
            }
        }
    }
    verify_paths(&dir, expected, fragment, output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::os::unix::fs::symlink;

    #[test]
    fn install_plan_recognizes_real_related_units_resets_and_unsafe_aliases() {
        let content = "[Service]\nEnvironment=Also=ignored\n[Install]\nWantedBy=default.target \\\n other.target\nAlias=org.demo.service\n";
        let links = expected_links("demo.service", true, content).unwrap();
        assert_eq!(links.len(), 3);
        assert!(links.contains(Path::new("other.target.wants/demo.service")));
        for addition in [
            "Also=other.service",
            "Also=other.service\nAlso=",
            "\u{feff}[Install]\nAlso=other.service",
            "Alias=dbus.service",
            "Alias=../bad.service",
            "WantedBy=%i.target",
        ] {
            assert!(expected_links("demo.service", true, &format!("{content}{addition}")).is_err());
        }
        let reset = format!("{content}Alias=\nWantedBy=\nWantedBy=local.target");
        assert_eq!(
            expected_links("demo.service", true, &reset).unwrap().len(),
            1
        );
    }

    #[test]
    fn only_reversible_links_may_be_removed_or_created() {
        let ws = SocketWorkspace::new().unwrap();
        let dir = ws.path();
        let fragment = dir.join("demo.service");
        fs::write(&fragment, b"[Install]\nWantedBy=default.target\n").unwrap();
        let link = dir.join("default.target.wants/demo.service");
        let verify = |raw: &str| {
            let rules =
                expected_links("demo.service", true, "[Install]\nWantedBy=default.target").unwrap();
            verify_paths(dir, rules, &fragment, raw)
        };
        let enabled = format!("enabled\n  {}\n", link.display());
        assert!(verify("disabled\n").is_ok());
        fs::create_dir(link.parent().unwrap()).unwrap();
        symlink(&fragment, &link).unwrap();
        assert!(verify(&enabled).is_ok());
        assert!(verify("disabled\n").is_err());
        assert!(verify("enabled\n").is_err());
        assert!(verify(&(enabled.clone() + "  /etc/other.service\n")).is_err());
        assert!(verify("enabled-runtime\n").is_err());
        fs::remove_file(&link).unwrap();
        symlink("../demo.service", &link).unwrap();
        assert_eq!(verify(&enabled), Err(ServiceError::Linked));
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"custom").unwrap();
        assert!(verify("disabled\n").is_err());
    }
}
