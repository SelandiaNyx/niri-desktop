//! Bound the blast radius of permanent enable/disable changes.
//! "disable" removes arbitrary links, including custom aliases and Also= siblings.
//! Read systemd's own dry-run removal set via is-enabled --full, then compare it
//! with precisely the links the current install rules can recreate. Never use
//! --force, --now, direct edits or inferred state from an instance's template.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{
    ServiceError, SystemdUnitAction,
    definition::{directory, stamp},
    is_valid_systemd_unit_name, protects_session,
};

/// This proof records only relative install paths, never the unit definition or secrets.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct InstallProof {
    pub enabled: bool,
    pub identity: String,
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
        if !links.insert(path.to_owned()) {
            return Err(ServiceError::Linked);
        }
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

fn check_directory(path: &Path, user: bool) -> Result<Option<(u64, u64)>, ServiceError> {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && (user || m.uid() == 0 && m.mode() & 0o022 == 0) => {
            Ok(Some((m.dev(), m.ino())))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => Err(ServiceError::Linked),
    }
}

/// New systemd versions can unmask dependency links on an enable even
/// when the unit itself is disabled. Such masks are custom state that an
/// inverse disable cannot reproduce. Refuse just that installation change.
fn verify_masks(root: &Path, unit: &str) -> Result<(), ServiceError> {
    let entries = match fs::read_dir(root) {
        Ok(items) => items,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(ServiceError::Linked),
    };
    for (index, item) in entries.enumerate() {
        if index >= 4096 {
            return Err(ServiceError::Linked);
        }
        let item = item.map_err(|_| ServiceError::Linked)?;
        let name = item.file_name();
        if ![".wants", ".requires", ".upholds"]
            .iter()
            .any(|s| name.as_encoded_bytes().ends_with(s.as_bytes()))
        {
            continue;
        }
        if !item.file_type().is_ok_and(|t| t.is_dir()) {
            return Err(ServiceError::Linked);
        }
        let path = item.path().join(unit);
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // Any extra matching file is incompatible with a clean,
            // disabled starting point, including a link to /dev/null.
            _ => return Err(ServiceError::Linked),
        }
    }
    Ok(())
}

fn verify_paths(
    dir: &Path,
    expected: BTreeSet<PathBuf>,
    fragment: &Path,
    output: &str,
    user: bool,
) -> Result<InstallProof, ServiceError> {
    let (enabled, reported) = link_report(output)?;
    let intended: BTreeSet<_> = expected.iter().map(|path| dir.join(path)).collect();
    if (enabled && reported != intended) || (!enabled && !reported.is_empty()) {
        return Err(ServiceError::Linked);
    }
    if !user {
        directory(dir.parent().ok_or(ServiceError::Linked)?)?;
    }
    let mut evidence = vec![format!("{:?}", check_directory(dir, user)?)];
    for path in intended {
        evidence.push(format!(
            "{:?}",
            check_directory(path.parent().ok_or(ServiceError::Linked)?, user)?
        ));
        // A conflicting file can be overwritten by systemd's dependency link
        // creation even without --force. Check for broken symlinks as well.
        match fs::symlink_metadata(&path) {
            Err(e) if !enabled && e.kind() == ErrorKind::NotFound => {}
            Ok(m)
                if enabled
                    && m.is_symlink()
                    && (user || std::os::unix::fs::MetadataExt::uid(&m) == 0)
                    && fs::read_link(&path)
                        .is_ok_and(|target| target.as_os_str() == fragment.as_os_str()) =>
            {
                evidence.push(stamp(&m));
            }
            _ => return Err(ServiceError::Linked),
        }
    }
    Ok(InstallProof {
        identity: crate::proof::content("service-install-v1", Some(&evidence.join("/"))),
        enabled,
        links: expected,
    })
}

pub fn prove(
    unit: &str,
    user: bool,
    fragment: &Path,
    definition: &str,
    output: &str,
    user_root: Option<&Path>,
) -> Result<InstallProof, ServiceError> {
    let dir = if user {
        user_root
            .ok_or(ServiceError::Identity)?
            .join("systemd/user")
    } else {
        if user_root.is_some() {
            return Err(ServiceError::Identity);
        }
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
    let proof = verify_paths(&dir, expected, fragment, output, user)?;
    if !proof.enabled {
        verify_masks(&dir, unit)?;
    }
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_fs::sockets::SocketWorkspace;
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
            verify_paths(dir, rules, &fragment, raw, true)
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

    #[test]
    fn same_path_relink_changes_proof_and_a_custom_mask_is_not_a_clean_disable() {
        let ws = SocketWorkspace::new().unwrap();
        let root = ws.path();
        let folder = root.join("default.target.wants");
        fs::create_dir(&folder).unwrap();
        let actual = folder.join("demo.service");
        let fragment = root.join("demo.service");
        fs::write(&fragment, "[Install]\nWantedBy=default.target\n").unwrap();
        symlink(&fragment, &actual).unwrap();
        let observed = || {
            verify_paths(
                root,
                ["default.target.wants/demo.service".into()].into(),
                &fragment,
                &format!("enabled\n  {}\n", actual.display()),
                true,
            )
            .unwrap()
        };
        let a = observed();
        let incoming = root.join("new");
        symlink(&fragment, &incoming).unwrap();
        fs::rename(incoming, &actual).unwrap();
        let b = observed();
        assert_eq!(a.links, b.links);
        assert_ne!(a.identity, b.identity);
        fs::remove_file(actual).unwrap();
        symlink("/dev/null", folder.join("other.service")).unwrap();
        assert!(verify_masks(root, "demo.service").is_ok());
        symlink("/dev/null", folder.join("demo.service")).unwrap();
        assert_eq!(
            verify_masks(root, "demo.service"),
            Err(ServiceError::Linked)
        );
    }
}
