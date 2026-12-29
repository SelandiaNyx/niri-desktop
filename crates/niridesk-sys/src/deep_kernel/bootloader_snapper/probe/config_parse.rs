//! Read-only parsing for generated selector lines and display-only EFI
//! loader identity. Never interpolate shell text, ignore malformed tails
//! or guess a replacement path for an invalid kernel entry.

use super::MAX_EFIVAR_BYTES;
use crate::fs_safe::read_bytes_bounded_strict;
use std::path::{Path, PathBuf};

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
                    // POSIX double-quote escaping.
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

pub(super) fn parse_efi_loader_info(path: &Path) -> Option<String> {
    let bytes = read_bytes_bounded_strict(path, MAX_EFIVAR_BYTES, true).ok()?;
    // Only a volatile, boot-service/runtime variable with a single
    // terminated UTF-16LE value. Never sanitize one product into another.
    let data = bytes.strip_prefix(&6u32.to_le_bytes())?;
    let (chunks, rest) = data.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units: Vec<u16> = chunks.iter().copied().map(u16::from_le_bytes).collect();
    let decoded = String::from_utf16(units.strip_suffix(&[0])?).ok()?;
    if decoded.len() > 160
        || decoded.trim() != decoded
        || decoded.is_empty()
        || !decoded.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return None;
    }
    Some(decoded)
}

pub(super) fn resolve_boot_relative_path(boot: &Path, value: &str) -> Option<PathBuf> {
    let path = value.strip_prefix('/')?;
    if path.len() > 512
        || path.split('/').any(|part| {
            part.is_empty()
                || part.starts_with(['.', '-'])
                || part.contains("..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+-._".contains(&b))
        })
    {
        return None;
    }
    Some(boot.join(path))
}
