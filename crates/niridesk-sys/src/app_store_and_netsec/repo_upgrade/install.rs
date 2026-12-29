//! A repository install is a different operation from a system upgrade. Never refresh
//! sync databases or upgrade an existing package on a regular Install click. Compare
//! both unprivileged simulations (including automatic dependencies) before Polkit.
//! Pacman alone owns database locking. No lock spans the dialog or authentication.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::guard::{validate_and_dedup_package_list, validate_arch_package_name};
use super::search::is_valid_repo_prefix;
use super::transaction::{self, PREVIEW_TIMEOUT, PackageError};
use super::{PackageOpOutcome, build_polkit_install_packages_args};
use crate::cmd_env::resolve_polkit_target;
use crate::polkit::run_command_output_bounded_async;

const MAX_OUTPUT: usize = 2 * 1024 * 1024;
const MAX_TARGETS: usize = 1024;
const INSTALLED: &[&str] = &["-Qq", "--"];
// No -y. A synced but not upgraded machine must first finish a separate full upgrade.
const UPGRADES: &[&str] = &["-Sup", "--noconfirm", "--print-format", "%n", "--"];
const SIMULATE: &[&str] = &[
    "-Sp",
    "--needed",
    "--noconfirm",
    "--print-format",
    "%r\t%n\t%v\t%s\t%h",
    "--",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    pub repository: String,
    pub name: String,
    pub version: String,
    /// Compressed archive size. A cached file may require no network transfer.
    pub archive_bytes: u64,
    pub requested: bool,
    // A changed archive with the same version and size also invalidates consent.
    checksum: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    repository: Option<String>,
    names: Vec<String>,
    // Bundle members are never reinstalled. Keep the complete original
    // selection so the second simulation also notices a newly missing item.
    bundle: Option<Vec<String>>,
}

fn valid_repository(repo: &str) -> bool {
    is_valid_repo_prefix(repo) && !repo.starts_with(['-', '.'])
}

impl Selection {
    fn new(repo: Option<&str>, packages: &[String]) -> Result<Self, PackageError> {
        if repo.is_some_and(|repo| !valid_repository(repo)) {
            return Err(PackageError::Invalid);
        }
        let mut names =
            validate_and_dedup_package_list(packages).map_err(|_| PackageError::Invalid)?;
        names.sort_unstable();
        Ok(Self {
            repository: repo.map(str::to_owned),
            bundle: None,
            names,
        })
    }

    fn arguments(&self) -> Vec<String> {
        match &self.repository {
            Some(repo) => self
                .names
                .iter()
                .map(|name| format!("{repo}/{name}"))
                .collect(),
            None => self.names.clone(),
        }
    }

    fn check_installed(&self, text: &str) -> Result<(), PackageError> {
        // Reject incomplete local inventories rather than mistaking a failed query
        // for an empty system. The selected set can never include a reinstall.
        if text.is_empty() {
            return Err(PackageError::Blocked);
        }
        if text
            .lines()
            .any(|n| self.names.binary_search_by(|s| s.as_str().cmp(n)).is_ok())
        {
            return Err(PackageError::AlreadyInstalled);
        }
        Ok(())
    }

    fn select_missing(&mut self, installed: &str) -> Result<(), PackageError> {
        if let Some(all) = &self.bundle {
            // -Qq yields one name per line. Never interpret a malformed or
            // partial inventory as permission to reinstall existing software.
            let mut present = BTreeSet::new();
            for name in installed.lines() {
                if name.is_empty()
                    || name
                        .bytes()
                        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
                    || !present.insert(name)
                {
                    return Err(PackageError::Blocked);
                }
            }
            self.names = all
                .iter()
                .filter(|n| !present.contains(n.as_str()))
                .cloned()
                .collect();
            if self.names.is_empty() {
                return Err(PackageError::AlreadyInstalled);
            }
        }
        self.check_installed(installed)
    }

