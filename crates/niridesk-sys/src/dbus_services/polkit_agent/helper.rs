//! Hardened `polkit-agent-helper-1` socket/spawn transport and bounded conversation driver.
//!
//! - **What this file owns**: `authenticate_polkit_cookie`, socket/binary metadata trust checks,
//!   concurrency limiting, cleared safe env subprocess spawning, and `drive_polkit_helper_conversation`.
//! - **Explicitly does NOT own**: D-Bus agent export (`agent_dbus.rs`) or session tracking (`pending.rs`).
//! - **Security invariants**:
//!   - Rejects symlinks, wrong file types, and non-root / group-or-world-writable helpers instead
//!     of silently connecting or downgrading.
//!   - Bounds concurrent helper executions (`MAX_CONCURRENT_HELPERS`), line length, total lines,
//!     prompt count, per-line timeout, and overall conversation deadline.
//!   - Sanitizes helper `PAM_TEXT_INFO` / `PAM_ERROR_MSG` lines before returning them while keeping
//!     passphrases zeroized via `ZeroizingBytes` and never logging secret material.

use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;

use super::PolkitHelperOutcome;
use super::super::DbusServiceError;
use super::sanitize::{is_valid_cookie, is_valid_password, is_valid_username, push_bounded_message};

const POLKIT_HELPER_SOCKET_PATH: &str = "/run/polkit/agent-helper.socket";
const POLKIT_HELPER_BIN_PATH: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

const MAX_POLKIT_LINE_BYTES: usize = 4096;
const MAX_POLKIT_HELPER_LINES: usize = 128;
const MAX_POLKIT_HELPER_PROMPTS: usize = 8;
const MAX_CONCURRENT_HELPERS: usize = 4;

const POLKIT_HELPER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const POLKIT_HELPER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const POLKIT_HELPER_LINE_TIMEOUT: Duration = Duration::from_secs(15);
const POLKIT_HELPER_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
const POLKIT_HELPER_REAP_TIMEOUT: Duration = Duration::from_secs(2);

static HELPER_SEMAPHORE: Semaphore = Semaphore::const_new(MAX_CONCURRENT_HELPERS);

/// Return `true` when `meta` describes a non-symlink Unix socket (owned by root when required).
pub(super) fn is_trusted_helper_socket_meta(meta: &Metadata, require_root: bool) -> bool {
    meta.file_type().is_socket() && (!require_root || meta.uid() == 0)
}

/// Return `true` when `meta` describes a non-symlink executable regular file that is neither
/// group- nor world-writable (and owned by root when `require_root` is set).
pub(super) fn is_trusted_helper_binary_meta(meta: &Metadata, require_root: bool) -> bool {
    let mode = meta.permissions().mode();
    let is_exec = (mode & 0o111) != 0;
    let safe_owner_and_perms = (mode & 0o022) == 0 && (!require_root || meta.uid() == 0);
    meta.file_type().is_file() && is_exec && safe_owner_and_perms
}

