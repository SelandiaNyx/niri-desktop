//! Resolve an installed application's owning package on demand. Never infer ownership
//! from a localized title, icon, desktop ID or Exec. A user launcher's symlink cannot
//! authorize changes to the package owning its target. All queries are unprivileged.
//! The preview tracks sibling launchers so removing a suite is explicit to the user.

mod services;
mod store;

pub use store::PackageLaunchers;

use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use super::{
    PREVIEW_TIMEOUT, PackageError, RemovalPlan, RemovalScope, is_bidi_or_format_char, polkit,
    preview_package_removal, probe_command, resolve_polkit_target, validate_arch_package_name,
};

const MAX_PACKAGE_FILES: usize = 8 * 1024 * 1024;
const MAX_SIBLINGS: usize = 256;
const MAX_OWNER_OUTPUT: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPackage {
    name: String,
    launcher: PathBuf,
}

fn launcher_path(path: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|ext| ext == "desktop")
        && path.as_os_str().len() < 4096
        && !path.components().any(|p| p == Component::ParentDir)
        && path.to_str().is_some_and(|s| {
            !s.chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c))
        })
}

fn parse_owner(stdout: &[u8]) -> Result<&str, PackageError> {
    let name = std::str::from_utf8(stdout)
        .ok()
        .and_then(|s| s.strip_suffix('\n'))
        .ok_or(PackageError::Blocked)?;
    // Exactly one complete name. No trimming or deduplication of ambiguous results.
    validate_arch_package_name(name).map_err(|_| PackageError::Blocked)?;
    Ok(name)
}

/// Called when the user opens the manage popover, never once per search result.
/// Non-package launchers (including user overrides) retain all other app controls.
pub async fn probe_desktop_package(path: &Path) -> Result<Option<DesktopPackage>, PackageError> {
    if !launcher_path(path) {
        return Ok(None);
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(None);
    };
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Ok(None);
    }
    let pacman = resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
    let mut cmd = probe_command(&pacman);
    cmd.args(["-Qqo", "--"]).arg(path);
    let out = polkit::run_command_output_bounded_async(
        cmd,
        PREVIEW_TIMEOUT,
        MAX_OWNER_OUTPUT,
        "pacman desktop owner",
    )
    .await?;
    if !out.status.success() {
        return if out.status.code() == Some(1) && out.stdout.is_empty() {
            Ok(None)
        } else {
            Err(PackageError::Unavailable)
        };
    }
    Ok(Some(DesktopPackage {
        name: parse_owner(&out.stdout)?.to_owned(),
        launcher: path.to_owned(),
    }))
}

fn collect_launchers(input: &[u8], selected: &Path) -> Result<Vec<PathBuf>, PackageError> {
    if input.len() >= MAX_PACKAGE_FILES || !input.ends_with(b"\n") {
        return Err(PackageError::Blocked);
    }
    let mut launchers = Vec::new();
    for raw in input
        .split(|b| *b == b'\n')
        .filter(|p| p.ends_with(b".desktop"))
    {
        let path = Path::new(std::str::from_utf8(raw).map_err(|_| PackageError::Blocked)?);
        // Ignore session descriptors and examples outside XDG applications directories.
        if path != selected
            && !path
                .components()
                .any(|part| part.as_os_str() == "applications")
        {
            continue;
        }
        if !launcher_path(path) || launchers.len() >= MAX_SIBLINGS {
            return Err(PackageError::Blocked);
        }
        launchers.push(path.to_owned());
    }
    if !launchers.iter().any(|p| p == selected) {
        return Err(PackageError::Changed);
    }
    launchers.sort_unstable();
    launchers.dedup();
    Ok(launchers)
}

impl DesktopPackage {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Removal and service actions must prove their selected desktop file
    /// remains in a nonempty manifest.
    async fn file_list(&self, executable: &Path) -> Result<Vec<u8>, PackageError> {
        let files = Self::query_file_list(&self.name, executable).await?;
        if files.is_empty() {
            return Err(PackageError::Blocked);
        }
        Ok(files)
    }

