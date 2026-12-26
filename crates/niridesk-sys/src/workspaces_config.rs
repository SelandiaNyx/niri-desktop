//! Isolated persistent named-workspace manager for `conf/workspaces.kdl`.
//!
//! - **Managed path**: `niri_dir/conf/workspaces.kdl`, strictly scoped to a deterministic KDL
//!   comment marker block (`// BEGIN NIRIDESK NAMED WORKSPACES` .. `// END NIRIDESK NAMED WORKSPACES`).
//! - **Dual-track boundary**: Manages ONLY persistent declarative `workspace "<name>"` declarations
//!   written to disk and reloaded with Niri (`niri validate -c` gated). Does NOT own runtime
//!   session-only renames (`NiriClient::set_workspace_name` / `unset_workspace_name`), window rules
//!   (`window_rules.rs`), keybindings, or monitor definitions.
//! - **Safety & fault-isolation**: User comments and hand-authored directives outside the managed
//!   marker span are preserved verbatim. Invalid names, control characters, duplicates, or syntax
//!   errors are rejected before any file is touched.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::niri::atomic_write_kdl_validated;
use crate::system_ops::SystemOpsError;
use crate::text_sanitize::is_bidi_or_invisible_format;
use crate::window_rules::escape_kdl_string;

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

/// Validate a slice of persistent named workspace specs before rendering or writing KDL.
pub fn validate_named_workspaces(specs: &[NamedWorkspaceSpec]) -> Result<(), SystemOpsError> {
    if specs.len() > MAX_NAMED_WORKSPACES {
        return Err(SystemOpsError::Validation(format!(
            "at most {MAX_NAMED_WORKSPACES} persistent named workspaces are supported"
        )));
    }
    let mut seen: HashSet<String> = HashSet::with_capacity(specs.len());
    for spec in specs {
        let name = spec.name.trim();
        if name.is_empty() {
            return Err(SystemOpsError::Validation(
                "workspace name must not be empty".into(),
            ));
        }
        if name.chars().count() > MAX_WORKSPACE_NAME_CHARS {
            return Err(SystemOpsError::Validation(format!(
                "workspace name '{name}' exceeds {MAX_WORKSPACE_NAME_CHARS} characters"
            )));
        }
        if name
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
        {
            return Err(SystemOpsError::Validation(
                "workspace name must not contain control, Bidi, or newline characters".into(),
            ));
        }
        if !seen.insert(name.to_string()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate persistent workspace name '{name}'"
            )));
        }
        if let Some(ref out) = spec.open_on_output {
            let trimmed = out.trim();
            if !trimmed.is_empty() {
                if trimmed.len() > 128 {
                    return Err(SystemOpsError::Validation(format!(
                        "output selector for workspace '{name}' exceeds 128 bytes"
                    )));
                }
                if trimmed
                    .chars()
                    .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
                {
                    return Err(SystemOpsError::Validation(
                        "output selector must not contain control, Bidi, or newline characters"
                            .into(),
                    ));
                }
            }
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

fn find_marker_line_span(src: &str) -> Option<(usize, usize)> {
    let (mut begin, mut end, mut off) = (None, None, 0_usize);
    for seg in src.split_inclusive('\n') {
        let t = seg.trim_end_matches(&['\r', '\n'][..]).trim();
        if t == NAMED_WORKSPACES_BEGIN_MARKER && begin.is_none() {
            begin = Some(off);
        } else if t == NAMED_WORKSPACES_END_MARKER && begin.is_some() && end.is_none() {
            end = Some(off + seg.len());
            break;
        }
        off += seg.len();
    }
    Some((begin?, end?))
}

/// Upsert the Studio-managed named-workspace block inside `existing` while preserving all
/// surrounding user comments and custom workspace declarations verbatim.
pub fn upsert_named_workspaces_in_kdl(existing: &str, specs: &[NamedWorkspaceSpec]) -> String {
    let rendered = render_named_workspaces_block(specs);
    let base = if existing.trim().is_empty() {
        NAMED_WORKSPACES_FILE_HEADER
    } else {
        existing
    };

    if let Some((begin_idx, tail_start)) = find_marker_line_span(base) {
        let mut out = String::with_capacity(base.len() + rendered.len());
        out.push_str(&base[..begin_idx]);
        if !rendered.is_empty() {
            out.push_str(&rendered);
        }
        out.push_str(&base[tail_start..]);
        return out;
    }

    let mut out = String::with_capacity(base.len() + rendered.len() + 2);
    out.push_str(base);
    if !rendered.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(&rendered);
    }
    out
}

fn strip_line_comment_outside_quotes(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return raw[..i].trim();
        }
        i += 1;
    }
    raw.trim()
}

