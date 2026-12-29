//! Local-only account discovery, one supplemental-group change or the
//! caller's own login shell. The two typed requests cannot be interchanged.
//!
//! This contract is shared by the read-only Studio backend and a separate
//! one-shot account helper. No NSS enumeration, group creation, password
//! changes or commands. A public snapshot cannot attest to login state.
//! Only the authorized helper checks shadow and gshadow just before exec.

mod catalog;
mod files;
mod login_shell;
mod request;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use files::{GPASSWD, trusted_gpasswd};
pub use login_shell::{CHSH, LoginShellCatalog, LoginShellRequest, trusted_chsh};
pub use request::{AUTH_TIMEOUT, MembershipRequest, authorization_tick};

pub const MANAGED_DESKTOP_GROUPS: &[&str] = &[
    "wheel", "video", "input", "render", "docker", "libvirt", "tss",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountError {
    Unreadable,
    UnsupportedPolicy,
    Ambiguous,
    UnknownUser,
    UnknownGroup,
    PrimaryGroup,
    LastAdministrator,
    OtherAdministratorRequired,
    NoChange,
    Changed,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Absent,
    Primary,
    Supplementary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedUserAccount {
    pub username: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
    pub groups: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct Group {
    gid: u32,
    shadowed: bool,
    members: BTreeSet<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LocalAccounts {
    users: Vec<ManagedUserAccount>,
    groups: BTreeMap<String, Group>,
    /// Fingerprints of file identity metadata only. Never derive a token
    /// from password fields, shadow data, NSS records or a user's home.
    identity_version: String,
    group_version: String,
}

impl LocalAccounts {
    pub fn users(&self) -> &[ManagedUserAccount] {
        &self.users
    }

    pub fn user(&self, name: &str) -> Result<&ManagedUserAccount, AccountError> {
        self.users
            .iter()
            .find(|u| u.username == name)
            .ok_or(AccountError::UnknownUser)
    }

    fn group(&self, name: &str) -> Result<&Group, AccountError> {
        if !MANAGED_DESKTOP_GROUPS.contains(&name) {
            return Err(AccountError::UnknownGroup);
        }
        self.groups
            .get(name)
            .filter(|g| g.shadowed && safe_id(g.gid))
            .ok_or(AccountError::UnknownGroup)
    }

    pub fn private_group_id(&self) -> Option<u32> {
        self.groups.get("shadow").map(|g| g.gid)
    }

    pub fn group_members(&self, name: &str) -> Result<&BTreeSet<String>, AccountError> {
        Ok(&self.group(name)?.members)
    }

    pub fn membership(&self, username: &str, group: &str) -> Result<Membership, AccountError> {
        let user = self.user(username)?;
        let entry = self.group(group)?;
        if user.gid == entry.gid {
            Ok(Membership::Primary)
        } else if entry.members.contains(username) {
            Ok(Membership::Supplementary)
        } else {
            Ok(Membership::Absent)
        }
    }

    /// This is only the public precheck. The helper must also establish
    /// that a remaining interactive administrator is not locked or expired.
    pub fn check(&self, username: &str, group: &str, add: bool) -> Result<(), AccountError> {
        let membership = self.membership(username, group)?;
        if membership == Membership::Primary {
            return Err(AccountError::PrimaryGroup);
        }
        if add != (membership == Membership::Absent) {
            return Err(AccountError::NoChange);
        }
        if group == "wheel"
            && !add
            && !self
                .users
                .iter()
                .any(|u| u.username != username && u.groups.iter().any(|g| g == "wheel"))
        {
            return Err(AccountError::LastAdministrator);
        }
        Ok(())
    }
}

// systemd reserves the 16-bit tail for homed, mapped users, greeters,
// DynamicUser and nobody. Keep custom local ranges outside that tail but
// exclude containers, foreign UID mappings and invalid sentinel values.
fn safe_id(id: u32) -> bool {
    matches!(id,1..=60_000 | 65_536..=524_287 | 1_879_048_192..=2_147_352_575 | 2_147_418_112..=2_147_483_647)
}

fn valid_user(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .as_bytes()
            .first()
            .is_some_and(|&b| b.is_ascii_alphabetic() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !matches!(name, "root" | "nobody" | "nfsnobody")
}

fn decimal(raw: &str) -> Option<u32> {
    let id = raw.parse::<u32>().ok()?;
    (id.to_string() == raw && id != u32::MAX).then_some(id)
}
