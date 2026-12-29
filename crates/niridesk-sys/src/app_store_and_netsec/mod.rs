//! Modular Arch Linux Curated App Store, Live Repository & AUR Search, Snapper-Backed
//! System Upgrade, Listening Port Inspector, Host Firewall Control, and User Account / Greeter
//! Sync facade for `niridesk-sys`.
//!
//! Decomposed into cohesive, fault-isolated submodules under
//! `crates/niridesk-sys/src/app_store_and_netsec/`:
//! - `catalog_store`: 6-category 32-app everyday Arch GUI store catalog and `<5ms` zero-spawn
//!   `/var/lib/pacman/local` installed-package DB probe.
//! - `repo_upgrade`: Live `pacman`/`paru`/`yay -Ss` search parser & validator, strict Arch package
//!   name and 38-package core-OS uninstallation guard, Polkit install/uninstall (`-Syu --needed`
//!   and `-R`, never `-Sy` or `-Rns`), and optional Snapper pre-upgrade snapshot + full upgrade.
//! - `firewall_ports`: Live `ss -H -tulpn` TCP/UDP listening socket & process probe plus unified
//!   `ufw` / `firewalld` rule parser (unprivileged `/etc/ufw/user{,6}.rules` + `firewall-cmd`)
//!   and Polkit rule mutations.
//! - `account_greeter`: User account metadata (`/etc/passwd`, `getpwuid_r`, `id -Gn`), `/etc/shells`
//!   parser & Polkit `chsh` builder, and `greetd` backdrop validation & Polkit `install -Dm0644`.
//! - `tests`: Isolated unit test suite covering catalog probing, search parsing, Polkit guardrails,
//!   socket/firewall parsing, shell/greeter validation, and async input validation.
//!
//! - **Explicitly does NOT touch**: GTK4/Libadwaita Studio UI files (`crates/niridesk-studio/`),
//!   `crates/niridesk-sys/src/system_ops/`, Niri KDL files, `/etc/sudoers`, or `/etc/shadow`.
//! - **Safety & facade parity**: This `mod.rs` owns ONLY shared bounded subprocess/Polkit
//!   primitives (`command_in_path`, `strip_ansi_escapes`, `run_pkexec_captured`,
//!   `run_pkexec_strict`) and 100% unchanged `pub use` re-exports so `niridesk-sys/src/lib.rs`,
//!   `niridesk-studio`, and all callers require zero import or signature changes.

pub mod account_greeter;
pub mod catalog_store;
pub mod firewall_ports;
pub mod host_controls;
pub mod repo_upgrade;

#[cfg(test)]
mod tests;

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use crate::system_ops::SystemOpsError;

pub(super) const SHORT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const POLKIT_SHORT_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

/// Return `true` for the canonical 17 Unicode Bidi control/isolate marks and invisible zero-width
/// format chars (`U+061C`, `U+200B..=200F`, `U+202A..=202E`, `U+2060`, `U+2066..=2069`, `U+FEFF`).
pub(super) const fn is_bidi_or_format_char(ch: char) -> bool {
    crate::text_sanitize::is_bidi_or_invisible_format(ch)
}

