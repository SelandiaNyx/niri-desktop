//! Trusted host identity resolution (`getpwuid_r`, `$HOME`, `/proc/sys/kernel/hostname`) for
//! `doctor::redact`.

use std::env;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_PROC_HOSTNAME_BYTES: u64 = 4 * 1024;

/// Host identity tokens dynamically resolved for deterministic PII redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionContext {
    pub username: Option<String>,
    pub home_dir: Option<String>,
    pub hostname: Option<String>,
}

impl RedactionContext {
    /// Build a redaction context from the live host (`getpwuid_r`, `HOME`, `/proc/sys/kernel/hostname`).
    pub fn from_host() -> Self {
        let (pw_user, pw_home) = resolve_trusted_passwd_entry();
        let username = pw_user
            .or_else(|| env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.trim().is_empty()))
            .map(|s| s.trim().to_string());
        let home_dir = env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or(pw_home)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        let hostname = read_proc_file_bounded(
            Path::new("/proc/sys/kernel/hostname"),
            MAX_PROC_HOSTNAME_BYTES,
        )
        .and_then(|s| normalize_hostname(&s));
        Self {
            username,
            home_dir,
            hostname,
        }
    }
}

fn resolve_trusted_passwd_entry() -> (Option<String>, Option<String>) {
    let Ok(account) = niridesk_fs::lookup_user_passwd(niridesk_fs::real_uid()) else {
        return (None, None);
    };
    (Some(account.username), Some(account.home_dir.to_string_lossy().into_owned()))
}

fn read_proc_file_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn normalize_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 3
        && !trimmed.eq_ignore_ascii_case("localhost")
        && !trimmed.eq_ignore_ascii_case("archlinux")
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PROC_HOSTNAME_BYTES, normalize_hostname, read_proc_file_bounded};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempFile(PathBuf);
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn temp_path(tag: &str) -> TempFile {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        TempFile(std::env::temp_dir().join(format!(
            "nd-redact-ctx-{}-{tag}-{id}",
            std::process::id()
        )))
    }

    #[test]
    fn read_proc_file_bounded_enforces_limit_utf8_and_reads_proc_hostname() {
        let ok = temp_path("exact");
        assert!(fs::write(&ok.0, b"node-1\n").is_ok());
        assert_eq!(read_proc_file_bounded(&ok.0, 7).as_deref(), Some("node-1\n"));

        let over = temp_path("over");
        assert!(fs::write(&over.0, b"node-12\n").is_ok());
        assert_eq!(read_proc_file_bounded(&over.0, 7), None);

        let bad_utf8 = temp_path("utf8");
        assert!(fs::write(&bad_utf8.0, [0x80, 0xff]).is_ok());
        assert_eq!(read_proc_file_bounded(&bad_utf8.0, 16), None);

        let hostname_path = Path::new("/proc/sys/kernel/hostname");
        if hostname_path.exists() {
            let raw = read_proc_file_bounded(hostname_path, MAX_PROC_HOSTNAME_BYTES);
            assert!(raw.as_deref().is_some_and(|s| !s.trim().is_empty()));
        }
    }

    #[test]
    fn normalize_hostname_trims_and_filters_generic_defaults() {
        assert_eq!(normalize_hostname("  workstation-01 \n").as_deref(), Some("workstation-01"));
        assert_eq!(normalize_hostname("ab\n"), None);
        assert_eq!(normalize_hostname("LocalHost\n"), None);
        assert_eq!(normalize_hostname("ARCHLINUX\n"), None);
    }
}