fn extract_quoted_literal(s: &str) -> Option<(String, &str)> {
    let start = s.find('"')? + 1;
    let mut val = String::new();
    let mut chars = s[start..].char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, esc)) = chars.next() {
                match esc {
                    'n' => val.push('\n'),
                    'r' => val.push('\r'),
                    't' => val.push('\t'),
                    other => val.push(other),
                }
            }
        } else if ch == '"' {
            return Some((val, &s[start + idx + 1..]));
        } else {
            val.push(ch);
        }
    }
    None
}

fn brace_delta_outside_quotes(s: &str) -> isize {
    let (mut d, mut q, mut esc) = (0_isize, false, false);
    for b in s.bytes() {
        if q { if esc { esc = false; } else if b == b'\\' { esc = true; } else if b == b'"' { q = false; } }
        else if b == b'"' { q = true; } else if b == b'{' { d += 1; } else if b == b'}' { d -= 1; }
    }
    d
}

/// Parse persistent named workspaces from `conf/workspaces.kdl`.
/// If the managed marker block exists, parses entries within that block; otherwise parses any
/// active uncommented top-level `workspace "..."` declarations.
pub fn parse_named_workspaces_from_kdl(src: &str) -> Vec<NamedWorkspaceSpec> {
    let slice = find_marker_line_span(src).map_or(src, |(b, e)| &src[b..e]);

    let mut out = Vec::new();
    let mut current: Option<NamedWorkspaceSpec> = None;
    let mut brace_depth = 0_usize;

    for raw in slice.lines() {
        let line = strip_line_comment_outside_quotes(raw);
        if line.is_empty() {
            continue;
        }

        if let Some(ref mut spec) = current {
            if let Some(rest) = line.strip_prefix("open-on-output")
                && rest.starts_with(char::is_whitespace)
                && let Some((output, _)) = extract_quoted_literal(rest)
                && !output.trim().is_empty()
            {
                spec.open_on_output = Some(output);
            }
            brace_depth = brace_depth.saturating_add_signed(brace_delta_outside_quotes(line));
            if brace_depth == 0
                && let Some(done) = current.take()
            {
                out.push(done);
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("workspace")
            && rest.starts_with(char::is_whitespace)
            && let Some((name, after)) = extract_quoted_literal(rest)
            && !name.trim().is_empty()
        {
            let mut spec = NamedWorkspaceSpec {
                name,
                open_on_output: None,
            };
            if after.contains('{') {
                let depth = 0_usize.saturating_add_signed(brace_delta_outside_quotes(after));
                if let Some(oo_idx) = after.find("open-on-output")
                    && let Some((output, _)) = extract_quoted_literal(&after[oo_idx..])
                    && !output.trim().is_empty()
                {
                    spec.open_on_output = Some(output);
                }
                if depth == 0 {
                    out.push(spec);
                } else {
                    brace_depth = depth;
                    current = Some(spec);
                }
            } else {
                out.push(spec);
            }
        }
    }

    out
}

/// Validate `conf/workspaces.kdl` marker integrity (without rejecting hand-edited workspace entries).
fn check_workspaces_markers(raw: &str) -> Result<(), String> {
    let (mut begins, mut ends) = (0_usize, 0_usize);
    for line in raw.lines() {
        let t = line.trim();
        if t == NAMED_WORKSPACES_BEGIN_MARKER {
            begins += 1;
            if begins > 1 { return Err("duplicate BEGIN marker in workspaces.kdl".into()); }
        } else if t == NAMED_WORKSPACES_END_MARKER {
            if begins == 0 || ends > 0 { return Err("unmatched END marker in workspaces.kdl".into()); }
            ends += 1;
        }
    }
    if begins != ends { return Err("unclosed BEGIN marker in workspaces.kdl".into()); }
    Ok(())
}

/// Validate `conf/workspaces.kdl` marker integrity and parsed workspace specs for health auditing.
pub fn validate_workspaces_kdl_text(raw: &str) -> Result<(), String> {
    check_workspaces_markers(raw)?;
    let parsed = parse_named_workspaces_from_kdl(raw);
    validate_named_workspaces(&parsed).map_err(|e| e.to_string())
}

const MAX_WORKSPACES_KDL_BYTES: usize = 512 * 1024;

/// Load persistent named workspaces from `niri_dir/conf/workspaces.kdl`.
pub fn load_named_workspaces(niri_dir: &Path) -> Result<Vec<NamedWorkspaceSpec>, SystemOpsError> {
    let path = niri_dir.join(NAMED_WORKSPACES_REL_PATH);
    let raw = match crate::fs_safe::read_string_bounded_strict(
        &path,
        MAX_WORKSPACES_KDL_BYTES,
        false,
    ) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(SystemOpsError::Io(err)),
    };
    Ok(parse_named_workspaces_from_kdl(&raw))
}

/// Validate and atomically persist `specs` into `workspaces_kdl_path` via `niri validate -c`.
pub async fn save_named_workspaces_validated(
    root_config: &Path,
    workspaces_kdl_path: &Path,
    specs: &[NamedWorkspaceSpec],
) -> Result<(), SystemOpsError> {
    validate_named_workspaces(specs)?;
    let existing = match crate::fs_safe::read_string_bounded_strict(
        workspaces_kdl_path,
        MAX_WORKSPACES_KDL_BYTES,
        false,
    ) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(SystemOpsError::Io(err)),
    };
    check_workspaces_markers(&existing).map_err(SystemOpsError::Validation)?;
    let updated = upsert_named_workspaces_in_kdl(&existing, specs);
    atomic_write_kdl_validated(root_config, workspaces_kdl_path, &updated).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::niri::validate_niri_config;

    #[test]
    fn named_workspaces_roundtrip_preserves_user_comments_and_rejects_duplicates() {
        let initial = "\
// User note above
// workspace \"example-commented\"
";
        let specs = vec![
            NamedWorkspaceSpec {
                name: "code".to_string(),
                open_on_output: Some("DP-6".to_string()),
            },
            NamedWorkspaceSpec {
                name: "comms".to_string(),
                open_on_output: None,
            },
        ];
        validate_named_workspaces(&specs).unwrap();
        let updated = upsert_named_workspaces_in_kdl(initial, &specs);
        assert!(updated.contains("// User note above"));
        assert!(updated.contains("// workspace \"example-commented\""));
        assert!(updated.contains(NAMED_WORKSPACES_BEGIN_MARKER));
        assert!(updated.contains(NAMED_WORKSPACES_END_MARKER));

        let parsed = parse_named_workspaces_from_kdl(&updated);
        assert_eq!(parsed, specs);
        assert!(validate_workspaces_kdl_text(&updated).is_ok());

        // Clearing removes only the managed block while preserving comments verbatim.
        let cleared = upsert_named_workspaces_in_kdl(&updated, &[]);
        assert!(!cleared.contains(NAMED_WORKSPACES_BEGIN_MARKER));
        assert!(cleared.contains("// User note above"));
        assert!(parse_named_workspaces_from_kdl(&cleared).is_empty());

        // Reject duplicate and control-char names.
        let dup = vec![
            NamedWorkspaceSpec {
                name: "code".into(),
                open_on_output: None,
            },
            NamedWorkspaceSpec {
                name: "code".into(),
                open_on_output: None,
            },
        ];
        assert!(validate_named_workspaces(&dup).is_err());

        let ctrl = vec![NamedWorkspaceSpec {
            name: "bad\nname".into(),
            open_on_output: None,
        }];
        assert!(validate_named_workspaces(&ctrl).is_err());
        let bidi = vec![NamedWorkspaceSpec {
            name: "bad\u{202E}name".into(),
            open_on_output: None,
        }];
        assert!(validate_named_workspaces(&bidi).is_err());
        let bidi_out = vec![NamedWorkspaceSpec {
            name: "ok".into(),
            open_on_output: Some("DP-1\u{061C}".into()),
        }];
        assert!(validate_named_workspaces(&bidi_out).is_err());
        // Brace inside quoted workspace name must not open a block scope.
        let brace_kdl = "workspace \"a {b}\"\nworkspace \"c\"\n";
        assert_eq!(parse_named_workspaces_from_kdl(brace_kdl).len(), 2);
        // Malformed marker text inside a comment must not truncate real markers.
        assert!(check_workspaces_markers("// BEGIN NIRIDESK NAMED WORKSPACES\n").is_err());
    }

    #[tokio::test]
    async fn rendered_named_workspaces_kdl_passes_real_niri_validate() {
        if !crate::system_ops::command_in_path("niri") {
            return;
        }
        let specs = vec![
            NamedWorkspaceSpec {
                name: "code".into(),
                open_on_output: Some("DP-6".into()),
            },
            NamedWorkspaceSpec {
                name: "media".into(),
                open_on_output: None,
            },
        ];
        let kdl = upsert_named_workspaces_in_kdl(NAMED_WORKSPACES_FILE_HEADER, &specs);
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-workspaces-kdl-{}-{}",
            std::process::id(),
            crate::system_ops::current_unix_ms()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("workspaces.kdl");
        fs::write(&path, &kdl).unwrap();
        validate_niri_config(&path)
            .await
            .expect("rendered workspaces.kdl must pass niri validate -c");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_named_workspaces_rejects_oversized_kdl() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-workspaces-oversize-{}-{}",
            std::process::id(),
            crate::system_ops::current_unix_ms()
        ));
        let conf = tmp.join("conf");
        fs::create_dir_all(&conf).unwrap();
        let big = vec![b'/'; MAX_WORKSPACES_KDL_BYTES + 1];
        fs::write(conf.join("workspaces.kdl"), big).unwrap();
        assert!(load_named_workspaces(&tmp).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }
}
