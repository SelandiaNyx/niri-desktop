//! Async bounded D-Bus Secret Service probe and transactional single-Polkit PAM remediation.
//!
//! - **Owns**: [`probe_keyring_audit`], [`configure_greetd_keyring_pam_via_polkit`], and
//!   [`build_polkit_pam_install_args`].
//! - **Does NOT own**: Pure classifiers (`types.rs`) or PAM line patchers (`pam_rules.rs`).
//! - **Safety boundaries**:
//!   - Runs read-only filesystem checks inside `spawn_blocking` and wraps the entire D-Bus session
//!     probe in a `2 s` timeout so hung Secret Service daemons degrade cleanly to `Indeterminate`.
//!   - Privileged installer re-verifies `[ ! -L "$dst" ]` immediately before `mv -f` (closing the
//!     TOCTOU symlink window) and installs an `EXIT` trap removing any lingering temp file.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zbus::{Connection, OwnedObjectPath, Proxy};

use super::super::{
    SystemOpsError, command_in_path, create_config_backup_bytes, run_pkexec_args,
    write_staged_polkit_file,
};
use super::pam_rules::{
    default_login_keyring_file_path, inspect_keyring_pam_status_in, render_greetd_pam_with_keyring,
    render_passwd_pam_with_keyring,
};
use super::types::{
    GREETD_GREETER_PAM_TEMPLATE, KeyringAuditReport, KeyringPamApplyOutcome, KeyringUnlockState,
    LOGIN_COLLECTION_PATH, PAM_GNOME_KEYRING_MODULE_PATH, classify_keyring_state,
};
use crate::db::state_root_dir;

const DBUS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Build the `pkexec /usr/bin/sh -eu -c ...` argument list for atomic root-owned PAM installs
/// with a pre-`mv` symlink check (`[ ! -L "$dst" ]`) and cleanup trap on error.
pub(super) fn build_polkit_pam_install_args(pairs: &[(String, String)]) -> Vec<String> {
    let mut args = vec![
        "/usr/bin/sh".to_string(),
        "-eu".to_string(),
        "-c".to_string(),
        r#"tmp=""
cleanup() { [ -z "$tmp" ] || rm -f -- "$tmp"; }
trap cleanup EXIT
while [ "$#" -ge 2 ]; do
  src="$1"; dst="$2"; shift 2
  [ ! -L "$dst" ] || { echo "refusing symlink destination: $dst" >&2; exit 1; }
  tmp="${dst}.niridesk-tmp.$$"
  install -m 0644 -o root -g root -- "$src" "$tmp"
  [ ! -L "$dst" ] || { echo "refusing symlink destination: $dst" >&2; exit 1; }
  mv -f -- "$tmp" "$dst"
  tmp=""
done"#
            .to_string(),
        "_".to_string(),
    ];
    for (src, dst) in pairs {
        args.push(src.clone());
        args.push(dst.clone());
    }
    args
}

async fn query_secret_service_state()
-> (bool, Option<bool>, Option<Option<String>>, Option<bool>) {
    let Ok(conn) = Connection::session().await else {
        return (false, None, None, None);
    };

    let service_has_owner = if let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await
        && let Ok(name) = zbus::names::BusName::try_from("org.freedesktop.secrets")
    {
        dbus.name_has_owner(name).await.ok()
    } else {
        None
    };

    if service_has_owner != Some(true) {
        return (true, service_has_owner, None, None);
    }

    let collection_resolved = match Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await
    {
        Ok(svc_proxy) => {
            let mut resolved: Option<Option<String>> = None;
            if let Ok(cols) = svc_proxy
                .get_property::<Vec<OwnedObjectPath>>("Collections")
                .await
            {
                if cols.iter().any(|p| p.as_str() == LOGIN_COLLECTION_PATH) {
                    resolved = Some(Some(LOGIN_COLLECTION_PATH.to_string()));
                } else {
                    match svc_proxy
                        .call::<_, _, OwnedObjectPath>("ReadAlias", &("default",))
                        .await
                    {
                        Ok(alias_path) if alias_path.as_str() != "/" => {
                            resolved = Some(Some(alias_path.as_str().to_string()));
                        }
                        Ok(_) | Err(_) => {
                            resolved = Some(None);
                        }
                    }
                }
            }
            resolved
        }
        Err(_) => None,
    };

    let login_collection_path = collection_resolved.as_ref().and_then(|inner| inner.clone());
    let collection_locked = if let Some(ref col_path) = login_collection_path {
        if let Ok(col_proxy) = Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            col_path.as_str(),
            "org.freedesktop.Secret.Collection",
        )
        .await
        {
            col_proxy.get_property::<bool>("Locked").await.ok()
        } else {
            None
        }
    } else {
        None
    };

    (true, Some(true), collection_resolved, collection_locked)
}

