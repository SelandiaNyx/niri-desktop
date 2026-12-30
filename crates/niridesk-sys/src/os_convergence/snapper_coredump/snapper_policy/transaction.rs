//! One native configuration change with a synced private, per-volume inverse.
//! Only the changed allow-listed keys reach pkexec. Snapper has no conditional
//! SetConfig method: a different administrator can still race authentication.
//! Compare the entire observed state before dispatch and after completion.
//! Never replay an ambiguous outcome or authorize undo from a pending backup.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cmd_env::resolve_polkit_target;
use crate::fs_safe::{effective_uid, resolve_xdg_dir_strict, transaction::Directory};
use crate::polkit::{PkexecError, run_pkexec_strict_async, trusted_executable};
use niridesk_config::{
    history::{self, History},
    proof::{self, Operation},
};

use super::super::is_safe_snapper_config_name;
use super::{Document, Issue, Plan, SnapperConfig, State, Timers, Undo, Values, read, timers};

fn base() -> io::Result<PathBuf> {
    resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")
}

fn directory(base: &Path, scope: &str, create: bool) -> io::Result<Directory> {
    let base = Directory::open(base, effective_uid())?;
    let name = OsStr::new("niridesk");
    // Respect an existing application directory without changing permissions.
    // New directories, including a first-ever application root, are private.
    let app = match base.child(name, false, false) {
        Err(error) if create && error.kind() == ErrorKind::NotFound => {
            base.child(name, true, true)?
        }
        result => result?,
    };
    app.child(OsStr::new("snapper-policy"), create, true)?
        .child(OsStr::new(scope), create, true)
}

fn inverse(state: &State, base: &Path) -> Result<Option<Undo>, Issue> {
    let scope = state.scope();
    let dir = match directory(base, &scope, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Issue::Backup),
    };
    let Some(receipt) = history::latest(&dir, &scope, effective_uid(), &state.version()?)
        .map_err(|_| Issue::Backup)?
    else {
        return Ok(None);
    };
    let raw = receipt.original().ok_or(Issue::Backup)?;
    let original: Values = serde_json::from_str(raw).map_err(|_| Issue::Backup)?;
    // A writable user receipt is never trusted as an authorization token.
    // Reject aliases, duplicate fields and unmodified entries before preview.
    if original.is_empty()
        || serde_json::to_string(&original).map_err(|_| Issue::Backup)? != raw
        || original.iter().any(|(field, old)| {
            !field.accepts(old) || state.values.get(field).is_none_or(|v| v == old)
        })
    {
        return Err(Issue::Backup);
    }
    Ok(Some(Undo {
        nonce: receipt.nonce().to_owned(),
        original,
    }))
}

fn document(state: State, timers: Timers, base: Option<&Path>) -> Document {
    let inverse = base
        .ok_or(Issue::Backup)
        .and_then(|path| inverse(&state, path));
    Document {
        state,
        timers,
        backup_ok: inverse.is_ok(),
        undo: inverse.ok().flatten(),
    }
}

/// Explicit request only. No directory creation, privileged read or timer
/// manipulation. Run on the Studio worker like the existing inventory probe.
pub async fn load(config: &SnapperConfig) -> Result<Document, Issue> {
    let (state, timers) = tokio::join!(read::current(config), timers::inspect());
    Ok(document(state?, timers, base().ok().as_deref()))
}

fn arguments(plan: &Plan) -> Result<Vec<String>, Issue> {
    let name = plan.config().name();
    if !is_safe_snapper_config_name(name)
        || plan.before.config != plan.after.config
        || plan.before.rest != plan.after.rest
        || plan.before.values.keys().ne(plan.after.values.keys())
    {
        return Err(Issue::Changed);
    }
    let mut args = vec![
        "--disable-internal-agent".to_owned(),
        "snapper".to_owned(),
        "-c".to_owned(),
        name.to_owned(),
        "set-config".to_owned(),
    ];
    for (field, old, next) in plan.changes() {
        if !field.accepts(old) || !field.accepts(next) {
            return Err(Issue::Invalid(field));
        }
        args.push(format!("{}={next}", field.key()));
    }
    if args.len() == 5 {
        return Err(Issue::Unchanged);
    }
    Ok(args)
}

