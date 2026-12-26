//! Extended XDG MIME default application roles (`Image`, `Video`, `Audio`, `PDF`, `Archive`).
//!
//! - **What this file owns**: [`ExtendedMimeRole`], `.desktop` entry ID validation,
//!   `[Desktop Entry]` `MimeType=` parsing, category fallbacks, and concurrent `xdg-mime`
//!   query/set helpers.
//! - **Does NOT own**: Core 4 `DefaultAppRole` handling (`kdl_and_prefs`), `/proc/bus/input`
//!   parsing (`proc_input.rs`), or Fcitx5 diagnostics (`fcitx5.rs`).
//! - **Safety boundaries**: Validates `.desktop` IDs against path traversal, leading `-`, and
//!   control bytes; caps `.desktop` reads and `xdg-mime` stdout/stderr at `256 KiB` with timeouts
//!   and `kill_on_drop(true)` via [`run_command_output_bounded_async`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::cmd_env::{SessionEnvScope, resolve_abs_bin_in_path, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};
use crate::system_ops::SystemOpsError;

use super::is_bidi_format_char;
use super::proc_input::{MAX_TEXT_FILE_BYTES, SUBPROCESS_TIMEOUT, read_bounded_utf8};

/// Extended media, document, and archive XDG MIME default application categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtendedMimeRole {
    ImageViewer,
    VideoPlayer,
    AudioPlayer,
    PdfViewer,
    ArchiveManager,
}

impl ExtendedMimeRole {
    pub const ALL: [Self; 5] = [
        Self::ImageViewer,
        Self::VideoPlayer,
        Self::AudioPlayer,
        Self::PdfViewer,
        Self::ArchiveManager,
    ];

    /// Primary MIME type used to query the current default handler via `xdg-mime query default`.
    pub const fn primary_mime(self) -> &'static str {
        self.mime_types()[0]
    }

    /// Full list of related MIME types assigned atomically when changing this role.
    pub const fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::ImageViewer => &["image/png", "image/jpeg", "image/webp", "image/gif"],
            Self::VideoPlayer => &["video/mp4", "video/x-matroska", "video/webm"],
            Self::AudioPlayer => &["audio/mpeg", "audio/flac", "audio/ogg", "audio/wav"],
            Self::PdfViewer => &["application/pdf"],
            Self::ArchiveManager => &[
                "application/zip",
                "application/x-tar",
                "application/x-7z-compressed",
                "application/gzip",
            ],
        }
    }

    /// Freedesktop `.desktop` `Categories=` tokens used as fallback when `MimeType=` is absent.
    pub const fn fallback_categories(self) -> &'static [&'static str] {
        match self {
            Self::ImageViewer => &["Viewer", "Photography", "RasterGraphics"],
            Self::VideoPlayer => &["Video"],
            Self::AudioPlayer => &["Audio", "Music"],
            Self::PdfViewer => &["Viewer", "DocumentViewer"],
            Self::ArchiveManager => &["Archiving", "Compression"],
        }
    }
}