    async fn preview(mut self) -> Result<InstallPlan, PackageError> {
        let executable = resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
        let installed = probe(&executable, INSTALLED, &[]).await?;
        self.select_missing(&installed)?;
        if !probe(&executable, UPGRADES, &[]).await?.is_empty() {
            return Err(PackageError::NeedsUpgrade);
        }
        let text = probe(&executable, SIMULATE, &self.arguments()).await?;
        parse_plan(self, executable, &installed, &text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    selection: Selection,
    executable: PathBuf,
    targets: Vec<InstallTarget>,
    archive_bytes: u64,
}

async fn probe(
    executable: &Path,
    operation: &[&str],
    names: &[String],
) -> Result<String, PackageError> {
    let mut cmd = transaction::probe_command(executable);
    cmd.args(operation).args(names);
    let out = run_command_output_bounded_async(
        cmd,
        PREVIEW_TIMEOUT,
        MAX_OUTPUT,
        "pacman install preview",
    )
    .await?;
    if !out.status.success() {
        return Err(if operation == INSTALLED {
            PackageError::Blocked
        } else {
            PackageError::Repository
        });
    }
    transaction::complete_records(out.stdout, MAX_OUTPUT)
}

fn parse_target(line: &str, selection: &Selection) -> Result<InstallTarget, PackageError> {
    let mut parts = line.split('\t');
    let (Some(repo), Some(name), Some(version), Some(size), Some(checksum), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(PackageError::Blocked);
    };
    // Version becomes a pacman equality operand. Reject paths, comparison operators,
    // controls, format codes and whitespace even when printed by a trusted executable.
    if !valid_repository(repo)
        || validate_arch_package_name(name).is_err()
        || version.is_empty()
        || version.len() > 256
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:+-~@".contains(&b))
        || !size.bytes().all(|b| b.is_ascii_digit())
        || checksum.len() != 64
        || !checksum.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(PackageError::Blocked);
    }
    let requested = selection
        .names
        .binary_search_by(|s| s.as_str().cmp(name))
        .is_ok();
    if requested && selection.repository.as_ref().is_some_and(|r| r != repo) {
        return Err(PackageError::Changed);
    }
    Ok(InstallTarget {
        repository: repo.to_owned(),
        name: name.to_owned(),
        version: version.to_owned(),
        archive_bytes: size.parse().map_err(|_| PackageError::Blocked)?,
        requested,
        checksum: checksum.to_owned(),
    })
}

fn parse_plan(
    selection: Selection,
    executable: PathBuf,
    installed: &str,
    text: &str,
) -> Result<InstallPlan, PackageError> {
    let mut targets = Vec::new();
    let mut names = BTreeSet::new();
    let mut archive_bytes = 0_u64;
    for line in text.lines() {
        if targets.len() >= MAX_TARGETS {
            return Err(PackageError::Blocked);
        }
        let target = parse_target(line, &selection)?;
        if !names.insert(target.name.clone()) {
            return Err(PackageError::Blocked);
        }
        archive_bytes = archive_bytes
            .checked_add(target.archive_bytes)
            .ok_or(PackageError::Blocked)?;
        targets.push(target);
    }
    // A group or virtual provider may expand to arbitrarily different real packages.
    // All explicit targets must appear exactly once as themselves.
    if !selection.names.iter().all(|name| names.contains(name)) {
        return Err(PackageError::Changed);
    }
    if installed.lines().any(|name| names.contains(name)) {
        return Err(PackageError::NeedsUpgrade);
    }
    targets.sort_unstable_by(|a, b| b.requested.cmp(&a.requested).then(a.name.cmp(&b.name)));
    Ok(InstallPlan {
        selection,
        executable,
        targets,
        archive_bytes,
    })
}

/// For the curated store and optional tools use the configured repository priority.
pub async fn preview_package_install(packages: &[String]) -> Result<InstallPlan, PackageError> {
    Selection::new(None, packages)?.preview().await
}

/// Keep the selected search result bound to its repository, even if another repository
/// of higher priority contains a package with the same name.
pub async fn preview_repository_install(
    repository: &str,
    name: &str,
) -> Result<InstallPlan, PackageError> {
    Selection::new(Some(repository), &[name.to_owned()])?
        .preview()
        .await
}

impl InstallPlan {
    /// A preset is a desired set, not an instruction to reinstall its
    /// entire dependency tree. Apply uses the same per-version pins as the store.
    pub(crate) async fn preview_bundle(packages: &[&str]) -> Result<Self, PackageError> {
        let packages: Vec<_> = packages.iter().map(|p| (*p).to_owned()).collect();
        let mut selection = Selection::new(None, &packages)?;
        selection.bundle = Some(selection.names.clone());
        selection.preview().await
    }

    pub fn targets(&self) -> &[InstallTarget] {
        &self.targets
    }

    pub fn archive_bytes(&self) -> u64 {
        self.archive_bytes
    }

    fn confirmed_args(&self, refreshed: &Self) -> Result<Vec<String>, PackageError> {
        if self != refreshed {
            return Err(PackageError::Changed);
        }
        let mut args = build_polkit_install_packages_args(&self.selection.names)
            .map_err(|_| PackageError::Invalid)?;
        args[0] = self
            .executable
            .to_str()
            .ok_or(PackageError::Unavailable)?
            .to_owned();
        // Pin direct targets. Listing automatic dependencies explicitly here would
        // change their install reason and permanently break orphan management.
        let first = args.len() - self.selection.names.len();
        for (arg, target) in args[first..]
            .iter_mut()
            .zip(self.targets.iter().filter(|t| t.requested))
        {
            *arg = format!("{}/{}={}", target.repository, target.name, target.version);
        }
        Ok(args)
    }

    pub async fn apply_via_polkit(self) -> Result<PackageOpOutcome, PackageError> {
        let refreshed = self.selection.clone().preview().await?;
        let args = self.confirmed_args(&refreshed)?;
        transaction::execute(
            &args,
            "pacman install",
            format!("Installed {} package(s)", self.targets.len()),
        )
        .await
    }
}

#[cfg(test)]
mod tests;
