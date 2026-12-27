//! Shared strict identifier validators, bounded subprocess capture, ANSI sanitization, and
//! detached `app.slice` process-launch helpers for `flatpak_containers`.
//!
//! - **Owns**: Timeout constants, `validate_flatpak_app_id`, `validate_container_id_or_name`,
//!   `validate_android_package_name`, `CapturedOutput`, `run_cmd_captured`, `is_polkit_auth_denial`,
//!   `sanitize_terminal_text`, `DetachedLaunchSpec`, `build_scoped_launch_spec`, and
//!   `spawn_detached_with_reaper`.
//! - **Does NOT own**: Flatpak/Docker/Podman/Waydroid domain parsers (`flatpak.rs`,
//!   `containers.rs`, `waydroid.rs`).
//! - **Safety & degradation boundaries**: All subprocesses resolve via `crate::cmd_env` with
//!   `env_clear()`, `LC_ALL=C`, `NO_COLOR=1`, `Stdio::null()`, and scoped session vars (`UserBus`
//!   for `flatpak`/`podman`/`waydroid`, `Minimal` for `docker`/default, `WaylandSession` for
//!   detached GUI app launches); captured commands also enforce `kill_on_drop(true)`, bounded
//!   stdout/stderr (4 MiB per stream), and bounded timeouts via
//!   `crate::polkit::run_command_output_bounded_async`; `pre_exec` calls only async-signal-safe
//!   `libc::setsid()`.

use std::borrow::Cow;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_std_command, sanitized_tokio_command};
use crate::polkit::PkexecError;
use crate::system_ops::SystemOpsError;
use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_or_format_char;

pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
pub(super) const OVERRIDE_TIMEOUT: Duration = Duration::from_secs(8);
pub(super) const CONTAINER_CTRL_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const LOGS_TIMEOUT: Duration = Duration::from_secs(8);
pub(super) const FLATPAK_MUTATE_TIMEOUT: Duration = Duration::from_secs(180);
pub(super) const MAX_CONTAINER_LOG_BYTES: usize = 64 * 1024;
pub(super) const MAX_CONTAINER_LOG_TAIL_LINES: usize = 500;

// ============================================================================
// 1. Strict Identifier & Anti-Injection Validators
// ============================================================================

/// Validate a Flatpak reverse-DNS application ID (`^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)+$`),
/// rejecting leading `-` (CLI flag injection), empty segments, whitespace, and shell characters.
pub fn validate_flatpak_app_id(app_id: &str) -> Result<&str, SystemOpsError> {
    if app_id.is_empty() || app_id.len() > 255 || app_id.trim() != app_id {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': must be 1..=255 chars without surrounding whitespace"
        )));
    }
    if app_id.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': must not start with '-'"
        )));
    }
    let mut segment_count = 0usize;
    for seg in app_id.split('.') {
        segment_count += 1;
        if seg.is_empty()
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Flatpak app ID '{app_id}': forbidden character or empty segment"
            )));
        }
    }
    if segment_count < 2 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': expected reverse-DNS identifier with at least two dot-separated segments"
        )));
    }
    Ok(app_id)
}

/// Validate a Docker / Podman container ID or name (`^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$`).
pub fn validate_container_id_or_name(id_or_name: &str) -> Result<&str, SystemOpsError> {
    if id_or_name.is_empty() || id_or_name.len() > 128 || id_or_name.trim() != id_or_name {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': length must be 1..=128"
        )));
    }
    let mut chars = id_or_name.chars();
    let Some(first) = chars.next() else {
        return Err(SystemOpsError::Validation(
            "container identifier must not be empty".into(),
        ));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': must start with an ASCII letter or digit"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': forbidden character"
        )));
    }
    Ok(id_or_name)
}

/// Validate an Android package name (`^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)+$`),
/// rejecting leading `-`, path separators, whitespace, and shell metacharacters.
pub fn validate_android_package_name(package_name: &str) -> Result<&str, SystemOpsError> {
    if package_name.is_empty() || package_name.len() > 255 || package_name.trim() != package_name {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': length must be 1..=255"
        )));
    }
    if package_name.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': must not start with '-'"
        )));
    }
    let parts: Vec<&str> = package_name.split('.').collect();
    if parts.len() < 2 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': expected reverse-DNS package name"
        )));
    }
    for (idx, seg) in parts.iter().enumerate() {
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            return Err(SystemOpsError::Validation(format!(
                "invalid Android package name '{package_name}': empty package segment"
            )));
        };
        let valid_first = if idx == 0 {
            first.is_ascii_alphabetic()
        } else {
            first.is_ascii_alphabetic() || first == '_'
        };
        if !valid_first || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(SystemOpsError::Validation(format!(
                "invalid Android package name '{package_name}': invalid identifier segment '{seg}'"
            )));
        }
    }
    Ok(package_name)
}

