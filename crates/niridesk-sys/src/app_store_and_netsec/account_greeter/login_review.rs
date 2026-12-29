//! Read-only account-bound choices and one reversible, reviewed login
//! shell operation. The actor always comes from real process credentials.
//! No NSS fallback, caller-supplied username, shell execution or file writes.

use std::sync::Arc;

use niridesk_config::accounts::{
    AUTH_TIMEOUT, AccountError, LoginShellCatalog, LoginShellRequest, ManagedUserAccount,
    authorization_tick, trusted_chsh,
};

use crate::fs_safe;
use crate::polkit::{PkexecError, run_pkexec_strict_async, trusted_accounts_helper};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginShellError {
    Unsupported,
    Unreadable,
    InvalidSelection,
    MissingHelper,
    Changed,
    Cancelled,
    Denied,
    Locked,
    PrivateState,
    TimedOut,
    Unverified,
    Failed,
}

#[derive(Clone)]
pub struct LoginShellOverview {
    source: Arc<LoginShellCatalog>,
    helper: Option<&'static str>,
}

#[derive(Clone)]
pub struct LoginShellReview {
    source: Arc<LoginShellCatalog>,
    request: LoginShellRequest,
    helper: &'static str,
}

pub struct LoginShellUpdate {
    pub snapshot: LoginShellOverview,
    /// A one-step session inverse for the exact verified result. Never
    /// serialize identity or authorization data to UI preferences.
    pub undo: Option<LoginShellReview>,
}

impl LoginShellOverview {
    /// Blocking local reads only. Called on a worker, never by GTK.
    pub(super) fn open() -> Result<Self, LoginShellError> {
        let uid = fs_safe::real_uid();
        let effective = fs_safe::effective_uid();
        if uid == 0 || uid != effective {
            return Err(LoginShellError::Unsupported);
        }
        let source = LoginShellCatalog::read(uid).map_err(|error| match error {
            AccountError::Unreadable => LoginShellError::Unreadable,
            _ => LoginShellError::Unsupported,
        })?;
        let helper = trusted_accounts_helper().filter(|_| trusted_chsh());
        Ok(Self {
            source: Arc::new(source),
            helper,
        })
    }

    pub fn account(&self) -> &ManagedUserAccount {
        self.source.account()
    }

    pub fn shells(&self) -> impl Iterator<Item = &str> {
        self.source.shells()
    }

    pub fn helper_available(&self) -> bool {
        self.helper.is_some()
    }

    pub fn review(&self, target: &str) -> Result<LoginShellReview, LoginShellError> {
        let request = self
            .source
            .prepare(target)
            .map_err(|_| LoginShellError::InvalidSelection)?;
        Ok(LoginShellReview {
            source: Arc::clone(&self.source),
            request,
            helper: self.helper.ok_or(LoginShellError::MissingHelper)?,
        })
    }
}

impl LoginShellReview {
    pub fn username(&self) -> &str {
        self.request.username()
    }
    pub fn uid(&self) -> u32 {
        self.request.uid()
    }
    pub fn previous(&self) -> &str {
        self.request.previous()
    }
    pub fn target(&self) -> &str {
        self.request.target()
    }

    pub fn valid_for(&self, current: &LoginShellOverview) -> bool {
        current.helper == Some(self.helper)
            && self.source == current.source
            && self.request.validate(&current.source).is_ok()
    }

    fn arguments(&self, current: &LoginShellOverview) -> Result<Vec<String>, LoginShellError> {
        if current.helper.is_none() {
            return Err(LoginShellError::MissingHelper);
        }
        if !self.valid_for(current) {
            return Err(LoginShellError::Changed);
        }
        let mut argv = vec![self.helper.to_owned()];
        argv.extend(self.request.arguments());
        argv.push(authorization_tick().to_string());
        Ok(argv)
    }

    fn reconcile(
        self,
        command: Result<(), LoginShellError>,
        after: Result<LoginShellOverview, LoginShellError>,
    ) -> Result<LoginShellUpdate, LoginShellError> {
        // The helper did not run chsh for any of these outcomes. Preserve
        // their meaning even if a concurrent policy change blocks the probe.
        if let Err(
            error @ (LoginShellError::Changed
            | LoginShellError::Cancelled
            | LoginShellError::MissingHelper
            | LoginShellError::Denied
            | LoginShellError::PrivateState
            | LoginShellError::Locked),
        ) = command
        {
            return Err(error);
        }
        let after = after.map_err(|_| LoginShellError::Unverified)?;
        if let Err(error) = command {
            return if self.source == after.source {
                Err(error)
            } else {
                Err(LoginShellError::Unverified)
            };
        }
        self.request
            .verify(&self.source, &after.source)
            .map_err(|_| LoginShellError::Unverified)?;
        let undo = after.review(self.previous()).ok();
        Ok(LoginShellUpdate {
            snapshot: after,
            undo,
        })
    }

    /// Only invoke after explicit confirmation. The helper reconstructs
    /// the original actor and revision after authorization. Studio then
    /// checks the result independently against the very first preview.
    pub async fn apply(self) -> Result<LoginShellUpdate, LoginShellError> {
        let before = open_async().await?;
        let argv = self.arguments(&before)?;
        let command = run_pkexec_strict_async(&argv, AUTH_TIMEOUT, "login shell")
            .await
            .map(|_| ())
            .map_err(classify);
        self.reconcile(command, open_async().await)
    }
}

pub(super) async fn open_async() -> Result<LoginShellOverview, LoginShellError> {
    tokio::task::spawn_blocking(LoginShellOverview::open)
        .await
        .unwrap_or(Err(LoginShellError::Unreadable))
}

fn classify(error: PkexecError) -> LoginShellError {
    match error {
        PkexecError::Dismissed => LoginShellError::Cancelled,
        PkexecError::AuthOrExecFailed(_) => LoginShellError::Denied,
        PkexecError::NotFound => LoginShellError::MissingHelper,
        PkexecError::TimedOut { .. } => LoginShellError::TimedOut,
        PkexecError::CommandFailed { code, .. } => match code {
            64 | 69 => LoginShellError::MissingHelper,
            65 => LoginShellError::Changed,
            66 => LoginShellError::PrivateState,
            67 => LoginShellError::Locked,
            70 => LoginShellError::Denied,
            71 => LoginShellError::TimedOut,
            72 => LoginShellError::Unverified,
            _ => LoginShellError::Failed,
        },
        PkexecError::Io(_) => LoginShellError::Failed,
    }
}
