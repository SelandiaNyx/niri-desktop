//! Additional definitions seen from an application's Services tab. A package
//! may still own the exact system unit while the administrator has changed its
//! resource limits. Accept only direct, root-controlled system drop-ins reported
//! by both the manager and the merged file view. User overrides, transient files,
//! swapped base fragments and ambiguous paths stay outside package authority.

use super::ServiceError;
use std::{collections::BTreeSet, os::unix::fs::MetadataExt, path::Path};

const LIMIT: usize = 64;

fn exact_path(unit: &str, raw: &str) -> bool {
    let Some((directory, name)) = raw.rsplit_once('/') else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".conf") else {
        return false;
    };
    if stem.is_empty()
        || stem.starts_with('.')
        || name.len() > 255
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
    {
        return false;
    }
    // system.control is the persistent location used by systemd's own
    // SetUnitProperties API. This is not a wildcard for user search paths.
    [
        "/usr/lib/systemd/system",
        "/etc/systemd/system",
        "/etc/systemd/system.control",
    ]
    .iter()
    .any(|base| directory == format!("{base}/{unit}.d"))
}

fn owned_chain(path: &Path) -> bool {
    path.ancestors().all(|part| {
        std::fs::symlink_metadata(part).is_ok_and(|m| {
            m.uid() == 0
                && m.mode() & 0o022 == 0
                && if part == path {
                    m.is_file() && m.nlink() == 1
                } else {
                    m.is_dir()
                }
        })
    })
}

pub(super) fn verify(unit: &str, files: &[String], effective: &str) -> Result<(), ServiceError> {
    verify_with(unit, files, effective, owned_chain)
}

fn verify_with(
    unit: &str,
    files: &[String],
    effective: &str,
    trusted: impl Fn(&Path) -> bool,
) -> Result<(), ServiceError> {
    if files.len() > LIMIT {
        return Err(ServiceError::Package);
    }
    let mut expected = BTreeSet::new();
    for name in files {
        if !exact_path(unit, name) || !expected.insert(name.as_str()) || !trusted(Path::new(name)) {
            return Err(ServiceError::Package);
        }
    }
    // The first header identifies the independently verified vendor file.
    // Never interpret a comment as a path to open or a command. Require every
    // additional systemd header to match exactly once. The transaction also
    // compares the digest of the full text, including ordering and comments.
    for header in effective
        .lines()
        .skip(1)
        .filter_map(|s| s.strip_prefix("# "))
    {
        if header.starts_with('/') && header.ends_with(".conf") && !expected.remove(header) {
            return Err(ServiceError::Package);
        }
    }
    if expected.is_empty() {
        Ok(())
    } else {
        Err(ServiceError::Package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FILE: &str = "/etc/systemd/system/demo.service.d/10-extra.conf";
    const LIMITS: &str = "/etc/systemd/system.control/demo.service.d/50-resources.conf";

    #[test]
    fn only_exact_persistent_admin_files_in_the_merged_view_are_accepted() {
        let unit = "demo.service";
        let text =
            format!("# /usr/lib/systemd/system/{unit}\n[Unit]\n# {FILE}\n[Service]\n# {LIMITS}\n");
        let files = [FILE.to_owned(), LIMITS.to_owned()];
        assert!(verify_with(unit, &files, &text, |_| true).is_ok());
        assert!(verify_with(unit, &files, &text, |_| false).is_err());
        assert!(verify_with(unit, &files[..1], &text, |_| true).is_err());
        assert!(verify_with(unit, &files, &text.replace(LIMITS, ""), |_| true).is_err());
        assert!(verify_with(unit, &files, &format!("{text}# {FILE}\n"), |_| true).is_err());
        assert!(verify_with("other.service", &files, &text, |_| true).is_err());
        for raw in [
            FILE.replace("/etc/", "/run/"),
            FILE.replace("system/", "user/"),
            FILE.replace("/10-", "/../"),
            FILE.replace("/10-", "/.10-"),
            FILE.replace(".conf", ".service"),
        ] {
            assert!(!exact_path(unit, &raw));
        }
    }
}
