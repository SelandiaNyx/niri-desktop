//! Pure parsers for `/etc/default/grub`, `efivarfs` `LoaderInfo`, `systemd-boot` `loader.conf`,
//! and traversal-safe boot-relative kernel path resolution.
//!
//! # Responsibilities
//! - Unquotes shell-style assignments and strips inline comments from GRUB and `loader.conf`.
//! - Decodes UTF-16LE `efivarfs` `LoaderInfo` payloads past the 4-byte Linux attribute header.
//! - Matches `systemd-boot` entry IDs against exact or trailing-`*` default patterns.
//! - Resolves `systemd-boot` `linux` paths strictly inside `boot_dir`.
//!
//! # Safety & Invariants
//! - `parse_efi_loader_info` enforces `MAX_EFIVAR_BYTES` via `read_bytes_bounded_strict`.
//! - `resolve_boot_relative_path` rejects NUL, `..`, root, and prefix components and falls back
//!   to `boot_dir/vmlinuz-linux`.

use std::path::{Component, Path, PathBuf};

use super::MAX_EFIVAR_BYTES;
use crate::deep_kernel::strip_bidi_and_control;
use crate::fs_safe::read_bytes_bounded_strict;

/// Strip an unquoted shell-style `#` comment starting at a word boundary, while preserving `#`
/// inside single quotes, double quotes, or after an unquoted backslash escape.
fn strip_shell_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            '#' => {
                // POSIX `/bin/sh` only starts comments at the beginning of a word.
                let at_word_start = idx == 0
                    || line[..idx]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_whitespace);
                if at_word_start {
                    return &line[..idx];
                }
            }
            _ => {}
        }
    }
    line
}

fn unquote_shell_var(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        && !inner.contains('\'')
    {
        // Single-quoted shell strings are strictly literal (no backslash unescaping).
        return inner.to_string();
    }
    if let Some(inner) = trimmed.strip_prefix('"') {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        let mut closed_at_end = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    // POSIX double-quote escaping matching `grub_patch::format_grub_value`.
                    Some(esc @ ('\\' | '"' | '$' | '`')) => out.push(esc),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                },
                '"' => {
                    if chars.next().is_none() {
                        closed_at_end = true;
                    }
                    break;
                }
                other => out.push(other),
            }
        }
        if closed_at_end {
            return out;
        }
    }
    trimmed.to_string()
}

pub(in crate::deep_kernel::bootloader_snapper) fn parse_grub_var(
    grub_conf: &str,
    target_key: &str,
) -> Option<String> {
    for line in grub_conf.lines() {
        let uncommented = strip_shell_comment(line).trim();
        if let Some((k, v)) = uncommented.split_once('=')
            && k.trim() == target_key
        {
            return Some(unquote_shell_var(v));
        }
    }
    None
}

pub(super) fn parse_efi_loader_info(efivar_path: &Path) -> Option<String> {
    let bytes = read_bytes_bounded_strict(efivar_path, MAX_EFIVAR_BYTES, false).ok()?;
    // Linux efivarfs prefixes variable contents with a 4-byte attribute header.
    if bytes.len() <= 4 {
        return None;
    }
    let payload = &bytes[4..];
    let (chunks, _) = payload.as_chunks::<2>();
    let u16_words: Vec<u16> = chunks
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .take_while(|&w| w != 0)
        .collect();
    let decoded = String::from_utf16(&u16_words).ok()?;
    let trimmed = strip_bidi_and_control(&decoded);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub(super) fn parse_systemd_boot_default(loader_conf_raw: &str) -> Option<String> {
    for line in loader_conf_raw.lines() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        let mut parts = uncommented.split_whitespace();
        if parts.next() == Some("default")
            && let Some(pattern) = parts.next()
        {
            return Some(pattern.to_string());
        }
    }
    None
}

pub(super) fn systemd_boot_entry_matches_default(
    entry_id: &str,
    default_pattern: Option<&str>,
) -> bool {
    let Some(pat) = default_pattern else {
        return false;
    };
    if let Some(prefix) = pat.strip_suffix('*') {
        entry_id.starts_with(prefix)
    } else {
        entry_id == pat
    }
}

/// Resolve a `systemd-boot` `linux` entry path safely within `boot_dir`, falling back to
/// `boot_dir/vmlinuz-linux` if the value is empty, contains NUL, or escapes via `..`/prefix.
pub(super) fn resolve_boot_relative_path(boot_dir: &Path, rel_path: &str) -> PathBuf {
    let fallback = boot_dir.join("vmlinuz-linux");
    if rel_path.contains('\0') {
        return fallback;
    }
    let trimmed = rel_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return fallback;
    }
    let mut joined = boot_dir.to_path_buf();
    let mut has_normal = false;
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                joined.push(seg);
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return fallback;
            }
        }
    }
    if has_normal { joined } else { fallback }
}
