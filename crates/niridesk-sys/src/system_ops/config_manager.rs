//! Categorized user & system configuration file manager (`ConfigFilesManager`) providing
//! dynamic config discovery, pure-Rust LCS unified diff preview, syntax validation (`niri validate -c`,
//! JSON, TOML/INI), timestamped backup/prune/one-click undo, and Polkit-staged `/etc` writes.
//!
//! - **Managed paths & APIs**: Niri modular KDL tree (`config.kdl`, `conf/*.kdl`, including isolated
//!   `conf/render-guard.kdl`, `conf/custom-binds.kdl`, and `conf/custom-window-rules.kdl`), desktop
//!   user dotfiles (`$XDG_CONFIG_HOME/*`, `~/.bashrc`, isolated `environment.d/60-niridesk-proxy.conf`,
//!   `environment.d/61-niridesk-user-env.conf`, `pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`),
//!   `/etc/{pacman,makepkg,mkinitcpio}.conf`, `/etc/sysctl.d/*.conf`, `/etc/tmpfiles.d/*.conf`,
//!   `/etc/modules-load.d/99-niridesk-studio.conf`, `/etc/modprobe.d/*.conf` (including isolated
//!   `99-niridesk-blacklist.conf`), `/etc/udev/rules.d/*.rules`, `/etc/fstab` (read-only guard);
//!   backups in `$XDG_STATE_HOME/niridesk/config-backups/<spec_id>/`; `pkexec install -Dm0644`.
//! - **Explicitly does NOT touch**: Sensitive credential/identity targets (`shadow`, `passwd`,
//!   `sudoers.d`, `polkit-1`, SSH host/private keys, `wpa_supplicant`) or unapproved arbitrary paths.
//! - **Fault-isolation & safety boundaries**: Rejects symlinks escaping `/etc`, symlinked isolated
//!   drop-ins/parent dirs, NUL bytes, and oversized payloads (`> 512 KiB`); preserves `0600` mode for
//!   proxy/session-env drop-ins; stages KDL validation in isolated `0700` temp trees so invalid
//!   edits never overwrite live configs; exposes `pub(crate)` Polkit & drop-in validation primitives
//!   for sibling modules.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::arch_maintenance::{validate_blacklist_module_name, validate_kernel_module_name};
use crate::arch_mirrors_bundle::{
    USER_ENV_DROPIN_REL_PATH, validate_env_value, validate_posix_env_key,
};
use crate::audio_profiles::PIPEWIRE_ECHO_CANCEL_REL;
use crate::db::state_root_dir;
use crate::net_advanced::{PROXY_DROPIN_REL_PATH, validate_no_proxy_list, validate_proxy_url};
use crate::niri::{default_niri_config_path, validate_niri_config};

use super::{
    SystemOpsError, atomic_write_file, command_in_path, copy_kdl_tree, create_unique_stage_dir,
    current_unix_ms,
};

const MAX_CONFIG_BACKUPS_PER_SPEC: usize = 10;
const MAX_CONFIG_FILE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    NiriModules,
    DesktopApps,
    ReadOnlySystemEtc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSyntaxKind {
    Kdl,
    Json,
    IniOrConf,
    Toml,
    PlainText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCatalogEntry {
    pub id: String,
    pub category: ConfigCategory,
    pub syntax: ConfigSyntaxKind,
    pub path: PathBuf,
    pub read_only: bool,
    #[serde(default)]
    pub requires_polkit: bool,
    pub exists: bool,
    pub title_zh: String,
    pub title_en: String,
    pub description_zh: String,
    pub description_en: String,
}

impl ConfigCatalogEntry {
    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.title_zh
        } else {
            &self.title_en
        }
    }

    pub fn description(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.description_zh
        } else {
            &self.description_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigBackupMeta {
    pub backup_id: String,
    pub spec_id: String,
    pub created_at_ms: u64,
    pub backup_path: PathBuf,
    pub byte_len: u64,
}

/// Pure-Rust LCS unified diff generator producing standard `--- a/<name>` / `+++ b/<name>` / `@@ ... @@` hunks.
pub fn generate_unified_diff(old_text: &str, new_text: &str, label: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    // Trim shared prefix and suffix so LCS matrix stays compact even on large configs.
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let a = &old_lines[prefix..old_end];
    let b = &new_lines[prefix..new_end];

    let mut out = format!("--- a/{label}\n+++ b/{label}\n");
    let ctx_start = prefix.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_lines.len());
    let new_ctx_end = (new_end + 2).min(new_lines.len());
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_ctx_end - ctx_start,
        ctx_start + 1,
        new_ctx_end - ctx_start
    ));

    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    if a.len().saturating_mul(b.len()) <= 250_000 {
        let rows = a.len() + 1;
        let cols = b.len() + 1;
        let mut dp = vec![0_u32; rows * cols];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * cols + j] = if a[i] == b[j] {
                    dp[(i + 1) * cols + j + 1] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + j + 1])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push(' ');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                out.push('-');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
            } else {
                out.push('+');
                out.push_str(b[j]);
                out.push('\n');
                j += 1;
            }
        }
        while i < a.len() {
            out.push('-');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
        }
        while j < b.len() {
            out.push('+');
            out.push_str(b[j]);
            out.push('\n');
            j += 1;
        }
    } else {
        const MAX_DIFF_FALLBACK_LINES: usize = 2_000;
        let cap_a = a.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &a[..cap_a] {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        if a.len() > cap_a {
            out.push_str(&format!(
                "-... ({} more removed lines truncated)\n",
                a.len() - cap_a
            ));
        }
        let cap_b = b.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &b[..cap_b] {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        if b.len() > cap_b {
            out.push_str(&format!(
                "+... ({} more added lines truncated)\n",
                b.len() - cap_b
            ));
        }
    }

    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

pub(crate) struct StagedPolkitFile {
    stage_dir: PathBuf,
    pub(crate) file_path: PathBuf,
}

impl Drop for StagedPolkitFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.stage_dir);
    }
}

pub(crate) const SPEC_ID_ZRAM: &str = "etc.zram";
pub(crate) const SPEC_ID_MODULES_LOAD: &str = "etc.modules_load_niridesk";
pub(crate) const SPEC_ID_MODPROBE_BLACKLIST: &str = "etc.modprobe_blacklist_niridesk";

fn is_trusted_private_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    meta.uid() == euid && (meta.mode() & 0o077) == 0
}

pub(crate) fn write_staged_polkit_file(content: &[u8]) -> Result<StagedPolkitFile, SystemOpsError> {
    static POLKIT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| is_trusted_private_dir(p))
        .unwrap_or_else(env::temp_dir);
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

pub(crate) fn create_config_backup_bytes(
    backups_root: &Path,
    spec_id: &str,
    old_bytes: &[u8],
) -> Result<ConfigBackupMeta, SystemOpsError> {
    let spec_dir = backups_root.join(sanitize_backup_dir_name(spec_id));
    fs::create_dir_all(&spec_dir)?;
    let mut backup_ts = current_unix_ms();
    while spec_dir.join(format!("{backup_ts}.bak")).exists() {
        backup_ts = backup_ts.saturating_add(1);
    }
    let backup_id = format!("{backup_ts}.bak");
    let backup_path = spec_dir.join(&backup_id);
    atomic_write_file(&backup_path, old_bytes, 0o600)?;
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
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })
}

pub(crate) fn is_sensitive_etc_path(path: &Path) -> bool {
    let sensitive_dirs = ["sudoers.d", "polkit-1", "pam.d", "security", "sshd_config.d"];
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
        if s == "systemd"
            && components
                .get(idx + 1)
                .is_some_and(|next| next == "system")
        {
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

fn is_safe_etc_dropin_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

pub(crate) fn validate_staged_polkit_file(staged_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(staged_path).map_err(SystemOpsError::Io)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must be a regular non-symlink file".into(),
        ));
    }
    if (meta.permissions().mode() & 0o777) != 0o600 {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must have strict 0600 permissions".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_ini_or_conf_text(text: &str) -> Result<(), SystemOpsError> {
    validate_toml_or_ini(text, false)
}

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas before `}` / `]`
/// from JSONC documents (such as Zed's `settings.json`) while strictly preserving string literals.
pub(crate) fn validate_jsonc_text(raw: &str) -> Result<(), SystemOpsError> {
    let bytes = raw.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            if !closed {
                return Err(SystemOpsError::Validation(
                    "unclosed block comment /* ... */ in JSONC configuration".into(),
                ));
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Second pass: drop trailing commas followed only by ASCII whitespace before `}` or `]`.
    let mut cleaned = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_string = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            cleaned.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            cleaned.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        cleaned.push(b);
        j += 1;
    }

    let clean_str = String::from_utf8(cleaned)
        .map_err(|_| SystemOpsError::Validation("JSONC configuration must be valid UTF-8".into()))?;
    serde_json::from_str::<Value>(&clean_str)?;
    Ok(())
}

