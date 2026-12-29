//! Local account cards and verified, reversible supplemental memberships.
//!
//! Reads fixed public account files through niridesk-config. Every action
//! binds UID, primary GID, target GID and starting revision. Only the
//! installed dedicated helper can perform the final private-state checks.
//! Never enumerate NSS, trust a caller-supplied admin count or pass through
//! a free-form privileged command.

use std::path::Path;
use std::sync::Arc;

use niridesk_config::accounts::{
    AUTH_TIMEOUT, LocalAccounts, MembershipRequest, authorization_tick, trusted_gpasswd,
};
pub use niridesk_config::accounts::{
    AccountError, MANAGED_DESKTOP_GROUPS, ManagedUserAccount, Membership,
};

use crate::polkit::{PkexecError, run_pkexec_strict_async, trusted_executable};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupError {
    Policy(AccountError),
    MissingHelper,
    Cancelled,
    Denied,
    Locked,
    PrivateState,
    TimedOut,
    PartialChange,
    Failed,
}

impl From<AccountError> for GroupError {
    fn from(error: AccountError) -> Self {
        Self::Policy(error)
    }
}

#[derive(Clone)]
pub struct AccountsOverview {
    actor: u32,
    source: Arc<LocalAccounts>,
    helper: Option<&'static str>,
}

#[derive(Clone)]
pub struct GroupReview {
    source: Arc<LocalAccounts>,
    request: MembershipRequest,
    helper: &'static str,
}

pub struct GroupUpdate {
    pub snapshot: AccountsOverview,
    /// Session-only inverse. Never store membership or shadow data in a
    /// history file. The inverse has the same guards as a normal change.
    pub undo: Option<GroupReview>,
}

impl AccountsOverview {
    /// Synchronous trusted reads. Studio dispatches this on a worker.
    pub fn open() -> Result<Self, GroupError> {
        let source = Arc::new(LocalAccounts::read()?);
        let helper = [
            "/usr/local/bin/niridesk-accounts",
            "/usr/bin/niridesk-accounts",
        ]
        .into_iter()
        .find(|path| trusted_executable(Path::new(path)))
        .filter(|_| trusted_gpasswd());
        Ok(Self {
            actor: crate::fs_safe::real_uid(),
            source,
            helper,
        })
    }

    pub fn users(&self) -> &[ManagedUserAccount] {
        self.source.users()
    }
    pub fn helper_available(&self) -> bool {
        self.helper.is_some()
    }

    pub fn membership(&self, username: &str, group: &str) -> Result<Membership, GroupError> {
        self.source.membership(username, group).map_err(Into::into)
    }

    pub fn check(&self, username: &str, group: &str, add: bool) -> Result<(), GroupError> {
        self.review(username, group, add).map(|_| ())
    }

    pub fn review(
        &self,
        username: &str,
        group: &str,
        add: bool,
    ) -> Result<GroupReview, GroupError> {
        let request = self.source.prepare(username, group, add)?;
        request.check_actor(&self.source, self.actor)?;
        Ok(GroupReview {
            source: Arc::clone(&self.source),
            request,
            helper: self.helper.ok_or(GroupError::MissingHelper)?,
        })
    }
}

impl GroupReview {
    pub fn username(&self) -> &str {
        self.request.username()
    }
    pub fn uid(&self) -> u32 {
        self.request.uid()
    }
    pub fn group(&self) -> &str {
        self.request.group()
    }
    pub fn gid(&self) -> u32 {
        self.request.gid()
    }
    pub fn add(&self) -> bool {
        self.request.add()
    }

    pub fn valid_for(&self, current: &AccountsOverview) -> bool {
        current.helper == Some(self.helper)
            && current.source == self.source
            && self.request.validate(&current.source).is_ok()
            && self
                .request
                .check_actor(&current.source, current.actor)
                .is_ok()
    }

    fn arguments(&self, current: &AccountsOverview) -> Result<Vec<String>, GroupError> {
        if !self.valid_for(current) {
            return Err(AccountError::Changed.into());
        }
        let mut argv = vec![self.helper.to_owned()];
        argv.extend(self.request.arguments());
        argv.push(authorization_tick().to_string());
        Ok(argv)
    }

    fn checked_result(self, current: AccountsOverview) -> Result<GroupUpdate, GroupError> {
        self.request.verify(&self.source, &current.source)?;
        let undo = current
            .review(self.username(), self.group(), !self.add())
            .ok();
        Ok(GroupUpdate {
            snapshot: current,
            undo,
        })
    }

    fn reconcile(
        self,
        command: Result<(), GroupError>,
        after: Result<AccountsOverview, GroupError>,
    ) -> Result<GroupUpdate, GroupError> {
        let after = after.map_err(|_| GroupError::Policy(AccountError::Unverified))?;
        if let Err(error) = command {
            // Writing /etc/group and /etc/gshadow is not one atomic
            // operation. Even an interrupted helper may have changed the
            // public membership. Never offer an automatic rollback when
            // private consistency has not been established.
            if self.source != after.source {
                if self.request.verify(&self.source, &after.source).is_ok() {
                    return Err(GroupError::PartialChange);
                }
                return Err(AccountError::Unverified.into());
            }
            return Err(error);
        }
        self.checked_result(after)
    }

    /// Run after explicit confirmation. Authentication can take time.
    /// Recheck in Studio before invoking pkexec and again inside the
    /// helper. A process exit alone never counts as success.
    pub async fn apply(self) -> Result<GroupUpdate, GroupError> {
        let before = read_async().await?;
        let argv = self.arguments(&before)?;
        let command = run_pkexec_strict_async(&argv, AUTH_TIMEOUT, "account membership")
            .await
            .map(|_| ())
            .map_err(classify);
        self.reconcile(command, read_async().await)
    }
}

async fn read_async() -> Result<AccountsOverview, GroupError> {
    tokio::task::spawn_blocking(AccountsOverview::open)
        .await
        .unwrap_or(Err(GroupError::Policy(AccountError::Unreadable)))
}

/// The helper and Polkit report narrow exit codes. Never forward private
/// diagnostics or a translated CLI error to the user interface.
fn classify(error: PkexecError) -> GroupError {
    match error {
        PkexecError::Dismissed => GroupError::Cancelled,
        PkexecError::NotFound => GroupError::MissingHelper,
        PkexecError::AuthOrExecFailed(_) => GroupError::Denied,
        PkexecError::TimedOut { .. } => GroupError::TimedOut,
        PkexecError::CommandFailed { code, .. } => match code {
            65 => AccountError::Changed.into(),
            66 => GroupError::PrivateState,
            67 => GroupError::Locked,
            68 => AccountError::LastAdministrator.into(),
            69 => GroupError::MissingHelper,
            70 => GroupError::Denied,
            71 => GroupError::TimedOut,
            72 => AccountError::Unverified.into(),
            74 => AccountError::OtherAdministratorRequired.into(),
            _ => GroupError::Failed,
        },
        PkexecError::Io(_) => GroupError::Failed,
    }
}
