//! Bind the selected XDG launcher to exactly one active deployment.
//! PermissionStore keys omit the installation, branch, origin and architecture.
//! A duplicate across any scope therefore invalidates the entire target.

use super::super::{
    FlatpakAppInfo, FlatpakScope, ops::LIST, parse::catalog, transport::Cli, types::is_hash,
};
use super::Issue;
use crate::apps_and_store::{DesktopAppEntry, current_launcher, xdg_application_dirs};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Identity {
    pub(super) installed: FlatpakAppInfo,
    pub(super) launcher: DesktopAppEntry,
    commit: String,
    version: String,
}

// Undo survives a panel closing. Keep the deployment and launcher digest,
// never a second copy of Exec arguments, names or the desktop file path.
#[derive(Eq, PartialEq)]
pub(super) struct Installation {
    reference: String,
    scope: FlatpakScope,
    origin: String,
    commit: String,
    version: String,
}

impl Identity {
    pub(super) fn installation(&self) -> Installation {
        Installation {
            reference: self.installed.full_ref(),
            scope: self.installed.scope.clone(),
            origin: self.installed.origin.clone(),
            commit: self.commit.clone(),
            version: self.version.clone(),
        }
    }
}

struct Candidate<'a> {
    id: &'a str,
    branch: &'a str,
    arch: &'a str,
}

fn candidate(app: &DesktopAppEntry) -> Option<Candidate<'_>> {
    let id = app.desktop_id.strip_suffix(".desktop")?;
    if app.terminal
        || app.working_dir.is_some()
        || id.split('.').count() < 3
        || super::super::super::common::validate_flatpak_app_id(id).is_err()
    {
        return None;
    }
    // Flatpak writes branch and architecture first when exporting a launcher.
    // Don't attempt to reinterpret shell wrappers or alternate installations.
    let [bin, run, branch, arch, rest @ ..] = app.exec_argv.as_slice() else {
        return None;
    };
    if bin != "/usr/bin/flatpak" || run != "run" {
        return None;
    }
    let branch = branch.strip_prefix("--branch=")?;
    let arch = arch.strip_prefix("--arch=")?;
    let rest = match rest {
        [command, tail @ ..]
            if command
                .strip_prefix("--command=")
                .is_some_and(|v| !v.is_empty()) =>
        {
            tail
        }
        _ => rest,
    };
    let rest = match rest {
        [flag, tail @ ..] if flag == "--file-forwarding" => tail,
        _ => rest,
    };
    (rest.first()? == id && !arch.is_empty() && !branch.is_empty()).then_some(Candidate {
        id,
        arch,
        branch,
    })
}

/// Local list filter only. This cannot authorize a PermissionStore call.
pub fn candidate_id(app: &DesktopAppEntry) -> Option<&str> {
    candidate(app).map(|value| value.id)
}

fn main_group_matches(raw: &str, id: &str) -> bool {
    let mut inside = false;
    let mut groups = 0;
    let mut exec = 0;
    let mut marks = 0;
    for line in raw.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            groups += usize::from(inside);
        } else if inside && let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "X-Flatpak" if value != id => return false,
                "X-Flatpak" => marks += 1,
                "Exec" => exec += 1,
                _ => {}
            }
        }
    }
    (groups, exec, marks) == (1, 1, 1)
}

fn unique(raw: &str, candidate: &Candidate<'_>) -> Result<FlatpakAppInfo, Issue> {
    let mut apps = catalog(raw)
        .map_err(|_| Issue::Inventory)?
        .into_iter()
        .filter(|app| app.app_id.eq_ignore_ascii_case(candidate.id));
    let first = apps.next().ok_or(Issue::Inventory)?;
    if apps.next().is_some() {
        return Err(Issue::SharedId);
    }
    if first.app_id != candidate.id
        || first.branch != candidate.branch
        || first.arch != candidate.arch
        || !matches!(first.scope, FlatpakScope::User | FlatpakScope::System)
        || first.origin.is_empty()
        || first.origin.starts_with(['.', '-'])
        || !first
            .origin
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Issue::Inventory);
    }
    Ok(first)
}

