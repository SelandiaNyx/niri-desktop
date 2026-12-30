//! Read-only pacman removal previews and the corresponding confirmed Polkit action.
//!
//! A plan can only be constructed from a complete, exact pacman response. Never expand a
//! group, add dependencies or skip backup files. Re-simulate before requesting privileges.
//! pacman owns the database lock during execution. No lock is held across a user dialog.

mod desktop;
mod replacement;

pub use replacement::preview_replacement_removal;

pub use desktop::{DesktopPackage, PackageLaunchers, probe_desktop_package};

use std::path::{Path, PathBuf};

use crate::cmd_env::resolve_polkit_target;
use crate::polkit;
use crate::system_ops::SystemOpsError;

use super::guard::{validate_arch_package_name, validate_removal_targets};
use super::sanitize::is_bidi_or_format_char;
use super::transaction::{self, PREVIEW_TIMEOUT, PackageError, probe_command};
use super::{PackageOpOutcome, build_polkit_uninstall_packages_args};

const MAX_PREVIEW_BYTES: usize = 64 * 1024;
const PREVIEW: &[&str] = &["-Rp", "--print-format", "%n\t%v\t%s", "--"];
const QUERY_ORPHANS: &[&str] = &["-Qdtq", "--"];

/// Orphan cleanup has a stronger invariant than explicit removal. A package the user
/// has now explicitly installed, or which has acquired a dependent, must be left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalScope {
    Selected,
    Orphans,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalTarget {
    pub name: String,
    pub version: String,
    pub installed_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPlan {
    scope: RemovalScope,
    executable: PathBuf,
    source: Option<DesktopPackage>,
    replacement: Option<(String, String)>,
    launchers: Vec<PathBuf>,
    targets: Vec<RemovalTarget>,
    installed_bytes: u64,
}

fn guarded_names(packages: &[String]) -> Result<Vec<String>, PackageError> {
    let mut names = validate_removal_targets(packages).map_err(|err| match err {
        SystemOpsError::PermissionDenied(_) => PackageError::Protected,
        _ => PackageError::Invalid,
    })?;
    names.sort_unstable();
    Ok(names)
}

/// Protect custom kernel packages without assuming an Arch kernel flavor. Missing metadata
/// falls back to the built-in core package guard and pacman's dependency checks.
fn protect_kernels(names: &[String], modules: &Path) -> Result<(), PackageError> {
    if let Ok(items) = std::fs::read_dir(modules) {
        for entry in items.flatten() {
            let path = entry.path().join("pkgbase");
            if let Ok(base) = crate::fs_safe::read_string_bounded_strict(&path, 256, true)
                && names.iter().any(|name| name == base.trim())
            {
                return Err(PackageError::Protected);
            }
        }
    }
    Ok(())
}

fn check_orphans(names: &[String], text: &str) -> Result<(), PackageError> {
    // pacman can return status 0 if *any* target matches the filters. Do not deduplicate
    // its output, since duplicate or additional records also invalidate the selection.
    let mut found: Vec<_> = text.lines().collect();
    found.sort_unstable();
    if found == names {
        Ok(())
    } else {
        Err(PackageError::Changed)
    }
}

fn parse_preview(
    names: &[String],
    scope: RemovalScope,
    executable: PathBuf,
    text: &str,
) -> Result<RemovalPlan, PackageError> {
    let mut targets = Vec::with_capacity(names.len());
    let mut installed_bytes = 0_u64;
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(name), Some(version), Some(size), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(PackageError::Blocked);
        };
        if targets.len() >= names.len() || validate_arch_package_name(name).is_err() {
            return Err(PackageError::Changed);
        }
        if version.is_empty()
            || version.len() > 256
            || version
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control() || is_bidi_or_format_char(ch))
            || !size.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(PackageError::Blocked);
        }
        let bytes = size.parse::<u64>().map_err(|_| PackageError::Blocked)?;
        installed_bytes = installed_bytes
            .checked_add(bytes)
            .ok_or(PackageError::Blocked)?;
        targets.push(RemovalTarget {
            name: name.to_owned(),
            version: version.to_owned(),
            installed_bytes: bytes,
        });
    }
    // pacman -R also accepts group names. Only the exact requested set may be approved.
    // The dependency order may legitimately differ between successive transactions.
    targets.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if targets.iter().map(|t| &t.name).ne(names) {
        return Err(PackageError::Changed);
    }
    Ok(RemovalPlan {
        scope,
        executable,
        source: None,
        replacement: None,
        launchers: Vec::new(),
        targets,
        installed_bytes,
    })
}