/// Complete a Polkit authentication challenge using `polkit 128`'s systemd socket-activated
/// `/run/polkit/agent-helper.socket` (with fallback to `/usr/lib/polkit-1/polkit-agent-helper-1`
/// and local `libpam` pre-check when neither helper exists), zeroizing `password` on exit.
pub async fn authenticate_polkit_cookie(
    username: &str,
    cookie: &str,
    password: Vec<u8>,
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let secret = crate::pam::ZeroizingBytes::new(password);
    if !is_valid_username(username) || !is_valid_cookie(cookie) || !is_valid_password(secret.as_slice())
    {
        return Err(DbusServiceError::Rejected(
            "invalid Polkit username, cookie, or password control characters/length".into(),
        ));
    }

    let _permit = HELPER_SEMAPHORE.try_acquire().map_err(|_| {
        DbusServiceError::Rejected("too many concurrent Polkit authentication requests".into())
    })?;

    let socket_path = Path::new(POLKIT_HELPER_SOCKET_PATH);
    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if !is_trusted_helper_socket_meta(&meta, true) {
                return Err(DbusServiceError::Rejected(
                    "untrusted polkit agent-helper socket".into(),
                ));
            }
            return run_polkit_socket_helper(socket_path, username, cookie, secret.as_slice()).await;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(DbusServiceError::Io(err)),
    }

    let bin_path = Path::new(POLKIT_HELPER_BIN_PATH);
    match fs::symlink_metadata(bin_path) {
        Ok(meta) => {
            if !is_trusted_helper_binary_meta(&meta, true) {
                return Err(DbusServiceError::Rejected(
                    "untrusted polkit-agent-helper-1 binary".into(),
                ));
            }
            return run_polkit_spawn_helper(bin_path, username, cookie, secret.as_slice()).await;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(DbusServiceError::Io(err)),
    }

    // Fallback PAM verification when polkit helper is absent (e.g. minimal test environments).
    let pam_res = crate::pam::verify_user_password_async(
        "polkit-1".into(),
        username.into(),
        secret.as_slice().to_vec(),
    )
    .await;
    match pam_res {
        Ok(raw_info) => {
            let mut info_messages = Vec::new();
            for line in raw_info {
                push_bounded_message(&mut info_messages, &line);
            }
            Ok(PolkitHelperOutcome {
                authorized: true,
                info_messages,
                error_messages: Vec::new(),
            })
        }
        Err(err) => {
            let mut error_messages = Vec::new();
            push_bounded_message(&mut error_messages, &err.to_string());
            Ok(PolkitHelperOutcome {
                authorized: false,
                info_messages: Vec::new(),
                error_messages,
            })
        }
    }
}

