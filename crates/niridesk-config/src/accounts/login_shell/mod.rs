//! One reviewed login-shell change for the invoking local user.
//! Input names are never used to discover a target. UID, registered shell,
//! executable revisions and account policy must still match after Polkit.
//! No raw passwd data, passwords, home paths or private state go on argv.

mod executables;
#[cfg(test)]
mod tests;

pub use executables::{CHSH, trusted_chsh};

use super::files::{LocalFiles, text, version};
use super::{
    AccountError, LocalAccounts, ManagedUserAccount, catalog, decimal, safe_id, valid_user,
};
use crate::proof;
use niridesk_fs::transaction::Directory;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, PartialEq, Eq)]
pub struct LoginShellCatalog {
    account: ManagedUserAccount,
    shadow_gid: Option<u32>,
    choices: BTreeMap<String, String>,
    source: String,
    policy: String,
    unchanged: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LoginShellRequest {
    username: String,
    uid: u32,
    primary: u32,
    previous: String,
    target: String,
    version: String,
}

/// Preserve a guard for non-interactive accounts too. The helper must
/// notice rewrites affecting service records that LocalAccounts filters.
/// Only placeholder password fields are supported. Never derive a token
/// from a legacy password field, even for an unrelated user.
fn unchanged_fields(passwd: &str, actor: u32) -> Result<String, AccountError> {
    let mut records = String::new();
    for mut row in catalog::rows::<7>(passwd)? {
        if !matches!(row[1], "x" | "*" | "!" | "!!" | "") {
            return Err(AccountError::UnsupportedPolicy);
        }
        if decimal(row[2]) == Some(actor) {
            row[6] = "";
        }
        records.push_str(&row.join(":"));
        records.push('\n');
    }
    Ok(proof::content("login-shell-unchanged-v1", Some(&records)))
}

impl LoginShellCatalog {
    /// Blocking. Studio obtains uid from the process, while the helper
    /// obtains the original caller from pkexec independently of argv.
    pub fn read(uid: u32) -> Result<Self, AccountError> {
        let dir = Directory::open(Path::new("/etc"), 0).map_err(|_| AccountError::Unreadable)?;
        Self::read_from(&dir, uid, executables::shell_revision)
    }

    fn read_from(
        dir: &Directory,
        uid: u32,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, AccountError> {
        let files = LocalFiles::read(dir)?;
        let policy = version(
            "login-shell-policy-v1",
            &[&files.group, &files.defs, &files.shells, &files.nss],
        );
        Self::build(
            uid,
            files.accounts()?,
            text(&files.passwd)?,
            text(&files.shells)?,
            policy,
            resolve,
        )
    }

    /// Pure fixture/inspection projection. No executable is verified and
    /// no trusted file version is synthesized. A request derived from it
    /// cannot validate against a real system read, even for identical text.
    pub fn parse(
        uid: u32,
        passwd: &str,
        groups: &str,
        defs: &str,
        shells: &str,
        nss: &str,
    ) -> Result<Self, AccountError> {
        let accounts = LocalAccounts::parse(passwd, groups, defs, shells, nss)?;
        Self::build(uid, accounts, passwd, shells, String::new(), |_| {
            Some(String::new())
        })
    }

    fn build(
        uid: u32,
        accounts: LocalAccounts,
        passwd: &str,
        shells: &str,
        policy: String,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, AccountError> {
        let account = accounts
            .users()
            .iter()
            .find(|user| user.uid == uid)
            .ok_or(AccountError::UnknownUser)?
            .clone();
        // Bound filesystem probes by the finite names and directories,
        // not by the number of lines or repeated entries in /etc/shells.
        let names: BTreeSet<_> = catalog::directives(shells)
            .filter(|s| executables::permitted(s))
            .collect();
        let choices: BTreeMap<_, _> = names
            .into_iter()
            .filter_map(|path| resolve(path).map(|revision| (path.to_owned(), revision)))
            .collect();
        // The inverse must be possible before asking for authorization.
        if !choices.contains_key(&account.shell) {
            return Err(AccountError::UnsupportedPolicy);
        }
        Ok(Self {
            account,
            shadow_gid: accounts.private_group_id(),
            choices,
            source: accounts.identity_version,
            policy,
            unchanged: unchanged_fields(passwd, uid)?,
        })
    }

    pub fn account(&self) -> &ManagedUserAccount {
        &self.account
    }
    pub fn private_group_id(&self) -> Option<u32> {
        self.shadow_gid
    }
    pub fn shells(&self) -> impl Iterator<Item = &str> {
        self.choices.keys().map(String::as_str)
    }

    pub fn prepare(&self, target: &str) -> Result<LoginShellRequest, AccountError> {
        let actor = &self.account;
        if actor.shell == target {
            return Err(AccountError::NoChange);
        }
        let proposed = self
            .choices
            .get(target)
            .ok_or(AccountError::UnsupportedPolicy)?;
        let old = self
            .choices
            .get(&actor.shell)
            .ok_or(AccountError::UnsupportedPolicy)?;
        let revision = format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            self.source,
            self.policy,
            self.unchanged,
            actor.username,
            actor.shell,
            old,
            target,
            proposed
        );
        Ok(LoginShellRequest {
            username: actor.username.clone(),
            uid: actor.uid,
            primary: actor.gid,
            previous: actor.shell.clone(),
            target: target.to_owned(),
            version: proof::content("login-shell-v1", Some(&revision)),
        })
    }
}

impl LoginShellRequest {
    pub fn username(&self) -> &str {
        &self.username
    }
    pub fn uid(&self) -> u32 {
        self.uid
    }
    pub fn previous(&self) -> &str {
        &self.previous
    }
    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn arguments(&self) -> [String; 7] {
        [
            "login-shell-v1".into(),
            self.username.clone(),
            self.uid.to_string(),
            self.primary.to_string(),
            self.previous.clone(),
            self.target.clone(),
            self.version.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, username, uid, primary, previous, target, token] = args else {
            return None;
        };
        let uid = decimal(uid)?;
        let primary = decimal(primary)?;
        if version != "login-shell-v1"
            || !valid_user(username)
            || !safe_id(uid)
            || uid < 1000
            || !safe_id(primary)
            || previous == target
            || !executables::permitted(previous)
            || !executables::permitted(target)
            || !proof::is_token(token)
        {
            return None;
        }
        Some(Self {
            username: username.clone(),
            uid,
            primary,
            previous: previous.clone(),
            target: target.clone(),
            version: token.clone(),
        })
    }

    pub fn validate(&self, current: &LoginShellCatalog) -> Result<(), AccountError> {
        if current.prepare(&self.target).as_ref() != Ok(self) {
            return Err(AccountError::Changed);
        }
        Ok(())
    }

    /// Exactly one shell changes. A successful process exit, a matching
    /// basename or a fresh user who happens to have the same UID is not
    /// sufficient to issue an inverse request.
    pub fn verify(
        &self,
        before: &LoginShellCatalog,
        after: &LoginShellCatalog,
    ) -> Result<(), AccountError> {
        self.validate(before)?;
        let mut expected = before.account.clone();
        expected.shell.clone_from(&self.target);
        if after.account != expected
            || before.unchanged != after.unchanged
            || before.policy != after.policy
            || before.choices != after.choices
            || before.shadow_gid != after.shadow_gid
        {
            return Err(AccountError::Unverified);
        }
        Ok(())
    }
}