fn unquote_environment_d_value(raw: &str) -> Result<String, SystemOpsError> {
    let t = raw.trim();
    if t.starts_with('"') {
        if t.len() < 2 || !t.ends_with('"') {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value".into(),
            ));
        }
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        let mut trailing_escape = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next_ch) = chars.next() {
                    out.push(next_ch);
                } else {
                    trailing_escape = true;
                }
            } else {
                out.push(ch);
            }
        }
        if trailing_escape {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value (trailing backslash)".into(),
            ));
        }
        return Ok(out);
    }
    if t.starts_with('\'') {
        if t.len() < 2 || !t.ends_with('\'') {
            return Err(SystemOpsError::Validation(
                "unclosed single-quoted environment value".into(),
            ));
        }
        return Ok(t[1..t.len() - 1].to_string());
    }
    if t.contains('"') || t.contains('\'') {
        return Err(SystemOpsError::Validation(
            "unexpected quote inside unquoted environment value".into(),
        ));
    }
    Ok(t.to_string())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf` syntax and proxy URLs.
pub(crate) fn validate_proxy_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "proxy config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        let key = k_raw.trim();
        if key.is_empty()
            || key.len() > 64
            || !(key.as_bytes()[0].is_ascii_alphabetic() || key.as_bytes()[0] == b'_')
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid proxy environment variable '{key}' on line {line_no}"
            )));
        }
        let unquoted = unquote_environment_d_value(v_raw)?;
        if unquoted.chars().any(char::is_control) {
            return Err(SystemOpsError::Validation(format!(
                "control characters are forbidden in proxy value on line {line_no}"
            )));
        }
        match key {
            "HTTP_PROXY" | "http_proxy" | "HTTPS_PROXY" | "https_proxy" | "ALL_PROXY"
            | "all_proxy" | "FTP_PROXY" | "ftp_proxy" => {
                validate_proxy_url(&unquoted)?;
            }
            "NO_PROXY" | "no_proxy" => {
                validate_no_proxy_list(&unquoted)?;
            }
            _ => {
                if unquoted.is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "environment variable '{key}' has empty value on line {line_no}"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` syntax and POSIX env vars.
pub(crate) fn validate_user_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "user environment config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        validate_posix_env_key(k_raw)?;
        let unquoted = unquote_environment_d_value(v_raw)?;
        validate_env_value(&unquoted)?;
    }
    Ok(())
}

/// Validate PipeWire SPA-JSON syntax (balanced `{ }`, `[ ]`, and `"..."` literals outside `#` comments).
fn validate_spa_json_text(raw: &str) -> Result<(), SystemOpsError> {
    let mut brace_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let mut in_dq = false;
        let mut escaped = false;
        for b in line.bytes() {
            if in_dq {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_dq = false;
                }
                continue;
            }
            match b {
                b'#' => break,
                b'"' => in_dq = true,
                b'{' => brace_depth += 1,
                b'}' => {
                    brace_depth -= 1;
                    if brace_depth < 0 {
                        return Err(SystemOpsError::Validation(format!(
                            "unexpected '}}' in PipeWire SPA-JSON on line {line_no}"
                        )));
                    }
                }
                b'[' => bracket_depth += 1,
                b']' => {
                    bracket_depth -= 1;
                    if bracket_depth < 0 {
                        return Err(SystemOpsError::Validation(format!(
                            "unexpected ']' in PipeWire SPA-JSON on line {line_no}"
                        )));
                    }
                }
                _ => {}
            }
        }
        if in_dq {
            return Err(SystemOpsError::Validation(format!(
                "unclosed string literal in PipeWire SPA-JSON on line {line_no}"
            )));
        }
    }
    if brace_depth != 0 || bracket_depth != 0 {
        return Err(SystemOpsError::Validation(
            "unbalanced '{' or '[' block in PipeWire SPA-JSON configuration".into(),
        ));
    }
    Ok(())
}

fn validate_modules_load_text(raw: &str) -> Result<(), SystemOpsError> {
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        validate_kernel_module_name(trimmed)?;
    }
    Ok(())
}

fn validate_modprobe_blacklist_text(raw: &str) -> Result<(), SystemOpsError> {
    for (idx, raw_line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        match directive {
            "blacklist" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'blacklist' on line {line_no}"
                    )));
                };
                if parts.next().is_some() {
                    return Err(SystemOpsError::Validation(format!(
                        "unexpected extra token after 'blacklist {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "install" | "remove" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after '{directive}' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing command after '{directive} {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "options" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'options' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module option after 'options {mod_name}' on line {line_no}"
                    )));
                }
                validate_kernel_module_name(mod_name)?;
            }
            "alias" | "softdep" | "weakdep" => {
                if parts.next().is_none() || parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "incomplete '{directive}' directive on line {line_no}"
                    )));
                }
            }
            _ => {
                return Err(SystemOpsError::Validation(format!(
                    "unsupported modprobe.d directive '{directive}' on line {line_no}"
                )));
            }
        }
    }
    Ok(())
}

fn is_isolated_user_dropin_spec(spec_id: &str) -> bool {
    matches!(
        spec_id,
        "app.niridesk_proxy" | "app.niridesk_user_env" | "app.pipewire_echo_cancel"
    )
}

fn user_config_file_mode(spec_id: &str) -> u32 {
    if matches!(spec_id, "app.niridesk_proxy" | "app.niridesk_user_env") {
        0o600
    } else {
        0o644
    }
}

pub struct ConfigFilesManager {
    niri_dir: PathBuf,
    xdg_config_dir: PathBuf,
    home_dir: PathBuf,
    etc_dir: PathBuf,
    backups_root: PathBuf,
}

