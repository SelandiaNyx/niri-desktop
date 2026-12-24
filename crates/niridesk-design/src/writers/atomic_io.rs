//! Symlink-safe atomic file writer, managed appearance block merger, and string escaping
//! primitives shared across all cross-ecosystem theme writers.
//!
//! - **What this file owns**:
//!   - `DesignWriteError` (`Io`, `SymlinkRejected`, `InvalidScale`).
//!   - Pre-flight symlink rejection (`reject_if_symlink_target`, `read_existing_non_symlink`) and
//!     crash-safe `fsync` + `rename` writer (`atomic_write_text`) using process-unique temp names.
//!   - Non-destructive managed block helpers (`MANAGED_BEGIN`, `MANAGED_END`, `strip_managed_block`,
//!     `upsert_managed_block`) for user-shared files such as `mpv.conf` and `osc.conf`.
//!   - Strict escaping/sanitization helpers (`escape_quoted_string`, `sanitize_ini_unquoted`,
//!     `sanitize_comment_token`, `escape_lua_string`) and XDG config home lookup (`live_user_config_home`).
//! - **Explicitly does NOT own**: Any application-specific theme templates, `ThemeTargetPaths`
//!   layout, or multi-file orchestration (`mod.rs`).
//! - **Symlink-safety & atomic-write boundary**: Opens existing targets once with
//!   `O_NOFOLLOW | O_NONBLOCK` and checks `fstat` (`file.metadata()`) on the open descriptor with a
//!   2 MiB ceiling (zero TOCTOU / FIFO-block / OOM window); writes temp files with `O_CREAT | O_EXCL | O_NOFOLLOW`
//!   and mode `0o644`, calls `sync_all()` before `rename`, and cleans up temporary files on error.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use thiserror::Error;

/// Outcome of running a short-lived optional desktop helper via [`run_command_status_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedCommandOutcome {
    Exited(ExitStatus),
    NotFound,
    TimedOut,
    IoError,
}

/// Spawn `cmd` with null stdio and wait up to `timeout` using adaptive polling; kills and reaps
/// the child on expiry so hung external daemons (e.g. `dconf-service`) can never stall theme sync.
pub(crate) fn run_command_status_bounded(
    cmd: &mut Command,
    timeout: Duration,
) -> BoundedCommandOutcome {
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return BoundedCommandOutcome::NotFound;
        }
        Err(_) => return BoundedCommandOutcome::IoError,
    };

    let deadline = Instant::now() + timeout;
    let mut step_ms = 2_u64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return BoundedCommandOutcome::Exited(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return BoundedCommandOutcome::TimedOut;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(step_ms).min(rem));
                step_ms = match step_ms {
                    2 => 5,
                    _ => 10,
                };
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return BoundedCommandOutcome::IoError;
            }
        }
    }
}

struct FlagResetGuard(&'static AtomicBool);

impl Drop for FlagResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Spawn a short-lived helper command at most once concurrently (`in_flight` guard) with a hard
/// wall-clock timeout and kill/reap on expiry. Returns `false` if already running (coalesced) or
/// if spawning the worker thread fails.
pub(crate) fn spawn_single_flight_bounded(
    in_flight: &'static AtomicBool,
    thread_name: &'static str,
    program: String,
    args: &'static [&'static str],
    timeout: Duration,
) -> bool {
    if in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name(thread_name.to_string())
        .spawn(move || {
            let _guard = FlagResetGuard(in_flight);
            let mut cmd = Command::new(&program);
            cmd.args(args);
            let _ = run_command_status_bounded(&mut cmd, timeout);
        });
    if spawned.is_err() {
        in_flight.store(false, Ordering::Release);
        return false;
    }
    true
}

/// Monotonic per-process sequence ensuring concurrent theme writes never collide on `.tmp-*` paths.
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) const MANAGED_BEGIN: &str = "# >>> niridesk-design (managed appearance block) >>>";
pub(crate) const MANAGED_END: &str = "# <<< niridesk-design <<<";

/// Error returned when rendering or atomically writing cross-application theme configurations.
#[derive(Debug, Error)]
pub enum DesignWriteError {
    #[error("I/O error writing theme file '{path}': {source}")]
    Io { path: PathBuf, source: io::Error },

    #[error("refusing to write through symlinked theme path '{0}'")]
    SymlinkRejected(PathBuf),

