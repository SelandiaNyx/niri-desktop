//! Isolated `environment.d/62-niridesk-ssh-agent.conf` drop-in writer and reader.
//!
//! - **What this file owns**:
//!   - [`SSH_AGENT_ENV_DROPIN_REL`] relative config path under `$XDG_CONFIG_HOME`.
//!   - [`write_ssh_agent_env_dropin_in`] and [`is_ssh_agent_env_dropin_enabled_in`].
//! - **Explicitly does NOT own**: Socket serving (`server.rs`), key creation (`keys.rs`), or
//!   OpenSSH frame parsing (`protocol.rs`).
//! - **Safety invariants**: Uses `fs_safe::atomic_write_bytes_strict` (`0o600`, `O_NOFOLLOW`) on
//!   enable, strict `symlink_metadata` regular-file verification before removal (I73 guard), and
//!   bounded `16 KiB` symlink-rejecting reads.

use std::fs;
use std::path::Path;

use crate::fs_safe;

use super::super::PasskeyError;

/// Isolated `environment.d` drop-in configuring `SSH_AUTH_SOCK` for user sessions.
pub const SSH_AGENT_ENV_DROPIN_REL: &str = "environment.d/62-niridesk-ssh-agent.conf";
const SSH_AGENT_ENV_CONTENT: &str = "SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock\n";

/// Enable or remove the isolated `$XDG_CONFIG_HOME/environment.d/62-niridesk-ssh-agent.conf`.
pub fn write_ssh_agent_env_dropin_in(
    xdg_config_dir: &Path,
    enabled: bool,
) -> Result<(), PasskeyError> {
    let target = xdg_config_dir.join(SSH_AGENT_ENV_DROPIN_REL);
    if enabled {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs_safe::atomic_write_bytes_strict(&target, SSH_AGENT_ENV_CONTENT.as_bytes(), 0o600, true)?;
    } else {
        match fs::symlink_metadata(&target) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(PasskeyError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "refusing to remove symlinked ssh-agent drop-in",
                )));
            }
            Ok(m) if m.is_file() => fs::remove_file(&target)?,
            Ok(_) => {
                return Err(PasskeyError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "refusing to remove non-regular ssh-agent drop-in",
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Return `true` if `environment.d/62-niridesk-ssh-agent.conf` currently exists and points to our socket.
pub fn is_ssh_agent_env_dropin_enabled_in(xdg_config_dir: &Path) -> bool {
    let target = xdg_config_dir.join(SSH_AGENT_ENV_DROPIN_REL);
    fs_safe::read_string_bounded_strict(&target, 16 * 1024, true)
        .ok()
        .is_some_and(|s| s.contains("SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock"))
}
