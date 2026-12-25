//! Lossless configuration renderers and env-key matchers for `sched_ext` services.
//!
//! # Responsibilities
//! - Matches active and commented `KEY=...` environment lines (also reused by
//!   `deep_kernel::bootloader_snapper::grub_patch`).
//! - Losslessly updates `/etc/default/scx` (`SCX_SCHEDULER=...`) and `/etc/scx_loader/config.toml`
//!   (`default_sched = "..."`) while preserving user comments, flags, and unrelated keys.
//!
//! # Non-Responsibilities
//! - Performs no filesystem, systemd, or Polkit I/O.

use super::model::ScxSchedulerChoice;

pub(in crate::deep_kernel) fn is_commented_env_key(raw_line: &str, key: &str) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    rest.strip_prefix(key)
        .is_some_and(|tail| tail.trim_start().starts_with('='))
}

pub(in crate::deep_kernel) fn is_active_env_key(raw_line: &str, key: &str) -> bool {
    let uncommented = raw_line.split('#').next().unwrap_or("").trim();
    uncommented
        .split_once('=')
        .is_some_and(|(lhs, _)| lhs.trim() == key)
}

/// Losslessly update `SCX_SCHEDULER=...` in `/etc/default/scx`, preserving user comments,
/// `SCX_FLAGS=...`, and custom lines.
pub fn render_etc_default_scx(existing: &str, choice: ScxSchedulerChoice) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();

    let mut active_indices = Vec::new();
    let mut commented_idx = None;

    for (idx, line) in lines.iter().enumerate() {
        if is_active_env_key(line, "SCX_SCHEDULER") {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_env_key(line, "SCX_SCHEDULER") {
            commented_idx = Some(idx);
        }
    }

    match choice.binary_name() {
        Some(bin) => {
            let new_line = format!("SCX_SCHEDULER={bin}");
            if let Some(&first_active) = active_indices.first() {
                lines[first_active] = new_line;
                for &dup_idx in active_indices.iter().skip(1) {
                    lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
                }
            } else if let Some(c_idx) = commented_idx {
                lines[c_idx] = new_line;
            } else {
                if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(new_line);
            }
        }
        None => {
            // Comment out active `SCX_SCHEDULER=` entries when reverting to built-in EEVDF.
            for idx in active_indices {
                lines[idx] = format!("# {}", lines[idx].trim_start());
            }
        }
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Render `/etc/scx_loader/config.toml` setting `default_sched = "<bin>"` while preserving other keys.
pub fn render_scx_loader_toml(existing: &str, choice: ScxSchedulerChoice) -> String {
    let Some(bin) = choice.binary_name() else {
        return existing.to_string();
    };
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if !trimmed.starts_with('#')
            && let Some((k, _)) = trimmed.split_once('=')
            && k.trim() == "default_sched"
        {
            *line = format!("default_sched = \"{bin}\"");
            replaced = true;
            break;
        }
    }
    if !replaced {
        lines.insert(0, format!("default_sched = \"{bin}\""));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}
