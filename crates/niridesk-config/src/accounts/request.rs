//! Immutable identity and before-state proof for one membership change.
//! The token detects stale previews. It never grants access. The helper
//! reconstructs the request from trusted local databases under its lock.

use super::{AccountError, LocalAccounts, MANAGED_DESKTOP_GROUPS, decimal, safe_id, valid_user};
use crate::proof;
use rustix::time::{ClockId, clock_gettime};
use std::time::Duration;

pub const AUTH_TIMEOUT: Duration = Duration::from_secs(45);

/// Shared boot-time clock. Suspend and a very slow authorization must not
/// allow an old confirmation to start a write after Studio gave up waiting.
pub fn authorization_tick() -> i64 {
    clock_gettime(ClockId::Boottime).tv_sec
}

#[derive(Clone, PartialEq, Eq)]
pub struct MembershipRequest {
    username: String,
    uid: u32,
    primary: u32,
    group: String,
    gid: u32,
    add: bool,
    version: String,
}

impl LocalAccounts {
    pub fn prepare(
        &self,
        username: &str,
        group: &str,
        add: bool,
    ) -> Result<MembershipRequest, AccountError> {
        self.check(username, group, add)?;
        let user = self.user(username)?;
        let gid = self.group(group)?.gid;
        let joined = format!("{}:{}", self.identity_version, self.group_version);
        Ok(MembershipRequest {
            username: username.to_owned(),
            uid: user.uid,
            primary: user.gid,
            group: group.to_owned(),
            gid,
            add,
            version: proof::content("account-membership-v1", Some(&joined)),
        })
    }
}

impl MembershipRequest {
    pub fn username(&self) -> &str {
        &self.username
    }
    pub fn uid(&self) -> u32 {
        self.uid
    }
    pub fn group(&self) -> &str {
        &self.group
    }
    pub fn gid(&self) -> u32 {
        self.gid
    }
    pub fn add(&self) -> bool {
        self.add
    }

    pub fn arguments(&self) -> [String; 8] {
        [
            "membership-v1".into(),
            if self.add { "add" } else { "remove" }.into(),
            self.username.clone(),
            self.uid.to_string(),
            self.primary.to_string(),
            self.group.clone(),
            self.gid.to_string(),
            self.version.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, operation, user, uid, primary, group, gid, token] = args else {
            return None;
        };
        if version != "membership-v1"
            || !valid_user(user)
            || !MANAGED_DESKTOP_GROUPS.contains(&group.as_str())
            || !proof::is_token(token)
        {
            return None;
        }
        let add = match operation.as_str() {
            "add" => true,
            "remove" => false,
            _ => return None,
        };
        let uid = decimal(uid)?;
        let primary = decimal(primary)?;
        let gid = decimal(gid)?;
        if !safe_id(uid) || !safe_id(primary) || !safe_id(gid) || primary == gid {
            return None;
        }
        Some(Self {
            username: user.clone(),
            uid,
            primary,
            group: group.clone(),
            gid,
            add,
            version: token.clone(),
        })
    }

    /// Polkit authenticates an administrator but does not attest that a
    /// different wheel account can currently start a local session. Never
    /// treat a second name or an apparently unlocked record as sufficient
    /// reason to let the calling account demote itself. The helper derives
    /// the caller from PKEXEC_UID, independently of this public preflight.
    pub fn check_actor(&self, current: &LocalAccounts, uid: u32) -> Result<(), AccountError> {
        let actor = current
            .users
            .iter()
            .find(|u| u.uid == uid)
            .ok_or(AccountError::UnknownUser)?;
        if self.group == "wheel"
            && !self.add
            && (actor.uid == self.uid || !actor.groups.iter().any(|g| g == "wheel"))
        {
            return Err(AccountError::OtherAdministratorRequired);
        }
        Ok(())
    }

    pub fn validate(&self, current: &LocalAccounts) -> Result<(), AccountError> {
        let approved = current.prepare(&self.username, &self.group, self.add)?;
        if *self != approved {
            return Err(AccountError::Changed);
        }
        Ok(())
    }

    /// Postcondition: exactly one supplementary membership changed.
    /// Unknown database side effects or an unrelated concurrent change
    /// invalidate the receipt and prevent blind automatic compensation.
    pub fn verify(
        &self,
        before: &LocalAccounts,
        after: &LocalAccounts,
    ) -> Result<(), AccountError> {
        self.validate(before)?;
        if before.identity_version != after.identity_version
            || before.users.len() != after.users.len()
        {
            return Err(AccountError::Unverified);
        }
        let mut groups = before.groups.clone();
        let target = groups
            .get_mut(&self.group)
            .ok_or(AccountError::UnknownGroup)?;
        if self.add {
            target.members.insert(self.username.clone());
        } else {
            target.members.remove(&self.username);
        }
        if groups != after.groups {
            return Err(AccountError::Unverified);
        }
        for (old, new) in before.users.iter().zip(&after.users) {
            if old.uid != new.uid
                || old.username != new.username
                || old.home != new.home
                || old.gid != new.gid
                || old.shell != new.shell
                || old.gecos != new.gecos
            {
                return Err(AccountError::Unverified);
            }
        }
        Ok(())
    }
}
