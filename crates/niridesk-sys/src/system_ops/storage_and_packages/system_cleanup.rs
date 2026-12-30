//! System disk cleanup is a user-initiated policy review, never a tree deleter.
//! One short-lived, non-serializable receipt covers either a package cache or
//! this installation's persistent journal. The native tool owns all deletions.
//! Authorization is requested only after the visible policy and scope still match.

use super::StorageIssue;
use super::storage_drives::RootScope;
use crate::{CacheCleanupPlan, PackageError, polkit};
use std::{
    path::Path,
    time::{Duration, Instant},
};

mod journal;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Packages(usize),
    Journals(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    NoCandidates,
    ToolMissing,
    NoJournal,
    OtherVolume,
    Unavailable,
    Stale,
    Cancelled,
    Authorization,
    Timeout,
    Unconfirmed,
}

impl From<PackageError> for Issue {
    fn from(e: PackageError) -> Self {
        match e {
            PackageError::CacheEmpty => Self::NoCandidates,
            PackageError::CacheToolMissing => Self::ToolMissing,
            PackageError::Cancelled => Self::Cancelled,
            PackageError::Changed => Self::Stale,
            PackageError::Authorization => Self::Authorization,
            PackageError::TimedOut => Self::Timeout,
            PackageError::Failed => Self::Unconfirmed,
            _ => Self::Unavailable,
        }
    }
}

impl From<StorageIssue> for Issue {
    fn from(e: StorageIssue) -> Self {
        match e {
            StorageIssue::Protected => Self::OtherVolume,
            StorageIssue::Changed => Self::Stale,
            _ => Self::Unavailable,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Plan {
    Cache(CacheCleanupPlan, RootScope),
    Logs(journal::Inventory),
}

pub struct Review {
    made: Instant,
    policy: Policy,
    plan: Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Only paths observed to be gone. Never claim this many bytes are
    /// available on disk: snapshots and open file descriptors can retain them.
    pub removed_files: usize,
    pub removed_bytes: u64,
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, Issue> + Send + 'static,
) -> Result<T, Issue> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|_| Issue::Unavailable)?
}

impl Policy {
    /// Scanning and the dry run are unprivileged. Never use caller-supplied
    /// paths, package names or arbitrary time units as a root command.
    pub async fn review(self) -> Result<Review, Issue> {
        let plan = match self {
            Self::Packages(keep @ (2 | 3 | 5)) => {
                let plan = CacheCleanupPlan::preview_keeping(keep).await?;
                blocking(move || {
                    let scope = RootScope::check(plan.roots())?;
                    Ok(Plan::Cache(plan, scope))
                })
                .await?
            }
            Self::Journals(7 | 30 | 90) => {
                let logs = blocking(journal::Inventory::read).await?;
                if logs.count() == 0 {
                    return Err(Issue::NoCandidates);
                }
                Plan::Logs(logs)
            }
            _ => return Err(Issue::Unavailable),
        };
        Ok(Review {
            made: Instant::now(),
            plan,
            policy: self,
        })
    }
}

impl Review {
    pub fn policy(&self) -> Policy {
        self.policy
    }
    pub fn count(&self) -> usize {
        match &self.plan {
            Plan::Cache(cache, _) => cache.archive_count(),
            Plan::Logs(logs) => logs.count(),
        }
    }
    /// For journals this is the entire archived pool. Only journalctl can
    /// determine which archives actually expire under the selected policy.
    pub fn bytes(&self) -> u64 {
        match &self.plan {
            Plan::Cache(cache, _) => cache.bytes(),
            Plan::Logs(logs) => logs.bytes(),
        }
    }
    pub fn packages(&self) -> Option<impl Iterator<Item = (&Path, u64)>> {
        match &self.plan {
            Plan::Cache(cache, _) => Some(cache.files()),
            Plan::Logs(_) => None,
        }
    }

    fn current(&self, now: Instant) -> bool {
        now.checked_duration_since(self.made)
            .is_some_and(|age| age < Duration::from_secs(120))
    }

    pub async fn apply(self) -> Result<Outcome, Issue> {
        if !self.current(Instant::now()) {
            return Err(Issue::Stale);
        }
        match (self.policy, self.plan) {
            (Policy::Packages(keep), Plan::Cache(cache, scope)) if cache.keep() == keep => {
                let roots = cache.roots().to_vec();
                let paths = cache
                    .files()
                    .map(|(p, b)| (p.to_owned(), b))
                    .collect::<Vec<_>>();
                let (scope, roots) = blocking(move || {
                    if scope != RootScope::check(&roots)? {
                        return Err(Issue::Stale);
                    }
                    Ok((scope, roots))
                })
                .await?;
                // Existing cache transaction verifies the full second dry run,
                // narrows argv to the confirmed package set and calls pkexec.
                cache.apply_via_polkit().await?;
                blocking(move || {
                    if RootScope::check(&roots).ok().as_ref() != Some(&scope) {
                        return Err(Issue::Unconfirmed);
                    }
                    let mut result = Outcome {
                        removed_files: 0,
                        removed_bytes: 0,
                    };
                    for (p, bytes) in paths {
                        match std::fs::symlink_metadata(p) {
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                result.removed_files += 1;
                                result.removed_bytes = result.removed_bytes.saturating_add(bytes);
                            }
                            _ => return Err(Issue::Unconfirmed),
                        }
                    }
                    Ok(result)
                })
                .await
            }
            (Policy::Journals(days), Plan::Logs(logs)) => {
                let logs = blocking(move || {
                    if logs != journal::Inventory::read()? {
                        return Err(Issue::Stale);
                    }
                    Ok(logs)
                })
                .await?;
                polkit::run_pkexec_strict_async(
                    &logs.arguments(days)?,
                    Duration::from_secs(90),
                    "persistent journal cleanup",
                )
                .await
                .map_err(PackageError::from)?;
                blocking(move || {
                    logs.after(&journal::Inventory::read().map_err(|_| Issue::Unconfirmed)?)
                })
                .await
            }
            _ => Err(Issue::Stale),
        }
    }
}
