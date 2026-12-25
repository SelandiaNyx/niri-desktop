//! Validators, tmpfiles/sysctl renderers, and lossless `/etc/pacman.conf` patcher for
//! `kernel_tunables`.

use crate::system_ops::SystemOpsError;

/// Return `true` for Unicode Bidi control/isolate marks and invisible zero-width format chars
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_error_token(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
        .take(max_chars)
        .collect()
}

/// Validate a Transparent Huge Pages policy string (`"madvise"`, `"always"`, or `"never"`).
pub fn validate_thp_mode(mode: &str) -> Result<&'static str, SystemOpsError> {
    match mode.trim() {
        "madvise" => Ok("madvise"),
        "always" => Ok("always"),
        "never" => Ok("never"),
        other => Err(SystemOpsError::Validation(format!(
            "invalid THP mode '{}' (expected madvise, always, or never)",
            sanitize_error_token(other, 32)
        ))),
    }
}

/// Render `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` using `w-` so kernels without THP
/// or read-only sysfs degrade safely at boot.
pub fn render_thp_tmpfiles_conf(mode: &str) -> Result<String, SystemOpsError> {
    let canonical = validate_thp_mode(mode)?;
    let defrag = match canonical {
        "madvise" => "defer+madvise",
        "always" => "madvise",
        "never" => "never",
        _ => "defer+madvise",
    };
    Ok(format!(
        "# Managed by NiriDesk Studio · Universal x86_64 Arch Linux THP Policy\n\
         # Uses `w-` so kernels without CONFIG_TRANSPARENT_HUGEPAGE ignore safely.\n\
         w- /sys/kernel/mm/transparent_hugepage/enabled - - - - {canonical}\n\
         w- /sys/kernel/mm/transparent_hugepage/defrag - - - - {defrag}\n"
    ))
}

/// Validate safe ranges for `vm.swappiness` (`0..=200`, matching Linux kernel & ZRAM `150..=180`),
/// `vm.max_map_count`, and `vm.vfs_cache_pressure`.
pub fn validate_vm_tunables(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> Result<(), SystemOpsError> {
    if swappiness > 200 {
        return Err(SystemOpsError::Validation(format!(
            "vm.swappiness {swappiness} out of safe range (expected 0..=200)"
        )));
    }
    if !(65_530..=2_147_483_642).contains(&max_map_count) {
        return Err(SystemOpsError::Validation(format!(
            "vm.max_map_count {max_map_count} out of safe range (expected 65530..=2147483642)"
        )));
    }
    if !(10..=200).contains(&vfs_cache_pressure) {
        return Err(SystemOpsError::Validation(format!(
            "vm.vfs_cache_pressure {vfs_cache_pressure} out of safe range (expected 10..=200)"
        )));
    }
    Ok(())
}

/// Render `/etc/sysctl.d/99-niridesk-studio.conf`.
pub fn render_sysctl_studio_conf(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> String {
    format!(
        "# Managed by NiriDesk Studio · Virtual Memory & Gaming Mapping Tunables\n\
         vm.swappiness = {swappiness}\n\
         vm.max_map_count = {max_map_count}\n\
         vm.vfs_cache_pressure = {vfs_cache_pressure}\n"
    )
}

/// Validate `ParallelDownloads` range (`1..=32`).
pub fn validate_pacman_parallel_downloads(parallel_downloads: u32) -> Result<(), SystemOpsError> {
    if !(1..=32).contains(&parallel_downloads) {
        return Err(SystemOpsError::Validation(format!(
            "ParallelDownloads {parallel_downloads} out of safe range (expected 1..=32)"
        )));
    }
    Ok(())
}

fn is_commented_pacman_key(raw_line: &str, key: &str, require_eq: bool) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    let Some(tail) = rest.strip_prefix(key) else {
        return false;
    };
    let tail_trim = tail.trim_start();
    if require_eq {
        tail_trim.starts_with('=')
    } else {
        tail_trim.is_empty() || tail_trim.starts_with('#')
    }
}

fn is_active_pacman_key(raw_line: &str, key: &str, require_eq: bool) -> bool {
    let uncommented = raw_line.split('#').next().unwrap_or("").trim();
    if uncommented.is_empty() {
        return false;
    }
    if require_eq {
        uncommented
            .split_once('=')
            .is_some_and(|(lhs, _)| lhs.trim() == key)
    } else {
        uncommented == key
    }
}

/// Losslessly patch `ParallelDownloads` and `Color` inside `[options]` of `/etc/pacman.conf`,
/// preserving all comments, repository blocks, `SigLevel`, `HoldPkg`, and custom options.
pub fn patch_pacman_conf_options(existing: &str, parallel_downloads: u32, color: bool) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();

    let mut options_header_idx: Option<usize> = None;
    let mut options_end_idx: usize = lines.len();

    for (idx, line) in lines.iter().enumerate() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        if uncommented.starts_with('[') && uncommented.ends_with(']') && uncommented.len() > 2 {
            let section = uncommented[1..uncommented.len() - 1].trim();
            if options_header_idx.is_none() && section.eq_ignore_ascii_case("options") {
                options_header_idx = Some(idx);
            } else if options_header_idx.is_some() {
                options_end_idx = idx;
                break;
            }
        }
    }

    let Some(header_idx) = options_header_idx else {
        let mut prefix = vec![
            "[options]".to_string(),
            format!("ParallelDownloads = {parallel_downloads}"),
        ];
        if color {
            prefix.push("Color".to_string());
        }
        if !lines.is_empty() {
            prefix.push(String::new());
            prefix.extend(lines);
        }
        let mut out = prefix.join("\n");
        if had_trailing_newline || !out.is_empty() {
            out.push('\n');
        }
        return out;
    };

    let body_start = header_idx + 1;
    let mut active_pd_indices = Vec::new();
    let mut commented_pd_idx = None;
    let mut active_color_indices = Vec::new();
    let mut commented_color_idx = None;

    for (idx, line) in lines.iter().enumerate().take(options_end_idx).skip(body_start) {
        if is_active_pacman_key(line, "ParallelDownloads", true) {
            active_pd_indices.push(idx);
        } else if commented_pd_idx.is_none()
            && is_commented_pacman_key(line, "ParallelDownloads", true)
        {
            commented_pd_idx = Some(idx);
        }

        if is_active_pacman_key(line, "Color", false) {
            active_color_indices.push(idx);
        } else if commented_color_idx.is_none()
            && is_commented_pacman_key(line, "Color", false)
        {
            commented_color_idx = Some(idx);
        }
    }

    let mut append_lines = Vec::new();

    if let Some(&first_active) = active_pd_indices.first() {
        lines[first_active] = format!("ParallelDownloads = {parallel_downloads}");
        for &dup_idx in active_pd_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_pd_idx {
        lines[c_idx] = format!("ParallelDownloads = {parallel_downloads}");
    } else {
        append_lines.push(format!("ParallelDownloads = {parallel_downloads}"));
    }

    if let Some(&first_active) = active_color_indices.first() {
        lines[first_active] = if color {
            "Color".to_string()
        } else {
            "#Color".to_string()
        };
        for &dup_idx in active_color_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_color_idx {
        if color {
            lines[c_idx] = "Color".to_string();
        }
    } else if color {
        append_lines.push("Color".to_string());
    }

    if !append_lines.is_empty() {
        let mut insert_pos = options_end_idx;
        while insert_pos > body_start && lines[insert_pos - 1].trim().is_empty() {
            insert_pos -= 1;
        }
        lines.splice(insert_pos..insert_pos, append_lines);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !existing.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}