    #[error("invalid output scale {0} (expected finite 0.5..=4.0)")]
    InvalidScale(f64),
}

/// Escape `raw` for double-quoted TOML, INI, or `mpv.conf` string values.
pub(crate) fn escape_quoted_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// Strip structural INI delimiters (`\n`, `\r`, `,`, `=`) from unquoted INI tokens.
pub(crate) fn sanitize_ini_unquoted(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\n' && c != '\r' && c != ',' && c != '=')
        .collect()
}

/// Strip line breaks and control characters so header comments stay strictly single-line.
pub(crate) fn sanitize_comment_token(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\n' && c != '\r' && !c.is_control())
        .collect()
}

/// Escape `raw` for double-quoted Lua string literals (`niridesk_palette.lua`).
pub(crate) fn escape_lua_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Remove any existing managed appearance block from `source` while preserving user settings.
pub(crate) fn strip_managed_block(source: &str) -> String {
    let raw_lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::with_capacity(raw_lines.len());
    let mut i = 0;
    while i < raw_lines.len() {
        let line = raw_lines[i];
        if line.trim() == MANAGED_BEGIN {
            if let Some(rel_end) = raw_lines[i + 1..]
                .iter()
                .position(|l| l.trim() == MANAGED_END)
            {
                i += rel_end + 2;
                continue;
            }
            // Unclosed MANAGED_BEGIN marker: drop only the orphaned marker line so user
            // settings that follow it are never lost.
            i += 1;
            continue;
        }
        out.push(line);
        i += 1;
    }
    let joined = out.join("\n").trim_start_matches('\n').to_string();
    if joined.is_empty() {
        String::new()
    } else if joined.ends_with('\n') {
        joined
    } else {
        format!("{joined}\n")
    }
}

/// Prepend or replace the managed appearance block while keeping user-defined lines intact.
pub(crate) fn upsert_managed_block(existing: Option<&str>, managed_block: &str) -> String {
    let Some(src) = existing else {
        return managed_block.to_string();
    };
    let remainder = strip_managed_block(src);
    if remainder.is_empty() {
        managed_block.to_string()
    } else {
        format!("{managed_block}\n{remainder}")
    }
}

/// Resolve the active user's `$XDG_CONFIG_HOME` (falling back to `$HOME/.config`).
pub(crate) fn live_user_config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// Safety ceiling for managed theme and cross-app config files read for merging/rollback (2 MiB).
const MAX_THEME_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Read raw bytes from an existing regular file without following symlinks or blocking on FIFOs.
///
/// Opens once with `O_NOFOLLOW | O_NONBLOCK` and verifies `fstat` on the open descriptor so there
/// is zero TOCTOU window between metadata checks and reading. Returns `Ok(None)` if absent or
/// non-regular (e.g. directory/FIFO).
pub(crate) fn read_existing_non_symlink_bytes(
    path: &Path,
) -> Result<Option<Vec<u8>>, DesignWriteError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(DesignWriteError::SymlinkRejected(path.to_path_buf()));
        }
        Err(source) => {
            return Err(DesignWriteError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let meta = file.metadata().map_err(|source| DesignWriteError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > MAX_THEME_FILE_BYTES as u64 {
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("theme file exceeds {MAX_THEME_FILE_BYTES} byte safety limit"),
            ),
        });
    }

    let cap = usize::try_from(meta.len())
        .unwrap_or(MAX_THEME_FILE_BYTES)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((MAX_THEME_FILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|source| DesignWriteError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if buf.len() > MAX_THEME_FILE_BYTES {
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("theme file exceeds {MAX_THEME_FILE_BYTES} byte safety limit"),
            ),
        });
    }
    Ok(Some(buf))
}

/// Read an existing regular UTF-8 file without following symlinks; returns `Ok(None)` if absent.
pub(crate) fn read_existing_non_symlink(path: &Path) -> Result<Option<String>, DesignWriteError> {
    let Some(bytes) = read_existing_non_symlink_bytes(path)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|err| DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidData, err),
        })
}

