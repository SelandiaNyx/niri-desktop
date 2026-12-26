//! Strict XDG/system path resolution, desktop ID validation, Bidi/control/NUL sanitization,
//! and bounded/atomic file I/O helpers for `autostart::desktop_entries`.
//!
//! - **What this file owns**: `default_{system,user}_autostart_dir`, `validate_desktop_id`,
//!   `is_bidi_or_format_char`, `sanitize_desktop_value`, `atomic_write_file`,
//!   `read_bounded_desktop_file`, and `collect_autostart_desktop_ids`.
//! - **Explicitly does NOT own**: `[Desktop Entry]` INI parsing/rendering (`ini_codec.rs`) or
//!   merge/toggle state transitions (`manager.rs`).
//! - **Safety & fault-isolation invariants**:
//!   - User autostart dir resolves via `fs_safe::resolve_xdg_dir_strict` (absolute
//!     `$XDG_CONFIG_HOME`, absolute `$HOME`, or `getpwuid_r` trusted `pw_dir`; never `/tmp`).
//!   - Reads use `O_NONBLOCK` + descriptor `fstat` regular-file checks + 256 KiB ceiling via
//!     `fs_safe::read_string_bounded_strict` (eliminating TOCTOU and FIFO hangs while allowing
//!     legitimate Arch package symlinks in `/etc/xdg/autostart`).
//!   - Writes use `fs_safe::atomic_write_bytes_strict` with `reject_symlink_target = true`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::MAX_AUTOSTART_FILE_BYTES;
use crate::system_ops::SystemOpsError;

const SYSTEM_AUTOSTART_DIR: &str = "/etc/xdg/autostart";

/// Return the standard system-wide XDG autostart directory (`/etc/xdg/autostart`).
pub fn default_system_autostart_dir() -> PathBuf {
    PathBuf::from(SYSTEM_AUTOSTART_DIR)
}

/// Resolve the user's XDG autostart directory strictly (`$XDG_CONFIG_HOME/autostart`,
/// `$HOME/.config/autostart`, or `getpwuid_r` trusted `pw_dir/.config/autostart`).
///
/// Relative `XDG_CONFIG_HOME` / `HOME` values are ignored per the XDG Base Directory spec,
/// and this resolver never falls back to world-writable `/tmp`.
pub fn default_user_autostart_dir() -> Result<PathBuf, SystemOpsError> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .map(|cfg| cfg.join("autostart"))
        .map_err(|err| {
            SystemOpsError::Validation(format!(
                "failed to resolve strict user autostart directory: {err}"
            ))
        })
}

/// Return `true` for Unicode Bidi override/isolate marks and invisible zero-width format chars
/// that are not classified as `char::is_control()`.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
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

/// Strictly validate an XDG desktop entry filename (`<name>.desktop`, no path separators,
/// traversal segments, control/NUL bytes, or Unicode Bidi/invisible format characters).
pub fn validate_desktop_id(desktop_id: &str) -> Result<(), SystemOpsError> {
    if desktop_id.is_empty() || desktop_id.trim() != desktop_id {
        return Err(SystemOpsError::Validation(
            "desktop_id must be non-empty without leading or trailing whitespace".into(),
        ));
    }
    if !desktop_id.ends_with(".desktop") || desktop_id == ".desktop" {
        return Err(SystemOpsError::Validation(format!(
            "desktop_id must end with .desktop and have a non-empty stem: {desktop_id:?}"
        )));
    }
    if desktop_id.contains('/')
        || desktop_id.contains('\\')
        || desktop_id.contains("..")
        || desktop_id.contains('\0')
        || desktop_id
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "desktop_id contains forbidden path, control, or Bidi characters: {desktop_id:?}"
        )));
    }
    Ok(())
}

/// Strip ASCII/Unicode control chars (including `\r`, `\n`, `\0`, `\t`, ESC) and Unicode
/// Bidi/invisible format chars, then trim surrounding whitespace.
///
/// Preserves interior spaces and valid Unicode/CJK text so `Exec=` arguments and localized
/// display names remain faithful while blocking INI key injection and Bidi spoofing.
pub(super) fn sanitize_desktop_value(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_format_char(c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Atomically write `bytes` to `target` with explicit POSIX `mode`, refusing symlink targets.
pub(super) fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, true)
}

/// Read a UTF-8 `.desktop` file bounded to `MAX_AUTOSTART_FILE_BYTES` via `O_NONBLOCK` + fd
/// `fstat` regular-file verification (no TOCTOU window or FIFO stall).
///
/// Allows symlinks (`reject_symlink = false`) so legitimate package-managed symlinks under
/// `/etc/xdg/autostart` and dotfile symlinks under `~/.config/autostart` continue to load.
pub(super) fn read_bounded_desktop_file(path: &Path) -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(path, MAX_AUTOSTART_FILE_BYTES, false).ok()
}

/// Insert all valid regular `.desktop` filenames found directly inside `dir` into `ids`.
pub(super) fn collect_autostart_desktop_ids(dir: &Path, ids: &mut BTreeSet<String>) {
    if dir.as_os_str().is_empty() || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Some(fname) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if validate_desktop_id(&fname).is_ok() {
            ids.insert(fname);
        }
    }
}