/// Validate a `.desktop` entry ID before passing it to `xdg-mime default`.
pub fn validate_desktop_entry_id(desktop_id: &str) -> Result<String, SystemOpsError> {
    let trimmed = desktop_id.trim();
    if trimmed.is_empty()
        || trimmed == ".desktop"
        || trimmed.starts_with('-')
        || trimmed.len() > 255
        || !trimmed.ends_with(".desktop")
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid desktop entry ID: {trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

/// Build validated `xdg-mime` arguments (`["default", "<desktop_id>", "<mime1>", ...]`).
pub fn build_xdg_mime_set_args(
    role: ExtendedMimeRole,
    desktop_id: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let id = validate_desktop_entry_id(desktop_id)?;
    let mut args = Vec::with_capacity(2 + role.mime_types().len());
    args.push("default".to_string());
    args.push(id);
    for mime in role.mime_types() {
        args.push((*mime).to_string());
    }
    Ok(args)
}

/// Query current default `.desktop` IDs concurrently across all 5 [`ExtendedMimeRole`]s via `xdg-mime`.
pub async fn query_extended_default_apps() -> HashMap<ExtendedMimeRole, Option<String>> {
    let mut out = HashMap::new();
    if resolve_abs_bin_in_path("xdg-mime").is_none() {
        for role in ExtendedMimeRole::ALL {
            out.insert(role, None);
        }
        return out;
    }

    let mut set = JoinSet::new();
    for role in ExtendedMimeRole::ALL {
        let primary_mime = role.primary_mime();
        set.spawn(async move {
            let Ok(mut cmd) = sanitized_tokio_command("xdg-mime", SessionEnvScope::UserBus) else {
                return (role, None);
            };
            cmd.args(["query", "default", primary_mime]);
            let val = run_command_output_bounded_async(
                cmd,
                SUBPROCESS_TIMEOUT,
                MAX_TEXT_FILE_BYTES,
                "xdg-mime query default",
            )
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .and_then(|s| validate_desktop_entry_id(&s).ok());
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

/// Assign `desktop_id` (e.g. `"mpv.desktop"`) to every MIME type of `role` via `xdg-mime default`.
pub async fn set_extended_default_app(
    role: ExtendedMimeRole,
    desktop_id: &str,
) -> Result<(), SystemOpsError> {
    let args = build_xdg_mime_set_args(role, desktop_id)?;
    if resolve_abs_bin_in_path("xdg-mime").is_none() {
        return Err(SystemOpsError::CommandFailed(
            "xdg-mime is not installed".into(),
        ));
    }
    let mut cmd = sanitized_tokio_command("xdg-mime", SessionEnvScope::UserBus)?;
    cmd.args(&args);
    let res = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(3),
        MAX_TEXT_FILE_BYTES,
        "xdg-mime default",
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut { .. } => {
            SystemOpsError::CommandFailed("xdg-mime timed out".into())
        }
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    if !res.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&res.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Extract declared `MimeType=` entries from `[Desktop Entry]` text.
pub fn parse_desktop_mime_types(content: &str) -> Vec<String> {
    let mut in_desktop_entry = false;
    let mut mimes = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_desktop_entry {
                break;
            }
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "MimeType"
        {
            for m in v.split(';') {
                let mt = m.trim().to_ascii_lowercase();
                if !mt.is_empty() && !mimes.iter().any(|existing| existing == &mt) {
                    mimes.push(mt);
                }
            }
            break;
        }
    }
    mimes
}

/// Check whether a `.desktop` file supports `role` via declared `MimeType=` or Freedesktop `Categories=`.
pub fn desktop_entry_supports_extended_role(
    desktop_path: &Path,
    categories: &[String],
    role: ExtendedMimeRole,
) -> bool {
    if let Some(content) = read_bounded_utf8(desktop_path, MAX_TEXT_FILE_BYTES) {
        let mimes = parse_desktop_mime_types(&content);
        if role
            .mime_types()
            .iter()
            .any(|target| mimes.iter().any(|declared| declared == target))
        {
            return true;
        }
    }
    categories_match_extended_role(categories, role)
}

/// Fast category-only matcher usable synchronously before background `.desktop` MIME reads complete.
pub fn categories_match_extended_role(categories: &[String], role: ExtendedMimeRole) -> bool {
    let fallbacks = role.fallback_categories();
    categories.iter().any(|cat| {
        let c = cat.trim();
        fallbacks.iter().any(|fb| c.eq_ignore_ascii_case(fb))
    })
}

/// Filter `desktop_apps` into `(desktop_id, label)` candidates for `role` off the UI thread,
/// checking real `.desktop` `MimeType=` entries as well as Freedesktop `Categories=`.
pub fn collect_extended_role_candidate_ids(
    apps: &[(String, PathBuf, Vec<String>)],
    role: ExtendedMimeRole,
) -> Vec<String> {
    let mut matched = Vec::new();
    for (desktop_id, desktop_path, categories) in apps {
        if desktop_entry_supports_extended_role(desktop_path, categories, role)
            && !matched.iter().any(|id| id == desktop_id)
        {
            matched.push(desktop_id.clone());
            if matched.len() >= 16 {
                break;
            }
        }
    }
    matched
}