/// Reject writing if `path` itself or its immediate parent directory is a symbolic link, OR if
/// any higher ancestor directory is a symbolic link NOT owned by the current effective UID.
///
/// Allowing UID-owned higher ancestor symlinks preserves legitimate dotfiles/Stow/repo layouts
/// (e.g. `~/.config/niri -> ~/.../niri`) while still blocking leaf/parent swaps and foreign-UID
/// symlink traversal attacks.
pub(crate) fn reject_if_symlink_target(path: &Path) -> Result<(), DesignWriteError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(DesignWriteError::SymlinkRejected(path.to_path_buf()));
    }
    let parent = path.parent().ok_or_else(|| DesignWriteError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"),
    })?;
    if let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(DesignWriteError::SymlinkRejected(parent.to_path_buf()));
    }
    use std::os::unix::fs::MetadataExt;
    let current_uid = fs::metadata("/proc/self").ok().map(|m| m.uid());
    let mut cursor = parent;
    while let Some(next) = cursor.parent() {
        if next == cursor || next.as_os_str().is_empty() {
            break;
        }
        cursor = next;
        if let Ok(ameta) = fs::symlink_metadata(cursor)
            && ameta.file_type().is_symlink()
            && current_uid.is_none_or(|uid| ameta.uid() != uid)
        {
            return Err(DesignWriteError::SymlinkRejected(cursor.to_path_buf()));
        }
    }
    Ok(())
}