async fn write_bounded<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
    label: &str,
) -> Result<(), DbusServiceError> {
    tokio::time::timeout(timeout, async {
        writer.write_all(bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| DbusServiceError::Rejected(format!("{label} timed out")))??;
    Ok(())
}

async fn reap_child(mut child: Child, kill_first: bool) {
    if kill_first {
        let _ = child.start_kill();
    }
    if tokio::time::timeout(POLKIT_HELPER_REAP_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
}

async fn run_polkit_socket_helper(
    socket_path: &Path,
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let stream = tokio::time::timeout(POLKIT_HELPER_CONNECT_TIMEOUT, UnixStream::connect(socket_path))
        .await
        .map_err(|_| DbusServiceError::Rejected("polkit agent-helper socket connect timed out".into()))??;
    // Close the lstat->connect TOCTOU window by verifying the connected peer is root (uid 0).
    let peer_uid = stream
        .peer_cred()
        .map_err(|_| DbusServiceError::Rejected("unable to read polkit helper peer uid".into()))?
        .uid();
    if peer_uid != 0 {
        return Err(DbusServiceError::Rejected(
            "polkit agent-helper socket peer is not uid 0".into(),
        ));
    }
    let (read_half, mut write_half) = stream.into_split();

    // `polkit-agent-helper-1 --socket-activated` expects `<username>\n<cookie>\n` on connection.
    let greeting = format!("{username}\n{cookie}\n");
    write_bounded(
        &mut write_half,
        greeting.as_bytes(),
        POLKIT_HELPER_WRITE_TIMEOUT,
        "polkit socket greeting write",
    )
    .await?;

    drive_polkit_helper_conversation(BufReader::new(read_half), write_half, password).await
}

async fn run_polkit_spawn_helper(
    bin_path: &Path,
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let mut child = Command::new(bin_path)
        .arg(username)
        .current_dir("/")
        .env_clear()
        .env("PATH", crate::polkit::SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;

    let Some(stdout) = child.stdout.take() else {
        reap_child(child, true).await;
        return Err(DbusServiceError::Rejected(
            "missing polkit helper stdout".into(),
        ));
    };
    let Some(mut stdin) = child.stdin.take() else {
        reap_child(child, true).await;
        return Err(DbusServiceError::Rejected(
            "missing polkit helper stdin".into(),
        ));
    };

    if let Err(err) = write_bounded(
        &mut stdin,
        format!("{cookie}\n").as_bytes(),
        POLKIT_HELPER_WRITE_TIMEOUT,
        "polkit helper cookie write",
    )
    .await
    {
        drop(stdin);
        reap_child(child, true).await;
        return Err(err);
    }

    let result = drive_polkit_helper_conversation(BufReader::new(stdout), stdin, password).await;
    reap_child(child, result.is_err()).await;
    result
}

/// Drive the line-oriented `polkit-agent-helper-1` conversation with strict byte, line,
/// prompt, message, and deadline bounds.
pub(crate) async fn drive_polkit_helper_conversation<R, W>(
    mut reader: BufReader<R>,
    mut writer: W,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    if !is_valid_password(password) {
        return Err(DbusServiceError::Rejected(
            "password must not contain control newline/NUL bytes or exceed 4 KiB".into(),
        ));
    }

    let mut info_messages = Vec::new();
    let mut error_messages = Vec::new();
    let mut authorized = false;
    let mut raw_line = Vec::with_capacity(256);
    let mut lines_seen = 0_usize;
    let mut prompts_answered = 0_usize;
    let deadline = tokio::time::Instant::now() + POLKIT_HELPER_TOTAL_TIMEOUT;

    loop {
        if lines_seen >= MAX_POLKIT_HELPER_LINES {
            return Err(DbusServiceError::Rejected(
                "polkit-agent-helper-1 exceeded maximum line count".into(),
            ));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(DbusServiceError::Rejected(
                "polkit-agent-helper-1 total conversation timed out".into(),
            ));
        }
        let line_timeout = POLKIT_HELPER_LINE_TIMEOUT.min(remaining);

        raw_line.clear();
        let n = tokio::time::timeout(line_timeout, async {
            let mut limited = (&mut reader).take((MAX_POLKIT_LINE_BYTES + 1) as u64);
            limited.read_until(b'\n', &mut raw_line).await
        })
        .await
        .map_err(|_| DbusServiceError::Rejected("polkit-agent-helper-1 timed out".into()))??;
        if n == 0 {
            break;
        }
        if n > MAX_POLKIT_LINE_BYTES {
            return Err(DbusServiceError::Rejected(
                "polkit-agent-helper-1 line exceeded 4 KiB limit".into(),
            ));
        }
        lines_seen += 1;

        let line = String::from_utf8_lossy(&raw_line);
        let trimmed = line.trim();
        if trimmed == "SUCCESS" {
            authorized = true;
            break;
        } else if trimmed == "FAILURE" {
            authorized = false;
            break;
        } else if trimmed.starts_with("PAM_PROMPT_ECHO_OFF")
            || trimmed.starts_with("PAM_PROMPT_ECHO_ON")
        {
            if prompts_answered >= MAX_POLKIT_HELPER_PROMPTS {
                return Err(DbusServiceError::Rejected(
                    "polkit-agent-helper-1 exceeded maximum password prompts".into(),
                ));
            }
            prompts_answered += 1;
            let write_timeout = POLKIT_HELPER_WRITE_TIMEOUT
                .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
            if write_timeout.is_zero() {
                return Err(DbusServiceError::Rejected(
                    "polkit-agent-helper-1 total conversation timed out".into(),
                ));
            }
            tokio::time::timeout(write_timeout, async {
                writer.write_all(password).await?;
                writer.write_all(b"\n").await?;
                writer.flush().await
            })
            .await
            .map_err(|_| {
                DbusServiceError::Rejected("polkit-agent-helper-1 password write timed out".into())
            })??;
        } else if let Some(msg) = trimmed.strip_prefix("PAM_ERROR_MSG ") {
            push_bounded_message(&mut error_messages, msg);
        } else if let Some(msg) = trimmed.strip_prefix("PAM_TEXT_INFO ") {
            push_bounded_message(&mut info_messages, msg);
        }
    }

    Ok(PolkitHelperOutcome {
        authorized,
        info_messages,
        error_messages,
    })
}