// ============================================================================
// 2. Shared Subprocess & Sanitization Helpers
// ============================================================================

pub(super) struct CapturedOutput {
    pub(super) success: bool,
    pub(super) code: i32,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

fn scope_for_program(program: &str) -> SessionEnvScope {
    match program {
        "flatpak" | "podman" | "waydroid" => SessionEnvScope::UserBus,
        _ => SessionEnvScope::Minimal,
    }
}

pub(super) async fn run_cmd_captured(
    program: &str,
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<CapturedOutput, SystemOpsError> {
    let mut cmd = sanitized_tokio_command(program, scope_for_program(program))?;
    cmd.args(args);

    // Bound stdout/stderr at 4 MiB per stream while draining surplus bytes so children never stall
    // on full pipes or exhaust memory; `run_command_output_bounded_async` also enforces
    // `Stdio::null()`, `kill_on_drop(true)`, and bounded timeout reaping.
    let out = crate::polkit::run_command_output_bounded_async(
        cmd,
        timeout,
        4 * 1024 * 1024,
        label,
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut {
            timeout_secs,
            label,
        } => SystemOpsError::CommandFailed(format!(
            "timed out after {timeout_secs}s while running {label}"
        )),
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    Ok(CapturedOutput {
        success: out.status.success(),
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

pub(super) fn is_polkit_auth_denial(code: i32, stderr: &str) -> bool {
    if matches!(code, 126 | 127) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("authentication failed")
        || lower.contains("not authorized")
        || lower.contains("dismissed")
        || lower.contains("interactive authentication required")
}

/// Strip ANSI CSI/OSC/DCS/APC/PM/SOS escape sequences, canonical 17-char Unicode Bidi format
/// controls, and unsafe control characters while preserving `\n` and `\t`.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for seq_ch in chars.by_ref() {
                        if ('@'..='~').contains(&seq_ch) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '^' | '_' | 'X') => {
                    chars.next();
                    while let Some(seq_ch) = chars.next() {
                        if seq_ch == '\x07' || (seq_ch == '\x1b' && chars.peek() == Some(&'\\')) {
                            if seq_ch == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch == '\r' {
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Sanitize untrusted single-line metadata (strips ANSI escapes, 17-char Bidi, and control chars;
/// collapses all Unicode whitespace including `\t`/`\n`/`\r`/`\x0B`/`\x0C`/`\u{0085}` to single
/// spaces *before* non-whitespace control stripping so adjacent tokens never fuse).
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    // `sanitize_terminal_text` drops control-class whitespace (VT, FF, NEL); normalize those to
    // ASCII spaces first so ANSI/Bidi stripping still runs without fusing adjacent words.
    let pre_normalized: Cow<'_, str> = if raw.contains(['\x0B', '\x0C', '\u{0085}']) {
        Cow::Owned(raw.replace(['\x0B', '\x0C', '\u{0085}'], " "))
    } else {
        Cow::Borrowed(raw)
    };
    let stripped = sanitize_terminal_text(&pre_normalized);
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in stripped.chars() {
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_format_char(ch) {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn executable_in_search_path(bin: &str, search_path: Option<&OsStr>) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

pub(super) fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub use_systemd_scope: bool,
}

pub(super) fn build_scoped_launch_spec(
    target_prog: &str,
    target_args: Vec<String>,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> DetachedLaunchSpec {
    let use_systemd_scope =
        user_systemd_active && executable_in_search_path("systemd-run", search_path);
    if use_systemd_scope {
        // Isolate spawned apps into `app.slice` so restarting `niridesk-studio` or `niridesk-shell`
        // never tears down user applications or mixes their cgroup memory accounting.
        let mut args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            target_prog.to_string(),
        ];
        args.extend(target_args);
        DetachedLaunchSpec {
            program: "systemd-run".to_string(),
            args,
            use_systemd_scope: true,
        }
    } else {
        DetachedLaunchSpec {
            program: target_prog.to_string(),
            args: target_args,
            use_systemd_scope: false,
        }
    }
}

pub(super) fn spawn_detached_with_reaper(spec: &DetachedLaunchSpec) -> Result<u32, SystemOpsError> {
    let mut cmd = sanitized_std_command(&spec.program, SessionEnvScope::WaylandSession)?;
    cmd.args(&spec.args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // SAFETY: `setsid()` is async-signal-safe with zero heap allocation in post-fork `pre_exec`.
    unsafe {
        cmd.pre_exec(|| {
            let _ = libc::setsid();
            Ok(())
        });
    }

    // Spawn via `std::process::Command` so main-loop / blocking callers never trigger
    // `tokio::process` `pidfd_reaper` drop panics outside a reactor.
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name(format!("reap-fc-{pid}"))
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}