/// Probe host GNOME Keyring / Secret Service 6-state unlock status and PAM configuration.
///
/// Purely read-only: never invokes `pkexec`, never unlocks or mutates user keyrings, offloads FS
/// checks via `spawn_blocking`, and bounds the D-Bus probe to `2 s`.
pub async fn probe_keyring_audit() -> KeyringAuditReport {
    let (daemon_installed, pam, login_keyring_file_exists) = tokio::task::spawn_blocking(|| {
        let daemon_installed = command_in_path("gnome-keyring-daemon")
            || Path::new("/usr/bin/gnome-keyring-daemon").is_file();
        let pam = inspect_keyring_pam_status_in(
            Path::new("/etc/pam.d"),
            Path::new(PAM_GNOME_KEYRING_MODULE_PATH),
        );
        let exists = default_login_keyring_file_path().is_some_and(|p| p.is_file());
        (daemon_installed, pam, exists)
    })
    .await
    .unwrap_or_default();

    let (dbus_connected, service_has_owner, collection_resolved, collection_locked) =
        tokio::time::timeout(DBUS_PROBE_TIMEOUT, query_secret_service_state())
            .await
            .unwrap_or((true, None, None, None));

    let login_collection_path = collection_resolved.as_ref().and_then(|inner| inner.clone());
    let state = classify_keyring_state(
        daemon_installed,
        pam.pam_module_installed,
        dbus_connected,
        service_has_owner,
        collection_resolved.as_ref().map(|opt| opt.as_deref()),
        collection_locked,
    );

    // Keep state consistent when D-Bus failed and neither daemon nor PAM module exists.
    let final_state = if !dbus_connected && !daemon_installed && !pam.pam_module_installed {
        KeyringUnlockState::NotInstalled
    } else {
        state
    };

    KeyringAuditReport {
        state: final_state,
        daemon_installed,
        service_has_owner: service_has_owner == Some(true),
        login_collection_path,
        login_keyring_file_exists,
        pam,
    }
}

fn reject_symlink_path(path: &Path) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked PAM file: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Configure GNOME Keyring PAM login auto-unlock (`/etc/pam.d/greetd`), isolated greeter stack
/// (`/etc/pam.d/greetd-greeter`), and password sync (`/etc/pam.d/passwd`) in a single Polkit
/// transaction with automatic backup under `$XDG_STATE_HOME/niridesk/config-backups/`.
///
/// Strictly independent of Polkit agent/service remediation and never modifies
/// `~/.local/share/keyrings/login.keyring`.
pub async fn configure_greetd_keyring_pam_via_polkit()
-> Result<KeyringPamApplyOutcome, SystemOpsError> {
    let pam_module = Path::new(PAM_GNOME_KEYRING_MODULE_PATH);
    if !pam_module.is_file() {
        return Err(SystemOpsError::Validation(format!(
            "GNOME Keyring PAM module not found at {PAM_GNOME_KEYRING_MODULE_PATH}"
        )));
    }

    let pam_dir = Path::new("/etc/pam.d");
    let greetd_path = pam_dir.join("greetd");
    let greeter_path = pam_dir.join("greetd-greeter");
    let passwd_path = pam_dir.join("passwd");

    reject_symlink_path(&greetd_path)?;
    reject_symlink_path(&greeter_path)?;
    reject_symlink_path(&passwd_path)?;

    let backups_root = state_root_dir().join("config-backups");
    let mut staged_ops: Vec<(super::super::config_manager::StagedPolkitFile, String)> = Vec::new();
    let mut backup_paths: Vec<PathBuf> = Vec::new();
    let mut updated_files: Vec<String> = Vec::new();

    if greetd_path.is_file() {
        let orig = crate::fs_safe::read_string_bounded_strict(&greetd_path, 256 * 1024, true)?;
        let patched = render_greetd_pam_with_keyring(&orig)?;
        if patched != orig {
            let bak = create_config_backup_bytes(&backups_root, "pam-greetd", orig.as_bytes())?;
            backup_paths.push(bak.backup_path);
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/greetd".to_string()));
            updated_files.push("/etc/pam.d/greetd".to_string());
        }
        if !greeter_path.exists() {
            let staged = write_staged_polkit_file(GREETD_GREETER_PAM_TEMPLATE.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/greetd-greeter".to_string()));
            updated_files.push("/etc/pam.d/greetd-greeter".to_string());
        }
    }

    if passwd_path.is_file() {
        let orig = crate::fs_safe::read_string_bounded_strict(&passwd_path, 256 * 1024, true)?;
        let patched = render_passwd_pam_with_keyring(&orig)?;
        if patched != orig {
            let bak = create_config_backup_bytes(&backups_root, "pam-passwd", orig.as_bytes())?;
            backup_paths.push(bak.backup_path);
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/passwd".to_string()));
            updated_files.push("/etc/pam.d/passwd".to_string());
        }
    }

    if staged_ops.is_empty() {
        return Ok(KeyringPamApplyOutcome {
            updated_files,
            backup_paths,
            already_configured: true,
        });
    }

    let pairs: Vec<(String, String)> = staged_ops
        .iter()
        .map(|(staged, dst)| (staged.file_path.to_string_lossy().into_owned(), dst.clone()))
        .collect();
    let args = build_polkit_pam_install_args(&pairs);
    run_pkexec_args(&args).await?;

    Ok(KeyringPamApplyOutcome {
        updated_files,
        backup_paths,
        already_configured: false,
    })
}