    // The store starts with a package name. An installed metapackage can
    // legitimately have no files, but a truncated response is never a list.
    async fn query_file_list(name: &str, executable: &Path) -> Result<Vec<u8>, PackageError> {
        validate_arch_package_name(name).map_err(|_| PackageError::Invalid)?;
        let mut cmd = probe_command(executable);
        cmd.args(["-Qql", "--", name]);
        let out = polkit::run_command_output_bounded_async(
            cmd,
            PREVIEW_TIMEOUT,
            MAX_PACKAGE_FILES,
            "pacman desktop file list",
        )
        .await?;
        if !out.status.success() {
            return Err(PackageError::Changed);
        }
        if out.stdout.len() >= MAX_PACKAGE_FILES
            || !out.stdout.is_empty() && !out.stdout.ends_with(b"\n")
        {
            return Err(PackageError::Blocked);
        }
        Ok(out.stdout)
    }

    /// The owning package and the full list of affected launchers must still match
    /// both when opening the confirmation and again before requesting privileges.
    pub async fn preview_removal(&self) -> Result<RemovalPlan, PackageError> {
        if probe_desktop_package(&self.launcher).await?.as_ref() != Some(self) {
            return Err(PackageError::Changed);
        }
        let mut plan =
            preview_package_removal(std::slice::from_ref(&self.name), RemovalScope::Selected)
                .await?;
        let files = self.file_list(&plan.executable).await?;
        plan.launchers = collect_launchers(&files, &self.launcher)?;
        plan.source = Some(self.clone());
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_requires_one_exact_package_name() {
        assert_eq!(parse_owner(b"my-suite\n").unwrap(), "my-suite");
        for bad in [
            "",
            "app",
            "app \n",
            "--help\n",
            "app\nother\n",
            "app\napp\n",
            "a\u{202e}\n",
        ] {
            assert!(parse_owner(bad.as_bytes()).is_err());
        }
        for bad in [
            "foo.desktop",
            "/a/../app.desktop",
            "/a\nb.desktop",
            "/bin/program",
            "/a\u{2066}x.desktop",
        ] {
            assert!(!launcher_path(Path::new(bad)));
        }
    }

    #[test]
    fn multi_app_packages_require_the_source_launcher_and_complete_manifest() {
        let first = Path::new("/usr/share/applications/a.desktop");
        let second = Path::new("/usr/share/applications/more/b app.desktop");
        let input = format!(
            "/usr/bin/example\n{}\n/usr/share/wayland-sessions/session.desktop\n{}\n",
            second.display(),
            first.display()
        );
        assert_eq!(
            collect_launchers(input.as_bytes(), first).unwrap(),
            [first, second]
        );
        assert_eq!(
            collect_launchers(input.as_bytes(), Path::new("/missing.desktop")),
            Err(PackageError::Changed)
        );
        assert_eq!(
            collect_launchers(input.trim_end().as_bytes(), first),
            Err(PackageError::Blocked)
        );
        assert_eq!(
            collect_launchers(&vec![0; MAX_PACKAGE_FILES], first),
            Err(PackageError::Blocked)
        );
        assert_eq!(
            collect_launchers(
                format!("{input}/applications/a\u{202e}b.desktop\n").as_bytes(),
                first
            ),
            Err(PackageError::Blocked)
        );
    }

    #[tokio::test]
    async fn local_symlink_never_follows_the_system_launcher() {
        let root = crate::fs_safe::transaction::PrivateStage::in_runtime("local-link").unwrap();
        let path = root.path().join("link.desktop");
        std::os::unix::fs::symlink("target.desktop", &path).unwrap();
        assert_eq!(probe_desktop_package(&path).await, Ok(None));
    }
}
