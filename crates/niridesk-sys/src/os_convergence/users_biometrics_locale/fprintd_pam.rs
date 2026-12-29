//! `fprintd` biometric enrollment probing (`zbus`) and idempotent `pam_fprintd.so` PAM drop-in
//! management.
//!
//! - **What this file owns**:
//!   - [`FprintdPosture`] snapshot type and [`probe_fprintd_posture`] (`net.reactivated.Fprint`
//!     owner lookup plus bounded `/etc/pam.d/*` inspection). No automatic
//!     reader activation, fingerprint enumeration or authentication.
//!   - [`patch_pam_fprintd_text`] idempotent line insertion/removal and
//!     [`configure_fprintd_pam_via_polkit`] backed-up atomic Polkit installation.
//! - **Explicitly does NOT own**: GNOME Keyring PAM auto-unlock (`system_ops/keyring_audit/`),
//!   user/group enumeration (`users_groups`), or locale/vconsole files (`locale_vconsole`).
//! - **Safety invariants**: Restricts PAM edits to `ALLOWED_FPRINTD_PAM_SERVICES`, bounds every
//!   `/etc/pam.d/*` read to 256 KiB via `read_string_bounded_strict`, and backs up before install.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::passkey::{FingerprintStatus, probe_fingerprint_service};
use crate::system_ops::SystemOpsError;

use super::super::polkit_install_bytes;

const FPRINTD_PAM_MARKER_BODY: &str = "niridesk-fprintd";
const FPRINTD_PAM_LINE: &str = "auth sufficient pam_fprintd.so # niridesk-fprintd";
const ALLOWED_FPRINTD_PAM_SERVICES: &[&str] = &["niridesk-lock", "greetd", "polkit-1"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FprintdPosture {
    #[serde(default)]
    pub fingerprint: FingerprintStatus,
    pub pam_module_installed: bool,
    pub lock_pam_enabled: bool,
    pub greetd_pam_enabled: bool,
    pub polkit_pam_enabled: bool,
}

fn strip_pam_comment(line: &str) -> (&str, Option<&str>) {
    match line.split_once('#') {
        Some((code, comment)) => (code, Some(comment)),
        None => (line, None),
    }
}

fn is_pam_auth_line(line: &str) -> bool {
    let (code, _) = strip_pam_comment(line);
    code.split_whitespace()
        .next()
        .is_some_and(|tok| matches!(tok, "auth" | "-auth"))
}

/// Extract the exact module basename from an `auth` / `-auth` PAM directive,
/// ignoring `#...` comments and supporting bracketed `[...]` control specs.
fn parse_pam_auth_module(line: &str) -> Option<&str> {
    let (code, _) = strip_pam_comment(line);
    let rest = code.trim();
    if rest.is_empty() {
        return None;
    }
    let (pam_type, after_type) = rest.split_once(char::is_whitespace)?;
    if !matches!(pam_type, "auth" | "-auth") {
        return None;
    }
    let rest = after_type.trim_start();
    if rest.is_empty() {
        return None;
    }
    // Linux-PAM allows whitespace inside bracketed control blocks such as
    // `auth [success=1 default=ignore] pam_fprintd.so`.
    let after_control = if let Some(inner) = rest.strip_prefix('[') {
        let (_, tail) = inner.split_once(']')?;
        tail.trim_start()
    } else {
        let (_, tail) = rest.split_once(char::is_whitespace)?;
        tail.trim_start()
    };
    let module_token = after_control.split_whitespace().next()?;
    Some(module_token.rsplit('/').next().unwrap_or(module_token))
}

fn pam_line_has_fprintd(line: &str) -> bool {
    parse_pam_auth_module(line) == Some("pam_fprintd.so")
}

/// Match only dedicated `# niridesk-fprintd` marker lines or `pam_fprintd.so`
/// auth directives carrying that exact trailing marker comment, so prose
/// comments or unrelated directives (e.g. `pam_unix.so`) are never removed.
fn is_managed_fprintd_line(line: &str) -> bool {
    let (code, Some(comment)) = strip_pam_comment(line) else {
        return false;
    };
    if comment.trim() != FPRINTD_PAM_MARKER_BODY {
        return false;
    }
    code.trim().is_empty() || pam_line_has_fprintd(line)
}

fn pam_has_fprintd(path: &Path) -> bool {
    crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false)
        .ok()
        .is_some_and(|s| s.lines().any(pam_line_has_fprintd))
}

/// Passive refresh. Only the bus directory and local PAM files are read.
pub async fn probe_fprintd_posture() -> FprintdPosture {
    let (pam_module_installed, lock_pam_enabled, greetd_pam_enabled, polkit_pam_enabled) =
        tokio::task::spawn_blocking(|| {
            (
                Path::new("/usr/lib/security/pam_fprintd.so").is_file(),
                pam_has_fprintd(Path::new("/etc/pam.d/niridesk-lock")),
                pam_has_fprintd(Path::new("/etc/pam.d/greetd")),
                pam_has_fprintd(Path::new("/etc/pam.d/polkit-1")),
            )
        })
        .await
        .unwrap_or((false, false, false, false));

    FprintdPosture {
        fingerprint: probe_fingerprint_service().await,
        pam_module_installed,
        lock_pam_enabled,
        greetd_pam_enabled,
        polkit_pam_enabled,
    }
}

/// Idempotently insert or remove the managed `auth sufficient pam_fprintd.so` line.
pub fn patch_pam_fprintd_text(existing: &str, enable: bool) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| !is_managed_fprintd_line(l))
        .map(ToOwned::to_owned)
        .collect();
    if enable {
        let already = lines.iter().any(|l| pam_line_has_fprintd(l));
        if !already {
            let insert_at = lines
                .iter()
                .position(|l| is_pam_auth_line(l))
                .unwrap_or(lines.len());
            lines.insert(insert_at, FPRINTD_PAM_LINE.to_string());
        }
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Safely enable or disable `pam_fprintd.so` on an allowlisted PAM service with backup + Polkit.
pub fn configure_fprintd_pam_via_polkit(service: &str, enable: bool) -> Result<(), SystemOpsError> {
    if !ALLOWED_FPRINTD_PAM_SERVICES.contains(&service) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "PAM service '{service}' is not allowlisted for fprintd governance"
        )));
    }
    let path = Path::new("/etc/pam.d").join(service);
    let existing = match crate::fs_safe::read_string_bounded_strict(&path, 256 * 1024, false) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let updated = patch_pam_fprintd_text(&existing, enable);
    polkit_install_bytes(
        &format!("pam-fprintd-{service}"),
        &path,
        updated.as_bytes(),
        "0644",
        "configure fprintd PAM",
    )
}
