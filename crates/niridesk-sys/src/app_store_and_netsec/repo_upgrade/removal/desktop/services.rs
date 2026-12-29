//! Map a verified desktop package to vendor service and timer files.
//! Only direct, regular vendor files are candidates. Scope stays part of the
//! identity, including when two managers expose the same name. Before any
//! action systemd_ctrl independently verifies the loaded definition and owner.

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{
    DesktopPackage, MAX_PACKAGE_FILES, PackageError, probe_desktop_package, resolve_polkit_target,
};
use crate::systemd_ctrl::is_valid_systemd_unit_name;

const MAX_UNITS: usize = 2048;
const SYSTEM: &[u8] = b"/usr/lib/systemd/system/";
const USER: &[u8] = b"/usr/lib/systemd/user/";

fn collect_units(
    input: &[u8],
    selected: &Path,
    trusted: impl Fn(&Path) -> bool,
) -> Result<Vec<(String, bool)>, PackageError> {
    if input.len() >= MAX_PACKAGE_FILES || !input.ends_with(b"\n") || input.contains(&0) {
        return Err(PackageError::Blocked);
    }
    let mut found = false;
    let mut candidates = BTreeSet::new();
    for raw in input.split(|b| *b == b'\n') {
        if raw == selected.as_os_str().as_encoded_bytes() {
            if found {
                return Err(PackageError::Blocked);
            }
            found = true;
        }
        // Never normalize a non-canonical entry, a .wants link, a drop-in
        // or an example file into a selectable unit.
        let (name, user) = if let Some(name) = raw.strip_prefix(SYSTEM) {
            (name, false)
        } else if let Some(name) = raw.strip_prefix(USER) {
            (name, true)
        } else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if !is_valid_systemd_unit_name(name)
            || !(name.ends_with(".service") || name.ends_with(".timer"))
            || name.matches('@').count() > 1
        {
            continue;
        }
        candidates.insert((name.to_owned(), user));
        if candidates.len() > MAX_UNITS {
            return Err(PackageError::Blocked);
        }
    }
    if !found {
        return Err(PackageError::Changed);
    }
    Ok(candidates
        .into_iter()
        .filter(|(name, user)| {
            let dir = if *user {
                "/usr/lib/systemd/user"
            } else {
                "/usr/lib/systemd/system"
            };
            trusted(&Path::new(dir).join(name))
        })
        .collect())
}

impl DesktopPackage {
    /// Return (exact filename including suffix, user manager). No session or
    /// service manager needs to be running to inspect an installed package.
    pub async fn service_units(&self) -> Result<Vec<(String, bool)>, PackageError> {
        let pacman = resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
        let files = self.file_list(&pacman).await?;
        let launcher = self.launcher.clone();
        let units = tokio::task::spawn_blocking(move || {
            collect_units(&files, &launcher, |path| {
                std::fs::symlink_metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0)
            })
        })
        .await
        .map_err(|_| PackageError::Unavailable)??;
        if probe_desktop_package(&self.launcher).await?.as_ref() != Some(self) {
            return Err(PackageError::Changed);
        }
        Ok(units)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const APP: &str = "/usr/share/applications/example.desktop";

    #[test]
    fn exact_vendor_files_keep_both_scopes_and_skip_aliases_and_drop_ins() {
        let files = format!(
            "{APP}\n/usr/lib/systemd/system/demo.service\n/usr/lib/systemd/user/demo.service\n/usr/lib/systemd/user/demo.service\n/usr/lib/systemd/system/run@.timer\n/usr/lib/systemd/system/missing.timer\n/usr/lib/systemd/user/other.socket\n/usr/lib/systemd/system/../bad.service\n/usr/lib/systemd/system/-edit.service\n/usr/lib/systemd/user/alias.service\n/usr/lib/systemd/system/default.target.wants/bad.service\n/usr/lib/systemd/system/demo.service.d/a.conf\n/etc/systemd/system/local.service\n"
        );
        let got = collect_units(files.as_bytes(), Path::new(APP), |p| {
            !p.ends_with("alias.service") && !p.ends_with("missing.timer")
        })
        .unwrap();
        assert_eq!(
            got,
            [
                ("demo.service".into(), false),
                ("demo.service".into(), true),
                ("run@.timer".into(), false)
            ]
        );
    }

    #[test]
    fn partial_ambiguous_or_replaced_package_never_grants_an_association() {
        for input in [
            format!("{APP}\n/usr/lib/systemd/system/demo.service"),
            format!("{APP}\n{APP}\n"),
            format!("{APP}\0\n"),
            format!("{APP}.bak\n/usr/lib/systemd/user/demo.service\n"),
            "/usr/share/applications/other.desktop\n".to_owned(),
        ] {
            assert!(collect_units(input.as_bytes(), Path::new(APP), |_| true).is_err());
        }
        assert!(
            collect_units(format!("{APP}\n").as_bytes(), Path::new(APP), |_| true)
                .unwrap()
                .is_empty()
        );
    }
}
