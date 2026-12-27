//! XDG MIME default application routing via `xdg-mime`.
//!
//! - **What this file owns**: [`DefaultAppRole`], `query_default_apps`, and `set_default_app`.
//! - **Managed paths & protocols**: `xdg-mime` CLI queries and default-handler assignments
//!   for the 6 Studio-managed MIME categories.
//! - **Explicitly does NOT own**: Extended MIME roles (`input_devices::mime_roles`), `.desktop`
//!   file parsing, or JSON appearance/language preferences.
//! - **Safety invariants**: Rejects control/Bidi/non-ASCII-whitespace characters before trimming,
//!   rejects empty, overlong, option-like (`-`), hidden/empty-basename (`.`), path-containing (`/`),
//!   or non-`.desktop` entry IDs before spawning `xdg-mime`; launches via `cmd_env::sanitized_tokio_command`
//!   (`SessionEnvScope::UserBus`, absolute binary resolution, cleared env), bounds every subprocess
//!   via `polkit::run_command_output_bounded_async` (hard timeout, `Stdio::null()`, `kill_on_drop(true)`,
//!   and 256 KiB stdout/stderr pipe cap), and sanitizes stderr before returning errors.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use super::super::kdl_helpers::{has_control_or_bidi, strip_control_and_bidi};
use crate::cmd_env::{SessionEnvScope, resolve_abs_bin_in_path, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};
use crate::system_ops::SystemOpsError;

/// Maximum stdout/stderr bytes captured from each `xdg-mime` invocation.
const MAX_XDG_MIME_OUTPUT_BYTES: usize = 256 * 1024;

/// XDG MIME default application categories managed in Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultAppRole {
    Browser,
    FileManager,
    Terminal,
    Editor,
    ImageViewer,
    VideoPlayer,
}

impl DefaultAppRole {
    pub const ALL: [Self; 6] = [
        Self::Browser,
        Self::FileManager,
        Self::Terminal,
        Self::Editor,
        Self::ImageViewer,
        Self::VideoPlayer,
    ];

    pub const fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::Browser => &[
                "x-scheme-handler/http",
                "x-scheme-handler/https",
                "text/html",
            ],
            Self::FileManager => &["inode/directory"],
            Self::Terminal => &["x-scheme-handler/terminal"],
            Self::Editor => &["text/plain"],
            Self::ImageViewer => &["image/png", "image/jpeg", "image/webp"],
            Self::VideoPlayer => &["video/mp4", "video/x-matroska", "video/webm"],
        }
    }
}

/// Query current default `.desktop` IDs for all 6 `DefaultAppRole`s concurrently via `xdg-mime`.
pub async fn query_default_apps() -> HashMap<DefaultAppRole, Option<String>> {
    let mut out = HashMap::new();
    if resolve_abs_bin_in_path("xdg-mime").is_none() {
        for role in DefaultAppRole::ALL {
            out.insert(role, None);
        }
        return out;
    }

    let mut set = JoinSet::new();
    for role in DefaultAppRole::ALL {
        let primary_mime = role.mime_types()[0];
        set.spawn(async move {
            let val = match sanitized_tokio_command("xdg-mime", SessionEnvScope::UserBus) {
                Ok(mut cmd) => {
                    cmd.args(["query", "default", primary_mime]);
                    run_command_output_bounded_async(
                        cmd,
                        Duration::from_secs(2),
                        MAX_XDG_MIME_OUTPUT_BYTES,
                        "xdg-mime query default",
                    )
                    .await
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| {
                        strip_control_and_bidi(&String::from_utf8_lossy(&o.stdout), 255)
                            .trim()
                            .to_string()
                    })
                    .filter(|s| !s.is_empty())
                }
                Err(_) => None,
            };
            (role, val)
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok((role, val)) = res {
            out.insert(role, val);
        }
    }
    out
}

/// Assign `desktop_id` (e.g. `"firefox.desktop"`) to all MIME types for `role` via `xdg-mime default`.
pub async fn set_default_app(
    role: DefaultAppRole,
    desktop_id: &str,
) -> Result<(), SystemOpsError> {
    // Check controls, Bidi chars, and non-ASCII whitespace BEFORE trimming so leading/trailing
    // whitespace-controls (`\t`, `\n`, `\r`, `\x0B`, `\x0C`, `\u{0085}`) and Unicode whitespace
    // can never be silently stripped into an accepted ID.
    if has_control_or_bidi(desktop_id)
        || desktop_id
            .chars()
            .any(|c| c.is_whitespace() && !c.is_ascii())
    {
        let safe_id = strip_control_and_bidi(desktop_id.trim(), 128);
        return Err(SystemOpsError::Validation(format!(
            "invalid desktop entry ID: {safe_id}"
        )));
    }
    let trimmed = desktop_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed.starts_with('-')
        || trimmed.starts_with('.')
        || !trimmed.ends_with(".desktop")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_whitespace)
    {
        let safe_id = strip_control_and_bidi(trimmed, 128);
        return Err(SystemOpsError::Validation(format!(
            "invalid desktop entry ID: {safe_id}"
        )));
    }
    let mut cmd = sanitized_tokio_command("xdg-mime", SessionEnvScope::UserBus).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            SystemOpsError::CommandFailed("xdg-mime is not installed".into())
        } else {
            SystemOpsError::Io(err)
        }
    })?;
    cmd.arg("default").arg(trimmed).args(role.mime_types());
    let res = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(5),
        MAX_XDG_MIME_OUTPUT_BYTES,
        "xdg-mime default",
    )
    .await
    .map_err(|err| match err {
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        PkexecError::TimedOut { .. } => {
            SystemOpsError::CommandFailed("xdg-mime default timed out".into())
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    if !res.status.success() {
        let stderr = strip_control_and_bidi(&String::from_utf8_lossy(&res.stderr), 512)
            .trim()
            .to_string();
        return Err(SystemOpsError::CommandFailed(stderr));
    }
    Ok(())
}