impl ConfigFilesManager {
    pub fn new(
        niri_dir: impl Into<PathBuf>,
        xdg_config_dir: impl Into<PathBuf>,
        backups_root: impl Into<PathBuf>,
    ) -> Self {
        let xdg_config_dir = xdg_config_dir.into();
        let home_dir = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if xdg_config_dir.file_name().and_then(|n| n.to_str()) == Some(".config") {
                    xdg_config_dir
                        .parent()
                        .unwrap_or_else(|| Path::new("/"))
                        .to_path_buf()
                } else {
                    xdg_config_dir.clone()
                }
            });
        Self {
            niri_dir: niri_dir.into(),
            xdg_config_dir,
            home_dir,
            etc_dir: PathBuf::from("/etc"),
            backups_root: backups_root.into(),
        }
    }

    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = home_dir.into();
        self
    }

    pub fn with_etc_root(mut self, etc_dir: impl Into<PathBuf>) -> Self {
        self.etc_dir = etc_dir.into();
        self
    }

    pub fn from_default_paths() -> Self {
        let root_cfg = default_niri_config_path();
        let niri_dir = root_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let xdg_cfg = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
        let backups_root = state_root_dir().join("config-backups");
        Self::new(niri_dir, xdg_cfg, backups_root)
    }

    /// Return the categorized config catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`),
    /// dynamically discovering user dotfiles and universal `/etc` drop-in configurations.
    pub fn catalog(&self) -> Vec<ConfigCatalogEntry> {
        let mk = |id: &str,
                  category: ConfigCategory,
                  syntax: ConfigSyntaxKind,
                  path: PathBuf,
                  read_only: bool,
                  requires_polkit: bool,
                  title_zh: &str,
                  title_en: &str,
                  desc_zh: &str,
                  desc_en: &str| {
            let exists = path.is_file();
            ConfigCatalogEntry {
                id: id.to_string(),
                category,
                syntax,
                path,
                read_only,
                requires_polkit,
                exists,
                title_zh: title_zh.to_string(),
                title_en: title_en.to_string(),
                description_zh: desc_zh.to_string(),
                description_en: desc_en.to_string(),
            }
        };

        let mut entries = vec![
            // 1. Niri Modules
            mk(
                "niri.config",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("config.kdl"),
                false,
                false,
                "Niri 主配置入口",
                "Niri Main Config",
                "顶层模块加载顺序与覆盖优先级",
                "Top-level modular include order and override precedence",
            ),
            mk(
                "niri.environment",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/00-environment.kdl"),
                false,
                false,
                "会话环境变量",
                "Session Environment",
                "Wayland、输入法与图形渲染环境变量",
                "Wayland, Fcitx5, and graphics runtime environment variables",
            ),
            mk(
                "niri.startup",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/01-startup.kdl"),
                false,
                false,
                "启动项与截图路径",
                "Startup and Screenshot Path",
                "会话初始化命令与原生截图保存目录",
                "Session autostart commands and native screenshot directory",
            ),
            mk(
                "niri.input",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/input.kdl"),
                false,
                false,
                "键盘与指针设备",
                "Keyboard and Pointer Input",
                "XKB 布局、按键连发速率、鼠标加速与触控板手势",
                "XKB layout, key repeat, mouse acceleration, and touchpad gestures",
            ),
            mk(
                "niri.layout",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/layout.kdl"),
                false,
                false,
                "滚动平铺布局",
                "Scrolling Tiling Layout",
                "窗口间距、预设列宽、焦点环与阴影几何参数",
                "Window gaps, preset column widths, focus ring, and shadow geometry",
            ),
            mk(
                "niri.desktop_settings",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/desktop-settings.kdl"),
                false,
                false,
                "托管桌面覆盖项",
                "Managed Desktop Overrides",
                "由设置中心实时维护的布局、动效与焦点跟随规则",
                "Studio-managed layout, motion, and focus-follows-mouse overrides",
            ),
            mk(
                "niri.displays",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/display-settings.kdl"),
                false,
                false,
                "显示器分辨率与 VRR",
                "Display Outputs and VRR",
                "输出分辨率、刷新率、缩放比例与可变刷新率配置",
                "Monitor resolution, refresh rate, scale, and variable refresh rate",
            ),
            mk(
                "niri.binds",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/binds.kdl"),
                false,
                false,
                "全局快捷键绑定",
                "Global Keybindings",
                "桌面功能面、工作区切换与窗口管理快捷键",
                "Shell surfaces, workspace navigation, and window management shortcuts",
            ),
            mk(
                "niri.games",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/window-rules-games.kdl"),
                false,
                false,
                "游戏窗口与 VRR 规则",
                "Game Window and VRR Rules",
                "全屏游戏自动可变刷新率与窗口匹配规则",
                "Per-game fullscreen and variable refresh rate matching rules",
            ),
            mk(
                "niri.render_guard",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/render-guard.kdl"),
                false,
                false,
                "GPU 渲染守护与驱动规避",
                "GPU Render Guard & Driver Quirks",
                "主渲染节点动态选择、显卡驱动规避与显示稳定规则",
                "Dynamic primary GPU render node selection and driver workaround rules",
            ),
            mk(
                "niri.custom_binds",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/custom-binds.kdl"),
                false,
                false,
                "Studio 自定义快捷键",
                "Studio Custom Keybinds",
                "由 Studio 独立托管的用户自定义全局快捷键规则",
                "Studio-managed custom global keybindings isolated from core binds",
            ),
            mk(
                "niri.custom_window_rules",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/custom-window-rules.kdl"),
                false,
                false,
                "Studio 自定义窗口规则",
                "Studio Custom Window Rules",
                "由 Studio 独立托管的桌面应用窗口行为、透明度与隐私规则",
                "Studio-managed per-application window behavior, opacity, and privacy rules",
            ),
            mk(
                "niri.local",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/local.kdl"),
                false,
                false,
                "本机硬件与局部覆盖",
                "Machine-Local Overrides",
                "主渲染节点守护、特定驱动规避策略与本机覆盖配置",
                "Local render node guard, driver workarounds, and machine overrides",
            ),
            // 2. Desktop Apps & User Dotfiles
            mk(
                "app.alacritty",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("alacritty/alacritty.toml"),
                false,
                false,
                "Alacritty 终端配置",
                "Alacritty Terminal Config",
                "硬件加速终端字体、内边距与主题引用",
                "GPU terminal font, padding, and color theme imports",
            ),
            mk(
                "app.gtk4",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-4.0/settings.ini"),
                false,
                false,
                "GTK4 外观设置",
                "GTK4 Settings",
                "GTK4 应用字体、光标与深浅色偏好",
                "GTK4 application font, cursor theme, and dark mode preference",
            ),
            mk(
                "app.gtk3",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-3.0/settings.ini"),
                false,
                false,
                "GTK3 外观设置",
                "GTK3 Settings",
                "GTK3 应用字体、图标主题与控件样式偏好",
                "GTK3 application font, icon theme, and widget style preference",
            ),
            mk(
                "app.qt6ct",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("qt6ct/qt6ct.conf"),
                false,
                false,
                "Qt6ct 外观配置",
                "Qt6ct Appearance Config",
                "Qt6 应用配色方案、字体与图标主题桥接设置",
                "Qt6 application color scheme, fonts, and icon theme settings",
            ),
            mk(
                "app.fish",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("fish/config.fish"),
                false,
                false,
                "Fish 交互终端配置",
                "Fish Shell Config",
                "Fish 终端环境变量、别名与交互式启动脚本",
                "Fish shell environment variables, aliases, and interactive startup script",
            ),
            mk(
                "app.bashrc",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.home_dir.join(".bashrc"),
                false,
                false,
                "Bash 终端配置",
                "Bash Shell Config",
                "Bash 交互式会话别名、提示符与环境变量 (~/.bashrc)",
                "Bash interactive session aliases, prompt, and environment (~/.bashrc)",
            ),
            mk(
                "app.nvim",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("nvim/init.lua"),
                false,
                false,
                "Neovim 编辑器配置",
                "Neovim Config (init.lua)",
                "Neovim 入口脚本 init.lua 与插件模块化配置",
                "Neovim entry script (init.lua) and modular plugin configuration",
            ),
            mk(
                "app.mangohud",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("MangoHud/MangoHud.conf"),
                false,
                false,
                "MangoHud 游戏浮层配置",
                "MangoHud Overlay Config",
                "游戏性能浮层布局、指标项、字体与显卡监控参数",
                "Gaming HUD layout, metrics, font, and GPU telemetry settings",
            ),
            mk(
                "app.yazi",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("yazi/yazi.toml"),
                false,
                false,
                "Yazi 文件管理器配置",
                "Yazi File Manager Config",
                "Yazi 终端文件管理器分栏比例、排序与预览管线",
                "Yazi terminal file manager pane ratios, sorting, and preview pipeline",
            ),
            mk(
                "app.zed",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Json,
                self.xdg_config_dir.join("zed/settings.json"),
                false,
                false,
                "Zed 编辑器配置",
                "Zed Editor Settings",
                "Zed 编辑器主题、字体字号与工作区 JSON 选项",
                "Zed editor theme, typography, and workspace JSON settings",
            ),
            mk(
                "app.mpv",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("mpv/mpv.conf"),
                false,
                false,
                "mpv 播放器配置",
                "mpv Media Player Config",
                "mpv 硬件解码、色彩管线与字幕外观设置",
                "mpv hardware decoding, video pipeline, and OSD/subtitle settings",
            ),
            mk(
                "app.fcitx5",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("fcitx5/config"),
                false,
                false,
                "Fcitx5 输入法配置",
                "Fcitx5 Input Method Config",
                "Fcitx5 全局快捷键、翻页行为与输入切换设置",
                "Fcitx5 global hotkeys, paging behavior, and input switching",
            ),
            mk(
                "app.portals",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("xdg-desktop-portal/niri-portals.conf"),
                false,
                false,
                "XDG Portal 桌面路由",
                "XDG Desktop Portal Routing",
                "文件选择器、屏幕共享与密钥环后端路由",
                "File chooser, screencast, and secret keyring portal routing",
            ),
            mk(
                "app.wireplumber_usb_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::WIREPLUMBER_USB_GUARD_REL),
                false,
                false,
                "WirePlumber 高采样率 USB 防爆音规则",
                "WirePlumber High-Rate USB Audio Guard",
                "按 USB 硬件采样率等比扩展 ALSA 缓冲余量的受管规则",
                "Rate-proportional ALSA headroom rules for >= 96 kHz USB audio sinks",
            ),
            mk(
                "app.pipewire_pulse_wine_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::PIPEWIRE_PULSE_WINE_GUARD_REL),
                false,
                false,
                "PipeWire 游戏音频缓冲底线",
                "PipeWire-Pulse Wine/Game Audio Floor",
                "为 Wine 与游戏音频流设定 512/48000 安全缓冲下限",
                "Minimum 512/48000 (10.67 ms) PipeWire-Pulse buffer floor for Wine and games",
            ),
            mk(
                "app.pipewire_echo_cancel",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL),
                false,
                false,
                "PipeWire 回声消除与降噪",
                "PipeWire Echo Cancel & Denoise",
                "基于 PipeWire 内置 WebRTC AEC 声学回声消除与语音降噪的独立音频规则，零额外守护进程",
                "PipeWire built-in WebRTC AEC echo cancellation and noise suppression drop-in (zero external daemon)",
            ),
            mk(
                "app.niridesk_proxy",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join(PROXY_DROPIN_REL_PATH),
                false,
                false,
                "会话网络代理环境",
                "Session Proxy Environment",
                "由 Studio 独立托管的代理环境变量配置，写入 ~/.config/environment.d/60-niridesk-proxy.conf 并采用 0600 权限隔离",
                "Studio-managed HTTP/HTTPS/SOCKS5/NO_PROXY session drop-in (0600, isolated from sibling environment.d files)",
            ),
            mk(
                "app.niridesk_user_env",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join(USER_ENV_DROPIN_REL_PATH),
                false,
                false,
                "用户会话环境变量",
                "User Session Environment",
                "由 Studio 独立托管的会话级环境变量配置，写入 ~/.config/environment.d/61-niridesk-user-env.conf 且与代理配置互不干扰",
                "Studio-managed user session environment variables drop-in (0600, isolated from proxy drop-in)",
            ),
            // 3. System /etc Configurations (Polkit Admin-Authorized or Read-Only Guard)
            mk(
                "etc.pacman",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("pacman.conf"),
                false,
                true,
                "Pacman 软件源配置",
                "Pacman Package Manager Config",
                "Arch 官方软件源、彩色输出与并行下载配置（需管理员鉴权）",
                "Arch repositories, color output, and parallel downloads (Polkit auth)",
            ),
            mk(
                "etc.makepkg",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("makepkg.conf"),
                false,
                true,
                "AUR 源码编译打包配置",
                "Makepkg Build Config",
                "Arch 与 AUR 源码编译标志、并行线程与打包参数（需管理员鉴权）",
                "Compiler flags, parallel build threads, and packaging options (Polkit auth)",
            ),
            mk(
                "etc.mkinitcpio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("mkinitcpio.conf"),
                false,
                true,
                "内核启动镜像配置",
                "Mkinitcpio Initramfs Config",
                "Arch 内核启动模块、钩子顺序与固件打包规则（需管理员鉴权）",
                "Initial ramdisk kernel modules, hooks, and embedded firmware (Polkit auth)",
            ),
            mk(
                "etc.zram",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("systemd/zram-generator.conf"),
                false,
                true,
                "ZRAM 压缩交换配置",
                "ZRAM Swap Generator",
                "内存压缩交换设备容量与压缩算法设置（需管理员鉴权）",
                "Compressed RAM swap capacity and algorithm (Polkit auth)",
            ),
            mk(
                "etc.thp_madvise",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
                false,
                true,
                "透明大页内核守护配置",
                "THP Madvise Tmpfiles Guard",
                "开机自动将透明大页设置为按需模式，避免游戏跨核页表抖动（需管理员鉴权）",
                "Boot-time tmpfiles rule setting Transparent Huge Pages to madvise (Polkit auth)",
            ),
            mk(
                "etc.sysctl_studio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
                false,
                true,
                "Studio 托管内核调优参数",
                "Studio Managed Sysctl Tunables",
                "由系统设置中心托管的虚拟内存与游戏映射内核参数（需管理员鉴权）",
                "Studio-managed virtual memory and gaming sysctl parameters (Polkit auth)",
            ),
            mk(
                "etc.modules_load_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("modules-load.d/99-niridesk-studio.conf"),
                false,
                true,
                "开机自动加载内核模块",
                "Boot Auto-Load Kernel Modules",
                "由 Studio 独立托管的开机自动加载内核模块配置 /etc/modules-load.d/99-niridesk-studio.conf（需管理员鉴权）",
                "Studio-managed boot kernel module auto-load drop-in /etc/modules-load.d/99-niridesk-studio.conf (Polkit auth)",
            ),
            mk(
                "etc.modprobe_blacklist_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
                false,
                true,
                "内核模块黑名单规则",
                "Kernel Module Blacklist Drop-In",
                "由 Studio 独立托管的内核驱动黑名单规则 /etc/modprobe.d/99-niridesk-blacklist.conf，受关键引导模块安全保护（需管理员鉴权）",
                "Studio-managed kernel module blacklist drop-in /etc/modprobe.d/99-niridesk-blacklist.conf with critical-module protection (Polkit auth)",
            ),
            mk(
                "etc.greetd",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::Toml,
                self.etc_dir.join("greetd/config.toml"),
                false,
                true,
                "greetd 登录管理器配置",
                "greetd Display Manager Config",
                "系统开机图形登录会话命令与虚拟终端配置（需管理员鉴权）",
                "Display manager default session command and VT settings (Polkit auth)",
            ),
            mk(
                "etc.hosts",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("hosts"),
                false,
                true,
                "静态主机名映射 /etc/hosts",
                "Static Hosts Table (/etc/hosts)",
                "本机局域网主机名与回环地址静态解析映射（需管理员鉴权）",
                "Static hostname-to-IP address mappings (Polkit auth)",
            ),
            mk(
                "etc.environment",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("environment"),
                false,
                true,
                "全局环境变量 /etc/environment",
                "System Environment (/etc/environment)",
                "所有登录会话共享的全局系统级环境变量（需管理员鉴权）",
                "System-wide PAM environment variables across all sessions (Polkit auth)",
            ),
            mk(
                "etc.fstab",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("fstab"),
                true,
                false,
                "文件系统挂载表",
                "Filesystem Mount Table",
                "磁盘分区 UUID 与文件系统挂载参数（只读保护）",
                "Partition UUIDs and filesystem mount options (read-only guard)",
            ),
        ];

        // Conditional Intel Xe modprobe guard: only shown if actually present on this machine.
        let xe_psr_path = self.etc_dir.join("modprobe.d/xe-display-stability.conf");
        if xe_psr_path.is_file() {
            entries.push(mk(
                "etc.xe_psr",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                xe_psr_path,
                false,
                true,
                "Intel Xe 独显防闪烁参数",
                "Intel Xe Display Stability Guard",
                "内核模块 xe 面板自刷新稳定参数（需管理员鉴权）",
                "Kernel module xe PSR stability parameters (Polkit auth)",
            ));
        }

        // Dynamic /etc drop-in discovery across universal Arch directories.
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        for e in &entries {
            if e.category == ConfigCategory::ReadOnlySystemEtc {
                seen_paths.insert(e.path.clone());
                if let Ok(canon) = fs::canonicalize(&e.path) {
                    seen_paths.insert(canon);
                }
            }
        }

        let etc_canon = fs::canonicalize(&self.etc_dir).ok();
        let scan_specs = [
            (
                "sysctl.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.sysctl.",
                "内核参数",
                "Sysctl Config",
                "动态发现的内核运行时参数配置文件（需管理员鉴权）",
                "Dynamically discovered kernel sysctl drop-in config (Polkit auth)",
            ),
            (
                "tmpfiles.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.tmpfiles.",
                "临时文件规则",
                "Tmpfiles Rule",
                "动态发现的开机临时文件与内核参数写回规则（需管理员鉴权）",
                "Dynamically discovered systemd-tmpfiles drop-in rule (Polkit auth)",
            ),
            (
                "modprobe.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.modprobe.",
                "内核模块配置",
                "Modprobe Config",
                "动态发现的内核驱动模块加载与参数配置（需管理员鉴权）",
                "Dynamically discovered kernel module modprobe config (Polkit auth)",
            ),
            (
                "udev/rules.d",
                "rules",
                ConfigSyntaxKind::PlainText,
                "etc.udev.",
                "设备规则",
                "Udev Rule",
                "动态发现的硬件设备权限与热插拔规则（需管理员鉴权）",
                "Dynamically discovered hardware udev rules file (Polkit auth)",
            ),
        ];

        for (subdir, ext, syntax, id_prefix, zh_prefix, en_prefix, desc_zh, desc_en) in scan_specs {
            let dir_path = self.etc_dir.join(subdir);
            let Ok(read_dir) = fs::read_dir(&dir_path) else {
                continue;
            };
            let mut found_files: Vec<(String, PathBuf)> = Vec::new();
            for item in read_dir.flatten() {
                let path = item.path();
                if has_parent_dir_traversal(&path) || is_sensitive_etc_path(&path) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if path.extension().and_then(|e| e.to_str()) != Some(ext) {
                    continue;
                }
                let fname = item.file_name().to_string_lossy().into_owned();
                if !is_safe_etc_dropin_filename(&fname) {
                    continue;
                }
                if meta.file_type().is_symlink() {
                    let (Some(canon_etc), Ok(canon_target)) =
                        (etc_canon.as_ref(), fs::canonicalize(&path))
                    else {
                        continue;
                    };
                    if !canon_target.starts_with(canon_etc)
                        || !canon_target.is_file()
                        || is_sensitive_etc_path(&canon_target)
                        || seen_paths.contains(&canon_target)
                    {
                        continue;
                    }
                } else if !meta.is_file() {
                    continue;
                }

                if seen_paths.contains(&path) {
                    continue;
                }
                if let Ok(canon) = fs::canonicalize(&path)
                    && seen_paths.contains(&canon)
                {
                    continue;
                }
                found_files.push((fname, path));
            }
            found_files.sort_by(|a, b| a.0.cmp(&b.0));

            for (fname, path) in found_files {
                seen_paths.insert(path.clone());
                if let Ok(canon) = fs::canonicalize(&path) {
                    seen_paths.insert(canon);
                }
                let spec_id = format!("{id_prefix}{fname}");
                let title_zh = format!("{zh_prefix} {fname}");
                let title_en = format!("{en_prefix}: {fname}");
                entries.push(mk(
                    &spec_id,
                    ConfigCategory::ReadOnlySystemEtc,
                    syntax,
                    path,
                    false,
                    true,
                    &title_zh,
                    &title_en,
                    desc_zh,
                    desc_en,
                ));
            }
        }

        entries
    }

    /// Build and strictly validate `pkexec` argv (`install -Dm0644 <staged> <target>`, no shell).
    pub fn build_polkit_install_args(
        &self,
        staged_path: &Path,
        entry: &ConfigCatalogEntry,
    ) -> Result<Vec<String>, SystemOpsError> {
        if entry.read_only || !entry.requires_polkit {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is not configured as a Polkit-editable target",
                entry.path.display()
            )));
        }
        if !entry.path.is_absolute()
            || has_parent_dir_traversal(&entry.path)
            || !entry.path.starts_with(&self.etc_dir)
            || is_sensitive_etc_path(&entry.path)
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing privileged write outside safe /etc targets: {}",
                entry.path.display()
            )));
        }

        // Verify the target matches an approved catalog entry (never arbitrary /etc paths).
        let approved = self
            .catalog()
            .into_iter()
            .any(|c| c.id == entry.id && c.path == entry.path && c.requires_polkit && !c.read_only);
        if !approved {
            return Err(SystemOpsError::PermissionDenied(format!(
                "unapproved privileged config target: {}",
                entry.path.display()
            )));
        }

        if let Ok(rel) = entry.path.strip_prefix(&self.etc_dir) {
            let Ok(etc_canon) = fs::canonicalize(&self.etc_dir) else {
                return Err(SystemOpsError::PermissionDenied(
                    "unable to canonicalize /etc root".into(),
                ));
            };
            let mut cur = self.etc_dir.clone();
            for comp in rel.components() {
                cur.push(comp);
                if let Ok(meta) = fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    let Ok(target_canon) = fs::canonicalize(&cur) else {
                        return Err(SystemOpsError::PermissionDenied(
                            "refusing write to dangling or unreadable /etc symlink".into(),
                        ));
                    };
                    if !target_canon.starts_with(&etc_canon) || is_sensitive_etc_path(&target_canon)
                    {
                        return Err(SystemOpsError::PermissionDenied(format!(
                            "refusing privileged write through escaping symlink: {}",
                            cur.display()
                        )));
                    }
                }
            }
        }

        validate_staged_polkit_file(staged_path)?;

        Ok(vec![
            "install".to_string(),
            "-Dm0644".to_string(),
            staged_path.to_string_lossy().into_owned(),
            entry.path.to_string_lossy().into_owned(),
        ])
    }

    /// Enforce path-traversal, sensitive-target, and symlink containment guards before reading or
    /// modifying `entry`.
    fn verify_safe_entry_path(&self, entry: &ConfigCatalogEntry) -> Result<(), SystemOpsError> {
        if has_parent_dir_traversal(&entry.path) || is_sensitive_etc_path(&entry.path) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing access to unsafe config path: {}",
                entry.path.display()
            )));
        }

        if entry.requires_polkit {
            if !entry.path.is_absolute() || !entry.path.starts_with(&self.etc_dir) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access outside /etc root: {}",
                    entry.path.display()
                )));
            }
            if let Ok(rel) = entry.path.strip_prefix(&self.etc_dir) {
                let etc_canon = fs::canonicalize(&self.etc_dir).ok();
                let mut cur = self.etc_dir.clone();
                for comp in rel.components() {
                    cur.push(comp);
                    if let Ok(meta) = fs::symlink_metadata(&cur)
                        && meta.file_type().is_symlink()
                    {
                        let (Some(etc_c), Ok(target_c)) =
                            (etc_canon.as_ref(), fs::canonicalize(&cur))
                        else {
                            return Err(SystemOpsError::PermissionDenied(format!(
                                "refusing access through dangling /etc symlink: {}",
                                cur.display()
                            )));
                        };
                        if !target_c.starts_with(etc_c) || is_sensitive_etc_path(&target_c) {
                            return Err(SystemOpsError::PermissionDenied(format!(
                                "refusing access through escaping /etc symlink: {}",
                                cur.display()
                            )));
                        }
                    }
                }
            }
            return Ok(());
        }

        if is_isolated_user_dropin_spec(&entry.id)
            && let Ok(rel) = entry.path.strip_prefix(&self.xdg_config_dir)
        {
            let mut cur = self.xdg_config_dir.clone();
            for comp in rel.components() {
                cur.push(comp);
                if let Ok(meta) = fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "refusing access through symlinked isolated drop-in path: {}",
                        cur.display()
                    )));
                }
            }
            return Ok(());
        }

        if let Ok(meta) = fs::symlink_metadata(&entry.path)
            && meta.file_type().is_symlink()
        {
            let Ok(target_c) = fs::canonicalize(&entry.path) else {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access to dangling config symlink: {}",
                    entry.path.display()
                )));
            };
            if is_sensitive_etc_path(&target_c) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access to symlink targeting sensitive file: {}",
                    entry.path.display()
                )));
            }
        }
        Ok(())
    }

    pub fn find_entry(&self, spec_id: &str) -> Result<ConfigCatalogEntry, SystemOpsError> {
        self.catalog()
            .into_iter()
            .find(|e| e.id == spec_id)
            .ok_or_else(|| SystemOpsError::Validation(format!("unknown config spec: {spec_id}")))
    }

    pub fn read_config_text(&self, spec_id: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        if !entry.path.is_file() {
            return Ok(String::new());
        }
        Ok(fs::read_to_string(&entry.path)?)
    }

    pub fn preview_diff(&self, spec_id: &str, proposed_text: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        let current = if entry.path.is_file() {
            fs::read_to_string(&entry.path)?
        } else {
            String::new()
        };
        let label = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&entry.id);
        Ok(generate_unified_diff(&current, proposed_text, label))
    }

    /// Validate syntax of `proposed_text` for `spec_id` without modifying the live file!
    pub async fn validate_proposed_content(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<(), SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is a read-only system file",
                entry.path.display()
            )));
        }
        if proposed_text.contains('\0') {
            return Err(SystemOpsError::Validation(
                "configuration text must not contain NUL bytes".into(),
            ));
        }
        if proposed_text.len() > MAX_CONFIG_FILE_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "configuration text exceeds maximum allowed size ({MAX_CONFIG_FILE_BYTES} bytes)"
            )));
        }

        match entry.id.as_str() {
            "app.zed" => {
                validate_jsonc_text(proposed_text)?;
                return Ok(());
            }
            "app.niridesk_proxy" => {
                validate_proxy_env_dropin_text(proposed_text)?;
                return Ok(());
            }
            "app.niridesk_user_env" => {
                validate_user_env_dropin_text(proposed_text)?;
                return Ok(());
            }
            "app.pipewire_echo_cancel" => {
                validate_spa_json_text(proposed_text)?;
                return Ok(());
            }
            "etc.modules_load_niridesk" => {
                validate_modules_load_text(proposed_text)?;
                return Ok(());
            }
            "etc.modprobe_blacklist_niridesk" => {
                validate_modprobe_blacklist_text(proposed_text)?;
                return Ok(());
            }
            _ => {}
        }

        match entry.syntax {
            ConfigSyntaxKind::Json => {
                serde_json::from_str::<Value>(proposed_text)?;
            }
            ConfigSyntaxKind::IniOrConf | ConfigSyntaxKind::Toml => {
                validate_toml_or_ini(
                    proposed_text,
                    matches!(entry.syntax, ConfigSyntaxKind::Toml),
                )?;
            }
            ConfigSyntaxKind::PlainText => {}
            ConfigSyntaxKind::Kdl => {
                // Stage a `0o700` temporary copy of `niri_dir`, substitute the proposed file, and run `niri validate -c`!
                if command_in_path("niri") {
                    let niri_dir = self.niri_dir.clone();
                    let entry_path = entry.path.clone();
                    let proposed_bytes = proposed_text.as_bytes().to_vec();
                    let (stage_guard, check_root) = tokio::task::spawn_blocking(move || {
                        let stage = create_unique_stage_dir("niridesk-kdl-stage")?;
                        copy_kdl_tree(&niri_dir, &stage.0)?;
                        let rel = entry_path
                            .strip_prefix(&niri_dir)
                            .unwrap_or_else(|_| Path::new("staged.kdl"));
                        let staged_target = stage.0.join(rel);
                        if let Some(p) = staged_target.parent() {
                            fs::create_dir_all(p)?;
                        }
                        fs::write(&staged_target, &proposed_bytes)?;
                        let check_root = if stage.0.join("config.kdl").is_file() {
                            stage.0.join("config.kdl")
                        } else {
                            staged_target
                        };
                        Ok::<_, std::io::Error>((stage, check_root))
                    })
                    .await
                    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

                    let res = validate_niri_config(&check_root).await;
                    drop(stage_guard);
                    res?;
                }
            }
        }
        Ok(())
    }

    /// Validate `proposed_text`, save a timestamped backup of the prior file under
    /// `~/.local/state/niridesk/config-backups/<spec_id>/`, and write atomically
    /// (directly for user configs, or via `pkexec install -Dm0644` for `/etc` configs).
    pub async fn save_config_with_backup(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        self.validate_proposed_content(spec_id, proposed_text).await?;

        let backup_meta = if entry.path.is_file() {
            match fs::read(&entry.path) {
                Ok(old_bytes) => Some(create_config_backup_bytes(
                    &self.backups_root,
                    spec_id,
                    &old_bytes,
                )?),
                Err(err)
                    if entry.requires_polkit
                        && err.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    None
                }
                Err(err) => return Err(SystemOpsError::Io(err)),
            }
        } else {
            None
        };

        if entry.requires_polkit {
            let staged = write_staged_polkit_file(proposed_text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(
                &entry.path,
                proposed_text.as_bytes(),
                user_config_file_mode(spec_id),
            )?;
        }
        Ok(backup_meta)
    }

    /// List timestamped backups for `spec_id` newest-first.
    pub fn list_backups(&self, spec_id: &str) -> Vec<ConfigBackupMeta> {
        let spec_dir = self.backups_root.join(sanitize_backup_dir_name(spec_id));
        let Ok(entries) = fs::read_dir(&spec_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in entries.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let fname = item.file_name().to_string_lossy().into_owned();
            let ts_ms = fname
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            let byte_len = item.metadata().map_or(0, |m| m.len());
            out.push(ConfigBackupMeta {
                backup_id: fname,
                spec_id: spec_id.to_string(),
                created_at_ms: ts_ms,
                backup_path: path,
                byte_len,
            });
        }
        out.sort_by_key(|b| std::cmp::Reverse(b.created_at_ms));
        out
    }

    /// One-click undo restoring the most recent backup of `spec_id` (validated before committing;
    /// uses `pkexec install -Dm0644` for Polkit-managed `/etc` targets).
    pub async fn undo_last_change(&self, spec_id: &str) -> Result<ConfigBackupMeta, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(
                "cannot modify read-only system file".into(),
            ));
        }
        self.verify_safe_entry_path(&entry)?;
        let mut backups = self.list_backups(spec_id);
        let Some(latest) = backups.drain(..).next() else {
            return Err(SystemOpsError::Validation(format!(
                "no saved backup found for {spec_id}"
            )));
        };
        let latest_meta = fs::symlink_metadata(&latest.backup_path)?;
        if latest_meta.file_type().is_symlink() || !latest_meta.is_file() {
            return Err(SystemOpsError::PermissionDenied(
                "refusing to restore backup from symlink or non-regular file".into(),
            ));
        }
        let text = fs::read_to_string(&latest.backup_path)?;
        self.validate_proposed_content(spec_id, &text).await?;
        if entry.requires_polkit {
            let staged = write_staged_polkit_file(text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(&entry.path, text.as_bytes(), user_config_file_mode(spec_id))?;
        }
        // Archive the applied snapshot into `restored/` so repeated Undo steps back through history.
        if let Some(parent) = latest.backup_path.parent()
            && let Some(fname) = latest.backup_path.file_name()
        {
            let restored_dir = parent.join("restored");
            if fs::create_dir_all(&restored_dir).is_ok() {
                let _ = fs::rename(&latest.backup_path, restored_dir.join(fname));
            }
        }
        Ok(latest)
    }
}

