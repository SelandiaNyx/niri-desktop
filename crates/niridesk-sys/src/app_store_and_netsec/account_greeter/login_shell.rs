//! POSIX Username Validation & Polkit Login Shell (`chsh`) Governance (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `validate_posix_username` (also reused by `os_convergence::users_biometrics_locale`).
//!   - `build_chsh_args_with_shells` enforcing `/etc/shells` allowlist and executable regular-file
//!     checks before constructing `["chsh", "-s", shell_path, username]`.
//!   - `set_user_login_shell_via_polkit` running `pkexec chsh` with bounded timeout.
//! - **Explicitly does NOT touch**: `/etc/passwd` parsing (`passwd_probe`), group membership or
//!   `wheel` lockout guards (`os_convergence::users_biometrics_locale`), or `greetd` backdrops.
//! - **Safety & fault-isolation boundaries**:
//!   - Rejects leading `-`, `.`/`..`, empty/overlong (>32) usernames, and non-POSIX characters so
//!     `chsh` cannot interpret usernames as CLI options.
//!   - Strictly refuses shells absent from `/etc/shells`, overlong (>256), non-absolute, containing
//!     whitespace/control chars, or not backed by an executable regular file before calling `pkexec`.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::app_store_and_netsec::{
    POLKIT_SHORT_TIMEOUT, command_in_path, is_bidi_or_format_char, run_pkexec_strict,
};
use crate::system_ops::SystemOpsError;

use super::passwd_probe::{ETC_SHELLS_PATH, parse_etc_shells};

/// Strictly validate a POSIX Unix account username.
pub fn validate_posix_username(username: &str) -> Result<(), SystemOpsError> {
    if username.is_empty() || username.len() > 32 {
        return Err(SystemOpsError::Validation(
            "username must be between 1 and 32 characters".into(),
        ));
    }
    if username.starts_with('-') || username == "." || username == ".." {
        return Err(SystemOpsError::Validation(format!(
            "invalid username '{username}'"
        )));
    }
    if !username
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(SystemOpsError::Validation(format!(
            "username '{username}' contains forbidden characters"
        )));
    }
    Ok(())
}

/// Validate `(username, shell_path)` against `allowed_shells` and build the `chsh` argument list.
pub fn build_chsh_args_with_shells(
    username: &str,
    shell_path: &str,
    allowed_shells: &[String],
    require_shell_file: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_posix_username(username)?;
    if shell_path.is_empty()
        || shell_path.len() > 256
        || !shell_path.starts_with('/')
        || shell_path
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid login shell path '{shell_path}'"
        )));
    }
    if !allowed_shells.iter().any(|s| s == shell_path) {
        return Err(SystemOpsError::Validation(format!(
            "shell '{shell_path}' is not listed in /etc/shells"
        )));
    }
    if require_shell_file {
        let meta = fs::metadata(shell_path).map_err(|_| {
            SystemOpsError::Validation(format!("login shell '{shell_path}' does not exist"))
        })?;
        if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
            return Err(SystemOpsError::Validation(format!(
                "login shell '{shell_path}' is not an executable file"
            )));
        }
    }
    Ok(vec![
        "chsh".to_string(),
        "-s".to_string(),
        shell_path.to_string(),
        username.to_string(),
    ])
}

/// Switch `username`'s login shell via `pkexec chsh -s <shell_path> <username>`, validating both
/// the username and that `shell_path` exists and is listed in `/etc/shells`.
pub async fn set_user_login_shell_via_polkit(
    username: &str,
    shell_path: &str,
) -> Result<(), SystemOpsError> {
    let shells_raw = crate::fs_safe::read_string_bounded_strict(
        std::path::Path::new(ETC_SHELLS_PATH),
        512 * 1024,
        false,
    )?;
    let allowed = parse_etc_shells(&shells_raw);
    let args = build_chsh_args_with_shells(username, shell_path, &allowed, true)?;
    if !command_in_path("chsh") {
        return Err(SystemOpsError::CommandFailed(
            "chsh is not available in PATH".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "chsh login shell").await?;
    Ok(())
}
