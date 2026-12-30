//! Community build commands only. Repository installs, removals and upgrades must
//! use their own reviewed backend. Never select a same-name package in another source
//! or pass a shell program through an operator-controlled package name.

use crate::app_store_and_netsec::validate_arch_package_name;
use crate::system_ops::{SystemOpsError, command_in_path, resolve_installed_terminal_exec_argv};

const MAX_PACKAGE_ARGS: usize = 256;

pub(crate) fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    if packages.is_empty() || packages.len() > MAX_PACKAGE_ARGS {
        return Err(SystemOpsError::Validation(
            "expected 1 to 256 AUR targets".into(),
        ));
    }
    let mut clean = Vec::with_capacity(packages.len());
    for raw in packages {
        let name = raw.trim_matches(' ');
        // Do not include untrusted strings in error messages displayed by a terminal.
        validate_arch_package_name(name)
            .map_err(|_| SystemOpsError::Validation("invalid AUR package name".to_owned()))?;
        if !clean.iter().any(|s| s == name) {
            clean.push(name.to_owned());
        }
    }
    Ok(clean)
}

pub fn build_aur_package_command(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let packages = validate_arch_package_list(packages)?;
    let mut argv = resolve_installed_terminal_exec_argv()?;
    let helper = ["paru", "yay"]
        .into_iter()
        .find(|name| command_in_path(name))
        .ok_or_else(|| SystemOpsError::CommandFailed("no AUR helper available".into()))?;
    argv.extend([helper, "-S", "--aur", "--needed", "--"].map(str::to_owned));
    argv.extend(packages);
    Ok(argv)
}

/// Only a closed recipe or validated AUR name can request an interactive session.
/// Do not accept arbitrary argv from a GTK event, an IPC payload or a search result.
pub enum CommunityBuild {
    Package(String),
    Helper(super::HelperRecipe),
}

// A terminal can hand off to an existing GUI process and discard inherited
// descriptors. Enter the directory first, then check the actual cwd against
// the still-pinned inode. A reused path must not start another build script.
const ENTER_REVIEWED: &str =
    r#"cd -P -- "$1" && [[ $(/usr/bin/stat -c '%d:%i:%u:%a' -- .) == "$2" ]] && exec makepkg -si"#;

impl CommunityBuild {
    /// A community build may need a real TTY for the helper's own review, key import,
    /// dependency resolution and package-manager authentication. Never auto-confirm
    /// those prompts, infer installation from a terminal exit code, or retain output.
    pub async fn run(self) -> Result<bool, SystemOpsError> {
        use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
        use crate::polkit::run_command_output_bounded_async;
        use std::time::Duration;

        let (argv, mut work) = match self {
            Self::Package(name) => (build_aur_package_command(&[&name])?, None),
            Self::Helper(recipe) => {
                let work = recipe.stage()?;
                let mut argv = resolve_installed_terminal_exec_argv()?;
                // Pass the path as a positional parameter. Under no circumstances
                // interpolate XDG paths into shell source or re-fetch the recipe.
                argv.extend(
                    ["bash", "--noprofile", "--norc", "-c", ENTER_REVIEWED, "_"].map(str::to_owned),
                );
                (argv, Some(work))
            }
        };
        let (terminal, args) = argv
            .split_first()
            .ok_or_else(|| SystemOpsError::CommandFailed("no terminal available".into()))?;
        let mut command = sanitized_tokio_command(terminal, SessionEnvScope::WaylandSession)
            .map_err(|_| SystemOpsError::CommandFailed("terminal unavailable".into()))?;
        command.args(args.iter());
        if let Some(stage) = &mut work {
            stage.begin_outputs()?;
            let (dev, ino) = stage.directory().identity()?;
            let owner = crate::fs_safe::effective_uid();
            command
                .arg(&stage.0)
                .arg(format!("{dev}:{ino}:{owner}:700"));
        }
        // Retain the private tree until the command finishes. Bound the session
        // even if the terminal never exits. No untracked waiter threads remain.
        let result = run_command_output_bounded_async(
            command,
            Duration::from_secs(4 * 3600),
            4096,
            "interactive community build",
        )
        .await;
        // A helper build can leave thousands of files. Keep its bounded
        // cleanup off the asynchronous worker after the terminal exits.
        if let Some(stage) = work {
            let _ = tokio::task::spawn_blocking(move || drop(stage)).await;
        }
        result
            .map(|output| output.status.success())
            .map_err(|_| SystemOpsError::CommandFailed("community build session failed".into()))
    }
}

#[cfg(test)]
mod tests;
