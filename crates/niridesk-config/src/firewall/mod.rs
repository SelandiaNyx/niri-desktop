//! Shared firewall evidence and command grammar. The desktop receives
//! read-only observations. The administrator independently rebuilds them,
//! checks local access and accepts one narrowly scoped write. No manager
//! discovery, port scanning, network traffic or file names come from argv.

mod daemon;
mod guard;
mod inventory;
mod request;
mod runtime;
mod saved;
pub use saved::SavedPolicy;
#[cfg(test)]
mod tests;
pub mod ufw;
pub use inventory::{Command, Inspection, Rules, RuntimeProof, Verified, verify_daemon};
pub use request::{Action, Port, Request, VERSION};

pub use guard::{Managers, Unit, guard_remote, managers};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Ufw,
    Firewalld,
}

impl Backend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ufw => "ufw",
            Self::Firewalld => "firewalld",
        }
    }
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Ufw => "ufw.service",
            Self::Firewalld => "firewalld.service",
        }
    }
}

/// The standard Arch locations deliberately exclude cwd, PATH and home
/// wrappers. An unsupported layout remains readable where possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Systemctl,
    Loginctl,
    Busctl,
    Ufw,
    Offline,
    Daemon,
}

impl Tool {
    pub fn trusted(self) -> bool {
        crate::services::fixed_identity(self.path()).is_ok()
    }
    pub const fn path(self) -> &'static str {
        match self {
            Self::Systemctl => "/usr/bin/systemctl",
            Self::Loginctl => "/usr/bin/loginctl",
            Self::Busctl => "/usr/bin/busctl",
            Self::Ufw => "/usr/bin/ufw",
            Self::Offline => "/usr/bin/firewall-offline-cmd",
            Self::Daemon => "/usr/bin/firewalld",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    Config,
    Defaults,
    Ipv4,
    Ipv6,
}

impl File {
    /// Same descriptor and mode checks on both sides of the privilege
    /// boundary. A user symlink or special node is never followed.
    pub fn load(self) -> Result<String> {
        let path = std::path::Path::new(self.path());
        let parent = path.parent().ok_or(Issue::Unreadable)?;
        let name = path.file_name().ok_or(Issue::Unreadable)?;
        let image = niridesk_fs::transaction::Directory::open(parent, 0)
            .and_then(|dir| dir.read(name, self.limit()))
            .map_err(|_| Issue::Unreadable)?
            .ok_or(Issue::Unreadable)?;
        String::from_utf8(image.data).map_err(|_| Issue::Unreadable)
    }
    pub const fn path(self) -> &'static str {
        match self {
            Self::Config => "/etc/ufw/ufw.conf",
            Self::Defaults => "/etc/default/ufw",
            Self::Ipv4 => "/etc/ufw/user.rules",
            Self::Ipv6 => "/etc/ufw/user6.rules",
        }
    }
    pub const fn limit(self) -> usize {
        match self {
            Self::Config | Self::Defaults => 64 * 1024,
            _ => 512 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Unreadable,
    RemoteAccess,
    Conflict,
    Stale,
    Protected,
    Invalid,
    Failed,
    Unverified,
}

pub type Result<T> = std::result::Result<T, Issue>;

/// Only the caller provides these operations. Neither the target nor the
/// administrator accepts a command, path, bus name or environment from IPC.
pub trait Monitor {
    fn actor(&self) -> u32;
    fn installed(&self, tool: Tool) -> bool;
    fn read(&mut self, file: File) -> Result<String>;
    fn policy(&self, _active: Option<&str>) -> Result<SavedPolicy> {
        Err(Issue::Unreadable)
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> Result<String>;
}