fn deployment(raw: &str, app: &FlatpakAppInfo, root: &Path) -> Option<(String, PathBuf)> {
    let line = raw.strip_suffix('\n')?;
    if line.chars().any(char::is_control) {
        return None;
    }
    // --show-location is last. Spaces in the deployment path are data.
    let mut fields = line.splitn(4, ' ');
    let full = app.full_ref();
    if fields.next()? != full || fields.next()? != app.origin {
        return None;
    }
    let commit = fields.next()?;
    if !is_hash(commit, 64) || !commit.starts_with(&app.active) {
        return None;
    }
    let location = Path::new(fields.next()?);
    let base = root.join(full);
    let expected = base.join(commit);
    let active = base.join("active");
    if (location != expected && location != active)
        || expected.canonicalize().ok()? != expected
        || active.canonicalize().ok()? != expected
    {
        return None;
    }
    Some((commit.into(), expected))
}

fn bind(
    launcher: DesktopAppEntry,
    installed: FlatpakAppInfo,
    raw: String,
    root: PathBuf,
    roots: &[PathBuf],
) -> Option<Identity> {
    let (commit, location) = deployment(&raw, &installed, &root)?;
    let app_path = root
        .join("exports/share/applications")
        .join(&launcher.desktop_id);
    let deployed = location
        .join("export/share/applications")
        .join(&launcher.desktop_id);
    if app_path != launcher.desktop_path || app_path.canonicalize().ok()? != deployed {
        return None;
    }
    // Verify both the XDG precedence and the bytes actually read, not just
    // the path. A hidden entry in a higher-priority directory shadows exports.
    let current = current_launcher(&launcher, roots)?;
    let file = fs::symlink_metadata(&deployed).ok()?;
    if !file.is_file()
        || (file.dev(), file.ino()) != current.target
        || !main_group_matches(&current.text, &installed.app_id)
        || app_path.canonicalize().ok()? != deployed
    {
        return None;
    }
    Some(Identity {
        launcher,
        installed,
        commit,
        version: current.version,
    })
}

pub(super) trait Deployments {
    async fn verify(&self, launcher: &DesktopAppEntry) -> Result<Identity, Issue>;
}

pub(super) struct Local;

impl Deployments for Local {
    async fn verify(&self, launcher: &DesktopAppEntry) -> Result<Identity, Issue> {
        let target = candidate(launcher).ok_or(Issue::Unsupported)?;
        if env::var_os("FLATPAK_USER_DIR").is_some_and(|v| !v.is_empty()) {
            return Err(Issue::Unsupported);
        }
        let cli = tokio::task::spawn_blocking(Cli::new)
            .await
            .map_err(|_| Issue::Unavailable)?
            .map_err(|_| Issue::Inventory)?;
        let raw = cli
            .local_query(vec!["list".into(), "--app".into(), LIST.into()])
            .await
            .map_err(|_| Issue::Inventory)?;
        let installed = unique(&raw, &target)?;
        let root = match installed.scope {
            FlatpakScope::User => cli.store.user.clone(),
            FlatpakScope::System => PathBuf::from("/var/lib/flatpak"),
            _ => return Err(Issue::Inventory),
        };
        let info = cli
            .local_query(vec![
                "info".into(),
                installed.scope.as_flag().ok_or(Issue::Inventory)?,
                "--show-ref".into(),
                "--show-origin".into(),
                "--show-commit".into(),
                "--show-location".into(),
                "--".into(),
                installed.full_ref(),
            ])
            .await
            .map_err(|_| Issue::Inventory)?;
        let launcher = launcher.clone();
        tokio::task::spawn_blocking(move || {
            bind(launcher, installed, info, root, &xdg_application_dirs())
        })
        .await
        .map_err(|_| Issue::Unavailable)?
        .ok_or(Issue::Launcher)
    }
}

#[cfg(test)]
#[path = "identity_tests.rs"]
pub(super) mod tests;