/// Atomically write UTF-8 `content` to `path` via exclusive temp file (`O_CREAT|O_EXCL`) +
/// file `fsync` + `rename` + best-effort parent directory `fsync`.
pub(crate) fn atomic_write_text(path: &Path, content: &str) -> Result<(), DesignWriteError> {
    reject_if_symlink_target(path)?;
    let parent = path.parent().ok_or_else(|| DesignWriteError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"),
    })?;
    fs::create_dir_all(parent).map_err(|source| DesignWriteError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    reject_if_symlink_target(path)?;

    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("theme");
    let mut tmp_path = PathBuf::new();
    let mut file_opt = None;
    let mut last_err = None;
    for _ in 0..32 {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.tmp-{}-{seq}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = candidate;
                file_opt = Some(f);
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(source) => {
                return Err(DesignWriteError::Io {
                    path: candidate,
                    source,
                });
            }
        }
    }
    let Some(mut file) = file_opt else {
        return Err(DesignWriteError::Io {
            path: parent.to_path_buf(),
            source: last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::AlreadyExists, "failed to allocate temp file")
            }),
        });
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DesignWriteError::Io {
            path: tmp_path,
            source,
        });
    }
    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_managed_block_preserves_user_lines_when_end_marker_is_missing() {
        let corrupted = format!("{MANAGED_BEGIN}\nosd-font=\"Old\"\nhwdec=vaapi\nvo=gpu-next\n");
        let stripped = strip_managed_block(&corrupted);
        assert!(stripped.contains("hwdec=vaapi"));
        assert!(stripped.contains("vo=gpu-next"));
        assert!(!stripped.contains(MANAGED_BEGIN));
    }

    #[test]
    fn atomic_write_text_and_symlink_rejection_protect_files_and_parents() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-atomic-io-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let nested = sandbox.join("a/b/theme.conf");
        atomic_write_text(&nested, "hello = true\n").expect("atomic write succeeds");
        assert_eq!(
            read_existing_non_symlink(&nested).unwrap().as_deref(),
            Some("hello = true\n")
        );

        let missing = sandbox.join("missing.conf");
        assert_eq!(read_existing_non_symlink(&missing).unwrap(), None);

        let file_link = sandbox.join("file-link.conf");
        std::os::unix::fs::symlink(&nested, &file_link).unwrap();
        assert!(matches!(
            read_existing_non_symlink(&file_link),
            Err(DesignWriteError::SymlinkRejected(_))
        ));
        assert!(matches!(
            atomic_write_text(&file_link, "x"),
            Err(DesignWriteError::SymlinkRejected(_))
        ));

        let dir_link = sandbox.join("dir-link");
        std::os::unix::fs::symlink(sandbox.join("a"), &dir_link).unwrap();
        // Immediate parent symlink is still rejected.
        assert!(matches!(
            atomic_write_text(&dir_link.join("child.conf"), "x"),
            Err(DesignWriteError::SymlinkRejected(_))
        ));
        // Higher UID-owned ancestor symlink (e.g. `~/.config/niri -> <repo>/niri`) MUST succeed
        // when the immediate parent dir (`b`) and target leaf (`theme.kdl`) are real entries.
        let ancestor_target = dir_link.join("b/via-ancestor.conf");
        atomic_write_text(&ancestor_target, "ok = true\n")
            .expect("UID-owned ancestor symlink must be permitted for Stow/repo dotfiles");
        assert_eq!(
            read_existing_non_symlink(&ancestor_target)
                .unwrap()
                .as_deref(),
            Some("ok = true\n")
        );

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn escaping_and_managed_block_upsert_preserve_user_content() {
        assert_eq!(
            escape_lua_string("a\"b\\c\n\r\t\x07\x7f"),
            r#"a\"b\\c\n\r\t\007\127"#
        );
        assert_eq!(sanitize_comment_token("id\n\r\x00ok"), "idok");

        let block_v1 = format!("{MANAGED_BEGIN}\nkey=1\n{MANAGED_END}\n");
        let block_v2 = format!("{MANAGED_BEGIN}\nkey=2\n{MANAGED_END}\n");
        let merged = upsert_managed_block(Some("user_opt=yes\n"), &block_v1);
        let updated = upsert_managed_block(Some(&merged), &block_v2);
        assert!(updated.contains("key=2"));
        assert!(!updated.contains("key=1"));
        assert!(updated.contains("user_opt=yes"));
    }

    #[test]
    fn bounded_command_returns_not_found_for_missing_binary() {
        let mut cmd = Command::new("niridesk-definitely-nonexistent-helper-xyz");
        assert_eq!(
            run_command_status_bounded(&mut cmd, Duration::from_millis(200)),
            BoundedCommandOutcome::NotFound
        );
    }

    #[test]
    fn bounded_command_returns_exited_for_fast_true() {
        let mut cmd = Command::new("true");
        match run_command_status_bounded(&mut cmd, Duration::from_secs(2)) {
            BoundedCommandOutcome::Exited(status) => assert!(status.success()),
            other => panic!("expected Exited(success), got {other:?}"),
        }
    }

    #[test]
    fn bounded_command_kills_and_times_out_slow_child() {
        let start = Instant::now();
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        assert_eq!(
            run_command_status_bounded(&mut cmd, Duration::from_millis(50)),
            BoundedCommandOutcome::TimedOut
        );
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "timed-out child must be killed and reaped promptly"
        );
    }

    #[test]
    fn read_existing_non_symlink_rejects_oversized_and_ignores_directories() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-atomic-io-bounds-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&sandbox).unwrap();
        assert_eq!(read_existing_non_symlink(&sandbox).unwrap(), None);

        let oversized = sandbox.join("huge.conf");
        fs::write(&oversized, vec![b'a'; MAX_THEME_FILE_BYTES + 1]).unwrap();
        match read_existing_non_symlink(&oversized) {
            Err(DesignWriteError::Io { source, .. }) => {
                assert_eq!(source.kind(), io::ErrorKind::InvalidData);
            }
            other => panic!("expected InvalidData for oversized file, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn spawn_single_flight_bounded_coalesces_concurrent_calls_and_releases_after_timeout() {
        static TEST_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

        let first = spawn_single_flight_bounded(
            &TEST_IN_FLIGHT,
            "niridesk-sf-test",
            "sleep".to_string(),
            &["5"],
            Duration::from_millis(120),
        );
        assert!(first, "initial invocation must spawn");

        let second = spawn_single_flight_bounded(
            &TEST_IN_FLIGHT,
            "niridesk-sf-test",
            "sleep".to_string(),
            &["5"],
            Duration::from_millis(120),
        );
        assert!(!second, "concurrent invocation must coalesce while in flight");

        let wait_start = Instant::now();
        while TEST_IN_FLIGHT.load(Ordering::Acquire)
            && wait_start.elapsed() < Duration::from_millis(1500)
        {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            !TEST_IN_FLIGHT.load(Ordering::Acquire),
            "in-flight flag must reset after timed-out child is reaped"
        );

        let third = spawn_single_flight_bounded(
            &TEST_IN_FLIGHT,
            "niridesk-sf-test",
            "true".to_string(),
            &[],
            Duration::from_millis(500),
        );
        assert!(third, "flag must accept a new invocation after completion");
        let wait_start = Instant::now();
        while TEST_IN_FLIGHT.load(Ordering::Acquire)
            && wait_start.elapsed() < Duration::from_millis(1000)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!TEST_IN_FLIGHT.load(Ordering::Acquire));
    }
}