fn strip_toml_ini_comment(raw: &str, allow_semicolon_comment: bool) -> &str {
    let mut in_dq = false;
    let mut in_sq = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_dq {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_dq = false;
            }
        } else if in_sq {
            if b == b'\'' {
                in_sq = false;
            }
        } else if b == b'"' {
            in_dq = true;
        } else if b == b'\'' {
            in_sq = true;
        } else if b == b'#' || (allow_semicolon_comment && b == b';') {
            return raw[..i].trim();
        }
        i += 1;
    }
    raw.trim()
}

fn validate_toml_or_ini(text: &str, strict_toml: bool) -> Result<(), SystemOpsError> {
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_multiline_dq = false;
    let mut in_multiline_sq = false;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if in_multiline_dq {
            if raw.contains("\"\"\"") {
                in_multiline_dq = false;
            }
            continue;
        }
        if in_multiline_sq {
            if raw.contains("'''") {
                in_multiline_sq = false;
            }
            continue;
        }

        let line = strip_toml_ini_comment(raw, !strict_toml);
        if line.is_empty() {
            continue;
        }

        // Check multiline string openings before single-line syntax rules
        if strict_toml && (line.contains("\"\"\"") || line.contains("'''")) {
            let dq_cnt = line.matches("\"\"\"").count();
            let sq_cnt = line.matches("'''").count();
            if dq_cnt % 2 == 1 {
                in_multiline_dq = true;
            }
            if sq_cnt % 2 == 1 {
                in_multiline_sq = true;
            }
        } else {
            // Verify single-line quote balance outside multiline strings.
            // In plain INI/conf files apostrophes (e.g. `Name=Selandia's Profile`) are literal.
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                } else if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                } else if b == b'"' {
                    in_dq = true;
                } else if strict_toml && b == b'\'' {
                    in_sq = true;
                }
            }
            if in_dq || in_sq {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed string literal on line {line_no}"
                )));
            }
        }

        if bracket_depth == 0 && brace_depth == 0 && line.starts_with('[') {
            if strict_toml && line.starts_with("[[") {
                if !line.ends_with("]]") || line.len() <= 4 {
                    return Err(SystemOpsError::Validation(format!(
                        "invalid TOML array-of-tables header on line {line_no}"
                    )));
                }
            } else if !line.ends_with(']') || line.len() <= 2 {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed or empty section header on line {line_no}"
                )));
            }
            continue;
        }

        if bracket_depth == 0 && brace_depth == 0 {
            if let Some((lhs, _rhs)) = line.split_once('=') {
                if lhs.trim().is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing key before '=' on line {line_no}"
                    )));
                }
            } else if strict_toml {
                return Err(SystemOpsError::Validation(format!(
                    "expected key = value assignment on line {line_no}"
                )));
            }
        }

        if strict_toml {
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                    continue;
                }
                if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                    continue;
                }
                match b {
                    b'"' => in_dq = true,
                    b'\'' => in_sq = true,
                    b'[' => bracket_depth += 1,
                    b']' => {
                        bracket_depth -= 1;
                        if bracket_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected ']' on line {line_no}"
                            )));
                        }
                    }
                    b'{' => brace_depth += 1,
                    b'}' => {
                        brace_depth -= 1;
                        if brace_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected '}}' on line {line_no}"
                            )));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if in_multiline_dq || in_multiline_sq {
        return Err(SystemOpsError::Validation(
            "unclosed multiline string literal".into(),
        ));
    }
    if bracket_depth != 0 || brace_depth != 0 {
        return Err(SystemOpsError::Validation(
            "unbalanced '[' or '{' container in configuration".into(),
        ));
    }
    Ok(())
}

