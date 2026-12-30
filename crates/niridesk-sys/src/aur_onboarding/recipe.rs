//! Download one of the two fixed helper recipes only on explicit request. Never
//! evaluate shell syntax, follow links or run Git hooks while inspecting a recipe.
//! The review and the later build use the same bounded in-memory file contents.
//! No unreviewed .git metadata is copied into the clean build directory.

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::app_store_and_netsec::is_bidi_or_format_char;
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::fs_safe::read_string_bounded_strict;
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::{SystemOpsError, TempStageDir, create_unique_stage_dir};

use super::AurHelperChoice;

const MAX_RECIPE_FILES: usize = 24;
const MAX_RECIPE_BYTES: usize = 256 * 1024;

/// Kept private so that the only way to construct a helper build is a full review.
pub struct HelperRecipe {
    choice: AurHelperChoice,
    files: Vec<(String, String)>,
}

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("unsupported or incomplete AUR helper source tree".into())
}

fn check_text(text: &str) -> bool {
    !text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n')) || is_bidi_or_format_char(c))
}

fn inspect(root: &Path, choice: AurHelperChoice) -> Result<HelperRecipe, SystemOpsError> {
    let mut files = Vec::new();
    let mut left = MAX_RECIPE_BYTES;
    for entry in std::fs::read_dir(root).map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        let name = entry.file_name().into_string().map_err(|_| invalid())?;
        let kind = entry.file_type().map_err(|_| invalid())?;
        if name == ".git" && kind.is_dir() {
            continue;
        }
        // These two helper recipes are flat text repositories. Refuse additional
        // subtrees, symlinks, binary payloads and misleading filenames rather than
        // silently omitting them from the text shown to the user.
        if !kind.is_file()
            || name.len() > 128
            || files.len() >= MAX_RECIPE_FILES
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        {
            return Err(invalid());
        }
        let body = read_string_bounded_strict(&entry.path(), left, true).map_err(|_| invalid())?;
        left = left.checked_sub(body.len()).ok_or_else(invalid)?;
        if !check_text(&body) {
            return Err(invalid());
        }
        files.push((name, body));
    }
    if !files
        .iter()
        .any(|(name, body)| name == "PKGBUILD" && !body.trim().is_empty())
        || !files.iter().any(|(name, body)| {
            name == ".SRCINFO"
                && body
                    .lines()
                    .filter_map(|s| s.trim().split_once('='))
                    .any(|(key, value)| {
                        key.trim() == "pkgname" && value.trim() == choice.package_name()
                    })
        })
    {
        return Err(invalid());
    }
    files.sort_unstable_by(|a, b| (a.0 != "PKGBUILD", &a.0).cmp(&(b.0 != "PKGBUILD", &b.0)));
    Ok(HelperRecipe { choice, files })
}

impl HelperRecipe {
    pub fn choice(&self) -> AurHelperChoice {
        self.choice
    }

    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.files
            .iter()
            .map(|(name, body)| (name.as_str(), body.as_str()))
    }

    pub(super) fn stage(self) -> Result<TempStageDir, SystemOpsError> {
        let mut work = create_unique_stage_dir("aur-build").map_err(|_| invalid())?;
        for (name, body) in self.files {
            work.create_input(Path::new(&name), body.as_bytes())
                .map_err(|_| invalid())?;
        }
        Ok(work)
    }
}

fn clone_args(choice: AurHelperChoice) -> [&'static str; 13] {
    [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "http.followRedirects=false",
        "clone",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        "--template=",
        "--quiet",
        "--",
        choice.aur_git_url(),
        "source",
    ]
}

pub async fn review_aur_helper(choice: AurHelperChoice) -> Result<HelperRecipe, SystemOpsError> {
    let temp = create_unique_stage_dir("aur-review").map_err(|_| invalid())?;
    let mut cmd = sanitized_tokio_command("git", SessionEnvScope::Minimal)
        .map_err(|_| SystemOpsError::CommandFailed("git unavailable".into()))?;
    // A developer's usual Git configuration can run credential helpers, custom
    // checkout filters or rewrite a URL. This public read requires none of them.
    let root = temp.bind(cmd.as_std_mut()).map_err(|_| invalid())?;
    cmd.env("HOME", &root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .args(clone_args(choice));
    let output =
        run_command_output_bounded_async(cmd, Duration::from_secs(40), 8192, "AUR recipe download")
            .await
            .map_err(|_| SystemOpsError::CommandFailed("AUR download failed".into()))?;
    if !output.status.success() {
        return Err(SystemOpsError::CommandFailed("AUR download failed".into()));
    }
    tokio::task::spawn_blocking(move || {
        let source = temp.output_directory("source").map_err(|_| invalid())?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", source.as_raw_fd()));
        let reviewed = inspect(&pinned, choice)?;
        temp.verify().map_err(|_| invalid())?;
        Ok(reviewed)
    })
    .await
    .map_err(|_| invalid())?
}

#[cfg(test)]
mod tests;