/// Strip ANSI OSC (`\x1b]...\x07` or `\x1b]...\x1b\\`) and CSI (`\x1b[...[@-~]`) escape sequences,
/// halting unterminated sequences at `\n` so subsequent lines are never swallowed.
pub(super) fn strip_ansi_escapes(raw: &str) -> String {
    if !raw.contains('\x1b') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&']') {
            chars.next();
            while let Some(osc_ch) = chars.next() {
                if osc_ch == '\n' {
                    out.push('\n');
                    break;
                }
                if osc_ch == '\x07' {
                    break;
                }
                if osc_ch == '\x1b' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        } else if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for seq_ch in chars.by_ref() {
                if seq_ch == '\n' {
                    out.push('\n');
                    break;
                }
                if ('@'..='~').contains(&seq_ch) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Strip ANSI escapes and canonical Bidi/format chars, collapsing whitespace BEFORE `is_control()`
/// (so `\t`/`\n`/`\r`/`\x0B`/`\x0C` become spaces instead of gluing tokens), capped at `max_chars`.
pub(super) fn sanitize_single_line_bounded(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    let no_ansi = strip_ansi_escapes(raw);
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in no_ansi.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`/`\n`/`\r`/`\x0B`/`\x0C` match both.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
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

fn is_polkit_auth_denial(code: i32, stderr: &str) -> bool {
    // Only exit code 126 means the user dismissed/cancelled the Polkit dialog; 127 indicates
    // helper/agent/exec failure (mapped distinctly inside `crate::polkit::PkexecError`).
    if code == 126 {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("dismissed")
}

pub(super) struct CapturedCommandOutput {
    pub(super) success: bool,
    pub(super) code: i32,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

pub(super) async fn run_pkexec_captured(
    args: &[String],
    timeout: Duration,
    op_label: &str,
) -> Result<CapturedCommandOutput, SystemOpsError> {
    let out = match crate::polkit::run_pkexec_async(args, timeout, op_label).await {
        Ok(o) => o,
        Err(crate::polkit::PkexecError::NotFound) => {
            return Err(SystemOpsError::CommandFailed(
                "pkexec is not available for privileged system operations".into(),
            ));
        }
        Err(crate::polkit::PkexecError::Dismissed) => {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            ));
        }
        Err(crate::polkit::PkexecError::AuthOrExecFailed(msg)) => {
            return Err(SystemOpsError::CommandFailed(msg));
        }
        Err(other) => return Err(SystemOpsError::CommandFailed(other.to_string())),
    };

    let code = out.status.code().unwrap_or(-1);
    let stderr_str = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        if code == 127 {
            return Err(SystemOpsError::CommandFailed(
                crate::polkit::PkexecError::from_exit(127, stderr_str.trim()).to_string(),
            ));
        }
        if is_polkit_auth_denial(code, &stderr_str) {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            ));
        }
    }

    Ok(CapturedCommandOutput {
        success: out.status.success(),
        code,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

pub(super) async fn run_pkexec_strict(
    args: &[String],
    timeout: Duration,
    op_label: &str,
) -> Result<String, SystemOpsError> {
    let cap = run_pkexec_captured(args, timeout, op_label).await?;
    if !cap.success {
        let stderr = sanitize_single_line_bounded(&String::from_utf8_lossy(&cap.stderr), 512);
        let stdout = sanitize_single_line_bounded(&String::from_utf8_lossy(&cap.stdout), 512);
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{op_label} exited with status {}", cap.code)
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }
    Ok(String::from_utf8_lossy(&cap.stdout).trim().to_string())
}

pub use account_greeter::{
    LoginShellError, LoginShellOverview, LoginShellReview, LoginShellUpdate, probe_login_shell,
    GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH, UserAccountInfo,
    build_chsh_args_with_shells, build_greeter_wallpaper_install_args, parse_etc_passwd_for_uid,
    parse_etc_shells, probe_user_account_info, set_user_login_shell_via_polkit,
    sync_wallpaper_to_greeter_via_polkit, validate_greeter_wallpaper_source,
    validate_posix_username,
};
pub use catalog_store::{
    CuratedAppCategory, CuratedAppEntry, curated_app_store_catalog, probe_curated_app_store,
    probe_curated_app_store_in, probe_installed_package_names_in,
};
pub use firewall_ports::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, ListeningPortInfo,
    apply_firewall_port_rule_via_polkit, build_apply_firewall_port_rule_args,
    build_delete_firewalld_port_rule_args, build_delete_ufw_rule_args,
    delete_firewalld_port_rule_via_polkit, delete_ufw_rule_via_polkit, parse_firewalld_list_ports,
    parse_ss_tulpn_output, parse_ufw_status_numbered, parse_ufw_user_rules, probe_firewall_rules,
    probe_listening_ports,
};
pub use repo_upgrade::{
    CacheCleanupPlan, preview_cache_cleanup,
    DesktopPackage, InstallPlan, InstallTarget, PackageError, RemovalPlan, RemovalScope, RemovalTarget,
    preview_package_install, preview_repository_install, preview_package_removal, preview_replacement_removal, probe_desktop_package,
    PROTECTED_CORE_PACKAGES, PackageOpOutcome, RepoSearchResult,
    build_polkit_install_packages_args, build_polkit_snapper_pre_upgrade_args,
    build_polkit_system_upgrade_args, build_polkit_uninstall_packages_args,
    install_official_packages_via_polkit, is_protected_core_package, parse_pacman_ss_output,
    run_safe_system_upgrade_via_polkit, SystemUpgradePlan, UpgradeFailure, preview_system_upgrade, search_arch_packages, uninstall_packages_via_polkit,
    validate_arch_package_name, validate_arch_search_query,
};