fn sanitize_backup_dir_name(spec_id: &str) -> String {
    spec_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn prune_old_backups(spec_dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(spec_dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("bak"))
        .map(|p| {
            let ts = p
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            (ts, p)
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if files.len() > keep {
        for (_, old) in &files[..files.len() - keep] {
            let _ = fs::remove_file(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn config_manager_diff_backup_and_undo_reject_read_only_targets() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-cfgmgr-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let state_dir = tmp.join("state");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
        )
        .unwrap();
        let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
        let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
        fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
        fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
        fs::write(
            niri_dir.join("conf/desktop-settings.kdl"),
            "layout {\n    gaps 28\n}\n",
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, state_dir.join("config-backups"));
        let diff = mgr
            .preview_diff("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .unwrap();
        assert!(diff.contains("-    gaps 28"));
        assert!(diff.contains("+    gaps 12"));

        // Read-only `/etc` entries (such as `/etc/fstab`) must strictly reject saves!
        assert!(matches!(
            mgr.save_config_with_backup("etc.fstab", "UUID=deadbeef / btrfs defaults 0 0\n")
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Save with backup + one-click undo
        let bak = mgr
            .save_config_with_backup("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .await
            .unwrap();
        assert!(bak.is_some());
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 12")
        );

        mgr.undo_last_change("niri.desktop_settings")
            .await
            .expect("one-click undo");
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 28")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn strict_toml_and_ini_validation_catches_malformed_syntax() {
        assert!(validate_toml_or_ini("[window]\nopacity = 0.95\n", true).is_ok());
        assert!(validate_toml_or_ini("[window]\nopacity = \"0.95\n", true).is_err());
        assert!(validate_toml_or_ini("===\n", true).is_err());
        assert!(validate_toml_or_ini("[unclosed\n", false).is_err());
    }

    #[tokio::test]
    async fn same_ms_config_backups_never_collide_and_large_diff_bounds_output() {
        let tmp = env::temp_dir().join(format!("niridesk-backup-seq-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let bak_dir = tmp.join("backups");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir);

        let pac = xdg_dir.join("alacritty/alacritty.toml");
        fs::create_dir_all(pac.parent().unwrap()).unwrap();
        fs::write(&pac, "[window]\nopacity = 0.8\n").unwrap();

        // Two consecutive saves inside the same millisecond must keep distinct backup IDs
        let b1 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 0.9\n")
            .await
            .unwrap()
            .unwrap();
        let b2 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 1.0\n")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(b1.backup_id, b2.backup_id);
        assert!(b2.created_at_ms > b1.created_at_ms);
        assert_eq!(mgr.list_backups("app.alacritty").len(), 2);

        mgr.undo_last_change("app.alacritty").await.unwrap();
        assert_eq!(
            fs::read_to_string(&pac).unwrap(),
            "[window]\nopacity = 0.9\n"
        );

        // Large diff (> 2500 lines) triggers bounded fallback without huge allocation
        let big_a: String = (0..2500).map(|i| format!("old-{i}\n")).collect();
        let big_b: String = (0..2500).map(|i| format!("new-{i}\n")).collect();
        let diff = generate_unified_diff(&big_a, &big_b, "big.conf");
        assert!(diff.contains("500 more removed lines truncated"));
        assert!(diff.contains("500 more added lines truncated"));

        // Numerical backup pruning across digit boundaries (e.g. 999 vs 1000) keeps newest
        let prune_dir = tmp.join("prune-digits");
        fs::create_dir_all(&prune_dir).unwrap();
        for name in ["999.bak", "1000.bak", "1001.bak"] {
            fs::write(prune_dir.join(name), b"x").unwrap();
        }
        prune_old_backups(&prune_dir, 2);
        assert!(!prune_dir.join("999.bak").exists());
        assert!(prune_dir.join("1000.bak").exists());
        assert!(prune_dir.join("1001.bak").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn full_os_config_discovery_security_guards_validation_and_polkit_args() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-fullos-cfg-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("home/.config");
        let home_dir = tmp.join("home");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside_file = tmp.join("outside-secret.conf");

        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(xdg_dir.join("fish")).unwrap();
        fs::create_dir_all(xdg_dir.join("nvim")).unwrap();
        fs::create_dir_all(xdg_dir.join("zed")).unwrap();
        fs::create_dir_all(etc_dir.join("sysctl.d")).unwrap();
        fs::create_dir_all(etc_dir.join("tmpfiles.d")).unwrap();
        fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
        fs::create_dir_all(etc_dir.join("udev/rules.d")).unwrap();
        fs::create_dir_all(etc_dir.join("sudoers.d")).unwrap();

        fs::write(niri_dir.join("conf/render-guard.kdl"), "// render guard\n").unwrap();
        fs::write(niri_dir.join("conf/custom-binds.kdl"), "// custom binds\n").unwrap();
        fs::write(
            niri_dir.join("conf/custom-window-rules.kdl"),
            "// custom window rules\n",
        )
        .unwrap();
        fs::write(niri_dir.join("conf/local.kdl"), "// local overrides\n").unwrap();
        fs::write(
            xdg_dir.join("fish/config.fish"),
            "set -gx EDITOR nvim; echo ok\n",
        )
        .unwrap();
        fs::write(xdg_dir.join("nvim/init.lua"), "vim.opt.number = true\n").unwrap();
        fs::write(xdg_dir.join("zed/settings.json"), "{\"theme\":\"Ayu\"}\n").unwrap();
        fs::write(home_dir.join(".bashrc"), "[[ $- != *i* ]] && return\n").unwrap();

        // Curated & dynamically discovered /etc files + forbidden/escaping targets
        fs::write(
            etc_dir.join("pacman.conf"),
            "[options]\nColor\nParallelDownloads = 10\n",
        )
        .unwrap();
        fs::write(etc_dir.join("fstab"), "UUID=1234 / btrfs rw 0 1\n").unwrap();
        fs::write(
            etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
            "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
            "vm.swappiness = 60\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/50-custom-net.conf"),
            "net.ipv4.tcp_fastopen = 3\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("udev/rules.d/65-niridesk-rgb.rules"),
            "SUBSYSTEM==\"hidraw\", MODE=\"0660\", TAG+=\"uaccess\"\n",
        )
        .unwrap();
        fs::write(etc_dir.join("shadow"), "root:*:19000:0:99999:7:::\n").unwrap();
        fs::write(&outside_file, "secret=1\n").unwrap();
        std::os::unix::fs::symlink(
            &outside_file,
            etc_dir.join("sysctl.d/99-escape.conf"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            etc_dir.join("shadow"),
            etc_dir.join("modprobe.d/shadow.conf"),
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir)
            .with_home_dir(&home_dir)
            .with_etc_root(&etc_dir);
        let cat = mgr.catalog();

        // 1. Niri includes isolated render-guard, custom-binds, conf/local.kdl & GPU-agnostic env description
        assert!(cat.iter().any(|e| {
            e.id == "niri.render_guard"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/render-guard.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| {
            e.id == "niri.custom_binds"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/custom-binds.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| {
            e.id == "niri.custom_window_rules"
                && e.category == ConfigCategory::NiriModules
                && e.path == niri_dir.join("conf/custom-window-rules.kdl")
                && e.exists
        }));
        assert!(cat.iter().any(|e| e.id == "niri.local" && e.exists));
        let env_entry = cat.iter().find(|e| e.id == "niri.environment").unwrap();
        assert!(!env_entry.description_en.contains("Arc B580"));
        assert!(!env_entry.description_zh.contains("Arc B580"));

        // 2. DesktopApps dotfiles discovered with exists=true/false accurately
        assert!(cat.iter().any(|e| e.id == "app.fish" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.nvim" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.bashrc" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.zed" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.yazi" && !e.exists));

        // 3. No Intel-only xe-display-stability.conf when absent; curated not duplicated by scan
        assert!(!cat.iter().any(|e| e.id == "etc.xe_psr"));
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"))
                .count(),
            1
        );
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("sysctl.d/99-niridesk-studio.conf"))
                .count(),
            1
        );

        // 4. Dynamic /etc discovery finds safe files, skips escaping/sensitive symlinks
        assert!(cat.iter().any(|e| {
            e.id == "etc.sysctl.50-custom-net.conf" && e.requires_polkit && !e.read_only
        }));
        assert!(cat.iter().any(|e| {
            e.id == "etc.udev.65-niridesk-rgb.rules" && e.requires_polkit && !e.read_only
        }));
        assert!(!cat.iter().any(|e| e.id.contains("escape")));
        assert!(!cat.iter().any(|e| e.id.contains("shadow")));

        // 5. Conditional xe-display-stability.conf appears ONLY when file exists (and is deduplicated)
        fs::write(
            etc_dir.join("modprobe.d/xe-display-stability.conf"),
            "options xe enable_psr=0\n",
        )
        .unwrap();
        let cat_with_xe = mgr.catalog();
        assert_eq!(
            cat_with_xe
                .iter()
                .filter(|e| e.path == etc_dir.join("modprobe.d/xe-display-stability.conf"))
                .count(),
            1
        );

        // 6. PlainText / Shell / Lua / JSON / Size validation
        mgr.validate_proposed_content("app.fish", "if test -n \"$HOME\"; echo hi; end\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.nvim", "local x = { a = 1 }; return x\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.bashrc", "if [[ -f ~/.bashrc ]]; then echo ok; fi\n")
            .await
            .unwrap();
        assert!(mgr.validate_proposed_content("app.zed", "{bad json").await.is_err());
        assert!(mgr.validate_proposed_content("app.bashrc", "bad\0nul").await.is_err());
        let oversized = "a".repeat(MAX_CONFIG_FILE_BYTES + 1);
        assert!(
            mgr.validate_proposed_content("app.bashrc", &oversized)
                .await
                .is_err()
        );

        // 7. Read-only /etc/fstab rejects validation & undo
        assert!(matches!(
            mgr.validate_proposed_content("etc.fstab", "x").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.undo_last_change("etc.fstab").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Verify expanded `is_sensitive_etc_path` coverage for auth, boot, and key material.
        for sensitive in [
            "/etc/pam.d/system-auth",
            "/etc/pam.d/system-auth.pacnew",
            "/etc/security/faillock.conf",
            "/etc/ssh/sshd_config",
            "/etc/ssh/sshd_config.d/10-custom.conf",
            "/etc/systemd/system/sshd.service",
            "/etc/opasswd",
            "/etc/fstab",
            "/etc/fstab.pacnew",
            "/etc/nsswitch.conf",
            "/etc/shells",
            "/etc/locale.gen",
            "/etc/machine-id",
            "/etc/ssl/private/host.p12",
            "/etc/ssl/private/host.pfx",
            "/etc/ssl/private/store.jks",
            "/etc/ssh/id_ecdsa",
            "/etc/ssh/id_dsa",
        ] {
            assert!(
                is_sensitive_etc_path(Path::new(sensitive)),
                "expected {sensitive} to be classified as sensitive"
            );
        }
        assert!(!is_sensitive_etc_path(Path::new("/etc/pacman.conf")));
        assert!(!is_sensitive_etc_path(Path::new(
            "/etc/sysctl.d/99-niridesk-studio.conf"
        )));

        // 8. Polkit staged payload + argv builder (strictly direct `install -Dm0644`, no shell, blocks sensitive paths)
        let staged = write_staged_polkit_file(b"vm.swappiness = 60\n").unwrap();
        let sysctl_entry = mgr.find_entry("etc.sysctl.50-custom-net.conf").unwrap();
        let argv = mgr
            .build_polkit_install_args(&staged.file_path, &sysctl_entry)
            .unwrap();
        assert_eq!(
            argv,
            vec![
                "install".to_string(),
                "-Dm0644".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
                sysctl_entry.path.to_string_lossy().into_owned(),
            ]
        );

        // Forged entry targeting shadow must be rejected!
        let mut forged = sysctl_entry.clone();
        forged.path = etc_dir.join("shadow");
        assert!(matches!(
            mgr.build_polkit_install_args(&staged.file_path, &forged),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        drop(staged);

        // 9. Backup creation & pruning works identically for /etc spec IDs
        let meta =
            create_config_backup_bytes(&bak_dir, "etc.pacman", b"[options]\nColor\n").unwrap();
        assert!(meta.backup_path.is_file());
        assert_eq!(mgr.list_backups("etc.pacman").len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn isolated_wave_dropins_discovery_parent_creation_backup_symlinks_and_validation() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-wave-dropins-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside = tmp.join("outside");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&etc_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir).with_etc_root(&etc_dir);

        // 1. All 5 Wave 1-6 isolated drop-ins are registered cleanly even before creation
        let initial_cat = mgr.catalog();
        for (id, cat, polkit, rel) in [
            (
                "app.niridesk_proxy",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
            ),
            (
                "app.niridesk_user_env",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
            ),
            (
                "app.pipewire_echo_cancel",
                ConfigCategory::DesktopApps,
                false,
                xdg_dir.join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf"),
            ),
            (
                "etc.modules_load_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                true,
                etc_dir.join("modules-load.d/99-niridesk-studio.conf"),
            ),
            (
                "etc.modprobe_blacklist_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                true,
                etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
            ),
        ] {
            let entry = initial_cat
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("missing catalog entry {id}"));
            assert_eq!(entry.category, cat);
            assert_eq!(entry.requires_polkit, polkit);
            assert!(!entry.read_only);
            assert!(!entry.exists);
            assert_eq!(entry.path, rel);
            assert_eq!(mgr.read_config_text(id).unwrap(), "");
            assert!(mgr.preview_diff(id, "# test\n").unwrap().contains("+# test"));
        }

        // 2. First write creates missing parent dirs (`environment.d/`, `pipewire/pipewire.conf.d/`)
        //    with strict 0600 permissions for proxy/user-env, and backs up before subsequent overwrite!
        let proxy_v1 = "HTTP_PROXY=http://127.0.0.1:7890\nNO_PROXY=localhost,127.0.0.1,::1\n";
        let proxy_v2 = "HTTP_PROXY=http://127.0.0.1:7891\nNO_PROXY=localhost,127.0.0.1,::1\n";
        assert!(
            mgr.save_config_with_backup("app.niridesk_proxy", proxy_v1)
                .await
                .unwrap()
                .is_none()
        );
        let proxy_path = xdg_dir.join("environment.d/60-niridesk-proxy.conf");
        assert_eq!(
            fs::metadata(&proxy_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let proxy_bak = mgr
            .save_config_with_backup("app.niridesk_proxy", proxy_v2)
            .await
            .unwrap();
        assert!(proxy_bak.is_some());
        mgr.undo_last_change("app.niridesk_proxy").await.unwrap();
        assert_eq!(fs::read_to_string(&proxy_path).unwrap(), proxy_v1);
        assert_eq!(
            fs::metadata(&proxy_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let user_env_v1 = "# User env\nEDITOR=nvim\nQT_QPA_PLATFORM=\"wayland;xcb\"\n";
        assert!(
            mgr.save_config_with_backup("app.niridesk_user_env", user_env_v1)
                .await
                .unwrap()
                .is_none()
        );
        let user_env_path = xdg_dir.join("environment.d/61-niridesk-user-env.conf");
        assert_eq!(
            fs::metadata(&user_env_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let echo_conf = crate::audio_profiles::render_echo_cancel_conf(
            &crate::audio_profiles::EchoCancelOptions::default(),
        );
        assert!(
            mgr.save_config_with_backup("app.pipewire_echo_cancel", &echo_conf)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            xdg_dir
                .join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf")
                .is_file()
        );

        // 3. Domain-specific safety validators catch bad inputs while permitting valid syntax
        assert!(
            mgr.validate_proposed_content("app.niridesk_proxy", "HTTP_PROXY=not-a-url\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_proxy", "BAD_LINE_WITHOUT_EQUALS\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_user_env", "bad_lower=1\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.niridesk_user_env", "EMPTY=\n")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content(
                "app.pipewire_echo_cancel",
                "context.modules = [\n  { name = libpipewire-module-echo-cancel\n"
            )
            .await
            .is_err()
        );
        mgr.validate_proposed_content("etc.modules_load_niridesk", "# boot\nntsync\ntcp_bbr\n")
            .await
            .unwrap();
        assert!(
            mgr.validate_proposed_content("etc.modules_load_niridesk", "bad;rm -rf /\n")
                .await
                .is_err()
        );
        mgr.validate_proposed_content("etc.modprobe_blacklist_niridesk", "blacklist pcspkr\n")
            .await
            .unwrap();
        assert!(matches!(
            mgr.validate_proposed_content("etc.modprobe_blacklist_niridesk", "blacklist nvme_core\n")
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.validate_proposed_content(
                "etc.modprobe_blacklist_niridesk",
                "install btrfs /bin/false\n"
            )
            .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // 4. Polkit argv validation for `/etc` drop-ins & no duplication with modprobe.d scan
        let staged = write_staged_polkit_file(b"blacklist pcspkr\n").unwrap();
        let ml_entry = mgr.find_entry("etc.modules_load_niridesk").unwrap();
        let bl_entry = mgr.find_entry("etc.modprobe_blacklist_niridesk").unwrap();
        let ml_args = mgr
            .build_polkit_install_args(&staged.file_path, &ml_entry)
            .unwrap();
        assert_eq!(ml_args[0], "install");
        assert_eq!(ml_args[1], "-Dm0644");
        assert_eq!(
            ml_args[3],
            etc_dir
                .join("modules-load.d/99-niridesk-studio.conf")
                .to_string_lossy()
        );
        let bl_args = mgr
            .build_polkit_install_args(&staged.file_path, &bl_entry)
            .unwrap();
        assert_eq!(
            bl_args[3],
            etc_dir
                .join("modprobe.d/99-niridesk-blacklist.conf")
                .to_string_lossy()
        );

        fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
        fs::write(
            etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
            "blacklist pcspkr\n",
        )
        .unwrap();
        let cat_after_etc = mgr.catalog();
        assert_eq!(
            cat_after_etc
                .iter()
                .filter(|e| e.path == etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"))
                .count(),
            1
        );

        // 5. Symlink validators block symlinked isolated user drop-ins AND escaping /etc symlinks
        fs::write(outside.join("leak.conf"), "SECRET=1\n").unwrap();
        let echo_path = xdg_dir.join("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf");
        fs::remove_file(&echo_path).unwrap();
        std::os::unix::fs::symlink(outside.join("leak.conf"), &echo_path).unwrap();
        assert!(matches!(
            mgr.read_config_text("app.pipewire_echo_cancel"),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.save_config_with_backup("app.pipewire_echo_cancel", &echo_conf)
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        fs::remove_file(etc_dir.join("modprobe.d/99-niridesk-blacklist.conf")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("leak.conf"),
            etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
        )
        .unwrap();
        assert!(matches!(
            mgr.build_polkit_install_args(&staged.file_path, &bl_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.read_config_text("etc.modprobe_blacklist_niridesk"),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        drop(staged);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn zed_jsonc_and_live_host_catalog_validate_cleanly() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-zed-jsonc-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let bak_dir = tmp.join("backups");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(xdg_dir.join("zed")).unwrap();

        let zed_jsonc = r#"// Zed settings (JSONC with comments & trailing commas)
{
  /* block comment
     spanning lines */
  "theme": "One Dark",
  "url": "https://zed.dev/docs // keep inside string",
  "languages": {
    "Rust": { "format_on_save": "on", },
  },
}
"#;
        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir);
        mgr.validate_proposed_content("app.zed", zed_jsonc)
            .await
            .expect("valid Zed JSONC must pass validation");
        let saved_bak = mgr
            .save_config_with_backup("app.zed", zed_jsonc)
            .await
            .expect("saving Zed JSONC must succeed");
        assert!(saved_bak.is_none(), "initial creation has no prior backup");
        let updated = "// updated\n{\n  \"ui_font_size\": 15,\n}\n";
        let bak2 = mgr
            .save_config_with_backup("app.zed", updated)
            .await
            .expect("updating Zed JSONC must succeed");
        assert!(bak2.is_some());
        assert_eq!(mgr.read_config_text("app.zed").unwrap(), updated);
        mgr.undo_last_change("app.zed").await.unwrap();
        assert_eq!(mgr.read_config_text("app.zed").unwrap(), zed_jsonc);

        // Broken JSONC (unclosed block comment or invalid syntax) must still fail!
        assert!(
            mgr.validate_proposed_content("app.zed", "{ /* unclosed\n\"a\": 1 }")
                .await
                .is_err()
        );
        assert!(
            mgr.validate_proposed_content("app.zed", "{ \"a\": }")
                .await
                .is_err()
        );

        let _ = fs::remove_dir_all(&tmp);

        // Non-destructive read-only validation of EVERY existing readable non-read-only config on this host!
        let live_mgr = ConfigFilesManager::from_default_paths();
        for entry in live_mgr.catalog() {
            if entry.read_only || !entry.exists {
                continue;
            }
            if let Ok(text) = live_mgr.read_config_text(&entry.id) {
                live_mgr
                    .validate_proposed_content(&entry.id, &text)
                    .await
                    .unwrap_or_else(|err| {
                        panic!(
                            "live host config {} ({}) failed self-validation: {err}",
                            entry.id,
                            entry.path.display()
                        )
                    });
            }
        }
    }
}
