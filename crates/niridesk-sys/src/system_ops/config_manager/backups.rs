//! Backup creation/pruning, Polkit staging files, and `/etc` path safety guards for `config_manager`.
//!
//! - **Managed paths**: `$XDG_STATE_HOME/niridesk/config-backups/<spec_id>/` and `0o700` staged Polkit temp files.
//! - **Explicitly does NOT touch**: Config catalog definitions (`catalog/`) or syntax parsers (`validators/`).
//! - **Safety invariants**: Rejects symlinked private dirs, symlinked targets, and sensitive auth paths.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::{ConfigBackupMeta, MAX_CONFIG_BACKUPS_PER_SPEC, SystemOpsError};
use crate::system_ops::current_unix_ms;

pub(super) const MAX_BACKUP_DIR_SCAN_ITEMS: usize = 1024;
const MAX_BACKUP_SPEC_DIR_CHARS: usize = 128;

pub struct StagedPolkitFile {
    stage_dir: PathBuf,
    pub(crate) file_path: PathBuf,
}

impl Drop for StagedPolkitFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.stage_dir);
    }
}

pub fn write_staged_polkit_file(content: &[u8]) -> Result<StagedPolkitFile, SystemOpsError> {
    static POLKIT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = crate::fs_safe::private_runtime_or_temp_dir("polkit-stage")?;
    let pid = std::process::id();
    let ts_ms = current_unix_ms();

    for _ in 0..32 {
        let seq = POLKIT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_dir = base.join(format!("niridesk-polkit-stage-{pid}-{ts_ms}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&stage_dir) {
            Ok(()) => {
                let file_path = stage_dir.join("payload.conf");
                let mut f = match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&file_path)
                {
                    Ok(file) => file,
                    Err(e) => {
                        let _ = fs::remove_dir_all(&stage_dir);
                        return Err(SystemOpsError::Io(e));
                    }
                };
                if let Err(e) = f.write_all(content).and_then(|()| f.sync_all()) {
                    let _ = fs::remove_dir_all(&stage_dir);
                    return Err(SystemOpsError::Io(e));
                }
                return Ok(StagedPolkitFile {
                    stage_dir,
                    file_path,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }
    Err(SystemOpsError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique Polkit staging dir attempts",
    )))
}

pub fn create_config_backup_bytes(
    backups_root: &Path,
    spec_id: &str,
    old_bytes: &[u8],
) -> Result<ConfigBackupMeta, SystemOpsError> {
    crate::fs_safe::ensure_owned_private_dir(backups_root)?;
    let spec_dir = backups_root.join(sanitize_backup_dir_name(spec_id));
    crate::fs_safe::ensure_owned_private_dir(&spec_dir)?;
    let dir =
        crate::fs_safe::transaction::Directory::open(&spec_dir, crate::fs_safe::effective_uid())?;
    dir.require_private()?;
    let lock = dir.lock()?;
    let start = current_unix_ms();
    // A bounded search plus RENAME_NOREPLACE prevents two callers from
    // publishing different snapshots with the same timestamp.
    let backup_ts=(0..MAX_BACKUP_DIR_SCAN_ITEMS as u64)
        .map(|offset|start.saturating_add(offset))
        .find(|ts|matches!(fs::symlink_metadata(spec_dir.join(format!("{ts}.bak"))),Err(e) if e.kind()==std::io::ErrorKind::NotFound))
        .ok_or_else(||std::io::Error::from(std::io::ErrorKind::AlreadyExists))?;
    let backup_id = format!("{backup_ts}.bak");
    let backup_path = spec_dir.join(&backup_id);
    lock.replace(
        backup_id.as_ref(),
        old_bytes.len(),
        None,
        Some((old_bytes, 0o600)),
        |_| Ok(()),
    )?;
    prune_old_backups(&spec_dir, MAX_CONFIG_BACKUPS_PER_SPEC);
    Ok(ConfigBackupMeta {
        backup_id,
        spec_id: spec_id.to_string(),
        created_at_ms: backup_ts,
        backup_path,
        byte_len: old_bytes.len() as u64,
    })
}

pub(crate) async fn run_pkexec_args(args: &[String]) -> Result<(), SystemOpsError> {
    crate::polkit::run_pkexec_strict_async(
        args,
        Duration::from_secs(90),
        "privileged system configuration update",
    )
    .await
    .map(|_| ())
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged system configuration update".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => SystemOpsError::PermissionDenied(msg),
        other => SystemOpsError::CommandFailed(other.to_string()),
    })
}

pub fn is_sensitive_etc_path(path: &Path) -> bool {
    let sensitive_dirs = [
        "sudoers.d",
        "polkit-1",
        "pam.d",
        "security",
        "sshd_config.d",
        "gnupg",
        "cryptsetup-keys.d",
        "credstore",
        "credstore.encrypted",
    ];
    let sensitive_names = [
        "shadow",
        "shadow-",
        "gshadow",
        "gshadow-",
        "opasswd",
        "passwd",
        "passwd-",
        "group",
        "group-",
        "sudoers",
        "doas.conf",
        "ld.so.preload",
        "master.passwd",
        "crypttab",
        "subuid",
        "subgid",
        "sshd_config",
        "fstab",
        "nsswitch.conf",
        "shells",
        "locale.gen",
        "machine-id",
    ];
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    for (idx, s) in components.iter().enumerate() {
        if sensitive_dirs.contains(&s.as_str()) || sensitive_names.contains(&s.as_str()) {
            return true;
        }
        // Block `/etc/systemd/system` units/drop-ins from generic automated `.pacnew` overwrites.
        if s == "systemd" && components.get(idx + 1).is_some_and(|next| next == "system") {
            return true;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        let base_no_pac = lower
            .strip_suffix(".pacnew")
            .or_else(|| lower.strip_suffix(".pacsave"))
            .unwrap_or(&lower);
        if sensitive_names.contains(&base_no_pac)
            || base_no_pac.starts_with("ssh_host_")
            || base_no_pac.starts_with("id_rsa")
            || base_no_pac.starts_with("id_ed25519")
            || base_no_pac.starts_with("id_ecdsa")
            || base_no_pac.starts_with("id_dsa")
            || base_no_pac.ends_with(".key")
            || base_no_pac.ends_with(".pem")
            || base_no_pac.ends_with(".p12")
            || base_no_pac.ends_with(".pfx")
            || base_no_pac.ends_with(".jks")
            || base_no_pac.contains("wpa_supplicant")
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_safe_etc_dropin_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

pub(crate) fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

pub(super) fn sanitize_backup_dir_name(spec_id: &str) -> String {
    let cleaned: String = spec_id
        .chars()
        .take(MAX_BACKUP_SPEC_DIR_CHARS)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "_empty".to_string()
    } else {
        cleaned
    }
}

pub(super) fn prune_old_backups(spec_dir: &Path, keep: usize) {
    let Ok(dir_meta) = fs::symlink_metadata(spec_dir) else {
        return;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(spec_dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .take(MAX_BACKUP_DIR_SCAN_ITEMS)
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().and_then(|e| e.to_str()) == Some("bak")
                && fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
        })
        .filter_map(|p| {
            let ts = p.file_stem()?.to_str()?.parse::<u64>().ok()?;
            (p.file_name()?.to_str()? == format!("{ts}.bak")).then_some((ts, p))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if files.len() > keep {
        for (_, old) in &files[..files.len() - keep] {
            let _ = fs::remove_file(old);
        }
    }
}
