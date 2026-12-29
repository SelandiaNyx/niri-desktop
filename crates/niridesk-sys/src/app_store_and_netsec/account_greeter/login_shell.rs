//! POSIX Username Validation & Polkit Login Shell (`chsh`) Governance (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `validate_posix_username` (also reused by `os_convergence::users_biometrics_locale`).
//!   - `build_chsh_args_with_shells` enforcing `/etc/shells` allowlist and executable regular-file
//!     checks before constructing `["chsh", "-s", shell_path, username]`.
//!   - Compatibility setter delegating exclusively to the reviewed account helper.
//! - **Explicitly does NOT touch**: `/etc/passwd` parsing (`passwd_probe`), group membership or
//!   `wheel` lockout guards (`os_convergence::users_biometrics_locale`), or `greetd` backdrops.
//! - **Safety & fault-isolation boundaries**:
//!   - Rejects leading `-`, `.`/`..`, empty/overlong (>32) usernames, and non-POSIX characters so
//!     `chsh` cannot interpret usernames as CLI options.
//!   - The legacy argument builder is only a syntax check. It never grants
//!     permission to run a command. The typed account review verifies both
//!     the original account and executable before any authorization.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::app_store_and_netsec::is_bidi_or_format_char;
use crate::system_ops::SystemOpsError;

use super::login_review::{LoginShellError, open_async};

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

/// Compatibility entry point. The name is only an assertion about the
/// invoking local user. It cannot select another account. New callers
/// retain the full LoginShellReview so the exact result can be undone.
pub async fn set_user_login_shell_via_polkit(
    username: &str,
    shell_path: &str,
) -> Result<(), SystemOpsError> {
    validate_posix_username(username)?;
    if matches!(username, "root" | "nobody" | "nfsnobody")
        || shell_path.len() > 64
        || !shell_path.starts_with('/')
        || shell_path.bytes().any(|b| !b.is_ascii_graphic())
    {
        return Err(SystemOpsError::Validation(
            "invalid login shell request".into(),
        ));
    }
    let current = open_async().await.map_err(legacy_error)?;
    if current.account().username != username {
        return Err(SystemOpsError::Validation("login account mismatch".into()));
    }
    let review = current.review(shell_path).map_err(legacy_error)?;
    review.apply().await.map(|_| ()).map_err(legacy_error)
}

fn legacy_error(error: LoginShellError) -> SystemOpsError {
    use LoginShellError::*;
    match error {
        InvalidSelection | Unsupported => {
            SystemOpsError::Validation("unsupported login shell".into())
        }
        Changed => SystemOpsError::Io(std::io::ErrorKind::AlreadyExists.into()),
        TimedOut => SystemOpsError::Io(std::io::ErrorKind::TimedOut.into()),
        Cancelled => SystemOpsError::PermissionDenied("config-authorization-cancelled".into()),
        Denied => SystemOpsError::PermissionDenied("config-authentication-failed".into()),
        MissingHelper => SystemOpsError::PermissionDenied("config-helper-unavailable".into()),
        Locked | PrivateState => {
            SystemOpsError::PermissionDenied("login account unavailable".into())
        }
        Unverified => SystemOpsError::CommandFailed("config-readback-failed".into()),
        Unreadable | Failed => SystemOpsError::CommandFailed("login shell update failed".into()),
    }
}