fn blocked_reason(stdout: &[u8], stderr: &[u8]) -> PackageError {
    // pacman prints the dependency records to stdout on some releases, leaving
    // only a generic transaction error on stderr. Never use a truncated record.
    [stdout, stderr]
        .into_iter()
        .filter(|stream| stream.len() < MAX_PREVIEW_BYTES)
        .filter_map(|stream| std::str::from_utf8(stream).ok())
        .flat_map(str::lines)
        .filter(|s| s.starts_with(":: removing ") && s.contains(" breaks dependency "))
        .filter_map(|s| s.rsplit_once(" required by "))
        .map(|(_, dep)| dep)
        .find(|s| validate_arch_package_name(s).is_ok())
        .map_or(PackageError::Blocked, |s| {
            PackageError::RequiredBy(s.to_owned())
        })
}

async fn probe(pacman: &Path, options: &[&str], names: &[String]) -> Result<String, PackageError> {
    let mut cmd = probe_command(pacman);
    cmd.args(options).args(names);
    let out = polkit::run_command_output_bounded_async(
        cmd,
        PREVIEW_TIMEOUT,
        MAX_PREVIEW_BYTES,
        "pacman removal preview",
    )
    .await?;
    if !out.status.success() {
        return Err(if options == QUERY_ORPHANS {
            PackageError::Changed
        } else {
            blocked_reason(&out.stdout, &out.stderr)
        });
    }
    decode_preview(out.stdout)
}

fn decode_preview(bytes: Vec<u8>) -> Result<String, PackageError> {
    if bytes.is_empty() {
        return Err(PackageError::Blocked);
    }
    transaction::complete_records(bytes, MAX_PREVIEW_BYTES)
}

/// Invoke on a background worker. Neither probing package state nor simulation runs as root.
pub async fn preview_package_removal(
    packages: &[String],
    scope: RemovalScope,
) -> Result<RemovalPlan, PackageError> {
    let names = guarded_names(packages)?;
    protect_kernels(&names, Path::new("/usr/lib/modules"))?;
    let executable = resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
    if scope == RemovalScope::Orphans {
        check_orphans(&names, &probe(&executable, QUERY_ORPHANS, &names).await?)?;
    }
    let text = probe(&executable, PREVIEW, &names).await?;
    parse_preview(&names, scope, executable, &text)
}

impl RemovalPlan {
    pub const MAX_TARGETS: usize = super::guard::MAX_PACKAGES_PER_OP;

    /// Restrict a preview to checked rows, indexed by the displayed order. UI code
    /// cannot introduce new names, change versions, or relax orphan requirements.
    /// A subset may have new dependents, so apply still rechecks this exact subset.
    pub fn keep_selected(mut self, checked: &[bool]) -> Result<Self, PackageError> {
        if checked.len() != self.targets.len() || !checked.contains(&true) {
            return Err(PackageError::Invalid);
        }
        let mut selected = checked.iter();
        self.targets.retain(|_| selected.next() == Some(&true));
        // This sum is bounded by the checked total of the original plan.
        self.installed_bytes = self.targets.iter().map(|t| t.installed_bytes).sum();
        Ok(self)
    }

    pub fn targets(&self) -> &[RemovalTarget] {
        &self.targets
    }

    /// For a desktop-initiated removal these are the exact, package-owned desktop files.
    pub fn launchers(&self) -> &[PathBuf] {
        &self.launchers
    }

    pub fn installed_bytes(&self) -> u64 {
        self.installed_bytes
    }

    fn confirmed_args(&self, refreshed: &Self) -> Result<Vec<String>, PackageError> {
        if self != refreshed {
            return Err(PackageError::Changed);
        }
        let names: Vec<_> = self.targets.iter().map(|t| t.name.clone()).collect();
        let mut args =
            build_polkit_uninstall_packages_args(&names).map_err(|_| PackageError::Invalid)?;
        args[0] = self
            .executable
            .to_str()
            .ok_or(PackageError::Unavailable)?
            .to_owned();
        Ok(args)
    }

    /// Consume the original selection. Only a second equivalent preview may reach Polkit.
    pub async fn apply_via_polkit(self) -> Result<PackageOpOutcome, PackageError> {
        let names: Vec<_> = self.targets.iter().map(|t| t.name.clone()).collect();
        let mut refreshed = match &self.source {
            Some(owner) => owner.preview_removal().await?,
            None => preview_package_removal(&names, self.scope).await?,
        };
        if let Some((name, _)) = &self.replacement {
            refreshed.require_installed(name).await?;
        }
        let args = self.confirmed_args(&refreshed)?;
        transaction::execute(
            &args,
            "pacman removal",
            format!("Removed {} package(s)", names.len()),
        )
        .await
    }
}

#[cfg(test)]
mod tests;
