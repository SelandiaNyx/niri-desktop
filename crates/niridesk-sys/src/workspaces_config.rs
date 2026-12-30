//! Named workspace format, conservative health checks and typed edits of
//! conf/workspaces.kdl. The ConfigDocument transaction owns persistence and
//! the shared undo record. Session names are handled by niri::workspace_session.
//! Never treat unmarked declarations as Studio-managed workspaces.

use crate::system_ops::SystemOpsError;
use crate::text_sanitize::is_bidi_or_invisible_format;
use crate::window_rules::escape_kdl_string;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

mod document;
mod review;
pub use document::Row;
pub use review::{Change, Review};
#[cfg(test)]
mod tests;

/// Relative path under `niri_dir` for persistent named workspace declarations.
pub const NAMED_WORKSPACES_REL_PATH: &str = "conf/workspaces.kdl";

/// Beginning marker for Studio-managed named workspaces inside `conf/workspaces.kdl`.
pub const NAMED_WORKSPACES_BEGIN_MARKER: &str = "// BEGIN NIRIDESK NAMED WORKSPACES";

/// Ending marker for Studio-managed named workspaces inside `conf/workspaces.kdl`.
pub const NAMED_WORKSPACES_END_MARKER: &str = "// END NIRIDESK NAMED WORKSPACES";

/// Maximum allowed UTF-8 character count for a persistent workspace name.
pub const MAX_WORKSPACE_NAME_CHARS: usize = 32;

/// Maximum allowed persistent named workspace entries.
pub const MAX_NAMED_WORKSPACES: usize = 16;

/// Default clean header written when `conf/workspaces.kdl` is initialized from scratch.
pub const NAMED_WORKSPACES_FILE_HEADER: &str = "\
// NiriDesk · Workspaces Configuration
// Responsibility: Declares optional static named workspaces while keeping dynamic numbering intact.
// Isolation boundary: Workspace naming only; isolated from window rules and keybindings.
";

/// Single persistent named workspace entry persisted inside `conf/workspaces.kdl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedWorkspaceSpec {
    pub name: String,
    #[serde(default)]
    pub open_on_output: Option<String>,
}

const MAX_WORKSPACES_KDL_BYTES: usize = 512 * 1024;

fn clean(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || is_bidi_or_invisible_format(c)
        })
}

pub(crate) fn valid_name(name: &str) -> bool {
    clean(name) && name.chars().count() <= MAX_WORKSPACE_NAME_CHARS
}

/// Match Niri's case-insensitive name lookup independently of the desktop
/// language. Never silently trim a name and save a different spelling.
pub fn validate_named_workspaces(specs: &[NamedWorkspaceSpec]) -> Result<(), SystemOpsError> {
    if specs.len() > MAX_NAMED_WORKSPACES {
        return Err(SystemOpsError::Validation("workspace-limit".into()));
    }
    let mut names = HashSet::new();
    for spec in specs {
        if !valid_name(&spec.name)
            || spec
                .open_on_output
                .as_ref()
                .is_some_and(|output| !clean(output) || output.len() > 128)
        {
            return Err(SystemOpsError::Validation("workspace-invalid".into()));
        }
        if !names.insert(spec.name.to_ascii_lowercase()) {
            return Err(SystemOpsError::Validation("workspace-duplicate".into()));
        }
    }
    Ok(())
}

/// Render the deterministic managed KDL block for `specs` (returns empty string when `specs` is empty).
pub fn render_named_workspaces_block(specs: &[NamedWorkspaceSpec]) -> String {
    if specs.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(NAMED_WORKSPACES_BEGIN_MARKER);
    out.push('\n');
    for spec in specs {
        let name_esc = escape_kdl_string(spec.name.trim());
        match spec
            .open_on_output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(output) => {
                let out_esc = escape_kdl_string(output);
                out.push_str(&format!(
                    "workspace \"{name_esc}\" {{\n    open-on-output \"{out_esc}\"\n}}\n"
                ));
            }
            None => {
                out.push_str(&format!("workspace \"{name_esc}\"\n"));
            }
        }
    }
    out.push_str(NAMED_WORKSPACES_END_MARKER);
    out.push('\n');
    out
}

/// Display compatibility for read-only consumers. Editing uses the fallible
/// parser and the original source spans, never this lossy list interface.
pub fn parse_named_workspaces_from_kdl(src: &str) -> Vec<NamedWorkspaceSpec> {
    document::list(src).unwrap_or_default()
}

pub fn validate_workspaces_kdl_text(raw: &str) -> Result<(), String> {
    let entries = document::list(raw).map_err(|_| "workspace-format".to_string())?;
    validate_named_workspaces(&entries).map_err(|e| e.to_string())
}

/// Retain the old pure renderer for callers with an entirely generated
/// block. Unknown comments, unsupported declarations and damaged markers
/// leave the supplied buffer unchanged. No live writer calls this function.
pub fn upsert_named_workspaces_in_kdl(existing: &str, specs: &[NamedWorkspaceSpec]) -> String {
    document::render_complete(existing, specs).unwrap_or_else(|| existing.to_owned())
}

/// Read-only inventory; an inaccessible file is not an empty workspace list.
pub fn load_named_workspaces(niri_dir: &Path) -> Result<Vec<NamedWorkspaceSpec>, SystemOpsError> {
    let path = niri_dir.join(NAMED_WORKSPACES_REL_PATH);
    let text =
        match crate::fs_safe::read_string_bounded_strict(&path, MAX_WORKSPACES_KDL_BYTES, true) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(SystemOpsError::Io(error)),
        };
    document::list(&text)
}