async fn submit(mut args: Vec<String>) -> Result<(), Issue> {
    let path = resolve_polkit_target("snapper")
        .filter(|p| trusted_executable(p))
        .ok_or(Issue::Missing)?;
    args[1] = path.to_str().ok_or(Issue::Missing)?.to_owned();
    match run_pkexec_strict_async(&args, Duration::from_secs(90), "snapper set-config").await {
        Ok(_) => Ok(()),
        Err(PkexecError::Dismissed) => Err(Issue::Cancelled),
        Err(PkexecError::NotFound | PkexecError::AuthOrExecFailed(_)) => Err(Issue::Denied),
        Err(_) => Err(Issue::Unconfirmed),
    }
}

async fn execute<R, W>(
    root: &Path,
    plan: Plan,
    mut read: impl FnMut() -> R,
    submit: impl FnOnce(Vec<String>) -> W,
) -> Result<State, Issue>
where
    R: Future<Output = Result<State, Issue>>,
    W: Future<Output = Result<(), Issue>>,
{
    let args = arguments(&plan)?;
    let scope = plan.before.scope();
    let dir = directory(root, &scope, true).map_err(|_| Issue::Backup)?;
    let journal = History::begin(&dir, &scope, effective_uid(), &plan.before.version()?)
        .map_err(|_| Issue::Backup)?;
    let (operation, nonce) = match &plan.undo {
        Some(nonce) => {
            let previous = journal.undo(nonce).map_err(|_| Issue::Changed)?;
            // Recheck the exact inverse the user saw, even if a receipt was
            // replaced under the same nonce between preview and confirmation.
            let values: Values = plan.changes().map(|(k, _, v)| (k, v.to_owned())).collect();
            let approved = serde_json::to_string(&values).map_err(|_| Issue::Backup)?;
            if previous.original() != Some(&approved) {
                return Err(Issue::Changed);
            }
            (Operation::Undo, nonce.clone())
        }
        None => (
            Operation::Save,
            proof::new_nonce().map_err(|_| Issue::Backup)?,
        ),
    };
    let originals = serde_json::to_string(&plan.originals()).map_err(|_| Issue::Backup)?;
    let prepared = journal
        .prepare(operation, &nonce, Some(&originals))
        .map_err(|_| Issue::Backup)?;
    if read().await? != plan.before || plan.reviewed.elapsed() > Duration::from_secs(120) {
        return Err(Issue::Changed);
    }
    dir.verify()
        .and_then(|()| dir.require_private())
        .map_err(|_| Issue::Backup)?;
    let sent = match submit(args).await {
        Err(e @ (Issue::Cancelled | Issue::Denied | Issue::Missing)) => return Err(e),
        other => other,
    };
    let after = read().await.map_err(|_| Issue::Unconfirmed)?;
    if sent.is_err() || after != plan.after {
        return Err(Issue::Unconfirmed);
    }
    prepared
        .complete(&after.version()?)
        .map_err(|_| Issue::Receipt)?;
    Ok(after)
}

pub async fn apply(plan: Plan) -> Result<Document, Issue> {
    let root = base().map_err(|_| Issue::Backup)?;
    let config = plan.config().clone();
    let undo = plan.is_undo();
    let after = execute(&root, plan, || read::current(&config), submit).await?;
    let doc = document(after, timers::inspect().await, Some(&root));
    if !doc.backup_available() || doc.can_undo() == undo {
        return Err(Issue::Receipt);
    }
    Ok(doc)
}

#[cfg(test)]
mod tests;
